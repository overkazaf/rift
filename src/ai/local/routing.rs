//! Per-feature provider routing.
//!
//! `[ai] fix_provider / nl_provider / chat_provider = "local" | "cloud" | "default"`.
//! Unset means: auto-fix and `#` prefer a local model when one is available
//! (cheap and private), chat uses the selected default model.
//!
//! `"local"` and `"cloud"` are strict: when no such provider exists the feature
//! gets no model (and so sends nothing) rather than silently falling back to
//! the other side.

use super::discovery::{self, LocalServer};
use super::usage::is_loopback_url;
use super::Feature;
use crate::ai::LlmConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Local,
    Cloud,
    Default,
}

impl Route {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "cloud" => Some(Self::Cloud),
            "default" => Some(Self::Default),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Cloud => "cloud",
            Self::Default => "default",
        }
    }
}

/// The three `[ai] *_provider` settings (`None` = not set).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Routing {
    pub fix: Option<Route>,
    pub nl: Option<Route>,
    pub chat: Option<Route>,
}

impl Routing {
    pub fn get(&self, f: Feature) -> Option<Route> {
        match f {
            Feature::Fix => self.fix,
            Feature::Nl => self.nl,
            Feature::Chat => self.chat,
            _ => None,
        }
    }
}

pub fn is_local(c: &LlmConfig) -> bool {
    is_loopback_url(&c.api_url)
}

/// Strip a trailing `/v1/chat/completions`, `/api/chat`, or `/v1` suffix
/// (case-insensitively) so configured chat URLs match discovered base URLs.
fn strip_known_api_suffix(path: &str) -> &str {
    let p = path.trim_end_matches('/');
    let low = p.to_ascii_lowercase();
    for suffix in ["/v1/chat/completions", "/api/chat", "/v1"] {
        if low.ends_with(suffix) {
            return p[..p.len() - suffix.len()].trim_end_matches('/');
        }
    }
    p
}

/// Canonicalize an endpoint URL for equality comparison: lowercase scheme and
/// host, trim trailing slashes and standard API suffixes (`/v1`,
/// `/v1/chat/completions`, `/api/chat`), and map all loopback aliases
/// (`localhost`, `*.localhost`, `127.0.0.0/8`, `[::1]`, `[0:0:0:0:0:0:0:1]`,
/// `[::ffff:127.0.0.1]`) to `127.0.0.1` so `LlmConfig` matches discovered bases.
pub fn normalize_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
        None => (None, trimmed),
    };
    let (auth, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (raw_path, query_frag) = match tail.find(['?', '#']) {
        Some(i) => (&tail[..i], &tail[i..]),
        None => (tail, ""),
    };
    let clean_path = strip_known_api_suffix(raw_path);
    let (userinfo, hostport) = match auth.rsplit_once('@') {
        Some((u, hp)) => (Some(u), hp),
        None => (None, auth),
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        match v6.split_once(']') {
            Some((h, after)) => (h, after),
            None => (hostport, ""),
        }
    } else if let Some((h, _)) = hostport.rsplit_once(':') {
        if !h.contains(':') {
            (h, &hostport[h.len()..])
        } else {
            (hostport, "")
        }
    } else {
        (hostport, "")
    };
    let host_clean = host
        .split('%')
        .next()
        .unwrap_or(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let canon_host = if host_clean == "localhost" || host_clean.ends_with(".localhost") {
        "127.0.0.1".to_string()
    } else if let Ok(ip) = host_clean.parse::<std::net::IpAddr>() {
        let canon = ip.to_canonical();
        if canon.is_loopback() {
            "127.0.0.1".to_string()
        } else {
            match canon {
                std::net::IpAddr::V4(v4) => v4.to_string(),
                std::net::IpAddr::V6(v6) => format!("[{v6}]"),
            }
        }
    } else if host_clean.contains(':') {
        format!("[{host_clean}]")
    } else {
        host_clean
    };
    let mut out = String::with_capacity(trimmed.len());
    if let Some(s) = scheme {
        out.push_str(&s);
        out.push_str("://");
    }
    if let Some(u) = userinfo {
        out.push_str(u);
        out.push('@');
    }
    out.push_str(&canon_host);
    out.push_str(port);
    out.push_str(clean_path);
    out.push_str(query_frag);
    out
}

pub fn same_url(a: &str, b: &str) -> bool {
    normalize_url(a) == normalize_url(b)
}

fn server_serves(servers: &[LocalServer], cfg: &LlmConfig) -> bool {
    let want = cfg.model.trim();
    servers
        .iter()
        .any(|s| same_url(&s.base_url, &cfg.api_url) && s.models.iter().any(|m| m == want))
}

fn is_stock_default_local(cfg: &LlmConfig) -> bool {
    let stock = LlmConfig::default();
    cfg.provider.trim().eq_ignore_ascii_case(&stock.provider)
        && cfg.model.trim() == stock.model
        && same_url(&cfg.api_url, &stock.api_url)
}

/// The local model to use: when `default` is an enabled local model, keep it if
/// it is served by a discovered server, has an explicit non-default URL/model,
/// or no servers were discovered; otherwise prefer the user's last live local
/// selection or the first discovered server's default chat model.
pub fn local_candidate(default: &LlmConfig, last_local: Option<&LlmConfig>, servers: &[LocalServer]) -> Option<LlmConfig> {
    if default.enabled
        && is_local(default)
        && (servers.is_empty() || server_serves(servers, default) || !is_stock_default_local(default))
    {
        return Some(default.clone());
    }
    if let Some(l) = last_local {
        if l.enabled && server_serves(servers, l) {
            return Some(l.clone());
        }
    }
    discovery::first_choice(servers)
        .map(|c| c.to_config())
        .or_else(|| (default.enabled && is_local(default)).then(|| default.clone()))
}

/// Pure routing decision. `None` = no eligible model: send nothing.
pub fn pick(
    feature: Feature,
    routing: &Routing,
    default: &LlmConfig,
    local: Option<&LlmConfig>,
    cloud: Option<&LlmConfig>,
) -> Option<LlmConfig> {
    let pref = routing.get(feature);
    let default_local = default.enabled && is_local(default);
    let default_cloud = default.enabled && !is_local(default);
    match pref {
        // Unset: fix / # prefer local when available, everything else uses the default
        // (upgraded to `local` when `default` is an unserved stock local placeholder).
        None => match feature {
            Feature::Fix | Feature::Nl => local.cloned().or_else(|| Some(default.clone())),
            _ if default_local && is_stock_default_local(default) => {
                local.cloned().or_else(|| Some(default.clone()))
            }
            _ => Some(default.clone()),
        },
        Some(Route::Default) => Some(default.clone()),
        Some(Route::Local) => local
            .cloned()
            .or_else(|| default_local.then(|| default.clone())),
        Some(Route::Cloud) => {
            if default_cloud {
                Some(default.clone())
            } else {
                cloud.cloned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(url: &str, provider: &str, model: &str) -> LlmConfig {
        LlmConfig { provider: provider.into(), model: model.into(), api_url: url.into(), api_key: None, enabled: true }
    }
    fn cloud() -> LlmConfig {
        let mut c = cfg("https://api.openai.com", "openai", "gpt-4o-mini");
        c.api_key = Some("k".into());
        c
    }
    fn local() -> LlmConfig {
        cfg("http://127.0.0.1:11434", "ollama", "qwen2.5-coder:7b")
    }

    #[test]
    fn parse_round_trip() {
        for r in [Route::Local, Route::Cloud, Route::Default] {
            assert_eq!(Route::parse(r.as_str()), Some(r));
        }
        assert_eq!(Route::parse(" LOCAL "), Some(Route::Local));
        assert_eq!(Route::parse("auto"), None);
    }

    #[test]
    fn fix_and_nl_prefer_local_chat_uses_default() {
        let r = Routing::default();
        let (c, l) = (cloud(), local());
        assert_eq!(pick(Feature::Fix, &r, &c, Some(&l), None).unwrap().model, "qwen2.5-coder:7b");
        assert_eq!(pick(Feature::Nl, &r, &c, Some(&l), None).unwrap().model, "qwen2.5-coder:7b");
        assert_eq!(pick(Feature::Chat, &r, &c, Some(&l), None).unwrap().model, "gpt-4o-mini");
        assert_eq!(pick(Feature::Advisor, &r, &c, Some(&l), None).unwrap().model, "gpt-4o-mini");
        // No local server: fix falls back to the default (the user's own choice).
        assert_eq!(pick(Feature::Fix, &r, &c, None, None).unwrap().model, "gpt-4o-mini");
    }

    #[test]
    fn explicit_prefs_are_honoured_and_strict() {
        let (c, l) = (cloud(), local());
        let r = Routing { fix: Some(Route::Default), nl: Some(Route::Local), chat: Some(Route::Cloud) };
        assert_eq!(pick(Feature::Fix, &r, &c, Some(&l), None).unwrap().model, "gpt-4o-mini");
        assert_eq!(pick(Feature::Nl, &r, &c, Some(&l), None).unwrap().model, "qwen2.5-coder:7b");
        // local requested, none exists: nothing is sent.
        assert!(pick(Feature::Nl, &r, &c, None, None).is_none());
        // cloud requested while the default is local: the cloud model, or nothing.
        assert_eq!(pick(Feature::Chat, &r, &l, Some(&l), Some(&c)).unwrap().model, "gpt-4o-mini");
        assert!(pick(Feature::Chat, &r, &l, Some(&l), None).is_none());
        // already-local default satisfies "local"; already-cloud default satisfies "cloud".
        assert_eq!(pick(Feature::Nl, &r, &l, None, None).unwrap().model, "qwen2.5-coder:7b");
        assert_eq!(pick(Feature::Chat, &r, &c, None, None).unwrap().model, "gpt-4o-mini");
    }

    #[test]
    fn local_candidate_prefers_default_then_last_then_discovered() {
        let srv = LocalServer {
            kind: discovery::ServerKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            models: vec!["a".into(), "b".into()],
        };
        let c = cloud();
        assert_eq!(local_candidate(&local(), None, &[]).unwrap().model, "qwen2.5-coder:7b");
        let mut last = local();
        last.model = "b".into();
        assert_eq!(local_candidate(&c, Some(&last), std::slice::from_ref(&srv)).unwrap().model, "b");
        // last selection's server is gone -> first discovered
        assert_eq!(local_candidate(&c, Some(&last), &[LocalServer { base_url: "http://127.0.0.1:1234".into(), ..srv.clone() }]).unwrap().api_url, "http://127.0.0.1:1234");
        assert!(local_candidate(&c, None, &[]).is_none());
    }

    #[test]
    fn disabled_default_does_not_shadow_discovered_and_loopback_aliases_match() {
        let srv = LocalServer {
            kind: discovery::ServerKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            models: vec!["qwen2.5-coder:7b".into(), "llama3.2".into()],
        };
        // LlmConfig::default() has localhost:11434 + enabled=false; must NOT shadow live server.
        let disabled_default = LlmConfig::default();
        let cand = local_candidate(&disabled_default, None, std::slice::from_ref(&srv)).unwrap();
        assert!(cand.enabled);
        assert_eq!(cand.model, "qwen2.5-coder:7b");

        // Route::Local with disabled default picks the live discovered local server.
        let r = Routing { chat: Some(Route::Local), ..Routing::default() };
        let picked = pick(Feature::Chat, &r, &disabled_default, Some(&cand), None).unwrap();
        assert!(picked.enabled);
        assert_eq!(picked.model, "qwen2.5-coder:7b");

        // localhost / [::1] / 127.0.0.1 normalize identically.
        assert!(same_url("http://localhost:11434/", "http://127.0.0.1:11434"));
        assert!(same_url("http://[::1]:11434", "http://127.0.0.1:11434"));
        assert!(!same_url("http://localhost:11434", "http://127.0.0.1:1234"));

        // last_local at localhost:11434 matches discovered 127.0.0.1:11434 if model still exists...
        let last_ok = cfg("http://localhost:11434", "ollama", "llama3.2");
        assert_eq!(local_candidate(&cloud(), Some(&last_ok), std::slice::from_ref(&srv)).unwrap().model, "llama3.2");

        // ...but if last_local's model was uninstalled from that server, fall back to first discovered.
        let last_gone = cfg("http://localhost:11434", "ollama", "deleted-model");
        assert_eq!(
            local_candidate(&cloud(), Some(&last_gone), std::slice::from_ref(&srv)).unwrap().model,
            "qwen2.5-coder:7b"
        );
    }

    #[test]
    fn normalize_url_handles_canonical_loopback_ips_and_api_path_suffixes() {
        assert!(same_url("http://[0:0:0:0:0:0:0:1]:11434/api/chat/", "http://127.0.0.1:11434"));
        assert!(same_url("http://[::ffff:127.0.0.1]:1234/v1/chat/completions", "http://127.0.0.1:1234"));
        assert!(same_url("http://localhost:1234/v1", "http://127.0.0.1:1234"));
        assert!(same_url("http://127.0.1.1:8080/v1/", "http://ollama.localhost:8080"));
        assert!(!same_url("http://[::ffff:192.168.1.5]:1234/v1", "http://127.0.0.1:1234"));
    }

    #[test]
    fn enabled_stock_default_prefers_live_discovered_server_but_preserves_explicit_custom_local() {
        let lm_studio = LocalServer {
            kind: discovery::ServerKind::LmStudio,
            base_url: "http://127.0.0.1:1234".into(),
            models: vec!["qwen2.5-coder-7b".into()],
        };
        let stock_enabled = LlmConfig { enabled: true, ..LlmConfig::default() };

        // Stock default (localhost:11434 / llama3.2) is NOT among discovered servers -> prefer live LM Studio.
        let cand = local_candidate(&stock_enabled, None, std::slice::from_ref(&lm_studio)).unwrap();
        assert_eq!(cand.model, "qwen2.5-coder-7b");
        assert!(same_url(&cand.api_url, "http://127.0.0.1:1234"));

        // `pick` also upgrades unserved stock default to the live discovered candidate.
        let r = Routing { chat: Some(Route::Local), ..Routing::default() };
        let picked = pick(Feature::Chat, &r, &stock_enabled, Some(&cand), None).unwrap();
        assert_eq!(picked.model, "qwen2.5-coder-7b");

        // When no servers were discovered, stock enabled default is still kept.
        assert_eq!(local_candidate(&stock_enabled, None, &[]).unwrap().model, "llama3.2");

        // Explicit non-default user config (custom port/model) is preserved even if not in discovered list.
        let custom = cfg("http://localhost:8090/v1", "openai-compatible-local", "my-custom-vllm");
        let kept = local_candidate(&custom, None, std::slice::from_ref(&lm_studio)).unwrap();
        assert_eq!(kept.model, "my-custom-vllm");
        assert_eq!(kept.api_url, "http://localhost:8090/v1");
    }
}
