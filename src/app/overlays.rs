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
// Strict layering order (front to back):
//   1. `BlockingModal`     — ConfirmModal, ExecPreview, SshDialog, WebViewDialog
//                            (ConfirmModal & ExecPreview never dismiss on backdrop)
//   2. `FullOverlay`       — Single mutually exclusive overlay slot
//   3. `TransientPopover`  — ContextMenu, TabContextMenu, TabRename, InlineAi popover, Autocomplete
//   4. `BrowserEditing`    — Embedded browser address bar
//   5. `Terminal`          — Active pane PTY

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OverlayLayer {
    Terminal = 0,
    BrowserEditing = 1,
    TransientPopover = 2,
    FullOverlay = 3,
    BlockingModal = 4,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayId {
    // BlockingModal
    Confirm,
    ExecPreview,
    SshDialog,
    WebViewDialog,
    // FullOverlay (mutually exclusive)
    Tutorial,
    Workflow,
    TimeWarp,
    UiGallery,
    ObserverSummary,
    Welcome,
    Preferences,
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
    // TransientPopover
    ContextMenu,
    TabContextMenu,
    InlineAi,
    TabRename,
    Autocomplete,
    // BrowserEditing
    BrowserEditing,
}

impl OverlayId {
    #[allow(dead_code)]
    pub fn layer(self) -> OverlayLayer {
        match self {
            Self::Confirm | Self::ExecPreview | Self::SshDialog | Self::WebViewDialog => {
                OverlayLayer::BlockingModal
            }
            Self::ContextMenu | Self::TabContextMenu | Self::InlineAi | Self::TabRename | Self::Autocomplete => {
                OverlayLayer::TransientPopover
            }
            Self::BrowserEditing => OverlayLayer::BrowserEditing,
            _ => OverlayLayer::FullOverlay,
        }
    }
}

/// Topmost strict blocking modal (never dismissible on backdrop, blocks menu bar).
#[allow(dead_code)]
pub fn active_strict_blocking(app: &App) -> Option<OverlayId> {
    if app.win.confirm.visible() {
        Some(OverlayId::Confirm)
    } else if app.win.exec_preview.visible {
        Some(OverlayId::ExecPreview)
    } else {
        None
    }
}

/// Topmost blocking modal layer (`Confirm` > `ExecPreview` > `SshDialog` > `WebViewDialog`).
pub fn active_blocking(app: &App) -> Option<OverlayId> {
    if app.win.confirm.visible() {
        Some(OverlayId::Confirm)
    } else if app.win.exec_preview.visible {
        Some(OverlayId::ExecPreview)
    } else if app.win.ssh_dialog.visible {
        Some(OverlayId::SshDialog)
    } else if app.win.webview_dialog.visible {
        Some(OverlayId::WebViewDialog)
    } else {
        None
    }
}

/// Topmost full-overlay modal, if any (single source of truth for keyboard,
/// mouse, wheel, IME, and blocks_ui gating).
pub fn active_modal(app: &App) -> Option<OverlayId> {
    let global = app.is_focused_window();
    if app.win.tutorial.visible() {
        Some(OverlayId::Tutorial)
    } else if global && app.workflows.overlay_visible() && !app.win.command_palette.visible {
        Some(OverlayId::Workflow)
    } else if app.win.timewarp_browser.active {
        Some(OverlayId::TimeWarp)
    } else if global && crate::ui::kit::gallery::visible() {
        Some(OverlayId::UiGallery)
    } else if app.win.observer_summary.is_some() {
        Some(OverlayId::ObserverSummary)
    } else if app.win.welcome.visible {
        Some(OverlayId::Welcome)
    } else if app.win.prefs.visible {
        Some(OverlayId::Preferences)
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

/// True whenever any blocking or full modal overlay owns input.
pub fn any_modal_open(app: &App) -> bool {
    active_blocking(app).is_some() || active_modal(app).is_some()
}

/// Clear any in-progress IME composition and cached cursor area, resetting the
/// platform IME session when preedit was active so dead preedit strings cannot
/// leak into the next focused target.
pub fn clear_ime(app: &mut App) {
    let had_preedit = !app.win.ime_preedit.is_empty();
    app.win.ime_preedit.clear();
    app.win.ime_preedit_cursor = None;
    app.win.ime_area = None;
    if had_preedit {
        if let Some(w) = &app.win.window {
            w.set_ime_allowed(false);
            w.set_ime_allowed(true);
        }
    }
}

/// Snapshot of non-modal UI text targets that own IME (`InlineAi`, `browser.editing`,
/// `chat.focused`, `agents_ui.composing()`).
pub(crate) fn ime_ui_targets(app: &App) -> (bool, bool, bool, bool) {
    (
        app.win.inline_ai.popover.is_some(),
        app.win.browser.editing,
        app.win.chat.focused,
        app.win.agents_ui.composing(),
    )
}

/// True when any active UI IME target transitioned from open/focused (`true`)
/// to closed/unfocused (`false`).
pub(crate) fn ime_target_lost(
    before: (bool, bool, bool, bool),
    after: (bool, bool, bool, bool),
) -> bool {
    (before.0 && !after.0)
        || (before.1 && !after.1)
        || (before.2 && !after.2)
        || (before.3 && !after.3)
}

pub(crate) fn clear_ime_if_target_lost(app: &mut App, before: (bool, bool, bool, bool)) {
    if ime_target_lost(before, ime_ui_targets(app)) {
        clear_ime(app);
    }
}

/// Close all non-strict-blocking modals & transient popovers so opening a new
/// modal never leaves a ghost-stacked panel, leaked live preview, active drag,
/// or orphaned background task underneath.
pub fn close_active_modals(app: &mut App) {
    let was_fullscreen_view = app.win.tutorial.playing() || app.win.timewarp_browser.active;
    let was_global_overlay = crate::ui::kit::gallery::visible()
        || app.workflows.overlay_visible()
        || app.mcp.overlay.visible
        || app.review.ui.visible;
    app.clear_all_drags();
    app.win.mui.menu.close();
    app.win.tab_menu.close();
    app.win.autocomplete.dismiss();
    app.win.inline_ai.popover = None;
    if app.win.browser.editing {
        app.win.browser.editing = false;
        app.win.browser.field_drag = false;
        if let Some(wv) = &app.win.webview {
            app.win.browser.field.set_text(&wv.url);
        }
    }
    if app.win.mui.tabs.editor.is_some() {
        super::tabs::cancel_edit(app);
    }
    if app.win.tutorial.visible() {
        app.win.tutorial.close();
    }
    if app.workflows.overlay_visible() {
        app.workflows.ui.close_all();
    }
    app.win.timewarp_browser.exit();
    crate::ui::kit::gallery::set_visible(false);
    app.win.observer_summary = None;
    app.win.observer_scroll = 0;
    app.win.welcome.visible = false;
    app.win.prefs.visible = false;
    app.win.ssh_dialog.visible = false;
    app.win.webview_dialog.visible = false;
    if app.win.command_palette.visible {
        app.win.command_palette.close();
        sync_palette_preview(app);
    }
    app.win.search.visible = false;
    app.win.compare_view.visible = false;
    app.win.file_manager.visible = false;
    app.win.file_manager.cancel();
    // Hide and cancel all async dev-tool panels so zero in-flight `BgTask`s leak.
    app.win.git_panel.visible = false;
    app.win.git_panel.cancel();
    app.win.cicd.visible = false;
    app.win.cicd.cancel();
    app.win.heatmap.visible = false;
    app.win.heatmap.cancel();
    app.win.docker.visible = false;
    app.win.docker.cancel();
    app.win.network_monitor.visible = false;
    app.win.network_monitor.cancel();
    app.win.process_tree.visible = false;
    app.win.process_tree.cancel();
    app.mcp.overlay.visible = false;
    app.win.agents_ui.policy_log.visible = false;
    app.review.ui.visible = false;
    app.win.system_info.visible = false;
    app.win.system_info.cancel();
    app.win.port_dashboard.visible = false;
    app.win.port_dashboard.cancel();
    app.win.regex_playground.visible = false;
    app.win.history.visible = false;
    app.win.history.cancel();
    if !app.win.hud_visible {
        app.win.hud.cancel();
    }
    clear_ime(app);
    if was_fullscreen_view {
        app.win.renderer.invalidate_all();
    }
    if was_global_overlay {
        app.request_redraw_all();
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
        if app.win.prefs.is_dirty() {
            app.toast("Unsaved preference changes apply to this session (press S in Preferences to save)", ToastSeverity::Info);
        }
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

fn panel_title_h(tk: &crate::ui::kit::Tokens) -> usize {
    let unit = (4 * tk.scale).max(1);
    (tk.row_h + tk.sp.sm).div_ceil(unit) * unit
}

fn panel_footer_h(tk: &crate::ui::kit::Tokens) -> usize {
    tk.row_h + tk.sp.xs
}

/// Pure modal panel rectangle matching the UI-kit `render()` layout of `modal`.
/// Used for accurate backdrop click hit-testing (no fixed 10% dead zones or edge mis-dismissals).
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_panel_rect_for(
    modal: OverlayId,
    w: usize,
    h: usize,
    tk: &crate::ui::kit::Tokens,
    observer_lines: usize,
    ssh_saved_count: usize,
    mcp_rows: usize,
    policy_area: Option<crate::ui::kit::Rect>,
    policy_rows: usize,
) -> Option<crate::ui::kit::Rect> {
    use crate::ui::kit::layout::{bottom_sheet, centered, centered_px, side_panel, Side};
    use crate::ui::kit::Rect;

    let title_h = panel_title_h(tk);
    let footer_h = panel_footer_h(tk);
    let centered_cols = |cols: usize, want_h: usize| {
        centered_px(w, h, cols * tk.cw + 2 * tk.sp.lg, want_h, tk.sp.xl)
    };

    Some(match modal {
        OverlayId::Welcome => {
            let want = title_h + footer_h + 2 * tk.sp.md + 11 * tk.row_h;
            centered_cols(58, want)
        }
        OverlayId::ObserverSummary => {
            let want = title_h + footer_h + 2 * tk.sp.md + (observer_lines + 1) * tk.row_h;
            centered_cols(56, want)
        }
        OverlayId::UiGallery => centered(w, h, 94, 1180, 92, tk.sp.xl),
        OverlayId::SshDialog => {
            let list_want = title_h + footer_h + 2 * tk.sp.md + (ssh_saved_count + 1).min(12) * tk.row_h;
            let input_want = title_h + footer_h + 2 * tk.sp.md + 4 * (tk.input_h + tk.sp.sm) + tk.row_h;
            centered_cols(52, list_want.max(input_want))
        }
        OverlayId::WebViewDialog => {
            let want = title_h + footer_h + 2 * tk.sp.md + tk.input_h;
            centered_cols(56, want)
        }
        OverlayId::CompareView => centered(w, h, 96, usize::MAX / 4, 94, tk.sp.xl),
        OverlayId::FileManager => {
            let panel_w = (w * 3 / 10).max(28 * tk.cw);
            side_panel(w, h, Side::Left, panel_w).inset(tk.sp.sm, tk.sp.sm)
        }
        OverlayId::GitPanel => centered_cols(64, h * 3 / 4),
        OverlayId::Cicd => centered_cols(64, h * 3 / 4),
        OverlayId::Heatmap => {
            let gap = 2 * tk.scale;
            let cell = 12 * tk.scale;
            let grid_h = 7 * (cell + gap);
            let want_h = title_h + footer_h + 2 * tk.sp.md + grid_h + 3 * tk.row_h;
            centered_px(w, h, (48 * tk.cw) + 2 * tk.sp.lg + 2, want_h, tk.sp.xl)
        }
        OverlayId::Docker => centered_cols(78, h * 3 / 4),
        OverlayId::NetworkMonitor => centered_cols(80, h * 3 / 4),
        OverlayId::ProcessTree => centered_cols(64, h * 3 / 4),
        OverlayId::McpOverlay => {
            let want = title_h + footer_h + 2 * tk.sp.md + (mcp_rows.max(4) + 3) * tk.row_h;
            centered_cols(96, want.min(h * 3 / 4))
        }
        OverlayId::PolicyLog => {
            let area = policy_area.unwrap_or(Rect::new(0, 0, w, h));
            let want_h = title_h + footer_h + 2 * tk.sp.md + (policy_rows.max(3) + 1) * tk.row_h;
            let pw = (92 * tk.cw + 2 * tk.sp.lg)
                .min(area.w.saturating_sub(2 * tk.sp.xl))
                .max(30 * tk.cw.min(area.w / 30));
            let ph = want_h
                .min(area.h.saturating_sub(2 * tk.sp.xl))
                .max(tk.row_h * 6);
            Rect::new(
                area.x + area.w.saturating_sub(pw) / 2,
                area.y + area.h.saturating_sub(ph) / 2,
                pw.min(area.w),
                ph.min(area.h),
            )
        }
        OverlayId::Review => centered(w, h, 96, 4000, 92, tk.sp.xl),
        OverlayId::SystemInfo => centered_cols(60, h.saturating_sub(2 * tk.sp.xl)),
        OverlayId::PortDashboard => centered(w, h, 94, 140 * tk.cw, 100, tk.sp.xl),
        OverlayId::RegexPlayground => centered_cols(96, h * 85 / 100),
        OverlayId::History => {
            let chrome_h = title_h + footer_h + tk.input_h + tk.sp.sm + 2 * tk.sp.md;
            let max_total_h = (h * 3 / 5).max(tk.row_h * 10).min(h.saturating_sub(tk.row_h));
            let rows_budget = max_total_h.saturating_sub(chrome_h);
            let visible_rows = 10usize.min((rows_budget / tk.row_h.max(1)).max(1)).max(1);
            let sheet_h = (chrome_h + visible_rows * tk.row_h).min(h);
            let sheet = bottom_sheet(w, h, sheet_h + tk.sp.sm);
            Rect::new(sheet.x + tk.sp.sm, sheet.y, sheet.w.saturating_sub(2 * tk.sp.sm), sheet_h)
        }
        _ => return None,
    })
}

fn is_outside_modal(app: &App, modal: OverlayId, x: usize, y: usize) -> bool {
    match modal {
        OverlayId::Confirm => {
            let r = app.win.confirm.panel_rect();
            return r.w > 0 && !r.contains(x, y);
        }
        OverlayId::Preferences => {
            let r = app.win.prefs.panel_rect();
            return r.w > 0 && !r.contains(x, y);
        }
        _ => {}
    }
    let (w, h) = win_size(app);
    let tk = crate::ui::kit::Tokens::new(
        &app.win.renderer.theme,
        app.win.renderer.cell_width(),
        app.win.renderer.cell_height(),
    );
    let observer_lines = app.win.observer_summary.as_deref().map_or(0, |s| s.lines().count());
    let ssh_saved = app.win.ssh_dialog.saved_hosts().len();
    let mcp_rows = app.mcp.shared.as_ref().map_or(0, |s| s.activity_len());
    let policy_area = crate::agents::runtime::current_dock_rect(app).map(|d| {
        crate::ui::kit::Rect::new(d.right(), 0, w.saturating_sub(d.right()), h)
    });
    let policy_rows = app.win.agents_ui.policy_log.rows().len();
    modal_panel_rect_for(modal, w, h, &tk, observer_lines, ssh_saved, mcp_rows, policy_area, policy_rows)
        .is_some_and(|r| !r.contains(x, y))
}

/// CursorMoved capture for overlays. Returns `true` when an overlay owns
/// pointer motion so nothing leaks to the terminal.
pub fn handle_mouse_move(app: &mut App) -> bool {
    if let Some(blocking) = active_blocking(app) {
        if blocking == OverlayId::Confirm {
            let (changed, over_btn) = app.win.confirm.handle_mouse_move(app.win.cursor_x, app.win.cursor_y);
            app.set_cursor(if over_btn {
                winit::window::CursorIcon::Pointer
            } else {
                winit::window::CursorIcon::Default
            });
            if changed {
                app.request_redraw();
            }
        } else {
            app.set_cursor(winit::window::CursorIcon::Default);
        }
        return true;
    }
    let Some(modal) = active_modal(app) else { return false };
    match modal {
        OverlayId::CommandPalette => {
            palette_cursor_moved(app);
            app.set_cursor(winit::window::CursorIcon::Default);
            true
        }
        OverlayId::Preferences => {
            let (changed, over_interactive) = app.win.prefs.handle_mouse_move(app.win.cursor_x, app.win.cursor_y);
            app.set_cursor(if over_interactive {
                winit::window::CursorIcon::Pointer
            } else {
                winit::window::CursorIcon::Default
            });
            if changed {
                app.request_redraw();
            }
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
    // 1. Blocking modals: Confirm & ExecPreview never dismiss on backdrop;
    //    SshDialog & WebViewDialog dismiss on clicks outside their dialog rect.
    if let Some(blocking) = active_blocking(app) {
        if state == ElementState::Released {
            if blocking == OverlayId::Confirm && button == MouseButton::Left {
                if let Some((req, choice)) = app.win.confirm.handle_mouse_up(app.win.cursor_x, app.win.cursor_y) {
                    crate::ui::confirm::resolve(app, req, choice);
                }
                app.request_redraw();
            }
            app.clear_all_drags();
            return true;
        }
        if button != MouseButton::Left {
            return true;
        }
        match blocking {
            OverlayId::Confirm => {
                if app.win.confirm.handle_mouse_down(app.win.cursor_x, app.win.cursor_y) {
                    app.request_redraw();
                }
            }
            OverlayId::ExecPreview => {}
            OverlayId::SshDialog | OverlayId::WebViewDialog
                if is_outside_modal(app, blocking, app.win.cursor_x, app.win.cursor_y) =>
            {
                close_active_modals(app);
                app.request_redraw();
            }
            _ => {}
        }
        return true;
    }

    // 2. Full overlays: handle clicks internally or dismiss non-destructive modal outside its rect.
    let Some(modal) = active_modal(app) else { return false };
    if state != ElementState::Pressed {
        app.clear_all_drags();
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
        // Non-destructive overlays: clicking strictly outside the panel rect dismisses.
        OverlayId::Welcome
        | OverlayId::ObserverSummary
        | OverlayId::UiGallery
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
        | OverlayId::History
            if is_outside_modal(app, modal, x, y) => {
                close_active_modals(app);
                app.request_redraw();
            }
        _ => {}
    }
    true
}

/// MouseWheel capture for overlays. Scrolls the active modal list/prefs/diff
/// without ever leaking scroll events to the terminal.
pub fn handle_mouse_wheel(app: &mut App, delta: MouseScrollDelta) -> bool {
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
    if let Some(blocking) = active_blocking(app) {
        if blocking == OverlayId::Confirm && lines != 0 {
            app.win.confirm.handle_wheel(lines);
            app.request_redraw();
        }
        return true;
    }
    let Some(modal) = active_modal(app) else { return false };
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
            // (never sends mouse reports to a PTY app, stepping cleanly over folds).
            let t = &mut app.win.wm.active_pane_mut().terminal;
            if !t.is_alt_screen() {
                let delta_visual = if up { steps as isize } else { -(steps as isize) };
                super::mouse::scroll_terminal_visual(t, delta_visual);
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
        OverlayId::NetworkMonitor => {
            for _ in 0..steps {
                app.win.network_monitor.handle_key(if up { NetMonKey::Up } else { NetMonKey::Down });
            }
            app.request_redraw();
        }
        OverlayId::ProcessTree => {
            for _ in 0..steps {
                app.win.process_tree.handle_key(if up { ProcTreeKey::Up } else { ProcTreeKey::Down });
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
        OverlayId::ObserverSummary => {
            scroll_observer_summary(app, if up { -(steps as isize) } else { steps as isize });
            app.request_redraw();
        }
        _ => {}
    }
    true
}

// ── Keyboard Dispatch ───────────────────────────────────────────────────

/// Route key events strictly following modal layering:
/// BlockingModal > FullOverlay > TransientPopover > BrowserEditing > Docks > Autocomplete > Terminal.
/// Returns true if the event was consumed.
pub fn try_intercept(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    // 1. Blocking modals beat everything (Confirm, ExecPreview, SshDialog, WebViewDialog).
    if let Some(blocking) = active_blocking(app) {
        return match blocking {
            OverlayId::Confirm => handle_confirm(app, event),
            OverlayId::ExecPreview => handle_exec_preview(app, event),
            OverlayId::SshDialog => handle_ssh(app, event),
            OverlayId::WebViewDialog => handle_webview_dialog(app, event),
            _ => true,
        };
    }

    // 2. Full overlay modals (single source of truth).
    if let Some(modal) = active_modal(app) {
        return match modal {
            OverlayId::Tutorial => handle_tutorial(app, event),
            OverlayId::Workflow => handle_workflow(app, event),
            OverlayId::TimeWarp => handle_timewarp(app, event),
            OverlayId::UiGallery => {
                if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                    crate::ui::kit::gallery::set_visible(false);
                    app.request_redraw_all();
                }
                true
            }
            OverlayId::ObserverSummary => handle_observer_summary(app, event),
            OverlayId::Welcome => handle_welcome(app, event),
            OverlayId::Preferences => handle_prefs(app, event),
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

    // 3. Transient popovers (strictly below BlockingModal and FullOverlay).
    if app.win.mui.menu.visible {
        return super::mouse::handle_menu_key(app, event);
    }
    if app.win.tab_menu.visible {
        return super::tabs::handle_tab_menu_key(app, event, event_loop);
    }
    if app.win.mui.tabs.editor.is_some() {
        return super::tabs::handle_key(app, event);
    }
    let ime_before = ime_ui_targets(app);
    if app.win.inline_ai.popover.is_some() && crate::ai::inline::on_key_modal(app, event) {
        clear_ime_if_target_lost(app, ime_before);
        return true;
    }

    // Queue countdown: Esc pauses the queue instead of reaching the agent.
    if crate::workflow::countdown_active(app)
        && !app.workflows.overlay_visible()
        && matches!(event.logical_key, Key::Named(NamedKey::Escape))
    {
        crate::workflow::cancel_countdown(app);
        return true;
    }

    // 4. Browser address bar editing (strictly below modals and transient popovers).
    if app.win.browser.editing {
        let handled = crate::network::browser::handle_key(app, event);
        clear_ime_if_target_lost(app, ime_before);
        return handled;
    }

    // 5. Docked sidebars (agents dock, AI chat) and inline autocomplete.
    if app.win.agents_ui.focused && crate::agents::runtime::handle_key(app, event) {
        clear_ime_if_target_lost(app, ime_before);
        return true;
    }
    if app.win.chat.focused && crate::ai::chat::handle_key(app, event) {
        clear_ime_if_target_lost(app, ime_before);
        return true;
    }
    clear_ime_if_target_lost(app, ime_before);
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

/// True when a `Key::Character` event should be accepted as typed text in an
/// overlay text input: rejects Cmd/Ctrl chords, allows macOS Option-composed
/// symbols (`@`, `|`, `\`, `[`, `]`, accented chars) and Linux/Windows AltGr
/// compositions whose logical key differs from the unmodified base key.
fn allow_composed_text(mods: winit::keyboard::ModifiersState, event: &KeyEvent) -> bool {
    if mods.super_key() || mods.control_key() {
        return false;
    }
    if !mods.alt_key() {
        return true;
    }
    if cfg!(target_os = "macos") {
        return true;
    }
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    event.logical_key != event.key_without_modifiers()
}

/// Write a panel-initiated shell command (`HistoryAction::Execute`,
/// `PaletteAction::Shell`, `DockerAction::RunCommand`) safely into the active
/// pane: checks that the pane is at an idle shell prompt and routes dangerous
/// commands through `ExecPreview` before touching the PTY.
pub(super) fn execute_panel_command(app: &mut App, raw_cmd: &str) {
    let cmd = crate::window::selection::sanitize_paste(raw_cmd, false);
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return;
    }
    {
        let pane = app.win.wm.active_pane();
        if pane.exited.is_some() {
            app.toast("Cannot run command: pane has exited", ToastSeverity::Warning);
            return;
        }
        if pane.terminal.is_alt_screen() {
            app.toast("Cannot run command while a full-screen program is active", ToastSeverity::Warning);
            return;
        }
        if pane.terminal.blocks.osc_seen() {
            if !pane.terminal.at_shell_prompt() {
                app.toast("Wait for the shell prompt before running a command", ToastSeverity::Warning);
                return;
            }
            if pane.terminal.typed_input().is_some_and(|t| !t.trim().is_empty()) {
                app.toast("Clear the current command line before running a command", ToastSeverity::Warning);
                return;
            }
        } else if pane.pty.shell_and_foreground().is_some_and(|(shell, fg)| shell != fg) {
            app.toast("Cannot run command while a foreground process is active", ToastSeverity::Warning);
            return;
        }
    }

    let cwd = app.win.wm.active_pane().terminal.cwd.clone();
    if let Some(preview) = crate::tools::exec_preview::ExecPreview::check_for_enter(trimmed, cwd.as_deref()) {
        app.win.exec_preview = preview;
        app.win.exec_preview.visible = true;
        app.win.exec_preview_pending = Some(trimmed.to_string());
        app.request_redraw();
        return;
    }

    write_panel_command_now(app, trimmed);
}

/// Write a verified command to the active pane and submit it.
fn write_panel_command_now(app: &mut App, cmd: &str) {
    let bracketed = app.win.wm.active_pane().terminal.bracketed_paste;
    let pane = app.win.wm.active_pane_mut();
    pane.terminal.scroll_to_bottom();
    if bracketed {
        pane.write(b"\x1b[200~");
        pane.write(cmd.as_bytes());
        pane.write(b"\x1b[201~");
        pane.write(b"\r");
    } else {
        pane.write(format!("{cmd}\r").as_bytes());
    }
    if app.observer.enabled {
        app.observer.on_command(cmd);
    }
    if app.audit.enabled {
        let pane_id = app.win.wm.active_pane().id;
        app.audit.log_pane_command(pane_id, cmd);
    }
    if app.process_all_output() {
        app.win.wm.flush_all_responses();
    }
}

/// Sanitize a command for non-executing insertion into a pane: when the active
/// shell does not have bracketed paste enabled, `\r` and `\n` are flattened to
/// spaces so `Tab` in History can never execute a multi-line command.
pub(crate) fn sanitize_panel_insert(raw_cmd: &str, bracketed: bool) -> String {
    let clean = crate::window::selection::sanitize_paste(raw_cmd, bracketed);
    if bracketed {
        clean
    } else {
        let mut out = String::with_capacity(clean.len());
        let mut prev_space = false;
        for line in clean.split(['\r', '\n']) {
            let seg = line.trim_matches(['\r', '\n']);
            if seg.is_empty() {
                continue;
            }
            if !out.is_empty() && !prev_space && !seg.starts_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(seg);
            prev_space = out.ends_with(char::is_whitespace);
        }
        out
    }
}

/// Insert a command from History without executing it.
pub(super) fn insert_panel_command(app: &mut App, raw_cmd: &str) {
    if app.win.wm.active_pane().exited.is_some() {
        return;
    }
    let bracketed = app.win.wm.active_pane().terminal.bracketed_paste;
    let cmd = sanitize_panel_insert(raw_cmd, bracketed);
    if cmd.is_empty() {
        return;
    }
    super::mouse::write_paste(app, &cmd, bracketed);
}

fn observer_max_scroll(app: &App) -> usize {
    let lines = app.win.observer_summary.as_deref().map_or(0, |s| s.lines().count());
    lines.saturating_sub(1)
}

fn scroll_observer_summary(app: &mut App, delta: isize) {
    let max = observer_max_scroll(app);
    if delta < 0 {
        app.win.observer_scroll = app.win.observer_scroll.saturating_sub(delta.unsigned_abs());
    } else {
        app.win.observer_scroll = app.win.observer_scroll.saturating_add(delta as usize).min(max);
    }
}

fn handle_observer_summary(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            app.win.observer_summary = None;
            app.win.observer_scroll = 0;
        }
        Key::Named(NamedKey::ArrowUp) => scroll_observer_summary(app, -1),
        Key::Named(NamedKey::ArrowDown) => scroll_observer_summary(app, 1),
        Key::Named(NamedKey::PageUp) => scroll_observer_summary(app, -10),
        Key::Named(NamedKey::PageDown) | Key::Named(NamedKey::Space) => scroll_observer_summary(app, 10),
        Key::Named(NamedKey::Home) => app.win.observer_scroll = 0,
        Key::Named(NamedKey::End) => app.win.observer_scroll = observer_max_scroll(app),
        Key::Character(s) if plain && s.eq_ignore_ascii_case("v") => {
            app.observer.toggle();
            app.win.observer_summary = Some(app.observer.generate_summary());
            app.win.observer_scroll = 0;
        }
        Key::Character(s) if plain && s.eq_ignore_ascii_case("k") => scroll_observer_summary(app, -1),
        Key::Character(s) if plain && s.eq_ignore_ascii_case("j") => scroll_observer_summary(app, 1),
        _ => return true,
    }
    app.request_redraw();
    true
}

fn handle_confirm(app: &mut App, event: &KeyEvent) -> bool {
    use crate::ui::confirm::ConfirmKey;
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    match event.logical_key {
        Key::Named(NamedKey::PageUp) => {
            for _ in 0..5 {
                let _ = app.win.confirm.handle_key(ConfirmKey::ScrollUp);
            }
            app.request_redraw();
            return true;
        }
        Key::Named(NamedKey::PageDown) => {
            for _ in 0..5 {
                let _ = app.win.confirm.handle_key(ConfirmKey::ScrollDown);
            }
            app.request_redraw();
            return true;
        }
        _ => {}
    }
    let k = match event.logical_key {
        Key::Named(NamedKey::ArrowLeft) => Some(ConfirmKey::Left),
        Key::Named(NamedKey::Tab) if m.shift_key() => Some(ConfirmKey::ShiftTab),
        Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::Tab) => Some(ConfirmKey::Right),
        Key::Named(NamedKey::ArrowUp) => Some(ConfirmKey::ScrollUp),
        Key::Named(NamedKey::ArrowDown) => Some(ConfirmKey::ScrollDown),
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
/// Esc/N cancels. When triggered by Enter at the shell prompt, confirming sends
/// only `\r`; when triggered by a panel (`History`/`Palette`/`Docker`),
/// confirming writes and submits the deferred `exec_preview_pending` command.
fn handle_exec_preview(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let mut action = None;
    match &event.logical_key {
        Key::Named(NamedKey::Enter) => action = app.win.exec_preview.handle_key(ExecPreviewKey::Enter),
        Key::Named(NamedKey::Escape) => action = app.win.exec_preview.handle_key(ExecPreviewKey::Escape),
        Key::Named(NamedKey::Backspace) => action = app.win.exec_preview.handle_key(ExecPreviewKey::Backspace),
        Key::Character(s) if allow_composed_text(m, event) => {
            for c in s.chars().filter(|c| !c.is_control()) {
                action = app.win.exec_preview.handle_key(ExecPreviewKey::Char(c));
                if action.is_some() {
                    break;
                }
            }
        }
        _ => return true,
    }
    if let Some(act) = action {
        let pending = app.win.exec_preview_pending.take();
        match act {
            ExecPreviewAction::Execute => {
                if let Some(cmd) = pending {
                    write_panel_command_now(app, &cmd);
                } else {
                    app.win.wm.active_pane_mut().write(b"\r");
                    if app.process_all_output() {
                        app.win.wm.flush_all_responses();
                    }
                }
            }
            ExecPreviewAction::Cancel => {}
        }
    }
    app.request_redraw();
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
                ws.selection.clear();
                ws.mui.clear_last_click();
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
                ws.renderer.set_cursor_blink(on);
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
        PrefsChange::SaveConfig => match super::window_ops::save_config_base(app) {
            Ok(()) => {
                app.mcp.sync_config(&app.config.mcp);
                app.toast("Preferences saved", ToastSeverity::Success);
            }
            Err(e) => {
                app.toast(format!("Failed to save preferences: {e}"), ToastSeverity::Danger);
            }
        },
        PrefsChange::Closed => {
            if app.win.prefs.is_dirty() {
                app.toast("Unsaved preference changes apply to this session (press S in Preferences to save)", ToastSeverity::Info);
            }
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
                if app.win.prefs.is_dirty() {
                    app.toast("Unsaved preference changes apply to this session (press S in Preferences to save)", ToastSeverity::Info);
                }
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
        Key::Named(NamedKey::Tab) if m.shift_key() => Some(PrefsKey::ShiftTab),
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
        if let Some(ch) = shortcut_key_char(event) {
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
    let mut req_out = None;
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Escape),
        Key::Named(NamedKey::Tab) if m.shift_key() => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Up),
        Key::Named(NamedKey::Tab) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Tab),
        Key::Named(NamedKey::ArrowUp) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Up),
        Key::Named(NamedKey::ArrowDown) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Down),
        Key::Named(NamedKey::Backspace) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Backspace),
        Key::Named(NamedKey::Delete) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Delete),
        Key::Named(NamedKey::Enter) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Enter),
        Key::Named(NamedKey::Space) => req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Char(' ')),
        Key::Character(s) if allow_composed_text(m, event) => {
            for c in s.chars().filter(|c| !c.is_control()) {
                req_out = app.win.ssh_dialog.handle_key(SshDialogKey::Char(c));
            }
        }
        _ => return true,
    }
    if let Some(req) = req_out {
        log::info!("SSH dialog: connecting to {}@{}:{} (alias: {})", req.user, req.host, req.port, req.alias);
        super::shortcuts::do_ssh_connect(app, req);
    }
    if !app.win.ssh_dialog.visible {
        clear_ime(app);
    }
    app.request_redraw();
    true
}

fn handle_webview_dialog(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    // Cmd/Ctrl+V paste, Cmd/Ctrl+C copy, Cmd/Ctrl+X cut, Cmd/Ctrl+A select all
    if primary_mod(app) {
        if let Some(ref s) = shortcut_key_char(event) {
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
    let mut url_out = None;
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => url_out = app.win.webview_dialog.handle_key(WvDialogKey::Escape),
        Key::Named(NamedKey::Backspace) => url_out = app.win.webview_dialog.handle_key(WvDialogKey::Backspace),
        Key::Named(NamedKey::Enter) => url_out = app.win.webview_dialog.handle_key(WvDialogKey::Enter),
        Key::Named(NamedKey::Space) => url_out = app.win.webview_dialog.handle_key(WvDialogKey::Char(' ')),
        Key::Character(s) if allow_composed_text(m, event) => {
            for c in s.chars().filter(|c| !c.is_control()) {
                url_out = app.win.webview_dialog.handle_key(WvDialogKey::Char(c));
            }
        }
        _ => return true,
    }
    if let Some(url) = url_out {
        super::shortcuts::open_webview(app, &url);
    }
    if !app.win.webview_dialog.visible {
        clear_ime(app);
    }
    app.request_redraw();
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
        if let Some(ch) = shortcut_key_char(event) {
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
        if let Some(ch) = shortcut_key_char(event) {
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

    match &event.logical_key {
        Key::Named(NamedKey::Escape) => {
            if let Some(action) = app.win.search.handle_key(SearchKey::Escape) {
                apply_search_action(app, action);
            }
        }
        Key::Named(NamedKey::Backspace) => {
            if let Some(action) = app.win.search.handle_key(SearchKey::Backspace) {
                apply_search_action(app, action);
            }
        }
        Key::Named(NamedKey::Enter) if shift => {
            if let Some(action) = app.win.search.handle_key(SearchKey::ShiftEnter) {
                apply_search_action(app, action);
            }
        }
        Key::Named(NamedKey::Enter) => {
            if let Some(action) = app.win.search.handle_key(SearchKey::Enter) {
                apply_search_action(app, action);
            }
        }
        Key::Named(NamedKey::Space) => {
            if let Some(action) = app.win.search.handle_key(SearchKey::Space) {
                apply_search_action(app, action);
            }
        }
        Key::Character(s) if allow_composed_text(m, event) => {
            let clean: String = s.chars().filter(|c| !c.is_control()).collect();
            if !clean.is_empty() {
                let _ = app.win.search.insert_str(&clean);
                run_search_update(app);
            }
        }
        _ => return true,
    }
    if !app.win.search.visible {
        clear_ime(app);
    }
    app.request_redraw();
    true
}

/// Strip a primary shell prompt prefix (`$ `, `% `, `# `, `❯ `, ...) when
/// OSC 133 `typed_input()` is unavailable, preserving trailing whitespace so
/// `"$ cd "` keeps its trailing space for path completion.
fn strip_prompt_prefix_keep_tail(line: &str) -> &str {
    const TERMS: &[&str] = &[
        "$ ", "% ", "# ", "❯ ", "➜ ", "› ", "» ", "λ ", "→ ", "▶ ", "➤ ", "⟩ ",
    ];
    if let Some(end) = TERMS.iter().filter_map(|t| line.find(t).map(|i| i + t.len())).min() {
        line[end..].trim_start()
    } else {
        line.trim_start()
    }
}

/// Extract the command text before the cursor for autocomplete: prefers
/// [`crate::terminal::Terminal::typed_input`] (authoritative OSC 133 prompt
/// boundary) while preserving a trailing space immediately before the cursor,
/// falling back to a prompt-stripped screen line only when `typed_input()` is `None`.
pub(crate) fn autocomplete_line_before_cursor(terminal: &crate::terminal::Terminal) -> String {
    let raw_before = if terminal.grid.is_empty() {
        String::new()
    } else {
        let row = terminal.cursor_row.min(terminal.grid.len() - 1);
        let row_cells = &terminal.grid[row];
        let col = terminal.cursor_col.min(row_cells.len());
        crate::terminal::grid::cells_text(&row_cells[..col])
    };
    if let Some(typed) = terminal.typed_input() {
        let mut line = typed.rsplit('\n').next().unwrap_or("").to_string();
        if !line.is_empty()
            && raw_before.ends_with(char::is_whitespace)
            && !line.ends_with(char::is_whitespace)
        {
            line.push(' ');
        }
        line
    } else {
        strip_prompt_prefix_keep_tail(&raw_before).to_string()
    }
}

fn quote_path_exact(path: &str) -> String {
    if path.starts_with(char::is_whitespace) || path.ends_with(char::is_whitespace) || path == "-" {
        format!("'{}'", path.replace('\'', "'\\''"))
    } else {
        shell_quote_path(path)
    }
}

/// Sanitize an accepted autocomplete candidate before writing to the PTY:
/// strips control characters and single-quotes path completions that contain
/// whitespace, shell metacharacters, or a leading `-` (keeping plain ASCII/CJK
/// paths and leading `~/` unquoted).
pub(crate) fn format_autocomplete_completion(accepted: &str, is_path: bool) -> String {
    let clean: String = accepted.chars().filter(|c| !c.is_control()).collect();
    if !is_path || clean.is_empty() {
        return clean;
    }
    let is_plain_char = |c: char| c.is_alphanumeric() || "_./+-:@%,".contains(c);
    if clean == "~/"
        || (!clean.starts_with('-') && clean.chars().all(is_plain_char))
        || (clean.starts_with("~/") && clean[2..].chars().all(is_plain_char))
    {
        return clean;
    }
    quote_path_exact(&clean)
}

/// Build the PTY byte sequence that erases the word prefix immediately before
/// the cursor (using Unicode character count, NEVER UTF-8 byte length; `0` when
/// `line_before_cursor` ends with whitespace) and writes the sanitized completion.
pub(crate) fn autocomplete_replacement_bytes(line_before_cursor: &str, accepted: &str) -> Vec<u8> {
    let del_chars = if line_before_cursor.ends_with(char::is_whitespace) {
        0
    } else {
        line_before_cursor
            .split_whitespace()
            .last()
            .unwrap_or("")
            .chars()
            .count()
    };
    let clean: String = accepted.chars().filter(|c| !c.is_control()).collect();
    let mut out = vec![0x7fu8; del_chars];
    out.extend_from_slice(clean.as_bytes());
    out
}

fn handle_autocomplete(app: &mut App, event: &KeyEvent) -> bool {
    let shift = app.win.modifiers.shift_key();
    match event.logical_key {
        Key::Named(NamedKey::Tab) if shift => {
            app.win.autocomplete.select_prev();
            app.request_redraw();
            true
        }
        Key::Named(NamedKey::Tab) | Key::Named(NamedKey::ArrowDown) => {
            app.win.autocomplete.select_next();
            app.request_redraw();
            true
        }
        Key::Named(NamedKey::ArrowUp) => {
            app.win.autocomplete.select_prev();
            app.request_redraw();
            true
        }
        Key::Named(NamedKey::Enter) => {
            let is_path = app
                .win
                .autocomplete
                .suggestions()
                .get(app.win.autocomplete.selected_index())
                .is_some_and(|s| {
                    matches!(
                        s.kind,
                        crate::ai::autocomplete::SuggestionKind::File
                            | crate::ai::autocomplete::SuggestionKind::Directory
                    )
                });
            if let Some(raw_text) = app.win.autocomplete.accept() {
                let text = format_autocomplete_completion(&raw_text, is_path);
                let line = autocomplete_line_before_cursor(&app.win.wm.active_pane().terminal);
                let out = autocomplete_replacement_bytes(&line, &text);
                app.win.wm.active_pane_mut().write(&out);
            }
            app.request_redraw();
            true
        }
        Key::Named(NamedKey::Escape) => {
            app.win.autocomplete.dismiss();
            app.request_redraw();
            true
        }
        _ => {
            app.win.autocomplete.dismiss();
            false // fall through to normal handling
        }
    }
}

fn handle_history(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    if m.super_key() || m.control_key() {
        if let Some(ch) = shortcut_key_char(event) {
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
                        let masked = app.secret_mask.mask_cow(&s);
                        crate::window::selection::copy_to_clipboard(&masked);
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

    let mut action = None;
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => action = app.win.history.handle_key(HistoryKey::Escape),
        Key::Named(NamedKey::Backspace) => action = app.win.history.handle_key(HistoryKey::Backspace),
        Key::Named(NamedKey::Enter) => action = app.win.history.handle_key(HistoryKey::Enter),
        Key::Named(NamedKey::Tab) => action = app.win.history.handle_key(HistoryKey::Tab),
        Key::Named(NamedKey::ArrowUp) => action = app.win.history.handle_key(HistoryKey::Up),
        Key::Named(NamedKey::ArrowDown) => action = app.win.history.handle_key(HistoryKey::Down),
        Key::Named(NamedKey::Space) => action = app.win.history.handle_key(HistoryKey::Char(' ')),
        Key::Character(s) if allow_composed_text(m, event) => {
            for c in s.chars().filter(|c| !c.is_control()) {
                action = app.win.history.handle_key(HistoryKey::Char(c));
                if action.is_some() {
                    break;
                }
            }
        }
        _ => return true,
    }
    if let Some(act) = action {
        match act {
            HistoryAction::Execute(cmd) => execute_panel_command(app, &cmd),
            HistoryAction::Insert(cmd) => insert_panel_command(app, &cmd),
        }
    }
    if !app.win.history.visible {
        clear_ime(app);
    }
    app.request_redraw();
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
pub(super) fn sync_palette_preview(app: &mut App) {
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
    let m = app.win.modifiers;
    let cmd = m.super_key();
    let ctrl = m.control_key();
    let alt = m.alt_key();
    let shift = m.shift_key();
    let mut paste: Option<String> = None;
    let mut multi_chars: Option<String> = None;
    let pk = if cmd {
        match shortcut_key_char(event).as_deref() {
            Some("p") => Some(PaletteKey::Escape), // Cmd+P / Cmd+Shift+P again closes
            Some("a") => Some(PaletteKey::Home),
            Some("v") => {
                paste = crate::window::selection::paste_from_clipboard();
                None
            }
            _ => match event.logical_key {
                Key::Named(NamedKey::Backspace) => Some(PaletteKey::DeleteToStart),
                Key::Named(NamedKey::Enter) => Some(PaletteKey::EnterKeepOpen),
                Key::Named(NamedKey::ArrowLeft) => Some(PaletteKey::Home),
                Key::Named(NamedKey::ArrowRight) => Some(PaletteKey::End),
                _ => None,
            },
        }
    } else if ctrl {
        match shortcut_key_char(event).as_deref() {
            Some("p") if shift => Some(PaletteKey::Escape), // Linux/Windows Ctrl+Shift+P closes
            Some("n") | Some("j") => Some(PaletteKey::Down),
            Some("p") | Some("k") => Some(PaletteKey::Up),
            Some("a") => Some(PaletteKey::Home),
            Some("e") => Some(PaletteKey::End),
            Some("b") => Some(PaletteKey::Left),
            Some("f") => Some(PaletteKey::Right),
            Some("u") => Some(PaletteKey::DeleteToStart),
            Some("w") => Some(PaletteKey::DeleteWord),
            Some("v") if !cfg!(target_os = "macos") => {
                paste = crate::window::selection::paste_from_clipboard();
                None
            }
            _ => None,
        }
    } else {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => Some(PaletteKey::Escape),
            Key::Named(NamedKey::Backspace) if alt => Some(PaletteKey::DeleteWord),
            Key::Named(NamedKey::Backspace) => Some(PaletteKey::Backspace),
            Key::Named(NamedKey::Delete) => Some(PaletteKey::Delete),
            Key::Named(NamedKey::Enter) => Some(PaletteKey::Enter),
            Key::Named(NamedKey::Tab) => Some(PaletteKey::Tab),
            Key::Named(NamedKey::ArrowUp) => Some(PaletteKey::Up),
            Key::Named(NamedKey::ArrowDown) => Some(PaletteKey::Down),
            Key::Named(NamedKey::ArrowLeft) if alt => Some(PaletteKey::WordLeft),
            Key::Named(NamedKey::ArrowLeft) => Some(PaletteKey::Left),
            Key::Named(NamedKey::ArrowRight) if alt => Some(PaletteKey::WordRight),
            Key::Named(NamedKey::ArrowRight) => Some(PaletteKey::Right),
            Key::Named(NamedKey::Home) => Some(PaletteKey::Home),
            Key::Named(NamedKey::End) => Some(PaletteKey::End),
            Key::Named(NamedKey::PageUp) => Some(PaletteKey::PageUp),
            Key::Named(NamedKey::PageDown) => Some(PaletteKey::PageDown),
            Key::Named(NamedKey::Space) => Some(PaletteKey::Char(' ')),
            Key::Character(s) if allow_composed_text(m, event) => {
                let clean: String = s.chars().filter(|c| !c.is_control()).collect();
                if clean.chars().count() > 1 {
                    multi_chars = Some(clean);
                    None
                } else {
                    clean.chars().next().map(PaletteKey::Char)
                }
            }
            _ => None,
        }
    };
    if let Some(text) = paste {
        // Single-line input: take the first line only, minus control chars.
        let first = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
        for c in first.chars() {
            let _ = app.win.command_palette.handle_key(PaletteKey::Char(c));
        }
    }
    if let Some(text) = multi_chars {
        for c in text.chars() {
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

/// Commit a theme: update renderer and persist to config.toml together.
fn apply_theme(app: &mut App, name: &str) {
    if let Some(theme) = crate::config::Config::theme_by_name(name) {
        app.config.theme = theme.clone();
        app.config.theme_name = name.to_string();
        app.set_theme_all(theme);
        if let Err(e) = super::window_ops::save_config_base(app) {
            app.toast(format!("Theme applied, save failed: {e}"), ToastSeverity::Danger);
        }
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
                ws.selection.clear();
                ws.mui.clear_last_click();
            }
            super::shortcuts::reinit_font_from_active(app);
            match super::window_ops::save_config_base(app) {
                Ok(()) => app.toast(format!("Font size: {size:.0}px"), ToastSeverity::Info),
                Err(e) => app.toast(format!("Font size applied, save failed: {e}"), ToastSeverity::Danger),
            }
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
            let line = format!("cd {}", shell_quote_path(&path));
            execute_panel_command(app, &line);
        }
        PaletteAction::Shell(cmd) => {
            execute_panel_command(app, &cmd);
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

/// Build a safe `cat -- <quoted_path>` command for [`FileManagerAction::OpenFile`],
/// rejecting empty paths or filenames containing control characters.
pub(crate) fn file_manager_open_command(path: &str) -> Result<String, &'static str> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err("Refusing to open file whose path contains control characters");
    }
    Ok(format!("cat -- {}", quote_path_exact(path)))
}

fn handle_file_manager(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let plain = !m.super_key() && !m.control_key() && !m.alt_key();
    if let Key::Character(ref s) = event.logical_key {
        if plain && s.eq_ignore_ascii_case("r") {
            if let Some(cwd) = active_cwd_path(app) {
                app.win.file_manager.open_in_dir(cwd);
            } else {
                let _ = app.win.file_manager.handle_key(FileManagerKey::Char('r'));
            }
            app.request_redraw();
            return true;
        }
    }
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
                    match file_manager_open_command(&path) {
                        Ok(cmd) => {
                            app.win.file_manager.visible = false;
                            app.win.file_manager.cancel();
                            execute_panel_command(app, &cmd);
                        }
                        Err(msg) => {
                            app.toast(msg, ToastSeverity::Warning);
                        }
                    }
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
    if matches!(event.logical_key, Key::Named(NamedKey::Tab)) && m.shift_key() {
        // 3 tabs in GitPanel: advance twice mod 3 = step backward 1.
        app.win.git_panel.handle_key(GitPanelKey::Tab);
        app.win.git_panel.handle_key(GitPanelKey::Tab);
        app.request_redraw();
        return true;
    }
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
                if app.win.docker.visible {
                    app.win.docker.toggle();
                }
                execute_panel_command(app, &cmd);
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
        Key::Named(NamedKey::ArrowUp) => NetMonKey::Up,
        Key::Named(NamedKey::ArrowDown) => NetMonKey::Down,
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
        Key::Named(NamedKey::ArrowUp) => ProcTreeKey::Up,
        Key::Named(NamedKey::ArrowDown) => ProcTreeKey::Down,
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
    let m = app.win.modifiers;
    let ctrl = m.control_key();
    if primary_mod(app) {
        if let Some(ch) = shortcut_key_char(event) {
            if ch == "v" {
                if let Some(text) = crate::window::selection::paste_from_clipboard() {
                    let clean = crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false);
                    for c in clean.chars() {
                        app.win.regex_playground.handle_key(RegexKey::Char(c));
                    }
                    app.request_redraw();
                }
                return true;
            }
            if ctrl {
                match ch.as_str() {
                    "i" => {
                        app.win.regex_playground.handle_key(RegexKey::CtrlI);
                        app.request_redraw();
                        return true;
                    }
                    "m" => {
                        app.win.regex_playground.handle_key(RegexKey::CtrlM);
                        app.request_redraw();
                        return true;
                    }
                    "s" => {
                        app.win.regex_playground.handle_key(RegexKey::CtrlS);
                        app.request_redraw();
                        return true;
                    }
                    _ => {}
                }
            }
            return true;
        }
        return true;
    }
    if ctrl {
        match shortcut_key_char(event).as_deref() {
            Some("i") => app.win.regex_playground.handle_key(RegexKey::CtrlI),
            Some("m") => app.win.regex_playground.handle_key(RegexKey::CtrlM),
            Some("s") => app.win.regex_playground.handle_key(RegexKey::CtrlS),
            _ => return true,
        }
        app.request_redraw();
        return true;
    }
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => app.win.regex_playground.handle_key(RegexKey::Escape),
        Key::Named(NamedKey::Backspace) => app.win.regex_playground.handle_key(RegexKey::Backspace),
        Key::Named(NamedKey::Enter) => app.win.regex_playground.handle_key(RegexKey::Enter),
        Key::Named(NamedKey::Tab) => app.win.regex_playground.handle_key(RegexKey::Tab),
        Key::Named(NamedKey::Space) => app.win.regex_playground.handle_key(RegexKey::Char(' ')),
        Key::Character(s) if allow_composed_text(m, event) => {
            for c in s.chars().filter(|c| !c.is_control()) {
                app.win.regex_playground.handle_key(RegexKey::Char(c));
            }
        }
        _ => return true,
    }
    if !app.win.regex_playground.visible {
        clear_ime(app);
    }
    app.request_redraw();
    true
}

/// Resolve the base lowercase key character for modified shortcut matching
/// (`Alt+C`, `Alt+R`, `Cmd+V`, `Ctrl+Shift+P`, etc.). Prefers
/// `key_without_modifiers()` so macOS Option+C (`"ç"`) / Option+R (`"®"`)
/// resolve cleanly to `"c"` / `"r"`.
pub(crate) fn shortcut_key_char(event: &KeyEvent) -> Option<String> {
    use winit::keyboard::PhysicalKey;
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    if let Key::Character(s) = event.key_without_modifiers() {
        if let Some(c) = s.chars().next() {
            if (c as u32) >= 0x20 {
                return Some(c.to_lowercase().to_string());
            }
        }
    }
    if let Key::Character(s) = &event.logical_key {
        if let Some(c) = s.chars().next() {
            if (c as u32) >= 0x20 {
                return Some(c.to_lowercase().to_string());
            }
        }
    }
    // Fallback: decode from physical key
    if let PhysicalKey::Code(code) = event.physical_key {
        let c = match code {
            winit::keyboard::KeyCode::KeyA => "a",
            winit::keyboard::KeyCode::KeyB => "b",
            winit::keyboard::KeyCode::KeyC => "c",
            winit::keyboard::KeyCode::KeyE => "e",
            winit::keyboard::KeyCode::KeyF => "f",
            winit::keyboard::KeyCode::KeyG => "g",
            winit::keyboard::KeyCode::KeyI => "i",
            winit::keyboard::KeyCode::KeyJ => "j",
            winit::keyboard::KeyCode::KeyK => "k",
            winit::keyboard::KeyCode::KeyM => "m",
            winit::keyboard::KeyCode::KeyN => "n",
            winit::keyboard::KeyCode::KeyP => "p",
            winit::keyboard::KeyCode::KeyR => "r",
            winit::keyboard::KeyCode::KeyS => "s",
            winit::keyboard::KeyCode::KeyU => "u",
            winit::keyboard::KeyCode::KeyV => "v",
            winit::keyboard::KeyCode::KeyW => "w",
            winit::keyboard::KeyCode::KeyX => "x",
            _ => return None,
        };
        return Some(c.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_layering_priority_is_strictly_ordered() {
        assert!(OverlayLayer::BlockingModal > OverlayLayer::FullOverlay);
        assert!(OverlayLayer::FullOverlay > OverlayLayer::TransientPopover);
        assert!(OverlayLayer::TransientPopover > OverlayLayer::BrowserEditing);
        assert!(OverlayLayer::BrowserEditing > OverlayLayer::Terminal);

        // Blocking modals outrank FullOverlay, TransientPopover, and BrowserEditing.
        for id in [OverlayId::Confirm, OverlayId::ExecPreview, OverlayId::SshDialog, OverlayId::WebViewDialog] {
            assert_eq!(id.layer(), OverlayLayer::BlockingModal);
            assert!(id.layer() > OverlayId::CommandPalette.layer());
            assert!(id.layer() > OverlayId::InlineAi.layer());
            assert!(id.layer() > OverlayId::ContextMenu.layer());
            assert!(id.layer() > OverlayId::BrowserEditing.layer());
        }
        // FullOverlay outranks TransientPopover and BrowserEditing.
        assert!(OverlayId::CommandPalette.layer() > OverlayId::InlineAi.layer());
        assert!(OverlayId::Search.layer() > OverlayId::BrowserEditing.layer());
        // TransientPopover (InlineAi, ContextMenu) outranks BrowserEditing.
        assert!(OverlayId::InlineAi.layer() > OverlayId::BrowserEditing.layer());
        assert!(OverlayId::ContextMenu.layer() > OverlayId::BrowserEditing.layer());
    }

    #[test]
    fn autocomplete_cjk_uses_char_count_not_utf8_byte_len() {
        // "cd 测试" -> current_word = "测试" (2 chars, 6 UTF-8 bytes)
        let bytes = autocomplete_replacement_bytes("cd 测试", "测试目录/");
        assert_eq!(&bytes[..2], &[0x7f, 0x7f]);
        assert_eq!(&bytes[2..], "测试目录/".as_bytes());
        assert_eq!(bytes.len(), 2 + "测试目录/".len(), "must delete 2 chars, not 6 bytes");

        // ASCII prefix: "git ch" -> 2 DEL bytes + "checkout"
        let ascii = autocomplete_replacement_bytes("git ch", "checkout");
        assert_eq!(&ascii[..2], &[0x7f, 0x7f]);
        assert_eq!(&ascii[2..], b"checkout");

        // Empty line: 0 DEL bytes
        let empty = autocomplete_replacement_bytes("", "ls");
        assert_eq!(empty, b"ls");
    }

    #[test]
    fn modal_rect_hit_testing_matches_panel_bounds() {
        let theme = crate::config::Theme::rift_neon();
        let tk = crate::ui::kit::Tokens::new(&theme, 10, 20);
        // Welcome modal on 1600x1000 is centered ~600px wide:
        // x=250 (15.6% from edge, which old 10% margin missed!) is strictly outside Welcome.
        let welcome = modal_panel_rect_for(OverlayId::Welcome, 1600, 1000, &tk, 0, 0, 0, None, 0).unwrap();
        assert!(!welcome.contains(250, 500), "backdrop outside Welcome must dismiss");
        assert!(welcome.contains(800, 500), "center of Welcome must not dismiss");

        // UiGallery is 94% width (capped 1180) x 92% height on 1200x900:
        // x=80 (6.6% from edge, which old 10% margin mis-dismissed!) is INSIDE UiGallery.
        let gallery = modal_panel_rect_for(OverlayId::UiGallery, 1200, 900, &tk, 0, 0, 0, None, 0).unwrap();
        assert!(gallery.contains(80, 450), "edge inside UiGallery must NOT mis-dismiss");
        assert!(!gallery.contains(5, 450), "true margin outside UiGallery must dismiss");

        // FileManager is docked left (~30% width): left edge is inside, right side is outside.
        let fm = modal_panel_rect_for(OverlayId::FileManager, 1200, 800, &tk, 0, 0, 0, None, 0).unwrap();
        assert!(fm.contains(50, 400));
        assert!(!fm.contains(800, 400));

        // History is a bottom sheet: top of screen is outside, bottom area is inside.
        let hist = modal_panel_rect_for(OverlayId::History, 1200, 800, &tk, 0, 0, 0, None, 0).unwrap();
        assert!(!hist.contains(600, 50));
        assert!(hist.contains(600, 750));
    }

    #[test]
    fn ime_target_lost_detects_closing_or_unfocusing_any_ui_ime_target() {
        assert!(!ime_target_lost((false, false, false, false), (true, false, false, false)));
        assert!(!ime_target_lost((true, false, false, false), (true, false, false, false)));
        assert!(ime_target_lost((true, false, false, false), (false, false, false, false)));
        assert!(ime_target_lost((false, true, false, false), (false, false, false, false)));
        assert!(ime_target_lost((false, false, true, false), (false, false, false, false)));
        assert!(ime_target_lost((false, false, false, true), (false, false, false, false)));
    }

    #[test]
    fn sanitize_panel_insert_flattens_newlines_when_not_bracketed() {
        assert_eq!(
            sanitize_panel_insert("echo one\necho two\r\necho three", false),
            "echo one echo two echo three"
        );
        assert!(!sanitize_panel_insert("rm -rf /\nwhoami\r", false).contains(['\r', '\n']));
        assert_eq!(
            sanitize_panel_insert("echo one\necho two", true),
            "echo one\necho two"
        );
    }

    #[test]
    fn autocomplete_uses_osc133_typed_input_and_preserves_trailing_space() {
        // 1. With OSC 133 shell integration: prompt text is excluded, trailing space kept.
        let mut p = crate::window::Pane::scripted(0, 60, 4);
        p.feed(b"\x1b]133;A\x07user@host ~/rift % \x1b]133;B\x07cd ");
        let line = autocomplete_line_before_cursor(&p.terminal);
        assert_eq!(line, "cd ");
        assert_eq!(autocomplete_replacement_bytes(&line, "src/"), b"src/");

        p.feed(b"sr");
        let line2 = autocomplete_line_before_cursor(&p.terminal);
        assert_eq!(line2, "cd sr");
        assert_eq!(autocomplete_replacement_bytes(&line2, "src/"), b"\x7f\x7fsrc/");

        // 2. Without OSC 133: prompt prefix is stripped on fallback instead of deleted.
        let mut plain = crate::window::Pane::scripted(1, 60, 4);
        plain.feed(b"user@host:~/rift$ gi");
        assert_eq!(autocomplete_line_before_cursor(&plain.terminal), "gi");
        let mut plain_sp = crate::window::Pane::scripted(2, 60, 4);
        plain_sp.feed(b"user@host:~/rift$ cd ");
        assert_eq!(autocomplete_line_before_cursor(&plain_sp.terminal), "cd ");
    }

    #[test]
    fn autocomplete_strips_control_chars_and_quotes_unsafe_paths() {
        assert_eq!(autocomplete_replacement_bytes("ls ", "ok\n\x03.txt"), b"ok.txt");
        assert_eq!(format_autocomplete_completion("src/main.rs", true), "src/main.rs");
        assert_eq!(format_autocomplete_completion("测试目录/", true), "测试目录/");
        assert_eq!(format_autocomplete_completion("~/projects/", true), "~/projects/");
        assert_eq!(format_autocomplete_completion("my folder/", true), "'my folder/'");
        assert_eq!(format_autocomplete_completion("~/My Docs/a'b.txt", true), "~/'My Docs/a'\\''b.txt'");
        assert_eq!(format_autocomplete_completion("-rf", true), "'-rf'");
        assert_eq!(format_autocomplete_completion("a;id\n", true), "'a;id'");
    }

    #[test]
    fn file_manager_open_command_rejects_control_chars_and_uses_cat_double_dash() {
        assert!(file_manager_open_command("").is_err());
        assert!(file_manager_open_command("/tmp/bad\nrm -rf /").is_err());
        assert!(file_manager_open_command("/tmp/bad\rfile").is_err());
        assert!(file_manager_open_command("/tmp/bad\x03file").is_err());
        assert!(file_manager_open_command("/tmp/bad\x1bfile").is_err());

        assert_eq!(
            file_manager_open_command("/tmp/notes.txt").unwrap(),
            "cat -- /tmp/notes.txt"
        );
        assert_eq!(
            file_manager_open_command("/tmp/my notes (1).txt").unwrap(),
            "cat -- '/tmp/my notes (1).txt'"
        );
        assert_eq!(
            file_manager_open_command("-n").unwrap(),
            "cat -- '-n'"
        );
    }
}
