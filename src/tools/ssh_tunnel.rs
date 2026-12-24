use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const TUNNEL_TIMEOUT: Duration = Duration::from_secs(8);

pub struct SshTunnelView {
    pub visible: bool,
    tunnels: Vec<TunnelInfo>,
    task: BgTask<Vec<TunnelInfo>>,
}

#[derive(Debug, PartialEq, Eq)]
struct TunnelInfo {
    bind_addr: String,
    local_port: u16,
    remote_target: Option<String>,
    status: String,
}

impl Default for SshTunnelView {
    fn default() -> Self {
        Self::new()
    }
}

impl SshTunnelView {
    pub fn new() -> Self {
        Self {
            visible: false,
            tunnels: Vec::new(),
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

    /// Scan for listening SSH tunnels asynchronously. Never blocks the UI
    /// thread; call [`poll_async`] to adopt finished results.
    pub fn refresh(&mut self) {
        self.task.spawn("ssh-tunnels", true, fetch_tunnels);
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(tunnels) = self.task.poll() else {
            return false;
        };
        self.tunnels = tunnels;
        true
    }

    pub fn handle_key(&mut self, key: TunnelKey) {
        match key {
            TunnelKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            TunnelKey::Char('r') => self.refresh(),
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
        if !self.visible || width == 0 || height == 0 {
            return;
        }
        crate::ui::dim_backdrop(buffer, 3);
        let cw = font.cell_width;
        let ch = font.cell_height;
        let max_pw = width.saturating_sub(40).max(width.min(1));
        let max_ph = height.saturating_sub(40).max(height.min(1));
        let pw = (40 * cw).min(max_pw).min(width);
        let ph = ((self.tunnels.len() + 4) * (ch + 4) + 40)
            .min(max_ph)
            .max(ch * 6)
            .min(height);
        let px = width.saturating_sub(pw) / 2;
        let py = height.saturating_sub(ph) / 2;

        crate::ui::fill_rect(buffer, width, px, py, pw, ph, crate::ui::pack_rgb(crate::ui::lighten(theme.bg, 6)));
        crate::ui::draw_border(buffer, width, px, py, pw, ph, crate::ui::pack_rgb(crate::ui::dim(theme.cursor, 0.4)));

        let mut ty = py + 12;
        let header = if self.is_loading() {
            "SSH Tunnels (scanning...)"
        } else {
            "SSH Tunnels"
        };
        crate::ui::render_text(buffer, width, font, header, px + 16, ty, theme.cursor);
        ty += ch + 8;

        let content_limit = (py + ph).saturating_sub(20);
        if self.tunnels.is_empty() {
            let msg = if self.is_loading() {
                "Scanning for active SSH tunnels..."
            } else {
                "No active SSH tunnels detected"
            };
            crate::ui::render_text(buffer, width, font, msg, px + 16, ty, crate::ui::dim(theme.fg, 0.5));
        } else {
            for t in &self.tunnels {
                if ty + ch >= content_limit {
                    break;
                }
                let line = t.display_line();
                crate::ui::render_text(buffer, width, font, &line, px + 16, ty, (166, 227, 161));
                ty += ch + 4;
            }
        }

        let footer_y = (py + ph).saturating_sub(ch + 10);
        crate::ui::render_text(buffer, width, font, "r: refresh  Esc: close", px + 16, footer_y, crate::ui::dim(theme.fg, 0.3));
    }
}

impl TunnelInfo {
    fn display_line(&self) -> String {
        match &self.remote_target {
            Some(target) => format!(
                "{}:{} -> {} [{}]",
                self.bind_addr, self.local_port, target, self.status
            ),
            None => format!("{}:{} [{}]", self.bind_addr, self.local_port, self.status),
        }
    }
}

pub enum TunnelKey {
    Escape,
    Char(char),
}

fn fetch_tunnels(cancel: &AtomicBool) -> Vec<TunnelInfo> {
    let spec = CmdSpec::new("lsof")
        .args(["-i", "-n", "-P"])
        .timeout(TUNNEL_TIMEOUT);
    match run_spec_cancel(&spec, Some(cancel)) {
        Ok(out) => parse_lsof_tunnels(&out.stdout_str()),
        Err(_) => Vec::new(),
    }
}

fn parse_lsof_tunnels(text: &str) -> Vec<TunnelInfo> {
    let mut tunnels = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 10 && cols[0].starts_with("ssh") && cols[9..].contains(&"(LISTEN)") {
            if let Some((bind_host, port)) = cols[8]
                .rsplit_once(':')
                .filter(|(h, _)| !h.is_empty())
                .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h, port)))
            {
                tunnels.push(TunnelInfo {
                    bind_addr: bind_host.to_string(),
                    local_port: port,
                    remote_target: None,
                    status: "LISTENING".into(),
                });
            }
        }
    }
    tunnels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_listen_lines_by_command_column_without_fabricating_localhost() {
        let sample = "\
COMMAND   PID USER     FD   TYPE             DEVICE SIZE/OFF NODE NAME
ssh      1234 user      5u  IPv4 0x1234567890abcdef      0t0  TCP 127.0.0.1:5432 (LISTEN)
ssh      1234 user      6u  IPv6 0x1234567890abcdef      0t0  TCP [::1]:8080 (LISTEN)
node     9999 sshadmin  7u  IPv4 0x1234567890abcdef      0t0  TCP *:3000 (LISTEN)
postgres 4444 mysshusr  9u  IPv4 0x1234567890abcdef      0t0  TCP 127.0.0.1:5433 (LISTEN)
ssh      1234 user      8u  IPv4 0x1234567890abcdef      0t0  TCP 10.0.0.2:50000->10.0.0.1:22 (ESTABLISHED)
";
        let tunnels = parse_lsof_tunnels(sample);
        assert_eq!(tunnels.len(), 2);
        assert_eq!(tunnels[0].bind_addr, "127.0.0.1");
        assert_eq!(tunnels[0].local_port, 5432);
        assert_eq!(tunnels[0].remote_target, None);
        assert!(!tunnels[0].display_line().contains("localhost"));

        assert_eq!(tunnels[1].bind_addr, "[::1]");
        assert_eq!(tunnels[1].local_port, 8080);
        assert_eq!(tunnels[1].remote_target, None);
        assert_eq!(tunnels[1].display_line(), "[::1]:8080 [LISTENING]");
    }

    #[test]
    fn tiny_viewport_render_does_not_underflow() {
        let mut view = SshTunnelView::new();
        view.visible = true;
        view.tunnels.push(TunnelInfo {
            bind_addr: "127.0.0.1".into(),
            local_port: 5432,
            remote_target: None,
            status: "LISTENING".into(),
        });
        let theme = crate::config::Theme::rift_neon();
        let Some(mut font) = crate::ui::kit::gallery::qa::font() else { return };
        for (w, h) in [(0, 0), (1, 1), (10, 10), (39, 39), (40, 40)] {
            let mut buf = vec![0u32; w * h];
            view.render(&mut buf, w, h, &mut font, &theme);
        }
    }
}
