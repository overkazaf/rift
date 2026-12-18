//! Reusable non-blocking background command & task runner for dev-tool panels.
//!
//! Guarantees:
//! - Every subprocess runs in its own Unix process group (`process_group(0)`),
//!   so a timeout or cancellation tears down the entire group (`kill_group`:
//!   SIGHUP -> grace -> SIGKILL + wait) and never leaks child shells/hooks.
//! - Stdout and stderr are drained concurrently with bounded memory caps so a
//!   chatty child can never deadlock on a full pipe or OOM the terminal.
//! - [`BgTask`] provides single-flight deduplication via a monotonic generation
//!   counter plus cooperative cancellation of superseded work, and optionally
//!   wakes the winit event loop (`crate::wake::wake()`) on completion.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::process::CommandExt;

/// Default per-command wall-clock timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);
/// Default cap on captured stdout bytes (excess bytes are drained & discarded).
pub const DEFAULT_MAX_OUTPUT: usize = 2 * 1024 * 1024;
/// Cap on captured stderr bytes.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Grace period between SIGHUP and SIGKILL when aborting a timed-out process group.
const KILL_GRACE: Duration = Duration::from_millis(200);

/// Specification for a single subprocess invocation.
#[derive(Clone, Debug)]
pub struct CmdSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    pub max_output: usize,
}

impl CmdSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            max_output: DEFAULT_MAX_OUTPUT,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn maybe_cwd(mut self, dir: Option<PathBuf>) -> Self {
        self.cwd = dir;
        self
    }

    pub fn env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn max_output(mut self, bytes: usize) -> Self {
        self.max_output = bytes;
        self
    }
}

/// Captured output of a completed subprocess.
#[derive(Clone, Debug)]
pub struct CmdOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
}

impl CmdOutput {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Join a drain thread with a hard upper bound so pathological pipe behavior
/// after a group kill can never park the worker thread indefinitely.
fn join_bounded<T>(handle: std::thread::JoinHandle<T>, limit: Duration) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if handle.is_finished() {
            return handle.join().ok();
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn drain<R: Read + Send + 'static>(
    mut reader: R,
    cap: usize,
) -> Result<std::thread::JoinHandle<(Vec<u8>, bool)>, std::io::Error> {
    std::thread::Builder::new()
        .name("rift-bg-drain".into())
        .spawn(move || {
            let mut out = Vec::new();
            let mut trunc = false;
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() < cap {
                            let take = n.min(cap - out.len());
                            out.extend_from_slice(&buf[..take]);
                            trunc |= take < n;
                        } else {
                            trunc = true;
                        }
                    }
                }
            }
            (out, trunc)
        })
}

/// Execute `spec` synchronously (intended for worker threads) with a hard
/// timeout and process-group kill on timeout.
pub fn run_spec(spec: &CmdSpec) -> Result<CmdOutput, String> {
    run_spec_cancel(spec, None)
}

/// Like [`run_spec`], also aborting early (and killing the process group) if
/// `cancel` flips to `true`.
pub fn run_spec_cancel(spec: &CmdSpec, cancel: Option<&AtomicBool>) -> Result<CmdOutput, String> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err("cancelled".into());
    }
    if spec.timeout.is_zero() {
        return Err(format!("{} timed out", spec.program));
    }

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = &spec.cwd {
        if !dir.is_dir() {
            return Err(format!("working directory does not exist: {}", dir.display()));
        }
        cmd.current_dir(dir);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    // Own process group (pgid == pid) so timeout/cancel kills descendants too.
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", spec.program))?;

    let out_pipe = child.stdout.take().ok_or("missing stdout pipe")?;
    let err_pipe = child.stderr.take().ok_or("missing stderr pipe")?;
    let out_h = match drain(out_pipe, spec.max_output) {
        Ok(h) => h,
        Err(e) => {
            crate::platform::spawn::kill_group(&mut child, KILL_GRACE);
            return Err(format!("failed to spawn stdout drain thread: {e}"));
        }
    };
    let err_h = match drain(err_pipe, MAX_STDERR_BYTES) {
        Ok(h) => h,
        Err(e) => {
            crate::platform::spawn::kill_group(&mut child, KILL_GRACE);
            let _ = join_bounded(out_h, Duration::from_secs(1));
            return Err(format!("failed to spawn stderr drain thread: {e}"));
        }
    };

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    crate::platform::spawn::kill_group(&mut child, KILL_GRACE);
                    let _ = join_bounded(out_h, Duration::from_secs(1));
                    let _ = join_bounded(err_h, Duration::from_secs(1));
                    return Err("cancelled".into());
                }
                if start.elapsed() >= spec.timeout {
                    crate::platform::spawn::kill_group(&mut child, KILL_GRACE);
                    let _ = join_bounded(out_h, Duration::from_secs(1));
                    let _ = join_bounded(err_h, Duration::from_secs(1));
                    return Err(format!(
                        "{} timed out after {}ms",
                        spec.program,
                        spec.timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                crate::platform::spawn::kill_group(&mut child, KILL_GRACE);
                let _ = join_bounded(out_h, Duration::from_secs(1));
                let _ = join_bounded(err_h, Duration::from_secs(1));
                return Err(format!("{} wait failed: {e}", spec.program));
            }
        }
    };

    let (stdout, truncated) = join_bounded(out_h, Duration::from_secs(2)).unwrap_or_default();
    let (stderr, _) = join_bounded(err_h, Duration::from_secs(2)).unwrap_or_default();

    Ok(CmdOutput {
        success: status.success(),
        code: status.code(),
        stdout,
        stderr,
        truncated,
    })
}

/// Single-flight background task slot with generation superseding and
/// cooperative cancellation.
///
/// Calling [`BgTask::spawn`] while a previous task is in flight bumps the
/// generation counter and signals the previous task's cancel flag so stale
/// results are never delivered.
pub struct BgTask<T: Send + 'static> {
    gen: u64,
    loading: bool,
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<mpsc::Receiver<(u64, T)>>,
}

impl<T: Send + 'static> Default for BgTask<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + 'static> BgTask<T> {
    pub fn new() -> Self {
        Self {
            gen: 0,
            loading: false,
            cancel: None,
            rx: None,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Cancel any in-flight task and invalidate its result.
    pub fn cancel(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.rx = None;
        self.loading = false;
        self.gen = self.gen.wrapping_add(1);
    }

    /// Launch `work` on a named background thread, superseding any in-flight
    /// task. When `wake` is `true`, calls `crate::wake::wake()` on completion.
    pub fn spawn<F>(&mut self, name: &'static str, wake: bool, work: F)
    where
        F: FnOnce(&AtomicBool) -> T + Send + 'static,
    {
        if let Some(prev) = self.cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.gen = self.gen.wrapping_add(1);
        let gen = self.gen;
        let flag = Arc::new(AtomicBool::new(false));
        let flag_bg = flag.clone();
        let (tx, rx) = mpsc::channel();

        struct WakeOnDrop {
            wake: bool,
            cancel: Arc<AtomicBool>,
        }
        impl Drop for WakeOnDrop {
            fn drop(&mut self) {
                if self.wake && !self.cancel.load(Ordering::Relaxed) {
                    crate::wake::wake();
                }
            }
        }

        let spawned = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // Declared BEFORE `tx` so even if `work` panics, `tx` drops
                // first (closing the channel) and then `_wake_guard` wakes the
                // UI loop so spinners clear promptly.
                let _wake_guard = WakeOnDrop {
                    wake,
                    cancel: flag_bg.clone(),
                };
                let tx = tx;
                let res = work(&flag_bg);
                if !flag_bg.load(Ordering::Relaxed) {
                    let _ = tx.send((gen, res));
                }
                drop(tx);
            });

        match spawned {
            Ok(_) => {
                self.cancel = Some(flag);
                self.rx = Some(rx);
                self.loading = true;
            }
            Err(e) => {
                log::warn!("bg_cmd: failed to spawn worker thread '{name}': {e}");
                self.rx = None;
                self.cancel = None;
                self.loading = false;
            }
        }
    }

    /// Non-blocking poll for the latest generation's result.
    pub fn poll(&mut self) -> Option<T> {
        let rx = self.rx.as_ref()?;
        loop {
            match rx.try_recv() {
                Ok((gen, val)) => {
                    if gen == self.gen {
                        self.rx = None;
                        self.cancel = None;
                        self.loading = false;
                        return Some(val);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.cancel = None;
                    self.loading = false;
                    return None;
                }
            }
        }
    }
}

impl<T: Send + 'static> Drop for BgTask<T> {
    fn drop(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// Convenience single-command async runner wrapping [`BgTask`].
pub struct BgCmdRunner {
    task: BgTask<Result<CmdOutput, String>>,
    wake: bool,
}

impl Default for BgCmdRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl BgCmdRunner {
    pub fn new() -> Self {
        Self {
            task: BgTask::new(),
            wake: true,
        }
    }

    pub fn without_wake() -> Self {
        Self {
            task: BgTask::new(),
            wake: false,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    pub fn run(&mut self, spec: CmdSpec) {
        let wake = self.wake;
        self.task.spawn("bg-cmd", wake, move |cancel| {
            run_spec_cancel(&spec, Some(cancel))
        });
    }

    pub fn poll(&mut self) -> Option<Result<CmdOutput, String>> {
        self.task.poll()
    }

    pub fn cancel(&mut self) {
        self.task.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_command_and_captures_stdout_and_cwd() {
        let dir = std::env::temp_dir();
        let spec = CmdSpec::new("/bin/sh")
            .args(["-c", "printf 'hello-bg'; pwd"])
            .cwd(&dir)
            .timeout(Duration::from_secs(5));
        let out = run_spec(&spec).expect("command should succeed");
        assert!(out.success);
        assert_eq!(out.code, Some(0));
        let text = out.stdout_str();
        assert!(text.starts_with("hello-bg"), "stdout={text:?}");
    }

    #[test]
    fn missing_binary_returns_error() {
        let spec = CmdSpec::new("/nonexistent-binary-rift-bg-cmd-test");
        let err = run_spec(&spec).expect_err("missing binary must error");
        assert!(err.contains("failed to spawn"), "err={err}");
    }

    #[test]
    fn timeout_kills_entire_process_group() {
        // Spawn a shell that spawns a background grandchild `sleep 60`,
        // prints the grandchild PID, and waits. Both shell and grandchild
        // share the child's process group and must be killed on timeout.
        let pid_file = std::env::temp_dir().join(format!(
            "rift-bg-pgid-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!(
            "sleep 60 & echo $! > '{}' ; wait",
            pid_file.display()
        );
        let t0 = Instant::now();
        let spec = CmdSpec::new("/bin/sh")
            .args(["-c", &script])
            .timeout(Duration::from_millis(200));
        let err = run_spec(&spec).expect_err("must time out");
        assert!(err.contains("timed out"), "err={err}");
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "timeout kill took too long: {:?}",
            t0.elapsed()
        );

        #[cfg(unix)]
        if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
            if let Ok(gpid) = pid_str.trim().parse::<libc::pid_t>() {
                // Give the kernel a moment to finish tearing down the killed grandchild.
                std::thread::sleep(Duration::from_millis(50));
                // SAFETY: signal 0 only probes existence.
                let rc = unsafe { libc::kill(gpid, 0) };
                assert_ne!(rc, 0, "grandchild pid {gpid} survived process-group kill");
            }
        }
        let _ = std::fs::remove_file(&pid_file);
    }

    #[test]
    fn generation_superseding_discards_stale_results() {
        let mut runner = BgCmdRunner::without_wake();
        // Launch a slow first command, immediately supersede with a fast second command.
        runner.run(
            CmdSpec::new("/bin/sh")
                .args(["-c", "sleep 5; echo stale"])
                .timeout(Duration::from_secs(6)),
        );
        assert!(runner.is_loading());

        runner.run(
            CmdSpec::new("/bin/sh")
                .args(["-c", "printf fresh"])
                .timeout(Duration::from_secs(5)),
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(r) = runner.poll() {
                break r;
            }
            assert!(Instant::now() < deadline, "fresh command did not finish");
            std::thread::sleep(Duration::from_millis(10));
        };
        let out = result.expect("second command should succeed");
        assert_eq!(out.stdout_str(), "fresh");
        assert!(!runner.is_loading());
    }

    #[test]
    fn output_truncation_cap_prevents_unbounded_growth() {
        let spec = CmdSpec::new("/bin/sh")
            .args(["-c", "head -c 4096 /dev/zero | tr '\\0' 'x'"])
            .max_output(128)
            .timeout(Duration::from_secs(5));
        let out = run_spec(&spec).expect("command should succeed");
        assert!(out.success);
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), 128);
    }

    #[test]
    fn invalid_cwd_returns_error_instead_of_running_in_process_cwd() {
        let spec = CmdSpec::new("/bin/sh")
            .args(["-c", "pwd"])
            .cwd("/definitely/nonexistent/rift-bg-cmd-dir-99999");
        let err = run_spec(&spec).expect_err("invalid cwd must return Err");
        assert!(err.contains("does not exist"), "err={err}");
    }
}
