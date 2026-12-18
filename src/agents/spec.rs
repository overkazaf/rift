//! Canonical, data-driven specification for every coding agent supported by Rift.
//!
//! Built-in agents live in [`BUILTINS`]; user-defined `[agents.custom.<slug>]`
//! entries in `config.toml` compile down to the exact same [`AgentSpec`] shape
//! (see `custom.rs`). Detection, launching, prompt delivery, approval matching,
//! restart exit sequences, and UI badges all read from [`AgentKind::spec`], so
//! adding a new agent requires one table entry and zero scattered `match` arms.

use super::AgentKind;

/// How an initial workflow prompt should be passed to an agent CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DeliveryHint {
    /// Inspect `<binary> --help` at runtime to decide between interactive flag,
    /// positional prompt, or typing into the TUI.
    #[default]
    Auto,
    /// `<binary> "<prompt>"` (for built-ins, still sanity-checked against `--help`).
    Positional,
    /// `<binary> <flag> "<prompt>"` (keeps the session interactive, e.g. `-i`).
    Flag(&'static str),
    /// Always type the prompt into the running agent once it settles idle.
    Typed,
}

impl DeliveryHint {
    /// Parse a `[agents.custom.*]` `delivery` value:
    /// `"auto"`, `"positional"`, `"typed"`, or `"flag:-i"` / `"-i"`.
    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let low = trimmed.to_ascii_lowercase();
        match low.as_str() {
            "" | "auto" => Some(Self::Auto),
            "positional" | "arg" => Some(Self::Positional),
            "typed" | "stdin" | "tui" => Some(Self::Typed),
            "-i" | "flag:-i" => Some(Self::Flag("-i")),
            "--prompt-interactive" | "flag:--prompt-interactive" => Some(Self::Flag("--prompt-interactive")),
            "-p" | "flag:-p" => Some(Self::Flag("-p")),
            "--prompt" | "flag:--prompt" => Some(Self::Flag("--prompt")),
            "-m" | "flag:-m" => Some(Self::Flag("-m")),
            "--message" | "flag:--message" => Some(Self::Flag("--message")),
            _ => None,
        }
    }

    pub fn parse_dynamic(s: &str) -> Option<Self> {
        if let Some(h) = Self::parse(s) {
            return Some(h);
        }
        let trimmed = s.trim();
        let flag = trimmed.strip_prefix("flag:").unwrap_or(trimmed).trim();
        if flag.starts_with('-') && flag.len() >= 2 && !flag.chars().any(char::is_whitespace) {
            return intern_dynamic_flag(flag).map(Self::Flag);
        }
        None
    }
}

/// Cap on distinct dynamic delivery flags interned across config reloads.
const MAX_INTERNED_FLAGS: usize = 64;

fn intern_dynamic_flag(flag: &str) -> Option<&'static str> {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = POOL.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&existing) = set.get(flag) {
        return Some(existing);
    }
    if set.len() >= MAX_INTERNED_FLAGS {
        return None;
    }
    let leaked: &'static str = Box::leak(flag.to_string().into_boxed_str());
    set.insert(leaked);
    Some(leaked)
}

/// Keystroke sequence sent to quit an agent cleanly on "Restart".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExitSequence {
    /// Two Ctrl+C presses (Claude Code, Codex, Gemini, pi, Aider, opencode, ...).
    #[default]
    DoubleCtrlC,
    /// Two Ctrl+D presses (Antigravity CLI `agy`).
    DoubleCtrlD,
    /// Type `/exit` and press Enter.
    SlashExit,
}

impl ExitSequence {
    /// Parse a `[agents.custom.*]` `exit` value.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "ctrl-c" | "double-ctrl-c" | "ctrlc" => Some(Self::DoubleCtrlC),
            "ctrl-d" | "double-ctrl-d" | "ctrld" => Some(Self::DoubleCtrlD),
            "slash-exit" | "/exit" | "exit" => Some(Self::SlashExit),
            _ => None,
        }
    }
}

/// One agent-specific screen approval-prompt rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalRule {
    /// Lowercase substring searched in the box-stripped screen tail.
    pub needle: &'static str,
    /// Optional second lowercase substring that must also appear in the tail.
    pub also: Option<&'static str>,
    /// Short human-readable label shown as the waiting reason.
    pub label: &'static str,
}

/// Complete declarative specification of a coding agent.
#[derive(Debug)]
pub struct AgentSpec {
    /// Short lowercase identifier (branch names, `--agent`, `config.toml`).
    pub slug: &'static str,
    /// Product / display name shown in the dock and command palette.
    pub name: &'static str,
    /// Executable launched by "New Agent" and workflows.
    pub binary: &'static str,
    /// Default arguments appended when launching.
    pub default_args: &'static [&'static str],
    /// Extra names accepted by [`AgentKind::parse`] (lowercase).
    pub aliases: &'static [&'static str],
    /// Executable basenames recognised by command / process detection (lowercase).
    pub binaries: &'static [&'static str],
    /// npm / pip package names recognised under `npx`/`uvx`/etc. (lowercase).
    pub packages: &'static [&'static str],
    /// Interpreter script path substrings (lowercase, e.g. `"/claude/versions/"`).
    pub script_needles: &'static [&'static str],
    /// Python `-m <module>` names (lowercase).
    pub python_modules: &'static [&'static str],
    /// Case-insensitive window-title substrings.
    pub title_needles: &'static [&'static str],
    /// Subcommands that never start an interactive session (lowercase).
    pub non_interactive_subs: &'static [&'static str],
    /// Flags anywhere in argv that never start an interactive session (lowercase).
    pub non_interactive_flags: &'static [&'static str],
    /// Agent-specific approval prompt patterns.
    pub approval_patterns: &'static [ApprovalRule],
    /// How workflows should pass initial prompts.
    pub delivery: DeliveryHint,
    /// How "Restart" exits a running session.
    pub exit_seq: ExitSequence,
    /// Extra `$HOME`-relative directories where this CLI is commonly installed.
    pub extra_bin_dirs: &'static [&'static str],
    /// Single-character sidebar icon (ASCII).
    pub glyph: char,
    /// Brand colour `(r, g, b)` for the icon chip.
    pub color: (u8, u8, u8),
}

/// Fallback spec used only if an out-of-range custom id were ever queried.
pub static FALLBACK_SPEC: AgentSpec = AgentSpec {
    slug: "custom",
    name: "Custom Agent",
    binary: "custom",
    default_args: &[],
    aliases: &[],
    binaries: &[],
    packages: &[],
    script_needles: &[],
    python_modules: &[],
    title_needles: &[],
    non_interactive_subs: &[],
    non_interactive_flags: &[],
    approval_patterns: &[],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: '?',
    color: (138, 180, 248),
};

pub static SPEC_CLAUDE: AgentSpec = AgentSpec {
    slug: "claude",
    name: "Claude Code",
    binary: "claude",
    default_args: &[],
    aliases: &["claude-code", "claudecode", "claude_code"],
    binaries: &["claude", "claude-code"],
    packages: &["@anthropic-ai/claude-code"],
    script_needles: &["@anthropic-ai/claude-code", "/claude-code/", "/claude/versions/"],
    python_modules: &[],
    title_needles: &["claude code"],
    non_interactive_subs: &[
        "mcp", "config", "doctor", "update", "install", "migrate-installer",
        "setup-token", "plugin", "plugins", "api-key",
    ],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "do you want to proceed?", also: None, label: "approve tool use" },
        ApprovalRule { needle: "do you want to make this edit", also: None, label: "approve edit" },
        ApprovalRule { needle: "do you want to create", also: Some("yes"), label: "approve new file" },
        ApprovalRule { needle: "do you want to overwrite", also: Some("yes"), label: "approve overwrite" },
        ApprovalRule { needle: "do you trust the files in this folder", also: None, label: "trust this folder" },
        ApprovalRule { needle: "ready to code?", also: Some("yes"), label: "approve plan" },
        ApprovalRule { needle: "would you like to proceed?", also: Some("yes"), label: "approve plan" },
        ApprovalRule { needle: "1. yes", also: Some("2. "), label: "choose an option" },
    ],
    delivery: DeliveryHint::Positional,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".claude/local"],
    glyph: 'C',
    color: (217, 119, 87),
};

pub static SPEC_CODEX: AgentSpec = AgentSpec {
    slug: "codex",
    name: "Codex",
    binary: "codex",
    default_args: &[],
    aliases: &["openai-codex", "codex-cli", "codex_cli"],
    binaries: &["codex"],
    packages: &["@openai/codex"],
    script_needles: &["@openai/codex", "/codex-cli/"],
    python_modules: &[],
    title_needles: &["openai codex"],
    non_interactive_subs: &["login", "logout", "mcp", "completion", "proto", "app", "doctor", "update"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow command?", also: None, label: "approve command" },
        ApprovalRule { needle: "would you like to run the following command", also: None, label: "approve command" },
        ApprovalRule { needle: "would you like to make the following edits", also: None, label: "approve edits" },
        ApprovalRule { needle: "yes, proceed", also: Some("esc"), label: "approve" },
        ApprovalRule { needle: "allow codex to work in this folder", also: None, label: "trust this folder" },
        ApprovalRule { needle: "press enter to confirm or esc", also: None, label: "confirm" },
    ],
    delivery: DeliveryHint::Positional,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: 'X',
    color: (16, 163, 127),
};

pub static SPEC_GEMINI: AgentSpec = AgentSpec {
    slug: "gemini",
    name: "Gemini CLI",
    binary: "gemini",
    default_args: &[],
    aliases: &["gemini-cli", "gemini_cli"],
    binaries: &["gemini"],
    packages: &["@google/gemini-cli"],
    script_needles: &["@google/gemini-cli", "/gemini-cli/"],
    python_modules: &[],
    title_needles: &["gemini cli", "\u{2726} gemini"],
    non_interactive_subs: &["mcp", "extensions"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow execution of", also: None, label: "approve command" },
        ApprovalRule { needle: "apply this change?", also: None, label: "approve edit" },
        ApprovalRule { needle: "yes, allow once", also: None, label: "approve" },
        ApprovalRule { needle: "do you trust this folder", also: None, label: "trust this folder" },
        ApprovalRule { needle: "do you trust the contents of this directory", also: None, label: "trust this folder" },
    ],
    delivery: DeliveryHint::Flag("-i"),
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: 'G',
    color: (66, 133, 244),
};

pub static SPEC_AGY: AgentSpec = AgentSpec {
    slug: "agy",
    name: "Antigravity",
    binary: "agy",
    default_args: &[],
    aliases: &["antigravity", "antigravity-cli", "antigravity_cli"],
    binaries: &["agy", "antigravity"],
    packages: &["@google/antigravity-cli"],
    script_needles: &["@google/antigravity-cli", "/antigravity-cli/", "/antigravity/"],
    python_modules: &[],
    title_needles: &["antigravity"],
    non_interactive_subs: &[
        "acp", "agent", "agents", "changelog", "conversations", "install",
        "mcp", "mic-serve", "models", "plugin", "plugins", "remote-control", "update",
    ],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow antigravity", also: None, label: "approve action" },
        ApprovalRule { needle: "approve tool call", also: None, label: "approve tool use" },
    ],
    delivery: DeliveryHint::Flag("-i"),
    exit_seq: ExitSequence::DoubleCtrlD,
    extra_bin_dirs: &[".agy/bin"],
    glyph: 'V',
    color: (99, 102, 241),
};

pub static SPEC_PI: AgentSpec = AgentSpec {
    slug: "pi",
    name: "pi",
    binary: "pi",
    default_args: &[],
    aliases: &["pi-coding-agent", "pi-agent", "pi_agent"],
    binaries: &["pi"],
    packages: &["@earendil-works/pi-coding-agent", "@mariozechner/pi-coding-agent"],
    script_needles: &["pi-coding-agent"],
    python_modules: &[],
    title_needles: &["\u{03c0} - ", "pi - "],
    non_interactive_subs: &["install", "remove", "uninstall", "update", "list", "config"],
    non_interactive_flags: &["--export", "--list-models"],
    approval_patterns: &[
        ApprovalRule { needle: "project trust", also: Some("saved decision"), label: "trust this folder" },
    ],
    delivery: DeliveryHint::Positional,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".pi/bin"],
    glyph: 'P',
    color: (235, 111, 146),
};

pub static SPEC_OPENCODE: AgentSpec = AgentSpec {
    slug: "opencode",
    name: "opencode",
    binary: "opencode",
    default_args: &[],
    aliases: &["open-code", "open_code"],
    binaries: &["opencode"],
    packages: &["opencode-ai", "opencode"],
    script_needles: &["opencode-ai", "/opencode/"],
    python_modules: &[],
    title_needles: &["oc | "],
    non_interactive_subs: &["auth", "models", "upgrade", "uninstall", "mcp", "agent"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow always", also: Some("allow once"), label: "grant permission" },
        ApprovalRule { needle: "permission required", also: None, label: "grant permission" },
    ],
    delivery: DeliveryHint::Positional,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".opencode/bin"],
    glyph: 'O',
    color: (180, 180, 190),
};

pub static SPEC_AIDER: AgentSpec = AgentSpec {
    slug: "aider",
    name: "Aider",
    binary: "aider",
    default_args: &[],
    aliases: &["aider-chat"],
    binaries: &["aider"],
    packages: &["aider-chat", "aider-install", "aider"],
    script_needles: &["/aider/"],
    python_modules: &["aider"],
    title_needles: &["aider:"],
    non_interactive_subs: &[],
    non_interactive_flags: &["--list-models", "--models"],
    approval_patterns: &[
        ApprovalRule { needle: "(y)es/(n)o", also: None, label: "answer y/n" },
    ],
    delivery: DeliveryHint::Typed,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: 'A',
    color: (84, 190, 100),
};

pub static SPEC_CURSOR: AgentSpec = AgentSpec {
    slug: "cursor",
    name: "Cursor CLI",
    binary: "cursor-agent",
    default_args: &[],
    aliases: &["cursor-cli", "cursor_agent", "cursor_cli"],
    binaries: &["cursor-agent"],
    packages: &[],
    script_needles: &["cursor-agent"],
    python_modules: &[],
    title_needles: &["cursor agent", "cursor-agent"],
    non_interactive_subs: &["login", "logout", "status", "update", "mcp", "about"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "run (once)", also: None, label: "approve command" },
        ApprovalRule { needle: "add to allowlist", also: None, label: "approve command" },
    ],
    delivery: DeliveryHint::Positional,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".cursor/bin"],
    glyph: 'U',
    color: (130, 140, 255),
};

pub static SPEC_GOOSE: AgentSpec = AgentSpec {
    slug: "goose",
    name: "Goose",
    binary: "goose",
    default_args: &[],
    aliases: &["goose-cli", "block-goose"],
    binaries: &["goose"],
    packages: &[],
    script_needles: &["/goose/"],
    python_modules: &[],
    title_needles: &["goose session"],
    non_interactive_subs: &["configure", "info", "mcp", "project", "recipe", "schedule", "update", "bench"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "goose would like to", also: None, label: "approve tool use" },
        ApprovalRule { needle: "allow tool", also: Some("goose"), label: "approve tool use" },
    ],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".local/share/goose/bin", ".goose/bin"],
    glyph: 'S',
    color: (245, 158, 11),
};

pub static SPEC_AMP: AgentSpec = AgentSpec {
    slug: "amp",
    name: "Amp",
    binary: "amp",
    default_args: &[],
    aliases: &["sourcegraph-amp", "amp-cli"],
    binaries: &["amp"],
    packages: &["@sourcegraph/amp"],
    script_needles: &["@sourcegraph/amp", "/amp-cli/"],
    python_modules: &[],
    title_needles: &["amp - "],
    non_interactive_subs: &["login", "logout", "threads", "tools", "mcp", "update", "permissions"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow tool call", also: None, label: "approve tool use" },
    ],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".amp/bin"],
    glyph: 'M',
    color: (243, 79, 41),
};

pub static SPEC_DROID: AgentSpec = AgentSpec {
    slug: "droid",
    name: "Droid",
    binary: "droid",
    default_args: &[],
    aliases: &["factory-droid", "factory"],
    binaries: &["droid"],
    packages: &["@factory/cli"],
    script_needles: &["/factory/droid", "@factory/cli"],
    python_modules: &[],
    title_needles: &["factory droid"],
    non_interactive_subs: &["login", "logout", "mcp", "update", "doctor", "config"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "approve droid", also: None, label: "approve tool use" },
    ],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".factory/bin"],
    glyph: 'D',
    color: (239, 108, 0),
};

pub static SPEC_KIRO: AgentSpec = AgentSpec {
    slug: "kiro",
    name: "Kiro CLI",
    binary: "kiro-cli",
    default_args: &[],
    aliases: &["kiro-cli", "kiro_cli", "aws-kiro"],
    binaries: &["kiro-cli", "kiro"],
    packages: &[],
    script_needles: &["kiro-cli"],
    python_modules: &[],
    title_needles: &["kiro cli", "kiro-cli"],
    non_interactive_subs: &["login", "logout", "doctor", "settings", "mcp", "update", "diagnostic"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow this action", also: None, label: "approve tool use" },
        ApprovalRule { needle: "trust this tool", also: None, label: "approve tool use" },
    ],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[".kiro/bin"],
    glyph: 'K',
    color: (144, 70, 255),
};

pub static SPEC_COPILOT: AgentSpec = AgentSpec {
    slug: "copilot",
    name: "Copilot CLI",
    binary: "copilot",
    default_args: &[],
    aliases: &["copilot-cli", "github-copilot", "gh-copilot"],
    binaries: &["copilot"],
    packages: &["@github/copilot"],
    script_needles: &["@github/copilot"],
    python_modules: &[],
    title_needles: &["github copilot", "copilot cli"],
    non_interactive_subs: &["login", "logout", "auth", "update", "config"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "confirm tool execution", also: None, label: "approve tool use" },
        ApprovalRule { needle: "allow copilot", also: None, label: "approve tool use" },
    ],
    delivery: DeliveryHint::Auto,
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: 'H',
    color: (110, 118, 129),
};

pub static SPEC_QWEN: AgentSpec = AgentSpec {
    slug: "qwen",
    name: "Qwen Code",
    binary: "qwen",
    default_args: &[],
    aliases: &["qwen-code", "qwencode", "qwen_code"],
    binaries: &["qwen"],
    packages: &["@qwen-code/qwen-code"],
    script_needles: &["@qwen-code/qwen-code", "/qwen-code/"],
    python_modules: &[],
    title_needles: &["qwen code"],
    non_interactive_subs: &["mcp", "extensions"],
    non_interactive_flags: &[],
    approval_patterns: &[
        ApprovalRule { needle: "allow execution of", also: None, label: "approve command" },
    ],
    delivery: DeliveryHint::Flag("-i"),
    exit_seq: ExitSequence::DoubleCtrlC,
    extra_bin_dirs: &[],
    glyph: 'Q',
    color: (124, 58, 237),
};

/// Ordered table of `(AgentKind, &'static AgentSpec)` for every built-in agent.
pub const BUILTINS: &[(AgentKind, &'static AgentSpec)] = &[
    (AgentKind::ClaudeCode, &SPEC_CLAUDE),
    (AgentKind::Codex, &SPEC_CODEX),
    (AgentKind::Gemini, &SPEC_GEMINI),
    (AgentKind::Agy, &SPEC_AGY),
    (AgentKind::Pi, &SPEC_PI),
    (AgentKind::OpenCode, &SPEC_OPENCODE),
    (AgentKind::Aider, &SPEC_AIDER),
    (AgentKind::CursorAgent, &SPEC_CURSOR),
    (AgentKind::Goose, &SPEC_GOOSE),
    (AgentKind::Amp, &SPEC_AMP),
    (AgentKind::Droid, &SPEC_DROID),
    (AgentKind::Kiro, &SPEC_KIRO),
    (AgentKind::Copilot, &SPEC_COPILOT),
    (AgentKind::QwenCode, &SPEC_QWEN),
];

/// Look up the static spec of a built-in [`AgentKind`].
pub fn builtin_spec(kind: AgentKind) -> Option<&'static AgentSpec> {
    BUILTINS.iter().find(|(k, _)| *k == kind).map(|(_, s)| *s)
}

/// Comma-separated list of supported agent binaries (built-ins + active custom),
/// capped to `max_shown` entries with a `"+N more"` suffix for compact UI hints.
pub fn supported_agents_summary(max_shown: usize) -> String {
    let all = AgentKind::all();
    let max = max_shown.max(1);
    let mut parts: Vec<&'static str> = all.iter().take(max).map(|k| k.binary()).collect();
    if all.len() > max {
        return format!("{}, +{} more", parts.join(", "), all.len() - max);
    }
    if parts.is_empty() {
        parts.push("claude");
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn builtin_specs_are_consistent_and_unique() {
        assert_eq!(BUILTINS.len(), AgentKind::ALL.len());
        let mut slugs = HashSet::new();
        for &(kind, spec) in BUILTINS {
            assert!(slugs.insert(spec.slug), "duplicate slug {}", spec.slug);
            assert_eq!(spec.slug, spec.slug.to_ascii_lowercase());
            assert!(!spec.name.is_empty());
            assert!(!spec.binary.is_empty());
            assert!(!spec.binaries.is_empty(), "{} has no binaries", spec.slug);
            assert!(!spec.approval_patterns.is_empty(), "{} has no approval patterns", spec.slug);
            for r in spec.approval_patterns {
                assert_eq!(r.needle, r.needle.to_lowercase(), "{}: needle not lowercase", spec.slug);
                assert!(r.needle.len() >= 4, "{}: needle too short", spec.slug);
                assert!(!r.label.is_empty());
                if let Some(a) = r.also {
                    assert_eq!(a, a.to_lowercase());
                }
            }
            assert_eq!(kind.spec().slug, spec.slug);
        }
    }

    #[test]
    fn delivery_and_exit_parsers_cover_all_forms() {
        assert_eq!(DeliveryHint::parse("auto"), Some(DeliveryHint::Auto));
        assert_eq!(DeliveryHint::parse("positional"), Some(DeliveryHint::Positional));
        assert_eq!(DeliveryHint::parse("typed"), Some(DeliveryHint::Typed));
        assert_eq!(DeliveryHint::parse("flag:-i"), Some(DeliveryHint::Flag("-i")));
        assert_eq!(DeliveryHint::parse("-i"), Some(DeliveryHint::Flag("-i")));
        assert_eq!(DeliveryHint::parse("bogus"), None);

        assert_eq!(ExitSequence::parse("ctrl-c"), Some(ExitSequence::DoubleCtrlC));
        assert_eq!(ExitSequence::parse("double-ctrl-d"), Some(ExitSequence::DoubleCtrlD));
        assert_eq!(ExitSequence::parse("/exit"), Some(ExitSequence::SlashExit));
        assert_eq!(ExitSequence::parse("nope"), None);
    }

    #[test]
    fn summary_lists_builtins_compactly() {
        let s = supported_agents_summary(6);
        assert!(s.contains("claude") && s.contains("agy") && s.contains("pi"));
        assert!(s.contains("more"));
    }

    #[test]
    fn parse_dynamic_interns_repeated_flags_without_leaking() {
        let a = DeliveryHint::parse_dynamic("flag:--custom-intern-test").unwrap();
        let b = DeliveryHint::parse_dynamic("flag:--custom-intern-test").unwrap();
        match (a, b) {
            (DeliveryHint::Flag(sa), DeliveryHint::Flag(sb)) => {
                assert_eq!(sa, "--custom-intern-test");
                assert!(std::ptr::eq(sa, sb), "repeated dynamic flag should return the same interned ptr");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
