//! Glue between the pure agent supervisor and the running `App`: observing
//! panes, routing hooks / notifications, notifications + dock badge, the
//! dock's keyboard / mouse handling, and the "New Agent" workflows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use winit::event::{KeyEvent, MouseScrollDelta};

use super::launch::{self, GridStep, Target};
use super::notify::{self, NotifyPolicy, Reason};
use super::registry::{AgentRegistry, PaneObs, Probe, SCAN_INTERVAL};
use super::ui::{self, AgentsUi};
use super::{console, detect, dock, git, inbox, AgentEvent, AgentKind};
use crate::app::App;
use crate::renderer::Renderer;
use crate::terminal::{Notification, Terminal};
use crate::ui::kit::Rect;
use crate::window::manager::WindowManager;
use crate::window::pane::PtyKind;
use crate::window::tab::SplitDir;
use crate::window::{Pane, PaneRect};

/// Minimum spacing of full observation passes when agents or PTYs are active.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Backed-off poll spacing when zero live agents are running and no PTY output arrived.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// Re-check non-agent foreground processes at most this often when PGID is unchanged.
const NON_AGENT_PROC_TTL: Duration = Duration::from_secs(5);
/// How long "New Agent" waits for the new shell's first prompt before typing.
const PROMPT_WAIT: Duration = Duration::from_millis(2500);
const PROMPT_GIVE_UP: Duration = Duration::from_secs(10);
const INSTALLED_TTL: Duration = Duration::from_secs(30);

/// Caches `proc_info(fg_pgid)` per pane so unchanged foreground processes do not
/// re-run `sysctl(KERN_PROCARGS2)` / `/proc` reads on the UI thread every second.
#[derive(Default)]
pub(crate) struct ProcCache {
    entries: HashMap<usize, (u32, Instant, bool, detect::ProcInfo)>,
}

impl ProcCache {
    pub(crate) fn probe_with(
        &mut self,
        pane_uid: usize,
        fg: Option<(u32, u32)>,
        now: Instant,
        lookup: &mut dyn FnMut(u32) -> Option<detect::ProcInfo>,
    ) -> Probe {
        match fg {
            Some((shell, fg_pgid)) if shell == fg_pgid => {
                self.entries.remove(&pane_uid);
                Probe::AtPrompt
            }
            Some((_, fg_pgid)) => {
                if let Some((cached_pgid, at, is_agent, info)) = self.entries.get(&pane_uid) {
                    if *cached_pgid == fg_pgid && (*is_agent || now.saturating_duration_since(*at) < NON_AGENT_PROC_TTL) {
                        return Probe::Foreground(info.clone());
                    }
                }
                match lookup(fg_pgid) {
                    Some(info) => {
                        let is_agent = detect::detect_from_process(&info).is_some();
                        self.entries.insert(pane_uid, (fg_pgid, now, is_agent, info.clone()));
                        Probe::Foreground(info)
                    }
                    None => {
                        self.entries.remove(&pane_uid);
                        Probe::Unknown
                    }
                }
            }
            None => {
                self.entries.remove(&pane_uid);
                Probe::Unknown
            }
        }
    }

    pub(crate) fn retain(&mut self, alive: &[usize]) {
        self.entries.retain(|uid, _| alive.contains(uid));
    }
}

/// Compute the next poll delay: fast (100ms) while agents/jobs/pending work or
/// PTY activity is happening, backed off (1000ms) when completely idle.
pub(crate) fn poll_interval(live_agents: usize, has_pending_or_jobs: bool, pty_active: bool) -> Duration {
    if live_agents > 0 || has_pending_or_jobs || pty_active {
        POLL_INTERVAL
    } else {
        IDLE_POLL_INTERVAL
    }
}

/// Whether a supervision poll pass needs to request an immediate redraw.
///
/// Continuous animation frames (`animating == true`) are paced by `window_tick`
/// at `SPINNER_ANIM_INTERVAL` so PTY bursts never bypass `PTY_FRAME_INTERVAL`
/// coalescing; `poll` only triggers an immediate redraw when agent state
/// actually transitioned in this pass.
pub(crate) fn poll_needs_redraw(
    events_fired: bool,
    hooks_fired: bool,
    was_animating: bool,
    now_animating: bool,
    prev_sessions: usize,
    now_sessions: usize,
) -> bool {
    events_fired || hooks_fired || (was_animating != now_animating) || (prev_sessions != now_sessions)
}

struct PendingCmd {
    uid: usize,
    cmd: String,
    since: Instant,
    /// Restart: type only at a real shell prompt (never into a still-running agent).
    strict: bool,
}

/// Runtime bookkeeping that is not part of the pure registry.
#[derive(Default)]
pub struct Runtime {
    policy: NotifyPolicy,
    next_poll: Option<Instant>,
    badge: usize,
    jobs: Vec<launch::Job>,
    pending: Vec<PendingCmd>,
    installed: Option<(Instant, u64, Vec<AgentKind>)>,
    installed_rx: Option<(u64, std::sync::mpsc::Receiver<Vec<AgentKind>>)>,
    proc_cache: ProcCache,
    last_pane_bytes: HashMap<usize, u64>,
    /// Control-console bookkeeping (command risk checks, launch commands).
    pub console: console::Console,
    /// Autopilot policy files, trust and audit log.
    pub auto_host: super::autopilot::Host,
}

impl Runtime {
    /// Label for the progress toast while worktrees are being created.
    pub fn progress_label(&self) -> Option<&str> {
        self.jobs.first().map(|j| j.label.as_str())
    }

    /// Wake the next agent supervision poll immediately (e.g. on PTY output or
    /// hook arrival) instead of waiting for the idle backoff timer.
    pub fn wake_poll(&mut self) {
        self.next_poll = None;
    }

    /// Drop the cached list of installed agent CLIs (called on config reload).
    pub fn invalidate_installed(&mut self) {
        self.installed = None;
        self.installed_rx = None;
    }

    fn poll_installed(&mut self, now: Instant) {
        let Some((gen, rx)) = &self.installed_rx else { return };
        match rx.try_recv() {
            Ok(v) => {
                let gen = *gen;
                self.installed = Some((now, gen, v));
                self.installed_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.installed_rx = None;
            }
        }
    }

    fn start_installed_scan(&mut self, gen: u64) {
        if self.installed_rx.as_ref().is_some_and(|(g, _)| *g == gen) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new()
            .name("rift-agent-scan".into())
            .spawn(move || {
                let v = launch::installed_agents();
                let _ = tx.send(v);
                crate::wake::wake();
            })
            .is_ok()
        {
            self.installed_rx = Some((gen, rx));
        }
    }
}

/// What "New Agent" should do.
#[derive(Clone, Debug, PartialEq)]
pub enum Launch {
    /// New tab in the current directory.
    Here(AgentKind),
    /// New tab in a fresh `git worktree`.
    Worktree(AgentKind),
    /// A `cols x rows` grid of agents, one worktree each (same directory outside git).
    Layout { kind: AgentKind, cols: usize, rows: usize },
}

// ───────────────────────────── geometry ─────────────────────────────

/// Width reserved for the Mission Control dock (0 when hidden).
pub fn dock_w(app: &App, win_w: usize) -> usize {
    if !app.win.agents_ui.visible || !app.config.agents.enabled || app.browser_visible() {
        0
    } else {
        ui::dock_width_pref(win_w, app.win.renderer.cell_width(), app.config.agents.dock_cols)
    }
}

fn win_size(app: &App) -> (usize, usize) {
    app.win.window.as_ref().map_or((800, 600), |w| {
        let s = w.inner_size();
        (s.width as usize, s.height as usize)
    })
}

pub(super) fn dock_rect(app: &App) -> Option<Rect> {
    let (w, h) = win_size(app);
    if dock_w(app, w) == 0 {
        return None;
    }
    let ch = app.win.renderer.cell_height();
    let hud = if app.win.hud_visible { ch * 3 + 20 } else { 0 };
    ui::dock_rect_pref(w, h, app.tab_bar_height(), hud, app.win.renderer.cell_width(), app.config.agents.dock_cols)
}

pub fn contains(app: &App, x: usize, y: usize) -> bool {
    dock_rect(app).is_some_and(|r| r.contains(x, y))
}

// ───────────────────────────── observation ─────────────────────────────

fn pane_obs(ti: usize, pane: &Pane) -> PaneObs {
    let t = &pane.terminal;
    let osc = t.blocks.osc_seen();
    let running_cmd = if osc { t.blocks.running_command().map(str::to_string) } else { None };
    PaneObs {
        uid: pane.id,
        tab_index: ti,
        block_running: running_cmd.is_some(),
        running_cmd,
        osc_seen: osc,
        title: t.title.clone(),
        cwd: if matches!(pane.pty, PtyKind::Ssh(_)) { None } else { t.cwd.clone() },
        shell_exited: pane.exited.is_some(),
        last_exit: t.blocks.last_exit_code(),
        bytes: pane.act.bytes,
        last_output: pane.act.last_output,
        last_input: pane.act.last_input,
        last_submit: pane.act.last_submit,
    }
}

fn probe_pane(pane: &Pane, cache: &mut ProcCache, now: Instant) -> Probe {
    cache.probe_with(pane.id, pane.pty.shell_and_foreground(), now, &mut detect::proc_info)
}

pub(crate) fn screen_lines(t: &Terminal) -> Vec<String> {
    let from = t.grid.len().saturating_sub(40);
    t.grid[from..].iter().map(|row| crate::terminal::grid::cells_text(row)).collect()
}

/// Is the user looking at this pane right now (any window)?
fn pane_seen(app: &App, uid: usize) -> bool {
    app.pane_visible_to_user(uid)
}

/// Route OSC 9 / 777 notifications of a pane to its agent session. Returns true
/// when the pane is an agent pane and Rift posts its own notifications, so the
/// generic desktop notification must be skipped.
pub fn route_notifications(reg: &mut AgentRegistry, notify_on: bool, uid: usize, notes: &[Notification], now: Instant) -> bool {
    if !reg.has_live(uid) {
        return false;
    }
    for n in notes {
        reg.observe_notification(uid, &n.title, &n.body, now);
    }
    notify_on
}

/// Combined output-bytes + render-generation token so fast TUI redraws inside
/// `ECHO_WINDOW` (where `bytes` stays unchanged) still wake `poll` and trigger
/// `wants_scan`.
pub(crate) fn pane_scan_seq(act: &crate::window::pane::PaneActivity) -> u64 {
    act.bytes ^ act.render_gen.rotate_left(32)
}

/// One supervision pass; call from `about_to_wait`. Lowers `wake_at` to the
/// next moment something time-based may happen.
pub fn poll(app: &mut App, wake_at: &mut Instant) {
    if !app.agents.enabled() {
        return;
    }
    let now = Instant::now();
    app.agents_rt.poll_installed(now);
    let custom_gen = super::custom::generation();
    if app.agents_rt.installed.as_ref().is_none_or(|(_, g, _)| *g != custom_gen) {
        app.agents_rt.start_installed_scan(custom_gen);
    }
    console::tick_followups(app, now);
    if let Some(d) = app.agents_rt.console.next_followup_deadline() {
        *wake_at = (*wake_at).min(d);
    }
    flush_pending(app, now);
    finish_jobs(app);
    let hooks = inbox::drain();
    let has_pending_or_jobs = !app.agents_rt.pending.is_empty() || !app.agents_rt.jobs.is_empty();
    let pty_active = std::iter::once(&app.win)
        .chain(app.parked.values())
        .flat_map(|ws| ws.wm.tabs.iter())
        .flat_map(|tab| tab.panes())
        .any(|pane| app.agents_rt.last_pane_bytes.get(&pane.id).copied() != Some(pane_scan_seq(&pane.act)));

    if app.agents_rt.next_poll.is_some_and(|t| now < t) && hooks.is_empty() && !pty_active {
        if let Some(t) = app.agents_rt.next_poll {
            *wake_at = (*wake_at).min(t);
        }
        return;
    }

    let was_animating = animating(app);
    let prev_sessions = app.agents.sessions().len();

    let mut alive = Vec::new();
    let mut scan_soon = false;
    // Panes of every window (their ids are globally unique).
    for ws in std::iter::once(&app.win).chain(app.parked.values()) {
        for (ti, tab) in ws.wm.tabs.iter().enumerate() {
            for pane in tab.panes() {
                alive.push(pane.id);
                let scan_seq = pane_scan_seq(&pane.act);
                app.agents_rt.last_pane_bytes.insert(pane.id, scan_seq);
                let obs = pane_obs(ti, pane);
                let proc_cache = &mut app.agents_rt.proc_cache;
                app.agents.observe_pane(&obs, &mut || probe_pane(pane, proc_cache, now), now);
                // Remember only the agent command segment so "restart" never replays `cd x && setup && ...`.
                if let Some((_, seg)) = obs.running_cmd.as_deref().and_then(detect::agent_command_segment) {
                    app.agents_rt.console.note_launch(pane.id, &seg);
                }
                if app.agents.wants_scan(pane.id, scan_seq, now) {
                    let lines = screen_lines(&pane.terminal);
                    app.agents.observe_screen(pane.id, &lines, scan_seq, now);
                } else if app.agents.scan_pending(pane.id, scan_seq) {
                    scan_soon = true;
                }
            }
        }
    }
    app.agents_rt.proc_cache.retain(&alive);
    app.agents_rt.last_pane_bytes.retain(|uid, _| alive.contains(uid));
    {
        let (active, parked) = (&app.win, &app.parked);
        for ev in &hooks {
            app.agents.observe_hook(
                ev,
                &|id| crate::app::window_ops::wm_in(active, parked, id).is_some(),
                &|id| {
                    let wm = crate::app::window_ops::wm_in(active, parked, id)?;
                    let (ti, pi) = wm.locate_pane(id)?;
                    wm.tabs[ti].pane(pi).map(|p| pane_obs(ti, p))
                },
                now,
            );
        }
    }
    app.agents.retain_panes(&alive, now);
    app.agents.tick(now);

    let interval = poll_interval(app.agents.live_count(), has_pending_or_jobs, pty_active || !hooks.is_empty());
    app.agents_rt.next_poll = Some(now + interval);

    // Public events: one drain, dispatched to the change-review module.
    let drained_events = app.agents.drain_events();
    let events_fired = !drained_events.is_empty();
    for ev in drained_events {
        crate::review::on_agent_event(app, &ev);
        crate::workflow::on_agent_event(app, &ev);
    }
    notify_events(app, now);
    update_badge(app);
    console::refresh(app, now);
    super::autopilot::tick(app, now);
    if let Some(d) = app.win.agents_ui.auto.next_deadline() {
        *wake_at = (*wake_at).min(d);
    }
    if let Some(d) = app.agents_rt.console.next_followup_deadline() {
        *wake_at = (*wake_at).min(d);
    }
    if app.agents_rt.console.checking() {
        *wake_at = (*wake_at).min(now + Duration::from_millis(60));
    }

    if let Some(d) = app.agents.next_deadline() {
        *wake_at = (*wake_at).min(d + Duration::from_millis(5));
    }
    if scan_soon {
        *wake_at = (*wake_at).min(now + SCAN_INTERVAL);
    }
    if app.agents.live_count() > 0 {
        *wake_at = (*wake_at).min(now + Duration::from_millis(500));
    }
    if poll_needs_redraw(
        events_fired,
        !hooks.is_empty(),
        was_animating,
        animating(app),
        prev_sessions,
        app.agents.sessions().len(),
    ) {
        app.request_redraw_all();
    }
}

/// Does the agent UI need frames (pulsing pills, badges)?
pub fn animating(app: &App) -> bool {
    let any_dock_visible = app.win.agents_ui.visible || app.parked.values().any(|w| w.agents_ui.visible);
    app.agents.enabled()
        && ((any_dock_visible && app.agents.animating())
            || app.agents.attention_count() > 0
            || (any_dock_visible && app.win.agents_ui.auto.any_pending()))
}

fn notify_events(app: &mut App, now: Instant) {
    let evs = app.agents.drain_tap();
    if !app.config.agents.notify {
        return;
    }
    for ev in evs {
        let (uid, reason, detail, ok) = match &ev {
            AgentEvent::NeedsUser { pane_uid, reason, .. } => (*pane_uid, Reason::NeedsUser, Some(reason.clone()), true),
            AgentEvent::TurnFinished { pane_uid, elapsed, .. } => (*pane_uid, Reason::TurnFinished, None, *elapsed >= notify::MIN_TURN),
            _ => continue,
        };
        if !ok || pane_seen(app, uid) {
            continue;
        }
        let Some(s) = app.agents.session(uid) else { continue };
        let body = notify::compose(&s.title, &s.place(), reason, detail.as_deref());
        if app.agents_rt.policy.allow(now, uid, reason) {
            notify::post("Rift", &body, app.config.agents.sound);
        }
    }
}

/// Dock badge = agents waiting for you that you are not looking at.
fn update_badge(app: &mut App) {
    let n = if app.config.agents.notify {
        app.agents.sessions().iter().filter(|s| s.needs_attention && !pane_seen(app, s.pane_uid)).count()
    } else {
        0
    };
    if n != app.agents_rt.badge {
        app.agents_rt.badge = n;
        notify::set_dock_badge(n);
    }
}

// ───────────────────────────── drawing ─────────────────────────────

/// Dock, tab badges and amber pane borders on the output buffer.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    reg: &AgentRegistry,
    ui_state: &mut AgentsUi,
    wm: &WindowManager,
    renderer: &mut Renderer,
    buf: &mut [u32],
    w: usize,
    h: usize,
    content_area: PaneRect,
    dock: Option<Rect>,
    now: Instant,
    preedit: &str,
) {
    if !reg.enabled() || reg.sessions().is_empty() && dock.is_none() {
        return;
    }
    let t = renderer.start_time.elapsed().as_secs_f32();
    let tbh = (renderer.cell_height() + 16).min(content_area.y);
    ui::draw_tab_badges(
        buf,
        w,
        h,
        &mut renderer.font,
        &renderer.theme,
        tbh,
        reg,
        wm.window_id(),
        wm.tab_count(),
        renderer.chrome.mcp_clients,
        renderer.tab_scroll,
        t,
    );
    if let Some(d) = dock {
        dock::draw_dock(buf, w, h, &mut renderer.font, &renderer.theme, d, reg, ui_state, now, t, preedit);
    }
    let tab = wm.active_tab();
    let rects: Vec<Rect> = tab
        .layouts(content_area)
        .into_iter()
        .filter(|(i, _, _)| tab.pane(*i).is_some_and(|p| reg.session(p.id).is_some_and(|s| s.needs_attention)))
        .map(|(_, r, _)| Rect::new(r.x, r.y, r.width, r.height))
        .collect();
    if !rects.is_empty() {
        let th = (renderer.cell_height() / 9).max(2);
        ui::draw_attention_borders(buf, w, h, &rects, &renderer.theme, th, t);
    }
}

pub fn current_dock_rect(app: &App) -> Option<Rect> {
    dock_rect(app)
}

// ───────────────────────────── actions ─────────────────────────────

/// Show / hide the dock and re-flow the terminal.
pub fn toggle_dock(app: &mut App) {
    let was_composing = app.win.agents_ui.composing();
    app.win.agents_ui.toggle();
    if app.win.agents_ui.visible {
        app.win.agents_ui.selected = app.win.agents_ui.selected.or_else(|| app.agents.sessions().first().map(|s| s.pane_uid));
    }
    console::clear_ime_if_left_compose(app, was_composing);
    crate::app::shortcuts::resize_from_window(app);
    app.request_redraw();
}

/// Focus the pane of agent `uid` (switching tabs).
pub fn jump(app: &mut App, uid: usize) {
    let was_composing = app.win.agents_ui.composing();
    // The pane may live in another window: that window is raised and focused.
    if app.reveal_pane(uid) {
        // The keyboard goes back to the terminal in the window we jumped from
        // and in the one that now shows the pane, which also selects the card.
        app.win.agents_ui.focused = false;
        let win = crate::app::windows::pane_window(uid);
        if let Some(ws) = app.window_state_mut(win) {
            ws.agents_ui.selected = Some(uid);
            ws.agents_ui.focused = false;
        }
    } else {
        app.win.blocks_ui.show_toast("That agent's pane is gone");
    }
    console::clear_ime_if_left_compose(app, was_composing);
    app.request_redraw();
}

/// Jump to the next agent waiting for the user (cycling).
pub fn next_attention(app: &mut App) {
    let current = Some(app.win.wm.active_pane().id);
    match app.agents.next_attention(current) {
        Some(uid) => jump(app, uid),
        None => {
            app.win.blocks_ui.show_toast("No agent needs you right now");
            app.request_redraw();
        }
    }
}

/// Keyboard while the dock has focus. Returns true when the key was consumed.
pub fn handle_key(app: &mut App, event: &KeyEvent) -> bool {
    console::handle_key(app, event)
}

pub fn on_cursor_moved(app: &mut App) -> bool {
    console::on_cursor_moved(app)
}

pub fn on_mouse_press(app: &mut App) -> bool {
    console::on_mouse_press(app)
}

pub fn on_right_press(app: &mut App) -> bool {
    console::on_right_press(app)
}

pub fn on_mouse_release(app: &mut App) -> bool {
    console::on_mouse_release(app)
}

/// IME commit into the dock's composer. True when consumed.
pub fn insert_text(app: &mut App, text: &str) -> bool {
    console::insert_text(app, text)
}

/// Caret rectangle of the dock composer for the OS candidate window.
pub fn ime_rect(app: &App) -> Option<(usize, usize, usize, usize)> {
    console::ime_rect(app)
}

pub fn on_wheel(app: &mut App, delta: MouseScrollDelta) -> bool {
    if !dock_rect(app).is_some_and(|d| d.contains(app.win.cursor_x, app.win.cursor_y)) {
        return false;
    }
    let y = match delta {
        MouseScrollDelta::LineDelta(_, y) => y as f64,
        MouseScrollDelta::PixelDelta(p) => p.y / app.win.renderer.cell_height().max(1) as f64 / 3.0,
    };
    let steps = if y > 0.0 { -1isize } else if y < 0.0 { 1 } else { 0 };
    // The drawing clamps to what the card heights allow.
    let max = app.agents.sessions().len().saturating_sub(1);
    app.win.agents_ui.scroll = (app.win.agents_ui.scroll as isize + steps).clamp(0, max as isize) as usize;
    app.request_redraw();
    true
}

// ───────────────────────────── New Agent ─────────────────────────────

/// Agent CLIs on this machine (populated asynchronously off the UI thread;
/// auto-invalidates when custom agents change).
pub fn installed(app: &mut App) -> Vec<AgentKind> {
    let now = Instant::now();
    let gen = super::custom::generation();
    app.agents_rt.poll_installed(now);
    if let Some((stale, v)) = app.agents_rt.installed.as_ref().and_then(|(at, cached_gen, v)| {
        (*cached_gen == gen).then(|| (now.saturating_duration_since(*at) >= INSTALLED_TTL, v.clone()))
    }) {
        if stale {
            app.agents_rt.start_installed_scan(gen);
        }
        return v;
    }
    // Cold cache (e.g. first open before startup scan completed): kick off a background scan
    // and wait at most 50ms so local PATH returns immediately without stalling on slow mounts.
    app.agents_rt.start_installed_scan(gen);
    if let Some((rx_gen, rx)) = app.agents_rt.installed_rx.take() {
        if rx_gen == gen {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(v) => {
                    app.agents_rt.installed = Some((now, gen, v.clone()));
                    return v;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    app.agents_rt.installed_rx = Some((rx_gen, rx));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            }
        }
    }
    app.agents_rt.installed.as_ref().map(|(_, _, v)| v.clone()).unwrap_or_default()
}

/// Agent used by layouts: `[agents] default_agent`, else the first installed.
pub fn default_agent(app: &mut App) -> Option<AgentKind> {
    AgentKind::parse(&app.config.agents.default_agent).or_else(|| installed(app).first().copied())
}

pub(crate) fn active_cwd(app: &App) -> PathBuf {
    let p = app.win.wm.active_pane();
    let cwd = match p.pty {
        PtyKind::Ssh(_) => None,
        _ => p.terminal.cwd.clone(),
    };
    cwd.map(PathBuf::from).filter(|p| p.is_dir()).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"))
}

fn queue_command(app: &mut App, uid: usize, kind: AgentKind) {
    queue_cmd(app, uid, launch::launch_command(kind));
}

/// Type `cmd` in pane `uid` once its shell shows the first prompt.
fn queue_cmd(app: &mut App, uid: usize, cmd: String) {
    app.agents_rt.console.note_launch(uid, &cmd);
    app.agents_rt.pending.push(PendingCmd { uid, cmd, since: Instant::now(), strict: false });
}

/// Type `cmd` in pane `uid` once its shell is back at the prompt (restart).
pub(super) fn queue_restart(app: &mut App, uid: usize, cmd: String) {
    app.agents_rt.pending.retain(|p| p.uid != uid);
    app.agents_rt.pending.push(PendingCmd { uid, cmd, since: Instant::now(), strict: true });
}

/// Type queued launch commands once the new shell shows its first prompt.
fn flush_pending(app: &mut App, now: Instant) {
    if app.agents_rt.pending.is_empty() {
        return;
    }
    let mut keep = Vec::new();
    let mut gave_up = false;
    for p in std::mem::take(&mut app.agents_rt.pending) {
        let age = now.duration_since(p.since);
        let Some(pane) = app.pane_mut(p.uid) else { continue };
        let at_prompt = pane.terminal.at_shell_prompt() || matches!(pane.pty.shell_and_foreground(), Some((shell, fg)) if shell == fg);
        if p.strict {
            if at_prompt && age >= Duration::from_millis(300) {
                pane.write(format!("{}\r", p.cmd).as_bytes());
            } else if age < PROMPT_GIVE_UP {
                keep.push(p);
            } else {
                gave_up = true;
            }
        } else if pane.terminal.at_shell_prompt() || age >= PROMPT_WAIT {
            pane.write(format!("{}\r", p.cmd).as_bytes());
        } else if age < PROMPT_GIVE_UP {
            keep.push(p);
        }
    }
    app.agents_rt.pending = keep;
    if gave_up {
        app.win.blocks_ui.show_toast("Restart cancelled: the agent did not exit");
        app.request_redraw();
    }
}

fn dir_label(dir: &Path) -> String {
    match git::repo_info(dir) {
        Some(i) => i.branch.unwrap_or(i.name),
        None => dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "~".into()),
    }
}

/// A new tab titled `title` in `dir` that runs `cmd` once its shell is up
/// (used to open the policy file in `$EDITOR`).
pub fn open_command_tab(app: &mut App, dir: &Path, title: &str, cmd: String) -> usize {
    let (c, r) = pane_dims(app);
    let uid = app.win.wm.new_tab_in(c, r, dir.to_str(), Some(title));
    queue_cmd(app, uid, cmd);
    uid
}

fn pane_dims(app: &App) -> (usize, usize) {
    let p = app.win.wm.active_pane();
    (p.terminal.cols, p.terminal.rows)
}

fn open_tab(app: &mut App, kind: AgentKind, dir: &Path, label: &str) -> usize {
    let (c, r) = pane_dims(app);
    let title = launch::tab_title(kind, label);
    let uid = app.win.wm.new_tab_in(c, r, dir.to_str(), Some(&title));
    queue_command(app, uid, kind);
    uid
}

pub fn launch(app: &mut App, l: Launch) {
    match l {
        Launch::Here(kind) => {
            let dir = active_cwd(app);
            let label = dir_label(&dir);
            open_tab(app, kind, &dir, &label);
            crate::app::panes::after_layout_change(app);
        }
        Launch::Worktree(kind) => start_worktrees(app, kind, Target::Tab),
        Launch::Layout { kind, cols, rows } => {
            let target = Target::Grid { cols, rows };
            if git::repo_info(&active_cwd(app)).is_some() {
                start_worktrees(app, kind, target);
            } else {
                app.win.blocks_ui.show_toast("Not a git repository: the agents will share this directory");
                let dir = active_cwd(app);
                let label = dir_label(&dir);
                let slots = vec![(dir, label); target.count()];
                build_grid(app, kind, cols, rows, slots);
            }
        }
    }
}

fn start_worktrees(app: &mut App, kind: AgentKind, target: Target) {
    let dir = active_cwd(app);
    let Some(info) = git::repo_info(&dir) else {
        app.win.blocks_ui.show_toast("Not inside a git repository: cannot create a worktree");
        app.request_redraw();
        return;
    };
    let mut job = launch::start_job(info.root, info.name, kind, target);
    job.origin = app.win.id;
    app.agents_rt.jobs.push(job);
    app.request_redraw();
}

fn finish_jobs(app: &mut App) {
    let mut i = 0;
    while i < app.agents_rt.jobs.len() {
        let res = app.agents_rt.jobs[i].rx.try_recv();
        match res {
            Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                app.agents_rt.jobs.remove(i);
            }
            Ok(res) => {
                let job = app.agents_rt.jobs.remove(i);
                // The tab / grid opens in the window the launch came from
                // (or the current one if that window was closed meanwhile).
                let origin = if app.windows.contains(job.origin) { job.origin } else { app.win.id };
                app.with_window(origin, |app| finish_job(app, job, res));
            }
        }
    }
}

fn finish_job(app: &mut App, job: launch::Job, res: Result<Vec<launch::WorktreePlan>, String>) {
    match res {
        Ok(plans) => {
            let slots: Vec<(PathBuf, String)> = plans.iter().map(|p| (p.path.clone(), p.branch.clone())).collect();
            match job.target {
                Target::Tab => {
                    if let Some((dir, branch)) = slots.first() {
                        open_tab(app, job.kind, dir, branch);
                        app.win.blocks_ui.show_toast(format!("Created {}", plans[0].shell_command().replace("git worktree add ", "worktree ")));
                    }
                }
                Target::Grid { cols, rows } => build_grid(app, job.kind, cols, rows, slots),
            }
            crate::app::panes::after_layout_change(app);
        }
        Err(e) => {
            log::error!("agent worktree: {e}");
            app.win.blocks_ui.show_toast(format!("Worktree failed: {e}"));
            app.request_redraw();
        }
    }
}

/// One agent to start in a grid or tab: where, which CLI and the exact command typed.
#[derive(Clone, Debug)]
pub struct Slot {
    pub dir: PathBuf,
    /// Tab title part when the slot gets its own tab ("agent/claude-1").
    pub label: String,
    pub kind: AgentKind,
    pub cmd: String,
}

impl Slot {
    pub fn plain(dir: PathBuf, label: String, kind: AgentKind) -> Slot {
        Slot { dir, label, kind, cmd: launch::launch_command(kind) }
    }
}

/// A tab titled `title` holding a `cols x rows` grid; pane `i` runs `slots[i].cmd`
/// in `slots[i].dir`. Slots that do not fit get their own tabs. Returns the pane
/// uids in slot order and whether the window was too small for the whole grid.
pub fn open_grid(app: &mut App, title: &str, cols: usize, rows: usize, slots: &[Slot]) -> (Vec<usize>, bool) {
    if slots.is_empty() {
        return (Vec::new(), false);
    }
    let (c, r) = pane_dims(app);
    let first = app.win.wm.new_tab_in(c, r, slots[0].dir.to_str(), Some(title));
    let mut panes = vec![first];
    let mut columns: Vec<Vec<usize>> = vec![vec![first]];
    let mut refused = false;
    for step in launch::grid_steps(cols, rows) {
        let n = panes.len();
        if n >= slots.len() {
            break;
        }
        let area = app.content_area();
        let min = crate::app::panes::min_size(app);
        let cwd = slots[n].dir.to_str().map(str::to_string);
        let (target, dir) = match step {
            GridStep::NewColumn => (columns.last().and_then(|c| c.last()).copied(), SplitDir::Horizontal),
            GridStep::NewRow { col } => (columns.get(col).and_then(|c| c.last()).copied(), SplitDir::Vertical),
        };
        let Some(target) = target else { break };
        match app.win.wm.split_pane_in(target, dir, area, min, cwd.as_deref()) {
            Some(id) => {
                match step {
                    GridStep::NewColumn => columns.push(vec![id]),
                    GridStep::NewRow { col } => columns[col].push(id),
                }
                panes.push(id);
            }
            None => {
                refused = true;
                break;
            }
        }
    }
    for (uid, slot) in panes.iter().zip(slots) {
        queue_cmd(app, *uid, slot.cmd.clone());
    }
    // Whatever did not fit gets its own tab.
    for slot in slots.iter().skip(panes.len()) {
        panes.push(open_slot_tab(app, slot));
    }
    (panes, refused)
}

/// A new tab running the slot's command.
pub fn open_slot_tab(app: &mut App, slot: &Slot) -> usize {
    let (c, r) = pane_dims(app);
    let title = launch::tab_title(slot.kind, &slot.label);
    let uid = app.win.wm.new_tab_in(c, r, slot.dir.to_str(), Some(&title));
    queue_cmd(app, uid, slot.cmd.clone());
    uid
}

/// One tab holding a `cols x rows` grid; pane `i` runs the agent in `slots[i]`.
fn build_grid(app: &mut App, kind: AgentKind, cols: usize, rows: usize, slots: Vec<(PathBuf, String)>) {
    let title = format!("{} \u{b7} grid {}x{}", kind.slug(), cols, rows);
    let slots: Vec<Slot> = slots.into_iter().map(|(dir, label)| Slot::plain(dir, label, kind)).collect();
    let (_, refused) = open_grid(app, &title, cols, rows, &slots);
    if refused {
        app.win.blocks_ui.show_toast("Window too small for the whole grid: extra agents opened in tabs");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(title: &str, body: &str) -> Notification {
        Notification { title: title.into(), body: body.into() }
    }

    #[test]
    fn notifications_only_route_for_agent_panes() {
        let t0 = Instant::now();
        let mut reg = AgentRegistry::new();
        // No agent in pane 1: the generic notifier keeps handling it.
        assert!(!route_notifications(&mut reg, true, 1, &[note("x", "y")], t0));
        let o = PaneObs { uid: 1, osc_seen: true, block_running: true, running_cmd: Some("claude".into()), ..Default::default() };
        reg.observe_pane(&o, &mut || Probe::Unknown, t0);
        assert!(route_notifications(&mut reg, true, 1, &[note("Claude Code", "needs your permission")], t0));
        assert_eq!(reg.attention_count(), 1);
        // With agent notifications off, the generic path stays in charge.
        assert!(!route_notifications(&mut reg, false, 1, &[], t0));
    }

    #[test]
    fn dir_labels() {
        let d = std::env::temp_dir();
        assert!(!dir_label(&d).is_empty());
    }

    #[test]
    fn adaptive_poll_interval_backs_off_when_idle() {
        assert_eq!(poll_interval(0, false, false), IDLE_POLL_INTERVAL);
        assert_eq!(poll_interval(1, false, false), POLL_INTERVAL);
        assert_eq!(poll_interval(0, true, false), POLL_INTERVAL);
        assert_eq!(poll_interval(0, false, true), POLL_INTERVAL);
    }

    #[test]
    fn poll_redraw_only_fires_on_state_transitions() {
        // Steady-state animation does NOT trigger unthrottled redraws on every PTY burst.
        assert!(!poll_needs_redraw(false, false, true, true, 1, 1));
        assert!(!poll_needs_redraw(false, false, false, false, 0, 0));
        // Real transitions DO request an immediate redraw.
        assert!(poll_needs_redraw(true, false, true, true, 1, 1));
        assert!(poll_needs_redraw(false, true, true, true, 1, 1));
        assert!(poll_needs_redraw(false, false, false, true, 1, 1));
        assert!(poll_needs_redraw(false, false, true, false, 1, 1));
        assert!(poll_needs_redraw(false, false, false, false, 0, 1));
    }

    #[test]
    fn proc_cache_avoids_repeated_lookups_for_same_pgid() {
        let t0 = Instant::now();
        let mut cache = ProcCache::default();
        let calls = std::cell::Cell::new(0usize);
        let mut lookup = |pid: u32| {
            calls.set(calls.get() + 1);
            Some(detect::ProcInfo { pid, path: "/usr/local/bin/agy".into(), args: vec!["agy".into()] })
        };
        // First foreground check invokes lookup; subsequent ones for same PGID hit cache.
        assert!(matches!(cache.probe_with(1, Some((100, 200)), t0, &mut lookup), Probe::Foreground(_)));
        assert!(matches!(cache.probe_with(1, Some((100, 200)), t0 + Duration::from_secs(30), &mut lookup), Probe::Foreground(_)));
        assert_eq!(calls.get(), 1);
        // PGID change triggers a fresh lookup.
        assert!(matches!(cache.probe_with(1, Some((100, 201)), t0 + Duration::from_secs(31), &mut lookup), Probe::Foreground(_)));
        assert_eq!(calls.get(), 2);
        // Returning to shell prompt clears cache entry.
        assert_eq!(cache.probe_with(1, Some((100, 100)), t0 + Duration::from_secs(32), &mut lookup), Probe::AtPrompt);
        assert!(matches!(cache.probe_with(1, Some((100, 201)), t0 + Duration::from_secs(33), &mut lookup), Probe::Foreground(_)));
        assert_eq!(calls.get(), 3);
    }
}
