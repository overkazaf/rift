use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec, CmdSpec};

const GIT_BRANCH_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Clone)]
pub struct TermContext {
    pub os: String,
    pub shell: String,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub project_type: Option<String>,
    pub recent_commands: Vec<String>,
}

impl TermContext {
    pub fn collect() -> Self {
        Self::collect_in(None)
    }

    /// Collect terminal context rooted at `cwd` (falling back to the process
    /// working directory if `cwd` is absent or empty). Call off the UI thread:
    /// spawns `git -C <cwd>` with a short timeout and stats project files.
    pub fn collect_in(cwd: Option<&str>) -> Self {
        let cwd_path: Option<PathBuf> = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok());
        let cwd_str = cwd_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let git_branch = cwd_path.as_deref().and_then(detect_git_branch_in);
        let project_type = cwd_path.as_deref().and_then(detect_project_type_in);
        Self {
            os: std::env::consts::OS.to_string(),
            shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
            cwd: cwd_str,
            git_branch,
            project_type,
            recent_commands: Vec::new(),
        }
    }

    pub fn with_recent(mut self, commands: Vec<String>) -> Self {
        self.recent_commands = commands;
        self
    }
}

fn detect_git_branch_in(dir: &Path) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let spec = CmdSpec::new("git")
        .arg("-C")
        .arg(dir.to_string_lossy().into_owned())
        .arg("--no-optional-locks")
        .args(["branch", "--show-current"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .timeout(GIT_BRANCH_TIMEOUT)
        .max_output(4096);
    let out = run_spec(&spec).ok()?;
    if out.success {
        let branch = out.stdout_str().trim().to_string();
        if branch.is_empty() {
            None
        } else {
            Some(branch)
        }
    } else {
        None
    }
}

fn detect_project_type_in(dir: &Path) -> Option<String> {
    let indicators = [
        ("Cargo.toml", "rust"),
        ("package.json", "node"),
        ("go.mod", "go"),
        ("pyproject.toml", "python"),
        ("requirements.txt", "python"),
        ("Gemfile", "ruby"),
        ("pom.xml", "java"),
        ("build.gradle", "java"),
        ("CMakeLists.txt", "cpp"),
        ("Makefile", "make"),
    ];
    for (file, ptype) in &indicators {
        if dir.join(file).exists() {
            return Some(ptype.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_in_inspects_target_cwd_for_project_type() {
        let dir = std::env::temp_dir().join(format!("rift-term-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("go.mod"), "module example.com/test\n").unwrap();

        let ctx = TermContext::collect_in(Some(dir.to_str().unwrap()));
        assert_eq!(ctx.cwd, dir.display().to_string());
        assert_eq!(ctx.project_type.as_deref(), Some("go"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
