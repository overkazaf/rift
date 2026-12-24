use crate::pty::Pty;
use crate::tools::recording::Recorder;
use crate::network::ssh::SshPty;
use crate::terminal::{AnsiHandler, Terminal};
use std::time::{Duration, Instant};
use vte::{Params, Perform};
use winit::event_loop::EventLoopProxy;

/// Parse time one `process_output` call may spend before yielding to the event
/// loop (rendering, input). Remaining output stays queued (bounded by the PTY
/// channel, which throttles the child) and `about_to_wait` re-enters immediately.
#[allow(dead_code)] // used by Pane::process_output (audit/tests)
pub const PARSE_BUDGET: Duration = Duration::from_millis(6);
/// Hard cap on bytes parsed per call, a second guard for slow-clock environments.
const MAX_BYTES_PER_CALL: usize = 4 << 20;

/// Parse `data` in slices, stopping once `deadline` has passed; returns the
/// number of bytes consumed (the whole slice unless time ran out).
fn feed_until(terminal: &mut Terminal, parser: &mut vte::Parser, data: &[u8], deadline: Instant) -> usize {
    const SLICE: usize = 8 * 1024;
    let mut used = 0;
    while used < data.len() {
        let end = (used + SLICE).min(data.len());
        feed_into(terminal, parser, &data[used..end]);
        used = end;
        if used < data.len() && Instant::now() >= deadline {
            break;
        }
    }
    used
}

/// `Perform` wrapper that reports whether the VT parser is back in its ground
/// state after the byte just fed. That is what makes the bulk-ASCII fast path
/// sound: following a `print`/CSI/ESC dispatch the parser is in ground, so a
/// run of printable ASCII needs no per-byte state-machine work.
struct FeedHandler<'a> {
    inner: AnsiHandler<'a>,
    ground: bool,
}

impl Perform for FeedHandler<'_> {
    #[inline]
    fn print(&mut self, c: char) {
        self.ground = c.is_ascii();
        self.inner.print(c);
    }
    #[inline]
    fn execute(&mut self, byte: u8) {
        self.inner.execute(byte);
    }
    fn hook(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.inner.hook(params, intermediates, ignore, action);
    }
    fn put(&mut self, byte: u8) {
        self.inner.put(byte);
    }
    fn unhook(&mut self) {
        self.inner.unhook();
    }
    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        self.inner.osc_dispatch(params, bell_terminated);
    }
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.ground = true;
        self.inner.csi_dispatch(params, intermediates, ignore, action);
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        self.ground = true;
        self.inner.esc_dispatch(intermediates, ignore, byte);
    }
}

#[inline]
fn is_printable_ascii(b: u8) -> bool {
    (0x20..0x7f).contains(&b)
}

/// SWAR `u64` scan for the length of the leading run of printable ASCII bytes
/// (`0x20..=0x7e`). Checks 8 bytes per loop iteration with zero branches inside
/// the word test.
#[inline]
pub(crate) fn scan_printable_ascii(bytes: &[u8]) -> usize {
    const HI: u64 = 0x8080_8080_8080_8080;
    const ADD_LO: u64 = 0x6060_6060_6060_6060;
    const ADD_DEL: u64 = 0x0101_0101_0101_0101;
    let mut i = 0;
    let len = bytes.len();
    while i + 8 <= len {
        let w = u64::from_ne_bytes([
            bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3],
            bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7],
        ]);
        // Every byte b is in 0x20..=0x7e iff:
        //   1. (w & HI) == 0                        -> every b <= 0x7f (no carry below)
        //   2. ((w + 0x60..) ^ HI) & HI == 0        -> every b >= 0x20
        //   3. (w + 0x01..) & HI == 0               -> no b == 0x7f (so b <= 0x7e)
        if ((w & HI) | ((w.wrapping_add(ADD_LO) ^ HI) & HI) | (w.wrapping_add(ADD_DEL) & HI)) != 0 {
            break;
        }
        i += 8;
    }
    while i < len && is_printable_ascii(bytes[i]) {
        i += 1;
    }
    i
}

/// Run `data` through the VT parser (+ kitty APC scanner) into `terminal`.
fn feed_into(terminal: &mut Terminal, parser: &mut vte::Parser, data: &[u8]) {
    // One handler per chunk (not per byte).
    let mut h = FeedHandler { inner: AnsiHandler::new(terminal), ground: false };
    let n = data.len();
    let mut i = 0;
    // True while the VT parser is known to be in its ground state (and the APC
    // scanner idle), which is what makes the fast paths below equivalent to
    // feeding the bytes one by one.
    let mut ground = false;
    while i < n {
        if ground {
            let b = data[i];
            if is_printable_ascii(b) {
                // Bulk-print a run of printable ASCII straight into the row.
                if h.inner.terminal.ascii_fast_ok() {
                    let run_len = 1 + scan_printable_ascii(&data[i + 1..]);
                    h.inner.terminal.print_ascii_run(&data[i..i + run_len]);
                    i += run_len;
                    continue;
                }
            } else if (0x07..=0x0d).contains(&b) {
                // BEL BS HT LF VT FF CR: the parser would just call `execute`
                // and stay in ground; skip its state machine for them.
                h.inner.execute(b);
                i += 1;
                continue;
            } else if b == 0x1b {
                // Plain SGR (`ESC [ ... m`): by far the most common escape.
                if let Some(len) = h.inner.terminal.try_fast_sgr(&data[i..]) {
                    i += len;
                    continue;
                }
            }
        }
        let byte = data[i];
        i += 1;
        h.ground = false;
        // Kitty graphics protocol data travels inside an APC string
        // (`ESC _ ... ST`), which `vte`'s Perform trait has no
        // callback for. Scan for it in parallel — see
        // AnsiHandler::feed_apc_byte for details.
        let bel_terminated = if byte == 0x1b || h.inner.terminal.apc_active() {
            h.inner.feed_apc_byte(byte)
        } else {
            false
        };
        parser.advance(&mut h, byte);
        if bel_terminated {
            // `vte` 0.13 ignores `0x07` inside `SosPmApcString`; advance a
            // synthetic `ESC \` so `vte` exits cleanly to `Ground` instead of
            // blackholing subsequent output.
            parser.advance(&mut h, 0x1b);
            parser.advance(&mut h, b'\\');
        }
        ground = h.ground && !h.inner.terminal.apc_active();
    }
}

pub enum PtyKind {
    Local(Pty),
    Ssh(SshPty),
    /// No process behind the pane: reads yield nothing and writes are dropped.
    /// Used by the headless screenshot renderer, which feeds bytes via
    /// [`Pane::feed`].
    Inert,
}

impl PtyKind {
    pub fn try_read(&self) -> Option<Vec<u8>> {
        match self {
            PtyKind::Local(p) => p.try_read(),
            PtyKind::Ssh(s) => s.try_read(),
            PtyKind::Inert => None,
        }
    }

    pub fn return_buf(&self, buf: Vec<u8>) {
        if let PtyKind::Local(p) = self {
            p.return_buf(buf);
        }
    }

    /// Exit code of the local shell once it has exited (None while running / for SSH).
    pub fn exit_status(&self) -> Option<u32> {
        match self {
            PtyKind::Local(p) => p.exit_status(),
            _ => None,
        }
    }

    /// Shell pid and the PTY's current foreground process group (local panes only).
    pub fn shell_and_foreground(&self) -> Option<(u32, u32)> {
        match self {
            PtyKind::Local(p) => Some((p.pid()?, p.foreground_pgid()?)),
            _ => None,
        }
    }

    pub fn write(&mut self, data: &[u8]) {
        match self {
            PtyKind::Local(p) => p.write(data),
            PtyKind::Ssh(s) => s.write(data),
            PtyKind::Inert => {}
        }
    }

    /// Why input was dropped recently, if it was (local panes only - SSH
    /// input is queued on the connection thread and never dropped this way).
    pub fn take_write_error(&self) -> Option<String> {
        match self {
            PtyKind::Local(p) => p.take_write_error(),
            PtyKind::Ssh(_) | PtyKind::Inert => None,
        }
    }

    #[allow(dead_code)] // backwards-compatible wrapper; Tab::resize_to uses resize_with_pixels
    pub fn resize(&self, cols: u16, rows: u16) {
        self.resize_with_pixels(cols, rows, 0, 0);
    }

    pub fn resize_with_pixels(&self, cols: u16, rows: u16, pixel_width: u16, pixel_height: u16) {
        match self {
            PtyKind::Local(p) => p.resize(cols, rows, pixel_width, pixel_height),
            PtyKind::Ssh(s) => s.resize(cols, rows),
            PtyKind::Inert => {}
        }
    }
}

#[allow(dead_code)]
pub struct Pane {
    pub id: usize,
    pub terminal: Terminal,
    pub pty: PtyKind,
    pub vt_parser: vte::Parser,
    pub recorder: Option<Recorder>,
    pub label: Option<String>,
    /// Output is still queued after the last `process_output` hit its budget.
    pub backlog: bool,
    /// Unparsed remainder of a PTY chunk when the time budget ran out mid-chunk.
    carry: Vec<u8>,
    carry_pos: usize,
    /// Set once the child exited and "[process exited N]" was printed.
    pub exited: Option<u32>,
    /// Output / input timing for the agent supervisor (see `crate::agents`).
    pub act: PaneActivity,
    /// Last pixel dimensions `(width, height)` forwarded to `TIOCSWINSZ`, so
    /// font-zoom / DPI changes re-send pixel geometry even if `(cols, rows)` stayed equal.
    last_pixel_size: (u16, u16),
}

/// Output and input timing of a pane, used by Agent Mission Control to tell an
/// agent that is working (output keeps coming) from one that waits for you.
#[derive(Clone, Copy, Debug, Default)]
pub struct PaneActivity {
    /// Output bytes parsed so far, not counting local echo of typed keys.
    pub bytes: u64,
    /// Monotonic counter bumped by 1 every time non-empty bytes are fed into
    /// `terminal`, regardless of [`ECHO_WINDOW`], so agent screen scanners
    /// observe fast TUI redraws within the 150ms echo window.
    pub render_gen: u64,
    /// When non-echo output last arrived.
    pub last_output: Option<Instant>,
    /// Last write to the PTY (keys, paste).
    pub last_input: Option<Instant>,
    /// Last write that contained a line break (a submitted prompt / answer).
    pub last_submit: Option<Instant>,
}

/// Keys and pastes count as "the user is answering"; terminal-generated
/// reports (focus in/out, mouse) do not.
pub fn is_user_input(data: &[u8]) -> bool {
    !(data.starts_with(b"\x1b[I") || data.starts_with(b"\x1b[O") || data.starts_with(b"\x1b[<") || data.starts_with(b"\x1b[M"))
}

/// Does this PTY write contain a submitted line (Enter, plain or kitty-encoded)?
pub fn is_submit(data: &[u8]) -> bool {
    data.iter().any(|b| *b == b'\r' || *b == b'\n')
        || data.windows(5).any(|w| w == b"\x1b[13u")
        || data.windows(5).any(|w| w == b"\x1b[13;")
}

/// Output arriving this soon after a keystroke, and at most [`ECHO_MAX_BYTES`]
/// long, is the shell/agent echoing what was typed, not agent work.
const ECHO_WINDOW: Duration = Duration::from_millis(150);
const ECHO_MAX_BYTES: usize = 8192;

impl Pane {
    /// Local pane whose shell starts in `cwd` (when it is an existing directory).
    /// Falls back cleanly to `/bin/sh` on invalid `$SHELL`, and if spawning
    /// still fails (e.g. EMFILE), opens an inert pane with an error banner
    /// instead of panicking and taking down existing tabs.
    pub fn new_in(id: usize, cols: usize, rows: usize, proxy: EventLoopProxy<()>, cwd: Option<&str>) -> Self {
        let env = [("RIFT_PANE_ID", id.to_string())];
        match Pty::try_spawn_with_env(cols as u16, rows as u16, proxy, cwd, &env) {
            Ok(pty) => Self {
                id,
                terminal: Terminal::new(cols, rows),
                pty: PtyKind::Local(pty),
                vt_parser: vte::Parser::new(),
                recorder: None,
                label: None,
                backlog: false,
                carry: Vec::new(),
                carry_pos: 0,
                exited: None,
                act: PaneActivity::default(),
                last_pixel_size: (0, 0),
            },
            Err(err) => {
                log::error!("Pane {id}: failed to spawn shell: {err}");
                let mut pane = Self::scripted(id, cols, rows);
                pane.exited = Some(1);
                let msg = format!("\x1b[31m[failed to spawn shell: {err}]\x1b[0m\r\n");
                pane.feed(msg.as_bytes());
                pane
            }
        }
    }

    pub fn from_ssh(id: usize, cols: usize, rows: usize, ssh: SshPty) -> Self {
        let label = ssh.config.display_name();
        Self {
            id,
            terminal: Terminal::new(cols, rows),
            pty: PtyKind::Ssh(ssh),
            vt_parser: vte::Parser::new(),
            recorder: None,
            label: Some(label),
            backlog: false,
            carry: Vec::new(),
            carry_pos: 0,
            exited: None,
            act: PaneActivity::default(),
            last_pixel_size: (0, 0),
        }
    }

    /// Pane with no process behind it (see [`PtyKind::Inert`]). Content is
    /// supplied with [`Pane::feed`]; anything written to it is dropped.
    pub fn scripted(id: usize, cols: usize, rows: usize) -> Self {
        Self {
            id,
            terminal: Terminal::new(cols, rows),
            pty: PtyKind::Inert,
            vt_parser: vte::Parser::new(),
            recorder: None,
            label: None,
            backlog: false,
            carry: Vec::new(),
            carry_pos: 0,
            exited: None,
            act: PaneActivity::default(),
            last_pixel_size: (0, 0),
        }
    }

    /// Run `data` through the VT parser exactly as PTY output would be.
    pub fn feed(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.act.render_gen = self.act.render_gen.wrapping_add(1);
        feed_into(&mut self.terminal, &mut self.vt_parser, data);
    }

    /// Parse queued PTY output for at most [`PARSE_BUDGET`]. Returns true if
    /// anything was processed; check [`Pane::backlog`] to see whether more is waiting.
    #[allow(dead_code)]
    pub fn process_output(&mut self) -> bool {
        self.process_output_budget(PARSE_BUDGET)
    }

    pub fn process_output_budget(&mut self, budget: Duration) -> bool {
        self.process_output_budget_with_sink(budget, |_| {})
    }

    /// Like [`process_output_budget`](Self::process_output_budget), also passing
    /// each freshly read PTY chunk to `on_chunk` (used by `AuditLog`).
    pub fn process_output_budget_with_sink(
        &mut self,
        budget: Duration,
        mut on_chunk: impl FnMut(&[u8]),
    ) -> bool {
        let start = Instant::now();
        let deadline = start + budget;
        let mut bytes = 0usize;
        let mut more = false;
        loop {
            // Unparsed tail of the previous pass first, then fresh PTY data.
            let (data, fresh) = if self.carry_pos < self.carry.len() {
                (std::mem::take(&mut self.carry), false)
            } else {
                match self.pty.try_read() {
                    Some(d) => (d, true),
                    None => break,
                }
            };
            let from = if fresh { 0 } else { self.carry_pos };
            self.carry_pos = 0;
            if fresh {
                on_chunk(&data);
                if let Some(rec) = &mut self.recorder {
                    rec.record_output(&data);
                }
            }
            let used = feed_until(&mut self.terminal, &mut self.vt_parser, &data[from..], deadline);
            bytes += used;
            if from + used < data.len() {
                // Out of time mid-chunk: keep the rest for the next pass.
                self.carry = data;
                self.carry_pos = from + used;
                more = true;
                break;
            }
            // Chunk fully consumed: return pooled READ_CHUNK buffers to the reader.
            self.pty.return_buf(data);
            if bytes >= MAX_BYTES_PER_CALL || Instant::now() >= deadline {
                more = true;
                break;
            }
        }
        self.backlog = more;
        let mut changed = bytes > 0;
        if bytes > 0 {
            self.act.render_gen = self.act.render_gen.wrapping_add(1);
            let now = Instant::now();
            let echo = bytes <= ECHO_MAX_BYTES
                && self.act.last_input.is_some_and(|t| now.duration_since(t) <= ECHO_WINDOW);
            if !echo {
                self.act.bytes += bytes as u64;
                self.act.last_output = Some(now);
            }
        }

        // Child exit: announce once the output is fully drained.
        if !more && self.exited.is_none() {
            if let Some(code) = self.pty.exit_status() {
                self.exited = Some(code);
                // The program died without a shell prompt redraw to clear any
                // mouse tracking it left behind (`stale_mouse_off`).
                self.terminal.stale_mouse_off();
                let msg = format!("\r\n\x1b[0m\x1b[2m[process exited {code}] press Enter to close\x1b[0m\r\n");
                self.feed(msg.as_bytes());
                changed = true;
            }
        }
        changed
    }

    pub fn write(&mut self, data: &[u8]) {
        if is_user_input(data) {
            let now = Instant::now();
            self.act.last_input = Some(now);
            if is_submit(data) {
                self.act.last_submit = Some(now);
            }
        }
        if let Some(rec) = &mut self.recorder {
            rec.record_input(data);
        }
        self.pty.write(data);
    }

    pub fn flush_responses(&mut self) {
        for response in self.terminal.response_queue.drain(..) {
            self.pty.write(&response);
        }
    }

    #[allow(dead_code)] // backwards-compatible wrapper; Tab::resize_to uses resize_with_pixels
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.resize_with_pixels(cols, rows, 0, 0);
    }

    /// Resize the terminal and notify the PTY (`TIOCSWINSZ`) with both cell
    /// dimensions and physical pixel dimensions `(pixel_width, pixel_height)`.
    /// Also forwards updated pixel dimensions on zoom/DPI changes even when
    /// `(cols, rows)` stayed unchanged.
    pub fn resize_with_pixels(&mut self, cols: usize, rows: usize, pixel_width: u16, pixel_height: u16) {
        let cells_changed = cols != self.terminal.cols || rows != self.terminal.rows;
        let px = (pixel_width, pixel_height);
        let pixels_changed = px != (0, 0) && px != self.last_pixel_size;
        if cells_changed {
            self.terminal.resize(cols, rows);
        }
        if cells_changed || pixels_changed {
            self.last_pixel_size = px;
            self.pty.resize_with_pixels(cols as u16, rows as u16, pixel_width, pixel_height);
        }
    }

    /// Last pixel dimensions `(width, height)` sent to the PTY.
    #[allow(dead_code)]
    pub fn last_pixel_size(&self) -> (u16, u16) {
        self.last_pixel_size
    }

    pub fn title(&self) -> Option<&str> {
        if let Some(ref l) = self.label {
            return Some(l);
        }
        self.terminal.title.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Reference path: straight per-byte parse, no bulk-ASCII fast path.
    fn feed_reference(p: &mut Pane, data: &[u8]) {
        let mut h = AnsiHandler::new(&mut p.terminal);
        for &b in data {
            let bel_terminated = h.feed_apc_byte(b);
            p.vt_parser.advance(&mut h, b);
            if bel_terminated {
                p.vt_parser.advance(&mut h, 0x1b);
                p.vt_parser.advance(&mut h, b'\\');
            }
        }
    }

    fn grid_text(p: &Pane) -> Vec<String> {
        p.terminal.grid.iter().map(|r| r.iter().map(|c| c.c).collect()).collect()
    }

    fn snapshot(p: &Pane) -> (Vec<String>, usize, usize, usize) {
        (grid_text(p), p.terminal.cursor_row, p.terminal.cursor_col, p.terminal.scrollback.len())
    }

    #[test]
    fn ascii_fast_path_matches_per_byte_parse() {
        // xorshift soup of printable runs, wide chars, CR/LF/BS/TAB, SGR and cursor moves, at several widths.
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let pieces: [&[u8]; 14] = [
            b"hello world", b"x", b"0123456789abcdefghijklmnopqrstuvwxyz", b"\r\n", b"\r", b"\n", b"\x08", b"\t",
            "中文".as_bytes(), b"\x1b[31m", b"\x1b[0m", b"\x1b[3;7H", b"\x1b[2K", b"\x1b[1;3r",
        ];
        for (cols, rows) in [(1usize, 1usize), (2, 3), (7, 4), (20, 5), (80, 24)] {
            let mut data = Vec::new();
            for _ in 0..3000 {
                data.extend_from_slice(pieces[(next() % pieces.len() as u64) as usize]);
            }
            let mut fast = Pane::scripted(0, cols, rows);
            let mut slow = Pane::scripted(1, cols, rows);
            // Feed in odd-sized slices so run boundaries land mid-sequence.
            for chunk in data.chunks(37) {
                fast.feed(chunk);
                feed_reference(&mut slow, chunk);
            }
            assert_eq!(snapshot(&fast), snapshot(&slow), "diverged at {cols}x{rows}");
        }
    }

    /// Everything observable about a terminal: every cell (scrollback rows padded to
    /// full width, since they are stored trimmed), pen, cursor, regions.
    fn full_state(t: &Terminal) -> Vec<String> {
        use crate::terminal::{Cell, Color};
        let ck = |c: Color| match c {
            Color::Default => "d".to_string(),
            Color::Indexed(n) => format!("i{n}"),
            Color::Rgb(r, g, b) => format!("r{r},{g},{b}"),
        };
        let cell = |c: &Cell| {
            format!("{:?}|{}|{}|{:x}|{:?}|{}|{}|{}", c.c, ck(c.fg), ck(c.bg), c.attr_bits(), c.underline_color().map(ck), c.link(), c.wrap(), c.extra())
        };
        let mut out = Vec::new();
        for r in t.scrollback.iter() {
            assert!(r.len() <= t.cols, "scrollback row wider than the screen");
            let mut v: Vec<String> = r.iter().map(cell).collect();
            v.resize(t.cols, cell(&Cell::default()));
            out.push(format!("sb {}", v.join(" ")));
        }
        for r in t.grid.iter() {
            out.push(format!("gr {}", r.iter().map(cell).collect::<Vec<_>>().join(" ")));
        }
        let a = t.attrs;
        out.push(format!(
            "cur {} {} fg {} bg {} attrs {:x} ulc {:?} region {} {}",
            t.cursor_row, t.cursor_col, ck(t.fg), ck(t.bg), a.bits(), a.underline_color.map(ck), t.scroll_top, t.scroll_bottom
        ));
        out
    }

    #[test]
    fn sgr_and_scroll_fast_paths_match_per_byte_parse_exactly() {
        let mut x = 0xD1B5_4A32_D192_ED03u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let fixed: [&str; 26] = [
            "\x1b[m", "\x1b[0m", "\x1b[1m", "\x1b[1;31m", "\x1b[38;5;200m", "\x1b[38;2;10;20;30m", "\x1b[48:2::1:2:3m",
            "\x1b[4:3m", "\x1b[58;2;9;8;7m", "\x1b[59m", "\x1b[1;;2m", "\x1b[;m", "\x1b[:m", "\x1b[1:m", "\x1b[99999m",
            "\x1b[38;5m", "\x1b[38;2;1;2m", "\x1b[?25h", "\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32m",
            "\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32;33m", "\x1b[7m", "\x1b[27m",
            "\x1b[9m", "\x1b[0;1;4:5;38;5;1;48;5;2m", "\x1b[%m", "\x1b[1 m",
        ];
        let others: [&str; 22] = [
            "\r\n", "\n", "\r", "\t", "\x08", "\x1b[H", "\x1b[2J", "\x1b[3A", "\x1b[2B", "\x1b[K", "\x1b[1K", "\x1b[2K", "\x1b7", "\x1b8",
            "\x1b[3;5H", "\x1b[2;8r", "\x1b[r", "\x1b[2L", "\x1b[3M", "\x1b[2@", "\x1b[2P", "\x1b[1S",
        ];
        for (cols, rows) in [(1usize, 2usize), (5, 3), (13, 6), (40, 10), (80, 24)] {
            for round in 0..120 {
                let mut data: Vec<u8> = Vec::new();
                for _ in 0..500 {
                    match next() % 10 {
                        0..=3 => {
                            let n = (next() % 30) as usize + 1;
                            for _ in 0..n {
                                data.push(b' ' + (next() % 95) as u8);
                            }
                        }
                        4..=6 => data.extend_from_slice(fixed[(next() % fixed.len() as u64) as usize].as_bytes()),
                        7 => {
                            // random SGR, any numbers of params
                            data.extend_from_slice(b"\x1b[");
                            for k in 0..(next() % 6) {
                                if k > 0 {
                                    data.push(if next() % 5 == 0 { b':' } else { b';' });
                                }
                                data.extend_from_slice((next() % 300).to_string().as_bytes());
                            }
                            data.push(b'm');
                        }
                        8 => data.extend_from_slice("中é\u{301}".as_bytes()),
                        _ => data.extend_from_slice(others[(next() % others.len() as u64) as usize].as_bytes()),
                    }
                }
                let mut fast = Pane::scripted(0, cols, rows);
                let mut slow = Pane::scripted(1, cols, rows);
                let mut at = 0;
                while at < data.len() {
                    let n = ((next() % 61) as usize + 1).min(data.len() - at);
                    fast.feed(&data[at..at + n]);
                    feed_reference(&mut slow, &data[at..at + n]);
                    at += n;
                }
                let (a, b) = (full_state(&fast.terminal), full_state(&slow.terminal));
                if a != b {
                    let i = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(0);
                    panic!("diverged at {cols}x{rows} round {round}, line {i}:\nfast: {}\nslow: {}", a[i], b[i]);
                }
            }
        }
    }

    #[test]
    fn real_shell_exit_is_reaped_and_announced() {
        let mut cmd = portable_pty::CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("echo hi-from-child; exit 3");
        let pty = Pty::spawn_cmd(80, 24, cmd, Arc::new(|| {})).unwrap();
        let mut pane = Pane::scripted(0, 80, 24);
        pane.pty = PtyKind::Local(pty);
        let t0 = Instant::now();
        while pane.exited.is_none() && t0.elapsed() < Duration::from_secs(10) {
            pane.process_output();
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = grid_text(&pane).join("\n");
        assert_eq!(pane.exited, Some(3), "screen:\n{text}");
        assert!(text.contains("hi-from-child"), "{text}");
        assert!(text.contains("[process exited 3]"), "{text}");
        match &pane.pty {
            PtyKind::Local(p) => assert!(p.is_reaped()),
            _ => unreachable!(),
        }
    }

    #[test]
    fn budgeted_pass_yields_and_resumes_without_losing_bytes() {
        // A flood that cannot be parsed within 1 ms must be split across passes, in order.
        let mut cmd = portable_pty::CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("i=0; while [ $i -lt 4000 ]; do echo line-$i; i=$((i+1)); done; echo END-MARK");
        let pty = Pty::spawn_cmd(100, 30, cmd, Arc::new(|| {})).unwrap();
        let mut pane = Pane::scripted(0, 100, 30);
        pane.pty = PtyKind::Local(pty);
        let t0 = Instant::now();
        let mut passes = 0;
        while pane.exited.is_none() && t0.elapsed() < Duration::from_secs(20) {
            pane.process_output_budget(Duration::from_micros(200));
            passes += 1;
        }
        let mut all: Vec<String> = pane.terminal.scrollback.iter().map(|r| r.iter().map(|c| c.c).collect::<String>()).collect();
        all.extend(grid_text(&pane));
        let joined = all.join("\n");
        assert!(joined.contains("line-0\n") || joined.contains("line-0 "), "first line lost");
        assert!(joined.contains("line-3999"), "last numbered line lost");
        assert!(joined.contains("END-MARK"));
        assert!(passes > 1);
    }

    #[test]
    fn swar_scan_printable_ascii_exhaustive_bytes_and_lanes() {
        // Every non-printable byte (0x00..0x20, 0x7f..=0xff) must terminate the
        // run at the exact lane index across all 8 byte positions in a u64 word.
        for b in 0u8..=255 {
            let printable = (0x20..=0x7e).contains(&b);
            for lane in 0..16 {
                let mut buf = vec![b'A'; 24];
                buf[lane] = b;
                let got = scan_printable_ascii(&buf);
                let expected = if printable { buf.len() } else { lane };
                assert_eq!(got, expected, "byte 0x{b:02x} at lane {lane}");
            }
        }
        assert_eq!(scan_printable_ascii(b""), 0);
        assert_eq!(scan_printable_ascii(b" ~"), 2);
        assert_eq!(scan_printable_ascii(b"0123456789abcdef\x1b[0m"), 16);
    }

    #[test]
    fn resize_with_pixels_tracks_and_resends_pixel_dims_on_zoom() {
        let mut pane = Pane::scripted(0, 80, 24);
        pane.resize_with_pixels(80, 24, 800, 480);
        assert_eq!(pane.last_pixel_size(), (800, 480));
        // Same (cols, rows) after DPI/font zoom still updates pixel dimensions.
        pane.resize_with_pixels(80, 24, 1600, 960);
        assert_eq!(pane.last_pixel_size(), (1600, 960));
    }

    #[test]
    fn bel_terminated_apc_syncs_vte_parser_without_blackholing_output() {
        let mut pane = Pane::scripted(0, 40, 4);
        // BEL-terminated Kitty APC followed directly by visible text and SGR.
        pane.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=88;AAAAAA==\x07\x1b[32mVISIBLE_AFTER_BEL\x1b[0m");
        assert!(pane.terminal.image_store.get_image(88).is_some());
        let row0 = grid_text(&pane)[0].clone();
        assert!(
            row0.starts_with("VISIBLE_AFTER_BEL"),
            "vte remained stuck in SosPmApcString after BEL APC; row0={row0:?}"
        );

        // C0 byte between ESC and `_` plus C1 ST (0x9c) also stay in lockstep.
        let mut pane2 = Pane::scripted(1, 40, 4);
        pane2.feed(b"\x1b\r_Ga=T,f=32,s=1,v=1,i=89;AAAAAA==\x9cAFTER_C1_ST");
        assert!(pane2.terminal.image_store.get_image(89).is_some());
        assert!(grid_text(&pane2)[0].starts_with("AFTER_C1_ST"));
    }

    #[test]
    fn render_gen_increments_unconditionally_even_inside_echo_window() {
        let mut pane = Pane::scripted(0, 40, 4);
        assert_eq!(pane.act.render_gen, 0);
        pane.feed(b"");
        assert_eq!(pane.act.render_gen, 0, "empty feed must not bump render_gen");
        pane.feed(b"frame-1");
        assert_eq!(pane.act.render_gen, 1);

        // Real PTY output arriving within the 150ms ECHO_WINDOW after a user
        // keystroke must still increment `render_gen` even when `act.bytes` skips it.
        let mut cmd = portable_pty::CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg("read line; printf 'tui-redraw'");
        let pty = Pty::spawn_cmd(40, 4, cmd, Arc::new(|| {})).expect("spawn");
        let mut live = Pane::scripted(2, 40, 4);
        live.pty = PtyKind::Local(pty);
        live.write(b"x\n");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !grid_text(&live).join("\n").contains("tui-redraw") && Instant::now() < deadline {
            live.act.last_input = Some(Instant::now());
            live.process_output();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(grid_text(&live).join("\n").contains("tui-redraw"));
        assert!(live.act.render_gen >= 1, "render_gen must advance inside ECHO_WINDOW");
        assert_eq!(live.act.bytes, 0, "echo-suppressed output keeps act.bytes == 0");
    }
}
