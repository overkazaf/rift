use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_STATUS_ARGS: &[&str] = &["-c", "core.quotepath=false", "status", "--porcelain"];

pub struct GitPanel {
    pub visible: bool,
    info: Option<GitInfo>,
    active_section: usize,
    scroll: usize,
    cwd: Option<PathBuf>,
    task: BgTask<Option<GitInfo>>,
}

struct GitInfo {
    branch: String,
    status: Vec<FileStatus>,
    log: Vec<CommitInfo>,
    branches: Vec<String>,
    is_dirty: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct FileStatus {
    state: char,
    path: String,
}

#[derive(Debug, PartialEq, Eq)]
struct CommitInfo {
    hash: String,
    message: String,
    graph: String,
}

pub enum GitPanelKey {
    Up,
    Down,
    Tab,
    Enter,
    Escape,
    Char(char),
}

impl Default for GitPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl GitPanel {
    pub fn new() -> Self {
        Self {
            visible: false,
            info: None,
            active_section: 0,
            scroll: 0,
            cwd: None,
            task: BgTask::new(),
        }
    }

    /// Set the working directory (typically the active pane's CWD) used when
    /// running `git` commands.
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        self.cwd = cwd;
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background git refresh.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    fn max_scroll(&self) -> usize {
        let len = match (&self.info, self.active_section) {
            (Some(info), 0) => info.status.len(),
            (Some(info), 1) => info.log.len(),
            (Some(info), _) => info.branches.len(),
            (None, _) => 0,
        };
        len.saturating_sub(1)
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
        } else {
            self.task.cancel();
        }
    }

    /// Kick off an asynchronous refresh of git status/log/branches. Never
    /// blocks the UI thread; call [`poll_async`] to adopt finished results.
    pub fn refresh(&mut self) {
        let cwd = self.cwd.clone();
        self.task.spawn("git-panel", true, move |cancel| {
            GitInfo::collect_in(cwd.as_deref(), cancel)
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(info) = self.task.poll() else {
            return false;
        };
        self.info = info;
        self.scroll = self.scroll.min(self.max_scroll());
        true
    }

    pub fn handle_key(&mut self, key: GitPanelKey) {
        match key {
            GitPanelKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            GitPanelKey::Tab => {
                self.active_section = (self.active_section + 1) % 3;
                self.scroll = 0;
            }
            GitPanelKey::Up => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            GitPanelKey::Down => {
                self.scroll = (self.scroll + 1).min(self.max_scroll());
            }
            GitPanelKey::Char('r') => self.refresh(),
            GitPanelKey::Enter | GitPanelKey::Char(_) => {}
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
        use crate::ui::kit::{Column, Ctx, ListItem, PanelSpec, TableRow, Tokens, Tone, Width};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);
        let Some(ref info) = self.info else {
            let rect = cx.centered_cols(48, cx.title_h() + cx.footer_h() + 2 * tk.sp.md + 4 * tk.row_h);
            if self.is_loading() {
                let spec = PanelSpec::new("Git")
                    .sub("loading...")
                    .badge("refreshing", Tone::Accent)
                    .hints(&[("Esc", "close")]);
                let body = cx.panel(rect, &spec);
                cx.empty_state(body, "Loading git status...", "Inspecting repository in background");
            } else {
                let body = cx.panel(rect, &PanelSpec::new("Git").sub("not available").hints(&[("r", "refresh")]));
                cx.empty_state(body, "Not a git repository", "Run from inside a repo, then press r");
            }
            return;
        };

        let rect = cx.centered_cols(64, height * 3 / 4);
        let title_sub = format!("on {}", info.branch);
        let (badge, tone) = if self.is_loading() {
            ("refreshing", Tone::Accent)
        } else if info.is_dirty {
            ("dirty", Tone::Warning)
        } else {
            ("clean", Tone::Success)
        };
        let spec = PanelSpec::new("Git")
            .sub(&title_sub)
            .badge(badge, tone)
            .hints(&[("Tab", "section"), ("Up/Down", "scroll"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        cx.tabs(body.x, body.y, body.w, &["Status", "Log", "Branches"], self.active_section);
        cx.divider(body.x, body.y + tk.row_h, body.w);
        let content = crate::ui::kit::Rect::new(body.x, body.y + tk.row_h + tk.sp.sm, body.w, body.h.saturating_sub(tk.row_h + tk.sp.sm));
        let vis_rows = cx.rows_fit(content.h);

        match self.active_section {
            0 => {
                if info.status.is_empty() {
                    cx.empty_state(content, "Clean working tree", "Nothing to commit");
                } else {
                    let rows: Vec<TableRow> = info
                        .status
                        .iter()
                        .map(|f| {
                            let t = match f.state {
                                'M' => Tone::Warning,
                                'A' => Tone::Success,
                                'D' => Tone::Danger,
                                '?' => Tone::Neutral,
                                _ => Tone::Accent,
                            };
                            TableRow::new(vec![f.state.to_string(), f.path.clone()]).tone(t)
                        })
                        .collect();
                    let scroll = self.scroll.min(rows.len().saturating_sub(vis_rows.saturating_sub(1)));
                    cx.table(content, &[Column::new("St", Width::Cols(2)), Column::new("Path", Width::Flex(1))], &rows, None, scroll);
                }
            }
            1 => {
                if info.log.is_empty() {
                    cx.empty_state(content, "No commits", "");
                } else {
                    let gw = info.log.iter().map(|c| c.graph.chars().count()).max().unwrap_or(0);
                    let rows: Vec<TableRow> = info
                        .log
                        .iter()
                        .map(|c| TableRow::new(vec![format!("{}{}", c.graph, c.hash), c.message.clone()]).tone(Tone::Warning))
                        .collect();
                    let scroll = self.scroll.min(rows.len().saturating_sub(vis_rows.saturating_sub(1)));
                    cx.table(content, &[Column::new("Graph / Hash", Width::Cols(gw + 8)), Column::new("Message", Width::Flex(1))], &rows, None, scroll);
                }
            }
            _ => {
                if info.branches.is_empty() {
                    cx.empty_state(content, "No branches", "");
                } else {
                    let labels: Vec<String> = info.branches.iter().map(|b| b.trim_start_matches('*').trim().to_string()).collect();
                    let items: Vec<ListItem> = info
                        .branches
                        .iter()
                        .zip(&labels)
                        .map(|(b, l)| {
                            if b.starts_with('*') { ListItem::new(l).meta("current").tone(Tone::Accent) } else { ListItem::new(l) }
                        })
                        .collect();
                    let scroll = self.scroll.min(items.len().saturating_sub(vis_rows));
                    cx.list(content, &items, None, scroll, None);
                }
            }
        }
    }
}

impl GitInfo {
    fn collect_in(cwd: Option<&Path>, cancel: &AtomicBool) -> Option<Self> {
        let mut branch = run_git(cwd, &["branch", "--show-current"], cancel)?.trim().to_string();
        if branch.is_empty() {
            branch = run_git(cwd, &["rev-parse", "--short", "HEAD"], cancel)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "HEAD".into());
        }

        let status_raw = run_git(cwd, GIT_STATUS_ARGS, cancel).unwrap_or_default();
        let status = parse_status(&status_raw);

        let log_raw = run_git(cwd, &["log", "--oneline", "--graph", "-30"], cancel).unwrap_or_default();
        let log = parse_log(&log_raw);

        let branches_raw = run_git(cwd, &["branch"], cancel).unwrap_or_default();
        let branches = parse_branches(&branches_raw);

        let is_dirty = !status.is_empty();
        Some(GitInfo {
            branch,
            status,
            log,
            branches,
            is_dirty,
        })
    }
}

fn parse_status(raw: &str) -> Vec<FileStatus> {
    raw.lines()
        .filter(|l| l.len() >= 3)
        .map(|l| {
            let mut chars = l.chars();
            let first = chars.next().unwrap_or(' ');
            let second = chars.next().unwrap_or(' ');
            let state = if second != ' ' { second } else { first };
            let path = l.get(3..).unwrap_or("").to_string();
            FileStatus { state, path }
        })
        .collect()
}

fn parse_log(raw: &str) -> Vec<CommitInfo> {
    raw.lines()
        .map(|l| {
            let graph_end = l.find(|c: char| c.is_alphanumeric()).unwrap_or(l.len());
            let graph = l[..graph_end].to_string();
            let rest = &l[graph_end..];
            let (hash, message) = rest.split_once(' ').unwrap_or((rest, ""));
            CommitInfo {
                hash: hash.to_string(),
                message: message.to_string(),
                graph,
            }
        })
        .collect()
}

fn parse_branches(raw: &str) -> Vec<String> {
    raw.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn trim_git_stdout(raw: &str) -> String {
    // Strip only trailing line endings — NEVER `.trim()`, which strips the
    // leading space of `git status --porcelain` lines like `" M src/main.rs"`
    // and `git log --graph` indentation.
    raw.trim_end_matches(&['\n', '\r'][..]).to_string()
}

fn run_git(cwd: Option<&Path>, args: &[&str], cancel: &AtomicBool) -> Option<String> {
    let mut spec = CmdSpec::new("git")
        .arg("--no-optional-locks")
        .args(args.iter().copied())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .timeout(GIT_TIMEOUT);
    if let Some(dir) = cwd {
        spec = spec.cwd(dir);
    }
    let out = run_spec_cancel(&spec, Some(cancel)).ok()?;
    if out.success {
        Some(trim_git_stdout(&out.stdout_str()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn parses_status_log_and_branches() {
        let st = parse_status(" M src/main.rs\nA  new.rs\n?? notes.txt\n");
        assert_eq!(st.len(), 3);
        assert_eq!(st[0], FileStatus { state: 'M', path: "src/main.rs".into() });
        assert_eq!(st[1], FileStatus { state: 'A', path: "new.rs".into() });
        assert_eq!(st[2], FileStatus { state: '?', path: "notes.txt".into() });

        let log = parse_log("* a1b2c3d feat: async git\n| * d4e5f60 fix: bug\n");
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].hash, "a1b2c3d");
        assert_eq!(log[0].message, "feat: async git");
        assert_eq!(log[0].graph, "* ");
        assert_eq!(log[1].graph, "| * ");

        let br = parse_branches("* main\n  feature/x\n\n");
        assert_eq!(br, vec!["* main", "feature/x"]);
    }

    #[test]
    fn leading_space_porcelain_status_is_preserved_and_scroll_is_bounded() {
        let trimmed = trim_git_stdout(" M src/main.rs\n?? notes.txt\r\n");
        let st = parse_status(&trimmed);
        assert_eq!(st[0], FileStatus { state: 'M', path: "src/main.rs".into() });
        assert_eq!(st[1], FileStatus { state: '?', path: "notes.txt".into() });

        let mut g = GitPanel::new();
        g.info = Some(GitInfo {
            branch: "main".into(),
            status: st,
            log: Vec::new(),
            branches: Vec::new(),
            is_dirty: true,
        });
        for _ in 0..20 {
            g.handle_key(GitPanelKey::Down);
        }
        assert_eq!(g.scroll, 1, "scroll must stay bounded by item count");
        g.handle_key(GitPanelKey::Up);
        assert_eq!(g.scroll, 0);
    }

    #[test]
    fn renders_all_sections_empty_and_loading() {
        let info = || GitInfo {
            branch: "main".into(),
            status: vec![
                FileStatus { state: 'M', path: "src/main.rs".into() },
                FileStatus { state: 'A', path: "src/ui/kit/mod.rs".into() },
                FileStatus { state: '?', path: "notes.txt".into() },
            ],
            log: vec![CommitInfo { hash: "a1b2c3d".into(), message: "feat: ui kit".into(), graph: "* ".into() }],
            branches: vec!["* main".into(), "dev".into()],
            is_dirty: true,
        };
        for section in 0..3 {
            let mut g = GitPanel::new();
            g.visible = true;
            g.info = Some(info());
            g.active_section = section;
            each_theme(&format!("git{section}"), |b, w, h, f, t| g.render(b, w, h, f, t));
        }
        let mut none = GitPanel::new();
        none.visible = true;
        each_theme("git-none", |b, w, h, f, t| none.render(b, w, h, f, t));
    }

    #[test]
    fn set_cwd_and_async_refresh_in_non_repo_completes_without_blocking() {
        let dir = std::env::temp_dir();
        let mut g = GitPanel::new();
        g.set_cwd(Some(dir));
        g.refresh();
        assert!(g.is_loading());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !g.poll_async() {
            assert!(std::time::Instant::now() < deadline, "git refresh did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!g.is_loading());
    }

    #[test]
    fn status_disables_quotepath_and_parses_cjk_filenames_cleanly() {
        assert_eq!(
            GIT_STATUS_ARGS,
            &["-c", "core.quotepath=false", "status", "--porcelain"]
        );
        let st = parse_status(" M 文档/说明.md\n?? 测试脚本.sh\n");
        assert_eq!(
            st,
            vec![
                FileStatus { state: 'M', path: "文档/说明.md".into() },
                FileStatus { state: '?', path: "测试脚本.sh".into() },
            ]
        );
    }
}
