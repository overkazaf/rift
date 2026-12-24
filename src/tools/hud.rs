use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};
use crate::ui::kit::{Ctx, Rect, Tokens, Tone};

const HUD_CMD_TIMEOUT: Duration = Duration::from_secs(3);

#[allow(dead_code)]
#[derive(Clone)]
pub struct HudData {
    pub user: String,
    pub host: String,
    pub shell: String,
    pub uptime: String,
    pub time: String,
    pub mem_pct: f32,
    pub mem_label: String,
    pub cpu_pct: f32,
    pub cpu_label: String,
    pub os: String,
    pub arch: String,
    pub rust_version: String,
    pub term: String,
    pub git_branch: String,
    pub cwd_short: String,
    pub pid: String,
    pub disk_label: String,
    pub disk_pct: f32,
    pub load_avg: String,
}

impl Default for HudData {
    fn default() -> Self {
        Self {
            user: String::new(),
            host: String::new(),
            shell: String::new(),
            uptime: String::new(),
            time: String::new(),
            mem_pct: 0.0,
            mem_label: String::new(),
            cpu_pct: 0.0,
            cpu_label: "N/A".into(),
            os: String::new(),
            arch: String::new(),
            rust_version: format!("rift v{}", crate::config::VERSION),
            term: String::new(),
            git_branch: "-".into(),
            cwd_short: String::new(),
            pid: String::new(),
            disk_label: String::new(),
            disk_pct: 0.0,
            load_avg: "N/A".into(),
        }
    }
}

struct HudSample {
    mem_used_mb: u64,
    mem_total_mb: u64,
    cpu_usage: f32,
    cached: HudData,
    static_inited: bool,
    sample_count: u64,
    cpu_hist: VecDeque<f32>,
    mem_hist: VecDeque<f32>,
}

pub struct Hud {
    last_update: Option<Instant>,
    update_interval: Duration,
    mem_used_mb: u64,
    mem_total_mb: u64,
    cpu_usage: f32,
    cached: HudData,
    static_inited: bool,
    sample_count: u64,
    cpu_hist: VecDeque<f32>,
    mem_hist: VecDeque<f32>,
    cwd: Option<PathBuf>,
    /// In-flight background refresh (system stats shell out to ps/df/git/...,
    /// which must never run on the UI thread).
    worker: BgTask<HudSample>,
}

/// Samples kept for the sparklines (one per `update_interval`, ~80s).
const HIST_LEN: usize = 40;

impl Default for Hud {
    fn default() -> Self {
        Self::new()
    }
}

impl Hud {
    pub fn new() -> Self {
        Self {
            last_update: None,
            update_interval: Duration::from_secs(2),
            mem_used_mb: 0,
            mem_total_mb: 0,
            cpu_usage: -1.0,
            cached: HudData::default(),
            static_inited: false,
            sample_count: 0,
            cpu_hist: VecDeque::with_capacity(HIST_LEN),
            mem_hist: VecDeque::with_capacity(HIST_LEN),
            cwd: None,
            worker: BgTask::new(),
        }
    }

    /// A HUD showing fixed data and history instead of live system stats
    /// (headless screenshots). Never refreshes from the OS.
    pub fn with_data(data: HudData, cpu_hist: &[f32], mem_hist: &[f32]) -> Self {
        Self {
            last_update: Some(Instant::now()),
            update_interval: Duration::from_secs(u64::MAX / 4),
            mem_used_mb: 0,
            mem_total_mb: 0,
            cpu_usage: data.cpu_pct,
            cached: data,
            static_inited: true,
            sample_count: 1,
            cpu_hist: cpu_hist.iter().copied().collect(),
            mem_hist: mem_hist.iter().copied().collect(),
            cwd: None,
            worker: BgTask::new(),
        }
    }

    /// Set the working directory (typically the active pane's CWD) used for
    /// git branch and CWD display on the next sample.
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        self.cwd = cwd;
    }

    pub fn is_loading(&self) -> bool {
        self.worker.is_loading()
    }

    /// Cancel any in-flight background HUD sampling.
    pub fn cancel(&mut self) {
        self.worker.cancel();
    }

    pub fn needs_update(&self) -> bool {
        self.last_update
            .is_none_or(|t| t.elapsed() >= self.update_interval)
    }

    /// Start a background refresh (no-op while one is running). Results are
    /// picked up by [`Hud::poll`] / [`Hud::poll_async`]; the UI thread never
    /// blocks on process forks.
    pub fn update(&mut self) {
        if self.worker.is_loading() {
            return;
        }
        self.last_update = Some(Instant::now());
        let mut snap = HudSample {
            mem_used_mb: self.mem_used_mb,
            mem_total_mb: self.mem_total_mb,
            cpu_usage: self.cpu_usage,
            cached: self.cached.clone(),
            static_inited: self.static_inited,
            sample_count: self.sample_count,
            cpu_hist: self.cpu_hist.clone(),
            mem_hist: self.mem_hist.clone(),
        };
        let cwd = self.cwd.clone();
        self.worker.spawn("hud-sampler", true, move |cancel| {
            sample_sync(&mut snap, cwd.as_deref(), Some(cancel));
            snap
        });
    }

    /// Adopt a finished background sample. Returns true when the data changed.
    pub fn poll(&mut self) -> bool {
        let Some(done) = self.worker.poll() else {
            return false;
        };
        self.mem_used_mb = done.mem_used_mb;
        self.mem_total_mb = done.mem_total_mb;
        self.cpu_usage = done.cpu_usage;
        self.cached = done.cached;
        self.static_inited = done.static_inited;
        self.sample_count = done.sample_count;
        self.cpu_hist = done.cpu_hist;
        self.mem_hist = done.mem_hist;
        true
    }

    /// Alias for [`Hud::poll`] matching the uniform async-tool interface.
    pub fn poll_async(&mut self) -> bool {
        self.poll()
    }

    /// Synchronous collection; runs on the sampler thread or in tests.
    pub(crate) fn update_sync(&mut self) {
        self.last_update = Some(Instant::now());
        let mut snap = HudSample {
            mem_used_mb: self.mem_used_mb,
            mem_total_mb: self.mem_total_mb,
            cpu_usage: self.cpu_usage,
            cached: self.cached.clone(),
            static_inited: self.static_inited,
            sample_count: self.sample_count,
            cpu_hist: self.cpu_hist.clone(),
            mem_hist: self.mem_hist.clone(),
        };
        sample_sync(&mut snap, self.cwd.as_deref(), None);
        self.mem_used_mb = snap.mem_used_mb;
        self.mem_total_mb = snap.mem_total_mb;
        self.cpu_usage = snap.cpu_usage;
        self.cached = snap.cached;
        self.static_inited = snap.static_inited;
        self.sample_count = snap.sample_count;
        self.cpu_hist = snap.cpu_hist;
        self.mem_hist = snap.mem_hist;
    }

    /// (cpu, mem) history, oldest first, percent 0..=100.
    pub fn history(&self) -> (Vec<f32>, Vec<f32>) {
        (self.cpu_hist.iter().copied().collect(), self.mem_hist.iter().copied().collect())
    }

    /// Returns cached data — no process forks, safe to call every frame.
    pub fn data(&self) -> &HudData {
        &self.cached
    }
}

fn sample_sync(snap: &mut HudSample, cwd: Option<&Path>, cancel: Option<&AtomicBool>) {
    update_memory(snap, cancel);
    update_cpu(snap, cancel);

    if !snap.static_inited {
        snap.cached.user = std::env::var("USER").unwrap_or_else(|_| "?".into());
        let shell_full = std::env::var("SHELL").unwrap_or_else(|_| "?".into());
        snap.cached.shell = shell_full.rsplit('/').next().unwrap_or(&shell_full).to_string();
        snap.cached.host = hostname(cancel);
        snap.cached.os = std::env::consts::OS.to_string();
        snap.cached.arch = std::env::consts::ARCH.to_string();
        snap.cached.term = std::env::var("TERM").unwrap_or_else(|_| "?".into());
        snap.cached.pid = format!("{}", std::process::id());
        snap.static_inited = true;
    }

    snap.cached.time = chrono_hms();

    snap.cached.mem_pct = if snap.mem_total_mb > 0 {
        snap.mem_used_mb as f32 / snap.mem_total_mb as f32 * 100.0
    } else {
        0.0
    };
    snap.cached.mem_label = format!(
        "{:.1}/{:.0}G {:.0}%",
        snap.mem_used_mb as f64 / 1024.0,
        snap.mem_total_mb as f64 / 1024.0,
        snap.cached.mem_pct
    );

    snap.cached.cpu_pct = snap.cpu_usage.max(0.0);
    snap.cached.cpu_label = if snap.cpu_usage >= 0.0 {
        format!("{:.0}%", snap.cpu_usage)
    } else {
        "N/A".into()
    };

    for (hist, v) in [
        (&mut snap.cpu_hist, snap.cached.cpu_pct),
        (&mut snap.mem_hist, snap.cached.mem_pct),
    ] {
        if hist.len() == HIST_LEN {
            hist.pop_front();
        }
        hist.push_back(v);
    }

    snap.cached.uptime = get_uptime_str_cancel(cancel);
    snap.cached.git_branch = get_git_branch(cwd, cancel);

    let cwd_str = cwd
        .map(|p| p.display().to_string())
        .or_else(|| std::env::current_dir().ok().map(|p| p.display().to_string()))
        .unwrap_or_else(|| "?".into());
    snap.cached.cwd_short = shorten_cwd(&cwd_str);

    // Throttle slow disk probes to every ~30s (every 15 samples) after first fetch.
    if snap.sample_count.is_multiple_of(15) || snap.cached.disk_label.is_empty() {
        let (disk_label, disk_pct) = get_disk_usage(cancel);
        snap.cached.disk_label = disk_label;
        snap.cached.disk_pct = disk_pct;
    }
    snap.cached.load_avg = get_load_avg(cancel);
    snap.sample_count = snap.sample_count.saturating_add(1);
}

fn shorten_cwd(cwd: &str) -> String {
    if cwd.chars().count() <= 25 {
        return cwd.to_string();
    }
    let parts: Vec<&str> = cwd.rsplitn(3, '/').collect();
    if parts.len() >= 2 {
        format!(".../{}", parts[..2].iter().rev().copied().collect::<Vec<_>>().join("/"))
    } else {
        let chars: Vec<char> = cwd.chars().collect();
        chars[chars.len().saturating_sub(25)..].iter().collect()
    }
}

fn run_hud_cmd(program: &str, args: &[&str], cwd: Option<&Path>, cancel: Option<&AtomicBool>) -> Option<String> {
    let mut spec = CmdSpec::new(program)
        .args(args.iter().copied())
        .timeout(HUD_CMD_TIMEOUT);
    if let Some(dir) = cwd {
        spec = spec.cwd(dir);
    }
    if program == "git" {
        spec = spec
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0");
    }
    let out = run_spec_cancel(&spec, cancel).ok()?;
    if out.success {
        Some(out.stdout_str())
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn cached_mem_total_mb(cancel: Option<&AtomicBool>) -> u64 {
    static MEM_TOTAL_MB: OnceLock<u64> = OnceLock::new();
    if let Some(&mb) = MEM_TOTAL_MB.get() {
        return mb;
    }
    // Query static hw.memsize directly via libc::sysctlbyname (zero subprocesses),
    // falling back to `sysctl -n hw.memsize` once if needed.
    let mut bytes: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let name = b"hw.memsize\0";
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            (&mut bytes as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let mb = if rc == 0 && bytes > 0 {
        bytes / (1024 * 1024)
    } else if let Some(s) = run_hud_cmd("sysctl", &["-n", "hw.memsize"], None, cancel) {
        s.trim().parse::<u64>().unwrap_or(0) / (1024 * 1024)
    } else {
        0
    };
    if mb > 0 {
        let _ = MEM_TOTAL_MB.set(mb);
    }
    mb
}

#[cfg(target_os = "macos")]
fn update_memory(snap: &mut HudSample, cancel: Option<&AtomicBool>) {
    let total_mb = cached_mem_total_mb(cancel);
    if total_mb > 0 {
        snap.mem_total_mb = total_mb;
    }
    if let Some(s) = run_hud_cmd("vm_stat", &[], None, cancel) {
        let page_size: u64 = s
            .lines()
            .next()
            .and_then(|l| l.split("page size of ").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(16384);
        let mut active: u64 = 0;
        let mut wired: u64 = 0;
        let mut compressed: u64 = 0;
        for line in s.lines() {
            if let Some(val) = extract_vm_stat_pages(line, "Pages active") { active = val; }
            if let Some(val) = extract_vm_stat_pages(line, "Pages wired") { wired = val; }
            if let Some(val) = extract_vm_stat_pages(line, "Pages occupied by compressor") { compressed = val; }
        }
        snap.mem_used_mb = ((active + wired + compressed) * page_size / (1024 * 1024)).min(snap.mem_total_mb);
    }
}

#[cfg(target_os = "linux")]
fn update_memory(snap: &mut HudSample, _cancel: Option<&AtomicBool>) {
    if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
        let mut total: u64 = 0;
        let mut available: u64 = 0;
        for line in contents.lines() {
            if let Some(val) = extract_meminfo_kb(line, "MemTotal") { total = val; }
            if let Some(val) = extract_meminfo_kb(line, "MemAvailable") { available = val; }
        }
        snap.mem_total_mb = total / 1024;
        snap.mem_used_mb = total.saturating_sub(available) / 1024;
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn update_memory(snap: &mut HudSample, _cancel: Option<&AtomicBool>) {
    snap.mem_total_mb = 0;
    snap.mem_used_mb = 0;
}

fn update_cpu(snap: &mut HudSample, cancel: Option<&AtomicBool>) {
    #[cfg(target_os = "macos")]
    {
        if let Some(s) = run_hud_cmd("ps", &["-A", "-o", "%cpu"], None, cancel) {
            let total: f32 = s
                .lines()
                .skip(1)
                .filter_map(|l| l.trim().parse::<f32>().ok())
                .sum();
            let cores = std::thread::available_parallelism()
                .map(|n| n.get() as f32)
                .unwrap_or(4.0);
            snap.cpu_usage = (total / cores).min(100.0);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = cancel;
        if let Ok(s) = std::fs::read_to_string("/proc/loadavg") {
            if let Some(load) = s.split_whitespace().next() {
                if let Ok(l) = load.parse::<f32>() {
                    let cores = std::thread::available_parallelism()
                        .map(|n| n.get() as f32)
                        .unwrap_or(4.0);
                    snap.cpu_usage = (l / cores * 100.0).min(100.0);
                }
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
        snap.cpu_usage = -1.0;
    }
}

pub fn get_uptime_str() -> String {
    get_uptime_str_cancel(None)
}

#[cfg(target_os = "macos")]
fn cached_boottime_secs(cancel: Option<&AtomicBool>) -> Option<u64> {
    static BOOT_SECS: OnceLock<u64> = OnceLock::new();
    if let Some(&b) = BOOT_SECS.get() {
        return Some(b);
    }
    let mut tv: libc::timeval = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::timeval>();
    let name = b"kern.boottime\0";
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr() as *const libc::c_char,
            (&mut tv as *mut libc::timeval).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let boot = if rc == 0 && tv.tv_sec > 0 {
        Some(tv.tv_sec as u64)
    } else if let Some(s) = run_hud_cmd("sysctl", &["-n", "kern.boottime"], None, cancel) {
        s.find("sec = ")
            .and_then(|sec_start| {
                let rest = &s[sec_start + 6..];
                rest.find(',').and_then(|end| rest[..end].trim().parse::<u64>().ok())
            })
    } else {
        None
    };
    if let Some(b) = boot {
        let _ = BOOT_SECS.set(b);
    }
    boot
}

pub(crate) fn get_uptime_str_cancel(cancel: Option<&AtomicBool>) -> String {
    #[cfg(target_os = "macos")]
    {
        if let Some(boot) = cached_boottime_secs(cancel) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let up = now.saturating_sub(boot);
            let days = up / 86400;
            let hours = (up % 86400) / 3600;
            if days > 0 {
                return format!("{days}d {hours}h");
            } else {
                let mins = (up % 3600) / 60;
                return format!("{hours}h {mins}m");
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = cancel;
        if let Ok(s) = std::fs::read_to_string("/proc/uptime") {
            if let Some(secs_str) = s.split_whitespace().next() {
                if let Ok(secs) = secs_str.parse::<f64>() {
                    let up = secs as u64;
                    let days = up / 86400;
                    let hours = (up % 86400) / 3600;
                    if days > 0 {
                        return format!("{days}d {hours}h");
                    } else {
                        let mins = (up % 3600) / 60;
                        return format!("{hours}h {mins}m");
                    }
                }
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
    }
    "N/A".into()
}

fn hostname(cancel: Option<&AtomicBool>) -> String {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if let Some(s) = run_hud_cmd("hostname", &["-s"], None, cancel) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
    }
    std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into())
}

fn get_git_branch(cwd: Option<&Path>, cancel: Option<&AtomicBool>) -> String {
    run_hud_cmd("git", &["--no-optional-locks", "branch", "--show-current"], cwd, cancel)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".into())
}

fn get_disk_usage(cancel: Option<&AtomicBool>) -> (String, f32) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if let Some(s) = run_hud_cmd("df", &["-h", "/"], None, cancel) {
            if let Some(line) = s.lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 5 {
                    let pct: f32 = cols[4].trim_end_matches('%').parse().unwrap_or(0.0);
                    return (format!("{}/{}", cols[2], cols[1]), pct);
                }
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
    }
    ("?".into(), 0.0)
}

fn get_load_avg(cancel: Option<&AtomicBool>) -> String {
    #[cfg(target_os = "macos")]
    {
        let _ = cancel;
        let mut loads = [0.0f64; 3];
        let n = unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
        if n > 0 {
            let parts: Vec<String> = loads[..n as usize]
                .iter()
                .map(|v| format!("{v:.2}"))
                .collect();
            return parts.join(" ");
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = cancel;
        if let Ok(s) = std::fs::read_to_string("/proc/loadavg") {
            let parts: Vec<&str> = s.split_whitespace().take(3).collect();
            if !parts.is_empty() {
                return parts.join(" ");
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = cancel;
    }
    "N/A".into()
}

fn chrono_hms() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    format_local_hms(secs)
}

fn format_local_hms(epoch_secs: u64) -> String {
    #[cfg(unix)]
    {
        let t = epoch_secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ptr = unsafe { libc::localtime_r(&t, &mut tm) };
        if !ptr.is_null() {
            return format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
        }
    }
    let h = (epoch_secs / 3600) % 24;
    let m = (epoch_secs / 60) % 60;
    let s = epoch_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

#[cfg(target_os = "macos")]
fn extract_vm_stat_pages(line: &str, prefix: &str) -> Option<u64> {
    if !line.starts_with(prefix) { return None; }
    let colon = line.find(':')?;
    line[colon + 1..].trim().trim_end_matches('.').parse().ok()
}

#[cfg(target_os = "linux")]
fn extract_meminfo_kb(line: &str, prefix: &str) -> Option<u64> {
    if !line.starts_with(prefix) { return None; }
    let colon = line.find(':')?;
    let rest = line[colon + 1..].trim();
    let num_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..num_end].parse().ok()
}

/// Tone for a utilisation percentage.
fn load_tone(pct: f32) -> Tone {
    if pct >= 85.0 { Tone::Danger } else if pct >= 60.0 { Tone::Warning } else { Tone::Accent }
}

/// Draw the HUD into the band `[y0, y0 + height)` of the buffer behind `cx`.
/// Everything comes from the UI kit tokens: thin accent lines, monospace
/// labels and sparklines for CPU / MEM history.
pub fn draw(cx: &mut Ctx, hud: &Hud, y0: usize, height: usize) {
    let tk: Tokens = *cx.tk;
    let (w, ch, cw) = (cx.w, tk.ch, tk.cw);
    let data = hud.data();
    let (cpu_hist, mem_hist) = hud.history();

    // Translucent panel + thin accent line with a faint glow below it.
    cx.fill(Rect::new(0, y0, w, height), tk.bg);
    cx.hline(0, y0, w, tk.accent);
    cx.fill_a(Rect::new(0, y0 + 1, w, 1), tk.accent, 70);

    let pad = tk.sp.md;
    let row1 = y0 + 5;
    let row2 = row1 + ch + 4;
    let row3 = row2 + ch + 4;
    let right = w.saturating_sub(pad);

    // A separator: thin vertical rule, returns the x after it.
    let sep = |cx: &mut Ctx, x: usize, y: usize| -> usize {
        cx.vline(x + cw, y + 2, ch.saturating_sub(4), tk.border_strong);
        x + 2 * cw
    };

    // ── Row 1: brand, identity, clock ──
    let mut x = pad;
    cx.text(x, row1, "\u{25C6} RIFT", tk.accent);
    x += 7 * cw;
    x = sep(cx, x, row1);
    let ident = format!("{}@{}", data.user, data.host);
    cx.text(x, row1, &ident, tk.text);
    x += (ident.chars().count()) * cw;
    x = sep(cx, x, row1);
    cx.text(x, row1, &data.shell, tk.text_muted);
    x += (data.shell.chars().count()) * cw;
    x = sep(cx, x, row1);
    cx.text(x, row1, &format!("UP {}", data.uptime), tk.text_faint);
    cx.text_right(right, row1, &data.time, tk.accent);

    // ── Row 2: CPU / MEM sparklines ──
    let spark_w = (14 * cw).min(w / 4);
    let spark_h = ch.saturating_sub(2);
    let mut x = pad;
    for (label, hist, pct, value) in [
        ("CPU", &cpu_hist, data.cpu_pct, data.cpu_label.as_str()),
        ("MEM", &mem_hist, data.mem_pct, data.mem_label.as_str()),
    ] {
        cx.text(x, row2, label, tk.text_muted);
        x += 4 * cw;
        let tone = load_tone(pct);
        cx.sparkline(Rect::new(x, row2 + 1, spark_w, spark_h), hist, 100.0, tk.tone(tone));
        x += spark_w + cw;
        cx.text(x, row2, value, tk.tone(tone));
        x += (value.chars().count()) * cw;
        x = sep(cx, x, row2);
    }

    // ── Row 3: environment ──
    let mut x = pad;
    let os = format!("{}/{}", data.os, data.arch);
    cx.text(x, row3, &os, tk.text_faint);
    x += (os.chars().count()) * cw;
    x = sep(cx, x, row3);
    let git = format!("\u{2387} {}", data.git_branch);
    cx.text(x, row3, &git, if data.git_branch == "-" { tk.text_faint } else { tk.success });
    x += (git.chars().count()) * cw;
    x = sep(cx, x, row3);
    cx.text(x, row3, &data.cwd_short, tk.text);
    x += (data.cwd_short.chars().count()) * cw;
    x = sep(cx, x, row3);
    cx.text(x, row3, "DSK", tk.text_muted);
    x += 4 * cw;
    let bar_w = 8 * cw;
    cx.progress(Rect::new(x, row3, bar_w, ch), (data.disk_pct / 100.0).clamp(0.0, 1.0), load_tone(data.disk_pct));
    x += bar_w + cw;
    cx.text(x, row3, &data.disk_label, tk.text);
    x += (data.disk_label.chars().count()) * cw;
    x = sep(cx, x, row3);
    let load = format!("LOAD {}", data.load_avg);
    cx.text(x, row3, &load, tk.text_faint);
    x += load.chars().count() * cw;
    // The right-aligned PID / version tag is dropped when the left side
    // already reaches it (narrow windows or large fonts).
    let tag = format!("PID {} | {}", data.pid, data.rust_version);
    if x + 2 * cw <= right.saturating_sub(tag.chars().count() * cw) {
        cx.text_right(right, row3, &tag, tk.text_faint);
    }
}

#[cfg(test)]
mod qa_tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn hud_renders_in_every_theme_without_hardcoded_palette() {
        let mut hud = Hud::new();
        for _ in 0..5 {
            hud.update();
        }
        each_theme("hud", |b, w, h, f, t| {
            let tk = Tokens::new(t, f.cell_width, f.cell_height);
            let bar_h = tk.ch * 3 + 20;
            let mut cx = Ctx::new(b, w, h, f, &tk);
            draw(&mut cx, &hud, h - bar_h, bar_h);
            // the accent rule sits on the first row of the band
            assert_eq!(cx.buf[(h - bar_h) * w + 3], pack_tk(tk.accent));
        });
    }

    fn pack_tk(c: crate::config::Rgb) -> u32 {
        ((c.0 as u32) << 16) | ((c.1 as u32) << 8) | c.2 as u32
    }

    #[test]
    fn history_is_bounded() {
        let mut hud = Hud::new();
        for _ in 0..(HIST_LEN + 10) {
            hud.update_sync(); // `update()` samples on a worker thread; the test wants determinism
        }
        let (c, m) = hud.history();
        assert_eq!((c.len(), m.len()), (HIST_LEN, HIST_LEN));
    }

    #[test]
    fn shorten_cwd_handles_multibyte_utf8_and_set_cwd_persists() {
        let cjk = "这是一个非常非常长的没有斜杠的中文目录名称用于测试截断安全";
        let short = shorten_cwd(cjk);
        assert_eq!(short.chars().count(), 25);

        let mut hud = Hud::new();
        hud.set_cwd(Some(PathBuf::from("/tmp")));
        hud.update_sync();
        assert_eq!(hud.data().cwd_short, "/tmp");
    }

    #[test]
    fn new_initializes_last_update_to_none_and_needs_update() {
        let hud = Hud::new();
        assert!(hud.last_update.is_none());
        assert!(hud.needs_update());
        let hms = format_local_hms(1_700_000_000);
        assert_eq!(hms.len(), 8);
        assert_eq!(&hms[2..3], ":");
        assert_eq!(&hms[5..6], ":");
    }
}
