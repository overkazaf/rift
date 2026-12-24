//! Mouse behaviour that goes beyond plain PTY forwarding: wheel / trackpad
//! scrolling, scrollbar interaction, word / line / block selection with
//! auto-scroll, and the right-click context menu.
//!
//! `window_event` calls into the small set of entry points here; all state
//! lives in [`MouseUi`] (`App::mui`) so `App` itself stays untouched.

use std::time::{Duration, Instant};

use winit::event::{KeyEvent, MouseScrollDelta};
use winit::keyboard::{Key, NamedKey};

use super::{panes, tabs, App};
use crate::terminal::{MouseEncoding, MouseMode};
use crate::ui::context_menu::{self, ContextMenu, MenuCmd};
use crate::ui::scrollbar::{self, Drag, ScrollbarState, TrackHit};
use crate::ui::tabbar::ChromeUi;
use crate::window::selection::{self, SelMode};
use crate::window::tab::PaneCmd;
use crate::window::PaneRect;

/// Max gap between clicks of a double / triple click.
pub const MULTI_CLICK_MS: u128 = 400;
/// Lines per wheel notch (`LineDelta`); trackpads use pixel deltas instead.
const LINES_PER_NOTCH: f32 = 3.0;
/// Auto-scroll cadence while drag-selecting outside the pane.
const AUTOSCROLL: Duration = Duration::from_millis(50);
const WEB_SEARCH_URL: &str = "https://www.google.com/search?q=";
/// Longest text forwarded to a web search / the AI prompt.
const MAX_QUERY_CHARS: usize = 300;

#[derive(Default)]
pub struct MouseUi {
    pub scrollbar: ScrollbarState,
    /// Sub-line pixel remainder of trackpad scrolling.
    scroll_accum: f64,
    /// Last left click: (time, x, y, count).
    last_click: Option<(Instant, usize, usize, u8)>,
    /// Starting pixel of the current drag-selection (for sub-cell drag threshold).
    drag_start: Option<(usize, usize)>,
    pub menu: ContextMenu,
    pub tabs: tabs::TabUi,
    last_autoscroll: Option<Instant>,
}

impl MouseUi {
    /// Clear remembered click anchor (called on tab/pane switch and selection clear).
    pub fn clear_last_click(&mut self) {
        self.last_click = None;
    }

    /// Clear drag-selection pixel start point.
    pub fn clear_drag_start(&mut self) {
        self.drag_start = None;
    }

    /// Chrome state for the renderer this frame.
    pub fn chrome(&self, now: Instant) -> ChromeUi {
        ChromeUi {
            tab_hover: self.tabs.hover,
            dragging_tab: self.tabs.dragging(),
            scrollbar: self.scrollbar.bar(now),
            mcp_clients: 0, // set by lifecycle::redraw from the MCP server
        }
    }
}

/// Clear active selection, reset selection mode to Char, and forget any stale
/// click anchor so subsequent Shift+Drag / Shift+Click never jumps across panes/tabs.
pub fn clear_selection(app: &mut App) {
    app.win.selection.clear();
    app.win.selection.mode = SelMode::Char;
    app.win.mui.clear_last_click();
    app.win.mui.clear_drag_start();
}

/// Synchronize `app.win.selection` against the active pane's eviction counter
/// and invalidation epoch (scrollback eviction, reflow, alt-screen, clear).
pub fn sync_selection(app: &mut App) -> bool {
    let changed = app.win.selection.sync_terminal(&app.win.wm.active_pane().terminal);
    if changed && !app.win.selection.active {
        app.win.mui.clear_last_click();
        app.win.mui.clear_drag_start();
    }
    changed
}

fn set_terminal_scroll_offset(term: &mut crate::terminal::Terminal, target: usize) {
    let clamped = target.min(term.scrollback_len());
    if clamped > term.scroll_offset {
        term.scroll_view_up(clamped - term.scroll_offset);
    } else if clamped < term.scroll_offset {
        term.scroll_view_down(term.scroll_offset - clamped);
    }
}

/// Scroll `term`'s viewport by `delta_visual` visual rows (`> 0` = up/older,
/// `< 0` = down/newer), stepping atomically across collapsed command blocks.
pub fn scroll_terminal_visual(term: &mut crate::terminal::Terminal, delta_visual: isize) {
    if delta_visual == 0 || term.is_alt_screen() {
        return;
    }
    let folds = crate::blocks_ui::view::folds_of(&term.blocks);
    if folds.is_empty() {
        if delta_visual > 0 {
            term.scroll_view_up(delta_visual as usize);
        } else {
            term.scroll_view_down(delta_visual.unsigned_abs());
        }
    } else {
        let total = term.scrollback.len() + term.grid.len();
        let next = crate::blocks_ui::view::step_scroll_offset(total, term.scroll_offset, delta_visual, &folds);
        set_terminal_scroll_offset(term, next);
    }
}

/// Whether a Shift+press should extend an existing selection / last click,
/// vs starting a fresh selection / multi-click.
///
/// Inside mouse-reporting apps (`tmux`/`vim`/`htop`), holding Shift is the
/// mouse-reporting bypass: when there is no active selection, it starts a
/// fresh selection instead of extending from a stale `last_click`.
pub(crate) fn should_extend_selection(
    shift: bool,
    selection_active: bool,
    has_last_click: bool,
    mouse_reporting: bool,
) -> bool {
    if !shift {
        return false;
    }
    if mouse_reporting {
        selection_active
    } else {
        selection_active || has_last_click
    }
}

// ── Pure helpers (unit-tested) ──────────────────────────────────────────

/// Click count (1..=3) for a press given the previous click.
pub fn next_click_count(prev_count: u8, elapsed_ms: u128, dist_px: usize, max_dist: usize) -> u8 {
    if prev_count == 0 || elapsed_ms > MULTI_CLICK_MS || dist_px > max_dist || prev_count >= 3 {
        1
    } else {
        prev_count + 1
    }
}

/// Whole lines for a discrete wheel notch (at least one line for any motion).
pub fn notch_lines(y: f32) -> i32 {
    let l = (y * LINES_PER_NOTCH).round() as i32;
    if l == 0 && y != 0.0 { y.signum() as i32 } else { l }
}

/// Accumulate pixel scrolling; returns the whole lines to scroll now and keeps
/// the sub-line remainder in `accum`. A direction change drops the remainder.
pub fn pixel_lines(accum: &mut f64, dy: f64, cell_h: f64) -> i32 {
    if dy != 0.0 && *accum != 0.0 && accum.signum() != dy.signum() {
        *accum = 0.0;
    }
    *accum += dy;
    let lines = (*accum / cell_h.max(1.0)).trunc();
    *accum -= lines * cell_h.max(1.0);
    lines as i32
}

/// Mouse-wheel report for mouse-tracking apps (button 64 up / 65 down).
#[cfg_attr(not(test), allow(dead_code))]
pub fn wheel_report(enc: MouseEncoding, up: bool, row: usize, col: usize) -> Vec<u8> {
    let b: u8 = if up { 64 } else { 65 };
    match enc {
        MouseEncoding::Sgr => format!("\x1b[<{b};{};{}M", col + 1, row + 1).into_bytes(),
        MouseEncoding::Default => {
            let c = |v: usize| (32 + v + 1).min(255) as u8;
            vec![0x1b, b'[', b'M', 32 + b, c(col), c(row)]
        }
    }
}

// ── Geometry helpers ────────────────────────────────────────────────────

fn win_size(app: &App) -> (usize, usize) {
    app.win.window
        .as_ref()
        .map_or((800, 600), |w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        })
}

fn active_rect(app: &App) -> PaneRect {
    let area = app.content_area();
    app.win.wm
        .pane_layouts(area)
        .into_iter()
        .find(|(_, _, active)| *active)
        .map(|(_, r, _)| r)
        .unwrap_or(area)
}

/// Window pixel -> (absolute row, col) in the active pane, clamped inside it.
pub fn pixel_to_abs(app: &App, px: usize, py: usize) -> (usize, usize) {
    let (row, col) = app.pixel_to_cell(px, py);
    let t = &app.win.wm.active_pane().terminal;
    let view = crate::blocks_ui::view::pane_view(t);
    let row = row.min(view.len().saturating_sub(1));
    let abs = view.get(row).map(|r| r.abs()).unwrap_or_else(|| t.view_top_abs() + row);
    (abs, col.min(t.cols.saturating_sub(1)))
}

/// URL (OSC 8 hyperlink or plain-text http/https URL) at visible `(row, col)`
/// of `terminal` (fold- and scroll-aware).
pub fn url_at_terminal_cell(
    t: &crate::terminal::Terminal,
    row: usize,
    col: usize,
) -> Option<String> {
    let scheme_ok = |uri: &str| {
        ["http://", "https://", "mailto:", "file://", "ftp://"]
            .iter()
            .any(|p| uri.len() >= p.len() && uri.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes()))
    };
    let folded = crate::blocks_ui::view::folded_view(t);
    if folded.is_none() {
        if let Some(uri) = t.hyperlink_at(row, col) {
            if scheme_ok(uri) {
                return Some(uri.to_string());
            }
        }
    }
    let rows = match &folded {
        Some(fv) => fv.cell_rows(t),
        None => t.visible_rows(),
    };
    let cells = rows.get(row)?;
    // OSC 8 hyperlink under the pointer wins over text-based URL detection (folded path).
    if folded.is_some() {
        if let Some(mut cell) = cells.get(col) {
            if cell.c == '\0' && col > 0 {
                cell = &cells[col - 1];
            }
            if let Some(uri) = t.hyperlink_uri(t.cell_link(cell)) {
                if scheme_ok(uri) {
                    return Some(uri.to_string());
                }
            }
        }
    }
    // '\0' (wide-glyph continuation) is kept: URL detection treats it as part of the URL.
    let line: String = cells.iter().map(|c| c.c).collect();
    crate::tools::url_detect::url_at_col(&line, col)
}

/// URL under the mouse cursor in the active pane's *visible* rows.
pub fn url_at_cursor(app: &App) -> Option<String> {
    let (row, col) = app.pixel_to_cell(app.win.cursor_x, app.win.cursor_y);
    url_at_terminal_cell(&app.win.wm.active_pane().terminal, row, col)
}

// ── Clipboard / selection actions ───────────────────────────────────────

pub fn selection_text(app: &App) -> String {
    let t = &app.win.wm.active_pane().terminal;
    let mut sel = app.win.selection;
    sel.sync_terminal(t);
    sel.extract_text(|r| t.abs_line(r))
}

pub fn copy_selection(app: &mut App) -> bool {
    sync_selection(app);
    if !app.win.selection.active {
        return false;
    }
    let text = selection_text(app);
    if text.is_empty() {
        return false;
    }
    let masked = app.secret_mask.mask_cow(&text);
    selection::copy_to_clipboard(&masked);
    true
}

/// Explicit copy (Cmd+C, right-click Copy): copy once and toast the char count.
pub fn copy_selection_toast(app: &mut App) -> bool {
    sync_selection(app);
    if !app.win.selection.active {
        return false;
    }
    let text = selection_text(app);
    if text.is_empty() {
        return false;
    }
    let masked = app.secret_mask.mask_cow(&text);
    let chars = selection::copy_and_count(&masked);
    let suffix = if matches!(masked, std::borrow::Cow::Owned(_)) {
        " (secrets masked)"
    } else {
        ""
    };
    app.toast(format!("Copied {chars} characters{suffix}"), crate::ui::toast::ToastSeverity::Success);
    true
}

pub fn paste_clipboard(app: &mut App) {
    if let Some(text) = selection::paste_from_clipboard() {
        paste_text(app, &text);
    }
}

/// User paste (clipboard, middle click): sanitise, and when the shell is not
/// in bracketed-paste mode ask before pasting anything with a newline, since
/// every line would execute immediately.
pub fn paste_text(app: &mut App, text: &str) {
    let bracketed = app.win.wm.active_pane().terminal.bracketed_paste;
    let clean = selection::sanitize_paste(text, bracketed);
    if clean.is_empty() {
        return;
    }
    if !bracketed && clean.contains(['\n', '\r']) {
        crate::ui::confirm::show_paste_confirm(app, clean, bracketed);
        app.request_redraw();
        return;
    }
    write_paste(app, &clean, bracketed);
}

/// Write already-sanitised paste text to the active pane.
pub fn write_paste(app: &mut App, clean: &str, bracketed: bool) {
    let pane = app.win.wm.active_pane_mut();
    pane.terminal.scroll_to_bottom();
    if bracketed {
        pane.write(b"\x1b[200~");
        pane.write(clean.as_bytes());
        pane.write(b"\x1b[201~");
    } else {
        pane.write(clean.as_bytes());
    }
    app.request_redraw();
}

/// Select the whole buffer, scrollback included.
pub fn select_all(app: &mut App) {
    let t = &app.win.wm.active_pane().terminal;
    let (rows, cols) = (t.scrollback.len() + t.grid.len(), t.cols);
    app.win.selection.select_all(rows, cols);
    app.win.selection.bind_terminal(t);
    app.request_redraw();
}

/// Erase scrollback and screen (Cmd+Alt+K / menu). The shell is asked to
/// redraw its prompt with Ctrl+L unless a full-screen app owns the terminal.
pub fn clear_buffer(app: &mut App) {
    clear_selection(app);
    let pane = app.win.wm.active_pane_mut();
    let shell_prompt = !pane.terminal.is_alt_screen() && pane.terminal.mouse_mode == MouseMode::None;
    pane.terminal.clear_buffer();
    if shell_prompt {
        pane.write(b"\x0c");
    }
    app.request_redraw();
}

/// Entry point for "Ask AI about Selection". P2 replaces this function.
fn ask_ai_about(app: &mut App, text: &str) {
    use crate::ai::hub::{AskRequest, ContextItem, Intent};
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let label: String = one_line.chars().take(MAX_QUERY_CHARS).collect();
    let req = AskRequest::new("", Intent::Explain)
        .with(ContextItem::Selection(text.to_string()))
        .display(format!("Explain: {label}"));
    crate::ai::hub::ask(app, req);
}

// ── Wheel / trackpad ────────────────────────────────────────────────────

pub fn handle_wheel(app: &mut App, delta: MouseScrollDelta) {
    if app.win.mui.menu.visible || app.win.tab_menu.visible {
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => {
                app.win.mui.scroll_accum = 0.0;
                notch_lines(y)
            }
            MouseScrollDelta::PixelDelta(pos) => {
                let ch = app.win.renderer.cell_height().max(1) as f64;
                pixel_lines(&mut app.win.mui.scroll_accum, pos.y, ch)
            }
        };
        if lines != 0 {
            if app.win.mui.menu.visible {
                app.win.mui.menu.handle_wheel(lines);
            } else if app.win.tab_menu.visible {
                app.win.tab_menu.handle_wheel(lines);
            }
            app.request_redraw();
        }
        return;
    }

    // Wheel over the tab bar scrolls overflowing tabs instead of the terminal.
    if app.win.cursor_y < app.tab_bar_height() {
        let steps = match delta {
            MouseScrollDelta::LineDelta(x, y) => {
                let v = if x.abs() > y.abs() { -x } else { -y };
                if v == 0.0 { 0 } else if v > 0.0 { v.ceil() as i32 } else { v.floor() as i32 }
            }
            MouseScrollDelta::PixelDelta(pos) => {
                let v = if pos.x.abs() > pos.y.abs() { -pos.x } else { -pos.y };
                let step_px = (app.win.renderer.cell_width().max(1) * 4) as f64;
                pixel_lines(&mut app.win.mui.scroll_accum, v, step_px)
            }
        };
        tabs::scroll_by(app, steps);
        return;
    }

    // Reject wheel outside the terminal content area (e.g. over Browser chrome, HUD, or docks).
    let Some(target_idx) = app.pane_at_point(app.win.cursor_x, app.win.cursor_y) else {
        return;
    };

    let lines = match delta {
        MouseScrollDelta::LineDelta(_, y) => {
            app.win.mui.scroll_accum = 0.0;
            notch_lines(y)
        }
        MouseScrollDelta::PixelDelta(pos) => {
            let ch = app.win.renderer.cell_height().max(1) as f64;
            pixel_lines(&mut app.win.mui.scroll_accum, pos.y, ch)
        }
    };
    if lines == 0 {
        return;
    }
    let up = lines > 0;
    let n = lines.unsigned_abs() as usize;

    // Route wheel to the pane under the cursor WITHOUT stealing keyboard focus.
    let area = app.content_area();
    let pane_rect = app
        .win
        .wm
        .pane_layouts(area)
        .into_iter()
        .find(|(i, _, _)| *i == target_idx)
        .map(|(_, r, _)| r)
        .unwrap_or(area);

    let (mode, enc, alt, alt_scroll, app_cursor) = {
        let Some(p) = app.win.wm.active_tab().pane(target_idx) else { return };
        let t = &p.terminal;
        (t.mouse_mode, t.mouse_encoding, t.is_alt_screen(), t.alt_scroll, t.app_cursor_keys)
    };

    // 1. Mouse-tracking apps get wheel events (Shift bypasses to the terminal).
    if mode != MouseMode::None && !app.win.modifiers.shift_key() {
        let cw = app.win.renderer.cell_width().max(1);
        let ch = app.win.renderer.cell_height().max(1);
        let (row, col) = pane_rect.cell_at(app.win.cursor_x, app.win.cursor_y, cw, ch);
        let btn = if up { crate::input::MouseBtn::WheelUp } else { crate::input::MouseBtn::WheelDown };
        let mods = crate::input::Mods::from_state(app.win.modifiers);
        if let Some(seq) = crate::input::encode_mouse_event(
            crate::input::MouseAction::Press(btn),
            None,
            row,
            col,
            mods,
            mode,
            enc,
        ) {
            if let Some(pane) = app.win.wm.active_tab_mut().pane_mut(target_idx) {
                for _ in 0..n.min(20) {
                    pane.write(&seq);
                }
            }
        }
        return;
    }
    // 2. Alternate screen (less, vim, ...): the wheel becomes arrow keys.
    if alt {
        if alt_scroll {
            let key: &[u8] = match (up, app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            if let Some(pane) = app.win.wm.active_tab_mut().pane_mut(target_idx) {
                for _ in 0..n.min(30) {
                    pane.write(key);
                }
            }
        }
        return;
    }
    // 3. Normal screen: scroll the hovered pane's scrollback without stealing focus
    //    (jumping atomically across collapsed command blocks).
    if let Some(pane) = app.win.wm.active_tab_mut().pane_mut(target_idx) {
        let delta_visual = if up { n as isize } else { -(n as isize) };
        scroll_terminal_visual(&mut pane.terminal, delta_visual);
    }
    app.win.mui.scrollbar.note_activity(target_idx, Instant::now());
    app.request_redraw();
}

// ── Scrollbar ───────────────────────────────────────────────────────────

/// Visual `(vis_rows, vis_scrollback_len, vis_scroll_offset)` for `t`'s
/// scrollbar, collapsing folded command blocks into 1 placeholder row each.
/// Returns `None` on the alternate screen or when visual scrollback is 0.
pub(crate) fn visual_scrollbar_metrics(
    t: &crate::terminal::Terminal,
) -> Option<(usize, usize, usize)> {
    if t.is_alt_screen() {
        return None;
    }
    let folds = if t.blocks.osc_seen() {
        crate::blocks_ui::view::folds_of(&t.blocks)
    } else {
        Vec::new()
    };
    if folds.is_empty() {
        let sb = t.scrollback_len();
        (sb > 0).then_some((t.rows, sb, t.scroll_offset.min(sb)))
    } else {
        let raw_total = t.scrollback_len() + t.grid.len();
        let vis_rows = t.rows.min(t.grid.len());
        let vis_total = crate::blocks_ui::view::visual_total_rows(raw_total, &folds);
        let vis_sb = vis_total.saturating_sub(vis_rows);
        (vis_sb > 0).then(|| {
            let vis_off = crate::blocks_ui::view::raw_to_visual_offset(
                raw_total,
                t.scroll_offset,
                &folds,
            )
            .min(vis_sb);
            (vis_rows, vis_sb, vis_off)
        })
    }
}

/// Drag `t`'s scrollbar thumb to `thumb_top` px in a track of height `track_h`,
/// mapping from visual scroll offset back to raw `scroll_offset` across collapsed
/// blocks and updating viewport state via `scroll_view_up` / `scroll_view_down`.
pub(crate) fn drag_terminal_scrollbar(
    t: &mut crate::terminal::Terminal,
    track_h: usize,
    thumb_top: usize,
    scale: f32,
) {
    let Some((vis_rows, vis_sb, _)) = visual_scrollbar_metrics(t) else {
        return;
    };
    let vis_off = scrollbar::offset_for_thumb_top_scaled(track_h, vis_rows, vis_sb, thumb_top, scale);
    let folds = if t.blocks.osc_seen() {
        crate::blocks_ui::view::folds_of(&t.blocks)
    } else {
        Vec::new()
    };
    let raw_target = if folds.is_empty() {
        vis_off
    } else {
        let raw_total = t.scrollback_len() + t.grid.len();
        crate::blocks_ui::view::visual_to_raw_offset(raw_total, vis_off, &folds)
    };
    set_terminal_scroll_offset(t, raw_target);
}

/// (pane index, pane rect, vis_rows, vis_scrollback_len, vis_offset) of panes
/// that currently have a visible scrollbar.
fn scrollable_panes(app: &App) -> Vec<(usize, PaneRect, usize, usize, usize)> {
    let area = app.content_area();
    app.win.wm
        .pane_layouts(area)
        .into_iter()
        .filter_map(|(idx, rect, _)| {
            let t = &app.win.wm.active_tab().pane(idx)?.terminal;
            let (rows, sb, off) = visual_scrollbar_metrics(t)?;
            Some((idx, rect, rows, sb, off))
        })
        .collect()
}

fn scrollbar_press(app: &mut App) -> bool {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let cw = app.win.renderer.cell_width();
    let scale = app.win.renderer.effective_scale();
    let hit = scrollable_panes(app).into_iter().find(|(_, rect, ..)| {
        scrollbar::contains(scrollbar::hit_rect_scaled(*rect, cw, scale), x, y)
    });
    let Some((idx, rect, rows, sb, off)) = hit else { return false };

    if idx != app.win.wm.active_tab().active {
        panes::focus_pane_idx(app, idx);
    }
    let now = Instant::now();
    let page = rows.saturating_sub(1).max(1) as isize;
    match scrollbar::hit_track_scaled(rect.height, rows, sb, off, y - rect.y, scale) {
        Some(TrackHit::Thumb { grab }) => {
            app.win.mui.scrollbar.drag = Some(Drag { pane: idx, grab });
        }
        Some(TrackHit::PageUp) => {
            if let Some(p) = app.win.wm.active_tab_mut().pane_mut(idx) {
                scroll_terminal_visual(&mut p.terminal, page);
            }
        }
        Some(TrackHit::PageDown) => {
            if let Some(p) = app.win.wm.active_tab_mut().pane_mut(idx) {
                scroll_terminal_visual(&mut p.terminal, -page);
            }
        }
        None => return false,
    }
    app.win.mui.scrollbar.note_activity(idx, now);
    app.request_redraw();
    true
}

fn scrollbar_drag(app: &mut App) {
    let Some(d) = app.win.mui.scrollbar.drag else { return };
    let area = app.content_area();
    let Some((_, rect, _)) = app.win.wm.pane_layouts(area).into_iter().find(|(i, _, _)| *i == d.pane) else {
        app.win.mui.scrollbar.drag = None;
        return;
    };
    let y = app.win.cursor_y;
    let scale = app.win.renderer.effective_scale();
    if let Some(p) = app.win.wm.active_tab_mut().pane_mut(d.pane) {
        let top = y.saturating_sub(rect.y + d.grab);
        drag_terminal_scrollbar(&mut p.terminal, rect.height, top, scale);
    }
    app.win.mui.scrollbar.note_activity(d.pane, Instant::now());
    app.request_redraw();
}

fn scrollbar_hover(app: &mut App) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let cw = app.win.renderer.cell_width();
    let scale = app.win.renderer.effective_scale();
    let hover = if y < app.tab_bar_height() {
        None
    } else {
        scrollable_panes(app)
            .into_iter()
            .find(|(_, rect, ..)| scrollbar::contains(scrollbar::hit_rect_scaled(*rect, cw, scale), x, y))
            .map(|(idx, ..)| idx)
    };
    if hover != app.win.mui.scrollbar.hover {
        app.win.mui.scrollbar.hover = hover;
        app.request_redraw();
    }
}

// ── Selection ───────────────────────────────────────────────────────────

/// Left press in terminal content that is not forwarded to the app.
pub fn begin_selection(app: &mut App) {
    sync_selection(app);
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let (row, col) = pixel_to_abs(app, x, y);
    let shift = app.win.modifiers.shift_key();
    let alt = app.win.modifiers.alt_key();
    let mouse_reporting = app.win.wm.active_pane().terminal.mouse_mode != MouseMode::None;

    // Shift+click extends the existing selection (or the last click point when not
    // bypassing terminal mouse reporting).
    if should_extend_selection(shift, app.win.selection.active, app.win.mui.last_click.is_some(), mouse_reporting) {
        app.win.selection.extend_from_click(row, col);
        app.win.selection.bind_terminal(&app.win.wm.active_pane().terminal);
        app.win.mui.drag_start = Some((x, y));
        app.request_redraw();
        return;
    }

    let now = Instant::now();
    let max_dist = app.win.renderer.cell_width().max(4);
    let count = match app.win.mui.last_click {
        Some((t, lx, ly, c)) => next_click_count(
            c,
            now.duration_since(t).as_millis(),
            x.abs_diff(lx).max(y.abs_diff(ly)),
            max_dist,
        ),
        None => 1,
    };
    app.win.mui.last_click = Some((now, x, y, count));
    app.win.mui.drag_start = Some((x, y));

    match count {
        2 => {
            let range = selection::word_at(&app.win.wm.active_pane().terminal, row, col);
            app.win.selection.start_range(SelMode::Word, range);
        }
        3 => {
            let range = selection::line_at(&app.win.wm.active_pane().terminal, row);
            app.win.selection.start_range(SelMode::Line, range);
        }
        _ => {
            app.win.selection.clear();
            if alt {
                app.win.selection.start_block(row, col);
            } else {
                app.win.selection.start_at(row, col);
            }
        }
    }
    app.win.selection.bind_terminal(&app.win.wm.active_pane().terminal);
    app.request_redraw();
}

/// Extend the selection to the pointer (all modes).
pub fn drag_selection(app: &mut App) {
    sync_selection(app);
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    if let Some((sx, sy)) = app.win.mui.drag_start {
        let thresh = (3.0 * app.win.scale_factor).round().max(3.0) as usize;
        if x.abs_diff(sx).max(y.abs_diff(sy)) >= thresh {
            app.win.selection.mark_drag_moved();
        }
    }
    let (row, col) = pixel_to_abs(app, x, y);
    match app.win.selection.mode {
        SelMode::Char | SelMode::Block => app.win.selection.extend_to(row, col),
        SelMode::Word => {
            let r = selection::word_at(&app.win.wm.active_pane().terminal, row, col);
            app.win.selection.extend_range(r);
        }
        SelMode::Line => {
            let r = selection::line_at(&app.win.wm.active_pane().terminal, row);
            app.win.selection.extend_range(r);
        }
    }
    app.request_redraw();
}

/// Mouse released after a selection drag: finalize and optionally copy
/// (honoring `config.copy_on_select`).
pub fn finish_selection(app: &mut App) {
    sync_selection(app);
    app.win.mui.clear_drag_start();
    app.win.selection.finish();
    if app.config.copy_on_select {
        copy_selection(app);
    }
    app.request_redraw();
}

/// While drag-selecting above / below the pane, scroll the view and keep
/// extending. Returns when to call again.
fn autoscroll(app: &mut App, now: Instant) -> Option<Instant> {
    if !(app.win.mouse_pressed && app.win.selection.dragging) || app.win.dragging_border.is_some() {
        app.win.mui.last_autoscroll = None;
        return None;
    }
    let rect = active_rect(app);
    let ch = app.win.renderer.cell_height().max(1);
    let y = app.win.cursor_y;
    let (up, dist) = if y < rect.y {
        (true, rect.y - y)
    } else if y >= rect.y + rect.height {
        (false, y - (rect.y + rect.height) + 1)
    } else {
        app.win.mui.last_autoscroll = None;
        return None;
    };
    let due = app.win.mui.last_autoscroll.is_none_or(|t| now.duration_since(t) >= AUTOSCROLL);
    if due {
        let lines = (1 + dist / (ch * 2)).min(8) as isize;
        let delta = if up { lines } else { -lines };
        scroll_terminal_visual(&mut app.win.wm.active_pane_mut().terminal, delta);
        app.win.mui.last_autoscroll = Some(now);
        drag_selection(app);
    }
    Some(app.win.mui.last_autoscroll.unwrap_or(now) + AUTOSCROLL)
}

// ── Context menu ────────────────────────────────────────────────────────

pub fn open_context_menu(app: &mut App) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    if y < app.tab_bar_height() {
        return;
    }
    let Some(idx) = app.pane_at_point(x, y) else {
        return;
    };
    if idx != app.win.wm.active_tab().active {
        panes::focus_pane_idx(app, idx);
    }
    sync_selection(app);
    let link = url_at_cursor(app);
    let items = context_menu::build_items_with_keymap_ex(
        app.win.selection.active,
        link.as_deref(),
        app.win.wm.active_tab().is_zoomed(),
        app.win.wm.active_tab().pane_count() > 1,
        &app.keymap,
    );
    app.win.mui.menu.open(x, y, items);
    app.request_redraw();
}

/// Close the menu on a non-left press; true when it was open (click eaten).
pub fn dismiss_menu(app: &mut App) -> bool {
    if app.win.mui.menu.visible {
        app.win.mui.menu.close();
        app.request_redraw();
        true
    } else {
        false
    }
}

/// Left press while the pane context menu is open (called before docks).
pub fn handle_menu_press(app: &mut App) -> bool {
    if !app.win.mui.menu.visible {
        return false;
    }
    menu_press(app);
    true
}

fn menu_press(app: &mut App) {
    let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let (ww, wh) = win_size(app);
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let menu = &app.win.mui.menu;
    match menu.item_at(x, y, cw, ch, ww, wh) {
        Some(i) => {
            // Disabled rows swallow the click and keep the menu open.
            if let Some(cmd) = menu.command(i) {
                app.win.mui.menu.close();
                run_menu_cmd(app, cmd);
            }
        }
        None => {
            if !menu.contains(x, y, cw, ch, ww, wh) {
                app.win.mui.menu.close();
            }
        }
    }
    app.request_redraw();
}

pub fn run_menu_cmd(app: &mut App, cmd: MenuCmd) {
    match cmd {
        MenuCmd::Copy => {
            copy_selection_toast(app);
        }
        MenuCmd::Paste => paste_clipboard(app),
        MenuCmd::SelectAll => select_all(app),
        MenuCmd::ClearBuffer => clear_buffer(app),
        MenuCmd::SplitRight => panes::run_pane_cmd(app, PaneCmd::SplitRight),
        MenuCmd::SplitDown => panes::run_pane_cmd(app, PaneCmd::SplitDown),
        MenuCmd::ZoomPane => panes::run_pane_cmd(app, PaneCmd::Zoom),
        MenuCmd::ClosePane => panes::run_pane_cmd(app, PaneCmd::ClosePane),
        MenuCmd::OpenLink(url) => {
            // Same routing as Cmd+Click: Rift's browser when available.
            if cfg!(feature = "webview") {
                crate::network::browser::open(app, &url);
            } else {
                crate::tools::url_detect::open_url(&url);
            }
        }
        MenuCmd::CopyLink(url) => {
            let masked = app.secret_mask.mask_cow(&url);
            selection::copy_to_clipboard(&masked);
        }
        MenuCmd::SearchWeb => {
            let text = selection_text(app);
            let masked = app.secret_mask.mask_cow(&text);
            let q: String = masked.split_whitespace().collect::<Vec<_>>().join(" ");
            let q: String = q.chars().take(MAX_QUERY_CHARS).collect();
            if !q.is_empty() {
                let url = format!("{WEB_SEARCH_URL}{}", crate::tools::codec::url_encode(&q));
                crate::tools::url_detect::open_url(&url);
            }
        }
        MenuCmd::AskAi => {
            let text = selection_text(app);
            if !text.is_empty() {
                ask_ai_about(app, &text);
            }
        }
    }
    app.request_redraw();
}

/// Key handling while the context menu is open (always consumes the key).
pub fn handle_menu_key(app: &mut App, event: &KeyEvent) -> bool {
    let shift = app.win.modifiers.shift_key();
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => app.win.mui.menu.close(),
        Key::Named(NamedKey::Tab) => app.win.mui.menu.step_tab(shift),
        Key::Named(NamedKey::ArrowDown) => app.win.mui.menu.move_sel(1),
        Key::Named(NamedKey::ArrowUp) => app.win.mui.menu.move_sel(-1),
        Key::Named(NamedKey::Home) => app.win.mui.menu.select_edge(false),
        Key::Named(NamedKey::End) => app.win.mui.menu.select_edge(true),
        Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
            if let Some(cmd) = app.win.mui.menu.sel.and_then(|i| app.win.mui.menu.command(i)) {
                app.win.mui.menu.close();
                run_menu_cmd(app, cmd);
            }
        }
        _ => {}
    }
    app.request_redraw();
    true
}

// ── Window-event entry points ───────────────────────────────────────────

/// CursorMoved hook. Returns true when the motion was consumed.
pub fn on_cursor_moved(app: &mut App) -> bool {
    if app.win.mui.menu.visible {
        let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
        let (ww, wh) = win_size(app);
        let item = app.win.mui.menu.item_at(app.win.cursor_x, app.win.cursor_y, cw, ch, ww, wh);
        if app.win.mui.menu.hover(item) {
            app.request_redraw();
        }
        return true;
    }
    if app.win.mui.scrollbar.drag.is_some() {
        scrollbar_drag(app);
        return true;
    }
    if tabs::on_cursor_moved(app) {
        return true;
    }
    scrollbar_hover(app);
    false
}

/// Left press hook (after docks). Returns true when consumed.
pub fn on_left_press(app: &mut App) -> bool {
    if handle_menu_press(app) {
        return true;
    }
    // Change Review chip on a pane.
    if !app.review.ui.visible && crate::review::on_click(app, app.win.cursor_x, app.win.cursor_y) {
        return true;
    }
    // Inside-editor click positions caret and is consumed; outside commits.
    if tabs::press_outside_editor(app) {
        return true;
    }
    if app.win.cursor_y >= app.tab_bar_height() && scrollbar_press(app) {
        return true;
    }
    false
}

/// Left release hook. Returns true when it ended a scrollbar / tab drag.
pub fn on_left_release(app: &mut App) -> bool {
    let mut consumed = false;
    if app.win.mui.scrollbar.drag.take().is_some() {
        scrollbar_hover(app);
        consumed = true;
    }
    if tabs::end_drag(app) {
        consumed = true;
    }
    if consumed {
        app.request_redraw();
    }
    consumed
}

/// Periodic work from `about_to_wait`. Returns the earliest time it needs
/// to run again.
pub fn tick(app: &mut App) -> Option<Instant> {
    let now = Instant::now();
    let mut next: Option<Instant> = None;
    let mut merge = |t: Option<Instant>| {
        if let Some(t) = t {
            next = Some(next.map_or(t, |n| n.min(t)));
        }
    };

    tabs::sync_tab_events(app);

    let idx = app.win.wm.active_tab().active;
    let off = app.win.wm.active_pane().terminal.scroll_offset;
    if app.win.mui.scrollbar.observe(idx, off, now) {
        app.request_redraw();
    }
    let t = app.win.mui.scrollbar.tick(now);
    if t.redraw {
        app.request_redraw();
    }
    merge(t.next);
    merge(autoscroll(app, now));
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_counts_cycle_and_reset() {
        assert_eq!(next_click_count(0, 0, 0, 8), 1);
        assert_eq!(next_click_count(1, 100, 2, 8), 2);
        assert_eq!(next_click_count(2, 100, 2, 8), 3);
        assert_eq!(next_click_count(3, 100, 2, 8), 1, "fourth click starts over");
        assert_eq!(next_click_count(1, MULTI_CLICK_MS + 1, 0, 8), 1, "too slow");
        assert_eq!(next_click_count(1, 50, 30, 8), 1, "moved too far");
    }

    #[test]
    fn notch_scrolls_three_lines() {
        assert_eq!(notch_lines(1.0), 3);
        assert_eq!(notch_lines(-1.0), -3);
        assert_eq!(notch_lines(2.0), 6);
        // Tiny fractional notches still move one line.
        assert_eq!(notch_lines(0.1), 1);
        assert_eq!(notch_lines(-0.1), -1);
        assert_eq!(notch_lines(0.0), 0);
    }

    #[test]
    fn trackpad_accumulates_sub_line_pixels() {
        let mut acc = 0.0;
        let ch = 20.0;
        // Five 6px swipes = 30px: one line after the 4th, remainder carried.
        let lines: Vec<i32> = (0..5).map(|_| pixel_lines(&mut acc, 6.0, ch)).collect();
        assert_eq!(lines, vec![0, 0, 0, 1, 0]);
        assert!((acc - 10.0).abs() < 1e-9);
        // Big flick scrolls multiple lines at once.
        assert_eq!(pixel_lines(&mut 0.0, 65.0, ch), 3);
        assert_eq!(pixel_lines(&mut 0.0, -65.0, ch), -3);
    }

    #[test]
    fn trackpad_direction_change_drops_remainder() {
        let mut acc = 0.0;
        assert_eq!(pixel_lines(&mut acc, 15.0, 20.0), 0);
        // Reversing must not be cancelled by the stale +15 remainder.
        assert_eq!(pixel_lines(&mut acc, -15.0, 20.0), 0);
        assert!((acc + 15.0).abs() < 1e-9);
        assert_eq!(pixel_lines(&mut acc, -10.0, 20.0), -1);
    }

    #[test]
    fn shift_drag_inside_mouse_reporting_app_starts_fresh_selection() {
        // Inside tmux/vim/htop (mouse_reporting = true):
        // With no active selection, even if a stale last_click exists, Shift is a
        // mouse-reporting bypass -> MUST NOT extend from stale last_click!
        assert!(!should_extend_selection(true, false, true, true));
        assert!(!should_extend_selection(true, false, false, true));
        // If a selection IS currently active, Shift+Click extends it.
        assert!(should_extend_selection(true, true, true, true));
        assert!(should_extend_selection(true, true, false, true));

        // Normal shell (mouse_reporting = false):
        // Shift+Click extends from either an active selection or recent last_click.
        assert!(should_extend_selection(true, false, true, false));
        assert!(should_extend_selection(true, true, false, false));
        assert!(!should_extend_selection(true, false, false, false));
        assert!(!should_extend_selection(false, true, true, false));
    }

    #[test]
    fn wheel_reports_use_the_negotiated_encoding() {
        assert_eq!(wheel_report(MouseEncoding::Sgr, true, 4, 9), b"\x1b[<64;10;5M".to_vec());
        assert_eq!(wheel_report(MouseEncoding::Sgr, false, 0, 0), b"\x1b[<65;1;1M".to_vec());
        assert_eq!(
            wheel_report(MouseEncoding::Default, false, 4, 9),
            vec![0x1b, b'[', b'M', 32 + 65, 32 + 10, 32 + 5]
        );
        // X10 coordinates saturate instead of overflowing.
        let v = wheel_report(MouseEncoding::Default, true, 1000, 1000);
        assert_eq!((v[4], v[5]), (255, 255));
    }

    #[test]
    fn scroll_terminal_visual_steps_atomically_over_collapsed_block() {
        let mut pane = crate::window::Pane::scripted(0, 40, 4);
        // Emit an OSC 133 block with 12 output lines and collapse it.
        let mut s = String::from("\x1b]133;A\x07$ \x1b]133;B\x07seq 12\x1b]133;C\x07\r\n");
        for i in 1..=12 {
            s.push_str(&format!("line {i}\r\n"));
        }
        s.push_str("\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        pane.feed(s.as_bytes());
        assert!(pane.terminal.blocks.block_count() >= 1);
        assert!(pane.terminal.scrollback.len() >= 8);
        pane.terminal.blocks.toggle_collapse(0);
        let folds = crate::blocks_ui::view::folds_of(&pane.terminal.blocks);
        assert_eq!(folds.len(), 1);
        let fold_hidden = folds[0].end - folds[0].start + 1;
        assert!(fold_hidden >= 5);

        // Step up one visual row at a time until we cross the collapsed block:
        // the crossing step must jump by more than 1 raw row.
        let mut max_jump = 0usize;
        let mut steps = 0usize;
        for _ in 0..8 {
            let before = pane.terminal.scroll_offset;
            scroll_terminal_visual(&mut pane.terminal, 1);
            let jump = pane.terminal.scroll_offset.saturating_sub(before);
            max_jump = max_jump.max(jump);
            steps += 1;
            if pane.terminal.scroll_offset >= pane.terminal.scrollback.len() {
                break;
            }
        }
        assert!(max_jump > 1, "visual scroll must jump atomically across folded block (max_jump={max_jump})");

        // Scrolling back down the same number of visual steps returns to bottom (0).
        scroll_terminal_visual(&mut pane.terminal, -(steps as isize));
        assert_eq!(pane.terminal.scroll_offset, 0);
    }

    #[test]
    fn scrollbar_metrics_drag_and_paging_respect_collapsed_blocks() {
        let mut pane = crate::window::Pane::scripted(0, 40, 10);
        // Feed 80 lines across two OSC 133 blocks so raw scrollback > 0.
        let mut feed = String::new();
        for blk in 0..2 {
            feed.push_str(&format!("\x1b]133;A\x07$ \x1b]133;B\x07cmd {blk}\x1b]133;C\x07\r\n"));
            for i in 0..35 {
                feed.push_str(&format!("out {blk}-{i}\r\n"));
            }
            feed.push_str("\x1b]133;D;0\x07");
        }
        feed.push_str("\x1b]133;A\x07$ \x1b]133;B\x07");
        pane.feed(feed.as_bytes());

        let (vis_rows_open, vis_sb_open, vis_off_open) =
            visual_scrollbar_metrics(&pane.terminal).expect("scrollable before fold");
        assert_eq!(vis_rows_open, 10);
        assert_eq!(vis_off_open, 0);

        // Collapse block 1 (35 output lines -> 1 placeholder row, saving 34 visual rows).
        pane.terminal.blocks.toggle_collapse(1);
        let (vis_rows, vis_sb, vis_off) =
            visual_scrollbar_metrics(&pane.terminal).expect("still scrollable after 1 fold");
        assert_eq!(vis_rows, 10);
        assert!(vis_sb + 30 <= vis_sb_open, "collapsed block must shrink visual scrollback");
        assert_eq!(vis_off, 0);

        // Thumb at bottom of 200px track hits Thumb near bottom and PageUp above it.
        let th = scrollbar::thumb_scaled(200, vis_rows, vis_sb, vis_off, 1.0).unwrap();
        assert!(matches!(
            scrollbar::hit_track_scaled(200, vis_rows, vis_sb, vis_off, th.y + 1, 1.0),
            Some(TrackHit::Thumb { .. })
        ));
        assert_eq!(
            scrollbar::hit_track_scaled(200, vis_rows, vis_sb, vis_off, 0, 1.0),
            Some(TrackHit::PageUp)
        );

        // Dragging thumb to top (0) maps visual offset -> full raw scrollback and bumps scroll_gen.
        let gen_before = pane.terminal.scroll_gen();
        drag_terminal_scrollbar(&mut pane.terminal, 200, 0, 1.0);
        assert!(pane.terminal.scroll_gen() > gen_before, "scrollbar drag must bump scroll_gen");
        let (_, vis_sb_top, vis_off_top) = visual_scrollbar_metrics(&pane.terminal).unwrap();
        assert_eq!(vis_off_top, vis_sb_top);

        // Dragging thumb to bottom returns raw scroll_offset to 0.
        drag_terminal_scrollbar(&mut pane.terminal, 200, 200, 1.0);
        assert_eq!(pane.terminal.scroll_offset, 0);

        // If collapsing ALL blocks leaves <= rows visual rows total, scrollbar disappears cleanly.
        pane.terminal.blocks.toggle_collapse(0);
        assert_eq!(visual_scrollbar_metrics(&pane.terminal), None);
    }
}
