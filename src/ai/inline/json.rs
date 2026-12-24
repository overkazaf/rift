//! Tiny, tolerant JSON-object extractor for LLM replies.
//!
//! Models wrap JSON in code fences or prose despite instructions, so this
//! scans for the first `{` that starts a well-formed object and parses only
//! that (flat string / null / bool / number values; nested values are skipped).
//! There is no serde dependency in this crate, and replies are tiny.

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    /// Nested object / array (skipped, contents not retained).
    Other,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Object(pub Vec<(String, Val)>);

impl Object {
    pub fn get(&self, key: &str) -> Option<&Val> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// String value for `key`; `None` when missing, null or not a string.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Val::Str(s) => Some(s),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 64;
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

/// First well-formed JSON object found anywhere in `text`.
pub fn parse_first_object(text: &str) -> Option<Object> {
    let text = cap_input(text);
    let chars: Vec<char> = text.chars().collect();
    let mut failed = vec![false; chars.len()];
    for start in 0..chars.len() {
        if chars[start] == '{' && !failed[start] {
            let mut p = Parser {
                c: &chars,
                i: start,
                max_depth_hit: false,
                failed: &mut failed,
            };
            if let Some(obj) = p.object(0) {
                return Some(obj);
            }
        }
    }
    None
}

/// Keys small models use for the command when they ignore the schema.
const COMMAND_KEYS: &[&str] = &["command", "cmd", "fix", "suggestion"];

/// Last-resort reader for replies where no object parses: truncated or
/// trailing-comma JSON, single-quoted pseudo-JSON, `command: ls` lines or a
/// single fenced command, all possibly wrapped in prose. Returns
/// `(command, explanation)`; unsanitized, callers run `sanitize_command`.
///
/// Only call this when [`parse_first_object`] found nothing: a well-formed
/// `{"command": null}` is an answer ("no fix"), not garbage to dig in.
pub fn lenient_reply(raw: &str) -> Option<(String, String)> {
    let raw = cap_input(raw);
    let command = COMMAND_KEYS.iter().find_map(|k| quoted_value(raw, k).or_else(|| line_value(raw, k)))?;
    let explanation = quoted_value(raw, "explanation").or_else(|| line_value(raw, "explanation")).unwrap_or_default();
    Some((command, explanation))
}

fn quoted_value(raw: &str, key: &str) -> Option<String> {
    crate::ai::backend::extract_json_string(raw, key).or_else(|| single_quoted_value(raw, key))
}

/// `'key': 'value'` (Python-dict style).
fn single_quoted_value(raw: &str, key: &str) -> Option<String> {
    let pat = format!("'{key}'");
    let at = raw.find(&pat)?;
    let rest = raw[at + pat.len()..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('\'')?;
    let mut out = String::new();
    let mut it = rest.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next()? {
                'n' => out.push('\n'),
                other => out.push(other),
            },
            '\'' => return Some(out),
            c => out.push(c),
        }
    }
    None
}

/// Strip outer matching quote/backtick pairs (`"..."`, `'...'`, `` `...` ``)
/// ONLY when the opening and closing delimiters match and wrap the entire value
/// (no unescaped delimiter of the same kind inside), so balanced trailing
/// shell quotes such as `echo "hi"` are preserved intact.
fn strip_matching_quotes(mut s: &str) -> &str {
    loop {
        s = s.trim();
        let unwrapped = ['"', '\'', '`'].iter().find_map(|&q| {
            let inner = s.strip_prefix(q)?.strip_suffix(q)?;
            // Make sure `q` doesn't close earlier inside the value (e.g. `"a" "b"`).
            let mut escaped = false;
            for c in inner.chars() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if c == '\\' && q != '\'' {
                    escaped = true;
                    continue;
                }
                if c == q {
                    return None;
                }
            }
            Some(inner)
        });
        match unwrapped {
            Some(inner) => s = inner,
            None => return s,
        }
    }
}

/// `key: value` / `key = value` at the start of a line (bullets and fences
/// ignored); matching outer quotes/backticks and a trailing comma are dropped.
fn line_value(raw: &str, key: &str) -> Option<String> {
    for line in raw.lines() {
        let l = line.trim().trim_start_matches(['-', '*', '`']).trim_start();
        let Some(head) = l.get(..key.len()) else { continue };
        if !head.eq_ignore_ascii_case(key) {
            continue;
        }
        let Some(v) = l[key.len()..].trim_start().strip_prefix([':', '=']) else { continue };
        let v = strip_matching_quotes(v.trim().trim_end_matches(',').trim()).trim();
        if !v.is_empty() && v != "null" {
            return Some(v.to_string());
        }
    }
    None
}

struct Parser<'a> {
    c: &'a [char],
    i: usize,
    max_depth_hit: bool,
    failed: &'a mut [bool],
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn eat(&mut self, ch: char) -> bool {
        self.ws();
        if self.c.get(self.i) == Some(&ch) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn object(&mut self, depth: usize) -> Option<Object> {
        if depth > MAX_DEPTH {
            self.max_depth_hit = true;
            return None;
        }
        self.ws();
        let obj_start = self.i;
        if self.c.get(obj_start) != Some(&'{') || self.failed[obj_start] {
            return None;
        }
        let parsed = self.object_inner(depth);
        if parsed.is_none() && !self.max_depth_hit {
            self.failed[obj_start] = true;
        }
        parsed
    }

    fn object_inner(&mut self, depth: usize) -> Option<Object> {
        if !self.eat('{') {
            return None;
        }
        let mut out = Vec::new();
        if self.eat('}') {
            return Some(Object(out));
        }
        loop {
            self.ws();
            let key = self.string()?;
            if !self.eat(':') {
                return None;
            }
            let val = self.value(depth + 1)?;
            out.push((key, val));
            if self.eat(',') {
                continue;
            }
            if self.eat('}') {
                return Some(Object(out));
            }
            return None;
        }
    }

    fn value(&mut self, depth: usize) -> Option<Val> {
        if depth > MAX_DEPTH {
            self.max_depth_hit = true;
            return None;
        }
        self.ws();
        match *self.c.get(self.i)? {
            '"' => self.string().map(Val::Str),
            '{' => {
                self.object(depth)?;
                Some(Val::Other)
            }
            '[' => self.skip_array(depth).map(|_| Val::Other),
            _ => self.literal(),
        }
    }

    fn skip_array(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            self.max_depth_hit = true;
            return None;
        }
        self.i += 1; // '['
        if self.eat(']') {
            return Some(());
        }
        loop {
            self.value(depth + 1)?;
            if self.eat(',') {
                continue;
            }
            if self.eat(']') {
                return Some(());
            }
            return None;
        }
    }

    fn literal(&mut self) -> Option<Val> {
        let start = self.i;
        while self.i < self.c.len() && !matches!(self.c[self.i], ',' | '}' | ']') && !self.c[self.i].is_whitespace() {
            self.i += 1;
        }
        let word: String = self.c[start..self.i].iter().collect();
        match word.as_str() {
            "null" => Some(Val::Null),
            "true" => Some(Val::Bool(true)),
            "false" => Some(Val::Bool(false)),
            w => w.parse::<f64>().ok().map(Val::Num),
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.c.get(self.i) != Some(&'"') {
            return None;
        }
        self.i += 1;
        let mut s = String::new();
        loop {
            let ch = *self.c.get(self.i)?;
            self.i += 1;
            match ch {
                '"' => return Some(s),
                '\\' => {
                    let e = *self.c.get(self.i)?;
                    self.i += 1;
                    match e {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        'b' => s.push('\u{8}'),
                        'f' => s.push('\u{c}'),
                        '/' => s.push('/'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi)
                                && self.c.get(self.i) == Some(&'\\')
                                && self.c.get(self.i + 1) == Some(&'u')
                            {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                    s.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                } else {
                                    // High surrogate not followed by a low one: replacement char, keep the second escape.
                                    s.push('\u{FFFD}');
                                    s.push(char::from_u32(lo).unwrap_or('\u{FFFD}'));
                                }
                            } else {
                                s.push(char::from_u32(hi).unwrap_or('\u{FFFD}'));
                            }
                        }
                        other => s.push(other),
                    }
                }
                c => s.push(c),
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let d = self.c.get(self.i)?.to_digit(16)?;
            v = v * 16 + d;
            self.i += 1;
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_object() {
        let o = parse_first_object(r#"{"command": "ls -la", "explanation": "list"}"#).unwrap();
        assert_eq!(o.get_str("command"), Some("ls -la"));
        assert_eq!(o.get_str("explanation"), Some("list"));
    }

    #[test]
    fn tolerates_fences_and_prose() {
        let raw = "Sure! Here you go:\n```json\n{\"command\": \"npm install\", \"explanation\": \"missing deps\"}\n```\nHope it helps {really}.";
        let o = parse_first_object(raw).unwrap();
        assert_eq!(o.get_str("command"), Some("npm install"));
    }

    #[test]
    fn null_and_missing_are_not_strings() {
        let o = parse_first_object(r#"{"command": null}"#).unwrap();
        assert_eq!(o.get("command"), Some(&Val::Null));
        assert_eq!(o.get_str("command"), None);
        assert_eq!(o.get_str("nope"), None);
    }

    #[test]
    fn handles_escapes_unicode_and_braces_in_strings() {
        let o = parse_first_object(r#"{"command": "echo \"a}b\" é 😀\n", "n": 3}"#).unwrap();
        assert_eq!(o.get_str("command"), Some("echo \"a}b\" é 😀\n"));
        assert_eq!(o.get("n"), Some(&Val::Num(3.0)));
    }

    #[test]
    fn decodes_u_escapes_cjk_emoji_and_bad_surrogates() {
        let o = parse_first_object(r#"{"a": "\u4e2d\u6587 \ud83d\ude00 \u00e9", "b": "\ud83dA", "c": "\ud83d\u0041", "d": "\ude00x"}"#).unwrap();
        assert_eq!(o.get_str("a"), Some("中文 😀 é"));
        assert_eq!(o.get_str("b"), Some("\u{fffd}A"));
        assert_eq!(o.get_str("c"), Some("\u{fffd}A"));
        assert_eq!(o.get_str("d"), Some("\u{fffd}x"));
    }

    #[test]
    fn skips_nested_values() {
        let o = parse_first_object(r#"{"a": {"b": [1, 2, {"c": "}"}]}, "command": "x"}"#).unwrap();
        assert_eq!(o.get("a"), Some(&Val::Other));
        assert_eq!(o.get_str("command"), Some("x"));
    }

    #[test]
    fn skips_malformed_prefix_object() {
        let o = parse_first_object(r#"use {braces} then {"command": "pwd"}"#).unwrap();
        assert_eq!(o.get_str("command"), Some("pwd"));
    }

    #[test]
    fn lenient_reads_what_strict_parsing_cannot() {
        let cases: &[(&str, &str, &str)] = &[
            // truncated by the token limit
            ("Here is the fix:\n{\"command\": \"git push -u origin main\", \"explanation\": \"set upstr", "git push -u origin main", ""),
            // trailing comma + prose
            ("Sure! {\"command\": \"ls -la\", \"explanation\": \"list\",}", "ls -la", "list"),
            // python-dict quoting
            ("{'command': 'echo it\\'s', 'explanation': 'greet'}", "echo it's", "greet"),
            // key: value lines
            ("The answer:\ncommand: `brew install jq`\nexplanation: missing tool", "brew install jq", "missing tool"),
            ("- Command = \"cargo build\"", "cargo build", ""),
            // alternative key
            ("{\"cmd\": \"pwd\", }", "pwd", ""),
        ];
        for (raw, cmd, expl) in cases {
            assert!(parse_first_object(raw).is_none(), "strict parser should fail on {raw:?}");
            assert_eq!(lenient_reply(raw), Some((cmd.to_string(), expl.to_string())), "{raw:?}");
        }
        for raw in ["", "I cannot help with that.", "the command is not available", "command:", "{\"explanation\": \"x\"}"] {
            assert_eq!(lenient_reply(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn garbage_is_none() {
        assert!(parse_first_object("no json here").is_none());
        assert!(parse_first_object("{\"command\": ").is_none());
        assert!(parse_first_object("").is_none());
    }

    #[test]
    fn line_value_preserves_balanced_shell_quotes() {
        assert_eq!(lenient_reply("command: echo \"hi\""), Some(("echo \"hi\"".into(), "".into())));
        assert_eq!(lenient_reply("command: echo 'hello world'"), Some(("echo 'hello world'".into(), "".into())));
        assert_eq!(lenient_reply("command: `echo \"hi\"`"), Some(("echo \"hi\"".into(), "".into())));
        assert_eq!(lenient_reply("command: \"a\" \"b\""), Some(("\"a\" \"b\"".into(), "".into())));
        assert_eq!(lenient_reply("command: \"cargo build\""), Some(("cargo build".into(), "".into())));
    }

    #[test]
    fn recursion_guard_and_linear_scan_survive_deep_and_malformed_inputs() {
        // 1) Deeply nested arrays/objects (> MAX_DEPTH) must not overflow the stack.
        let deep_arr = format!("{{\"a\": {}0{}, \"command\": \"ls\"}}", "[".repeat(5_000), "]".repeat(5_000));
        assert!(parse_first_object(&deep_arr).is_none());

        let deep_obj = format!("{}{}", "{\"a\":".repeat(5_000), "}".repeat(5_000));
        assert!(parse_first_object(&deep_obj).is_none());

        // 2) Pathological unclosed multi-KB inputs complete in milliseconds, not O(N^2).
        let t0 = std::time::Instant::now();
        let unclosed = format!("{}{}", "{\"a\":".repeat(40), "[1,".repeat(30_000));
        assert!(parse_first_object(&unclosed).is_none());
        let braces = "{".repeat(100_000);
        assert!(parse_first_object(&braces).is_none());
        assert!(t0.elapsed().as_secs() < 2);

        // 3) Oversized input with multi-byte chars at 128 KB boundary stays UTF-8 safe.
        let mut huge = "{\"command\": \"pwd\"} ".to_string();
        huge.push_str(&"中".repeat(60_000));
        assert_eq!(parse_first_object(&huge).unwrap().get_str("command"), Some("pwd"));
    }
}
