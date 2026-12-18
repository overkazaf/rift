use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::ai::chat::json::Json;
use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const CICD_TIMEOUT: Duration = Duration::from_secs(10);

pub struct CicdPanel {
    pub visible: bool,
    runs: Vec<CiRun>,
    selected: usize,
    #[allow(dead_code)]
    scroll: usize,
    last_fetch: Option<Instant>,
    cwd: Option<PathBuf>,
    error: Option<String>,
    task: BgTask<Result<Vec<CiRun>, String>>,
}

#[derive(Debug, PartialEq, Eq)]
struct CiRun {
    name: String,
    branch: String,
    status: CiStatus,
    conclusion: String,
    #[allow(dead_code)]
    duration: String,
    #[allow(dead_code)]
    started_at: String,
    #[allow(dead_code)]
    url: String,
}

#[derive(Debug, PartialEq, Eq)]
enum CiStatus {
    InProgress,
    Completed,
    Failed,
    Queued,
}

impl Default for CicdPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl CicdPanel {
    pub fn new() -> Self {
        Self {
            visible: false,
            runs: Vec::new(),
            selected: 0,
            scroll: 0,
            last_fetch: None,
            cwd: None,
            error: None,
            task: BgTask::new(),
        }
    }

    /// Set the working directory (typically the active pane's CWD) used when
    /// invoking `gh` / `glab`.
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        self.cwd = cwd;
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background fetch (e.g. when hiding the panel).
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

    /// Kick off an asynchronous `gh` / `glab` fetch. Never blocks the UI
    /// thread; call [`poll_async`] to adopt finished results.
    pub fn fetch(&mut self) {
        let cwd = self.cwd.clone();
        self.error = None;
        self.task.spawn("cicd-fetch", true, move |cancel| {
            fetch_runs_in(cwd.as_deref(), cancel)
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(result) = self.task.poll() else {
            return false;
        };
        match result {
            Ok(runs) => {
                self.runs = runs;
                self.error = None;
                if self.selected >= self.runs.len() {
                    self.selected = self.runs.len().saturating_sub(1);
                }
            }
            Err(err) => {
                self.runs.clear();
                self.selected = 0;
                self.scroll = 0;
                self.error = Some(err);
            }
        }
        self.last_fetch = Some(Instant::now());
        true
    }

    fn parse_gh_runs(json: &str) -> Option<Vec<CiRun>> {
        let parsed = Json::parse(json.trim())?;
        let arr = parsed.as_arr()?;
        let mut runs = Vec::new();
        for obj in arr {
            let name = obj.get("name").and_then(Json::as_str).unwrap_or("").to_string();
            let branch = obj.get("headBranch").and_then(Json::as_str).unwrap_or("").to_string();
            let status_str = obj.get("status").and_then(Json::as_str).unwrap_or("");
            let conclusion = obj.get("conclusion").and_then(Json::as_str).unwrap_or("").to_string();
            let started_at = obj.get("createdAt").and_then(Json::as_str).unwrap_or("").to_string();

            let status = match status_str {
                "in_progress" => CiStatus::InProgress,
                "queued" | "waiting" | "pending" | "requested" => CiStatus::Queued,
                "completed" if matches!(
                    conclusion.as_str(),
                    "failure" | "timed_out" | "cancelled" | "startup_failure" | "action_required"
                ) => CiStatus::Failed,
                _ => CiStatus::Completed,
            };

            if !name.is_empty() {
                runs.push(CiRun {
                    name,
                    branch,
                    status,
                    conclusion,
                    duration: String::new(),
                    started_at,
                    url: String::new(),
                });
            }
        }
        if runs.is_empty() { None } else { Some(runs) }
    }

    fn parse_glab_json(json: &str) -> Option<Vec<CiRun>> {
        let parsed = Json::parse(json.trim())?;
        let arr = parsed.as_arr()?;
        let mut runs = Vec::new();
        for obj in arr {
            let status_str = obj.get("status").and_then(Json::as_str).unwrap_or("");
            let branch = obj.get("ref").and_then(Json::as_str).unwrap_or("").to_string();
            let id = obj
                .get("id")
                .and_then(Json::as_f64)
                .map(|n| format!("#{}", n as i64))
                .or_else(|| obj.get("iid").and_then(Json::as_f64).map(|n| format!("#{}", n as i64)))
                .unwrap_or_default();
            let name = obj
                .get("name")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| {
                    let source = obj.get("source").and_then(Json::as_str).unwrap_or("");
                    match (id.is_empty(), source.is_empty()) {
                        (false, false) => Some(format!("{id} ({source})")),
                        (false, true) => Some(id.clone()),
                        (true, false) => Some(source.to_string()),
                        (true, true) => None,
                    }
                })
                .unwrap_or_else(|| branch.clone());
            let started_at = obj
                .get("created_at")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            let url = obj
                .get("web_url")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();

            if name.is_empty() && branch.is_empty() {
                continue;
            }
            runs.push(CiRun {
                name,
                branch,
                status: Self::map_glab_status(status_str),
                conclusion: status_str.to_string(),
                duration: String::new(),
                started_at,
                url,
            });
        }
        if runs.is_empty() { None } else { Some(runs) }
    }

    fn map_glab_status(state: &str) -> CiStatus {
        match state.to_ascii_lowercase().as_str() {
            "passed" | "success" => CiStatus::Completed,
            "running" => CiStatus::InProgress,
            "pending" | "created" | "waiting_for_resource" | "preparing" | "scheduled" | "manual" => {
                CiStatus::Queued
            }
            _ => CiStatus::Failed,
        }
    }

    fn parse_glab_runs(text: &str) -> Option<Vec<CiRun>> {
        let trimmed = text.trim();
        if trimmed.starts_with('[') {
            return Self::parse_glab_json(trimmed);
        }
        let mut runs = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("Showing ") {
                continue;
            }
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.is_empty() {
                continue;
            }
            // Real `glab ci list` format: `(passed) #12345 main (about 2 hours ago)`
            // or `(failed) • #98765 feat/foo (10 minutes ago)`
            if cols[0].starts_with('(') && cols[0].ends_with(')') {
                let state = &cols[0][1..cols[0].len() - 1];
                let mut rest = cols[1..].iter().copied().filter(|&c| c != "•" && c != "*");
                let first = rest.next().unwrap_or("");
                let second = rest.next().unwrap_or("");
                let (name, branch) = if first.starts_with('#') {
                    let br = if second.starts_with('(') { "" } else { second };
                    (first.to_string(), br.to_string())
                } else {
                    (first.to_string(), if second.starts_with('(') { String::new() } else { second.to_string() })
                };
                if !name.is_empty() {
                    runs.push(CiRun {
                        name,
                        branch,
                        status: Self::map_glab_status(state),
                        conclusion: state.to_string(),
                        duration: String::new(),
                        started_at: String::new(),
                        url: String::new(),
                    });
                }
                continue;
            }
            // Legacy/simple tabular format: `ID NAME STATUS`
            if cols[0].eq_ignore_ascii_case("ID") {
                continue;
            }
            if cols.len() >= 3 {
                let state = cols[2];
                runs.push(CiRun {
                    name: cols[1].to_string(),
                    branch: String::new(),
                    status: Self::map_glab_status(state),
                    conclusion: state.to_string(),
                    duration: String::new(),
                    started_at: String::new(),
                    url: String::new(),
                });
            }
        }
        if runs.is_empty() { None } else { Some(runs) }
    }

    pub fn handle_key(&mut self, key: CicdKey) {
        match key {
            CicdKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            CicdKey::Up => self.selected = self.selected.saturating_sub(1),
            CicdKey::Down => {
                if self.selected + 1 < self.runs.len() {
                    self.selected += 1;
                }
            }
            CicdKey::Char('r') => self.fetch(),
            CicdKey::Char(_) => {}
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

        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + (self.runs.len().max(3) + 1) * tk.row_h;
        let rect = cx.centered_cols(64, want.min(height * 3 / 4));
        let count = if self.is_loading() {
            "loading".to_string()
        } else {
            format!("{} runs", self.runs.len())
        };
        let badge_tone = if self.is_loading() { Tone::Accent } else { Tone::Neutral };
        let spec = PanelSpec::new("CI/CD")
            .sub("recent pipeline runs")
            .badge(&count, badge_tone)
            .hints(&[("Up/Down", "move"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        if self.runs.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading CI runs...", "Querying gh / glab in background");
            } else if let Some(ref err) = self.error {
                cx.empty_state(body, "No CI runs found", err);
            } else {
                cx.empty_state(body, "No CI runs found", "Needs the gh or glab CLI");
            }
            return;
        }
        let rows: Vec<TableRow> = self
            .runs
            .iter()
            .map(|run| {
                let (label, tone) = match run.status {
                    CiStatus::Completed => ("passed", Tone::Success),
                    CiStatus::Failed => ("failed", Tone::Danger),
                    CiStatus::InProgress => ("running", Tone::Warning),
                    CiStatus::Queued => ("queued", Tone::Neutral),
                };
                TableRow::new(vec![label.to_string(), run.name.clone(), run.branch.clone()]).tone(tone)
            })
            .collect();
        let vis = cx.rows_fit(body.h.saturating_sub(tk.row_h));
        let scroll = center_scroll(self.selected, rows.len(), vis);
        cx.table(
            body,
            &[Column::new("Status", Width::Cols(8)), Column::new("Workflow", Width::Flex(2)), Column::new("Branch", Width::Flex(1))],
            &rows,
            Some(self.selected),
            scroll,
        );
    }
}

pub enum CicdKey {
    Up,
    Down,
    Escape,
    Char(char),
}

fn fetch_runs_in(cwd: Option<&Path>, cancel: &AtomicBool) -> Result<Vec<CiRun>, String> {
    let mut gh = CmdSpec::new("gh")
        .args([
            "run", "list", "--limit", "10", "--json",
            "name,headBranch,status,conclusion,createdAt,databaseId",
        ])
        .timeout(CICD_TIMEOUT);
    if let Some(dir) = cwd {
        gh = gh.cwd(dir);
    }
    if let Ok(out) = run_spec_cancel(&gh, Some(cancel)) {
        if out.success {
            return Ok(CicdPanel::parse_gh_runs(&out.stdout_str()).unwrap_or_default());
        }
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Cancelled".into());
    }

    let mut glab_json = CmdSpec::new("glab")
        .args(["ci", "list", "--per-page", "10", "--output", "json"])
        .timeout(CICD_TIMEOUT);
    if let Some(dir) = cwd {
        glab_json = glab_json.cwd(dir);
    }
    if let Ok(out) = run_spec_cancel(&glab_json, Some(cancel)) {
        if out.success {
            if let Some(runs) = CicdPanel::parse_glab_json(&out.stdout_str()) {
                return Ok(runs);
            }
        }
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Cancelled".into());
    }

    let mut glab = CmdSpec::new("glab")
        .args(["ci", "list", "--per-page", "10"])
        .timeout(CICD_TIMEOUT);
    if let Some(dir) = cwd {
        glab = glab.cwd(dir);
    }
    if let Ok(out) = run_spec_cancel(&glab, Some(cancel)) {
        if out.success {
            return Ok(CicdPanel::parse_glab_runs(&out.stdout_str()).unwrap_or_default());
        }
    }

    Err("Needs the gh or glab CLI in a repository".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn parses_gh_json_with_escaped_quotes_and_braces() {
        let json = r#"[
            {"name":"CI {rust}, \"release\"","headBranch":"main","status":"completed","conclusion":"success","createdAt":"2026-01-01T00:00:00Z","databaseId":1},
            {"name":"Lint},{Test","headBranch":"feat/async","status":"completed","conclusion":"failure","createdAt":"2026-01-01T01:00:00Z","databaseId":2},
            {"name":"Deploy","headBranch":"main","status":"in_progress","conclusion":null,"createdAt":"2026-01-01T02:00:00Z","databaseId":3},
            {"name":"Nightly","headBranch":"main","status":"queued","conclusion":"","createdAt":"2026-01-01T03:00:00Z","databaseId":4},
            {"name":"CancelledJob","headBranch":"dev","status":"completed","conclusion":"cancelled","createdAt":"2026-01-01T04:00:00Z","databaseId":5}
        ]"#;
        let runs = CicdPanel::parse_gh_runs(json).expect("must parse");
        assert_eq!(runs.len(), 5);
        assert_eq!(runs[0].name, "CI {rust}, \"release\"");
        assert_eq!(runs[0].branch, "main");
        assert_eq!(runs[0].status, CiStatus::Completed);
        assert_eq!(runs[1].name, "Lint},{Test");
        assert_eq!(runs[1].status, CiStatus::Failed);
        assert_eq!(runs[2].status, CiStatus::InProgress);
        assert_eq!(runs[3].status, CiStatus::Queued);
        assert_eq!(runs[4].status, CiStatus::Failed);
    }

    #[test]
    fn rejects_invalid_or_empty_gh_json() {
        assert!(CicdPanel::parse_gh_runs("[]").is_none());
        assert!(CicdPanel::parse_gh_runs("not json").is_none());
        assert!(CicdPanel::parse_gh_runs("{}").is_none());
    }

    #[test]
    fn parses_glab_table() {
        let text = "ID  NAME  STATUS\n1   build passed\n2   test  running\n3   deploy failed\n";
        let runs = CicdPanel::parse_glab_runs(text).expect("must parse");
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].status, CiStatus::Completed);
        assert_eq!(runs[1].status, CiStatus::InProgress);
        assert_eq!(runs[2].status, CiStatus::Failed);
    }

    #[test]
    fn parses_glab_real_list_and_json() {
        let real = "Showing 3 pipelines on group/repo. (Page 1)\n\n(passed) • #12345 main (about 2 hours ago)\n(running) #12346 feat/x (1 minute ago)\n(failed) #12347 hotfix (3 days ago)\n";
        let runs = CicdPanel::parse_glab_runs(real).expect("must parse real glab");
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].name, "#12345");
        assert_eq!(runs[0].branch, "main");
        assert_eq!(runs[0].status, CiStatus::Completed);
        assert_eq!(runs[1].name, "#12346");
        assert_eq!(runs[1].branch, "feat/x");
        assert_eq!(runs[1].status, CiStatus::InProgress);
        assert_eq!(runs[2].status, CiStatus::Failed);

        let json = r#"[
            {"id": 99, "ref": "main", "status": "success", "source": "push", "created_at": "2026-01-01T00:00:00Z"},
            {"id": 100, "ref": "dev", "status": "failed", "source": "merge_request_event"}
        ]"#;
        let jruns = CicdPanel::parse_glab_runs(json).expect("must parse glab json");
        assert_eq!(jruns.len(), 2);
        assert_eq!(jruns[0].branch, "main");
        assert_eq!(jruns[0].status, CiStatus::Completed);
        assert_eq!(jruns[1].status, CiStatus::Failed);
    }

    #[test]
    fn new_initializes_last_fetch_to_none_and_error_clears_stale_runs() {
        let mut c = CicdPanel::new();
        assert!(c.last_fetch.is_none());
        c.runs.push(CiRun {
            name: "stale".into(),
            branch: "old".into(),
            status: CiStatus::Completed,
            conclusion: "success".into(),
            duration: String::new(),
            started_at: String::new(),
            url: String::new(),
        });
        c.task.spawn("err-test", true, |_| Err("boom".into()));
        // Wait briefly for the trivial closure to finish.
        for _ in 0..100 {
            if c.poll_async() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(c.runs.is_empty(), "stale runs must be cleared on error");
        assert_eq!(c.error.as_deref(), Some("boom"));
        assert!(c.last_fetch.is_some());
    }

    #[test]
    fn renders_runs_and_empty() {
        let mut c = CicdPanel::new();
        c.visible = true;
        let run = |n: &str, s: CiStatus| CiRun {
            name: n.into(),
            branch: "main".into(),
            status: s,
            conclusion: String::new(),
            duration: String::new(),
            started_at: String::new(),
            url: String::new(),
        };
        c.runs = vec![
            run("build", CiStatus::Completed),
            run("test-suite-with-long-name", CiStatus::Failed),
            run("deploy", CiStatus::InProgress),
            run("lint", CiStatus::Queued),
        ];
        c.selected = 1;
        each_theme("cicd", |b, w, h, f, t| c.render(b, w, h, f, t));
        c.runs.clear();
        each_theme("cicd-empty", |b, w, h, f, t| c.render(b, w, h, f, t));
    }
}
