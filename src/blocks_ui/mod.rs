//! Warp-style command blocks UI: gutter bars, separators, header chips,
//! failed-block tint, hover toolbar, collapsing, block selection and
//! keyboard navigation.
//!
//! # Design
//!
//! * Block data comes from `terminal.blocks` (OSC 133, per pane).
//! * **Painting** is a pure overlay pass on the output buffer
//!   ([`draw::draw`], called after `render_tabbed_with_cmd`). Nothing block
//!   related is stored in the renderer's persistent back buffer or row
//!   hashes, so damage tracking stays exact: every frame the overlay is
//!   recomputed from the current view + block state.
//! * **Collapsing** changes *which lines* a pane shows, so it lives in the
//!   view model ([`view::build_view`]): the renderer asks
//!   [`view::folded_view`] and, when a collapsed block is on screen, renders
//!   those rows (real lines + one placeholder row per fold) instead of
//!   `Terminal::visible_rows()`. Row hashes are content based, so damage
//!   tracking needs no change.
//! * Hit-testing and painting share the same geometry ([`view::pane_view`],
//!   [`view::spans_of`], [`view::toolbar_layout`]).
//! * Hooks into the app: [`on_mouse_move`], [`on_click`], [`on_key`],
//!   [`tick`] and [`draw::draw`].

pub mod draw;
pub mod view;

use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::app::App;
use crate::terminal::Terminal;
use crate::tools::blocks::CommandBlock;
use view::{Button, Span, ViewRow};

/// Redraw cadence while a block is running (pulsing bar, live duration).
const ANIM_INTERVAL: Duration = Duration::from_millis(125);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hover {
    pub tab: usize,
    pub pane: usize,
    pub block: usize,
    pub button: Option<Button>,
}

pub struct BlocksUi {
    pub hover: Option<Hover>,
    /// Selected block: (tab, pane, block index).
    pub selected: Option<(usize, usize, usize)>,
    pub toasts: crate::ui::toast::ToastManager,
    last_anim: Instant,
}

impl BlocksUi {
    pub fn new() -> Self {
        Self {
            hover: None,
            selected: None,
            toasts: crate::ui::toast::ToastManager::new(),
            last_anim: Instant::now(),
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<String>) {
        self.toasts.info(msg);
    }

    pub fn show_toast_severity(&mut self, msg: impl Into<String>, severity: crate::ui::toast::ToastSeverity) {
        self.toasts.show(msg, severity);
    }

    #[allow(dead_code)]
    pub fn active_toast(&self) -> Option<&str> {
        self.toasts.active().map(|t| t.message.as_str())
    }

    /// Clear selection/hover state (e.g. on tab close, pane close, or tab switch).
    pub fn clear_interaction(&mut self) {
        self.selected = None;
        self.hover = None;
    }

    /// Remap stored tab indices after closing tab `closed`.
    pub fn on_tab_closed(&mut self, closed: usize) {
        if let Some((t, p, b)) = self.selected {
            self.selected = crate::ui::tabbar::remap_after_close(t, closed).map(|nt| (nt, p, b));
        }
        if let Some(h) = self.hover {
            self.hover = crate::ui::tabbar::remap_after_close(h.tab, closed)
                .map(|nt| Hover { tab: nt, ..h });
        }
    }

    /// Remap stored tab indices after moving a tab from `from` to `to`.
    pub fn on_tab_moved(&mut self, from: usize, to: usize) {
        if let Some((t, p, b)) = self.selected {
            self.selected = Some((crate::ui::tabbar::remap_after_move(t, from, to), p, b));
        }
        if let Some(h) = self.hover {
            self.hover = Some(Hover { tab: crate::ui::tabbar::remap_after_move(h.tab, from, to), ..h });
        }
    }
}

/// Block geometry of one pane for the current frame.
pub struct PaneGeom {
    pub view: Vec<ViewRow>,
    pub spans: Vec<Span>,
}

/// Geometry for a pane, or `None` if it has no OSC 133 blocks / is on the
/// alternate screen.
pub fn pane_geom(t: &Terminal) -> Option<PaneGeom> {
    if t.is_alt_screen() || !t.blocks.osc_seen() || t.blocks.block_count() == 0 {
        return None;
    }
    let view = view::pane_view(t);
    let lookup = |l: usize| t.blocks.block_at_line(l).map(|(i, _)| i);
    let spans = view::spans_of(&view, &lookup);
    Some(PaneGeom { view, spans })
}

fn modal_open(app: &App) -> bool {
    crate::app::overlays::any_modal_open(app)
}

/// What is under the mouse.
struct Hit {
    tab: usize,
    pane: usize,
    span: Span,
    in_view_folded: bool,
    button: Option<Button>,
    in_gutter: bool,
}

fn hit_test(app: &App) -> Option<Hit> {
    if modal_open(app) {
        return None;
    }
    let (px, py) = (app.win.cursor_x, app.win.cursor_y);
    let area = app.content_area();
    let tab = app.pane_at_point(px, py)?;
    let rect = app.win.wm.pane_layouts(area).into_iter().find(|(i, _, _)| *i == tab).map(|(_, r, _)| r)?;
    // The gutter bar may sit in the gap left of the text (see draw::gutter_room).
    let room = draw::gutter_room(app.win.wm.pane_inset, rect.x <= area.x);
    if px + room < rect.x || px >= rect.x + rect.width || py < rect.y {
        return None;
    }
    let pane = app.win.wm.active_tab().pane(tab)?;
    let t = &pane.terminal;
    if t.mouse_mode != crate::terminal::MouseMode::None && !app.win.modifiers.shift_key() {
        return None;
    }
    let geom = pane_geom(t)?;
    let cw = app.win.renderer.cell_width().max(1);
    let ch = app.win.renderer.cell_height().max(1);
    let scale = app.win.renderer.effective_scale();
    let (row, span) = view::span_at_y(&geom.spans, py, rect.y, ch, geom.view.len())?;
    let block = t.blocks.get(span.block)?;
    let collapsed = block.collapsed;
    let tb = view::toolbar_layout_scaled(
        rect.x,
        rect.width,
        rect.y + span.first * ch,
        cw,
        ch,
        block.running,
        collapsed,
        scale,
    );
    let button = tb.button_at(px, py);
    let gutter_w = (cw / 2).max(8);
    Some(Hit {
        tab: app.win.wm.active_tab,
        pane: tab,
        span,
        in_view_folded: matches!(geom.view[row], ViewRow::Folded { .. }),
        button,
        in_gutter: px < rect.x + gutter_w,
    })
}

/// Mouse moved. Updates hover state and the cursor icon. Returns true when the
/// pointer is over a block control (toolbar button / gutter / fold row).
pub fn on_mouse_move(app: &mut App) -> bool {
    let hit = hit_test(app);
    let new = hit.as_ref().map(|h| Hover { tab: h.tab, pane: h.pane, block: h.span.block, button: h.button });
    if new != app.win.blocks_ui.hover {
        app.win.blocks_ui.hover = new;
        app.request_redraw();
    }
    let interactive = hit.as_ref().is_some_and(|h| h.button.is_some() || h.in_gutter || h.in_view_folded);
    if interactive {
        app.set_cursor(winit::window::CursorIcon::Pointer);
    }
    interactive
}

/// Left mouse press. Returns true if the click was consumed.
pub fn on_click(app: &mut App) -> bool {
    let Some(hit) = hit_test(app) else {
        if app.win.blocks_ui.selected.take().is_some() {
            app.request_redraw();
        }
        return false;
    };
    let (tab, pane, block) = (hit.tab, hit.pane, hit.span.block);
    if let Some(btn) = hit.button {
        run_button(app, pane, block, btn);
        app.request_redraw();
        return true;
    }
    if hit.in_gutter {
        let key = (tab, pane, block);
        app.win.blocks_ui.selected = if app.win.blocks_ui.selected == Some(key) { None } else { Some(key) };
        app.win.selection.clear();
        app.request_redraw();
        return true;
    }
    if hit.in_view_folded {
        run_button(app, pane, block, Button::Collapse);
        app.request_redraw();
        return true;
    }
    if app.win.blocks_ui.selected.take().is_some() {
        app.request_redraw();
    }
    false
}

/// Pure key decision for a selected command block (unit-testable without an `App`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectedKeyDecision {
    /// Deselect block and consume the key (Esc).
    Dismiss,
    /// Run a block action (requires primary modifier so bare typing is never hijacked).
    Action(Button),
    /// Normal typing key while a block is selected: deselect and pass key through to PTY.
    DeselectAndPass,
    /// Unrelated modifier / non-typing key: leave selection alone and pass through.
    PassThrough,
}

fn decide_selected_key(
    key: &Key,
    super_key: bool,
    ctrl_key: bool,
    alt_key: bool,
    shift_key: bool,
    is_mac: bool,
    has_selection: bool,
) -> SelectedKeyDecision {
    let no_mod = !super_key && !ctrl_key && !alt_key && !shift_key;
    if no_mod && matches!(key, Key::Named(NamedKey::Escape)) {
        return SelectedKeyDecision::Dismiss;
    }
    let primary = if is_mac {
        super_key && !ctrl_key && !alt_key
    } else {
        ctrl_key && shift_key && !alt_key && !super_key
    };
    if primary {
        match key {
            Key::Named(NamedKey::Enter) if !is_mac || !shift_key => {
                return SelectedKeyDecision::Action(Button::Rerun);
            }
            Key::Character(s) if s.eq_ignore_ascii_case("c") && !has_selection => {
                if is_mac && shift_key {
                    return SelectedKeyDecision::Action(Button::CopyCmd);
                }
                return SelectedKeyDecision::Action(Button::CopyOutput);
            }
            _ => {}
        }
    }
    // Any bare typing / editing / whitespace key (including bare r, Enter, Space, f, c, y)
    // MUST NEVER be hijacked into executing Rerun or folding mid-command: immediately
    // deselect the block and pass the key straight through to the shell!
    let plain_typing = !super_key && !ctrl_key && !alt_key;
    if plain_typing
        && matches!(
            key,
            Key::Character(_)
                | Key::Named(
                    NamedKey::Enter
                        | NamedKey::Space
                        | NamedKey::Backspace
                        | NamedKey::Delete
                        | NamedKey::Tab
                )
        )
    {
        return SelectedKeyDecision::DeselectAndPass;
    }
    SelectedKeyDecision::PassThrough
}

/// Keyboard shortcuts. Call before the generic Cmd+C handling.
pub fn on_key(app: &mut App, event: &KeyEvent) -> bool {
    if modal_open(app) {
        return false;
    }
    // Never intercept keys inside full-screen alt-screen TUI apps (vim, tmux, htop).
    if app.win.wm.active_pane().terminal.is_alt_screen() {
        if app.win.blocks_ui.selected.take().is_some() {
            app.request_redraw();
        }
        return false;
    }
    let m = app.win.modifiers;
    let active_tab = app.win.wm.active_tab;
    let active_pane = app.win.wm.active_tab().active;

    if let Some((tab, pane, block)) = app.win.blocks_ui.selected {
        // Stale selection on another tab/pane: clear and pass through.
        if tab != active_tab || pane != active_pane {
            app.win.blocks_ui.selected = None;
            app.request_redraw();
            return false;
        }
        match decide_selected_key(
            &event.logical_key,
            m.super_key(),
            m.control_key(),
            m.alt_key(),
            m.shift_key(),
            cfg!(target_os = "macos"),
            app.win.selection.active,
        ) {
            SelectedKeyDecision::Dismiss => {
                app.win.blocks_ui.selected = None;
                app.request_redraw();
                return true;
            }
            SelectedKeyDecision::Action(btn) => {
                run_button(app, pane, block, btn);
                app.request_redraw();
                return true;
            }
            SelectedKeyDecision::DeselectAndPass => {
                app.win.blocks_ui.selected = None;
                app.request_redraw();
                return false;
            }
            SelectedKeyDecision::PassThrough => {}
        }
    }

    // Block output copy chord when no text selection is active:
    // Cmd+Shift+C on macOS (or Ctrl+Alt+C on non-macOS).
    // Note: block jump (`Cmd+Shift+Up/Down` / `Ctrl+Shift+Up/Down`) is owned by
    // `ExtendedAction::BlockJumpPrev/Next` in `keymap` so user overrides work.
    let copy_chord = if cfg!(target_os = "macos") {
        m.super_key() && m.shift_key() && !m.control_key() && !m.alt_key()
    } else {
        m.control_key() && m.alt_key() && !m.super_key() && !m.shift_key()
    };
    if copy_chord {
        if let Key::Character(s) = &event.logical_key {
            if s.eq_ignore_ascii_case("c") {
                if let Some((pane, block)) = target_block(app) {
                    copy_output(app, pane, block);
                    return true;
                }
            }
        }
    }
    false
}

/// Redraw scheduling: pulsing/live-duration frames while a block runs and
/// toast expiry. Lowers `wake_at` when it needs to be woken.
pub fn tick(app: &mut App, wake_at: &mut Instant) {
    let now = Instant::now();
    let (expired, next_toast) = app.win.blocks_ui.toasts.tick(now);
    if expired {
        app.request_redraw();
    }
    if let Some(end) = next_toast {
        *wake_at = (*wake_at).min(end);
    }
    let running = app.win.wm.active_tab().panes().iter().any(|p| {
        !p.terminal.is_alt_screen() && p.terminal.blocks.running_osc_elapsed_ms().is_some()
    });
    if running {
        let next = app.win.blocks_ui.last_anim + ANIM_INTERVAL;
        if now >= next {
            app.win.blocks_ui.last_anim = now;
            app.request_redraw();
        }
        *wake_at = (*wake_at).min(app.win.blocks_ui.last_anim + ANIM_INTERVAL);
    }
}

// ── Navigation ──

pub fn jump_block(app: &mut App, dir: i32) -> bool {
    let t = &mut app.win.wm.active_pane_mut().terminal;
    if t.is_alt_screen() || !t.blocks.osc_seen() || t.blocks.blocks().is_empty() {
        return false;
    }
    let v = view::pane_view(t);
    let Some(top) = v.first().map(|r| r.abs()) else { return false };
    let blocks = t.blocks.blocks();
    let target = if dir < 0 {
        blocks.iter().rev().find(|b| b.command_line < top)
    } else {
        blocks.iter().find(|b| b.command_line > top)
    };
    match target {
        Some(b) => {
            let folds = view::folds_of(&t.blocks);
            let total = t.scrollback.len() + t.grid.len();
            let off = view::scroll_offset_for_top(total, t.rows.min(t.grid.len()), &folds, b.command_line);
            t.scroll_offset = off.min(t.scrollback.len());
        }
        None if dir > 0 => t.scroll_to_bottom(),
        None => {}
    }
    app.request_redraw();
    true
}

/// Block targeted by block-level shortcuts: selected, else hovered, else the
/// last finished block of the active pane. Returns (pane idx, block idx).
fn target_block(app: &App) -> Option<(usize, usize)> {
    let tab = app.win.wm.active_tab;
    if let Some((t, p, b)) = app.win.blocks_ui.selected {
        if t == tab {
            return Some((p, b));
        }
    }
    if let Some(h) = app.win.blocks_ui.hover {
        if h.tab == tab && app.win.cursor_y >= app.tab_bar_height() {
            return Some((h.pane, h.block));
        }
    }
    let p = app.win.wm.active_tab().active;
    let t = &app.win.wm.active_pane().terminal;
    t.blocks.blocks().len().checked_sub(1).map(|b| (p, b))
}

// ── Actions ──

/// Owned copy of the block fields the actions need.
struct BlockInfo {
    command: String,
    exit_code: Option<i32>,
    output_start: usize,
    output_end: usize,
    running: bool,
}

impl BlockInfo {
    fn of(b: &CommandBlock) -> Self {
        Self {
            command: b.command.clone(),
            exit_code: b.exit_code,
            output_start: b.output_start,
            output_end: b.output_end,
            running: b.running,
        }
    }
}

fn block_info(app: &App, pane: usize, block: usize) -> Option<(BlockInfo, String)> {
    let t = &app.win.wm.active_tab().pane(pane)?.terminal;
    let b = t.blocks.get(block)?;
    let info = BlockInfo::of(b);
    let out = output_text(t, info.output_start, info.output_end);
    Some((info, out))
}

fn run_button(app: &mut App, pane: usize, block: usize, btn: Button) {
    match btn {
        Button::CopyCmd => {
            let cmd = app.win.wm.active_tab().pane(pane)
                .and_then(|p| p.terminal.blocks.get(block).map(|b| b.command.clone()));
            match cmd {
                Some(c) if !c.is_empty() => {
                    let masked = app.secret_mask.mask_cow(&c);
                    crate::window::selection::copy_to_clipboard(&masked);
                    app.win.blocks_ui.show_toast(if matches!(masked, std::borrow::Cow::Owned(_)) {
                        "Copied command (secrets masked)"
                    } else {
                        "Copied command"
                    });
                }
                _ => app.win.blocks_ui.show_toast("No command text"),
            }
        }
        Button::CopyOutput => copy_output(app, pane, block),
        Button::AskAi => ask_ai_about_block(app, pane, block),
        Button::Rerun => {
            app.win.blocks_ui.selected = None;
            let (cmd, cwd) = app.win.wm.active_tab().pane(pane).map_or((None, None), |p| {
                let c = p.terminal.blocks.get(block).filter(|b| !b.running).map(|b| b.command.clone());
                (c, p.terminal.cwd.clone())
            });
            if let Some(cmd) = cmd.filter(|c| !c.is_empty()) {
                if pane != app.win.wm.active_tab().active {
                    crate::app::panes::focus_pane_idx(app, pane);
                }
                if let Some(preview) = crate::tools::exec_preview::ExecPreview::check_for_enter(&cmd, cwd.as_deref()) {
                    if let Some(p) = app.win.wm.active_tab_mut().pane_mut(pane) {
                        p.terminal.scroll_to_bottom();
                        p.write(cmd.as_bytes());
                    }
                    app.win.exec_preview = preview;
                    app.win.exec_preview.visible = true;
                    app.request_redraw();
                } else {
                    if let Some(p) = app.win.wm.active_tab_mut().pane_mut(pane) {
                        p.terminal.scroll_to_bottom();
                        p.write(format!("{cmd}\r").as_bytes());
                    }
                    app.win.blocks_ui.show_toast("Rerunning command");
                }
            }
        }
        Button::Collapse => {
            if let Some(p) = app.win.wm.active_tab_mut().pane_mut(pane) {
                p.terminal.blocks.toggle_collapse(block);
            }
        }
    }
}

fn copy_output(app: &mut App, pane: usize, block: usize) {
    let Some((_, out)) = block_info(app, pane, block) else { return };
    if out.is_empty() {
        app.win.blocks_ui.show_toast("No output to copy");
        return;
    }
    let masked = app.secret_mask.mask_cow(&out);
    let n = masked.lines().count();
    crate::window::selection::copy_to_clipboard(&masked);
    let suffix = if matches!(masked, std::borrow::Cow::Owned(_)) { " (secrets masked)" } else { "" };
    app.win.blocks_ui.show_toast(format!("Copied output \u{00B7} {n} line{}{suffix}", if n == 1 { "" } else { "s" }));
    app.request_redraw();
}

/// Open the AI panel with a prompt about a block: its command, exit code and
/// the last ~80 lines of output, and submit it (same path as
/// `AiAction::Ask` in `app::overlays`). The single entry point P2's docked
/// chat will replace.
pub fn ask_ai_about_block(app: &mut App, pane: usize, block: usize) {
    use crate::ai::hub::{AskRequest, ContextItem, Intent};
    let Some((info, out)) = block_info(app, pane, block) else { return };
    let shown = format!(
        "{}{}",
        crate::ui::trunc(&info.command, 48),
        info.exit_code.map_or(String::new(), |c| format!(" (exit {c})")),
    );
    let failed = info.exit_code.is_some_and(|c| c != 0);
    let cwd = app.win.wm.active_tab().pane(pane).and_then(|p| p.terminal.cwd.clone());
    let req = AskRequest::new("", if failed { Intent::Fix } else { Intent::Explain })
        .with(ContextItem::Block {
            command: info.command.clone(),
            exit_code: info.exit_code,
            output: out,
            cwd,
            running: info.running,
        })
        .display(shown);
    crate::ai::hub::ask(app, req);
}

/// Text of absolute lines `first..=last` (soft-wrapped rows joined, trailing
/// blanks trimmed). Used for "copy output".
pub fn output_text(t: &Terminal, first: usize, last: usize) -> String {
    if last < first {
        return String::new();
    }
    let sb = t.scrollback.len();
    let total = sb + t.grid.len();
    let mut out = String::new();
    for line in first..=last.min(total.saturating_sub(1)) {
        let row = if line < sb { t.scrollback.get(line) } else { t.grid.get(line - sb) };
        let Some(row) = row else { break };
        let seg: String = crate::terminal::grid::cells_text(row);
        let wrapped = row.last().is_some_and(|c| c.wrap()) && line != last;
        if wrapped {
            out.push_str(&seg);
        } else {
            out.push_str(seg.trim_end());
            if line != last {
                out.push('\n');
            }
        }
    }
    out.trim_matches('\n').trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Cell;

    #[test]
    fn output_text_joins_wrapped_rows_and_trims() {
        let mut t = Terminal::new(4, 3);
        let put = |row: &mut Vec<Cell>, s: &str| {
            for (i, c) in s.chars().enumerate() {
                row[i].c = c;
            }
        };
        put(&mut t.grid[0], "abcd"); // full row that soft-wrapped into the next
        t.grid[0][3].set_wrap(true);
        put(&mut t.grid[1], "ef");
        let txt = output_text(&t, 0, 2);
        assert_eq!(txt, "abcdef");
        assert_eq!(output_text(&t, 1, 0), "");
    }

    #[test]
    fn selected_block_never_hijacks_bare_typing_keys() {
        // Bare r, Enter, Space, f, c, y MUST deselect and pass through to shell (never Rerun/Collapse!).
        for key in [
            Key::Character("r".into()),
            Key::Character("f".into()),
            Key::Character("c".into()),
            Key::Character("y".into()),
            Key::Named(NamedKey::Enter),
            Key::Named(NamedKey::Space),
        ] {
            assert_eq!(
                decide_selected_key(&key, false, false, false, false, true, false),
                SelectedKeyDecision::DeselectAndPass,
                "bare {key:?} must deselect and pass through"
            );
        }
        // Escape dismisses and consumes.
        assert_eq!(
            decide_selected_key(&Key::Named(NamedKey::Escape), false, false, false, false, true, false),
            SelectedKeyDecision::Dismiss
        );
        // Cmd+Enter (macOS) / Ctrl+Shift+Enter (non-macOS) explicitly reruns.
        assert_eq!(
            decide_selected_key(&Key::Named(NamedKey::Enter), true, false, false, false, true, false),
            SelectedKeyDecision::Action(Button::Rerun)
        );
        assert_eq!(
            decide_selected_key(&Key::Named(NamedKey::Enter), false, true, false, true, false, false),
            SelectedKeyDecision::Action(Button::Rerun)
        );
        // Cmd+C (macOS) / Ctrl+Shift+C (non-macOS) copies output when no text selection is active.
        assert_eq!(
            decide_selected_key(&Key::Character("c".into()), true, false, false, false, true, false),
            SelectedKeyDecision::Action(Button::CopyOutput)
        );
        assert_eq!(
            decide_selected_key(&Key::Character("c".into()), false, true, false, true, false, false),
            SelectedKeyDecision::Action(Button::CopyOutput)
        );
    }
}
