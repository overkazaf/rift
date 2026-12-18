use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const PORT_TIMEOUT: Duration = Duration::from_secs(8);

/// Port/Service Dashboard — lists every listening TCP/UDP port on the
/// machine together with its owning process, and lets the user kill it.
pub struct PortDashboard {
    pub visible: bool,
    entries: Vec<PortEntry>,
    selected: usize,
    sort_by: SortField,
    /// Two-step confirmation before sending SIGTERM: `(pid, process_name, port)`.
    pending_kill: Option<(u32, String, u16)>,
    task: BgTask<Vec<PortEntry>>,
}

struct PortEntry {
    port: u16,
    proto: String,
    pid: u32,
    process_name: String,
    /// LISTEN / ESTABLISHED / CLOSE_WAIT / TIME_WAIT / "" (UDP has no state).
    state: String,
    local_addr: String,
    remote_addr: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortField {
    Port,
    Process,
    State,
}

impl Default for PortDashboard {
    fn default() -> Self {
        Self::new()
    }
}

impl PortDashboard {
    pub fn new() -> Self {
        Self {
            visible: false,
            entries: Vec::new(),
            selected: 0,
            sort_by: SortField::Port,
            pending_kill: None,
            task: BgTask::new(),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background port scan and clear pending kill confirmation.
    pub fn cancel(&mut self) {
        self.pending_kill = None;
        self.task.cancel();
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        self.pending_kill = None;
        if self.visible {
            self.refresh();
        } else {
            self.task.cancel();
        }
    }

    /// Re-run the platform port-listing command asynchronously. Never blocks
    /// the UI thread; call [`poll_async`] to adopt finished results.
    pub fn refresh(&mut self) {
        self.task.spawn("port-dashboard", true, |cancel| {
            let mut entries = Vec::new();
            fetch_ports(&mut entries, cancel);
            entries
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(entries) = self.task.poll() else {
            return false;
        };
        self.entries = entries;
        self.sort_entries();
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
        true
    }

    fn sort_entries(&mut self) {
        match self.sort_by {
            SortField::Port => self.entries.sort_by_key(|e| e.port),
            SortField::Process => self.entries.sort_by(|a, b| {
                a.process_name.to_lowercase().cmp(&b.process_name.to_lowercase())
            }),
            SortField::State => self.entries.sort_by(|a, b| a.state.cmp(&b.state)),
        }
    }

    pub fn handle_key(&mut self, key: PortDashboardKey) -> Option<PortAction> {
        if let Some((pid, _, _)) = self.pending_kill.clone() {
            return match key {
                PortDashboardKey::Enter | PortDashboardKey::Char('y') | PortDashboardKey::Char('Y') => {
                    self.pending_kill = None;
                    Some(PortAction::Kill(pid))
                }
                PortDashboardKey::Escape | PortDashboardKey::Char('n') | PortDashboardKey::Char('N') => {
                    self.pending_kill = None;
                    None
                }
                other => {
                    self.pending_kill = None;
                    self.handle_key(other)
                }
            };
        }
        match key {
            PortDashboardKey::Escape => {
                self.visible = false;
                self.task.cancel();
                None
            }
            PortDashboardKey::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            PortDashboardKey::Down => {
                if self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                }
                None
            }
            PortDashboardKey::Enter | PortDashboardKey::Char('k') => {
                if let Some(e) = self.entries.get(self.selected) {
                    if e.pid > 0 {
                        self.pending_kill = Some((e.pid, e.process_name.clone(), e.port));
                    }
                }
                None
            }
            PortDashboardKey::Char('r') => {
                self.refresh();
                None
            }
            PortDashboardKey::Char('s') => {
                self.sort_by = match self.sort_by {
                    SortField::Port => SortField::Process,
                    SortField::Process => SortField::State,
                    SortField::State => SortField::Port,
                };
                self.sort_entries();
                None
            }
            PortDashboardKey::Char(_) => None,
        }
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut crate::renderer::font::FontManager,
        theme: &crate::config::Theme,
    ) {
        use crate::ui::kit::{center_scroll, Column, Ctx, PanelSpec, TableRow, Tokens, Tone, Width};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);

        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + (self.entries.len().clamp(3, 40) + 1) * tk.row_h;
        let rect = cx.centered(94, 140 * tk.cw, 100);
        let rect = crate::ui::kit::Rect::new(rect.x, (height.saturating_sub(want.min(rect.h))) / 2, rect.w, want.min(rect.h));
        let sort_label = match self.sort_by {
            SortField::Port => "sort: port",
            SortField::Process => "sort: process",
            SortField::State => "sort: state",
        };
        let (sub_text, badge_text, badge_tone, hints): (String, &str, Tone, &[(&str, &str)]) =
            if let Some((pid, ref name, port)) = self.pending_kill {
                (
                    format!("Confirm SIGTERM PID {pid} ({name} :{port})?"),
                    "CONFIRM KILL",
                    Tone::Danger,
                    &[("y/Enter", "send SIGTERM"), ("n/Esc", "cancel")],
                )
            } else {
                let count = if self.is_loading() {
                    "loading...".to_string()
                } else {
                    format!("{} entries", self.entries.len())
                };
                (
                    count,
                    sort_label,
                    Tone::Accent,
                    &[("Up/Down", "move"), ("k/Enter", "kill"), ("r", "refresh"), ("s", "sort"), ("Esc", "close")],
                )
            };
        let spec = PanelSpec::new("Ports")
            .sub(&sub_text)
            .badge(badge_text, badge_tone)
            .hints(hints);
        let body = cx.panel(rect, &spec);

        if self.entries.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading listening ports...", "Scanning sockets in background");
            } else {
                cx.empty_state(body, "No listening ports found", "Press r to refresh");
            }
            return;
        }
        let rows: Vec<TableRow> = self
            .entries
            .iter()
            .map(|e| {
                let tone = match e.state.as_str() {
                    "LISTEN" => Tone::Success,
                    "ESTABLISHED" => Tone::Accent,
                    "CLOSE_WAIT" => Tone::Warning,
                    _ => Tone::Neutral,
                };
                TableRow::new(vec![
                    e.port.to_string(),
                    e.proto.clone(),
                    e.pid.to_string(),
                    e.process_name.clone(),
                    if e.state.is_empty() { "-".to_string() } else { e.state.clone() },
                    e.local_addr.clone(),
                    e.remote_addr.clone(),
                ])
                .cell_tone(4, tone)
            })
            .collect();
        let vis = cx.rows_fit(body.h.saturating_sub(tk.row_h));
        let scroll = center_scroll(self.selected, rows.len(), vis);
        cx.table(
            body,
            &[
                Column::new("Port", Width::Cols(6)).right(),
                Column::new("Proto", Width::Cols(5)),
                Column::new("PID", Width::Cols(7)).right(),
                Column::new("Process", Width::Flex(2)),
                Column::new("State", Width::Cols(11)),
                Column::new("Local", Width::Flex(2)),
                Column::new("Remote", Width::Flex(2)),
            ],
            &rows,
            Some(self.selected),
            scroll,
        );
    }
}

pub enum PortDashboardKey {
    Escape,
    Up,
    Down,
    Enter,
    Char(char),
}

pub enum PortAction {
    Kill(u32),
}

/// Send SIGTERM to `pid` without blocking the UI thread.
pub fn kill_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
            return;
        };
        if raw_pid <= 0 {
            return;
        }
        // SAFETY: sending SIGTERM to a single positive PID.
        let rc = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
        if rc != 0 {
            log::warn!("kill(SIGTERM, {pid}) failed: {}", std::io::Error::last_os_error());
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(e) = crate::platform::spawn::spawn_reaped(
            std::process::Command::new("kill").args(["-15", &pid.to_string()]),
        ) {
            log::warn!("failed to run `kill -15 {pid}`: {e}");
        }
    }
}

// ── Port listing (platform-specific) ──

#[cfg(target_os = "macos")]
fn fetch_ports(entries: &mut Vec<PortEntry>, cancel: &AtomicBool) {
    let spec = CmdSpec::new("lsof")
        .args(["-iTCP", "-iUDP", "-sTCP:LISTEN", "-P", "-n"])
        .timeout(PORT_TIMEOUT);
    if let Ok(out) = run_spec_cancel(&spec, Some(cancel)) {
        let text = out.stdout_str();
        for line in text.lines() {
            if let Some(e) = parse_lsof_line(line) {
                entries.push(e);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn fetch_ports(entries: &mut Vec<PortEntry>, cancel: &AtomicBool) {
    let spec = CmdSpec::new("ss")
        .args(["-tulnp"])
        .timeout(PORT_TIMEOUT);
    if let Ok(out) = run_spec_cancel(&spec, Some(cancel)) {
        let text = out.stdout_str();
        for line in text.lines().skip(1) {
            if let Some(e) = parse_ss_line(line) {
                entries.push(e);
            }
        }
    }
}

/// Parse one data line of `lsof -iTCP -iUDP -sTCP:LISTEN -P -n`, e.g.:
///   `redis-ser   855 user    7u  IPv6 0xf15c4caae39323a4      0t0  TCP [::1]:6379 (LISTEN)`
///   `identitys   585 user   10u  IPv4 0xe69503d374e6ddd3      0t0  UDP *:*`
/// Walked from the right so a COMMAND containing spaces can't shift the
/// fixed-position columns (USER/FD/TYPE/DEVICE/SIZE-OFF/NODE/NAME/[STATE]).
#[cfg(any(target_os = "macos", test))]
fn parse_lsof_line(line: &str) -> Option<PortEntry> {
    let mut toks: Vec<&str> = line.split_whitespace().collect();
    if toks.len() < 8 || toks[0] == "COMMAND" {
        return None;
    }

    let mut state = String::new();
    if let Some(last) = toks.last() {
        if last.starts_with('(') && last.ends_with(')') {
            state = last.trim_matches(|c: char| c == '(' || c == ')').to_string();
            toks.pop();
        }
    }

    let name = toks.pop()?.to_string();
    let proto = toks.pop()?.to_string();
    if toks.len() < 6 {
        return None;
    }
    // Discard USER, FD, TYPE, DEVICE, SIZE/OFF — unused by the dashboard.
    for _ in 0..5 {
        toks.pop();
    }
    let pid: u32 = toks.pop()?.parse().ok()?;
    let process_name = if toks.is_empty() { "?".to_string() } else { toks.join(" ") };

    let (local_addr, remote_addr) = match name.find("->") {
        Some(idx) => (name[..idx].to_string(), name[idx + 2..].to_string()),
        None => (name.clone(), String::new()),
    };
    let port: u16 = local_addr.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
    // Filter unbound wildcard UDP sockets (`UDP *:*`) that have no real listening port.
    if port == 0 {
        return None;
    }

    Some(PortEntry {
        port,
        proto: proto.to_uppercase(),
        pid,
        process_name,
        state,
        local_addr,
        remote_addr,
    })
}

/// Parse one data line of `ss -tulnp` on Linux, e.g.:
///   `tcp   LISTEN 0  128  0.0.0.0:22   0.0.0.0:*  users:(("sshd",pid=1234,fd=3))`
#[cfg(any(not(target_os = "macos"), test))]
fn parse_ss_line(line: &str) -> Option<PortEntry> {
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 5 {
        return None;
    }
    let proto = cols[0].to_uppercase();
    if proto != "TCP" && proto != "UDP" {
        return None;
    }
    let state = cols[1].to_string();
    let local = cols[4];
    let remote = cols.get(5).copied().unwrap_or("*:*");
    let port: u16 = local.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
    if port == 0 {
        return None;
    }

    let mut pid = 0u32;
    let mut process_name = "-".to_string();
    if cols.len() > 6 {
        let proc_col = cols[6..].join(" ");
        if let Some(start) = proc_col.find('"') {
            if let Some(end) = proc_col[start + 1..].find('"') {
                process_name = proc_col[start + 1..start + 1 + end].to_string();
            }
        }
        if let Some(idx) = proc_col.find("pid=") {
            let digits: String = proc_col[idx + 4..].chars().take_while(|c| c.is_ascii_digit()).collect();
            pid = digits.parse().unwrap_or(0);
        }
    }

    let is_wildcard_remote = remote.ends_with(":*")
        && (remote.starts_with("0.0.0.0") || remote.starts_with('*') || remote.starts_with("[::]"));
    let remote_addr = if is_wildcard_remote { String::new() } else { remote.to_string() };

    Some(PortEntry {
        port,
        proto,
        pid,
        process_name,
        state,
        local_addr: local.to_string(),
        remote_addr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tcp_listen_line() {
        let line = "redis-ser   855 user    7u  IPv6 0xf15c4caae39323a4      0t0  TCP [::1]:6379 (LISTEN)";
        let e = parse_lsof_line(line).expect("should parse");
        assert_eq!(e.pid, 855);
        assert_eq!(e.proto, "TCP");
        assert_eq!(e.state, "LISTEN");
        assert_eq!(e.port, 6379);
        assert_eq!(e.local_addr, "[::1]:6379");
        assert_eq!(e.process_name, "redis-ser");
    }

    #[test]
    fn parses_udp_line_with_no_state_and_filters_wildcard_port_zero() {
        let bound = "mDNSResp    585 user   10u  IPv4 0xe69503d374e6ddd3      0t0  UDP *:5353";
        let e = parse_lsof_line(bound).expect("bound UDP port should parse");
        assert_eq!(e.pid, 585);
        assert_eq!(e.proto, "UDP");
        assert_eq!(e.port, 5353);
        assert_eq!(e.state, "");
        assert_eq!(e.process_name, "mDNSResp");

        let unbound = "identitys   585 user   10u  IPv4 0xe69503d374e6ddd3      0t0  UDP *:*";
        assert!(parse_lsof_line(unbound).is_none(), "UDP *:* port 0 must be filtered");
    }

    #[test]
    fn enter_requires_confirmation_before_returning_kill_action() {
        let mut d = PortDashboard::new();
        d.visible = true;
        d.entries.push(PortEntry {
            port: 3000,
            proto: "TCP".into(),
            pid: 4242,
            process_name: "node".into(),
            state: "LISTEN".into(),
            local_addr: "*:3000".into(),
            remote_addr: String::new(),
        });
        // First Enter only arms confirmation — never kills immediately.
        assert!(d.handle_key(PortDashboardKey::Enter).is_none());
        assert!(d.pending_kill.is_some());
        // Escape cancels confirmation without closing panel.
        assert!(d.handle_key(PortDashboardKey::Escape).is_none());
        assert!(d.pending_kill.is_none());
        assert!(d.visible);
        // Arm again and confirm with 'y'.
        assert!(d.handle_key(PortDashboardKey::Enter).is_none());
        match d.handle_key(PortDashboardKey::Char('y')) {
            Some(PortAction::Kill(4242)) => {}
            _ => panic!("expected confirmed Kill(4242)"),
        }
        assert!(d.pending_kill.is_none());
    }

    #[test]
    fn parses_established_with_remote_addr() {
        let line = "Google    1234 user   10u  IPv4 0xabc      0t0  TCP 192.168.1.5:54321->17.248.128.1:443 (ESTABLISHED)";
        let e = parse_lsof_line(line).expect("should parse");
        assert_eq!(e.local_addr, "192.168.1.5:54321");
        assert_eq!(e.remote_addr, "17.248.128.1:443");
        assert_eq!(e.state, "ESTABLISHED");
        assert_eq!(e.port, 54321);
    }

    #[test]
    fn skips_header_line() {
        let line = "COMMAND     PID   USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME";
        assert!(parse_lsof_line(line).is_none());
    }

    #[test]
    fn handles_multi_word_command_name() {
        let line = "Google Chrome H 4242 user   10u  IPv4 0xabc      0t0  TCP *:8080 (LISTEN)";
        let e = parse_lsof_line(line).expect("should parse");
        assert_eq!(e.pid, 4242);
        assert_eq!(e.process_name, "Google Chrome H");
        assert_eq!(e.port, 8080);
    }

    #[test]
    fn parses_ss_listen_line() {
        let line = r#"tcp   LISTEN 0      128    0.0.0.0:22       0.0.0.0:*     users:(("sshd",pid=1234,fd=3))"#;
        let e = parse_ss_line(line).expect("should parse");
        assert_eq!(e.pid, 1234);
        assert_eq!(e.process_name, "sshd");
        assert_eq!(e.port, 22);
        assert_eq!(e.state, "LISTEN");
        assert_eq!(e.remote_addr, "");
    }

    #[test]
    fn sort_cycle_covers_all_fields() {
        let mut d = PortDashboard::new();
        assert_eq!(d.sort_by, SortField::Port);
        d.handle_key(PortDashboardKey::Char('s'));
        assert_eq!(d.sort_by, SortField::Process);
        d.handle_key(PortDashboardKey::Char('s'));
        assert_eq!(d.sort_by, SortField::State);
        d.handle_key(PortDashboardKey::Char('s'));
        assert_eq!(d.sort_by, SortField::Port);
    }
}
