//! Local PTY: shell process, bounded output channel, child reaping.
//!
//! Output path: a reader thread pulls up to 64 KB at a time from the PTY master
//! and pushes it into a *bounded* channel ([`CHANNEL_CHUNKS`] chunks). When the UI
//! thread falls behind the channel fills, the reader blocks, the kernel PTY
//! buffer fills and the child is throttled by its own `write()` blocking - the
//! correct flow control for `yes` / `cat big.log`. Memory is therefore capped at
//! roughly `CHANNEL_CHUNKS * READ_CHUNK` (4 MB) per pane regardless of UI stalls.
//!
//! Input path: `write()` never touches the master fd from the caller's thread
//! (which is always the main/UI thread). It enqueues into an unbounded channel
//! that a dedicated `pty-writer` thread drains into the master, preserving
//! order - the same shape the SSH panes already use. Before this, a blocking
//! `write_all` on the main thread could deadlock the whole app: the main
//! thread is also the *only* drainer of the output channel, so one blocked
//! write stopped output parsing, the reader channel filled, the kernel tty
//! buffers filled, the child blocked on output and stopped reading stdin -
//! and the input write itself never completed (the unquittable 178 s hang of
//! 2026-11-07; the tty is canonical, so newline-terminated input piles into
//! its read queue within ~1 MB once the child stops reading). Symmetrically
//! to the output side, more than [`INPUT_HIGH_WATER`] (4 MB) of unwritten
//! input is dropped and surfaced as a toast instead of queued.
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
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use winit::event_loop::EventLoopProxy;

/// Bytes requested per `read()` from the PTY master.
pub const READ_CHUNK: usize = 64 * 1024;
/// Channel capacity in chunks (64 x 64 KB = 4 MB worst case in flight).
pub const CHANNEL_CHUNKS: usize = 64;
/// Input is chunked at this size so [`Pty::write`] can track how much is
/// queued and drop the tail once the high-water mark is exceeded.
pub const INPUT_CHUNK: usize = READ_CHUNK;
/// More queued-but-unwritten input than this (the mirror of the output side's
/// `CHANNEL_CHUNKS * READ_CHUNK` cap) is dropped instead of queued, and the
/// drop is surfaced to the UI via [`Pty::take_write_error`]. A shell that has
/// stopped reading must never cost the main thread anything - but it also
/// must not be able to balloon the queue without bound.
pub const INPUT_HIGH_WATER: usize = 4 * 1024 * 1024;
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
    /// Input queue for the `pty-writer` thread, in write order.
    tx: mpsc::Sender<Vec<u8>>,
    /// Bytes queued but not yet handed to the master fd by the writer thread.
    pending_input: Arc<AtomicUsize>,
    /// Set once (until consumed) when input had to be dropped because the
    /// shell stopped reading; consumed by the UI as a toast.
    write_error: Arc<Mutex<Option<String>>>,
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
    /// Same detach-on-drop contract as `reader_thread`.
    #[allow(dead_code)]
    writer_thread: Option<thread::JoinHandle<()>>,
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
        let mut writer = pair.master.take_writer().map_err(|e| format!("take writer: {e}"))?;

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

        // The writer thread owns the master-side writer: input writes used to
        // run a blocking `write_all` on the caller's (always main/UI) thread,
        // and a child that stops reading stdin - Ctrl+S flow control, or a
        // child blocked on a full output queue of its own - filled the tty's
        // canonical read queue and froze the whole app inside that write (the
        // unquittable 178 s hang of 2026-11-07). Enqueue + drain here instead,
        // the same shape the SSH panes already use (network/ssh/session.rs).
        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>();
        let pending_input = Arc::new(AtomicUsize::new(0));
        let write_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let writer_shutdown = shutdown.clone();
        let writer_pending = pending_input.clone();
        let writer_thread = thread::Builder::new()
            .name("pty-writer".into())
            .spawn(move || {
                // Dropping the `Pty` drops the sender, so `recv` errs once the
                // queued jobs are drained and the loop exits - the writer then
                // drops HERE, inside this thread. Its `Drop` writes `\n` + the
                // VEOF char (portable-pty's UnixMasterWriter), which is the EOF
                // a foreground reader gets when a pane closes.
                while let Ok(job) = input_rx.recv() {
                    if writer_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    if writer.write_all(&job).and_then(|_| writer.flush()).is_err() {
                        break; // EIO: slave closed (child gone). Stay silent;
                        // the rx side is gone too, so queued jobs free up.
                    }
                    writer_pending.fetch_sub(job.len(), Ordering::Relaxed);
                }
            })
            .map_err(|e| format!("writer thread: {e}"))?;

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

        Ok(Self {
            tx: input_tx,
            pending_input,
            write_error,
            master: pair.master,
            rx,
            wake_pending,
            shutdown,
            pid,
            state,
            reader_thread: Some(reader_thread),
            writer_thread: Some(writer_thread),
        })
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

    /// Queue input for the `pty-writer` thread; never blocks the caller
    /// (always the main/UI thread), whatever the child is doing with its
    /// stdin. Hard I/O errors stay silent, as they always have - a dead child
    /// is already announced by the exit banner.
    ///
    /// Once more than [`INPUT_HIGH_WATER`] is queued the tail is dropped
    /// (flagged via [`Self::take_write_error`]) instead of ballooning the
    /// queue: a shell that stopped reading input must not cost the main
    /// thread anything, but it cannot be allowed unbounded memory either.
    pub fn write(&mut self, data: &[u8]) {
        for chunk in data.chunks(INPUT_CHUNK) {
            if self.pending_input.load(Ordering::Relaxed) >= INPUT_HIGH_WATER {
                self.flag_write_error();
                return;
            }
            self.pending_input.fetch_add(chunk.len(), Ordering::Relaxed);
            if self.tx.send(chunk.to_vec()).is_err() {
                // Pane is closing; the writer thread already exited.
                self.pending_input.fetch_sub(chunk.len(), Ordering::Relaxed);
                return;
            }
        }
    }

    /// Why input was dropped recently, if it was (consumes the flag, so the
    /// UI surfaces one toast per episode, not one per keystroke).
    pub fn take_write_error(&self) -> Option<String> {
        self.write_error.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn flag_write_error(&mut self) {
        let mut slot = self.write_error.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some("Shell isn't reading input (Ctrl+S flow control or a hung program) - excess input was dropped; Ctrl+Q resumes output".into());
            drop(slot);
            // Insurance: the writer is normally drained from `about_to_wait`
            // on the same main thread that just called `write`, but be safe.
            crate::wake::wake();
        }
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

    /// Regression for the 2026-11-07 178 s `.hang`: `write` used to run a
    /// blocking `write_all` on the caller's (always main/UI) thread. The tty
    /// is canonical: newline-terminated lines move into the read queue, which
    /// fills within ~1 MB when the child is not reading stdin (Ctrl+S flow
    /// control, or a child blocked writing output of its own) - and then every
    /// later master write blocks in the kernel. The main thread froze inside
    /// that write and could not even quit, because quit handling lives on the
    /// same thread. `write` must only enqueue and return, whatever the child
    /// is doing.
    ///
    /// (Measured on macOS 26.7: unterminated lines never block - excess chars
    /// are discarded - so the test input MUST contain newlines to reproduce.)
    #[test]
    fn write_returns_promptly_when_child_never_reads() {
        // `exec sleep 30` never reads stdin; the canonical read queue fills
        // and every later write would block until the child exits.
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("exec sleep 30");
        let mut pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");

        let mut block = vec![0u8; 8 * 1024];
        for (i, b) in block.iter_mut().enumerate() {
            *b = if i % 64 == 63 { b'\n' } else { b'a' };
        }
        let total = 5 * 1024 * 1024;
        let start = Instant::now();
        let mut sent = 0;
        while sent < total {
            pty.write(&block);
            sent += block.len();
        }
        let elapsed = start.elapsed();
        let error = pty.take_write_error();
        drop(pty);
        assert!(
            elapsed < Duration::from_secs(1),
            "pty.write blocked for {elapsed:?} on a child that never reads stdin"
        );
        // 5 MB of unread input must trip the high-water cap, not balloon the
        // queue: the tail is dropped and flagged for the UI to surface.
        assert!(
            error.is_some(),
            "no high-water error after pushing {total} bytes into a stdin that is never read"
        );
    }

    /// The exact 2026-11-07 `.hang` scene: one pane floods output (`yes`)
    /// while the user keeps typing. Whether or not anything drains the output
    /// channel, every input write must stay prompt - the enqueue path must
    /// not couple to the child's progress.
    #[test]
    fn writes_stay_prompt_while_child_floods_output() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("exec yes");
        let mut pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");

        let mut block = vec![0u8; 8 * 1024];
        for (i, b) in block.iter_mut().enumerate() {
            *b = if i % 64 == 63 { b'\n' } else { b'a' };
        }
        let start = Instant::now();
        let mut worst = Duration::ZERO;
        // Phase 1: drain output the way the UI does, keep typing.
        while start.elapsed() < Duration::from_millis(700) {
            let t = Instant::now();
            pty.write(&block);
            worst = worst.max(t.elapsed());
            while pty.try_read().is_some() {}
        }
        // Phase 2: stop draining entirely (XOFF + paste) and keep typing.
        while start.elapsed() < Duration::from_millis(1000) {
            let t = Instant::now();
            pty.write(&block);
            worst = worst.max(t.elapsed());
        }
        let total = start.elapsed();
        let error = pty.take_write_error();
        drop(pty);
        assert!(worst < Duration::from_millis(20), "a single write took {worst:?}");
        assert!(total < Duration::from_secs(2), "the whole loop took {total:?}");
        assert!(error.is_some(), "no high-water error after ~1 s of unread input");
    }
}
