#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::tools::secret_mask::redact;
use crate::tools::session::rift_dir;

/// Rotate `audit.log` to `audit.log.1` once it exceeds this size (10 MiB).
const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;

pub struct AuditLog {
    pub enabled: bool,
    pub redact_secrets: bool,
    file: Option<std::fs::File>,
    path: PathBuf,
    written_bytes: u64,
    max_bytes: u64,
}

impl AuditLog {
    pub fn new() -> Self {
        let path = rift_dir()
            .unwrap_or_else(|| PathBuf::from(".config").join("rift"))
            .join("audit.log");
        Self::with_path(path, DEFAULT_MAX_BYTES)
    }

    #[allow(dead_code)]
    pub fn with_path(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            enabled: false,
            redact_secrets: true,
            file: None,
            path,
            written_bytes: 0,
            max_bytes: max_bytes.max(1024),
        }
    }

    #[allow(dead_code)]
    pub fn set_redact_secrets(&mut self, redact_secrets: bool) {
        self.redact_secrets = redact_secrets;
    }

    pub fn enable(&mut self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match open_private_append(&self.path) {
            Ok(f) => {
                self.written_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
                self.file = Some(f);
                self.enabled = true;
                log::info!("Audit log enabled: {}", self.path.display());
            }
            Err(e) => log::error!("Audit log failed: {e}"),
        }
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.file = None;
    }

    pub fn toggle(&mut self) {
        if self.enabled { self.disable(); } else { self.enable(); }
    }

    fn maybe_rotate(&mut self, incoming: usize) {
        if self.written_bytes.saturating_add(incoming as u64) <= self.max_bytes {
            return;
        }
        self.file = None;
        let rotated = rotated_path(&self.path);
        let _ = std::fs::rename(&self.path, &rotated);
        match open_private_append(&self.path) {
            Ok(f) => {
                self.written_bytes = 0;
                self.file = Some(f);
            }
            Err(e) => {
                log::error!("Audit log rotation failed: {e}");
                self.enabled = false;
            }
        }
    }

    fn sanitize(&self, text: &str) -> String {
        if self.redact_secrets {
            redact(text).0
        } else {
            text.to_string()
        }
    }

    fn write_entry(&mut self, entry: &str, flush: bool) {
        self.maybe_rotate(entry.len());
        if let Some(ref mut f) = self.file {
            if f.write_all(entry.as_bytes()).is_ok() {
                self.written_bytes = self.written_bytes.saturating_add(entry.len() as u64);
                if flush {
                    let _ = f.flush();
                }
            }
        }
    }

    pub fn log_command(&mut self, command: &str, pane_id: usize) {
        if !self.enabled { return; }
        let ts = unix_ts();
        let user = std::env::var("USER").unwrap_or_default();
        let clean = self.sanitize(command.trim());
        let entry = format!("[{ts}] user={user} pane={pane_id} cmd={clean}\n");
        self.write_entry(&entry, true);
    }

    pub fn log_output(&mut self, output: &[u8], pane_id: usize) {
        if !self.enabled || output.is_empty() {
            return;
        }
        let ts = unix_ts();
        let text = String::from_utf8_lossy(output);
        let stripped = strip_ansi_escapes(&text);
        // Log up to 8 non-empty lines per chunk so large output bursts stay
        // readable and bounded while preserving meaningful command output.
        for line in stripped.lines().filter(|l| !l.trim().is_empty()).take(8) {
            let clean = self.sanitize(line.trim());
            let entry = format!("[{ts}] pane={pane_id} out={clean}\n");
            self.write_entry(&entry, false);
        }
    }

    /// Convenience alias for Phase-3 pane-keyed command logging with real `pane_id`.
    pub fn log_pane_command(&mut self, pane_id: usize, command: &str) {
        self.log_command(command, pane_id);
    }

    /// Convenience alias for Phase-3 pane-keyed PTY output logging with real `pane_id`.
    pub fn log_pane_output(&mut self, pane_id: usize, output: &[u8]) {
        self.log_output(output, pane_id);
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(f)
}

fn unix_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Strip common CSI/OSC ANSI escape sequences so logged output stays readable.
fn strip_ansi_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' || (ch == '\x1b' && chars.peek() == Some(&'\\')) {
                            if ch == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_private_log_redacts_secrets_and_rotates() {
        let dir = std::env::temp_dir().join(format!("rift-audit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("audit.log");

        let mut log = AuditLog::with_path(path.clone(), 1024);
        log.enable();
        assert!(log.enabled);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        log.log_command("curl -H 'Authorization: Bearer sk-ant-secret1234567890abcdef' https://api.example.com", 1);
        log.log_output(b"API_KEY=supersecretvalue12345\nsecond line", 1);

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("sk-ant-secret1234567890abcdef"), "{content}");
        assert!(!content.contains("supersecretvalue12345"), "{content}");
        assert!(content.contains("[REDACTED"), "{content}");

        // Trigger rotation past 1024 bytes.
        let payload = "x".repeat(300);
        for _ in 0..6 {
            log.log_command(&payload, 2);
        }
        let rotated = rotated_path(&path);
        assert!(rotated.exists(), "expected rotated log at {}", rotated.display());
        assert!(std::fs::metadata(&path).unwrap().len() <= 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
