//! Outbound-bytes ledger: the "zero bytes left this machine" indicator.
//!
//! Every AI request is recorded with its payload size and whether the endpoint
//! is loopback. Bytes to non-loopback endpoints add up in a per-day total that
//! is persisted to `~/.config/rift/ai_usage` (never any request content). The
//! last requests (time, feature, provider, bytes, redaction count) are kept in
//! memory for the Privacy Report.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use super::Feature;
use crate::ai::LlmConfig;

const KEEP_DAYS: usize = 30;
const KEEP_ENTRIES: usize = 200;
const LOCAL_FLUSH_REQS: u64 = 8;
const LOCAL_FLUSH_INTERVAL_SECS: u64 = 30;

/// Is `url` served from this machine (`localhost`, `*.localhost`, `127.0.0.0/8`,
/// `::1`, `[0:0:0:0:0:0:0:1]`, `[::ffff:127.0.0.1]`)?
pub fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let rest = trimmed.split_once("://").map_or(trimmed, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = auth.rsplit('@').next().unwrap_or(auth);
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        let Some((addr, after)) = v6.split_once(']') else {
            return false;
        };
        if !after.is_empty() && !after.starts_with(':') {
            return false;
        }
        addr.split('%').next().unwrap_or(addr)
    } else if let Some((h, _)) = hostport.rsplit_once(':') {
        if !h.contains(':') {
            h
        } else {
            hostport.split('%').next().unwrap_or(hostport)
        }
    } else {
        hostport
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// Host part of `url` for display.
pub fn host_of(url: &str) -> String {
    let trimmed = url.trim();
    let rest = trimmed.split_once("://").map_or(trimmed, |(_, r)| r);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Number of secrets masked in outbound text (`[REDACTED...]` markers).
pub fn count_redactions(text: &str) -> usize {
    text.matches("[REDACTED").count()
}

pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Unix seconds.
    pub ts: u64,
    pub feature: Feature,
    pub provider: String,
    pub model: String,
    pub host: String,
    pub bytes: u64,
    pub redactions: usize,
    /// Left the machine (non-loopback endpoint).
    pub cloud: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Day {
    pub cloud_bytes: u64,
    pub cloud_reqs: u32,
    pub local_bytes: u64,
    pub local_reqs: u32,
}

/// Local-time day number for `ts` (days since the epoch, shifted by the
/// current UTC offset so "today" matches the user's wall clock).
pub fn day_of(ts: u64) -> u64 {
    (ts as i64 + utc_offset_secs(ts)).max(0) as u64 / 86_400
}

#[cfg(unix)]
fn utc_offset_secs(ts: u64) -> i64 {
    // SAFETY: localtime_r only writes into the zeroed tm we pass.
    unsafe {
        let t = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
}
#[cfg(not(unix))]
fn utc_offset_secs(_ts: u64) -> i64 {
    0
}

/// `HH:MM:SS` local wall clock.
pub fn clock(ts: u64) -> String {
    let s = (ts as i64 + utc_offset_secs(ts)).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Default)]
pub struct Ledger {
    entries: VecDeque<Entry>,
    days: BTreeMap<u64, Day>,
    /// Unflushed per-day deltas recorded by this process since the last merge-persist.
    pending: BTreeMap<u64, Day>,
    loaded_from_disk: bool,
}

fn add_day(dst: &mut Day, src: Day) {
    dst.cloud_bytes = dst.cloud_bytes.saturating_add(src.cloud_bytes);
    dst.cloud_reqs = dst.cloud_reqs.saturating_add(src.cloud_reqs);
    dst.local_bytes = dst.local_bytes.saturating_add(src.local_bytes);
    dst.local_reqs = dst.local_reqs.saturating_add(src.local_reqs);
}

fn sub_day(dst: &mut Day, flushed: Day) {
    dst.cloud_bytes = dst.cloud_bytes.saturating_sub(flushed.cloud_bytes);
    dst.cloud_reqs = dst.cloud_reqs.saturating_sub(flushed.cloud_reqs);
    dst.local_bytes = dst.local_bytes.saturating_sub(flushed.local_bytes);
    dst.local_reqs = dst.local_reqs.saturating_sub(flushed.local_reqs);
}

fn merge_days(base: &mut BTreeMap<u64, Day>, deltas: &BTreeMap<u64, Day>) {
    for (&day, &delta) in deltas {
        add_day(base.entry(day).or_default(), delta);
    }
    while base.len() > KEEP_DAYS {
        let first = *base.keys().next().unwrap();
        base.remove(&first);
    }
}

fn subtract_days(pending: &mut BTreeMap<u64, Day>, flushed: &BTreeMap<u64, Day>) {
    for (&day, &delta) in flushed {
        if let Some(d) = pending.get_mut(&day) {
            sub_day(d, delta);
            if *d == Day::default() {
                pending.remove(&day);
            }
        }
    }
}

impl Ledger {
    pub fn record(&mut self, e: Entry) {
        let day = day_of(e.ts);
        let delta = if e.cloud {
            Day { cloud_bytes: e.bytes, cloud_reqs: 1, local_bytes: 0, local_reqs: 0 }
        } else {
            Day { cloud_bytes: 0, cloud_reqs: 0, local_bytes: e.bytes, local_reqs: 1 }
        };
        add_day(self.days.entry(day).or_default(), delta);
        add_day(self.pending.entry(day).or_default(), delta);
        self.entries.push_back(e);
        while self.entries.len() > KEEP_ENTRIES {
            self.entries.pop_front();
        }
        while self.days.len() > KEEP_DAYS {
            let first = *self.days.keys().next().unwrap();
            self.days.remove(&first);
        }
    }

    pub fn today(&self, now: u64) -> Day {
        self.days.get(&day_of(now)).copied().unwrap_or_default()
    }

    /// Newest first.
    pub fn recent(&self, n: usize) -> Vec<Entry> {
        self.entries.iter().rev().take(n).cloned().collect()
    }

    /// `day<TAB>cloud_bytes<TAB>cloud_reqs<TAB>local_bytes<TAB>local_reqs` per line.
    pub fn serialize(&self) -> String {
        serialize_days(&self.days)
    }

    pub fn parse(s: &str) -> Self {
        let mut days = BTreeMap::new();
        for line in s.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 5 {
                continue;
            }
            let (Ok(k), Ok(cb), Ok(cr), Ok(lb), Ok(lr)) =
                (f[0].parse::<u64>(), f[1].parse::<u64>(), f[2].parse::<u32>(), f[3].parse::<u64>(), f[4].parse::<u32>())
            else {
                continue;
            };
            days.insert(k, Day { cloud_bytes: cb, cloud_reqs: cr, local_bytes: lb, local_reqs: lr });
        }
        Self { entries: VecDeque::new(), days, pending: BTreeMap::new(), loaded_from_disk: false }
    }
}

fn serialize_days(days: &BTreeMap<u64, Day>) -> String {
    days.iter()
        .map(|(k, d)| format!("{k}\t{}\t{}\t{}\t{}\n", d.cloud_bytes, d.cloud_reqs, d.local_bytes, d.local_reqs))
        .collect()
}

// ── Global ledger ──

static LEDGER: Mutex<Option<Ledger>> = Mutex::new(None);
/// Serializes disk read-merge-write without ever blocking `LEDGER` readers on the UI thread.
static IO_LOCK: Mutex<()> = Mutex::new(());
static LOAD_STARTED: AtomicBool = AtomicBool::new(false);
static PERSIST_NONCE: AtomicU64 = AtomicU64::new(0);
static LAST_FLUSH_TS: AtomicU64 = AtomicU64::new(0);

pub fn usage_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RIFT_AI_USAGE_FILE") {
        return Some(PathBuf::from(p));
    }
    Some(crate::ai::profile::rift_config_dir().join("ai_usage"))
}

fn persist_enabled() -> bool {
    // Unit tests must never touch the user's real file.
    !cfg!(test) || std::env::var_os("RIFT_AI_USAGE_FILE").is_some()
}

/// Non-blocking ledger access: never performs disk I/O while holding `LEDGER`.
fn with_ledger<R>(f: impl FnOnce(&mut Ledger) -> R) -> Option<R> {
    let mut g = LEDGER.lock().ok()?;
    let l = g.get_or_insert_with(Ledger::default);
    Some(f(l))
}

/// Load persisted totals from disk once on a background thread so `today()`
/// never stalls the UI render loop.
fn ensure_loaded_async() {
    if !persist_enabled() {
        return;
    }
    if LOAD_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(path) = usage_path() else { return };
    std::thread::spawn(move || {
        let _io = IO_LOCK.lock();
        let disk = std::fs::read_to_string(&path)
            .ok()
            .map(|s| Ledger::parse(&s).days)
            .unwrap_or_default();
        let changed = with_ledger(|l| {
            if l.loaded_from_disk {
                return false;
            }
            let mut merged = disk;
            merge_days(&mut merged, &l.pending);
            l.days = merged;
            l.loaded_from_disk = true;
            true
        })
        .unwrap_or(false);
        if changed {
            crate::wake::wake();
        }
    });
}

/// Reload `path`, merge `deltas` into it, and atomically replace `path` using a
/// PID+nonce-suffixed temporary file so concurrent Rift instances neither race
/// on temp filenames nor overwrite each other's totals.
pub(crate) fn persist_merge_to(path: &Path, deltas: &BTreeMap<u64, Day>) -> std::io::Result<BTreeMap<u64, Day>> {
    if let Some(parent) = path.parent() {
        crate::ai::profile::ensure_private_dir(parent)?;
    }
    let mut merged = std::fs::read_to_string(path)
        .ok()
        .map(|s| Ledger::parse(&s).days)
        .unwrap_or_default();
    merge_days(&mut merged, deltas);

    let nonce = PERSIST_NONCE.fetch_add(1, Ordering::Relaxed);
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("ai_usage");
    let tmp = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{stem}.tmp.{}.{nonce}", std::process::id()));
    let body = serialize_days(&merged);

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.flush()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(merged)
}

pub(crate) fn flush_ledger_to(
    ledger: &Mutex<Option<Ledger>>,
    io_lock: &Mutex<()>,
    path: &Path,
) -> bool {
    let _io = io_lock.lock();
    // Clone `pending` rather than taking it: in-flight deltas remain visible in
    // `pending` while disk I/O is running, and only the exact persisted snapshot
    // is subtracted once `persist_merge_to` succeeds.
    let deltas = ledger
        .lock()
        .ok()
        .map(|mut g| g.get_or_insert_with(Ledger::default).pending.clone())
        .unwrap_or_default();
    if deltas.is_empty() {
        return false;
    }
    if let Ok(merged) = persist_merge_to(path, &deltas) {
        if let Ok(mut g) = ledger.lock() {
            let l = g.get_or_insert_with(Ledger::default);
            subtract_days(&mut l.pending, &deltas);
            let mut combined = merged;
            merge_days(&mut combined, &l.pending);
            l.days = combined;
            l.loaded_from_disk = true;
        }
        return true;
    }
    false
}

/// Persist any unflushed cloud and local usage deltas to disk immediately.
pub fn flush() {
    if !persist_enabled() {
        return;
    }
    let Some(path) = usage_path() else { return };
    if flush_ledger_to(&LEDGER, &IO_LOCK, &path) {
        LAST_FLUSH_TS.store(now(), Ordering::Relaxed);
    }
}

/// Record one request about to be sent to `config`'s endpoint. `payload` is
/// the exact request body (only its size and the redaction markers are kept).
pub fn record(feature: Feature, config: &LlmConfig, payload: &str) {
    record_entry(Entry {
        ts: now(),
        feature,
        provider: config.provider.clone(),
        model: config.model.clone(),
        host: host_of(&config.api_url),
        bytes: payload.len() as u64,
        redactions: count_redactions(payload),
        cloud: !is_loopback_url(&config.api_url),
    });
}

pub fn record_entry(e: Entry) {
    let cloud = e.cloud;
    let now_ts = e.ts;
    let should_flush = with_ledger(|l| {
        l.record(e);
        if cloud {
            return true;
        }
        let pending_local_reqs: u64 = l.pending.values().map(|d| d.local_reqs as u64).sum();
        let last = LAST_FLUSH_TS.load(Ordering::Relaxed);
        pending_local_reqs >= LOCAL_FLUSH_REQS
            || now_ts.saturating_sub(last) >= LOCAL_FLUSH_INTERVAL_SECS
    })
    .unwrap_or(false);
    if should_flush {
        flush();
    }
}

pub fn today() -> Day {
    ensure_loaded_async();
    with_ledger(|l| l.today(now())).unwrap_or_default()
}

pub fn recent(n: usize) -> Vec<Entry> {
    with_ledger(|l| l.recent(n)).unwrap_or_default()
}

/// `Today: 0 B sent to cloud` / `Today: 3.4 KB sent to cloud (2 requests)`.
pub fn footer_text(d: Day) -> String {
    if d.cloud_reqs == 0 {
        "Today: 0 B sent to cloud".to_string()
    } else {
        format!(
            "Today: {} sent to cloud ({} request{})",
            format_bytes(d.cloud_bytes),
            d.cloud_reqs,
            if d.cloud_reqs == 1 { "" } else { "s" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(ts: u64, url: &str, bytes: u64) -> Entry {
        Entry {
            ts,
            feature: Feature::Fix,
            provider: "p".into(),
            model: "m".into(),
            host: host_of(url),
            bytes,
            redactions: 0,
            cloud: !is_loopback_url(url),
        }
    }

    #[test]
    fn loopback_detection() {
        for u in [
            "http://localhost:11434",
            "  http://127.0.0.1:1234/v1  ",
            "http://127.1.2.3",
            "https://LOCALHOST/x",
            "http://ollama.localhost:11434",
            "http://[::1]:8080",
            "http://[0:0:0:0:0:0:0:1]:11434/api/chat",
            "http://[::ffff:127.0.0.1]:1234/v1",
            "http://user:pw@127.0.0.1:80/",
            "localhost:8000",
        ] {
            assert!(is_loopback_url(u), "{u}");
        }
        for u in [
            "https://api.openai.com",
            "http://192.168.1.5:11434",
            "http://[::ffff:192.168.1.5]:11434",
            "http://[2001:db8::1]:8080",
            "http://[::1].evil.com",
            "http://0.0.0.0:8000",
            "http://127.0.0.1.evil.com",
            "http://localhost.evil.com",
            "http://evil.com/?u=127.0.0.1",
            "http://127.0.0.1@evil.com/",
            "http://10.0.0.2",
        ] {
            assert!(!is_loopback_url(u), "{u}");
        }
    }

    #[test]
    fn ledger_separates_cloud_and_local() {
        let mut l = Ledger::default();
        let t = 1_800_000_000;
        l.record(entry(t, "http://127.0.0.1:11434", 500));
        assert_eq!(l.today(t), Day { local_bytes: 500, local_reqs: 1, ..Day::default() });
        assert_eq!(footer_text(l.today(t)), "Today: 0 B sent to cloud");
        l.record(entry(t + 5, "https://api.openai.com", 2048));
        l.record(entry(t + 9, "https://api.deepseek.com", 1024));
        let d = l.today(t + 9);
        assert_eq!((d.cloud_bytes, d.cloud_reqs, d.local_reqs), (3072, 2, 1));
        assert_eq!(footer_text(d), "Today: 3.0 KB sent to cloud (2 requests)");
        let r = l.recent(2);
        assert_eq!(r[0].host, "api.deepseek.com");
        assert_eq!(r.len(), 2);
        // A different day starts from zero.
        assert_eq!(l.today(t + 3 * 86_400), Day::default());
    }

    #[test]
    fn ledger_round_trips_and_ignores_junk() {
        let mut l = Ledger::default();
        l.record(entry(1_800_000_000, "https://api.openai.com", 10));
        l.record(entry(1_800_000_000, "http://localhost:1", 7));
        let s = l.serialize();
        let back = Ledger::parse(&format!("{s}garbage\n1\t2\n"));
        assert_eq!(back.today(1_800_000_000), l.today(1_800_000_000));
        assert!(!s.contains("openai"), "only totals are persisted, no hosts or content");
    }

    #[test]
    fn ledger_is_bounded() {
        let mut l = Ledger::default();
        for i in 0..(KEEP_ENTRIES as u64 + 50) {
            l.record(entry(1_800_000_000 + i, "http://127.0.0.1", 1));
        }
        assert_eq!(l.entries.len(), KEEP_ENTRIES);
        for d in 0..(KEEP_DAYS as u64 + 5) {
            l.record(entry(1_700_000_000 + d * 86_400, "http://127.0.0.1", 1));
        }
        assert!(l.days.len() <= KEEP_DAYS);
    }

    #[test]
    fn record_counts_redactions_and_size() {
        let cfg = LlmConfig { provider: "openai".into(), model: "m".into(), api_url: "https://api.openai.com".into(), api_key: None, enabled: true };
        let before = today().cloud_bytes;
        let body = r#"{"messages":[{"content":"token=[REDACTED] and [REDACTED:private key]"}]}"#;
        record(Feature::Chat, &cfg, body);
        assert_eq!(today().cloud_bytes - before, body.len() as u64);
        let last = recent(KEEP_ENTRIES).into_iter().find(|e| e.bytes == body.len() as u64 && e.host == "api.openai.com").expect("recorded");
        assert!(last.cloud && last.redactions == 2);
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 << 20), "5.0 MB");
    }

    #[test]
    fn persist_merge_combines_multi_process_deltas_without_clobbering() {
        let dir = std::env::temp_dir().join(format!("rift-usage-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("ai_usage");
        let day = 20_000u64;

        let mut d1 = BTreeMap::new();
        d1.insert(day, Day { cloud_bytes: 1000, cloud_reqs: 1, local_bytes: 50, local_reqs: 1 });
        let m1 = persist_merge_to(&path, &d1).unwrap();
        assert_eq!(m1[&day], Day { cloud_bytes: 1000, cloud_reqs: 1, local_bytes: 50, local_reqs: 1 });

        // Second process merges its own delta on top of what process 1 wrote.
        let mut d2 = BTreeMap::new();
        d2.insert(day, Day { cloud_bytes: 2500, cloud_reqs: 2, local_bytes: 0, local_reqs: 0 });
        let m2 = persist_merge_to(&path, &d2).unwrap();
        assert_eq!(m2[&day], Day { cloud_bytes: 3500, cloud_reqs: 3, local_bytes: 50, local_reqs: 1 });

        // Reloading from disk reflects the combined total, and no stray temp file remains.
        let reloaded = Ledger::parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(reloaded.days[&day], m2[&day]);
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_deltas_survive_concurrent_reads_and_local_flush() {
        let dir = std::env::temp_dir().join(format!("rift-usage-flush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("ai_usage");
        let ts = 1_800_000_000;
        let day = day_of(ts);

        // 1. Local-only entries flush cleanly to disk via `flush_ledger_to`.
        let ledger = Mutex::new(Some(Ledger::default()));
        let io_lock = Mutex::new(());
        ledger
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .record(entry(ts, "http://127.0.0.1:11434", 400));
        assert!(flush_ledger_to(&ledger, &io_lock, &path));
        let disk_after_local = Ledger::parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(
            disk_after_local.days[&day],
            Day { cloud_bytes: 0, cloud_reqs: 0, local_bytes: 400, local_reqs: 1 }
        );
        assert!(ledger.lock().unwrap().as_ref().unwrap().pending.is_empty());

        // 2. Simulate an in-flight persist snapshot while a concurrent entry arrives
        //    BEFORE `subtract_days` runs: neither entry may be lost or double-counted.
        {
            let mut g = ledger.lock().unwrap();
            let l = g.as_mut().unwrap();
            l.record(entry(ts + 1, "https://api.openai.com", 1000));
        }
        let snapshot = ledger.lock().unwrap().as_ref().unwrap().pending.clone();
        // Concurrent arrival while disk I/O for `snapshot` is in flight:
        {
            let mut g = ledger.lock().unwrap();
            let l = g.as_mut().unwrap();
            l.record(entry(ts + 2, "http://localhost:11434", 250));
            // A concurrent reader seeing `disk_after_local + l.pending` still sees both deltas!
            let mut live_read = disk_after_local.days.clone();
            merge_days(&mut live_read, &l.pending);
            assert_eq!(
                live_read[&day],
                Day { cloud_bytes: 1000, cloud_reqs: 1, local_bytes: 650, local_reqs: 2 }
            );
        }
        let merged_disk = persist_merge_to(&path, &snapshot).unwrap();
        {
            let mut g = ledger.lock().unwrap();
            let l = g.as_mut().unwrap();
            subtract_days(&mut l.pending, &snapshot);
            let mut combined = merged_disk;
            merge_days(&mut combined, &l.pending);
            l.days = combined;
            // Only the concurrent 250 B local delta remains unflushed in `pending`.
            assert_eq!(
                l.pending[&day],
                Day { cloud_bytes: 0, cloud_reqs: 0, local_bytes: 250, local_reqs: 1 }
            );
            assert_eq!(
                l.today(ts),
                Day { cloud_bytes: 1000, cloud_reqs: 1, local_bytes: 650, local_reqs: 2 }
            );
        }
        // Flushing the remaining pending delta brings disk to the exact total.
        assert!(flush_ledger_to(&ledger, &io_lock, &path));
        let final_disk = Ledger::parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(
            final_disk.days[&day],
            Day { cloud_bytes: 1000, cloud_reqs: 1, local_bytes: 650, local_reqs: 2 }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
