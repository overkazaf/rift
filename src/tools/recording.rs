use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Instant;

/// Asciinema v2 compatible recording format.
/// Header: {"version":2,"width":W,"height":H,"timestamp":T}
/// Events: [elapsed_seconds, "o"|"i", "data"]
pub struct Recorder {
    file: File,
    start: Instant,
    /// Trailing bytes of an incomplete UTF-8 sequence, per stream ([o, i]):
    /// PTY reads can split a multi-byte character across two events.
    carry: [Vec<u8>; 2],
}

impl Recorder {
    pub fn start(path: &PathBuf, cols: usize, rows: usize) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(path)?;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        writeln!(
            file,
            r#"{{"version":2,"width":{},"height":{},"timestamp":{}}}"#,
            cols, rows, ts
        )?;

        Ok(Self { file, start: Instant::now(), carry: [Vec::new(), Vec::new()] })
    }

    pub fn record_output(&mut self, data: &[u8]) {
        self.write_event("o", data);
    }

    pub fn record_input(&mut self, data: &[u8]) {
        self.write_event("i", data);
    }

    fn write_event(&mut self, kind: &str, data: &[u8]) {
        let elapsed = self.start.elapsed().as_secs_f64();
        let slot = &mut self.carry[usize::from(kind != "o")];
        slot.extend_from_slice(data);
        let text = take_utf8(slot);
        if text.is_empty() {
            return;
        }
        let escaped = escape_json_str(&text);
        let _ = writeln!(self.file, r#"[{:.6}, "{}", "{}"]"#, elapsed, kind, escaped);
    }

    pub fn finish(mut self) {
        let _ = self.file.flush();
        log::info!("Recording finished");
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

impl Player {
    pub fn load(path: &PathBuf) -> std::io::Result<(RecordingMeta, Self)> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut lines = reader.lines();

        let header = lines.next().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "empty recording")
        })??;

        let meta = parse_header(&header)?;
        let mut events = Vec::new();

        for line in lines {
            let line = line?;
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
}
