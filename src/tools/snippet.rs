use std::path::PathBuf;

use crate::ai::chat::json::{quote, Json};
#[cfg(test)]
use crate::tools::session::write_atomic;
use crate::tools::session::{rift_dir, write_atomic_mode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub name: String,
    pub command: String,
    pub tags: Vec<String>,
    pub description: String,
}

pub struct SnippetManager {
    snippets: Vec<Snippet>,
    file_path: PathBuf,
    legacy_path: Option<PathBuf>,
}

fn primary_snippets_path() -> PathBuf {
    rift_dir()
        .unwrap_or_else(|| PathBuf::from(".config").join("rift"))
        .join("snippets.json")
}

fn legacy_snippets_path(primary: &PathBuf) -> Option<PathBuf> {
    let legacy = dirs::config_dir()?.join("rift").join("snippets.json");
    (&legacy != primary).then_some(legacy)
}

impl SnippetManager {
    pub fn new() -> Self {
        let file_path = primary_snippets_path();
        let legacy_path = legacy_snippets_path(&file_path);
        let mut mgr = Self { snippets: Vec::new(), file_path, legacy_path };
        mgr.load();
        mgr
    }

    #[cfg(test)]
    fn with_paths(file_path: PathBuf, legacy_path: Option<PathBuf>) -> Self {
        let mut mgr = Self { snippets: Vec::new(), file_path, legacy_path };
        mgr.load();
        mgr
    }

    pub fn add(&mut self, snippet: Snippet) {
        self.snippets.push(snippet);
        self.save();
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.snippets.len() {
            self.snippets.remove(index);
            self.save();
        }
    }

    pub fn search(&self, query: &str) -> Vec<(usize, &Snippet)> {
        let query_lower = query.to_lowercase();
        self.snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.name.to_lowercase().contains(&query_lower)
                    || s.command.to_lowercase().contains(&query_lower)
                    || s.description.to_lowercase().contains(&query_lower)
                    || s.tags.iter().any(|t| t.to_lowercase().contains(&query_lower))
            })
            .collect()
    }

    pub fn list(&self) -> &[Snippet] {
        &self.snippets
    }

    fn save(&self) {
        let json = encode_snippets_json(&self.snippets);
        if let Err(e) = write_atomic_mode(&self.file_path, json.as_bytes(), 0o600) {
            log::warn!("Failed to save snippets {}: {e}", self.file_path.display());
        }
    }

    fn load(&mut self) {
        let content = std::fs::read_to_string(&self.file_path).ok().or_else(|| {
            self.legacy_path
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
        });
        if let Some(content) = content {
            self.snippets = parse_snippets_json(&content);
        }
    }
}

fn encode_snippets_json(snippets: &[Snippet]) -> String {
    let mut json = String::from("[\n");
    for (i, s) in snippets.iter().enumerate() {
        if i > 0 {
            json.push_str(",\n");
        }
        let tags = s
            .tags
            .iter()
            .map(|t| quote(t))
            .collect::<Vec<_>>()
            .join(",");
        json.push_str(&format!(
            "  {{\"name\":{},\"command\":{},\"tags\":[{}],\"description\":{}}}",
            quote(&s.name),
            quote(&s.command),
            tags,
            quote(&s.description)
        ));
    }
    json.push_str("\n]\n");
    json
}

fn parse_snippets_json(json: &str) -> Vec<Snippet> {
    let Some(root) = Json::parse(json) else {
        return Vec::new();
    };
    let Some(arr) = root.as_arr() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for item in arr {
        let name = item.get("name").and_then(Json::as_str).unwrap_or_default().to_string();
        if name.is_empty() {
            continue;
        }
        let command = item.get("command").and_then(Json::as_str).unwrap_or_default().to_string();
        let description = item.get("description").and_then(Json::as_str).unwrap_or_default().to_string();
        let tags = item
            .get("tags")
            .and_then(Json::as_arr)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        result.push(Snippet { name, command, tags, description });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_commands_with_braces_quotes_and_newlines() {
        let snippets = vec![
            Snippet {
                name: "docker-ids".into(),
                command: "docker ps --format '{{.ID}} {{.Names}}' | awk '{print $1}'".into(),
                tags: vec!["docker".into(), "ops \"prod\"".into()],
                description: "List container IDs {running}".into(),
            },
            Snippet {
                name: "find-clean".into(),
                command: "find . -name '*.tmp' -exec rm -f {} +\necho \"done\"".into(),
                tags: vec!["cleanup".into()],
                description: "Clean temp files".into(),
            },
        ];
        let encoded = encode_snippets_json(&snippets);
        let decoded = parse_snippets_json(&encoded);
        assert_eq!(decoded, snippets);
    }

    #[test]
    fn falls_back_to_legacy_path_and_saves_atomically_to_primary() {
        let dir = std::env::temp_dir().join(format!("rift-snippet-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let primary = dir.join("primary").join("snippets.json");
        let legacy = dir.join("legacy").join("snippets.json");

        let initial = vec![Snippet {
            name: "curl-json".into(),
            command: r#"curl -d '{"key":"val"}' https://example.com"#.into(),
            tags: vec!["http".into()],
            description: "POST JSON".into(),
        }];
        write_atomic(&legacy, encode_snippets_json(&initial).as_bytes()).unwrap();

        let mut mgr = SnippetManager::with_paths(primary.clone(), Some(legacy));
        assert_eq!(mgr.list(), &initial[..]);
        assert!(!primary.exists());

        mgr.add(Snippet {
            name: "awk-col".into(),
            command: "awk '{print $2}'".into(),
            tags: vec![],
            description: String::new(),
        });
        assert!(primary.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&primary).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "snippets.json must always be 0600, got {mode:o}");
        }

        let reloaded = SnippetManager::with_paths(primary, None);
        assert_eq!(reloaded.list().len(), 2);
        assert_eq!(reloaded.list()[1].command, "awk '{print $2}'");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
