use std::path::PathBuf;

use crate::ai::chat::json::{quote, Json};
use crate::ai::profile::{ensure_private_dir, rift_config_dir};
use crate::tools::secret_mask;

pub struct KnowledgeBase {
    cache_dir: PathBuf,
}

impl KnowledgeBase {
    pub fn new() -> Self {
        // Lazily create `knowledge/` only when caching an entry so startup
        // (`LlmManager::new`) never touches the filesystem eagerly.
        Self::new_in(rift_config_dir().join("knowledge"))
    }

    pub(crate) fn new_in(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    pub fn cache_response(&self, question: &str, answer: &str) {
        let (q_clean, _) = secret_mask::redact(question);
        let (a_clean, _) = secret_mask::redact(answer);
        if ensure_private_dir(&self.cache_dir).is_err() {
            return;
        }
        let hash = simple_hash(&q_clean);
        let path = self.cache_dir.join(format!("{hash:016x}.json"));
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let json = format!("{{\"q\":{},\"a\":{},\"t\":{ts}}}\n", quote(&q_clean), quote(&a_clean));
        let _ = crate::config::write_atomic_mode(&path, json.as_bytes(), 0o600);
    }

    pub fn lookup(&self, question: &str) -> Option<String> {
        let (q_clean, _) = secret_mask::redact(question);
        let hash = simple_hash(&q_clean);
        let path = self.cache_dir.join(format!("{hash:016x}.json"));
        let content = std::fs::read_to_string(path).ok()?;
        let j = Json::parse(content.trim())?;
        if let Some(cached_q) = j.get("q").and_then(Json::as_str) {
            if cached_q != q_clean {
                return None;
            }
        }
        j.get("a").and_then(Json::as_str).map(|a| secret_mask::redact(a).0)
    }
}

fn simple_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_0700_dir_atomic_0600_redacted_cache_roundtrip() {
        let dir = std::env::temp_dir()
            .join(format!("rift-kb-test-{}", std::process::id()))
            .join("knowledge");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());

        let kb = KnowledgeBase::new_in(dir.clone());
        assert!(!dir.exists(), "KnowledgeBase::new must not create knowledge/ eagerly");

        let secret = "sk-live-1234567890abcdefghij";
        let q = format!("why did token={secret} fail with \"quote\"\\backslash\tand\r\n中文?");
        let a = format!("replace {secret} and run:\n```sh\necho \"ok\\n\" \x07\n```");
        kb.cache_response(&q, &a);

        assert!(dir.exists(), "cache_response creates knowledge/ lazily");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let file_path = files[0].path();
        let on_disk = std::fs::read_to_string(&file_path).unwrap();
        assert!(Json::parse(&on_disk).is_some(), "cached file must be valid JSON: {on_disk}");
        assert!(!on_disk.contains(secret), "secrets must never be written to disk: {on_disk}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700, "knowledge dir must be 0700, got {:o}", dir_mode);
            assert_eq!(file_mode, 0o600, "knowledge file must be 0600, got {:o}", file_mode);
        }

        let got = kb.lookup(&q).expect("lookup hit");
        assert!(!got.contains(secret));
        assert!(got.contains("echo \"ok\\n\" \x07"));
        assert!(kb.lookup("different question").is_none());

        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
