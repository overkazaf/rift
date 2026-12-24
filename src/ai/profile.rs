use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::ai::chat::json::{quote, Json};
use crate::tools::secret_mask;

/// Canonical `~/.config/rift` directory (falling back to platform `config_dir/rift`).
pub(crate) fn rift_config_dir() -> PathBuf {
    dirs::home_dir()
        .map(|h| h.join(".config").join("rift"))
        .or_else(|| dirs::config_dir().map(|d| d.join("rift")))
        .unwrap_or_else(|| PathBuf::from(".").join("rift"))
}

/// Create `dir` (and parents) with `0700` permissions on Unix.
pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Extract and redact a safe command basename for frequency tracking.
fn sanitize_tracked_cmd(cmd: &str) -> Option<String> {
    let (redacted_cmd, _) = secret_mask::redact(cmd);
    let base = crate::ai::observer::extract_command_name(&redacted_cmd)?;
    if crate::ai::observer::Observer::is_sensitive_command(&base) {
        return None;
    }
    let (clean, n_redacted) = secret_mask::redact(&base);
    if clean.is_empty() || n_redacted > 0 || clean.contains("[REDACTED") {
        return None;
    }
    Some(clean)
}

pub struct UserProfile {
    command_freq: HashMap<String, u32>,
    file_path: PathBuf,
}

impl UserProfile {
    pub fn new() -> Self {
        Self::new_in(rift_config_dir().join("user_profile.json"))
    }

    pub(crate) fn new_in(file_path: PathBuf) -> Self {
        let mut profile = Self {
            command_freq: HashMap::new(),
            file_path,
        };
        profile.load();
        profile
    }

    pub fn track(&mut self, cmd: &str) {
        let Some(base) = sanitize_tracked_cmd(cmd) else {
            return;
        };
        let count = self.command_freq.entry(base).or_insert(0);
        *count = count.saturating_add(1);
        let total: u64 = self.command_freq.values().map(|&v| u64::from(v)).sum();
        if total > 0 && total.is_multiple_of(50) {
            self.save();
        }
    }

    pub fn summary(&self) -> String {
        let mut top: Vec<_> = self.command_freq.iter().collect();
        top.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        top.truncate(10);
        if top.is_empty() {
            return String::new();
        }
        top.iter()
            .map(|(k, v)| format!("{}({})", k, v))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn save(&self) {
        if let Some(parent) = self.file_path.parent() {
            if ensure_private_dir(parent).is_err() {
                return;
            }
        }
        let mut entries: Vec<_> = self.command_freq.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let body = entries
            .into_iter()
            .filter_map(|(k, v)| {
                let (clean, red) = secret_mask::redact(k);
                if clean.is_empty() || red > 0 || clean.contains("[REDACTED") {
                    None
                } else {
                    Some(format!("  {}: {}", quote(&clean), v))
                }
            })
            .collect::<Vec<_>>()
            .join(",\n");
        let json = if body.is_empty() {
            "{}\n".to_string()
        } else {
            format!("{{\n{body}\n}}\n")
        };
        let _ = crate::config::write_atomic_mode(&self.file_path, json.as_bytes(), 0o600);
    }

    fn load(&mut self) {
        let Ok(content) = std::fs::read_to_string(&self.file_path) else {
            return;
        };
        let Some(Json::Obj(items)) = Json::parse(content.trim()) else {
            return;
        };
        for (k, v) in items {
            let Some(n) = v.as_f64() else { continue };
            if !n.is_finite() || n <= 0.0 {
                continue;
            }
            let count = if n >= f64::from(u32::MAX) { u32::MAX } else { n as u32 };
            if let Some(clean) = sanitize_tracked_cmd(&k) {
                let entry = self.command_freq.entry(clean).or_insert(0);
                *entry = entry.saturating_add(count);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_secrets_assignments_and_persists_0600_atomically() {
        let dir = std::env::temp_dir().join(format!("rift-profile-test-{}", std::process::id())).join("rift");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("user_profile.json");
        let mut p = UserProfile::new_in(path.clone());

        // Secrets, bare env assignments, credentialed URLs, and sensitive commands are excluded.
        p.track("API_KEY=sk-live-1234567890abcdefghij");
        p.track("sk-live-1234567890abcdefghij");
        p.track("https://bob:s3cr3tpass@github.com/x/y.git");
        p.track("FOO=1 /usr/bin/sudo rm -rf /tmp/x");
        p.track("export SECRET=hunter2hunter2");
        assert!(p.summary().is_empty(), "unexpected tracked entries: {}", p.summary());

        // Effective command basename behind env assignment + quoted secret is tracked safely.
        p.track("PASSWORD='pa ss' /usr/local/bin/cargo test --nocapture");
        p.track("cmd\"quote arg1");
        p.save();

        assert!(path.exists());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(Json::parse(&raw).is_some(), "saved profile must be valid JSON: {raw}");
        assert!(!raw.contains("sk-live") && !raw.contains("s3cr3tpass") && !raw.contains("pa ss"), "{raw}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "profile dir must be 0700, got {:o}", dir_mode);
            assert_eq!(file_mode, 0o600, "profile file must be 0600, got {:o}", file_mode);
        }

        let reloaded = UserProfile::new_in(path);
        assert!(reloaded.summary().contains("cargo(1)"), "{}", reloaded.summary());
        assert!(reloaded.summary().contains("cmd\"quote(1)"), "{}", reloaded.summary());

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn track_sums_counts_as_u64_without_u32_overflow() {
        let dir = std::env::temp_dir().join(format!("rift-profile-ovf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = UserProfile::new_in(dir.join("user_profile.json"));
        p.command_freq.insert("cargo".into(), u32::MAX - 1);
        p.command_freq.insert("rg".into(), 10);
        // Would panic with `attempt to add with overflow` if summed as `u32`!
        p.track("ls -la");
        p.track("cargo check");
        assert_eq!(p.command_freq.get("cargo"), Some(&u32::MAX));
        assert_eq!(p.command_freq.get("ls"), Some(&1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
