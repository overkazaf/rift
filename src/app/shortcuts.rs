use winit::event::KeyEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use crate::effects::EffectKind;
use crate::input;
use crate::network::{AuthMethod, SshConfig, SshConnectRequest, SshPty};
use crate::tools::exec_preview::ExecPreview;
use crate::ui::toast::ToastSeverity;
use crate::ui::MenuAction;
use crate::window::tab::PaneCmd;

use super::keymap::{Action, ExtendedAction, Guard, ACTIONS, EXTENDED_ACTIONS};
use super::{overlays, App, SshConnecting};

// ── Effects ──

/// Select (or clear) the visual effect, persist it to config.toml and repaint.
/// Effects the current renderer cannot draw (GPU-only without a GPU) are
/// refused with a visible toast instead of silently doing nothing.
pub fn set_effect(app: &mut App, kind: Option<EffectKind>) {
    if let Some(k) = kind {
        if !app.win.renderer.shader.supports(k) {
            log::warn!("Effect '{}' needs the GPU renderer (cargo build --features gpu); not applied", k.name());
            app.toast(format!("Effect '{}' requires the GPU renderer", k.name()), ToastSeverity::Warning);
            app.request_redraw();
            return;
        }
    }
    for ws in app.all_window_states_mut() {
        ws.renderer.shader.set_effect(kind);
    }
    app.config.effect = kind;
    if let Err(e) = super::window_ops::save_config_base(app) {
        app.toast(format!("Failed to save config: {e}"), ToastSeverity::Danger);
    }
    app.request_redraw_all();
}

/// Ctrl+Shift+= / Ctrl+Shift+-: change `effect_intensity` by `delta` and persist.
pub fn adjust_effect_intensity(app: &mut App, delta: f32) {
    let v = ((app.config.effect_intensity + delta) * 10.0).round() / 10.0;
    let v = v.clamp(0.0, 1.0);
    app.config.effect_intensity = v;
    for ws in app.all_window_states_mut() {
        ws.renderer.shader.set_intensity(v);
    }
    log::info!("Effect intensity: {v:.1}");
    if let Err(e) = super::window_ops::save_config_base(app) {
        app.toast(format!("Failed to save config: {e}"), ToastSeverity::Danger);
    }
    app.request_redraw_all();
}

// ── Key routing helpers ──

/// True while the foreground program owns the keyboard: alternate screen
/// (vim, tmux, less...), kitty keyboard protocol enabled, or mouse reporting on.
pub fn app_owns_keys(app: &App) -> bool {
    let t = &app.win.wm.active_pane().terminal;
    t.is_alt_screen() || t.kitty_keyboard_flags() != 0 || t.mouse_mode != crate::terminal::MouseMode::None
}

fn encode_opts(app: &App) -> input::EncodeOpts {
    let t = &app.win.wm.active_pane().terminal;
    input::EncodeOpts {
        app_cursor: t.app_cursor_keys,
        app_keypad: t.app_keypad(),
        kitty_flags: t.kitty_keyboard_flags(),
        shift_enter: app.config.input.shift_enter,
        option_as_meta: app.config.input.option_as_meta,
        mac: cfg!(target_os = "macos"),
    }
}

fn is_bare_modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
                | NamedKey::Fn
                | NamedKey::FnLock
        )
    )
}

/// Kitty protocol event-type reporting: forward the release of a key whose
/// press went to the PTY.
pub fn handle_key_release(app: &mut App, event: &KeyEvent) {
    if !input::take_forwarded(event.physical_key) {
        return;
    }
    let opts = encode_opts(app);
    if opts.kitty_flags & 2 == 0 {
        return;
    }
    if let Some(bytes) = input::encode_key(event, app.win.modifiers, &opts) {
        if app.win.broadcast {
            for pane in app.win.wm.active_tab_mut().panes_mut() {
                pane.write(&bytes);
            }
        } else {
            app.win.wm.active_pane_mut().write(&bytes);
        }
    }
}

/// Reset the cursor blink timer on user typing so Bar/Underline cursors stay
/// solid while actively typing (without jumping active GPU shader animations).
pub(super) fn reset_cursor_blink(app: &mut App) {
    app.win.renderer.reset_cursor_blink();
    app.win.sched.last_blink_phase = Some(0);
}

/// True while an active IME preedit owns text/editing/navigation keys.
pub(crate) fn ime_suppresses_key(
    preedit: &str,
    mods: winit::keyboard::ModifiersState,
    key: &Key,
) -> bool {
    !preedit.is_empty()
        && !mods.super_key()
        && !mods.control_key()
        && matches!(
            key,
            Key::Character(_)
                | Key::Named(
                    NamedKey::Space
                        | NamedKey::Enter
                        | NamedKey::Backspace
                        | NamedKey::Escape
                        | NamedKey::Tab
                        | NamedKey::Delete
                        | NamedKey::ArrowLeft
                        | NamedKey::ArrowRight
                        | NamedKey::ArrowUp
                        | NamedKey::ArrowDown
                )
        )
}

/// Resolve a `Tab1`..`Tab9` extended action to a 0-based tab index.
/// `Tab9` ("Jump to last / 9th tab") clamps to `tab_count - 1` when fewer than
/// 9 tabs are open; `Tab1`..`Tab8` are no-ops when out of range.
pub(crate) fn resolve_tab_target(action: ExtendedAction, tab_count: usize) -> Option<usize> {
    if tab_count == 0 {
        return None;
    }
    let idx = action.tab_index()?;
    if action == ExtendedAction::Tab9 {
        Some(idx.min(tab_count - 1))
    } else if idx < tab_count {
        Some(idx)
    } else {
        None
    }
}

/// Execute a keymap action. Returns true when the key was consumed.
fn run_action(app: &mut App, action: Action, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    use Action::*;
    if event.repeat && !matches!(action, ZoomIn | ZoomOut | EffectIntensityUp | EffectIntensityDown) {
        return true;
    }
    match action {
        Copy => {
            if app.win.selection.active {
                if super::mouse::copy_selection_toast(app) {
                    log::info!("Copied selection");
                }
                super::mouse::clear_selection(app);
                app.request_redraw();
            }
        }
        Paste => super::mouse::paste_clipboard(app),
        SelectAll => super::mouse::select_all(app),
        SplitRight => super::panes::run_pane_cmd(app, PaneCmd::SplitRight),
        SplitDown => super::panes::run_pane_cmd(app, PaneCmd::SplitDown),
        Search => handle_menu_action(app, MenuAction::Find, event_loop),
        CommandPalette => {
            overlays::open_command_palette(app);
            app.request_redraw();
        }
        HistorySearch => {
            if app.win.history.visible {
                app.win.history.visible = false;
                app.win.history.cancel();
                overlays::clear_ime(app);
            } else {
                overlays::close_active_modals(app);
                app.win.history.toggle();
            }
            app.request_redraw();
        }
        Autocomplete => trigger_autocomplete(app),
        NewTab => handle_menu_action(app, MenuAction::NewTab, event_loop),
        CloseTab => handle_menu_action(app, MenuAction::CloseTab, event_loop),
        NewWindow => handle_menu_action(app, MenuAction::NewWindow, event_loop),
        CloseWindow => handle_menu_action(app, MenuAction::CloseWindow, event_loop),
        PrevTab => {
            let n = app.win.wm.tab_count();
            if n > 1 {
                let prev = app.win.wm.active_tab.checked_sub(1).unwrap_or(n - 1);
                super::tabs::activate_tab(app, prev);
            }
        }
        NextTab => {
            let n = app.win.wm.tab_count();
            if n > 1 {
                super::tabs::activate_tab(app, (app.win.wm.active_tab + 1) % n);
            }
        }
        Preferences => handle_menu_action(app, MenuAction::Preferences, event_loop),
        Welcome => handle_menu_action(app, MenuAction::Welcome, event_loop),
        Recording => handle_menu_action(app, MenuAction::Recording, event_loop),
        TimeWarp => handle_menu_action(app, MenuAction::TimeWarp, event_loop),
        Hud => handle_menu_action(app, MenuAction::HudToggle, event_loop),
        Ssh => handle_menu_action(app, MenuAction::SshConnect, event_loop),
        AiAssistant => handle_menu_action(app, MenuAction::AiAssistant, event_loop),
        Browser => handle_menu_action(app, MenuAction::WebView, event_loop),
        GitPanel => handle_menu_action(app, MenuAction::GitPanel, event_loop),
        CompareOutput => handle_menu_action(app, MenuAction::CompareOutput, event_loop),
        FileManager => handle_menu_action(app, MenuAction::FileManager, event_loop),
        Cicd => handle_menu_action(app, MenuAction::CicdPanel, event_loop),
        Teaching => handle_menu_action(app, MenuAction::TeachingMode, event_loop),
        Heatmap => handle_menu_action(app, MenuAction::Heatmap, event_loop),
        Docker => handle_menu_action(app, MenuAction::DockerPanel, event_loop),
        Regex => handle_menu_action(app, MenuAction::RegexPlayground, event_loop),
        SecretMask => handle_menu_action(app, MenuAction::SecretMask, event_loop),
        AuditLog => handle_menu_action(app, MenuAction::AuditLog, event_loop),
        Broadcast => handle_menu_action(app, MenuAction::BroadcastToggle, event_loop),
        ReviewChanges => handle_menu_action(app, MenuAction::ReviewChanges, event_loop),
        ReviewMark => handle_menu_action(app, MenuAction::ReviewMark, event_loop),
        Observer => {
            if app.win.observer_summary.is_some() {
                app.win.observer_summary = None;
                app.win.observer_scroll = 0;
            } else {
                overlays::close_active_modals(app);
                if !app.observer.enabled {
                    app.observer.toggle();
                }
                app.win.observer_scroll = 0;
                app.win.observer_summary = Some(app.observer.generate_summary());
            }
            app.request_redraw();
        }
        ZoomIn => zoom_font(app, 1.0),
        ZoomOut => zoom_font(app, -1.0),
        ZoomReset => reset_font(app),
        AgentMissionControl => handle_menu_action(app, MenuAction::AgentMissionControl, event_loop),
        AgentNextAttention => handle_menu_action(app, MenuAction::AgentNextAttention, event_loop),
        EffectCrt => set_effect(app, Some(EffectKind::Crt)),
        EffectGlitch => set_effect(app, Some(EffectKind::Glitch)),
        EffectNeon => set_effect(app, Some(EffectKind::Neon)),
        EffectMatrix => set_effect(app, Some(EffectKind::Matrix)),
        EffectAmber => set_effect(app, Some(EffectKind::Amber)),
        EffectHologram => set_effect(app, Some(EffectKind::Hologram)),
        EffectOff => set_effect(app, None),
        EffectIntensityUp => adjust_effect_intensity(app, 0.1),
        EffectIntensityDown => adjust_effect_intensity(app, -0.1),
    }
    true
}

/// Execute an [`ExtendedAction`] (`Tab1`..`Tab9`, `ClearBuffer`, `BlockJumpPrev`/`Next`).
fn run_extended_action(app: &mut App, action: ExtendedAction, event: &KeyEvent) -> bool {
    if event.repeat && !matches!(action, ExtendedAction::BlockJumpPrev | ExtendedAction::BlockJumpNext) {
        return true;
    }
    if action.tab_index().is_some() {
        if let Some(target) = resolve_tab_target(action, app.win.wm.tab_count()) {
            super::tabs::activate_tab(app, target);
        }
        return true;
    }
    match action {
        ExtendedAction::ClearBuffer => {
            super::mouse::clear_buffer(app);
            true
        }
        ExtendedAction::BlockJumpPrev => crate::blocks_ui::jump_block(app, -1),
        ExtendedAction::BlockJumpNext => crate::blocks_ui::jump_block(app, 1),
        _ => false,
    }
}

// ── Keyboard ──

pub fn handle_key(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) {
    let ime_before = overlays::ime_ui_targets(app);
    handle_key_inner(app, event, event_loop);
    overlays::clear_ime_if_target_lost(app, ime_before);
}

fn handle_key_inner(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) {
    // While an IME composition is in progress, text, editing, and navigation
    // keys belong to the IME; never leak Enter/Backspace/Esc/Tab/Delete/Arrows
    // to the PTY or overlays mid-composition.
    if ime_suppresses_key(&app.win.ime_preedit, app.win.modifiers, &event.logical_key) {
        return;
    }

    // 1. Unified overlay interception (strict layering: BlockingModal > FullOverlay
    //    > TransientPopover [including InlineAi popover] > BrowserEditing > Docks > Autocomplete)
    if overlays::try_intercept(app, event, event_loop) {
        return;
    }

    // 1b. Command blocks: Esc deselect, keyboard fold/rerun/copy on selected block, Cmd+Shift+Up/Down/C
    if crate::blocks_ui::on_key(app, event) {
        return;
    }

    // 1c. Inline AI: Cmd+K, Tab accepts a suggested fix, Esc dismisses/clears
    if crate::ai::inline::on_key(app, event) {
        return;
    }

    // 2. Rift keybindings (src/app/keymap.rs).
    if let Some((action, chord)) = app.keymap.lookup_event(event, app.win.modifiers) {
        let guard = ACTIONS.iter().find(|d| d.action == action).map(|d| d.guard);
        let blocked = chord.is_program_chord()
            && guard == Some(Guard::Passthrough)
            && app_owns_keys(app);
        if !blocked && run_action(app, action, event, event_loop) {
            return;
        }
    }

    // 2a. Extended rebindable keybindings (`Tab1`..`Tab9`, `ClearBuffer`, `BlockJumpPrev`/`Next`).
    if let Some((ext, chord)) = app.keymap.lookup_extended(event, app.win.modifiers) {
        let guard = EXTENDED_ACTIONS.iter().find(|d| d.action == ext).map(|d| d.guard);
        let blocked = chord.is_program_chord()
            && guard == Some(Guard::Passthrough)
            && app_owns_keys(app);
        if !blocked && run_extended_action(app, ext, event) {
            return;
        }
    }

    // 2b. Legacy Ctrl+Space autocomplete: only at a shell prompt (OSC 133) and never
    //     while a program owns the keyboard; everywhere else Ctrl+Space is NUL.
    if app.win.modifiers.control_key()
        && !app.win.modifiers.shift_key()
        && !app.win.modifiers.alt_key()
        && !app.win.modifiers.super_key()
        && matches!(event.logical_key, Key::Named(NamedKey::Space))
        && !app_owns_keys(app)
        && app.win.wm.active_pane().terminal.at_shell_prompt()
    {
        if !event.repeat {
            trigger_autocomplete(app);
        }
        return;
    }

    // 2c. Pane & contextual browser management (focus / resize / swap / zoom / equalize / close)
    if super::panes::try_pane_shortcut(app, event) {
        return;
    }

    // Clear selection on any non-modifier key press (excluding Shift+PageUp/Down scroll)
    if app.win.selection.active
        && !app.win.modifiers.super_key()
        && !is_bare_modifier(&event.logical_key)
        && !(app.win.modifiers.shift_key()
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::PageUp | NamedKey::PageDown | NamedKey::Home | NamedKey::End)
            ))
    {
        super::mouse::clear_selection(app);
        app.request_redraw();
    }

    // 5. Shift+PageUp/PageDown — scrollback navigation
    if app.win.modifiers.shift_key() && !app.win.modifiers.control_key() && !app.win.wm.active_pane().terminal.is_alt_screen() {
        match event.logical_key {
            Key::Named(NamedKey::PageUp) => {
                let rows = app.win.wm.active_pane().terminal.rows;
                let step = (rows / 2).max(1) as isize;
                super::mouse::scroll_terminal_visual(&mut app.win.wm.active_pane_mut().terminal, step);
                app.request_redraw();
                return;
            }
            Key::Named(NamedKey::PageDown) => {
                let rows = app.win.wm.active_pane().terminal.rows;
                let step = (rows / 2).max(1) as isize;
                super::mouse::scroll_terminal_visual(&mut app.win.wm.active_pane_mut().terminal, -step);
                app.request_redraw();
                return;
            }
            Key::Named(NamedKey::Home) => {
                let total = app.win.wm.active_pane().terminal.scrollback_len();
                app.win.wm.active_pane_mut().terminal.scroll_view_up(total);
                app.request_redraw();
                return;
            }
            Key::Named(NamedKey::End) => {
                app.win.wm.active_pane_mut().terminal.scroll_to_bottom();
                app.request_redraw();
                return;
            }
            _ => {}
        }
    }

    // 7. Normal input -> active pane (or broadcast to all panes)
    let opts = encode_opts(app);
    if let Some(bytes) = input::encode_key(event, app.win.modifiers, &opts) {
        input::note_forwarded(event.physical_key, true);
        // The shell behind this pane exited ("[process exited N]" is on screen):
        // Enter closes the pane/tab instead of typing into a dead PTY.
        if (bytes == b"\r" || bytes == b"\x1b[13u") && app.win.wm.active_pane().exited.is_some() {
            super::window_ops::close_active_pane(app);
            app.update_title();
            return;
        }
        // Enter key: feed observer + block tracking
        if bytes == b"\r" || bytes == b"\x1b[13u" {
            if crate::ai::inline::on_enter(app) {
                return;
            }
            let (cmd_opt, scrollback_line) = {
                let term = &app.win.wm.active_pane().terminal;
                let row = term.cursor_row.min(term.grid.len().saturating_sub(1));
                (term.pending_command_line(), term.scrollback.len() + row)
            };

            if let Some(cmd) = cmd_opt {
                if let Some(preview) = ExecPreview::check_for_enter(&cmd, app.win.wm.active_pane().terminal.cwd.as_deref()) {
                    app.win.exec_preview = preview;
                    app.win.exec_preview.visible = true;
                    app.win.exec_preview_pending = None;
                    app.request_redraw();
                    return;
                }

                if app.observer.enabled {
                    app.observer.on_command(&cmd);
                }
                if !app.win.wm.active_pane().terminal.blocks.osc_seen() {
                    app.win.blocks.on_input(&cmd, scrollback_line);
                }
                if app.audit.enabled {
                    let pane_id = app.win.wm.active_pane().id;
                    app.audit.log_pane_command(pane_id, &cmd);
                }
                if let Some(config) = crate::ai::local::routed(app, crate::ai::local::Feature::Teaching) {
                    app.win.teaching.on_submit(&cmd, &config);
                }
            }
        }

        // Honor `config.scroll_on_input`
        if app.config.scroll_on_input {
            let pane = app.win.wm.active_pane_mut();
            if !pane.terminal.is_alt_screen() && pane.terminal.is_scrolled_back() {
                pane.terminal.scroll_to_bottom();
            }
        }

        reset_cursor_blink(app);
        if app.win.broadcast {
            let tab = app.win.wm.active_tab_mut();
            for pane in tab.panes_mut() {
                pane.write(&bytes);
            }
        } else {
            app.win.wm.active_pane_mut().write(&bytes);
        }

        if app.process_all_output() {
            app.win.wm.flush_all_responses();
        }
        app.request_redraw();
    }
}

// ── Mouse ──

pub fn handle_click(app: &mut App, event_loop: &ActiveEventLoop) {
    let y = app.win.cursor_y;
    let tbh = app.tab_bar_height();

    if y < tbh {
        super::tabs::press(app, event_loop);
    }
    app.request_redraw();
}

// ── Menu bar ──

pub fn handle_menu_action(app: &mut App, action: MenuAction, event_loop: &ActiveEventLoop) {
    let ime_before = overlays::ime_ui_targets(app);
    handle_menu_action_inner(app, action, event_loop);
    overlays::clear_ime_if_target_lost(app, ime_before);
}

fn handle_menu_action_inner(app: &mut App, action: MenuAction, event_loop: &ActiveEventLoop) {
    // Gate all menu bar actions while a blocking modal is waiting for user decision.
    if app.win.confirm.visible() || app.win.exec_preview.visible {
        log::debug!("{action:?} ignored while blocking modal is visible");
        return;
    }
    // While a tutorial plays, menu accelerators must not mutate hidden panes.
    let tutorial_action = matches!(action, MenuAction::Tutorials | MenuAction::PlayDemo(_));
    if app.win.tutorial.playing()
        && !tutorial_action
        && !matches!(
            action,
            MenuAction::ToggleFullScreen
                | MenuAction::ZoomIn
                | MenuAction::ZoomOut
                | MenuAction::ZoomReset
                | MenuAction::NewWindow
                | MenuAction::CloseWindow
        )
    {
        log::info!("{action:?} ignored while a tutorial plays (Esc exits it)");
        return;
    }
    if app.win.tutorial.picker.is_some() && !tutorial_action {
        app.win.tutorial.close();
    }

    match action {
        MenuAction::Tutorials => {
            overlays::close_active_modals(app);
            app.win.tutorial.open_picker();
            app.win.renderer.invalidate_all();
        }
        MenuAction::PlayDemo(id) => {
            overlays::close_active_modals(app);
            let cell = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
            if let Err(e) = app.win.tutorial.play(id, cell) {
                log::warn!("tutorial: {e}");
            }
        }
        MenuAction::NewTab => {
            let (c, r) = full_tab_size(app);
            app.win.wm.new_tab(c, r);
            let new_idx = app.win.wm.active_tab;
            super::tabs::activate_tab(app, new_idx);
            resize_from_window(app);
        }
        MenuAction::CloseTab => {
            let idx = app.win.wm.active_tab;
            super::tabs::request_close_tab(app, idx);
            app.update_title();
        }
        MenuAction::NewWindow => super::window_ops::new_window(app, event_loop),
        MenuAction::CloseWindow => super::window_ops::request_close_active(app, event_loop),
        MenuAction::SshConnect => {
            let was = app.win.ssh_dialog.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.ssh_dialog.toggle();
            }
        }
        MenuAction::ToggleFullScreen => {
            if let Some(w) = &app.win.window {
                let fs = w.fullscreen().is_some();
                w.set_fullscreen(if fs {
                    None
                } else {
                    Some(winit::window::Fullscreen::Borderless(None))
                });
            }
        }
        MenuAction::ZoomIn => zoom_font(app, 1.0),
        MenuAction::ZoomOut => zoom_font(app, -1.0),
        MenuAction::ZoomReset => reset_font(app),
        MenuAction::SplitH => super::panes::run_pane_cmd(app, PaneCmd::SplitRight),
        MenuAction::SplitV => super::panes::run_pane_cmd(app, PaneCmd::SplitDown),
        MenuAction::Pane(cmd) => super::panes::run_pane_cmd(app, cmd),
        MenuAction::Recording => app.toggle_recording(),
        // Effects
        MenuAction::CrtEffect => set_effect(app, Some(EffectKind::Crt)),
        MenuAction::GlitchEffect => set_effect(app, Some(EffectKind::Glitch)),
        MenuAction::NeonEffect => set_effect(app, Some(EffectKind::Neon)),
        MenuAction::MatrixEffect => set_effect(app, Some(EffectKind::Matrix)),
        MenuAction::AmberEffect => set_effect(app, Some(EffectKind::Amber)),
        MenuAction::HologramEffect => set_effect(app, Some(EffectKind::Hologram)),
        MenuAction::NoEffect => set_effect(app, None),
        // UI panels (mutually exclusive ActiveModal slot)
        MenuAction::Preferences => overlays::toggle_preferences(app),
        MenuAction::Welcome => {
            let was = app.win.welcome.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.welcome.toggle();
            }
        }
        MenuAction::UiGallery => {
            let was = crate::ui::kit::gallery::visible();
            overlays::close_active_modals(app);
            if !was {
                crate::ui::kit::gallery::set_visible(true);
                app.request_redraw_all();
            }
        }
        MenuAction::WebView => crate::network::browser::toggle(app),
        MenuAction::Browser(cmd) => crate::network::browser::run_command(app, cmd),
        MenuAction::ClearBuffer => super::mouse::clear_buffer(app),
        MenuAction::Find => overlays::open_or_toggle_search(app),
        // Tools (mutually exclusive ActiveModal + active pane CWD/PID plumbing)
        MenuAction::FileManager => {
            let was = app.win.file_manager.visible;
            overlays::close_active_modals(app);
            if !was {
                if let Some(cwd) = overlays::active_cwd_path(app) {
                    app.win.file_manager.open_in_dir(cwd);
                } else {
                    app.win.file_manager.toggle();
                }
            }
        }
        MenuAction::GitPanel => {
            let was = app.win.git_panel.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.git_panel.set_cwd(overlays::active_cwd_path(app));
                app.win.git_panel.toggle();
            }
        }
        MenuAction::DockerPanel => {
            let was = app.win.docker.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.docker.toggle();
            }
        }
        MenuAction::CicdPanel => {
            let was = app.win.cicd.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.cicd.set_cwd(overlays::active_cwd_path(app));
                app.win.cicd.toggle();
            }
        }
        MenuAction::NetworkMonitor => {
            let was = app.win.network_monitor.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.network_monitor.toggle();
            }
        }
        MenuAction::ProcessTree => {
            let was = app.win.process_tree.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.process_tree.set_shell_pid(overlays::active_shell_pid(app));
                app.win.process_tree.toggle();
            }
        }
        MenuAction::SystemInfo => {
            let was = app.win.system_info.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.system_info.set_cwd(overlays::active_cwd_path(app));
                app.win.system_info.toggle();
            }
        }
        MenuAction::PortDashboard => {
            let was = app.win.port_dashboard.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.port_dashboard.toggle();
            }
        }
        MenuAction::RegexPlayground => {
            let was = app.win.regex_playground.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.regex_playground.toggle();
            }
        }
        MenuAction::Heatmap => {
            let was = app.win.heatmap.visible;
            overlays::close_active_modals(app);
            if !was {
                app.win.heatmap.toggle();
            }
        }
        MenuAction::SecretMask => {
            app.secret_mask.toggle();
            let on = app.secret_mask.enabled;
            for ws in app.all_window_states_mut() {
                ws.renderer.set_secret_mask(on);
            }
            app.toast(
                if on { "Secret masking ON" } else { "Secret masking OFF" },
                ToastSeverity::Info,
            );
            app.update_title();
            app.request_redraw_all();
        }
        MenuAction::AuditLog => {
            app.audit.toggle();
            let msg = if app.audit.enabled {
                format!("Audit log ON ({})", app.audit.path().display())
            } else {
                "Audit log OFF".to_string()
            };
            app.toast(msg, ToastSeverity::Info);
        }
        MenuAction::ReviewChanges => {
            overlays::close_active_modals(app);
            crate::review::open_changes(app);
        }
        MenuAction::ReviewMark => crate::review::mark_checkpoint(app),
        MenuAction::TeachingMode => {
            let typed = if app.win.teaching.enabled {
                app.win.wm.active_pane().terminal.typed_input()
            } else {
                None
            };
            match typed.filter(|t| !t.trim().is_empty()) {
                Some(cmd) => {
                    if let Some(config) = crate::ai::local::routed(app, crate::ai::local::Feature::Teaching) {
                        app.win.teaching.explain_now(&cmd, &config);
                    } else {
                        app.win.teaching.toggle();
                    }
                }
                None => app.win.teaching.toggle(),
            }
        }
        // AI
        MenuAction::AiAssistant => crate::ai::chat::toggle(app),
        MenuAction::ObserverMode => {
            app.observer.toggle();
            log::info!("Observer: {}", if app.observer.enabled { "enabled" } else { "disabled" });
        }
        MenuAction::AskAboutThis => crate::ai::inline::open(app),
        MenuAction::AutoFixToggle => {
            let on = !app.config.ai_auto_fix;
            crate::ai::inline::set_auto_fix(app, on);
        }
        MenuAction::NaturalLanguageToggle => {
            let on = !app.config.ai_nl_hash;
            crate::ai::inline::set_nl_hash(app, on);
        }
        MenuAction::AdvisorMode => {
            app.win.advisor.toggle();
            log::info!("Advisor: {}", if app.win.advisor.enabled { "enabled" } else { "disabled" });
        }
        // Terminal
        MenuAction::HudToggle => {
            app.win.hud_visible = !app.win.hud_visible;
            if app.win.hud_visible {
                app.win.hud.set_cwd(overlays::active_cwd_path(app));
                app.win.hud.update();
            } else {
                app.win.hud.cancel();
            }
            resize_from_window(app);
        }
        MenuAction::TimeWarp => {
            if app.win.timewarp_browser.active {
                app.win.timewarp_browser.exit();
                app.win.renderer.invalidate_all();
            } else {
                overlays::close_active_modals(app);
                app.win.timewarp_browser.enter();
            }
        }
        MenuAction::BroadcastToggle => {
            app.win.broadcast = !app.win.broadcast;
            app.update_title();
        }
        MenuAction::CompareOutput => {
            let was = app.win.compare_view.visible;
            overlays::close_active_modals(app);
            if !was {
                let panes = app.win.wm.active_tab().panes();
                app.win.compare_view.collect_and_compare(&panes);
            }
        }
        MenuAction::AgentMissionControl => crate::agents::runtime::toggle_dock(app),
        MenuAction::AgentNextAttention => crate::agents::runtime::next_attention(app),
        MenuAction::AgentNew => {
            overlays::open_command_palette(app);
            app.win.command_palette.set_query("agent ");
        }
        MenuAction::AgentLayout2x2 => match crate::agents::runtime::default_agent(app) {
            Some(kind) => crate::agents::runtime::launch(app, crate::agents::runtime::Launch::Layout { kind, cols: 2, rows: 2 }),
            None => app.toast(
                format!("No agent CLI found ({})", crate::agents::supported_agents_summary(6)),
                ToastSeverity::Warning,
            ),
        },
        MenuAction::CheckForUpdates => crate::update::ui::check_now(app),
        MenuAction::ChooseVersion => crate::update::ui::choose_version(app),
    }
    app.request_redraw();
}

// ── SSH connect (non-blocking) ──

pub fn do_ssh_connect(app: &mut App, req: SshConnectRequest) {
    if app.win.ssh_connecting.is_some() {
        log::warn!("SSH: already connecting, ignoring");
        return;
    }

    let (cols, rows) = full_tab_size(app);
    let (cols, rows) = (cols as u16, rows as u16);

    let config = SshConfig {
        host: req.host.clone(),
        port: req.port,
        user: req.user.clone(),
        auth: AuthMethod::Agent,
    };

    log::info!("SSH: connecting to {}@{}:{} (background)...", req.user, req.host, req.port);
    app.set_window_title(format!("rift \u{2014} connecting to {}...", req.host));

    let proxy = app.win.wm.get_proxy();
    let proxy2 = proxy.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let (prompt_tx, prompt_rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let result = SshPty::connect(config, cols, rows, proxy2, prompt_tx);
        let _ = tx.send(result.map_err(|e| e.to_string()));
        let _ = proxy.send_event(());
    });

    app.win.ssh_connecting = Some(SshConnecting { rx, req, prompts: prompt_rx });
}

// ── WebView ──

pub fn open_webview(app: &mut App, url: &str) {
    crate::network::browser::open(app, url);
}

// ── Private helpers ──

pub(super) fn sync_webview_for_tab(app: &mut App) {
    let mut lost_editing = false;
    if let Some(wv) = &mut app.win.webview {
        let should_show = app.win.webview_tab == Some(app.win.wm.active_tab);
        if wv.visible != should_show {
            wv.set_visible(should_show);
            if !should_show {
                wv.focus_parent();
                lost_editing = app.win.browser.editing;
                app.win.browser.editing = false;
                app.win.browser.focused = false;
            }
            resize_from_window(app);
            crate::network::browser::apply_bounds(app);
            if !should_show {
                if let Some(w) = &app.win.window {
                    w.focus_window();
                }
            }
        }
    }
    if lost_editing {
        overlays::clear_ime(app);
    }
}

fn trigger_autocomplete(app: &mut App) {
    let cwd = app.win.wm.active_local_cwd();
    let line = overlays::autocomplete_line_before_cursor(&app.win.wm.active_pane().terminal);
    if !line.trim().is_empty() {
        app.win.autocomplete.update_in(&line, cwd.as_deref().map(std::path::Path::new));
        app.request_redraw();
    }
}

/// Full-window tab dimensions `(cols, rows)` computed from `content_area`
/// instead of an active split pane's smaller size, so new/SSH/duplicate tabs
/// always spawn at full size.
pub(super) fn full_tab_size(app: &App) -> (usize, usize) {
    let area = app.content_area();
    let cw = app.win.renderer.cell_width().max(1);
    let ch = app.win.renderer.cell_height().max(1);
    if area.width >= cw && area.height >= ch {
        ((area.width / cw).max(1), (area.height / ch).max(1))
    } else {
        let p = app.win.wm.active_pane();
        (p.terminal.cols.max(1), p.terminal.rows.max(1))
    }
}

pub fn resize_from_window(app: &mut App) {
    if let Some(win) = &app.win.window {
        let s = win.inner_size();
        super::lifecycle::handle_resize(app, s.width, s.height);
    }
}

/// Temporary font zoom: changes `active_font_size` without mutating the saved
/// `base_font_size` / `config.font_size`.
fn zoom_font(app: &mut App, delta: f32) {
    let next = (app.win.active_font_size + delta).clamp(8.0, 32.0);
    for ws in app.all_window_states_mut() {
        ws.active_font_size = next;
        ws.selection.clear();
        ws.mui.clear_last_click();
    }
    reinit_font_from_active(app);
    app.toast(format!("Font size: {next:.0}px"), ToastSeverity::Info);
}

/// Reset font zoom back to `base_font_size` (the persisted config size).
fn reset_font(app: &mut App) {
    let base = app.win.base_font_size;
    for ws in app.all_window_states_mut() {
        ws.active_font_size = ws.base_font_size;
        ws.selection.clear();
        ws.mui.clear_last_click();
    }
    reinit_font_from_active(app);
    app.toast(format!("Font zoom reset ({base:.0}px)"), ToastSeverity::Info);
}

pub(super) fn reinit_font_from_active(app: &mut App) {
    // Every window re-rasterizes at its own display scale.
    app.each_window(|app| {
        if let Some(window) = &app.win.window {
            let scale = app.win.scale_factor;
            let physical = app.win.active_font_size * scale as f32;
            let font_path = crate::config::resolve_font_path(&app.config);
            app.win.renderer.reinit_font_if_needed(&font_path, physical);
            let size = window.inner_size();
            super::lifecycle::handle_resize(app, size.width, size.height);
            app.request_redraw();
        }
    });
    log::info!("Font size: {}px (base {}px)", app.win.active_font_size, app.win.base_font_size);
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::ModifiersState;

    #[test]
    fn tab9_clamps_to_last_tab_when_fewer_than_9_tabs_exist() {
        assert_eq!(resolve_tab_target(ExtendedAction::Tab9, 0), None);
        assert_eq!(resolve_tab_target(ExtendedAction::Tab9, 1), Some(0));
        assert_eq!(resolve_tab_target(ExtendedAction::Tab9, 3), Some(2));
        assert_eq!(resolve_tab_target(ExtendedAction::Tab9, 9), Some(8));
        assert_eq!(resolve_tab_target(ExtendedAction::Tab9, 12), Some(8));
        // Tab1..Tab8 remain strict bounds checks.
        assert_eq!(resolve_tab_target(ExtendedAction::Tab1, 3), Some(0));
        assert_eq!(resolve_tab_target(ExtendedAction::Tab4, 3), None);
    }

    #[test]
    fn ime_preedit_suppresses_text_edit_and_navigation_keys() {
        let none = ModifiersState::empty();
        for key in [
            Key::Character("a".into()),
            Key::Named(NamedKey::Space),
            Key::Named(NamedKey::Enter),
            Key::Named(NamedKey::Backspace),
            Key::Named(NamedKey::Escape),
            Key::Named(NamedKey::Tab),
            Key::Named(NamedKey::Delete),
            Key::Named(NamedKey::ArrowLeft),
            Key::Named(NamedKey::ArrowRight),
            Key::Named(NamedKey::ArrowUp),
            Key::Named(NamedKey::ArrowDown),
        ] {
            assert!(ime_suppresses_key("nihao", none, &key), "{key:?} must be suppressed during IME preedit");
            assert!(!ime_suppresses_key("", none, &key), "{key:?} must NOT be suppressed when preedit is empty");
        }
        // Cmd/Ctrl chords still pass through.
        assert!(!ime_suppresses_key("nihao", ModifiersState::SUPER, &Key::Character("c".into())));
        assert!(!ime_suppresses_key("nihao", ModifiersState::CONTROL, &Key::Character("c".into())));
    }
}
