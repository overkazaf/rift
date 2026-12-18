/// Display / recording-side switch around [`redact`].
///
/// `mask` used to carry its own prefix scanner that mixed char and byte
/// indices (panicking on non-ASCII input); it now delegates to [`redact`].
pub struct SecretMasker {
    pub enabled: bool,
}

impl SecretMasker {
    pub fn new() -> Self {
        Self { enabled: false }
    }

    /// Redacted copy of `input`, or `None` when masking is off or nothing
    /// secret-looking was found.
    pub fn mask(&self, input: &str) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let (out, n) = redact(input);
        (n > 0).then_some(out)
    }

    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        log::info!(
            "Secret masking: {}",
            if self.enabled { "ON" } else { "OFF" }
        );
    }

    /// Borrow-friendly helper for rendering/export pipelines: returns a
    /// redacted copy only when masking is enabled and secrets are present.
    pub fn mask_cow<'a>(&self, input: &'a str) -> std::borrow::Cow<'a, str> {
        match self.mask(input) {
            Some(redacted) => std::borrow::Cow::Owned(redacted),
            None => std::borrow::Cow::Borrowed(input),
        }
    }
}

// ───────────────────────────────────────────────────────────────────────────
// Outbound redaction for the AI path.
//
// Everything that leaves the machine for an LLM
// goes through `redact` instead: it replaces *every* occurrence, never
// slices inside a multi-byte char and is linear in the input size.
// ───────────────────────────────────────────────────────────────────────────

/// (prefix, minimum total length incl. prefix, label)
const TOKEN_PREFIXES: &[(&str, usize, &str)] = &[
    ("sk-ant-", 20, "anthropic key"),
    ("sk-", 20, "api key"),
    ("sk_live_", 20, "stripe key"),
    ("sk_test_", 20, "stripe key"),
    ("rk_live_", 20, "stripe key"),
    ("ghp_", 20, "github token"),
    ("gho_", 20, "github token"),
    ("ghu_", 20, "github token"),
    ("ghs_", 20, "github token"),
    ("ghr_", 20, "github token"),
    ("github_pat_", 30, "github token"),
    ("glpat-", 20, "gitlab token"),
    ("AKIA", 20, "aws key id"),
    ("ASIA", 20, "aws key id"),
    ("AIza", 39, "google key"),
    ("xoxa-", 15, "slack token"),
    ("xoxb-", 15, "slack token"),
    ("xoxp-", 15, "slack token"),
    ("xoxr-", 15, "slack token"),
    ("xoxs-", 15, "slack token"),
    ("npm_", 20, "npm token"),
    ("pypi-", 20, "pypi token"),
    ("hf_", 30, "hf token"),
    ("shpat_", 20, "shopify token"),
    ("dop_v1_", 20, "digitalocean token"),
];

/// Identifier fragments that make an `NAME=value` / `"name": "value"` pair sensitive.
const SENSITIVE_KEYS: &[&str] = &[
    "password", "passwd", "passphrase", "secret", "token", "api_key", "apikey", "api-key", "access_key",
    "accesskey", "private_key", "privatekey", "signing_key", "encryption_key", "credential",
];

const HEADER_NAMES: &[&str] = &[
    "authorization",
    "x-api-key",
    "x-auth-token",
    "api-key",
    "apikey",
    "cookie",
    "set-cookie",
];

/// Common short English status/prose words that follow `token:` / `password:`
/// in diagnostic messages (e.g. `invalid token: expired`) rather than being
/// actual credential values in YAML/config.
const PROSE_STATUS_WORDS: &[&str] = &[
    "expired",
    "invalid",
    "missing",
    "required",
    "revoked",
    "denied",
    "failed",
    "unknown",
    "empty",
    "found",
    "mismatch",
    "error",
    "timeout",
    "disabled",
    "enabled",
    "accepted",
    "rejected",
    "verified",
    "active",
    "inactive",
    "configured",
    "unchanged",
    "present",
    "absent",
    "needed",
    "optional",
    "detected",
    "refused",
    "unset",
];

fn is_tok(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Replace every secret-looking substring of `input` with `[REDACTED...]`.
/// Returns the new text and the number of replacements.
pub fn redact(input: &str) -> (String, usize) {
    let mut n = 0;
    let mut s = redact_private_keys(input, &mut n);
    s = redact_url_creds(&s, &mut n);
    s = redact_headers(&s, &mut n);
    s = redact_bearer(&s, &mut n);
    s = redact_assignments(&s, &mut n);
    s = redact_prefixed(&s, &mut n);
    s = redact_jwt(&s, &mut n);
    (s, n)
}

fn redact_private_keys(s: &str, n: &mut usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(b) = rest.find("-----BEGIN ") {
        let after = &rest[b + 11..];
        let header_end = after.find("-----").unwrap_or(after.len());
        if !after[..header_end].contains("PRIVATE KEY") {
            out.push_str(&rest[..b + 11]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..b]);
        out.push_str("[REDACTED:private key]");
        *n += 1;
        // Skip to the matching END marker (or to the end of input).
        let from = b + 11 + header_end;
        match rest[from..].find("-----END ") {
            Some(e) => {
                let tail = &rest[from + e + 9..];
                rest = match tail.find("-----") {
                    Some(t) => &tail[t + 5..],
                    None => "",
                };
            }
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}

fn redact_url_creds(s: &str, n: &mut usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("://") {
        let auth_start = p + 3;
        out.push_str(&rest[..auth_start]);
        let tail = &rest[auth_start..];
        let auth_end = tail
            .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>') || c.is_whitespace())
            .unwrap_or(tail.len());
        let auth = &tail[..auth_end];
        match (auth.rfind('@'), auth.find(':')) {
            (Some(at), Some(colon)) if colon < at && at > colon + 1 && !auth[colon + 1..at].starts_with("[REDACTED") => {
                out.push_str(&auth[..colon + 1]);
                out.push_str("[REDACTED]");
                out.push_str(&auth[at..]);
                *n += 1;
            }
            _ => out.push_str(auth),
        }
        rest = &tail[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_headers(s: &str, n: &mut usize) -> String {
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    loop {
        // Find the earliest header name followed by optional closing quote + optional spaces + `:`.
        // Covers both HTTP (`Authorization: Bearer ...`) and JSON (`"Authorization": "Basic ..."`).
        let mut best: Option<(usize, usize)> = None;
        for name in HEADER_NAMES {
            let mut search = pos;
            while let Some(rel) = lower[search..].find(name) {
                let at = search + rel;
                let before_ok = at == 0 || !is_tok(bytes[at - 1]);
                let mut k = at + name.len();
                let quoted_key = matches!(bytes.get(k), Some(b'"' | b'\''));
                if quoted_key {
                    k += 1;
                }
                while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                    k += 1;
                }
                if before_ok && bytes.get(k) == Some(&b':') {
                    let colon_end = k + 1;
                    if best.is_none_or(|(b_at, _)| at < b_at) {
                        best = Some((at, colon_end));
                    }
                    break;
                }
                search = at + name.len();
            }
        }
        let Some((_, vstart)) = best else { break };
        out.push_str(&s[pos..vstart]);

        // Skip leading spaces after `:` to detect JSON quoted values (`"Authorization": "Basic ..."`).
        let mut ws_end = vstart;
        while ws_end < bytes.len() && (bytes[ws_end] == b' ' || bytes[ws_end] == b'\t') {
            ws_end += 1;
        }
        if let Some(&q @ (b'"' | b'\'')) = bytes.get(ws_end) {
            let inner_start = ws_end + 1;
            let inner_end = s[inner_start..]
                .find([q as char, '\n', '\r'])
                .map_or(s.len(), |i| inner_start + i);
            let value = &s[inner_start..inner_end];
            out.push_str(&s[vstart..inner_start]);
            if value.trim().is_empty() || value.trim_start().starts_with("[REDACTED") {
                out.push_str(value);
            } else {
                out.push_str("[REDACTED]");
                *n += 1;
            }
            pos = inner_end;
        } else {
            let line_end = s[vstart..]
                .find(['\n', '\r', '"', '\''])
                .map_or(s.len(), |i| vstart + i);
            let value = &s[vstart..line_end];
            if value.trim().is_empty() || value.trim_start().starts_with("[REDACTED") {
                out.push_str(value);
            } else {
                out.push_str(" [REDACTED]");
                *n += 1;
            }
            pos = line_end;
        }
    }
    out.push_str(&s[pos..]);
    out
}

fn looks_like_auth_credential(scheme: &str, tok: &str) -> bool {
    if tok.len() < 8 || tok.starts_with("[REDACTED") {
        return false;
    }
    if scheme == "bearer" {
        return true;
    }
    // For `Basic`, allow base64 padding `=`; for `Token`, avoid mistaking
    // `key=val` fragments like `password=` for credentials.
    let allow_eq = scheme == "basic";
    let has_digit_or_sym = tok.bytes().any(|b| {
        b.is_ascii_digit() || matches!(b, b'+' | b'/' | b'_' | b'-' | b'.') || (allow_eq && b == b'=')
    });
    let has_upper = tok.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = tok.bytes().any(|b| b.is_ascii_lowercase());
    has_digit_or_sym || (has_upper && has_lower)
}

fn redact_bearer(s: &str, n: &mut usize) -> String {
    const SCHEMES: &[&str] = &["bearer", "basic", "token"];
    let lower = s.to_ascii_lowercase();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    loop {
        let mut best: Option<(usize, &str)> = None;
        for &scheme in SCHEMES {
            let mut search = pos;
            while let Some(rel) = lower[search..].find(scheme) {
                let at = search + rel;
                let before_ok = at == 0 || (!is_tok(bytes[at - 1]) && bytes[at - 1] != b'$');
                let after = at + scheme.len();
                let has_space = bytes.get(after).is_some_and(|&b| b == b' ' || b == b'\t');
                if before_ok && has_space {
                    if best.is_none_or(|(b_at, _)| at < b_at) {
                        best = Some((at, scheme));
                    }
                    break;
                }
                search = after;
            }
        }
        let Some((at, scheme)) = best else { break };
        let mut vstart = at + scheme.len();
        while vstart < bytes.len() && (bytes[vstart] == b' ' || bytes[vstart] == b'\t') {
            vstart += 1;
        }
        let vend = s[vstart..]
            .bytes()
            .position(|b| !(is_tok(b) || matches!(b, b'.' | b'~' | b'+' | b'/' | b'=')))
            .map_or(s.len(), |e| vstart + e);
        out.push_str(&s[pos..vstart]);
        let tok = &s[vstart..vend];
        if looks_like_auth_credential(scheme, tok) {
            out.push_str("[REDACTED]");
            *n += 1;
        } else {
            out.push_str(tok);
        }
        pos = vend;
    }
    out.push_str(&s[pos..]);
    out
}

fn is_shell_var_placeholder(v: &str) -> bool {
    if let Some(inner) = v.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        return !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'+' | b'?'));
    }
    if let Some(rest) = v.strip_prefix('$') {
        // Only treat uppercase env-var references like `$PW` or `$API_KEY` as
        // placeholders; hashes (`$2b$12$...`, `$6$...`) and `$ecret` passwords
        // must be redacted!
        let mut bs = rest.bytes();
        return match bs.next() {
            Some(first) if first.is_ascii_uppercase() || first == b'_' => {
                bs.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            }
            _ => false,
        };
    }
    false
}

fn benign_value(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    l.is_empty()
        || l.starts_with("[redacted")
        || is_shell_var_placeholder(v)
        || (v.starts_with('<') && v.ends_with('>') && v.len() >= 3 && !v.contains(char::is_whitespace))
        || (v.starts_with("{{") && v.ends_with("}}") && v.len() >= 5)
        || l.starts_with("***")
        || matches!(l.as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "none" | "nil" | "0" | "1" | "undefined")
}

fn sensitive_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    SENSITIVE_KEYS.iter().any(|k| l.contains(k))
}

/// Byte range of the value starting at `i` (after the separator): optional
/// quote, then up to whitespace / quote / `&`. Returns (start, end).
fn value_span(s: &str, mut i: usize) -> (usize, usize) {
    let b = s.as_bytes();
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let quote = match b.get(i) {
        Some(&q @ (b'"' | b'\'')) => {
            i += 1;
            Some(q)
        }
        _ => None,
    };
    let start = i;
    let end = s[start..]
        .find(|c: char| match quote {
            Some(q) => c == q as char || c == '\n',
            None => c.is_whitespace() || matches!(c, '"' | '\'' | '&' | ';'),
        })
        .map_or(s.len(), |e| start + e);
    (start, end)
}

fn redact_assignments(s: &str, n: &mut usize) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0; // copied up to here
    let mut i = 0;
    while i < b.len() {
        if !(is_tok(b[i]) || b[i] == b'.') {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < b.len() && (is_tok(b[i]) || b[i] == b'.') {
            i += 1;
        }
        let name = &s[run_start..i];
        if !sensitive_name(name) {
            continue;
        }
        let mut j = i;
        if matches!(b.get(j), Some(b'"' | b'\'')) {
            j += 1;
        }
        let mut k = j;
        while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
            k += 1;
        }
        let colon = match b.get(k) {
            Some(b'=') if b.get(k + 1) != Some(&b'=') => false,
            Some(b':') => true,
            // `--password hunter2` style flags.
            Some(_) if k > j && name.starts_with("--") && b.get(k) != Some(&b'-') => {
                let (vs, ve) = value_span(s, k);
                let v = &s[vs..ve];
                if !benign_value(v) && v.len() >= 3 {
                    out.push_str(&s[pos..vs]);
                    out.push_str("[REDACTED]");
                    *n += 1;
                    pos = ve;
                    i = ve;
                }
                continue;
            }
            _ => continue,
        };
        let (vs, ve) = value_span(s, k + 1);
        let v = &s[vs..ve];
        if benign_value(v) || (colon && v.len() < 6) || v.is_empty() {
            continue;
        }
        // `token: expired` is prose; `password: correcthorsebatterystaple` and
        // `"token": "x"` / `token: abc123` are real credentials.
        let quoted = j > i || (vs > 0 && matches!(b[vs - 1], b'"' | b'\''));
        if colon && !quoted && PROSE_STATUS_WORDS.contains(&v.to_ascii_lowercase().as_str()) {
            continue;
        }
        out.push_str(&s[pos..vs]);
        out.push_str("[REDACTED]");
        *n += 1;
        pos = ve;
        i = ve;
    }
    out.push_str(&s[pos..]);
    out
}

fn redact_prefixed(s: &str, n: &mut usize) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    let mut i = 0;
    while i < b.len() {
        // Only token starts: previous byte must not be part of a word.
        if i > 0 && is_tok(b[i - 1]) {
            i += 1;
            continue;
        }
        let hit = TOKEN_PREFIXES.iter().find(|(p, ..)| b[i..].starts_with(p.as_bytes()));
        let Some(&(prefix, min, label)) = hit else {
            i += 1;
            continue;
        };
        let mut e = i + prefix.len();
        while e < b.len() && is_tok(b[e]) {
            e += 1;
        }
        if e - i >= min {
            out.push_str(&s[pos..i]);
            out.push_str(&format!("[REDACTED:{label}]"));
            *n += 1;
            pos = e;
            i = e;
        } else {
            i += prefix.len();
        }
    }
    out.push_str(&s[pos..]);
    out
}

fn redact_jwt(s: &str, n: &mut usize) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    let mut from = 0;
    while let Some(p) = s[from..].find("eyJ") {
        let i = from + p;
        from = i + 3;
        if i > 0 && is_tok(b[i - 1]) {
            continue;
        }
        let mut e = i;
        let mut segs = 0;
        loop {
            let st = e;
            while e < b.len() && (is_tok(b[e]) || b[e] == b'=') {
                e += 1;
            }
            if e - st < 5 && !(segs == 2 && e > st) {
                break;
            }
            segs += 1;
            if segs == 3 {
                break;
            }
            if b.get(e) == Some(&b'.') {
                e += 1;
            } else {
                break;
            }
        }
        if segs == 3 {
            out.push_str(&s[pos..i]);
            out.push_str("[REDACTED:jwt]");
            *n += 1;
            pos = e;
            from = e;
        }
    }
    out.push_str(&s[pos..]);
    out
}

#[cfg(test)]
mod redact_tests {
    #[test]
    fn masker_delegates_to_redact_and_survives_cjk() {
        let mut m = super::SecretMasker::new();
        assert!(m.mask("sk-abcdefghijklmnopqrstuvwxyz0123").is_none(), "off by default");
        m.enabled = true;
        let out = m.mask("密钥 你好 sk-abcdefghijklmnopqrstuvwxyz0123 结束").unwrap();
        assert!(out.contains("密钥 你好") && out.contains("结束"));
        assert!(!out.contains("abcdefghijklmnopqrstuvwxyz0123"));
        assert!(m.mask("纯中文文本 没有密钥").is_none());
    }

    use super::redact;

    #[test]
    fn audit_sample() {
        let src = "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\nAuthorization: Bearer sk-live-abcdef1234567890\npassword=hunter2\n";
        let (o, n) = redact(src);
        assert!(!o.contains("wJalr") && !o.contains("sk-live") && !o.contains("hunter2"), "{o}");
        assert!(n >= 3);
    }

    #[test]
    fn token_formats() {
        for t in [
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "github_pat_11ABCDEFG0abcdefghijklmnopqrstuvwxyz",
            "sk-proj-abcdefghijklmnopqrstu",
            "sk-ant-api03-abcdefghijklmnop",
            "AKIAIOSFODNN7EXAMPLE",
            "xoxb-123456789012-abcdefghij",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        ] {
            let (o, n) = redact(&format!("x {t} y"));
            assert_eq!(n, 1, "{t} -> {o}");
            assert!(o.starts_with("x [REDACTED") && o.ends_with("] y"), "{o}");
        }
    }

    #[test]
    fn private_key_urls_and_env() {
        let (o, n) = redact("a\n-----BEGIN RSA PRIVATE KEY-----\nMIIE\nabc\n-----END RSA PRIVATE KEY-----\nb");
        assert_eq!(o, "a\n[REDACTED:private key]\nb");
        assert_eq!(n, 1);
        let (o, _) = redact("git clone https://bob:s3cr3tpass@github.com/x/y.git");
        assert_eq!(o, "git clone https://bob:[REDACTED]@github.com/x/y.git");
        let (o, _) = redact("DATABASE_PASSWORD='pa ss' API_TOKEN=abc123 --password hunter2 {\"secret\": \"zzzzzzzz\"}");
        assert!(!o.contains("pa ss") && !o.contains("abc123") && !o.contains("hunter2") && !o.contains("zzzzzzzz"), "{o}");
        let (o, _) = redact("curl -H 'Authorization: Bearer sk-live-abc' x");
        assert_eq!(o, "curl -H 'Authorization: [REDACTED]' x");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for t in [
            "cargo build --release",
            "PWD=/home/me TOKENIZERS_PARALLELISM=false",
            "invalid token: expired",
            "echo $TOKEN password=$PW",
            "task-runner sk-short 中文 ünïcode",
            "ssh git@github.com",
            "https://example.com/a@b",
        ] {
            let (o, n) = redact(t);
            assert_eq!((o.as_str(), n), (t, 0), "{t}");
        }
    }

    #[test]
    fn multibyte_safe_and_linear() {
        let (o, _) = redact("密码 password=中文密码abc 完");
        assert!(o.contains("[REDACTED]") && o.ends_with("完"));
        let big = "A".repeat(5 << 20);
        let t = std::time::Instant::now();
        let _ = redact(&big);
        assert!(t.elapsed().as_secs() < 5);
    }

    #[test]
    fn catches_bcrypt_dollar_unquoted_yaml_and_json_basic_auth() {
        // `$` / `<` / `{{` secrets (not genuine placeholders)
        let (o, _) = redact("password=$2b$12$abcdefghijklmnopqrstuv");
        assert!(!o.contains("2b$12"), "{o}");
        let (o, _) = redact("password=$ecret123");
        assert!(!o.contains("$ecret123"), "{o}");
        let (o, _) = redact("password=<unclosedsecret");
        assert!(!o.contains("unclosedsecret"), "{o}");
        let (o, _) = redact("password={{unclosedsecret");
        assert!(!o.contains("unclosedsecret"), "{o}");

        // Genuine placeholders still preserved
        assert_eq!(redact("password=${DB_PASS} token=<your-token> secret={{SECRET}}").1, 0);

        // Unquoted alphabetic YAML password
        let (o, n) = redact("password: correcthorsebatterystaple");
        assert_eq!(o, "password: [REDACTED]");
        assert_eq!(n, 1);

        // JSON Authorization header + Basic / Token / double-space Bearer
        let (o, _) = redact(r#"{"Authorization": "Basic dXNlcjpwYXNzd29yZA=="}"#);
        assert!(!o.contains("dXNlcjpwYXNzd29yZA=="), "{o}");
        let (o, _) = redact("Bearer  abc123456789");
        assert!(!o.contains("abc123456789"), "{o}");
        let (o, _) = redact("Token 9f86d081884c7d659a2feaa0");
        assert!(!o.contains("9f86d081884c7d659a2feaa0"), "{o}");
    }
}
