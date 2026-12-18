//! IME (input method editor) support: preedit tracking, commit routing,
//! candidate-window positioning and inline preedit rendering.

use unicode_width::UnicodeWidthChar;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::Ime;

use crate::network::{SshDialogKey, WvDialogKey};
use crate::tools::command_palette::PaletteKey;
use crate::tools::history::{HistoryAction, HistoryKey};
use crate::tools::regex_playground::RegexKey;
use crate::renderer::Renderer;
use crate::window::{PaneRect, WindowManager};
use winit::window::Window;

use super::overlays::{self, OverlayId};
use super::App;

/// True when any UI overlay / text field / dock owns IME instead of the terminal.
fn ui_owns_ime(app: &App) -> bool {
    overlays::any_modal_open(app)
        || app.win.mui.tabs.editor.is_some()
        || app.win.inline_ai.popover.is_some()
        || app.win.browser.editing
        || app.win.chat.focused
        || app.win.agents_ui.composing()
}

pub fn handle_ime(app: &mut App, ime: Ime) {
    match ime {
        Ime::Enabled | Ime::Disabled => {
            let had = !app.win.ime_preedit.is_empty() || app.win.ime_preedit_cursor.is_some();
            app.win.ime_preedit.clear();
            app.win.ime_preedit_cursor = None;
            if had {
                app.request_redraw();
            }
        }
        Ime::Preedit(text, cursor) => {
            if !text.is_empty() && !ui_owns_ime(app) {
                let p = app.win.wm.active_pane_mut();
                if !p.terminal.is_alt_screen() && p.terminal.is_scrolled_back() {
                    p.terminal.scroll_to_bottom();
                }
            }
            if app.win.ime_preedit != text || app.win.ime_preedit_cursor != cursor {
                app.win.ime_preedit = text;
                app.win.ime_preedit_cursor = cursor;
                app.request_redraw();
            }
        }
        Ime::Commit(text) => {
            app.win.ime_preedit.clear();
            app.win.ime_preedit_cursor = None;
            if text.is_empty() {
                app.request_redraw();
                return;
            }
            commit_text(app, &text);
        }
    }
}

/// Route committed IME text strictly following the unified modal layering:
/// BlockingModal > FullOverlay > TransientPopover > BrowserEditing > Docks > Terminal.
fn commit_text(app: &mut App, text: &str) {
    // 1. BlockingModal layer (Confirm, ExecPreview, SshDialog, WebViewDialog).
    if let Some(blocking) = overlays::active_blocking(app) {
        match blocking {
            OverlayId::Confirm | OverlayId::ExecPreview => return,
            OverlayId::SshDialog => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    let _ = app.win.ssh_dialog.handle_key(SshDialogKey::Char(c));
                }
                app.request_redraw();
            }
            OverlayId::WebViewDialog => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    let _ = app.win.webview_dialog.handle_key(WvDialogKey::Char(c));
                }
                app.request_redraw();
            }
            _ => {}
        }
        return;
    }

    // 2. FullOverlay layer (single source of truth via overlays::active_modal).
    // Includes UiGallery and all non-text modals so commits never leak to PTY.
    if let Some(modal) = overlays::active_modal(app) {
        match modal {
            OverlayId::CommandPalette => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    let _ = app.win.command_palette.handle_key(PaletteKey::Char(c));
                }
                overlays::sync_palette_preview(app);
                app.request_redraw();
            }
            OverlayId::Search => {
                let _ = app.win.search.insert_str(text);
                overlays::run_search_update(app);
                app.request_redraw();
            }
            OverlayId::RegexPlayground => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    app.win.regex_playground.handle_key(RegexKey::Char(c));
                }
                app.request_redraw();
            }
            OverlayId::History => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    if let Some(action) = app.win.history.handle_key(HistoryKey::Char(c)) {
                        match action {
                            HistoryAction::Execute(cmd) => {
                                overlays::execute_panel_command(app, &cmd);
                            }
                            HistoryAction::Insert(cmd) => {
                                overlays::insert_panel_command(app, &cmd);
                            }
                        }
                    }
                }
                app.request_redraw();
            }
            OverlayId::Workflow => {
                app.workflows.ui.insert_text(text);
                app.request_redraw();
            }
            // Non-text overlays (Tutorial, TimeWarp, UiGallery, ObserverSummary,
            // Welcome, Preferences, FileManager, GitPanel, Docker, Review, etc.): drop.
            _ => {}
        }
        return;
    }

    // 3. TransientPopover layer (menus, inline tab rename, Cmd+K popover).
    if app.win.mui.menu.visible || app.win.tab_menu.visible {
        return;
    }
    if super::tabs::insert_text(app, text) {
        return;
    }
    if crate::ai::inline::insert_text(app, text) {
        return;
    }

    // 4. BrowserEditing layer (strictly below modals and transient popovers).
    if app.win.browser.editing {
        app.win.browser.field.insert_str(text);
        app.request_redraw();
        return;
    }

    // 5. Docked sidebars (AI chat, Mission Control reply composer).
    if app.win.chat.focused {
        crate::ai::chat::insert_text(app, text);
        app.request_redraw();
        return;
    }
    if crate::agents::runtime::insert_text(app, text) {
        app.request_redraw();
        return;
    }

    // 6. Terminal PTY.
    if app.win.autocomplete.visible {
        app.win.autocomplete.dismiss();
    }
    if app.win.selection.active {
        super::mouse::clear_selection(app);
    }
    if app.config.scroll_on_input {
        let p = app.win.wm.active_pane_mut();
        if !p.terminal.is_alt_screen() {
            p.terminal.scroll_to_bottom();
        }
    }
    super::shortcuts::reset_cursor_blink(app);
    let bytes = text.as_bytes();
    if app.win.broadcast {
        for pane in app.win.wm.active_tab_mut().panes_mut() {
            pane.write(bytes);
        }
    } else {
        app.win.wm.active_pane_mut().write(bytes);
    }
    if app.process_all_output() {
        app.win.wm.flush_all_responses();
    }
    app.request_redraw();
}

/// Active pane's pixel rectangle inside `content_area`.
pub fn active_pane_rect(wm: &WindowManager, content_area: PaneRect) -> PaneRect {
    wm.pane_layouts(content_area)
        .into_iter()
        .find(|(_, _, active)| *active)
        .map(|(_, r, _)| r)
        .unwrap_or(content_area)
}

/// Active pane rect and visible cursor cell rect `(pane_rect, cx, cy, cw, ch)`,
/// fold- and scroll-aware. Returns `None` when the cursor is scrolled off-screen
/// or hidden inside a collapsed command block.
pub fn visible_cursor_cell_rect(
    wm: &WindowManager,
    renderer: &Renderer,
    content_area: PaneRect,
) -> Option<(PaneRect, usize, usize, usize, usize)> {
    let cw = renderer.cell_width().max(1);
    let ch = renderer.cell_height().max(1);
    let rect = active_pane_rect(wm, content_area);
    let term = &wm.active_pane().terminal;
    let cursor_abs = term.scrollback.len() + term.cursor_row;
    let screen_row = crate::blocks_ui::view::view_abs_rows(term)
        .iter()
        .position(|r| *r == Some(cursor_abs))?;
    let max_col = (rect.width / cw).saturating_sub(1);
    let cx = rect.x + term.cursor_col.min(max_col) * cw;
    let cy = rect.y + screen_row * ch;
    Some((rect, cx, cy, cw, ch))
}

/// Pixel rect (x, y, w, h) of the active pane's cursor cell (falling back to the
/// bottom-left of the active pane when scrolled off-screen so OS IME popups
/// remain anchored inside the active split).
fn cursor_cell_rect(
    wm: &WindowManager,
    renderer: &Renderer,
    content_area: PaneRect,
) -> (usize, usize, usize, usize) {
    if let Some((_, cx, cy, cw, ch)) = visible_cursor_cell_rect(wm, renderer, content_area) {
        return (cx, cy, cw, ch);
    }
    let cw = renderer.cell_width().max(1);
    let ch = renderer.cell_height().max(1);
    let rect = active_pane_rect(wm, content_area);
    let cy = rect.bottom().saturating_sub(ch).max(rect.y);
    (rect.x, cy, cw, ch)
}

/// Tell the OS where the cursor is so the candidate window follows it.
/// Only calls into winit when the area changed. Takes disjoint `App` fields so
/// it can be called while the softbuffer surface is mutably borrowed.
pub fn update_cursor_area(
    wm: &WindowManager,
    renderer: &Renderer,
    window: &Window,
    last_area: &mut Option<(i32, i32, u32, u32)>,
    content_area: PaneRect,
) {
    set_cursor_area(window, last_area, cursor_cell_rect(wm, renderer, content_area));
}

/// Like [`update_cursor_area`] for an explicit pixel rect (x, y, w, h), e.g.
/// the caret of an overlay text field.
pub fn set_cursor_area(
    window: &Window,
    last_area: &mut Option<(i32, i32, u32, u32)>,
    (x, y, w, h): (usize, usize, usize, usize),
) {
    let area = (x as i32, y as i32, w as u32, h as u32);
    if *last_area == Some(area) {
        return;
    }
    *last_area = Some(area);
    window.set_ime_cursor_area(
        PhysicalPosition::new(area.0, area.1),
        PhysicalSize::new(area.2.max(1), area.3.max(1)),
    );
}

/// Display cell width of an IME preedit string, properly treating width-0
/// combining marks / variation selectors as 0 cells (at least 1 cell for any
/// non-empty composition so standalone combining marks remain visible).
pub(crate) fn preedit_display_width(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    s.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>().max(1)
}

/// Compute horizontal `(x0, box_w, draw_cells)` for an inline IME preedit box
/// strictly clipped inside `[clip_x, clip_x + clip_w)` and `[0, buf_w)`.
/// Returns `None` when the clip region cannot fit even 1 cell.
pub(crate) fn preedit_box_bounds(
    clip_x: usize,
    clip_w: usize,
    buf_w: usize,
    cx: usize,
    cw: usize,
    cells: usize,
) -> Option<(usize, usize, usize)> {
    let cw = cw.max(1);
    let right = clip_x.saturating_add(clip_w).min(buf_w);
    let avail_w = right.saturating_sub(clip_x);
    if avail_w < cw || cells == 0 {
        return None;
    }
    let max_cells = (avail_w / cw).max(1);
    let draw_cells = cells.min(max_cells);
    let box_w = (draw_cells * cw).min(avail_w);
    let x0 = cx.clamp(clip_x, right.saturating_sub(box_w));
    Some((x0, box_w, draw_cells))
}

/// Draw an IME preedit box clipped inside `[clip_x, clip_x + clip_w)` at `cy`.
/// Returns the caret pixel rect `(x, y, w, h)` for `set_cursor_area`.
#[allow(clippy::too_many_arguments)]
pub fn render_preedit_clipped(
    renderer: &mut Renderer,
    preedit: &str,
    cursor: Option<(usize, usize)>,
    buffer: &mut [u32],
    buf_w: usize,
    buf_h: usize,
    clip_x: usize,
    clip_w: usize,
    cx: usize,
    cy: usize,
) -> Option<(usize, usize, usize, usize)> {
    if preedit.is_empty() || buf_w == 0 {
        return None;
    }
    let cw = renderer.cell_width().max(1);
    let ch = renderer.cell_height().max(1);
    if cy + ch > buf_h {
        return None;
    }
    let cells = preedit_display_width(preedit);
    let (x0, box_w, draw_cells) = preedit_box_bounds(clip_x, clip_w, buf_w, cx, cw, cells)?;

    let theme = &renderer.theme;
    let dark = crate::ui::kit::luminance(theme.bg) < 0.4;
    let lift = if dark { (255, 255, 255) } else { (0, 0, 0) };
    let bg = crate::ui::pack_rgb(crate::ui::kit::mix(theme.bg, lift, 0.12));
    let clause_bg = crate::ui::pack_rgb(crate::ui::kit::mix(theme.bg, lift, 0.22));
    let fg = theme.fg;
    let ul = crate::ui::pack_rgb(theme.cursor);
    let ul_dim = crate::ui::pack_rgb(crate::ui::dim(theme.cursor, 0.55));

    crate::ui::fill_rect(buffer, buf_w, x0, cy, box_w, ch, bg);

    // Map byte range `cursor` -> cell range (honoring width-0 combining marks).
    let byte_to_col = |byte_idx: usize| -> usize {
        let clamped = byte_idx.min(preedit.len());
        let mut col = 0usize;
        for (bi, c) in preedit.char_indices() {
            if bi >= clamped {
                break;
            }
            col += c.width().unwrap_or(0);
        }
        col.min(draw_cells)
    };
    let clause = cursor.map(|(s, e)| (byte_to_col(s), byte_to_col(e)));
    if let Some((cs, ce)) = clause {
        if ce > cs {
            let cw_px = ((ce - cs) * cw).min(box_w.saturating_sub(cs * cw));
            crate::ui::fill_rect(buffer, buf_w, x0 + cs * cw, cy, cw_px, ch, clause_bg);
        }
    }

    let mut col = 0usize;
    let mut last_col = 0usize;
    for c in preedit.chars() {
        let w = c.width().unwrap_or(0);
        if w > 0 && col + w > draw_cells {
            break;
        }
        let draw_col = if w == 0 { last_col } else { col };
        let mut tmp = [0u8; 4];
        let s: &str = c.encode_utf8(&mut tmp);
        crate::ui::render_text(buffer, buf_w, &mut renderer.font, s, x0 + draw_col * cw, cy, fg);
        if w > 0 {
            last_col = col;
            col += w;
        }
    }

    // 1px baseline underline across the whole preedit, plus thicker 2px
    // accent underline under the active clause (or 2px caret bar if collapsed).
    let uy_base = (cy + ch).saturating_sub(1);
    crate::ui::fill_rect(buffer, buf_w, x0, uy_base, box_w, 1, ul_dim);
    let caret_x = match clause {
        Some((cs, ce)) if ce > cs => {
            let uy = (cy + ch).saturating_sub(2);
            let cw_px = ((ce - cs) * cw).min(box_w.saturating_sub(cs * cw));
            crate::ui::fill_rect(buffer, buf_w, x0 + cs * cw, uy, cw_px, 2, ul);
            x0 + cs * cw
        }
        Some((cs, _)) => {
            let cx_bar = (x0 + cs * cw).min(x0 + box_w.saturating_sub(2));
            crate::ui::fill_rect(buffer, buf_w, cx_bar, cy, 2, ch, ul);
            cx_bar
        }
        None => {
            let uy = (cy + ch).saturating_sub(2);
            crate::ui::fill_rect(buffer, buf_w, x0, uy, box_w, 2, ul);
            x0 + box_w
        }
    };
    Some((caret_x, cy, cw, ch))
}

/// Draw the in-progress composition inline at the terminal cursor, strictly
/// clipped to the active split `pane_rect` (never bleeding across split
/// dividers) and hidden when the cursor is scrolled off-screen.
#[allow(clippy::too_many_arguments)]
pub fn render_preedit(
    wm: &WindowManager,
    renderer: &mut Renderer,
    preedit: &str,
    cursor: Option<(usize, usize)>,
    buffer: &mut [u32],
    buf_w: usize,
    buf_h: usize,
    content_area: PaneRect,
) {
    if preedit.is_empty() || buf_w == 0 || buf_h == 0 {
        return;
    }
    let Some((pane_rect, cx, cy, _cw, ch)) = visible_cursor_cell_rect(wm, renderer, content_area) else {
        return;
    };
    if cy + ch > pane_rect.bottom().min(buf_h) {
        return;
    }
    let _ = render_preedit_clipped(
        renderer,
        preedit,
        cursor,
        buffer,
        buf_w,
        buf_h,
        pane_rect.x,
        pane_rect.width,
        cx,
        cy,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_width_handles_ascii_cjk_and_combining_marks() {
        assert_eq!(preedit_display_width(""), 0);
        assert_eq!(preedit_display_width("abc"), 3);
        assert_eq!(preedit_display_width("中文"), 4);
        // Combining acute accent (U+0301) is width 0: "e\u{0301}" is 1 cell, not 2!
        assert_eq!(preedit_display_width("e\u{0301}"), 1);
        assert_eq!(preedit_display_width("a\u{0301}中\u{0308}b"), 4);
        // Standalone combining mark gets at least 1 cell so it stays visible.
        assert_eq!(preedit_display_width("\u{0301}"), 1);
    }

    #[test]
    fn preedit_box_clips_strictly_inside_split_pane_rect() {
        // Left split occupies x = 10..210 (width 200) inside an 800px window.
        // Cursor near the right divider at x = 190, preedit is 6 cells * 10px = 60px.
        let (x0, box_w, draw_cells) = preedit_box_bounds(10, 200, 800, 190, 10, 6).unwrap();
        assert_eq!(draw_cells, 6);
        assert_eq!(box_w, 60);
        assert_eq!(x0, 150);
        assert!(x0 >= 10 && x0 + box_w <= 210, "must never bleed across split divider");

        // Preedit wider than the entire split pane truncates to pane width.
        let (x0, box_w, draw_cells) = preedit_box_bounds(220, 100, 800, 250, 10, 25).unwrap();
        assert_eq!(draw_cells, 10);
        assert_eq!(box_w, 100);
        assert_eq!(x0, 220);
        assert_eq!(x0 + box_w, 320);

        // Degenerate pane narrower than 1 cell returns None.
        assert_eq!(preedit_box_bounds(220, 4, 800, 220, 10, 3), None);
    }
}
