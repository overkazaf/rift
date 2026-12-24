use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

enum WriterCmd {
    Save(PathBuf, String),
    Clear(PathBuf, mpsc::SyncSender<()>),
    Flush(PathBuf, String, mpsc::SyncSender<()>),
}

static OBSERVER_SAVE_NONCE: AtomicU64 = AtomicU64::new(0);
static OBSERVER_WRITER: OnceLock<mpsc::Sender<WriterCmd>> = OnceLock::new();

fn observer_writer() -> &'static mpsc::Sender<WriterCmd> {
    OBSERVER_WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<WriterCmd>();
        let _ = std::thread::Builder::new()
            .name("observer-save".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        WriterCmd::Save(dir, data) => {
                            let _ = write_stats_atomic(&dir, &data);
                        }
                        WriterCmd::Clear(dir, ack) => {
                            let _ = std::fs::remove_dir_all(&dir);
                            let _ = ack.send(());
                        }
                        WriterCmd::Flush(dir, data, ack) => {
                            let _ = write_stats_atomic(&dir, &data);
                            let _ = ack.send(());
                        }
                    }
                }
            });
        tx
    })
}

fn write_stats_atomic(dir: &Path, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    crate::ai::profile::ensure_private_dir(dir)?;
    let path = dir.join("stats.txt");
    let nonce = OBSERVER_SAVE_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".stats.txt.tmp.{}.{nonce}", std::process::id()));
    let res = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(data.as_bytes())?;
        f.flush()?;
        drop(f);
        std::fs::rename(&tmp, &path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Local calendar date (`YYYY-MM-DD`) so `daily_commands` resets across days.
fn local_date_for_day(day: u64) -> String {
    // Civil-from-days (Howard Hinnant), using local-time day index from `usage::day_of`.
    let z = day as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02}")
}

fn local_date_today() -> String {
    let now = crate::ai::local::usage::now();
    local_date_for_day(crate::ai::local::usage::day_of(now))
}

/// Strip newlines and control chars so a key can never break `stats.txt` lines
/// or inject a fake `[section]` header.
fn sanitize_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// Transparent wrappers that don't conceal a sensitive program behind them.
/// (`sudo`/`env`/`doas` are NOT here because they themselves are sensitive!)
const TRANSPARENT_WRAPPERS: &[&str] = &["command", "time", "nohup", "exec", "builtin", "noglob"];

/// Extract the effective program basename, skipping leading `VAR=val` env
/// assignments, transparent wrappers, and directory prefixes (`/usr/bin/sudo` -> `sudo`).
pub(crate) fn extract_command_name(command: &str) -> Option<String> {
    let mut after_wrapper = false;
    for word in command.split_whitespace() {
        let is_assign = word.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty()
                && k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if is_assign {
            continue;
        }
        if after_wrapper && word.starts_with('-') {
            continue;
        }
        // Reject raw URLs or redacted secret tokens pasted directly at the prompt.
        if word.contains("://") || word.contains("[REDACTED") {
            return None;
        }
        let base = word.rsplit('/').next().unwrap_or(word);
        let clean = sanitize_key(base);
        if clean.is_empty() {
            continue;
        }
        if TRANSPARENT_WRAPPERS.contains(&clean.as_str()) {
            after_wrapper = true;
            continue;
        }
        return Some(clean);
    }
    None
}

/// AI Observer — passive terminal usage tracker with privacy-first design.
///
/// Safety guarantees:
/// - All data stored locally only (~/.config/rift/observer/)
/// - Disabled by default, requires explicit opt-in
/// - Sensitive commands (sudo/passwd/ssh-keygen/export) never recorded
/// - Only command names and frequencies stored, never arguments
/// - secret_mask::redact filters API keys/tokens/passwords from any recorded data
/// - User can view collected data and delete it at any time
/// - LLM analysis only on explicit user request, with sanitized summary
pub struct Observer {
    pub enabled: bool,

    command_freq: HashMap<String, u32>,
    command_sequences: Vec<Vec<String>>,
    current_sequence: Vec<String>,

    hourly_activity: [u32; 24],
    daily_commands: u32,
    daily_date: String,

    error_count: u32,
    common_errors: HashMap<String, u32>,

    project_dirs: HashMap<String, u32>,
    current_dir: String,

    total_output_bytes: u64,

    data_dir: PathBuf,
    last_save: Instant,
    save_interval: Duration,
    dirty: bool,
}

impl Observer {
    pub fn new() -> Self {
        let data_dir = crate::ai::profile::rift_config_dir().join("observer");
        Self::new_in(data_dir)
    }

    fn new_in(data_dir: PathBuf) -> Self {
        let mut obs = Self {
            enabled: false,
            command_freq: HashMap::new(),
            command_sequences: Vec::new(),
            current_sequence: Vec::new(),
            hourly_activity: [0; 24],
            daily_commands: 0,
            daily_date: local_date_today(),
            error_count: 0,
            common_errors: HashMap::new(),
            project_dirs: HashMap::new(),
            current_dir: String::new(),
            total_output_bytes: 0,
            data_dir,
            last_save: Instant::now(),
            save_interval: Duration::from_secs(300),
            dirty: false,
        };
        obs.load();
        obs
    }

    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        if !self.enabled && self.dirty {
            self.save();
        }
        log::info!("AI Observer: {}", if self.enabled { "ON" } else { "OFF" });
    }

    fn ensure_today(&mut self, today: &str) {
        if self.daily_date != today {
            self.daily_commands = 0;
            self.daily_date = today.to_string();
        }
    }

    fn daily_commands_for(&self, today: &str) -> u32 {
        if self.daily_date == today {
            self.daily_commands
        } else {
            0
        }
    }

    /// Record a user command. Filters sensitive data automatically.
    pub fn on_command(&mut self, raw_command: &str) {
        if !self.enabled { return; }

        let command = sanitize_command(raw_command);
        let Some(cmd_name) = extract_command_name(&command) else {
            return;
        };
        if Self::is_sensitive_command(&cmd_name) {
            return;
        }

        let today = local_date_today();
        self.ensure_today(&today);

        *self.command_freq.entry(cmd_name.clone()).or_insert(0) += 1;
        self.daily_commands += 1;

        let hour = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() / 3600 % 24) as usize;
        self.hourly_activity[hour] += 1;

        self.current_sequence.push(cmd_name);
        if self.current_sequence.len() > 10 {
            self.current_sequence.remove(0);
        }
        self.dirty = true;

        if self.last_save.elapsed() >= self.save_interval {
            self.save();
        }
    }

    /// Track output volume and error patterns. Never stores raw output.
    pub fn on_output(&mut self, line: &str) {
        if !self.enabled { return; }
        self.total_output_bytes += line.len() as u64;
        self.dirty = true;

        if line.contains("error") || line.contains("Error") {
            let error_type = Self::classify_error(line);
            *self.common_errors.entry(error_type).or_insert(0) += 1;
            self.error_count += 1;
        }
    }

    pub fn on_dir_change(&mut self, dir: &str) {
        if !self.enabled { return; }
        let clean = sanitize_key(&sanitize_command(dir));
        if clean.is_empty() {
            return;
        }
        self.current_dir = clean.clone();
        *self.project_dirs.entry(clean).or_insert(0) += 1;
        self.dirty = true;
    }

    /// Generate a human-readable summary of observed patterns.
    pub fn generate_summary(&self) -> String {
        let mut s = String::from("=== Rift AI Observer Summary ===\n\n");

        s.push_str("## Top Commands\n");
        let mut cmds: Vec<_> = self.command_freq.iter().collect();
        cmds.sort_by(|a, b| b.1.cmp(a.1));
        for (cmd, count) in cmds.iter().take(15) {
            s.push_str(&format!("  {}: {} times\n", cmd, count));
        }

        s.push_str("\n## Activity Pattern\n");
        let peak = self.hourly_activity.iter().enumerate()
            .max_by_key(|(_, &c)| c).map(|(h, _)| h).unwrap_or(0);
        s.push_str(&format!("  Peak hour: {}:00 (UTC)\n", peak));
        let daily = self.daily_commands_for(&local_date_today());
        s.push_str(&format!("  Commands today: {}\n", daily));

        if !self.common_errors.is_empty() {
            s.push_str("\n## Common Errors\n");
            let mut errs: Vec<_> = self.common_errors.iter().collect();
            errs.sort_by(|a, b| b.1.cmp(a.1));
            for (err, count) in errs.iter().take(5) {
                s.push_str(&format!("  {}: {} times\n", err, count));
            }
        }

        if !self.project_dirs.is_empty() {
            s.push_str("\n## Frequent Directories\n");
            let mut dirs: Vec<_> = self.project_dirs.iter().collect();
            dirs.sort_by(|a, b| b.1.cmp(a.1));
            for (dir, count) in dirs.iter().take(5) {
                s.push_str(&format!("  {}: {} visits\n", dir, count));
            }
        }

        s.push_str(&format!("\nOutput processed: {:.1}MB\n",
            self.total_output_bytes as f64 / 1_048_576.0));
        s
    }

    /// Build an LLM prompt from the sanitized summary.
    pub fn request_llm_analysis(&self) -> String {
        let summary = self.generate_summary();
        format!(
            "Based on this terminal usage summary, provide personalized suggestions:\n\
             1. Workflow optimizations (alias suggestions, tool recommendations)\n\
             2. Common error prevention tips\n\
             3. Productivity patterns (good habits to reinforce)\n\
             Keep suggestions specific and actionable.\n\n{summary}"
        )
    }

    /// Delete all collected data, serialized behind any in-flight background save
    /// so `OBSERVER_WRITER` cannot recreate deleted files after `clear_all_data` returns.
    pub fn clear_all_data(&mut self) {
        self.command_freq.clear();
        self.command_sequences.clear();
        self.current_sequence.clear();
        self.hourly_activity = [0; 24];
        self.daily_commands = 0;
        self.daily_date = local_date_today();
        self.error_count = 0;
        self.common_errors.clear();
        self.project_dirs.clear();
        self.total_output_bytes = 0;
        self.dirty = false;

        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if observer_writer().send(WriterCmd::Clear(self.data_dir.clone(), ack_tx)).is_err()
            || ack_rx.recv_timeout(Duration::from_secs(2)).is_err()
        {
            let _ = std::fs::remove_dir_all(&self.data_dir);
        }
        log::info!("AI Observer: all data cleared");
    }

    /// Synchronously flush any unsaved observer stats to disk (e.g. on clean exit).
    pub fn flush_on_exit(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.last_save = Instant::now();
        let data = self.serialize_stats();
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if observer_writer().send(WriterCmd::Flush(self.data_dir.clone(), data.clone(), ack_tx)).is_ok()
            && ack_rx.recv_timeout(Duration::from_secs(2)).is_ok()
        {
            return;
        }
        let _ = write_stats_atomic(&self.data_dir, &data);
    }
    // Note: `Drop` (below) calls `flush_on_exit()` in non-test builds.

    /// Transparency: list exactly what data is stored.
    pub fn data_inventory(&self) -> Vec<String> {
        let daily = self.daily_commands_for(&local_date_today());
        vec![
            format!("Commands tracked: {} unique", self.command_freq.len()),
            format!("Commands today: {}", daily),
            format!("Error types: {}", self.common_errors.len()),
            format!("Directories: {}", self.project_dirs.len()),
            format!("Output processed: {:.1}MB", self.total_output_bytes as f64 / 1_048_576.0),
            format!("Data location: {}", self.data_dir.display()),
            "Note: No raw command content or arguments stored".into(),
            "Note: Sensitive commands (sudo/passwd/ssh-keygen) excluded".into(),
            "Note: All data is local only, never sent externally".into(),
        ]
    }

    // ── Private ──

    pub(crate) fn is_sensitive_command(cmd: &str) -> bool {
        matches!(cmd,
            "sudo" | "passwd" | "ssh-keygen" | "gpg" | "openssl" |
            "mysql" | "psql" | "mongo" | "redis-cli" |
            "aws" | "gcloud" | "az" |
            "export" | "env" | "printenv" |
            "login" | "su" | "doas"
        )
    }

    fn classify_error(line: &str) -> String {
        if line.contains("not found") { "command_not_found".into() }
        else if line.contains("ermission denied") { "permission".into() }
        else if line.contains("No such file") { "file_not_found".into() }
        else if line.contains("syntax error") { "syntax".into() }
        else if line.contains("onnection refused") { "network".into() }
        else if line.contains("ut of memory") { "memory".into() }
        else if line.contains("egmentation fault") { "segfault".into() }
        else { "other".into() }
    }

    fn serialize_stats(&self) -> String {
        let mut data = String::new();
        data.push_str(&format!("daily_date={}\n", sanitize_key(&self.daily_date)));
        data.push_str(&format!("daily_commands={}\n", self.daily_commands));
        data.push_str(&format!("error_count={}\n", self.error_count));
        data.push_str(&format!("output_bytes={}\n", self.total_output_bytes));

        data.push_str("\n[commands]\n");
        for (cmd, count) in &self.command_freq {
            let k = sanitize_key(cmd);
            if !k.is_empty() {
                data.push_str(&format!("{}={}\n", k, count));
            }
        }

        data.push_str("\n[errors]\n");
        for (err, count) in &self.common_errors {
            let k = sanitize_key(err);
            if !k.is_empty() {
                data.push_str(&format!("{}={}\n", k, count));
            }
        }

        data.push_str("\n[dirs]\n");
        for (dir, count) in &self.project_dirs {
            let k = sanitize_key(dir);
            if !k.is_empty() {
                data.push_str(&format!("{}={}\n", k, count));
            }
        }

        data.push_str("\n[hours]\n");
        for (h, &count) in self.hourly_activity.iter().enumerate() {
            if count > 0 {
                data.push_str(&format!("{}={}\n", h, count));
            }
        }
        data
    }

    fn save(&mut self) {
        self.dirty = false;
        self.last_save = Instant::now();
        let data = self.serialize_stats();
        let _ = observer_writer().send(WriterCmd::Save(self.data_dir.clone(), data));
    }

    #[cfg(test)]
    fn save_sync(&mut self) -> std::io::Result<()> {
        self.dirty = false;
        self.last_save = Instant::now();
        let data = self.serialize_stats();
        write_stats_atomic(&self.data_dir, &data)
    }

    fn load(&mut self) {
        self.load_for_date(&local_date_today());
    }

    fn load_for_date(&mut self, today: &str) {
        let path = self.data_dir.join("stats.txt");
        let Ok(content) = std::fs::read_to_string(&path) else { return };

        let mut section = "";
        let mut loaded_date: Option<String> = None;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() { continue; }
            if line.starts_with('[') && line.ends_with(']') {
                section = &line[1..line.len() - 1];
                continue;
            }
            // Split from the RIGHT so directory paths or command names containing `=` survive intact.
            let Some((key, val)) = line.rsplit_once('=') else { continue };
            let key = key.trim();
            let val = val.trim();
            if key.is_empty() {
                continue;
            }

            match section {
                "" => match key {
                    "daily_date" => loaded_date = Some(val.to_string()),
                    "daily_commands" => self.daily_commands = val.parse().unwrap_or(0),
                    "error_count" => self.error_count = val.parse().unwrap_or(0),
                    "output_bytes" => self.total_output_bytes = val.parse().unwrap_or(0),
                    _ => {}
                },
                "commands" => {
                    if let Ok(c) = val.parse::<u32>() {
                        self.command_freq.insert(key.to_string(), c);
                    }
                }
                "errors" => {
                    if let Ok(c) = val.parse::<u32>() {
                        self.common_errors.insert(key.to_string(), c);
                    }
                }
                "dirs" => {
                    if let Ok(c) = val.parse::<u32>() {
                        self.project_dirs.insert(key.to_string(), c);
                    }
                }
                "hours" => {
                    if let Ok(h) = key.parse::<usize>() {
                        if h < 24 {
                            self.hourly_activity[h] = val.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
        }
        if loaded_date.as_deref() != Some(today) {
            self.daily_commands = 0;
        }
        self.daily_date = today.to_string();
    }
}

#[cfg(not(test))]
impl Drop for Observer {
    fn drop(&mut self) {
        self.flush_on_exit();
    }
}

/// Redact secrets from a command line before it is analysed or stored.
/// Char-boundary safe for any input (CJK paths, emoji, ...).
fn sanitize_command(raw: &str) -> String {
    crate::tools::secret_mask::redact(raw).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_handles_cjk_without_panicking() {
        let raw = "echo 你好世界 --token=sk-abcdefghijklmnopqrstuvwxyz0123 目录/文件 密码=hunter2hunter2";
        let out = sanitize_command(raw);
        assert!(!out.contains("sk-abcdefghijklmnopqrstuvwxyz0123"), "{out}");
        assert!(out.contains("你好世界") && out.contains("目录/文件"), "{out}");
        // Secret preceded by multi-byte text (the old byte/char index mix panicked here).
        let out = sanitize_command("部署 password=supersecretvalue 完成");
        assert!(!out.contains("supersecretvalue"), "{out}");
        assert_eq!(sanitize_command("ls 目录"), "ls 目录");
    }

    #[test]
    fn strips_env_prefix_wrappers_and_path_before_sensitive_check() {
        let dir = std::env::temp_dir().join(format!("rift-obs-sens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut obs = Observer::new_in(dir.clone());
        obs.enabled = true;

        // All of these must be filtered out as sensitive or bare assignments.
        obs.on_command("FOO=1 sudo rm -rf /tmp/x");
        obs.on_command("/usr/bin/sudo ls");
        obs.on_command("BAR=2 /usr/bin/passwd");
        obs.on_command("time /usr/bin/sudo ls");
        obs.on_command("ONLY_VAR=123");
        assert!(obs.command_freq.is_empty(), "{:?}", obs.command_freq);
        assert_eq!(obs.daily_commands, 0);

        // Non-sensitive command behind env assignment + full path records basename.
        obs.on_command("RUST_LOG=debug /usr/local/bin/cargo test");
        assert_eq!(obs.command_freq.get("cargo"), Some(&1));
        assert_eq!(obs.daily_commands, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_roundtrip_preserves_equals_and_blocks_newline_injection() {
        let dir = std::env::temp_dir().join(format!("rift-obs-eq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut obs = Observer::new_in(dir.clone());
        obs.enabled = true;
        obs.on_dir_change("/work/a=b/c=d");
        obs.on_dir_change("/work/bad\n[commands]\nevil=99");
        obs.command_freq.insert("my=cmd".into(), 3);
        obs.daily_commands = 7;
        obs.save_sync().unwrap();

        let reloaded = Observer::new_in(dir.clone());
        assert_eq!(reloaded.project_dirs.get("/work/a=b/c=d"), Some(&1));
        assert_eq!(reloaded.command_freq.get("my=cmd"), Some(&3));
        assert!(!reloaded.command_freq.contains_key("evil"), "newline must not inject a section");
        assert_eq!(reloaded.daily_commands, 7);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daily_commands_resets_across_calendar_days() {
        let dir = std::env::temp_dir().join(format!("rift-obs-day-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut obs = Observer::new_in(dir.clone());
        obs.enabled = true;
        obs.daily_date = "2025-01-01".into();
        obs.daily_commands = 42;
        obs.save_sync().unwrap();

        // Reloading on the same day keeps 42.
        let mut same_day = Observer::new_in(dir.clone());
        same_day.daily_commands = 0;
        same_day.load_for_date("2025-01-01");
        assert_eq!(same_day.daily_commands, 42);

        // Reloading on the next day resets to 0.
        let mut next_day = Observer::new_in(dir.clone());
        next_day.load_for_date("2025-01-02");
        assert_eq!(next_day.daily_commands, 0);
        assert_eq!(next_day.daily_date, "2025-01-02");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_all_data_serializes_behind_background_saves_and_flush_on_exit_works() {
        let dir = std::env::temp_dir().join(format!("rift-obs-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut obs = Observer::new_in(dir.clone());
        obs.enabled = true;

        // Queue several async saves and immediately clear_all_data(): the clear must win.
        for _ in 0..5 {
            obs.on_command("cargo build");
            obs.save();
        }
        obs.clear_all_data();
        assert!(!dir.exists(), "clear_all_data must remove dir after all prior queued saves finish");

        // flush_on_exit when clean must NOT recreate deleted data_dir.
        obs.flush_on_exit();
        assert!(!dir.exists());

        // Recording new activity marks dirty and flush_on_exit persists it synchronously.
        obs.on_command("rg pattern");
        obs.flush_on_exit();
        let reloaded = Observer::new_in(dir.clone());
        assert_eq!(reloaded.command_freq.get("rg"), Some(&1));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
