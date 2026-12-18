use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const NETSTAT_TIMEOUT: Duration = Duration::from_secs(8);

pub struct NetworkMonitor {
    pub visible: bool,
    connections: Vec<NetConnection>,
    scroll: usize,
    error: Option<String>,
    task: BgTask<Result<Vec<NetConnection>, String>>,
}

#[derive(Debug, PartialEq, Eq)]
struct NetConnection {
    protocol: String,
    local_addr: String,
    remote_addr: String,
    state: String,
}

impl Default for NetworkMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkMonitor {
    pub fn new() -> Self {
        Self {
            visible: false,
            connections: Vec::new(),
            scroll: 0,
            error: None,
            task: BgTask::new(),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background `netstat` refresh.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
        } else {
            self.task.cancel();
        }
    }

    /// Run `netstat -an` asynchronously. Never blocks the UI thread; call
    /// [`poll_async`] to adopt finished results.
    pub fn refresh(&mut self) {
        self.error = None;
        self.task.spawn("network-monitor", true, fetch_connections);
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(result) = self.task.poll() else {
            return false;
        };
        match result {
            Ok(connections) => {
                self.connections = connections;
                self.error = None;
                self.scroll = self.scroll.min(self.connections.len().saturating_sub(1));
            }
            Err(err) => {
                self.connections.clear();
                self.scroll = 0;
                self.error = Some(err);
            }
        }
        true
    }

    pub fn handle_key(&mut self, key: NetMonKey) {
        match key {
            NetMonKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            NetMonKey::Up | NetMonKey::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            NetMonKey::Down | NetMonKey::Char('j') => {
                let max = self.connections.len().saturating_sub(1);
                self.scroll = (self.scroll + 1).min(max);
            }
            NetMonKey::Char('r') => self.refresh(),
            NetMonKey::Char(_) => {}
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
        use crate::ui::kit::{Column, Ctx, PanelSpec, TableRow, Tokens, Tone, Width};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);

        let items = self.connections.len().min(20);
        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + (items.max(3) + 1) * tk.row_h;
        let rect = cx.centered_cols(80, want.min(height * 3 / 4));
        let count = if self.is_loading() {
            "loading".to_string()
        } else if self.error.is_some() {
            "error".to_string()
        } else {
            format!("{} connections", self.connections.len())
        };
        let badge_tone = if self.is_loading() {
            Tone::Accent
        } else if self.error.is_some() {
            Tone::Danger
        } else {
            Tone::Neutral
        };
        let spec = PanelSpec::new("Network")
            .sub("netstat")
            .badge(&count, badge_tone)
            .hints(&[("Up/Down", "scroll"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);
        if self.connections.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading connections...", "Running netstat in background");
            } else if let Some(ref err) = self.error {
                cx.empty_state(body, "Failed to query connections", err);
            } else {
                cx.empty_state(body, "No connections", "netstat returned nothing");
            }
            return;
        }
        let rows: Vec<TableRow> = self
            .connections
            .iter()
            .map(|c| {
                let tone = match c.state.as_str() {
                    "ESTABLISHED" => Tone::Success,
                    "LISTEN" => Tone::Accent,
                    "TIME_WAIT" | "CLOSE_WAIT" | "" => Tone::Neutral,
                    _ => Tone::Warning,
                };
                let state = if c.state.is_empty() { "-".to_string() } else { c.state.clone() };
                TableRow::new(vec![state, c.protocol.clone(), c.local_addr.clone(), c.remote_addr.clone()]).tone(tone)
            })
            .collect();
        let vis = cx.rows_fit(body.h.saturating_sub(tk.row_h));
        let scroll = self.scroll.min(rows.len().saturating_sub(vis));
        cx.table(
            body,
            &[
                Column::new("State", Width::Cols(12)),
                Column::new("Proto", Width::Cols(5)),
                Column::new("Local", Width::Flex(1)),
                Column::new("Remote", Width::Flex(1)),
            ],
            &rows,
            None,
            scroll,
        );
    }
}

pub enum NetMonKey {
    Up,
    Down,
    Escape,
    Char(char),
}

fn fetch_connections(cancel: &AtomicBool) -> Result<Vec<NetConnection>, String> {
    let spec = CmdSpec::new("netstat")
        .arg("-an")
        .timeout(NETSTAT_TIMEOUT);
    let out = run_spec_cancel(&spec, Some(cancel))?;
    if out.success {
        Ok(parse_netstat(&out.stdout_str()))
    } else {
        let stderr = out.stderr_str();
        let msg = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("netstat failed");
        Err(msg.trim().to_string())
    }
}

fn parse_netstat(text: &str) -> Vec<NetConnection> {
    let mut connections = Vec::new();
    for line in text.lines().skip(2).take(500) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5 {
            let proto = cols[0].to_string();
            if proto.starts_with("tcp") || proto.starts_with("udp") {
                // UDP lines on macOS/BSD have 5 columns (no State column); only
                // column 6 (index 5) is the connection state.
                let state = cols.get(5).copied().unwrap_or("").to_string();
                connections.push(NetConnection {
                    protocol: proto,
                    local_addr: cols[3].to_string(),
                    remote_addr: cols[4].to_string(),
                    state,
                });
            }
        }
    }
    connections
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tcp_and_udp_netstat_lines() {
        let sample = "\
Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  127.0.0.1.5432         *.*                    LISTEN
tcp4       0      0  192.168.1.5.52000      1.1.1.1.443            ESTABLISHED
udp4       0      0  *.5353                 *.*
";
        let conns = parse_netstat(sample);
        assert_eq!(conns.len(), 3);
        assert_eq!(conns[0].protocol, "tcp4");
        assert_eq!(conns[0].state, "LISTEN");
        assert_eq!(conns[1].state, "ESTABLISHED");
        assert_eq!(conns[2].protocol, "udp4");
        assert_eq!(conns[2].remote_addr, "*.*");
        assert_eq!(conns[2].state, "", "5-column UDP line must not put remote_addr in state");

        let mut mon = NetworkMonitor::new();
        mon.connections = conns;
        mon.handle_key(NetMonKey::Down);
        mon.handle_key(NetMonKey::Down);
        mon.handle_key(NetMonKey::Down);
        assert_eq!(mon.scroll, 2);
        mon.handle_key(NetMonKey::Up);
        assert_eq!(mon.scroll, 1);
    }
}
