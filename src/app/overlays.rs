use std::path::PathBuf;

use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use crate::network::{SshDialogKey, WvDialogKey};
use crate::tools::cicd::CicdKey;
use crate::tools::command_palette::{
    parse_ssh_spec, shell_quote_path, PaletteAction, PaletteContext, PaletteKey, Preview, SshHostInfo,
};
use crate::tools::compare::CompareKey;
use crate::tools::docker_panel::{DockerAction, DockerKey};
use crate::tools::exec_preview::{ExecPreviewAction, ExecPreviewKey};
use crate::tools::file_manager::FileManagerKey;
use crate::tools::git_panel::GitPanelKey;
use crate::tools::heatmap::HeatmapKey;
use crate::tools::history::{HistoryAction, HistoryKey};
use crate::tools::network_monitor::NetMonKey;
use crate::tools::port_dashboard::{PortAction, PortDashboardKey};
use crate::tools::process_tree::ProcTreeKey;
use crate::tools::regex_playground::RegexKey;
use crate::tools::search::{SearchAction, SearchHit, SearchKey};
use crate::tools::system_info::SysInfoKey;
use crate::ui::preferences::PrefsChange;
use crate::ui::toast::ToastSeverity;
use crate::ui::{PrefsKey, WelcomeKey};

use super::App;

// ── Unified Overlay Stack (Single Source of Truth) ──────────────────────
//
// Layering order (front to back):
//   1. `BlockingModal`     — ConfirmModal, ExecPreview (never dismiss on backdrop)
//   2. `TransientPopover`  — ContextMenu, TabContextMenu, InlineAi popover, TabRename, Autocomplete
//   3. `ActiveModal`       — Single mutually exclusive overlay slot (opening one closes any previous)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayLayer {
    BlockingModal,
    TransientPopover,
    ActiveModal,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayId {
    // BlockingModal
    Confirm,
    ExecPreview,
    // TransientPopover
    ContextMenu,
    TabContextMenu,
    InlineAi,
    TabRename,
    Autocomplete,
    // ActiveModal (mutually exclusive)
    Tutorial,
    Workflow,
    TimeWarp,
    UiGallery,
    ObserverSummary,
    Welcome,
    Preferences,
    SshDialog,
    WebViewDialog,
    CommandPalette,
    Search,
    CompareView,
    FileManager,
    GitPanel,
    Cicd,
    Heatmap,
    Docker,
    NetworkMonitor,
    ProcessTree,
    McpOverlay,
    PolicyLog,
    Review,
    SystemInfo,
    PortDashboard,
    RegexPlayground,
    History,
}

impl OverlayId {
    #[allow(dead_code)]
    pub fn layer(self) -> OverlayLayer {
        match self {
            Self::Confirm | Self::ExecPreview => OverlayLayer::BlockingModal,
            Self::ContextMenu | Self::TabContextMenu | Self::InlineAi | Self::TabRename | Self::Autocomplete => {
                OverlayLayer::TransientPopover
            }
            _ => OverlayLayer::ActiveModal,
        }
    }
}

/// Topmost blocking modal, if any.
pub fn active_blocking(app: &App) -> Option<OverlayId> {
    if app.win.confirm.visible() {
        Some(OverlayId::Confirm)
    } else if app.win.exec_preview.visible {
        Some(OverlayId::ExecPreview)
    } else {
        None
    }
}

/// Topmost active modal overlay, if any (single source of truth for keyboard,
/// mouse, wheel, IME, and blocks_ui gating).
pub fn active_modal(app: &App) -> Option<OverlayId> {
    let global = app.is_focused_window();
    if app.win.tutorial.visible() {
        Some(OverlayId::Tutorial)
    } else if global && app.workflows.overlay_visible() && !app.win.command_palette.visible {
        Some(OverlayId::Workflow)
    } else if app.win.timewarp_browser.active {
        Some(OverlayId::TimeWarp)
    } else if crate::ui::kit::gallery::visible() {
        Some(OverlayId::UiGallery)
    } else if app.win.observer_summary.is_some() {
        Some(OverlayId::ObserverSummary)
    } else if app.win.welcome.visible {
        Some(OverlayId::Welcome)
    } else if app.win.prefs.visible {
        Some(OverlayId::Preferences)
    } else if app.win.ssh_dialog.visible {
        Some(OverlayId::SshDialog)
    } else if app.win.webview_dialog.visible {
        Some(OverlayId::WebViewDialog)
    } else if app.win.command_palette.visible {
        Some(OverlayId::CommandPalette)
    } else if app.win.search.visible {
        Some(OverlayId::Search)
    } else if app.win.compare_view.visible {
        Some(OverlayId::CompareView)
    } else if app.win.file_manager.visible {
        Some(OverlayId::FileManager)
    } else if app.win.git_panel.visible {
        Some(OverlayId::GitPanel)
    } else if app.win.cicd.visible {
        Some(OverlayId::Cicd)
    } else if app.win.heatmap.visible {
        Some(OverlayId::Heatmap)
    } else if app.win.docker.visible {
        Some(OverlayId::Docker)
    } else if app.win.network_monitor.visible {
        Some(OverlayId::NetworkMonitor)
    } else if app.win.process_tree.visible {
        Some(OverlayId::ProcessTree)
    } else if global && app.mcp.overlay.visible {
        Some(OverlayId::McpOverlay)
    } else if app.win.agents_ui.policy_log.visible {
        Some(OverlayId::PolicyLog)
    } else if global && crate::review::visible(app) {
        Some(OverlayId::Review)
    } else if app.win.system_info.visible {
        Some(OverlayId::SystemInfo)
    } else if app.win.port_dashboard.visible {
        Some(OverlayId::PortDashboard)
    } else if app.win.regex_playground.visible {
        Some(OverlayId::RegexPlayground)
    } else if app.win.history.visible {
        Some(OverlayId::History)
    } else {
        None
    }
}

/// True whenever any blocking or active modal overlay owns input.
pub fn any_modal_open(app: &App) -> bool {
    active_blocking(app).is_some() || active_modal(app).is_some()
}

/// Clear any in-progress IME composition and cached cursor area.
pub fn clear_ime(app: &mut App) {
    app.win.ime_preedit.clear();
    app.win.ime_preedit_cursor = None;
    app.win.ime_area = None;
}

/// Close all non-blocking modals & transient popovers so opening a new modal
/// never leaves a ghost-stacked panel underneath.
pub fn close_active_modals(app: &mut App) {
    let was_fullscreen_view = app.win.tutorial.playing() || app.win.timewarp_browser.active;
    app.win.mui.menu.close();
    app.win.tab_menu.close();
    app.win.autocomplete.dismiss();
    if app.win.mui.tabs.editor.is_some() {
        super::tabs::cancel_edit(app);
    }
    if app.win.tutorial.visible() {
        app.win.tutorial.close();
    }
    app.win.timewarp_browser.exit();
    crate::ui::kit::gallery::set_visible(false);
    app.win.observer_summary = None;
    app.win.welcome.visible = false;
    app.win.prefs.visible = false;
    app.win.ssh_dialog.visible = false;
    app.win.webview_dialog.visible = false;
    if app.win.command_palette.visible {
        app.win.command_palette.visible = false;
        sync_palette_preview(app);
    }
    app.win.search.visible = false;
    app.win.compare_view.visible = false;
    app.win.file_manager.visible = false;
    app.win.git_panel.visible = false;
    app.win.cicd.visible = false;
    app.win.heatmap.visible = false;
    app.win.docker.visible = false;
    app.win.network_monitor.visible = false;
    app.win.process_tree.visible = false;
    app.mcp.overlay.visible = false;
    app.win.agents_ui.policy_log.visible = false;
    app.review.ui.visible = false;
    app.win.system_info.visible = false;
    app.win.port_dashboard.visible = false;
    app.win.regex_playground.visible = false;
    app.win.history.visible = false;
    clear_ime(app);
    if was_fullscreen_view {
        app.win.renderer.invalidate_all();
    }
}

/// Active local pane's working directory (OSC 7), if known.
pub fn active_cwd_path(app: &App) -> Option<PathBuf> {
    app.win.wm.active_local_cwd().map(PathBuf::from)
}

/// Active local pane's shell PID, if known.
pub fn active_shell_pid(app: &App) -> Option<u32> {
    app.win.wm.active_pane().pty.shell_and_foreground().map(|(shell, _)| shell)
}

/// Propagate the active pane's CWD / shell PID to any currently open dev-tool
/// panels & HUD (called on tab/pane switches as well as when opening a panel).
pub fn sync_active_context_to_tools(app: &mut App) {
    let cwd = active_cwd_path(app);
    let shell_pid = active_shell_pid(app);
    app.win.hud.set_cwd(cwd.clone());
    if app.win.git_panel.visible {
        app.win.git_panel.set_cwd(cwd.clone());
    }
    if app.win.cicd.visible {
        app.win.cicd.set_cwd(cwd.clone());
    }
    if app.win.system_info.visible {
        app.win.system_info.set_cwd(cwd.clone());
    }
    if app.win.file_manager.visible {
        app.win.file_manager.set_cwd(cwd);
    }
    if app.win.process_tree.visible {
        app.win.process_tree.set_shell_pid(shell_pid);
    }
}

/// Human-readable description of the active renderer for Preferences > About.
pub fn renderer_label(app: &App) -> &'static str {
    let _ = app;
    #[cfg(feature = "gpu")]
    if app.win.gpu_pipeline.is_some() {
        if app.win.renderer.gpu_text_active() {
            return "wgpu (GPU text)";
        }
        return "wgpu (GPU composite)";
    }
    "softbuffer (CPU)"
}

/// Open Preferences after closing any other modal and syncing live config,
/// keymap, renderer, and input flags.
pub fn toggle_preferences(app: &mut App) {
    if app.win.prefs.visible {
        app.win.prefs.visible = false;
        clear_ime(app);
        return;
    }
    close_active_modals(app);
    let label = renderer_label(app);
    app.win.prefs.set_input_flags(app.config.copy_on_select, app.config.scroll_on_input, app.win.cursor_blink);
    app.win.prefs.sync_from_config(&app.config, &app.keymap, label);
    app.win.prefs.visible = true;
}

/// Open Find, seeding from a single-line active selection when present and
/// closing any other active modal.
pub fn open_or_toggle_search(app: &mut App) {
    if app.win.search.visible {
        app.win.search.visible = false;
        clear_ime(app);
        return;
    }
    let seed = if app.win.selection.active {
        let txt = super::mouse::selection_text(app);
        let trimmed = txt.trim();
        if !trimmed.is_empty() && !trimmed.contains('\n') && !trimmed.contains('\r') {
            Some(trimmed.to_string())
        } else {
            None
        }
    } else {
        None
    };
    close_active_modals(app);
    app.win.search.open_with_seed(seed.as_deref());
    run_search_update(app);
}

/// Re-run search against the active pane and jump to the current match if any.
pub fn run_search_update(app: &mut App) {
    let pane = app.win.wm.active_pane();
    app.win.search.search(&pane.terminal.scrollback, &pane.terminal.grid);
    if !app.win.search.matches.is_empty() {
        let idx = app.win.search.current_match;
        jump_to_search_match(app, idx);
    }
}

/// Fold-aware centered scroll jump to search match `idx`.
pub fn jump_to_search_match(app: &mut App, idx: usize) {
    let Some(m) = app.win.search.matches.get(idx) else { return };
    let row = m.row;
    let pane = app.win.wm.active_pane_mut();
    let t = &mut pane.terminal;
    let sb_len = t.scrollback.len();
    let total = sb_len + t.grid.len();
    let view_rows = t.rows.min(t.grid.len()).max(1);
    let target_top = row.saturating_sub(view_rows / 2);
    let folds = crate::blocks_ui::view::folds_of(&t.blocks);
    let off = crate::blocks_ui::view::scroll_offset_for_top(total, view_rows, &folds, target_top);
    t.scroll_offset = off.min(sb_len);
}

// ── Mouse & Wheel Capture for Overlays ──────────────────────────────────

fn win_size(app: &App) -> (usize, usize) {
    app.win.window.as_ref().map_or((800, 600), |w| {
        let s = w.inner_size();
        (s.width as usize, s.height as usize)
    })
}

fn is_backdrop_margin(app: &App, x: usize, y: usize) -> bool {
    let (w, h) = win_size(app);
    let mx = (w / 10).max(16);
    let my = (h / 10).max(16);
    x < mx || x + mx > w || y < my || y + my > h
}

/// CursorMoved capture for overlays. Returns `true` when an overlay owns
/// pointer motion so nothing leaks to the terminal.
pub fn handle_mouse_move(app: &mut App) -> bool {
    if active_blocking(app).is_some() {
        app.set_cursor(winit::window::CursorIcon::Default);
        return true;
    }
    let Some(modal) = active_modal(app) else { return false };
    match modal {
        OverlayId::CommandPalette => {
            palette_cursor_moved(app);
            app.set_cursor(winit::window::CursorIcon::Default);
            true
        }
        OverlayId::Search => {
            let hit = app.win.search.hit_test(app.win.cursor_x, app.win.cursor_y);
            let icon = match hit {
                SearchHit::Input => winit::window::CursorIcon::Text,
                SearchHit::Case | SearchHit::Regex | SearchHit::Prev | SearchHit::Next | SearchHit::Close => {
                    winit::window::CursorIcon::Pointer
                }
                _ => winit::window::CursorIcon::Default,
            };
            app.set_cursor(icon);
            true
        }
        _ => {
            app.set_cursor(winit::window::CursorIcon::Default);
            true
        }
    }
}

/// MouseInput capture for blocking & active modals. Returns `true` when the
/// event was swallowed so clicks never leak to the terminal.
pub fn handle_mouse_input(
    app: &mut App,
    state: ElementState,
    button: MouseButton,
    event_loop: &ActiveEventLoop,
) -> bool {
    // 1. Blocking modals (ConfirmModal, ExecPreview): strictly modal, never dismiss on backdrop.
    if let Some(blocking) = active_blocking(app) {
        if blocking == OverlayId::Confirm && state == ElementState::Pressed && button == MouseButton::Left {
            if let Some((req, choice)) = app.win.confirm.click(app.win.cursor_x, app.win.cursor_y) {
                crate::ui::confirm::resolve(app, req, choice);
            }
            app.request_redraw();
        }
        return true;
    }

    // 2. Active modals: handle clicks internally or dismiss non-destructive modal on backdrop click.
    let Some(modal) = active_modal(app) else { return false };
    if state != ElementState::Pressed {
        return true;
    }
    if button != MouseButton::Left {
        return true;
    }
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    match modal {
        OverlayId::Tutorial => {}
        OverlayId::Workflow => {
            crate::workflow::on_click(app);
        }
        OverlayId::CommandPalette => {
            palette_click(app, event_loop);
        }
        OverlayId::Preferences => {
            if let Some(change) = app.win.prefs.handle_click(x, y) {
                apply_prefs_change(app, change);
            }
            app.request_redraw();
        }
        OverlayId::Search => {
            match app.win.search.hit_test(x, y) {
                SearchHit::Outside => {
                    app.win.search.visible = false;
                    clear_ime(app);
                }
                _ => {
                    if let Some(action) = app.win.search.handle_click(x, y) {
                        apply_search_action(app, action);
                    }
                }
            }
            app.request_redraw();
        }
        OverlayId::TimeWarp => {
            // Non-destructive full-screen replay: ignore clicks (Esc exits).
        }
        // Other non-destructive centered panels: clicking outside on the backdrop dismisses.
        OverlayId::Welcome
        | OverlayId::ObserverSummary
        | OverlayId::UiGallery
        | OverlayId::SshDialog
        | OverlayId::WebViewDialog
        | OverlayId::CompareView
        | OverlayId::FileManager
        | OverlayId::GitPanel
        | OverlayId::Cicd
        | OverlayId::Heatmap
        | OverlayId::Docker
        | OverlayId::NetworkMonitor
        | OverlayId::ProcessTree
        | OverlayId::McpOverlay
        | OverlayId::PolicyLog
        | OverlayId::Review
        | OverlayId::SystemInfo
        | OverlayId::PortDashboard
        | OverlayId::RegexPlayground
        | OverlayId::History => {
            if is_backdrop_margin(app, x, y) {
                close_active_modals(app);
                app.request_redraw();
            }
        }
        _ => {}
    }
    true
}

/// MouseWheel capture for overlays. Scrolls the active modal list/prefs/diff
/// without ever leaking scroll events to the terminal.
pub fn handle_mouse_wheel(app: &mut App, delta: MouseScrollDelta) -> bool {
    if active_blocking(app).is_some() {
        return true;
    }
    let Some(modal) = active_modal(app) else { return false };
    let lines = match delta {
        MouseScrollDelta::LineDelta(_, y) => {
            let l = (y * 3.0).round() as i32;
            if l == 0 && y != 0.0 { y.signum() as i32 } else { l }
        }
        MouseScrollDelta::PixelDelta(pos) => {
            let ch = app.win.renderer.cell_height().max(1) as f64;
            (pos.y / ch).trunc() as i32
        }
    };
    if lines == 0 {
        return true;
    }
    let steps = lines.unsigned_abs().min(6) as usize;
    let up = lines > 0;
    match modal {
        OverlayId::CommandPalette => palette_wheel(app, lines),
        OverlayId::Preferences => {
            app.win.prefs.handle_wheel(lines);
            app.request_redraw();
        }
        OverlayId::Search => {
            // While Find is open, wheel scrolls the active pane's scrollback
            // (never sends mouse reports to a PTY app).
            let t = &mut app.win.wm.active_pane_mut().terminal;
            if !t.is_alt_screen() {
                if up { t.scroll_view_up(steps); } else { t.scroll_view_down(steps); }
                app.request_redraw();
            }
        }
        OverlayId::CompareView => {
            for _ in 0..steps {
                app.win.compare_view.handle_key(if up { CompareKey::Up } else { CompareKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::FileManager => {
            for _ in 0..steps {
                let _ = app.win.file_manager.handle_key(if up { FileManagerKey::Up } else { FileManagerKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::GitPanel => {
            for _ in 0..steps {
                app.win.git_panel.handle_key(if up { GitPanelKey::Up } else { GitPanelKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::Cicd => {
            for _ in 0..steps {
                app.win.cicd.handle_key(if up { CicdKey::Up } else { CicdKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::Docker => {
            for _ in 0..steps {
                let _ = app.win.docker.handle_key(if up { DockerKey::Up } else { DockerKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::PortDashboard => {
            for _ in 0..steps {
                let _ = app.win.port_dashboard.handle_key(if up { PortDashboardKey::Up } else { PortDashboardKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::History => {
            for _ in 0..steps {
                let _ = app.win.history.handle_key(if up { HistoryKey::Up } else { HistoryKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::Review => {
            use crate::review::ReviewKey;
            for _ in 0..steps {
                crate::review::handle_key(app, if up { ReviewKey::Up } else { ReviewKey::Down });
            }
        }
        OverlayId::McpOverlay => {
            use crate::mcp::overlay::OverlayKey;
            let total = app.mcp.shared.as_ref().map_or(0, |s| s.activity_len());
            for _ in 0..steps {
                app.mcp.overlay.handle_key(if up { OverlayKey::Up } else { OverlayKey::Down }, total);
            }
            app.request_redraw();
        }
        OverlayId::PolicyLog => {
            use crate::agents::autopilot::LogKey;
            for _ in 0..steps {
                app.win.agents_ui.policy_log.handle_key(if up { LogKey::Up } else { LogKey::Down });
            }
            app.request_redraw();
        }
        _ => {}
    }
    true
}

// ── Keyboard Dispatch ───────────────────────────────────────────────────

/// Route key events to the topmost visible overlay.
/// Returns true if the event was consumed.
pub fn try_intercept(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    // 1. Blocking modals beat everything.
    if let Some(blocking) = active_blocking(app) {
        return match blocking {
            OverlayId::Confirm => handle_confirm(app, event),
            OverlayId::ExecPreview => handle_exec_preview(app, event),
            _ => true,
        };
    }

    // 2. Transient popovers above normal content.
    if app.win.mui.menu.visible {
        return super::mouse::handle_menu_key(app, event);
    }
    if app.win.tab_menu.visible {
        return super::tabs::handle_tab_menu_key(app, event, event_loop);
    }
    if app.win.mui.tabs.editor.is_some() {
        return super::tabs::handle_key(app, event);
    }

    // Queue countdown: Esc pauses the queue instead of reaching the agent.
    if crate::workflow::countdown_active(app)
        && !app.workflows.overlay_visible()
        && matches!(event.logical_key, Key::Named(NamedKey::Escape))
    {
        crate::workflow::cancel_countdown(app);
        return true;
    }

    // WebView address bar editing
    if app.win.browser.editing {
        return crate::network::browser::handle_key(app, event);
    }

    // 3. Active modal overlay (single source of truth).
    if let Some(modal) = active_modal(app) {
        return match modal {
            OverlayId::Tutorial => handle_tutorial(app, event),
            OverlayId::Workflow => handle_workflow(app, event),
            OverlayId::TimeWarp => handle_timewarp(app, event),
            OverlayId::UiGallery => {
                if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                    crate::ui::kit::gallery::set_visible(false);
                    app.request_redraw();
                }
                true
            }
            OverlayId::ObserverSummary => {
                if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                    app.win.observer_summary = None;
                    app.request_redraw();
                }
                true
            }
            OverlayId::Welcome => handle_welcome(app, event),
            OverlayId::Preferences => handle_prefs(app, event),
            OverlayId::SshDialog => handle_ssh(app, event),
            OverlayId::WebViewDialog => handle_webview_dialog(app, event),
            OverlayId::CommandPalette => handle_command_palette(app, event, event_loop),
            OverlayId::Search => handle_search(app, event),
            OverlayId::CompareView => handle_compare(app, event),
            OverlayId::FileManager => handle_file_manager(app, event),
            OverlayId::GitPanel => handle_git_panel(app, event),
            OverlayId::Cicd => handle_cicd(app, event),
            OverlayId::Heatmap => handle_heatmap(app, event),
            OverlayId::Docker => handle_docker(app, event),
            OverlayId::NetworkMonitor => handle_netmon(app, event),
            OverlayId::ProcessTree => handle_proctree(app, event),
            OverlayId::McpOverlay => handle_mcp_activity(app, event),
            OverlayId::PolicyLog => handle_policy_log(app, event),
            OverlayId::Review => handle_review(app, event),
            OverlayId::SystemInfo => handle_sysinfo(app, event),
            OverlayId::PortDashboard => handle_port_dashboard(app, event),
            OverlayId::RegexPlayground => handle_regex_playground(app, event),
            OverlayId::History => handle_history(app, event),
            _ => true,
        };
    }

    // 4. Docked sidebars (agents dock, AI chat) and inline autocomplete.
    if app.win.agents_ui.focused && crate::agents::runtime::handle_key(app, event) {
        return true;
    }
    if app.win.chat.focused && crate::ai::chat::handle_key(app, event) {
        return true;
    }
    if app.win.autocomplete.visible {
        return handle_autocomplete(app, event);
    }
    false
}

fn primary_mod(app: &App) -> bool {
    if cfg!(target_os = "macos") {
        app.win.modifiers.super_key()
    } else {
        app.win.modifiers.control_key()
    }
}

fn handle_confirm(app: &mut App, event: &KeyEvent) -> bool {
    use crate::ui::confirm::ConfirmKey;
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let k = match event.logical_key {
        Key::Named(NamedKey::ArrowLeft) | Key::Named(NamedKey::ArrowUp) => Some(ConfirmKey::Left),
        Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::Tab) => {
            Some(ConfirmKey::Right)
        }
        Key::Named(NamedKey::Enter) => Some(ConfirmKey::Enter),
        Key::Named(NamedKey::Escape) => Some(ConfirmKey::Escape),
        Key::Character(ref s) if plain => s
            .chars()
            .next()
            .and_then(|c| c.to_digit(10))
            .map(|d| ConfirmKey::Digit(d as usize)),
        _ => None,
    };
    if let Some(k) = k {
        if let Some((req, choice)) = app.win.confirm.handle_key(k) {
            crate::ui::confirm::resolve(app, req, choice);
        }
        app.request_redraw();
    }
    true
}

/// Preview-Then-Accept modal: Enter/Y confirms (Critical commands additionally
/// require the user to have typed "yes" first — see `ExecPreview::handle_key`),
/// Esc/N cancels. Confirming sends only `\r` — the command's own characters
/// were already streamed to the PTY as the user typed them.
fn handle_exec_preview(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let ek = match event.logical_key {
        Key::Named(NamedKey::Enter) => Some(ExecPreviewKey::Enter),
        Key::Named(NamedKey::Escape) => Some(ExecPreviewKey::Escape),
        Key::Named(NamedKey::Backspace) => Some(ExecPreviewKey::Backspace),
        Key::Character(ref s) if plain => s.chars().next().map(ExecPreviewKey::Char),
        _ => None,
    };
    if let Some(k) = ek {
        if let Some(action) = app.win.exec_preview.handle_key(k) {
            match action {
                ExecPreviewAction::Execute => {
                    app.win.wm.active_pane_mut().write(b"\r");
                    if app.win.wm.process_all_output() {
                        app.win.wm.flush_all_responses();
                    }
                }
                ExecPreviewAction::Cancel => {}
            }
        }
        app.request_redraw();
    }
    true
}

fn handle_welcome(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let wk = match event.logical_key {
        Key::Named(NamedKey::ArrowLeft) => Some(WelcomeKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(WelcomeKey::Right),
        Key::Named(NamedKey::Enter) => Some(WelcomeKey::Enter),
        Key::Named(NamedKey::Space) => Some(WelcomeKey::Space),
        Key::Named(NamedKey::Escape) => Some(WelcomeKey::Escape),
        Key::Character(ref s) if plain && s.eq_ignore_ascii_case("q") => Some(WelcomeKey::Q),
        Key::Character(ref s) if plain && s.eq_ignore_ascii_case("h") => Some(WelcomeKey::Left),
        Key::Character(ref s) if plain && s.eq_ignore_ascii_case("l") => Some(WelcomeKey::Right),
        // Bare modifiers (Shift/Ctrl/Alt/Super) and unknown keys do NOT advance pages.
        _ => None,
    };
    if let Some(k) = wk {
        app.win.welcome.handle_key(k);
        app.request_redraw();
    }
    true
}

pub fn apply_prefs_change(app: &mut App, change: PrefsChange) {
    match change {
        PrefsChange::ThemeChanged(ref name) => {
            if let Some(theme) = crate::config::Config::theme_by_name(name) {
                app.config.theme = theme.clone();
                app.config.theme_name = name.clone();
                app.set_theme_all(theme);
            }
        }
        PrefsChange::FontSizeChanged(size) => {
            let size = size.clamp(8.0, 32.0);
            app.config.font_size = size;
            for ws in app.all_window_states_mut() {
                ws.base_font_size = size;
                ws.active_font_size = size;
            }
            super::shortcuts::reinit_font_from_active(app);
        }
        PrefsChange::OpacityChanged(v) => {
            app.config.opacity = v;
            for ws in app.all_window_states_mut() {
                ws.renderer.opacity = v;
                #[cfg(target_os = "macos")]
                if let Some(w) = &ws.window {
                    crate::platform::macos::apply_transparency(w, v as f64);
                }
            }
            app.request_redraw_all();
        }
        PrefsChange::ColsChanged(cols) => {
            app.config.cols = cols;
        }
        PrefsChange::RowsChanged(rows) => {
            app.config.rows = rows;
        }
        PrefsChange::CursorBlinkChanged(on) => {
            for ws in app.all_window_states_mut() {
                ws.cursor_blink = on;
            }
            app.request_redraw_all();
        }
        PrefsChange::ScrollbackChanged(lines) => {
            app.config.scrollback_lines = lines;
            for ws in app.all_window_states_mut() {
                ws.wm.set_scrollback_lines(lines);
            }
        }
        PrefsChange::CopyOnSelectChanged(on) => {
            app.config.copy_on_select = on;
        }
        PrefsChange::ScrollOnInputChanged(on) => {
            app.config.scroll_on_input = on;
        }
        PrefsChange::OptionAsMetaChanged(mode) => {
            app.config.input.option_as_meta = mode;
        }
        PrefsChange::ShiftEnterChanged(mode) => {
            app.config.input.shift_enter = mode;
        }
        PrefsChange::SaveConfig => {
            super::window_ops::save_config_base(app);
            app.toast("Preferences saved", ToastSeverity::Success);
        }
        PrefsChange::Closed => {
            clear_ime(app);
        }
    }
}

fn handle_prefs(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    // Cmd+, / Cmd+Shift+, (macOS) or Ctrl+Shift+, (Linux/Windows) toggles Prefs closed.
    if let Key::Character(ref s) = event.logical_key {
        if s == "," || s == "<" {
            let mac_toggle = m.super_key() && !m.control_key() && !m.alt_key();
            let other_toggle = m.control_key() && m.shift_key() && !m.super_key() && !m.alt_key();
            if mac_toggle || other_toggle {
                app.win.prefs.visible = false;
                clear_ime(app);
                app.request_redraw();
                return true;
            }
        }
    }

    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let pk = match event.logical_key {
        Key::Named(NamedKey::ArrowUp) => Some(PrefsKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(PrefsKey::Down),
        Key::Named(NamedKey::ArrowLeft) => Some(PrefsKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(PrefsKey::Right),
        Key::Named(NamedKey::Enter) => Some(PrefsKey::Enter),
        Key::Named(NamedKey::Escape) => Some(PrefsKey::Escape),
        Key::Named(NamedKey::Tab) => Some(PrefsKey::Tab),
        Key::Character(ref s) if (plain || primary_mod(app)) && s.eq_ignore_ascii_case("s") => Some(PrefsKey::Save),
        _ => None,
    };

    if let Some(pk) = pk {
        if let Some(change) = app.win.prefs.handle_key_ex(pk) {
            apply_prefs_change(app, change);
        }
        app.request_redraw();
    }
    true
}

fn handle_ssh(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    if primary_mod(app) {
        if let Some(ch) = addr_bar_key_char(event) {
            if ch == "v" {
                if let Some(text) = crate::window::selection::paste_from_clipboard() {
                    let clean = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
                    for c in clean.chars() {
                        let _ = app.win.ssh_dialog.handle_key(SshDialogKey::Char(c));
                    }
                    app.request_redraw();
                }
            }
            return true;
        }
        return true;
    }
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let sdk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(SshDialogKey::Escape),
        Key::Named(NamedKey::Tab) => Some(SshDialogKey::Tab),
        Key::Named(NamedKey::ArrowUp) => Some(SshDialogKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(SshDialogKey::Down),
        Key::Named(NamedKey::Backspace) => Some(SshDialogKey::Backspace),
        Key::Named(NamedKey::Delete) => Some(SshDialogKey::Delete),
        Key::Named(NamedKey::Enter) => Some(SshDialogKey::Enter),
        Key::Named(NamedKey::Space) => Some(SshDialogKey::Char(' ')),
        Key::Character(ref s) if plain => s.chars().next().map(SshDialogKey::Char),
        _ => None,
    };
    if let Some(k) = sdk {
        if let Some(req) = app.win.ssh_dialog.handle_key(k) {
            log::info!("SSH dialog: connecting to {}@{}:{} (alias: {})", req.user, req.host, req.port, req.alias);
            super::shortcuts::do_ssh_connect(app, req);
        }
        app.request_redraw();
    }
    true
}

fn handle_webview_dialog(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    // Cmd/Ctrl+V paste, Cmd/Ctrl+C copy, Cmd/Ctrl+X cut, Cmd/Ctrl+A select all
    if primary_mod(app) {
        if let Some(ref s) = addr_bar_key_char(event) {
            match s.as_str() {
                "v" => {
                    if let Some(text) = crate::window::selection::paste_from_clipboard() {
                        let clean = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
                        for c in clean.chars() {
                            app.win.webview_dialog.handle_key(WvDialogKey::Char(c));
                        }
                    }
                }
                "c" => {
                    crate::window::selection::copy_to_clipboard(&app.win.webview_dialog.url);
                }
                "x" => {
                    crate::window::selection::copy_to_clipboard(&app.win.webview_dialog.url);
                    app.win.webview_dialog.url.clear();
                }
                "a" => {}
                _ => {}
            }
            app.request_redraw();
            return true;
        }
        return true;
    }
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let wk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(WvDialogKey::Escape),
        Key::Named(NamedKey::Backspace) => Some(WvDialogKey::Backspace),
        Key::Named(NamedKey::Enter) => Some(WvDialogKey::Enter),
        Key::Named(NamedKey::Space) => Some(WvDialogKey::Char(' ')),
        Key::Character(ref s) if plain => s.chars().next().map(WvDialogKey::Char),
        _ => None,
    };
    if let Some(k) = wk {
        if let Some(url) = app.win.webview_dialog.handle_key(k) {
            super::shortcuts::open_webview(app, &url);
        }
        app.request_redraw();
    }
    true
}

/// Decode a key for the tutorial list / player. Always consumes the key.
fn handle_tutorial(app: &mut App, event: &KeyEvent) -> bool {
    use crate::tools::tutorial::player::TKey;
    let shift = app.win.modifiers.shift_key();
    let key = match &event.logical_key {
        Key::Named(NamedKey::Space) => Some(TKey::Space),
        Key::Named(NamedKey::ArrowLeft) if shift => Some(TKey::ShiftLeft),
        Key::Named(NamedKey::ArrowRight) if shift => Some(TKey::ShiftRight),
        Key::Named(NamedKey::ArrowLeft) => Some(TKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(TKey::Right),
        Key::Named(NamedKey::ArrowUp) => Some(TKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(TKey::Down),
        Key::Named(NamedKey::Enter) => Some(TKey::Enter),
        Key::Named(NamedKey::Escape) => Some(TKey::Esc),
        Key::Named(NamedKey::Home) => Some(TKey::Home),
        Key::Named(NamedKey::End) => Some(TKey::End),
        // Plain letters / digits only: Cmd/Ctrl chords do nothing here.
        Key::Character(s) if !app.win.modifiers.super_key() && !app.win.modifiers.control_key() => {
            s.chars().next().map(|c| TKey::Char(c.to_ascii_lowercase()))
        }
        _ => None,
    };
    if let Some(k) = key {
        let cell = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
        app.win.tutorial.handle_key(k, cell);
        if !app.win.tutorial.playing() {
            // Back to the live panes: repaint them from scratch.
            app.win.renderer.invalidate_all();
        }
    }
    app.request_redraw();
    true
}

fn handle_timewarp(app: &mut App, event: &KeyEvent) -> bool {
    let max = app.win.timewarp.snapshot_count();
    let m = app.win.modifiers;
    match event.logical_key {
        Key::Named(NamedKey::ArrowLeft) => {
            if m.shift_key() {
                app.win.timewarp_browser.jump_back(10, max);
            } else {
                app.win.timewarp_browser.step_back(max);
            }
        }
        Key::Named(NamedKey::ArrowRight) => {
            if m.shift_key() {
                app.win.timewarp_browser.jump_forward(10);
            } else {
                app.win.timewarp_browser.step_forward();
            }
        }
        Key::Named(NamedKey::Escape) => {
            app.win.timewarp_browser.exit();
            app.win.renderer.invalidate_all();
        }
        // Cmd+Shift+Z (macOS) or Ctrl+Shift+Z exits TimeWarp.
        _ => {
            if (m.super_key() || m.control_key()) && m.shift_key() {
                if let Key::Character(ref s) = event.logical_key {
                    if s.eq_ignore_ascii_case("z") {
                        app.win.timewarp_browser.exit();
                        app.win.renderer.invalidate_all();
                    }
                }
            }
        }
    }
    app.request_redraw();
    true
}

fn handle_compare(app: &mut App, event: &KeyEvent) -> bool {
    let ck = match event.logical_key {
        Key::Named(NamedKey::Escape) => CompareKey::Escape,
        Key::Named(NamedKey::ArrowUp) => CompareKey::Up,
        Key::Named(NamedKey::ArrowDown) => CompareKey::Down,
        _ => return true, // only Esc/Up/Down; other keys are swallowed
    };
    app.win.compare_view.handle_key(ck);
    app.request_redraw();
    true
}

fn apply_search_action(app: &mut App, action: SearchAction) {
    match action {
        SearchAction::UpdateSearch => run_search_update(app),
        SearchAction::JumpToMatch(idx) => jump_to_search_match(app, idx),
    }
}

fn handle_search(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let cmd = m.super_key();
    let ctrl = m.control_key();
    let alt = m.alt_key();
    let shift = m.shift_key();

    // Alt+C / Cmd+Alt+C toggles case sensitivity; Alt+R / Cmd+Alt+R toggles regex mode.
    if alt && !ctrl {
        if let Some(ch) = addr_bar_key_char(event) {
            match ch.as_str() {
                "c" => {
                    let act = app.win.search.toggle_case();
                    apply_search_action(app, act);
                    app.request_redraw();
                    return true;
                }
                "r" => {
                    let act = app.win.search.toggle_regex();
                    apply_search_action(app, act);
                    app.request_redraw();
                    return true;
                }
                _ => {}
            }
        }
    }

    // Cmd/Ctrl shortcuts: Paste, Copy, Cut, Select All, Next/Prev match (G), Refocus (F).
    if cmd || ctrl {
        if let Some(ch) = addr_bar_key_char(event) {
            match ch.as_str() {
                "v" => {
                    if let Some(text) = crate::window::selection::paste_from_clipboard() {
                        let clean = crate::window::selection::sanitize_paste(&text, false);
                        let act = app.win.search.paste(&clean);
                        apply_search_action(app, act);
                    }
                }
                "c" => {
                    if !app.win.search.query.is_empty() {
                        crate::window::selection::copy_to_clipboard(&app.win.search.query);
                    }
                }
                "x" => {
                    if !app.win.search.query.is_empty() {
                        crate::window::selection::copy_to_clipboard(&app.win.search.query);
                        app.win.search.select_all();
                        let _ = app.win.search.handle_key(SearchKey::Backspace);
                        run_search_update(app);
                    }
                }
                "a" => app.win.search.select_all(),
                "g" => {
                    let act = if shift { app.win.search.prev_match() } else { app.win.search.next_match() };
                    if let Some(act) = act {
                        apply_search_action(app, act);
                    }
                }
                "f" => app.win.search.select_all(),
                _ => {}
            }
            app.request_redraw();
            return true;
        }
        return true;
    }

    match event.logical_key {
        Key::Named(NamedKey::ArrowLeft) => {
            app.win.search.move_left();
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::ArrowRight) => {
            app.win.search.move_right();
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::Home) => {
            app.win.search.move_home();
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::End) => {
            app.win.search.move_end();
            app.request_redraw();
            return true;
        }
        _ => {}
    }

    let sk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(SearchKey::Escape),
        Key::Named(NamedKey::Backspace) => Some(SearchKey::Backspace),
        Key::Named(NamedKey::Enter) if shift => Some(SearchKey::ShiftEnter),
        Key::Named(NamedKey::Enter) => Some(SearchKey::Enter),
        Key::Named(NamedKey::Space) => Some(SearchKey::Space),
        Key::Character(ref s) if !alt => s.chars().next().map(SearchKey::Char),
        _ => None,
    };
    if let Some(k) = sk {
        if let Some(action) = app.win.search.handle_key(k) {
            apply_search_action(app, action);
        }
        if !app.win.search.visible {
            clear_ime(app);
        }
        app.request_redraw();
    }
    true
}

fn handle_autocomplete(app: &mut App, event: &KeyEvent) -> bool {
    match event.logical_key {
        Key::Named(NamedKey::Tab) | Key::Named(NamedKey::ArrowDown) => {
            app.win.autocomplete.select_next();
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::ArrowUp) => {
            app.win.autocomplete.select_prev();
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::Enter) => {
            if let Some(text) = app.win.autocomplete.accept() {
                let terminal = &app.win.wm.active_pane().terminal;
                let row = terminal.cursor_row;
                let col = terminal.cursor_col;
                let line: String = crate::terminal::grid::cells_text(&terminal.grid[row][..col.min(terminal.grid[row].len())]);
                let current_word = line.split_whitespace().last().unwrap_or("");
                let mut out = vec![0x7fu8; current_word.len()];
                out.extend_from_slice(text.as_bytes());
                app.win.wm.active_pane_mut().write(&out);
            }
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::Escape) => {
            app.win.autocomplete.dismiss();
            app.request_redraw();
            return true;
        }
        _ => {
            app.win.autocomplete.dismiss();
            return false; // fall through to normal handling
        }
    }
}

fn handle_history(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    if m.super_key() || m.control_key() {
        if let Some(ch) = addr_bar_key_char(event) {
            match ch.as_str() {
                "v" => {
                    if let Some(text) = crate::window::selection::paste_from_clipboard() {
                        let clean = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
                        for c in clean.chars() {
                            let _ = app.win.history.handle_key(HistoryKey::Char(c));
                        }
                    }
                }
                "c" => {
                    let to_copy = if !app.win.history.query.is_empty() {
                        Some(app.win.history.query.clone())
                    } else {
                        app.win.history.filtered.get(app.win.history.selected)
                            .and_then(|&idx| app.win.history.entries.get(idx))
                            .map(|e| e.command.clone())
                    };
                    if let Some(s) = to_copy {
                        crate::window::selection::copy_to_clipboard(&s);
                    }
                }
                "n" | "j" if m.control_key() => {
                    let _ = app.win.history.handle_key(HistoryKey::Down);
                }
                "p" | "k" if m.control_key() => {
                    let _ = app.win.history.handle_key(HistoryKey::Up);
                }
                "u" if m.control_key() => {
                    while !app.win.history.query.is_empty() {
                        let _ = app.win.history.handle_key(HistoryKey::Backspace);
                    }
                }
                _ => {}
            }
            app.request_redraw();
            return true;
        }
        return true;
    }

    let hk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(HistoryKey::Escape),
        Key::Named(NamedKey::Backspace) => Some(HistoryKey::Backspace),
        Key::Named(NamedKey::Enter) => Some(HistoryKey::Enter),
        Key::Named(NamedKey::Tab) => Some(HistoryKey::Tab),
        Key::Named(NamedKey::ArrowUp) => Some(HistoryKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(HistoryKey::Down),
        Key::Named(NamedKey::Space) => Some(HistoryKey::Char(' ')),
        Key::Character(ref s) if !m.alt_key() => s.chars().next().map(HistoryKey::Char),
        _ => None,
    };
    if let Some(k) = hk {
        if let Some(action) = app.win.history.handle_key(k) {
            match action {
                HistoryAction::Execute(cmd) => {
                    let cmd = crate::window::selection::sanitize_paste(&cmd, false);
                    app.win.wm.active_pane_mut().write(format!("{cmd}\n").as_bytes());
                }
                HistoryAction::Insert(cmd) => {
                    let cmd = crate::window::selection::sanitize_paste(&cmd, false);
                    app.win.wm.active_pane_mut().write(cmd.as_bytes());
                }
            }
        }
        app.request_redraw();
    }
    true
}

/// Open the command palette with fresh dynamic entries (tabs, saved SSH hosts)
/// after closing any other active modal.
pub fn open_command_palette(app: &mut App) {
    close_active_modals(app);
    app.win.command_palette.sync_keymap(&app.keymap);
    let default_agent = crate::agents::runtime::default_agent(app);
    app.win.command_palette.set_default_agent(default_agent);
    let ctx = PaletteContext {
        tabs: app.win.wm.tabs.iter().map(|t| t.display_title().to_string()).collect(),
        active_tab: app.win.wm.active_tab,
        ssh_hosts: app
            .win
            .ssh_dialog
            .saved_hosts()
            .into_iter()
            .map(|h| SshHostInfo { detail: format!("{}@{}:{}", h.user, h.host, h.port), alias: h.alias })
            .collect(),
        font_size: app.win.active_font_size,
        models: crate::ai::local::picker::current_options(app),
        agents: crate::agents::runtime::installed(app),
        in_git_repo: {
            let p = app.win.wm.active_pane();
            p.terminal.cwd.as_deref().is_some_and(|c| crate::agents::git::repo_info(std::path::Path::new(c)).is_some())
        },
        workflows: crate::workflow::palette_user_templates(app),
    };
    app.win.command_palette.open(ctx);
}

/// Apply a pending theme live-preview (or rollback) requested by the palette.
/// The committed theme stays in `app.config`, so a rollback just re-applies it.
fn sync_palette_preview(app: &mut App) {
    match app.win.command_palette.take_preview() {
        Some(Preview::Theme(name)) => {
            if let Some(theme) = crate::config::Config::theme_by_name(&name) {
                app.win.renderer.set_theme(theme);
            }
        }
        Some(Preview::Restore) => app.win.renderer.set_theme(app.config.theme.clone()),
        None => {}
    }
}

fn handle_command_palette(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    let cmd = app.win.modifiers.super_key();
    let ctrl = app.win.modifiers.control_key();
    let alt = app.win.modifiers.alt_key();
    let mut paste: Option<String> = None;
    let pk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(PaletteKey::Escape),
        Key::Named(NamedKey::Backspace) if cmd => Some(PaletteKey::DeleteToStart),
        Key::Named(NamedKey::Backspace) if alt => Some(PaletteKey::DeleteWord),
        Key::Named(NamedKey::Backspace) => Some(PaletteKey::Backspace),
        Key::Named(NamedKey::Delete) => Some(PaletteKey::Delete),
        Key::Named(NamedKey::Enter) if cmd => Some(PaletteKey::EnterKeepOpen),
        Key::Named(NamedKey::Enter) => Some(PaletteKey::Enter),
        Key::Named(NamedKey::Tab) => Some(PaletteKey::Tab),
        Key::Named(NamedKey::ArrowUp) => Some(PaletteKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(PaletteKey::Down),
        Key::Named(NamedKey::ArrowLeft) if cmd => Some(PaletteKey::Home),
        Key::Named(NamedKey::ArrowLeft) if alt => Some(PaletteKey::WordLeft),
        Key::Named(NamedKey::ArrowLeft) => Some(PaletteKey::Left),
        Key::Named(NamedKey::ArrowRight) if cmd => Some(PaletteKey::End),
        Key::Named(NamedKey::ArrowRight) if alt => Some(PaletteKey::WordRight),
        Key::Named(NamedKey::ArrowRight) => Some(PaletteKey::Right),
        Key::Named(NamedKey::Home) => Some(PaletteKey::Home),
        Key::Named(NamedKey::End) => Some(PaletteKey::End),
        Key::Named(NamedKey::PageUp) => Some(PaletteKey::PageUp),
        Key::Named(NamedKey::PageDown) => Some(PaletteKey::PageDown),
        Key::Named(NamedKey::Space) => Some(PaletteKey::Char(' ')),
        Key::Character(ref s) if cmd => match s.to_ascii_lowercase().as_str() {
            "p" => Some(PaletteKey::Escape), // Cmd+P again closes
            "a" => Some(PaletteKey::Home),
            "v" => {
                paste = crate::window::selection::paste_from_clipboard();
                None
            }
            _ => None,
        },
        Key::Character(ref s) if ctrl => match s.to_ascii_lowercase().as_str() {
            "n" | "j" => Some(PaletteKey::Down),
            "p" | "k" => Some(PaletteKey::Up),
            "a" => Some(PaletteKey::Home),
            "e" => Some(PaletteKey::End),
            "b" => Some(PaletteKey::Left),
            "f" => Some(PaletteKey::Right),
            "u" => Some(PaletteKey::DeleteToStart),
            "w" => Some(PaletteKey::DeleteWord),
            "v" if !cfg!(target_os = "macos") => {
                paste = crate::window::selection::paste_from_clipboard();
                None
            }
            _ => None,
        },
        Key::Character(ref s) => s.chars().next().map(PaletteKey::Char),
        _ => None,
    };
    if let Some(text) = paste {
        // Single-line input: take the first line only, minus control chars.
        let first = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
        for c in first.chars() {
            let _ = app.win.command_palette.handle_key(PaletteKey::Char(c));
        }
    }
    if let Some(k) = pk {
        if let Some(action) = app.win.command_palette.handle_key(k) {
            dispatch_palette_action(app, action, event_loop);
        }
    }
    sync_palette_preview(app);
    if !app.win.command_palette.visible {
        clear_ime(app);
    }
    app.request_redraw();
    true
}

/// Mouse hover over the palette: highlight the row under the cursor.
pub fn palette_cursor_moved(app: &mut App) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    if app.win.command_palette.mouse_move(x, y) {
        sync_palette_preview(app);
        app.request_redraw();
    }
}

/// Left click: run the row under the cursor (Cmd+click keeps the palette
/// open where sensible); clicking outside the panel closes it.
pub fn palette_click(app: &mut App, event_loop: &ActiveEventLoop) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let keep = app.win.modifiers.super_key();
    if let Some(action) = app.win.command_palette.mouse_click(x, y, keep) {
        dispatch_palette_action(app, action, event_loop);
    }
    sync_palette_preview(app);
    if !app.win.command_palette.visible {
        clear_ime(app);
    }
    app.request_redraw();
}

/// Wheel over the palette scrolls its list; positive `lines` scrolls up.
pub fn palette_wheel(app: &mut App, lines: i32) {
    app.win.command_palette.scroll_lines(lines);
    app.request_redraw();
}

/// Commit a theme: update renderer and the persisted config together.
fn apply_theme(app: &mut App, name: &str) {
    if let Some(theme) = crate::config::Config::theme_by_name(name) {
        app.config.theme = theme.clone();
        app.config.theme_name = name.to_string();
        app.set_theme_all(theme);
    }
}

/// Map a palette selection onto the existing feature it represents. Menu
/// entries go through `shortcuts::handle_menu_action` instead of duplicating
/// its logic (pane sizing, resize-on-split, exit-on-last-tab-close, etc).
fn dispatch_palette_action(app: &mut App, action: PaletteAction, event_loop: &ActiveEventLoop) {
    match action {
        PaletteAction::Menu(m) => super::shortcuts::handle_menu_action(app, m, event_loop),
        PaletteAction::Theme(name) => apply_theme(app, &name),
        PaletteAction::FontSize(size) => {
            let size = size.clamp(8.0, 32.0);
            app.config.font_size = size;
            for ws in app.all_window_states_mut() {
                ws.base_font_size = size;
                ws.active_font_size = size;
            }
            super::shortcuts::reinit_font_from_active(app);
            app.toast(format!("Font size: {size:.0}px"), ToastSeverity::Info);
        }
        PaletteAction::OpenUrl(input) => crate::network::browser::open(app, &input),
        PaletteAction::Ssh(target) => {
            let saved = app.win.ssh_dialog.saved_hosts().into_iter().find(|h| h.alias == target);
            let req = saved.or_else(|| {
                let (user, host, port) = parse_ssh_spec(&target)?;
                let user = user
                    .or_else(|| std::env::var("USER").ok())
                    .unwrap_or_else(|| "root".to_string());
                Some(crate::network::SshConnectRequest { alias: String::new(), host, port, user })
            });
            match req {
                Some(req) => super::shortcuts::do_ssh_connect(app, req),
                None => log::warn!("palette: unknown ssh target '{target}'"),
            }
        }
        PaletteAction::Cd(path) => {
            let line = format!("cd {}\n", shell_quote_path(&path));
            app.win.wm.active_pane_mut().write(line.as_bytes());
        }
        PaletteAction::Shell(cmd) => {
            let cmd = crate::window::selection::sanitize_paste(&cmd, false);
            app.win.wm.active_pane_mut().write(format!("{cmd}\n").as_bytes());
        }
        PaletteAction::AskAi(question) => {
            let req = crate::ai::hub::AskRequest::new(question, crate::ai::hub::Intent::Explain);
            crate::ai::hub::ask(app, req);
        }
        PaletteAction::SwitchTab(i) => {
            super::tabs::activate_tab(app, i);
        }
        PaletteAction::NextTab => {
            let n = app.win.wm.tab_count();
            if n > 1 {
                super::tabs::activate_tab(app, (app.win.wm.active_tab + 1) % n);
            }
        }
        PaletteAction::PrevTab => {
            let n = app.win.wm.tab_count();
            if n > 1 {
                let prev = app.win.wm.active_tab.checked_sub(1).unwrap_or(n - 1);
                super::tabs::activate_tab(app, prev);
            }
        }
        PaletteAction::SelectModel(choice) => crate::ai::local::picker::select(app, &choice),
        PaletteAction::PrivacyReport => crate::ui::confirm::show_privacy_report(app),
        PaletteAction::McpActivity => {
            let was = app.mcp.overlay.visible;
            close_active_modals(app);
            if !was {
                app.mcp.overlay.toggle();
            }
        }
        PaletteAction::Agent(l) => crate::agents::runtime::launch(app, l),
        PaletteAction::Workflow(c) => crate::workflow::run_command(app, c),
        PaletteAction::Autopilot(c) => crate::agents::autopilot::run_command(app, c),
        PaletteAction::Upgrade(tag) => crate::update::ui::confirm_version(app, &tag),
        PaletteAction::Template(_) => {}
    }
}

// ── Tool overlay handlers ──

fn handle_file_manager(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let fk = match event.logical_key {
        Key::Named(NamedKey::Escape) => Some(FileManagerKey::Escape),
        Key::Named(NamedKey::ArrowUp) => Some(FileManagerKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(FileManagerKey::Down),
        Key::Named(NamedKey::Enter) => Some(FileManagerKey::Enter),
        Key::Character(ref s) if plain && (s == "h" || s == "H") => Some(FileManagerKey::Char('h')),
        _ => None,
    };
    if let Some(k) = fk {
        if let Some(action) = app.win.file_manager.handle_key(k) {
            match action {
                crate::tools::file_manager::FileManagerAction::OpenFile(path) => {
                    let cmd = format!("cat {}\n", shell_quote_path(&path));
                    app.win.wm.active_pane_mut().write(cmd.as_bytes());
                    app.win.file_manager.visible = false;
                }
            }
        }
        app.request_redraw();
    }
    true
}

fn handle_git_panel(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let gk = match event.logical_key {
        Key::Named(NamedKey::Escape) => GitPanelKey::Escape,
        Key::Named(NamedKey::ArrowUp) => GitPanelKey::Up,
        Key::Named(NamedKey::ArrowDown) => GitPanelKey::Down,
        Key::Named(NamedKey::Tab) => GitPanelKey::Tab,
        Key::Named(NamedKey::Enter) => GitPanelKey::Enter,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() {
                if c.eq_ignore_ascii_case(&'r') {
                    app.win.git_panel.set_cwd(active_cwd_path(app));
                }
                GitPanelKey::Char(c)
            } else {
                return true;
            }
        }
        _ => return true,
    };
    app.win.git_panel.handle_key(gk);
    app.request_redraw();
    true
}

fn handle_cicd(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let ck = match event.logical_key {
        Key::Named(NamedKey::Escape) => CicdKey::Escape,
        Key::Named(NamedKey::ArrowUp) => CicdKey::Up,
        Key::Named(NamedKey::ArrowDown) => CicdKey::Down,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() {
                if c.eq_ignore_ascii_case(&'r') {
                    app.win.cicd.set_cwd(active_cwd_path(app));
                }
                CicdKey::Char(c)
            } else {
                return true;
            }
        }
        _ => return true,
    };
    app.win.cicd.handle_key(ck);
    app.request_redraw();
    true
}

fn handle_heatmap(app: &mut App, event: &KeyEvent) -> bool {
    let hk = match event.logical_key {
        Key::Named(NamedKey::Escape) => HeatmapKey::Escape,
        _ => return true,
    };
    app.win.heatmap.handle_key(hk);
    app.request_redraw();
    true
}

fn handle_docker(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let dk = match event.logical_key {
        Key::Named(NamedKey::Escape) => DockerKey::Escape,
        Key::Named(NamedKey::ArrowUp) => DockerKey::Up,
        Key::Named(NamedKey::ArrowDown) => DockerKey::Down,
        Key::Named(NamedKey::Tab) => DockerKey::Tab,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() { DockerKey::Char(c) } else { return true; }
        }
        _ => return true,
    };
    if let Some(action) = app.win.docker.handle_key(dk) {
        match action {
            DockerAction::RunCommand(cmd) => {
                let cmd = crate::window::selection::sanitize_paste(&cmd, false);
                app.win.wm.active_pane_mut().write(format!("{cmd}\n").as_bytes());
                app.win.docker.visible = false;
            }
        }
    }
    app.request_redraw();
    true
}

fn handle_netmon(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => NetMonKey::Escape,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() { NetMonKey::Char(c) } else { return true; }
        }
        _ => return true,
    };
    app.win.network_monitor.handle_key(key);
    app.request_redraw();
    true
}

/// Change Review overlay: modal, consumes every key.
fn handle_review(app: &mut App, event: &KeyEvent) -> bool {
    use crate::review::ReviewKey;
    if app.win.modifiers.super_key() || app.win.modifiers.control_key() {
        return true;
    }
    let key = match &event.logical_key {
        Key::Named(NamedKey::Escape) => ReviewKey::Escape,
        Key::Named(NamedKey::ArrowUp) => ReviewKey::Up,
        Key::Named(NamedKey::ArrowDown) => ReviewKey::Down,
        Key::Named(NamedKey::PageUp) => ReviewKey::PageUp,
        Key::Named(NamedKey::PageDown) => ReviewKey::PageDown,
        Key::Named(NamedKey::Home) => ReviewKey::Home,
        Key::Named(NamedKey::End) => ReviewKey::End,
        Key::Named(NamedKey::Tab) => ReviewKey::Tab,
        Key::Named(NamedKey::Space) => ReviewKey::Char(' '),
        Key::Character(s) => match s.chars().next() {
            Some(c) => ReviewKey::Char(c),
            None => return true,
        },
        _ => return true,
    };
    if event.repeat && matches!(key, ReviewKey::Char('r' | 'R' | 'a' | 'i' | 'c' | 'C')) {
        return true;
    }
    crate::review::handle_key(app, key);
    true
}

/// Workflow overlays: modal, consume every key.
fn handle_workflow(app: &mut App, event: &KeyEvent) -> bool {
    use crate::workflow::ui::WKey;
    let m = app.win.modifiers;
    let named = |n: &NamedKey| -> Option<WKey> {
        Some(match n {
            NamedKey::Escape => WKey::Escape,
            NamedKey::Enter if m.super_key() || m.control_key() => WKey::Submit,
            NamedKey::Enter if m.shift_key() => WKey::ShiftEnter,
            NamedKey::Enter => WKey::Enter,
            NamedKey::Tab if m.shift_key() => WKey::BackTab,
            NamedKey::Tab => WKey::Tab,
            NamedKey::Backspace => WKey::Backspace,
            NamedKey::Delete => WKey::Delete,
            NamedKey::ArrowLeft => WKey::Left,
            NamedKey::ArrowRight => WKey::Right,
            NamedKey::ArrowUp => WKey::Up,
            NamedKey::ArrowDown => WKey::Down,
            NamedKey::Home => WKey::Home,
            NamedKey::End => WKey::End,
            NamedKey::PageUp => WKey::PageUp,
            NamedKey::PageDown => WKey::PageDown,
            NamedKey::Space => WKey::Char(' '),
            _ => return None,
        })
    };
    let key = match &event.logical_key {
        Key::Named(n) => named(n),
        Key::Character(s) if m.super_key() => {
            if s.eq_ignore_ascii_case("v") {
                crate::window::selection::paste_from_clipboard().map(WKey::Text)
            } else {
                None
            }
        }
        Key::Character(s) if m.control_key() => s.chars().next().map(|c| WKey::Ctrl(c.to_ascii_lowercase())),
        Key::Character(s) if s.chars().count() > 1 => Some(WKey::Text(s.to_string())),
        Key::Character(s) => s.chars().next().map(WKey::Char),
        _ => None,
    };
    if let Some(k) = key {
        crate::workflow::handle_key(app, k);
    }
    true
}

fn handle_mcp_activity(app: &mut App, event: &KeyEvent) -> bool {
    use crate::mcp::overlay::OverlayKey;
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => OverlayKey::Escape,
        Key::Named(NamedKey::ArrowUp) => OverlayKey::Up,
        Key::Named(NamedKey::ArrowDown) => OverlayKey::Down,
        Key::Named(NamedKey::PageUp) => OverlayKey::PageUp,
        Key::Named(NamedKey::PageDown) => OverlayKey::PageDown,
        _ => return true,
    };
    let total = app.mcp.shared.as_ref().map_or(0, |s| s.activity_len());
    app.mcp.overlay.handle_key(key, total);
    app.request_redraw();
    true
}

fn handle_policy_log(app: &mut App, event: &KeyEvent) -> bool {
    use crate::agents::autopilot::LogKey;
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => LogKey::Escape,
        Key::Named(NamedKey::ArrowUp) => LogKey::Up,
        Key::Named(NamedKey::ArrowDown) => LogKey::Down,
        Key::Named(NamedKey::PageUp) => LogKey::PageUp,
        Key::Named(NamedKey::PageDown) => LogKey::PageDown,
        _ => return true,
    };
    app.win.agents_ui.policy_log.handle_key(key);
    app.request_redraw();
    true
}

fn handle_proctree(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => ProcTreeKey::Escape,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() {
                if c.eq_ignore_ascii_case(&'r') {
                    app.win.process_tree.set_shell_pid(active_shell_pid(app));
                }
                ProcTreeKey::Char(c)
            } else {
                return true;
            }
        }
        _ => return true,
    };
    app.win.process_tree.handle_key(key);
    app.request_redraw();
    true
}

fn handle_sysinfo(app: &mut App, event: &KeyEvent) -> bool {
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => SysInfoKey::Escape,
        _ => return true,
    };
    app.win.system_info.handle_key(key);
    app.request_redraw();
    true
}

fn handle_port_dashboard(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    let key = match event.logical_key {
        Key::Named(NamedKey::Escape) => PortDashboardKey::Escape,
        Key::Named(NamedKey::ArrowUp) => PortDashboardKey::Up,
        Key::Named(NamedKey::ArrowDown) => PortDashboardKey::Down,
        Key::Named(NamedKey::Enter) => PortDashboardKey::Enter,
        Key::Character(ref s) if plain => {
            if let Some(c) = s.chars().next() { PortDashboardKey::Char(c) } else { return true; }
        }
        _ => return true,
    };
    if let Some(action) = app.win.port_dashboard.handle_key(key) {
        match action {
            PortAction::Kill(pid) => {
                log::info!("Port Dashboard: killing pid {pid} (SIGTERM)");
                crate::tools::port_dashboard::kill_pid(pid);
                app.win.port_dashboard.refresh();
            }
        }
    }
    app.request_redraw();
    true
}

fn handle_regex_playground(app: &mut App, event: &KeyEvent) -> bool {
    let ctrl = app.win.modifiers.control_key();
    let cmd = app.win.modifiers.super_key();
    if cmd {
        if let Some(ch) = addr_bar_key_char(event) {
            if ch == "v" {
                if let Some(text) = crate::window::selection::paste_from_clipboard() {
                    let clean = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
                    for c in clean.chars() {
                        app.win.regex_playground.handle_key(RegexKey::Char(c));
                    }
                    app.request_redraw();
                }
            }
            return true;
        }
        return true;
    }
    let rk = match &event.logical_key {
        Key::Named(NamedKey::Escape) => Some(RegexKey::Escape),
        Key::Named(NamedKey::Backspace) => Some(RegexKey::Backspace),
        Key::Named(NamedKey::Enter) => Some(RegexKey::Enter),
        Key::Named(NamedKey::Tab) => Some(RegexKey::Tab),
        Key::Named(NamedKey::Space) => Some(RegexKey::Char(' ')),
        Key::Character(s) if ctrl && s.eq_ignore_ascii_case("i") => Some(RegexKey::CtrlI),
        Key::Character(s) if ctrl && s.eq_ignore_ascii_case("m") => Some(RegexKey::CtrlM),
        Key::Character(s) if ctrl && s.eq_ignore_ascii_case("s") => Some(RegexKey::CtrlS),
        Key::Character(s) if !ctrl => s.chars().next().map(RegexKey::Char),
        _ => None,
    };
    if let Some(k) = rk {
        app.win.regex_playground.handle_key(k);
    }
    app.request_redraw();
    true
}

fn addr_bar_key_char(event: &KeyEvent) -> Option<String> {
    use winit::keyboard::PhysicalKey;
    if let Key::Character(s) = &event.logical_key {
        return Some(s.to_lowercase());
    }
    // Fallback: decode from physical key (Cmd/Alt can alter logical_key on macOS)
    if let PhysicalKey::Code(code) = event.physical_key {
        let c = match code {
            winit::keyboard::KeyCode::KeyA => "a",
            winit::keyboard::KeyCode::KeyC => "c",
            winit::keyboard::KeyCode::KeyF => "f",
            winit::keyboard::KeyCode::KeyG => "g",
            winit::keyboard::KeyCode::KeyJ => "j",
            winit::keyboard::KeyCode::KeyK => "k",
            winit::keyboard::KeyCode::KeyN => "n",
            winit::keyboard::KeyCode::KeyP => "p",
            winit::keyboard::KeyCode::KeyR => "r",
            winit::keyboard::KeyCode::KeyU => "u",
            winit::keyboard::KeyCode::KeyV => "v",
            winit::keyboard::KeyCode::KeyX => "x",
            _ => return None,
        };
        return Some(c.to_string());
    }
    None
}
