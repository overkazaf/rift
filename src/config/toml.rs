use super::{Config, Osc52Policy, RendererMode, Rgb};
use crate::ai::consent::Consent;
use crate::effects::EffectKind;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

/// `--config PATH`: used for both loading and saving.
static CONFIG_PATH_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_config_path(p: PathBuf) {
    let _ = CONFIG_PATH_OVERRIDE.set(p);
}

/// Custom `--config <path>` passed on the CLI, if any.
pub fn config_path_override() -> Option<PathBuf> {
    CONFIG_PATH_OVERRIDE.get().cloned()
}

pub fn clamp_font_size(v: f32) -> f32 {
    if v.is_finite() { v.clamp(super::FONT_SIZE_RANGE.0, super::FONT_SIZE_RANGE.1) } else { Config::default().font_size }
}
pub fn clamp_padding(v: f32) -> f32 {
    if v.is_finite() { v.clamp(super::PADDING_RANGE.0, super::PADDING_RANGE.1) } else { 0.0 }
}

pub fn clamp_opacity(v: f32) -> f32 {
    if v.is_finite() { v.clamp(super::OPACITY_RANGE.0, super::OPACITY_RANGE.1) } else { Config::default().opacity }
}
pub fn clamp_cols(v: i64) -> u16 {
    v.clamp(super::COLS_RANGE.0, super::COLS_RANGE.1) as u16
}
pub fn clamp_rows(v: i64) -> u16 {
    v.clamp(super::ROWS_RANGE.0, super::ROWS_RANGE.1) as u16
}

/// Persist the settings that changed since the file was last written,
/// returning an error message if reading or writing failed.
///
/// This is a *merge*: only the managed keys whose value differs from what the
/// existing file already says are edited in place. Comments, ordering, unknown
/// keys, `[llm]` (including `api_key`) and `[theme.custom]` are left exactly as
/// the user wrote them, and nothing is written at all when nothing changed.
/// Always enforces `0600` permissions on Unix so secrets are never exposed.
pub fn try_save_config(config: &Config) -> Result<(), String> {
    let path = config_path();
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    let Some(out) = compute_saved(existing.as_deref(), config) else { return Ok(()) };
    super::write_atomic_mode(&path, out.as_bytes(), 0o600)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    log::info!("Config saved: {}", path.display());
    Ok(())
}

/// Like [`try_save_config`], logging errors instead of returning them.
pub fn save_config(config: &Config) {
    if let Err(e) = try_save_config(config) {
        log::error!("Save config failed: {e}");
    }
}

enum EditOp {
    Set(String),
    Remove,
}

/// One managed setting mutation in `[section]`.
struct Edit {
    section: &'static str,
    key: &'static str,
    op: EditOp,
}

fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{007f}' => {
                use std::fmt::Write as _;
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn fmt_f(v: f32, decimals: usize) -> String {
    format!("{v:.decimals$}")
}

/// Full serialization of every managed setting (no comments, no `[llm]`:
/// secrets and endpoint choices are never generated). `save_config` does not
/// use this; it merges into the user's file instead.
#[cfg_attr(not(test), allow(dead_code))] // used by the config audit and tests, not by the app
pub fn config_to_toml(config: &Config) -> String {
    apply_edits("", &managed_edits(config, None))
}

/// Diff `config` against what `existing` already yields and return the new
/// file text, or `None` when nothing needs to change.
pub fn compute_saved(existing: Option<&str>, config: &Config) -> Option<String> {
    let base = match existing {
        Some(text) => parse_toml_config(text),
        None => Config::default(),
    };
    let mut edits = managed_edits(config, Some(&base));
    if edits.is_empty() {
        return None;
    }
    // Brand-new config file: explicitly record `theme` so the next launch
    // doesn't treat the new file as a pre-rift-neon legacy config and fall
    // back to `LEGACY_THEME` (`catppuccin-mocha`).
    if existing.is_none() && !edits.iter().any(|e| e.section == "general" && e.key == "theme") {
        edits.insert(0, Edit {
            section: "general",
            key: "theme",
            op: EditOp::Set(quote(&config.theme_name)),
        });
    }
    let out = apply_edits(existing.unwrap_or(""), &edits);
    if existing == Some(out.as_str()) {
        None
    } else {
        Some(out)
    }
}

fn apply_edits(text: &str, edits: &[Edit]) -> String {
    let mut text = text.to_string();
    for e in edits {
        text = match &e.op {
            EditOp::Set(literal) => set_key(&text, e.section, e.key, literal),
            EditOp::Remove => remove_key(&text, e.section, e.key),
        };
    }
    text
}

fn option_as_meta_str(m: crate::input::OptionAsMeta) -> &'static str {
    match m {
        crate::input::OptionAsMeta::Left => "left",
        crate::input::OptionAsMeta::Right => "right",
        crate::input::OptionAsMeta::Both => "both",
        crate::input::OptionAsMeta::None => "none",
    }
}

fn shift_enter_str(m: crate::input::ShiftEnter) -> &'static str {
    match m {
        crate::input::ShiftEnter::EscCr => "esc-cr",
        crate::input::ShiftEnter::CsiU => "csi-u",
        crate::input::ShiftEnter::Lf => "lf",
    }
}

/// The managed settings of `config`; with a `base`, only those that differ.
fn managed_edits(config: &Config, base: Option<&Config>) -> Vec<Edit> {
    let mut edits: Vec<Edit> = Vec::new();
    let no_base = base.is_none();
    let mut push_op = |section: &'static str, key: &'static str, emit: bool, op: EditOp| {
        if emit {
            edits.push(Edit { section, key, op });
        }
    };
    let b = base.unwrap_or(config);

    let fs = clamp_font_size(config.font_size);
    push_op("general", "font_size", no_base || (fs - b.font_size).abs() >= 0.05, EditOp::Set(fmt_f(fs, 1)));
    let (cols, rows) = (clamp_cols(config.cols as i64), clamp_rows(config.rows as i64));
    push_op("general", "cols", no_base || cols != b.cols, EditOp::Set(cols.to_string()));
    push_op("general", "rows", no_base || rows != b.rows, EditOp::Set(rows.to_string()));
    let op = clamp_opacity(config.opacity);
    push_op("general", "opacity", no_base || (op - b.opacity).abs() >= 0.005, EditOp::Set(fmt_f(op, 2)));
    push_op("general", "theme", no_base || config.theme_name != b.theme_name, EditOp::Set(quote(&config.theme_name)));
    let (px, py) = (clamp_padding(config.window_padding_x), clamp_padding(config.window_padding_y));
    push_op("general", "window_padding_x", no_base || (px - b.window_padding_x).abs() >= 0.05, EditOp::Set(fmt_f(px, 1)));
    push_op("general", "window_padding_y", no_base || (py - b.window_padding_y).abs() >= 0.05, EditOp::Set(fmt_f(py, 1)));
    push_op("general", "window_padding_balance", no_base || config.window_padding_balance != b.window_padding_balance, EditOp::Set(config.window_padding_balance.to_string()));
    if let Some(f) = &config.font_family {
        push_op("general", "font_family", no_base || config.font_family != b.font_family, EditOp::Set(quote(f)));
    }
    if let Some(f) = &config.font_path {
        push_op("general", "font_path", no_base || config.font_path != b.font_path, EditOp::Set(quote(f)));
    }
    push_op("general", "effect", no_base || config.effect != b.effect, EditOp::Set(quote(config.effect.map_or("none", |k| k.name()))));
    let ei = if config.effect_intensity.is_finite() {
        config.effect_intensity.clamp(0.0, 1.0)
    } else {
        Config::default().effect_intensity
    };
    push_op("general", "effect_intensity", no_base || (ei - b.effect_intensity).abs() >= 0.005, EditOp::Set(fmt_f(ei, 2)));
    push_op("general", "startup_animation", no_base || config.startup_animation != b.startup_animation, EditOp::Set(config.startup_animation.to_string()));
    push_op("general", "restore_session", no_base || config.restore_session != b.restore_session, EditOp::Set(config.restore_session.to_string()));
    push_op("general", "check_updates", no_base || config.check_updates != b.check_updates, EditOp::Set(config.check_updates.to_string()));
    let sb = config.scrollback_lines.min(1_000_000);
    push_op("general", "scrollback_lines", no_base || sb != b.scrollback_lines, EditOp::Set(sb.to_string()));
    let nas = if config.notify_after_secs.is_finite() {
        config.notify_after_secs.clamp(0.0, 86_400.0)
    } else {
        Config::default().notify_after_secs
    };
    let nas_lit = if (nas * 10.0 - (nas * 10.0).round()).abs() < 1e-4 {
        format!("{nas:.1}")
    } else {
        format!("{nas}")
    };
    push_op("general", "notify_after_secs", no_base || (nas - b.notify_after_secs).abs() >= 0.005, EditOp::Set(nas_lit));
    push_op("general", "copy_on_select", no_base || config.copy_on_select != b.copy_on_select, EditOp::Set(config.copy_on_select.to_string()));
    push_op("general", "scroll_on_input", no_base || config.scroll_on_input != b.scroll_on_input, EditOp::Set(config.scroll_on_input.to_string()));
    push_op("general", "bold_is_bright", no_base || config.bold_is_bright != b.bold_is_bright, EditOp::Set(config.bold_is_bright.to_string()));
    push_op("general", "renderer", no_base || config.renderer != b.renderer, EditOp::Set(quote(config.renderer.as_str())));
    match config.font_ligatures {
        Some(lig) => push_op("general", "font_ligatures", no_base || config.font_ligatures != b.font_ligatures, EditOp::Set(lig.to_string())),
        None if base.is_some() && b.font_ligatures.is_some() => {
            push_op("general", "font_ligatures", true, EditOp::Remove);
        }
        None => {}
    }
    push_op(
        "input",
        "option_as_meta",
        no_base || config.input.option_as_meta != b.input.option_as_meta,
        EditOp::Set(quote(option_as_meta_str(config.input.option_as_meta))),
    );
    push_op(
        "input",
        "shift_enter",
        no_base || config.input.shift_enter != b.input.shift_enter,
        EditOp::Set(quote(shift_enter_str(config.input.shift_enter))),
    );
    push_op("ai", "auto_fix", no_base || config.ai_auto_fix != b.ai_auto_fix, EditOp::Set(config.ai_auto_fix.to_string()));
    push_op("ai", "nl_hash", no_base || config.ai_nl_hash != b.ai_nl_hash, EditOp::Set(config.ai_nl_hash.to_string()));
    if config.ai_consent != Consent::Unset {
        push_op("ai", "consent", no_base || config.ai_consent != b.ai_consent, EditOp::Set(quote(config.ai_consent.as_str())));
    }
    for (key, cur, old) in [
        ("fix_provider", config.ai_routing.fix, b.ai_routing.fix),
        ("nl_provider", config.ai_routing.nl, b.ai_routing.nl),
        ("chat_provider", config.ai_routing.chat, b.ai_routing.chat),
    ] {
        if let Some(r) = cur {
            push_op("ai", key, no_base || cur != old, EditOp::Set(quote(r.as_str())));
        }
    }
    let llm_endpoint_changed =
        config.llm.provider != b.llm.provider || config.llm.api_url != b.llm.api_url;
    if config.llm_persist {
        // Endpoint choice only: `api_key` is never generated. Provider is
        // always written with the section, since it is what makes `[llm]` an
        // explicit opt-in on the next load.
        let fresh = !b.llm_explicit;
        push_op("llm", "provider", no_base || fresh || config.llm.provider != b.llm.provider, EditOp::Set(quote(&config.llm.provider)));
        push_op("llm", "model", no_base || fresh || config.llm.model != b.llm.model, EditOp::Set(quote(&config.llm.model)));
        push_op("llm", "api_url", no_base || fresh || config.llm.api_url != b.llm.api_url, EditOp::Set(quote(&config.llm.api_url)));
        if base.is_some() && llm_endpoint_changed && config.llm.api_key.is_none() {
            push_op("llm", "api_key", true, EditOp::Remove);
        }
    } else if base.is_some() && llm_endpoint_changed && config.llm.api_key.is_none() {
        push_op("llm", "api_key", true, EditOp::Remove);
    }
    push_op("security", "osc52", no_base || config.osc52 != b.osc52, EditOp::Set(quote(config.osc52.as_str())));
    if config.agents.dock_cols != 0 || b.agents.dock_cols != 0 {
        push_op("agents", "dock_cols", no_base || config.agents.dock_cols != b.agents.dock_cols, EditOp::Set(config.agents.dock_cols.to_string()));
    }
    edits
}

/// Alternate sections the loader also checks for a given key so edits update
/// existing keys in place instead of leaving a shadowed duplicate behind.
fn fallback_sections(section: &str, key: &str) -> &'static [&'static str] {
    match (section, key) {
        (
            "general",
            "effect"
            | "effect_intensity"
            | "startup_animation"
            | "restore_session"
            | "check_updates"
            | "scrollback_lines"
            | "notify_after_secs"
            | "copy_on_select"
            | "scroll_on_input"
            | "bold_is_bright"
            | "renderer"
            | "font_ligatures",
        ) => &[""],
        ("input", "option_as_meta" | "shift_enter") => &["general", ""],
        ("security", "osc52") => &["general", ""],
        _ => &[],
    }
}

/// Byte index of the `#` that starts a trailing comment (outside any string).
fn comment_start(line: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if escaped { escaped = false; }
                else if c == '\\' && q == '"' { escaped = true; }
                else if c == q { quote = None; }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '#' => return Some(i),
                _ => {}
            },
        }
    }
    None
}

fn strip_comment(line: &str) -> &str {
    match comment_start(line) {
        Some(i) => &line[..i],
        None => line,
    }
}

fn header_name(line: &str) -> Option<String> {
    let l = strip_comment(line.trim_start_matches('\u{feff}')).trim();
    if l.starts_with('[') && l.ends_with(']') {
        Some(l[1..l.len() - 1].trim().to_string())
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SectionBlock {
    name: String,
    body_start: usize,
    last_key_end: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeyStmt {
    section: String,
    key: String,
    written_key: String,
    start_line: usize,
    end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SectionLoc {
    insert_at: usize,
    hit: Option<KeyStmt>,
}

/// Scan `lines` statement-by-statement, tracking multi-line `[ ... ]` array
/// bracket depth so continuation lines are never mistaken for `[section]`
/// headers or `key = value` assignments.
fn scan_toml(lines: &[String]) -> (Vec<SectionBlock>, Vec<KeyStmt>) {
    let mut blocks = vec![SectionBlock {
        name: String::new(),
        body_start: 0,
        last_key_end: None,
    }];
    let mut stmts = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i].trim_start_matches('\u{feff}');
        let clean = strip_comment(raw).trim();
        if clean.is_empty() {
            i += 1;
            continue;
        }
        if let Some(h) = header_name(raw) {
            blocks.push(SectionBlock {
                name: h,
                body_start: i + 1,
                last_key_end: None,
            });
            i += 1;
            continue;
        }
        if let Some((raw_k, raw_v)) = clean.split_once('=') {
            let written_key = raw_k.trim().to_string();
            let cur_sec = blocks.last().map_or("", |b| b.name.as_str());
            let (sec, key) = if cur_sec.is_empty() {
                if let Some((s, k)) = written_key.split_once('.') {
                    (s.trim().to_string(), k.trim().to_string())
                } else {
                    (String::new(), written_key.clone())
                }
            } else {
                (cur_sec.to_string(), written_key.clone())
            };

            let val_trimmed = raw_v.trim();
            let mut end_line = i;
            if val_trimmed.starts_with('[') {
                let mut depth = bracket_delta(val_trimmed);
                while depth > 0 && end_line + 1 < lines.len() {
                    end_line += 1;
                    let next_raw = lines[end_line].trim_start_matches('\u{feff}');
                    let next_clean = strip_comment(next_raw).trim();
                    if next_clean.is_empty() {
                        continue;
                    }
                    depth += bracket_delta(next_clean);
                }
            }
            if let Some(cur_block) = blocks.last_mut() {
                cur_block.last_key_end = Some(end_line + 1);
            }
            stmts.push(KeyStmt {
                section: sec,
                key,
                written_key,
                start_line: i,
                end_line,
            });
            i = end_line + 1;
            continue;
        }
        i += 1;
    }
    (blocks, stmts)
}

/// Locate the effective section block (last occurrence) and key statement
/// (last occurrence, matching `parse_toml`'s last-write-wins semantics).
fn locate(lines: &[String], section: &str, key: &str) -> Option<SectionLoc> {
    let (blocks, stmts) = scan_toml(lines);
    let hit = stmts
        .iter()
        .rfind(|s| s.section == section && s.key == key)
        .cloned();
    if let Some(block) = blocks.iter().rfind(|b| b.name == section) {
        Some(SectionLoc {
            insert_at: block.last_key_end.unwrap_or(block.body_start),
            hit,
        })
    } else {
        hit.map(|h| SectionLoc {
            insert_at: h.end_line + 1,
            hit: Some(h),
        })
    }
}

/// Set `[section] key = literal` in `text`, replacing the full existing
/// statement span (`start_line..=end_line`, including multi-line arrays) when
/// the key exists (keeping indentation and any trailing comment) and inserting
/// after the `end_line` of the section's last key otherwise.
fn set_key(text: &str, section: &str, key: &str, literal: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(String::from).collect();

    let mut loc = locate(&lines, section, key);
    if loc.as_ref().is_none_or(|l| l.hit.is_none()) {
        for &alt in fallback_sections(section, key) {
            if let Some(found) = locate(&lines, alt, key) {
                if found.hit.is_some() {
                    loc = Some(found);
                    break;
                }
            }
        }
    }

    match loc {
        Some(SectionLoc { hit: Some(stmt), .. }) => {
            let first = &lines[stmt.start_line];
            let bom = if stmt.start_line == 0 && first.starts_with('\u{feff}') { "\u{feff}" } else { "" };
            let first_body = first.trim_start_matches('\u{feff}');
            let indent = first_body[..first_body.len() - first_body.trim_start().len()].to_string();
            let last_body = lines[stmt.end_line].trim_start_matches('\u{feff}');
            let trailing = match comment_start(last_body) {
                Some(ci) => {
                    let ws = last_body[..ci].len() - last_body[..ci].trim_end().len();
                    last_body[ci - ws..].to_string()
                }
                None => String::new(),
            };
            let formatted = format!("{bom}{indent}{} = {literal}{trailing}", stmt.written_key);
            let replacement: Vec<String> = formatted
                .split('\n')
                .map(|s| s.trim_end_matches('\r').to_string())
                .collect();
            lines.splice(stmt.start_line..=stmt.end_line, replacement);
        }
        Some(SectionLoc { insert_at, hit: None, .. }) => {
            lines.insert(insert_at, format!("{key} = {literal}"));
        }
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) { lines.push(String::new()); }
            lines.push(format!("[{section}]"));
            lines.push(format!("{key} = {literal}"));
        }
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// Remove every occurrence of `[section] key = ...` (including multi-line array
/// values and top-level `section.key = ...` dotted entries) from `text`.
fn remove_key(text: &str, section: &str, key: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let had_trailing_nl = text.ends_with('\n');
    let had_bom = text.starts_with('\u{feff}');
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let (_, stmts) = scan_toml(&lines);
    let matches: Vec<KeyStmt> = stmts
        .into_iter()
        .filter(|s| s.section == section && s.key == key)
        .collect();
    if matches.is_empty() {
        return text.to_string();
    }
    for stmt in matches.into_iter().rev() {
        lines.drain(stmt.start_line..=stmt.end_line);
    }
    if lines.is_empty() {
        return if had_bom { "\u{feff}".to_string() } else { String::new() };
    }
    if had_bom && !lines[0].starts_with('\u{feff}') {
        lines[0].insert(0, '\u{feff}');
    }
    let mut out = lines.join(nl);
    if had_trailing_nl {
        out.push_str(nl);
    }
    out
}

pub fn load_config() -> Config {
    let path = config_path();
    let cfg = match std::fs::read_to_string(&path) {
        Ok(content) => {
            log::info!("Loaded config: {}", path.display());
            parse_toml_config(&content)
        }
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("Could not read config {}: {e}; using defaults", path.display());
            }
            let mut c = Config::default();
            finish_llm(&mut c);
            c
        }
    };
    crate::agents::custom::sync(&cfg.agents.custom);
    cfg
}

pub fn config_path() -> PathBuf {
    if let Some(p) = CONFIG_PATH_OVERRIDE.get() {
        return p.clone();
    }
    default_config_path()
}

fn default_config_path() -> PathBuf {
    if let Some(rift_dir) = super::rift_dir() {
        // Primary: ~/.config/rift/config.toml
        let rift = rift_dir.join("config.toml");
        if rift.exists() { return rift; }
        // Fallback: ~/.config/rterm/config.toml (backward compat)
        if let Some(home) = dirs::home_dir() {
            let rterm = home.join(".config").join("rterm").join("config.toml");
            if rterm.exists() { return rterm; }
        }
        return rift;
    }
    PathBuf::from(".").join("rift").join("config.toml")
}

/// Resolve the LLM section after parsing: an environment API key never
/// enables AI by itself; it is only used once `[llm]` is configured or the
/// user consented to cloud AI.
fn finish_llm(c: &mut Config) {
    if !c.llm_explicit {
        match c.ai_consent {
            Consent::Cloud => {
                if let Some(env) = crate::ai::consent::env_candidate() {
                    c.llm.provider = env.provider.into();
                    c.llm.api_url = env.api_url.into();
                    c.llm.model = env.model.into();
                    c.llm.api_key = Some(env.key);
                    c.llm.enabled = true;
                }
            }
            Consent::Local => {
                c.llm = crate::ai::LlmConfig::default();
                c.llm.enabled = true;
            }
            _ => {}
        }
    }
    c.llm.resolve_api_key();
}

fn parse_toml_config(content: &str) -> Config {
    let map = parse_toml(content);
    let mut config = Config::default();

    // Config files that predate the rift-neon default keep their old look.
    if get_str(&map, "general", "theme").is_none() {
        if let Some(theme) = Config::theme_by_name(super::LEGACY_THEME) {
            config.theme = theme;
            config.theme_name = super::LEGACY_THEME.to_string();
        }
    }
    if let Some(v) = get_str(&map, "general", "theme") {
        if let Some(theme) = Config::theme_by_name(&v) {
            config.theme = theme;
            config.theme_name = v;
        } else {
            log::warn!("Unknown theme '{}', using default", v);
        }
    }

    if let Some(v) = get_float(&map, "general", "font_size") {
        config.font_size = clamp_font_size(v);
    }
    if let Some(v) = get_int(&map, "general", "cols") {
        config.cols = clamp_cols(v);
    }
    if let Some(v) = get_int(&map, "general", "rows") {
        config.rows = clamp_rows(v);
    }
    if let Some(v) = get_float(&map, "general", "opacity") {
        config.opacity = clamp_opacity(v);
    }
    if let Some(v) = get_float(&map, "general", "window_padding_x") {
        config.window_padding_x = clamp_padding(v);
    }
    if let Some(v) = get_float(&map, "general", "window_padding_y") {
        config.window_padding_y = clamp_padding(v);
    }
    if let Some(v) = get_int(&map, "general", "window_padding_balance") {
        config.window_padding_balance = v != 0;
    }
    if let Some(v) = get_str(&map, "general", "font_family") {
        config.font_family = Some(v);
    }
    if let Some(v) = get_str(&map, "general", "font_path") {
        config.font_path = Some(v);
    }

    if let Some(v) = get_str(&map, "general", "effect").or_else(|| get_str(&map, "", "effect")) {
        match EffectKind::parse_setting(&v) {
            Some(kind) => config.effect = kind,
            None => log::warn!("Unknown effect '{v}' (valid: crt, glitch, neon, matrix, amber, hologram, none)"),
        }
    }
    if let Some(v) = get_float(&map, "general", "effect_intensity").or_else(|| get_float(&map, "", "effect_intensity")) {
        if v.is_finite() {
            config.effect_intensity = v.clamp(0.0, 1.0);
        }
    }
    config.input = parse_input_config(&map);
    if let Some(v) = get_int(&map, "general", "startup_animation").or_else(|| get_int(&map, "", "startup_animation")) {
        config.startup_animation = v != 0;
    }
    if let Some(v) = get_int(&map, "general", "restore_session").or_else(|| get_int(&map, "", "restore_session")) {
        config.restore_session = v != 0;
    }
    if let Some(v) = get_int(&map, "general", "check_updates").or_else(|| get_int(&map, "", "check_updates")) {
        config.check_updates = v != 0;
    }
    if let Some(v) = get_int(&map, "general", "scrollback_lines").or_else(|| get_int(&map, "", "scrollback_lines")) {
        config.scrollback_lines = (v.max(0) as usize).min(1_000_000);
    }
    if let Some(v) = get_float(&map, "general", "notify_after_secs").or_else(|| get_float(&map, "", "notify_after_secs")) {
        let v = v as f64;
        if v.is_finite() {
            config.notify_after_secs = v.clamp(0.0, 86_400.0);
        }
    }
    if let Some(v) = get_int(&map, "general", "copy_on_select").or_else(|| get_int(&map, "", "copy_on_select")) {
        config.copy_on_select = v != 0;
    }
    if let Some(v) = get_int(&map, "general", "scroll_on_input").or_else(|| get_int(&map, "", "scroll_on_input")) {
        config.scroll_on_input = v != 0;
    }
    if let Some(v) = get_int(&map, "general", "bold_is_bright").or_else(|| get_int(&map, "", "bold_is_bright")) {
        config.bold_is_bright = v != 0;
    }
    if let Some(v) = get_str(&map, "general", "renderer").or_else(|| get_str(&map, "", "renderer")) {
        match RendererMode::parse(&v) {
            Some(m) => config.renderer = m,
            None => log::warn!("Unknown renderer '{v}' (valid: auto, gpu, cpu)"),
        }
    }
    if let Some(v) = get_int(&map, "general", "font_ligatures").or_else(|| get_int(&map, "", "font_ligatures")) {
        config.font_ligatures = Some(v != 0);
    }

    if let Some(fg) = get_rgb(&map, "theme.custom", "fg") {
        config.theme.fg = fg;
    }
    if let Some(bg) = get_rgb(&map, "theme.custom", "bg") {
        config.theme.bg = bg;
    }
    if let Some(cursor) = get_rgb(&map, "theme.custom", "cursor") {
        config.theme.cursor = cursor;
    }
    if let Some(c) = get_rgb(&map, "theme.custom", "selection_bg") {
        config.theme.selection_bg = Some(c);
    }
    if let Some(c) = get_rgb(&map, "theme.custom", "selection_fg") {
        config.theme.selection_fg = Some(c);
    }

    // AI consent + toggles. Auto-fix stays off until the user has consented.
    if let Some(v) = get_str(&map, "ai", "consent") {
        match Consent::parse(&v) {
            Some(c) => config.ai_consent = c,
            None => log::warn!("Unknown [ai] consent '{v}' (valid: cloud, local, declined)"),
        }
    }
    for (key, slot) in [
        ("fix_provider", &mut config.ai_routing.fix),
        ("nl_provider", &mut config.ai_routing.nl),
        ("chat_provider", &mut config.ai_routing.chat),
    ] {
        if let Some(v) = get_str(&map, "ai", key) {
            match crate::ai::local::Route::parse(&v) {
                Some(r) => *slot = Some(r),
                None => log::warn!("Unknown [ai] {key} '{v}' (valid: local, cloud, default)"),
            }
        }
    }
    config.ai_auto_fix = matches!(config.ai_consent, Consent::Cloud | Consent::Local);
    if let Some(v) = get_int(&map, "ai", "auto_fix") {
        config.ai_auto_fix = v != 0;
    }
    if let Some(v) = get_int(&map, "ai", "nl_hash") {
        config.ai_nl_hash = v != 0;
    }

    if let Some(v) = get_str(&map, "security", "osc52")
        .or_else(|| get_str(&map, "general", "osc52"))
        .or_else(|| get_str(&map, "", "osc52"))
    {
        match Osc52Policy::parse(&v) {
            Some(p) => config.osc52 = p,
            None => log::warn!("Unknown [security] osc52 '{v}' (valid: write-only, allow, deny)"),
        }
    }

    // [mcp]: enabled (read tools) and allow_run = "ask" | "never".
    if let Some(v) = get_int(&map, "mcp", "enabled") {
        config.mcp.enabled = v != 0;
    }
    if let Some(v) = get_str(&map, "mcp", "allow_run") {
        match crate::mcp::AllowRun::parse(&v) {
            Some(a) => config.mcp.allow_run = a,
            None => log::warn!("Unknown [mcp] allow_run '{v}' (valid: ask, never)"),
        }
    }

    // [agents]: Agent Mission Control.
    if let Some(v) = get_int(&map, "agents", "enabled") {
        config.agents.enabled = v != 0;
    }
    if let Some(v) = get_int(&map, "agents", "notify") {
        config.agents.notify = v != 0;
    }
    if let Some(v) = get_int(&map, "agents", "sound") {
        config.agents.sound = v != 0;
    }
    if let Some(v) = get_str(&map, "agents", "default_agent") {
        config.agents.default_agent = v;
    }
    if let Some(v) = get_int(&map, "agents", "dock_cols") {
        config.agents.dock_cols = if v <= 0 { 0 } else { (v as usize).clamp(crate::agents::ui::MIN_COLS, crate::agents::ui::MAX_COLS) };
    }
    if let Some(items) = get_str_list(&map, "agents", "approval_patterns") {
        config.agents.approval_patterns = items;
    }

    // [agents.custom.<slug>]: user-defined coding agents.
    let mut custom_sections: Vec<(&str, &str)> = map
        .keys()
        .filter_map(|sec| sec.strip_prefix("agents.custom.").map(|slug| (sec.as_str(), slug)))
        .collect();
    custom_sections.sort_by(|a, b| a.1.cmp(b.1));
    for (sec, raw_slug) in custom_sections {
        let slug = raw_slug.trim().to_ascii_lowercase();
        if slug.is_empty() || slug.chars().any(char::is_whitespace) {
            log::warn!("Ignoring invalid custom agent section '[{sec}]'");
            continue;
        }
        if crate::agents::custom::is_builtin_slug(&slug) {
            log::warn!("Ignoring '[{sec}]': '{slug}' collides with a built-in agent");
            continue;
        }
        let mut custom = crate::agents::CustomAgentConfig::with_defaults(slug);
        if let Some(v) = get_int(&map, sec, "enabled") {
            custom.enabled = v != 0;
        }
        if let Some(v) = get_str(&map, sec, "name") {
            let v = v.trim();
            if !v.is_empty() {
                custom.name = v.to_string();
                custom.glyph = crate::agents::custom::default_glyph(&custom.name, &custom.slug);
            }
        }
        if let Some(v) = get_str(&map, sec, "binary") {
            let v = v.trim();
            if !v.is_empty() {
                custom.binary = v.to_string();
            }
        }
        if let Some(v) = get_str_list(&map, sec, "args") {
            custom.args = v;
        }
        if let Some(v) = get_str_list(&map, sec, "binaries") {
            custom.binaries = v;
        }
        if let Some(v) = get_str_list(&map, sec, "packages") {
            custom.packages = v;
        }
        if let Some(v) = get_str_list(&map, sec, "title_patterns") {
            custom.title_patterns = v;
        }
        if let Some(v) = get_str_list(&map, sec, "non_interactive") {
            custom.non_interactive = v;
        }
        if let Some(v) = get_str_list(&map, sec, "approval_patterns") {
            custom.approval_patterns = v;
        }
        if let Some(v) = get_str(&map, sec, "delivery") {
            match crate::agents::DeliveryHint::parse_dynamic(&v) {
                Some(d) => custom.delivery = d,
                None => log::warn!("Unknown '[{sec}]' delivery '{v}' (valid: auto, positional, typed, flag:-i)"),
            }
        }
        if let Some(v) = get_str(&map, sec, "exit") {
            match crate::agents::ExitSequence::parse(&v) {
                Some(e) => custom.exit = e,
                None => log::warn!("Unknown '[{sec}]' exit '{v}' (valid: ctrl-c, ctrl-d, slash-exit)"),
            }
        }
        if let Some(v) = get_str(&map, sec, "glyph") {
            if let Some(ch) = v.chars().find(|c| !c.is_whitespace()) {
                custom.glyph = ch;
            }
        }
        if let Some(c) = get_rgb(&map, sec, "color") {
            custom.color = c;
        }
        config.agents.custom.push(custom);
    }

    // LLM config: a `[llm]` section with a provider is an explicit opt-in.
    if let Some(v) = get_str(&map, "llm", "provider") {
        config.llm.provider = v;
        config.llm.enabled = true;
        config.llm_explicit = true;
    }
    if let Some(v) = get_str(&map, "llm", "model") {
        config.llm.model = v;
    }
    if let Some(v) = get_str(&map, "llm", "api_url") {
        config.llm.api_url = v;
    }
    if let Some(v) = get_str(&map, "llm", "api_key") {
        config.llm.api_key = Some(v);
    }

    finish_llm(&mut config);
    config.cloud_opt_in = config.ai_consent == Consent::Cloud
        || (config.llm_explicit && !crate::ai::local::routing::is_local(&config.llm));

    config
}

type TomlMap = HashMap<String, HashMap<String, TomlValue>>;

#[derive(Debug, Clone)]
enum TomlValue {
    Str(String),
    Float(f64),
    Int(i64),
    Array(Vec<TomlValue>),
}

/// `shift_enter` / `option_as_meta` (in `[input]`, `[general]` or top level) and
/// the `[keybindings]` section (action = "chord" or ["chord", ...]).
fn parse_input_config(map: &TomlMap) -> crate::input::InputConfig {
    let mut ic = crate::input::InputConfig::default();
    let find = |key: &str| ["input", "general", ""].iter().find_map(|sec| get_str(map, sec, key));
    if let Some(v) = find("shift_enter") {
        match crate::input::ShiftEnter::parse(&v) {
            Some(m) => ic.shift_enter = m,
            None => log::warn!("Unknown shift_enter '{v}' (esc-cr | csi-u | lf)"),
        }
    }
    if let Some(v) = find("option_as_meta") {
        match crate::input::OptionAsMeta::parse(&v) {
            Some(m) => ic.option_as_meta = m,
            None => log::warn!("Unknown option_as_meta '{v}' (left | right | both | none)"),
        }
    }
    if let Some(sec) = map.get("keybindings") {
        let mut entries: Vec<_> = sec.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (action, val) in entries {
            let chords = match val {
                TomlValue::Str(s) => vec![s.clone()],
                TomlValue::Array(items) => items
                    .iter()
                    .filter_map(|v| if let TomlValue::Str(s) = v { Some(s.clone()) } else { None })
                    .collect(),
                _ => continue,
            };
            ic.keybindings.push((action.trim_matches('"').to_string(), chords));
        }
    }
    ic
}

/// Bracket depth delta (`[` = +1, `]` = -1) outside quotes.
fn bracket_delta(s: &str) -> isize {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut delta: isize = 0;
    for c in s.chars() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' && q == '"' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' => delta += 1,
                ']' => delta -= 1,
                _ => {}
            },
        }
    }
    delta
}

/// Split the interior of a TOML array on top-level commas, respecting quotes,
/// backslash escapes, and nested brackets.
fn split_array_items(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth: usize = 0;
    let mut start = 0;
    for (i, c) in inner.char_indices() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' && q == '"' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    let item = inner[start..i].trim();
                    if !item.is_empty() {
                        out.push(item);
                    }
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn parse_toml(content: &str) -> TomlMap {
    let mut map = TomlMap::new();
    let mut section = String::new();
    let mut lines = content.trim_start_matches('\u{feff}').lines();
    while let Some(raw_line) = lines.next() {
        let line = match comment_start(raw_line) { Some(i) => &raw_line[..i], None => raw_line }.trim();
        if line.is_empty() { continue; }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let mut key = key.trim().to_string();
            let mut sec = section.clone();
            // `general.font_size = 22` dotted keys.
            if sec.is_empty() {
                if let Some((s, k)) = key.split_once('.') {
                    sec = s.trim().to_string();
                    key = k.trim().to_string();
                }
            }
            let mut val_buf = val.trim().to_string();
            if val_buf.starts_with('[') {
                let mut depth = bracket_delta(&val_buf);
                while depth > 0 {
                    let Some(next_raw) = lines.next() else { break };
                    let next_clean = match comment_start(next_raw) { Some(i) => &next_raw[..i], None => next_raw }.trim();
                    if next_clean.is_empty() {
                        continue;
                    }
                    depth += bracket_delta(next_clean);
                    val_buf.push(' ');
                    val_buf.push_str(next_clean);
                }
            }
            let parsed = parse_value(val_buf.trim());
            map.entry(sec).or_default().insert(key, parsed);
        }
    }
    map
}

fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('b') => o.push('\u{0008}'),
            Some('f') => o.push('\u{000c}'),
            Some('n') => o.push('\n'),
            Some('t') => o.push('\t'),
            Some('r') => o.push('\r'),
            Some('"') => o.push('"'),
            Some('\\') => o.push('\\'),
            Some(tag @ ('u' | 'U')) => {
                let need = if tag == 'u' { 4 } else { 8 };
                let mut hex = String::with_capacity(need);
                for _ in 0..need {
                    match it.next() {
                        Some(h) => hex.push(h),
                        None => break,
                    }
                }
                if hex.len() == need {
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            o.push(ch);
                            continue;
                        }
                    }
                }
                o.push('\\');
                o.push(tag);
                o.push_str(&hex);
            }
            Some(other) => {
                o.push('\\');
                o.push(other);
            }
            None => o.push('\\'),
        }
    }
    o
}

fn parse_value(s: &str) -> TomlValue {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return TomlValue::Str(unescape(&s[1..s.len() - 1]));
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return TomlValue::Str(s[1..s.len() - 1].to_string());
    }
    if s.starts_with('[') && s.ends_with(']') {
        let inner = s[1..s.len() - 1].trim();
        if inner.is_empty() {
            return TomlValue::Array(Vec::new());
        }
        let items: Vec<TomlValue> = split_array_items(inner).into_iter().map(parse_value).collect();
        return TomlValue::Array(items);
    }
    if s.contains('.') {
        if let Ok(f) = s.parse::<f64>() { return TomlValue::Float(f); }
    }
    if let Ok(i) = s.parse::<i64>() { return TomlValue::Int(i); }
    if s == "true" { return TomlValue::Int(1); }
    if s == "false" { return TomlValue::Int(0); }
    TomlValue::Str(s.to_string())
}

fn get_str(map: &TomlMap, section: &str, key: &str) -> Option<String> {
    match map.get(section)?.get(key)? {
        TomlValue::Str(s) => Some(s.clone()),
        _ => None,
    }
}

fn get_float(map: &TomlMap, section: &str, key: &str) -> Option<f32> {
    match map.get(section)?.get(key)? {
        TomlValue::Float(f) => Some(*f as f32),
        TomlValue::Int(i) => Some(*i as f32),
        _ => None,
    }
}

fn get_int(map: &TomlMap, section: &str, key: &str) -> Option<i64> {
    match map.get(section)?.get(key)? {
        TomlValue::Int(i) => Some(*i),
        TomlValue::Float(f) => Some(*f as i64),
        _ => None,
    }
}

fn get_str_list(map: &TomlMap, section: &str, key: &str) -> Option<Vec<String>> {
    match map.get(section)?.get(key)? {
        TomlValue::Array(items) => Some(
            items
                .iter()
                .filter_map(|v| if let TomlValue::Str(s) = v { Some(s.clone()) } else { None })
                .collect(),
        ),
        TomlValue::Str(s) => Some(vec![s.clone()]),
        _ => None,
    }
}

fn get_rgb(map: &TomlMap, section: &str, key: &str) -> Option<Rgb> {
    match map.get(section)?.get(key)? {
        TomlValue::Array(arr) if arr.len() == 3 => {
            let r = match &arr[0] { TomlValue::Int(v) if (0..=255).contains(v) => *v as u8, _ => return None };
            let g = match &arr[1] { TomlValue::Int(v) if (0..=255).contains(v) => *v as u8, _ => return None };
            let b = match &arr[2] { TomlValue::Int(v) if (0..=255).contains(v) => *v as u8, _ => return None };
            Some((r, g, b))
        }
        TomlValue::Str(s) => crate::agents::custom::parse_hex_rgb(s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notify_after_secs_parses() {
        assert_eq!(parse_toml_config("").notify_after_secs, 10.0);
        assert_eq!(parse_toml_config("notify_after_secs = 30").notify_after_secs, 30.0);
        assert_eq!(parse_toml_config("[general]\nnotify_after_secs = 2.5").notify_after_secs, 2.5);
        assert_eq!(parse_toml_config("notify_after_secs = -4").notify_after_secs, 0.0);
    }

    use super::*;

    #[test]
    fn renderer_and_ligature_settings_parse() {
        let c = parse_toml_config("");
        assert_eq!(c.renderer, RendererMode::Auto);
        assert_eq!(c.font_ligatures, None);
        let c = parse_toml_config("[general]\nrenderer = \"cpu\"\nfont_ligatures = false\n");
        assert_eq!(c.renderer, RendererMode::Cpu);
        assert_eq!(c.font_ligatures, Some(false));
        let c = parse_toml_config("renderer = \"GPU\"\nfont_ligatures = true\n");
        assert_eq!(c.renderer, RendererMode::Gpu);
        assert_eq!(c.font_ligatures, Some(true));
        let c = parse_toml_config("renderer = \"vulkan-or-bust\"\n");
        assert_eq!(c.renderer, RendererMode::Auto, "unknown values keep the default");
    }

    #[test]
    fn agents_section_defaults_and_parses() {
        let c = parse_toml_config("");
        assert!(c.agents.enabled && c.agents.notify && !c.agents.sound);
        assert!(c.agents.approval_patterns.is_empty());
        let c = parse_toml_config(
            "[agents]\nenabled = false\nnotify = false\nsound = true\ndefault_agent = \"codex\"\napproval_patterns = [\"ship it?\", \"CONFIRM\"]\n",
        );
        assert!(!c.agents.enabled && !c.agents.notify && c.agents.sound);
        assert_eq!(c.agents.default_agent, "codex");
        assert_eq!(c.agents.approval_patterns, vec!["ship it?".to_string(), "CONFIRM".to_string()]);
    }

    #[test]
    fn custom_agents_parse_with_defaults_and_preserve_on_save() {
        let toml = r##"
[agents]
default_agent = "mycoder"

[agents.custom.mycoder]
name = "MyCoder"
binary = "mcode"
args = [
  "--tools",
  "read,grep,find,ls", # comma inside quoted string must survive!
  "--mode=fast",
]
binaries = ["mcode", "mycoder-cli"]
packages = ["@acme/mycoder-cli"]
title_patterns = ["mycoder", "mcode"]
non_interactive = ["mcp", "login"]
approval_patterns = ["Yes, proceed with mycoder?"]
delivery = "flag:-i"
exit = "ctrl-d"
glyph = "Z"
color = "#4285F4"

[agents.custom.minimal]
binary = "my-agent"
args = []

[agents.custom.disabled]
enabled = false

[agents.custom.claude]
binary = "fake-claude"

[agents.custom.agy]
binary = "fake-agy"
"##;
        let mut c = parse_toml_config(toml);
        assert_eq!(c.agents.default_agent, "mycoder");
        // Built-in slug collisions ("claude", "agy") are ignored; remaining entries are sorted by slug.
        assert_eq!(c.agents.custom.len(), 3);

        let dis = &c.agents.custom[0];
        assert_eq!(dis.slug, "disabled");
        assert!(!dis.enabled);

        let min = &c.agents.custom[1];
        assert_eq!(min.slug, "minimal");
        assert_eq!(min.name, "Minimal");
        assert_eq!(min.binary, "my-agent");
        assert!(min.args.is_empty(), "empty array [] must not produce an empty string item");
        assert_eq!(min.glyph, 'M');
        assert_eq!(min.delivery, crate::agents::DeliveryHint::Auto);
        assert_eq!(min.exit, crate::agents::ExitSequence::DoubleCtrlC);

        let mc = &c.agents.custom[2];
        assert_eq!(mc.slug, "mycoder");
        assert_eq!(mc.name, "MyCoder");
        assert_eq!(mc.binary, "mcode");
        assert_eq!(mc.args, vec!["--tools", "read,grep,find,ls", "--mode=fast"]);
        assert_eq!(mc.binaries, vec!["mcode", "mycoder-cli"]);
        assert_eq!(mc.packages, vec!["@acme/mycoder-cli"]);
        assert_eq!(mc.title_patterns, vec!["mycoder", "mcode"]);
        assert_eq!(mc.non_interactive, vec!["mcp", "login"]);
        assert_eq!(mc.approval_patterns, vec!["Yes, proceed with mycoder?"]);
        assert_eq!(mc.delivery, crate::agents::DeliveryHint::Flag("-i"));
        assert_eq!(mc.exit, crate::agents::ExitSequence::DoubleCtrlD);
        assert_eq!(mc.glyph, 'Z');
        assert_eq!(mc.color, (0x42, 0x85, 0xF4));
        assert!(mc.enabled);

        // Saving unrelated settings preserves `[agents.custom.*]` verbatim.
        c.font_size = 18.0;
        let saved = compute_saved(Some(toml), &c).expect("should emit diff");
        assert!(saved.contains("[agents.custom.mycoder]"));
        assert!(saved.contains("binary = \"mcode\""));
        assert!(saved.contains("delivery = \"flag:-i\""));
        assert!(saved.contains("exit = \"ctrl-d\""));
        assert!(saved.contains("color = \"#4285F4\""));
    }

    #[test]
    fn copy_on_select_and_scroll_on_input_parse_and_round_trip() {
        let d = parse_toml_config("");
        assert_eq!(d.copy_on_select, !cfg!(target_os = "macos"));
        assert!(d.scroll_on_input);

        let c = Config {
            copy_on_select: !d.copy_on_select,
            scroll_on_input: false,
            ..Config::default()
        };
        let out = compute_saved(None, &c).expect("diff");
        assert!(out.contains(&format!("copy_on_select = {}", c.copy_on_select)));
        assert!(out.contains("scroll_on_input = false"));
        let back = parse_toml_config(&out);
        assert_eq!(back.copy_on_select, c.copy_on_select);
        assert!(!back.scroll_on_input);
    }

    #[test]
    fn non_finite_floats_fall_back_safely() {
        let c = parse_toml_config("[general]\neffect_intensity = 1.0e500\nnotify_after_secs = -1.0e500\n");
        assert!(c.effect_intensity.is_finite());
        assert_eq!(c.effect_intensity, Config::default().effect_intensity);
        assert!(c.notify_after_secs.is_finite());
        assert_eq!(c.notify_after_secs, Config::default().notify_after_secs);
        let bad = Config { effect_intensity: f32::NAN, ..Config::default() };
        let toml = config_to_toml(&bad);
        assert!(!toml.contains("NaN"));
    }

    #[test]
    fn mcp_section_defaults_and_parses() {
        use crate::mcp::AllowRun;
        let c = parse_toml_config("");
        assert!(c.mcp.enabled);
        assert_eq!(c.mcp.allow_run, AllowRun::Ask);
        let c = parse_toml_config("[mcp]\nenabled = false\nallow_run = \"never\"\n");
        assert!(!c.mcp.enabled);
        assert_eq!(c.mcp.allow_run, AllowRun::Never);
        let c = parse_toml_config("[mcp]\nallow_run = \"bogus\"\n");
        assert_eq!(c.mcp.allow_run, AllowRun::Ask, "unknown values keep the safe default");
    }

    #[test]
    fn ai_toggles_default_on_and_parse() {
        let c = parse_toml_config("[general]\nfont_size = 14.0\n");
        // Auto-fix is off until the user has consented to AI.
        assert!(!c.ai_auto_fix && c.ai_nl_hash);
        let c = parse_toml_config("[ai]\nauto_fix = false\nnl_hash = true\n");
        assert!(!c.ai_auto_fix && c.ai_nl_hash);
        let c = parse_toml_config("[ai]\nauto_fix = true\n");
        assert!(c.ai_auto_fix);
        let c = parse_toml_config("[ai]\nconsent = \"local\"\n");
        assert!(c.ai_auto_fix && c.llm.enabled, "consent=local turns on auto-fix and local AI");
        let c = parse_toml_config("[ai]\nconsent = \"declined\"\n");
        assert!(!c.ai_auto_fix && !c.llm.enabled);
    }

    #[test]
    fn effect_settings_round_trip() {
        for kind in EffectKind::ALL.map(Some).into_iter().chain([None]) {
            let c = Config {
                effect: kind,
                effect_intensity: 0.35,
                startup_animation: false,
                ..Config::default()
            };
            let back = parse_toml_config(&config_to_toml(&c));
            assert_eq!(back.effect, kind);
            assert!((back.effect_intensity - 0.35).abs() < 1e-6);
            assert!(!back.startup_animation);
            assert_eq!(back.theme_name, c.theme_name);
        }
    }

    #[test]
    fn check_updates_is_off_by_default_and_round_trips() {
        assert!(!Config::default().check_updates);
        assert!(!parse_toml_config("[general]\nfont_size = 14.0\n").check_updates);
        assert!(parse_toml_config("[general]\ncheck_updates = true\n").check_updates);
        let c = Config { check_updates: true, ..Config::default() };
        assert!(parse_toml_config(&config_to_toml(&c)).check_updates);
    }

    #[test]
    fn effect_parsing_defaults_clamps_and_rejects_junk() {
        let c = parse_toml_config("[general]\nfont_size = 14.0\n");
        assert_eq!(c.effect, None);
        assert!((c.effect_intensity - 0.6).abs() < 1e-6);
        assert!(c.startup_animation);
        let c = parse_toml_config("[general]\neffect = \"hologram\"\neffect_intensity = 7\n");
        assert_eq!(c.effect, Some(EffectKind::Hologram));
        assert_eq!(c.effect_intensity, 1.0);
        let c = parse_toml_config("effect = \"crt\"\n");
        assert_eq!(c.effect, Some(EffectKind::Crt), "top-level key accepted");
        let c = parse_toml_config("[general]\neffect = \"pixelate\"\n");
        assert_eq!(c.effect, None, "removed effects are ignored");
    }

    #[test]
    fn custom_selection_colors_parse() {
        let c = parse_toml_config("[theme.custom]\nselection_bg = [10, 20, 30]\nselection_fg = [240, 240, 240]\n");
        assert_eq!(c.theme.selection_bg, Some((10, 20, 30)));
        assert_eq!(c.theme.selection_fg, Some((240, 240, 240)));
        let c = parse_toml_config("[theme.custom]\nselection_bg = [999, 0, 0]\n");
        assert_eq!(c.theme.selection_bg, None, "invalid colors are ignored");
    }

    #[test]
    fn default_theme_only_applies_to_new_configs() {
        assert_eq!(Config::default().theme_name, "rift-neon");
        let c = parse_toml_config("[general]\nfont_size = 14.0\n");
        assert_eq!(c.theme_name, "catppuccin-mocha", "existing config without theme keeps legacy look");
        let c = parse_toml_config("[general]\ntheme = \"nord\"\n");
        assert_eq!(c.theme_name, "nord");
        let c = parse_toml_config("[general]\ntheme = \"rift-neon\"\n");
        assert_eq!(c.theme.name, "rift-neon");
    }

    #[test]
    fn window_padding_parses_clamps_and_round_trips() {
        let d = parse_toml_config("");
        assert_eq!((d.window_padding_x, d.window_padding_y, d.window_padding_balance), (10.0, 6.0, false));
        let c = parse_toml_config("[general]\nwindow_padding_x = 24\nwindow_padding_y = 7.5\nwindow_padding_balance = true\n");
        assert_eq!((c.window_padding_x, c.window_padding_y, c.window_padding_balance), (24.0, 7.5, true));
        let c = parse_toml_config("[general]\nwindow_padding_x = -3\nwindow_padding_y = 9999\n");
        assert_eq!((c.window_padding_x, c.window_padding_y), (0.0, 200.0));
        // Unchanged padding is not written into an existing file...
        assert!(compute_saved(Some(SAMPLE), &parse_toml_config(SAMPLE)).is_none());
        // ...a changed one is, and reads back the same.
        let mut c = parse_toml_config(SAMPLE);
        c.window_padding_x = 0.0;
        c.window_padding_balance = true;
        let out = compute_saved(Some(SAMPLE), &c).unwrap();
        assert!(out.contains("window_padding_x = 0.0") && out.contains("window_padding_balance = true"), "{out}");
        assert!(!out.contains("window_padding_y"), "{out}");
        let back = parse_toml_config(&out);
        assert_eq!((back.window_padding_x, back.window_padding_y, back.window_padding_balance), (0.0, 6.0, true));
        let full = parse_toml_config(&config_to_toml(&c));
        assert_eq!((full.window_padding_x, full.window_padding_balance), (0.0, true));
    }

    const SAMPLE: &str = "# my rift config\n# keep this comment\n[general]\nfont_size = 17.5 # big\ntheme = \"nord\"\n\n[custom]\nfoo = 1\n\n[llm]\nprovider = \"openai\"\nmodel = \"deepseek-chat\"\napi_url = \"https://api.deepseek.com\"\napi_key = \"sk-secret-in-file\"\n";

    #[test]
    fn save_is_a_noop_when_nothing_changed() {
        let c = parse_toml_config(SAMPLE);
        assert!(compute_saved(Some(SAMPLE), &c).is_none());
    }

    #[test]
    fn save_merges_only_changed_keys_and_keeps_everything_else() {
        let mut c = parse_toml_config(SAMPLE);
        c.font_size = 20.0;
        c.ai_nl_hash = false;
        let out = compute_saved(Some(SAMPLE), &c).unwrap();
        assert!(out.contains("font_size = 20.0 # big"), "{out}");
        assert!(out.contains("# keep this comment") && out.contains("[custom]\nfoo = 1"));
        assert!(out.contains("api_key = \"sk-secret-in-file\""));
        assert!(out.contains("[ai]\nnl_hash = false"), "{out}");
        assert!(!out.contains("cols") && !out.contains("opacity"), "unchanged keys are not added:\n{out}");
        let back = parse_toml_config(&out);
        assert_eq!(back.font_size, 20.0);
        assert!(!back.ai_nl_hash);
    }

    #[test]
    fn save_inserts_into_existing_section_and_keeps_crlf() {
        let src = "[general]\r\ntheme = \"nord\"\r\n\r\n[llm]\r\nprovider = \"openai\"\r\n";
        let mut c = parse_toml_config(src);
        c.opacity = 0.5;
        let out = compute_saved(Some(src), &c).unwrap();
        assert_eq!(out, "[general]\r\ntheme = \"nord\"\r\nopacity = 0.50\r\n\r\n[llm]\r\nprovider = \"openai\"\r\n");
    }

    #[test]
    fn save_never_writes_env_derived_api_keys() {
        let mut c = Config::default();
        c.llm.api_key = Some("sk-from-env".into());
        c.llm.enabled = true;
        c.font_size = 18.0;
        let out = compute_saved(None, &c).unwrap();
        assert!(!out.contains("sk-from-env") && !out.contains("[llm]"), "{out}");
        assert!(out.contains("font_size = 18.0"));
    }

    #[test]
    fn save_clamps_hostile_values_and_edits_top_level_effect_keys() {
        let src = "effect = \"crt\"\n";
        let mut c = parse_toml_config(src);
        c.effect = None;
        c.font_size = 5000.0;
        let out = compute_saved(Some(src), &c).unwrap();
        assert!(out.starts_with("effect = \"none\"\n"), "{out}");
        assert!(out.contains("font_size = 72.0"), "{out}");
    }

    #[test]
    fn consent_and_osc52_round_trip() {
        let c = Config {
            ai_consent: Consent::Declined,
            osc52: Osc52Policy::Deny,
            ..Config::default()
        };
        let out = compute_saved(None, &c).unwrap();
        assert!(out.contains("consent = \"declined\"") && out.contains("osc52 = \"deny\""), "{out}");
        let back = parse_toml_config(&out);
        assert_eq!(back.ai_consent, Consent::Declined);
        assert_eq!(back.osc52, Osc52Policy::Deny);
    }

    #[test]
    fn values_are_sanitised_on_load() {
        let c = parse_toml_config("[general]\nfont_size = 0\ncols = 70000\nrows = -1\nopacity = 99\n");
        assert_eq!((c.font_size, c.cols, c.rows, c.opacity), (6.0, 1000, 10, 1.0));
        let c = parse_toml_config("[general]\nfont_size = 500\nopacity = 0.01\n");
        assert_eq!((c.font_size, c.opacity), (72.0, 0.2));
    }

    #[test]
    fn parser_handles_comments_bom_and_quotes() {
        let c = parse_toml_config("\u{feff}[general]\nfont_size = 22 # bigger\ntheme = 'nord' # dark\nfont_path = \"/tmp/a=b#c.ttf\"\n");
        assert_eq!(c.font_size, 22.0);
        assert_eq!(c.theme_name, "nord");
        assert_eq!(c.font_path.as_deref(), Some("/tmp/a=b#c.ttf"));
    }

    #[test]
    fn local_model_choice_persists_without_api_key() {
        use crate::ai::local::Route;
        let mut c = Config {
            ai_consent: Consent::Local,
            ai_auto_fix: true, // what consent=local implies on load
            theme_name: crate::config::LEGACY_THEME.to_string(), // what a file without `theme` loads as
            llm: crate::ai::LlmConfig {
                provider: "openai-compatible-local".into(),
                model: "qwen2.5-coder-7b".into(),
                api_url: "http://127.0.0.1:1234".into(),
                api_key: Some("sk-secret".into()),
                enabled: true,
            },
            llm_persist: true,
            ..Config::default()
        };
        c.ai_routing.fix = Some(Route::Local);
        c.ai_routing.chat = Some(Route::Default);
        let out = compute_saved(None, &c).unwrap();
        assert!(out.contains("consent = \"local\"") && out.contains("fix_provider = \"local\"") && out.contains("chat_provider = \"default\""), "{out}");
        assert!(out.contains("provider = \"openai-compatible-local\"") && out.contains("model = \"qwen2.5-coder-7b\"") && out.contains("api_url = \"http://127.0.0.1:1234\""), "{out}");
        assert!(!out.contains("sk-secret") && !out.contains("api_key"), "the key is never written: {out}");

        let back = parse_toml_config(&out);
        assert!(back.llm_explicit && back.llm.enabled);
        assert_eq!((back.llm.provider.as_str(), back.llm.model.as_str()), ("openai-compatible-local", "qwen2.5-coder-7b"));
        assert_eq!((back.ai_consent, back.ai_routing.fix, back.ai_routing.nl, back.ai_routing.chat), (Consent::Local, Some(Route::Local), None, Some(Route::Default)));
        assert!(!back.cloud_opt_in, "a local-only setup must not count as a cloud opt-in");
        assert!(compute_saved(Some(&out), &c).is_none(), "second save is a no-op");
    }

    #[test]
    fn switching_models_keeps_the_users_api_key_line() {
        let existing = "[llm]\nprovider = \"openai\"\nmodel = \"gpt-4o\"\napi_url = \"https://api.openai.com\"\napi_key = \"sk-file\"\n";
        let mut c = parse_toml_config(existing);
        assert!(c.cloud_opt_in);
        c.llm.provider = "ollama".into();
        c.llm.model = "llama3.2".into();
        c.llm.api_url = "http://localhost:11434".into();
        c.llm_persist = true;
        let out = compute_saved(Some(existing), &c).unwrap();
        assert!(out.contains("provider = \"ollama\"") && out.contains("model = \"llama3.2\"") && out.contains("api_key = \"sk-file\""), "{out}");
        assert!(!out.contains("gpt-4o"));
    }

    #[test]
    fn unknown_provider_route_is_ignored() {
        let c = parse_toml_config("[ai]\nfix_provider = \"banana\"\nnl_provider = \"CLOUD\"\n");
        assert_eq!((c.ai_routing.fix, c.ai_routing.nl), (None, Some(crate::ai::local::Route::Cloud)));
    }

    #[test]
    fn env_key_alone_leaves_ai_disabled() {
        let mut l = crate::ai::LlmConfig::default();
        // resolve_api_key may fill a key but must never flip `enabled`.
        l.resolve_api_key();
        assert!(!l.enabled);
    }

    #[test]
    fn first_save_for_new_user_emits_theme_preserving_rift_neon() {
        let mut c = Config::default();
        assert_eq!(c.theme_name, "rift-neon");
        c.font_size = 18.0;
        let out = compute_saved(None, &c).expect("should emit diff");
        assert!(out.contains("theme = \"rift-neon\""), "new config must emit theme:\n{out}");
        let back = parse_toml_config(&out);
        assert_eq!(back.theme_name, "rift-neon", "next launch must keep rift-neon, not LEGACY_THEME");
        assert_eq!(back.font_size, 18.0);
        // Second save with no further edits is a no-op.
        assert!(compute_saved(Some(&out), &c).is_none());
    }

    #[test]
    fn scrollback_option_as_meta_and_shift_enter_persist_in_managed_edits() {
        use crate::input::{OptionAsMeta, ShiftEnter};
        let mut c = Config {
            scrollback_lines: 50_000,
            ..Config::default()
        };
        c.input.option_as_meta = OptionAsMeta::Both;
        c.input.shift_enter = ShiftEnter::CsiU;

        let out = compute_saved(None, &c).expect("should emit diff");
        assert!(out.contains("scrollback_lines = 50000"), "{out}");
        assert!(out.contains("option_as_meta = \"both\""), "{out}");
        assert!(out.contains("shift_enter = \"csi-u\""), "{out}");

        let back = parse_toml_config(&out);
        assert_eq!(back.scrollback_lines, 50_000);
        assert_eq!(back.input.option_as_meta, OptionAsMeta::Both);
        assert_eq!(back.input.shift_enter, ShiftEnter::CsiU);
        assert!(compute_saved(Some(&out), &c).is_none(), "second save must be a no-op");
    }

    #[test]
    fn multiline_arrays_do_not_confuse_locate_set_key_or_remove_key() {
        let src = r#"[agents]
approval_patterns = [
  "[general]",
  "font_size = 99",
  ["[security]", "osc52 = \"allow\""],
] # keep trailing comment
"#;
        // 1. Appending a new key to [agents] inserts AFTER the closing `]`, never inside `[ ... ]`.
        let with_dock = set_key(src, "agents", "dock_cols", "36");
        assert!(
            with_dock.contains("] # keep trailing comment\ndock_cols = 36\n"),
            "new key must insert after multiline array end:\n{with_dock}"
        );
        let parsed = parse_toml_config(&with_dock);
        assert_eq!(parsed.agents.dock_cols, 36);
        assert_eq!(parsed.font_size, Config::default().font_size);

        // 2. Setting [general] font_size does NOT match `"font_size = 99"` inside the array.
        let with_fs = set_key(&with_dock, "general", "font_size", "20.0");
        assert!(with_fs.contains("\"font_size = 99\","), "{with_fs}");
        assert!(with_fs.contains("[general]\nfont_size = 20.0\n"), "{with_fs}");
        assert_eq!(parse_toml_config(&with_fs).font_size, 20.0);

        // 3. Replacing the multiline array key replaces start_line..=end_line without orphans.
        let replaced = set_key(&with_fs, "agents", "approval_patterns", "[\"confirm?\"]");
        assert!(
            replaced.contains("approval_patterns = [\"confirm?\"] # keep trailing comment\n"),
            "multiline replacement should preserve closing trailing comment and leave no orphans:\n{replaced}"
        );
        assert!(!replaced.contains("\"font_size = 99\""));
        assert_eq!(
            parse_toml_config(&replaced).agents.approval_patterns,
            vec!["confirm?".to_string()]
        );

        // 4. remove_key deletes a multiline array span completely.
        let removed = remove_key(src, "agents", "approval_patterns");
        assert_eq!(removed, "[agents]\n");
    }

    #[test]
    fn duplicate_sections_and_keys_match_last_occurrence_wins() {
        let src = "[general]\nfont_size = 12.0\nfont_size = 14.0\n\n[custom]\nx = 1\n\n[general]\ntheme = \"nord\"\n";
        assert_eq!(parse_toml_config(src).font_size, 14.0);

        let mut c = parse_toml_config(src);
        c.font_size = 22.0;
        c.opacity = 0.75;
        let out = compute_saved(Some(src), &c).expect("diff");
        // Second `font_size` updated so reload sees 22.0; new `opacity` appended to last `[general]`.
        let back = parse_toml_config(&out);
        assert_eq!(back.font_size, 22.0, "last duplicate key must be updated:\n{out}");
        assert!((back.opacity - 0.75).abs() < 1e-6);
        assert!(
            out.ends_with("[general]\ntheme = \"nord\"\nopacity = 0.75\n"),
            "new key should append to the last matching section:\n{out}"
        );
    }

    #[test]
    fn switching_cloud_llm_to_local_without_api_key_removes_stale_api_key() {
        let existing = "[general]\ntheme = \"rift-neon\"\n\n[llm]\nprovider = \"openai\"\nmodel = \"gpt-4o\"\napi_url = \"https://api.openai.com\"\napi_key = \"sk-cloud-secret\"\n";
        let mut c = parse_toml_config(existing);
        assert_eq!(c.llm.api_key.as_deref(), Some("sk-cloud-secret"));

        // Simulate switching to a local server via model picker (`api_key: None`).
        c.llm.provider = "openai-compatible-local".into();
        c.llm.model = "qwen2.5-coder".into();
        c.llm.api_url = "http://127.0.0.1:8080".into();
        c.llm.api_key = None;
        c.llm_persist = true;

        let out = compute_saved(Some(existing), &c).expect("diff");
        assert!(!out.contains("sk-cloud-secret"), "stale cloud key leaked:\n{out}");
        assert!(!out.contains("api_key"), "stale api_key line must be removed:\n{out}");
        assert!(out.contains("api_url = \"http://127.0.0.1:8080\""), "{out}");

        let raw_map = parse_toml(&out);
        assert!(get_str(&raw_map, "llm", "api_key").is_none());
        let reloaded = parse_toml_config(&out);
        assert_eq!(reloaded.llm.api_url, "http://127.0.0.1:8080");
        assert_ne!(reloaded.llm.api_key.as_deref(), Some("sk-cloud-secret"));
    }

    #[test]
    fn unescape_and_quote_handle_unicode_and_control_characters() {
        assert_eq!(
            unescape(r"a\bb\fc\u0041\u4e2d\U0001F680z"),
            "a\u{0008}b\u{000c}cA中🚀z"
        );
        // Malformed / surrogate escapes never panic and preserve raw text.
        assert_eq!(unescape(r"\u12"), r"\u12");
        assert_eq!(unescape(r"\uZZZZ"), r"\uZZZZ");
        assert_eq!(unescape(r"\uD800"), r"\uD800");
        assert_eq!(unescape(r"\U00110000"), r"\U00110000");

        let raw = "bell:\x07 bs:\x08 ff:\x0c esc:\x1b nul:\x00 del:\x7f nl:\n tab:\t";
        let q = quote(raw);
        assert!(q.contains("\\u0007") && q.contains("\\u0008") && q.contains("\\u000c"));
        assert!(q.contains("\\u001b") && q.contains("\\u0000") && q.contains("\\u007f"));
        assert!(!q.chars().any(|c| (c as u32) < 0x20 || c == '\u{007f}'));
        let map = parse_toml(&format!("[general]\nfont_family = {q}\n"));
        assert_eq!(get_str(&map, "general", "font_family").as_deref(), Some(raw));
    }

    #[test]
    fn fallback_sections_edit_existing_keys_in_place_without_shadowing() {
        let src = "\
restore_session = true
check_updates = false
bold_is_bright = false
renderer = \"auto\"
font_ligatures = false
notify_after_secs = 10.0

[general]
theme = \"rift-neon\"
osc52 = \"write-only\"
";
        let mut c = parse_toml_config(src);
        c.restore_session = false;
        c.check_updates = true;
        c.bold_is_bright = true;
        c.renderer = RendererMode::Cpu;
        c.font_ligatures = Some(true);
        c.notify_after_secs = 25.0;
        c.osc52 = Osc52Policy::Deny;

        let out = compute_saved(Some(src), &c).expect("diff");
        assert!(!out.contains("[security]"), "osc52 in [general] should edit in place:\n{out}");
        assert_eq!(out.matches("restore_session").count(), 1, "{out}");
        assert_eq!(out.matches("check_updates").count(), 1, "{out}");
        assert_eq!(out.matches("bold_is_bright").count(), 1, "{out}");
        assert_eq!(out.matches("renderer").count(), 1, "{out}");
        assert_eq!(out.matches("font_ligatures").count(), 1, "{out}");
        assert_eq!(out.matches("notify_after_secs").count(), 1, "{out}");
        assert_eq!(out.matches("osc52").count(), 1, "{out}");

        let back = parse_toml_config(&out);
        assert!(!back.restore_session);
        assert!(back.check_updates);
        assert!(back.bold_is_bright);
        assert_eq!(back.renderer, RendererMode::Cpu);
        assert_eq!(back.font_ligatures, Some(true));
        assert_eq!(back.notify_after_secs, 25.0);
        assert_eq!(back.osc52, Osc52Policy::Deny);
    }
}
