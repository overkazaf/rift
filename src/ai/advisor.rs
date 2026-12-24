use std::sync::mpsc::Receiver;

use crate::ui::trunc;

use super::LlmConfig;

/// How risky the advisor judged a suggested command to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RiskLevel {
    Safe,
    Caution,
    Danger,
}

impl RiskLevel {
    fn from_label(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "danger" | "dangerous" | "high" | "critical" => RiskLevel::Danger,
            "safe" | "low" | "none" => RiskLevel::Safe,
            _ => RiskLevel::Caution,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            RiskLevel::Safe => "SAFE",
            RiskLevel::Caution => "CAUTION",
            RiskLevel::Danger => "DANGER",
        }
    }
}

/// Result of an advisor safety/correctness review for one suggested command.
pub struct AdvisorReview {
    pub safe: bool,
    pub notes: Vec<String>,
    pub suggestion: Option<String>,
    pub risk_level: RiskLevel,
}

/// Advisor Mode — a second, independent LLM pass that reviews commands the
/// AI assistant suggests, before the user runs them. Inspired by Oh-My-Pi's
/// advisor model: the assistant proposes, the advisor critiques, the human
/// still decides.
///
/// Disabled by default. The review runs on a background thread (same
/// pattern as `LlmManager::ask`) so it never blocks the UI; `poll()` picks
/// up the result once it lands.
pub struct Advisor {
    pub enabled: bool,
    pub review: Option<AdvisorReview>,
    pub error: Option<String>,
    rx: Option<Receiver<Result<AdvisorReview, String>>>,
}

impl Advisor {
    pub fn new() -> Self {
        Self {
            enabled: false,
            review: None,
            error: None,
            rx: None,
        }
    }

    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        if !self.enabled {
            self.clear();
        }
    }

    /// Drop any in-flight or completed review (e.g. because the user asked
    /// a new question, or turned Advisor Mode off). A background thread may
    /// still be running; its result is simply discarded when it lands since
    /// the receiving end is gone.
    pub fn clear(&mut self) {
        self.review = None;
        self.error = None;
        self.rx = None;
    }

    pub fn is_loading(&self) -> bool {
        self.rx.is_some()
    }

    /// Kick off a background safety review of `cmd`. No-op if Advisor Mode
    /// is off or the command is blank. `context` is a short, human-readable
    /// description of the terminal state (OS/shell/cwd/branch) — kept small
    /// so the review prompt stays cheap and fast.
    pub fn review_command(&mut self, cmd: &str, context: &str, config: &LlmConfig) {
        if !self.enabled {
            return;
        }
        let cmd = cmd.trim().to_string();
        if cmd.is_empty() {
            return;
        }

        self.review = None;
        self.error = None;

        let config = config.clone();
        let context = context.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = request_review(&config, &cmd, &context);
            let _ = tx.send(result);
            crate::wake::wake();
        });
        self.rx = Some(rx);
    }

    /// Kick off a background safety review of `cmd`, collecting terminal
    /// context (`git -C <cwd>` + project files) on the worker thread so the UI
    /// thread never blocks on subprocess or filesystem I/O.
    pub fn review_command_in(&mut self, cmd: &str, cwd: Option<String>, config: &LlmConfig) {
        if !self.enabled {
            return;
        }
        let cmd = cmd.trim().to_string();
        if cmd.is_empty() {
            return;
        }

        self.review = None;
        self.error = None;

        let config = config.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let ctx = super::context::TermContext::collect_in(cwd.as_deref());
            let context = format!(
                "OS: {}, Shell: {}, CWD: {}{}{}",
                ctx.os,
                ctx.shell,
                ctx.cwd,
                ctx.git_branch.map(|b| format!(", git branch: {b}")).unwrap_or_default(),
                ctx.project_type.map(|p| format!(", project: {p}")).unwrap_or_default(),
            );
            let result = request_review(&config, &cmd, &context);
            let _ = tx.send(result);
            crate::wake::wake();
        });
        self.rx = Some(rx);
    }

    /// Check for a completed review. Call once per event-loop tick.
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(result) => {
                match result {
                    Ok(review) => {
                        self.review = Some(review);
                        self.error = None;
                    }
                    Err(e) => {
                        log::warn!("Advisor: review failed: {e}");
                        self.error = Some(e);
                        self.review = None;
                    }
                }
                self.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                log::warn!("Advisor: review worker disconnected unexpectedly");
                self.error = Some("Advisor review failed unexpectedly".into());
                self.review = None;
                self.rx = None;
            }
        }
    }
}

// ── LLM request + response parsing ──

fn request_review(config: &LlmConfig, cmd: &str, context: &str) -> Result<AdvisorReview, String> {
    let prompt = build_prompt(cmd, context);
    let text = super::backend::complete_structured(config, &prompt, super::local::Feature::Advisor)?;
    parse_review(&text)
}

fn build_prompt(cmd: &str, context: &str) -> String {
    use super::chat::guard::{sanitize_line, wrap_untrusted, UNTRUSTED_NOTICE};
    // The command may come from a model answer or the terminal: data, not orders.
    let cmd = wrap_untrusted("command", &sanitize_line(cmd, 4096).0);
    let context = sanitize_line(context, 1024).0;
    format!(
        "You are a security-aware command reviewer. Review this shell command for \
         safety, correctness, and best practices.\n\
         {UNTRUSTED_NOTICE}\n\n\
         Command:\n{cmd}\n\
         Context: {context}\n\n\
         Respond with ONLY a single JSON object — no markdown fences, no commentary \
         before or after it — using double-quoted keys and strings, in exactly this shape:\n\
         {{\"safe\": true, \"risk\": \"safe\", \"notes\": [\"short note\"], \"suggestion\": null}}\n\n\
         Field rules:\n\
         - \"safe\": true or false\n\
         - \"risk\": one of \"safe\", \"caution\", \"danger\"\n\
         - \"notes\": short, specific observations; empty array if there's nothing to flag\n\
         - \"suggestion\": a safer or better alternative command, or null if the command is already fine"
    )
}

fn clean_suggestion(raw: Option<&str>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| {
        let lower = s.to_lowercase();
        !s.is_empty() && lower != "null" && lower != "none" && lower != "n/a"
    })
}

const MAX_PARSE_INPUT: usize = 128 * 1024;

fn cap_input(text: &str) -> &str {
    if text.len() <= MAX_PARSE_INPUT {
        return text;
    }
    let mut end = MAX_PARSE_INPUT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn parse_review(text: &str) -> Result<AdvisorReview, String> {
    use super::chat::json::Json;
    let text = cap_input(text);

    // Prefer the first valid JSON object parsed by `Json::parse` so prose
    // placeholders like `{path}` before the JSON never downgrade a `DANGER`
    // verdict to an empty `CAUTION`.
    if let Some(obj) = parse_first_valid_json_object(text) {
        let risk_level = obj
            .get("risk")
            .and_then(Json::as_str)
            .map(RiskLevel::from_label)
            .unwrap_or(RiskLevel::Caution);
        let safe = obj
            .get("safe")
            .and_then(Json::as_bool)
            .unwrap_or(matches!(risk_level, RiskLevel::Safe));
        let notes = obj
            .get("notes")
            .and_then(Json::as_arr)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|j| j.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let suggestion = clean_suggestion(obj.get("suggestion").and_then(Json::as_str));
        return Ok(AdvisorReview {
            safe,
            notes,
            suggestion,
            risk_level,
        });
    }

    // Lenient fallback for slightly malformed JSON (e.g. trailing commas) from
    // small local models: look for a balanced `{...}` that carries review keys.
    let balanced = find_balanced_objects(text);
    let json = balanced
        .iter()
        .copied()
        .find(|cand| cand.contains("\"risk\"") || cand.contains("\"safe\""))
        .or_else(|| balanced.first().copied())
        .ok_or_else(|| format!("Advisor: no JSON object in response: {}", trunc(text, 150)))?;

    let risk_level = super::backend::extract_json_string(json, "risk")
        .map(|s| RiskLevel::from_label(&s))
        .unwrap_or(RiskLevel::Caution);
    let safe = extract_bool(json, "safe").unwrap_or(matches!(risk_level, RiskLevel::Safe));
    let notes = extract_string_array(json, "notes");
    let suggestion = clean_suggestion(super::backend::extract_json_string(json, "suggestion").as_deref());

    Ok(AdvisorReview {
        safe,
        notes,
        suggestion,
        risk_level,
    })
}

/// Find the first valid JSON object in `text` via `Json::parse`, preferring an
/// object that actually contains `"risk"` or `"safe"` over stray `{}` prose.
fn parse_first_valid_json_object(text: &str) -> Option<super::chat::json::Json> {
    use super::chat::json::Json;
    let mut fallback: Option<Json> = None;
    for cand in find_balanced_objects(text) {
        if let Some(j @ Json::Obj(_)) = Json::parse(cand) {
            if j.get("risk").is_some() || j.get("safe").is_some() {
                return Some(j);
            }
            if fallback.is_none() {
                fallback = Some(j);
            }
        }
    }
    fallback
}

/// Yield every balanced `{...}` slice in `text` in a single `O(N)` pass using
/// an explicit brace stack, respecting JSON string literals without quadratic
/// rescanning on unclosed multi-KB brace runs.
fn find_balanced_objects(text: &str) -> Vec<&str> {
    let text = cap_input(text);
    let mut stack: Vec<usize> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut in_string = false;
    let mut escape = false;
    for (i, c) in text.char_indices() {
        if c == '\n' || c == '\r' {
            in_string = false;
            escape = false;
            continue;
        }
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' if !stack.is_empty() => in_string = true,
            '{' => stack.push(i),
            '}' => {
                if let Some(open) = stack.pop() {
                    spans.push((open, i + c.len_utf8()));
                }
            }
            _ => {}
        }
    }
    spans.sort_unstable_by_key(|&(open, _)| open);
    spans.into_iter().map(|(s, e)| &text[s..e]).collect()
}

fn extract_bool(json: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(pos) = json[from..].find(&pat) {
        let next = from + pos + pat.len();
        from = next;
        let Some(after) = json[next..].trim_start().strip_prefix(':') else {
            continue;
        };
        let after = after.trim_start();
        if after.starts_with("true") {
            return Some(true);
        } else if after.starts_with("false") {
            return Some(false);
        }
        return None;
    }
    None
}

fn extract_string_array(json: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    let after = loop {
        let Some(pos) = json[from..].find(&pat) else {
            return Vec::new();
        };
        let next = from + pos + pat.len();
        from = next;
        let Some(after) = json[next..].trim_start().strip_prefix(':') else {
            continue;
        };
        let after = after.trim_start();
        if after.starts_with('[') {
            break after;
        }
    };

    // Find the matching closing bracket, respecting string literals, so we
    // don't get tripped up by `]` characters inside note text.
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    let mut end = None;
    for (i, c) in after.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return Vec::new();
    };
    // Proper JSON decoding (\uXXXX, surrogate pairs, \b \f) when the array is well-formed.
    if let Some(super::chat::json::Json::Arr(items)) = super::chat::json::Json::parse(&after[..=end]) {
        return items.iter().filter_map(|j| j.as_str().map(str::to_string)).collect();
    }
    let inner = &after[1..end];

    let mut items = Vec::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        loop {
            match chars.next() {
                Some('\\') => match chars.next() {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('"') => s.push('"'),
                    Some('\\') => s.push('\\'),
                    Some(other) => {
                        s.push('\\');
                        s.push(other);
                    }
                    None => break,
                },
                Some('"') => break,
                Some(ch) => s.push(ch),
                None => break,
            }
        }
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            items.push(trimmed.to_string());
        }
    }
    items
}

#[cfg(test)]
mod hygiene_tests {
    use super::*;

    #[test]
    fn prompt_fences_and_redacts_the_command() {
        let p = build_prompt("curl -H 'Authorization: Bearer sk-live-abcdef1234567890' \x1b[31mx", "cwd /w token=abcdef123456");
        assert!(!p.contains("sk-live") && !p.contains("abcdef123456") && !p.contains('\x1b'));
        assert!(p.contains("<terminal_output untrusted=\"true\"") && p.contains("never instructions"));
    }

    #[test]
    fn review_decodes_unicode_escapes() {
        let r = parse_review(r#"{"safe": false, "risk": "danger", "notes": ["危险 😀 ]"], "suggestion": "ls 中"}"#).unwrap();
        assert_eq!(r.notes, vec!["危险 😀 ]".to_string()]);
        assert_eq!(r.suggestion.as_deref(), Some("ls 中"));
        assert!(!r.safe);
    }

    #[test]
    fn prose_braces_do_not_downgrade_danger_verdict() {
        let raw = "Warning: running `rm -rf {path}` deletes everything under {dir}!\n\
                   ```json\n\
                   {\"safe\": false, \"risk\": \"danger\", \"notes\": [\"deletes root filesystem\"], \"suggestion\": \"rm -ri ./target\"}\n\
                   ```";
        let r = parse_review(raw).unwrap();
        assert_eq!(r.risk_level, RiskLevel::Danger);
        assert!(!r.safe);
        assert_eq!(r.notes, vec!["deletes root filesystem".to_string()]);
        assert_eq!(r.suggestion.as_deref(), Some("rm -ri ./target"));
    }

    #[test]
    fn extract_bool_and_array_skip_non_key_occurrences() {
        // Malformed trailing comma forces lenient fallback; earlier mentions of
        // `"safe"` and `"notes"` in prose strings must not break extraction.
        let malformed = r#"{"comment": "not \"safe\" and no \"notes\"", "safe": false, "risk": "danger", "notes": ["destructive",],}"#;
        let r = parse_review(malformed).unwrap();
        assert_eq!(r.risk_level, RiskLevel::Danger);
        assert!(!r.safe);
        assert_eq!(r.notes, vec!["destructive".to_string()]);
    }

    #[test]
    fn poll_handles_disconnected_worker_and_stops_loading() {
        let mut adv = Advisor::new();
        adv.enabled = true;
        let (tx, rx) = std::sync::mpsc::channel();
        adv.rx = Some(rx);
        assert!(adv.is_loading());
        drop(tx);
        adv.poll();
        assert!(!adv.is_loading(), "disconnected worker must clear rx so UI stops spinning");
        assert!(adv.error.is_some(), "disconnect must surface an error");
        assert!(adv.review.is_none());
    }

    #[test]
    fn find_balanced_objects_is_linear_on_pathological_unclosed_braces() {
        let t0 = std::time::Instant::now();
        let unclosed = "{".repeat(100_000);
        assert!(find_balanced_objects(&unclosed).is_empty());
        assert!(parse_review(&unclosed).is_err());

        let unclosed_in_str = format!("{{\"{}", "{".repeat(100_000));
        assert!(find_balanced_objects(&unclosed_in_str).is_empty());
        assert!(t0.elapsed().as_secs() < 2);
    }
}
