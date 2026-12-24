mod ime;
pub mod keymap;
pub(crate) mod lifecycle;
pub mod mouse;
pub(crate) mod overlays;
pub mod panes;
pub mod shortcuts;
pub(crate) mod tabs;
pub mod window_ops;
pub mod windows;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, Window, WindowId};

use crate::ai::chat::ChatUi;
use crate::ai::observer::Observer;
use crate::ai::{Advisor, Autocomplete, LlmManager};
use crate::config::Config;
use crate::input::{Mods, MouseAction, MouseBtn, MouseTracker};
use crate::network::{SshConnectRequest, SshDialog, SshPty, WebViewDialog, WebViewPane};
use crate::renderer::Renderer;
use crate::terminal::MouseMode;
use crate::tools::audit::AuditLog;
use crate::tools::blocks::BlockManager;
use crate::tools::cicd::CicdPanel;
use crate::tools::command_palette::CommandPalette;
use crate::tools::compare::CompareView;
use crate::tools::docker_panel::DockerPanel;
use crate::tools::error_detect::{ErrorDetector, ErrorNotification};
use crate::tools::exec_preview::ExecPreview;
use crate::tools::file_manager::FileManager;
use crate::tools::git_panel::GitPanel;
use crate::tools::heatmap::Heatmap;
use crate::tools::history::HistorySearch;
use crate::tools::hud::Hud;
use crate::tools::network_monitor::NetworkMonitor;
use crate::tools::notify::Notifier;
use crate::tools::port_dashboard::PortDashboard;
use crate::tools::process_tree::ProcessTree;
use crate::tools::recording::Recorder;
use crate::tools::regex_playground::RegexPlayground;
use crate::tools::search::SearchOverlay;
use crate::tools::secret_mask::SecretMasker;
use crate::tools::system_info::SystemInfo;
use crate::tools::teaching::TeachingMode;
use crate::tools::timewarp::{TimeWarp, TimeWarpBrowser};
use crate::ui::context_menu::TabContextMenu;
use crate::ui::toast::ToastSeverity;
use crate::ui::{AppMenuBar, Preferences, Welcome};
use crate::window::selection::{self, Selection};
use crate::window::WindowManager;
use windows::{WinId, WindowRegistry};

/// Everything that belongs to ONE window: the OS window and its surfaces,
/// the renderer, the tabs/panes ([`WindowManager`]), input state (pointer,
/// modifiers, IME, selection), and every overlay / dock / tool panel with its
/// visibility and layout.
pub struct WindowState {
    /// Stable id (see `windows::WinId`); also the namespace of this window's pane ids.
    pub id: WinId,
    pub wm: WindowManager,
    pub renderer: Renderer,
    /// Configured base font size (persisted to config.toml; never mutated by temporary zoom).
    pub base_font_size: f32,
    /// Active (possibly zoomed) logical font size for this window.
    pub active_font_size: f32,
    /// Current display DPI scale factor (updated on attach & `ScaleFactorChanged`).
    pub scale_factor: f64,
    /// Whether Bar/Underline cursor blinks (~2Hz).
    pub cursor_blink: bool,
    pub modifiers: ModifiersState,
    /// Active recording target `(pane_uid, output_path)` when a pane's `Recorder` is running.
    pub recording_pane: Option<(usize, PathBuf)>,
    pub prefs: Preferences,
    pub welcome: Welcome,
    pub ssh_dialog: SshDialog,
    pub autocomplete: Autocomplete,
    pub webview_dialog: WebViewDialog,
    /// The embedded browser is a child view of THIS window's OS window.
    pub webview: Option<WebViewPane>,
    pub webview_tab: Option<usize>,
    pub webview_pane: Option<usize>,
    pub webview_maximized: bool,
    /// Docked AI chat sidebar (see `ai::chat`).
    pub chat: ChatUi,
    pub advisor: Advisor,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub ssh_connecting: Option<SshConnecting>,
    /// Confirmation modal queue: cloud-AI consent, multi-line paste, SSH host
    /// keys, closing a window/tab/pane or quitting with running processes.
    pub confirm: crate::ui::confirm::ConfirmModal,
    pub timewarp: TimeWarp,
    pub timewarp_browser: TimeWarpBrowser,
    /// Help > Tutorials: the demo list and player (replaces the terminal view while playing).
    pub tutorial: crate::tools::tutorial::TutorialUi,
    pub hud: Hud,
    pub hud_visible: bool,
    pub broadcast: bool,
    pub compare_view: CompareView,
    pub search: SearchOverlay,
    pub command_palette: CommandPalette,
    pub selection: Selection,
    /// Scrollbar, context menu, tab-bar and click state (see `app::mouse`).
    pub mui: mouse::MouseUi,
    /// Right-click context menu on the tab bar.
    pub tab_menu: TabContextMenu,
    /// Stateful terminal mouse protocol tracker (1000/1002/1003, SGR & X10).
    pub mouse_tracker: MouseTracker,
    pub mouse_pressed: bool,
    pub window_focused: bool,
    /// True while the OS reports the window is completely hidden/minimized.
    pub occluded: bool,
    pub hover_pane: Option<usize>,
    /// (pane, view row, col) under the pointer when it sits on an OSC 8 link.
    pub link_hover: Option<(usize, usize, usize)>,
    /// True when the pointer sits on ANY clickable URL (OSC 8 or plain-text http/https).
    pub url_hover: bool,
    pub dragging_border: Option<usize>,
    /// Divider currently under the mouse (pre-order index), for highlight.
    pub hover_border: Option<usize>,
    /// Time + divider of the last divider click (double-click => equalize).
    pub last_border_click: Option<(std::time::Instant, usize)>,
    pub browser: crate::network::browser::BrowserUi,
    /// IME composition (preedit) text currently being edited; empty when idle.
    pub ime_preedit: String,
    /// Byte range `(start, end)` of the active IME clause / caret inside `ime_preedit`.
    pub ime_preedit_cursor: Option<(usize, usize)>,
    /// Last IME cursor area sent to the OS (x, y, w, h in physical px).
    pub ime_area: Option<(i32, i32, u32, u32)>,
    /// Files currently being dragged over the window (OS drag-and-drop).
    pub hovered_files: Vec<PathBuf>,

    pub blocks: BlockManager,
    /// Warp-style block chrome state (hover, selection, topmost ToastManager).
    pub blocks_ui: crate::blocks_ui::BlocksUi,
    /// Ambient AI: Cmd+K popover, proactive fixes, `#` natural language.
    pub inline_ai: crate::ai::inline::InlineAi,
    pub error_detector: ErrorDetector,
    pub error_notif: ErrorNotification,
    pub exec_preview: ExecPreview,
    /// Deferred command to write+submit when `exec_preview` was triggered by a
    /// panel (`History` / `Palette` / `Docker`) rather than Enter at the prompt.
    pub exec_preview_pending: Option<String>,
    pub file_manager: FileManager,
    pub git_panel: GitPanel,
    pub cicd: CicdPanel,
    pub teaching: TeachingMode,
    pub heatmap: Heatmap,
    pub docker: DockerPanel,
    pub network_monitor: NetworkMonitor,
    pub process_tree: ProcessTree,
    pub system_info: SystemInfo,
    pub port_dashboard: PortDashboard,
    pub regex_playground: RegexPlayground,
    pub history: HistorySearch,
    pub observer_summary: Option<String>,
    pub observer_scroll: usize,
    /// Mission Control dock of this window (selection, composer, policy log).
    pub agents_ui: crate::agents::ui::AgentsUi,

    pub needs_render: bool,
    /// Redraw pacing (PTY-burst coalescing, shader/spinner animation, cursor blink).
    pub sched: lifecycle::Sched,
    /// Reusable CPU UI-layer buffer on the GPU path (avoids softbuffer allocation).
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub ui_buf: Vec<u32>,
    /// True if the previous GPU frame painted dynamic overlays/blocks/chrome
    /// (ensures one clean repaint when transitioning back to terminal-only mode).
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub ui_had_extras: bool,
    /// Deduplication cache for `Window::set_title`.
    pub last_title: String,
    /// Deduplication cache for `Window::set_cursor`.
    pub last_cursor: Option<CursorIcon>,

    // Drop order matters for the presentation objects: GPU pipeline and
    // softbuffer surface go before the context and the window.
    #[cfg(feature = "gpu")]
    pub gpu_pipeline: Option<crate::renderer::gpu::GpuPipeline>,
    pub surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    pub context: Option<softbuffer::Context<Arc<Window>>>,
    pub window: Option<Arc<Window>>,
}

impl WindowState {
    /// Fresh state for a window: no overlays open, no OS window yet.
    pub fn new(id: WinId, config: &Config, mut renderer: Renderer, wm: WindowManager, first: bool) -> Self {
        renderer.set_window_focused(false);
        Self {
            id,
            wm,
            renderer,
            base_font_size: config.font_size,
            active_font_size: config.font_size,
            scale_factor: 1.0,
            cursor_blink: true,
            modifiers: ModifiersState::empty(),
            recording_pane: None,
            prefs: Preferences::new(config),
            welcome: if first && !crate::tools::tutorial::startup_pending() { Welcome::new_auto() } else { Welcome::hidden() },
            ssh_dialog: SshDialog::new(),
            autocomplete: Autocomplete::new(),
            webview_dialog: WebViewDialog::new(),
            webview: None,
            webview_tab: None,
            webview_pane: None,
            webview_maximized: false,
            chat: ChatUi::new(),
            advisor: Advisor::new(),
            cursor_x: 0,
            cursor_y: 0,
            ssh_connecting: None,
            confirm: crate::ui::confirm::ConfirmModal::new(),
            timewarp: TimeWarp::new(500),
            timewarp_browser: TimeWarpBrowser::new(),
            tutorial: if first { crate::tools::tutorial::TutorialUi::for_first_window() } else { crate::tools::tutorial::TutorialUi::new() },
            hud: Hud::new(),
            hud_visible: false,
            broadcast: false,
            compare_view: CompareView::new(),
            search: SearchOverlay::new(),
            command_palette: CommandPalette::new(),
            selection: Selection::new(),
            mui: mouse::MouseUi::default(),
            tab_menu: TabContextMenu::default(),
            mouse_tracker: MouseTracker::new(),
            mouse_pressed: false,
            window_focused: false,
            occluded: false,
            hover_pane: None,
            link_hover: None,
            url_hover: false,
            dragging_border: None,
            hover_border: None,
            last_border_click: None,
            browser: crate::network::browser::BrowserUi::new(),
            ime_preedit: String::new(),
            ime_preedit_cursor: None,
            ime_area: None,
            hovered_files: Vec::new(),
            blocks: BlockManager::new(),
            blocks_ui: crate::blocks_ui::BlocksUi::new(),
            inline_ai: crate::ai::inline::InlineAi::new(),
            error_detector: ErrorDetector::new(),
            error_notif: ErrorNotification::new(),
            exec_preview: ExecPreview::hidden(),
            exec_preview_pending: None,
            file_manager: FileManager::new(),
            git_panel: GitPanel::new(),
            cicd: CicdPanel::new(),
            teaching: TeachingMode::new(),
            heatmap: Heatmap::new(),
            docker: DockerPanel::new(),
            network_monitor: NetworkMonitor::new(),
            process_tree: ProcessTree::new(),
            system_info: SystemInfo::new(),
            port_dashboard: PortDashboard::new(),
            regex_playground: RegexPlayground::new(),
            history: HistorySearch::new(),
            observer_summary: None,
            observer_scroll: 0,
            agents_ui: Default::default(),
            needs_render: true,
            sched: Default::default(),
            ui_buf: Vec::new(),
            ui_had_extras: true,
            last_title: String::new(),
            last_cursor: None,
            #[cfg(feature = "gpu")]
            gpu_pipeline: None,
            surface: None,
            context: None,
            window: None,
        }
    }
}

/// The application: process-global state plus the set of windows.
pub struct App {
    // ── process-global ──
    pub config: Config,
    /// Rift's own keybindings (defaults + `[keybindings]`).
    pub keymap: keymap::Keymap,
    pub llm: LlmManager,
    pub menubar: AppMenuBar,
    /// The cloud-AI consent prompt has been considered this run.
    pub consent_checked: bool,
    /// OSC 52 "blocked" toasts already shown this run: (read, oversized write, write).
    pub osc52_warned: (bool, bool, bool),
    pub secret_mask: SecretMasker,
    pub audit: AuditLog,
    pub notifier: Notifier,
    pub observer: Observer,
    /// Built-in MCP server (socket, approval queue, activity overlay).
    pub mcp: crate::mcp::host::UiState,
    /// Change Review: per-pane checkpoints/turns, overlay, chips (see `crate::review`).
    pub review: crate::review::Review,
    /// Agent Mission Control: supervised AI coding agents (see `crate::agents`).
    pub agents: crate::agents::AgentRegistry,
    pub agents_rt: crate::agents::runtime::Runtime,
    /// Workflows: best-of-N, write & review, fix tests, task queues (see `crate::workflow`).
    pub workflows: crate::workflow::Workflows,
    pub startup_time: std::time::Instant,
    /// Set by any key press / click to cut the startup splash short.
    pub startup_skipped: bool,

    // ── windows ──
    /// The active window (see the type docs).
    pub win: WindowState,
    /// Every other window.
    pub parked: HashMap<WinId, WindowState>,
    /// Stable ids, OS handles and focus order of all windows.
    pub windows: WindowRegistry<WindowId>,
    /// Windows of the restored session that still have to be opened once the
    /// event loop is running (the first window is built in `App::new`).
    pub pending_windows: Vec<crate::tools::session::WindowSession>,
    /// Windows asked to close (stable id, save the session if it was the last):
    /// executed by `window_ops::flush_closes` once the current handler is done.
    pub close_queue: Vec<(WinId, bool)>,
    /// Index (creation order) of the window to focus once the session is restored.
    pub restore_focus: Option<usize>,
    /// Saved position / size of the first window (applied in `on_resumed`).
    pub first_geometry: Option<crate::tools::session::Geometry>,
}

pub struct SshConnecting {
    pub rx: std::sync::mpsc::Receiver<Result<SshPty, String>>,
    pub req: SshConnectRequest,
    /// Unknown-host-key questions from the connection thread.
    pub prompts: std::sync::mpsc::Receiver<crate::network::ssh::session::HostKeyPrompt>,
}

/// Load the saved multi-window session if session restore is enabled (or after an upgrade).
pub fn load_startup_session(config: &Config) -> Option<crate::tools::session::SessionFile> {
    let after_upgrade = crate::update::ui::take_restore_marker();
    if config.restore_session || after_upgrade {
        crate::tools::session::load_session_file()
    } else {
        None
    }
}

impl App {
    /// No wgpu pipeline is driving the window (CPU renderer / softbuffer present).
    pub fn gpu_pipeline_absent(&self) -> bool {
        #[cfg(feature = "gpu")]
        {
            self.win.gpu_pipeline.is_none()
        }
        #[cfg(not(feature = "gpu"))]
        {
            true
        }
    }

    pub fn new_with_session(
        config: Config,
        renderer: Renderer,
        mut wm: WindowManager,
        file: Option<crate::tools::session::SessionFile>,
        tab0_spawned_in_cwd: bool,
    ) -> Self {
        let keymap = keymap::Keymap::build(&config.input.keybindings);
        let menubar = AppMenuBar::with_keymap(&keymap);
        menubar.set_ai_checks(config.ai_auto_fix, config.ai_nl_hash);
        let llm = LlmManager::new(config.llm.clone());

        let restore_focus = file.as_ref().map(|f| f.focused).filter(|f| *f > 0);
        let mut saved = file.map(|f| f.windows).unwrap_or_default();
        let mut pending_windows = Vec::new();
        let mut restored_queues = Vec::new();
        let mut first_geometry = None;
        if !saved.is_empty() {
            let first = saved.remove(0);
            restored_queues =
                crate::tools::session::restore_window_ex(&mut wm, &first, tab0_spawned_in_cwd);
            first_geometry = first.geometry;
            pending_windows = saved;
        }
        // Sync initial theme colors onto all created/restored panes once up front.
        wm.sync_theme_colors(&config.theme);

        let notify_after_secs = config.notify_after_secs;
        let config_mcp = config.mcp.clone();
        let mut agents_registry = crate::agents::AgentRegistry::new();
        agents_registry.configure(&config.agents);

        let mut windows = WindowRegistry::default();
        let first_id = windows.reserve();
        debug_assert_eq!(first_id, 0);
        let win = WindowState::new(first_id, &config, renderer, wm, true);
        Self {
            config,
            keymap,
            llm,
            menubar,
            consent_checked: false,
            osc52_warned: (false, false, false),
            secret_mask: SecretMasker::new(),
            audit: AuditLog::new(),
            notifier: Notifier::new(notify_after_secs),
            observer: Observer::new(),
            mcp: crate::mcp::host::start(&config_mcp),
            review: Default::default(),
            agents: agents_registry,
            agents_rt: Default::default(),
            workflows: {
                let mut w = crate::workflow::Workflows::new();
                w.queues.extend(restored_queues);
                w
            },
            startup_time: std::time::Instant::now(),
            startup_skipped: false,
            win,
            parked: HashMap::new(),
            windows,
            pending_windows,
            close_queue: Vec::new(),
            first_geometry,
            restore_focus,
        }
    }

    /// Process queued PTY output across all panes of the active window, logging
    /// output chunks to `AuditLog` when enabled and keeping `Selection` synced
    /// against scrollback eviction / reflow / alt-screen transitions.
    pub fn process_all_output(&mut self) -> bool {
        let changed = if self.audit.enabled {
            let audit = &mut self.audit;
            self.win.wm.process_all_output_with_sink(|pane_id, chunk| {
                audit.log_pane_output(pane_id, chunk);
            })
        } else {
            self.win.wm.process_all_output()
        };
        if changed {
            mouse::sync_selection(self);
        }
        changed
    }

    /// Show a severity-coded toast in the topmost toast layer.
    pub fn toast(&mut self, msg: impl Into<String>, severity: ToastSeverity) {
        self.win.blocks_ui.show_toast_severity(msg, severity);
    }

    /// Set OS cursor icon only when it actually changed (avoids per-move IPC).
    pub fn set_cursor(&mut self, icon: CursorIcon) {
        if self.win.last_cursor == Some(icon) {
            return;
        }
        self.win.last_cursor = Some(icon);
        if let Some(w) = &self.win.window {
            w.set_cursor(icon);
        }
    }

    /// Set OS window title only when it actually changed (avoids per-output IPC).
    pub fn set_window_title(&mut self, title: String) {
        if self.win.last_title == title {
            return;
        }
        if let Some(w) = &self.win.window {
            w.set_title(&title);
        }
        self.win.last_title = title;
    }

    /// Tab bar height in physical pixels (scaled cleanly with DPI).
    pub fn tab_bar_height(&self) -> usize {
        self.win.renderer.cell_height() + (16.0 * self.win.scale_factor).round() as usize
    }

    /// Split-divider hit-test tolerance in physical pixels (scaled with DPI).
    pub fn divider_hit_tolerance(&self) -> usize {
        (6.0 * self.win.scale_factor).round().max(4.0) as usize
    }

    /// Cancel every in-progress pointer drag across terminal, chrome, and docks
    /// (called on focus loss and modal open so drags never stick).
    pub fn clear_all_drags(&mut self) {
        let mut dirty = false;
        if self.win.dragging_border.take().is_some() {
            dirty = true;
        }
        if self.win.mui.scrollbar.drag.take().is_some() {
            dirty = true;
        }
        if self.win.mui.tabs.drag.take().is_some() {
            dirty = true;
        }
        if self.win.selection.dragging {
            self.win.selection.dragging = false;
            dirty = true;
        }
        self.win.mui.clear_drag_start();
        if self.win.chat.divider_drag {
            self.win.chat.divider_drag = false;
            dirty = true;
        }
        if self.win.browser.divider_drag || self.win.browser.field_drag {
            self.win.browser.divider_drag = false;
            self.win.browser.field_drag = false;
            dirty = true;
        }
        if self.win.agents_ui.resizing {
            self.win.agents_ui.resizing = false;
            dirty = true;
        }
        self.win.mouse_pressed = false;
        if dirty {
            self.request_redraw();
        }
    }

    /// True if any pane in this window currently has an active asciinema `Recorder`.
    pub fn is_recording(&self) -> bool {
        if let Some((uid, _)) = &self.win.recording_pane {
            if self.win.wm.locate_pane(*uid).is_some() {
                return true;
            }
        }
        self.win
            .wm
            .tabs
            .iter()
            .any(|t| t.panes().into_iter().any(|p| p.recorder.is_some()))
    }

    pub fn update_title(&mut self) {
        let rec = if self.is_recording() { " [REC]" } else { "" };
        let bcast = if self.win.broadcast { " [BROADCAST]" } else { "" };
        let mask = if self.secret_mask.enabled { " [MASK]" } else { "" };
        let tab_count = self.win.wm.tab_count();
        let tab_idx = self.win.wm.active_tab + 1;
        let pane_title = self.win.wm.active_tab().display_title();
        let title = if tab_count > 1 {
            format!("rift{rec}{bcast}{mask} [{tab_idx}/{tab_count}] {pane_title}")
        } else {
            format!("rift{rec}{bcast}{mask} \u{2014} {pane_title}")
        };
        self.set_window_title(title);
    }

    pub fn toggle_recording(&mut self) {
        // Stop any active pane recorder first (captures both PTY output + input).
        let mut stopped = false;
        let saved_path = self.win.recording_pane.take().map(|(_, p)| p);
        for tab in &mut self.win.wm.tabs {
            for pane in tab.panes_mut() {
                if let Some(rec) = pane.recorder.take() {
                    rec.finish();
                    stopped = true;
                }
            }
        }
        if stopped {
            if let Some(path) = saved_path {
                log::info!("Recording stopped: {}", path.display());
                self.toast(format!("Recording saved: {}", path.display()), ToastSeverity::Info);
            } else {
                log::info!("Recording stopped");
                self.toast("Recording stopped", ToastSeverity::Info);
            }
            self.update_title();
            return;
        }

        let pane_id = self.win.wm.active_pane().id;
        let cols = self.win.wm.active_pane().terminal.cols;
        let rows = self.win.wm.active_pane().terminal.rows;
        let now = chrono_timestamp();
        let base_dir = crate::config::rift_dir().unwrap_or_else(|| PathBuf::from("."));
        let path = base_dir.join("recordings").join(format!("rift-{now}.cast"));
        match Recorder::start(&path, cols, rows) {
            Ok(rec) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                log::info!("Recording started (pane {pane_id}): {}", path.display());
                self.win.wm.active_pane_mut().recorder = Some(rec);
                self.win.recording_pane = Some((pane_id, path));
                self.toast("Recording started", ToastSeverity::Success);
            }
            Err(e) => {
                log::error!("Failed to start recording: {e}");
                self.toast(format!("Recording failed: {e}"), ToastSeverity::Danger);
            }
        }
        self.update_title();
    }

    /// Redraw the ACTIVE window.
    pub fn request_redraw(&mut self) {
        self.win.needs_render = true;
        if !self.win.occluded
            && self.win.sched.unavailable_deadline(std::time::Instant::now()).is_none()
        {
            if let Some(w) = &self.win.window {
                w.request_redraw();
            }
        }
    }

    /// Rect occupied by the active tab's panes: THE single source of truth
    /// for terminal geometry.
    pub fn content_area(&self) -> crate::window::PaneRect {
        let (w, h) = self.win.window.as_ref().map_or((800, 600), |w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        });
        self.content_area_for(w, h)
    }

    pub fn content_area_for(&self, w: usize, h: usize) -> crate::window::PaneRect {
        let (cw, ch) = (self.win.renderer.cell_width(), self.win.renderer.cell_height());
        self.padding().apply(self.chrome_area_for(w, h), cw, ch)
    }

    /// Window content padding in physical pixels (config, display scale).
    pub fn padding(&self) -> crate::window::Padding {
        let c = &self.config;
        crate::window::Padding::from_logical(
            c.window_padding_x,
            c.window_padding_y,
            c.window_padding_balance,
            self.win.scale_factor,
        )
    }

    /// Chrome-clipped terminal region (excludes tab bar, HUD, Agents/Browser/Chat
    /// docks, while keeping window padding around panes).
    pub fn chrome_area(&self) -> crate::window::PaneRect {
        let (w, h) = self.win.window.as_ref().map_or((800, 600), |w| {
            let s = w.inner_size();
            (s.width as usize, s.height as usize)
        });
        self.chrome_area_for(w, h)
    }

    pub fn chrome_area_for(&self, w: usize, h: usize) -> crate::window::PaneRect {
        let tbh = self.tab_bar_height();
        let ch = self.win.renderer.cell_height();
        let hud_h = if self.win.hud_visible { ch * 3 + 20 } else { 0 };
        let dock = crate::agents::runtime::dock_w(self, w);
        let avail = w - self.win.chat.dock_w(w).min(w);
        let width = match self.browser_visible().then(|| self.browser_geometry_for(w, h)) {
            Some(l) => l.terminal_w.min(avail),
            None => avail,
        }
        .saturating_sub(dock);
        crate::window::PaneRect { x: dock, y: tbh, width, height: h.saturating_sub(tbh + hud_h) }
    }

    /// True if window pixel `(x, y)` lies inside the terminal region (below tab
    /// bar, above HUD, and outside Agents/Browser/Chat docks).
    fn in_terminal_chrome(&self, x: usize, y: usize) -> bool {
        let c = self.chrome_area();
        x >= c.x && x < c.x + c.width && y >= c.y && y < c.y + c.height
    }

    /// Hover inspection for the cell under the pointer using precomputed `layouts`:
    /// returns `(osc8_link_hover, any_clickable_url)` (fold- and scroll-aware).
    fn hover_url_with_layouts(
        &self,
        layouts: &[(usize, crate::window::PaneRect, bool)],
    ) -> (Option<(usize, usize, usize)>, bool) {
        let Some(pane) = self.win.hover_pane else {
            return (None, false);
        };
        let Some((_, rect, _)) = layouts.iter().find(|(i, _, _)| *i == pane) else {
            return (None, false);
        };
        let (cw, ch) = (self.win.renderer.cell_width().max(1), self.win.renderer.cell_height().max(1));
        if self.win.cursor_x < rect.x
            || self.win.cursor_y < rect.y
            || self.win.cursor_x >= rect.x + rect.width
            || self.win.cursor_y >= rect.y + rect.height
        {
            return (None, false);
        }
        let (col, row) = ((self.win.cursor_x - rect.x) / cw, (self.win.cursor_y - rect.y) / ch);
        let Some(p) = self.win.wm.active_tab().pane(pane) else {
            return (None, false);
        };
        let t = &p.terminal;
        let osc8 = {
            let folded = crate::blocks_ui::view::folded_view(t);
            let rows = match &folded {
                Some(fv) => fv.cell_rows(t),
                None => t.visible_rows(),
            };
            rows.get(row)
                .and_then(|cells| {
                    let mut cell = cells.get(col)?;
                    if cell.c == '\0' && col > 0 {
                        cell = &cells[col - 1];
                    }
                    t.hyperlink_uri(cell.link()).map(|_| (pane, row, col))
                })
        };
        if osc8.is_some() {
            return (osc8, true);
        }
        let plain = mouse::url_at_terminal_cell(t, row, col).is_some();
        (None, plain)
    }

    /// Pane under window pixel `(x, y)` using a precomputed `area`.
    /// Returns `None` outside the terminal region (tab bar, HUD, or any dock).
    fn pane_at_in_area(&self, area: crate::window::PaneRect, x: usize, y: usize) -> Option<usize> {
        if !self.in_terminal_chrome(x, y) {
            return None;
        }
        let (cx, cy) = area.clamp_point(x, y);
        self.win.wm.active_tab().pane_at(area, cx, cy)
    }

    /// Pane under window pixel `(x, y)`; a point in the window padding maps
    /// to the nearest pane. `None` outside the terminal region (tab bar, HUD, docks).
    pub fn pane_at_point(&self, x: usize, y: usize) -> Option<usize> {
        if !self.in_terminal_chrome(x, y) {
            return None;
        }
        let area = self.content_area();
        self.pane_at_in_area(area, x, y)
    }

    /// Map a window pixel to (row, col) inside the active pane.
    pub fn pixel_to_cell(&self, px: usize, py: usize) -> (usize, usize) {
        let cw = self.win.renderer.cell_width().max(1);
        let ch = self.win.renderer.cell_height().max(1);
        let area = self.content_area();
        let rect = self
            .win
            .wm
            .pane_layouts(area)
            .into_iter()
            .find(|(_, _, active)| *active)
            .map(|(_, r, _)| r)
            .unwrap_or(area);
        rect.cell_at(px, py, cw, ch)
    }

    /// Centralized cursor icon resolution (deduplicated via `set_cursor`).
    fn update_cursor_icon(&mut self, area: crate::window::PaneRect, block_interactive: bool) {
        if self.win.dragging_border.is_some() {
            return;
        }
        if self.win.cursor_y < self.tab_bar_height()
            || self.win.mui.menu.visible
            || self.win.tab_menu.visible
            || self.win.mui.scrollbar.hover.is_some()
            || !self.in_terminal_chrome(self.win.cursor_x, self.win.cursor_y)
        {
            self.set_cursor(CursorIcon::Default);
            return;
        }
        let tol = self.divider_hit_tolerance();
        let border = self.win.wm.active_tab().border_at(area, self.win.cursor_x, self.win.cursor_y, tol);
        let mouse_mode_hovered = self
            .win
            .hover_pane
            .and_then(|idx| self.win.wm.active_tab().pane(idx))
            .is_some_and(|p| p.terminal.mouse_mode != MouseMode::None);
        let icon = cursor_icon_for_terminal(
            border.map(|(_, dir)| dir),
            block_interactive,
            self.win.modifiers.super_key(),
            self.win.modifiers.shift_key(),
            self.win.link_hover.is_some() || self.win.url_hover,
            mouse_mode_hovered,
        );
        self.set_cursor(icon);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        lifecycle::on_resumed(self, event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.handle_window_event(event_loop, id, event);
        window_ops::flush_closes(self, event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        lifecycle::about_to_wait(self, event_loop);
    }
}

impl App {
    fn handle_window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(win_id) = self.windows.id_of(&id) else { return };
        self.activate(win_id);
        let ime_before = matches!(event, WindowEvent::MouseInput { .. })
            .then(|| overlays::ime_ui_targets(self));
        self.dispatch_window_event(event_loop, win_id, event);
        if let Some(before) = ime_before {
            overlays::clear_ime_if_target_lost(self, before);
        }
    }

    fn dispatch_window_event(&mut self, event_loop: &ActiveEventLoop, win_id: WinId, event: WindowEvent) {
        // Any key press or click skips the startup splash (the event still goes through).
        if lifecycle::startup_active(self) {
            let pressed = match &event {
                WindowEvent::KeyboardInput { event: k, .. } => k.state.is_pressed(),
                WindowEvent::MouseInput { state, .. } => state.is_pressed(),
                _ => false,
            };
            if pressed {
                self.startup_skipped = true;
                self.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                if overlays::active_strict_blocking(self).is_some() {
                    self.request_redraw();
                } else {
                    window_ops::request_close_active(self, event_loop);
                }
            }
            WindowEvent::Occluded(occluded) => {
                let was_occluded = self.win.occluded;
                self.win.occluded = occluded;
                if was_occluded && !occluded {
                    self.win.sched.clear_unavailable_backoff();
                    self.win.renderer.mark_ui_dirty();
                    self.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => lifecycle::redraw(self),
            WindowEvent::Resized(size) => {
                self.win.sched.clear_unavailable_backoff();
                lifecycle::handle_resize(self, size.width, size.height);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, mut inner_size_writer } => {
                if (self.win.scale_factor - scale_factor).abs() > 1e-4 {
                    let old_scale = self.win.scale_factor;
                    log::info!("Display scale_factor changed: {old_scale} -> {scale_factor}");
                    self.win.scale_factor = scale_factor;
                    self.win.renderer.set_scale_factor(scale_factor as f32);
                    self.win.renderer.tab_bar_pad = (16.0 * scale_factor).round() as usize;
                    let physical = self.win.active_font_size * scale_factor as f32;
                    let font_path = crate::config::resolve_font_path(&self.config);
                    self.win.renderer.reinit_font_if_needed(&font_path, physical);
                    self.win.renderer.invalidate_all();
                    // Compute the scaled physical inner size instead of resizing the PTY
                    // against the stale pre-DPI inner_size (avoids premature half-size SIGWINCH).
                    if let Some(win) = &self.win.window {
                        let cur = win.inner_size();
                        let ratio = scale_factor / old_scale.max(0.1);
                        let new_w = ((cur.width as f64) * ratio).round().max(1.0) as u32;
                        let new_h = ((cur.height as f64) * ratio).round().max(1.0) as u32;
                        let _ = inner_size_writer.request_inner_size(winit::dpi::PhysicalSize::new(new_w, new_h));
                        lifecycle::handle_resize(self, new_w, new_h);
                    }
                    self.win.sched.clear_unavailable_backoff();
                    self.request_redraw();
                }
            }
            WindowEvent::HoveredFile(path) => {
                if !self.win.hovered_files.contains(&path) {
                    self.win.hovered_files.push(path);
                }
                self.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                if !self.win.hovered_files.is_empty() {
                    self.win.hovered_files.clear();
                    self.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.win.hovered_files.clear();
                if overlays::any_modal_open(self) {
                    self.request_redraw();
                    return;
                }
                if let Some(idx) = self.pane_at_point(self.win.cursor_x, self.win.cursor_y) {
                    if idx != self.win.wm.active_tab().active {
                        panes::focus_pane_idx(self, idx);
                    }
                }
                let raw = path.to_string_lossy();
                let quoted = format!("{} ", crate::tools::command_palette::shell_quote_path(&raw));
                mouse::paste_text(self, &quoted);
            }
            WindowEvent::ModifiersChanged(mods) => {
                crate::input::note_modifiers(&mods);
                let was_super = self.win.modifiers.super_key();
                let was_shift = self.win.modifiers.shift_key();
                self.win.modifiers = mods.state();
                if was_super != self.win.modifiers.super_key() || was_shift != self.win.modifiers.shift_key() {
                    let area = self.content_area();
                    self.update_cursor_icon(area, false);
                    if was_super != self.win.modifiers.super_key() {
                        self.request_redraw();
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.win.cursor_x = position.x.max(0.0) as usize;
                self.win.cursor_y = position.y.max(0.0) as usize;

                // 1. Unified overlay capture (blocks all motion from leaking to terminal)
                if overlays::handle_mouse_move(self) {
                    return;
                }

                // 2. Docked panels (AI chat, Agents Mission Control, Browser) — skipped
                //    while a terminal/border/scrollbar/tab/mouse-mode drag is active so
                //    dragging across dock boundaries never freezes.
                let term_drag_active = self.win.dragging_border.is_some()
                    || self.win.mui.scrollbar.drag.is_some()
                    || self.win.mui.tabs.drag.is_some()
                    || self.win.selection.dragging
                    || self.win.mouse_tracker.pressed().is_some();
                if !term_drag_active {
                    if crate::ai::chat::on_cursor_moved(self) {
                        return;
                    }
                    if crate::agents::runtime::on_cursor_moved(self) {
                        return;
                    }
                    if crate::network::browser::on_cursor_moved(self) {
                        return;
                    }
                }

                // 3. Tab context menu, pane context menu, scrollbar / tab drags, hover
                if tabs::handle_tab_menu_move(self) {
                    self.set_cursor(CursorIcon::Default);
                    return;
                }
                if mouse::on_cursor_moved(self) {
                    if self.win.mui.menu.visible {
                        self.set_cursor(CursorIcon::Default);
                    }
                    return;
                }

                // Compute content_area & pane_layouts ONCE for this CursorMoved event!
                let area = self.content_area();

                // 4. Divider drag: resize splits live
                if let Some(border) = self.win.dragging_border {
                    let (x, y) = (self.win.cursor_x, self.win.cursor_y);
                    let min = panes::min_size(self);
                    let inset = self.win.wm.pane_inset;
                    if self.win.wm.active_tab_mut().drag_border_with_inset(area, border, x, y, min, inset) {
                        if let Some(win) = &self.win.window {
                            let s = win.inner_size();
                            lifecycle::handle_resize(self, s.width, s.height);
                        }
                        self.request_redraw();
                    }
                    return;
                }

                // 5. Hover highlight + links + blocks + centralized cursor icon
                let tbh = self.tab_bar_height();
                let mut block_interactive = false;
                let layouts = if self.in_terminal_chrome(self.win.cursor_x, self.win.cursor_y) {
                    let layouts = self.win.wm.pane_layouts(area);
                    let old_hover = self.win.hover_pane;
                    self.win.hover_pane = self.pane_at_in_area(area, self.win.cursor_x, self.win.cursor_y);
                    let old_border = self.win.hover_border;
                    let tol = self.divider_hit_tolerance();
                    self.win.hover_border = self
                        .win
                        .wm
                        .active_tab()
                        .border_at(area, self.win.cursor_x, self.win.cursor_y, tol)
                        .map(|(b, _)| b);
                    if (old_hover != self.win.hover_pane || old_border != self.win.hover_border)
                        && self.win.wm.active_tab().pane_count() > 1
                    {
                        self.request_redraw();
                    }
                    let (link, any_url) = self.hover_url_with_layouts(&layouts);
                    self.win.url_hover = any_url;
                    if link != self.win.link_hover {
                        self.win.link_hover = link;
                        self.request_redraw();
                    }
                    if !self.win.mouse_pressed && crate::blocks_ui::on_mouse_move(self) {
                        block_interactive = true;
                    }
                    Some(layouts)
                } else {
                    self.win.url_hover = false;
                    if self.win.hover_pane.take().is_some()
                        || self.win.hover_border.take().is_some()
                        || self.win.link_hover.take().is_some()
                    {
                        self.request_redraw();
                    }
                    None
                };

                self.update_cursor_icon(area, block_interactive);
                if block_interactive {
                    return;
                }

                // 6. Drag selection OR full terminal mouse-protocol motion (1002 drag + 1003 hover)
                if self.win.mouse_pressed && self.win.selection.dragging {
                    mouse::drag_selection(self);
                } else if self.win.cursor_y >= tbh && !self.win.modifiers.shift_key() {
                    let (mode, enc) = {
                        let t = &self.win.wm.active_pane().terminal;
                        (t.mouse_mode, t.mouse_encoding)
                    };
                    let active = self.win.wm.active_tab().active;
                    let send_move = match mode {
                        MouseMode::ButtonTrack => self.win.mouse_tracker.pressed().is_some(),
                        MouseMode::AnyEvent => {
                            self.win.mouse_tracker.pressed().is_some() || self.win.hover_pane == Some(active)
                        }
                        _ => false,
                    };
                    if send_move {
                        let cw = self.win.renderer.cell_width().max(1);
                        let ch = self.win.renderer.cell_height().max(1);
                        let active_rect = layouts
                            .as_ref()
                            .and_then(|ls| ls.iter().find(|(_, _, a)| *a).map(|(_, r, _)| *r))
                            .unwrap_or(area);
                        let (row, col) = active_rect.cell_at(self.win.cursor_x, self.win.cursor_y, cw, ch);
                        let mods = Mods::from_state(self.win.modifiers);
                        if let Some(seq) = self.win.mouse_tracker.encode(MouseAction::Move, row, col, mods, mode, enc) {
                            self.win.wm.active_pane_mut().write(&seq);
                        }
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                let mut dirty = false;
                if self.win.mui.tabs.hover.take().is_some() { dirty = true; }
                if self.win.mui.tabs.bar_hover.take().is_some() { dirty = true; }
                self.win.renderer.set_tab_bar_hover(None);
                if self.win.mui.scrollbar.hover.take().is_some() { dirty = true; }
                if self.win.hover_pane.take().is_some() { dirty = true; }
                if self.win.hover_border.take().is_some() { dirty = true; }
                if self.win.link_hover.take().is_some() { dirty = true; }
                self.win.url_hover = false;
                if self.win.blocks_ui.hover.take().is_some() { dirty = true; }
                self.win.last_cursor = None;
                if dirty {
                    self.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // 1. Unified overlay mouse capture (blocking & active modals never leak clicks!)
                if overlays::handle_mouse_input(self, state, button, event_loop) {
                    return;
                }

                // Non-left press dismisses open context menus before dock checks.
                if state == ElementState::Pressed
                    && button != MouseButton::Left
                    && (self.win.mui.menu.visible || self.win.tab_menu.visible)
                {
                    mouse::dismiss_menu(self);
                    tabs::dismiss_tab_menu(self);
                    return;
                }

                // Other buttons over the chat dock are swallowed.
                if state == ElementState::Pressed
                    && button != MouseButton::Left
                    && crate::ai::chat::contains(self, self.win.cursor_x, self.win.cursor_y)
                {
                    return;
                }

                match (state, button) {
                    (ElementState::Pressed, MouseButton::Left) => {
                        self.win.mouse_pressed = true;
                        // Transient popovers (tab menu, pane context menu, InlineAi popover,
                        // inline tab rename) take priority BEFORE docked panels.
                        if tabs::handle_tab_menu_press(self, event_loop) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if mouse::handle_menu_press(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if self.win.inline_ai.popover.is_some() && crate::ai::inline::on_click(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if tabs::press_outside_editor(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        // Docked panels (AI chat, Agents Mission Control, Browser).
                        if crate::ai::chat::on_mouse_press(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if crate::agents::runtime::on_mouse_press(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if crate::network::browser::on_mouse_press(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if mouse::on_left_press(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        if crate::ai::inline::on_click(self) {
                            self.win.mouse_pressed = false;
                            return;
                        }
                        let tbh = self.tab_bar_height();
                        if self.win.cursor_y < tbh {
                            shortcuts::handle_click(self, event_loop);
                            self.win.mouse_pressed = false;
                        } else if !self.in_terminal_chrome(self.win.cursor_x, self.win.cursor_y) {
                            // Click in HUD or other non-terminal chrome: do not leak into PTY.
                            self.win.mouse_pressed = false;
                        } else {
                            let area = self.content_area();
                            let tol = self.divider_hit_tolerance();
                            if let Some((border, _)) = self.win.wm.active_tab().border_at(area, self.win.cursor_x, self.win.cursor_y, tol) {
                                if !panes::register_border_click(self, border) {
                                    self.win.dragging_border = Some(border);
                                } else {
                                    self.win.mouse_pressed = false;
                                }
                                return;
                            }
                            if let Some(idx) = self.pane_at_in_area(area, self.win.cursor_x, self.win.cursor_y) {
                                if idx != self.win.wm.active_tab().active {
                                    panes::focus_pane_idx(self, idx);
                                    self.request_redraw();
                                }
                            }
                            // Re-read mouse_mode & encoding AFTER focus_pane_idx so the newly
                            // focused pane's mouse protocol is respected immediately!
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if crate::blocks_ui::on_click(self) {
                                self.win.mouse_pressed = false;
                                return;
                            }
                            if self.win.modifiers.super_key() {
                                self.win.mouse_pressed = false;
                                if let Some(url) = mouse::url_at_cursor(self) {
                                    if self.win.modifiers.shift_key() || !cfg!(feature = "webview") {
                                        crate::tools::url_detect::open_url(&url);
                                    } else {
                                        crate::network::browser::open(self, &url);
                                    }
                                }
                            } else if mouse_mode != MouseMode::None && !self.win.modifiers.shift_key() {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Press(MouseBtn::Left),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else {
                                mouse::begin_selection(self);
                            }
                        }
                    }
                    (ElementState::Released, MouseButton::Left) => {
                        self.win.mouse_pressed = false;
                        if crate::agents::runtime::on_mouse_release(self) {
                            return;
                        }
                        if crate::ai::chat::on_mouse_release(self) {
                            return;
                        }
                        if crate::network::browser::on_mouse_release(self) {
                            return;
                        }
                        if mouse::on_left_release(self) {
                            return;
                        }
                        if self.win.dragging_border.take().is_some() {
                            let area = self.content_area();
                            self.update_cursor_icon(area, false);
                            return;
                        }
                        if self.win.selection.dragging {
                            mouse::finish_selection(self);
                        } else if self.win.mouse_tracker.pressed() == Some(MouseBtn::Left) {
                            // Gate release on tracked press (independent of Shift!) so
                            // phantom Release(Left) never fires and mouse_tracker never sticks.
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if mouse_mode != MouseMode::None {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Release(MouseBtn::Left),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else {
                                self.win.mouse_tracker.reset();
                            }
                        }
                    }
                    (ElementState::Pressed, MouseButton::Right) => {
                        if crate::agents::runtime::on_right_press(self) {
                            return;
                        }
                        if self.win.cursor_y < self.tab_bar_height() {
                            tabs::right_click(self);
                        } else if let Some(idx) = self.pane_at_point(self.win.cursor_x, self.win.cursor_y) {
                            if idx != self.win.wm.active_tab().active {
                                panes::focus_pane_idx(self, idx);
                                self.request_redraw();
                            }
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if mouse_mode != MouseMode::None && !self.win.modifiers.shift_key() {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Press(MouseBtn::Right),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else {
                                mouse::open_context_menu(self);
                            }
                        }
                    }
                    (ElementState::Released, MouseButton::Right) => {
                        if self.win.mouse_tracker.pressed() == Some(MouseBtn::Right) {
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if mouse_mode != MouseMode::None {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Release(MouseBtn::Right),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else {
                                self.win.mouse_tracker.reset();
                            }
                        }
                    }
                    (ElementState::Pressed, MouseButton::Middle) => {
                        if self.win.cursor_y < self.tab_bar_height() {
                            tabs::middle_click(self);
                        } else if let Some(idx) = self.pane_at_point(self.win.cursor_x, self.win.cursor_y) {
                            if idx != self.win.wm.active_tab().active {
                                panes::focus_pane_idx(self, idx);
                                self.request_redraw();
                            }
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if mouse_mode != MouseMode::None && !self.win.modifiers.shift_key() {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Press(MouseBtn::Middle),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else if let Some(text) = selection::paste_from_clipboard() {
                                mouse::paste_text(self, &text);
                            }
                        }
                    }
                    (ElementState::Released, MouseButton::Middle)
                        if self.win.mouse_tracker.pressed() == Some(MouseBtn::Middle) => {
                            let (mouse_mode, mouse_enc) = {
                                let t = &self.win.wm.active_pane().terminal;
                                (t.mouse_mode, t.mouse_encoding)
                            };
                            if mouse_mode != MouseMode::None {
                                let (row, col) = self.pixel_to_cell(self.win.cursor_x, self.win.cursor_y);
                                let mods = Mods::from_state(self.win.modifiers);
                                if let Some(seq) = self.win.mouse_tracker.encode(
                                    MouseAction::Release(MouseBtn::Middle),
                                    row,
                                    col,
                                    mods,
                                    mouse_mode,
                                    mouse_enc,
                                ) {
                                    self.win.wm.active_pane_mut().write(&seq);
                                }
                            } else {
                                self.win.mouse_tracker.reset();
                            }
                        }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // 1. Unified overlay wheel capture (swallows blocking modals, scrolls active modals)
                if overlays::handle_mouse_wheel(self, delta) {
                    return;
                }
                if crate::agents::runtime::on_wheel(self, delta) {
                    return;
                }
                if crate::ai::chat::on_wheel(self, delta) {
                    return;
                }
                mouse::handle_wheel(self, delta);
            }
            WindowEvent::Ime(ime) => ime::handle_ime(self, ime),
            WindowEvent::Focused(focused) => {
                self.win.window_focused = focused;
                self.win.renderer.set_window_focused(focused);
                if focused {
                    self.win.sched.clear_unavailable_backoff();
                    window_ops::note_focused(self, win_id);
                } else {
                    self.win.modifiers = ModifiersState::empty();
                    crate::input::reset_focus_state();
                    self.win.mouse_tracker.reset();
                    self.clear_all_drags();
                    overlays::clear_ime(self);
                }
                self.request_redraw();
                let pane = self.win.wm.active_pane_mut();
                if pane.terminal.focus_reporting {
                    let seq = if focused { b"\x1b[I" } else { b"\x1b[O" };
                    pane.write(seq);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed || event.repeat {
                    // Quit: Cmd+Q on macOS, Ctrl+Shift+Q on Linux/Windows
                    let m = self.win.modifiers;
                    let quit_mods = if cfg!(target_os = "macos") {
                        m.super_key() && !m.shift_key() && !m.control_key() && !m.alt_key()
                    } else {
                        m.control_key() && m.shift_key() && !m.super_key() && !m.alt_key()
                    };
                    if quit_mods && overlays::shortcut_key_char(&event).as_deref() == Some("q") {
                        if !event.repeat && overlays::active_strict_blocking(self).is_none() {
                            window_ops::request_quit(self, event_loop);
                        }
                        return;
                    }
                    shortcuts::handle_key(self, &event, event_loop);
                } else {
                    shortcuts::handle_key_release(self, &event);
                }
            }
            _ => {}
        }
    }
}

/// Pure cursor icon selection over the terminal content area.
pub(crate) fn cursor_icon_for_terminal(
    border: Option<crate::window::tab::SplitDir>,
    block_interactive: bool,
    cmd_held: bool,
    shift_held: bool,
    url_hovered: bool,
    mouse_mode_hovered: bool,
) -> CursorIcon {
    match border {
        Some(crate::window::tab::SplitDir::Horizontal) => CursorIcon::ColResize,
        Some(crate::window::tab::SplitDir::Vertical) => CursorIcon::RowResize,
        None if block_interactive => CursorIcon::Pointer,
        None if cmd_held && url_hovered => CursorIcon::Pointer,
        None if mouse_mode_hovered && !shift_held => CursorIcon::Default,
        None => CursorIcon::Text,
    }
}

fn chrono_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let s = secs % 60;
    let m = (secs / 60) % 60;
    let h = (secs / 3600) % 24;
    let days = secs / 86400;
    let (y, mo, d) = days_to_ymd(days);
    format!("{y:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}")
}

fn days_to_ymd(mut days: u64) -> (u64, u64, u64) {
    days += 719468;
    let era = days / 146097;
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_hygiene_handles_mouse_mode_shift_bypass_and_cmd_url_hover() {
        // Normal shell: Text cursor
        assert_eq!(cursor_icon_for_terminal(None, false, false, false, false, false), CursorIcon::Text);
        // Mouse-reporting TUI (tmux/vim/htop): Default cursor, switching to Text when Shift is held
        assert_eq!(cursor_icon_for_terminal(None, false, false, false, false, true), CursorIcon::Default);
        assert_eq!(cursor_icon_for_terminal(None, false, false, true, false, true), CursorIcon::Text);
        // Cmd+Hover over plain-text or OSC-8 URL shows Pointer (even in mouse-mode TUI)
        assert_eq!(cursor_icon_for_terminal(None, false, true, false, true, false), CursorIcon::Pointer);
        assert_eq!(cursor_icon_for_terminal(None, false, true, false, true, true), CursorIcon::Pointer);
        // Split dividers override everything
        assert_eq!(
            cursor_icon_for_terminal(Some(crate::window::tab::SplitDir::Horizontal), false, true, false, true, false),
            CursorIcon::ColResize
        );
        assert_eq!(
            cursor_icon_for_terminal(Some(crate::window::tab::SplitDir::Vertical), false, false, false, false, false),
            CursorIcon::RowResize
        );
    }

    #[test]
    fn window_state_starts_unfocused_unoccluded_with_empty_modifiers() {
        let cfg = Config::default();
        let renderer = lifecycle::build_renderer(&cfg);
        let wm = WindowManager::headless(80, 24);
        let ws = WindowState::new(7, &cfg, renderer, wm, false);
        assert!(!ws.window_focused);
        assert!(!ws.renderer.window_focused());
        assert!(!ws.occluded);
        assert!(ws.modifiers.is_empty());
        assert!(ws.needs_render);
    }
}
