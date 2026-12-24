use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const DOCKER_TIMEOUT: Duration = Duration::from_secs(8);

type DockerFetchResult = Result<(Vec<Container>, Vec<DockerImage>), String>;

pub struct DockerPanel {
    pub visible: bool,
    containers: Vec<Container>,
    images: Vec<DockerImage>,
    selected: usize,
    active_tab: usize,
    error: Option<String>,
    task: BgTask<DockerFetchResult>,
}

#[derive(Debug, PartialEq, Eq)]
struct Container {
    id: String,
    name: String,
    image: String,
    #[allow(dead_code)]
    status: String,
    ports: String,
    running: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct DockerImage {
    id: String,
    repo: String,
    tag: String,
    size: String,
}

impl Default for DockerPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl DockerPanel {
    pub fn new() -> Self {
        Self {
            visible: false,
            containers: Vec::new(),
            images: Vec::new(),
            selected: 0,
            active_tab: 0,
            error: None,
            task: BgTask::new(),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight Docker daemon query.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.fetch();
        } else {
            self.task.cancel();
        }
    }

    /// Kick off an asynchronous `docker ps` + `docker images` refresh.
    /// Never blocks the UI thread; call [`poll_async`] to adopt results.
    /// Short-circuits `docker images` if `docker ps` fails, times out, or is cancelled.
    pub fn fetch(&mut self) {
        self.error = None;
        self.task.spawn("docker-panel", true, move |cancel| {
            let containers = fetch_containers(cancel)?;
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let images = fetch_images(cancel)?;
            Ok((containers, images))
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(result) = self.task.poll() else {
            return false;
        };
        match result {
            Ok((containers, images)) => {
                self.containers = containers;
                self.images = images;
                self.error = None;
            }
            Err(err) => {
                self.containers.clear();
                self.images.clear();
                self.error = Some(err);
            }
        }
        let max = if self.active_tab == 0 {
            self.containers.len()
        } else {
            self.images.len()
        };
        if self.selected >= max {
            self.selected = max.saturating_sub(1);
        }
        true
    }

    pub fn handle_key(&mut self, key: DockerKey) -> Option<DockerAction> {
        match key {
            DockerKey::Escape => {
                self.visible = false;
                self.task.cancel();
                None
            }
            DockerKey::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            DockerKey::Down => {
                let max = if self.active_tab == 0 { self.containers.len() } else { self.images.len() };
                if self.selected + 1 < max {
                    self.selected += 1;
                }
                None
            }
            DockerKey::Tab => {
                self.active_tab = 1 - self.active_tab;
                self.selected = 0;
                None
            }
            DockerKey::Char('r') => {
                self.fetch();
                None
            }
            DockerKey::Char('s') => {
                if self.active_tab == 0 {
                    if let Some(c) = self.containers.get(self.selected) {
                        let action = if c.running { "stop" } else { "start" };
                        return Some(DockerAction::RunCommand(format!(
                            "docker {} -- {}",
                            action,
                            shell_quote(&c.name)
                        )));
                    }
                }
                None
            }
            DockerKey::Char('l') => {
                if self.active_tab == 0 {
                    if let Some(c) = self.containers.get(self.selected) {
                        return Some(DockerAction::RunCommand(format!(
                            "docker logs -f --tail 100 -- {}",
                            shell_quote(&c.name)
                        )));
                    }
                }
                None
            }
            _ => None,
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
        use crate::ui::kit::{center_scroll, Column, Ctx, PanelSpec, Rect, TableRow, Tokens, Tone, Width};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);

        let items = if self.active_tab == 0 { self.containers.len() } else { self.images.len() };
        let want = cx.title_h() + cx.footer_h() + 3 * tk.sp.md + (items.max(3) + 2) * tk.row_h;
        let rect = cx.centered_cols(78, want.min(height * 3 / 4));
        let running = self.containers.iter().filter(|c| c.running).count();
        let badge = if self.is_loading() {
            "loading".to_string()
        } else if self.error.is_some() {
            "error".to_string()
        } else {
            format!("{running} running")
        };
        let badge_tone = if self.is_loading() {
            Tone::Accent
        } else if self.error.is_some() {
            Tone::Danger
        } else if running > 0 {
            Tone::Success
        } else {
            Tone::Neutral
        };
        let spec = PanelSpec::new("Docker")
            .sub(if self.active_tab == 0 { "containers" } else { "images" })
            .badge(&badge, badge_tone)
            .hints(&[("Tab", "switch"), ("s", "start/stop"), ("l", "logs"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        cx.tabs(body.x, body.y, body.w, &["Containers", "Images"], self.active_tab);
        cx.divider(body.x, body.y + tk.row_h, body.w);
        let content = Rect::new(body.x, body.y + tk.row_h + tk.sp.sm, body.w, body.h.saturating_sub(tk.row_h + tk.sp.sm));
        let vis = cx.rows_fit(content.h.saturating_sub(tk.row_h));

        if let Some(ref err) = self.error {
            cx.empty_state(content, "Docker unavailable", err);
            return;
        }

        if self.active_tab == 0 {
            if self.containers.is_empty() {
                if self.is_loading() {
                    cx.empty_state(content, "Loading containers...", "Querying Docker daemon in background");
                } else {
                    cx.empty_state(content, "No containers", "Is the Docker daemon running?");
                }
                return;
            }
            let rows: Vec<TableRow> = self
                .containers
                .iter()
                .map(|c| {
                    TableRow::new(vec![
                        if c.running { "running".to_string() } else { "stopped".to_string() },
                        c.name.clone(),
                        c.image.clone(),
                        c.ports.clone(),
                    ])
                    .tone(if c.running { Tone::Success } else { Tone::Danger })
                })
                .collect();
            let scroll = center_scroll(self.selected, rows.len(), vis);
            cx.table(
                content,
                &[
                    Column::new("State", Width::Cols(8)),
                    Column::new("Name", Width::Flex(2)),
                    Column::new("Image", Width::Flex(2)),
                    Column::new("Ports", Width::Flex(2)),
                ],
                &rows,
                Some(self.selected),
                scroll,
            );
        } else {
            if self.images.is_empty() {
                if self.is_loading() {
                    cx.empty_state(content, "Loading images...", "Querying Docker daemon in background");
                } else {
                    cx.empty_state(content, "No images", "");
                }
                return;
            }
            let rows: Vec<TableRow> = self
                .images
                .iter()
                .map(|i| TableRow::new(vec![format!("{}:{}", i.repo, i.tag), i.id.clone(), i.size.clone()]))
                .collect();
            let scroll = center_scroll(self.selected, rows.len(), vis);
            cx.table(
                content,
                &[
                    Column::new("Repository", Width::Flex(3)),
                    Column::new("ID", Width::Cols(13)),
                    Column::new("Size", Width::Cols(9)).right(),
                ],
                &rows,
                Some(self.selected),
                scroll,
            );
        }
    }
}

pub enum DockerKey {
    Up,
    Down,
    Tab,
    Escape,
    Char(char),
}

pub enum DockerAction {
    RunCommand(String),
}

fn docker_err(out: &crate::tools::bg_cmd::CmdOutput) -> String {
    let stderr = out.stderr_str();
    let first = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    if first.is_empty() {
        format!("docker exited with status {:?}", out.code)
    } else {
        first.trim().to_string()
    }
}

fn fetch_containers(cancel: &AtomicBool) -> Result<Vec<Container>, String> {
    let spec = CmdSpec::new("docker")
        .args(["ps", "-a", "--format", "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.Ports}}"])
        .timeout(DOCKER_TIMEOUT);
    let out = run_spec_cancel(&spec, Some(cancel))?;
    if out.success {
        Ok(parse_containers(&out.stdout_str()))
    } else {
        Err(docker_err(&out))
    }
}

fn fetch_images(cancel: &AtomicBool) -> Result<Vec<DockerImage>, String> {
    let spec = CmdSpec::new("docker")
        .args(["images", "--format", "{{.ID}}\t{{.Repository}}\t{{.Tag}}\t{{.Size}}"])
        .timeout(DOCKER_TIMEOUT);
    let out = run_spec_cancel(&spec, Some(cancel))?;
    if out.success {
        Ok(parse_images(&out.stdout_str()))
    } else {
        Err(docker_err(&out))
    }
}

fn parse_containers(text: &str) -> Vec<Container> {
    let mut containers = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            containers.push(Container {
                id: cols[0].to_string(),
                name: cols[1].to_string(),
                image: cols[2].to_string(),
                status: cols[3].to_string(),
                ports: cols.get(4).copied().unwrap_or("").to_string(),
                running: cols[3].starts_with("Up"),
            });
        }
    }
    containers
}

fn parse_images(text: &str) -> Vec<DockerImage> {
    let mut images = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            images.push(DockerImage {
                id: cols[0].to_string(),
                repo: cols[1].to_string(),
                tag: cols[2].to_string(),
                size: cols[3].to_string(),
            });
        }
    }
    images
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && !s.starts_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn parses_containers_and_images() {
        let cs = parse_containers("abc\tweb\tnginx:latest\tUp 2h\t0.0.0.0:80->80/tcp\ndef\tdb\tpostgres:16\tExited (0)\t\n");
        assert_eq!(cs.len(), 2);
        assert!(cs[0].running);
        assert!(!cs[1].running);
        assert_eq!(cs[0].ports, "0.0.0.0:80->80/tcp");

        let imgs = parse_images("1234567890ab\tnginx\tlatest\t187MB\n");
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].repo, "nginx");
        assert_eq!(imgs[0].size, "187MB");
    }

    #[test]
    fn shell_quote_and_actions_protect_leading_dash_and_metacharacters() {
        assert_eq!(shell_quote("web_1.prod-a"), "web_1.prod-a");
        assert_eq!(shell_quote("-flag"), "'-flag'");
        assert_eq!(shell_quote("--help"), "'--help'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a'b; rm -rf /"), "'a'\\''b; rm -rf /'");

        let mut d = DockerPanel::new();
        d.containers = vec![
            Container {
                id: "1".into(),
                name: "-malicious".into(),
                image: "alpine".into(),
                status: "Up 1m".into(),
                ports: String::new(),
                running: true,
            },
            Container {
                id: "2".into(),
                name: "db_main".into(),
                image: "postgres:16".into(),
                status: "Exited (0)".into(),
                ports: String::new(),
                running: false,
            },
        ];

        match d.handle_key(DockerKey::Char('s')) {
            Some(DockerAction::RunCommand(cmd)) => assert_eq!(cmd, "docker stop -- '-malicious'"),
            None => panic!("expected stop command"),
        }
        match d.handle_key(DockerKey::Char('l')) {
            Some(DockerAction::RunCommand(cmd)) => assert_eq!(cmd, "docker logs -f --tail 100 -- '-malicious'"),
            None => panic!("expected logs command"),
        }
        d.handle_key(DockerKey::Down);
        match d.handle_key(DockerKey::Char('s')) {
            Some(DockerAction::RunCommand(cmd)) => assert_eq!(cmd, "docker start -- db_main"),
            None => panic!("expected start command"),
        }
    }

    #[test]
    fn renders_tabs_and_empty() {
        let mut d = DockerPanel::new();
        d.visible = true;
        d.containers = vec![
            Container { id: "abc".into(), name: "web".into(), image: "nginx:latest".into(), status: "Up 2h".into(), ports: "0.0.0.0:80->80/tcp".into(), running: true },
            Container { id: "def".into(), name: "db".into(), image: "postgres:16".into(), status: "Exited".into(), ports: String::new(), running: false },
        ];
        d.images = vec![DockerImage { id: "1234567890ab".into(), repo: "nginx".into(), tag: "latest".into(), size: "187MB".into() }];
        each_theme("docker-containers", |b, w, h, f, t| d.render(b, w, h, f, t));
        d.active_tab = 1;
        each_theme("docker-images", |b, w, h, f, t| d.render(b, w, h, f, t));
        d.images.clear();
        each_theme("docker-empty", |b, w, h, f, t| d.render(b, w, h, f, t));
    }
}
