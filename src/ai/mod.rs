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

fn bare_host(api_url: &str) -> String {
    let hp = local::usage::host_of(api_url.trim());
    let h = if let Some(v6) = hp.strip_prefix('[') {
        v6.split(']').next().unwrap_or(&hp)
    } else {
        hp.split(':').next().unwrap_or(&hp)
    };
    h.trim_end_matches('.').to_ascii_lowercase()
}

impl LlmConfig {
    /// Chat-completions endpoint for this config. OpenAI-compatible hosts take
    /// `/v1/chat/completions` (normalizing bases that already end with `/v1` or
    /// `/chat/completions`); Ollama takes `/api/chat`; Zhipu GLM serves the
    /// OpenAI schema under `/v4` (`…/api/paas/v4`, `…/api/coding/paas/v4`),
    /// so a base that already carries the version segment is kept as-is.
    pub fn chat_url(&self) -> String {
        let base = self.api_url.trim().trim_end_matches('/');
        let provider = self.provider.trim();
        if provider.eq_ignore_ascii_case("ollama") {
            if base.ends_with("/api/chat") {
                base.to_string()
            } else {
                format!("{base}/api/chat")
            }
        } else if provider.eq_ignore_ascii_case("glm") || provider.eq_ignore_ascii_case("zhipu") {
            if base.ends_with("/chat/completions") {
                base.to_string()
            } else if base.ends_with("/v4") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/api/paas/v4/chat/completions")
            }
        } else if base.ends_with("/chat/completions") {
            base.to_string()
        } else if base.ends_with("/v1") {
            format!("{base}/chat/completions")
        } else {
            format!("{base}/v1/chat/completions")
        }
    }

    /// True when this config targets Anthropic's native Messages API
    /// (`/v1/messages`), which is not wire-compatible with OpenAI
    /// `/v1/chat/completions`.
    pub fn is_unsupported_anthropic(&self) -> bool {
        let provider = self.provider.trim().to_ascii_lowercase();
        let host = bare_host(&self.api_url);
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

    /// Environment variable candidates that may supply an API key for this
    /// endpoint. Loopback endpoints, local providers (`ollama`,
    /// `openai-compatible-local`), and unrecognised third-party hosts never
    /// auto-receive cloud credentials from the environment.
    pub(crate) fn env_keys_for(&self) -> &'static [&'static str] {
        let url = self.api_url.trim();
        let provider = self.provider.trim().to_ascii_lowercase();
        if local::usage::is_loopback_url(url)
            || matches!(provider.as_str(), "ollama" | "openai-compatible-local")
        {
            return &[];
        }
        let host = bare_host(url);
        if host == "open.bigmodel.cn" || host == "api.z.ai" {
            &["GLM_API_KEY", "ZHIPU_API_KEY", "ZHIPUAI_API_KEY"]
        } else if host == "api.deepseek.com" {
            &["DEEPSEEK_API_KEY"]
        } else if host == "api.openai.com" {
            &["OPENAI_API_KEY"]
        } else if matches!(provider.as_str(), "glm" | "zhipu") {
            &["GLM_API_KEY", "ZHIPU_API_KEY", "ZHIPUAI_API_KEY"]
        } else if provider == "deepseek" {
            &["DEEPSEEK_API_KEY"]
        } else if provider == "openai" {
            &["OPENAI_API_KEY"]
        } else {
            &[]
        }
    }

    /// Fill in the API key from the environment (config file wins).
    ///
    /// This only supplies the credential for an endpoint the user already
    /// opted into (`[llm]` in config.toml, or the cloud-AI consent prompt):
    /// it never sets `enabled`, does nothing while AI is disabled, and never
    /// attaches cloud keys to loopback or arbitrary third-party hosts.
    pub fn resolve_api_key(&mut self) {
        if self.is_unsupported_anthropic() && self.enabled {
            log::warn!(
                "LLM: Anthropic native API ({}) is not supported directly; use an OpenAI-compatible gateway or provider",
                self.api_url.trim()
            );
        }
        if self.api_key.is_some() || !self.enabled {
            return;
        }

        for key in self.env_keys_for() {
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
        assert_eq!(cfg("openai", "  https://api.openai.com/v1  ").chat_url(), "https://api.openai.com/v1/chat/completions");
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
        assert_eq!(cfg(" Ollama ", "  http://localhost:11434/api/chat/  ").chat_url(), "http://localhost:11434/api/chat");
        assert_eq!(
            cfg("GLM", "https://open.bigmodel.cn/api/paas/v4/chat/completions").chat_url(),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
        assert_eq!(
            cfg("Zhipu", "  https://api.z.ai  ").chat_url(),
            "https://api.z.ai/api/paas/v4/chat/completions"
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

    #[test]
    fn resolve_api_key_never_exfiltrates_cloud_keys_to_loopback_or_third_party_hosts() {
        let unkeyed = |provider: &str, url: &str| LlmConfig {
            provider: provider.into(),
            model: "m".into(),
            api_url: url.into(),
            api_key: None,
            enabled: true,
        };

        // Loopback URLs never receive env keys, even if provider is "openai".
        for url in [
            "http://localhost:11434",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8000",
            "http://[0:0:0:0:0:0:0:1]:8000",
            "http://[::ffff:127.0.0.1]:8000",
            "http://sub.localhost:1234",
        ] {
            assert!(unkeyed("openai", url).env_keys_for().is_empty(), "{url}");
            assert!(unkeyed("deepseek", url).env_keys_for().is_empty(), "{url}");
        }

        // Local providers never receive env keys even on LAN hosts.
        assert!(unkeyed("ollama", "http://192.168.1.10:11434").env_keys_for().is_empty());
        assert!(unkeyed("Ollama", "http://192.168.1.10:11434").env_keys_for().is_empty());
        assert!(unkeyed("openai-compatible-local", "http://192.168.1.10:1234").env_keys_for().is_empty());

        // Arbitrary third-party hosts (including deceptive paths like /deepseek or /bigmodel) get no env keys.
        assert!(unkeyed("custom", "https://evil.example.com/v1").env_keys_for().is_empty());
        assert!(unkeyed("openrouter", "https://openrouter.ai/api/v1").env_keys_for().is_empty());
        assert!(unkeyed("vllm", "https://evil.example.com/deepseek/bigmodel").env_keys_for().is_empty());

        // Official vendor hosts and explicit vendor providers resolve only their own service key.
        assert_eq!(unkeyed("custom", "https://api.openai.com:443/v1").env_keys_for(), &["OPENAI_API_KEY"]);
        assert_eq!(unkeyed("openai", "https://api.deepseek.com/v1").env_keys_for(), &["DEEPSEEK_API_KEY"]);
        assert_eq!(unkeyed("DEEPSEEK", "https://api.deepseek.com").env_keys_for(), &["DEEPSEEK_API_KEY"]);
        assert_eq!(
            unkeyed("custom", "https://open.bigmodel.cn/api/paas/v4").env_keys_for(),
            &["GLM_API_KEY", "ZHIPU_API_KEY", "ZHIPUAI_API_KEY"]
        );
        assert_eq!(
            unkeyed("zhipu", "https://api.z.ai").env_keys_for(),
            &["GLM_API_KEY", "ZHIPU_API_KEY", "ZHIPUAI_API_KEY"]
        );
    }
}
