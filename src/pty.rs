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
//! The reader blocks in `poll()` on both the master fd and a 1-byte shutdown
//! self-pipe with infinite timeout (`-1`), so idle panes perform zero periodic
//! wakeups while `Drop` wakes and terminates the reader in <1 ms even when *no
//! EOF can arrive*: background jobs (`cmd &`, daemons) keep the slave tty open
//! after the shell is gone, and a reader parked on a blocking read used to leak
//! one thread + fd set per closed pane until `openpty` hit EMFILE.
//!
//! Large output chunks (`>= POOL_MIN_SEND`) are passed directly without extra
//! copying and returned via [`Pty::return_buf`] to a bounded buffer pool so
//! floods avoid per-read heap allocations.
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
/// Minimum read size that transfers the pooled buffer directly instead of
/// copying a tiny interactive keystroke slice. Set to 256 B so macOS 1 KB PTY
/// reads participate in zero-allocation buffer recycling during floods.
const POOL_MIN_SEND: usize = 256;
/// Initial buffer size for `pty-reader` (fits in L1 cache for 1 KB macOS PTY
/// reads and grows up to [`READ_CHUNK`] on platforms with larger PTY buffers).
const INITIAL_READ_BUF: usize = 8 * 1024;
/// Minimum capacity of a returned buffer accepted into the reader's pool.
const POOL_MIN_CAP: usize = 4 * 1024;

/// Create a non-blocking, close-on-exec self-pipe `(rx, tx)` used to wake
/// `poll()` on `Drop` without periodic timer wakeups.
#[cfg(unix)]
fn make_shutdown_pipe() -> Result<(File, File), String> {
    let mut fds = [-1i32; 2];
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `fds` is a valid 2-element i32 array; `pipe2` atomically sets
        // `O_CLOEXEC | O_NONBLOCK` so concurrent child spawns cannot leak fds.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(format!("pipe2: {}", std::io::Error::last_os_error()));
        }
        let rx = unsafe { File::from_raw_fd(fds[0]) };
        let tx = unsafe { File::from_raw_fd(fds[1]) };
        Ok((rx, tx))
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: `fds` is a valid 2-element i32 array; on success both descriptors
        // are owned exclusively by this function and immediately wrapped in `File`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!("pipe: {}", std::io::Error::last_os_error()));
        }
        let rx = unsafe { File::from_raw_fd(fds[0]) };
        let tx = unsafe { File::from_raw_fd(fds[1]) };
        for fd in [rx.as_raw_fd(), tx.as_raw_fd()] {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) != 0 {
                    return Err(format!("fcntl(FD_CLOEXEC): {}", std::io::Error::last_os_error()));
                }
                let status = libc::fcntl(fd, libc::F_GETFL);
                if status < 0 || libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK) != 0 {
                    return Err(format!("fcntl(O_NONBLOCK): {}", std::io::Error::last_os_error()));
                }
            }
        }
        Ok((rx, tx))
    }
}

/// Duplicate `fd` with `FD_CLOEXEC` set atomically so child spawns cannot
/// inherit the duplicated PTY descriptor.
#[cfg(unix)]
fn dup_cloexec(fd: std::os::unix::io::RawFd) -> Result<File, String> {
    // SAFETY: `fd` is a valid open descriptor owned by the caller; on success
    // `new_fd` is exclusively owned here and immediately wrapped in `File`.
    let new_fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if new_fd < 0 {
        return Err(format!("dup fd: {}", std::io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(new_fd) })
}

/// Set `O_NONBLOCK` on an open file description.
#[cfg(unix)]
fn set_nonblocking(fd: std::os::unix::io::RawFd) -> Result<(), String> {
    // SAFETY: fcntl(F_GETFL/F_SETFL) operates only on `fd`'s open file status flags.
    unsafe {
        let status = libc::fcntl(fd, libc::F_GETFL);
        if status < 0 {
            return Err(format!("fcntl(F_GETFL): {}", std::io::Error::last_os_error()));
        }
        if (status & libc::O_NONBLOCK) == 0 && libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK) != 0 {
            return Err(format!("fcntl(F_SETFL, O_NONBLOCK): {}", std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// Called from background threads when new data / state is available.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

const RUNNING: i64 = i64::MIN;

struct ChildState {
    /// `RUNNING`, or the exit code (published after `EXIT_PUBLISH_DELAY`).
    code: AtomicI64,
    /// Set the instant `wait()` returns (the child is reaped; its pid is free).
    reaped: AtomicBool,
    /// Synchronizes `pty-reaper` and `pty-killer` so delayed `SIGKILL` can
    /// never race post-reap and signal a recycled PID.
    reap_lock: Mutex<bool>,
    /// Wakes `pty-killer` early as soon as `pty-reaper` reaps the child.
    reap_cvar: std::sync::Condvar,
}

impl ChildState {
    fn new() -> Self {
        Self {
            code: AtomicI64::new(RUNNING),
            reaped: AtomicBool::new(false),
            reap_lock: Mutex::new(false),
            reap_cvar: std::sync::Condvar::new(),
        }
    }
}

/// Kills and reaps a newly spawned child if `Pty::spawn_cmd` fails before
/// `pty-reaper` takes ownership, preventing leaked orphan/zombie processes.
struct SpawnChildGuard {
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    pid: Option<u32>,
}

impl SpawnChildGuard {
    fn new(child: Box<dyn portable_pty::Child + Send + Sync>, pid: Option<u32>) -> Self {
        Self { child: Some(child), pid }
    }

    fn disarm(&mut self) -> Box<dyn portable_pty::Child + Send + Sync> {
        self.child.take().expect("SpawnChildGuard disarmed twice")
    }
}

impl Drop for SpawnChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            if let Some(pid) = self.pid.filter(|p| *p > 1) {
                // SAFETY: `child` is still owned and unreaped here.
                unsafe {
                    libc::killpg(pid as libc::pid_t, libc::SIGKILL);
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Signals already-spawned I/O threads to exit if `Pty::spawn_cmd` fails
/// mid-way through thread creation.
struct SpawnShutdownGuard {
    shutdown: Arc<AtomicBool>,
    #[cfg(unix)]
    tx: Option<File>,
}

impl Drop for SpawnShutdownGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(mut tx) = self.tx.take() {
            self.shutdown.store(true, Ordering::Release);
            let _ = tx.write(&[1u8]);
        }
        #[cfg(not(unix))]
        self.shutdown.store(true, Ordering::Release);
    }
}

pub struct Pty {
    /// Input queue for the `pty-writer` thread, in write order.
    tx: mpsc::Sender<Vec<u8>>,
    /// Bytes queued but not yet handed to the master fd by the writer thread.
    pending_input: Arc<AtomicUsize>,
    /// Fast atomic guard so repeated dropped writes skip locking `write_error`.
    write_error_flagged: AtomicBool,
    /// Set once (until consumed) when input had to be dropped because the
    /// shell stopped reading; consumed by the UI as a toast.
    write_error: Arc<Mutex<Option<String>>>,
    master: Box<dyn MasterPty + Send>,
    rx: mpsc::Receiver<Vec<u8>>,
    /// Return channel for consumed `READ_CHUNK` buffers (zero-alloc flood path).
    pool_tx: mpsc::SyncSender<Vec<u8>>,
    /// True while a wake-up for pending data is already in flight; keeps the
    /// reader from posting one event-loop event per chunk during floods.
    wake_pending: Arc<AtomicBool>,
    /// Set by `Drop`: tells the reader/writer threads to exit immediately.
    shutdown: Arc<AtomicBool>,
    /// Ensures `hangup()` only signals and spawns its escalation thread once.
    hung_up: AtomicBool,
    /// Write end of the reader/writer shutdown self-pipe; written and closed on `Drop`.
    #[cfg(unix)]
    shutdown_tx: Option<File>,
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
    /// extra environment variables, falling back cleanly to `/bin/sh` if the
    /// configured `$SHELL` fails to spawn.
    pub fn try_spawn_with_env(
        cols: u16,
        rows: u16,
        proxy: EventLoopProxy<()>,
        cwd: Option<&str>,
        env: &[(&str, String)],
    ) -> Result<Self, String> {
        let waker: Waker = Arc::new(move || {
            let _ = proxy.send_event(());
        });
        Self::try_spawn_shell_with_waker(cols, rows, waker, cwd, env)
    }

    fn try_spawn_shell_with_waker(
        cols: u16,
        rows: u16,
        waker: Waker,
        cwd: Option<&str>,
        env: &[(&str, String)],
    ) -> Result<Self, String> {
        // Launches the user's shell with OSC 133/OSC 7 shell integration
        // injected (see shell_integration; opt out with RIFT_NO_SHELL_INTEGRATION).
        let cmd = crate::shell_integration::build_shell_command();
        Self::spawn_with_fallback(cols, rows, cmd, waker, cwd, env)
    }

    /// Spawn `primary`, falling back cleanly to `/bin/sh` if `primary` fails
    /// (e.g. an invalid or removed `$SHELL`).
    pub fn spawn_with_fallback(
        cols: u16,
        rows: u16,
        mut primary: CommandBuilder,
        waker: Waker,
        cwd: Option<&str>,
        env: &[(&str, String)],
    ) -> Result<Self, String> {
        let apply_env = |cmd: &mut CommandBuilder| {
            if let Some(dir) = cwd.filter(|d| std::path::Path::new(d).is_dir()) {
                cmd.cwd(dir);
            }
            for (k, v) in env {
                cmd.env(k, v);
            }
        };

        apply_env(&mut primary);
        match Self::spawn_cmd(cols, rows, primary, waker.clone()) {
            Ok(pty) => Ok(pty),
            Err(primary_err) => {
                log::warn!("Failed to spawn configured shell ({primary_err}); falling back to /bin/sh");
                let mut fallback = CommandBuilder::new("/bin/sh");
                fallback.env("TERM", "xterm-256color");
                fallback.env("COLORTERM", "truecolor");
                fallback.env("TERM_PROGRAM", "rift");
                fallback.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
                apply_env(&mut fallback);
                Self::spawn_cmd(cols, rows, fallback, waker)
                    .map_err(|fb_err| format!("configured shell failed ({primary_err}); /bin/sh fallback failed ({fb_err})"))
            }
        }
    }

    /// Spawn the user's shell in `cwd` (when it is an existing directory) with
    /// extra environment variables
    /// (e.g. `RIFT_PANE_ID`, which lets `rift agent-event` find its pane).
    #[allow(dead_code)]
    pub fn spawn_with_env(
        cols: u16,
        rows: u16,
        proxy: EventLoopProxy<()>,
        cwd: Option<&str>,
        env: &[(&str, String)],
    ) -> Self {
        Self::try_spawn_with_env(cols, rows, proxy, cwd, env).expect("Failed to spawn shell")
    }

    /// Spawn `cmd` on a fresh PTY. `waker` is invoked from the reader / reaper
    /// threads when output arrives (coalesced) or the child exits.
    pub fn spawn_cmd(cols: u16, rows: u16, cmd: CommandBuilder, waker: Waker) -> Result<Self, String> {
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("openpty: {e}"))?;

        // Prepare all duplicated master descriptors and close-on-exec shutdown
        // pipes *before* `spawn_command` forks the child so (a) fd exhaustion
        // fails cleanly without forking, and (b) every descriptor already
        // carries FD_CLOEXEC atomically when the child execs.
        let master_fd = pair.master.as_raw_fd().ok_or("master pty has no raw fd")?;
        set_nonblocking(master_fd)?;
        let mut reader = dup_cloexec(master_fd)?;
        let mut writer = dup_cloexec(master_fd)?;
        #[cfg(unix)]
        let (shutdown_rx, shutdown_tx) = make_shutdown_pipe()?;
        #[cfg(unix)]
        let writer_shutdown_rx = dup_cloexec(shutdown_rx.as_raw_fd())?;

        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("spawn: {e}"))?;
        let pid = child.process_id();
        drop(pair.slave);
        let mut child_guard = SpawnChildGuard::new(child, pid);

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(CHANNEL_CHUNKS);
        let (pool_tx, pool_rx) = mpsc::sync_channel::<Vec<u8>>(CHANNEL_CHUNKS);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut shutdown_guard = SpawnShutdownGuard {
            shutdown: shutdown.clone(),
            #[cfg(unix)]
            tx: Some(shutdown_tx),
        };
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
                // Keep `shutdown_rx` alive for the lifetime of this thread.
                #[cfg(unix)]
                let shutdown_rx = shutdown_rx;
                // Fixed fd numbers for poll(): both Files are owned by this thread,
                // so neither number can be recycled while we are using it.
                let fd = reader.as_raw_fd();
                #[cfg(unix)]
                let shut_fd = shutdown_rx.as_raw_fd();
                let mut cur_buf_size = INITIAL_READ_BUF;
                let mut buf = vec![0u8; cur_buf_size];
                loop {
                    // Exit even when no EOF can ever arrive: background jobs
                    // (`cmd &`) keep the slave tty open after the pane is gone.
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let mut fds = [
                        libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
                        libc::pollfd { fd: shut_fd, events: libc::POLLIN, revents: 0 },
                    ];
                    // SAFETY: `fds` is a valid two-element pollfd array for the
                    // duration of the call; timeout -1 sleeps with zero idle
                    // wakeups until either PTY data arrives or Drop signals
                    // `shutdown_rx`.
                    match unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } {
                        -1 => {
                            // Signals (SIGWINCH on resize, ...) interrupt poll; retry.
                            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                                break;
                            }
                            continue;
                        }
                        0 => continue,
                        _ => {}
                    }
                    if fds[1].revents != 0 || shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    if (fds[0].revents & libc::POLLNVAL) != 0 {
                        break; // our own fd went bad; reading it would just spin
                    }
                    // POLLHUP/POLLERR still ask for a final read: drain whatever
                    // is buffered before the EIO / EOF below ends the thread.
                    if (fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) == 0 {
                        continue;
                    }
                    let target_len = buf.capacity().clamp(cur_buf_size, READ_CHUNK);
                    if buf.len() != target_len {
                        buf.resize(target_len, 0);
                    }
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if (fds[0].revents & libc::POLLHUP) != 0 && (fds[0].revents & libc::POLLIN) == 0 {
                                break;
                            }
                            continue;
                        }
                        Err(_) => break,
                        Ok(n) => {
                            if n == buf.len() && cur_buf_size < READ_CHUNK {
                                cur_buf_size = (cur_buf_size * 2).min(READ_CHUNK);
                            }
                            let chunk = if n >= POOL_MIN_SEND {
                                let next = pool_rx
                                    .try_recv()
                                    .ok()
                                    .filter(|v| v.capacity() >= POOL_MIN_CAP)
                                    .unwrap_or_else(|| vec![0u8; cur_buf_size]);
                                let mut full = std::mem::replace(&mut buf, next);
                                full.truncate(n);
                                full
                            } else {
                                buf[..n].to_vec()
                            };
                            // Blocks while the channel is full (backpressure).
                            if tx.send(chunk).is_err() {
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
                // Keep `writer_shutdown_rx` alive for the lifetime of this thread.
                #[cfg(unix)]
                let writer_shutdown_rx = writer_shutdown_rx;
                let wfd = writer.as_raw_fd();
                #[cfg(unix)]
                let wshut_fd = writer_shutdown_rx.as_raw_fd();
                // Non-blocking writes + poll(POLLOUT | shutdown_rx): dropping
                // the `Pty` wakes `poll` even if the child stopped reading
                // stdin (Ctrl+S / XOFF / full canonical queue), releasing this
                // thread's dup'd master fd promptly so the kernel delivers EOF
                // / SIGHUP to the slave side.
                'outer: while let Ok(job) = input_rx.recv() {
                    if writer_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let mut written = 0;
                    while written < job.len() {
                        if writer_shutdown.load(Ordering::Acquire) {
                            break 'outer;
                        }
                        match writer.write(&job[written..]) {
                            Ok(0) => break 'outer,
                            Ok(n) => {
                                written += n;
                                writer_pending.fetch_sub(n, Ordering::Relaxed);
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                let mut fds = [
                                    libc::pollfd { fd: wfd, events: libc::POLLOUT, revents: 0 },
                                    libc::pollfd { fd: wshut_fd, events: libc::POLLIN, revents: 0 },
                                ];
                                // SAFETY: valid 2-element pollfd array on descriptors owned by this thread.
                                match unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } {
                                    -1 => {
                                        if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                                            continue;
                                        }
                                        break 'outer;
                                    }
                                    0 => continue,
                                    _ => {}
                                }
                                if fds[1].revents != 0 || writer_shutdown.load(Ordering::Acquire) {
                                    break 'outer;
                                }
                                if (fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                                    break 'outer;
                                }
                            }
                            Err(_) => break 'outer,
                        }
                    }
                }
            })
            .map_err(|e| format!("writer thread: {e}"))?;

        let state = Arc::new(ChildState::new());
        {
            let state = state.clone();
            // Move `child_guard` into the closure so even if `spawn()` itself
            // returns `Err` (e.g. `EAGAIN`), dropping the unspawned closure
            // kills and reaps `child` with zero zombie leak.
            thread::Builder::new()
                .name("pty-reaper".into())
                .spawn(move || {
                    let mut child = child_guard.disarm();
                    let code = match child.wait() {
                        Ok(status) => status.exit_code() as i64,
                        Err(_) => 255,
                    };
                    {
                        let mut reaped = state.reap_lock.lock().unwrap_or_else(|e| e.into_inner());
                        *reaped = true;
                        state.reaped.store(true, Ordering::Release);
                        state.reap_cvar.notify_all();
                    }
                    thread::sleep(EXIT_PUBLISH_DELAY);
                    state.code.store(code, Ordering::Release);
                    waker();
                })
                .map_err(|e| format!("reaper thread: {e}"))?;
        }

        #[cfg(unix)]
        let shutdown_tx = shutdown_guard.tx.take();
        #[cfg(not(unix))]
        let _ = &mut shutdown_guard;

        Ok(Self {
            tx: input_tx,
            pending_input,
            write_error_flagged: AtomicBool::new(false),
            write_error,
            master: pair.master,
            rx,
            pool_tx,
            wake_pending,
            shutdown,
            hung_up: AtomicBool::new(false),
            #[cfg(unix)]
            shutdown_tx,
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

    /// Ask the shell (and any distinct foreground job process group) to go away:
    /// SIGHUP now, SIGKILL after a grace period if still alive. Idempotent
    /// (guarded by `AtomicBool`); also run from `Drop`.
    pub fn hangup(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.filter(|p| *p > 1) {
            if self.is_reaped() {
                return;
            }
            if self.hung_up.swap(true, Ordering::AcqRel) {
                return;
            }
            let fg_pgid = self.foreground_pgid().filter(|&fg| fg > 1 && fg != pid);
            {
                let reaped = self.state.reap_lock.lock().unwrap_or_else(|e| e.into_inner());
                if *reaped {
                    return;
                }
                // SAFETY: plain signal syscalls on pid/pgid owned by this PTY
                // while `reap_lock` proves `pid` is unreaped and the master fd
                // is still open. Failures (ESRCH) are ignored.
                unsafe {
                    if let Some(fg) = fg_pgid {
                        libc::killpg(fg as libc::pid_t, libc::SIGHUP);
                    }
                    libc::killpg(pid as libc::pid_t, libc::SIGHUP);
                }
            }
            let state = self.state.clone();
            let _ = thread::Builder::new().name("pty-killer".into()).spawn(move || {
                let guard = state.reap_lock.lock().unwrap_or_else(|e| e.into_inner());
                let (guard, _) = state
                    .reap_cvar
                    .wait_timeout_while(guard, KILL_GRACE, |reaped| !*reaped)
                    .unwrap_or_else(|e| e.into_inner());
                if !*guard {
                    // SAFETY: `reap_lock` is held across the `!*guard` check
                    // and signal delivery so a recycled pid cannot be targeted.
                    // Delayed SIGKILL deliberately omits the t=0 `fg_pgid`
                    // snapshot because `fg_pgid` is not tracked by `reaped` and
                    // could have exited and been recycled during `KILL_GRACE`.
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

    /// Return a consumed output buffer to the reader thread's bounded pool so
    /// high-throughput floods avoid per-read heap allocations.
    pub fn return_buf(&self, buf: Vec<u8>) {
        if buf.capacity() >= POOL_MIN_CAP {
            let _ = self.pool_tx.try_send(buf);
        }
    }

    /// Why input was dropped recently, if it was (consumes the flag, so the
    /// UI surfaces one toast per episode, not one per keystroke).
    pub fn take_write_error(&self) -> Option<String> {
        if !self.write_error_flagged.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.write_error.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn flag_write_error(&mut self) {
        if self.write_error_flagged.swap(true, Ordering::AcqRel) {
            return;
        }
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
        // Arm the reader's exit *last*, after hangup(), and signal its shutdown
        // self-pipe so `poll(..., -1)` wakes immediately (<1 ms) even when an
        // orphan (`cmd &`) still holds the slave tty open.
        self.shutdown.store(true, Ordering::Release);
        #[cfg(unix)]
        if let Some(mut tx) = self.shutdown_tx.take() {
            let _ = tx.write(&[1u8]);
        }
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
        let mut phase2_writes = 0usize;
        while start.elapsed() < Duration::from_millis(1000) && phase2_writes < 2048 {
            let t = Instant::now();
            pty.write(&block);
            worst = worst.max(t.elapsed());
            phase2_writes += 1;
            if phase2_writes.is_multiple_of(64) {
                thread::yield_now();
            }
        }
        let total = start.elapsed();
        let error = pty.take_write_error();
        drop(pty);
        // Generous ceiling against OS scheduler preemption under parallel cargo
        // test load while still catching any real blocking master write (seconds).
        assert!(worst < Duration::from_millis(250), "a single write took {worst:?}");
        assert!(total < Duration::from_secs(3), "the whole loop took {total:?}");
        assert!(error.is_some(), "no high-water error after ~1 s of unread input");
    }

    /// Self-pipe wakeup: dropping a pane whose slave is held open by an orphan
    /// must wake `poll(-1)` and terminate the reader thread well under 100 ms
    /// (zero periodic poll timer).
    #[test]
    fn self_pipe_wakes_reader_promptly_on_drop() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("trap \"\" HUP; sleep 10 & echo selfpipe-ready; wait");
        let mut pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");
        let done = pty.reader_thread.take().expect("reader thread handle");

        let deadline = Instant::now() + Duration::from_secs(5);
        let ready = loop {
            match pty.try_read() {
                Some(chunk) if String::from_utf8_lossy(&chunk).contains("selfpipe-ready") => break true,
                Some(chunk) => pty.return_buf(chunk),
                None => {
                    if Instant::now() >= deadline {
                        break false;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        };
        assert!(ready, "shell never emitted ready marker");

        let t0 = Instant::now();
        drop(pty);
        let wait_deadline = t0 + Duration::from_millis(500);
        while !done.is_finished() && Instant::now() < wait_deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(done.is_finished(), "reader did not wake via self-pipe within {:?}", t0.elapsed());
    }

    /// Returned `READ_CHUNK` buffers are reused by the reader thread on bursts.
    #[test]
    fn return_buf_reuses_pooled_allocation() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        // Emit >256 KB so multiple pooled chunks flow through the reader.
        cmd.arg("dd if=/dev/zero bs=65536 count=8 2>/dev/null | tr '\\0' 'A'");
        let pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn");
        let mut seen_ptrs = std::collections::HashSet::new();
        let mut reused = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut total = 0usize;
        while total < 8 * 65536 && Instant::now() < deadline {
            if let Some(chunk) = pty.try_read() {
                total += chunk.len();
                if chunk.capacity() >= POOL_MIN_CAP {
                    let ptr = chunk.as_ptr() as usize;
                    if !seen_ptrs.insert(ptr) {
                        reused = true;
                    }
                    pty.return_buf(chunk);
                }
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(total >= 4 * 65536, "expected flood bytes, got {total}");
        assert!(reused, "expected at least one pooled buffer pointer to be reused");
    }

    /// Invalid `$SHELL` falls back cleanly to `/bin/sh` instead of panicking.
    #[test]
    fn invalid_shell_falls_back_to_bin_sh() {
        let mut cmd = CommandBuilder::new("/nonexistent/rift-shell-does-not-exist");
        cmd.env("TERM", "xterm-256color");
        assert!(Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).is_err());

        let bogus = CommandBuilder::new("/nonexistent/rift-shell-does-not-exist");
        let pty = Pty::spawn_with_fallback(80, 24, bogus, Arc::new(|| {}), Some("/tmp"), &[])
            .expect("fallback to /bin/sh should succeed");
        drop(pty);
    }

    /// Regression: when a child stops reading stdin (Ctrl+S / XOFF / full
    /// canonical queue) and `pty-writer` is parked waiting for writability,
    /// dropping the `Pty` must wake `pty-writer` via the shutdown pipe so it
    /// releases its dup'd master fd and exits promptly instead of leaking.
    #[test]
    fn writer_thread_exits_promptly_on_drop_when_blocked_on_unread_stdin() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("exec sleep 30");
        let mut pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");
        let writer_done = pty.writer_thread.take().expect("writer thread handle");

        let mut block = vec![0u8; 8 * 1024];
        for (i, b) in block.iter_mut().enumerate() {
            *b = if i % 64 == 63 { b'\n' } else { b'x' };
        }
        // Push enough newline-terminated data to fill the kernel canonical queue
        // so `pty-writer` blocks in `poll(POLLOUT | shutdown_fd)`.
        for _ in 0..256 {
            pty.write(&block);
        }
        thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        drop(pty);
        let deadline = t0 + Duration::from_millis(500);
        while !writer_done.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            writer_done.is_finished(),
            "pty-writer leaked after Drop while blocked on unread stdin ({:?})",
            t0.elapsed()
        );
    }

    /// `hangup()` is guarded by `AtomicBool` (idempotent) and `Pty::resize`
    /// forwards non-zero pixel dimensions via `TIOCSWINSZ`.
    #[test]
    fn hangup_idempotent_and_resize_sets_pixel_dims() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("echo ready; sleep 5");
        let pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).expect("spawn shell");
        pty.resize(100, 30, 1000, 600);
        let fd = pty.master.as_raw_fd().expect("master raw fd");
        let mut ws = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: TIOCGWINSZ writes a plain `winsize` struct for `fd`.
        let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
        assert_eq!(rc, 0);
        assert_eq!((ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel), (100, 30, 1000, 600));
        assert!(!pty.hung_up.load(Ordering::Acquire));
        pty.hangup();
        assert!(pty.hung_up.load(Ordering::Acquire));
        pty.hangup(); // second call must be a no-op
        drop(pty);
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_pipe_sets_cloexec_and_nonblock() {
        let (rx, tx) = make_shutdown_pipe().expect("make_shutdown_pipe");
        for fd in [rx.as_raw_fd(), tx.as_raw_fd()] {
            // SAFETY: querying fd flags on valid File descriptors owned in scope.
            let fd_flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(fd_flags >= 0, "F_GETFD failed");
            assert_ne!(fd_flags & libc::FD_CLOEXEC, 0, "missing FD_CLOEXEC on shutdown pipe");
            let fl_flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            assert!(fl_flags >= 0, "F_GETFL failed");
            assert_ne!(fl_flags & libc::O_NONBLOCK, 0, "missing O_NONBLOCK on shutdown pipe");
        }
    }

    #[cfg(unix)]
    #[test]
    fn spawn_child_guard_kills_and_reaps_without_zombie() {
        let pair = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .expect("openpty");
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("exec sleep 30");
        let child = pair.slave.spawn_command(cmd).expect("spawn");
        let pid = child.process_id().expect("child pid");
        drop(pair.slave);

        let guard = SpawnChildGuard::new(child, Some(pid));
        // Dropping `guard` simulates an error mid-way through `spawn_cmd`.
        drop(guard);
        drop(pair.master);

        // If `child` were still running or left as an unreaped zombie, `kill(pid, 0)`
        // would return 0; after reap it must return -1 with ESRCH.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        let err = std::io::Error::last_os_error().raw_os_error();
        assert_eq!(rc, -1, "expected reaped child pid to be gone");
        assert_eq!(err, Some(libc::ESRCH));
    }

    #[test]
    fn reap_lock_prevents_post_reap_sigkill_and_wakes_killer() {
        let state = Arc::new(ChildState::new());
        let signaled = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();

        let killer_state = state.clone();
        let killer_signaled = signaled.clone();
        let killer = thread::spawn(move || {
            let guard = killer_state.reap_lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = entered_tx.send(());
            let (guard, _) = killer_state
                .reap_cvar
                .wait_timeout_while(guard, KILL_GRACE, |reaped| !*reaped)
                .unwrap_or_else(|e| e.into_inner());
            if !*guard {
                killer_signaled.store(true, Ordering::Release);
            }
        });

        entered_rx.recv_timeout(Duration::from_secs(1)).expect("killer entered wait");
        let t0 = Instant::now();
        {
            let mut reaped = state.reap_lock.lock().unwrap_or_else(|e| e.into_inner());
            *reaped = true;
            state.reaped.store(true, Ordering::Release);
            state.reap_cvar.notify_all();
        }
        killer.join().expect("killer join");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "killer did not wake promptly on reap_cvar ({:?})",
            t0.elapsed()
        );
        assert!(!signaled.load(Ordering::Acquire), "killer must never signal once reaped");
    }
}
