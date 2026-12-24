//! Font management: primary monospace font plus a lazily-loaded fallback chain.
//!
//! Glyph lookup order: primary font, then system fallbacks in priority order
//! (Nerd Font symbols, CJK, mono emoji/symbol fonts, ...). Fallback fonts are
//! only discovered (directory scan, no parsing) at startup and only opened and
//! parsed the first time a glyph misses in everything loaded before them.
//!
//! Limitations (documented, by design):
//! * Color emoji: macOS "Apple Color Emoji" is an sbix bitmap font and
//!   fontdue cannot rasterize it. Such fonts are skipped; emoji fall back to a
//!   monochrome font if one is installed (Noto Emoji, Symbola, Apple Symbols),
//!   otherwise a placeholder box outline is drawn so the cell is not blank.
//! * Ligatures: fontdue does no shaping. Runs of same-style primary-font cells
//!   are shaped with rustybuzz in `renderer::shape`; glyphs that differ from
//!   the plain cmap mapping (contextual alternates, ligatures) are rasterized
//!   by glyph id through [`FontManager::rasterize_gid`].

use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use unicode_width::UnicodeWidthChar;

use super::FxBuild;
use crate::terminal::grid::UnderlineStyle;

/// Bounded two-generation (approximate LRU) cache keyed with FxHash.
///
/// Lookups promote hits from `old` into `cur`. When `cur` reaches `half_cap`,
/// `old` is dropped and `cur` rotates into `old`, keeping total entries
/// bounded to at most `2 * half_cap`.
pub(super) struct TwoGenCache<K, V> {
    cur: HashMap<K, V, FxBuild>,
    old: HashMap<K, V, FxBuild>,
    half_cap: usize,
}

impl<K: Eq + Hash, V> TwoGenCache<K, V> {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            cur: HashMap::default(),
            old: HashMap::default(),
            half_cap: (cap / 2).max(1),
        }
    }

    pub(super) fn clear(&mut self) {
        self.cur.clear();
        self.old.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.cur.len() + self.old.len()
    }

    /// Ensure `key` lives in `cur`; returns `false` when it must be built.
    #[inline]
    pub(super) fn promote(&mut self, key: &K) -> bool
    where
        K: Copy,
    {
        if self.cur.contains_key(key) {
            return true;
        }
        if let Some(v) = self.old.remove(key) {
            self.insert(*key, v);
            return true;
        }
        false
    }

    #[inline]
    pub(super) fn insert(&mut self, key: K, val: V) {
        if self.cur.len() >= self.half_cap {
            self.old = std::mem::take(&mut self.cur);
        }
        self.cur.insert(key, val);
    }

    /// Fetch an entry already promoted into `cur`.
    #[inline]
    pub(super) fn get_cur(&self, key: &K) -> &V {
        &self.cur[key]
    }
}

const NARROW_CACHE_CAP: usize = 4096;
const WIDE_CACHE_CAP: usize = 2048;
const MARK_CACHE_CAP: usize = 1024;

/// Whether `c` occupies two terminal cells.
pub fn is_wide(c: char) -> bool {
    c.width().unwrap_or(1) == 2
}

/// Priority of a fallback font file: lower sorts first. `(tier, sub)`.
type Rank = (u8, u8);

const TIER_SYMBOLS_NERD: u8 = 0;
const TIER_NERD: u8 = 1;
const TIER_CJK_MAC: u8 = 2;
const TIER_CJK_LINUX: u8 = 3;
const TIER_EMOJI_MONO: u8 = 4;
const TIER_APPLE_SYMBOLS: u8 = 5;
const TIER_MENLO: u8 = 6;
const TIER_DEJAVU: u8 = 7;

/// Rank a font file name as a fallback candidate, or `None` if it should not
/// be used. Pure function of the file name (testable without any fonts).
pub fn fallback_rank(file_name: &str) -> Option<Rank> {
    let ext_ok = ["ttf", "otf", "ttc"]
        .iter()
        .any(|e| file_name.to_ascii_lowercase().ends_with(&format!(".{e}")));
    if !ext_ok {
        return None;
    }
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    let squashed: String = stem.chars().filter(|c| !matches!(c, ' ' | '-' | '_')).collect();

    // Color bitmap emoji cannot be rasterized by fontdue.
    if squashed.contains("coloremoji") || squashed.contains("emojicolor") {
        return None;
    }

    const STYLE_WORDS: [&str; 12] = [
        "bold", "italic", "oblique", "light", "thin", "medium", "black", "heavy", "extra",
        "semi", "condensed", "retina",
    ];
    let plain_style = !STYLE_WORDS.iter().any(|w| squashed.contains(w));

    if squashed.contains("symbolsnerdfont") {
        // Prefer the "Mono" variant (single-cell glyphs).
        let sub = if squashed.contains("mono") { 0 } else { 1 };
        return Some((TIER_SYMBOLS_NERD, sub));
    }
    if squashed.contains("nerd") || file_name.contains("NF") {
        if !plain_style || squashed.contains("propo") {
            return None;
        }
        // "Mono" variants have glyphs sized for one cell; "NL" = no ligatures.
        let sub = if squashed.contains("nerdfontmono") || squashed.contains("nfm") {
            0
        } else {
            1
        };
        return Some((TIER_NERD, sub));
    }

    match lower.as_str() {
        "pingfang.ttc" => return Some((TIER_CJK_MAC, 0)),
        "hiragino sans gb.ttc" => return Some((TIER_CJK_MAC, 1)),
        "applesdgothicneo.ttc"
        | "hiragino sans w3.ttc"
        | "hiragino kaku gothic pron.ttc"
        | "hiragino sans.ttc" => return Some((TIER_CJK_MAC, 2)),
        "stheiti medium.ttc" => return Some((TIER_CJK_MAC, 3)),
        "apple symbols.ttf" => return Some((TIER_APPLE_SYMBOLS, 0)),
        "seguisym.ttf" => return Some((TIER_APPLE_SYMBOLS, 1)),
        "menlo.ttc" => return Some((TIER_MENLO, 0)),
        "dejavusans.ttf" => return Some((TIER_DEJAVU, 0)),
        "consola.ttf" | "cascadiamono.ttf" => return Some((TIER_DEJAVU, 1)),
        "msyh.ttc" | "meiryo.ttc" | "yugothr.ttc" | "malgun.ttf" | "simsun.ttc" => {
            return Some((TIER_CJK_LINUX, 1))
        }
        "droidsansfallback.ttf" | "droidsansfallbackfull.ttf" => {
            return Some((TIER_CJK_LINUX, 2))
        }
        _ => {}
    }
    if lower.starts_with("notosanscjk") {
        // Prefer the Regular weight.
        let sub = if squashed.contains("regular") || lower.ends_with(".ttc") { 0 } else { 1 };
        return Some((TIER_CJK_LINUX, sub));
    }
    if lower.starts_with("wqy") {
        return Some((TIER_CJK_LINUX, 1));
    }
    if (squashed.starts_with("notoemoji") || squashed.starts_with("symbola")) && plain_style {
        return Some((TIER_EMOJI_MONO, 0));
    }
    None
}

/// System font directories searched for fallbacks.
fn system_font_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.push("/System/Library/Fonts".into());
        dirs.push("/Library/Fonts".into());
        if let Some(h) = &home {
            dirs.push(h.join("Library/Fonts"));
        }
    } else if cfg!(target_os = "windows") {
        if let Some(windir) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        } else {
            dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
        }
    } else {
        dirs.push("/usr/share/fonts".into());
        if let Some(h) = &home {
            dirs.push(h.join(".local/share/fonts"));
            dirs.push(h.join(".fonts"));
        }
    }
    dirs
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth > 0 {
                walk(&p, depth - 1, out);
            }
        } else {
            out.push(p);
        }
    }
}

/// Scan `dirs` and return fallback candidates in priority order. Only file
/// names are inspected; nothing is opened or parsed. `exclude` (normally the
/// primary font) is skipped.
pub fn discover_fallbacks(dirs: &[PathBuf], exclude: Option<&Path>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for d in dirs {
        walk(d, 4, &mut files);
    }
    let mut ranked: Vec<(Rank, PathBuf)> = files
        .into_iter()
        .filter(|p| exclude.is_none_or(|x| p != x))
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_string();
            fallback_rank(&name).map(|r| (r, p))
        })
        .collect();
    ranked.sort();

    // Bound the chain: Nerd tiers keep only the best two files each.
    let mut per_tier: HashMap<u8, usize> = HashMap::new();
    ranked
        .into_iter()
        .filter(|((tier, _), _)| {
            let n = per_tier.entry(*tier).or_insert(0);
            *n += 1;
            !(matches!(*tier, TIER_SYMBOLS_NERD | TIER_NERD) && *n > 2)
        })
        .map(|(_, p)| p)
        .collect()
}

/// Process-wide cached system fallback font scan (avoids walking `/System/Library/Fonts`
/// on every window / DPI change / font re-init).
fn cached_system_fallbacks() -> &'static [PathBuf] {
    static FALLBACKS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    FALLBACKS.get_or_init(|| discover_fallbacks(&system_font_dirs(), None))
}

/// Kick off system fallback font discovery on a background thread at startup so
/// the first `FontManager::new` never blocks on recursive directory walks.
/// Safe to call multiple times (only spawns once).
pub fn prewarm_fallbacks() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new()
            .name("font-fallback-scan".into())
            .spawn(|| {
                let _ = cached_system_fallbacks();
            });
    }
}

/// A fontdue font plus a corrected glyph map for U+0080..=U+00FF.
///
/// fontdue 0.9 merges every cmap subtable, so fonts that also ship a Mac
/// Roman subtable (e.g. Menlo) map Latin-1 code points to the wrong glyphs
/// (`·` renders as `∑`, `×` as `◊`, `é` as something else). We resolve that
/// range with ttf-parser, which honours the Unicode subtable, and rasterize
/// by glyph index.
struct GFont {
    font: fontdue::Font,
    latin1: [u16; 128],
    /// Raw font bytes (primary / styled faces only) for the shaper.
    data: Option<&'static [u8]>,
    index: u32,
}

/// Read a font file once and keep it for the lifetime of the process, so
/// parsed faces (rustybuzz) can borrow it. Cached per path: re-initialising
/// the font (zoom, display scale change) does not leak another copy.
fn static_font_data(path: &Path) -> Option<&'static [u8]> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static [u8]>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().ok()?;
    if let Some(d) = map.get(path) {
        return Some(d);
    }
    let bytes = std::fs::read(path).ok()?;
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    map.insert(path.to_path_buf(), leaked);
    Some(leaked)
}

impl GFont {
    fn from_static(data: &'static [u8], size: f32, index: u32) -> Option<Self> {
        let mut f = Self::from_bytes(data, size, index)?;
        f.data = Some(data);
        Some(f)
    }

    fn from_bytes(data: &[u8], size: f32, index: u32) -> Option<Self> {
        let settings = fontdue::FontSettings {
            collection_index: index,
            scale: size,
            ..Default::default()
        };
        let font = fontdue::Font::from_bytes(data, settings).ok()?;
        let mut latin1 = [0u16; 128];
        match ttf_parser::Face::parse(data, index) {
            Ok(face) => {
                for (i, slot) in latin1.iter_mut().enumerate() {
                    if let Some(c) = char::from_u32(0x80 + i as u32) {
                        *slot = face.glyph_index(c).map_or(0, |g| g.0);
                    }
                }
            }
            Err(_) => {
                for (i, slot) in latin1.iter_mut().enumerate() {
                    if let Some(c) = char::from_u32(0x80 + i as u32) {
                        *slot = font.lookup_glyph_index(c);
                    }
                }
            }
        }
        Some(Self { font, latin1, data: None, index })
    }

    fn glyph(&self, c: char) -> u16 {
        match c as u32 {
            cp @ 0x80..=0xFF => self.latin1[(cp - 0x80) as usize],
            _ => self.font.lookup_glyph_index(c),
        }
    }

    fn rasterize(&self, c: char, size: f32) -> (fontdue::Metrics, Vec<u8>) {
        self.font.rasterize_indexed(self.glyph(c), size)
    }
}

enum Slot {
    Unloaded,
    Failed,
    /// Parsed font (boxed to keep `Slot` small) and the pixel size that makes
    /// its line height match the primary's.
    Loaded(Box<GFont>, f32),
}

struct Fallback {
    path: PathBuf,
    slot: Slot,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Source {
    Primary,
    Fallback(usize),
    None,
}

pub struct FontManager {
    primary: GFont,
    fallbacks: Vec<Fallback>,
    font_size: f32,
    primary_line_height: f32,
    pub cell_width: usize,
    pub cell_height: usize,
    pub baseline: usize,
    cache: TwoGenCache<(char, u8), Vec<u8>>,
    wide_cache: TwoGenCache<(char, u8), Vec<u8>>,
    mark_cache: TwoGenCache<(char, bool), Vec<u8>>,
    primary_path: PathBuf,
    /// Lazily loaded bold / italic / bold-italic faces (index = style bits;
    /// slot 0 unused). Outer `None` = not tried yet, inner `None` = no such
    /// face (synthesized instead).
    styled: [Option<Option<GFont>>; 4],
    /// Underline / strikethrough / overline geometry in cell pixels.
    pub deco: DecoMetrics,
    /// Which ASCII code points each face (slot) has a glyph for, built on
    /// first use by [`shaping_face`](Self::shaping_face).
    ascii_has: [Option<u128>; 4],
}

/// Pick the Regular face index inside a `.ttc`/`.otc` collection (avoiding
/// UltraLight/Thin/Bold faces that often sit at index 0 in system CJK collections).
fn regular_collection_index(data: &[u8]) -> u32 {
    let Some(n) = ttf_parser::fonts_in_collection(data) else {
        return 0;
    };
    let mut best: Option<(u8, u32)> = None;
    for i in 0..n {
        let Ok(face) = ttf_parser::Face::parse(data, i) else {
            continue;
        };
        let is_it = face.is_italic() || face.is_oblique();
        let is_bold = face.is_bold();
        let weight = face.weight().to_number();
        let score = if !is_bold && !is_it && weight == 400 {
            0
        } else if !is_bold && !is_it && (350..=500).contains(&weight) {
            1
        } else if !is_bold && !is_it {
            2
        } else {
            3
        };
        if best.is_none_or(|(bs, _)| score < bs) {
            best = Some((score, i));
            if score == 0 {
                break;
            }
        }
    }
    best.map_or(0, |(_, i)| i)
}

fn load_font(path: &Path, size: f32) -> Option<GFont> {
    let data = static_font_data(path)?;
    let idx = regular_collection_index(data);
    GFont::from_static(data, size, idx)
}

fn try_load_primary(path: &Path, font_size: f32) -> Option<(&'static [u8], GFont, fontdue::LineMetrics)> {
    let data = static_font_data(path)?;
    let idx = regular_collection_index(data);
    let font = GFont::from_static(data, font_size, idx)?;
    let metrics = font.font.horizontal_line_metrics(font_size)?;
    Some((data, font, metrics))
}

impl FontManager {
    pub fn new(font_path: &str, font_size: f32) -> Self {
        let font_size = if font_size.is_finite() {
            font_size.clamp(4.0, 256.0)
        } else {
            14.0
        };
        let requested = Path::new(font_path);
        let (resolved_path, font_data, font, metrics) = if let Some((data, f, m)) = try_load_primary(requested, font_size) {
            (requested.to_path_buf(), data, f, m)
        } else {
            log::warn!("Font '{font_path}' could not be loaded or parsed; falling back to system monospace font");
            let sys_path = PathBuf::from(crate::config::find_font_path());
            if let Some((data, f, m)) = try_load_primary(&sys_path, font_size) {
                (sys_path, data, f, m)
            } else {
                cached_system_fallbacks()
                    .iter()
                    .find_map(|p| try_load_primary(p, font_size).map(|(data, f, m)| (p.clone(), data, f, m)))
                    .unwrap_or_else(|| panic!("Failed to load requested font '{font_path}' or any system fallback font"))
            }
        };
        log::info!("Loaded font: {}", resolved_path.display());

        let line_gap = metrics.line_gap.max(0.0);
        let cell_height = (metrics.ascent - metrics.descent + line_gap).ceil().max(1.0) as usize;
        // Split `line_gap` evenly above and below the glyph box so text sits vertically centered.
        let baseline = ((metrics.ascent + line_gap * 0.5).ceil().max(1.0) as usize).min(cell_height);

        let (m_metrics, _) = font.font.rasterize('M', font_size);
        let cell_width = m_metrics.advance_width.ceil().max(1.0) as usize;
        let deco = deco_metrics(font_data, font.index, font_size, baseline, cell_height, cell_width);

        let fallbacks = cached_system_fallbacks()
            .iter()
            .filter(|p| p.as_path() != resolved_path.as_path())
            .cloned()
            .map(|path| Fallback { path, slot: Slot::Unloaded })
            .collect::<Vec<_>>();
        log::debug!("Font fallback candidates: {}", fallbacks.len());

        Self {
            primary: font,
            fallbacks,
            font_size,
            primary_line_height: metrics.ascent - metrics.descent,
            cell_width,
            cell_height,
            baseline,
            cache: TwoGenCache::new(NARROW_CACHE_CAP),
            wide_cache: TwoGenCache::new(WIDE_CACHE_CAP),
            mark_cache: TwoGenCache::new(MARK_CACHE_CAP),
            primary_path: resolved_path,
            styled: [None, None, None, None],
            deco,
            ascii_has: [None; 4],
        }
    }

    pub fn primary_path(&self) -> &Path {
        &self.primary_path
    }

    /// Load (once) the real bold / italic / bold-italic face for `slot`.
    /// Returns whether one exists.
    fn ensure_styled(&mut self, slot: usize) -> bool {
        if slot == 0 {
            return true;
        }
        if self.styled[slot].is_none() {
            let (b, i) = (slot & BOLD as usize != 0, slot & ITALIC as usize != 0);
            let face = find_face(&self.primary_path, b, i).and_then(|(path, idx)| {
                let data = static_font_data(&path)?;
                let f = GFont::from_static(data, self.font_size, idx)?;
                log::info!("Loaded styled face (bold={b}, italic={i}): {} #{idx}", path.display());
                Some(f)
            });
            self.styled[slot] = Some(face);
        }
        matches!(self.styled[slot], Some(Some(_)))
    }

    /// Choose the face for `style`: `(slot, synth_bold, synth_italic)`.
    fn face_for(&mut self, style: u8) -> (usize, bool, bool) {
        let (wb, wi) = (style & BOLD != 0, style & ITALIC != 0);
        let exact = style as usize;
        if self.ensure_styled(exact) {
            return (exact, false, false);
        }
        if wb && wi {
            if self.ensure_styled(BOLD as usize) {
                return (BOLD as usize, false, true);
            }
            if self.ensure_styled(ITALIC as usize) {
                return (ITALIC as usize, true, false);
            }
        }
        (0, wb, wi)
    }

    /// Whether the primary font ships a real face for these style bits.
    #[allow(dead_code)]
    pub fn has_real_face(&mut self, style: u8) -> bool {
        self.ensure_styled(style as usize)
    }

    /// Open fallback `i` if not yet loaded. Returns whether it is usable.
    fn ensure_loaded(&mut self, i: usize) -> bool {
        if matches!(self.fallbacks[i].slot, Slot::Unloaded) {
            let path = self.fallbacks[i].path.clone();
            self.fallbacks[i].slot = match load_font(&path, self.font_size) {
                Some(f) => {
                    // Scale so the fallback's ascent+descent fits the primary's line height.
                    let size = match f.font.horizontal_line_metrics(self.font_size) {
                        Some(m) if m.ascent - m.descent > 0.0 => {
                            let lh = m.ascent - m.descent;
                            (self.font_size * self.primary_line_height / lh)
                                .clamp(self.font_size * 0.25, self.font_size * 1.5)
                        }
                        _ => self.font_size,
                    };
                    log::info!("Loaded fallback font: {} (size {size:.1})", path.display());
                    Slot::Loaded(Box::new(f), size)
                }
                None => {
                    log::warn!("Failed to load fallback font: {}", path.display());
                    Slot::Failed
                }
            };
        }
        matches!(self.fallbacks[i].slot, Slot::Loaded(..))
    }

    fn pick(&mut self, c: char) -> Source {
        if self.primary.glyph(c) != 0 {
            return Source::Primary;
        }
        for i in 0..self.fallbacks.len() {
            if !self.ensure_loaded(i) {
                continue;
            }
            if let Slot::Loaded(f, _) = &self.fallbacks[i].slot {
                if f.glyph(c) != 0 {
                    return Source::Fallback(i);
                }
            }
        }
        Source::None
    }

    fn render(&mut self, c: char, wide: bool, style: u8) -> Vec<u8> {
        let (cw, ch, baseline) = (self.cell_width, self.cell_height, self.baseline);
        let target_w = if wide { cw * 2 } else { cw };
        if (c as u32) < 0x20 || c == '\u{7f}' {
            return vec![0u8; target_w * ch];
        }
        // Crisp procedural geometric rasterization for box-drawing, block elements,
        // and Powerline glyphs (zero 1px seams regardless of fractional advance widths).
        if !wide {
            if let Some(bmp) = geometric_glyph(c, target_w, ch) {
                return bmp;
            }
        }
        let size = self.font_size;
        let bold_px = ((size / 16.0).round() as usize).clamp(1, 3);
        let (mut sb, mut si) = (style & BOLD != 0, style & ITALIC != 0);
        let mut out: Vec<u8>;
        match self.pick(c) {
            Source::Primary => {
                let (slot, fb, fi) = self.face_for(style);
                let styled = if slot == 0 { None } else { self.styled[slot].as_ref().and_then(|f| f.as_ref()) };
                match styled {
                    Some(f) if f.glyph(c) != 0 => {
                        out = place_glyph(f, c, size, target_w, ch, baseline, wide, wide);
                        sb = fb;
                        si = fi;
                    }
                    _ => {
                        out = place_glyph(&self.primary, c, size, target_w, ch, baseline, wide, wide);
                    }
                }
            }
            Source::Fallback(i) => {
                if let Slot::Loaded(f, fsize) = &self.fallbacks[i].slot {
                    out = place_glyph(f, c, *fsize, target_w, ch, baseline, wide, true);
                } else {
                    out = vec![0u8; target_w * ch];
                }
            }
            Source::None => {
                out = if wide || looks_like_emoji(c) {
                    placeholder_box(target_w, ch)
                } else {
                    vec![0u8; target_w * ch]
                };
                sb = false;
                si = false;
            }
        }
        if synth_ok(c) {
            if sb {
                embolden(&mut out, target_w, ch, bold_px);
            }
            if si {
                shear(&mut out, target_w, ch, baseline);
            }
        }
        out
    }

    /// Coverage bitmap `cell_width * cell_height` for a single-width cell.
    pub fn rasterize(&mut self, c: char) -> &[u8] {
        self.rasterize_styled(c, 0)
    }

    /// Like [`rasterize`] for a style (`BOLD | ITALIC` bits).
    pub fn rasterize_styled(&mut self, c: char, style: u8) -> &[u8] {
        let key = (c, style);
        if !self.cache.promote(&key) {
            let bmp = self.render(c, false, style);
            self.cache.insert(key, bmp);
        }
        self.cache.get_cur(&key)
    }

    /// Coverage bitmap `2 * cell_width * cell_height` for a double-width
    /// character, scaled to fit and centered.
    pub fn rasterize_wide(&mut self, c: char) -> &[u8] {
        self.rasterize_wide_styled(c, 0)
    }

    pub fn rasterize_wide_styled(&mut self, c: char, style: u8) -> &[u8] {
        let key = (c, style);
        if !self.wide_cache.promote(&key) {
            let bmp = self.render(c, true, style);
            self.wide_cache.insert(key, bmp);
        }
        self.wide_cache.get_cur(&key)
    }
}

impl FontManager {
    /// Coverage bitmap of a combining mark, sized for the base glyph's box
    /// (`cell_width` or twice that when `wide`), positioned using the mark's
    /// own metrics so it can be overlaid on the base glyph.
    pub fn rasterize_mark(&mut self, c: char, wide: bool) -> &[u8] {
        let key = (c, wide);
        if !self.mark_cache.promote(&key) {
            let bmp = self.render_mark(c, wide);
            self.mark_cache.insert(key, bmp);
        }
        self.mark_cache.get_cur(&key)
    }

    fn render_mark(&mut self, c: char, wide: bool) -> Vec<u8> {
        let (cw, ch, baseline) = (self.cell_width, self.cell_height, self.baseline);
        let target_w = if wide { cw * 2 } else { cw };
        let size = self.font_size;
        let (metrics, bitmap) = match self.pick(c) {
            Source::Primary => self.primary.rasterize(c, size),
            Source::Fallback(i) => match &self.fallbacks[i].slot {
                Slot::Loaded(f, fsize) => f.rasterize(c, *fsize),
                _ => return vec![0u8; target_w * ch],
            },
            Source::None => return vec![0u8; target_w * ch],
        };
        place_mark(&metrics, &bitmap, target_w, ch, baseline)
    }
}

/// The face a run of `style` text is shaped with (see [`FontManager::shaping_face`]).
#[derive(Clone, Copy)]
pub struct ShapeFace {
    /// Raw font file bytes and collection index (for rustybuzz).
    pub data: &'static [u8],
    pub index: u32,
    /// Face slot: 0 = primary, otherwise the style bits of a loaded styled face.
    pub slot: usize,
    /// Bold / italic still to be synthesized on top of this face.
    pub synth_bold: bool,
    pub synth_italic: bool,
}

/// A glyph rasterized by glyph id: tight coverage bitmap plus the offset of
/// its top-left corner from the glyph origin (left edge of the glyph's first
/// cell, top of the cell). The ink may extend outside the cell (ligature
/// glyphs reach back into the previous cell).
pub struct GidBitmap {
    pub data: Vec<u8>,
    pub w: usize,
    pub h: usize,
    pub x: i32,
    pub y: i32,
}

impl FontManager {
    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Whether the face in `slot` maps `c` to a real glyph.
    pub fn slot_has_glyph(&self, slot: usize, c: char) -> bool {
        if (c as u32) < 128 {
            if let Some(mask) = self.ascii_has.get(slot).copied().flatten() {
                return mask >> (c as u32) & 1 != 0;
            }
        }
        if slot == 0 {
            return self.primary.glyph(c) != 0;
        }
        self.styled[slot].as_ref().and_then(|f| f.as_ref()).is_some_and(|f| f.glyph(c) != 0)
    }

    /// The face used for primary-font text of `style`, with the synthesis
    /// that [`render`](Self::render) would apply on top of it. `None` when
    /// the font bytes are unavailable.
    pub fn shaping_face(&mut self, style: u8) -> Option<ShapeFace> {
        let (slot, synth_bold, synth_italic) = self.face_for(style);
        let f = if slot == 0 { Some(&self.primary) } else { self.styled[slot].as_ref().and_then(|f| f.as_ref()) }?;
        if self.ascii_has[slot].is_none() {
            let mut mask = 0u128;
            for c in 0u8..128 {
                if f.glyph(c as char) != 0 {
                    mask |= 1u128 << c;
                }
            }
            self.ascii_has[slot] = Some(mask);
        }
        let f = if slot == 0 { Some(&self.primary) } else { self.styled[slot].as_ref().and_then(|f| f.as_ref()) }?;
        Some(ShapeFace { data: f.data?, index: f.index, slot, synth_bold, synth_italic })
    }

    /// Rasterize glyph `gid` of the face in `slot`, baseline-aligned to the
    /// cell grid with its origin at the cell's left edge. Unlike
    /// [`place_glyph`] the ink is not clipped to one cell horizontally.
    pub fn rasterize_gid(&mut self, slot: usize, gid: u16, synth_bold: bool, synth_italic: bool) -> GidBitmap {
        let (ch, baseline, size) = (self.cell_height, self.baseline, self.font_size);
        let empty = GidBitmap { data: Vec::new(), w: 0, h: 0, x: 0, y: 0 };
        let font = if slot == 0 { Some(&self.primary) } else { self.styled[slot].as_ref().and_then(|f| f.as_ref()) };
        let Some(font) = font else { return empty };
        if gid >= font.font.glyph_count() {
            return empty;
        }
        let (m, bitmap) = font.font.rasterize_indexed(gid, size);
        if bitmap.is_empty()
            || m.width == 0
            || m.height == 0
            || m.width > 2048
            || m.height > 2048
            || bitmap.len() < m.width * m.height
        {
            return empty;
        }
        let bold_px = ((size / 16.0).round() as usize).clamp(1, 3);
        let margin = 1 + bold_px + (ch as f32 * OBLIQUE_SLANT).ceil() as usize;
        let w = m.width + 2 * margin;
        let mut out = vec![0u8; w * ch];
        let top = baseline as i32 - m.ymin - m.height as i32;
        for gy in 0..m.height {
            let cy = top + gy as i32;
            if cy < 0 || cy >= ch as i32 {
                continue;
            }
            let dst = &mut out[cy as usize * w + margin..cy as usize * w + margin + m.width];
            dst.copy_from_slice(&bitmap[gy * m.width..(gy + 1) * m.width]);
        }
        if synth_bold {
            embolden(&mut out, w, ch, bold_px);
        }
        if synth_italic {
            shear(&mut out, w, ch, baseline);
        }
        GidBitmap { data: out, w, h: ch, x: m.xmin - margin as i32, y: 0 }
    }
}

/// True for code points that should be overlaid on the preceding glyph:
/// zero-width combining marks, excluding joiners / variation selectors.
pub fn is_overlay_mark(c: char) -> bool {
    use unicode_width::UnicodeWidthChar;
    let u = c as u32;
    if matches!(u, 0x200B..=0x200F | 0x2060..=0x2064 | 0xFE00..=0xFE0F | 0xE0000..=0xE01EF) {
        return false;
    }
    !c.is_control() && c.width() == Some(0)
}

/// Place a mark bitmap into a `target_w * ch` box. Zero-advance marks are
/// designed to hang left of the pen (which sits after the base glyph), so
/// they are offset from the right edge of the box; marks with an advance are
/// drawn from the box origin using their own `xmin`. Out-of-box ink is
/// shifted back inside.
fn place_mark(m: &fontdue::Metrics, bitmap: &[u8], target_w: usize, ch: usize, baseline: usize) -> Vec<u8> {
    let mut out = vec![0u8; target_w * ch];
    if bitmap.is_empty() || m.width == 0 || m.height == 0 {
        return out;
    }
    let pen = if m.advance_width.abs() < 0.5 { target_w as i32 } else { 0 };
    let mut x0 = pen + m.xmin;
    x0 = x0.min(target_w as i32 - m.width as i32).max(0);
    let top = baseline as i32 - m.ymin - m.height as i32;
    for gy in 0..m.height {
        let cy = top + gy as i32;
        if cy < 0 || cy >= ch as i32 {
            continue;
        }
        for gx in 0..m.width {
            let cx = x0 as usize + gx;
            if cx >= target_w {
                continue;
            }
            if let Some(&v) = bitmap.get(gy * m.width + gx) {
                out[cy as usize * target_w + cx] = v;
            }
        }
    }
    out
}

/// Style bits for [`FontManager::rasterize_styled`].
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[inline]
pub fn style_bits(bold: bool, italic: bool) -> u8 {
    bold as u8 | (italic as u8) << 1
}

/// Block elements, box drawing and powerline glyphs must keep their exact
/// cell geometry, so they are never synthetically emboldened or slanted.
fn synth_ok(c: char) -> bool {
    !matches!(c as u32, 0x2500..=0x259F | 0xE0A0..=0xE0BF | 0x2800..=0x28FF)
}

/// Synthetic bold: union of the glyph with itself shifted right by `1..=extra_px` pixels.
fn embolden(bmp: &mut [u8], w: usize, h: usize, extra_px: usize) {
    let extra = extra_px.max(1);
    for _ in 0..extra {
        for y in 0..h {
            let row = &mut bmp[y * w..(y + 1) * w];
            for x in (1..w).rev() {
                let (a, b) = (row[x] as u32, row[x - 1] as u32);
                // alpha union: a + b - a*b/255
                row[x] = (a + b - (a * b + 127) / 255) as u8;
            }
        }
    }
}

/// tan(12 degrees).
const OBLIQUE_SLANT: f32 = 0.2126;

/// Synthetic oblique: shear rows horizontally (sub-pixel, linearly
/// interpolated) around a pivot a bit above the baseline so the slant is
/// balanced between ascenders and descenders.
fn shear(bmp: &mut [u8], w: usize, h: usize, baseline: usize) {
    let pivot = baseline as f32 - h as f32 * 0.3;
    let src = bmp.to_vec();
    for y in 0..h {
        let shift = (pivot - y as f32) * OBLIQUE_SLANT;
        let whole = shift.floor();
        let frac = shift - whole;
        let whole = whole as i32;
        let (fa, fb) = (((1.0 - frac) * 256.0) as u32, (frac * 256.0) as u32);
        for x in 0..w {
            // dest x takes source x - shift
            let s0 = x as i32 - whole;
            let v0 = if s0 >= 0 && (s0 as usize) < w { src[y * w + s0 as usize] as u32 } else { 0 };
            let s1 = s0 - 1;
            let v1 = if s1 >= 0 && (s1 as usize) < w { src[y * w + s1 as usize] as u32 } else { 0 };
            bmp[y * w + x] = ((v0 * fa + v1 * fb) >> 8) as u8;
        }
    }
}

#[cfg(test)]
pub fn embolden_for_test(b: &mut [u8], w: usize, h: usize) { embolden(b, w, h, 1) }
#[cfg(test)]
pub fn shear_for_test(b: &mut [u8], w: usize, h: usize, base: usize) { shear(b, w, h, base) }

/// Find the real `bold` / `italic` sibling of `primary`: another face inside
/// the same collection (Menlo.ttc), or a sibling file (`-Bold`, `-Italic`,
/// `-BoldItalic`, `-Oblique`, ...) in the same directory.
/// Returns `(file, collection index)`.
pub fn find_face(primary: &Path, bold: bool, italic: bool) -> Option<(PathBuf, u32)> {
    if !bold && !italic {
        return Some((primary.to_path_buf(), 0));
    }
    let ext = primary.extension()?.to_str()?.to_string();
    if matches!(ext.to_ascii_lowercase().as_str(), "ttc" | "otc") {
        let data = static_font_data(primary)?;
        let n = ttf_parser::fonts_in_collection(data)?;
        for i in 0..n {
            let Ok(face) = ttf_parser::Face::parse(data, i) else { continue };
            let is_it = face.is_italic() || face.is_oblique();
            if face.is_bold() == bold && is_it == italic {
                return Some((primary.to_path_buf(), i));
            }
        }
        return None;
    }
    let dir = primary.parent()?;
    let stem = primary.file_stem()?.to_str()?;
    let mut base = stem;
    for suffix in ["-Regular", "_Regular", " Regular", "Regular", "-Book", "-Medium"] {
        if let Some(b) = base.strip_suffix(suffix) {
            base = b;
            break;
        }
    }
    let names: &[&str] = match (bold, italic) {
        (true, false) => &["Bold"],
        (false, true) => &["Italic", "Oblique"],
        _ => &["BoldItalic", "BoldOblique", "Bold Italic", "Bold Oblique"],
    };
    let exts = [ext.as_str(), "ttf", "otf"];
    for name in names {
        for sep in ["-", "", " ", "_"] {
            for e in exts {
                let cand = dir.join(format!("{base}{sep}{name}.{e}"));
                if cand.is_file() && cand != primary {
                    return Some((cand, 0));
                }
            }
        }
    }
    None
}

/// Geometry of text decorations in cell pixels (distance from the cell top).
#[derive(Clone, Copy, Debug)]
pub struct DecoMetrics {
    pub cell_w: usize,
    pub ul_top: usize,
    pub ul_thick: usize,
    pub strike_top: usize,
    pub strike_thick: usize,
}

/// Derive decoration geometry from the font's `post` / `OS/2` metrics
/// (scaled to `size`), with sane fallbacks, clamped to fit in the cell.
fn deco_metrics(data: &[u8], index: u32, size: f32, baseline: usize, ch: usize, cw: usize) -> DecoMetrics {
    let mut ul = None;
    let mut st = None;
    let mut scale = 0.0;
    if let Ok(face) = ttf_parser::Face::parse(data, index) {
        let upem = face.units_per_em().max(1) as f32;
        scale = size / upem;
        ul = face.underline_metrics();
        st = face.strikeout_metrics();
    }
    let ch_max = ch.max(1);
    let max_thick = (ch_max / 3).max(1) as f32;
    let default_thick = (size / 14.0).round().clamp(1.0, max_thick);
    let thick_of = |m: Option<ttf_parser::LineMetrics>| {
        m.map(|m| (m.thickness as f32 * scale).round())
            .filter(|t| t.is_finite() && *t >= 1.0)
            .map(|t| t.min(max_thick))
            .unwrap_or(default_thick)
    };
    let ul_thick = thick_of(ul);
    let st_thick = thick_of(st);
    let ul_pos = ul
        .map(|m| m.position as f32 * scale)
        .filter(|p| p.is_finite())
        .unwrap_or(-size * 0.12);
    let st_pos = st
        .map(|m| m.position as f32 * scale)
        .filter(|p| p.is_finite())
        .unwrap_or(size * 0.3);
    let b = baseline as f32;
    // Keep underline just below the baseline, strike clear of the baseline.
    let mut ul_top = (b - ul_pos).round().max(b + 1.0);
    let max_top = (ch_max as f32 - ul_thick).max(0.0);
    if ul_top > max_top {
        ul_top = max_top;
    }
    let strike_top = (b - st_pos).round().clamp(0.0, (ch_max as f32 - st_thick).max(0.0));
    DecoMetrics {
        cell_w: cw.max(1),
        ul_top: ul_top as usize,
        ul_thick: (ul_thick as usize).clamp(1, ch_max),
        strike_top: strike_top as usize,
        strike_thick: (st_thick as usize).clamp(1, ch_max),
    }
}

/// Phase-aligned dot pattern for hyperlink underlines that tiles cleanly across
/// cell boundaries without 2px clumps on odd `cell_w`.
#[inline]
pub fn link_dot_on(x: usize, cell_w: usize) -> bool {
    let cw = cell_w.max(2);
    let dots = (cw / 2).max(1);
    let local = x % cw;
    let slot = (local * dots) / cw;
    let slot_start = (slot * cw) / dots;
    local == slot_start
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deco {
    pub ul: UnderlineStyle,
    pub strike: bool,
    pub over: bool,
}

impl Deco {
    #[inline]
    pub fn any(&self) -> bool {
        self.ul != UnderlineStyle::None || self.strike || self.over
    }

    /// Compact key for caches.
    #[inline]
    pub fn bits(&self) -> u64 {
        self.ul as u64 | (self.strike as u64) << 3 | (self.over as u64) << 4
    }
}

/// Paint underline / strikethrough / overline for a cell spanning `w` pixels
/// starting at (`x0`, `y0`) in `buf` (row stride `stride`, cell height `ch`).
/// Solid pixels; underline uses `ul_px`, strike / overline use `fg_px`.
#[allow(clippy::too_many_arguments)]
pub fn paint_decor(
    buf: &mut [u32],
    stride: usize,
    x0: usize,
    y0: usize,
    w: usize,
    ch: usize,
    d: &Deco,
    m: &DecoMetrics,
    fg_px: u32,
    ul_px: u32,
) {
    let mut put = |x: usize, y: usize, px: u32| {
        if y < ch && x < w {
            let i = (y0 + y) * stride + x0 + x;
            if let Some(p) = buf.get_mut(i) {
                *p = px;
            }
        }
    };
    let t = m.ul_thick.max(1);
    match d.ul {
        UnderlineStyle::None => {}
        UnderlineStyle::Single => {
            for dy in 0..t {
                for x in 0..w {
                    put(x, m.ul_top + dy, ul_px);
                }
            }
        }
        UnderlineStyle::Double => {
            let gap = t.max(1);
            let total = 2 * t + gap;
            let top = m.ul_top.min(ch.saturating_sub(total));
            for line in 0..2 {
                for dy in 0..t {
                    for x in 0..w {
                        put(x, top + line * (t + gap) + dy, ul_px);
                    }
                }
            }
        }
        UnderlineStyle::Dotted | UnderlineStyle::Dashed => {
            // Phase-align dots/dashes to `m.cell_w` so adjacent cells never clump
            // into 2px blobs at cell boundaries on odd cell widths.
            let cw = m.cell_w.max(2);
            if d.ul == UnderlineStyle::Dotted {
                let dots = (cw / (2 * t).max(1)).max(1);
                for x in 0..w {
                    let local = x % cw;
                    let slot = (local * dots) / cw;
                    let slot_start = (slot * cw) / dots;
                    let next_start = ((slot + 1) * cw) / dots;
                    let max_on = next_start.saturating_sub(slot_start + 1).max(1);
                    if local - slot_start < t.min(max_on) {
                        for dy in 0..t {
                            put(x, m.ul_top + dy, ul_px);
                        }
                    }
                }
            } else {
                let dashes = if cw >= 14 { 2 } else { 1 };
                for x in 0..w {
                    let local = x % cw;
                    let slot = (local * dashes) / cw;
                    let slot_start = (slot * cw) / dashes;
                    let slot_w = (((slot + 1) * cw) / dashes).saturating_sub(slot_start);
                    let on = (slot_w * 2 / 3).max(1).min(slot_w.saturating_sub(1).max(1));
                    if local - slot_start < on {
                        for dy in 0..t {
                            put(x, m.ul_top + dy, ul_px);
                        }
                    }
                }
            }
        }
        UnderlineStyle::Curly => {
            let amp = (t as f32).max(1.0);
            let max_base = (ch as f32 - t as f32 - amp).max(0.0);
            let base = (m.ul_top as f32 + amp).min(max_base);
            for x in 0..w {
                let phase = (x as f32 + 0.5) / m.cell_w as f32 * std::f32::consts::TAU;
                let y = (base + amp * phase.sin()).round().max(0.0) as usize;
                for dy in 0..t {
                    put(x, y + dy, ul_px);
                }
            }
        }
    }
    if d.strike {
        for dy in 0..m.strike_thick.max(1) {
            for x in 0..w {
                put(x, m.strike_top + dy, fg_px);
            }
        }
    }
    if d.over {
        for dy in 0..m.ul_thick.max(1) {
            for x in 0..w {
                put(x, dy, fg_px);
            }
        }
    }
}

fn looks_like_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B50 | 0x2B55)
}

/// Hollow rectangle shown when no font can render an emoji / wide glyph.
fn placeholder_box(w: usize, h: usize) -> Vec<u8> {
    let mut bmp = vec![0u8; w * h];
    if w < 4 || h < 4 {
        return bmp;
    }
    let (x0, x1) = (1, w - 2);
    let (y0, y1) = (h / 8, h - 1 - h / 8);
    for x in x0..=x1 {
        bmp[y0 * w + x] = 180;
        bmp[y1 * w + x] = 180;
    }
    for y in y0..=y1 {
        bmp[y * w + x0] = 180;
        bmp[y * w + x1] = 180;
    }
    bmp
}

/// Rasterize `c` from `font` into a `target_w * ch` bitmap, baseline-aligned.
/// With `fit`, the glyph is shrunk if it exceeds the target box. With
/// `center`, the ink is centered horizontally.
#[allow(clippy::too_many_arguments)]
fn place_glyph(
    font: &GFont,
    c: char,
    size: f32,
    target_w: usize,
    ch: usize,
    baseline: usize,
    center: bool,
    fit: bool,
) -> Vec<u8> {
    let mut out = vec![0u8; target_w * ch];
    let (mut metrics, mut bitmap) = font.rasterize(c, size);
    if fit && metrics.width > 0 && metrics.height > 0 {
        let sx = target_w as f32 / metrics.width as f32;
        let sy = ch as f32 / metrics.height as f32;
        let s = sx.min(sy);
        if s < 1.0 {
            let (m, b) = font.rasterize(c, size * s);
            metrics = m;
            bitmap = b;
        }
    }
    if bitmap.is_empty() || metrics.width == 0 || metrics.height == 0 {
        return out;
    }
    let mut glyph_top = baseline as i32 - metrics.ymin - metrics.height as i32;
    if fit && metrics.height <= ch {
        if glyph_top < 0 {
            glyph_top = 0;
        } else if glyph_top + metrics.height as i32 > ch as i32 {
            glyph_top = ch as i32 - metrics.height as i32;
        }
    }
    let mut x_offset = if center {
        (target_w as i32 - metrics.width as i32) / 2
    } else {
        metrics.xmin
    };
    if fit && metrics.width <= target_w {
        if x_offset < 0 {
            x_offset = 0;
        } else if x_offset + metrics.width as i32 > target_w as i32 {
            x_offset = target_w as i32 - metrics.width as i32;
        }
    }

    for gy in 0..metrics.height {
        let cy = glyph_top + gy as i32;
        if cy < 0 || cy >= ch as i32 {
            continue;
        }
        for gx in 0..metrics.width {
            let cx = x_offset + gx as i32;
            if cx < 0 || cx >= target_w as i32 {
                continue;
            }
            if let Some(&v) = bitmap.get(gy * metrics.width + gx) {
                out[cy as usize * target_w + cx as usize] = v;
            }
        }
    }
    out
}

// ── Procedural geometric rasterization (box-drawing, block elements, Powerline) ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

#[allow(clippy::too_many_arguments)]
fn fill_cov(bmp: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, v: u8) {
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    for y in y0..y1 {
        let row = y * w;
        for x in x0..x1 {
            bmp[row + x] = bmp[row + x].max(v);
        }
    }
}

/// Crisp, edge-to-edge procedural rasterization for Unicode Box Drawing
/// (`U+2500..=U+257F`), Block Elements (`U+2580..=U+259F`), and Powerline
/// separators (`U+E0B0..=U+E0B4`, `U+E0B6`). Returns `None` for any other code point.
pub(crate) fn geometric_glyph(c: char, w: usize, h: usize) -> Option<Vec<u8>> {
    let u = c as u32;
    if w == 0 || h == 0 {
        return None;
    }
    match u {
        0x2500..=0x257F => draw_box_drawing(u, w, h),
        0x2580..=0x259F => Some(draw_block_element(u, w, h)),
        0xE0B0..=0xE0B4 | 0xE0B6 => draw_powerline(u, w, h),
        _ => None,
    }
}

fn draw_block_element(u: u32, w: usize, h: usize) -> Vec<u8> {
    let mut bmp = vec![0u8; w * h];
    let hw = w / 2;
    let hh = h / 2;
    match u {
        0x2580 => fill_cov(&mut bmp, w, h, 0, 0, w, hh, 255), // ▀ upper half
        0x2581..=0x2588 => {
            // ▁..█ lower 1/8..8/8
            let k = (u - 0x2580) as usize; // 1..=8
            let top = (h * (8 - k)) / 8;
            fill_cov(&mut bmp, w, h, 0, top, w, h, 255);
        }
        0x2589..=0x258F => {
            // ▉..▏ left 7/8..1/8
            let k = (0x2590 - u) as usize; // 7..=1
            let right = (w * k).div_ceil(8).min(w);
            fill_cov(&mut bmp, w, h, 0, 0, right, h, 255);
        }
        0x2590 => fill_cov(&mut bmp, w, h, hw, 0, w, h, 255), // ▐ right half
        0x2591 => bmp.fill(64),                               // ░ light shade
        0x2592 => bmp.fill(128),                              // ▒ medium shade
        0x2593 => bmp.fill(192),                              // ▓ dark shade
        0x2594 => fill_cov(&mut bmp, w, h, 0, 0, w, h.div_ceil(8), 255), // ▔ upper 1/8
        0x2595 => fill_cov(&mut bmp, w, h, (w * 7) / 8, 0, w, h, 255),   // ▕ right 1/8
        0x2596..=0x259F => {
            // Quadrant bitmask: bit0=UL, bit1=UR, bit2=LL, bit3=LR
            let mask: u8 = match u {
                0x2596 => 0b0100, // ▖ LL
                0x2597 => 0b1000, // ▗ LR
                0x2598 => 0b0001, // ▘ UL
                0x2599 => 0b1101, // ▙ UL+LL+LR
                0x259A => 0b1001, // ▚ UL+LR
                0x259B => 0b0111, // ▛ UL+UR+LL
                0x259C => 0b1011, // ▜ UL+UR+LR
                0x259D => 0b0010, // ▝ UR
                0x259E => 0b0110, // ▞ UR+LL
                0x259F => 0b1110, // ▟ UR+LL+LR
                _ => 0,
            };
            if mask & 1 != 0 { fill_cov(&mut bmp, w, h, 0, 0, hw, hh, 255); }
            if mask & 2 != 0 { fill_cov(&mut bmp, w, h, hw, 0, w, hh, 255); }
            if mask & 4 != 0 { fill_cov(&mut bmp, w, h, 0, hh, hw, h, 255); }
            if mask & 8 != 0 { fill_cov(&mut bmp, w, h, hw, hh, w, h, 255); }
        }
        _ => {}
    }
    bmp
}

fn draw_box_drawing(u: u32, w: usize, h: usize) -> Option<Vec<u8>> {
    use Arm::{Double as D, Heavy as H, Light as L, None as N};
    let light = (w / 8).max(1);
    let heavy = (light * 2).max(light + 1).min(w.max(2) / 2).max(1);
    let cx = w / 2;
    let cy = h / 2;
    let mut bmp = vec![0u8; w * h];

    // Rounded corners ╭╮╯╰ (U+256D..=U+2570)
    if matches!(u, 0x256D..=0x2570) {
        let r = (w.min(h) as f32 * 0.5).max(1.5);
        let half_t = (light as f32) * 0.5;
        let (ax, ay) = match u {
            0x256D => (cx as f32 + r, cy as f32 + r), // ╭ down + right
            0x256E => (cx as f32 - r, cy as f32 + r), // ╮ down + left
            0x256F => (cx as f32 - r, cy as f32 - r), // ╯ up + left
            _ => (cx as f32 + r, cy as f32 - r),      // ╰ up + right
        };
        let half_l = light / 2;
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                // Only draw inside the arc quadrant; straight extensions fill the rest.
                let in_arc = match u {
                    0x256D => fx <= ax && fy <= ay,
                    0x256E => fx >= ax && fy <= ay,
                    0x256F => fx >= ax && fy >= ay,
                    _ => fx <= ax && fy >= ay,
                };
                if in_arc {
                    let dist = ((fx - ax).hypot(fy - ay) - r).abs();
                    let cov = (half_t + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        bmp[y * w + x] = (cov * 255.0).round() as u8;
                    }
                }
            }
        }
        // Straight stubs extending cleanly to the cell edges.
        let vx0 = cx.saturating_sub(half_l);
        let hy0 = cy.saturating_sub(half_l);
        let r_px = r.ceil() as usize;
        match u {
            0x256D => {
                fill_cov(&mut bmp, w, h, cx + r_px, hy0, w, hy0 + light, 255);
                fill_cov(&mut bmp, w, h, vx0, cy + r_px, vx0 + light, h, 255);
            }
            0x256E => {
                fill_cov(&mut bmp, w, h, 0, hy0, cx.saturating_sub(r_px), hy0 + light, 255);
                fill_cov(&mut bmp, w, h, vx0, cy + r_px, vx0 + light, h, 255);
            }
            0x256F => {
                fill_cov(&mut bmp, w, h, 0, hy0, cx.saturating_sub(r_px), hy0 + light, 255);
                fill_cov(&mut bmp, w, h, vx0, 0, vx0 + light, cy.saturating_sub(r_px), 255);
            }
            _ => {
                fill_cov(&mut bmp, w, h, cx + r_px, hy0, w, hy0 + light, 255);
                fill_cov(&mut bmp, w, h, vx0, 0, vx0 + light, cy.saturating_sub(r_px), 255);
            }
        }
        return Some(bmp);
    }

    // Diagonals ╱ ╲ ╳ (U+2571..=U+2573)
    if matches!(u, 0x2571..=0x2573) {
        let half_t = (light as f32) * 0.5;
        let wf = w as f32;
        let hf = h as f32;
        let len = wf.hypot(hf).max(1.0);
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let mut cov = 0.0f32;
                if u == 0x2571 || u == 0x2573 {
                    // bottom-left (0, h) -> top-right (w, 0)
                    let d = (hf * fx + wf * fy - wf * hf).abs() / len;
                    cov = cov.max((half_t + 0.5 - d).clamp(0.0, 1.0));
                }
                if u == 0x2572 || u == 0x2573 {
                    // top-left (0, 0) -> bottom-right (w, h)
                    let d = (hf * fx - wf * fy).abs() / len;
                    cov = cov.max((half_t + 0.5 - d).clamp(0.0, 1.0));
                }
                if cov > 0.0 {
                    bmp[y * w + x] = (cov * 255.0).round() as u8;
                }
            }
        }
        return Some(bmp);
    }

    // Dashed lines (U+2504..=U+250B, U+254C..=U+254F)
    if let Some((horiz, segs, thick)) = match u {
        0x2504 => Some((true, 3usize, light)),
        0x2505 => Some((true, 3, heavy)),
        0x2506 => Some((false, 3, light)),
        0x2507 => Some((false, 3, heavy)),
        0x2508 => Some((true, 4, light)),
        0x2509 => Some((true, 4, heavy)),
        0x250A => Some((false, 4, light)),
        0x250B => Some((false, 4, heavy)),
        0x254C => Some((true, 2, light)),
        0x254D => Some((true, 2, heavy)),
        0x254E => Some((false, 2, light)),
        0x254F => Some((false, 2, heavy)),
        _ => None,
    } {
        if horiz {
            let y0 = cy.saturating_sub(thick / 2);
            for s in 0..segs {
                let x0 = s * w / segs;
                let x1 = ((s + 1) * w / segs).saturating_sub(1).max(x0 + 1);
                fill_cov(&mut bmp, w, h, x0, y0, x1, y0 + thick, 255);
            }
        } else {
            let x0 = cx.saturating_sub(thick / 2);
            for s in 0..segs {
                let y0 = s * h / segs;
                let y1 = ((s + 1) * h / segs).saturating_sub(1).max(y0 + 1);
                fill_cov(&mut bmp, w, h, x0, y0, x0 + thick, y1, 255);
            }
        }
        return Some(bmp);
    }

    // Arms table: (up, right, down, left)
    let (up, right, down, left) = match u {
        0x2500 => (N, L, N, L), // ─
        0x2501 => (N, H, N, H), // ━
        0x2502 => (L, N, L, N), // │
        0x2503 => (H, N, H, N), // ┃
        0x250C => (N, L, L, N), // ┌
        0x250D => (N, H, L, N), // ┍
        0x250E => (N, L, H, N), // ┎
        0x250F => (N, H, H, N), // ┏
        0x2510 => (N, N, L, L), // ┐
        0x2511 => (N, N, L, H), // ┑
        0x2512 => (N, N, H, L), // ┒
        0x2513 => (N, N, H, H), // ┓
        0x2514 => (L, L, N, N), // └
        0x2515 => (L, H, N, N), // ┕
        0x2516 => (H, L, N, N), // ┖
        0x2517 => (H, H, N, N), // ┗
        0x2518 => (L, N, N, L), // ┘
        0x2519 => (L, N, N, H), // ┙
        0x251A => (H, N, N, L), // ┚
        0x251B => (H, N, N, H), // ┛
        0x251C => (L, L, L, N), // ├
        0x251D => (L, H, L, N), // ┝
        0x251E => (H, L, L, N), // ┞
        0x251F => (L, L, H, N), // ┟
        0x2520 => (H, L, H, N), // ┠
        0x2521 => (H, H, L, N), // ┡
        0x2522 => (L, H, H, N), // ┢
        0x2523 => (H, H, H, N), // ┣
        0x2524 => (L, N, L, L), // ┤
        0x2525 => (L, N, L, H), // ┥
        0x2526 => (H, N, L, L), // ┦
        0x2527 => (L, N, H, L), // ┧
        0x2528 => (H, N, H, L), // ┨
        0x2529 => (H, N, L, H), // ┩
        0x252A => (L, N, H, H), // ┪
        0x252B => (H, N, H, H), // ┫
        0x252C => (N, L, L, L), // ┬
        0x252D => (N, L, L, H), // ┭
        0x252E => (N, H, L, L), // ┮
        0x252F => (N, H, L, H), // ┯
        0x2530 => (N, L, H, L), // ┰
        0x2531 => (N, L, H, H), // ┱
        0x2532 => (N, H, H, L), // ┲
        0x2533 => (N, H, H, H), // ┳
        0x2534 => (L, L, N, L), // ┴
        0x2535 => (L, L, N, H), // ┵
        0x2536 => (L, H, N, L), // ┶
        0x2537 => (L, H, N, H), // ┷
        0x2538 => (H, L, N, L), // ┸
        0x2539 => (H, L, N, H), // ┹
        0x253A => (H, H, N, L), // ┺
        0x253B => (H, H, N, H), // ┻
        0x253C => (L, L, L, L), // ┼
        0x253D => (L, L, L, H), // ┽
        0x253E => (L, H, L, L), // ┾
        0x253F => (L, H, L, H), // ┿
        0x2540 => (H, L, L, L), // ╀
        0x2541 => (L, L, H, L), // ╁
        0x2542 => (H, L, H, L), // ╂
        0x2543 => (H, L, L, H), // ╃
        0x2544 => (H, H, L, L), // ╄
        0x2545 => (L, L, H, H), // ╅
        0x2546 => (L, H, H, L), // ╆
        0x2547 => (H, H, L, H), // ╇
        0x2548 => (L, H, H, H), // ╈
        0x2549 => (H, L, H, H), // ╉
        0x254A => (H, H, H, L), // ╊
        0x254B => (H, H, H, H), // ╋
        0x2550 => (N, D, N, D), // ═
        0x2551 => (D, N, D, N), // ║
        0x2552 => (N, D, L, N), // ╒
        0x2553 => (N, L, D, N), // ╓
        0x2554 => (N, D, D, N), // ╔
        0x2555 => (N, N, L, D), // ╕
        0x2556 => (N, N, D, L), // ╖
        0x2557 => (N, N, D, D), // ╗
        0x2558 => (L, D, N, N), // ╘
        0x2559 => (D, L, N, N), // ╙
        0x255A => (D, D, N, N), // ╚
        0x255B => (L, N, N, D), // ╛
        0x255C => (D, N, N, L), // ╜
        0x255D => (D, N, N, D), // ╝
        0x255E => (L, D, L, N), // ╞
        0x255F => (D, L, D, N), // ╟
        0x2560 => (D, D, D, N), // ╠
        0x2561 => (L, N, L, D), // ╡
        0x2562 => (D, N, D, L), // ╢
        0x2563 => (D, N, D, D), // ╣
        0x2564 => (N, D, L, D), // ╤
        0x2565 => (N, L, D, L), // ╥
        0x2566 => (N, D, D, D), // ╦
        0x2567 => (L, D, N, D), // ╧
        0x2568 => (D, L, N, L), // ╨
        0x2569 => (D, D, N, D), // ╩
        0x256A => (L, D, L, D), // ╪
        0x256B => (D, L, D, L), // ╫
        0x256C => (D, D, D, D), // ╬
        0x2574 => (N, N, N, L), // ╴
        0x2575 => (L, N, N, N), // ╵
        0x2576 => (N, L, N, N), // ╶
        0x2577 => (N, N, L, N), // ╷
        0x2578 => (N, N, N, H), // ╸
        0x2579 => (H, N, N, N), // ╹
        0x257A => (N, H, N, N), // ╺
        0x257B => (N, N, H, N), // ╻
        0x257C => (N, H, N, L), // ╼
        0x257D => (L, N, H, N), // ╽
        0x257E => (N, L, N, H), // ╾
        0x257F => (H, N, L, N), // ╿
        _ => return None,
    };

    let thick_of = |a: Arm| match a {
        H => heavy,
        _ => light,
    };
    let d_off = light.max(1) + 1;
    let max_v_half = [up, down]
        .into_iter()
        .map(|a| match a {
            N => 0,
            L => light / 2,
            H => heavy / 2,
            D => d_off + light / 2,
        })
        .max()
        .unwrap_or(0);
    let max_h_half = [left, right]
        .into_iter()
        .map(|a| match a {
            N => 0,
            L => light / 2,
            H => heavy / 2,
            D => d_off + light / 2,
        })
        .max()
        .unwrap_or(0);

    // Paint vertical arms (up / down).
    for (arm, is_up) in [(up, true), (down, false)] {
        match arm {
            N => {}
            L | H => {
                let t = thick_of(arm);
                let x0 = cx.saturating_sub(t / 2);
                let (y0, y1) = if is_up {
                    (0, (cy + max_h_half + 1).min(h))
                } else {
                    (cy.saturating_sub(max_h_half), h)
                };
                fill_cov(&mut bmp, w, h, x0, y0, x0 + t, y1, 255);
            }
            D => {
                let lx = cx.saturating_sub(d_off + light / 2);
                let rx = (cx + d_off).saturating_sub(light / 2);
                let (ly0, ly1) = if is_up {
                    let stop = if left == D { cy.saturating_sub(d_off) + light } else { (cy + d_off + light).min(h) };
                    (0, stop)
                } else {
                    let start = if left == D { cy + d_off } else { cy.saturating_sub(d_off) };
                    (start, h)
                };
                let (ry0, ry1) = if is_up {
                    let stop = if right == D { cy.saturating_sub(d_off) + light } else { (cy + d_off + light).min(h) };
                    (0, stop)
                } else {
                    let start = if right == D { cy + d_off } else { cy.saturating_sub(d_off) };
                    (start, h)
                };
                fill_cov(&mut bmp, w, h, lx, ly0, lx + light, ly1, 255);
                fill_cov(&mut bmp, w, h, rx, ry0, rx + light, ry1, 255);
            }
        }
    }

    // Paint horizontal arms (left / right).
    for (arm, is_left) in [(left, true), (right, false)] {
        match arm {
            N => {}
            L | H => {
                let t = thick_of(arm);
                let y0 = cy.saturating_sub(t / 2);
                let (x0, x1) = if is_left {
                    (0, (cx + max_v_half + 1).min(w))
                } else {
                    (cx.saturating_sub(max_v_half), w)
                };
                fill_cov(&mut bmp, w, h, x0, y0, x1, y0 + t, 255);
            }
            D => {
                let ty = cy.saturating_sub(d_off + light / 2);
                let by = (cy + d_off).saturating_sub(light / 2);
                let (tx0, tx1) = if is_left {
                    let stop = if up == D { cx.saturating_sub(d_off) + light } else { (cx + d_off + light).min(w) };
                    (0, stop)
                } else {
                    let start = if up == D { cx + d_off } else { cx.saturating_sub(d_off) };
                    (start, w)
                };
                let (bx0, bx1) = if is_left {
                    let stop = if down == D { cx.saturating_sub(d_off) + light } else { (cx + d_off + light).min(w) };
                    (0, stop)
                } else {
                    let start = if down == D { cx + d_off } else { cx.saturating_sub(d_off) };
                    (start, w)
                };
                fill_cov(&mut bmp, w, h, tx0, ty, tx1, ty + light, 255);
                fill_cov(&mut bmp, w, h, bx0, by, bx1, by + light, 255);
            }
        }
    }

    Some(bmp)
}

fn draw_powerline(u: u32, w: usize, h: usize) -> Option<Vec<u8>> {
    let mut bmp = vec![0u8; w * h];
    let wf = w as f32;
    let hf = h as f32;
    let mid_y = hf * 0.5;
    let stroke = (wf / 8.0).max(1.0);
    for y in 0..h {
        let fy = y as f32 + 0.5;
        let dy = (fy - mid_y).abs();
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let cov = match u {
                0xE0B0 => {
                    //  right-pointing solid triangle: x <= w * (1 - |y - h/2| / (h/2))
                    let edge_x = wf * (1.0 - dy / mid_y.max(0.5));
                    (edge_x - fx + 0.5).clamp(0.0, 1.0)
                }
                0xE0B1 => {
                    //  right-pointing chevron outline
                    let edge_x = wf * (1.0 - dy / mid_y.max(0.5));
                    let d = (fx - edge_x).abs();
                    (stroke * 0.6 + 0.5 - d).clamp(0.0, 1.0)
                }
                0xE0B2 => {
                    //  left-pointing solid triangle: x >= w * (|y - h/2| / (h/2))
                    let edge_x = wf * (dy / mid_y.max(0.5));
                    (fx - edge_x + 0.5).clamp(0.0, 1.0)
                }
                0xE0B3 => {
                    //  left-pointing chevron outline
                    let edge_x = wf * (dy / mid_y.max(0.5));
                    let d = (fx - edge_x).abs();
                    (stroke * 0.6 + 0.5 - d).clamp(0.0, 1.0)
                }
                0xE0B4 => {
                    //  right half-circle pill cap
                    let nx = fx / wf.max(1.0);
                    let ny = (fy - mid_y) / mid_y.max(0.5);
                    let d = (nx.hypot(ny) - 1.0) * wf.min(mid_y);
                    (0.5 - d).clamp(0.0, 1.0)
                }
                0xE0B6 => {
                    //  left half-circle pill cap
                    let nx = (wf - fx) / wf.max(1.0);
                    let ny = (fy - mid_y) / mid_y.max(0.5);
                    let d = (nx.hypot(ny) - 1.0) * wf.min(mid_y);
                    (0.5 - d).clamp(0.0, 1.0)
                }
                _ => return None,
            };
            if cov > 0.0 {
                bmp[y * w + x] = (cov * 255.0).round() as u8;
            }
        }
    }
    Some(bmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_ordering_of_tiers() {
        let r = |n| fallback_rank(n).unwrap();
        assert!(r("Symbols Nerd Font Mono.ttf") < r("JetBrainsMonoNerdFont-Regular.ttf"));
        assert!(r("JetBrainsMonoNerdFont-Regular.ttf") < r("Hiragino Sans GB.ttc"));
        assert!(r("PingFang.ttc") < r("Hiragino Sans GB.ttc"));
        assert!(r("STHeiti Medium.ttc") < r("NotoSansCJK-Regular.ttc"));
        assert!(r("NotoSansCJK-Regular.ttc") < r("NotoEmoji-Regular.ttf"));
        assert!(r("NotoEmoji-Regular.ttf") < r("Apple Symbols.ttf"));
        assert!(r("Apple Symbols.ttf") < r("Menlo.ttc"));
        assert!(r("Menlo.ttc") < r("DejaVuSans.ttf"));
        assert!(r("MapleMono-NF-Regular.ttf").0 == TIER_NERD);
        assert!(r("FiraCodeNerdFontMono-Regular.ttf") < r("FiraCodeNerdFont-Regular.ttf"));
    }

    #[test]
    fn rank_filters_unwanted() {
        assert!(fallback_rank("JetBrainsMonoNerdFont-Bold.ttf").is_none());
        assert!(fallback_rank("JetBrainsMonoNerdFont-Italic.ttf").is_none());
        assert!(fallback_rank("JetBrainsMonoNerdFontPropo-Regular.ttf").is_none());
        assert!(fallback_rank("Apple Color Emoji.ttc").is_none());
        assert!(fallback_rank("NotoColorEmoji.ttf").is_none());
        assert!(fallback_rank("Arial.ttf").is_none());
        assert!(fallback_rank("readme.txt").is_none());
        assert!(fallback_rank("Menlo.ttc.bak").is_none());
    }

    #[test]
    fn discovery_sorts_and_excludes() {
        let base = std::env::temp_dir().join(format!("rift_font_test_{}", std::process::id()));
        let sub = base.join("truetype/dejavu");
        std::fs::create_dir_all(&sub).unwrap();
        for (d, n) in [
            (&sub, "DejaVuSans.ttf"),
            (&base, "Menlo.ttc"),
            (&base, "Foo-NF-Regular.ttf"),
            (&base, "Foo-NF-Bold.ttf"),
            (&base, "Random.ttf"),
        ] {
            std::fs::write(d.join(n), b"").unwrap();
        }
        let found = discover_fallbacks(std::slice::from_ref(&base), None);
        let names: Vec<_> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["Foo-NF-Regular.ttf", "Menlo.ttc", "DejaVuSans.ttf"]);

        let excl = base.join("Menlo.ttc");
        let found = discover_fallbacks(std::slice::from_ref(&base), Some(&excl));
        assert_eq!(found.len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_dirs_are_ignored() {
        assert!(discover_fallbacks(&[PathBuf::from("/nonexistent/rift/fonts")], None).is_empty());
    }

    #[test]
    fn placeholder_is_hollow_and_nonblank() {
        let b = placeholder_box(16, 20);
        assert_eq!(b.len(), 16 * 20);
        assert!(b.iter().any(|&v| v > 0));
        assert_eq!(b[10 * 16 + 8], 0); // interior empty
    }

    #[test]
    fn width_classification() {
        assert!(is_wide('中'));
        assert!(is_wide('😀'));
        assert!(!is_wide('A'));
        assert!(looks_like_emoji('😀'));
        assert!(!looks_like_emoji('中'));
    }

    fn test_font() -> Option<&'static str> {
        [
            "/System/Library/Fonts/Menlo.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists())
    }

    #[test]
    fn font_dependent_rasterize() {
        let Some(path) = test_font() else {
            eprintln!("skipping: no system font");
            return;
        };
        let mut fm = FontManager::new(path, 16.0);
        let (cw, ch) = (fm.cell_width, fm.cell_height);
        assert!(fm.rasterize('A').iter().any(|&v| v > 0));
        assert_eq!(fm.rasterize('A').len(), cw * ch);
        // Wide bitmap has double width; never panics even with no CJK font
        // (placeholder box is drawn in that case).
        let w = fm.rasterize_wide('中');
        assert_eq!(w.len(), cw * 2 * ch);
        assert!(w.iter().any(|&v| v > 0));
        // Emoji are never blank.
        assert!(fm.rasterize_wide('😀').iter().any(|&v| v > 0));
    }

    /// fontdue merges Mac Roman cmap entries over Unicode for U+0080..=U+00FF;
    /// make sure Latin-1 glyphs come from the Unicode table (Menlo regression).
    #[test]
    fn latin1_glyphs_not_aliased_to_mac_roman() {
        let path = "/System/Library/Fonts/Menlo.ttc";
        if !Path::new(path).exists() {
            return;
        }
        let mut fm = FontManager::new(path, 16.0);
        let dot = fm.rasterize('\u{00B7}').to_vec();
        let sum = fm.rasterize('\u{2211}').to_vec();
        assert_ne!(dot, sum, "middle dot must not render as summation");
        let times = fm.rasterize('\u{00D7}').to_vec();
        let lozenge = fm.rasterize('\u{25CA}').to_vec();
        assert_ne!(times, lozenge, "multiply sign must not render as lozenge");
        // The middle dot is small: far less ink than the summation sign.
        let ink = |b: &[u8]| b.iter().filter(|&&v| v > 64).count();
        assert!(ink(&dot) * 3 < ink(&sum));
    }

    #[test]
    fn invalid_font_path_falls_back_gracefully() {
        let Some(_) = test_font() else {
            eprintln!("skipping: no system font");
            return;
        };
        let mut fm = FontManager::new("/nonexistent/rift/invalid_user_font.ttf", 16.0);
        assert!(fm.cell_width > 0 && fm.cell_height > 0);
        assert!(fm.rasterize('A').iter().any(|&v| v > 0));
    }

    #[test]
    fn two_gen_cache_bounds_size_and_promotes() {
        let mut c: TwoGenCache<u32, u32> = TwoGenCache::new(8);
        for i in 0..100 {
            c.insert(i, i * 10);
            assert!(c.len() <= 8, "cache exceeded cap: {}", c.len());
        }
        assert!(c.promote(&99));
        assert_eq!(*c.get_cur(&99), 990);
        assert!(!c.promote(&0));
        // Promote an entry from the old generation and verify it survives the next rotation.
        let old_key = *c.old.keys().next().unwrap();
        assert!(c.promote(&old_key));
        assert_eq!(*c.get_cur(&old_key), old_key * 10);
    }

    #[test]
    fn procedural_box_drawing_and_powerline_span_cell_seamlessly() {
        let (w, h) = (9usize, 18usize);
        // Horizontal line ─ spans every pixel from x=0 to x=w-1 without 1px seam.
        let hline = geometric_glyph('\u{2500}', w, h).expect("box horizontal");
        let cy = h / 2;
        assert!(hline[cy * w] == 255 && hline[cy * w + w - 1] == 255);
        // Full block █ fills every pixel.
        let full = geometric_glyph('\u{2588}', w, h).expect("full block");
        assert!(full.iter().all(|&v| v == 255));
        // Rounded corner ╭ and Powerline  produce non-empty anti-aliased bitmaps.
        let corner = geometric_glyph('\u{256D}', w, h).expect("rounded corner");
        assert!(corner.contains(&255));
        let pl = geometric_glyph('\u{E0B0}', w, h).expect("powerline");
        assert!(pl[0] > 0 && pl[(h / 2) * w] == 255 && pl[(h / 2) * w + w - 1] > 0);
        // Dotted underline phase-alignment never produces 2px clumps at cell boundary on odd cw=9.
        assert!(link_dot_on(0, 9));
        assert!(!link_dot_on(8, 9), "last pixel of odd cell must be off so next cell x=0 does not clump");
    }

    #[test]
    fn fallback_rank_includes_macos_hangul_and_windows_cjk() {
        assert!(fallback_rank("AppleSDGothicNeo.ttc").is_some());
        assert!(fallback_rank("Hiragino Sans.ttc").is_some());
        assert!(fallback_rank("msyh.ttc").is_some());
        assert!(fallback_rank("malgun.ttf").is_some());
        assert!(fallback_rank("seguisym.ttf").is_some());
    }

    #[test]
    fn font_size_clamps_extreme_and_non_finite_inputs() {
        let Some(path) = test_font() else { return };
        assert!((FontManager::new(path, f32::NAN).font_size() - 14.0).abs() < 1e-5);
        assert!((FontManager::new(path, f32::INFINITY).font_size() - 14.0).abs() < 1e-5);
        assert!((FontManager::new(path, -10.0).font_size() - 4.0).abs() < 1e-5);
        assert!((FontManager::new(path, 9999.0).font_size() - 256.0).abs() < 1e-5);
    }

    #[test]
    fn deco_metrics_handles_corrupt_bytes_and_clamps_thickness() {
        let dm = deco_metrics(&[], 0, 28.0, 20, 24, 12);
        assert!((1..=8).contains(&dm.ul_thick));
        assert!((1..=8).contains(&dm.strike_thick));
        assert!(dm.ul_top + dm.ul_thick <= 24);
        assert!(dm.strike_top + dm.strike_thick <= 24);

        let tiny = deco_metrics(&[0, 1, 2, 3], 3, 200.0, 1, 2, 1);
        assert!(tiny.ul_thick >= 1 && tiny.ul_thick <= 2);
        assert!(tiny.strike_thick >= 1 && tiny.strike_thick <= 2);
    }

    #[test]
    fn rasterize_gid_handles_invalid_slot_and_unmapped_gid() {
        let Some(path) = test_font() else { return };
        let mut fm = FontManager::new(path, 16.0);
        let uninit_slot = fm.rasterize_gid(3, 1, false, false);
        assert_eq!((uninit_slot.w, uninit_slot.h), (0, 0));
        let unmapped = fm.rasterize_gid(0, u16::MAX, false, false);
        assert!(unmapped.w <= 2080 && unmapped.h <= fm.cell_height);
    }
}

