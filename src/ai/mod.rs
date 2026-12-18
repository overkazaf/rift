pub mod advisor;
pub mod hub;
pub mod inline;
pub mod autocomplete;
pub mod backend;
pub mod chat;
pub mod consent;
pub mod context;
pub mod knowledge;
pub mod local;
pub mod observer;
pub mod profile;

pub use advisor::Advisor;
pub use autocomplete::Autocomplete;

#[derive(Clone)]
pub struct LlmConfig {
    pub provider: String,
    pub model: String,
    pub api_url: String,
    pub api_key: Option<String>,
    pub enabled: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "ollama".into(),
            model: "llama3.2".into(),
            api_url: "http://localhost:11434".into(),
            api_key: None,
            enabled: false,
        }
    }
}

impl LlmConfig {
    /// Chat-completions endpoint for this config. OpenAI-compatible hosts take
    /// `/v1/chat/completions` (normalizing bases that already end with `/v1` or
    /// `/chat/completions`); Ollama takes `/api/chat`; Zhipu GLM serves the
    /// OpenAI schema under `/v4` (`…/api/paas/v4`, `…/api/coding/paas/v4`),
    /// so a base that already carries the version segment is kept as-is.
    pub fn chat_url(&self) -> String {
        let base = self.api_url.trim_end_matches('/');
        match self.provider.as_str() {
            "ollama" => {
                if base.ends_with("/api/chat") {
                    base.to_string()
                } else {
                    format!("{base}/api/chat")
                }
            }
            "glm" => {
                if base.ends_with("/chat/completions") {
                    base.to_string()
                } else if base.ends_with("/v4") {
                    format!("{base}/chat/completions")
                } else {
                    format!("{base}/api/paas/v4/chat/completions")
                }
            }
            _ => {
                if base.ends_with("/chat/completions") {
                    base.to_string()
                } else if base.ends_with("/v1") {
                    format!("{base}/chat/completions")
                } else {
                    format!("{base}/v1/chat/completions")
                }
            }
        }
    }

    /// True when this config targets Anthropic's native Messages API
    /// (`/v1/messages`), which is not wire-compatible with OpenAI
    /// `/v1/chat/completions`.
    pub fn is_unsupported_anthropic(&self) -> bool {
        let provider = self.provider.trim().to_ascii_lowercase();
        let host = local::usage::host_of(&self.api_url)
            .split(':')
            .next()
            .unwrap_or("")
            .trim_end_matches('.')
            .to_ascii_lowercase();
        provider == "anthropic" || host == "api.anthropic.com" || host.ends_with(".anthropic.com")
    }

    /// Clear user-facing error if the configured provider protocol is not
    /// supported directly (instead of silently sending broken OpenAI payloads).
    pub fn unsupported_provider_error(&self) -> Option<String> {
        if self.is_unsupported_anthropic() {
            Some(
                "Anthropic native API (/v1/messages) is not supported directly: \
                 configure an OpenAI-compatible gateway (e.g. OpenRouter/LiteLLM) \
                 or another OpenAI-compatible / Ollama provider in [llm]."
                    .into(),
            )
        } else {
            None
        }
    }

    /// Fill in the API key from the environment (config file wins).
    ///
    /// This only supplies the credential for an endpoint the user already
    /// opted into (`[llm]` in config.toml, or the cloud-AI consent prompt):
    /// it never sets `enabled`, and does nothing while AI is disabled, so a
    /// key lying around in the environment cannot switch cloud AI on.
    pub fn resolve_api_key(&mut self) {
        if self.is_unsupported_anthropic() && self.enabled {
            log::warn!(
                "LLM: Anthropic native API ({}) is not supported directly; use an OpenAI-compatible gateway or provider",
                self.api_url
            );
        }
        if self.api_key.is_some() || !self.enabled { return; }

        let env_keys: &[&str] = if self.provider == "glm" || self.api_url.contains("bigmodel") || self.api_url.contains("z.ai") {
            &["ZHIPUAI_API_KEY", "GLM_API_KEY"]
        } else if self.api_url.contains("deepseek") {
            &["DEEPSEEK_API_KEY", "OPENAI_API_KEY"]
        } else if self.api_url.contains("anthropic") {
            &["ANTHROPIC_API_KEY"]
        } else {
            &["OPENAI_API_KEY", "DEEPSEEK_API_KEY"]
        };

        for key in env_keys {
            if let Ok(val) = std::env::var(key) {
                if !val.is_empty() {
                    log::info!("LLM: using API key from ${key}");
                    self.api_key = Some(val);
                    return;
                }
            }
        }
    }
}

pub struct Message {
    pub role: &'static str,
    pub content: String,
}

pub struct LlmManager {
    pub config: LlmConfig,
    /// Configured cloud model (from `[llm]` at startup), kept when the user
    /// switches to a local one so it can be switched back to.
    pub cloud: Option<LlmConfig>,
    /// The local model the user selected last.
    pub last_local: Option<LlmConfig>,
    pub profile: profile::UserProfile,
    pub knowledge: knowledge::KnowledgeBase,
}

impl LlmManager {
    pub fn new(config: LlmConfig) -> Self {
        let local = local::routing::is_local(&config);
        Self {
            cloud: (config.enabled && !local).then(|| config.clone()),
            last_local: (config.enabled && local).then(|| config.clone()),
            config,
            profile: profile::UserProfile::new(),
            knowledge: knowledge::KnowledgeBase::new(),
        }
    }

    pub fn ask(
        &self,
        question: &str,
        ctx: context::TermContext,
    ) -> std::sync::mpsc::Receiver<Result<String, String>> {
        let config = self.config.clone();
        let profile_summary = self.profile.summary();
        let question = question.to_string();

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = backend::complete(&config, &question, &ctx, &profile_summary);
            let _ = tx.send(result);
            crate::wake::wake();
        });
        rx
    }

    /// The cloud model the picker may offer: the configured one, else a
    /// provider whose API key sits in the environment (selecting that one
    /// still goes through the consent prompt).
    pub fn cloud_candidate(&self) -> Option<LlmConfig> {
        if let Some(c) = &self.cloud {
            return Some(c.clone());
        }
        let e = consent::env_candidate()?;
        Some(LlmConfig {
            provider: e.provider.into(),
            model: e.model.into(),
            api_url: e.api_url.into(),
            api_key: Some(e.key),
            enabled: true,
        })
    }

    pub fn track_command(&mut self, cmd: &str) {
        self.profile.track(cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(provider: &str, url: &str) -> LlmConfig {
        LlmConfig {
            provider: provider.into(),
            model: "m".into(),
            api_url: url.into(),
            api_key: Some("k".into()),
            enabled: true,
        }
    }

    #[test]
    fn chat_url_normalizes_v1_and_chat_completions() {
        assert_eq!(cfg("openai", "https://api.openai.com").chat_url(), "https://api.openai.com/v1/chat/completions");
        assert_eq!(cfg("openai", "https://api.openai.com/v1").chat_url(), "https://api.openai.com/v1/chat/completions");
        assert_eq!(cfg("openai", "https://api.openai.com/v1/").chat_url(), "https://api.openai.com/v1/chat/completions");
        assert_eq!(
            cfg("openai", "https://api.openai.com/v1/chat/completions").chat_url(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(cfg("deepseek", "https://api.deepseek.com/v1").chat_url(), "https://api.deepseek.com/v1/chat/completions");
        assert_eq!(
            cfg("openai-compatible-local", "http://localhost:1234/v1").chat_url(),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(cfg("ollama", "http://localhost:11434").chat_url(), "http://localhost:11434/api/chat");
        assert_eq!(cfg("ollama", "http://localhost:11434/api/chat/").chat_url(), "http://localhost:11434/api/chat");
        assert_eq!(
            cfg("glm", "https://open.bigmodel.cn/api/paas/v4/chat/completions").chat_url(),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
    }

    #[test]
    fn anthropic_native_config_reports_explicit_unsupported_error() {
        let a1 = cfg("anthropic", "https://api.anthropic.com");
        assert!(a1.is_unsupported_anthropic());
        assert!(a1.unsupported_provider_error().unwrap().contains("Anthropic"));

        let a2 = cfg("openai", "https://api.anthropic.com/v1");
        assert!(a2.is_unsupported_anthropic());

        // OpenAI-compatible gateway (not api.anthropic.com) stays allowed.
        let gw = cfg("openai", "https://openrouter.ai/api/v1");
        assert!(!gw.is_unsupported_anthropic());
        assert!(gw.unsupported_provider_error().is_none());
    }
}
