//! Right-click context menu: item model, layout, hit-testing, keyboard
//! navigation and software rendering. Execution of the chosen command lives
//! in `app::mouse` so this module stays free of app state.

use crate::app::keymap::{Action, ExtendedAction, Keymap};
use crate::config::Theme;
use crate::renderer::font::FontManager;
use crate::ui::kit::{Ctx, Rect as KitRect, Tokens};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuCmd {
    Copy,
    Paste,
    SelectAll,
    ClearBuffer,
    SplitRight,
    SplitDown,
    ZoomPane,
    ClosePane,
    OpenLink(String),
    CopyLink(String),
    SearchWeb,
    AskAi,
}

/// Commands for the tab bar right-click context menu.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabMenuCmd {
    Rename(usize),
    Duplicate(usize),
    Close(usize),
    CloseOthers(usize),
    CloseToRight(usize),
    MoveToNewWindow(usize),
}

#[derive(Clone, Debug)]
pub struct MenuRow<C> {
    pub label: String,
    pub hint: String,
    /// `None` makes this row a separator.
    pub cmd: Option<C>,
    pub enabled: bool,
}

impl<C> MenuRow<C> {
    fn new(label: &str, hint: &str, cmd: C, enabled: bool) -> Self {
        Self { label: label.into(), hint: hint.into(), cmd: Some(cmd), enabled }
    }

    fn sep() -> Self {
        Self { label: String::new(), hint: String::new(), cmd: None, enabled: false }
    }

    pub fn is_separator(&self) -> bool {
        self.cmd.is_none()
    }

    fn selectable(&self) -> bool {
        self.cmd.is_some() && self.enabled
    }
}

pub type Item = MenuRow<MenuCmd>;
#[allow(dead_code)]
pub type TabMenuItem = MenuRow<TabMenuCmd>;

fn pane_fixed_hint(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

/// Items for the pane context menu using live platform & user-overridden
/// shortcut labels from `keymap`.
pub fn build_items_with_keymap(
    has_selection: bool,
    link: Option<&str>,
    zoomed: bool,
    keymap: &Keymap,
) -> Vec<Item> {
    build_items_with_keymap_ex(has_selection, link, zoomed, true, keymap)
}

/// Extended builder that also disables `Zoom Pane` on single-pane tabs.
pub fn build_items_with_keymap_ex(
    has_selection: bool,
    link: Option<&str>,
    zoomed: bool,
    can_zoom: bool,
    keymap: &Keymap,
) -> Vec<Item> {
    let mut v = vec![
        Item::new("Copy", &keymap.label_for(Action::Copy), MenuCmd::Copy, has_selection),
        Item::new("Paste", &keymap.label_for(Action::Paste), MenuCmd::Paste, true),
        Item::new("Select All", &keymap.label_for(Action::SelectAll), MenuCmd::SelectAll, true),
        Item::new("Clear Buffer", &keymap.label_for_extended(ExtendedAction::ClearBuffer), MenuCmd::ClearBuffer, true),
        Item::sep(),
        Item::new("Split Right", &keymap.label_for(Action::SplitRight), MenuCmd::SplitRight, true),
        Item::new("Split Down", &keymap.label_for(Action::SplitDown), MenuCmd::SplitDown, true),
        Item::new(
            if zoomed { "Unzoom Pane" } else { "Zoom Pane" },
            pane_fixed_hint("Cmd+Shift+Enter", "Super+Shift+Enter"),
            MenuCmd::ZoomPane,
            zoomed || can_zoom,
        ),
        Item::new("Close Pane", pane_fixed_hint("Cmd+W", "Super+W"), MenuCmd::ClosePane, true),
    ];
    if let Some(url) = link {
        v.push(Item::sep());
        v.push(Item::new("Open Link in Browser", "", MenuCmd::OpenLink(url.to_string()), true));
        v.push(Item::new("Copy Link", "", MenuCmd::CopyLink(url.to_string()), true));
    }
    v.push(Item::sep());
    v.push(Item::new("Search Selection on Web", "", MenuCmd::SearchWeb, has_selection));
    v.push(Item::new("Ask AI about Selection", "", MenuCmd::AskAi, has_selection));
    v
}

/// Items for the pane context menu (default keymap).
#[allow(dead_code)]
pub fn build_items(has_selection: bool, link: Option<&str>, zoomed: bool) -> Vec<Item> {
    build_items_with_keymap(has_selection, link, zoomed, &Keymap::default())
}

/// Items for the tab bar right-click context menu.
#[allow(dead_code)]
pub fn build_tab_items(tab_idx: usize, tab_count: usize, keymap: &Keymap) -> Vec<TabMenuItem> {
    let multi = tab_count > 1;
    let has_right = tab_idx + 1 < tab_count;
    vec![
        TabMenuItem::new("Rename Tab", "", TabMenuCmd::Rename(tab_idx), true),
        TabMenuItem::new("Duplicate Tab", "", TabMenuCmd::Duplicate(tab_idx), true),
        TabMenuItem::new("Move Tab to New Window", "", TabMenuCmd::MoveToNewWindow(tab_idx), multi),
        TabMenuItem::sep(),
        TabMenuItem::new("Close Tab", &keymap.label_for(Action::CloseTab), TabMenuCmd::Close(tab_idx), multi),
        TabMenuItem::new("Close Other Tabs", "", TabMenuCmd::CloseOthers(tab_idx), multi),
        TabMenuItem::new("Close Tabs to Right", "", TabMenuCmd::CloseToRight(tab_idx), has_right),
    ]
}

/// Pixel rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn contains(&self, px: usize, py: usize) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

pub struct PopupMenu<C> {
    pub visible: bool,
    anchor: (usize, usize),
    items: Vec<MenuRow<C>>,
    /// Highlighted row (hover or keyboard).
    pub sel: Option<usize>,
    /// First visible row index when the menu overflows a short window.
    scroll: usize,
}

impl<C> Default for PopupMenu<C> {
    fn default() -> Self {
        Self { visible: false, anchor: (0, 0), items: Vec::new(), sel: None, scroll: 0 }
    }
}

pub type ContextMenu = PopupMenu<MenuCmd>;
#[allow(dead_code)]
pub type TabContextMenu = PopupMenu<TabMenuCmd>;

const PAD_X: usize = 12;
const PAD_Y: usize = 6;

impl<C: Clone> PopupMenu<C> {
    pub fn open(&mut self, x: usize, y: usize, items: Vec<MenuRow<C>>) {
        self.anchor = (x, y);
        self.items = items;
        self.sel = None;
        self.scroll = 0;
        self.visible = true;
    }

    pub fn close(&mut self) {
        self.visible = false;
        self.items.clear();
        self.sel = None;
        self.scroll = 0;
    }

    /// Scroll the menu vertically on short windows (`delta_lines > 0` scrolls up).
    pub fn handle_wheel(&mut self, delta_lines: i32) {
        if !self.visible || delta_lines == 0 || self.items.is_empty() {
            return;
        }
        if delta_lines > 0 {
            self.scroll = self.scroll.saturating_sub(delta_lines as usize);
        } else {
            self.scroll = (self.scroll + delta_lines.unsigned_abs() as usize).min(self.items.len().saturating_sub(1));
        }
    }

    /// Tab / Shift+Tab navigation across selectable items.
    pub fn step_tab(&mut self, shift: bool) {
        self.move_sel(if shift { -1 } else { 1 });
    }

    #[cfg(test)]
    pub fn items(&self) -> &[MenuRow<C>] {
        &self.items
    }

    fn item_h(ch: usize) -> usize {
        ch + 8
    }

    fn sep_h() -> usize {
        9
    }

    fn row_h(&self, i: usize, ch: usize) -> usize {
        if self.items[i].is_separator() { Self::sep_h() } else { Self::item_h(ch) }
    }

    /// Menu rectangle, kept inside the window (flips left/up near edges).
    pub fn rect(&self, cw: usize, ch: usize, win_w: usize, win_h: usize) -> Rect {
        let cols = self
            .items
            .iter()
            .map(|it| {
                let hint = if it.hint.is_empty() { 0 } else { crate::ui::tabbar::text_cols(&it.hint) + 3 };
                crate::ui::tabbar::text_cols(&it.label) + hint
            })
            .max()
            .unwrap_or(8);
        let w = (cols * cw + 2 * PAD_X).min(win_w);
        let h = (0..self.items.len()).map(|i| self.row_h(i, ch)).sum::<usize>() + 2 * PAD_Y;
        let h = h.min(win_h);
        let (ax, ay) = self.anchor;
        let x = if ax + w > win_w { ax.saturating_sub(w).min(win_w.saturating_sub(w)) } else { ax };
        let y = if ay + h > win_h { ay.saturating_sub(h).min(win_h.saturating_sub(h)) } else { ay };
        Rect { x, y, w, h }
    }

    /// Compute the effective scroll start so `sel` (if any) stays visible inside `r`
    /// and trailing whitespace is minimized when scrolled.
    fn effective_scroll(&self, r: Rect, ch: usize) -> usize {
        let inner_h = r.h.saturating_sub(2 * PAD_Y);
        let total_h: usize = (0..self.items.len()).map(|i| self.row_h(i, ch)).sum();
        if total_h <= inner_h || self.items.is_empty() {
            return 0;
        }
        let mut s = self.scroll.min(self.items.len().saturating_sub(1));
        if let Some(sel) = self.sel {
            if sel < s {
                s = sel;
            } else {
                // Advance `s` until `sel` fits within `inner_h`.
                while s < sel {
                    let span: usize = (s..=sel).map(|k| self.row_h(k, ch)).sum();
                    if span <= inner_h {
                        break;
                    }
                    s += 1;
                }
            }
        }
        // Pull `s` back if remaining items don't fill `inner_h`.
        while s > 0 {
            let span: usize = (s - 1..self.items.len()).map(|k| self.row_h(k, ch)).sum();
            if span <= inner_h {
                s -= 1;
            } else {
                break;
            }
        }
        s
    }

    /// Visible rows `(item_idx, row_rect)` clipped strictly inside `[r.y + PAD_Y, r.y + r.h - PAD_Y]`.
    fn visible_rows(&self, r: Rect, ch: usize) -> Vec<(usize, Rect)> {
        let start = self.effective_scroll(r, ch);
        let limit_y = r.y + r.h.saturating_sub(PAD_Y);
        let mut y = r.y + PAD_Y;
        let mut out = Vec::new();
        for i in start..self.items.len() {
            let rh = self.row_h(i, ch);
            if y + rh > limit_y {
                break;
            }
            out.push((i, Rect { x: r.x + 4, y, w: r.w.saturating_sub(8), h: rh }));
            y += rh;
        }
        out
    }

    /// Row rectangle (absolute) of item `i` (used when unclipped / in tests).
    #[cfg_attr(not(test), allow(dead_code))]
    fn item_rect(&self, i: usize, r: Rect, ch: usize) -> Rect {
        let y = r.y + PAD_Y + (0..i).map(|k| self.row_h(k, ch)).sum::<usize>();
        Rect { x: r.x + 4, y, w: r.w.saturating_sub(8), h: self.row_h(i, ch) }
    }

    /// Item under the pixel, ignoring separators and clipped rows.
    pub fn item_at(&self, px: usize, py: usize, cw: usize, ch: usize, ww: usize, wh: usize) -> Option<usize> {
        let r = self.rect(cw, ch, ww, wh);
        if !r.contains(px, py) {
            return None;
        }
        self.visible_rows(r, ch)
            .into_iter()
            .find(|&(i, ir)| !self.items[i].is_separator() && ir.contains(px, py))
            .map(|(i, _)| i)
    }

    pub fn contains(&self, px: usize, py: usize, cw: usize, ch: usize, ww: usize, wh: usize) -> bool {
        self.visible && self.rect(cw, ch, ww, wh).contains(px, py)
    }

    /// Command of item `i` when it is enabled.
    pub fn command(&self, i: usize) -> Option<C> {
        let it = self.items.get(i)?;
        if it.enabled { it.cmd.clone() } else { None }
    }

    /// Hover: highlight an enabled item (or clear).
    pub fn hover(&mut self, item: Option<usize>) -> bool {
        let new = item.filter(|&i| self.items.get(i).is_some_and(MenuRow::selectable));
        let changed = new != self.sel;
        self.sel = new;
        changed
    }

    /// Move the keyboard highlight by `delta` (+1 / -1), skipping separators
    /// and disabled rows, wrapping around.
    pub fn move_sel(&mut self, delta: isize) {
        let n = self.items.len() as isize;
        if n == 0 || !self.items.iter().any(MenuRow::selectable) {
            return;
        }
        let mut i = match self.sel {
            Some(s) => s as isize,
            None if delta > 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if self.items[i as usize].selectable() {
                self.sel = Some(i as usize);
                return;
            }
        }
    }

    /// Jump to the first / last selectable row.
    pub fn select_edge(&mut self, last: bool) {
        self.sel = None;
        self.move_sel(if last { -1 } else { 1 });
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        buf_w: usize,
        buf_h: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        if !self.visible || self.items.is_empty() {
            return;
        }
        let cw = font.cell_width;
        let ch = font.cell_height;
        let r = self.rect(cw, ch, buf_w, buf_h);
        let tk = Tokens::new(theme, cw.max(1), ch.max(1));
        let kr = KitRect::new(r.x, r.y, r.w, r.h);

        // Theme-aware elevated rounded float with GPU-safe `blend_ui` soft shadow.
        {
            let mut cx = Ctx::new(buffer, buf_w, buf_h, font, &tk);
            cx.shadow(kr, tk.radius_sm);
            cx.fill_rrect(kr, tk.radius_sm, tk.border_strong);
            cx.fill_rrect(kr.inset(1, 1), tk.radius_sm.saturating_sub(1), tk.elevated);
        }

        let vis = self.visible_rows(r, ch);
        let fg = tk.text;
        let muted = tk.text_muted;
        let faint = tk.text_faint;
        let hover_bg = tk.selection;
        let sep_col = tk.border;

        for (i, ir) in &vis {
            let it = &self.items[*i];
            if it.is_separator() {
                let y = ir.y + ir.h / 2;
                let mut cx = Ctx::new(buffer, buf_w, buf_h, font, &tk);
                cx.hline(ir.x + 4, y, ir.w.saturating_sub(8), sep_col);
                continue;
            }
            let selected = self.sel == Some(*i) && it.enabled;
            if selected {
                let mut cx = Ctx::new(buffer, buf_w, buf_h, font, &tk);
                cx.fill_rrect(KitRect::new(ir.x, ir.y, ir.w, ir.h), tk.radius_sm, hover_bg);
            }
            let ty = ir.y + (ir.h.saturating_sub(ch)) / 2;
            let color = if !it.enabled { faint } else { fg };
            let lx = ir.x + PAD_X.saturating_sub(4);
            let right_edge = ir.x + ir.w;
            let mut label_clip = right_edge.saturating_sub(4);

            if !it.hint.is_empty() {
                let hw = crate::ui::tabbar::text_cols(&it.hint) * cw;
                let pad_r = PAD_X.saturating_sub(4);
                let hx = right_edge.saturating_sub(hw + pad_r);
                // Only draw the shortcut hint if it leaves room for at least 3 cells of label.
                if hx >= lx + 3 * cw {
                    label_clip = hx.saturating_sub(cw);
                    let hc = if !it.enabled { faint } else { muted };
                    crate::ui::tabbar::draw_text(buffer, buf_w, buf_h, font, &it.hint, hx, ty, right_edge, hc);
                }
            }
            let avail_cols = label_clip.saturating_sub(lx) / cw.max(1);
            let (shown_lbl, _) = crate::ui::tabbar::fit_title_ellipsized(&it.label, avail_cols);
            crate::ui::tabbar::draw_text(buffer, buf_w, buf_h, font, &shown_lbl, lx, ty, label_clip, color);
        }

        // Scroll indicators when items overflow a short window.
        if let (Some(&(first_i, _)), Some(&(last_i, _))) = (vis.first(), vis.last()) {
            let ind_x = (r.x + r.w).saturating_sub(cw + 4);
            if first_i > 0 {
                crate::ui::tabbar::draw_text(buffer, buf_w, buf_h, font, "\u{25b4}", ind_x, r.y + 1, r.x + r.w, muted);
            }
            if last_i + 1 < self.items.len() {
                let by = (r.y + r.h).saturating_sub(ch.min(r.h));
                crate::ui::tabbar::draw_text(buffer, buf_w, buf_h, font, "\u{25be}", ind_x, by, r.x + r.w, muted);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(sel: bool, link: Option<&str>) -> ContextMenu {
        let mut m = ContextMenu::default();
        m.open(10, 10, build_items(sel, link, false));
        m
    }

    #[test]
    fn items_depend_on_context() {
        let no_sel = build_items(false, None, false);
        let copy = no_sel.iter().find(|i| i.cmd == Some(MenuCmd::Copy)).unwrap();
        assert!(!copy.enabled);
        assert!(no_sel.iter().all(|i| !matches!(i.cmd, Some(MenuCmd::OpenLink(_)))));

        let with = build_items(true, Some("https://a.b/c"), true);
        assert!(with.iter().any(|i| i.cmd == Some(MenuCmd::OpenLink("https://a.b/c".into()))));
        assert!(with.iter().any(|i| i.cmd == Some(MenuCmd::CopyLink("https://a.b/c".into()))));
        assert!(with.iter().find(|i| i.cmd == Some(MenuCmd::Copy)).unwrap().enabled);
        assert!(with.iter().any(|i| i.label == "Unzoom Pane"));
        // Never two separators in a row, never one at the ends.
        for items in [&no_sel, &with] {
            assert!(!items.first().unwrap().is_separator());
            assert!(!items.last().unwrap().is_separator());
            assert!(items.windows(2).all(|w| !(w[0].is_separator() && w[1].is_separator())));
        }
    }

    #[test]
    fn keyboard_navigation_skips_separators_and_disabled() {
        let mut m = menu(false, None);
        m.move_sel(1);
        // Copy is disabled -> first stop is Paste.
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::Paste));
        m.move_sel(-1);
        // Wraps to the last enabled item (Search / Ask are disabled too).
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::ClosePane));
        m.move_sel(1);
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::Paste));
        for _ in 0..3 {
            m.move_sel(1);
        }
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::SplitRight), "separator skipped");
        m.select_edge(true);
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::ClosePane));
        m.select_edge(false);
        assert_eq!(m.command(m.sel.unwrap()), Some(MenuCmd::Paste));
    }

    #[test]
    fn geometry_stays_on_screen_and_hits_rows() {
        let mut m = menu(true, None);
        let (cw, ch, ww, wh) = (9, 18, 800, 600);
        let r = m.rect(cw, ch, ww, wh);
        assert_eq!((r.x, r.y), (10, 10));
        // Click in the first row hits item 0.
        let first = m.item_rect(0, r, ch);
        assert_eq!(m.item_at(first.x + 2, first.y + 2, cw, ch, ww, wh), Some(0));
        // Outside is not inside.
        assert!(!m.contains(r.x + r.w + 5, r.y, cw, ch, ww, wh) || !m.visible);
        // Near the bottom-right corner the menu flips inside the window.
        m.open(795, 595, build_items(true, None, false));
        let r = m.rect(cw, ch, ww, wh);
        assert!(r.x + r.w <= ww && r.y + r.h <= wh);
        assert!(r.x < 795 && r.y < 595);
    }

    #[test]
    fn separator_rows_are_not_hit() {
        let m = menu(true, None);
        let (cw, ch, ww, wh) = (9, 18, 800, 600);
        let r = m.rect(cw, ch, ww, wh);
        let sep = m.items().iter().position(Item::is_separator).unwrap();
        let sr = m.item_rect(sep, r, ch);
        assert_eq!(m.item_at(sr.x + 3, sr.y + 3, cw, ch, ww, wh), None);
    }

    #[test]
    fn hover_ignores_disabled() {
        let mut m = menu(false, None);
        assert!(!m.hover(Some(0))); // Copy disabled
        assert_eq!(m.sel, None);
        assert!(m.hover(Some(1)));
        assert_eq!(m.sel, Some(1));
        assert!(m.command(0).is_none());
    }

    #[test]
    fn keymap_overrides_and_tab_context_menu_items() {
        let km = Keymap::build(&[("copy".into(), vec!["ctrl+shift+9".into()])]);
        let items = build_items_with_keymap(true, None, false, &km);
        let copy = items.iter().find(|i| i.cmd == Some(MenuCmd::Copy)).unwrap();
        assert_eq!(copy.hint, "Ctrl+Shift+9");

        let single = build_tab_items(0, 1, &km);
        assert!(single.iter().find(|i| i.cmd == Some(TabMenuCmd::Rename(0))).unwrap().enabled);
        assert!(!single.iter().find(|i| i.cmd == Some(TabMenuCmd::Close(0))).unwrap().enabled);
        assert!(!single.iter().find(|i| i.cmd == Some(TabMenuCmd::CloseToRight(0))).unwrap().enabled);

        let mid = build_tab_items(1, 3, &km);
        assert!(mid.iter().find(|i| i.cmd == Some(TabMenuCmd::CloseOthers(1))).unwrap().enabled);
        assert!(mid.iter().find(|i| i.cmd == Some(TabMenuCmd::CloseToRight(1))).unwrap().enabled);
        assert!(mid.iter().find(|i| i.cmd == Some(TabMenuCmd::MoveToNewWindow(1))).unwrap().enabled);
        // Duplicate Tab must not display New Tab's shortcut.
        assert_eq!(mid.iter().find(|i| i.cmd == Some(TabMenuCmd::Duplicate(1))).unwrap().hint, "");
        // Zoom Pane is disabled on single-pane tabs.
        let single_pane = build_items_with_keymap_ex(false, None, false, false, &km);
        assert!(!single_pane.iter().find(|i| i.cmd == Some(MenuCmd::ZoomPane)).unwrap().enabled);
    }

    #[test]
    fn gpu_transparent_shadow_preserves_alpha_and_short_window_clips() {
        let mut font = FontManager::new(&crate::config::find_font_path(), 14.0);
        let theme = Theme::catppuccin_mocha();
        let m = menu(true, Some("https://example.com"));
        let natural = m.rect(font.cell_width, font.cell_height, 1000, 1000);
        let (w, h) = (natural.x + natural.w + 32, 120usize);
        let mut buf = vec![crate::ui::UI_TRANSPARENT; w * h];
        m.render(&mut buf, w, h, &mut font, &theme);
        let r = m.rect(font.cell_width, font.cell_height, w, h);
        // Pixels just outside the menu (in the drop shadow) must stay translucent,
        // NEVER opaque black `0x0000_0000` (which caused black borders in GPU mode).
        let sx = r.x + r.w + 2;
        let sy = (r.y + r.h / 2).min(h - 1);
        let p = buf[sy * w + sx];
        assert_ne!(p >> 24, 0, "shadow over GPU transparent UI layer must remain translucent, got {p:#010x}");
        assert_ne!(p >> 24, 0xFF, "shadow pixel outside menu must actually carry shadow coverage, got {p:#010x}");
        // Clipped rows must never be hit outside visible area.
        assert!(m.visible_rows(r, font.cell_height).iter().all(|(_, ir)| ir.y + ir.h <= r.y + r.h));
    }
}
