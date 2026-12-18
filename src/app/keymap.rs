//! Rift's own keybindings: the single built-in default table, the chord
//! parser/matcher, and user overrides from the `[keybindings]` config section.
//!
//! Design rules (see docs in `--list-keybindings`):
//!  * macOS: Rift chords use Cmd (`cmd` / `mod`); Cmd chords never reach a program.
//!  * Linux/Windows: `mod` is Ctrl and Rift chords are Ctrl+Shift+<key>, so plain
//!    Ctrl/Alt chords belong to the shell and editors.
//!  * Every plain Ctrl or Alt chord (without Cmd/Super or Ctrl+Shift) is passed
//!    through to the foreground program while it owns the keyboard (alternate
//!    screen, kitty keyboard protocol enabled, or mouse reporting on) - except
//!    the `Essential` actions. `Ctrl+Shift+*` is Rift's Linux/Windows shortcut
//!    namespace and never falls through to `encode_legacy` (avoiding `^D`/`^Z`/`^S` leaks).

use std::collections::HashMap;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

/// Whether an action keeps working while a program owns the keyboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Guard {
    /// Clipboard / tab management: always handled by Rift.
    Essential,
    /// Suppressed (key passes through) while a full-screen program owns the keys.
    Passthrough,
}

macro_rules! actions {
    ($( $variant:ident, $name:literal, $desc:literal, $guard:ident, [$($mac:literal),*], [$($other:literal),*]; )*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Action { $($variant),* }

        pub const ACTIONS: &[ActionDef] = &[
            $( ActionDef {
                action: Action::$variant,
                name: $name,
                desc: $desc,
                guard: Guard::$guard,
                mac: &[$($mac),*],
                other: &[$($other),*],
            } ),*
        ];
    };
}

pub struct ActionDef {
    pub action: Action,
    pub name: &'static str,
    pub desc: &'static str,
    pub guard: Guard,
    pub mac: &'static [&'static str],
    pub other: &'static [&'static str],
}

impl ActionDef {
    pub fn defaults(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") { self.mac } else { self.other }
    }
}

// name, description, guard, [macOS chords], [other chords]
// `mod` = Cmd on macOS, Ctrl elsewhere; `cmd` = Cmd / Super.
actions! {
    Copy,           "copy",            "Copy selection",                     Essential,   ["cmd+c"], ["ctrl+shift+c", "ctrl+insert"];
    Paste,          "paste",           "Paste clipboard",                    Essential,   ["cmd+v"], ["ctrl+shift+v", "shift+insert"];
    SelectAll,      "select_all",      "Select all",                         Passthrough, ["cmd+a"], ["super+a"];
    SplitRight,     "split_right",     "Split pane left/right",              Passthrough, ["cmd+d"], ["super+d"];
    SplitDown,      "split_down",      "Split pane top/bottom",              Passthrough, ["mod+shift+d", "mod+shift+-"], ["ctrl+shift+d"];
    Search,         "search",          "Search scrollback",                  Passthrough, ["cmd+f", "mod+shift+f"], ["ctrl+shift+f", "super+f"];
    CommandPalette, "command_palette", "Command palette",                    Passthrough, ["cmd+shift+p", "cmd+p"], ["ctrl+shift+p", "super+p"];
    HistorySearch,  "history_search",  "Smart history search",               Passthrough, ["cmd+y"], ["ctrl+alt+r"];
    Autocomplete,   "autocomplete",    "Autocomplete suggestions",           Passthrough, ["cmd+."], ["ctrl+shift+space"];
    NewTab,         "new_tab",         "New tab",                            Essential,   ["cmd+t", "mod+shift+t"], ["ctrl+shift+t"];
    CloseTab,       "close_tab",       "Close tab",                          Essential,   ["mod+shift+w"], ["ctrl+shift+w"];
    NewWindow,      "new_window",      "New window",                         Essential,   ["cmd+n"], ["super+n"];
    CloseWindow,    "close_window",    "Close window",                       Essential,   ["cmd+alt+w"], ["ctrl+alt+shift+w"];
    PrevTab,        "prev_tab",        "Previous tab",                       Essential,   ["mod+shift+[", "ctrl+shift+tab"], ["ctrl+shift+[", "ctrl+shift+tab"];
    NextTab,        "next_tab",        "Next tab",                           Essential,   ["mod+shift+]", "ctrl+tab"], ["ctrl+shift+]", "ctrl+tab"];
    Preferences,    "preferences",     "Preferences",                        Passthrough, ["cmd+,", "mod+shift+,"], ["ctrl+shift+,"];
    Welcome,        "welcome",         "Welcome guide / shortcut help",      Passthrough, ["mod+shift+/"], ["ctrl+shift+/"];
    Recording,      "recording",       "Toggle session recording",           Passthrough, ["mod+shift+r"], ["ctrl+shift+r"];
    TimeWarp,       "time_warp",       "Time warp (history replay)",         Passthrough, ["mod+shift+z"], ["ctrl+shift+z"];
    Hud,            "hud",             "System HUD",                         Passthrough, ["mod+shift+h"], ["ctrl+shift+h"];
    Ssh,            "ssh",             "SSH connect",                        Passthrough, ["mod+shift+s"], ["ctrl+shift+s"];
    AiAssistant,    "ai_assistant",    "AI assistant panel",                 Passthrough, ["mod+shift+a"], ["ctrl+shift+a"];
    Browser,        "browser",         "Embedded browser",                   Passthrough, ["mod+shift+b"], ["ctrl+shift+b"];
    GitPanel,       "git_panel",       "Git panel",                          Passthrough, ["mod+shift+g"], ["ctrl+shift+g"];
    CompareOutput,  "compare_output",  "Compare pane output",                Passthrough, ["mod+shift+k"], ["ctrl+shift+k"];
    FileManager,    "file_manager",    "File manager",                       Passthrough, ["mod+shift+e"], ["ctrl+shift+e"];
    Cicd,           "cicd",            "CI/CD panel",                        Passthrough, ["mod+shift+i"], ["ctrl+shift+i"];
    Teaching,       "teaching",        "Teaching mode",                      Passthrough, ["mod+shift+l"], ["ctrl+shift+l"];
    Heatmap,        "heatmap",         "Command heatmap",                    Passthrough, ["mod+shift+y"], ["ctrl+shift+y"];
    Docker,         "docker",          "Docker panel",                       Passthrough, ["mod+shift+o"], ["ctrl+shift+o"];
    Regex,          "regex",           "Regex playground",                   Passthrough, ["mod+shift+x"], ["ctrl+shift+x"];
    SecretMask,     "secret_mask",     "Secret masking",                     Passthrough, ["mod+shift+m"], ["ctrl+shift+m"];
    AuditLog,       "audit_log",       "Audit log",                          Passthrough, ["mod+shift+u"], ["ctrl+shift+u"];
    Broadcast,      "broadcast",       "Broadcast input to all panes",       Passthrough, ["mod+alt+i"], ["ctrl+alt+i"];
    Observer,       "observer",        "Observer summary",                   Passthrough, ["mod+shift+n"], ["ctrl+shift+n"];
    ReviewChanges,  "review_changes",  "Review: changes since checkpoint",   Passthrough, ["mod+shift+j"], ["ctrl+shift+j"];
    ReviewMark,     "review_mark",     "Review: mark checkpoint",            Passthrough, [], [];
    ZoomIn,         "zoom_in",         "Font zoom in",                       Essential,   ["cmd+=", "cmd+shift+="], ["ctrl+="];
    ZoomOut,        "zoom_out",        "Font zoom out",                      Essential,   ["cmd+-"], ["ctrl+-"];
    ZoomReset,      "zoom_reset",      "Reset font zoom",                    Essential,   ["cmd+0"], ["ctrl+0"];
    AgentMissionControl, "agent_mission_control", "Agent Mission Control dock", Essential, ["mod+shift+;"], ["ctrl+shift+;"];
    AgentNextAttention,  "agent_next_attention",  "Next agent needing you",     Essential, ["mod+shift+."], ["ctrl+shift+."];
    EffectCrt,      "effect_crt",      "Effect: CRT",                        Passthrough, ["ctrl+shift+1"], ["ctrl+shift+1"];
    EffectGlitch,   "effect_glitch",   "Effect: Glitch",                     Passthrough, ["ctrl+shift+2"], ["ctrl+shift+2"];
    EffectNeon,     "effect_neon",     "Effect: Neon",                       Passthrough, ["ctrl+shift+3"], ["ctrl+shift+3"];
    EffectMatrix,   "effect_matrix",   "Effect: Matrix",                     Passthrough, ["ctrl+shift+4"], ["ctrl+shift+4"];
    EffectAmber,    "effect_amber",    "Effect: Amber",                      Passthrough, ["ctrl+shift+5"], ["ctrl+shift+5"];
    EffectHologram, "effect_hologram", "Effect: Hologram",                   Passthrough, ["ctrl+shift+6"], ["ctrl+shift+6"];
    EffectOff,      "effect_off",      "Effect: off",                        Passthrough, ["ctrl+shift+0"], ["ctrl+shift+0"];
    EffectIntensityUp,   "effect_intensity_up",   "Effect intensity +",      Passthrough, ["ctrl+shift+="], ["ctrl+shift+="];
    EffectIntensityDown, "effect_intensity_down", "Effect intensity -",      Passthrough, ["ctrl+shift+-"], ["ctrl+shift+-"];
}

/// Extended rebindable navigation & utility actions (kept in a separate enum
/// from [`Action`] for zero-conflict Wave 1/Wave 2 integration).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ExtendedAction {
    Tab1,
    Tab2,
    Tab3,
    Tab4,
    Tab5,
    Tab6,
    Tab7,
    Tab8,
    Tab9,
    ClearBuffer,
    BlockJumpPrev,
    BlockJumpNext,
}

#[allow(dead_code)]
impl ExtendedAction {
    /// 0-based tab index for `Tab1`..`Tab9`.
    pub fn tab_index(self) -> Option<usize> {
        Some(match self {
            Self::Tab1 => 0,
            Self::Tab2 => 1,
            Self::Tab3 => 2,
            Self::Tab4 => 3,
            Self::Tab5 => 4,
            Self::Tab6 => 5,
            Self::Tab7 => 6,
            Self::Tab8 => 7,
            Self::Tab9 => 8,
            _ => return None,
        })
    }
}

#[allow(dead_code)]
pub struct ExtendedActionDef {
    pub action: ExtendedAction,
    pub name: &'static str,
    pub desc: &'static str,
    pub guard: Guard,
    pub mac: &'static [&'static str],
    pub other: &'static [&'static str],
}

impl ExtendedActionDef {
    pub fn defaults(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") { self.mac } else { self.other }
    }
}

pub const EXTENDED_ACTIONS: &[ExtendedActionDef] = &[
    ExtendedActionDef { action: ExtendedAction::Tab1, name: "tab_1", desc: "Jump to tab 1", guard: Guard::Essential, mac: &["cmd+1"], other: &["alt+1"] },
    ExtendedActionDef { action: ExtendedAction::Tab2, name: "tab_2", desc: "Jump to tab 2", guard: Guard::Essential, mac: &["cmd+2"], other: &["alt+2"] },
    ExtendedActionDef { action: ExtendedAction::Tab3, name: "tab_3", desc: "Jump to tab 3", guard: Guard::Essential, mac: &["cmd+3"], other: &["alt+3"] },
    ExtendedActionDef { action: ExtendedAction::Tab4, name: "tab_4", desc: "Jump to tab 4", guard: Guard::Essential, mac: &["cmd+4"], other: &["alt+4"] },
    ExtendedActionDef { action: ExtendedAction::Tab5, name: "tab_5", desc: "Jump to tab 5", guard: Guard::Essential, mac: &["cmd+5"], other: &["alt+5"] },
    ExtendedActionDef { action: ExtendedAction::Tab6, name: "tab_6", desc: "Jump to tab 6", guard: Guard::Essential, mac: &["cmd+6"], other: &["alt+6"] },
    ExtendedActionDef { action: ExtendedAction::Tab7, name: "tab_7", desc: "Jump to tab 7", guard: Guard::Essential, mac: &["cmd+7"], other: &["alt+7"] },
    ExtendedActionDef { action: ExtendedAction::Tab8, name: "tab_8", desc: "Jump to tab 8", guard: Guard::Essential, mac: &["cmd+8"], other: &["alt+8"] },
    ExtendedActionDef { action: ExtendedAction::Tab9, name: "tab_9", desc: "Jump to last / 9th tab", guard: Guard::Essential, mac: &["cmd+9"], other: &["alt+9"] },
    ExtendedActionDef { action: ExtendedAction::ClearBuffer, name: "clear_buffer", desc: "Clear terminal scrollback", guard: Guard::Passthrough, mac: &["cmd+alt+k"], other: &["ctrl+shift+backspace"] },
    ExtendedActionDef { action: ExtendedAction::BlockJumpPrev, name: "block_jump_prev", desc: "Jump to previous command block", guard: Guard::Passthrough, mac: &["cmd+shift+up"], other: &["ctrl+shift+up"] },
    ExtendedActionDef { action: ExtendedAction::BlockJumpNext, name: "block_jump_next", desc: "Jump to next command block", guard: Guard::Passthrough, mac: &["cmd+shift+down"], other: &["ctrl+shift+down"] },
];

/// Chords owned by other modules; listed for documentation only (not rebindable).
pub const FIXED: &[(&str, &str, &str)] = &[
    ("Quit", "Cmd+Q", "Ctrl+Shift+Q"),
    ("Ask AI about this (inline)", "Cmd+K", "-"),
    ("Command blocks: jump / copy", "Cmd+Shift+Up/Down, Cmd+C on block", "Ctrl+Shift+Up/Down"),
    ("Pane focus", "Cmd+Alt+Arrows, Cmd+[ / Cmd+]", "Ctrl+Alt+Arrows, Ctrl+Alt+[ / ], Alt+Arrows (toward neighbour)"),
    ("Pane resize", "Cmd+Ctrl+Arrows", "Alt+Shift+Arrows (or Super+Ctrl+Arrows)"),
    ("Pane swap", "Cmd+Ctrl+Shift+Arrows", "Ctrl+Alt+Shift+Arrows (or Super+Ctrl+Shift+Arrows)"),
    ("Pane zoom", "Cmd+Shift+Enter", "Ctrl+Shift+Enter (or Super+Shift+Enter)"),
    ("Pane equalize", "Cmd+Ctrl+=", "Ctrl+Alt+= (or Super+Ctrl+=)"),
    ("Close pane", "Cmd+W", "Ctrl+Alt+W (or Super+W)"),
    ("Scrollback", "Shift+PageUp/PageDown/Home/End (shell screen only)", "same"),
    ("Autocomplete (legacy)", "Ctrl+Space at a shell prompt (OSC 133), not in alt screen", "same"),
];

// ───────────────────────── chords ─────────────────────────

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum KeyId {
    Char(char),
    Named(&'static str),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub sup: bool,
    pub key: KeyId,
}

impl Chord {
    /// True for chords a terminal program could also receive (plain Ctrl or Alt
    /// without Cmd/Super). `Ctrl+Shift+*` chords are excluded because legacy
    /// terminals cannot distinguish them from `Ctrl+*` and Rift uses them as its
    /// Linux/Windows shortcut namespace (preventing `^D`/`^Z`/`^S` leaks into TUIs).
    pub fn is_program_chord(&self) -> bool {
        (self.ctrl || self.alt) && !self.sup && !(self.ctrl && self.shift)
    }

    pub fn parse(s: &str) -> Result<Chord, String> {
        let s = s.trim().to_ascii_lowercase();
        if s.is_empty() {
            return Err("empty chord".into());
        }
        // Split on '+', but a trailing "+" (or "++") is the '+' key itself.
        let (mods_part, key_part) = if s == "+" {
            ("", "+")
        } else if let Some(stripped) = s.strip_suffix("++") {
            (stripped, "+")
        } else if let Some(idx) = s.rfind('+') {
            (&s[..idx], &s[idx + 1..])
        } else {
            ("", s.as_str())
        };
        let mut c = Chord { ctrl: false, alt: false, shift: false, sup: false, key: KeyId::Char(' ') };
        for m in mods_part.split('+').filter(|m| !m.is_empty()) {
            match m.trim() {
                "ctrl" | "control" => c.ctrl = true,
                "alt" | "opt" | "option" => c.alt = true,
                "shift" => c.shift = true,
                "cmd" | "command" | "super" | "win" | "meta" => c.sup = true,
                "mod" => {
                    if cfg!(target_os = "macos") { c.sup = true } else { c.ctrl = true }
                }
                other => return Err(format!("unknown modifier '{other}'")),
            }
        }
        c.key = parse_key(key_part.trim())?;
        Ok(c)
    }

    pub fn display(&self) -> String {
        let mut parts: Vec<String> = vec![];
        if self.ctrl { parts.push("Ctrl".into()); }
        if self.alt { parts.push(if cfg!(target_os = "macos") { "Opt".into() } else { "Alt".into() }); }
        if self.shift { parts.push("Shift".into()); }
        if self.sup { parts.push(if cfg!(target_os = "macos") { "Cmd".into() } else { "Super".into() }); }
        parts.push(match &self.key {
            KeyId::Char(c) => c.to_uppercase().to_string(),
            KeyId::Named(n) => {
                let mut cs = n.chars();
                cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
            }
        });
        parts.join("+")
    }
}

const NAMED: &[&str] = &[
    "enter", "tab", "space", "escape", "backspace", "delete", "insert", "home", "end",
    "pageup", "pagedown", "up", "down", "left", "right",
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
];

fn parse_key(k: &str) -> Result<KeyId, String> {
    let canon = match k {
        "return" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" | "pgdown" => "pagedown",
        "plus" => return Ok(KeyId::Char('+')),
        "minus" => return Ok(KeyId::Char('-')),
        "comma" => return Ok(KeyId::Char(',')),
        "period" => return Ok(KeyId::Char('.')),
        other => other,
    };
    if let Some(n) = NAMED.iter().find(|n| **n == canon) {
        return Ok(KeyId::Named(n));
    }
    let mut it = canon.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => Ok(KeyId::Char(c)),
        _ => Err(format!("unknown key '{k}'")),
    }
}

fn named_id(n: &NamedKey) -> Option<&'static str> {
    use NamedKey::*;
    Some(match n {
        Enter => "enter",
        Tab => "tab",
        Space => "space",
        Escape => "escape",
        Backspace => "backspace",
        Delete => "delete",
        Insert => "insert",
        Home => "home",
        End => "end",
        PageUp => "pageup",
        PageDown => "pagedown",
        ArrowUp => "up",
        ArrowDown => "down",
        ArrowLeft => "left",
        ArrowRight => "right",
        F1 => "f1", F2 => "f2", F3 => "f3", F4 => "f4", F5 => "f5", F6 => "f6",
        F7 => "f7", F8 => "f8", F9 => "f9", F10 => "f10", F11 => "f11", F12 => "f12",
        _ => return None,
    })
}

/// Chord for a key event: the unmodified key plus the held modifiers.
pub fn chord_of(event: &KeyEvent, m: ModifiersState) -> Option<Chord> {
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    let mut key = event.key_without_modifiers();
    // Some platforms report control characters / empty for the unmodified key.
    if let Key::Character(s) = &key {
        if s.chars().next().map_or(true, |c| (c as u32) < 0x20) {
            key = event.logical_key.clone();
        }
    }
    let id = match &key {
        Key::Named(n) => KeyId::Named(named_id(n)?),
        Key::Character(s) => {
            let c = s.chars().next()?;
            KeyId::Char(c.to_lowercase().next().unwrap_or(c))
        }
        _ => return None,
    };
    Some(Chord { ctrl: m.control_key(), alt: m.alt_key(), shift: m.shift_key(), sup: m.super_key(), key: id })
}

// ───────────────────────── keymap ─────────────────────────

pub struct Keymap {
    map: HashMap<Chord, Action>,
    /// Effective chord list per action (defaults or user override).
    chords: Vec<(Action, Vec<Chord>, bool)>,
    ext_map: HashMap<Chord, ExtendedAction>,
    ext_chords: Vec<(ExtendedAction, Vec<Chord>, bool)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::build(&[])
    }
}

impl Keymap {
    /// Build from defaults plus `[keybindings]` overrides (action -> chords).
    /// Invalid entries are logged and ignored; an empty list / "none" unbinds.
    pub fn build(overrides: &[(String, Vec<String>)]) -> Keymap {
        let mut chords: Vec<(Action, Vec<Chord>, bool)> = Vec::new();
        for def in ACTIONS {
            let mut list = Vec::new();
            for s in def.defaults() {
                match Chord::parse(s) {
                    Ok(c) => list.push(c),
                    Err(e) => log::error!("built-in keybinding {}={s}: {e}", def.name),
                }
            }
            chords.push((def.action, list, false));
        }
        let mut ext_chords: Vec<(ExtendedAction, Vec<Chord>, bool)> = Vec::new();
        for def in EXTENDED_ACTIONS {
            let mut list = Vec::new();
            for s in def.defaults() {
                match Chord::parse(s) {
                    Ok(c) => list.push(c),
                    Err(e) => log::error!("built-in keybinding {}={s}: {e}", def.name),
                }
            }
            ext_chords.push((def.action, list, false));
        }
        for (name, specs) in overrides {
            let parse_specs = |specs: &[String], name: &str| {
                let mut list = Vec::new();
                for s in specs {
                    if s.is_empty() || s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("unbound") {
                        continue;
                    }
                    match Chord::parse(s) {
                        Ok(c) => list.push(c),
                        Err(e) => log::warn!("[keybindings] {name} = \"{s}\": {e}"),
                    }
                }
                list
            };
            if let Some(def) = ACTIONS.iter().find(|d| d.name == name.as_str()) {
                let list = parse_specs(specs, name);
                if let Some(slot) = chords.iter_mut().find(|(a, _, _)| *a == def.action) {
                    slot.1 = list;
                    slot.2 = true;
                }
            } else if let Some(def) = EXTENDED_ACTIONS.iter().find(|d| d.name == name.as_str()) {
                let list = parse_specs(specs, name);
                if let Some(slot) = ext_chords.iter_mut().find(|(a, _, _)| *a == def.action) {
                    slot.1 = list;
                    slot.2 = true;
                }
            } else {
                log::warn!("[keybindings] unknown action '{name}'");
            }
        }
        // User overrides win over built-in chords bound to other actions.
        let mut map = HashMap::new();
        let mut ext_map = HashMap::new();
        for pass_user in [false, true] {
            for (a, list, user) in &chords {
                if *user != pass_user {
                    continue;
                }
                for c in list {
                    map.insert(c.clone(), *a);
                    if pass_user {
                        ext_map.remove(c);
                    }
                }
            }
            for (a, list, user) in &ext_chords {
                if *user != pass_user {
                    continue;
                }
                for c in list {
                    ext_map.insert(c.clone(), *a);
                    if pass_user {
                        map.remove(c);
                    }
                }
            }
        }
        Keymap { map, chords, ext_map, ext_chords }
    }

    pub fn lookup(&self, chord: &Chord) -> Option<Action> {
        self.map.get(chord).copied()
    }

    pub fn lookup_event(&self, event: &KeyEvent, m: ModifiersState) -> Option<(Action, Chord)> {
        let chord = chord_of(event, m)?;
        let a = self.lookup(&chord)?;
        Some((a, chord))
    }

    #[allow(dead_code)]
    pub fn lookup_extended_chord(&self, chord: &Chord) -> Option<ExtendedAction> {
        self.ext_map.get(chord).copied()
    }

    #[allow(dead_code)]
    pub fn lookup_extended(&self, event: &KeyEvent, m: ModifiersState) -> Option<(ExtendedAction, Chord)> {
        let chord = chord_of(event, m)?;
        let a = self.lookup_extended_chord(&chord)?;
        Some((a, chord))
    }

    /// Chords currently bound to `action`, formatted for display.
    pub fn display(&self, action: Action) -> String {
        self.chords
            .iter()
            .find(|(a, _, _)| *a == action)
            .map(|(_, l, _)| l.iter().map(Chord::display).collect::<Vec<_>>().join(", "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(unbound)".into())
    }

    /// Primary display label for an action (empty string when unbound), suited
    /// for menu items, context menus, command palette, and preferences.
    pub fn label_for(&self, action: Action) -> String {
        self.primary(action).unwrap_or_default()
    }

    /// Primary display label for an extended action (empty when unbound).
    pub fn label_for_extended(&self, action: ExtendedAction) -> String {
        self.ext_chords
            .iter()
            .find(|(a, _, _)| *a == action)
            .and_then(|(_, l, _)| l.first())
            .map(Chord::display)
            .unwrap_or_default()
    }

    /// All chords bound to an extended action, formatted for `--list-keybindings`.
    pub fn display_extended(&self, action: ExtendedAction) -> String {
        self.ext_chords
            .iter()
            .find(|(a, _, _)| *a == action)
            .map(|(_, l, _)| l.iter().map(Chord::display).collect::<Vec<_>>().join(", "))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(unbound)".into())
    }

    /// The first chord bound to `action` (None when unbound), for UI text
    /// that names one shortcut (tutorial captions).
    pub fn primary(&self, action: Action) -> Option<String> {
        self.chords.iter().find(|(a, _, _)| *a == action).and_then(|(_, l, _)| l.first()).map(Chord::display)
    }

    /// Table printed by `rift --list-keybindings`.
    pub fn table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("{:<22} {:<34} {}\n", "ACTION", "KEYS", "DESCRIPTION"));
        for def in ACTIONS {
            let user = self.chords.iter().any(|(a, _, u)| *a == def.action && *u);
            out.push_str(&format!(
                "{:<22} {:<34} {}{}\n",
                def.name,
                self.display(def.action),
                def.desc,
                if user { " [custom]" } else { "" }
            ));
        }
        for def in EXTENDED_ACTIONS {
            let user = self.ext_chords.iter().any(|(a, _, u)| *a == def.action && *u);
            out.push_str(&format!(
                "{:<22} {:<34} {}{}\n",
                def.name,
                self.display_extended(def.action),
                def.desc,
                if user { " [custom]" } else { "" }
            ));
        }
        out.push_str("\nFixed (not rebindable):\n");
        let mac = cfg!(target_os = "macos");
        for (what, m, o) in FIXED {
            out.push_str(&format!("  {:<30} {}\n", what, if mac { m } else { o }));
        }
        out.push_str(
            "\nChords with Ctrl or Alt pass through to the program while it uses the alternate\n\
             screen, the kitty keyboard protocol or mouse reporting (except copy/paste/tab actions).\n\
             Override in config.toml:\n  [keybindings]\n  history_search = \"cmd+shift+h\"\n  zoom_in = [\"cmd+=\", \"cmd+shift+=\"]\n  autocomplete = \"none\"\n",
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_chords() {
        let c = Chord::parse("Ctrl+Shift+C").unwrap();
        assert!(c.ctrl && c.shift && !c.alt && !c.sup);
        assert_eq!(c.key, KeyId::Char('c'));
        assert_eq!(Chord::parse("cmd++").unwrap().key, KeyId::Char('+'));
        assert_eq!(Chord::parse("ctrl+shift+tab").unwrap().key, KeyId::Named("tab"));
        assert_eq!(Chord::parse("alt+Return").unwrap().key, KeyId::Named("enter"));
        assert_eq!(Chord::parse("mod+shift+,").unwrap().key, KeyId::Char(','));
        assert!(Chord::parse("hyper+x").is_err());
        assert!(Chord::parse("ctrl+").is_err());
        assert!(Chord::parse("ctrl+notakey").is_err());
    }

    #[test]
    fn all_defaults_parse_on_every_platform() {
        for d in ACTIONS {
            for s in d.mac.iter().chain(d.other.iter()) {
                Chord::parse(s).unwrap_or_else(|e| panic!("{}: {s}: {e}", d.name));
            }
        }
    }

    #[test]
    fn no_duplicate_default_chords_per_platform() {
        for mac in [true, false] {
            let mut seen: HashMap<Chord, &str> = HashMap::new();
            for d in ACTIONS {
                for s in if mac { d.mac } else { d.other } {
                    // "mod" resolves per host platform, so compare textual chords instead.
                    let c = Chord::parse(&s.replace("mod", if mac { "cmd" } else { "ctrl" })).unwrap();
                    if let Some(prev) = seen.insert(c, d.name) {
                        panic!("chord {s} bound to both {prev} and {} (mac={mac})", d.name);
                    }
                }
            }
        }
    }

    #[test]
    fn linux_defaults_leave_readline_chords_alone() {
        for d in ACTIONS {
            for s in d.other {
                let c = Chord::parse(s).unwrap();
                if c.is_program_chord() && !c.sup {
                    // Bare Ctrl+<letter> / Alt+<letter> are the shell's.
                    let plain_ctrl_letter = c.ctrl && !c.shift && !c.alt && matches!(c.key, KeyId::Char(ch) if ch.is_ascii_alphabetic() || ch == '_');
                    let plain_alt_letter = c.alt && !c.ctrl && !c.shift && matches!(c.key, KeyId::Char(ch) if ch.is_ascii_alphabetic());
                    assert!(!plain_ctrl_letter && !plain_alt_letter, "{} steals {s}", d.name);
                }
                assert!(!(c.ctrl && !c.shift && !c.alt && c.key == KeyId::Named("space")), "{} steals Ctrl+Space", d.name);
            }
        }
    }

    #[test]
    fn user_override_replaces_and_unbinds() {
        let km = Keymap::build(&[
            ("history_search".into(), vec!["ctrl+shift+9".into()]),
            ("autocomplete".into(), vec!["none".into()]),
            ("bogus".into(), vec!["ctrl+x".into()]),
        ]);
        let hs = Chord::parse("ctrl+shift+9").unwrap();
        assert_eq!(km.lookup(&hs), Some(Action::HistorySearch));
        assert_eq!(km.display(Action::Autocomplete), "(unbound)");
        assert!(km.table().contains("[custom]"));
    }

    #[test]
    fn user_binding_wins_over_default_conflict() {
        let km = Keymap::build(&[("hud".into(), vec!["cmd+c".into()])]);
        assert_eq!(km.lookup(&Chord::parse("cmd+c").unwrap()), Some(Action::Hud));
    }

    #[test]
    fn default_table_prints() {
        let t = Keymap::default().table();
        assert!(t.contains("history_search"));
        assert!(t.contains("Fixed"));
    }

    #[test]
    fn window_actions_are_bound_and_do_not_shadow_tab_chords() {
        let km = Keymap::default();
        let (new_win, close_win, close_tab, new_tab) = if cfg!(target_os = "macos") {
            ("cmd+n", "cmd+alt+w", "cmd+shift+w", "cmd+shift+t")
        } else {
            ("super+n", "ctrl+alt+shift+w", "ctrl+shift+w", "ctrl+shift+t")
        };
        let at = |s: &str| km.lookup(&Chord::parse(s).unwrap());
        assert_eq!(at(new_win), Some(Action::NewWindow));
        assert_eq!(at(close_win), Some(Action::CloseWindow));
        // Closing the last tab closes the window, but the tab chords stay tab actions.
        assert_eq!(at(close_tab), Some(Action::CloseTab));
        assert_eq!(at(new_tab), Some(Action::NewTab));
        assert!(km.table().contains("new_window") && km.table().contains("close_window"));
    }

    #[test]
    fn window_actions_stay_available_while_a_program_owns_the_keyboard() {
        for name in ["new_window", "close_window"] {
            let def = ACTIONS.iter().find(|d| d.name == name).expect(name);
            assert_eq!(def.guard, Guard::Essential, "{name}");
        }
    }

    #[test]
    fn commercial_defaults_and_extended_actions_have_no_duplicates() {
        for mac in [true, false] {
            let mut seen: HashMap<Chord, &str> = HashMap::new();
            for d in ACTIONS {
                for s in if mac { d.mac } else { d.other } {
                    let c = Chord::parse(&s.replace("mod", if mac { "cmd" } else { "ctrl" })).unwrap();
                    if let Some(prev) = seen.insert(c, d.name) {
                        panic!("chord {s} bound to both {prev} and {} (mac={mac})", d.name);
                    }
                }
            }
            for d in EXTENDED_ACTIONS {
                for s in if mac { d.mac } else { d.other } {
                    let c = Chord::parse(&s.replace("mod", if mac { "cmd" } else { "ctrl" })).unwrap();
                    if let Some(prev) = seen.insert(c, d.name) {
                        panic!("extended chord {s} bound to both {prev} and {} (mac={mac})", d.name);
                    }
                }
            }
        }
        let km = Keymap::default();
        if cfg!(target_os = "macos") {
            assert_eq!(km.lookup(&Chord::parse("cmd+t").unwrap()), Some(Action::NewTab));
            assert_eq!(km.lookup(&Chord::parse("cmd+,").unwrap()), Some(Action::Preferences));
            assert_eq!(km.lookup(&Chord::parse("cmd+shift+p").unwrap()), Some(Action::CommandPalette));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("cmd+1").unwrap()), Some(ExtendedAction::Tab1));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("cmd+9").unwrap()), Some(ExtendedAction::Tab9));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("cmd+alt+k").unwrap()), Some(ExtendedAction::ClearBuffer));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("cmd+shift+up").unwrap()), Some(ExtendedAction::BlockJumpPrev));
            assert_eq!(km.label_for(Action::NewTab), "Cmd+T");
            assert_eq!(km.label_for_extended(ExtendedAction::Tab1), "Cmd+1");
        } else {
            assert_eq!(km.lookup(&Chord::parse("ctrl+shift+p").unwrap()), Some(Action::CommandPalette));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("alt+1").unwrap()), Some(ExtendedAction::Tab1));
            assert_eq!(km.lookup_extended_chord(&Chord::parse("ctrl+shift+up").unwrap()), Some(ExtendedAction::BlockJumpPrev));
        }
        assert!(km.table().contains("tab_1"));
        assert!(km.table().contains("clear_buffer"));
    }

    #[test]
    fn ctrl_shift_chords_are_not_program_chords_and_do_not_leak() {
        for spec in [
            "ctrl+shift+p",
            "ctrl+shift+f",
            "ctrl+shift+d",
            "ctrl+shift+z",
            "ctrl+shift+s",
            "ctrl+shift+a",
            "ctrl+shift+,",
            "ctrl+shift+enter",
        ] {
            let c = Chord::parse(spec).unwrap();
            assert!(!c.is_program_chord(), "{spec} must stay owned by Rift and not leak into legacy TUIs");
        }
        for spec in ["ctrl+d", "ctrl+z", "ctrl+s", "alt+f", "ctrl+alt+r", "ctrl+alt+i"] {
            let c = Chord::parse(spec).unwrap();
            assert!(c.is_program_chord(), "{spec} should still pass through when an app owns keys");
        }
        // Font zoom actions remain available inside alt-screen apps on all platforms.
        for name in ["zoom_in", "zoom_out", "zoom_reset"] {
            let def = ACTIONS.iter().find(|d| d.name == name).expect(name);
            assert_eq!(def.guard, Guard::Essential, "{name}");
        }
    }
}
