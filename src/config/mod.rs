pub mod toml;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[allow(dead_code)]
pub const APP_NAME: &str = "rift";
#[allow(dead_code)]
pub const AUTHOR: &str = "overkazaf";
#[allow(dead_code)]
pub const REPO_URL: &str = "https://github.com/overkazaf/rift";

/// Rift's configuration directory (`~/.config/rift`, or platform config dir fallback).
pub fn rift_dir() -> Option<PathBuf> {
    dirs::home_dir()
        .map(|h| h.join(".config").join("rift"))
        .or_else(|| dirs::config_dir().map(|d| d.join("rift")))
}

/// Atomically write `bytes` to `path` via a PID- and sequence-unique temporary
/// file in the same directory followed by `rename`, avoiding partial writes and
/// multi-instance `.tmp` filename races.
///
/// On Unix, preserves existing file permissions and always enforces `0600` on
/// `config.toml` so secrets such as `[llm] api_key` are never downgraded to
/// world-readable permissions.
#[allow(dead_code)] // public atomic writer preserved for config/tools callers
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        let is_cfg = path.file_name().and_then(|n| n.to_str()) == Some("config.toml")
            || resolve_write_target(path)
                .ok()
                .and_then(|t| t.file_name().and_then(|n| n.to_str()).map(|s| s == "config.toml"))
                .unwrap_or(false);
        if is_cfg {
            Some(0o600)
        } else {
            std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o777)
        }
    };
    #[cfg(not(unix))]
    let mode: Option<u32> = None;
    write_atomic_inner(path, bytes, mode)
}

/// Like [`write_atomic`], enforcing explicit Unix file permissions (`mode`,
/// e.g. `0o600`) on the created temp file before renaming it into place.
pub fn write_atomic_mode(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    write_atomic_inner(path, bytes, Some(mode))
}

/// Resolve `path` through symlinks so dotfile managers (GNU Stow, chezmoi,
/// Nix Home Manager) keep their symlink intact when Rift saves config/state.
fn resolve_write_target(path: &Path) -> std::io::Result<PathBuf> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(path.to_path_buf());
    };
    if !meta.file_type().is_symlink() {
        return Ok(path.to_path_buf());
    }
    if let Ok(real) = std::fs::canonicalize(path) {
        return Ok(real);
    }
    // Dangling symlink (target not yet created): follow up to 16 link hops.
    let mut cur = path.to_path_buf();
    for _ in 0..16 {
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                let link = std::fs::read_link(&cur)?;
                cur = if link.is_absolute() {
                    link
                } else {
                    cur.parent().unwrap_or_else(|| Path::new(".")).join(link)
                };
            }
            _ => return Ok(cur),
        }
    }
    std::fs::canonicalize(path)
}

fn write_atomic_inner(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let target = resolve_write_target(path)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = target.file_name().and_then(|n| n.to_str()).unwrap_or("rift");
    let tmp = target.with_file_name(format!(".{fname}.{pid}.{seq}.tmp"));

    let write_res: std::io::Result<()> = (|| {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(m);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(m))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &target)
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res
}

pub fn mod_key() -> &'static str {
    #[cfg(target_os = "macos")]
    { "Cmd" }
    #[cfg(not(target_os = "macos"))]
    { "Ctrl" }
}

/// Theme for brand-new configs. Existing config files without a `theme` key
/// keep [`LEGACY_THEME`] (see `toml::parse_toml_config`).
pub const DEFAULT_THEME: &str = "rift-neon";
pub const LEGACY_THEME: &str = "catppuccin-mocha";

pub type Rgb = (u8, u8, u8);

/// `[security] osc52`: what programs running in the terminal may do to the
/// system clipboard through OSC 52.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Osc52Policy {
    /// Reads and writes are both refused.
    Deny,
    /// Programs may set the clipboard (size-capped, with a toast); reads are refused.
    WriteOnly,
    /// Reads and writes are both honoured.
    Allow,
}

impl Osc52Policy {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "deny" | "off" | "none" => Some(Self::Deny),
            "write-only" | "write_only" | "writeonly" | "write" => Some(Self::WriteOnly),
            "allow" | "on" | "all" => Some(Self::Allow),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::WriteOnly => "write-only",
            Self::Allow => "allow",
        }
    }
    fn to_u8(self) -> u8 {
        match self { Self::Deny => 0, Self::WriteOnly => 1, Self::Allow => 2 }
    }
    fn from_u8(v: u8) -> Self {
        match v { 1 => Self::WriteOnly, 2 => Self::Allow, _ => Self::Deny }
    }
}

/// Process-wide OSC 52 policy consulted by the escape parser. It starts at
/// the most restrictive value so that nothing (tests, headless panes, code
/// that runs before the config is loaded) can touch the clipboard by
/// accident; `main` installs the configured policy at startup.
static OSC52_POLICY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn osc52_policy() -> Osc52Policy {
    Osc52Policy::from_u8(OSC52_POLICY.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_osc52_policy(p: Osc52Policy) {
    OSC52_POLICY.store(p.to_u8(), std::sync::atomic::Ordering::Relaxed);
}

/// Largest OSC 52 payload (base64 text, ~100 KB decoded) a program may put
/// on the clipboard.
pub const OSC52_MAX_B64: usize = 136_536;

/// Bounds applied to every value read from config.toml (and used when saving).
pub const FONT_SIZE_RANGE: (f32, f32) = (6.0, 72.0);
pub const OPACITY_RANGE: (f32, f32) = (0.2, 1.0);
pub const COLS_RANGE: (i64, i64) = (10, 1000);
pub const ROWS_RANGE: (i64, i64) = (10, 500);
/// Window content padding, logical pixels (each side).
pub const PADDING_RANGE: (f32, f32) = (0.0, 200.0);

pub struct Config {
    pub font_size: f32,
    pub font_family: Option<String>,
    pub font_path: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub opacity: f32,
    /// Space between the terminal text and the window edges / tab bar /
    /// docks, in logical pixels (`window_padding_x`, `window_padding_y`).
    /// Scaled by the display scale factor. Split panes also keep half of
    /// `window_padding_x` clear on each side of a divider.
    pub window_padding_x: f32,
    pub window_padding_y: f32,
    /// Centre the grid by spreading the leftover (< 1 cell) evenly on both
    /// sides (`window_padding_balance`).
    pub window_padding_balance: bool,
    pub theme: Theme,
    pub theme_name: String,
    pub llm: crate::ai::LlmConfig,
    /// AI → Auto Fix Suggestions: propose a fix when a command fails.
    pub ai_auto_fix: bool,
    /// AI → # Natural Language: `# request` + Enter at the prompt generates a command.
    pub ai_nl_hash: bool,
    /// Active visual effect (`effect = "crt"` in config.toml); `None` = off.
    pub effect: Option<crate::effects::EffectKind>,
    /// Effect strength 0.0..=1.0 (`effect_intensity`).
    pub effect_intensity: f32,
    /// Play the short RIFT logo reveal at startup (`startup_animation`).
    pub startup_animation: bool,
    /// Reopen the previous session's windows, tabs and splits at startup
    /// (`restore_session`, on by default). Off: every launch starts fresh.
    pub restore_session: bool,
    /// Quietly check GitHub for a newer release at startup, at most once a
    /// day (`check_updates`). Off by default: no network unless asked.
    pub check_updates: bool,
    /// Draw bold text with the bright palette variant (colors 0-7 -> 8-15).
    pub bold_is_bright: bool,
    /// Which renderer draws the terminal (`renderer = "auto" | "gpu" | "cpu"`).
    pub renderer: RendererMode,
    /// Programming ligatures (`font_ligatures`). `None` = default: on with
    /// the GPU text renderer, off with the CPU one.
    pub font_ligatures: Option<bool>,
    /// Scrollback history per pane in lines (`scrollback_lines`, default 10000).
    pub scrollback_lines: usize,
    /// Notify when a command (OSC 133 block) ran at least this many seconds and
    /// its pane is not in view (`notify_after_secs`, default 10; 0 disables).
    pub notify_after_secs: f64,
    /// Automatically copy mouse selection to the clipboard on release
    /// (`copy_on_select`, default `false` on macOS, `true` elsewhere).
    pub copy_on_select: bool,
    /// Snap scrollback viewport to the bottom when typing (`scroll_on_input`, default `true`).
    pub scroll_on_input: bool,
    /// Keyboard settings: `shift_enter`, `option_as_meta`, `[keybindings]` (read-only here).
    pub input: crate::input::InputConfig,
    /// `[ai] consent`: the user's answer to the one-time cloud-AI prompt.
    pub ai_consent: crate::ai::consent::Consent,
    /// `[llm]` was written in config.toml (an explicit opt-in to that endpoint).
    pub llm_explicit: bool,
    /// `[security] osc52`.
    pub osc52: Osc52Policy,
    /// `[mcp]`: built-in MCP server for coding agents.
    pub mcp: crate::mcp::McpConfig,
    /// `[agents]`: Agent Mission Control.
    pub agents: crate::agents::AgentsConfig,
    /// `[ai] fix_provider / nl_provider / chat_provider`.
    pub ai_routing: crate::ai::local::Routing,
    /// Write `[llm] provider/model/api_url` on save (set once the user picked a
    /// model; never includes `api_key`).
    pub llm_persist: bool,
    /// The user opted into sending data to a remote endpoint (cloud consent,
    /// or an explicit non-local `[llm]`). A local-only setup never has this,
    /// so a stray API key in the environment cannot be switched to.
    pub cloud_opt_in: bool,
}

/// `renderer` setting. Only has an effect in builds with `--features gpu`;
/// without it the CPU renderer is the only one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RendererMode {
    /// GPU when a usable adapter exists, otherwise CPU.
    #[default]
    Auto,
    /// Prefer the GPU (falls back to CPU, loudly, if it cannot start).
    Gpu,
    /// Never touch the GPU.
    Cpu,
}

impl RendererMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "gpu" => Some(Self::Gpu),
            "cpu" | "software" => Some(Self::Cpu),
            _ => None,
        }
    }

    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_size: 15.0,
            font_family: None,
            font_path: None,
            cols: 120,
            rows: 36,
            opacity: 0.92,
            window_padding_x: 10.0,
            window_padding_y: 6.0,
            window_padding_balance: false,
            theme: Theme::rift_neon(),
            theme_name: DEFAULT_THEME.to_string(),
            llm: crate::ai::LlmConfig::default(),
            // Off until the user has consented to AI (see `ai::consent`).
            ai_auto_fix: false,
            ai_nl_hash: true,
            effect: None,
            effect_intensity: crate::effects::DEFAULT_INTENSITY,
            startup_animation: true,
            restore_session: true,
            check_updates: false,
            bold_is_bright: false,
            renderer: RendererMode::Auto,
            font_ligatures: None,
            scrollback_lines: 10_000,
            notify_after_secs: 10.0,
            copy_on_select: !cfg!(target_os = "macos"),
            scroll_on_input: true,
            input: crate::input::InputConfig::default(),
            ai_consent: crate::ai::consent::Consent::Unset,
            llm_explicit: false,
            osc52: Osc52Policy::WriteOnly,
            mcp: crate::mcp::McpConfig::default(),
            agents: crate::agents::AgentsConfig::default(),
            ai_routing: crate::ai::local::Routing::default(),
            llm_persist: false,
            cloud_opt_in: false,
        }
    }
}

impl Config {
    pub fn available_themes() -> &'static [&'static str] {
        &[
            "rift-neon", "catppuccin-mocha", "hacker-green", "dracula", "nord",
            "solarized-dark", "tokyo-night", "cyberpunk", "gruvbox", "monokai",
        ]
    }

    pub fn theme_by_name(name: &str) -> Option<Theme> {
        match name {
            "rift-neon" => Some(Theme::rift_neon()),
            "catppuccin-mocha" => Some(Theme::catppuccin_mocha()),
            "hacker-green" => Some(Theme::hacker_green()),
            "dracula" => Some(Theme::dracula()),
            "nord" => Some(Theme::nord()),
            "solarized-dark" => Some(Theme::solarized_dark()),
            "tokyo-night" => Some(Theme::tokyo_night()),
            "cyberpunk" => Some(Theme::cyberpunk()),
            "gruvbox" => Some(Theme::gruvbox()),
            "monokai" => Some(Theme::monokai()),
            _ => None,
        }
    }
}

/// Minimum WCAG contrast ratio kept for selected text before it is swapped
/// for the theme fg / bg.
pub const MIN_SELECTION_CONTRAST: f32 = 2.5;

/// `a` moved toward `b` by `t` (0.0 = a, 1.0 = b).
pub fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// WCAG relative luminance (0.0 black .. 1.0 white).
pub fn relative_luminance(c: Rgb) -> f32 {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

/// WCAG contrast ratio between two colors (1.0 ..= 21.0).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct Theme {
    pub name: &'static str,
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub palette: [Rgb; 16],
    /// Background of selected cells (`None` = derived from accent and bg, see
    /// [`Theme::selection_colors`]).
    pub selection_bg: Option<Rgb>,
    /// Text color of selected cells (`None` = keep each cell's own color,
    /// swapped for a readable one when the contrast is too low).
    pub selection_fg: Option<Rgb>,
}

impl Theme {
    /// Flagship theme: deep blue-black, magenta accent, cyan secondary.
    pub fn rift_neon() -> Self {
        Self {
            name: "rift-neon",
            fg: (214, 224, 255), bg: (8, 10, 24), cursor: (255, 46, 190),
            palette: [
                (22, 26, 56), (255, 64, 112), (0, 240, 160), (255, 214, 64),
                (72, 120, 255), (255, 46, 190), (0, 229, 255), (190, 202, 238),
                (54, 62, 112), (255, 110, 150), (80, 255, 190), (255, 232, 120),
                (120, 160, 255), (255, 110, 220), (110, 242, 255), (236, 242, 255),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    /// The accent colour used for chrome, logo and effects. By convention it
    /// is the cursor colour; every built-in theme keeps it clearly chromatic.
    pub fn accent(&self) -> Rgb {
        self.cursor
    }

    /// Background of selected cells: the configured `selection_bg`, else the
    /// accent blended into the background. Tinted like the theme and clearly
    /// separated from the background on dark and light themes alike.
    pub fn selection_bg(&self) -> Rgb {
        if let Some(c) = self.selection_bg {
            return c;
        }
        let light = relative_luminance(self.bg) > 0.4;
        // Back off toward the bg until the theme's own text reads well on it
        // (low-contrast themes such as solarized), but stay visible.
        let mut t = if light { 0.28 } else { 0.32 };
        loop {
            let c = mix_rgb(self.bg, self.accent(), t);
            if t <= 0.2 || contrast_ratio(self.fg, c) >= 4.0 {
                return c;
            }
            t -= 0.02;
        }
    }

    /// Text color of a selected cell whose own color is `fg`, drawn on
    /// `sel_bg`: the configured `selection_fg`, else `fg` itself as long as
    /// it stays readable, else whichever of theme fg / bg contrasts more
    /// (white / black if neither is readable).
    pub fn selection_text(&self, fg: Rgb, sel_bg: Rgb) -> Rgb {
        if let Some(c) = self.selection_fg {
            return c;
        }
        if contrast_ratio(fg, sel_bg) >= MIN_SELECTION_CONTRAST {
            return fg;
        }
        let theme = if contrast_ratio(self.fg, sel_bg) >= contrast_ratio(self.bg, sel_bg) { self.fg } else { self.bg };
        if contrast_ratio(theme, sel_bg) >= MIN_SELECTION_CONTRAST {
            return theme;
        }
        let (white, black) = ((255, 255, 255), (0, 0, 0));
        if contrast_ratio(white, sel_bg) >= contrast_ratio(black, sel_bg) { white } else { black }
    }

    pub fn catppuccin_mocha() -> Self {
        Self {
            name: "catppuccin-mocha",
            fg: (205, 214, 244),
            bg: (30, 30, 46),
            cursor: (203, 166, 247),
            palette: [
                (69, 71, 90), (243, 139, 168), (166, 227, 161), (249, 226, 175),
                (137, 180, 250), (245, 194, 231), (148, 226, 213), (186, 194, 222),
                (88, 91, 112), (243, 139, 168), (166, 227, 161), (249, 226, 175),
                (137, 180, 250), (245, 194, 231), (148, 226, 213), (205, 214, 244),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn hacker_green() -> Self {
        Self {
            name: "hacker-green",
            fg: (0, 255, 65), bg: (0, 10, 2), cursor: (0, 255, 65),
            palette: [
                (0, 40, 10), (255, 0, 0), (0, 255, 65), (255, 255, 0),
                (0, 120, 255), (255, 0, 255), (0, 255, 255), (0, 200, 50),
                (0, 80, 20), (255, 80, 80), (80, 255, 120), (255, 255, 80),
                (80, 180, 255), (255, 80, 255), (80, 255, 255), (0, 255, 65),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn dracula() -> Self {
        Self {
            name: "dracula",
            fg: (248, 248, 242), bg: (40, 42, 54), cursor: (189, 147, 249),
            palette: [
                (68, 71, 90), (255, 85, 85), (80, 250, 123), (241, 250, 140),
                (98, 114, 164), (255, 121, 198), (139, 233, 253), (248, 248, 242),
                (98, 114, 164), (255, 110, 110), (105, 255, 148), (255, 255, 165),
                (125, 140, 190), (255, 146, 218), (164, 255, 255), (255, 255, 255),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn nord() -> Self {
        Self {
            name: "nord",
            fg: (216, 222, 233), bg: (46, 52, 64), cursor: (136, 192, 208),
            palette: [
                (59, 66, 82), (191, 97, 106), (163, 190, 140), (235, 203, 139),
                (129, 161, 193), (180, 142, 173), (136, 192, 208), (229, 233, 240),
                (76, 86, 106), (191, 97, 106), (163, 190, 140), (235, 203, 139),
                (129, 161, 193), (180, 142, 173), (143, 188, 187), (236, 239, 244),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn solarized_dark() -> Self {
        Self {
            name: "solarized-dark",
            fg: (131, 148, 150), bg: (0, 43, 54), cursor: (38, 139, 210),
            palette: [
                (7, 54, 66), (220, 50, 47), (133, 153, 0), (181, 137, 0),
                (38, 139, 210), (211, 54, 130), (42, 161, 152), (238, 232, 213),
                (0, 43, 54), (203, 75, 22), (88, 110, 117), (101, 123, 131),
                (131, 148, 150), (108, 113, 196), (147, 161, 161), (253, 246, 227),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn tokyo_night() -> Self {
        Self {
            name: "tokyo-night",
            fg: (169, 177, 214), bg: (26, 27, 38), cursor: (122, 162, 247),
            palette: [
                (65, 72, 104), (247, 118, 142), (158, 206, 106), (224, 175, 104),
                (122, 162, 247), (187, 154, 247), (125, 207, 255), (169, 177, 214),
                (65, 72, 104), (247, 118, 142), (158, 206, 106), (224, 175, 104),
                (122, 162, 247), (187, 154, 247), (125, 207, 255), (192, 202, 245),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn cyberpunk() -> Self {
        Self {
            name: "cyberpunk",
            fg: (240, 240, 255), bg: (10, 0, 20), cursor: (255, 0, 255),
            palette: [
                (20, 10, 40), (255, 0, 80), (0, 255, 136), (255, 230, 0),
                (0, 150, 255), (255, 0, 255), (0, 255, 255), (200, 200, 220),
                (40, 20, 80), (255, 50, 120), (50, 255, 170), (255, 255, 50),
                (50, 180, 255), (255, 50, 255), (50, 255, 255), (240, 240, 255),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn gruvbox() -> Self {
        Self {
            name: "gruvbox",
            fg: (235, 219, 178), bg: (40, 40, 40), cursor: (254, 128, 25),
            palette: [
                (60, 56, 54), (204, 36, 29), (152, 151, 26), (215, 153, 33),
                (69, 133, 136), (177, 98, 134), (104, 157, 106), (168, 153, 132),
                (146, 131, 116), (251, 73, 52), (184, 187, 38), (250, 189, 47),
                (131, 165, 152), (211, 134, 155), (142, 192, 124), (235, 219, 178),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn monokai() -> Self {
        Self {
            name: "monokai",
            fg: (252, 252, 250), bg: (45, 42, 46), cursor: (255, 216, 102),
            palette: [
                (65, 62, 66), (255, 97, 136), (169, 220, 118), (255, 216, 102),
                (120, 220, 232), (171, 157, 242), (120, 220, 232), (252, 252, 250),
                (114, 112, 114), (255, 97, 136), (169, 220, 118), (255, 216, 102),
                (120, 220, 232), (171, 157, 242), (120, 220, 232), (255, 255, 255),
            ],
            selection_bg: None,
            selection_fg: None,
        }
    }

    pub fn resolve_indexed(&self, idx: u8) -> Rgb {
        if (idx as usize) < 16 {
            self.palette[idx as usize]
        } else if idx < 232 {
            let i = idx - 16;
            ((i / 36) * 51, ((i / 6) % 6) * 51, (i % 6) * 51)
        } else {
            let v = (idx - 232) * 10 + 8;
            (v, v, v)
        }
    }
}

pub fn resolve_font_path(config: &Config) -> String {
    if let Some(ref path) = config.font_path {
        if font_file_ok(path) {
            log::info!("Using configured font path: {path}");
            return path.clone();
        }
        log::warn!("Font path is missing or not a usable font file: {path}, falling back");
    }

    if let Some(ref family) = config.font_family {
        if let Some(path) = find_font_by_name(family) {
            log::info!("Found font '{family}' at {path}");
            return path;
        }
        log::warn!("Font family not found: {family}, falling back to default");
    }

    find_font_path()
}

/// Is `path` a regular file with a valid TTF/OTF/TTC header?
/// Reads only the 12-byte header instead of slurping multi-megabyte `.ttc`
/// collections that `FontManager` is about to load right afterward.
fn font_file_ok(path: &str) -> bool {
    use std::io::Read;
    let p = std::path::Path::new(path);
    if !p.is_file() {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let Ok(meta) = f.metadata() else { return false };
    let file_len = meta.len();
    if file_len < 12 {
        return false;
    }
    let mut hdr = [0u8; 12];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    match &hdr[0..4] {
        // TrueType / OpenType single-face sfnt
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"typ1" => {
            let num_tables = u16::from_be_bytes([hdr[4], hdr[5]]) as u64;
            num_tables > 0 && file_len >= 12 + num_tables * 16
        }
        // TrueType Collection (.ttc)
        b"ttcf" => {
            let ver = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
            let num_fonts = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as u64;
            (ver == 0x0001_0000 || ver == 0x0002_0000)
                && num_fonts > 0
                && file_len >= 12 + num_fonts * 4
        }
        _ => false,
    }
}

fn find_font_by_name(name: &str) -> Option<String> {
    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        search_dirs.push(home.join("Library").join("Fonts"));
        search_dirs.push(home.join(".local").join("share").join("fonts"));
        search_dirs.push(home.join(".fonts"));
    }
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        search_dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
    }
    for dir in [
        "/Library/Fonts",
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        #[cfg(target_os = "windows")]
        r"C:\Windows\Fonts",
    ] {
        search_dirs.push(PathBuf::from(dir));
    }
    for dir in &search_dirs {
        if let Some(dir_str) = dir.to_str() {
            if let Some(found) = search_dir_for_font(dir_str, name) {
                return Some(found);
            }
        }
    }
    None
}

/// Rank how well a font filename matches `name_lower` (stripped of spaces/hyphens/underscores).
/// Lower score is better; Regular/plain styles strongly beat Bold/Italic/BoldItalic.
fn rank_font_candidate(file_name_lower: &str, name_lower: &str) -> Option<u32> {
    let stem = file_name_lower
        .strip_suffix(".ttf")
        .or_else(|| file_name_lower.strip_suffix(".otf"))
        .or_else(|| file_name_lower.strip_suffix(".ttc"))?;
    let stem_compact: String = stem.chars().filter(|c| !matches!(c, ' ' | '-' | '_')).collect();
    if !stem_compact.contains(name_lower) {
        return None;
    }

    let base_tier: u32 = if stem_compact == name_lower || stem_compact == format!("{name_lower}regular") {
        0
    } else if stem_compact == format!("{name_lower}nfregular")
        || stem_compact == format!("{name_lower}nerdfontregular")
        || stem_compact == format!("{name_lower}nerdfontmonoregular")
    {
        10
    } else if stem_compact == format!("{name_lower}nf")
        || stem_compact == format!("{name_lower}nerdfont")
        || stem_compact == format!("{name_lower}nerdfontmono")
    {
        15
    } else if stem_compact.starts_with(name_lower) {
        20
    } else {
        40
    };

    // Inspect the remainder after `name_lower` (or full stem) for style modifiers
    // so e.g. `Regular` always ranks ahead of `Medium`, `Bold`, `Italic`, `BoldItalic`.
    let rest = stem_compact.split_once(name_lower).map_or(stem_compact.as_str(), |(_, r)| r);
    let has_italic = rest.contains("italic") || rest.contains("oblique") || rest.contains("slanted");
    let has_bold = rest.contains("bold") || rest.contains("heavy") || rest.contains("black") || rest.contains("extrabold") || rest.contains("semibold") || rest.contains("demibold");
    let has_light = rest.contains("light") || rest.contains("thin");
    let has_medium = rest.contains("medium");
    let has_regular = rest.contains("regular") || rest.contains("book") || rest.contains("normal") || rest.contains("roman");

    let mut style_penalty: u32 = 0;
    if has_italic {
        style_penalty += 200;
    }
    if has_bold {
        style_penalty += 100;
    }
    if has_light {
        style_penalty += 40;
    }
    if has_medium {
        style_penalty += 20;
    }
    if !has_regular && style_penalty == 0 && !rest.is_empty() && rest != "nf" && rest != "nerdfont" && rest != "nerdfontmono" {
        style_penalty += 5;
    }

    Some(base_tier + style_penalty)
}

fn search_dir_for_font(dir: &str, name: &str) -> Option<String> {
    const MAX_DEPTH: usize = 4;
    let dir_path = std::path::Path::new(dir);
    if !dir_path.is_dir() {
        return None;
    }
    let name_lower: String = name.to_lowercase().chars().filter(|c| !matches!(c, ' ' | '-' | '_')).collect();
    if name_lower.is_empty() {
        return None;
    }

    let mut best: Option<(u32, usize, String)> = None;
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir_path.to_path_buf(), 0)];
    while let Some((cur, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !ft.is_file() && !ft.is_symlink() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_lowercase();
            let Some(score) = rank_font_candidate(&file_name, &name_lower) else {
                continue;
            };
            let path_str = path.display().to_string();
            let key = (score, file_name.len(), path_str);
            let better = match &best {
                None => true,
                Some(prev) => key < *prev,
            };
            if better {
                best = Some(key);
            }
        }
    }
    best.map(|(_, _, p)| p)
}

pub fn find_font_path() -> String {
    let candidates = [
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/SFMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/liberation-mono/LiberationMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ];
    for path in &candidates {
        if std::path::Path::new(path).exists() {
            return path.to_string();
        }
    }
    log::error!("No monospace font found!");
    candidates[0].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_resolves_and_has_a_chromatic_accent() {
        for name in Config::available_themes() {
            let t = Config::theme_by_name(name).unwrap_or_else(|| panic!("{name} unresolved"));
            assert_eq!(t.name, *name);
            let a = t.accent();
            let chroma = a.0.max(a.1).max(a.2) - a.0.min(a.1).min(a.2);
            assert!(chroma >= 60, "{name}: accent {a:?} too grey");
            assert_ne!(a, t.bg, "{name}");
        }
        assert_eq!(Config::available_themes().len(), 10);
    }

    #[test]
    fn selection_colors_are_visible_and_text_stays_readable() {
        let light = Theme { name: "light", fg: (40, 40, 40), bg: (250, 250, 248), cursor: (38, 110, 220), ..Theme::nord() };
        let themes = Config::available_themes().iter().map(|n| Config::theme_by_name(n).unwrap()).chain([light]);
        for t in themes {
            let sel = t.selection_bg();
            // Clearly separated from the background, text readable on it.
            assert!(contrast_ratio(sel, t.bg) >= 1.3, "{}: selection {sel:?} too close to bg", t.name);
            assert!(contrast_ratio(t.selection_text(t.fg, sel), sel) >= MIN_SELECTION_CONTRAST, "{}", t.name);
            for c in t.palette {
                let txt = t.selection_text(c, sel);
                assert!(txt == c || contrast_ratio(txt, sel) >= contrast_ratio(c, sel), "{}", t.name);
            }
            // Low-contrast text is swapped for the theme fg / bg.
            assert_ne!(t.selection_text(sel, sel), sel, "{}", t.name);
        }
        // Explicit colors win.
        let t = Theme { selection_bg: Some((1, 2, 3)), selection_fg: Some((4, 5, 6)), ..Theme::nord() };
        assert_eq!(t.selection_bg(), (1, 2, 3));
        assert_eq!(t.selection_text((200, 200, 200), (1, 2, 3)), (4, 5, 6));
    }

    #[test]
    fn new_configs_default_to_rift_neon() {
        let c = Config::default();
        assert_eq!(c.theme_name, "rift-neon");
        assert_eq!(c.theme.name, "rift-neon");
        assert_eq!(c.effect, None);
        assert!(c.startup_animation);
        assert_eq!(c.copy_on_select, !cfg!(target_os = "macos"));
        assert!(c.scroll_on_input);
    }

    #[test]
    fn write_atomic_creates_and_replaces_without_leaving_temp_files() {
        let dir = std::env::temp_dir().join(format!("rift-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nested").join("config.toml");
        write_atomic(&file, b"v1").expect("first write");
        assert_eq!(std::fs::read(&file).unwrap(), b"v1");
        write_atomic(&file, b"v2").expect("second write");
        assert_eq!(std::fs::read(&file).unwrap(), b"v2");
        let leftovers: Vec<_> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
        assert!(rift_dir().is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "config.toml must always be 0600, got {mode:o}");

            // Non-config file preserves existing restrictive permissions.
            let other = dir.join("nested").join("notes.txt");
            std::fs::write(&other, b"old").unwrap();
            std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o640)).unwrap();
            write_atomic(&other, b"new").unwrap();
            let other_mode = std::fs::metadata(&other).unwrap().permissions().mode() & 0o777;
            assert_eq!(other_mode, 0o640, "existing permissions must be preserved");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_preserves_symlinks_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("rift-atomic-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dotfiles = dir.join("dotfiles");
        let cfg_dir = dir.join("cfg");
        std::fs::create_dir_all(&dotfiles).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();

        // 1. Existing symlinked config.toml stays a symlink and target enforces 0600.
        let real_cfg = dotfiles.join("rift-config.toml");
        std::fs::write(&real_cfg, b"font_size = 14\n").unwrap();
        std::fs::set_permissions(&real_cfg, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link_cfg = cfg_dir.join("config.toml");
        symlink(&real_cfg, &link_cfg).unwrap();

        write_atomic(&link_cfg, b"font_size = 16\n").unwrap();
        assert!(
            std::fs::symlink_metadata(&link_cfg).unwrap().file_type().is_symlink(),
            "config.toml symlink must not be clobbered"
        );
        assert_eq!(std::fs::read(&real_cfg).unwrap(), b"font_size = 16\n");
        let cfg_mode = std::fs::metadata(&real_cfg).unwrap().permissions().mode() & 0o777;
        assert_eq!(cfg_mode, 0o600, "symlinked config.toml target must enforce 0600");

        // 2. Non-config symlink preserves target's 0640 permissions.
        let real_state = dotfiles.join("bookmarks.json");
        std::fs::write(&real_state, b"[]").unwrap();
        std::fs::set_permissions(&real_state, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link_state = cfg_dir.join("bookmarks.json");
        symlink(&real_state, &link_state).unwrap();

        write_atomic(&link_state, b"[1]").unwrap();
        assert!(std::fs::symlink_metadata(&link_state).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&real_state).unwrap(), b"[1]");
        let state_mode = std::fs::metadata(&real_state).unwrap().permissions().mode() & 0o777;
        assert_eq!(state_mode, 0o640);

        // 3. Dangling symlink creates target file without breaking the symlink.
        let dangling_target = dotfiles.join("sub").join("session.json");
        let dangling_link = cfg_dir.join("session.json");
        symlink(&dangling_target, &dangling_link).unwrap();
        write_atomic_mode(&dangling_link, b"{}", 0o600).unwrap();
        assert!(std::fs::symlink_metadata(&dangling_link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&dangling_target).unwrap(), b"{}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_dir_for_font_scans_recursively_and_prefers_regular_over_bold_italic() {
        let dir = std::env::temp_dir().join(format!("rift-font-rank-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("truetype").join("foomono");
        std::fs::create_dir_all(&sub).unwrap();
        for name in [
            "FooMono-BoldItalic.ttf",
            "FooMono-Bold.ttf",
            "FooMono-Italic.ttf",
            "FooMono-Light.ttf",
            "FooMono-Medium.ttf",
            "FooMono-Regular.ttf",
        ] {
            std::fs::write(sub.join(name), b"stub").unwrap();
        }
        let found = search_dir_for_font(dir.to_str().unwrap(), "Foo Mono").expect("font found");
        assert!(found.ends_with("FooMono-Regular.ttf"), "expected Regular, got {found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_file_ok_checks_header_without_full_parse() {
        let dir = std::env::temp_dir().join(format!("rift-font-hdr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("not_a_font.ttf");
        std::fs::write(&bad, b"hello plain text not a font").unwrap();
        assert!(!font_file_ok(bad.to_str().unwrap()));

        // Minimal valid TrueType sfnt header (1 table = 12 + 16 = 28 bytes).
        let ttf = dir.join("ok.ttf");
        let mut ttf_bytes = vec![0u8; 28];
        ttf_bytes[0..4].copy_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        ttf_bytes[4..6].copy_from_slice(&1u16.to_be_bytes());
        std::fs::write(&ttf, &ttf_bytes).unwrap();
        assert!(font_file_ok(ttf.to_str().unwrap()));

        // Minimal valid TTC header (version 1.0, 2 fonts = 12 + 8 = 20 bytes).
        let ttc = dir.join("ok.ttc");
        let mut ttc_bytes = vec![0u8; 20];
        ttc_bytes[0..4].copy_from_slice(b"ttcf");
        ttc_bytes[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc_bytes[8..12].copy_from_slice(&2u32.to_be_bytes());
        std::fs::write(&ttc, &ttc_bytes).unwrap();
        assert!(font_file_ok(ttc.to_str().unwrap()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
