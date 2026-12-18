use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const PS_TIMEOUT: Duration = Duration::from_secs(5);

pub struct ProcessTree {
    pub visible: bool,
    entries: Vec<ProcessInfo>,
    scroll: usize,
    error: Option<String>,
    shell_pid: Option<u32>,
    task: BgTask<Result<Vec<ProcessInfo>, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcessInfo {
    pid: u32,
    #[allow(dead_code)]
    ppid: u32,
    name: String,
    cpu: String,
    mem: String,
    depth: usize,
}

impl Default for ProcessTree {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessTree {
    pub fn new() -> Self {
        Self {
            visible: false,
            entries: Vec::new(),
            scroll: 0,
            error: None,
            shell_pid: None,
            task: BgTask::new(),
        }
    }

    /// Set the active pane's shell PID so the tree shows that shell and its
    /// descendants (instead of Rift's own process).
    pub fn set_shell_pid(&mut self, pid: Option<u32>) {
        self.shell_pid = pid;
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background `ps` refresh.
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

    /// Query the process table asynchronously. Never blocks the UI thread;
    /// call [`poll_async`] to adopt finished results.
    pub fn refresh(&mut self) {
        let root_pid = self.shell_pid.unwrap_or_else(std::process::id);
        self.error = None;
        self.task.spawn("process-tree", true, move |cancel| {
            fetch_tree(root_pid, cancel)
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(result) = self.task.poll() else {
            return false;
        };
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
                self.scroll = self.scroll.min(self.entries.len().saturating_sub(1));
            }
            Err(err) => {
                self.entries.clear();
                self.scroll = 0;
                self.error = Some(err);
            }
        }
        true
    }

    pub fn handle_key(&mut self, key: ProcTreeKey) {
        match key {
            ProcTreeKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
            ProcTreeKey::Up | ProcTreeKey::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            ProcTreeKey::Down | ProcTreeKey::Char('j') => {
                let max = self.entries.len().saturating_sub(1);
                self.scroll = (self.scroll + 1).min(max);
            }
            ProcTreeKey::Char('r') => self.refresh(),
            ProcTreeKey::Char(_) => {}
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

        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + (self.entries.len().max(3) + 1) * tk.row_h;
        let rect = cx.centered_cols(64, want.min(height * 3 / 4));
        let count = if self.is_loading() {
            "loading".to_string()
        } else if self.error.is_some() {
            "error".to_string()
        } else {
            format!("{} processes", self.entries.len())
        };
        let badge_tone = if self.is_loading() {
            Tone::Accent
        } else if self.error.is_some() {
            Tone::Danger
        } else {
            Tone::Neutral
        };
        let spec = PanelSpec::new("Process Tree")
            .badge(&count, badge_tone)
            .hints(&[("Up/Down", "scroll"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);
        if self.entries.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading process tree...", "Inspecting child processes in background");
            } else if let Some(ref err) = self.error {
                cx.empty_state(body, "Failed to query processes", err);
            } else {
                cx.empty_state(body, "No child processes", "");
            }
            return;
        }
        let rows: Vec<TableRow> = self
            .entries
            .iter()
            .map(|p| {
                TableRow::new(vec![
                    format!("{}{}", "  ".repeat(p.depth), p.name),
                    p.pid.to_string(),
                    format!("{}%", p.cpu),
                    format!("{}%", p.mem),
                ])
            })
            .collect();
        let vis = cx.rows_fit(body.h.saturating_sub(tk.row_h));
        let scroll = self.scroll.min(rows.len().saturating_sub(vis));
        cx.table(
            body,
            &[
                Column::new("Process", Width::Flex(1)),
                Column::new("PID", Width::Cols(7)).right(),
                Column::new("CPU", Width::Cols(6)).right(),
                Column::new("Mem", Width::Cols(6)).right(),
            ],
            &rows,
            None,
            scroll,
        );
    }
}

pub enum ProcTreeKey {
    Up,
    Down,
    Escape,
    Char(char),
}

fn fetch_tree(root_pid: u32, cancel: &AtomicBool) -> Result<Vec<ProcessInfo>, String> {
    let spec = CmdSpec::new("ps")
        .args(["-eo", "pid=,ppid=,pcpu=,pmem=,comm="])
        .timeout(PS_TIMEOUT);
    let out = run_spec_cancel(&spec, Some(cancel))?;
    if out.success {
        Ok(build_tree(&out.stdout_str(), root_pid))
    } else {
        let stderr = out.stderr_str();
        let msg = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("ps failed");
        Err(msg.trim().to_string())
    }
}

/// Build an indented descendant tree starting from `root_pid` using output of
/// `ps -eo pid=,ppid=,pcpu=,pmem=,comm=`. Guards against cycles.
fn build_tree(ps_output: &str, root_pid: u32) -> Vec<ProcessInfo> {
    let mut by_pid: HashMap<u32, ProcessInfo> = HashMap::new();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();

    for line in ps_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let cpu = parts.next().unwrap_or("0").to_string();
        let mem = parts.next().unwrap_or("0").to_string();
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            continue;
        }
        let raw_name = rest.join(" ");
        let name = raw_name.rsplit('/').next().unwrap_or(&raw_name).to_string();

        by_pid.insert(
            pid,
            ProcessInfo {
                pid,
                ppid,
                name,
                cpu,
                mem,
                depth: 0,
            },
        );
        if ppid != pid {
            children.entry(ppid).or_default().push(pid);
        }
    }

    for list in children.values_mut() {
        list.sort_unstable();
    }

    let mut result = Vec::new();
    let mut visited = HashSet::new();

    fn walk(
        pid: u32,
        depth: usize,
        by_pid: &HashMap<u32, ProcessInfo>,
        children: &HashMap<u32, Vec<u32>>,
        visited: &mut HashSet<u32>,
        out: &mut Vec<ProcessInfo>,
    ) {
        if !visited.insert(pid) {
            return;
        }
        if let Some(info) = by_pid.get(&pid) {
            let mut node = info.clone();
            node.depth = depth;
            out.push(node);
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                walk(kid, depth + 1, by_pid, children, visited, out);
            }
        }
    }

    if by_pid.contains_key(&root_pid) {
        walk(root_pid, 0, &by_pid, &children, &mut visited, &mut result);
    } else if let Some(kids) = children.get(&root_pid) {
        for &kid in kids {
            walk(kid, 0, &by_pid, &children, &mut visited, &mut result);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_multi_level_descendant_tree_from_shell_pid() {
        let ps = "\
  100    1  0.1  0.5 /Applications/Rift.app/Contents/MacOS/rift
  200  100  0.0  0.2 -zsh
  201  200 12.5  3.1 /usr/local/bin/cargo
  202  201 99.0 10.4 /usr/local/bin/rustc
  203  200  0.0  0.1 sleep
  999    1  1.0  1.0 unrelated-daemon
";
        let tree = build_tree(ps, 200);
        let summary: Vec<(u32, usize, &str)> = tree.iter().map(|p| (p.pid, p.depth, p.name.as_str())).collect();
        assert_eq!(
            summary,
            vec![
                (200, 0, "-zsh"),
                (201, 1, "cargo"),
                (202, 2, "rustc"),
                (203, 1, "sleep"),
            ]
        );
    }

    #[test]
    fn guards_against_pid_cycles() {
        let ps = "10 20 0.0 0.0 a\n20 10 0.0 0.0 b\n";
        let tree = build_tree(ps, 10);
        assert_eq!(tree.len(), 2);
    }

    #[test]
    fn supports_bounded_scrolling() {
        let mut pt = ProcessTree::new();
        pt.entries = build_tree("1 0 0 0 a\n2 1 0 0 b\n3 2 0 0 c\n", 1);
        for _ in 0..10 {
            pt.handle_key(ProcTreeKey::Down);
        }
        assert_eq!(pt.scroll, 2);
        pt.handle_key(ProcTreeKey::Up);
        assert_eq!(pt.scroll, 1);
    }
}
