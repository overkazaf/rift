use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const NETSTAT_TIMEOUT: Duration = Duration::from_secs(8);

pub struct NetworkMonitor {
    pub visible: bool,
    connections: Vec<NetConnection>,
    task: BgTask<Vec<NetConnection>>,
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
            task: BgTask::new(),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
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
        self.task.spawn("network-monitor", true, fetch_connections);
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(connections) = self.task.poll() else {
            return false;
        };
        self.connections = connections;
        true
    }

    pub fn handle_key(&mut self, key: NetMonKey) {
        match key {
            NetMonKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            NetMonKey::Char('r') => self.refresh(),
            _ => {}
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
        } else {
            format!("{} connections", self.connections.len())
        };
        let badge_tone = if self.is_loading() { Tone::Accent } else { Tone::Neutral };
        let spec = PanelSpec::new("Network")
            .sub("netstat")
            .badge(&count, badge_tone)
            .hints(&[("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);
        if self.connections.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading connections...", "Running netstat in background");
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
                    "TIME_WAIT" | "CLOSE_WAIT" => Tone::Neutral,
                    _ => Tone::Warning,
                };
                TableRow::new(vec![c.state.clone(), c.protocol.clone(), c.local_addr.clone(), c.remote_addr.clone()]).tone(tone)
            })
            .collect();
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
            0,
        );
    }
}

pub enum NetMonKey {
    Escape,
    Char(char),
}

fn fetch_connections(cancel: &AtomicBool) -> Vec<NetConnection> {
    let spec = CmdSpec::new("netstat")
        .arg("-an")
        .timeout(NETSTAT_TIMEOUT);
    match run_spec_cancel(&spec, Some(cancel)) {
        Ok(out) => parse_netstat(&out.stdout_str()),
        Err(_) => Vec::new(),
    }
}

fn parse_netstat(text: &str) -> Vec<NetConnection> {
    let mut connections = Vec::new();
    for line in text.lines().skip(2).take(50) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 {
            let proto = cols[0].to_string();
            if proto.starts_with("tcp") || proto.starts_with("udp") {
                connections.push(NetConnection {
                    protocol: proto,
                    local_addr: cols.get(3).copied().unwrap_or("").to_string(),
                    remote_addr: cols.get(4).copied().unwrap_or("").to_string(),
                    state: cols.last().copied().unwrap_or("").to_string(),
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
    }
}
