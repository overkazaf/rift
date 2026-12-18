// Smart History Search — an fzf/atuin-style full-width bottom panel for
// browsing and fuzzy-filtering shell command history (Cmd+Y).
//
// Shell history files (~/.zsh_history, ~/.bash_history) don't record a
// per-command working directory or exit status, so `directory` and
// `exit_code` are populated as empty/`None` from file parsing — the fields
// exist so a richer source (e.g. in-session tracking) can enrich entries
// later without changing the data model.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use unicode_width::UnicodeWidthStr;

use crate::config::{Rgb, Theme};
use crate::renderer::font::FontManager;
use crate::tools::bg_cmd::BgTask;

/// Cap on how many raw (post-aggregation-input) history lines we keep —
/// keeps very large history files cheap to re-filter on every keystroke.
const MAX_PARSED_LINES: usize = 20_000;

type HistoryLoadResult = Result<(Vec<HistoryEntry>, Vec<(u64, u64)>), String>;

pub struct HistorySearch {
    pub visible: bool,
    pub query: String,
    pub entries: Vec<HistoryEntry>,
    /// Indices into `entries`, ordered best-match-first by `recompute_filter`.
    pub filtered: Vec<usize>,
    pub selected: usize,
    /// Parallel `(effective_ts_anchor, file_seq)` keys matching `entries` so
    /// undated recent commands never sort below older dated entries.
    sort_keys: Vec<(u64, u64)>,
    error: Option<String>,
    task: BgTask<HistoryLoadResult>,
}

#[derive(Clone)]
pub struct HistoryEntry {
    pub command: String,
    /// Unix seconds when available (extended zsh history / bash `HISTTIMEFORMAT`).
    /// Falls back to a monotonically increasing sequence number (file order)
    /// when the shell doesn't record real timestamps — still sortable by
    /// recency, just not displayable as a real "time ago".
    pub timestamp: u64,
    pub frequency: u32,
    pub directory: String,
    pub exit_code: Option<i32>,
}

pub enum HistoryKey {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Up,
    Down,
    Tab,
}

pub enum HistoryAction {
    /// Enter — run the selected command immediately.
    Execute(String),
    /// Tab — insert the selected command into the prompt without running it.
    Insert(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellKind {
    Zsh,
    Bash,
    Fish,
}

impl HistorySearch {
    pub fn new() -> Self {
        Self {
            visible: false,
            query: String::new(),
            entries: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            sort_keys: Vec::new(),
            error: None,
            task: BgTask::new(),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background history load.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    /// Open/close the panel. Reloads history off the UI thread each time it
    /// opens so newly-run commands show up without blocking or restarting rift.
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.query.clear();
            self.selected = 0;
            self.load_history_async();
        } else {
            self.task.cancel();
        }
    }

    /// Kick off an asynchronous history load. Call [`poll_async`] to adopt results.
    pub fn load_history_async(&mut self) {
        self.error = None;
        self.task.spawn("history-load", true, |_cancel| {
            let parsed = load_shell_history_entries()?;
            Ok(aggregate_history_entries(parsed))
        });
    }

    /// Adopt completed background history results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(result) = self.task.poll() else {
            return false;
        };
        match result {
            Ok((entries, sort_keys)) => {
                self.entries = entries;
                self.sort_keys = sort_keys;
                self.error = None;
                self.recompute_filter();
            }
            Err(err) => {
                self.entries.clear();
                self.filtered.clear();
                self.sort_keys.clear();
                self.error = Some(err);
            }
        }
        true
    }

    pub fn handle_key(&mut self, key: HistoryKey) -> Option<HistoryAction> {
        let _ = self.poll_async();
        match key {
            HistoryKey::Char(c) => {
                self.query.push(c);
                self.recompute_filter();
                None
            }
            HistoryKey::Backspace => {
                self.query.pop();
                self.recompute_filter();
                None
            }
            HistoryKey::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            HistoryKey::Down => {
                if self.selected + 1 < self.filtered.len() {
                    self.selected += 1;
                }
                None
            }
            HistoryKey::Enter => {
                let cmd = self.selected_command()?;
                self.visible = false;
                self.task.cancel();
                Some(HistoryAction::Execute(cmd))
            }
            HistoryKey::Tab => {
                let cmd = self.selected_command()?;
                self.visible = false;
                self.task.cancel();
                Some(HistoryAction::Insert(cmd))
            }
            HistoryKey::Escape => {
                self.visible = false;
                self.task.cancel();
                None
            }
        }
    }

    fn selected_command(&self) -> Option<String> {
        let idx = *self.filtered.get(self.selected)?;
        self.entries.get(idx).map(|e| e.command.clone())
    }

    /// Synchronous history load (used in tests or direct callers; UI open uses
    /// [`load_history_async`]).
    pub fn load_history(&mut self) {
        self.entries.clear();
        self.sort_keys.clear();
        self.error = None;
        match load_shell_history_entries() {
            Ok(parsed) => {
                let (entries, sort_keys) = aggregate_history_entries(parsed);
                self.entries = entries;
                self.sort_keys = sort_keys;
            }
            Err(e) => {
                log::warn!("Smart History: {e}");
                self.error = Some(e);
            }
        }
    }

    /// Re-rank `filtered` from `entries` against the current query.
    /// Empty query → most-recent-first (classic history browsing).
    /// Non-empty query → case-insensitive substring match, scored by
    /// prefix bonus + word-boundary bonus + frequency weighting.
    fn recompute_filter(&mut self) {
        let query_lower = self.query.to_lowercase();

        if query_lower.is_empty() {
            let mut scored: Vec<(usize, (u64, u64))> = self
                .entries
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let key = self.sort_keys.get(i).copied().unwrap_or((e.timestamp, i as u64));
                    (i, key)
                })
                .collect();
            scored.sort_by_key(|a| std::cmp::Reverse(a.1));
            self.filtered = scored.into_iter().map(|(i, _)| i).collect();
        } else {
            let mut scored: Vec<(usize, i64, (u64, u64))> = self
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    score_entry(e, &query_lower).map(|s| {
                        let key = self.sort_keys.get(i).copied().unwrap_or((e.timestamp, i as u64));
                        (i, s, key)
                    })
                })
                .collect();
            scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
            self.filtered = scored.into_iter().map(|(i, _, _)| i).collect();
        }
        self.selected = 0;
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        use crate::ui::kit::{Ctx, PanelSpec, Rect, Tokens, Tone};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);

        // Bottom sheet: title bar + search field + result rows + key hints.
        let chrome_h = cx.title_h() + cx.footer_h() + tk.input_h + tk.sp.sm + 2 * tk.sp.md;
        let max_total_h = (height * 3 / 5).max(tk.row_h * 10).min(height.saturating_sub(tk.row_h));
        let rows_budget = max_total_h.saturating_sub(chrome_h);
        let visible_rows = 10usize.min((rows_budget / tk.row_h).max(1)).max(1);
        let sheet_h = (chrome_h + visible_rows * tk.row_h).min(height);
        let sheet = cx.bottom_sheet(sheet_h + tk.sp.sm);
        let rect = Rect::new(sheet.x + tk.sp.sm, sheet.y, sheet.w.saturating_sub(2 * tk.sp.sm), sheet_h);

        let (count, badge_tone) = if self.is_loading() {
            ("loading".to_string(), Tone::Accent)
        } else {
            (format!("{}/{} results", self.filtered.len(), self.entries.len()), Tone::Neutral)
        };
        let spec = PanelSpec::new("History")
            .sub("smart search")
            .badge(&count, badge_tone)
            .hints(&[("Enter", "run"), ("Tab", "insert"), ("Up/Down", "navigate"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        let input = Rect::new(body.x, body.y, body.w, tk.input_h);
        cx.text_input(input, &self.query, self.query.chars().count(), None, "Type to filter history...", true);
        let rows_area = Rect::new(body.x, body.y + tk.input_h + tk.sp.sm, body.w, body.h.saturating_sub(tk.input_h + tk.sp.sm));

        if self.entries.is_empty() {
            if self.is_loading() {
                cx.empty_state(rows_area, "Loading shell history...", "Reading history file in background");
            } else if let Some(ref err) = self.error {
                cx.empty_state(rows_area, "No shell history found", err);
            } else {
                cx.empty_state(rows_area, "No shell history found", "Looked in zsh, bash, and fish history files");
            }
            return;
        }
        if self.filtered.is_empty() {
            cx.empty_state(rows_area, "No matches", "");
            return;
        }

        let query_lower = self.query.to_lowercase();
        let vis = cx.rows_fit(rows_area.h);
        let scroll = crate::ui::kit::scroll_into_view(self.selected, 0, vis);
        let sb = if self.filtered.len() > vis { tk.sp.sm } else { 0 };
        let row_w = rows_area.w.saturating_sub(sb);

        for (row_i, &entry_idx) in self.filtered.iter().skip(scroll).take(vis).enumerate() {
            let Some(entry) = self.entries.get(entry_idx) else { continue };
            let is_sel = scroll + row_i == self.selected;
            let row = Rect::new(rows_area.x, rows_area.y + row_i * tk.row_h, row_w, tk.row_h);
            cx.row_bg(row, is_sel, false);

            // Right side: exit marker + time ago + frequency.
            let info = format!("{}  x{}", format_time_ago(entry.timestamp), entry.frequency);
            let mut right = row.right().saturating_sub(tk.sp.md);
            let iw = cx.tw(&info);
            cx.line(right.saturating_sub(iw), row.y, &info, tk.text_muted);
            right = right.saturating_sub(iw + tk.sp.md);
            if let Some(code) = entry.exit_code {
                let (mark, tone) = if code == 0 { ("ok", Tone::Success) } else { ("err", Tone::Danger) };
                let bw = cx.badge_w(mark);
                cx.badge_line(right.saturating_sub(bw), row.y, mark, tone);
                right = right.saturating_sub(bw + tk.sp.md);
            }

            let cmd_x = row.x + tk.sp.md + 2 * tk.scale;
            let mut cmd_w = right.saturating_sub(cmd_x);
            if !entry.directory.is_empty() {
                let dir = format!("({})", crate::ui::trunc(&entry.directory, 20));
                let dw = cx.tw(&dir);
                if cmd_w > dw + 20 * tk.cw {
                    cx.line(right.saturating_sub(dw), row.y, &dir, tk.text_faint);
                    cmd_w -= dw + tk.sp.md;
                }
            }
            let cmd_display = crate::ui::kit::ellipsize(&entry.command.replace('\n', " "), cx.cols(cmd_w));
            let base = if is_sel { tk.text } else { tk.text_muted };
            render_matched_line(&mut cx, &cmd_display, cmd_x, row.y, &query_lower, base, tk.accent);
        }
        cx.scrollbar(rows_area, self.filtered.len(), vis, scroll);
    }
}

/// Case-insensitive substring match scored by:
///  - prefix bonus (query starts the command)
///  - word-boundary bonus (query starts an argument)
///  - a small penalty for matches buried deeper in the line
///  - a small penalty for a lot of "extra" text around the match
///  - frequency weighting — commands run often rank higher ("smart" ranking)
fn score_entry(entry: &HistoryEntry, query_lower: &str) -> Option<i64> {
    if query_lower.is_empty() {
        return Some(entry.timestamp as i64);
    }
    let cmd_lower = entry.command.to_lowercase();
    let pos = cmd_lower.find(query_lower)?;

    let mut score: i64 = 1_000;
    if pos == 0 {
        score += 500;
    } else if cmd_lower.as_bytes().get(pos - 1) == Some(&b' ') {
        score += 200;
    } else {
        score -= pos as i64;
    }

    let extra_len = cmd_lower.chars().count() as i64 - query_lower.chars().count() as i64;
    score -= extra_len / 2;

    score += entry.frequency as i64 * 50;

    Some(score)
}

/// Render `text` with the first case-insensitive occurrence of `query_lower`
/// highlighted in `match_color`; everything else in `base_color`. `y` is the
/// top of a kit line box.
fn render_matched_line(
    cx: &mut crate::ui::kit::Ctx,
    text: &str,
    x: usize,
    y: usize,
    query_lower: &str,
    base_color: Rgb,
    match_color: Rgb,
) {
    if query_lower.is_empty() {
        cx.line(x, y, text, base_color);
        return;
    }

    let chars: Vec<char> = text.chars().collect();
    let lower_chars: Vec<char> = text.to_lowercase().chars().collect();
    let qchars: Vec<char> = query_lower.chars().collect();
    let qlen = qchars.len();

    let match_start = if qlen > 0 && lower_chars.len() == chars.len() && lower_chars.len() >= qlen {
        (0..=lower_chars.len() - qlen).find(|&i| lower_chars[i..i + qlen] == qchars[..])
    } else {
        None
    };

    let cw = cx.tk.cw;
    match match_start {
        Some(start) => {
            let end = start + qlen;
            let before: String = chars[..start].iter().collect();
            let matched: String = chars[start..end].iter().collect();
            let after: String = chars[end..].iter().collect();

            let mut px = x;
            cx.line(px, y, &before, base_color);
            px += before.width() * cw;
            cx.line(px, y, &matched, match_color);
            px += matched.width() * cw;
            cx.line(px, y, &after, base_color);
        }
        None => cx.line(x, y, text, base_color),
    }
}

/// Human "time ago" string. `timestamp` may be a real unix-seconds value or
/// a small file-order sequence number (see `HistoryEntry::timestamp`) — only
/// values that plausibly look like a real timestamp (post year-2001) are
/// rendered as a duration; otherwise we show a neutral dash.
fn format_time_ago(timestamp: u64) -> String {
    const MIN_PLAUSIBLE_UNIX_TS: u64 = 1_000_000_000; // 2001-09-09

    if timestamp < MIN_PLAUSIBLE_UNIX_TS {
        return "-".to_string();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(timestamp);
    if timestamp > now {
        return "just now".to_string();
    }
    let diff = now - timestamp;
    match diff {
        0..=59 => "just now".to_string(),
        60..=3_599 => format!("{}m ago", diff / 60),
        3_600..=86_399 => format!("{}h ago", diff / 3_600),
        86_400..=604_799 => format!("{}d ago", diff / 86_400),
        604_800..=2_591_999 => format!("{}w ago", diff / 604_800),
        _ => format!("{}mo ago", diff / 2_592_000),
    }
}

/// Shared multi-shell history loader (used by both `HistorySearch` and `Heatmap`).
/// Supports `$HISTFILE`, `~/.zsh_history` (with metafication decoding),
/// `~/.bash_history` (with `#<epoch>`), and `fish_history` (`when: <epoch>`).
pub(crate) fn load_shell_history_entries() -> Result<Vec<(String, Option<u64>)>, String> {
    let Some((path, kind)) = detect_shell_history_path() else {
        return Err("No shell history file found (~/.zsh_history, ~/.bash_history, or fish_history)".into());
    };
    let raw = std::fs::read(&path)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let parsed = match kind {
        ShellKind::Zsh => parse_zsh_history_bytes(&raw),
        ShellKind::Bash => parse_bash_history(&String::from_utf8_lossy(&raw)),
        ShellKind::Fish => parse_fish_history(&String::from_utf8_lossy(&raw)),
    };
    Ok(parsed)
}

fn aggregate_history_entries(mut parsed: Vec<(String, Option<u64>)>) -> (Vec<HistoryEntry>, Vec<(u64, u64)>) {
    // Keep only the most recent N logical lines (oldest-first order, so
    // drop from the front) to bound memory/CPU on huge history files.
    if parsed.len() > MAX_PARSED_LINES {
        let drop_n = parsed.len() - MAX_PARSED_LINES;
        parsed.drain(0..drop_n);
    }

    let mut entries: Vec<HistoryEntry> = Vec::new();
    let mut sort_keys: Vec<(u64, u64)> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    let mut seq: u64 = 0;
    // Anchor undated entries to the last seen Unix timestamp (breaking ties by
    // monotonic `seq`) so recent undated commands never sort below older dated ones.
    let mut last_ts: u64 = 0;

    for (cmd, ts) in parsed {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            continue;
        }
        seq += 1;
        if let Some(t) = ts {
            last_ts = last_ts.max(t);
        }
        let sort_key = (ts.unwrap_or(last_ts), seq);
        let display_ts = ts.unwrap_or(0);

        if let Some(&idx) = index_of.get(cmd) {
            let entry = &mut entries[idx];
            entry.frequency += 1;
            if sort_key >= sort_keys[idx] {
                sort_keys[idx] = sort_key;
                if display_ts > 0 {
                    entry.timestamp = display_ts;
                }
            }
        } else {
            index_of.insert(cmd.to_string(), entries.len());
            entries.push(HistoryEntry {
                command: cmd.to_string(),
                timestamp: display_ts,
                frequency: 1,
                directory: String::new(),
                exit_code: None,
            });
            sort_keys.push(sort_key);
        }
    }

    (entries, sort_keys)
}

/// Find the user's shell history file, preferring the shell named by
/// `$HISTFILE`/`$SHELL`, falling back to whichever of zsh/bash/fish exists.
fn detect_shell_history_path() -> Option<(PathBuf, ShellKind)> {
    if let Ok(histfile) = std::env::var("HISTFILE") {
        let p = PathBuf::from(&histfile);
        if p.exists() {
            let kind = if histfile.contains("fish") {
                ShellKind::Fish
            } else if histfile.contains("bash") {
                ShellKind::Bash
            } else {
                ShellKind::Zsh
            };
            return Some((p, kind));
        }
    }

    let home = dirs::home_dir()?;
    let preferred = shell_kind_from_env();
    let zsh_path = home.join(".zsh_history");
    let bash_path = home.join(".bash_history");
    let fish_path = fish_history_path(&home);

    let candidates = match preferred {
        ShellKind::Zsh => [
            (zsh_path, ShellKind::Zsh),
            (bash_path, ShellKind::Bash),
            (fish_path, ShellKind::Fish),
        ],
        ShellKind::Bash => [
            (bash_path, ShellKind::Bash),
            (zsh_path, ShellKind::Zsh),
            (fish_path, ShellKind::Fish),
        ],
        ShellKind::Fish => [
            (fish_path, ShellKind::Fish),
            (zsh_path, ShellKind::Zsh),
            (bash_path, ShellKind::Bash),
        ],
    };
    candidates.into_iter().find(|(p, _)| p.exists())
}

fn fish_history_path(home: &std::path::Path) -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("fish").join("fish_history");
        }
    }
    home.join(".local").join("share").join("fish").join("fish_history")
}

fn shell_kind_from_env() -> ShellKind {
    if let Ok(shell) = std::env::var("SHELL") {
        if shell.contains("fish") {
            return ShellKind::Fish;
        }
        if shell.contains("bash") {
            return ShellKind::Bash;
        }
    }
    ShellKind::Zsh // macOS default since Catalina; also the more feature-rich format to prefer
}

/// Decode zsh's internal metafication (`0x83` followed by `b` -> `b ^ 0x20`).
/// Real `~/.zsh_history` files routinely contain metafied bytes for non-ASCII
/// UTF-8 sequences and special chars, which causes `read_to_string` to fail.
pub(crate) fn unmetafy_zsh(raw: &[u8]) -> Vec<u8> {
    const META: u8 = 0x83;
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == META && i + 1 < raw.len() {
            out.push(raw[i + 1] ^ 0x20);
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

fn parse_zsh_history_bytes(raw: &[u8]) -> Vec<(String, Option<u64>)> {
    let decoded = unmetafy_zsh(raw);
    let content = String::from_utf8_lossy(&decoded);
    parse_zsh_history(&content)
}

/// Parse a zsh history file. Supports both plain (`command`) and extended
/// (`: <epoch>:<duration>;command`) formats, and joins `\`-continued
/// multi-line commands into a single logical entry.
fn parse_zsh_history(content: &str) -> Vec<(String, Option<u64>)> {
    let mut result = Vec::new();
    let mut pending: Option<String> = None;

    for raw_line in content.lines() {
        let line = match pending.take() {
            Some(prev) => format!("{prev}\n{raw_line}"),
            None => raw_line.to_string(),
        };

        if line.ends_with('\\') && !line.ends_with("\\\\") {
            let mut l = line;
            l.pop();
            pending = Some(l);
            continue;
        }

        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix(": ") {
            if let Some(semi) = rest.find(';') {
                let meta = &rest[..semi];
                let cmd = &rest[semi + 1..];
                if let Some(colon) = meta.find(':') {
                    if let Ok(ts) = meta[..colon].trim().parse::<u64>() {
                        result.push((cmd.to_string(), Some(ts)));
                        continue;
                    }
                }
            }
        }

        result.push((line, None));
    }

    result
}

/// Parse a bash history file. Supports plain lines and, when `HISTTIMEFORMAT`
/// is set, `#<epoch>` comment lines preceding the command they time-stamp.
fn parse_bash_history(content: &str) -> Vec<(String, Option<u64>)> {
    let mut result = Vec::new();
    let mut pending_ts: Option<u64> = None;

    for line in content.lines() {
        if let Some(rest) = line.strip_prefix('#') {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                pending_ts = rest.parse::<u64>().ok();
                continue;
            }
        }
        if line.trim().is_empty() {
            continue;
        }
        result.push((line.to_string(), pending_ts.take()));
    }

    result
}

/// Parse fish's YAML-like `~/.local/share/fish/fish_history` format:
/// ```text
/// - cmd: git status
///   when: 1700000000
/// ```
fn parse_fish_history(content: &str) -> Vec<(String, Option<u64>)> {
    let mut result: Vec<(String, Option<u64>)> = Vec::new();
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("- cmd: ") {
            let cmd = unescape_fish_cmd(rest);
            if !cmd.trim().is_empty() {
                result.push((cmd, None));
            }
        } else if let Some(rest) = line.trim_start().strip_prefix("when:") {
            if let Ok(ts) = rest.trim().parse::<u64>() {
                if let Some(last) = result.last_mut() {
                    last.1 = Some(ts);
                }
            }
        }
    }
    result
}

fn unescape_fish_cmd(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zsh_unmetafy_decodes_utf8_and_extended_history() {
        // "echo 中文" in UTF-8 has bytes 0xe4 0xb8 0xad 0xe6 0x96 0x87;
        // zsh metafies bytes like 0x83..0xa2 (e.g. 0x96 -> 0x83, 0x96^0x20=0xb6;
        // 0x87 -> 0x83, 0x87^0x20=0xa7).
        let mut raw = b": 1700000001:0;echo ".to_vec();
        raw.extend_from_slice(&[0xe4, 0xb8, 0xad, 0xe6, 0x83, 0x96 ^ 0x20, 0x83, 0x87 ^ 0x20]);
        raw.extend_from_slice(b"\n: 1700000002:0;git log \\\n--oneline\n");

        let parsed = parse_zsh_history_bytes(&raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ("echo 中文".to_string(), Some(1700000001)));
        assert_eq!(parsed[1], ("git log \n--oneline".to_string(), Some(1700000002)));
    }

    #[test]
    fn bash_history_handles_timestamps_and_plain_lines() {
        let raw = "#1700000010\ncargo test\n# not a timestamp\nls -la\n";
        let parsed = parse_bash_history(raw);
        assert_eq!(
            parsed,
            vec![
                ("cargo test".into(), Some(1700000010)),
                ("# not a timestamp".into(), None),
                ("ls -la".into(), None),
            ]
        );
    }

    #[test]
    fn fish_history_parses_commands_timestamps_and_escapes() {
        let raw = "\
- cmd: echo hello\\nworld
  when: 1700000100
- cmd: printf 'a\\\\b'
  when: 1700000200
  paths:
    - /tmp
";
        let parsed = parse_fish_history(raw);
        assert_eq!(
            parsed,
            vec![
                ("echo hello\nworld".into(), Some(1700000100)),
                ("printf 'a\\b'".into(), Some(1700000200)),
            ]
        );
    }

    #[test]
    fn mixed_dated_and_undated_entries_keep_recent_undated_on_top() {
        let parsed = vec![
            ("git status".into(), Some(1_700_000_000)),
            ("cargo test".into(), None),
        ];
        let (entries, sort_keys) = aggregate_history_entries(parsed);
        let mut hs = HistorySearch::new();
        hs.entries = entries;
        hs.sort_keys = sort_keys;
        hs.recompute_filter();
        assert_eq!(hs.entries[hs.filtered[0]].command, "cargo test");
        assert_eq!(hs.entries[hs.filtered[1]].command, "git status");
        // Undated entry must not display a bogus date.
        assert_eq!(format_time_ago(hs.entries[hs.filtered[0]].timestamp), "-");
    }
}
