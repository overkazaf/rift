//! The dock as a control console: keeps the per-agent view (approval prompt,
//! metrics, command risk, turn timeline) fresh, and carries out what the user
//! asks from the dock: answer, interrupt, reply, broadcast, review, restart,
//! close, plus the dock's mouse handling and edge resize.
//!
//! The keyboard state machine is pure (`control.rs`); this file is the glue to
//! `App`: reading pane screens, writing bytes to panes (through the terminal's
//! own key encoder), and checking commands with the Preview-Then-Accept rules.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};
use winit::window::CursorIcon;

use super::control::{Action, DockKey, MenuItem, Mode, Risk};
use super::runtime::{self, dock_rect, screen_lines};
use super::ui::{self, DockEnv, Hit};
use super::{metrics, prompt, AgentKind, AgentState};
use crate::app::App;
use crate::input::EncodeOpts;
use crate::tools::exec_preview::{ExecPreview, Severity};

/// Minimum spacing of info refreshes.
const REFRESH_EVERY: Duration = Duration::from_millis(250);
/// Two clicks on a card within this long jump to the agent.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Where "Setup: README" goes.
pub const HOOKS_URL: &str = "https://github.com/overkazaf/rift#claude-code-hooks";

// ───────────────────────────── command risk ─────────────────────────────

/// Classify a shell command with the Preview-Then-Accept rules.
pub fn classify_command(cmd: &str, cwd: Option<&str>) -> Risk {
    match ExecPreview::check_command_in(cmd, cwd) {
        Some(p) => {
            let impacts: Vec<String> = p.impacts.iter().map(|i| i.description.clone()).collect();
            match p.severity {
                Severity::Critical => Risk::Critical(impacts),
                Severity::Warning => Risk::Risky(impacts),
                Severity::Info => Risk::Safe,
            }
        }
        None => Risk::Safe,
    }
}

type RiskKey = (String, Option<String>);

struct RiskWorker {
    tx: std::sync::mpsc::Sender<RiskKey>,
    rx: Receiver<(RiskKey, Risk)>,
}

#[derive(Default)]
struct Scan {
    bytes: u64,
    render_gen: u64,
    last_input: Option<Instant>,
    waiting: bool,
    at: Option<Instant>,
}

/// Clear IME preedit/focus state whenever `agents_ui` leaves inline reply/broadcast composing mode.
pub(crate) fn clear_ime_if_left_compose(app: &mut App, was_composing: bool) {
    if was_composing && !app.win.agents_ui.composing() {
        crate::app::overlays::clear_ime(app);
    }
}

/// Delay between the first and second Ctrl+C / Ctrl+D on agent restart.
const DOUBLE_EXIT_DELAY: Duration = Duration::from_millis(150);

/// Runtime bookkeeping of the console (lives in `Runtime`).
#[derive(Default)]
pub struct Console {
    risk: HashMap<RiskKey, Option<Risk>>,
    worker: Option<RiskWorker>,
    in_flight: usize,
    scans: HashMap<usize, Scan>,
    launch: HashMap<usize, String>,
    next_refresh: Option<Instant>,
    followups: Vec<(usize, Instant, Vec<u8>)>,
    last_click: Option<(usize, Instant)>,
    cursor_custom: bool,
}

impl Console {
    fn ensure_worker(&mut self) -> &RiskWorker {
        self.worker.get_or_insert_with(|| {
            let (req_tx, req_rx) = channel::<RiskKey>();
            let (res_tx, res_rx) = channel::<(RiskKey, Risk)>();
            let _ = std::thread::Builder::new().name("rift-agent-risk".into()).spawn(move || {
                while let Ok(key) = req_rx.recv() {
                    let risk = classify_command(&key.0, key.1.as_deref());
                    if res_tx.send((key, risk)).is_err() {
                        break;
                    }
                    crate::wake::wake();
                }
            });
            RiskWorker { tx: req_tx, rx: res_rx }
        })
    }

    /// The risk of `cmd` (starts a background check on the bounded worker thread).
    fn risk_for(&mut self, cmd: &str, cwd: Option<&str>) -> Risk {
        let key: RiskKey = (cmd.to_string(), cwd.map(str::to_string));
        match self.risk.get(&key) {
            Some(Some(r)) => return r.clone(),
            Some(None) => return Risk::Pending,
            None => {}
        }
        if self.risk.len() > 64 {
            self.risk.retain(|_, v| v.is_none());
        }
        let sent = self.ensure_worker().tx.send(key.clone()).is_ok();
        if sent {
            self.risk.insert(key, None);
            self.in_flight += 1;
            Risk::Pending
        } else {
            self.worker = None;
            Risk::Risky(vec!["could not be checked".into()])
        }
    }

    /// Collect finished checks; true when any arrived.
    fn poll_jobs(&mut self) -> bool {
        let Some(w) = &self.worker else { return false };
        let mut arrived = false;
        loop {
            match w.rx.try_recv() {
                Ok((key, r)) => {
                    self.risk.insert(key, Some(r));
                    self.in_flight = self.in_flight.saturating_sub(1);
                    arrived = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    for v in self.risk.values_mut() {
                        if v.is_none() {
                            *v = Some(Risk::Risky(vec!["could not be checked".into()]));
                            arrived = true;
                        }
                    }
                    self.in_flight = 0;
                    self.worker = None;
                    break;
                }
            }
        }
        arrived
    }

    pub fn checking(&self) -> bool {
        self.in_flight > 0
    }

    pub(crate) fn schedule_followup(&mut self, uid: usize, at: Instant, bytes: Vec<u8>) {
        self.followups.retain(|(u, _, _)| *u != uid);
        self.followups.push((uid, at, bytes));
    }

    pub(crate) fn next_followup_deadline(&self) -> Option<Instant> {
        self.followups.iter().map(|(_, t, _)| *t).min()
    }

    /// Remember how an agent was started (restart re-runs it).
    pub fn note_launch(&mut self, uid: usize, cmd: &str) {
        let c = cmd.trim();
        if !c.is_empty() {
            self.launch.insert(uid, c.to_string());
        }
    }

    pub fn launch_of(&self, uid: usize) -> Option<&str> {
        self.launch.get(&uid).map(String::as_str)
    }
}

/// Deliver paced follow-up bytes (second Ctrl+C / Ctrl+D for `restart`) once due.
pub(crate) fn tick_followups(app: &mut App, now: Instant) {
    let mut due = Vec::new();
    let mut keep = Vec::new();
    for item in std::mem::take(&mut app.agents_rt.console.followups) {
        if now >= item.1 {
            due.push((item.0, item.2));
        } else {
            keep.push(item);
        }
    }
    app.agents_rt.console.followups = keep;
    for (uid, bytes) in due {
        // Only send the second exit byte if the agent is still running; never send
        // a stray Ctrl+D to the shell after the agent has already exited.
        if app.agents.session(uid).is_some_and(|s| s.state.is_live()) {
            send(app, uid, &bytes);
        }
    }
}

// ───────────────────────────── refreshing the view ─────────────────────────────

/// Called every supervision pass: re-reads the screens of live agents (prompt,
/// metrics), checks commands, and copies review data. Throttled and only while
/// the dock is open.
pub fn refresh(app: &mut App, now: Instant) {
    tick_followups(app, now);
    let arrived = app.agents_rt.console.poll_jobs();
    // Autopilot answers prompts with the dock closed, and any parked window may have its dock open.
    let any_dock_visible = app.win.agents_ui.visible || app.parked.values().any(|w| w.agents_ui.visible);
    let auto = app.win.agents_ui.auto.active();
    if !any_dock_visible && !auto {
        return;
    }
    let due = app.agents_rt.console.next_refresh.is_none_or(|t| now >= t);
    if !due && !arrived {
        return;
    }
    app.agents_rt.console.next_refresh = Some(now + REFRESH_EVERY);

    struct S {
        uid: usize,
        kind: AgentKind,
        state: AgentState,
        cwd: Option<String>,
    }
    let sessions: Vec<S> = app.agents.sessions().iter().map(|s| S { uid: s.pane_uid, kind: s.kind, state: s.state, cwd: s.cwd.clone() }).collect();
    let uids: Vec<usize> = sessions.iter().map(|s| s.uid).collect();
    let mut changed = arrived;

    for s in &sessions {
        let waiting = s.state == AgentState::WaitingForUser;
        let mut parsed: Option<(metrics::Metrics, Option<prompt::ApprovalPrompt>, Vec<String>, bool)> = None;
        if s.state.is_live() {
            let scan = app.agents_rt.console.scans.entry(s.uid).or_default();
            if let Some(wm) = crate::app::window_ops::wm_in(&app.win, &app.parked, s.uid) {
                if let Some(pane) = wm.locate_pane(s.uid).and_then(|(ti, pi)| wm.tabs[ti].pane(pi)) {
                    let bytes = pane.act.bytes;
                    let render_gen = pane.act.render_gen;
                    let dirty = scan.bytes != bytes
                        || scan.render_gen != render_gen
                        || scan.waiting != waiting
                        || (waiting && scan.last_input != pane.act.last_input);
                    let stale = scan.at.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH_EVERY);
                    if (dirty && stale) || scan.at.is_none() {
                        scan.bytes = bytes;
                        scan.render_gen = render_gen;
                        if waiting {
                            scan.last_input = pane.act.last_input;
                        }
                        scan.waiting = waiting;
                        scan.at = Some(now);
                        let lines = screen_lines(&pane.terminal);
                        let m = metrics::parse_screen(Some(s.kind), &lines);
                        let (p, raw) = if waiting {
                            let p = prompt::parse(Some(s.kind), &lines);
                            let raw = if p.is_none() { prompt::raw_tail(&lines, 3) } else { Vec::new() };
                            (p, raw)
                        } else {
                            (None, Vec::new())
                        };
                        let settled = p.as_ref().is_some_and(|p| prompt::at_bottom(&lines, p));
                        parsed = Some((m, p, raw, settled));
                    }
                }
            }
        }
        let turns = app.review.turn_digests(s.uid);
        let files = app.review.files_changed(s.uid);
        let launch = app.agents_rt.console.launch_of(s.uid).map(str::to_string);
        let old_info = app.win.agents_ui.info.get(&s.uid).cloned().unwrap_or_default();
        // Command of the prompt on screen: the fresh parse if there is one, else the last one.
        let cmd = match &parsed {
            Some((_, p, _, _)) => p.as_ref().and_then(|p| p.command.clone()),
            None => old_info.prompt.as_ref().and_then(|p| p.command.clone()),
        };
        let old = old_info;
        let mut info = old.clone();
        if let Some((m, p, raw, settled)) = parsed {
            info.metrics = metrics::merge(&info.metrics, &m);
            info.prompt = p;
            info.raw_tail = raw;
            info.settled = settled;
        }
        if !waiting {
            info.prompt = None;
            info.settled = false;
            info.raw_tail.clear();
        }
        info.risk = match cmd {
            Some(c) if waiting && info.prompt.is_some() => app.agents_rt.console.risk_for(&c, s.cwd.as_deref()),
            _ => Risk::Safe,
        };
        info.turns = turns;
        info.files = files;
        info.launch = launch;
        info.wf = app.workflows.card_info(s.uid, now);
        if info != old {
            changed = true;
        }
        app.win.agents_ui.info.insert(s.uid, info);
    }
    let was_composing = app.win.agents_ui.composing();
    app.win.agents_ui.info.retain(|u, _| uids.contains(u));
    app.agents_rt.console.scans.retain(|u, _| uids.contains(u));
    app.win.agents_ui.ctl.prune(&uids);
    clear_ime_if_left_compose(app, was_composing);
    if auto {
        super::autopilot::evaluate_all(app, now);
    }
    if changed || app.win.agents_ui.auto.any_pending() {
        app.request_redraw();
        for w in app.parked.values() {
            if w.agents_ui.visible {
                if let Some(win) = &w.window {
                    win.request_redraw();
                }
            }
        }
    }
}

// ───────────────────────────── sending bytes ─────────────────────────────

fn encode_opts(app: &App, uid: usize) -> EncodeOpts {
    let mut o = EncodeOpts { shift_enter: app.config.input.shift_enter, option_as_meta: app.config.input.option_as_meta, mac: cfg!(target_os = "macos"), ..EncodeOpts::default() };
    if let Some(p) = app.pane_ref(uid) {
        let t = &p.terminal;
        o.app_cursor = t.app_cursor_keys;
        o.app_keypad = t.app_keypad();
        o.kitty_flags = t.kitty_keyboard_flags();
    }
    o
}

fn send(app: &mut App, uid: usize, bytes: &[u8]) -> bool {
    match app.pane_mut(uid) {
        Some(p) if !bytes.is_empty() => {
            p.write(bytes);
            true
        }
        _ => false,
    }
}

fn toast(app: &mut App, msg: impl Into<String>) {
    app.win.blocks_ui.show_toast(msg);
    app.request_redraw();
}

// ───────────────────────────── actions ─────────────────────────────

/// Why an answer was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The screen moved on: the prompt that was parsed is not the one showing.
    Changed,
    /// The agent's UI cannot be driven from here.
    Unanswerable,
    Gone,
}

/// Full prompt equality check before sending an answer (prevents TOCTOU prompt swaps
/// and cursor-drift keypresses on `Nav::Horizontal` / `Nav::Vertical` menus).
pub(crate) fn prompt_matches(fresh: &prompt::ApprovalPrompt, expected: &prompt::ApprovalPrompt) -> bool {
    fresh.kind == expected.kind
        && fresh.question == expected.question
        && fresh.title == expected.title
        && fresh.subject == expected.subject
        && fresh.command == expected.command
        && fresh.file == expected.file
        && fresh.files == expected.files
        && fresh.files_incomplete == expected.files_incomplete
        && fresh.options == expected.options
        && fresh.selected == expected.selected
}

/// Answer option `option` of prompt `p`, but only if `p` is still what the
/// agent's screen shows (the same check for the dock's keys and for autopilot).
pub(crate) fn send_verified(app: &mut App, uid: usize, p: &prompt::ApprovalPrompt, option: usize, bottom_only: bool) -> Result<(), SendError> {
    let Some(kind) = app.agents.session(uid).map(|s| s.kind) else { return Err(SendError::Gone) };
    let lines = app.pane_ref(uid).map(|pane| screen_lines(&pane.terminal));
    let fresh = lines.as_ref().and_then(|l| prompt::parse(Some(kind), l));
    let Some(fresh) = fresh else {
        if let Some(i) = app.win.agents_ui.info.get_mut(&uid) {
            i.prompt = None;
        }
        return Err(SendError::Changed);
    };
    // `bottom_only` (autopilot): the prompt must also be the live UI at the bottom, not text higher up.
    let placed = !bottom_only || lines.as_ref().is_some_and(|l| prompt::at_bottom(l, &fresh));
    if !placed || !prompt_matches(&fresh, p) {
        if let Some(i) = app.win.agents_ui.info.get_mut(&uid) {
            i.prompt = None;
        }
        return Err(SendError::Changed);
    }
    let Some(keys) = prompt::plan_answer(&fresh, option) else { return Err(SendError::Unanswerable) };
    let bytes = prompt::encode_keys(&keys, &encode_opts(app, uid));
    if !send(app, uid, &bytes) {
        return Err(SendError::Gone);
    }
    if let Some(i) = app.win.agents_ui.info.get_mut(&uid) {
        // Drop the answered prompt at once; the next scan confirms the state.
        i.prompt = None;
        i.raw_tail.clear();
        i.risk = Risk::Safe;
    }
    let was_composing = app.win.agents_ui.composing();
    app.win.agents_ui.ctl.mode = Mode::Browse;
    clear_ime_if_left_compose(app, was_composing);
    app.agents_rt.console.next_refresh = None;
    app.request_redraw();
    Ok(())
}

/// Answer option `option` of agent `uid`'s approval prompt.
pub fn answer(app: &mut App, uid: usize, option: usize) {
    let Some(p) = app.win.agents_ui.info.get(&uid).and_then(|i| i.prompt.clone()) else {
        return toast(app, "No approval prompt to answer");
    };
    // Answering by hand ends any countdown on this card.
    app.win.agents_ui.auto.cancel(uid);
    match send_verified(app, uid, &p, option, false) {
        Ok(()) => {}
        Err(SendError::Changed) => toast(app, "That prompt changed: look again before answering"),
        Err(SendError::Unanswerable) => toast(app, "Cannot answer this prompt from the dock: open the pane"),
        Err(SendError::Gone) => toast(app, "That agent's pane is gone"),
    }
    app.request_redraw();
}

pub fn interrupt(app: &mut App, uid: usize) {
    let b = prompt::interrupt_bytes(&encode_opts(app, uid));
    if !send(app, uid, &b) {
        toast(app, "That agent's pane is gone");
    }
}

pub fn ctrl_c(app: &mut App, uid: usize) {
    let b = prompt::ctrl_c_bytes(&encode_opts(app, uid));
    if !send(app, uid, &b) {
        toast(app, "That agent's pane is gone");
    }
}

/// Type `text` and press Enter in every pane of `uids`.
pub fn send_text(app: &mut App, uids: &[usize], text: &str) {
    let mut sent = 0;
    for &uid in uids {
        let b = prompt::reply_bytes(text, &encode_opts(app, uid));
        if send(app, uid, &b) {
            sent += 1;
        }
    }
    if uids.len() > 1 {
        toast(app, format!("Sent to {sent} agents"));
    }
    app.request_redraw();
}

/// Re-run the agent's launch command in its pane (stopping it first if needed).
pub fn restart(app: &mut App, uid: usize) {
    let Some((kind, live)) = app.agents.session(uid).map(|s| (s.kind, s.state.is_live())) else { return };
    let cmd = app
        .win
        .agents_ui
        .info
        .get(&uid)
        .and_then(|i| i.launch.clone())
        .or_else(|| app.agents_rt.console.launch_of(uid).map(str::to_string))
        .unwrap_or_else(|| super::launch::launch_command(kind));
    if live {
        let opts = encode_opts(app, uid);
        let now = Instant::now();
        match kind.exit_seq() {
            super::ExitSequence::DoubleCtrlC => {
                let one = prompt::ctrl_c_bytes(&opts);
                send(app, uid, &one);
                app.agents_rt.console.schedule_followup(uid, now + DOUBLE_EXIT_DELAY, one);
            }
            super::ExitSequence::DoubleCtrlD => {
                let one = prompt::ctrl_d_bytes(&opts);
                send(app, uid, &one);
                app.agents_rt.console.schedule_followup(uid, now + DOUBLE_EXIT_DELAY, one);
            }
            super::ExitSequence::SlashExit => {
                let quit_bytes = prompt::reply_bytes("/exit", &opts);
                send(app, uid, &quit_bytes);
            }
        }
    }
    runtime::queue_restart(app, uid, cmd);
    toast(app, format!("Restarting {}\u{2026}", kind.name()));
}

/// Close the pane of `uid` (after the dock's confirmation); the pane may be
/// in another window.
pub fn close_pane(app: &mut App, uid: usize) {
    let Some((win, _, _)) = app.locate_pane_global(uid) else {
        return toast(app, "That agent's pane is gone");
    };
    let only = app.wm_of_win(win).is_some_and(|wm| wm.tabs.len() == 1 && wm.tabs[0].panes().len() == 1);
    if only {
        return toast(app, "This is the last pane of its window: close the window instead");
    }
    // Close it inside its own window, leaving that window's focus as it was.
    app.with_window(win, |app| {
        let prev = app.win.wm.active_pane().id;
        if !crate::app::panes::focus_pane_uid(app, uid) {
            return;
        }
        app.win.wm.close_current();
        if prev != uid {
            let _ = crate::app::panes::focus_pane_uid(app, prev);
        }
        crate::app::panes::after_layout_change(app);
    });
    app.win.agents_ui.info.remove(&uid);
}

/// Carry out what the key handler (or a click) decided.
/// Returns false when the key should go on to the terminal.
pub fn apply(app: &mut App, action: Action) -> bool {
    let was_composing = app.win.agents_ui.composing();
    match action {
        Action::None => {}
        Action::Jump(uid) => runtime::jump(app, uid),
        Action::NextAttention => runtime::next_attention(app),
        Action::Blur => app.win.agents_ui.focused = false,
        Action::PassThrough => {
            app.win.agents_ui.focused = false;
            clear_ime_if_left_compose(app, was_composing);
            app.request_redraw();
            return false;
        }
        Action::Answer { uid, option } => answer(app, uid, option),
        Action::Interrupt(uid) => interrupt(app, uid),
        Action::CtrlC(uid) => ctrl_c(app, uid),
        Action::Send { uids, text } => send_text(app, &uids, &text),
        Action::Review(uid) => {
            crate::review::open_pane(app, uid);
            app.win.agents_ui.focused = false;
        }
        Action::Restart(uid) => restart(app, uid),
        Action::Close(uid) => close_pane(app, uid),
        Action::Queue(uid) => {
            crate::workflow::open_queue(app, uid);
            app.win.agents_ui.focused = false;
        }
        Action::Forward(uid) => crate::workflow::forward_feedback(app, uid),
        Action::StopWorkflow(uid) => crate::workflow::stop(app, Some(uid)),
        Action::ToggleDensity => {
            app.win.agents_ui.compact = !app.win.agents_ui.compact;
            app.win.agents_ui.follow = true;
        }
        Action::ToggleAutopilot(uid) => super::autopilot::toggle_agent(app, uid),
        Action::ToggleAutopilotAll => super::autopilot::toggle_global(app),
        Action::AlwaysAllow(uid) => super::autopilot::always_allow(app, uid),
        Action::Notice(msg) => toast(app, msg),
    }
    clear_ime_if_left_compose(app, was_composing);
    app.request_redraw();
    true
}

// ───────────────────────────── keyboard ─────────────────────────────

fn dock_key(event: &KeyEvent, app: &App) -> DockKey {
    let m = app.win.modifiers;
    if m.super_key() || m.alt_key() {
        return DockKey::Chord;
    }
    if m.control_key() {
        return match &event.logical_key {
            Key::Character(s) => s.chars().next().map_or(DockKey::Chord, |c| DockKey::Ctrl(c.to_ascii_lowercase())),
            _ => DockKey::Chord,
        };
    }
    match &event.logical_key {
        Key::Named(NamedKey::ArrowUp) => DockKey::Up,
        Key::Named(NamedKey::ArrowDown) => DockKey::Down,
        Key::Named(NamedKey::ArrowLeft) => DockKey::Left,
        Key::Named(NamedKey::ArrowRight) => DockKey::Right,
        Key::Named(NamedKey::Home) => DockKey::Home,
        Key::Named(NamedKey::End) => DockKey::End,
        Key::Named(NamedKey::Enter) if m.shift_key() => DockKey::ShiftEnter,
        Key::Named(NamedKey::Enter) => DockKey::Enter,
        Key::Named(NamedKey::Escape) => DockKey::Escape,
        Key::Named(NamedKey::Tab) => DockKey::Tab,
        Key::Named(NamedKey::Space) => DockKey::Space,
        Key::Named(NamedKey::Backspace) => DockKey::Backspace,
        Key::Named(NamedKey::Delete) => DockKey::Delete,
        Key::Character(s) => s.chars().next().map_or(DockKey::Chord, DockKey::Char),
        _ => DockKey::Chord,
    }
}

/// Keyboard while the dock has focus. Returns true when the key was consumed.
pub fn handle_key(app: &mut App, event: &KeyEvent) -> bool {
    if !app.win.agents_ui.visible || !app.win.agents_ui.focused {
        return false;
    }
    // Any key stops a running autopilot countdown (and is not acted on): the
    // prompt stays a human question.
    if app.win.agents_ui.auto.cancel_all() {
        app.request_redraw();
        return true;
    }
    let composing = app.win.agents_ui.composing();
    // Cmd+V in the composer pastes into it (not into the terminal behind).
    if composing && app.win.modifiers.super_key() {
        if let Key::Character(s) = &event.logical_key {
            if s.eq_ignore_ascii_case("v") {
                if let Some(text) = crate::window::selection::paste_from_clipboard() {
                    app.win.agents_ui.ctl.insert_text(&text);
                    app.request_redraw();
                }
                return true;
            }
        }
    }
    let key = dock_key(event, app);
    if key == DockKey::Chord || (matches!(key, DockKey::Ctrl(_)) && !composing) {
        return false; // global chords still work
    }
    // Typed text goes in whole (dead keys and compose sequences yield several chars).
    if composing && !app.win.modifiers.control_key() {
        if let Key::Character(s) = &event.logical_key {
            if s.chars().count() > 1 {
                app.win.agents_ui.ctl.insert_text(s);
                app.request_redraw();
                return true;
            }
        }
    }
    let now = Instant::now();
    let action = {
        let ui = &mut app.win.agents_ui;
        let env = DockEnv::new(&app.agents, &ui.info, now);
        ui.ctl.on_key(key, &mut ui.selected, &env)
    };
    app.win.agents_ui.follow = true;
    let handled = apply(app, action);
    clear_ime_if_left_compose(app, composing);
    handled
}

/// IME commit / paste text into the composer. True when consumed.
pub fn insert_text(app: &mut App, text: &str) -> bool {
    if !app.win.agents_ui.composing() {
        return false;
    }
    let ok = app.win.agents_ui.ctl.insert_text(text);
    app.request_redraw();
    ok
}

/// Caret rectangle for the OS candidate window, while composing.
pub fn ime_rect(app: &App) -> Option<(usize, usize, usize, usize)> {
    if !app.win.agents_ui.composing() {
        return None;
    }
    app.win.agents_ui.ime_rect.map(|r| (r.x, r.y, r.w, r.h))
}

// ───────────────────────────── mouse ─────────────────────────────

fn set_cursor(app: &mut App, icon: Option<CursorIcon>) {
    if let Some(icon) = icon {
        app.set_cursor(icon);
    }
    app.agents_rt.console.cursor_custom = icon.is_some();
}

fn pointer_in_dock(app: &App) -> bool {
    dock_rect(app).is_some_and(|d| d.contains(app.win.cursor_x, app.win.cursor_y) || ui::edge_zone(d).contains(app.win.cursor_x, app.win.cursor_y))
}

fn clickable(h: &Hit) -> bool {
    !matches!(h, Hit::MenuDismiss | Hit::Edge)
}

pub fn on_cursor_moved(app: &mut App) -> bool {
    let Some(dock) = dock_rect(app) else { return false };
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    if app.win.agents_ui.resizing {
        let cols = ui::cols_for_drag(x, dock.x, app.win.renderer.cell_width());
        if cols != app.config.agents.dock_cols {
            app.config.agents.dock_cols = cols;
            crate::app::shortcuts::resize_from_window(app);
            app.request_redraw();
        }
        return true;
    }
    let inside = pointer_in_dock(app);
    let hit = if inside && !app.win.mouse_pressed { app.win.agents_ui.hit_at(x, y) } else { None };
    if hit != app.win.agents_ui.hover {
        app.win.agents_ui.hover = hit.clone();
        app.request_redraw();
    }
    match &hit {
        Some(Hit::Edge) => set_cursor(app, Some(CursorIcon::ColResize)),
        Some(h) if clickable(h) => set_cursor(app, Some(CursorIcon::Pointer)),
        _ if app.agents_rt.console.cursor_custom => {
            set_cursor(app, Some(CursorIcon::Default));
            app.agents_rt.console.cursor_custom = false;
        }
        _ => {}
    }
    inside && !app.win.mouse_pressed
}

/// Run a menu item or confirmation through the state machine.
fn run_item(app: &mut App, item: MenuItem, uid: usize) -> bool {
    let was_composing = app.win.agents_ui.composing();
    let now = Instant::now();
    let action = {
        let ui = &mut app.win.agents_ui;
        let env = DockEnv::new(&app.agents, &ui.info, now);
        ui.ctl.run_item(item, uid, &mut ui.selected, &env)
    };
    let handled = apply(app, action);
    clear_ime_if_left_compose(app, was_composing);
    handled
}

fn press_key(app: &mut App, key: DockKey) -> bool {
    let was_composing = app.win.agents_ui.composing();
    let now = Instant::now();
    let action = {
        let ui = &mut app.win.agents_ui;
        let env = DockEnv::new(&app.agents, &ui.info, now);
        ui.ctl.on_key(key, &mut ui.selected, &env)
    };
    let handled = apply(app, action);
    clear_ime_if_left_compose(app, was_composing);
    handled
}

pub fn on_mouse_press(app: &mut App) -> bool {
    let was_composing = app.win.agents_ui.composing();
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    if !app.win.agents_ui.visible || !pointer_in_dock(app) {
        if app.win.agents_ui.focused {
            app.win.agents_ui.focused = false;
            clear_ime_if_left_compose(app, was_composing);
            app.request_redraw();
        }
        return false;
    }
    app.win.agents_ui.focused = true;
    let hit = app.win.agents_ui.hit_at(x, y);
    let now = Instant::now();
    match hit {
        Some(Hit::Edge) => app.win.agents_ui.resizing = true,
        Some(Hit::Card(uid)) => {
            app.win.agents_ui.selected = Some(uid);
            app.win.agents_ui.follow = true;
            if app.win.modifiers.super_key() {
                app.win.agents_ui.ctl.toggle_mark(uid);
            } else if app.agents_rt.console.last_click.is_some_and(|(u, t)| u == uid && now.saturating_duration_since(t) <= DOUBLE_CLICK) {
                app.agents_rt.console.last_click = None;
                runtime::jump(app, uid);
            } else {
                app.agents_rt.console.last_click = Some((uid, now));
            }
        }
        Some(Hit::Mark(uid)) => {
            app.win.agents_ui.selected = Some(uid);
            app.win.agents_ui.ctl.toggle_mark(uid);
        }
        Some(Hit::Autopilot(uid)) => {
            app.win.agents_ui.selected = Some(uid);
            super::autopilot::click_card(app, uid);
        }
        Some(Hit::AutopilotAll) => super::autopilot::toggle_global(app),
        Some(Hit::Answer { uid, option }) => {
            app.win.agents_ui.selected = Some(uid);
            let action = {
                let ui = &mut app.win.agents_ui;
                let env = DockEnv::new(&app.agents, &ui.info, now);
                ui.ctl.click_answer(uid, option, &env)
            };
            apply(app, action);
        }
        Some(Hit::Interrupt(uid)) => {
            run_item(app, MenuItem::Interrupt, uid);
        }
        Some(Hit::Reply(uid)) => {
            run_item(app, MenuItem::Reply, uid);
        }
        Some(Hit::Review(uid)) => {
            run_item(app, MenuItem::Review, uid);
        }
        Some(Hit::Restart(uid)) => {
            run_item(app, MenuItem::Restart, uid);
        }
        Some(Hit::Close(uid)) => {
            run_item(app, MenuItem::Close, uid);
        }
        Some(Hit::More(uid)) => {
            app.win.agents_ui.selected = Some(uid);
            app.win.agents_ui.ctl.open_menu(uid);
        }
        Some(Hit::Menu { uid, item }) => {
            run_item(app, item, uid);
        }
        Some(Hit::MenuDismiss) => app.win.agents_ui.ctl.mode = Mode::Browse,
        Some(Hit::Turn { uid, id }) => {
            app.win.agents_ui.selected = Some(uid);
            app.review.open_turn(uid, id);
            app.win.agents_ui.focused = false;
        }
        Some(Hit::Queue(uid)) => {
            app.win.agents_ui.selected = Some(uid);
            crate::workflow::open_queue(app, uid);
            app.win.agents_ui.focused = false;
        }
        Some(Hit::Confirm(yes)) => {
            press_key(app, if yes { DockKey::Enter } else { DockKey::Escape });
        }
        Some(Hit::SendReply) => {
            press_key(app, DockKey::Enter);
        }
        Some(Hit::CancelReply) => {
            press_key(app, DockKey::Escape);
        }
        Some(Hit::NewAgent) => {
            crate::app::overlays::open_command_palette(app);
            app.win.command_palette.set_query("agent ");
        }
        Some(Hit::Hooks) => crate::tools::url_detect::open_url(HOOKS_URL),
        Some(Hit::Density) => {
            app.win.agents_ui.compact = !app.win.agents_ui.compact;
            app.win.agents_ui.follow = true;
        }
        None => {}
    }
    clear_ime_if_left_compose(app, was_composing);
    app.request_redraw();
    true
}

/// Right click on a card opens its context menu.
pub fn on_right_press(app: &mut App) -> bool {
    let was_composing = app.win.agents_ui.composing();
    if !app.win.agents_ui.visible || !pointer_in_dock(app) {
        return false;
    }
    let uid = match app.win.agents_ui.hit_at(app.win.cursor_x, app.win.cursor_y) {
        Some(Hit::Card(u) | Hit::Mark(u) | Hit::Interrupt(u) | Hit::Reply(u) | Hit::Review(u) | Hit::Restart(u) | Hit::Close(u) | Hit::More(u) | Hit::Queue(u) | Hit::Autopilot(u)) => Some(u),
        Some(Hit::Answer { uid, .. } | Hit::Turn { uid, .. }) => Some(uid),
        _ => None,
    };
    if let Some(uid) = uid {
        app.win.agents_ui.focused = true;
        app.win.agents_ui.selected = Some(uid);
        app.win.agents_ui.ctl.open_menu(uid);
    }
    clear_ime_if_left_compose(app, was_composing);
    app.request_redraw();
    true
}

/// End of an edge drag: remember the width.
pub fn on_mouse_release(app: &mut App) -> bool {
    if !app.win.agents_ui.resizing {
        return false;
    }
    app.win.agents_ui.resizing = false;
    crate::config::toml::save_config(&app.config);
    app.request_redraw();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_uses_preview_then_accept_rules() {
        assert_eq!(classify_command("cargo test --bin rift", None), Risk::Safe);
        assert_eq!(classify_command("ls -la", None), Risk::Safe);
        assert_eq!(classify_command("", None), Risk::Safe);
        let r = classify_command("rm -rf /", None);
        assert!(matches!(r, Risk::Critical(ref v) if !v.is_empty()), "{r:?}");
        let r = classify_command("sudo rm -rf /var/tmp/build", None);
        assert!(r.is_flagged(), "{r:?}");
    }

    #[test]
    fn risk_checks_run_in_the_background_and_are_cached() {
        let mut c = Console::default();
        assert_eq!(c.risk_for("rm -rf /", None), Risk::Pending);
        assert!(c.checking());
        let t = Instant::now();
        while c.checking() {
            c.poll_jobs();
            assert!(t.elapsed() < Duration::from_secs(10), "check never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(c.risk_for("rm -rf /", None), Risk::Critical(_)));
        assert!(!c.checking(), "second lookup is a cache hit");
        // A different working directory is a different question.
        assert_eq!(c.risk_for("rm -rf /", Some("/tmp")), Risk::Pending);
    }

    #[test]
    fn launch_commands_are_remembered() {
        let mut c = Console::default();
        assert_eq!(c.launch_of(1), None);
        c.note_launch(1, "  claude --resume \n");
        assert_eq!(c.launch_of(1), Some("claude --resume"));
        c.note_launch(1, "  ");
        assert_eq!(c.launch_of(1), Some("claude --resume"), "blank text does not erase it");
    }

    #[test]
    fn only_dock_hits_are_clickable() {
        assert!(clickable(&Hit::Card(1)) && clickable(&Hit::NewAgent));
        assert!(!clickable(&Hit::Edge) && !clickable(&Hit::MenuDismiss));
    }

    #[test]
    fn toctou_prompt_matches_requires_full_equality() {
        let lines: Vec<String> = prompt::fixtures::CLAUDE_BASH.lines().map(str::to_string).collect();
        let base = prompt::parse(Some(AgentKind::ClaudeCode), &lines).unwrap();
        assert!(prompt_matches(&base, &base));

        let mut swapped_cmd = base.clone();
        swapped_cmd.command = Some("rm -rf ~".into());
        assert!(!prompt_matches(&swapped_cmd, &base), "different command with same question/options must fail");

        let mut moved_sel = base.clone();
        moved_sel.selected = Some(1);
        assert!(!prompt_matches(&moved_sel, &base), "cursor drift must fail verification");

        let mut swapped_files = base.clone();
        swapped_files.files = vec!["src/a.rs".into(), ".env".into()];
        assert!(!prompt_matches(&swapped_files, &base), "different files list must fail");

        let mut swapped_subj = base.clone();
        swapped_subj.subject = vec!["other_mcp_tool".into()];
        assert!(!prompt_matches(&swapped_subj, &base), "different subject must fail");
    }
}
