//! Pane management: keyboard shortcuts, menu / palette commands and the
//! mouse helpers (divider double-click, focus changes) for split panes.
//!
//! All geometry lives in `window::tab`; this module only wires it to the app.

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use super::App;
use crate::window::tab::{Direction, MinSize, PaneCmd, SplitDir};

/// Double-click window for divider equalize.
pub const DOUBLE_CLICK_MS: u128 = 300;

/// True while keyboard focus belongs to the embedded browser (page or address
/// bar), in which case Cmd+[ / Cmd+] / Cmd+W / Cmd+R / Cmd+L belong to it.
pub fn browser_has_focus(app: &App) -> bool {
    app.browser_visible() && (app.win.browser.focused || app.win.browser.editing)
}

pub fn min_size(app: &App) -> MinSize {
    MinSize::from_cells(app.win.renderer.cell_width(), app.win.renderer.cell_height())
}

fn arrow(key: &Key) -> Option<Direction> {
    match key {
        Key::Named(NamedKey::ArrowLeft) => Some(Direction::Left),
        Key::Named(NamedKey::ArrowRight) => Some(Direction::Right),
        Key::Named(NamedKey::ArrowUp) => Some(Direction::Up),
        Key::Named(NamedKey::ArrowDown) => Some(Direction::Down),
        _ => None,
    }
}

/// Pure key-to-pane-command mapper (unit-tested for both macOS and Linux/Windows).
pub(crate) fn shortcut_cmd_for(
    mac: bool,
    m: winit::keyboard::ModifiersState,
    key: &Key,
    unmodified: &Key,
    browser_focused: bool,
    app_owns_keys: bool,
    has_neighbor: impl Fn(Direction) -> bool,
) -> Option<PaneCmd> {
    let (sup, ctrl, alt, shift) = (m.super_key(), m.control_key(), m.alt_key(), m.shift_key());

    if let Some(d) = arrow(key) {
        if sup && alt && !ctrl && !shift {
            return Some(PaneCmd::Focus(d));
        }
        if !mac && ctrl && alt && !sup && !shift {
            return Some(PaneCmd::Focus(d));
        }
        if sup && ctrl && shift && !alt {
            return Some(PaneCmd::Swap(d));
        }
        if !mac && ctrl && alt && shift && !sup {
            return Some(PaneCmd::Swap(d));
        }
        if sup && ctrl && !shift && !alt {
            return Some(PaneCmd::Resize(d));
        }
        if !mac && alt && shift && !ctrl && !sup {
            return Some(PaneCmd::Resize(d));
        }
        if alt && !sup && !ctrl && !shift && !app_owns_keys && has_neighbor(d) {
            // Plain Alt+Arrow keeps switching panes, but only when there is a
            // pane that way; otherwise the shell keeps its word-jump.
            return Some(PaneCmd::Focus(d));
        }
        return None;
    }

    if matches!(key, Key::Named(NamedKey::Enter)) {
        if sup && shift && !ctrl && !alt {
            return Some(PaneCmd::Zoom);
        }
        if !mac && ctrl && shift && !sup && !alt {
            return Some(PaneCmd::Zoom);
        }
    }

    let char_str = match unmodified {
        Key::Character(s) if !s.is_empty() && s.chars().next().is_some_and(|c| (c as u32) >= 0x20) => Some(s.as_str()),
        _ => match key {
            Key::Character(s) => Some(s.as_str()),
            _ => None,
        },
    };
    if let Some(s) = char_str {
        if ((sup && ctrl && !alt) || (!mac && ctrl && alt && !sup)) && matches!(s, "=" | "+") {
            return Some(PaneCmd::Equalize);
        }
        let nav_mod = (sup && !ctrl && !alt && !shift) || (!mac && ctrl && alt && !sup && !shift);
        if nav_mod && !browser_focused {
            match s {
                "[" => return Some(PaneCmd::FocusPrev),
                "]" => return Some(PaneCmd::FocusNext),
                "w" | "W" => return Some(PaneCmd::ClosePane),
                _ => {}
            }
        }
    }
    None
}

/// Map a key press to a pane command. Returns None for unrelated keys.
fn shortcut_cmd(app: &App, event: &KeyEvent) -> Option<PaneCmd> {
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    let unmod = event.key_without_modifiers();
    let area = app.content_area();
    shortcut_cmd_for(
        cfg!(target_os = "macos"),
        app.win.modifiers,
        &event.logical_key,
        &unmod,
        browser_has_focus(app),
        super::shortcuts::app_owns_keys(app),
        |d| app.win.wm.active_tab().neighbor(area, d).is_some(),
    )
}

/// Handle a pane (or contextual browser) shortcut. Returns true when consumed.
pub fn try_pane_shortcut(app: &mut App, event: &KeyEvent) -> bool {
    // Contextual Cmd/Ctrl+W / [ / ] / R / L routing for focused browser.
    let m = app.win.modifiers;
    let primary = if cfg!(target_os = "macos") {
        m.super_key() && !m.control_key()
    } else {
        m.control_key() && !m.super_key()
    };
    if primary && !m.alt_key() && !m.shift_key() && browser_has_focus(app) {
        if let Key::Character(s) = &event.logical_key {
            use crate::network::browser::BrowserCmd;
            let bcmd = match s.to_ascii_lowercase().as_str() {
                "w" => Some(BrowserCmd::Close),
                "[" => Some(BrowserCmd::Back),
                "]" => Some(BrowserCmd::Forward),
                "r" => Some(BrowserCmd::Reload),
                "l" => Some(BrowserCmd::FocusAddress),
                _ => None,
            };
            if let Some(bc) = bcmd {
                if !event.repeat {
                    crate::network::browser::run_command(app, bc);
                }
                return true;
            }
        }
    }

    let Some(cmd) = shortcut_cmd(app, event) else { return false };
    // One-shot actions should not auto-repeat.
    let repeatable = matches!(cmd, PaneCmd::Resize(_) | PaneCmd::Focus(_));
    if event.repeat && !repeatable {
        return true;
    }
    run_pane_cmd(app, cmd);
    true
}

/// Focus pane `idx` of the active tab, unzooming if needed, sending focus in/out
/// reports, clearing IME preedit, selection & last click, and syncing tool context.
/// No-op if already focused.
pub fn focus_pane_idx(app: &mut App, idx: usize) {
    let old = app.win.wm.active_tab().active;
    if old == idx || idx >= app.win.wm.active_tab().pane_count() {
        return;
    }
    let was_zoomed = app.win.wm.active_tab().is_zoomed();
    if was_zoomed {
        app.win.wm.active_tab_mut().unzoom();
    }
    notify_focus(app, old, idx);
    app.win.wm.active_tab_mut().focus_pane(idx);
    super::mouse::clear_selection(app);
    app.win.blocks_ui.selected = None;
    app.win.mouse_tracker.reset();
    super::overlays::clear_ime(app);
    super::overlays::sync_active_context_to_tools(app);
    if was_zoomed {
        super::shortcuts::resize_from_window(app);
    }
}

/// Make pane `uid` (by stable id) the active pane, switching tabs if needed.
/// Sends focus reports like any other focus change.
pub fn focus_pane_uid(app: &mut App, uid: usize) -> bool {
    let Some((ti, pi)) = app.win.wm.locate_pane(uid) else { return false };
    if ti != app.win.wm.active_tab {
        super::tabs::activate_tab(app, ti);
        focus_pane_idx(app, pi);
    } else {
        focus_pane_idx(app, pi);
    }
    super::shortcuts::sync_webview_for_tab(app);
    app.update_title();
    true
}

/// After tabs / panes were created programmatically: re-flow sizes, title, redraw.
pub fn after_layout_change(app: &mut App) {
    super::shortcuts::sync_webview_for_tab(app);
    super::shortcuts::resize_from_window(app);
    app.update_title();
    app.request_redraw();
}

/// Send CSI O / CSI I to the panes losing / gaining focus (DECSET 1004).
fn notify_focus(app: &mut App, old: usize, new: usize) {
    let tab = app.win.wm.active_tab_mut();
    if let Some(p) = tab.pane_mut(old) {
        if p.terminal.focus_reporting {
            p.write(b"\x1b[O");
        }
    }
    if let Some(p) = tab.pane_mut(new) {
        if p.terminal.focus_reporting {
            p.write(b"\x1b[I");
        }
    }
}

/// Execute a pane command from any entry point (keyboard, menu, palette).
pub fn run_pane_cmd(app: &mut App, cmd: PaneCmd) {
    let area = app.content_area();
    let min = min_size(app);
    let old_active = app.win.wm.active_tab().active;
    let old_tab = app.win.wm.active_tab;

    match cmd {
        PaneCmd::SplitRight => {
            if !app.win.wm.active_tab().can_split(area, SplitDir::Horizontal, min)
                || !app.win.wm.split_active(SplitDir::Horizontal, area, min)
            {
                app.toast("Pane too small to split further", crate::ui::toast::ToastSeverity::Warning);
            }
        }
        PaneCmd::SplitDown => {
            if !app.win.wm.active_tab().can_split(area, SplitDir::Vertical, min)
                || !app.win.wm.split_active(SplitDir::Vertical, area, min)
            {
                app.toast("Pane too small to split further", crate::ui::toast::ToastSeverity::Warning);
            }
        }
        PaneCmd::ClosePane => {
            super::window_ops::close_active_pane(app);
        }
        PaneCmd::Zoom => {
            let on = app.win.wm.active_tab_mut().toggle_zoom();
            log::info!("Pane zoom: {}", if on { "on" } else { "off" });
        }
        PaneCmd::Equalize => {
            let tab = app.win.wm.active_tab_mut();
            tab.unzoom();
            tab.equalize();
        }
        PaneCmd::Focus(d) => {
            app.win.wm.active_tab_mut().focus_dir(area, d);
        }
        PaneCmd::Swap(d) => {
            app.win.wm.active_tab_mut().swap_dir(area, d);
        }
        PaneCmd::Resize(d) => {
            let tab = app.win.wm.active_tab_mut();
            if tab.pane_count() > 1 && !tab.is_zoomed() {
                tab.resize_dir(area, d, min);
            }
        }
        PaneCmd::FocusNext => app.win.wm.focus_next_pane(),
        PaneCmd::FocusPrev => app.win.wm.focus_prev_pane(),
    }

    // Focus reports, IME clear, mouse-tracker reset & tool context sync whenever
    // the active pane changed (including SplitRight / SplitDown / Focus / Swap).
    if app.win.wm.active_tab == old_tab
        && matches!(
            cmd,
            PaneCmd::SplitRight
                | PaneCmd::SplitDown
                | PaneCmd::Focus(_)
                | PaneCmd::FocusNext
                | PaneCmd::FocusPrev
                | PaneCmd::Swap(_)
        )
    {
        let new_active = app.win.wm.active_tab().active;
        if new_active != old_active {
            notify_focus(app, old_active, new_active);
            app.win.mouse_tracker.reset();
            app.win.blocks_ui.selected = None;
            super::overlays::clear_ime(app);
            super::overlays::sync_active_context_to_tools(app);
        }
    }
    if new_selection_stale(cmd) {
        super::mouse::clear_selection(app);
    }

    if let Some(win) = &app.win.window {
        let s = win.inner_size();
        super::lifecycle::handle_resize(app, s.width, s.height);
    }
    app.update_title();
    app.request_redraw();
}

/// Commands after which a selection (stored in pane-local cells) is invalid.
/// Width/layout changes reflow text and invalidate stored coordinates too.
fn new_selection_stale(_cmd: PaneCmd) -> bool {
    true
}

/// Double-click on divider `border` (within `DOUBLE_CLICK_MS` of the last
/// click on the same divider) resets it to 0.5. Returns true when equalized.
pub fn register_border_click(app: &mut App, border: usize) -> bool {
    let now = std::time::Instant::now();
    let is_double = matches!(
        app.win.last_border_click,
        Some((t, b)) if b == border && now.duration_since(t).as_millis() <= DOUBLE_CLICK_MS
    );
    if is_double {
        app.win.last_border_click = None;
        if app.win.wm.active_tab_mut().equalize_border(border) {
            super::mouse::clear_selection(app);
            if let Some(win) = &app.win.window {
                let s = win.inner_size();
                super::lifecycle::handle_resize(app, s.width, s.height);
            }
            app.request_redraw();
            return true;
        }
    } else {
        app.win.last_border_click = Some((now, border));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::ModifiersState;

    #[test]
    fn cross_platform_pane_shortcuts_work_on_non_macos_and_macos() {
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let ctrl_alt = ModifiersState::CONTROL | ModifiersState::ALT;
        let alt_shift = ModifiersState::ALT | ModifiersState::SHIFT;
        let ctrl_alt_shift = ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SHIFT;
        let cmd_shift = ModifiersState::SUPER | ModifiersState::SHIFT;

        let enter = Key::Named(NamedKey::Enter);
        let right = Key::Named(NamedKey::ArrowRight);
        let w = Key::Character("w".into());
        let eq = Key::Character("=".into());
        let lb = Key::Character("[".into());

        // Non-macOS Ctrl+Shift / Ctrl+Alt / Alt+Shift defaults
        assert_eq!(shortcut_cmd_for(false, ctrl_shift, &enter, &enter, false, true, |_| false), Some(PaneCmd::Zoom));
        assert_eq!(shortcut_cmd_for(false, ctrl_alt, &right, &right, false, true, |_| false), Some(PaneCmd::Focus(Direction::Right)));
        assert_eq!(shortcut_cmd_for(false, alt_shift, &right, &right, false, true, |_| false), Some(PaneCmd::Resize(Direction::Right)));
        assert_eq!(shortcut_cmd_for(false, ctrl_alt_shift, &right, &right, false, true, |_| false), Some(PaneCmd::Swap(Direction::Right)));
        assert_eq!(shortcut_cmd_for(false, ctrl_alt, &w, &w, false, true, |_| false), Some(PaneCmd::ClosePane));
        assert_eq!(shortcut_cmd_for(false, ctrl_alt, &eq, &eq, false, true, |_| false), Some(PaneCmd::Equalize));
        assert_eq!(shortcut_cmd_for(false, ctrl_alt, &lb, &lb, false, true, |_| false), Some(PaneCmd::FocusPrev));

        // macOS keeps Cmd+Shift+Enter and does not hijack Ctrl+Shift+Enter
        assert_eq!(shortcut_cmd_for(true, cmd_shift, &enter, &enter, false, true, |_| false), Some(PaneCmd::Zoom));
        assert_eq!(shortcut_cmd_for(true, ctrl_shift, &enter, &enter, false, true, |_| false), None);
    }
}
