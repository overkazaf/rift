//! User-defined agents configured under `[agents.custom.<slug>]` in `config.toml`.
//!
//! Built-in agents are fixed variants on [`AgentKind`]; user-defined agents use
//! [`AgentKind::Custom`] with a small `u16` index into this registry so
//! `AgentKind` remains `Copy + Eq + Hash` and [`AgentKind::spec`] works
//! uniformly across built-in and custom agents.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

use super::spec::{AgentSpec, DeliveryHint, ExitSequence};
use super::AgentKind;

/// Hard upper bound on leaked custom definitions over the lifetime of a process
/// so pathological hot-reload loops can never grow memory unboundedly.
const MAX_LEAKED_DEFS: usize = 256;

/// Parsed `[agents.custom.<slug>]` entry from `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomAgentConfig {
    /// Lowercase identifier from `[agents.custom.<slug>]`.
    pub slug: String,
    /// Product / display name shown in the dock and command palette.
    pub name: String,
    /// Executable launched by "New Agent" and workflows.
    pub binary: String,
    /// Optional default arguments appended when launching.
    pub args: Vec<String>,
    /// Extra executable basenames recognised by command / process detection.
    pub binaries: Vec<String>,
    /// Optional npm / pip package names recognised under `npx` / `uvx` / etc.
    pub packages: Vec<String>,
    /// Optional case-insensitive substrings matched against window titles.
    pub title_patterns: Vec<String>,
    /// Optional subcommands / flags that never start an interactive session.
    pub non_interactive: Vec<String>,
    /// Optional extra case-insensitive substrings that mark an approval prompt.
    pub approval_patterns: Vec<String>,
    /// How workflows pass an initial prompt (`auto`, `positional`, `typed`, `flag:-i`).
    pub delivery: DeliveryHint,
    /// How "Restart" exits a running session (`ctrl-c`, `ctrl-d`, `slash-exit`).
    pub exit: ExitSequence,
    /// Single-character sidebar icon.
    pub glyph: char,
    /// Brand colour `(r, g, b)` for the icon chip.
    pub color: (u8, u8, u8),
    /// Whether this custom agent is active (default: `true`).
    pub enabled: bool,
}

impl CustomAgentConfig {
    /// Build a custom agent config from just a slug, filling sensible defaults
    /// for every other field.
    pub fn with_defaults(slug: impl Into<String>) -> Self {
        let slug = slug.into().trim().to_ascii_lowercase();
        let name = default_name(&slug);
        let glyph = default_glyph(&name, &slug);
        let color = default_color(&slug);
        let binary = slug.clone();
        Self {
            slug,
            name,
            binary,
            args: Vec::new(),
            binaries: Vec::new(),
            packages: Vec::new(),
            title_patterns: Vec::new(),
            non_interactive: Vec::new(),
            approval_patterns: Vec::new(),
            delivery: DeliveryHint::Auto,
            exit: ExitSequence::DoubleCtrlC,
            glyph,
            color,
            enabled: true,
        }
    }
}

/// Immutable runtime definition referenced by [`AgentKind::Custom`].
#[derive(Debug)]
pub struct CustomAgentDef {
    pub spec: AgentSpec,
    pub slug: &'static str,
    pub name: &'static str,
    pub name_lower: String,
    pub binary: &'static str,
    pub args: Vec<String>,
    /// Lowercased executable basenames (always includes `binary` lowercased).
    pub binaries: Vec<String>,
    /// Lowercased package names.
    pub packages: Vec<String>,
    /// Lowercased window-title substrings.
    pub title_patterns: Vec<String>,
    /// Lowercased non-interactive subcommands / flags.
    pub non_interactive: Vec<String>,
    pub glyph: char,
    pub color: (u8, u8, u8),
    config: CustomAgentConfig,
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn leak_slice(items: Vec<String>) -> &'static [&'static str] {
    if items.is_empty() {
        return &[];
    }
    let leaked: Vec<&'static str> = items.into_iter().map(leak_str).collect();
    Box::leak(leaked.into_boxed_slice())
}

impl CustomAgentDef {
    fn from_config(cfg: &CustomAgentConfig) -> Self {
        let slug = leak_str(cfg.slug.clone());
        let name = leak_str(cfg.name.clone());
        let binary = leak_str(cfg.binary.clone());
        let name_lower = cfg.name.to_ascii_lowercase();

        let mut binaries = Vec::new();
        let bin_base = binary
            .rsplit('/')
            .next()
            .unwrap_or(binary)
            .trim_end_matches(".exe")
            .to_ascii_lowercase();
        if !bin_base.is_empty() {
            binaries.push(bin_base);
        }
        for b in &cfg.binaries {
            let n = b
                .trim()
                .rsplit('/')
                .next()
                .unwrap_or(b.trim())
                .trim_end_matches(".exe")
                .to_ascii_lowercase();
            if !n.is_empty() && !binaries.contains(&n) {
                binaries.push(n);
            }
        }

        let packages: Vec<String> = cfg
            .packages
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        let title_patterns: Vec<String> = cfg
            .title_patterns
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let non_interactive: Vec<String> = cfg
            .non_interactive
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let (ni_flags, ni_subs): (Vec<String>, Vec<String>) =
            non_interactive.iter().cloned().partition(|s| s.starts_with('-'));

        let spec = AgentSpec {
            slug,
            name,
            binary,
            default_args: leak_slice(cfg.args.clone()),
            aliases: &[],
            binaries: leak_slice(binaries.clone()),
            packages: leak_slice(packages.clone()),
            script_needles: leak_slice(packages.clone()),
            python_modules: &[],
            title_needles: leak_slice(title_patterns.clone()),
            non_interactive_subs: leak_slice(ni_subs),
            non_interactive_flags: leak_slice(ni_flags),
            approval_patterns: &[],
            delivery: cfg.delivery,
            exit_seq: cfg.exit,
            extra_bin_dirs: &[],
            glyph: cfg.glyph,
            color: cfg.color,
        };

        Self {
            spec,
            slug,
            name,
            name_lower,
            binary,
            args: cfg.args.clone(),
            binaries,
            packages,
            title_patterns,
            non_interactive,
            glyph: cfg.glyph,
            color: cfg.color,
            config: cfg.clone(),
        }
    }
}

struct Slot {
    def: &'static CustomAgentDef,
    /// Previously allocated definitions for this slug, reused if the config toggles back.
    history: Vec<&'static CustomAgentDef>,
    active: bool,
}

#[derive(Default)]
struct Registry {
    slots: Vec<Slot>,
    active_order: Vec<u16>,
    total_allocated: usize,
}

static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();
static GENERATION: AtomicU64 = AtomicU64::new(1);

fn registry() -> &'static RwLock<Registry> {
    REGISTRY.get_or_init(|| RwLock::new(Registry::default()))
}

/// Monotonic generation bumped whenever active custom agents change (used by
/// `runtime::installed` to invalidate its cache on config reload).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Synchronise the active custom agents with `configs`.
///
/// Existing slugs keep their `u16` index so live sessions remain valid across
/// reloads. Definitions that did not change (or match a prior config for that
/// slug) are reused without allocating.
pub fn sync(configs: &[CustomAgentConfig]) {
    let mut reg = registry().write().unwrap_or_else(|e| e.into_inner());
    let prev_active = reg.active_order.clone();
    let mut changed = false;

    for slot in &mut reg.slots {
        slot.active = false;
    }
    reg.active_order.clear();

    for cfg in configs {
        if !cfg.enabled || cfg.slug.is_empty() {
            continue;
        }
        // Never shadow a built-in agent slug.
        if is_builtin_slug(&cfg.slug) {
            log::warn!("Ignoring [agents.custom.{}]: collides with built-in agent", cfg.slug);
            continue;
        }
        if let Some(idx) = reg.slots.iter().position(|s| s.def.slug == cfg.slug) {
            let need_new = reg.slots[idx].def.config != *cfg;
            if need_new {
                if let Some(&cached) = reg.slots[idx].history.iter().find(|d| d.config == *cfg) {
                    reg.slots[idx].def = cached;
                    changed = true;
                } else if reg.total_allocated < MAX_LEAKED_DEFS {
                    let def: &'static CustomAgentDef = Box::leak(Box::new(CustomAgentDef::from_config(cfg)));
                    reg.slots[idx].def = def;
                    reg.slots[idx].history.push(def);
                    reg.total_allocated += 1;
                    changed = true;
                } else {
                    log::warn!(
                        "Custom agent reload cap ({MAX_LEAKED_DEFS}) reached; keeping existing definition for '{}'",
                        cfg.slug
                    );
                }
            }
            reg.slots[idx].active = true;
            let id = idx as u16;
            if !reg.active_order.contains(&id) {
                reg.active_order.push(id);
            }
        } else if reg.slots.len() < u16::MAX as usize && reg.total_allocated < MAX_LEAKED_DEFS {
            let id = reg.slots.len() as u16;
            let def: &'static CustomAgentDef = Box::leak(Box::new(CustomAgentDef::from_config(cfg)));
            reg.slots.push(Slot { def, history: vec![def], active: true });
            reg.active_order.push(id);
            reg.total_allocated += 1;
            changed = true;
        }
    }

    if changed || reg.active_order != prev_active {
        GENERATION.fetch_add(1, Ordering::Release);
    }
}

/// Built-in slug or binary collision check.
pub fn is_builtin_slug(slug: &str) -> bool {
    let s = slug.trim().to_ascii_lowercase();
    AgentKind::ALL.iter().any(|k| k.slug() == s || k.binary() == s)
}

/// Look up a custom agent definition by its `u16` id (even if deactivated, so
/// existing sessions never panic).
pub fn get(id: u16) -> Option<&'static CustomAgentDef> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    reg.slots.get(id as usize).map(|s| s.def)
}

/// Look up the [`AgentSpec`] of a custom agent by its `u16` id.
pub fn spec(id: u16) -> Option<&'static AgentSpec> {
    get(id).map(|d| &d.spec)
}

/// All currently active custom agents in config order.
pub fn active_kinds() -> Vec<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    reg.active_order.iter().map(|&id| AgentKind::Custom(id)).collect()
}

/// Parse a slug / binary / display name / alias against active custom agents.
pub fn parse(lower: &str) -> Option<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    for &id in &reg.active_order {
        let def = reg.slots[id as usize].def;
        if lower == def.slug
            || lower == def.name_lower
            || lower == def.binary.to_ascii_lowercase()
            || def.binaries.iter().any(|b| b == lower)
        {
            return Some(AgentKind::Custom(id));
        }
    }
    None
}

/// Match an executable basename (already lowercased, without `.exe`).
pub fn match_binary(name_lower: &str) -> Option<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    for &id in &reg.active_order {
        let def = reg.slots[id as usize].def;
        if def.binaries.iter().any(|b| b == name_lower) {
            return Some(AgentKind::Custom(id));
        }
    }
    None
}

/// Match an npm / pip package name (already lowercased, without version).
pub fn match_package(pkg_lower: &str) -> Option<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    for &id in &reg.active_order {
        let def = reg.slots[id as usize].def;
        if def.packages.iter().any(|p| p == pkg_lower) {
            return Some(AgentKind::Custom(id));
        }
    }
    None
}

/// Match an interpreter script path (already lowercased).
pub fn match_script(arg_lower: &str) -> Option<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    for &id in &reg.active_order {
        let def = reg.slots[id as usize].def;
        if def.packages.iter().any(|p| arg_lower.contains(p.as_str())) {
            return Some(AgentKind::Custom(id));
        }
    }
    None
}

/// Match a window title (already trimmed & lowercased).
pub fn match_title(title_lower: &str) -> Option<AgentKind> {
    let reg = registry().read().unwrap_or_else(|e| e.into_inner());
    for &id in &reg.active_order {
        let def = reg.slots[id as usize].def;
        if !def.title_patterns.is_empty() {
            if def.title_patterns.iter().any(|p| title_lower.contains(p.as_str())) {
                return Some(AgentKind::Custom(id));
            }
        } else if matches_word_or_prefix(title_lower, def.slug) || matches_word_or_prefix(title_lower, &def.name_lower) {
            return Some(AgentKind::Custom(id));
        }
    }
    None
}

fn matches_word_or_prefix(title: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    title == needle
        || title
            .strip_prefix(needle)
            .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with(':') || rest.starts_with(" -"))
}

/// True if `first_sub` or any flag in `rest` is listed in the custom agent's
/// `non_interactive` list.
pub fn is_non_interactive(id: u16, first_sub: Option<&str>, rest: &[String]) -> bool {
    let Some(def) = get(id) else { return false };
    if def.non_interactive.is_empty() {
        return false;
    }
    if let Some(sub) = first_sub {
        let s = sub.to_ascii_lowercase();
        if def.non_interactive.iter().any(|n| n == &s) {
            return true;
        }
    }
    rest.iter().any(|a| {
        a.starts_with('-') && {
            let l = a.to_ascii_lowercase();
            def.non_interactive.iter().any(|n| n == &l)
        }
    })
}

/// Default display name: capitalize the first ASCII letter of `slug`.
pub fn default_name(slug: &str) -> String {
    let mut chars = slug.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Default single-character sidebar glyph.
pub fn default_glyph(name: &str, slug: &str) -> char {
    name.chars()
        .chain(slug.chars())
        .find(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('?')
}

/// Deterministic brand-ish colour for a custom agent when none is configured.
pub fn default_color(slug: &str) -> (u8, u8, u8) {
    const PALETTE: [(u8, u8, u8); 6] = [
        (138, 180, 248), // sky blue
        (242, 139, 130), // coral
        (129, 201, 149), // mint
        (253, 214, 99),  // amber
        (197, 138, 249), // lavender
        (120, 217, 236), // cyan
    ];
    let hash = slug.bytes().fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

/// Parse `"#RRGGBB"` or `"RRGGBB"` into `(r, g, b)`.
pub fn parse_hex_rgb(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard};

    use super::{sync, CustomAgentConfig};

    static LOCK: Mutex<()> = Mutex::new(());

    /// Serialises tests that mutate the global custom-agent registry and clears
    /// it on drop.
    pub(crate) struct Guard {
        _lock: MutexGuard<'static, ()>,
    }

    impl Guard {
        pub(crate) fn with(configs: &[CustomAgentConfig]) -> Self {
            let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            sync(configs);
            Self { _lock: lock }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            sync(&[]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::Guard;
    use super::*;
    use crate::agents::{detect, launch, AgentsConfig};

    fn mycoder_cfg() -> CustomAgentConfig {
        let mut c = CustomAgentConfig::with_defaults("mycoder");
        c.name = "MyCoder".into();
        c.binary = "mcode".into();
        c.args = vec!["--interactive".into(), "hello world".into()];
        c.binaries = vec!["mycoder-cli".into()];
        c.packages = vec!["@acme/mycoder-cli".into()];
        c.title_patterns = vec!["mycoder".into()];
        c.non_interactive = vec!["mcp".into(), "--list-models".into()];
        c.approval_patterns = vec!["allow mycoder?".into()];
        c.delivery = DeliveryHint::Flag("-i");
        c.exit = ExitSequence::DoubleCtrlD;
        c.glyph = 'Z';
        c.color = (0x42, 0x85, 0xF4);
        c
    }

    #[test]
    fn custom_agent_roundtrip_and_detection() {
        let _g = Guard::with(&[mycoder_cfg()]);

        let k = AgentKind::parse("mycoder").expect("parse by slug");
        assert!(matches!(k, AgentKind::Custom(_)));
        assert_eq!(AgentKind::parse("MyCoder"), Some(k));
        assert_eq!(AgentKind::parse("mcode"), Some(k));
        assert_eq!(k.slug(), "mycoder");
        assert_eq!(k.name(), "MyCoder");
        assert_eq!(k.binary(), "mcode");
        assert_eq!(k.glyph(), 'Z');
        assert_eq!(k.color(), (0x42, 0x85, 0xF4));
        assert_eq!(k.spec().delivery, DeliveryHint::Flag("-i"));
        assert_eq!(k.spec().exit_seq, ExitSequence::DoubleCtrlD);
        assert!(AgentKind::all().contains(&k));

        // Command detection: binary, alias, package runner, non-interactive exclusions.
        assert_eq!(detect::detect_from_command("mcode"), Some(k));
        assert_eq!(detect::detect_from_command("mycoder-cli --resume"), Some(k));
        assert_eq!(detect::detect_from_command("npx @acme/mycoder-cli"), Some(k));
        assert_eq!(detect::detect_from_command("mcode mcp list"), None);
        assert_eq!(detect::detect_from_command("mcode --list-models"), None);
        assert_eq!(detect::detect_from_command("mcode --version"), None);

        // Process detection: direct binary & node script.
        let p_bin = detect::ProcInfo { pid: 1, path: "/usr/local/bin/mcode".into(), args: vec!["mcode".into()] };
        assert_eq!(detect::detect_from_process(&p_bin), Some(k));
        let p_node = detect::ProcInfo {
            pid: 2,
            path: "/usr/local/bin/node".into(),
            args: vec!["node".into(), "/opt/lib/node_modules/@acme/mycoder-cli/index.js".into()],
        };
        assert_eq!(detect::detect_from_process(&p_node), Some(k));

        // Title detection.
        assert_eq!(detect::detect_from_title("MyCoder — repo"), Some(k));
        assert_eq!(detect::detect_from_title("zsh"), None);

        // Launch command includes quoted args.
        assert_eq!(launch::launch_command(k), "mcode --interactive 'hello world'");

        // Explicit delivery hint on custom agent wins in workflow deliver.
        assert_eq!(
            crate::workflow::deliver::parse_help(k, "Usage: mcode [options]\n"),
            crate::workflow::deliver::Delivery::Flag("-i")
        );

        // Deactivating hides from parse/all, but existing `AgentKind` handles remain valid.
        let gen_before = generation();
        sync(&[]);
        assert!(generation() > gen_before);
        assert_eq!(AgentKind::parse("mycoder"), None);
        assert!(!AgentKind::all().contains(&k));
        assert_eq!(k.slug(), "mycoder");
        assert_eq!(k.name(), "MyCoder");
    }

    #[test]
    fn custom_agent_auto_delivery_and_reload_dedup() {
        let mut cfg = CustomAgentConfig::with_defaults("mybot");
        cfg.approval_patterns = vec!["mybot wants to run".into()];
        let _g = Guard::with(&[cfg.clone()]);

        let k = AgentKind::parse("mybot").expect("mybot registered");
        assert_eq!(detect::detect_from_title("Mybot - task"), Some(k));
        assert_eq!(detect::detect_from_title("mybot: working"), Some(k));
        assert_eq!(detect::detect_from_title("mybot"), Some(k));
        assert_eq!(detect::detect_from_title("vim mybot.rs"), None);

        // Auto delivery probes `--help`.
        assert_eq!(
            crate::workflow::deliver::parse_help(k, "Usage: mybot [options] [prompt]\n"),
            crate::workflow::deliver::Delivery::Positional
        );
        assert_eq!(
            crate::workflow::deliver::parse_help(k, "Usage: mybot [options]\n"),
            crate::workflow::deliver::Delivery::Typed
        );

        // Toggling between two configs reuses historical allocations without growing total_allocated.
        let mut cfg2 = cfg.clone();
        cfg2.args = vec!["--fast".into()];
        sync(&[cfg2.clone()]);
        let after_second = registry().read().unwrap().total_allocated;
        sync(&[cfg.clone()]);
        sync(&[cfg2]);
        assert_eq!(registry().read().unwrap().total_allocated, after_second);

        // Registry::configure merges custom approval patterns.
        let mut reg = crate::agents::AgentRegistry::new();
        reg.configure(&AgentsConfig { custom: vec![cfg], ..Default::default() });
        assert_eq!(
            crate::agents::state::match_approval(&["Mybot wants to run ls".into()], &["mybot wants to run".into()]),
            Some("matches \"mybot wants to run\"".into())
        );
    }

    #[test]
    fn hex_color_parser_handles_valid_and_invalid_inputs() {
        assert_eq!(parse_hex_rgb("#4285F4"), Some((0x42, 0x85, 0xF4)));
        assert_eq!(parse_hex_rgb("10a37f"), Some((0x10, 0xA3, 0x7F)));
        assert_eq!(parse_hex_rgb("#fff"), None);
        assert_eq!(parse_hex_rgb("not-a-hex"), None);
    }
}
