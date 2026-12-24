use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

use super::pane::{Pane, PtyKind};
use crate::app::windows::pane_id;
use super::tab::{MinSize, PaneNode, PaneRect, SplitDir, Tab};

/// Total parse time per event-loop pass across all panes.
pub const TOTAL_PARSE_BUDGET: Duration = Duration::from_millis(8);
/// Cap for a single pane in one pass (so a flood leaves time for siblings).
const PANE_PARSE_BUDGET: Duration = Duration::from_millis(6);

/// A change to the tab list that outside indexes (e.g. the webview's tab)
/// must follow. Drained with [`WindowManager::take_tab_events`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabEvent {
    Closed(usize),
    Moved { from: usize, to: usize },
}

/// Cached theme colors reported to OSC 4/10/11/12 queries so `sync_theme_colors`
/// can short-circuit in O(1) when unchanged and apply automatically to new panes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ReportedColors {
    fg: (u8, u8, u8),
    bg: (u8, u8, u8),
    cursor: (u8, u8, u8),
    palette: [(u8, u8, u8); 16],
}

impl ReportedColors {
    fn from_theme(theme: &crate::config::Theme) -> Self {
        Self { fg: theme.fg, bg: theme.bg, cursor: theme.cursor, palette: theme.palette }
    }

    fn apply_to(self, term: &mut crate::terminal::Terminal) {
        term.set_reported_colors(self.fg, self.bg, self.cursor);
        term.set_reported_palette(&self.palette);
    }
}

pub struct WindowManager {
    /// Stable id of the window this manager belongs to (0 when headless).
    win: u64,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    next_pane_id: usize,
    /// `None` for headless managers (screenshots): panes are inert.
    proxy: Option<EventLoopProxy<()>>,
    /// Content area from the last `resize_to`; used for geometric decisions
    /// (e.g. which pane takes focus after a close).
    last_area: PaneRect,
    /// Cell dimensions `(cw, ch)` from the last `resize_to`, used to flush
    /// deferred inactive-tab resizes when switching tabs.
    last_cell: (usize, usize),
    tab_events: Vec<TabEvent>,
    /// Rotating start index for fair round-robin output processing.
    rr_next: usize,
    backlog: bool,
    /// Scrollback capacity applied to every new pane (config `scrollback_lines`).
    scrollback_lines: usize,
    /// Theme colors applied automatically to newly created panes.
    reported_colors: Option<ReportedColors>,
    /// Extra gap (px) between pane text and a split divider; see
    /// [`crate::window::tab::inset_at_dividers`]. Dividers, border hit-tests
    /// and drags use the raw split geometry (`Tab::layouts`).
    pub pane_inset: usize,
}

impl WindowManager {
    #[allow(dead_code)]
    pub fn new(proxy: EventLoopProxy<()>, cols: usize, rows: usize) -> Self {
        Self::for_window(proxy, cols, rows, 0, None)
    }

    /// Manager of window `win` (see [`crate::app::windows`]): every pane id it
    /// hands out carries the window id in its high bits, so ids stay unique
    /// across windows and global registries (agents, MCP, review) can tell
    /// which window owns a pane. Window 0 keeps the plain ids 0, 1, 2, ...
    /// `cwd` is where the first shell starts.
    pub fn for_window(proxy: EventLoopProxy<()>, cols: usize, rows: usize, win: u64, cwd: Option<&str>) -> Self {
        let first = pane_id(win, 0);
        let pane = Pane::new_in(first, cols, rows, proxy.clone(), cwd);
        let tab = Tab::new(pane);
        Self {
            win,
            tabs: vec![tab],
            active_tab: 0,
            next_pane_id: first + 1,
            proxy: Some(proxy),
            last_area: PaneRect { x: 0, y: 0, width: 0, height: 0 },
            last_cell: (0, 0),
            tab_events: Vec::new(),
            rr_next: 0,
            backlog: false,
            scrollback_lines: 10_000,
            reported_colors: None,
            pane_inset: 0,
        }
    }

    /// Manager without an event loop: every pane is an inert scripted pane
    /// (see [`Pane::scripted`]). Used by the headless screenshot renderer.
    pub fn headless(cols: usize, rows: usize) -> Self {
        Self {
            win: 0,
            tabs: vec![Tab::new(Pane::scripted(0, cols, rows))],
            active_tab: 0,
            next_pane_id: 1,
            proxy: None,
            last_area: PaneRect { x: 0, y: 0, width: 0, height: 0 },
            last_cell: (0, 0),
            tab_events: Vec::new(),
            rr_next: 0,
            backlog: false,
            scrollback_lines: 10_000,
            reported_colors: None,
            pane_inset: 0,
        }
    }

    /// Headless manager of window `win` (pane ids namespaced like
    /// [`WindowManager::for_window`]); for tests of multi-window routing.
    #[cfg(test)]
    pub fn headless_for_window(cols: usize, rows: usize, win: u64) -> Self {
        let first = pane_id(win, 0);
        let mut wm = Self::headless(cols, rows);
        wm.win = win;
        wm.tabs = vec![Tab::new(Pane::scripted(first, cols, rows))];
        wm.next_pane_id = first + 1;
        wm
    }

    /// Spawn a shell pane, or an inert one when headless.
    fn make_pane(&self, id: usize, cols: usize, rows: usize, cwd: Option<&str>) -> Pane {
        let mut pane = match &self.proxy {
            Some(p) => Pane::new_in(id, cols, rows, p.clone(), cwd),
            None => Pane::scripted(id, cols, rows),
        };
        pane.terminal.set_max_scrollback(self.scrollback_lines);
        if let Some(rc) = self.reported_colors {
            rc.apply_to(&mut pane.terminal);
        }
        pane
    }

    /// Apply the configured scrollback size to all current and future panes.
    pub fn set_scrollback_lines(&mut self, lines: usize) {
        self.scrollback_lines = lines;
        for tab in &mut self.tabs {
            for pane in tab.panes_mut() {
                pane.terminal.set_max_scrollback(lines);
            }
        }
    }

    fn alloc_id(&mut self) -> usize {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    /// Stable id of the window these tabs belong to.
    pub fn window_id(&self) -> u64 {
        self.win
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub fn active_pane(&self) -> &Pane {
        self.active_tab().active_pane()
    }

    pub fn active_pane_mut(&mut self) -> &mut Pane {
        self.active_tab_mut().active_pane_mut()
    }

    /// Active local pane's OSC 7 working directory, if known (SSH remote paths
    /// are excluded since they are meaningless locally).
    pub fn active_local_cwd(&self) -> Option<String> {
        let tab = self.tabs.get(self.active_tab)?;
        let p = tab.active_pane();
        match p.pty {
            PtyKind::Local(_) | PtyKind::Inert => p.terminal.cwd.clone(),
            PtyKind::Ssh(_) => None,
        }
    }

    /// Full-window `(cols, rows)` derived from `last_area`/`last_cell`, falling
    /// back to `(fallback_cols, fallback_rows)` before the first `resize_to`.
    fn full_tab_dims(&self, fallback_cols: usize, fallback_rows: usize) -> (usize, usize) {
        let (cw, ch) = self.last_cell;
        if cw > 0 && ch > 0 && self.last_area.width > 0 && self.last_area.height > 0 {
            let cols = (self.last_area.width / cw).clamp(1, crate::terminal::MAX_COLS);
            let rows = (self.last_area.height / ch).clamp(1, crate::terminal::MAX_ROWS);
            (cols, rows)
        } else {
            (fallback_cols, fallback_rows)
        }
    }

    fn size_new_tab(&self, tab: &mut Tab) {
        let (cw, ch) = self.last_cell;
        if cw > 0 && ch > 0 && self.last_area.width > 0 && self.last_area.height > 0 {
            tab.resize_to(cw, ch, self.last_area, self.pane_inset);
        }
    }

    pub fn new_tab(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = self.full_tab_dims(cols, rows);
        let cwd = self.active_local_cwd();
        let id = self.alloc_id();
        let mut pane = self.make_pane(id, cols, rows, cwd.as_deref());
        // Preserve inherited cwd in headless/scripted mode too so callers and
        // tests observe consistent CWD inheritance before OSC 7 arrives.
        if pane.terminal.cwd.is_none() {
            pane.terminal.cwd = cwd;
        }
        let mut tab = Tab::new(pane);
        self.size_new_tab(&mut tab);
        self.push_auto_tab(tab);
    }

    /// Append `tab` with the first free automatic "Tab N" title and focus it.
    fn push_auto_tab(&mut self, mut tab: Tab) {
        tab.title = self.free_auto_title();
        tab.custom_title = false;
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    /// Smallest "Tab N" not shown by another tab, custom titles included:
    /// the bar must never display two tabs under the same name. Automatic
    /// titles are assigned once and then travel with their tab: reordering
    /// (drag) or closing a neighbour must not relabel the others, or a
    /// dragged tab would look as if it had never moved.
    fn free_auto_title(&self) -> String {
        let used: std::collections::HashSet<&str> =
            self.tabs.iter().map(|t| t.title.as_str()).collect();
        (1..)
            .map(|n| format!("Tab {n}"))
            .find(|t| !used.contains(t.as_str()))
            .unwrap_or_default()
    }

    pub fn renumber_tabs(&mut self) {
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if !tab.custom_title {
                tab.title = format!("Tab {}", i + 1);
            }
        }
    }

    /// Set a custom title; an empty name restores the automatic "Tab N".
    /// A name equal to the tab's current title is a no-op: the inline editor
    /// opens pre-filled, so committing it unchanged (Enter, a click elsewhere)
    /// must not promote an automatic title to a custom one.
    pub fn rename_tab(&mut self, idx: usize, name: &str) {
        let name = name.trim();
        if let Some(tab) = self.tabs.get_mut(idx) {
            if name.is_empty() {
                // Back to an automatic title (a free number; others keep theirs).
                tab.custom_title = false;
                tab.title.clear();
                let auto = self.free_auto_title();
                self.tabs[idx].title = auto;
            } else if tab.title != name {
                tab.title = name.to_string();
                tab.custom_title = true;
            }
        }
    }

    /// Move tab `from` to position `to` (drag reorder). The active tab keeps
    /// following its content. Returns false for out-of-range or no-op moves.
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        let n = self.tabs.len();
        if from >= n || to >= n || from == to {
            return false;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active_tab = crate::ui::tabbar::remap_after_move(self.active_tab, from, to);
        // No renumbering: the title moves with the tab (see `free_auto_title`).
        self.tab_events.push(TabEvent::Moved { from, to });
        true
    }

    /// Tab-list changes since the last call (oldest first).
    pub fn take_tab_events(&mut self) -> Vec<TabEvent> {
        std::mem::take(&mut self.tab_events)
    }

    pub fn close_current(&mut self) -> bool {
        let area = self.last_area;
        let should_close_tab = self.active_tab_mut().close_pane(area);
        if should_close_tab {
            self.tab_events.push(TabEvent::Closed(self.active_tab));
            self.tabs.remove(self.active_tab);
            if self.tabs.is_empty() {
                return true;
            }
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.flush_pending_resize();
        }
        false
    }

    #[allow(dead_code)]
    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
            self.flush_pending_resize();
        }
    }

    #[allow(dead_code)]
    pub fn prev_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active_tab = self.active_tab.checked_sub(1).unwrap_or(self.tabs.len() - 1);
            self.flush_pending_resize();
        }
    }

    /// Split the active pane along `dir`; the new shell starts in the active
    /// pane's working directory (OSC 7) when known. Validates `can_split`
    /// BEFORE unzooming so refused splits leave zoom intact. Refuses
    /// (returns false) when either half would drop below the minimum pane size.
    pub fn split_active(&mut self, dir: SplitDir, area: PaneRect, min: MinSize) -> bool {
        let idx = self.active_tab;
        let inset = self.pane_inset;
        if !self.tabs[idx].can_split_with_inset(area, dir, min, inset) {
            log::warn!("Split refused: pane would be smaller than {}x{} cells", super::tab::MIN_COLS, super::tab::MIN_ROWS);
            return false;
        }
        let active = self.tabs[idx].active;
        let (cols, rows, cwd) = {
            let p = self.tabs[idx].active_pane();
            let cwd = match p.pty {
                PtyKind::Local(_) | PtyKind::Inert => p.terminal.cwd.clone(),
                PtyKind::Ssh(_) => None, // remote path is meaningless locally
            };
            (p.terminal.cols, p.terminal.rows, cwd)
        };
        let (c, r) = self.tabs[idx]
            .split_half_dims(active, area, dir, self.last_cell, inset)
            .unwrap_or_else(|| match dir {
                SplitDir::Horizontal => ((cols / 2).max(1), rows),
                SplitDir::Vertical => (cols, (rows / 2).max(1)),
            });
        let id = self.alloc_id();
        let pane = self.make_pane(id, c, r, cwd.as_deref());
        self.tabs[idx].split(dir, pane);
        true
    }

    /// New tab whose shell starts in `cwd`, optionally with a fixed title.
    /// Returns the id of its pane.
    pub fn new_tab_in(&mut self, cols: usize, rows: usize, cwd: Option<&str>, title: Option<&str>) -> usize {
        let (cols, rows) = self.full_tab_dims(cols, rows);
        let id = self.alloc_id();
        let pane = self.make_pane(id, cols, rows, cwd);
        let mut tab = Tab::new(pane);
        self.size_new_tab(&mut tab);
        self.push_auto_tab(tab);
        if let Some(t) = title {
            self.rename_tab(self.active_tab, t);
        }
        id
    }

    /// Where pane `uid` lives: (tab index, leaf index within the tab).
    pub fn locate_pane(&self, uid: usize) -> Option<(usize, usize)> {
        self.tabs.iter().enumerate().find_map(|(ti, t)| t.panes().iter().position(|p| p.id == uid).map(|pi| (ti, pi)))
    }

    pub fn pane_by_id_mut(&mut self, uid: usize) -> Option<&mut Pane> {
        let (t, p) = self.locate_pane(uid)?;
        self.tabs[t].pane_mut(p)
    }

    /// Switch to the tab containing pane `uid`, flush any deferred resize, and
    /// focus `uid` (unzooming and resizing panes if switching while zoomed).
    #[allow(dead_code)]
    pub fn focus_pane_uid(&mut self, uid: usize) -> bool {
        let Some((ti, pi)) = self.locate_pane(uid) else { return false };
        if ti != self.active_tab {
            self.switch_tab(ti);
        }
        self.tabs[ti].focus_pane(pi);
        true
    }

    /// Equalize divider `border_idx` of the active tab, weighted by subtree
    /// `row_weight` and clamped to `min` + `self.pane_inset`.
    pub fn equalize_border(&mut self, area: PaneRect, border_idx: usize, min: MinSize) -> bool {
        let inset = self.pane_inset;
        self.active_tab_mut().equalize_border_clamped(area, border_idx, min, inset)
    }

    /// Synchronize pane geometry for `tab_idx`: resize immediately when
    /// `tab_idx` is active, or defer via [`Tab::pending_area`] when inactive.
    fn sync_tab_geometry(&mut self, tab_idx: usize, area: PaneRect) {
        let (cw, ch) = self.last_cell;
        let eff_area = if area.width > 0 && area.height > 0 { area } else { self.last_area };
        if cw == 0 || ch == 0 || eff_area.width == 0 || eff_area.height == 0 {
            return;
        }
        let inset = self.pane_inset;
        let active = self.active_tab;
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            if tab_idx == active {
                tab.resize_to(cw, ch, eff_area, inset);
            } else {
                tab.pending_area = Some(eff_area);
            }
        }
    }

    /// Split pane `target` along `dir`; the new shell starts in `cwd`.
    /// Validates `can_split` BEFORE clearing zoom or shifting focus so refused
    /// splits leave existing zoom and focus untouched.
    pub fn split_pane_in(&mut self, target: usize, dir: SplitDir, area: PaneRect, min: MinSize, cwd: Option<&str>) -> Option<usize> {
        let (t, p) = self.locate_pane(target)?;
        let inset = self.pane_inset;
        let eff_area = if area.width > 0 && area.height > 0 { area } else { self.last_area };
        if !self.tabs[t].can_split_pane_with_inset(p, eff_area, dir, min, inset) {
            return None;
        }
        let (cols, rows) = {
            let pane = self.tabs[t].pane(p)?;
            (pane.terminal.cols, pane.terminal.rows)
        };
        let (c, r) = self.tabs[t]
            .split_half_dims(p, eff_area, dir, self.last_cell, inset)
            .unwrap_or_else(|| match dir {
                SplitDir::Horizontal => ((cols / 2).max(1), rows),
                SplitDir::Vertical => (cols, (rows / 2).max(1)),
            });
        let id = self.alloc_id();
        let pane = self.make_pane(id, c, r, cwd);
        self.tabs[t].active = p;
        self.tabs[t].split(dir, pane);
        self.sync_tab_geometry(t, eff_area);
        Some(id)
    }

    /// Replace a freshly created single-pane tab's root with a restored
    /// layout. The existing pane becomes the first leaf; every other leaf is
    /// spawned in its saved working directory.
    pub fn restore_layout(&mut self, tab_idx: usize, layout: &PaneNode<Option<String>>, active: usize) {
        let headless = self.proxy.is_none();
        let proxy = self.proxy.clone();
        let mut next = self.next_pane_id;
        let Some(tab) = self.tabs.get_mut(tab_idx) else { return };
        if tab.pane_count() != 1 {
            return;
        }
        let old = std::mem::replace(&mut tab.root, PaneNode::Empty);
        let PaneNode::Leaf(first_pane) = old else {
            tab.root = old;
            return;
        };
        let (cols, rows) = (first_pane.terminal.cols, first_pane.terminal.rows);
        let mut first = Some(first_pane);
        tab.root = layout.map_leaves(&mut |cwd: &Option<String>| match first.take() {
            Some(p) => p,
            None => {
                let id = next;
                next += 1;
                match &proxy {
                    Some(p) if !headless => Pane::new_in(id, (cols / 2).max(1), rows, p.clone(), cwd.as_deref()),
                    _ => Pane::scripted(id, (cols / 2).max(1), rows),
                }
            }
        });
        tab.active = active.min(tab.pane_count().saturating_sub(1));
        tab.zoomed = false;
        self.next_pane_id = next;
        self.set_scrollback_lines(self.scrollback_lines);
        if let Some(rc) = self.reported_colors {
            for pane in self.tabs[tab_idx].panes_mut() {
                rc.apply_to(&mut pane.terminal);
            }
        }
        self.sync_tab_geometry(tab_idx, self.last_area);
    }

    pub fn focus_next_pane(&mut self) {
        self.active_tab_mut().focus_next();
    }

    pub fn focus_prev_pane(&mut self) {
        self.active_tab_mut().focus_prev();
    }

    /// Parse queued output from every pane, spending at most ~[`TOTAL_PARSE_BUDGET`]
    /// in total. Panes are visited round-robin from a rotating start so a flooding
    /// pane cannot starve the others; whatever is left stays queued (see
    /// [`WindowManager::has_backlog`]).
    pub fn process_all_output(&mut self) -> bool {
        self.process_all_output_with_sink(|_, _| {})
    }

    /// Like [`process_all_output`](Self::process_all_output), forwarding each
    /// freshly read PTY chunk with its stable `pane.id` to `on_chunk`.
    pub fn process_all_output_with_sink(&mut self, mut on_chunk: impl FnMut(usize, &[u8])) -> bool {
        let start = Instant::now();
        let mut changed = false;
        let mut backlog = false;
        let total: usize = self.tabs.iter().map(|t| t.pane_count()).sum();
        if total == 0 {
            return false;
        }
        let first = self.rr_next % total;
        self.rr_next = self.rr_next.wrapping_add(1);
        let mut idx = 0usize;
        // Two passes give the panes before `first` their turn too.
        for pass in 0..2 {
            for tab in &mut self.tabs {
                for pane in tab.panes_mut() {
                    let i = idx;
                    idx += 1;
                    let in_pass = if pass == 0 { i >= first } else { i < first };
                    if !in_pass {
                        continue;
                    }
                    let left = TOTAL_PARSE_BUDGET.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        // Out of time: remember panes that still have data queued.
                        // (conservative: it may turn out to be empty next pass)
                        backlog = true;
                        continue;
                    }
                    let pane_id = pane.id;
                    if pane.process_output_budget_with_sink(left.min(PANE_PARSE_BUDGET), |chunk| {
                        on_chunk(pane_id, chunk);
                    }) {
                        changed = true;
                    }
                    backlog |= pane.backlog;
                }
            }
            idx = 0;
        }
        self.backlog = backlog;
        changed
    }

    /// Output is still queued in some pane (the last pass ran out of budget);
    /// the event loop should come straight back instead of sleeping.
    pub fn has_backlog(&self) -> bool {
        self.backlog
    }

    /// Tell every terminal the theme colours so OSC 4 / 10 / 11 / 12 queries
    /// are answered truthfully. Short-circuits in O(1) when the theme colours
    /// have not changed, and caches them for automatic application to future panes.
    pub fn sync_theme_colors(&mut self, theme: &crate::config::Theme) {
        let rc = ReportedColors::from_theme(theme);
        if self.reported_colors == Some(rc) {
            return;
        }
        self.reported_colors = Some(rc);
        for tab in &mut self.tabs {
            for pane in tab.panes_mut() {
                rc.apply_to(&mut pane.terminal);
            }
        }
    }

    pub fn flush_all_responses(&mut self) {
        for tab in &mut self.tabs {
            for pane in tab.panes_mut() {
                pane.flush_responses();
            }
        }
    }

    /// Consume "input was dropped" flags from every pane (one toast, first
    /// wins); set when a pane's shell stopped reading input and writes had to
    /// be dropped at the pty's high-water mark.
    pub fn take_write_errors(&mut self) -> Option<String> {
        for tab in &mut self.tabs {
            for pane in tab.panes_mut() {
                if let Some(msg) = pane.pty.take_write_error() {
                    return Some(msg);
                }
            }
        }
        None
    }

    pub fn tab_bar_info(&self) -> Vec<(&str, bool)> {
        self.tabs.iter().enumerate().map(|(i, tab)| {
            (tab.display_title(), i == self.active_tab)
        }).collect()
    }

    /// Text rects of the visible panes: the split layout with the divider
    /// inset applied. Everything that maps cells to pixels uses these.
    pub fn pane_layouts(&self, area: PaneRect) -> Vec<(usize, PaneRect, bool)> {
        let mut l = self.active_tab().layouts(area);
        crate::window::tab::inset_at_dividers(&mut l, area, self.pane_inset);
        l
    }

    // Used by the audit suite; the app sizes panes via resize_to(content_area).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn resize_all(&mut self, cell_width: usize, cell_height: usize, width: u32, height: u32, tab_bar_height: usize) {
        let content_h = (height as usize).saturating_sub(tab_bar_height);
        let area = PaneRect { x: 0, y: tab_bar_height, width: width as usize, height: content_h };
        self.resize_to(cell_width, cell_height, area);
    }

    /// Size the active tab's panes immediately for `area` and defer inactive
    /// tabs via [`Tab::pending_area`] so live window/divider dragging never
    /// reflows hidden scrollback buffers synchronously. Deferred tabs are
    /// flushed automatically on tab switch or via [`Self::flush_pending_resize`].
    pub fn resize_to(&mut self, cell_width: usize, cell_height: usize, area: PaneRect) {
        self.last_area = area;
        self.last_cell = (cell_width, cell_height);
        let active = self.active_tab;
        let inset = self.pane_inset;

        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i == active {
                tab.resize_to(cell_width, cell_height, area, inset);
            } else {
                tab.pending_area = Some(area);
            }
        }
    }

    /// Apply any deferred resize on the currently active tab.
    pub fn flush_pending_resize(&mut self) {
        let (cw, ch) = self.last_cell;
        if cw == 0 || ch == 0 {
            return;
        }
        let inset = self.pane_inset;
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            if let Some(area) = tab.pending_area.take() {
                tab.resize_to(cw, ch, area, inset);
            }
        }
    }

    /// Apply any deferred resizes across every tab (e.g. after a resize drag
    /// settles or before saving/inspecting all tabs).
    #[allow(dead_code)]
    pub fn flush_all_pending_resizes(&mut self) {
        let (cw, ch) = self.last_cell;
        if cw == 0 || ch == 0 {
            return;
        }
        let inset = self.pane_inset;
        for tab in &mut self.tabs {
            if let Some(area) = tab.pending_area.take() {
                tab.resize_to(cw, ch, area, inset);
            }
        }
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    #[allow(dead_code)]
    pub fn pane_count(&self) -> usize {
        self.active_tab().pane_count()
    }

    pub fn get_proxy(&self) -> EventLoopProxy<()> {
        self.proxy.clone().expect("headless WindowManager has no event loop")
    }

    pub fn alloc_pane_id(&mut self) -> usize {
        self.alloc_id()
    }

    pub fn add_ssh_tab(&mut self, mut pane: Pane, title: &str) {
        pane.terminal.set_max_scrollback(self.scrollback_lines);
        if let Some(rc) = self.reported_colors {
            rc.apply_to(&mut pane.terminal);
        }
        let mut tab = Tab::new(pane);
        self.size_new_tab(&mut tab);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            self.push_auto_tab(tab);
        } else {
            tab.title = trimmed.to_string();
            tab.custom_title = true;
            self.tabs.push(tab);
            self.active_tab = self.tabs.len() - 1;
        }
    }

    pub fn close_tab_at(&mut self, idx: usize) -> bool {
        if idx >= self.tabs.len() {
            return false;
        }
        if self.tabs.len() <= 1 {
            return true;
        }
        self.tab_events.push(TabEvent::Closed(idx));
        self.tabs.remove(idx);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if self.active_tab > idx {
            self.active_tab -= 1;
        }
        self.flush_pending_resize();
        false
    }

    pub fn switch_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.active_tab = idx;
            self.flush_pending_resize();
        }
    }
}

#[cfg(test)]
mod tab_title_tests {
    use super::*;

    fn titles(wm: &WindowManager) -> Vec<&str> {
        wm.tabs.iter().map(|t| t.title.as_str()).collect()
    }

    fn three() -> WindowManager {
        let mut wm = WindowManager::headless(80, 24);
        wm.new_tab(80, 24);
        wm.new_tab(80, 24);
        wm
    }

    #[test]
    fn dragged_tab_keeps_its_title() {
        // Regression: move_tab used to renumber, so after a drag the bar still
        // read "Tab 1 | Tab 2 | Tab 3" and the reorder was invisible.
        let mut wm = three();
        assert_eq!(titles(&wm), ["Tab 1", "Tab 2", "Tab 3"]);
        assert!(wm.move_tab(2, 0));
        assert_eq!(titles(&wm), ["Tab 3", "Tab 1", "Tab 2"]);
        assert_eq!(wm.active_tab, 0, "the active tab follows its content");
        assert!(wm.move_tab(0, 1));
        assert_eq!(titles(&wm), ["Tab 1", "Tab 3", "Tab 2"]);
        assert!(!wm.move_tab(1, 1));
        assert!(!wm.move_tab(0, 9));
    }

    #[test]
    fn closing_does_not_relabel_and_new_tabs_fill_gaps() {
        let mut wm = three();
        wm.move_tab(2, 0); // Tab 3, Tab 1, Tab 2
        assert!(!wm.close_tab_at(1));
        assert_eq!(titles(&wm), ["Tab 3", "Tab 2"]);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 3", "Tab 2", "Tab 1"]);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 3", "Tab 2", "Tab 1", "Tab 4"]);
    }

    #[test]
    fn renamed_tabs_survive_moves_and_clearing_restores_an_auto_title() {
        let mut wm = three();
        wm.rename_tab(1, "  build  ");
        assert_eq!(titles(&wm), ["Tab 1", "build", "Tab 3"]);
        wm.move_tab(1, 2);
        assert_eq!(titles(&wm), ["Tab 1", "Tab 3", "build"]);
        wm.rename_tab(2, "   ");
        assert_eq!(titles(&wm), ["Tab 1", "Tab 3", "Tab 2"]);
        assert!(!wm.tabs[2].custom_title);
        // A custom title blocks only its exact string ("Tab 9"); the free
        // numbers are still handed out in order.
        let mut wm = three();
        wm.rename_tab(0, "Tab 9");
        wm.close_tab_at(2);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 9", "Tab 2", "Tab 1"]);
    }

    #[test]
    fn committing_an_untouched_rename_keeps_the_auto_title() {
        // Regression: the inline editor opens pre-filled with the automatic
        // title; committing it unchanged (Enter, or a click elsewhere) must
        // not mark the tab custom, or the next new tab is handed "Tab 1"
        // again and the bar shows two of them.
        let mut wm = WindowManager::headless(80, 24);
        wm.rename_tab(0, "Tab 1");
        assert!(!wm.tabs[0].custom_title);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 1", "Tab 2"]);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 1", "Tab 2", "Tab 3"]);
    }

    #[test]
    fn new_tabs_avoid_titles_held_by_custom_tabs() {
        // free_auto_title must consider every title the bar currently shows,
        // custom ones included, or an auto "Tab 1" appears next to a custom
        // "Tab 1" and nothing tells them apart.
        let mut wm = three();
        wm.rename_tab(0, "work");
        wm.rename_tab(0, "Tab 1");
        assert_eq!(titles(&wm), ["Tab 1", "Tab 2", "Tab 3"]);
        wm.close_tab_at(2);
        wm.new_tab(80, 24);
        assert_eq!(titles(&wm), ["Tab 1", "Tab 2", "Tab 3"]);
    }

    #[test]
    fn single_tab_rename() {
        let mut wm = WindowManager::headless(80, 24);
        wm.rename_tab(0, "日本語 tab");
        assert_eq!(titles(&wm), ["日本語 tab"]);
        wm.rename_tab(0, "");
        assert_eq!(titles(&wm), ["Tab 1"]);
    }
}

#[cfg(test)]
mod padding_tests {
    use super::*;
    use crate::window::tab::{inset_at_dividers, SplitDir};
    use crate::window::Padding;

    const CW: usize = 10;
    const CH: usize = 20;

    /// What `App::chrome_area_for` returns for a 1000 x 640 window with a
    /// 36 px tab bar and no docks.
    fn chrome() -> PaneRect {
        PaneRect { x: 0, y: 36, width: 1000, height: 604 }
    }

    #[test]
    fn padding_scales_and_shrinks_the_content_area() {
        let pad = Padding::from_logical(10.0, 6.0, false, 2.0);
        assert_eq!((pad.x, pad.y), (20, 12));
        let a = pad.apply(chrome(), CW, CH);
        assert_eq!(a, PaneRect { x: 20, y: 48, width: 960, height: 580 });
        // Zero padding is the old flush layout.
        assert_eq!(Padding::default().apply(chrome(), CW, CH), chrome());
        // A dock moves the padded area with it.
        let docked = PaneRect { x: 300, ..chrome() };
        assert_eq!(pad.apply(docked, CW, CH).x, 320);
    }

    #[test]
    fn padding_never_eats_the_last_cell() {
        let pad = Padding { x: 100, y: 100, balance: false };
        let tiny = PaneRect { x: 0, y: 30, width: 50, height: 40 };
        let a = pad.apply(tiny, CW, CH);
        assert!(a.width >= CW && a.height >= CH, "{a:?}");
        assert!(a.x >= tiny.x && a.right() <= tiny.right() && a.bottom() <= tiny.bottom());
    }

    #[test]
    fn balanced_padding_centres_the_grid() {
        let pad = Padding { x: 10, y: 6, balance: true };
        // 1000 - 20 = 980 = 98 cells exactly; 604 - 12 = 592 = 29 rows + 12 px.
        let a = pad.apply(chrome(), CW, CH);
        assert_eq!(a.width % CW, 0);
        assert_eq!(a.height % CH, 0);
        assert_eq!((a.x, a.width), (10, 980));
        assert_eq!((a.y, a.height), (36 + 6 + 6, 580));
        // Equal leftover on both sides.
        let c = chrome();
        assert_eq!(a.y - c.y, c.bottom() - a.bottom());
    }

    #[test]
    fn pixel_to_cell_skips_the_padding() {
        let mut wm = WindowManager::headless(80, 24);
        let pad = Padding { x: 20, y: 12, balance: false };
        let area = pad.apply(chrome(), CW, CH);
        wm.pane_inset = pad.split_inset();
        wm.resize_to(CW, CH, area);
        let (_, rect, _) = wm.pane_layouts(area)[0];
        assert_eq!((rect.x, rect.y), (20, 48));
        // First cell starts after the padding; the padding itself maps to cell 0.
        assert_eq!(rect.cell_at(20, 48, CW, CH), (0, 0));
        assert_eq!(rect.cell_at(5, 40, CW, CH), (0, 0));
        assert_eq!(rect.cell_at(20 + 3 * CW + 9, 48 + 2 * CH, CW, CH), (2, 3));
        let t = &wm.active_pane().terminal;
        assert_eq!((t.cols, t.rows), (96, 29));
    }

    #[test]
    fn split_panes_keep_text_clear_of_the_divider() {
        let mut wm = WindowManager::headless(80, 24);
        let area = PaneRect { x: 20, y: 48, width: 961, height: 580 };
        let p = Pane::scripted(wm.alloc_pane_id(), 80, 24);
        wm.active_tab_mut().split(SplitDir::Horizontal, p);
        let raw = wm.active_tab().layouts(area);
        wm.pane_inset = 10;
        wm.resize_to(CW, CH, area);
        let inset = wm.pane_layouts(area);
        let border = wm.active_tab().split_borders(area)[0].pos;
        // Outer edges stay on the area; divider edges move in by the inset.
        assert_eq!(inset[0].1.x, area.x);
        assert_eq!(inset[0].1.right() + 10, raw[0].1.right());
        assert_eq!(inset[1].1.x, raw[1].1.x + 10);
        assert_eq!(inset[1].1.right(), area.right());
        assert!(inset[0].1.right() + 10 <= border && inset[1].1.x >= border + 10);
        // Grids are sized for the inset rects.
        for (i, r, _) in &inset {
            assert_eq!(wm.active_tab().pane(*i).unwrap().terminal.cols, r.width / CW);
        }
        // Divider hit-testing still uses the raw split geometry.
        assert_eq!(wm.active_tab().border_at(area, border, 100, 4).map(|b| b.0), Some(0));
        // Every pixel of a slot (inset strip included) still belongs to its pane.
        assert_eq!(wm.active_tab().pane_at(area, raw[0].1.right() - 1, 100), Some(0));
        // Zoomed: one pane, no divider, no inset.
        wm.active_tab_mut().toggle_zoom();
        assert_eq!(wm.pane_layouts(area)[0].1, area);
    }

    #[test]
    fn inset_leaves_single_panes_and_tiny_panes_alone() {
        let area = PaneRect { x: 0, y: 0, width: 100, height: 50 };
        let mut one = vec![(0, area, true)];
        inset_at_dividers(&mut one, area, 8);
        assert_eq!(one[0].1, area);
        let mut two = vec![
            (0, PaneRect { x: 0, y: 0, width: 10, height: 50 }, true),
            (1, PaneRect { x: 11, y: 0, width: 89, height: 50 }, false),
        ];
        inset_at_dividers(&mut two, area, 8);
        assert_eq!(two[0].1.width, 2);
        inset_at_dividers(&mut two, area, 8);
        assert!(two[0].1.width >= 1);
    }

    #[test]
    fn lazy_inactive_tab_resize_flushes_on_switch() {
        let mut wm = WindowManager::headless(80, 24);
        wm.new_tab(80, 24);
        wm.new_tab(80, 24);
        // Active tab is 2; tabs 0 and 1 are inactive.
        assert_eq!(wm.active_tab, 2);

        let area = PaneRect { x: 0, y: 0, width: 120 * CW, height: 40 * CH };
        wm.resize_to(CW, CH, area);

        // Active tab resized immediately; inactive tabs deferred via pending_area.
        assert_eq!((wm.tabs[2].active_pane().terminal.cols, wm.tabs[2].active_pane().terminal.rows), (120, 40));
        assert!(wm.tabs[2].pending_area.is_none());
        assert_eq!(wm.tabs[0].pending_area, Some(area));
        assert_eq!(wm.tabs[1].pending_area, Some(area));
        assert_eq!((wm.tabs[0].active_pane().terminal.cols, wm.tabs[0].active_pane().terminal.rows), (80, 24));
        assert_eq!((wm.tabs[1].active_pane().terminal.cols, wm.tabs[1].active_pane().terminal.rows), (80, 24));

        // Switching to tab 0 flushes its deferred resize immediately.
        wm.switch_tab(0);
        assert!(wm.tabs[0].pending_area.is_none());
        assert_eq!((wm.tabs[0].active_pane().terminal.cols, wm.tabs[0].active_pane().terminal.rows), (120, 40));
        // Tab 1 is still deferred until visited or explicitly flushed.
        assert_eq!(wm.tabs[1].pending_area, Some(area));

        wm.next_tab(); // switches to tab 1
        assert!(wm.tabs[1].pending_area.is_none());
        assert_eq!((wm.tabs[1].active_pane().terminal.cols, wm.tabs[1].active_pane().terminal.rows), (120, 40));
    }

    #[test]
    fn new_tab_inherits_active_local_cwd() {
        let mut wm = WindowManager::headless(80, 24);
        wm.active_pane_mut().terminal.cwd = Some("/tmp/rift-project".to_string());
        wm.new_tab(80, 24);
        assert_eq!(wm.active_pane().terminal.cwd.as_deref(), Some("/tmp/rift-project"));
    }

    #[test]
    fn sync_theme_colors_applies_to_new_panes_and_dedups() {
        let mut wm = WindowManager::headless(80, 24);
        let theme = crate::config::Theme::catppuccin_mocha();
        wm.sync_theme_colors(&theme);
        // Repeated call is a fast no-op.
        wm.sync_theme_colors(&theme);
        // Newly created tab inherits the cached reported theme colors.
        wm.new_tab(80, 24);
        wm.active_pane_mut().feed(b"\x1b]10;?\x07");
        let reply = wm.active_pane().terminal.response_queue.first().expect("OSC 10 reply");
        let s = std::str::from_utf8(reply).unwrap();
        let expected = format!("rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}", theme.fg.0, theme.fg.0, theme.fg.1, theme.fg.1, theme.fg.2, theme.fg.2);
        assert!(s.contains(&expected), "got {s}, expected {expected}");
    }

    #[test]
    fn new_tab_and_ssh_tab_size_from_last_area_not_split_pane() {
        let mut wm = WindowManager::headless(80, 24);
        let area = PaneRect { x: 0, y: 0, width: 120 * CW, height: 40 * CH };
        wm.resize_to(CW, CH, area);
        let min = MinSize::from_cells(CW, CH);
        assert!(wm.split_active(SplitDir::Horizontal, area, min));
        wm.resize_to(CW, CH, area);
        let split_cols = wm.active_pane().terminal.cols;
        assert!(split_cols < 70, "expected split pane ~60 cols, got {split_cols}");

        // Opening a new tab while focused on a narrow split pane must size to full `last_area`.
        wm.new_tab(split_cols, 40);
        assert_eq!((wm.active_pane().terminal.cols, wm.active_pane().terminal.rows), (120, 40));
        assert_eq!(wm.active_pane().last_pixel_size(), (1200, 800));

        // Adding a tab via add_ssh_tab also sizes to full `last_area`.
        let small = Pane::scripted(wm.alloc_pane_id(), split_cols, 40);
        wm.add_ssh_tab(small, "prod");
        assert_eq!((wm.active_pane().terminal.cols, wm.active_pane().terminal.rows), (120, 40));
    }

    #[test]
    fn focus_pane_unzooms_and_resizes_and_refused_split_preserves_zoom() {
        let mut wm = WindowManager::headless(80, 24);
        let area = PaneRect { x: 0, y: 0, width: 60 * CW, height: 20 * CH };
        wm.pane_inset = 5;
        wm.resize_to(CW, CH, area);
        let min = MinSize::from_cells(CW, CH);
        assert!(wm.split_active(SplitDir::Horizontal, area, min));
        wm.resize_to(CW, CH, area);
        // Active pane is 1 (~29 cols). Zoom it -> fills full 60 cols.
        assert!(wm.active_tab_mut().toggle_zoom());
        wm.resize_to(CW, CH, area);
        assert_eq!(wm.active_pane().terminal.cols, 60);

        // Refused split (29 cols cannot split into two >=20-col panes): must NOT clear zoom!
        assert!(!wm.split_active(SplitDir::Horizontal, area, min));
        assert!(wm.active_tab().is_zoomed(), "refused split_active must keep zoom");

        // Refused split_pane_in on pane 0 must NOT clear zoom OR steal focus from pane 1!
        let p0_id = wm.active_tab().pane(0).unwrap().id;
        assert!(wm.split_pane_in(p0_id, SplitDir::Horizontal, area, min, None).is_none());
        assert!(wm.active_tab().is_zoomed(), "refused split_pane_in must keep zoom");
        assert_eq!(wm.active_tab().active, 1, "refused split_pane_in must keep active focus");

        // Refused resize_dir (no vertical divider) must NOT clear zoom!
        assert!(!wm.active_tab_mut().resize_dir(area, crate::window::tab::Direction::Up, min));
        assert!(wm.active_tab().is_zoomed(), "refused resize_dir must keep zoom");

        // Focusing pane 0 via focus_pane_uid while zoomed must unzoom AND resize both panes!
        assert!(wm.focus_pane_uid(p0_id));
        assert!(!wm.active_tab().is_zoomed());
        assert_eq!(wm.active_tab().active, 0);
        assert!(wm.active_tab().pane(0).unwrap().terminal.cols < 40);
        assert!(wm.active_tab().pane(1).unwrap().terminal.cols < 40);
    }

    #[test]
    fn split_pane_in_and_restore_layout_sync_geometry_and_pending_area() {
        let mut wm = WindowManager::headless(80, 24);
        let area = PaneRect { x: 0, y: 0, width: 100 * CW, height: 30 * CH };
        wm.resize_to(CW, CH, area);
        let min = MinSize::from_cells(CW, CH);

        // Active tab `split_pane_in` immediately resizes both panes.
        let p0 = wm.active_pane().id;
        assert!(wm.split_pane_in(p0, SplitDir::Horizontal, area, min, None).is_some());
        assert!(wm.active_tab().pane(0).unwrap().terminal.cols <= 50);
        assert!(wm.active_tab().pane(1).unwrap().terminal.cols <= 50);

        // Background tab `split_pane_in` marks `pending_area` and resizes on switch.
        wm.new_tab(80, 24); // tab 1 is now active; tab 0 is inactive
        let bg_p1 = wm.tabs[0].pane(1).unwrap().id;
        assert!(wm.split_pane_in(bg_p1, SplitDir::Vertical, area, min, None).is_some());
        assert_eq!(wm.tabs[0].pending_area, Some(area));
        wm.switch_tab(0);
        assert_eq!(wm.tabs[0].pending_area, None);
        assert!(wm.tabs[0].pane(1).unwrap().terminal.rows <= 15);
        assert!(wm.tabs[0].pane(2).unwrap().terminal.rows <= 15);

        // `restore_layout` syncs active tab immediately and schedules `pending_area` on inactive tab.
        let saved = PaneNode::Split {
            dir: SplitDir::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneNode::Leaf(None)),
            second: Box::new(PaneNode::Leaf(None)),
        };
        wm.new_tab(80, 24); // tab 2 (active)
        wm.new_tab(80, 24); // tab 3 (active)
        wm.restore_layout(2, &saved, 1); // inactive tab 2 -> deferred
        assert_eq!(wm.tabs[2].pending_area, Some(area));
        wm.restore_layout(3, &saved, 1); // active tab 3 -> immediate
        assert!(wm.tabs[3].pane(0).unwrap().terminal.cols <= 50);
        assert!(wm.tabs[3].pane(1).unwrap().terminal.cols <= 50);
        wm.switch_tab(2);
        assert!(wm.tabs[2].pane(0).unwrap().terminal.cols <= 50);
    }

    #[test]
    fn add_ssh_tab_sets_custom_title_when_non_empty_and_auto_when_empty() {
        let mut wm = WindowManager::headless(80, 24);
        let p1 = Pane::scripted(wm.alloc_pane_id(), 80, 24);
        wm.add_ssh_tab(p1, "  prod-ssh  ");
        assert_eq!(wm.active_tab().title, "prod-ssh");
        assert!(wm.active_tab().custom_title);

        let p2 = Pane::scripted(wm.alloc_pane_id(), 80, 24);
        wm.add_ssh_tab(p2, "   ");
        assert_eq!(wm.active_tab().title, "Tab 2");
        assert!(!wm.active_tab().custom_title);

        // `renumber_tabs` must preserve the named SSH tab's custom title.
        wm.renumber_tabs();
        assert_eq!(wm.tabs[1].title, "prod-ssh");
    }
}
