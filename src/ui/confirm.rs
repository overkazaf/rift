//! Generic confirmation modal (kit-styled) with a queue of requests.
//!
//! Used for the one-time cloud-AI consent, multi-line paste protection and
//! SSH host-key trust. Each request carries a [`ConfirmAction`] that
//! [`resolve`] applies once the user picks a button (or cancels).

use std::time::{Duration, Instant};

use crate::app::App;
use crate::ui::kit::{ButtonKind, ButtonState, Ctx, PanelSpec, Rect, Tokens, Tone};

pub enum ConfirmAction {
    /// One answer per button (see `PromptPlan::options`). Esc leaves the decision open.
    AiConsent(Vec<crate::ai::consent::ConsentOption>),
    /// Buttons: Paste / Cancel.
    Paste { text: String, bracketed: bool },
    /// Buttons: Trust & connect / Cancel. Dropping the sender refuses.
    SshHostKey { reply: Option<tokio::sync::oneshot::Sender<bool>> },
    /// An MCP client asked to run a command; buttons are laid out by
    /// `mcp::host::modal_spec` (`run_index` says which one runs it).
    McpRun(Box<crate::mcp::host::PendingRun>),
    /// Change Review: buttons Revert / Cancel.
    ReviewRevert(Box<crate::review::RevertPlan>),
    /// Workflows: merge a candidate (Merge / Cancel), discard candidates
    /// (Remove / Cancel) or a notice (OK).
    Workflow(Box<crate::workflow::WfConfirm>),
    /// Autopilot policy: trust a repo's policy / add an "always allow" rule
    /// (button 0 = yes).
    Policy(Box<crate::agents::autopilot::PolicyConfirm>),
    /// Close a window that still runs processes. Buttons: Close / Cancel.
    CloseWindow { win: crate::app::windows::WinId, save_if_last: bool },
    /// Close a tab (when a pane in the tab still has a running job/agent).
    CloseTab { idx: usize },
    /// Close a split pane that still has a running job/agent.
    ClosePane { tab: usize, pane: usize },
    /// Quit the whole application when one or more windows still have running
    /// foreground jobs / SSH sessions. Buttons: Quit rift / Cancel.
    Quit,
    /// Update offer / version pick (see `update::ui::resolve_confirm`).
    Upgrade(crate::update::ui::UpgradeConfirm),
}

pub struct ConfirmRequest {
    pub title: String,
    pub badge: Option<(String, Tone)>,
    pub lines: Vec<String>,
    pub buttons: Vec<String>,
    /// Index selected initially (the safe choice for risky prompts).
    pub default_sel: usize,
    /// Button index chosen by Esc; `None` = dismiss without deciding.
    pub esc_choice: Option<usize>,
    pub tone: Tone,
    pub action: ConfirmAction,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfirmKey {
    Left,
    Right,
    ShiftTab,
    ScrollUp,
    ScrollDown,
    Enter,
    Escape,
    /// `1`..`9` selects (and confirms) that button (subject to `ENTER_GUARD`).
    Digit(usize),
}

#[derive(Default)]
pub struct ConfirmModal {
    queue: std::collections::VecDeque<ConfirmRequest>,
    sel: usize,
    shown_at: Option<Instant>,
    /// Button rectangles from the last render (for mouse hit-testing).
    rects: Vec<Rect>,
    /// Panel rectangle from the last render (for backdrop hit-testing).
    panel_rect: Rect,
    /// Hovered button index (for hover visuals & pointer cursor).
    hovered: Option<usize>,
    /// Currently pressed button index (for active visuals).
    pressed: Option<usize>,
    /// Scroll offset (in wrapped lines) when body exceeds available height.
    scroll: usize,
}

/// Enter within this window after a modal appears is ignored, so a keystroke
/// the user was already making cannot answer a prompt they never saw.
const ENTER_GUARD: Duration = Duration::from_millis(400);

impl ConfirmModal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn visible(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Whether the currently active or any queued confirmation request matches `pred`.
    #[allow(dead_code)]
    pub fn has_action(&self, pred: impl Fn(&ConfirmAction) -> bool) -> bool {
        self.queue.iter().any(|r| pred(&r.action))
    }

    pub fn push(&mut self, req: ConfirmRequest) {
        let first = self.queue.is_empty();
        self.queue.push_back(req);
        if first {
            self.begin();
        }
    }

    /// Prune queued/active requests that fail `keep` (e.g. expired or abandoned
    /// MCP approvals). Returns `true` if any request was removed.
    pub fn retain(&mut self, mut keep: impl FnMut(&ConfirmRequest) -> bool) -> bool {
        let before = self.queue.len();
        if before == 0 {
            return false;
        }
        let front_kept = self.queue.front().is_some_and(&mut keep);
        let mut idx = 0usize;
        self.queue.retain(|r| {
            let k = if idx == 0 { front_kept } else { keep(r) };
            idx += 1;
            k
        });
        let removed = self.queue.len() != before;
        if !front_kept {
            if self.queue.is_empty() {
                self.shown_at = None;
                self.rects.clear();
                self.hovered = None;
                self.pressed = None;
                self.scroll = 0;
            } else {
                self.begin();
            }
        }
        removed
    }

    fn begin(&mut self) {
        self.sel = self.queue.front().map_or(0, |r| r.default_sel.min(r.buttons.len().saturating_sub(1)));
        self.shown_at = Some(Instant::now());
        self.rects.clear();
        self.hovered = None;
        self.pressed = None;
        self.scroll = 0;
    }

    /// Last rendered panel rectangle (for accurate backdrop hit-testing).
    pub fn panel_rect(&self) -> Rect {
        self.panel_rect
    }

    /// Update hovered button from mouse position. Returns `(changed, over_button)`.
    pub fn handle_mouse_move(&mut self, x: usize, y: usize) -> (bool, bool) {
        let next = self.rects.iter().position(|r| r.contains(x, y));
        let changed = next != self.hovered;
        self.hovered = next;
        (changed, next.is_some())
    }

    /// Record mouse press on a button for active visual feedback.
    pub fn handle_mouse_down(&mut self, x: usize, y: usize) -> bool {
        let next = self.rects.iter().position(|r| r.contains(x, y));
        let changed = next != self.pressed;
        self.pressed = next;
        changed
    }

    /// Complete a button press on mouse release: confirms only if released on
    /// the same button that was pressed down.
    pub fn handle_mouse_up(&mut self, x: usize, y: usize) -> Option<(ConfirmRequest, Option<usize>)> {
        let pressed = self.pressed.take()?;
        let released = self.rects.iter().position(|r| r.contains(x, y))?;
        if released != pressed {
            return None;
        }
        self.sel = released;
        self.finish(Some(released))
    }

    /// Scroll long modal body text with the mouse wheel (`delta_lines > 0` scrolls up).
    pub fn handle_wheel(&mut self, delta_lines: i32) {
        if !self.visible() || delta_lines == 0 {
            return;
        }
        if delta_lines > 0 {
            self.scroll = self.scroll.saturating_sub(delta_lines as usize);
        } else {
            self.scroll = self.scroll.saturating_add(delta_lines.unsigned_abs() as usize);
        }
    }

    /// Feed a key. Returns `Some((request, choice))` when the front request
    /// was answered; `choice` is `None` for a dismissal.
    pub fn handle_key(&mut self, key: ConfirmKey) -> Option<(ConfirmRequest, Option<usize>)> {
        let n = self.queue.front()?.buttons.len();
        if n == 0 {
            return self.finish(None);
        }
        let choice = match key {
            ConfirmKey::Left | ConfirmKey::ShiftTab => {
                self.sel = if self.sel == 0 { n - 1 } else { self.sel - 1 };
                return None;
            }
            ConfirmKey::Right => {
                self.sel = (self.sel + 1) % n;
                return None;
            }
            ConfirmKey::ScrollUp => {
                self.scroll = self.scroll.saturating_sub(1);
                return None;
            }
            ConfirmKey::ScrollDown => {
                self.scroll = self.scroll.saturating_add(1);
                return None;
            }
            ConfirmKey::Enter => {
                if self.shown_at.is_some_and(|t| t.elapsed() < ENTER_GUARD) {
                    return None;
                }
                Some(self.sel)
            }
            ConfirmKey::Escape => self.queue.front()?.esc_choice,
            ConfirmKey::Digit(d) if d >= 1 && d <= n => {
                if self.shown_at.is_some_and(|t| t.elapsed() < ENTER_GUARD) {
                    return None;
                }
                Some(d - 1)
            }
            ConfirmKey::Digit(_) => return None,
        };
        self.finish(choice)
    }

    /// Mouse press at (x, y); returns like [`handle_key`](Self::handle_key).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn click(&mut self, x: usize, y: usize) -> Option<(ConfirmRequest, Option<usize>)> {
        let i = self.rects.iter().position(|r| r.contains(x, y))?;
        self.sel = i;
        self.pressed = None;
        self.finish(Some(i))
    }

    fn finish(&mut self, choice: Option<usize>) -> Option<(ConfirmRequest, Option<usize>)> {
        let req = self.queue.pop_front()?;
        if !self.queue.is_empty() {
            self.begin();
        }
        Some((req, choice))
    }

    pub fn render(
        &mut self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut crate::renderer::font::FontManager,
        theme: &crate::config::Theme,
    ) {
        let Some(req) = self.queue.front() else { return };
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(0.7);

        let cols = 76usize.min((width / tk.cw.max(1)).saturating_sub(8)).max(24);
        let wrapped: Vec<String> = req.lines.iter().flat_map(|l| wrap(l, cols.saturating_sub(2))).collect();
        let single_btn = req.buttons.len() <= 1;
        let hints: &[(&str, &str)] = if single_btn {
            &[("Enter", "confirm"), ("Esc", "close")]
        } else {
            &[("\u{2190}/\u{2192}", "select"), ("Enter", "confirm"), ("1-9", "choose"), ("Esc", "cancel")]
        };
        let want_h = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + wrapped.len() * tk.row_h + tk.sp.lg + tk.button_h;
        let rect = cx.centered_cols(cols, want_h);
        self.panel_rect = rect;
        let mut spec = PanelSpec::new(&req.title).edge(req.tone).hints(hints).no_close();
        if let Some((b, t)) = &req.badge {
            spec = spec.badge(b, *t);
        }
        let body = cx.panel(rect, &spec);

        // Reserve space for the bottom button row so body text can NEVER paint over buttons.
        let by = body.bottom().saturating_sub(tk.button_h);
        let text_bottom = by.saturating_sub(tk.sp.sm);
        let text_h = text_bottom.saturating_sub(body.y);
        let vis_lines = text_h / tk.row_h.max(1);
        let overflowing = wrapped.len() > vis_lines;
        let max_scroll = wrapped.len().saturating_sub(vis_lines);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
        let sb_pad = if overflowing { tk.sp.sm } else { 0 };
        let text_w = body.w.saturating_sub(sb_pad);
        let mut y = body.y;
        let shown: Vec<&String> = wrapped.iter().skip(self.scroll).take(vis_lines).collect();
        let more_below = self.scroll + shown.len() < wrapped.len();
        for (i, l) in shown.iter().enumerate() {
            if y + tk.row_h > text_bottom {
                break;
            }
            if more_below && i + 1 == shown.len() {
                let cols_avail = cx.cols(text_w);
                let mut truncated = crate::ui::kit::ellipsize(l, cols_avail.saturating_sub(1));
                if !truncated.ends_with('\u{2026}') {
                    truncated.push('\u{2026}');
                }
                cx.line_fit(body.x, y, text_w, &truncated, tk.text);
            } else {
                cx.line_fit(body.x, y, text_w, l, tk.text);
            }
            y += tk.row_h;
        }
        if overflowing && vis_lines > 0 {
            let text_rect = Rect::new(body.x, body.y, body.w, text_h);
            cx.scrollbar(text_rect, wrapped.len(), vis_lines, self.scroll);
        }

        // Buttons, right-aligned along the bottom of the body, clamped to fit `body.w`.
        let n_btns = req.buttons.len();
        let gaps = tk.sp.md * n_btns.saturating_sub(1);
        let natural: Vec<usize> = req.buttons.iter().map(|b| cx.button_w(b)).collect();
        let natural_sum: usize = natural.iter().sum();
        let widths: Vec<usize> = if natural_sum + gaps <= body.w || n_btns == 0 {
            natural
        } else {
            let avail = body.w.saturating_sub(gaps);
            let each = (avail / n_btns).max(1);
            natural.into_iter().map(|w| w.min(each)).collect()
        };
        let total: usize = widths.iter().sum::<usize>() + gaps;
        let mut x = body.right().saturating_sub(total).max(body.x);
        let mut rects = Vec::with_capacity(n_btns);
        for (i, (label, w)) in req.buttons.iter().zip(widths).enumerate() {
            let max_w = body.right().saturating_sub(x);
            let w = w.min(max_w);
            let r = Rect::new(x, by, w, tk.button_h);
            let focused = i == self.sel;
            let kind = match (focused, req.tone) {
                (true, Tone::Danger) => ButtonKind::Danger,
                (true, _) => ButtonKind::Primary,
                _ => ButtonKind::Secondary,
            };
            let state = if self.pressed == Some(i) {
                ButtonState::Active
            } else if focused {
                ButtonState::Focused
            } else if self.hovered == Some(i) {
                ButtonState::Hover
            } else {
                ButtonState::Normal
            };
            cx.button(r, label, kind, state);
            rects.push(r);
            x = x.saturating_add(w + tk.sp.md);
        }
        self.rects = rects;
    }
}

/// Greedy word wrap to `max` terminal cell columns (CJK/emoji width-aware;
/// overlong tokens are split on character boundaries).
pub fn wrap(s: &str, max: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let max = max.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_cols = 0usize;
    for word in s.split_whitespace() {
        let mut rem = word;
        let mut rem_cols: usize = rem.chars().map(|c| c.width().unwrap_or(0)).sum();
        while rem_cols > max {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
                cur_cols = 0;
            }
            let mut take_bytes = 0usize;
            let mut cols = 0usize;
            for (bi, c) in rem.char_indices() {
                let w = c.width().unwrap_or(0);
                if cols + w > max && take_bytes > 0 {
                    break;
                }
                cols += w;
                take_bytes = bi + c.len_utf8();
            }
            if take_bytes == 0 {
                break;
            }
            out.push(rem[..take_bytes].to_string());
            rem = &rem[take_bytes..];
            rem_cols = rem.chars().map(|c| c.width().unwrap_or(0)).sum();
        }
        let need = if cur.is_empty() { rem_cols } else { cur_cols + 1 + rem_cols };
        if need > max && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur_cols = 0;
        }
        if !cur.is_empty() {
            cur.push(' ');
            cur_cols += 1;
        }
        cur.push_str(rem);
        cur_cols += rem_cols;
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

// ---- request builders ------------------------------------------------------

pub fn show_ai_consent(app: &mut App, plan: crate::ai::consent::PromptPlan) {
    let (opts, default_sel) = plan.options();
    let mut lines = Vec::new();
    if let Some(l) = &plan.local {
        lines.push(format!("Use local model ({}) \u{2014} nothing leaves this machine", l.model));
        lines.push(format!("Rift found {} serving it on this computer ({}).", l.server, l.api_url));
    }
    if let Some(c) = &plan.env {
        lines.push(format!("Rift found ${}.", c.var));
        lines.push(format!(
            "\"Enable\"/\"Enable cloud\" uses provider {}: terminal output you send (and, with auto-fix, the output of failed commands) will go to {}.",
            c.provider,
            c.host()
        ));
    }
    if plan.local.is_none() {
        lines.push("\"Local only\" uses Ollama on this machine and sends nothing off-device.".into());
    }
    lines.push("\"Not now\" disables AI; change it later in config.toml ([ai] consent).".into());
    let private = plan.local.is_some();
    app.win.confirm.push(ConfirmRequest {
        title: "Enable AI features?".into(),
        badge: Some(if private { ("LOCAL FIRST".into(), Tone::Success) } else { ("PRIVACY".into(), Tone::Warning) }),
        lines,
        buttons: opts.iter().map(|(label, _)| label.to_string()).collect(),
        default_sel,
        esc_choice: None,
        tone: if private { Tone::Accent } else { Tone::Warning },
        action: ConfirmAction::AiConsent(opts.into_iter().map(|(_, o)| o).collect()),
    });
}

/// Privacy Report: today's outbound total and the latest requests (time,
/// feature, provider, bytes, redactions). Never shows prompt or answer text.
pub fn show_privacy_report(app: &mut App) {
    use crate::ai::local::usage;
    let day = usage::today();
    let mut lines = vec![
        usage::footer_text(day),
        format!(
            "Local: {} request{} ({}) stayed on this machine.",
            day.local_reqs,
            if day.local_reqs == 1 { "" } else { "s" },
            usage::format_bytes(day.local_bytes)
        ),
        String::new(),
    ];
    lines.extend(privacy_rows(&usage::recent(12)));
    app.win.confirm.push(ConfirmRequest {
        title: "AI Privacy Report".into(),
        badge: Some((if day.cloud_reqs == 0 { "0 B SENT" } else { "CLOUD USED" }.into(), if day.cloud_reqs == 0 { Tone::Success } else { Tone::Warning })),
        lines,
        buttons: vec!["Close".into()],
        default_sel: 0,
        esc_choice: Some(0),
        tone: Tone::Neutral,
        action: ConfirmAction::SshHostKey { reply: None }, // no-op on close
    });
}

/// One line per request, newest first: `14:02:11 auto-fix  ollama/llama3.2  local 1.2 KB  0 redacted`.
pub fn privacy_rows(entries: &[crate::ai::local::usage::Entry]) -> Vec<String> {
    use crate::ai::local::usage;
    if entries.is_empty() {
        return vec!["No AI requests yet this session.".into()];
    }
    entries
        .iter()
        .map(|e| {
            let model: String = e.model.chars().take(14).collect();
            let provider = if e.provider == "openai-compatible-local" { "oai-local" } else { e.provider.as_str() };
            format!(
                "{} {} {}/{} {} {} {} redacted",
                usage::clock(e.ts),
                e.feature.label(),
                provider,
                model,
                if e.cloud { "CLOUD" } else { "local" },
                usage::format_bytes(e.bytes),
                e.redactions
            )
        })
        .collect()
}

pub fn show_paste_confirm(app: &mut App, text: String, bracketed: bool) {
    let n = text.lines().count().max(1);
    let preview: String = text.lines().next().unwrap_or("").chars().take(60).collect();
    app.win.confirm.push(ConfirmRequest {
        title: format!("Paste {n} line{}?", if n == 1 { "" } else { "s" }),
        badge: None,
        lines: vec![
            "The shell is not in bracketed-paste mode, so each line will run as soon as it is pasted.".into(),
            format!("First line: {preview}"),
        ],
        buttons: vec!["Paste".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Warning,
        action: ConfirmAction::Paste { text, bracketed },
    });
}

/// A one-button, loud notice (e.g. SSH host key mismatch).
pub fn show_notice(app: &mut App, title: &str, msg: &str) {
    app.win.confirm.push(ConfirmRequest {
        title: title.into(),
        badge: Some(("DANGER".into(), Tone::Danger)),
        lines: vec![msg.into()],
        buttons: vec!["OK".into()],
        default_sel: 0,
        esc_choice: Some(0),
        tone: Tone::Danger,
        action: ConfirmAction::SshHostKey { reply: None },
    });
}

pub fn show_ssh_host_key(app: &mut App, p: crate::network::ssh::session::HostKeyPrompt) {
    let mut lines = vec![
        format!("The authenticity of host {}:{} can't be established.", p.host, p.port),
        format!("{} key fingerprint:", p.key_type),
        p.fingerprint.clone(),
    ];
    if p.other_keys_known {
        lines.push("known_hosts has other key types for this host; verify this one out of band.".into());
    }
    lines.push("Trusting adds it to ~/.ssh/known_hosts and connects.".into());
    app.win.confirm.push(ConfirmRequest {
        title: "Unknown SSH host".into(),
        badge: Some(("VERIFY".into(), Tone::Warning)),
        lines,
        buttons: vec!["Trust & connect".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Warning,
        action: ConfirmAction::SshHostKey { reply: Some(p.reply) },
    });
}

/// "Close window with 2 running processes?" (the default button keeps the window).
pub fn show_close_window(app: &mut App, win: crate::app::windows::WinId, running: usize, save_if_last: bool) {
    app.win.confirm.push(ConfirmRequest {
        title: crate::app::window_ops::close_prompt(running),
        badge: Some(("RUNNING".into(), Tone::Warning)),
        lines: vec![
            "Closing the window ends its shells and everything running in them.".into(),
        ],
        buttons: vec!["Close window".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Warning,
        action: ConfirmAction::CloseWindow { win, save_if_last },
    });
}

/// "Quit rift with N running processes?" confirmation for multi-window Cmd+Q /
/// Quit menu item. Cancel is the default so a reflexive Enter keeps work alive.
#[allow(dead_code)]
pub fn show_quit(app: &mut App, running: usize, windows: usize) {
    let proc_word = if running == 1 { "process" } else { "processes" };
    let win_detail = if windows > 1 {
        format!(" across {windows} windows")
    } else {
        String::new()
    };
    app.win.confirm.push(ConfirmRequest {
        title: format!("Quit rift with {running} running {proc_word}?"),
        badge: Some(("RUNNING".into(), Tone::Warning)),
        lines: vec![
            format!("Quitting ends all open shells and running jobs{win_detail}. Your window layout will be saved."),
        ],
        buttons: vec!["Quit rift".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Warning,
        action: ConfirmAction::Quit,
    });
}

/// Guard before closing a split pane that still runs a process or agent.
pub fn show_close_pane(app: &mut App, tab: usize, pane: usize) {
    app.win.confirm.push(ConfirmRequest {
        title: "Close pane with running process?".into(),
        badge: Some(("RUNNING".into(), Tone::Warning)),
        lines: vec!["Closing this pane ends the running process or agent inside it.".into()],
        buttons: vec!["Close pane".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Warning,
        action: ConfirmAction::ClosePane { tab, pane },
    });
}

/// Mis-click guard for the tab bar's ✕ / middle click: ask before closing
/// (Cancel is the default, so a reflexive Enter keeps the tab).
pub fn show_close_tab(app: &mut App, idx: usize) {
    if app.win.wm.tab_count() <= 1 {
        return; // the last tab never closes from the tab bar
    }
    let title = app.win.wm.tabs.get(idx).map(|t| t.display_title().to_string()).unwrap_or_else(|| "tab".into());
    app.win.confirm.push(ConfirmRequest {
        title: format!("Close \u{201c}{title}\u{201d}?"),
        badge: None,
        lines: vec!["The tab's panes and everything running in them close with it.".into()],
        buttons: vec!["Close tab".into(), "Cancel".into()],
        default_sel: 1,
        esc_choice: Some(1),
        tone: Tone::Neutral,
        action: ConfirmAction::CloseTab { idx },
    });
}

/// Apply the user's answer to `req`.
pub fn resolve(app: &mut App, req: ConfirmRequest, choice: Option<usize>) {
    use crate::ai::consent::{self, Consent};
    match req.action {
        ConfirmAction::AiConsent(opts) => match choice.and_then(|i| opts.get(i)) {
            Some(consent::ConsentOption::Cloud(env)) => consent::apply(app, Consent::Cloud, Some(env), None),
            Some(consent::ConsentOption::Local(l)) => consent::apply(app, Consent::Local, None, l.as_ref()),
            Some(consent::ConsentOption::Declined) => consent::apply(app, Consent::Declined, None, None),
            None => {}
        },
        ConfirmAction::Paste { text, bracketed } => {
            if choice == Some(0) {
                crate::app::mouse::write_paste(app, &text, bracketed);
            }
        }
        ConfirmAction::McpRun(run) => crate::mcp::host::finish_run(app, run, choice),
        ConfirmAction::ReviewRevert(plan) => crate::review::finish_revert(app, *plan, choice),
        ConfirmAction::Workflow(wf) => crate::workflow::resolve_confirm(app, *wf, choice),
        ConfirmAction::Policy(c) => crate::agents::autopilot::resolve_confirm(app, *c, choice),
        ConfirmAction::CloseWindow { win, save_if_last } => {
            if choice == Some(0) {
                // Already confirmed: skip the process check.
                crate::app::window_ops::request_close(app, win, false, save_if_last);
            }
        }
        ConfirmAction::CloseTab { idx } => {
            if choice == Some(0) {
                crate::app::tabs::close_tab(app, idx);
            }
        }
        ConfirmAction::ClosePane { tab, pane } => {
            if choice == Some(0) {
                crate::app::window_ops::force_close_pane(app, tab, pane);
            }
        }
        ConfirmAction::Quit => {
            if choice == Some(0) {
                // Save the full multi-window session before closing any window,
                // then queue every window for immediate close so `flush_closes`
                // exits the event loop cleanly without re-prompting.
                crate::app::window_ops::save_all(app);
                let ids = app.windows.ids().to_vec();
                for id in ids {
                    crate::app::window_ops::request_close(app, id, false, false);
                }
            }
        }
        ConfirmAction::Upgrade(c) => crate::update::ui::resolve_confirm(app, c, choice),
        ConfirmAction::SshHostKey { mut reply } => {
            if let Some(tx) = reply.take() {
                let _ = tx.send(choice == Some(0));
            }
        }
    }
    app.request_redraw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_rows_list_metadata_only() {
        use crate::ai::local::{usage::Entry, Feature};
        assert_eq!(privacy_rows(&[]), vec!["No AI requests yet this session."]);
        let rows = privacy_rows(&[
            Entry { ts: 1_800_000_000, feature: Feature::Fix, provider: "ollama".into(), model: "llama3.2".into(), host: "127.0.0.1:11434".into(), bytes: 1536, redactions: 2, cloud: false },
            Entry { ts: 1_800_000_060, feature: Feature::Chat, provider: "openai".into(), model: "gpt-4o-mini".into(), host: "api.openai.com".into(), bytes: 90, redactions: 0, cloud: true },
        ]);
        assert!(rows[0].contains("auto-fix") && rows[0].contains("ollama/llama3.2") && rows[0].contains("local") && rows[0].contains("1.5 KB") && rows[0].contains("2 redacted"), "{}", rows[0]);
        assert!(rows[1].contains("chat") && rows[1].contains("CLOUD") && rows[1].contains("90 B"), "{}", rows[1]);
        assert!(rows.iter().all(|r| r.chars().count() < 74), "rows must fit the modal without wrapping");
    }

    fn req(n: usize, def: usize, esc: Option<usize>) -> ConfirmRequest {
        ConfirmRequest {
            title: "t".into(),
            badge: None,
            lines: vec![],
            buttons: (0..n).map(|i| format!("b{i}")).collect(),
            default_sel: def,
            esc_choice: esc,
            tone: Tone::Neutral,
            action: ConfirmAction::SshHostKey { reply: None },
        }
    }

    fn settled(m: &mut ConfirmModal) {
        m.shown_at = Some(Instant::now() - Duration::from_secs(5));
    }

    #[test]
    fn navigation_wraps_and_enter_confirms_selection() {
        let mut m = ConfirmModal::new();
        m.push(req(3, 2, None));
        settled(&mut m);
        assert_eq!(m.sel, 2);
        assert!(m.handle_key(ConfirmKey::Right).is_none());
        assert_eq!(m.sel, 0, "wraps forward");
        assert!(m.handle_key(ConfirmKey::Left).is_none());
        assert_eq!(m.sel, 2, "wraps backward");
        assert_eq!(m.handle_key(ConfirmKey::Enter).unwrap().1, Some(2));
    }

    #[test]
    fn enter_is_ignored_right_after_the_modal_appears() {
        let mut m = ConfirmModal::new();
        m.push(req(2, 0, Some(1)));
        assert!(m.handle_key(ConfirmKey::Enter).is_none());
        assert!(m.visible());
        settled(&mut m);
        let (_, c) = m.handle_key(ConfirmKey::Enter).unwrap();
        assert_eq!(c, Some(0));
        assert!(!m.visible());
    }

    #[test]
    fn escape_uses_the_request_choice() {
        let mut m = ConfirmModal::new();
        m.push(req(2, 0, Some(1)));
        assert_eq!(m.handle_key(ConfirmKey::Escape).unwrap().1, Some(1));
        m.push(req(3, 2, None));
        assert_eq!(m.handle_key(ConfirmKey::Escape).unwrap().1, None);
    }

    #[test]
    fn digits_respect_enter_guard_and_requests_queue() {
        let mut m = ConfirmModal::new();
        m.push(req(3, 0, None));
        m.push(req(2, 1, None));
        // Digit right after appearing is blocked by ENTER_GUARD (prevents instant
        // accidental approval of risky/security modals).
        assert!(m.handle_key(ConfirmKey::Digit(1)).is_none());
        assert!(m.handle_key(ConfirmKey::Digit(2)).is_none());
        assert!(m.visible());
        settled(&mut m);
        assert!(m.handle_key(ConfirmKey::Digit(7)).is_none());
        assert_eq!(m.handle_key(ConfirmKey::Digit(2)).unwrap().1, Some(1));
        assert!(m.visible(), "second request now showing");
        assert_eq!(m.sel, 1);
        // Second queued modal starts with a fresh ENTER_GUARD window.
        assert!(m.handle_key(ConfirmKey::Digit(1)).is_none());
        settled(&mut m);
        assert_eq!(m.handle_key(ConfirmKey::Digit(1)).unwrap().1, Some(0));
    }

    #[test]
    fn shift_tab_moves_selection_backward() {
        let mut m = ConfirmModal::new();
        m.push(req(3, 0, None));
        assert!(m.handle_key(ConfirmKey::ShiftTab).is_none());
        assert_eq!(m.sel, 2);
        assert!(m.handle_key(ConfirmKey::ShiftTab).is_none());
        assert_eq!(m.sel, 1);
    }

    #[test]
    fn wrap_is_cjk_cell_width_aware() {
        // Each CJK char takes 2 cells -> max=4 fits 2 CJK chars per line.
        let lines = wrap("中文终端测试", 4);
        assert_eq!(lines, vec!["中文", "终端", "测试"]);
    }

    #[test]
    fn click_hits_button_rects() {
        let mut m = ConfirmModal::new();
        m.push(req(2, 0, None));
        m.rects = vec![Rect::new(10, 10, 20, 10), Rect::new(40, 10, 20, 10)];
        assert!(m.click(5, 5).is_none());
        assert_eq!(m.click(45, 12).unwrap().1, Some(1));
    }

    #[test]
    fn wrap_splits_on_words_and_long_tokens() {
        assert_eq!(wrap("aa bb cc", 5), vec!["aa bb", "cc"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 5), vec![""]);
    }

    #[test]
    fn retain_prunes_stale_front_and_reinitializes_next() {
        let mut m = ConfirmModal::new();
        let mut r1 = req(2, 0, None);
        r1.title = "stale".into();
        let mut r2 = req(2, 1, None);
        r2.title = "live".into();
        m.push(r1);
        m.push(r2);
        assert!(m.retain(|r| r.title != "stale"));
        assert!(m.visible());
        assert_eq!(m.sel, 1);
        assert_eq!(m.queue.front().unwrap().title, "live");
        assert!(m.retain(|_| false));
        assert!(!m.visible());
    }

    #[test]
    fn mouse_down_up_requires_matching_button_and_tracks_hover() {
        let mut m = ConfirmModal::new();
        m.push(req(2, 0, None));
        m.rects = vec![Rect::new(10, 10, 20, 10), Rect::new(40, 10, 20, 10)];
        assert_eq!(m.handle_mouse_move(15, 12), (true, true));
        assert_eq!(m.handle_mouse_move(16, 12), (false, true));
        assert_eq!(m.handle_mouse_move(0, 0), (true, false));

        // Pressing button 0 and releasing on button 1 cancels without confirming.
        assert!(m.handle_mouse_down(15, 12));
        assert!(m.handle_mouse_up(45, 12).is_none());
        assert!(m.visible());

        // Pressing button 1 and releasing on button 1 confirms choice 1.
        assert!(m.handle_mouse_down(45, 12));
        assert_eq!(m.handle_mouse_up(46, 12).unwrap().1, Some(1));
        assert!(!m.visible());
    }

    #[test]
    fn has_action_checks_active_and_queued_requests() {
        let mut m = ConfirmModal::new();
        assert!(!m.has_action(|_| true));
        let mut r1 = req(2, 1, Some(1));
        r1.action = ConfirmAction::CloseTab { idx: 2 };
        let mut r2 = req(2, 1, Some(1));
        r2.action = ConfirmAction::Quit;
        m.push(r1);
        m.push(r2);
        assert!(m.has_action(|a| matches!(a, ConfirmAction::CloseTab { idx: 2 })));
        assert!(m.has_action(|a| matches!(a, ConfirmAction::Quit)));
        assert!(!m.has_action(|a| matches!(a, ConfirmAction::CloseTab { idx: 9 })));
        let _ = m.handle_key(ConfirmKey::Escape);
        assert!(!m.has_action(|a| matches!(a, ConfirmAction::CloseTab { .. })));
        assert!(m.has_action(|a| matches!(a, ConfirmAction::Quit)));
    }
}

