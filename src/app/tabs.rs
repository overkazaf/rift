//! Tab bar interaction: click / hover / "+" / close "×", scrollable overflow
//! chevrons, right-click tab context menu, drag-to-reorder, middle-click close,
//! inline rename (double-click), and consolidated tab activation.

use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;
use winit::event::KeyEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use super::mouse::MULTI_CLICK_MS;
use super::{shortcuts, App};
use crate::ui::context_menu::{self, TabMenuCmd};
use crate::ui::tabbar::{self, TabBarHit, TabBarViewport, TabEditor, TabHit};
use crate::ui::MenuAction;
use crate::window::manager::TabEvent;

/// Logical px the pointer must travel before a press becomes a tab drag.
const DRAG_THRESHOLD_LOGICAL: f64 = 6.0;
/// Auto-scroll step cadence while dragging a tab past a visible overflow edge.
const DRAG_AUTOSCROLL: Duration = Duration::from_millis(120);

fn drag_threshold(app: &App) -> usize {
    (DRAG_THRESHOLD_LOGICAL * app.win.scale_factor).round().max(4.0) as usize
}

#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    pub from_x: usize,
    /// Where the dragged tab is now.
    pub cur: usize,
    pub active: bool,
}

#[derive(Default)]
pub struct TabUi {
    pub hover: Option<TabHit>,
    /// Extended tab-bar hover including overflow scroll chevrons.
    pub bar_hover: Option<TabBarHit>,
    pub drag: Option<TabDrag>,
    last_click: Option<(Instant, usize)>,
    pub editor: Option<TabEditor>,
    /// Leftmost visible tab index when tabs overflow `MIN_TAB_COLS`.
    pub scroll_offset: usize,
    last_drag_scroll: Option<Instant>,
}

impl TabUi {
    /// Index of the tab being dragged (only once the drag has started).
    pub fn dragging(&self) -> Option<usize> {
        self.drag.filter(|d| d.active).map(|d| d.cur)
    }
}

/// Pixel width reserved on the right of the tab bar for the MCP connected-agent pill.
pub fn mcp_reserve_px(app: &App) -> usize {
    let clients = app.mcp.clients().min(u16::MAX as usize) as u16;
    tabbar::mcp_reserve_width(clients, app.win.renderer.cell_width())
}

pub fn bar_viewport(app: &App) -> Option<TabBarViewport> {
    let w = app.win.window.as_ref()?.inner_size().width as usize;
    Some(tabbar::layout_scrolled_with_reserve(
        w,
        app.win.wm.tab_count(),
        app.tab_bar_height(),
        mcp_reserve_px(app),
        app.win.renderer.cell_width(),
        app.win.mui.tabs.scroll_offset,
    ))
}

fn close_w(app: &App) -> usize {
    app.win.renderer.cell_width() * 2
}

fn hit_scrolled(app: &App, x: usize) -> Option<TabBarHit> {
    let vp = bar_viewport(app)?;
    tabbar::hit_test_scrolled(&vp, x, close_w(app), app.win.wm.tab_count() > 1)
}

fn to_tab_hit(h: TabBarHit) -> Option<TabHit> {
    match h {
        TabBarHit::Tab(i) => Some(TabHit::Tab(i)),
        TabBarHit::Close(i) => Some(TabHit::Close(i)),
        TabBarHit::Plus => Some(TabHit::Plus),
        TabBarHit::ScrollLeft | TabBarHit::ScrollRight => None,
    }
}

/// Maximum valid `scroll_offset` for `tab_count` given the current viewport
/// (`tab_count.saturating_sub(visible)`).
pub(crate) fn max_scroll_offset_for(tab_count: usize, vp: &TabBarViewport) -> usize {
    let visible = vp.visible_end.saturating_sub(vp.visible_start).max(1);
    tab_count.saturating_sub(visible)
}

fn max_scroll_offset(app: &App) -> usize {
    match bar_viewport(app) {
        Some(vp) => max_scroll_offset_for(app.win.wm.tab_count(), &vp),
        None => 0,
    }
}

/// Scroll overflowing tabs by `delta` steps (positive = right, negative = left).
/// Returns true if `scroll_offset` changed.
pub fn scroll_by(app: &mut App, delta: i32) -> bool {
    if delta == 0 {
        return false;
    }
    let max = max_scroll_offset(app);
    let old = app.win.mui.tabs.scroll_offset.min(max);
    let next = if delta > 0 {
        old.saturating_add(delta as usize).min(max)
    } else {
        old.saturating_sub(delta.unsigned_abs() as usize)
    };
    app.win.mui.tabs.scroll_offset = next;
    if next != old {
        app.request_redraw();
        true
    } else {
        false
    }
}

/// Keep the active tab scrolled into the visible viewport.
pub fn ensure_active_visible(app: &mut App) {
    let Some(w) = app.win.window.as_ref().map(|w| w.inner_size().width as usize) else { return };
    let tab_count = app.win.wm.tab_count();
    let active = app.win.wm.active_tab;
    let cw = app.win.renderer.cell_width();
    let reserve = mcp_reserve_px(app);
    tabbar::ensure_tab_visible_with_reserve(
        w,
        tab_count,
        active,
        cw,
        reserve,
        &mut app.win.mui.tabs.scroll_offset,
    );
}

// ── Mutations that keep outside indexes consistent ──────────────────────

/// Apply pending tab-list changes to the webview's tab index and the editor.
/// Returns true when anything changed.
pub fn sync_tab_events(app: &mut App) -> bool {
    let events = app.win.wm.take_tab_events();
    if events.is_empty() {
        return false;
    }
    for ev in events {
        match ev {
            TabEvent::Closed(c) => {
                app.win.blocks_ui.on_tab_closed(c);
                if let Some(t) = app.win.webview_tab {
                    match tabbar::remap_after_close(t, c) {
                        Some(n) => app.win.webview_tab = Some(n),
                        None => crate::network::browser::close(app),
                    }
                }
                if let Some(mut ed) = app.win.mui.tabs.editor.take() {
                    if let Some(n) = tabbar::remap_after_close(ed.idx, c) {
                        ed.idx = n;
                        app.win.mui.tabs.editor = Some(ed);
                    }
                }
            }
            TabEvent::Moved { from, to } => {
                app.win.blocks_ui.on_tab_moved(from, to);
                if let Some(t) = app.win.webview_tab {
                    app.win.webview_tab = Some(tabbar::remap_after_move(t, from, to));
                }
                if let Some(ed) = app.win.mui.tabs.editor.as_mut() {
                    ed.idx = tabbar::remap_after_move(ed.idx, from, to);
                }
            }
        }
    }
    app.win.mui.tabs.hover = None;
    app.win.mui.tabs.bar_hover = None;
    app.win.renderer.set_tab_bar_hover(None);
    ensure_active_visible(app);
    shortcuts::sync_webview_for_tab(app);
    super::overlays::sync_active_context_to_tools(app);
    app.update_title();
    app.request_redraw();
    true
}

/// Consolidated tab activation entry point: clears selection & IME, resets
/// scrollbar, sends DECSET 1004 focus out/in, flushes lazy resize, ensures
/// tab visibility in the scrolled bar, syncs webview & active CWD, updates title.
pub fn activate_tab(app: &mut App, idx: usize) {
    if idx >= app.win.wm.tab_count() {
        return;
    }
    let old = app.win.wm.active_tab;
    if idx != old {
        // Leaving old tab's active pane: notify focus-out (DECSET 1004).
        if let Some(p) = app.win.wm.tabs.get_mut(old).and_then(|t| {
            let a = t.active;
            t.pane_mut(a)
        }) {
            if p.terminal.focus_reporting {
                p.write(b"\x1b[O");
            }
        }
        super::mouse::clear_selection(app);
        app.win.blocks_ui.clear_interaction();
        app.win.mui.scrollbar.drag = None;
        app.win.mui.scrollbar.reset();
        app.win.mouse_tracker.reset();
        super::overlays::clear_ime(app);
        app.win.wm.switch_tab(idx);
        // Entering new tab's active pane: notify focus-in (DECSET 1004).
        let new_pane = app.win.wm.active_pane_mut();
        if new_pane.terminal.focus_reporting {
            new_pane.write(b"\x1b[I");
        }
    }
    ensure_active_visible(app);
    shortcuts::sync_webview_for_tab(app);
    super::overlays::sync_active_context_to_tools(app);
    app.update_title();
    app.request_redraw();
}

/// User-facing close-tab policy: closes the whole tab `idx`, confirming ONLY
/// when any pane in that tab has a running foreground job, SSH session, or
/// active supervised agent (or closing the window if it is the last tab).
pub fn request_close_tab(app: &mut App, idx: usize) {
    if idx >= app.win.wm.tab_count() {
        return;
    }
    if app.win.wm.tab_count() <= 1 {
        super::window_ops::request_close(app, app.win.id, true, false);
        return;
    }
    let running = super::window_ops::tab_running_processes(&app.win.wm.tabs[idx], &app.agents);
    if running > 0 {
        crate::ui::confirm::show_close_tab(app, idx);
        app.request_redraw();
    } else {
        close_tab(app, idx);
    }
}

/// Actually close tab `idx` without re-confirming.
pub(crate) fn close_tab(app: &mut App, idx: usize) {
    if app.win.wm.tab_count() <= 1 || idx >= app.win.wm.tab_count() {
        return;
    }
    super::mouse::clear_selection(app);
    app.win.blocks_ui.clear_interaction();
    app.win.mui.scrollbar.drag = None;
    app.win.mui.scrollbar.reset();
    app.win.mouse_tracker.reset();
    super::overlays::clear_ime(app);
    app.win.wm.close_tab_at(idx);
    sync_tab_events(app);
    app.update_title();
    app.request_redraw();
}

// ── Mouse ───────────────────────────────────────────────────────────────

/// Left press inside the tab bar.
pub fn press(app: &mut App, event_loop: &ActiveEventLoop) {
    let x = app.win.cursor_x;
    match hit_scrolled(app, x) {
        Some(TabBarHit::ScrollLeft) => {
            app.win.mui.tabs.scroll_offset = app.win.mui.tabs.scroll_offset.saturating_sub(1);
        }
        Some(TabBarHit::ScrollRight) => {
            let max = max_scroll_offset(app);
            app.win.mui.tabs.scroll_offset = (app.win.mui.tabs.scroll_offset + 1).min(max);
        }
        Some(TabBarHit::Plus) => {
            shortcuts::handle_menu_action(app, MenuAction::NewTab, event_loop);
        }
        Some(TabBarHit::Close(i)) => request_close_tab(app, i),
        Some(TabBarHit::Tab(i)) => {
            let now = Instant::now();
            let double = matches!(
                app.win.mui.tabs.last_click,
                Some((t, j)) if j == i && now.duration_since(t).as_millis() <= MULTI_CLICK_MS
            );
            if double {
                app.win.mui.tabs.last_click = None;
                app.win.mui.tabs.drag = None;
                start_edit(app, i);
                return;
            }
            app.win.mui.tabs.last_click = Some((now, i));
            activate_tab(app, i);
            app.win.mui.tabs.drag = Some(TabDrag { from_x: x, cur: i, active: false });
        }
        None => {}
    }
    app.request_redraw();
}

/// Middle click in the tab bar closes the tab under the pointer.
pub fn middle_click(app: &mut App) {
    let x = app.win.cursor_x;
    if let Some(TabBarHit::Tab(i) | TabBarHit::Close(i)) = hit_scrolled(app, x) {
        request_close_tab(app, i);
    }
}

/// Right click in the tab bar opens the tab context menu for the hovered tab.
pub fn right_click(app: &mut App) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let Some(vp) = bar_viewport(app) else { return };
    let Some(idx) = tabbar::right_click_tab(&vp, x) else { return };
    let items = context_menu::build_tab_items(idx, app.win.wm.tab_count(), &app.keymap);
    app.win.tab_menu.open(x, y, items);
    app.request_redraw();
}

/// Dismiss tab context menu if open.
pub fn dismiss_tab_menu(app: &mut App) -> bool {
    if app.win.tab_menu.visible {
        app.win.tab_menu.close();
        app.request_redraw();
        true
    } else {
        false
    }
}

fn win_size(app: &App) -> (usize, usize) {
    app.win.window.as_ref().map_or((800, 600), |w| {
        let s = w.inner_size();
        (s.width as usize, s.height as usize)
    })
}

/// Left click while the tab context menu is visible.
pub fn handle_tab_menu_press(app: &mut App, event_loop: &ActiveEventLoop) -> bool {
    if !app.win.tab_menu.visible {
        return false;
    }
    let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let (ww, wh) = win_size(app);
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    match app.win.tab_menu.item_at(x, y, cw, ch, ww, wh) {
        Some(i) => {
            if let Some(cmd) = app.win.tab_menu.command(i) {
                app.win.tab_menu.close();
                run_tab_menu_cmd(app, cmd, event_loop);
            }
        }
        None => {
            if !app.win.tab_menu.contains(x, y, cw, ch, ww, wh) {
                app.win.tab_menu.close();
            }
        }
    }
    app.request_redraw();
    true
}

/// Cursor motion while the tab context menu is visible.
pub fn handle_tab_menu_move(app: &mut App) -> bool {
    if !app.win.tab_menu.visible {
        return false;
    }
    let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let (ww, wh) = win_size(app);
    let item = app.win.tab_menu.item_at(app.win.cursor_x, app.win.cursor_y, cw, ch, ww, wh);
    if app.win.tab_menu.hover(item) {
        app.request_redraw();
    }
    true
}

/// Keyboard navigation for the tab context menu.
pub fn handle_tab_menu_key(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    let shift = app.win.modifiers.shift_key();
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => app.win.tab_menu.close(),
        Key::Named(NamedKey::Tab) => app.win.tab_menu.step_tab(shift),
        Key::Named(NamedKey::ArrowDown) => app.win.tab_menu.move_sel(1),
        Key::Named(NamedKey::ArrowUp) => app.win.tab_menu.move_sel(-1),
        Key::Named(NamedKey::Home) => app.win.tab_menu.select_edge(false),
        Key::Named(NamedKey::End) => app.win.tab_menu.select_edge(true),
        Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
            if let Some(cmd) = app.win.tab_menu.sel.and_then(|i| app.win.tab_menu.command(i)) {
                app.win.tab_menu.close();
                run_tab_menu_cmd(app, cmd, event_loop);
            }
        }
        _ => {}
    }
    app.request_redraw();
    true
}

fn run_tab_menu_cmd(app: &mut App, cmd: TabMenuCmd, event_loop: &ActiveEventLoop) {
    match cmd {
        TabMenuCmd::Rename(idx) => start_edit(app, idx),
        TabMenuCmd::Duplicate(idx) => {
            if idx < app.win.wm.tab_count() {
                activate_tab(app, idx);
                let (c, r) = shortcuts::full_tab_size(app);
                app.win.wm.new_tab(c, r);
                let new_idx = app.win.wm.active_tab;
                activate_tab(app, new_idx);
                shortcuts::resize_from_window(app);
            }
        }
        TabMenuCmd::Close(idx) => request_close_tab(app, idx),
        TabMenuCmd::CloseOthers(keep) => {
            if keep < app.win.wm.tab_count() {
                activate_tab(app, keep);
                let mut cur_keep = keep;
                for i in (0..app.win.wm.tab_count()).rev() {
                    if i == cur_keep {
                        continue;
                    }
                    if super::window_ops::tab_running_processes(&app.win.wm.tabs[i], &app.agents) == 0 {
                        close_tab(app, i);
                        if i < cur_keep {
                            cur_keep -= 1;
                        }
                    }
                }
                activate_tab(app, cur_keep);
            }
        }
        TabMenuCmd::CloseToRight(idx) => {
            for i in ((idx + 1)..app.win.wm.tab_count()).rev() {
                if super::window_ops::tab_running_processes(&app.win.wm.tabs[i], &app.agents) == 0 {
                    close_tab(app, i);
                }
            }
            ensure_active_visible(app);
        }
        TabMenuCmd::MoveToNewWindow(idx) => {
            if app.win.wm.tab_count() <= 1 || idx >= app.win.wm.tab_count() {
                return;
            }
            use crate::window::pane::PtyKind;
            let pane = app.win.wm.tabs[idx].active_pane();
            let cwd = match pane.pty {
                PtyKind::Local(_) | PtyKind::Inert => pane.terminal.cwd.clone(),
                PtyKind::Ssh(_) => None,
            };
            let orig_win = app.win.id;
            let running = super::window_ops::tab_running_processes(&app.win.wm.tabs[idx], &app.agents);
            let opened = super::window_ops::open_window(
                app,
                event_loop,
                super::window_ops::OpenSpec { cwd, ..Default::default() },
            );
            if opened.is_some() {
                if running > 0 {
                    // Never silently kill running jobs: confirm in the original window.
                    app.focus_window(orig_win);
                    request_close_tab(app, idx);
                } else {
                    close_tab(app, idx);
                }
            }
        }
    }
    app.request_redraw();
}

/// Pointer motion: hover tracking and drag-reorder. Returns true while a
/// tab press is in progress (the motion belongs to the tab bar).
pub fn on_cursor_moved(app: &mut App) -> bool {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);

    if let Some(mut d) = app.win.mui.tabs.drag {
        if !d.active && x.abs_diff(d.from_x) >= drag_threshold(app) {
            d.active = true;
        }
        if d.active {
            if let Some(vp) = bar_viewport(app) {
                let n = app.win.wm.tab_count();
                let max_scroll = max_scroll_offset_for(n, &vp);
                let now = Instant::now();
                let can_step = app
                    .win
                    .mui
                    .tabs
                    .last_drag_scroll
                    .is_none_or(|t| now.duration_since(t) >= DRAG_AUTOSCROLL);
                let first_x0 = vp.tabs.first().map(|&(_, (a, _))| a).unwrap_or(0);
                let last_x1 = vp.tabs.last().map(|&(_, (_, b))| b).unwrap_or(0);

                // Auto-scroll overflowed tab bar when dragging past either visible edge.
                let mut target = if x < first_x0 && vp.visible_start > 0 {
                    if can_step {
                        app.win.mui.tabs.last_drag_scroll = Some(now);
                        let next_off = vp.visible_start.saturating_sub(1);
                        app.win.mui.tabs.scroll_offset = next_off;
                        next_off
                    } else {
                        vp.visible_start
                    }
                } else if x >= last_x1 && vp.visible_end < n {
                    if can_step {
                        app.win.mui.tabs.last_drag_scroll = Some(now);
                        let next_off = (vp.scroll_offset + 1).min(max_scroll);
                        app.win.mui.tabs.scroll_offset = next_off;
                        let vis = vp.visible_end.saturating_sub(vp.visible_start).max(1);
                        (next_off + vis - 1).min(n.saturating_sub(1))
                    } else {
                        vp.visible_end.saturating_sub(1)
                    }
                } else {
                    app.win.mui.tabs.last_drag_scroll = None;
                    vp.tabs
                        .iter()
                        .find(|&&(_, (a, b))| x >= a && x < b)
                        .map(|&(idx, _)| idx)
                        .unwrap_or_else(|| {
                            if x < first_x0 {
                                vp.visible_start
                            } else {
                                vp.tabs.last().map_or(d.cur, |&(last, _)| last)
                            }
                        })
                };
                target = target.min(n.saturating_sub(1));
                if target != d.cur && app.win.wm.move_tab(d.cur, target) {
                    d.cur = target;
                    sync_tab_events(app);
                }
            }
            app.win.mui.tabs.hover = Some(TabHit::Tab(d.cur));
            app.win.mui.tabs.bar_hover = Some(TabBarHit::Tab(d.cur));
            app.win.renderer.set_tab_bar_hover(app.win.mui.tabs.bar_hover);
            app.request_redraw();
        }
        app.win.mui.tabs.drag = Some(d);
        return true;
    }

    let raw_hover = if y < app.tab_bar_height() {
        hit_scrolled(app, x)
    } else {
        None
    };
    let new = raw_hover.and_then(to_tab_hit);
    if new != app.win.mui.tabs.hover || raw_hover != app.win.mui.tabs.bar_hover {
        app.win.mui.tabs.hover = new;
        app.win.mui.tabs.bar_hover = raw_hover;
        app.win.renderer.set_tab_bar_hover(raw_hover);
        app.request_redraw();
    }
    false
}

/// Left button released: ends a tab drag. True when one was in progress.
pub fn end_drag(app: &mut App) -> bool {
    app.win.mui.tabs.last_drag_scroll = None;
    let was = app.win.mui.tabs.drag.take().is_some();
    if was {
        app.request_redraw();
    }
    was
}

// ── Rename ──────────────────────────────────────────────────────────────

pub fn start_edit(app: &mut App, idx: usize) {
    let Some(tab) = app.win.wm.tabs.get(idx) else { return };
    app.win.mui.tabs.editor = Some(TabEditor::new(idx, &tab.title));
    if let (Some(vp), Some(w)) = (bar_viewport(app), app.win.window.as_ref()) {
        if let Some(&(_, slot)) = vp.tabs.iter().find(|&&(i, _)| i == idx) {
            let (x, y, fw, fh) = tabbar::editor_rect(slot, app.tab_bar_height());
            app.win.ime_area = None;
            w.set_ime_cursor_area(
                winit::dpi::PhysicalPosition::new(x as i32, y as i32),
                winit::dpi::PhysicalSize::new(fw.max(1) as u32, fh.max(1) as u32),
            );
        }
    }
    app.request_redraw();
}

pub fn commit_edit(app: &mut App) {
    if let Some(ed) = app.win.mui.tabs.editor.take() {
        app.win.wm.rename_tab(ed.idx, &ed.text);
        super::overlays::clear_ime(app);
        app.update_title();
        app.request_redraw();
    }
}

pub fn cancel_edit(app: &mut App) {
    if app.win.mui.tabs.editor.take().is_some() {
        super::overlays::clear_ime(app);
        app.request_redraw();
    }
}

/// Compute character caret position inside an inline tab rename field for
/// click pixel `px`, matching `tabbar::render_editor`'s horizontal layout.
pub(crate) fn editor_caret_for_x(text: &str, click_x: usize, field_x: usize, cw: usize) -> usize {
    const PAD: usize = 6;
    let cw = cw.max(1);
    let tx = field_x + PAD;
    if click_x <= tx {
        return 0;
    }
    let rel = click_x - tx;
    let mut px = 0usize;
    for (idx, c) in text.chars().enumerate() {
        let w = c.width().unwrap_or(0).max(1) * cw;
        if rel < px + w / 2 {
            return idx;
        }
        px += w;
    }
    text.chars().count()
}

/// Pure hit-test + caret positioning for a press while a tab rename editor is open.
/// Returns `true` when the press landed inside `editor_rect` (consumed, caret placed)
/// and `false` when outside (caller should commit and forward the click).
pub(crate) fn handle_editor_press_in_rect(
    ed: &mut TabEditor,
    rect: (usize, usize, usize, usize),
    px: usize,
    py: usize,
    cw: usize,
) -> bool {
    let (x, y, w, h) = rect;
    let inside = px >= x && px < x + w && py >= y && py < y + h;
    if inside {
        ed.all = false;
        ed.caret = editor_caret_for_x(&ed.text, px, x, cw);
        true
    } else {
        false
    }
}

/// Handles a press while an inline tab rename editor is open.
/// Returns `true` when the click landed INSIDE the editor (consumed + caret
/// positioned so it never falls through to close/drag the tab); returns `false`
/// when no editor is open or the click landed outside (committing the rename).
pub fn press_outside_editor(app: &mut App) -> bool {
    let Some(ed_idx) = app.win.mui.tabs.editor.as_ref().map(|e| e.idx) else {
        return false;
    };
    let rect = bar_viewport(app)
        .and_then(|vp| vp.tabs.iter().find(|&&(i, _)| i == ed_idx).map(|&(_, slot)| slot))
        .map(|slot| tabbar::editor_rect(slot, app.tab_bar_height()));
    let (px, py) = (app.win.cursor_x, app.win.cursor_y);
    let cw = app.win.renderer.cell_width();
    if let Some(rect) = rect {
        if let Some(ed) = app.win.mui.tabs.editor.as_mut() {
            if handle_editor_press_in_rect(ed, rect, px, py, cw) {
                app.request_redraw();
                return true;
            }
        }
    }
    commit_edit(app);
    false
}

/// Insert committed IME text into the rename field. False when not editing.
pub fn insert_text(app: &mut App, text: &str) -> bool {
    match app.win.mui.tabs.editor.as_mut() {
        Some(ed) => {
            ed.insert_str(text);
            app.request_redraw();
            true
        }
        None => false,
    }
}

/// Key handling while renaming (consumes every key).
pub fn handle_key(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let primary = if cfg!(target_os = "macos") {
        m.super_key() && !m.control_key()
    } else {
        m.control_key() && !m.super_key()
    };
    let Some(ed) = app.win.mui.tabs.editor.as_mut() else { return false };
    if primary {
        if let Some(ch) = super::overlays::shortcut_key_char(event) {
            match ch.as_str() {
                "v" => {
                    if let Some(text) = crate::window::selection::paste_from_clipboard() {
                        ed.insert_str(&crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false));
                    }
                }
                "a" => ed.select_all(),
                "c" => crate::window::selection::copy_to_clipboard(&ed.text),
                "x" => {
                    crate::window::selection::copy_to_clipboard(&ed.text);
                    ed.select_all();
                    ed.backspace();
                }
                _ => {}
            }
            app.request_redraw();
            return true;
        }
        return true;
    }
    match &event.logical_key {
        Key::Named(NamedKey::Enter) => {
            commit_edit(app);
            return true;
        }
        Key::Named(NamedKey::Escape) => {
            cancel_edit(app);
            return true;
        }
        Key::Named(NamedKey::Backspace) => ed.backspace(),
        Key::Named(NamedKey::Delete) => ed.delete(),
        Key::Named(NamedKey::ArrowLeft) => ed.left(),
        Key::Named(NamedKey::ArrowRight) => ed.right(),
        Key::Named(NamedKey::Home) => ed.home(),
        Key::Named(NamedKey::End) => ed.end(),
        Key::Named(NamedKey::Space) if !m.super_key() && !m.control_key() => ed.insert_str(" "),
        Key::Character(s) if !m.control_key() && !m.super_key() => ed.insert_str(s),
        _ => {}
    }
    app.request_redraw();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_inside_editor_consumes_click_and_positions_caret() {
        let mut ed = TabEditor::new(0, "hello");
        assert!(ed.all);
        let rect = tabbar::editor_rect((0, 200), 34); // (6, 4, 188, 26)
        // Click inside editor at ~2 chars from text origin (field_x=6, pad=6 -> tx=12; cw=10 -> x=33 -> caret=2)
        assert!(handle_editor_press_in_rect(&mut ed, rect, 33, 12, 10));
        assert!(!ed.all);
        assert_eq!(ed.caret, 2);

        // Click on the far right (overlapping where the tab's close zone would be) is STILL consumed!
        assert!(handle_editor_press_in_rect(&mut ed, rect, rect.0 + rect.2 - 1, 12, 10));
        assert_eq!(ed.caret, 5);

        // Click outside editor returns false (caller commits edit and proceeds).
        assert!(!handle_editor_press_in_rect(&mut ed, rect, 250, 12, 10));
        assert!(!handle_editor_press_in_rect(&mut ed, rect, 30, 50, 10));
    }

    #[test]
    fn cjk_caret_positioning_uses_display_width() {
        // "中文a": '中' (2*10=20px), '文' (20px), 'a' (10px), tx = 6 + 6 = 12
        assert_eq!(editor_caret_for_x("中文a", 12, 6, 10), 0);
        assert_eq!(editor_caret_for_x("中文a", 25, 6, 10), 1); // past half of '中' (12+10=22)
        assert_eq!(editor_caret_for_x("中文a", 45, 6, 10), 2); // past half of '文' (32+10=42)
        assert_eq!(editor_caret_for_x("中文a", 80, 6, 10), 3);
    }

    #[test]
    fn scroll_right_cap_stops_at_tab_count_minus_visible() {
        // 10 tabs, 600px wide, 34px plus, 10px cell_w -> overflowing viewport
        let vp = tabbar::layout_scrolled(600, 10, 34, 10, 0);
        let vis = vp.visible_end - vp.visible_start;
        assert!(vis < 10);
        assert_eq!(max_scroll_offset_for(10, &vp), 10 - vis);
        // Non-overflowing: max scroll offset is 0
        let vp_fit = tabbar::layout_scrolled(1200, 3, 34, 10, 0);
        assert_eq!(max_scroll_offset_for(3, &vp_fit), 0);
    }

    #[test]
    fn mcp_reserve_aligns_plus_hit_test_and_scroll_visibility() {
        let cw = 10;
        let reserve = tabbar::mcp_reserve_width(2, cw);
        assert!(reserve > 0);
        let vp = tabbar::layout_scrolled_with_reserve(800, 8, 36, reserve, cw, 0);
        assert_eq!(vp.plus.1, 800 - reserve, "+ button must stop to the left of MCP pill");
        // Clicking inside the reserved MCP pill zone must NOT trigger Plus.
        assert_eq!(tabbar::hit_test_scrolled(&vp, vp.plus.1 + 4, cw * 2, true), None);
        assert_eq!(
            tabbar::hit_test_scrolled(&vp, vp.plus.0 + 2, cw * 2, true),
            Some(TabBarHit::Plus)
        );

        let mut scroll_offset = 0;
        tabbar::ensure_tab_visible_with_reserve(800, 8, 7, cw, reserve, &mut scroll_offset);
        let vp_after = tabbar::layout_scrolled_with_reserve(800, 8, 36, reserve, cw, scroll_offset);
        assert!(
            7 >= vp_after.visible_start && 7 < vp_after.visible_end,
            "active tab 7 must scroll into view with MCP reserve: {vp_after:?}"
        );
    }
}
