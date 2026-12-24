use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Default maximum bytes written to a single `.cast` recording (100 MiB) so an
/// unbounded output flood cannot fill the disk.
pub const DEFAULT_MAX_RECORDING_BYTES: u64 = 100 * 1024 * 1024;

/// Default user-private directory for session recordings (never relative to
/// process CWD, which is `/` when launched from `/Applications/Rift.app`).
pub fn default_recording_dir() -> PathBuf {
    dirs::data_local_dir()
        .map(|d| d.join("rift").join("recordings"))
        .or_else(|| crate::tools::session::rift_dir().map(|d| d.join("recordings")))
        .unwrap_or_else(|| std::env::temp_dir().join("rift-recordings"))
}

/// Resolve a recording filename into [`default_recording_dir`].
pub fn default_recording_path(filename: &str) -> PathBuf {
    default_recording_dir().join(filename)
}

/// Resolve relative paths (such as `"recordings/rift-123.cast"`) into
/// [`default_recording_dir`] while keeping explicit absolute paths intact.
fn resolve_recording_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let stripped = path.strip_prefix("recordings").unwrap_or(path);
    default_recording_dir().join(stripped)
}

/// Asciinema v2 compatible recording format.
/// Header: {"version":2,"width":W,"height":H,"timestamp":T}
/// Events: [elapsed_seconds, "o"|"i", "data"]
pub struct Recorder {
    file: File,
    path: PathBuf,
    start: Instant,
    /// Trailing bytes of an incomplete UTF-8 sequence, per stream ([o, i]):
    /// PTY reads can split a multi-byte character across two events.
    carry: [Vec<u8>; 2],
    written_bytes: u64,
    max_bytes: u64,
    capped_logged: bool,
}

impl Recorder {
    pub fn start(path: &Path, cols: usize, rows: usize) -> std::io::Result<Self> {
        Self::start_with_limit(path, cols, rows, DEFAULT_MAX_RECORDING_BYTES)
    }

    pub fn start_with_limit(
        path: &Path,
        cols: usize,
        rows: usize,
        max_bytes: u64,
    ) -> std::io::Result<Self> {
        let resolved = resolve_recording_path(path);
        if let Some(parent) = resolved.parent() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                if !parent.exists() {
                    fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
                } else {
                    fs::create_dir_all(parent)?;
                }
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(parent)?;
            }
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&resolved)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&resolved, fs::Permissions::from_mode(0o600));
        }

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let header = format!(
            r#"{{"version":2,"width":{},"height":{},"timestamp":{}}}"#,
            cols, rows, ts
        );
        writeln!(file, "{header}")?;
        let written_bytes = (header.len() + 1) as u64;

        Ok(Self {
            file,
            path: resolved,
            start: Instant::now(),
            carry: [Vec::new(), Vec::new()],
            written_bytes,
            max_bytes: max_bytes.max(1024),
            capped_logged: false,
        })
    }

    /// Resolved path of the recording `.cast` file on disk.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_output(&mut self, data: &[u8]) {
        self.write_event("o", data);
    }

    pub fn record_input(&mut self, data: &[u8]) {
        self.write_event("i", data);
    }

    fn write_formatted_line(&mut self, elapsed: f64, kind: &str, text: &str) {
        if self.written_bytes >= self.max_bytes {
            if !self.capped_logged {
                self.capped_logged = true;
                log::warn!(
                    "Recording reached size cap ({} bytes); ignoring further events",
                    self.max_bytes
                );
            }
            return;
        }
        let escaped = escape_json_str(text);
        let line = format!("[{elapsed:.6}, \"{kind}\", \"{escaped}\"]\n");
        if self.written_bytes.saturating_add(line.len() as u64) > self.max_bytes {
            if !self.capped_logged {
                self.capped_logged = true;
                log::warn!(
                    "Recording reached size cap ({} bytes); ignoring further events",
                    self.max_bytes
                );
            }
            return;
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.written_bytes = self.written_bytes.saturating_add(line.len() as u64);
        }
    }

    fn write_event(&mut self, kind: &str, data: &[u8]) {
        let elapsed = self.start.elapsed().as_secs_f64();
        let slot = &mut self.carry[usize::from(kind != "o")];
        slot.extend_from_slice(data);
        let text = take_utf8(slot);
        if text.is_empty() {
            return;
        }
        self.write_formatted_line(elapsed, kind, &text);
    }

    pub fn finish(mut self) {
        // Flush any trailing incomplete UTF-8 carry bytes on both streams so
        // truncated trailing multi-byte output isn't silently dropped.
        let elapsed = self.start.elapsed().as_secs_f64();
        for (idx, kind) in [(0usize, "o"), (1usize, "i")] {
            let leftover = std::mem::take(&mut self.carry[idx]);
            if !leftover.is_empty() {
                let text = String::from_utf8_lossy(&leftover).into_owned();
                self.write_formatted_line(elapsed, kind, &text);
            }
        }
        let _ = self.file.flush();
        log::info!("Recording finished: {}", self.path.display());
    }
}

/// Plays back a recording, yielding (delay_secs, event_kind, data) per event.
pub struct Player {
    events: Vec<PlayEvent>,
    index: usize,
}

pub struct PlayEvent {
    pub time: f64,
    pub kind: EventKind,
    pub data: Vec<u8>,
}

#[derive(PartialEq, Eq)]
pub enum EventKind {
    Output,
    Input,
}

pub struct RecordingMeta {
    pub width: usize,
    pub height: usize,
}

/// Maximum `.cast` file size read by [`Player::load`] (100 MiB).
pub const MAX_RECORDING_READ_BYTES: u64 = 100 * 1024 * 1024;
/// Maximum parsed events retained in memory by [`Player::load`].
pub const MAX_RECORDING_EVENTS: usize = 500_000;

impl Player {
    pub fn load(path: &Path) -> std::io::Result<(RecordingMeta, Self)> {
        Self::load_with_limits(path, MAX_RECORDING_READ_BYTES, MAX_RECORDING_EVENTS)
    }

    pub fn load_with_limits(
        path: &Path,
        max_bytes: u64,
        max_events: usize,
    ) -> std::io::Result<(RecordingMeta, Self)> {
        use std::io::Read;
        let file = File::open(path)?;
        if let Ok(meta) = file.metadata() {
            if meta.len() > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("recording exceeds maximum size ({max_bytes} bytes)"),
                ));
            }
        }
        let mut reader = BufReader::new(file.take(max_bytes.saturating_add(1)));
        let mut total_bytes: u64 = 0;
        let mut line = String::new();

        let header_n = reader.read_line(&mut line)?;
        if header_n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "empty recording",
            ));
        }
        total_bytes = total_bytes.saturating_add(header_n as u64);
        if total_bytes > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("recording exceeds maximum size ({max_bytes} bytes)"),
            ));
        }

        let meta = parse_header(line.trim_end_matches(['\r', '\n']))?;
        let mut events = Vec::new();
        let max_scanned_lines = max_events.saturating_mul(4).max(1);
        let mut scanned = 0usize;

        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("recording exceeds maximum size ({max_bytes} bytes)"),
                ));
            }
            if events.len() >= max_events || scanned >= max_scanned_lines {
                log::warn!(
                    "Recording playback reached event cap ({max_events} events); truncating remaining events"
                );
                break;
            }
            scanned += 1;
            if let Some(evt) = parse_event(&line) {
                events.push(evt);
            }
        }

        Ok((meta, Self { events, index: 0 }))
    }

    pub fn next_event(&mut self) -> Option<&PlayEvent> {
        if self.index < self.events.len() {
            let evt = &self.events[self.index];
            self.index += 1;
            Some(evt)
        } else {
            None
        }
    }

    pub fn total_duration(&self) -> f64 {
        self.events.last().map_or(0.0, |e| e.time)
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn reset(&mut self) {
        self.index = 0;
    }
}

use crate::ai::chat::json::Json;

fn parse_header(s: &str) -> std::io::Result<RecordingMeta> {
    let json = Json::parse(s).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid recording header JSON")
    })?;
    let width = json
        .get("width")
        .and_then(Json::as_f64)
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map(|v| v as usize)
        .unwrap_or(80);
    let height = json
        .get("height")
        .and_then(Json::as_f64)
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map(|v| v as usize)
        .unwrap_or(24);
    Ok(RecordingMeta { width, height })
}

fn parse_event(line: &str) -> Option<PlayEvent> {
    let arr = Json::parse(line.trim())?.as_arr()?.to_vec();
    if arr.len() < 3 {
        return None;
    }
    let time = arr[0].as_f64().filter(|t| t.is_finite() && *t >= 0.0)?;
    let kind = match arr[1].as_str()? {
        "o" => EventKind::Output,
        "i" => EventKind::Input,
        _ => return None,
    };
    let data = arr[2].as_str()?.as_bytes().to_vec();
    Some(PlayEvent { time, kind, data })
}

/// Decode the complete UTF-8 prefix of `buf` (invalid bytes become U+FFFD)
/// and leave an incomplete trailing sequence in `buf` for the next event.
fn take_utf8(buf: &mut Vec<u8>) -> String {
    let mut out = String::new();
    let mut rest: &[u8] = buf;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                rest = &[];
                break;
            }
            Err(e) => {
                let (ok, tail) = rest.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(ok).unwrap_or_default());
                match e.error_len() {
                    Some(n) => {
                        out.push('\u{FFFD}');
                        rest = &tail[n..];
                    }
                    None => {
                        rest = tail;
                        break;
                    }
                }
            }
        }
    }
    *buf = rest.to_vec();
    out
}

fn escape_json_str(data: &str) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for c in data.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
fn unescape_json(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push(b'\n'),
                Some('r') => out.push(b'\r'),
                Some('t') => out.push(b'\t'),
                Some('b') => out.push(0x08),
                Some('f') => out.push(0x0C),
                Some('\\') => out.push(b'\\'),
                Some('"') => out.push(b'"'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Ok(n) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(n) {
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                }
                Some(other) => {
                    out.push(b'\\');
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                }
                None => out.push(b'\\'),
            }
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn split_multibyte_chars_round_trip() {
        let src = "中文 ✓ 🦀 ok\n".as_bytes();
        let mut carry = Vec::new();
        let mut json = String::new();
        // Feed one byte at a time: every multi-byte char is split.
        for b in src {
            carry.push(*b);
            json.push_str(&escape_json_str(&take_utf8(&mut carry)));
        }
        assert!(carry.is_empty());
        assert_eq!(unescape_json(&json), src);
    }

    #[test]
    fn invalid_bytes_become_replacement_char() {
        let mut buf = vec![b'a', 0xff, b'b'];
        assert_eq!(take_utf8(&mut buf), "a\u{FFFD}b");
        assert!(buf.is_empty());
    }

    #[test]
    fn recorder_and_player_round_trip_special_json_chars() {
        let path = std::env::temp_dir().join(format!("rift-rec-test-{}.cast", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut rec = Recorder::start(&path, 120, 40).unwrap();
            rec.record_output(b"hello [\"quoted\", {braces}] \x1b[32mgreen\x1b[0m\r\n");
            rec.record_input("echo \"中文\" \\\n".as_bytes());
            rec.finish();
        }
        let (meta, mut player) = Player::load(&path).unwrap();
        assert_eq!(meta.width, 120);
        assert_eq!(meta.height, 40);
        assert_eq!(player.event_count(), 2);

        let e0 = player.next_event().unwrap();
        assert!(e0.kind == EventKind::Output);
        assert_eq!(e0.data, b"hello [\"quoted\", {braces}] \x1b[32mgreen\x1b[0m\r\n");

        let e1 = player.next_event().unwrap();
        assert!(e1.kind == EventKind::Input);
        assert_eq!(e1.data, "echo \"中文\" \\\n".as_bytes());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parse_header_handles_spaced_json_and_rejects_corrupt() {
        let meta = parse_header(r#"{ "version": 2, "width": 132, "height": 50 }"#).unwrap();
        assert_eq!((meta.width, meta.height), (132, 50));
        assert!(parse_header("not json").is_err());
    }

    #[test]
    fn recorder_sets_0600_flushes_carry_enforces_size_cap_and_resolves_relative_paths() {
        let resolved = resolve_recording_path(Path::new("recordings/rift-1.cast"));
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("rift-1.cast"));

        let path = std::env::temp_dir().join(format!("rift-rec-sec-{}.cast", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut rec = Recorder::start_with_limit(&path, 80, 24, 1024).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }
            // Write incomplete UTF-8 lead bytes; finish() must flush them as U+FFFD.
            rec.record_output(&[0xE4, 0xB8]);
            rec.finish();
        }
        let (_, mut player) = Player::load(&path).unwrap();
        assert_eq!(player.event_count(), 1);
        let evt = player.next_event().unwrap();
        assert_eq!(String::from_utf8_lossy(&evt.data), "\u{FFFD}");
        let _ = std::fs::remove_file(&path);

        // Size cap prevents unbounded writes.
        let capped_path = std::env::temp_dir().join(format!("rift-rec-cap-{}.cast", std::process::id()));
        let _ = std::fs::remove_file(&capped_path);
        {
            let mut rec = Recorder::start_with_limit(&capped_path, 80, 24, 1024).unwrap();
            for _ in 0..200 {
                rec.record_output(b"0123456789abcdefghijklmnopqrstuvwxyz\r\n");
            }
            rec.finish();
        }
        assert!(std::fs::metadata(&capped_path).unwrap().len() <= 1024);
        let _ = std::fs::remove_file(&capped_path);
    }

    #[test]
    fn player_load_enforces_byte_and_event_caps() {
        assert_eq!(MAX_RECORDING_READ_BYTES, 100 * 1024 * 1024);
        assert_eq!(MAX_RECORDING_EVENTS, 500_000);

        let path = std::env::temp_dir().join(format!("rift-rec-load-cap-{}.cast", std::process::id()));
        let mut raw = String::from("{\"version\":2,\"width\":80,\"height\":24}\n");
        for i in 0..20 {
            raw.push_str(&format!("[{i}.000000, \"o\", \"line-{i}\"]\n"));
        }
        std::fs::write(&path, &raw).unwrap();

        // Event cap stops after `max_events`.
        let (_, player) = Player::load_with_limits(&path, 1024 * 1024, 7).unwrap();
        assert_eq!(player.event_count(), 7);

        // Byte cap rejects oversized `.cast` files before OOM.
        assert!(Player::load_with_limits(&path, 64, 100).is_err());

        let _ = std::fs::remove_file(&path);
    }
}
