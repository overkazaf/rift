//! Host-key verification against `~/.ssh/known_hosts`.
//!
//! Evaluates OpenSSH `known_hosts` entries directly (fail-closed file I/O,
//! space/tab field separators, hostname normalization, `[host]:port`,
//! comma-separated / `!negated` / `*` & `?` wildcard host patterns,
//! `|1|salt|hash` HMAC-SHA1 hashed hostnames, `@revoked` markers, and graceful
//! skipping of unparseable legacy key algorithms on non-revoked lines).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use russh::keys::{ssh_key::PublicKey, HashAlg};

#[derive(Debug, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// The exact key is recorded for this host.
    Known,
    /// Nothing recorded for this algorithm. `other_keys` = the host has
    /// entries of a different key type.
    Unknown { other_keys: bool },
    /// A key of the same type is recorded and differs (or is `@revoked`):
    /// possible MITM / compromised key.
    Mismatch { line: usize },
    /// The file could not be read or parsed; we cannot vouch for the key.
    Unreadable(String),
}

/// Return `~/.ssh/known_hosts`, or `None` when the user's home directory
/// cannot be resolved (never falls back to a relative `.ssh/known_hosts`).
pub fn known_hosts_path() -> Option<PathBuf> {
    known_hosts_path_from_home(dirs::home_dir())
}

fn known_hosts_path_from_home(home: Option<PathBuf>) -> Option<PathBuf> {
    home.filter(|h| !h.as_os_str().is_empty())
        .map(|h| h.join(".ssh").join("known_hosts"))
}

/// Pure decision: compare `presented` with ALL recorded `(line, key)` pairs
/// that matched the host. A matching key anywhere wins (supporting rotated /
/// load-balanced multi-key hosts); `Mismatch` is returned only when at least
/// one key of the same algorithm existed and none matched.
pub fn classify(recorded: &[(usize, PublicKey)], presented: &PublicKey) -> HostKeyStatus {
    let mut first_mismatch: Option<usize> = None;
    let mut other = false;
    for (line, key) in recorded {
        if key.algorithm() == presented.algorithm() {
            if key.key_data() == presented.key_data() {
                return HostKeyStatus::Known;
            }
            if first_mismatch.is_none() {
                first_mismatch = Some(*line);
            }
        } else {
            other = true;
        }
    }
    if let Some(line) = first_mismatch {
        HostKeyStatus::Mismatch { line }
    } else {
        HostKeyStatus::Unknown { other_keys: other }
    }
}

fn normalize_host(host: &str) -> String {
    let trimmed = host.trim().trim_end_matches('.');
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed.trim_end_matches('.').to_ascii_lowercase()
}

fn format_host_port(norm_host: &str, port: u16) -> String {
    if port == 22 {
        norm_host.to_string()
    } else {
        format!("[{norm_host}]:{port}")
    }
}

fn normalize_pattern_entry(entry: &str) -> String {
    let trimmed = entry.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((h, after)) = rest.split_once(']') {
            return format!(
                "[{}]{}",
                h.trim_end_matches('.').to_ascii_lowercase(),
                after.to_ascii_lowercase()
            );
        }
    }
    trimmed.trim_end_matches('.').to_ascii_lowercase()
}

/// Iterative glob matcher supporting `*` (0+ chars) and `?` (1 char).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// RFC 3174 SHA-1 digest used solely for OpenSSH `|1|salt|hash` host lookup.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while !(msg.len() + 8).is_multiple_of(64) {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (slot, &word) in w.iter_mut().take(16).zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// RFC 2104 HMAC-SHA1.
fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1_digest(key);
        key_block[..20].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    for &kb in &key_block {
        inner.push(kb ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha1_digest(&inner);

    let mut outer = [0u8; 64 + 20];
    for (dst, &kb) in outer[..64].iter_mut().zip(key_block.iter()) {
        *dst = kb ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha1_digest(&outer)
}

fn match_hashed_hostname(target: &str, entry: &str) -> bool {
    let Some(rest) = entry.strip_prefix("|1|") else {
        return false;
    };
    let Some((salt_b64, hash_b64)) = rest.split_once('|') else {
        return false;
    };
    if salt_b64.is_empty() || hash_b64.is_empty() || hash_b64.contains('|') {
        return false;
    }
    let (Ok(salt), Ok(hash)) = (
        crate::tools::codec::base64_decode(salt_b64),
        crate::tools::codec::base64_decode(hash_b64),
    ) else {
        return false;
    };
    if salt.is_empty() || hash.len() != 20 {
        return false;
    }
    let mac = hmac_sha1(&salt, target.as_bytes());
    let mut diff = 0u8;
    for (&a, &b) in hash.iter().zip(mac.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn match_host_patterns(target: &str, hosts_field: &str) -> bool {
    let mut matched = false;
    for sub in hosts_field.split(',') {
        if sub.is_empty() {
            continue;
        }
        if let Some(neg) = sub.strip_prefix('!') {
            if !neg.is_empty() && wildcard_match(&normalize_pattern_entry(neg), target) {
                return false;
            }
        } else if sub.starts_with("|1|") {
            if match_hashed_hostname(target, sub) {
                matched = true;
            }
        } else if !sub.starts_with('|') && wildcard_match(&normalize_pattern_entry(sub), target) {
            matched = true;
        }
    }
    matched
}

fn parse_line_pubkey(alg_field: &str, b64_field: &str) -> Option<PublicKey> {
    PublicKey::from_openssh(&format!("{alg_field} {b64_field}")).ok()
}

pub fn check(host: &str, port: u16, key: &PublicKey, path: &Path) -> HostKeyStatus {
    let norm_host = normalize_host(host);
    if norm_host.is_empty() {
        return HostKeyStatus::Unreadable("empty hostname".into());
    }
    let target = format_host_port(&norm_host, port);

    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return HostKeyStatus::Unknown { other_keys: false };
        }
        Err(e) => return HostKeyStatus::Unreadable(e.to_string()),
    };

    let mut reader = BufReader::new(file);
    let mut raw = Vec::new();
    let mut line_num = 0usize;
    let mut recorded: Vec<(usize, PublicKey)> = Vec::new();

    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return HostKeyStatus::Unreadable(e.to_string()),
        }
        line_num += 1;
        let line_cow = String::from_utf8_lossy(&raw);
        let trimmed = line_cow.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let mut tokens = trimmed.split_ascii_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };
        let (marker, hosts_field) = if first.starts_with('@') {
            let Some(h) = tokens.next() else {
                if first == "@revoked" {
                    return HostKeyStatus::Unreadable(format!(
                        "malformed @revoked entry at line {line_num}"
                    ));
                }
                continue;
            };
            (Some(first), h)
        } else {
            (None, first)
        };

        let (Some(alg_field), Some(b64_field)) = (tokens.next(), tokens.next()) else {
            if marker == Some("@revoked") && match_host_patterns(&target, hosts_field) {
                return HostKeyStatus::Unreadable(format!(
                    "malformed @revoked entry at line {line_num}"
                ));
            }
            continue;
        };

        match marker {
            Some("@revoked") => {
                let host_matches = match_host_patterns(&target, hosts_field);
                match parse_line_pubkey(alg_field, b64_field) {
                    Some(pk) => {
                        if pk.key_data() == key.key_data() {
                            return HostKeyStatus::Mismatch { line: line_num };
                        }
                    }
                    None => {
                        if host_matches && alg_field == key.algorithm().as_str() {
                            return HostKeyStatus::Mismatch { line: line_num };
                        }
                    }
                }
            }
            Some(_) => {
                // Skip @cert-authority and other markers so CA keys are not mistaken for leaf keys.
            }
            None => {
                if match_host_patterns(&target, hosts_field) {
                    if let Some(pk) = parse_line_pubkey(alg_field, b64_field) {
                        recorded.push((line_num, pk));
                    }
                }
            }
        }
    }

    classify(&recorded, key)
}

/// Atomically append the key to `known_hosts`, creating `~/.ssh` with `0700`
/// if missing and writing `known_hosts` with mode `0600`.
pub fn learn(host: &str, port: u16, key: &PublicKey, path: &Path) -> Result<(), String> {
    let norm_host = normalize_host(host);
    if norm_host.is_empty()
        || norm_host.starts_with(['@', '#', '|', '!'])
        || norm_host
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_control() || matches!(c, ',' | '*' | '?'))
    {
        return Err(format!("invalid hostname for known_hosts: {host:?}"));
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("chmod {}: {e}", parent.display()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }

    let mut content = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("read {}: {e}", path.display())),
    };
    if !content.is_empty() && !content.ends_with(b"\n") {
        content.push(b'\n');
    }

    let target = format_host_port(&norm_host, port);
    let openssh_key = PublicKey::from(key.key_data().clone())
        .to_openssh()
        .map_err(|e| e.to_string())?;
    content.extend_from_slice(format!("{target} {openssh_key}\n").as_bytes());

    crate::config::write_atomic_mode(path, &content, 0o600).map_err(|e| e.to_string())
}

/// `SHA256:...` fingerprint, as shown by `ssh-keygen -l`.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub fn key_type(key: &PublicKey) -> String {
    key.algorithm().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real keys from ssh-keygen: two ed25519 and one ecdsa (a different type).
    const ED_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIAosITxL2LkDCNXUgylBm4oj5v+6gHVNBvcE0qHeUmOn";
    const ED_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIG0IpVC8KNa8BxNIejO3q1jmZEGkjOn2/2zf3gxxYdN+";
    const ECDSA: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBK7y9c+VhOawIeuolWTAf5mIzLnEHhPBUDcU3TtP734cU58Tlkc+etKRQvJHi+CkQGb+DmETdb5LyBC1tMBSuEg=";

    fn key(b64: &str) -> PublicKey {
        russh::keys::parse_public_key_base64(b64).expect("test key parses")
    }

    fn tmp(name: &str, content: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rift-kh-{}-{name}", std::process::id()));
        std::fs::write(&d, content).unwrap();
        d
    }

    #[test]
    fn classify_known_mismatch_unknown() {
        let (a, b, e) = (key(ED_A), key(ED_B), key(ECDSA));
        assert_eq!(classify(&[], &a), HostKeyStatus::Unknown { other_keys: false });
        assert_eq!(classify(&[(3, a.clone())], &a), HostKeyStatus::Known);
        assert_eq!(classify(&[(3, a.clone())], &b), HostKeyStatus::Mismatch { line: 3 });
        assert_eq!(classify(&[(1, e.clone())], &a), HostKeyStatus::Unknown { other_keys: true });
        // A matching key anywhere wins over unrelated entries.
        assert_eq!(classify(&[(1, e), (2, a.clone())], &a), HostKeyStatus::Known);
    }

    #[test]
    fn classify_multi_key_same_algorithm_matches_second_entry() {
        let (a, b) = (key(ED_A), key(ED_B));
        // Load-balanced / rotated host with two ed25519 keys recorded:
        // presenting the second recorded key must NOT trigger false MITM Mismatch.
        assert_eq!(classify(&[(1, a.clone()), (2, b.clone())], &b), HostKeyStatus::Known);
        assert_eq!(classify(&[(1, a.clone()), (2, b.clone())], &a), HostKeyStatus::Known);
    }

    #[test]
    fn known_hosts_path_never_falls_back_to_relative_when_home_unset() {
        assert_eq!(known_hosts_path_from_home(None), None);
        assert_eq!(known_hosts_path_from_home(Some(PathBuf::new())), None);
        assert_eq!(
            known_hosts_path_from_home(Some(PathBuf::from("/Users/alice"))),
            Some(PathBuf::from("/Users/alice/.ssh/known_hosts"))
        );
    }

    #[test]
    fn file_lookup_handles_ports_comments_and_missing_file() {
        let a = key(ED_A);
        let b = key(ED_B);
        let p = tmp("lookup", &format!(
            "# comment\nexample.com ssh-ed25519 {ED_A}\n[ex.org]:2222 ssh-ed25519 {ED_B}\n"
        ));
        assert_eq!(check("example.com", 22, &a, &p), HostKeyStatus::Known);
        assert_eq!(check("example.com", 22, &b, &p), HostKeyStatus::Mismatch { line: 2 });
        assert_eq!(check("ex.org", 2222, &b, &p), HostKeyStatus::Known);
        // Port is part of the identity: [ex.org]:22 is a different host.
        assert_eq!(check("ex.org", 22, &b, &p), HostKeyStatus::Unknown { other_keys: false });
        assert_eq!(check("other.net", 22, &a, &p), HostKeyStatus::Unknown { other_keys: false });
        let _ = std::fs::remove_file(&p);
        assert_eq!(check("example.com", 22, &a, Path::new("/nonexistent/known_hosts")), HostKeyStatus::Unknown { other_keys: false });
    }

    #[test]
    fn fail_closed_on_permission_denied_or_directory_io_error() {
        let a = key(ED_A);
        // Directory instead of file triggers EISDIR on read -> must fail closed as Unreadable.
        let dir = std::env::temp_dir().join(format!("rift-kh-dir-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(
            matches!(check("example.com", 22, &a, &dir), HostKeyStatus::Unreadable(_)),
            "reading a directory as known_hosts must fail closed"
        );
        let _ = std::fs::remove_dir_all(&dir);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = tmp("unreadable", &format!("example.com ssh-ed25519 {ED_A}\n"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Non-root users get PermissionDenied -> must return Unreadable, NEVER Unknown!
            if unsafe { libc::geteuid() } != 0 {
                assert!(
                    matches!(check("example.com", 22, &a, &p), HostKeyStatus::Unreadable(_)),
                    "0000 known_hosts must return Unreadable, not Unknown"
                );
            }
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn supports_tabs_normalization_wildcards_negation_hashed_revoked_and_legacy_skip() {
        let a = key(ED_A);
        let b = key(ED_B);
        let e = key(ECDSA);
        // Real OpenSSH |1|salt|hash entries:
        // salt = O33ESRMWPVkMYIwJ1Uw+n877jTo=
        // HMAC-SHA1(salt, "example.com")   = nuuC5vEqXlEZ/8BXQR7m619W6Ak=
        // HMAC-SHA1(salt, "[ex.org]:2222") = o3mYvGSPNOpxwMeYUHRpsElpwn8=
        let content = format!(
            "# Tab-separated + trailing comment + legacy unparseable line before valid key\n\
             example.com\tssh-dss\tNOT_VALID_BASE64_LEGACY_KEY\tlegacy@host\n\
             |1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak=\tssh-ed25519\t{ED_A}\tuser@box\n\
             |1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|o3mYvGSPNOpxwMeYUHRpsElpwn8= ecdsa-sha2-nistp256 {ECDSA}\n\
             *.corp.internal,!revoked-host.corp.internal ssh-ed25519 {ED_A}\n\
             @cert-authority *.corp.internal ssh-ed25519 {ED_B}\n\
             normal.host ssh-ed25519 {ED_B}\n\
             @revoked normal.host ssh-ed25519 {ED_B}\n"
        );
        let p = tmp("openssh-full", &content);

        // Hashed lookup works even with uppercase + trailing dot input, and skips the broken ssh-dss line!
        assert_eq!(check("  EXAMPLE.COM. ", 22, &a, &p), HostKeyStatus::Known);
        assert!(matches!(check("example.com", 22, &b, &p), HostKeyStatus::Mismatch { .. }));

        // Hashed [host]:port lookup works with normalization.
        assert_eq!(check("EX.ORG.", 2222, &e, &p), HostKeyStatus::Known);

        // Wildcard + !negation + @cert-authority skipping:
        assert_eq!(check("app1.corp.internal", 22, &a, &p), HostKeyStatus::Known);
        assert_eq!(
            check("revoked-host.corp.internal", 22, &a, &p),
            HostKeyStatus::Unknown { other_keys: false }
        );

        // @revoked overrides an earlier Known line and rejects the key with Mismatch!
        assert!(matches!(check("normal.host", 22, &b, &p), HostKeyStatus::Mismatch { .. }));
        // Even presenting a @revoked key under a different hostname is rejected!
        assert!(matches!(check("brand-new.host", 22, &b, &p), HostKeyStatus::Mismatch { .. }));

        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn learn_creates_0700_dir_0600_file_preserves_missing_newline_and_round_trips() {
        let a = key(ED_A);
        let b = key(ED_B);
        let root = std::env::temp_dir().join(format!("rift-kh-{}-atomic", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ssh_dir = root.join(".ssh");
        let kh_path = ssh_dir.join("known_hosts");

        learn("New.Host.", 2200, &a, &kh_path).unwrap();
        assert_eq!(check("new.host", 2200, &a, &kh_path), HostKeyStatus::Known);
        assert_eq!(check("new.host", 22, &a, &kh_path), HostKeyStatus::Unknown { other_keys: false });

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&ssh_dir).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(&kh_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, ".ssh dir must be 0700, got {dir_mode:o}");
            assert_eq!(file_mode, 0o600, "known_hosts must be 0600, got {file_mode:o}");
        }

        // Write an existing file WITHOUT trailing newline and weakened 0644 perms;
        // learn() must insert '\n', preserve the first entry, and restore 0600!
        std::fs::write(&kh_path, format!("first.host ssh-ed25519 {ED_A}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&kh_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        learn("second.host", 22, &b, &kh_path).unwrap();
        assert_eq!(check("first.host", 22, &a, &kh_path), HostKeyStatus::Known);
        assert_eq!(check("second.host", 22, &b, &kh_path), HostKeyStatus::Known);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&kh_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "known_hosts must be tightened back to 0600");
        }

        // Reject hostname injection characters in learn().
        assert!(learn("bad.host\ninjected", 22, &a, &kh_path).is_err());
        assert!(learn("@revoked", 22, &a, &kh_path).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fingerprint_looks_like_openssh() {
        let f = fingerprint(&key(ED_A));
        assert!(f.starts_with("SHA256:") && f.len() == 7 + 43, "{f}");
        assert_eq!(key_type(&key(ED_A)), "ssh-ed25519");
    }
}
