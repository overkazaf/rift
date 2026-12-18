//! Budgeted impact analysis (file counts, git state). Everything here runs on
//! a worker thread and is abandoned when the shared time budget runs out, so
//! the UI thread never waits more than [`BUDGET_MS`] in total, whatever the
//! size of the tree or the state of the repository.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::tools::bg_cmd::{run_spec, CmdSpec};

/// Total wall-clock budget for all analyses of one preview.
/// Kept short so pressing Enter never stalls the UI thread.
pub const BUDGET_MS: u64 = 120;
/// Short-TTL cache for git introspection results in the same repo/args.
const GIT_CACHE_TTL: Duration = Duration::from_secs(2);
/// The directory walker gives up after this many entries.
const MAX_ENTRIES: usize = 500_000;
/// Cap on git stdout read during impact preview.
const MAX_GIT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub struct Budget {
    deadline: Instant,
    /// When false every analysis is skipped (classification-only pass).
    pub enabled: bool,
}

impl Budget {
    pub fn new(enabled: bool) -> Self {
        Self { deadline: Instant::now() + Duration::from_millis(BUDGET_MS), enabled }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    Skipped,
    Missing,
    File(u64),
    /// Entries (files + dirs) seen below the directory; `complete == false`
    /// means the walk stopped early, so the real count is at least `entries`.
    Dir { entries: usize, complete: bool },
}

pub fn scan_path(path: &Path, budget: &Budget) -> Scan {
    let remaining = budget.remaining();
    if !budget.enabled || remaining.is_zero() {
        return Scan::Skipped;
    }
    let counter = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel::<Scan>();
    let root: PathBuf = path.to_path_buf();
    let c2 = counter.clone();
    let deadline = budget.deadline;
    // Run even the initial `symlink_metadata` on the worker thread so a stalled
    // NFS/FUSE/iCloud mount cannot freeze the main UI thread on Enter.
    let spawn_res = std::thread::Builder::new()
        .name("rift-preview-scan".into())
        .spawn(move || {
            let meta = match std::fs::symlink_metadata(&root) {
                Ok(m) => m,
                Err(_) => {
                    let _ = tx.send(Scan::Missing);
                    return;
                }
            };
            if !meta.is_dir() {
                let _ = tx.send(Scan::File(meta.len()));
                return;
            }
            let mut stack = vec![root];
            let mut complete = true;
            let mut n = 0usize;
            'walk: while let Some(dir) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for entry in rd.flatten() {
                    n += 1;
                    if n & 0xFF == 0 {
                        c2.store(n, Ordering::Relaxed);
                        if Instant::now() >= deadline || n >= MAX_ENTRIES {
                            complete = false;
                            break 'walk;
                        }
                    }
                    // Symlinks are counted but never followed.
                    if entry.file_type().map_or(false, |t| t.is_dir()) {
                        stack.push(entry.path());
                    }
                }
            }
            c2.store(n, Ordering::Relaxed);
            let _ = tx.send(Scan::Dir { entries: n, complete });
        });
    if spawn_res.is_err() {
        return Scan::Skipped;
    }
    match rx.recv_timeout(remaining) {
        Ok(scan) => scan,
        Err(_) => {
            let seen = counter.load(Ordering::Relaxed);
            if seen > 0 {
                Scan::Dir { entries: seen, complete: false }
            } else {
                Scan::Skipped
            }
        }
    }
}

/// Fast, non-subprocess check for whether `cwd` (or a nearby ancestor) has a
/// `.git` directory or worktree pointer file. Skips spawning `git` on Enter
/// when outside any repository.
fn looks_like_git_repo(cwd: Option<&Path>) -> bool {
    let owned;
    let start: &Path = match cwd {
        Some(p) => p,
        None => {
            let Ok(cur) = std::env::current_dir() else {
                return false;
            };
            owned = cur;
            &owned
        }
    };
    let mut cur = Some(start);
    for _ in 0..32 {
        let Some(dir) = cur else { break };
        if dir.join(".git").exists() {
            return true;
        }
        cur = dir.parent();
    }
    false
}

struct GitCacheEntry {
    cwd: Option<PathBuf>,
    args: Vec<String>,
    at: Instant,
    value: Option<String>,
}

fn git_cache() -> &'static Mutex<Option<GitCacheEntry>> {
    static CACHE: OnceLock<Mutex<Option<GitCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Run `git <args>` in `cwd`; `None` on failure, non-zero exit or timeout.
///
/// Executes on a bounded worker thread so the UI thread never waits past
/// `budget.remaining()` (even if `bg_cmd`'s process-group teardown needs extra
/// time), skips spawning `git` entirely outside git repositories, and caches
/// identical repo queries briefly to avoid redundant subprocesses.
pub fn git(cwd: Option<&Path>, args: &[&str], budget: &Budget) -> Option<String> {
    let remaining = budget.remaining();
    if !budget.enabled || remaining.is_zero() {
        return None;
    }
    let is_repo_query = args.first().copied() != Some("--version");
    let args_vec: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    let cwd_owned = cwd.map(Path::to_path_buf);

    if is_repo_query {
        if let Ok(guard) = git_cache().lock() {
            if let Some(ref entry) = *guard {
                if entry.at.elapsed() < GIT_CACHE_TTL
                    && entry.cwd == cwd_owned
                    && entry.args == args_vec
                {
                    return entry.value.clone();
                }
            }
        }
    }

    let (tx, rx) = mpsc::channel::<Option<String>>();
    let cwd_worker = cwd_owned.clone();
    let args_worker = args_vec.clone();
    let spawn_res = std::thread::Builder::new()
        .name("rift-preview-git".into())
        .spawn(move || {
            if is_repo_query && !looks_like_git_repo(cwd_worker.as_deref()) {
                let _ = tx.send(None);
                return;
            }
            let mut spec = CmdSpec::new("git")
                .arg("--no-optional-locks")
                .args(args_worker.iter().map(String::as_str))
                // git prompts for credentials on /dev/tty (not stdin), so null stdin
                // alone is not enough: fail fast instead of hanging on private repos.
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .timeout(remaining)
                .max_output(MAX_GIT_BYTES);
            if let Some(ref dir) = cwd_worker {
                spec = spec.cwd(dir);
            }
            let res = match run_spec(&spec) {
                Ok(out) if out.success => Some(out.stdout_str()),
                _ => None,
            };
            let _ = tx.send(res);
        });
    if spawn_res.is_err() {
        return None;
    }
    let result = rx.recv_timeout(remaining).ok().flatten();
    if is_repo_query {
        if let Ok(mut guard) = git_cache().lock() {
            *guard = Some(GitCacheEntry {
                cwd: cwd_owned,
                args: args_vec,
                at: Instant::now(),
                value: result.clone(),
            });
        }
    }
    result
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.0}K", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_counts_and_respects_budget() {
        let d = std::env::temp_dir().join(format!("rift-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/f"), b"x").unwrap();
        std::fs::write(d.join("g"), b"yy").unwrap();
        let b = Budget::new(true);
        assert_eq!(scan_path(&d, &b), Scan::Dir { entries: 4, complete: true });
        assert_eq!(scan_path(&d.join("g"), &b), Scan::File(2));
        assert_eq!(scan_path(&d.join("nope"), &b), Scan::Missing);
        assert_eq!(scan_path(&d, &Budget::new(false)), Scan::Skipped);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn git_respects_disabled_and_expired_budget() {
        assert!(git(None, &["--version"], &Budget::new(false)).is_none());
        let expired = Budget {
            deadline: Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now),
            enabled: true,
        };
        assert!(git(None, &["--version"], &expired).is_none());
        let ver = git(None, &["--version"], &Budget::new(true));
        assert!(ver.as_deref().is_some_and(|s| s.contains("git version")), "ver={ver:?}");
    }
}
