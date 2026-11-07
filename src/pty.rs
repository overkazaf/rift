//! Local PTY: shell process, bounded output channel, child reaping.
//!
//! Output path: a reader thread pulls up to 64 KB at a time from the PTY master
//! and pushes it into a *bounded* channel ([`CHANNEL_CHUNKS`] chunks). When the UI
//! thread falls behind the channel fills, the reader blocks, the kernel PTY
//! buffer fills and the child is throttled by its own `write()` blocking - the
//! correct flow control for `yes` / `cat big.log`. Memory is therefore capped at
//! roughly `CHANNEL_CHUNKS * READ_CHUNK` (4 MB) per pane regardless of UI stalls.
//!
//! The reader polls the master fd with a short timeout (`READER_POLL_MS`)
//! instead of blocking in `read()`, so it can check the shutdown flag set by
//! `Drop` and exit even when *no EOF can arrive*: background jobs (`cmd &`,
//! daemons) keep the slave tty open after the shell is gone, and a reader
//! parked on a blocking read used to leak one thread + fd set per closed pane
//! until `openpty` hit EMFILE and opening the next tab/split panicked.
//!
//! Lifecycle: a reaper thread owns the `Child` and `wait()`s on it, so exited
//! shells never linger as zombies; dropping the [`Pty`] sends SIGHUP to the
//! shell's process group and escalates to SIGKILL if it ignores it.

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use winit::event_loop::EventLoopProxy;

/// Bytes requested per `read()` from the PTY master.
pub const READ_CHUNK: usize = 64 * 1024;
/// Channel capacity in chunks (64 x 64 KB = 4 MB worst case in flight).
pub const CHANNEL_CHUNKS: usize = 64;
/// Grace period between SIGHUP and SIGKILL when a pane is closed.
const KILL_GRACE: Duration = Duration::from_secs(2);
/// Delay between the child exiting and the exit being published, so the reader
/// thread can deliver the last output first ("[process exited]" comes after it).
const EXIT_PUBLISH_DELAY: Duration = Duration::from_millis(120);
/// How often the reader thread wakes from `poll()` to check the shutdown flag,
/// i.e. the worst-case delay between closing a pane and its reader thread (and
/// its master-fd dup) being gone - even when no EOF can ever arrive because an
/// orphan process still holds the slave tty open.
const READER_POLL_MS: i32 = 250;

/// Called from background threads when new data / state is available.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

const RUNNING: i64 = i64::MIN;

struct ChildState {
    /// `RUNNING`, or the exit code (published after `EXIT_PUBLISH_DELAY`).
    code: AtomicI64,
    /// Set the instant `wait()` returns (the child is reaped; its pid is free).
    reaped: AtomicBool,
}

pub struct Pty {
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    rx: mpsc::Receiver<Vec<u8>>,
    /// True while a wake-up for pending data is already in flight; keeps the
    /// reader from posting one event-loop event per chunk during floods.
    wake_pending: Arc<AtomicBool>,
    /// Set by `Drop`: tells the reader thread to stop polling and exit even
    /// though no EOF can arrive (orphan processes still hold the slave open).
    shutdown: Arc<AtomicBool>,
    pid: Option<u32>,
    state: Arc<ChildState>,
    /// The reader thread's handle. Production code never joins it - dropping
    /// the `Pty` detaches, and the thread exits itself via `shutdown` - but
    /// the leak-regression test below polls `is_finished()` on it.
    #[allow(dead_code)]
    reader_thread: Option<thread::JoinHandle<()>>,
}

impl Pty {
    /// Spawn the user's shell in `cwd` (when it is an existing directory) with
    /// extra environment variables
    /// (e.g. `RIFT_PANE_ID`, which lets `rift agent-event` find its pane).
    pub fn spawn_with_env(
        cols: u16,
        rows: u16,
        proxy: EventLoopProxy<()>,
        cwd: Option<&str>,
        env: &[(&str, String)],
    ) -> Self {
        // Launches the user's shell with OSC 133/OSC 7 shell integration
        // injected (see shell_integration; opt out with RIFT_NO_SHELL_INTEGRATION).
        let mut cmd = crate::shell_integration::build_shell_command();
        if let Some(dir) = cwd.filter(|d| std::path::Path::new(d).is_dir()) {
            cmd.cwd(dir);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let waker: Waker = Arc::new(move || {
            let _ = proxy.send_event(());
        });
        Self::spawn_cmd(cols, rows, cmd, waker).expect("Failed to spawn shell")
    }

    /// Spawn `cmd` on a fresh PTY. `waker` is invoked from the reader / reaper
    /// threads when output arrives (coalesced) or the child exits.
    pub fn spawn_cmd(cols: u16, rows: u16, cmd: CommandBuilder, waker: Waker) -> Result<Self, String> {
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("openpty: {e}"))?;
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| format!("spawn: {e}"))?;
        let pid = child.process_id();
        drop(pair.slave);

        // The reader needs a raw fd it owns for its whole life: `try_clone_reader`
        // hides its fd behind `dyn Read` (no `AsRawFd` through the trait object),
        // and polling the master's fd number instead would dangle once `Drop`
        // closes the master - the number could be recycled while we still poll
        // it. So dup the master fd ourselves: the dup shares the PTY's open file
        // description, so reads behave exactly like `try_clone_reader`'s, and
        // the number stays valid until this thread exits and releases it.
        let master_fd = pair.master.as_raw_fd().ok_or("master pty has no raw fd")?;
        // SAFETY: master_fd is live (owned by pair.master, which outlives the
        // reader); dup only clones a descriptor-table entry and cannot disturb
        // the PTY. A failure (e.g. EMFILE) is surfaced, not ignored.
        let reader_fd = unsafe { libc::dup(master_fd) };
        if reader_fd < 0 {
            return Err(format!("dup master fd: {}", std::io::Error::last_os_error()));
        }
        let mut reader = unsafe { File::from_raw_fd(reader_fd) };
        let writer = pair.master.take_writer().map_err(|e| format!("take writer: {e}"))?;

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(CHANNEL_CHUNKS);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        // Clones for the reader thread: the originals stay with the reaper
        // thread below and the `Pty` struct.
        let (reader_wake, reader_shutdown) = (wake_pending.clone(), shutdown.clone());
        let reader_waker = waker.clone();
        let reader_thread = thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let waker = reader_waker;
                let wake_pending = reader_wake;
                let shutdown = reader_shutdown;
                // Fixed fd number for poll(): the File is owned by this thread,
                // so the number cannot be recycled while we are using it.
                let fd = reader.as_raw_fd();
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    // Exit even when no EOF can ever arrive: background jobs
                    // (`cmd &`) keep the slave tty open after the pane is gone.
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let mut fds = [libc::pollfd { fd, events: libc::POLLIN, revents: 0 }];
                    // SAFETY: `fds` is a valid one-element pollfd array for the
                    // duration of the call; the timeout bounds the wait so the
                    // shutdown flag is honoured promptly.
                    match unsafe { libc::poll(fds.as_mut_ptr(), 1, READER_POLL_MS) } {
                        -1 => {
                            // Signals (SIGWINCH on resize, ...) interrupt poll; retry.
                            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                                break;
                            }
                            continue;
                        }
                        0 => continue, // timed out; loop top re-checks `shutdown`
                        _ => {}
                    }
                    if (fds[0].revents & libc::POLLNVAL) != 0 {
                        break; // our own fd went bad; reading it would just spin
                    }
                    // POLLHUP/POLLERR still ask for a final read: drain whatever
                    // is buffered before the EIO / EOF below ends the thread.
                    if (fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) == 0 {
                        continue;
                    }
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            // Blocks while the channel is full (backpressure).
                            if tx.send(buf[..n].to_vec()).is_err() {
                                return;
                            }
                            if !wake_pending.swap(true, Ordering::AcqRel) {
                                waker();
                            }
                        }
                    }
                }
                // EOF or shutdown: let the UI notice the channel disconnect.
                drop(tx);
                waker();
            })
            .map_err(|e| format!("reader thread: {e}"))?;

        let state = Arc::new(ChildState { code: AtomicI64::new(RUNNING), reaped: AtomicBool::new(false) });
        {
            let state = state.clone();
            thread::Builder::new()
                .name("pty-reaper".into())
                .spawn(move || {
                    let code = match child.wait() {
                        Ok(status) => status.exit_code() as i64,
                        Err(_) => 255,
                    };
                    state.reaped.store(true, Ordering::Release);
                    thread::sleep(EXIT_PUBLISH_DELAY);
                    state.code.store(code, Ordering::Release);
                    waker();
                })
                .map_err(|e| format!("reaper thread: {e}"))?;
        }

        Ok(Self { writer, master: pair.master, rx, wake_pending, shutdown, pid, state, reader_thread: Some(reader_thread) })
    }

    #[allow(dead_code)]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Process group currently in the PTY's foreground (`tcgetpgrp` on the
    /// master). Equals the shell's pid while the shell itself is at the prompt.
    pub fn foreground_pgid(&self) -> Option<u32> {
        if self.is_reaped() {
            return None;
        }
        self.master.process_group_leader().filter(|p| *p > 0).map(|p| p as u32)
    }

    /// Exit code once the child has exited and its output had time to drain.
    pub fn exit_status(&self) -> Option<u32> {
        match self.state.code.load(Ordering::Acquire) {
            RUNNING => None,
            c => Some(c as u32),
        }
    }

    /// Has the child been reaped (no zombie, pid released)?
    pub fn is_reaped(&self) -> bool {
        self.state.reaped.load(Ordering::Acquire)
    }

    /// Next pending output chunk, if any.
    pub fn try_read(&self) -> Option<Vec<u8>> {
        match self.rx.try_recv() {
            Ok(v) => Some(v),
            Err(mpsc::TryRecvError::Empty) => {
                // Re-arm the reader's wake-up *before* the final check so a chunk
                // pushed in between cannot be missed.
                self.wake_pending.store(false, Ordering::Release);
                self.rx.try_recv().ok()
            }
            Err(mpsc::TryRecvError::Disconnected) => None,
        }
    }

    /// Ask the shell to go away: SIGHUP to its process group now, SIGKILL after
    /// a grace period if it is still alive. Idempotent; also run from `Drop`.
    pub fn hangup(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.filter(|p| *p > 1) {
            if self.is_reaped() {
                return;
            }
            // SAFETY: plain signal syscalls on a pid we spawned; failures (ESRCH) are ignored.
            // The shell is a session leader (portable-pty setsid), so pgid == pid.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGHUP);
            }
            let state = self.state.clone();
            let _ = thread::Builder::new().name("pty-killer".into()).spawn(move || {
                thread::sleep(KILL_GRACE);
                if !state.reaped.load(Ordering::Acquire) {
                    // SAFETY: as above; guarded by `reaped` so a recycled pid is not targeted.
                    unsafe {
                        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                }
            });
        }
    }

    pub fn write(&mut self, data: &[u8]) {
        let _ = self.writer.write_all(data);
        let _ = self.writer.flush();
    }

    pub fn resize(&self, cols: u16, rows: u16, pixel_width: u16, pixel_height: u16) {
        let _ = self.master.resize(PtySize { rows, cols, pixel_width, pixel_height });
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.hangup();
        // Arm the reader's exit *last*, after hangup(), but before the struct's
        // fields (and so the master fd) are torn down: the thread may be parked
        // in poll/read with no EOF possible - an orphan (`cmd &`) still holds
        // the slave tty - and must not leak its thread and fd forever. It
        // notices within `READER_POLL_MS` and releases its dup of the master.
        self.shutdown.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Regression: closing a pane while an orphan process (`cmd &`) still holds
    /// the slave tty open must not leak the reader thread. This is exactly the
    /// case where the master can never reach EOF on its own, so before the
    /// shutdown flag existed the thread stayed parked in `read()` forever -
    /// one leaked thread + fd set per closed pane until `openpty` hit EMFILE.
    #[test]
    fn reader_thread_exits_after_drop_while_orphan_holds_slave() {
        let shell = ["/bin/sh", "/bin/bash", "/bin/zsh"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists());
        let Some(shell) = shell else {
            println!("skipping: no POSIX shell found");
            return;
        };
        // `trap "" HUP` makes the shell and its background child ignore the
        // SIGHUP that `Drop` (hangup) sends to the shell's process group, so
        // the slave stays open for the whole assertion window: the reader has
        // no EOF way out and must exit via the shutdown flag.
        let mut cmd = CommandBuilder::new(shell);
        cmd.arg("-c");
        cmd.arg("trap \"\" HUP; sleep 10 & echo reader-orphan-ready; wait");
        let mut pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");
        let done = pty.reader_thread.take().expect("reader thread handle");

        // Wait until the shell has forked the orphan (it echoes right after),
        // so the drop below cannot race the background job into existence.
        let deadline = Instant::now() + Duration::from_secs(5);
        let orphan_ready = loop {
            match pty.try_read() {
                Some(chunk) if String::from_utf8_lossy(&chunk).contains("reader-orphan-ready") => break true,
                Some(_) => {}
                None => {
                    if Instant::now() >= deadline {
                        break false;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        };
        assert!(orphan_ready, "shell never started the background slave holder");

        // The fix: within ~READER_POLL_MS of the drop the reader must be gone
        // even though the orphan keeps the tty open (no EOF). 1.5 s is far
        // above that poll period but still below hangup()'s 2 s SIGKILL
        // backstop, which would close the slave and could mask a missing
        // shutdown flag as an ordinary EOF.
        drop(pty);
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !done.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            done.is_finished(),
            "reader thread leaked: still parked 1.5 s after the pane was dropped while an orphan held the slave tty open"
        );
    }
}
