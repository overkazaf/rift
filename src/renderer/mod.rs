pub mod font;
pub mod shape;
pub mod cells;
#[cfg(any(feature = "gpu", test))]
pub mod atlas;
#[cfg(feature = "gpu")]
pub mod gpu;
#[cfg(feature = "gpu")]
pub mod gpu_text;
#[cfg(all(test, feature = "gpu"))]
mod gpu_tests;

pub use cells::HlRect;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::time::{Duration, Instant};

use crate::config::{Rgb, Theme};
use crate::effects::ShaderPipeline;
use crate::window::PaneRect;
use crate::window::tab::{SplitBorder, SplitDir, BORDER};
use crate::terminal::{Cell, Color, ImageCell, Terminal, TermImage};
use crate::window::WindowManager;
use font::{Deco, FontManager};
use crate::terminal::grid::UnderlineStyle;

// ── Cheap hashing (FxHash-style) for damage tracking and the tile cache ──

#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

impl FxHasher {
    #[inline]
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 { self.0 }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes { self.add(b as u64); }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) { self.add(i as u64); }
    #[inline]
    fn write_u32(&mut self, i: u32) { self.add(i as u64); }
    #[inline]
    fn write_u64(&mut self, i: u64) { self.add(i); }
    #[inline]
    fn write_usize(&mut self, i: usize) { self.add(i as u64); }
}

type FxBuild = BuildHasherDefault<FxHasher>;

#[inline]
fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(FX_SEED)
}

#[inline]
fn color_bits(c: Color) -> u64 {
    match c {
        Color::Default => 0,
        Color::Indexed(i) => (1 << 24) | i as u64,
        Color::Rgb(r, g, b) => (2 << 24) | (r as u64) << 16 | (g as u64) << 8 | b as u64,
    }
}

#[inline]
fn rgb_bits(c: Rgb) -> u64 {
    (c.0 as u64) << 16 | (c.1 as u64) << 8 | c.2 as u64
}

/// Hash of everything that determines a cell's pixels (apart from cursor /
/// selection-like per-frame state, which is mixed in separately).
#[inline]
fn hash_cells(mut h: u64, cells: &[Cell], hover_link: u16) -> u64 {
    for cell in cells {
        h = mix(h, cell.c as u64 | (cell.attr_bits() as u64) << 32);
        h = mix(h, color_bits(cell.fg) << 32 | color_bits(cell.bg));
        // Interned (hyperlink, cluster extras, underline colour) id, and
        // whether this cell's link is the hovered one (draws an underline).
        let x = cell.extra_id();
        if x != 0 {
            let hov = (hover_link != 0 && cell.link() == hover_link) as u64;
            h = mix(h, 1 << 48 | (x as u64) << 24 | hov);
        }
    }
    h
}

// ── Pre-blended glyph tile cache ──

/// (glyph, fg pixel, underlying bg pixel, style/decoration bits) -> cw*ch
/// pre-blended pixels.
type TileKey = (char, u32, u32, u64);
type TileMap = HashMap<TileKey, Box<[u32]>, FxBuild>;

/// Max number of cached tiles (two generations of half this size each).
const TILE_CACHE_CAP: usize = 4096;

/// Two-generation (approximate LRU) tile cache: lookups promote from `old`
/// into `cur`; when `cur` fills up it becomes `old` and the previous `old`
/// (the least recently used half) is dropped.
#[derive(Default)]
struct TileCache {
    cur: TileMap,
    old: TileMap,
}

impl TileCache {
    fn clear(&mut self) {
        self.cur.clear();
        self.old.clear();
    }

    /// Ensure `key` is in `cur`; returns false if it must be built.
    #[inline]
    fn promote(&mut self, key: TileKey) -> bool {
        if self.cur.contains_key(&key) { return true; }
        if let Some(t) = self.old.remove(&key) {
            self.insert(key, t);
            return true;
        }
        false
    }

    fn insert(&mut self, key: TileKey, tile: Box<[u32]>) {
        if self.cur.len() >= TILE_CACHE_CAP / 2 {
            self.old = std::mem::take(&mut self.cur);
        }
        self.cur.insert(key, tile);
    }

    #[inline]
    fn get(&self, key: &TileKey) -> &[u32] {
        &self.cur[key]
    }
}

/// Decoration paint request for [`build_tile`]: shape, geometry, underline pixel.
type TileDeco<'a> = (&'a Deco, &'a font::DecoMetrics, u32);

fn build_tile(
    bitmap: &[u8], cw: usize, ch: usize, fg: Rgb, fg_px: u32, bg_px: u32, deco: Option<TileDeco>,
) -> Box<[u32]> {
    let n = cw * ch;
    let mut tile = vec![bg_px; n];
    for (i, t) in tile.iter_mut().enumerate() {
        let coverage = bitmap.get(i).copied().unwrap_or(0) as u32;
        if coverage == 0 { continue; }
        *t = if coverage >= 250 { fg_px } else { blend(fg, bg_px, coverage) };
    }
    if let Some((d, m, ul_px)) = deco {
        font::paint_decor(&mut tile, cw, 0, 0, cw, ch, d, m, fg_px, ul_px);
    }
    tile.into_boxed_slice()
}

/// Decorations (underline shape, strikethrough, overline) of a cell.
#[inline]
fn cell_deco(cell: &Cell) -> Deco {
    Deco { ul: cell.ul_style(), strike: cell.strikethrough(), over: cell.overline() }
}

#[inline]
fn blit_tile(buffer: &mut [u32], buf_width: usize, x0: usize, y0: usize, cw: usize, ch: usize, tile: &[u32]) {
    for cy in 0..ch {
        let o = (y0 + cy) * buf_width + x0;
        buffer[o..o + cw].copy_from_slice(&tile[cy * cw..cy * cw + cw]);
    }
}

// ── Opt-in frame profiler (RIFT_PROFILE=1) ──

#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
pub enum Phase { Pty = 0, Render = 1, Overlays = 2, Present = 3, GpuInst = 4, GpuUi = 5 }

const PHASE_NAMES: [&str; 6] = ["pty", "render_tabbed", "overlays", "present", "gpu_inst", "gpu_ui"];
const PROFILE_REPORT_FRAMES: u32 = 120;

#[derive(Default)]
pub struct Profiler {
    sum: [Duration; 6],
    max: [Duration; 6],
    cnt: [u32; 6],
    frames: u32,
}

impl Profiler {
    fn add(&mut self, phase: Phase, d: Duration) {
        let i = phase as usize;
        self.sum[i] += d;
        self.max[i] = self.max[i].max(d);
        self.cnt[i] += 1;
    }

    fn frame_end(&mut self) {
        self.frames += 1;
        if self.frames < PROFILE_REPORT_FRAMES { return; }
        let mut line = format!("[rift-profile] {} frames:", self.frames);
        for (i, name) in PHASE_NAMES.iter().enumerate() {
            if self.cnt[i] == 0 && i >= 4 { continue; }
            let n = self.cnt[i].max(1) as f64;
            line.push_str(&format!(
                " | {} avg {:.2} max {:.2} ms (n={})",
                name,
                self.sum[i].as_secs_f64() * 1000.0 / n,
                self.max[i].as_secs_f64() * 1000.0,
                self.cnt[i],
            ));
        }
        eprintln!("{line}");
        *self = Self::default();
    }
}

/// Zero-spawn frame copy (`memcpy` is SIMD-vectorized and avoids OS thread
/// creation overhead on every frame).
#[inline]
fn copy_frame(dst: &mut [u32], src: &[u32]) {
    dst.copy_from_slice(src);
}

/// Borrowed (or secret-masked) view of visible terminal rows without allocating
/// in the common live-screen (non-scrolled, non-folded, unmasked) case.
pub(super) enum VisibleRows<'a> {
    Slice(&'a [Vec<Cell>]),
    Vec(Vec<&'a Vec<Cell>>),
    Masked(Vec<std::borrow::Cow<'a, [Cell]>>),
}

impl<'a> VisibleRows<'a> {
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Slice(s) => s.len(),
            Self::Vec(v) => v.len(),
            Self::Masked(v) => v.len(),
        }
    }

    #[inline]
    pub fn row(&self, i: usize) -> &[Cell] {
        match self {
            Self::Slice(s) => &s[i],
            Self::Vec(v) => v[i],
            Self::Masked(v) => v[i].as_ref(),
        }
    }

    #[inline]
    pub fn get(&self, i: usize) -> Option<&[Cell]> {
        match self {
            Self::Slice(s) => s.get(i).map(Vec::as_slice),
            Self::Vec(v) => v.get(i).map(|r| r.as_slice()),
            Self::Masked(v) => v.get(i).map(AsRef::as_ref),
        }
    }
}

/// Apply live secret masking across visible rows, joining soft-wrapped rows so
/// multi-line secrets (long API keys, JWTs, credentials) are redacted cleanly.
/// Rows without detected secrets stay borrowed with zero cell allocations.
fn mask_visible_rows<'a>(visible: VisibleRows<'a>) -> VisibleRows<'a> {
    use std::borrow::Cow;
    let n = visible.len();
    let mut rows: Vec<&'a [Cell]> = Vec::with_capacity(n);
    match visible {
        VisibleRows::Slice(s) => rows.extend(s.iter().map(Vec::as_slice)),
        VisibleRows::Vec(v) => rows.extend(v.into_iter().map(Vec::as_slice)),
        VisibleRows::Masked(v) => return VisibleRows::Masked(v),
    }
    let mut out: Vec<Cow<'a, [Cell]>> = Vec::with_capacity(n);
    let mut r = 0;
    while r < n {
        let start = r;
        while r + 1 < n && rows[r].last().is_some_and(Cell::wrap) {
            r += 1;
        }
        let end = r;
        r += 1;

        if start == end {
            let cells = rows[start];
            let text = crate::terminal::grid::cells_text(cells);
            if text.trim().is_empty() {
                out.push(Cow::Borrowed(cells));
                continue;
            }
            let (redacted, count) = crate::tools::secret_mask::redact(&text);
            if count == 0 {
                out.push(Cow::Borrowed(cells));
            } else {
                out.push(Cow::Owned(fill_masked_row(cells, &redacted)));
            }
        } else {
            let mut joined = String::new();
            for row_cells in &rows[start..end] {
                for cell in *row_cells {
                    if cell.c != '\0' {
                        joined.push(cell.c);
                    }
                }
            }
            joined.push_str(&crate::terminal::grid::cells_text(rows[end]));
            if joined.trim().is_empty() {
                for row_cells in &rows[start..=end] {
                    out.push(Cow::Borrowed(*row_cells));
                }
                continue;
            }
            let (redacted, count) = crate::tools::secret_mask::redact(&joined);
            if count == 0 {
                for row_cells in &rows[start..=end] {
                    out.push(Cow::Borrowed(*row_cells));
                }
            } else {
                let mut chars = redacted.chars().peekable();
                for row_cells in &rows[start..=end] {
                    out.push(Cow::Owned(fill_masked_row_iter(row_cells, &mut chars)));
                }
            }
        }
    }
    VisibleRows::Masked(out)
}

fn fill_masked_row(cells: &[Cell], text: &str) -> Vec<Cell> {
    let mut chars = text.chars().peekable();
    fill_masked_row_iter(cells, &mut chars)
}

fn fill_masked_row_iter(cells: &[Cell], chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Vec<Cell> {
    use unicode_width::UnicodeWidthChar;
    let cols = cells.len();
    let mut out = Vec::with_capacity(cols);
    let mut col = 0usize;
    while col < cols {
        let Some(&ch) = chars.peek() else { break };
        let w = ch.width().unwrap_or(0);
        if w == 0 {
            chars.next();
            continue;
        }
        if w == 2 && col + 1 >= cols {
            // Wide char doesn't fit on the final column: leave spacer for next row.
            out.push(Cell::blank_with(cells[col].fg, cells[col].bg));
            col += 1;
            break;
        }
        chars.next();
        let template = cells[col];
        out.push(Cell::with_pen(ch, template.fg, template.bg, template.attr_bits(), 0));
        col += 1;
        if w == 2 {
            out.push(Cell::with_pen('\0', template.fg, template.bg, template.attr_bits(), 0));
            col += 1;
        }
    }
    while col < cols {
        out.push(Cell::blank_with(cells[col].fg, cells[col].bg));
        col += 1;
    }
    out
}

/// Detect whether `new_hashes` is a vertical scroll of `old_hashes` by `delta`
/// rows (`> 0` = scrolled up, `< 0` = scrolled down). Returns the shift that
/// maximizes matching rows when at least 2 rows match.
fn detect_scroll_shift(old: &[u64], new: &[u64]) -> Option<isize> {
    let n = new.len();
    if old.len() != n || n < 4 {
        return None;
    }
    let max_k = (n / 2).min(16);
    let mut best_delta = 0isize;
    let mut best_matches = 1usize;
    // Scroll up (+k): new[r] == old[r + k]
    for k in 1..=max_k {
        let mut m = 0usize;
        for r in 0..(n - k) {
            if new[r] == old[r + k] {
                m += 1;
            }
        }
        if m > best_matches {
            best_matches = m;
            best_delta = k as isize;
        }
    }
    // Scroll down (-k): new[r + k] == old[r]
    for k in 1..=max_k {
        let mut m = 0usize;
        for r in 0..(n - k) {
            if new[r + k] == old[r] {
                m += 1;
            }
        }
        if m > best_matches {
            best_matches = m;
            best_delta = -(k as isize);
        }
    }
    (best_delta != 0).then_some(best_delta)
}

/// Visual `(visible_rows, scrollback_rows, scroll_offset)` for `t`'s scrollbar,
/// collapsing folded command blocks into 1 placeholder row each.
pub(crate) fn scrollbar_metrics(t: &Terminal) -> (usize, usize, usize) {
    let folds = if t.is_alt_screen() || !t.blocks.osc_seen() {
        Vec::new()
    } else {
        crate::blocks_ui::view::folds_of(&t.blocks)
    };
    if folds.is_empty() {
        (t.rows, t.scrollback_len(), t.scroll_offset)
    } else {
        let raw_total = t.scrollback_len() + t.grid.len();
        let vis_rows = t.rows.min(t.grid.len());
        let vis_total = crate::blocks_ui::view::visual_total_rows(raw_total, &folds);
        let vis_sb = vis_total.saturating_sub(vis_rows);
        let vis_off = crate::blocks_ui::view::raw_to_visual_offset(raw_total, t.scroll_offset, &folds).min(vis_sb);
        (vis_rows, vis_sb, vis_off)
    }
}

const GID_CACHE_CAP: usize = 2048;

/// Marker for "no damage cache" (external buffers, tests): every row is dirty.
const NO_CACHE: usize = usize::MAX;

pub struct Renderer {
    pub font: FontManager,
    pub theme: Theme,
    pub shader: ShaderPipeline,
    pub opacity: f32,
    pub start_time: Instant,

    // ── Damage tracking state ──
    /// Persistent back buffer; the softbuffer buffer is not preserved between
    /// frames, so each frame we memcpy this into it and draw overlays on top.
    back: Vec<u32>,
    /// Signature of everything that forces a full redraw (size, theme, font
    /// metrics, layout, ...). A change invalidates all row hashes.
    frame_sig: u64,
    force_full: bool,
    /// True while the current frame is a full redraw (all rows dirty).
    full_frame: bool,
    tab_sig: u64,
    /// Signature of split chrome & scrollbar state (detects when the GPU UI
    /// layer needs repainting vs terminal-only frames).
    chrome_sig: u64,
    /// True when the CPU UI layer (tab bar, overlays, borders, scrollbar,
    /// Kitty images) needs repainting & upload on the GPU path.
    ui_dirty: bool,
    /// Per pane (index within the active tab) -> per visible row hash.
    pane_rows: HashMap<usize, Vec<u64>>,
    /// Per pane -> pure row hashes used for vertical scroll-shift reuse.
    pane_base_rows: HashMap<usize, Vec<u64>>,
    cur_pane: usize,
    /// View row holding the live cursor in the pane being rendered (differs
    /// from `cursor_row` when collapsed blocks shift rows).
    view_cursor_row: usize,
    /// Output of the last `render_pane_inner`: which rows were repainted.
    dirty_rows: Vec<bool>,
    tiles: TileCache,
    /// Draw bold text with the bright palette variant (config `bold_is_bright`).
    bold_is_bright: bool,
    /// Whether Bar/Underline cursors blink at ~2Hz (when `false`, they stay visible).
    cursor_blink: bool,
    /// Seconds offset into `start_time` where the blink cycle last reset (on typing).
    blink_phase_offset: f32,
    /// Whether the host window currently has OS focus (unfocused renders a hollow block outline).
    window_focused: bool,
    /// Explicit display DPI scale factor (falls back to `tab_bar_pad / 16.0` when unset).
    scale_factor: Option<f32>,
    /// Extended tab-bar hover including overflow scroll chevrons.
    pub tab_bar_hover: Option<crate::ui::tabbar::TabBarHit>,
    /// Live secret redaction on rendered terminal rows (toggled by `Cmd+Shift+M`).
    secret_mask: bool,
    /// DECSCNM state of the pane being rendered (swaps default fg/bg).
    scr_reverse: bool,
    /// Link id hovered in the pane being rendered (0 = none).
    cur_hover_link: u16,
    /// OSC 4 palette overrides of the pane being rendered (empty = none).
    pal_over: Vec<Option<Rgb>>,
    /// Hovered cell for OSC 8 link underlines: (pane index, view row, col).
    pub link_hover: Option<(usize, usize, usize)>,
    /// Hover / drag / scrollbar state for the software-drawn chrome; set by
    /// the app right before each frame.
    pub chrome: crate::ui::tabbar::ChromeUi,
    /// Horizontal tab-bar scroll offset when tabs overflow `MIN_TAB_COLS`.
    pub tab_scroll: usize,
    /// Extra vertical padding added to `cell_height()` for the tab bar (scaled for DPI).
    pub tab_bar_pad: usize,
    pub prof: Option<Profiler>,
    /// Shaping engine and cache for programming ligatures.
    shaper: shape::Shaper,
    /// Shape runs of cells for ligatures / contextual alternates.
    ligatures: bool,
    /// GPU text renderer state (None = CPU rendering).
    #[cfg(feature = "gpu")]
    pub gpu: Option<Box<gpu_text::GpuText>>,
    /// GPU text temporarily off: the CPU renders terminal text this frame
    /// (a full-window dim backdrop must also dim the text underneath).
    #[cfg(feature = "gpu")]
    gpu_suspended: bool,
    /// Another frame is needed right away (GPU atlas had to be recycled).
    #[cfg(feature = "gpu")]
    redraw_requested: bool,
    /// Highlighted ranges (search matches) for the GPU path; they also
    /// break ligature runs on both CPU and GPU paths.
    hl_pane: usize,
    hl_rows: HashMap<usize, Vec<HlRect>>,
    hl_hash: HashMap<usize, u64>,
    /// Glyph bitmaps of shaped (ligature) glyphs for the CPU path (bounded LRU).
    gid_cache: font::TwoGenCache<(usize, u16, u8), font::GidBitmap>,
    /// Reusable per-row scratch buffers (zero heap allocations per dirty row).
    scratch: cells::RowScratch,
    /// Text selection painted *behind* the glyphs of pane `sel_pane` (cell
    /// background pass, both CPU and GPU paths). Set by the app each frame.
    sel: Option<crate::window::Selection>,
    sel_pane: usize,
    /// Effective selection background (theme-derived, dimmed while unfocused).
    sel_bg: Rgb,
    /// Selected columns `c0..c1` per view row of the pane being rendered.
    sel_spans: Vec<Option<(usize, usize)>>,
}

/// How far unfocused panes are blended toward the background (0.0..1.0).
const UNFOCUSED_DIM: f32 = 0.28;
/// How far the selection background fades toward the theme background while
/// the window is unfocused (still visible, clearly inactive).
const UNFOCUSED_SELECTION_FADE: f32 = 0.5;

/// Luminance-aware SGR dim: blends foreground toward background so dim text
/// looks muted in BOTH dark and light themes.
#[inline]
pub(super) fn dim_rgb(fg: Rgb, bg: Rgb) -> Rgb {
    crate::config::mix_rgb(fg, bg, 0.45)
}

/// Mouse / zoom state the split chrome needs, passed in from the app.
#[derive(Clone, Copy, Debug, Default)]
pub struct SplitUiState {
    pub hover_pane: Option<usize>,
    pub hover_border: Option<usize>,
    pub dragging_border: Option<usize>,
    pub zoomed: bool,
}

impl Renderer {
    pub fn new(font_path: &str, font_size: f32, theme: Theme) -> Self {
        log::info!("Renderer: font_size={font_size}px, font_path={font_path}");
        Self {
            font: FontManager::new(font_path, font_size),
            theme,
            shader: ShaderPipeline::new(),
            opacity: 1.0,
            start_time: Instant::now(),
            back: Vec::new(),
            frame_sig: 0,
            force_full: true,
            full_frame: true,
            tab_sig: 0,
            chrome_sig: 0,
            ui_dirty: true,
            pane_rows: HashMap::new(),
            pane_base_rows: HashMap::new(),
            cur_pane: NO_CACHE,
            view_cursor_row: 0,
            dirty_rows: Vec::new(),
            tiles: TileCache::default(),
            bold_is_bright: false,
            cursor_blink: true,
            blink_phase_offset: 0.0,
            window_focused: true,
            scale_factor: None,
            tab_bar_hover: None,
            secret_mask: false,
            scr_reverse: false,
            cur_hover_link: 0,
            pal_over: Vec::new(),
            link_hover: None,
            chrome: Default::default(),
            tab_scroll: 0,
            tab_bar_pad: 16,
            prof: if std::env::var("RIFT_PROFILE").is_ok_and(|v| v == "1") {
                Some(Profiler::default())
            } else {
                None
            },
            shaper: shape::Shaper::new(),
            ligatures: false,
            #[cfg(feature = "gpu")]
            gpu: None,
            #[cfg(feature = "gpu")]
            gpu_suspended: false,
            #[cfg(feature = "gpu")]
            redraw_requested: false,
            hl_pane: usize::MAX,
            hl_rows: HashMap::new(),
            hl_hash: HashMap::new(),
            gid_cache: font::TwoGenCache::new(GID_CACHE_CAP),
            scratch: cells::RowScratch::default(),
            sel: None,
            sel_pane: usize::MAX,
            sel_bg: (0, 0, 0),
            sel_spans: Vec::new(),
        }
    }

    pub fn reinit_font(&mut self, font_path: &str, font_size: f32) {
        log::info!("Reinit font: {font_size}px (scaled for display)");
        self.font = FontManager::new(font_path, font_size);
        self.shaper.clear();
        self.gid_cache.clear();
        #[cfg(feature = "gpu")]
        if let Some(g) = &mut self.gpu {
            g.atlas.clear();
            g.color_atlas.clear();
        }
        self.invalidate();
    }

    /// Re-initialize the font only when the resolved path or pixel size
    /// actually changed (eliminates redundant font reloads during startup).
    pub fn reinit_font_if_needed(&mut self, font_path: &str, font_size: f32) -> bool {
        let clamped = if font_size.is_finite() {
            font_size.clamp(4.0, 256.0)
        } else {
            14.0
        };
        if self.font.primary_path() == std::path::Path::new(font_path)
            && (self.font.font_size() - clamped).abs() < 0.01
        {
            return false;
        }
        self.reinit_font(font_path, clamped);
        true
    }

    /// Replace the highlight set (search matches) of `pane`.
    /// Rows are repainted only if their highlights changed (and on the CPU
    /// path when ligatures are enabled so ligatures split across matches).
    #[allow(dead_code)]
    pub fn set_highlights(&mut self, pane: usize, rects: Vec<HlRect>) {
        self.hl_pane = pane;
        self.hl_rows.clear();
        self.hl_hash.clear();
        for r in rects {
            let h = self.hl_hash.entry(r.row).or_insert(0x4c1);
            *h = mix(*h, (r.c0 as u64) << 32 | r.c1 as u64);
            *h = mix(*h, u32::from_le_bytes(r.rgba) as u64);
            self.hl_rows.entry(r.row).or_default().push(r);
        }
    }

    /// Hash of the highlights on `row` of the pane being rendered (0 = none).
    #[inline]
    pub(super) fn hl_row_hash(&self, row: usize) -> u64 {
        if self.cur_pane != self.hl_pane {
            return 0;
        }
        self.hl_hash.get(&row).copied().unwrap_or(0)
    }

    /// Whether the CPU UI layer (tab bar, overlays, split chrome, scrollbar,
    /// Kitty images) needs repainting & upload on the GPU path.
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub fn ui_dirty(&self) -> bool {
        self.ui_dirty
    }

    /// Force the next GPU frame to repaint & upload the CPU UI layer.
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub fn mark_ui_dirty(&mut self) {
        self.ui_dirty = true;
    }

    /// Enable / disable cursor blinking (when `false`, Bar and Underline cursors
    /// stay continuously visible instead of getting stuck off on an odd phase).
    pub fn set_cursor_blink(&mut self, blink: bool) {
        self.cursor_blink = blink;
    }

    #[allow(dead_code)]
    pub fn cursor_blink(&self) -> bool {
        self.cursor_blink
    }

    /// Reset the cursor blink phase to "on" (call on keystrokes so the cursor
    /// never blinks off mid-typing).
    pub fn reset_cursor_blink(&mut self) {
        self.blink_phase_offset = self.start_time.elapsed().as_secs_f32();
    }

    /// Current 2Hz blink phase and next toggle instant, synchronized with
    /// [`reset_cursor_blink`](Self::reset_cursor_blink).
    pub fn blink_phase_and_next(&self) -> (u32, Instant) {
        let elapsed = (self.start_time.elapsed().as_secs_f32() - self.blink_phase_offset).max(0.0);
        let phase = (elapsed * 2.0) as u32;
        let next = self.start_time + Duration::from_secs_f32(self.blink_phase_offset + (phase + 1) as f32 / 2.0);
        (phase, next)
    }

    /// Inform the renderer whether the window currently has OS focus (unfocused
    /// windows render a hollow block outline instead of a solid cursor).
    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    #[allow(dead_code)]
    pub fn window_focused(&self) -> bool {
        self.window_focused
    }

    /// Set the display DPI scale factor (scales cursor thickness, split border
    /// width, tab corner radius, scrollbar & badge geometry).
    pub fn set_scale_factor(&mut self, scale: f32) {
        let clamped = scale.clamp(1.0, 4.0);
        if self.scale_factor.is_none_or(|prev| (prev - clamped).abs() > 0.01) {
            self.scale_factor = Some(clamped);
            self.ui_dirty = true;
        }
    }

    /// Active DPI scale factor (explicit `set_scale_factor`, else inferred from `tab_bar_pad`).
    #[inline]
    pub fn effective_scale(&self) -> f32 {
        self.scale_factor
            .unwrap_or_else(|| (self.tab_bar_pad as f32 / 16.0).clamp(1.0, 4.0))
    }

    /// Set extended tab-bar hover state including overflow scroll chevrons.
    pub fn set_tab_bar_hover(&mut self, hover: Option<crate::ui::tabbar::TabBarHit>) {
        if self.tab_bar_hover != hover {
            self.tab_bar_hover = hover;
            self.ui_dirty = true;
        }
    }

    /// Enable / disable live secret masking on rendered terminal rows.
    pub fn set_secret_mask(&mut self, on: bool) {
        if self.secret_mask != on {
            self.secret_mask = on;
            self.invalidate();
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn secret_mask(&self) -> bool {
        self.secret_mask
    }

    /// Enable / disable ligature shaping (config `font_ligatures`).
    pub fn set_ligatures(&mut self, on: bool) {
        if self.ligatures != on {
            self.ligatures = on;
            self.invalidate();
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ligatures(&self) -> bool { self.ligatures }

    /// Selection to paint in pane `pane` this frame (`None` = no selection).
    /// Selected cells get the theme selection background behind full-contrast
    /// glyphs; only rows whose highlighted span changed are repainted. While
    /// the window is unfocused the selection is dimmed instead of hidden.
    pub fn set_selection(&mut self, pane: usize, sel: Option<&crate::window::Selection>, focused: bool) {
        self.sel = sel.filter(|s| s.active).copied();
        self.sel_pane = pane;
        self.window_focused = focused;
        let bg = self.theme.selection_bg();
        self.sel_bg = if focused { bg } else { crate::config::mix_rgb(bg, self.theme.bg, UNFOCUSED_SELECTION_FADE) };
    }

    /// Selected columns of view `row` in the pane being rendered.
    #[inline]
    pub(super) fn sel_span(&self, row: usize) -> Option<(usize, usize)> {
        self.sel_spans.get(row).copied().flatten()
    }

    /// Drop all cached pixels/hashes; the next frame is a full redraw.
    pub fn invalidate(&mut self) {
        self.force_full = true;
        self.ui_dirty = true;
        self.tiles.clear();
    }

    /// Layout-level invalidation (dock toggled, window / pane geometry
    /// changed): the back buffer, every row hash and the tab-bar cache are
    /// dropped so nothing drawn for the old layout can survive. Glyph tiles
    /// stay (they do not depend on geometry).
    pub fn invalidate_all(&mut self) {
        self.force_full = true;
        self.ui_dirty = true;
        self.back.clear();
        self.pane_rows.clear();
        self.pane_base_rows.clear();
        self.frame_sig = u64::MAX;
        self.tab_sig = u64::MAX;
        self.chrome_sig = u64::MAX;
    }

    /// Record a profiling sample (no-op unless RIFT_PROFILE=1).
    #[inline]
    pub fn prof_add(&mut self, phase: Phase, d: Duration) {
        if let Some(p) = &mut self.prof { p.add(phase, d); }
    }

    /// Mark the end of a presented frame (prints a report every 120 frames).
    pub fn prof_frame_end(&mut self) {
        if let Some(p) = &mut self.prof { p.frame_end(); }
    }

    pub fn cell_width(&self) -> usize { self.font.cell_width }
    pub fn cell_height(&self) -> usize { self.font.cell_height }

    #[allow(dead_code)]
    pub fn render_tabbed(
        &mut self,
        wm: &WindowManager,
        content_area: PaneRect,
        buffer: &mut [u32],
        width: u32,
        height: u32,
        blocks: &crate::tools::blocks::BlockManager,
    ) {
        self.render_tabbed_with_cmd(wm, content_area, buffer, width, height, false, blocks, SplitUiState::default());
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_frame_sigs(
        &self,
        wm: &WindowManager,
        content_area: PaneRect,
        layouts: &[(usize, PaneRect, bool)],
        w: usize,
        h: usize,
        n: usize,
        cmd_held: bool,
        split_ui: SplitUiState,
    ) -> (u64, u64, u64) {
        let tabs = wm.tab_bar_info();
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let mut sig = mix(0, w as u64);
        sig = mix(sig, h as u64);
        sig = mix(sig, n as u64);
        sig = mix(sig, cw as u64);
        sig = mix(sig, ch as u64);
        sig = mix(sig, cmd_held as u64);
        sig = mix(sig, self.effective_scale().to_bits() as u64);
        sig = mix(sig, rgb_bits(self.theme.fg));
        sig = mix(sig, rgb_bits(self.theme.bg));
        sig = mix(sig, rgb_bits(self.theme.cursor));
        for c in self.theme.palette { sig = mix(sig, rgb_bits(c)); }
        for v in [content_area.x, content_area.y, content_area.width, content_area.height] {
            sig = mix(sig, v as u64);
        }
        for (idx, rect, is_active) in layouts {
            for v in [*idx, rect.x, rect.y, rect.width, rect.height, *is_active as usize] {
                sig = mix(sig, v as u64);
            }
        }
        let mut tsig = mix(sig, tabs.len() as u64);
        for (title, active) in &tabs {
            for b in title.bytes() { tsig = mix(tsig, b as u64); }
            tsig = mix(tsig, *active as u64 + 0x100);
        }
        tsig = mix(tsig, self.chrome.tab_sig());
        let hover_ext = match self.tab_bar_hover {
            None => 0u64,
            Some(crate::ui::tabbar::TabBarHit::Tab(i)) => 10 + i as u64 * 4,
            Some(crate::ui::tabbar::TabBarHit::Close(i)) => 11 + i as u64 * 4,
            Some(crate::ui::tabbar::TabBarHit::Plus) => 1,
            Some(crate::ui::tabbar::TabBarHit::ScrollLeft) => 2,
            Some(crate::ui::tabbar::TabBarHit::ScrollRight) => 3,
        };
        tsig = mix(tsig, hover_ext);
        tsig = mix(tsig, self.tab_scroll as u64);
        tsig = mix(tsig, self.tab_bar_pad as u64);

        let mut csig = mix(sig, split_ui.zoomed as u64);
        csig = mix(csig, split_ui.hover_pane.map_or(u64::MAX, |v| v as u64));
        csig = mix(csig, split_ui.hover_border.map_or(u64::MAX, |v| v as u64));
        csig = mix(csig, split_ui.dragging_border.map_or(u64::MAX, |v| v as u64));
        // Include scrollback indicator state of every visible pane so scrolling
        // (`0 -> 7 -> 0`), digit narrowing (`[100/200] -> [9/200]`), or switching
        // tabs always refreshes the transient overlay pill without touching `self.back`.
        let active_tab = wm.active_tab();
        for (idx, _, _) in layouts {
            if let Some(pane) = active_tab.pane(*idx) {
                let t = &pane.terminal;
                if t.is_scrolled_back() {
                    csig = mix(csig, 0x5c01_0000 | (*idx as u64));
                    csig = mix(csig, t.scroll_offset as u64);
                    csig = mix(csig, t.scrollback_len() as u64);
                }
            }
        }
        if let Some(bar) = self.chrome.scrollbar {
            csig = mix(csig, bar.pane as u64);
            csig = mix(csig, bar.alpha as u64);
            csig = mix(csig, bar.emphasized as u64);
            if let Some(pane) = active_tab.pane(bar.pane) {
                let (vis_rows, vis_sb, vis_off) = scrollbar_metrics(&pane.terminal);
                csig = mix(csig, vis_rows as u64);
                csig = mix(csig, vis_off as u64);
                csig = mix(csig, vis_sb as u64);
            }
        }
        (sig, tsig, csig)
    }

    /// GPU terminal-only fast path: when GPU text is active and neither the
    /// layout, tab bar, split chrome, scrollbar, nor Kitty images changed (and
    /// the caller has no dirty UI overlays), updates ONLY the GPU instance
    /// slots and returns `false` — skipping `copy_frame` and `GpuCore::sync_ui`
    /// completely (zero CPU framebuffer touch / upload).
    ///
    /// Returns `true` when the CPU UI layer must be rendered and uploaded via
    /// [`Self::render_tabbed_with_cmd`].
    #[cfg(feature = "gpu")]
    pub fn render_terminal_only(
        &mut self,
        wm: &WindowManager,
        content_area: PaneRect,
        width: u32,
        height: u32,
        cmd_held: bool,
        split_ui: SplitUiState,
    ) -> bool {
        if !self.gpu_text_active() {
            return true;
        }
        let w = width as usize;
        let h = height as usize;
        let n = w * h;
        let layouts = wm.pane_layouts(content_area);
        let slots = wm.active_tab().layouts(content_area);
        let active_tab = wm.active_tab();
        let (sig, tsig, csig) = self.compute_frame_sigs(wm, content_area, &layouts, w, h, n, cmd_held, split_ui);

        // Include `g.pane_had_images(*idx)` so deleting Kitty placements forces a UI
        // clear pass instead of leaving deleted images ghosted in `self.back`/`ui_tex`.
        let any_images = layouts.iter().any(|(idx, _, _)| {
            self.gpu.as_ref().is_some_and(|g| g.pane_had_images(*idx))
                || active_tab.pane(*idx).is_some_and(|p| p.terminal.image_store.has_placements())
        });
        let full = self.force_full || self.back.len() != n || sig != self.frame_sig;
        if full || self.ui_dirty || tsig != self.tab_sig || csig != self.chrome_sig || any_images {
            self.ui_dirty = true;
            return true;
        }

        let t_start = Instant::now();
        self.full_frame = false;
        if let Some(g) = &mut self.gpu {
            g.atlas.begin_frame();
            g.color_atlas.begin_frame();
        }
        for (idx, rect, is_active) in layouts.iter() {
            if let Some(pane) = active_tab.pane(*idx) {
                self.cur_pane = *idx;
                self.render_pane_core(&pane.terminal, None, w, h, *rect, *is_active, cmd_held);
            }
        }
        self.cur_pane = NO_CACHE;
        self.gpu_frame_tail(&layouts, &slots, wm, split_ui.hover_pane);
        if self.gpu.as_mut().is_some_and(|g| g.take_stale()) {
            // Atlas evicted / starved or slot capacity grew mid-frame: immediately
            // fall through to `render_tabbed_with_cmd` on THIS frame so we never
            // present a corrupted/truncated 1-frame flash.
            self.force_full = true;
            self.ui_dirty = true;
            self.prof_add(Phase::Render, t_start.elapsed());
            return true;
        }
        self.prof_add(Phase::Render, t_start.elapsed());
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_tabbed_with_cmd(
        &mut self,
        wm: &WindowManager,
        content_area: PaneRect,
        buffer: &mut [u32],
        width: u32,
        height: u32,
        cmd_held: bool,
        _blocks: &crate::tools::blocks::BlockManager, // block chrome is an overlay: see blocks_ui::draw
        split_ui: SplitUiState,
    ) {
        let t_start = Instant::now();
        let w = width as usize;
        let h = height as usize;
        let n = buffer.len();

        let bg = pack(self.theme.bg.0, self.theme.bg.1, self.theme.bg.2);
        // The pane area starts below the tab bar plus the window padding.
        let tab_bar_h = (self.font.cell_height + self.tab_bar_pad).min(content_area.y);

        // Text rects (divider inset applied) and the raw split slots they sit
        // in: dimming and divider tints cover the whole slot.
        let layouts = wm.pane_layouts(content_area);
        let slots = wm.active_tab().layouts(content_area);
        let active_tab = wm.active_tab();

        // Everything that forces a full repaint is folded into one signature.
        let cw = self.font.cell_width;
        #[cfg(feature = "gpu")]
        let ch = self.font.cell_height;
        let (sig, tsig, csig) = self.compute_frame_sigs(wm, content_area, &layouts, w, h, n, cmd_held, split_ui);

        // Effects (GPU shader, or the cheap CPU fallback) post-process the
        // output copy only; the back buffer stays unshaded, so damage
        // tracking keeps working with an effect active.
        let full = self.force_full
            || self.back.len() != n
            || sig != self.frame_sig;
        self.force_full = false;
        self.frame_sig = sig;
        self.chrome_sig = csig;
        self.full_frame = full;

        #[cfg(feature = "gpu")]
        let gpu_on = self.gpu_text_active();
        #[cfg(not(feature = "gpu"))]
        let _gpu_on = false;

        let mut back = std::mem::take(&mut self.back);
        if full {
            back.clear();
            back.resize(n, bg);
            self.pane_rows.clear();
            self.pane_base_rows.clear();
            #[cfg(feature = "gpu")]
            if let (true, Some(g)) = (gpu_on, &mut self.gpu) {
                // GPU text: pane areas are transparent in the UI layer and
                // every pane row gets an instance slot.
                let key = gpu_text::KEY | bg;
                for (_, rect, _) in layouts.iter() {
                    let x1 = rect.right().min(w);
                    for y in rect.y..rect.bottom().min(h) {
                        if x1 > rect.x { back[y * w + rect.x..y * w + x1].fill(key); }
                    }
                }
                let panes: Vec<(usize, PaneRect)> = layouts.iter().map(|(i, r, _)| (*i, *r)).collect();
                g.begin_rebuild();
                g.layout(&panes, cw, ch);
            }
        }
        #[cfg(feature = "gpu")]
        if let (true, Some(g)) = (gpu_on, &mut self.gpu) {
            g.atlas.begin_frame();
            g.color_atlas.begin_frame();
        }

        for (idx, rect, is_active) in layouts.iter() {
            if let Some(pane) = active_tab.pane(*idx) {
                let terminal = &pane.terminal;
                self.cur_pane = *idx;
                self.render_pane_core(terminal, Some(&mut back), w, h, *rect, *is_active, cmd_held);
            }
        }
        self.cur_pane = NO_CACHE;

        // If GPU atlas evicted/starved or row slot capacity grew mid-frame,
        // perform ONE synchronous full rebuild right now before presenting
        // (eliminates 1-frame corrupted/missing/truncated glyph flashes).
        #[cfg(feature = "gpu")]
        if gpu_on && self.gpu.as_mut().is_some_and(|g| g.take_stale()) {
            self.pane_rows.clear();
            self.pane_base_rows.clear();
            self.full_frame = true;
            if let Some(g) = &mut self.gpu {
                let key = gpu_text::KEY | bg;
                for (_, rect, _) in layouts.iter() {
                    let x1 = rect.right().min(w);
                    for y in rect.y..rect.bottom().min(h) {
                        if x1 > rect.x { back[y * w + rect.x..y * w + x1].fill(key); }
                    }
                }
                let panes: Vec<(usize, PaneRect)> = layouts.iter().map(|(i, r, _)| (*i, *r)).collect();
                g.begin_rebuild();
                g.layout(&panes, cw, ch);
                g.atlas.begin_frame();
                g.color_atlas.begin_frame();
            }
            for (idx, rect, is_active) in layouts.iter() {
                if let Some(pane) = active_tab.pane(*idx) {
                    self.cur_pane = *idx;
                    self.render_pane_core(&pane.terminal, Some(&mut back), w, h, *rect, *is_active, cmd_held);
                }
            }
            self.cur_pane = NO_CACHE;
            if self.gpu.as_mut().is_some_and(|g| g.take_stale()) {
                // Retry cap reached (e.g. genuinely unplaceable frame): defer to next frame.
                self.force_full = true;
                self.redraw_requested = true;
            }
        }

        // Tab bar rendered LAST so it's always on top of pane content
        if full || tsig != self.tab_sig {
            self.render_tab_bar(wm, &mut back, w, tab_bar_h);
            self.tab_sig = tsig;
        }

        // The softbuffer buffer is not preserved between frames: copy our
        // persistent frame into it (cheap memcpy), overlays go on top of that.
        copy_frame(buffer, &back);
        self.back = back;
        self.ui_dirty = false;

        #[cfg(feature = "gpu")]
        if gpu_on {
            self.gpu_frame_tail(&layouts, &slots, wm, split_ui.hover_pane);
        }

        // Transient scrollback `[offset/total]` indicator pills: painted strictly
        // on the transient output `buffer` (NEVER into persistent `self.back`),
        // eliminating GPU ghosting on `7 -> 0` or tab switches.
        for (idx, rect, _) in layouts.iter() {
            if let Some(pane) = active_tab.pane(*idx) {
                let t = &pane.terminal;
                if t.is_scrolled_back() {
                    let label = format!("[{}/{}]", t.scroll_offset, t.scrollback_len());
                    self.draw_scrollback_indicator(buffer, w, h, *rect, &label);
                }
            }
        }

        // Split chrome is composited onto the output buffer (never the
        // persistent back buffer) so dimming cannot compound across frames.
        // Works on BOTH CPU and GPU (dims Kitty images & chrome consistently).
        if layouts.len() > 1 {
            let borders = active_tab.split_borders(content_area);
            self.dim_unfocused_panes(&slots, buffer, w, h, split_ui.hover_pane);
            self.render_pane_borders(&slots, &borders, buffer, w, h, &split_ui);
        } else if split_ui.zoomed {
            if let Some((idx, rect, _)) = layouts.first() {
                let scrolled = active_tab.pane(*idx).is_some_and(|p| p.terminal.is_scrolled_back());
                self.draw_zoom_badge(buffer, w, h, *rect, scrolled);
            }
        }

        // Overlay scrollbar: output buffer only, so the damage-tracked back
        // buffer never sees it.
        if let Some(bar) = self.chrome.scrollbar {
            if let (Some((_, rect, _)), Some(pane)) =
                (layouts.iter().find(|(i, _, _)| *i == bar.pane), active_tab.pane(bar.pane))
            {
                let t = &pane.terminal;
                if !t.is_alt_screen() {
                    let scale = self.effective_scale();
                    let (vis_rows, vis_sb, vis_off) = scrollbar_metrics(t);
                    if let Some(th) = crate::ui::scrollbar::thumb_scaled(rect.height, vis_rows, vis_sb, vis_off, scale) {
                        crate::ui::scrollbar::draw_scaled(buffer, w, *rect, cw, th, bar.alpha, bar.emphasized, self.theme.fg, scale);
                    }
                }
            }
        }

        let elapsed = self.start_time.elapsed().as_secs_f32();
        self.shader.apply(buffer, width, height, elapsed);
        self.prof_add(Phase::Render, t_start.elapsed());
    }

    /// Effect to hand to the GPU pipeline this frame (None = passthrough).
    #[cfg(feature = "gpu")]
    pub fn active_effect(&self) -> Option<crate::effects::ActiveEffect> {
        self.shader.kind().map(|kind| crate::effects::ActiveEffect {
            kind,
            intensity: self.shader.intensity(),
            bg: self.theme.bg,
            accent: self.theme.accent(),
        })
    }

    fn render_tab_bar(
        &mut self,
        wm: &WindowManager,
        buffer: &mut [u32],
        buf_width: usize,
        bar_height: usize,
    ) {
        use crate::ui::tabbar::{self, TabBarHit, TabHit};
        if bar_height == 0 { return; }

        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let scale = self.effective_scale();
        let tk = crate::ui::kit::Tokens::with_scale(&self.theme, cw.max(1), ch.max(1), scale);
        let dark = crate::ui::kit::luminance(self.theme.bg) < 0.4;

        // Luminance-aware titlebar surface (noticeably distinct from terminal bg in both dark & light themes).
        let bar_bg = if dark {
            darken(self.theme.bg, 26)
        } else {
            crate::config::mix_rgb(self.theme.bg, (0, 0, 0), 0.08)
        };
        let bar_bg_px = pack_rgb(bar_bg);

        for y in 0..bar_height {
            let off = y * buf_width;
            let end = (off + buf_width).min(buffer.len());
            buffer[off..end].fill(bar_bg_px);
        }

        let tabs = wm.tab_bar_info();
        let text_y = (bar_height.saturating_sub(ch)) / 2;
        let buf_height = buffer.len() / buf_width.max(1);

        let active_text = self.theme.fg;
        let inactive_text = crate::config::mix_rgb(self.theme.fg, bar_bg, 0.48);

        // Active tab = terminal bg (content flows into the tab)
        let active_bg = self.theme.bg;
        let hover_bg = crate::config::mix_rgb(bar_bg, self.theme.fg, 0.09);
        let drag_bg = crate::config::mix_rgb(bar_bg, self.theme.fg, 0.16);
        let close_hot_bg = crate::config::mix_rgb(bar_bg, self.theme.fg, 0.22);
        let hover_px = pack_rgb(hover_bg);

        let tab_count = tabs.len().max(1);
        let mcp_reserve = tabbar::mcp_reserve_width(self.chrome.mcp_clients, cw);
        let vp = tabbar::layout_scrolled_with_reserve(
            buf_width, tab_count, bar_height, mcp_reserve, cw, self.tab_scroll,
        );
        let show_close = tab_count > 1;
        let close_w = cw * 2;
        let hover = self.chrome.tab_hover;
        let ext_hover = self.tab_bar_hover;

        // Find active tab index for separator logic
        let active_idx = tabs.iter().position(|(_, a)| *a);

        // Overflow scroll chevrons when tabs exceed MIN_TAB_COLS (with hover pill)
        if let Some((a0, a1)) = vp.left_arrow {
            let hot = ext_hover == Some(TabBarHit::ScrollLeft);
            if hot {
                let s = (ch + 2).min(a1.saturating_sub(a0)).min(bar_height);
                let bx = a0 + (a1 - a0).saturating_sub(s) / 2;
                let by = bar_height.saturating_sub(s) / 2;
                crate::ui::fill_rect(buffer, buf_width, bx, by, s, s, hover_px);
            }
            let gx = a0 + (a1 - a0).saturating_sub(cw) / 2;
            tabbar::draw_text(
                buffer, buf_width, buf_height, &mut self.font, "\u{2039}", gx, text_y, a1,
                if hot { tk.accent } else { active_text },
            );
        }
        if let Some((a0, a1)) = vp.right_arrow {
            let hot = ext_hover == Some(TabBarHit::ScrollRight);
            if hot {
                let s = (ch + 2).min(a1.saturating_sub(a0)).min(bar_height);
                let bx = a0 + (a1 - a0).saturating_sub(s) / 2;
                let by = bar_height.saturating_sub(s) / 2;
                crate::ui::fill_rect(buffer, buf_width, bx, by, s, s, hover_px);
            }
            let gx = a0 + (a1 - a0).saturating_sub(cw) / 2;
            tabbar::draw_text(
                buffer, buf_width, buf_height, &mut self.font, "\u{203a}", gx, text_y, a1,
                if hot { tk.accent } else { active_text },
            );
        }

        for &(i, (x0, x1)) in &vp.tabs {
            let Some((title, is_active)) = tabs.get(i) else { continue };
            if x0 >= buf_width { break; }
            let hovered = hover.and_then(|h| h.tab()) == Some(i)
                || matches!(ext_hover, Some(TabBarHit::Tab(j) | TabBarHit::Close(j)) if j == i);
            let dragging = self.chrome.dragging_tab == Some(i);

            if *is_active {
                fill_tab_shape(buffer, buf_width, x0, x1, bar_height, active_bg, scale);
            } else if dragging {
                fill_tab_shape(buffer, buf_width, x0, x1, bar_height, drag_bg, scale);
            } else if hovered {
                fill_tab_shape(buffer, buf_width, x0, x1, bar_height, hover_bg, scale);
            }

            // Title centered, measured in terminal cells (CJK = 2 cells), ellipsized on overflow.
            let text_color = if *is_active || hovered { active_text } else { inactive_text };
            let reserve = if show_close { 4 } else { 2 };
            let max_cols = ((x1 - x0) / cw.max(1)).saturating_sub(reserve);
            let (title_str, cols) = tabbar::fit_title_ellipsized(title, max_cols);
            let text_x = x0 + ((x1 - x0).saturating_sub(cols * cw)) / 2;
            tabbar::draw_text(buffer, buf_width, buf_height, &mut self.font, &title_str, text_x, text_y, x1, text_color);

            // Close button, only while the tab is hovered.
            if show_close && hovered {
                let (c0, c1) = tabbar::close_zone((x0, x1), close_w);
                let close_hot = hover == Some(TabHit::Close(i)) || ext_hover == Some(TabBarHit::Close(i));
                if close_hot {
                    let s = (ch + 2).min(c1 - c0).min(bar_height);
                    let bx = c0 + (c1 - c0).saturating_sub(s) / 2;
                    let by = bar_height.saturating_sub(s) / 2;
                    crate::ui::fill_rect(buffer, buf_width, bx, by, s, s, pack_rgb(close_hot_bg));
                }
                let gx = c0 + (c1 - c0).saturating_sub(cw) / 2;
                let color = if close_hot { active_text } else { crate::config::mix_rgb(self.theme.fg, bar_bg, 0.35) };
                tabbar::draw_text(buffer, buf_width, buf_height, &mut self.font, "\u{00d7}", gx, text_y, c1, color);
            }
        }

        // "+" new-tab button
        {
            let (p0, p1) = vp.plus;
            let hot = hover == Some(TabHit::Plus) || ext_hover == Some(TabBarHit::Plus);
            let s = (ch + 2).min(p1.saturating_sub(p0)).min(bar_height);
            let bx = p0 + (p1 - p0).saturating_sub(s) / 2;
            let by = bar_height.saturating_sub(s) / 2;
            if hot {
                crate::ui::fill_rect(buffer, buf_width, bx, by, s, s, hover_px);
            }
            let gx = p0 + (p1 - p0).saturating_sub(cw) / 2;
            let color = if hot { active_text } else { inactive_text };
            tabbar::draw_text(buffer, buf_width, buf_height, &mut self.font, "+", gx, text_y, p1, color);
        }

        // MCP indicator: space is reserved to the right of "+" via `layout_scrolled_with_reserve`.
        if self.chrome.mcp_clients > 0 && mcp_reserve > 0 {
            let label = crate::mcp::overlay::indicator(self.chrome.mcp_clients as usize);
            let pill_w = (tabbar::text_cols(&label) + 2) * cw;
            let x0 = buf_width.saturating_sub(pill_w + cw / 2);
            if x0 >= vp.plus.1 + (cw / 4) && x0 + pill_w <= buf_width {
                let h = (ch + 2).min(bar_height);
                let y0 = bar_height.saturating_sub(h) / 2;
                crate::ui::fill_rect(buffer, buf_width, x0, y0, pill_w, h, pack_rgb(tk.elevated));
                tabbar::draw_text(buffer, buf_width, buf_height, &mut self.font, &label, x0 + cw, text_y, x0 + pill_w, tk.accent);
            }
        }

        // Bottom border: 1px line under inactive regions only
        let sep_px = pack_rgb(tk.border);
        let sep_y = bar_height.saturating_sub(1);
        let margin = (4.0 * scale).round() as usize;
        let (ax0, ax1) = active_idx
            .and_then(|ai| vp.tabs.iter().find(|&&(idx, _)| idx == ai).map(|&(_, slot)| slot))
            .map_or((0, 0), |(x0, x1)| (x0 + margin, x1.saturating_sub(margin)));
        if ax0 > 0 {
            let off = sep_y * buf_width;
            let end = (off + ax0).min(buffer.len());
            if off < buffer.len() { buffer[off..end].fill(sep_px); }
        }
        if ax1 < buf_width {
            let off = sep_y * buf_width + ax1;
            let end = (sep_y * buf_width + buf_width).min(buffer.len());
            if off < end { buffer[off..end].fill(sep_px); }
        }
    }

    #[allow(dead_code)]
    fn render_pane(
        &mut self,
        terminal: &Terminal,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        is_active: bool,
    ) {
        self.render_pane_inner(terminal, buffer, buf_width, buf_height, rect, is_active, false)
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn render_pane_with_cmd(
        &mut self,
        terminal: &Terminal,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        is_active: bool,
        cmd_held: bool,
    ) {
        self.render_pane_inner(terminal, buffer, buf_width, buf_height, rect, is_active, cmd_held)
    }

    /// Render one pane into `buffer`, repainting only rows whose content hash
    /// changed since the previous frame (`self.cur_pane` selects the hash
    /// cache slot; `NO_CACHE` or a full frame repaints every row). The
    /// repainted rows are reported in `self.dirty_rows`.
    ///
    /// The caller guarantees that for non-dirty rows `buffer` still holds the
    /// pixels produced for the identical hash last time (the persistent back
    /// buffer), and that anything affecting all rows (theme, font metrics,
    /// layout, Cmd state) is covered by the frame signature.
    #[allow(clippy::too_many_arguments)]
    fn render_pane_inner(
        &mut self,
        terminal: &Terminal,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        is_active: bool,
        cmd_held: bool,
    ) {
        self.render_pane_core(terminal, Some(buffer), buf_width, buf_height, rect, is_active, cmd_held);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pane_core(
        &mut self,
        terminal: &Terminal,
        mut buffer: Option<&mut [u32]>,
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        is_active: bool,
        cmd_held: bool,
    ) {
        let ch = self.font.cell_height;
        self.set_screen_state(terminal);

        // Collapsed command blocks change which lines are shown (see
        // blocks_ui::view); otherwise borrow `terminal.grid` directly when
        // live (zero Vec allocation) or slice scrollback when scrolled back.
        let folded = crate::blocks_ui::view::folded_view(terminal);
        let visible = match &folded {
            Some(f) => VisibleRows::Vec(f.cell_rows(terminal)),
            None if !terminal.is_scrolled_back() => VisibleRows::Slice(terminal.grid.as_slice()),
            None => VisibleRows::Vec(terminal.visible_rows()),
        };
        let visible = if self.secret_mask {
            mask_visible_rows(visible)
        } else {
            visible
        };
        self.view_cursor_row = match &folded {
            Some(f) => crate::blocks_ui::view::row_of_line(&f.rows, terminal.abs_cursor_line())
                .unwrap_or(usize::MAX),
            None => terminal.cursor_row,
        };
        let view_cursor_row = self.view_cursor_row;
        // Cursor blink: Bar and Underline blink at ~2Hz when `cursor_blink` is enabled
        // and the window is focused; Block (or unfocused hollow outline, or blink disabled)
        // stays continuously visible.
        let elapsed = (self.start_time.elapsed().as_secs_f32() - self.blink_phase_offset).max(0.0);
        let cursor_blink_on = if !self.cursor_blink || !self.window_focused {
            true
        } else {
            match terminal.cursor_style {
                crate::terminal::CursorStyle::Block => true,
                _ => ((elapsed * 2.0) as u32).is_multiple_of(2),
            }
        };
        let show_cursor = is_active && terminal.cursor_visible && !terminal.is_scrolled_back() && cursor_blink_on;
        // Kitty graphics placements are absolute grid coordinates that don't
        // track scrollback (see terminal::images module docs), so only blit
        // them while looking at the live screen.
        let images_visible = !terminal.is_scrolled_back() && folded.is_none();
        let has_images = images_visible && terminal.image_store.has_placements();

        // OSC 8 link under the pointer (underlined while hovered).
        let hover_link: u16 = match self.link_hover {
            Some((pane, r, c)) if pane == self.cur_pane => visible.get(r).map_or(0, |cells| {
                match cells.get(c) {
                    Some(cell) if cell.c == '\0' && c > 0 => cells[c - 1].link(),
                    Some(cell) => cell.link(),
                    None => 0,
                }
            }),
            _ => 0,
        };
        self.cur_hover_link = hover_link;
        // Screen-wide state that recolors every cell: DECSCNM + palette overrides.
        let screen_sig = terminal.reverse_screen as u64 | (terminal.palette_gen as u64) << 1;

        // ── Damage detection: hash every visible row ──
        let key = self.cur_pane;
        let use_cache = key != NO_CACHE && !self.full_frame;
        let old_hashes = if use_cache { self.pane_rows.remove(&key).unwrap_or_default() } else { Vec::new() };
        let old_base = if use_cache { self.pane_base_rows.remove(&key).unwrap_or_default() } else { Vec::new() };
        let nrows = visible.len();
        let mut new_hashes: Vec<u64> = Vec::with_capacity(nrows);
        let mut new_base: Vec<u64> = Vec::with_capacity(nrows);
        let mut dirty = std::mem::take(&mut self.dirty_rows);
        dirty.clear();
        // Selection spans of this pane (the visual shape, see `Selection::row_span`),
        // including highlighting spanned `ViewRow::Folded` placeholder rows.
        self.sel_spans.clear();
        if let Some(sel) = self.sel.filter(|_| self.sel_pane == self.cur_pane) {
            let view = crate::blocks_ui::view::pane_view(terminal);
            let ((sr, _), (er, _)) = sel.normalized();
            for row in 0..nrows {
                let cells = visible.row(row);
                let span = match view.get(row).copied() {
                    Some(crate::blocks_ui::view::ViewRow::Line(abs)) => {
                        sel.row_span(abs, cells, terminal.cols)
                    }
                    Some(crate::blocks_ui::view::ViewRow::Folded { start, hidden, .. }) => {
                        let fold_end = start.saturating_add(hidden).saturating_sub(1);
                        if sr <= fold_end && er >= start {
                            let used = cells
                                .iter()
                                .rposition(|c| c.c != ' ' && c.c != '\0')
                                .map_or(0, |i| i + 1);
                            (used > 0).then_some((0, used.min(terminal.cols)))
                        } else {
                            None
                        }
                    }
                    None => None,
                };
                self.sel_spans.push(span);
            }
        }
        #[cfg(feature = "gpu")]
        let gpu_paint = self.gpu_text_on();
        #[cfg(not(feature = "gpu"))]
        let gpu_paint = false;

        #[cfg(feature = "gpu")]
        let had_gpu_images = gpu_paint
            && self.gpu.as_ref().is_some_and(|g| g.pane_had_images(key));
        #[cfg(not(feature = "gpu"))]
        let had_gpu_images = false;

        let sel_bits = rgb_bits(self.sel_bg);
        for row in 0..nrows {
            let cells = visible.row(row);
            let mut base_h = hash_cells(mix(mix(0, cells.len() as u64), screen_sig), cells, hover_link);
            if let Some((c0, c1)) = self.sel_span(row) {
                base_h = mix(mix(base_h, 0x5e1 << 52 | (c0 as u64) << 26 | c1 as u64), sel_bits);
            }
            if show_cursor && row == view_cursor_row {
                base_h = mix(
                    base_h,
                    1 << 40
                        | (terminal.cursor_col as u64) << 8
                        | (self.window_focused as u64) << 7
                        | terminal.cursor_style as u64,
                );
            }
            if has_images {
                for col in 0..cells.len() {
                    if let Some(ic) = terminal.image_store.get_cell(row, col) {
                        base_h = mix(base_h, ic.image_id as u64 | (ic.offset_x as u64) << 32);
                        base_h = mix(base_h, ic.offset_y as u64 | (col as u64) << 32);
                        if let Some(img) = terminal.image_store.get_image(ic.image_id) {
                            base_h = mix(base_h, img.data.as_ptr() as u64);
                            base_h = mix(base_h, (img.width as u64) << 32 | img.height as u64);
                            base_h = mix(base_h, img.data.len() as u64);
                            if let Some(p) = &img.placement {
                                base_h = mix(base_h, (p.cell_rows as u64) << 32 | p.cell_cols as u64);
                            }
                        }
                    }
                }
            }
            if gpu_paint || self.ligatures {
                let hl = self.hl_row_hash(row);
                if hl != 0 {
                    base_h = mix(base_h, hl);
                }
            }
            let mut h = base_h;
            // Edge rows may carry pane-border pixels that interior rows don't.
            if row == 0 || row + 1 == nrows { h = mix(h, 0xed9e + row.min(1) as u64); }
            dirty.push(old_hashes.get(row) != Some(&h));
            new_hashes.push(h);
            new_base.push(base_h);
        }

        // ── Vertical scroll-shift reuse (CPU `copy_within` / GPU `RowSlot` shift) ──
        // Because the scrollback indicator is rendered strictly onto the transient
        // output buffer (never into `self.back`), every unchanged row is safe to shift.
        if use_cache && !has_images && !had_gpu_images && old_base.len() == nrows && nrows >= 4 {
            let unshifted_clean = dirty.iter().filter(|d| !**d).count();
            if unshifted_clean < nrows {
                if let Some(delta) = detect_scroll_shift(&old_base, &new_base) {
                    let k = delta.unsigned_abs();
                    let mut keep_mask = vec![false; nrows];
                    let mut shifted_clean = 0usize;
                    if delta > 0 {
                        for r in 0..(nrows - k) {
                            let src = r + k;
                            if new_base[r] == old_base[src] {
                                keep_mask[r] = true;
                                shifted_clean += 1;
                            }
                        }
                    } else {
                        for (r, &old) in old_base.iter().enumerate().take(nrows - k) {
                            let dst = r + k;
                            if new_base[dst] == old {
                                keep_mask[dst] = true;
                                shifted_clean += 1;
                            }
                        }
                    }
                    if shifted_clean > unshifted_clean {
                        let applied = if gpu_paint {
                            #[cfg(feature = "gpu")]
                            {
                                let dy_px = -(delta as f32) * ch as f32;
                                self.gpu.as_mut().is_some_and(|g| g.shift_pane_rows(key, nrows, delta, dy_px, &keep_mask))
                            }
                            #[cfg(not(feature = "gpu"))]
                            {
                                false
                            }
                        } else if let Some(buf) = buffer.as_deref_mut() {
                            let x1 = (rect.x + rect.width).min(buf_width);
                            let copy_w = x1.saturating_sub(rect.x);
                            let max_y = rect.bottom().min(buf_height);
                            if copy_w > 0 && rect.y + nrows * ch <= max_y {
                                if delta > 0 {
                                    for (r, &kept) in keep_mask.iter().enumerate().take(nrows - k) {
                                        if !kept { continue; }
                                        let src_y = rect.y + (r + k) * ch;
                                        let dst_y = rect.y + r * ch;
                                        for cy in 0..ch {
                                            let s = (src_y + cy) * buf_width + rect.x;
                                            let d = (dst_y + cy) * buf_width + rect.x;
                                            buf.copy_within(s..s + copy_w, d);
                                        }
                                    }
                                } else {
                                    for r in (0..(nrows - k)).rev() {
                                        let dst_r = r + k;
                                        if !keep_mask[dst_r] { continue; }
                                        let src_y = rect.y + r * ch;
                                        let dst_y = rect.y + dst_r * ch;
                                        for cy in 0..ch {
                                            let s = (src_y + cy) * buf_width + rect.x;
                                            let d = (dst_y + cy) * buf_width + rect.x;
                                            buf.copy_within(s..s + copy_w, d);
                                        }
                                    }
                                }
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if applied {
                            for (d, &kept) in dirty.iter_mut().zip(&keep_mask) {
                                *d = !kept;
                            }
                        }
                    }
                }
            }
        }

        #[cfg(feature = "gpu")]
        if gpu_paint {
            self.gpu_paint_pane(
                terminal, &visible, &dirty, old_hashes.len(), buffer.as_deref_mut(), buf_width, buf_height,
                rect, show_cursor, images_visible, cmd_held,
            );
        }

        if !gpu_paint {
            if let Some(buf) = buffer {
                for (row, &is_dirty) in dirty.iter().enumerate().take(nrows) {
                    if !is_dirty { continue; }
                    let cells = visible.row(row);
                    let mut url_ranges = std::mem::take(&mut self.scratch.url_ranges);
                    url_ranges.clear();
                    if cmd_held {
                        let line: String = cells.iter().map(|c| c.c).collect();
                        url_ranges.extend(
                            crate::tools::url_detect::detect_urls(&line)
                                .into_iter()
                                .map(|(start, end, _)| (start, end)),
                        );
                    }
                    self.render_row(
                        terminal, row, cells, buf, buf_width, buf_height, rect,
                        show_cursor, images_visible, &url_ranges, cmd_held,
                    );
                    self.scratch.url_ranges = url_ranges;
                }

                // Rows that existed last frame but are gone now (short scrollback view)
                // plus any sub-cell bottom margin strip (keeps DECSCNM parity with GPU).
                let dbg = self.def_bg();
                let bg_px = pack(dbg.0, dbg.1, dbg.2);
                let x1 = (rect.x + rect.width).min(buf_width);
                if x1 > rect.x {
                    for row in nrows..old_hashes.len() {
                        let y0 = rect.y + row * ch;
                        if y0 + ch > rect.y + rect.height || y0 + ch > buf_height { continue; }
                        for cy in 0..ch {
                            let o = (y0 + cy) * buf_width;
                            buf[o + rect.x..o + x1].fill(bg_px);
                        }
                    }
                    let used = (rect.height / ch.max(1)) * ch;
                    if used < rect.height {
                        let y_start = rect.y + used;
                        let y_end = rect.bottom().min(buf_height);
                        for y in y_start..y_end {
                            let o = y * buf_width;
                            buf[o + rect.x..o + x1].fill(bg_px);
                        }
                    }
                }
            }
        }

        if key != NO_CACHE {
            self.pane_rows.insert(key, new_hashes);
            self.pane_base_rows.insert(key, new_base);
        }
        self.dirty_rows = dirty;
        self.sel_spans.clear();
        self.clear_screen_state();
    }

    /// Repaint a single terminal row: clear its band to the theme bg, then
    /// draw every cell (glyphs through the pre-blended tile cache).
    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &mut self,
        terminal: &Terminal,
        row: usize,
        cells: &[Cell],
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        show_cursor: bool,
        images_visible: bool,
        url_ranges: &[(usize, usize)],
        url_cmd: bool,
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let y0 = rect.y + row * ch;
        if y0 + ch > rect.y + rect.height || y0 + ch > buf_height { return; }

        // Row band background: always clear the full pane width so toggling
        // DECSCNM on->off clears the right sub-cell margin cleanly.
        let dbg = self.def_bg();
        let theme_bg_px = pack(dbg.0, dbg.1, dbg.2);
        let rect_right = (rect.x + rect.width).min(buf_width);
        if rect_right > rect.x {
            for cy in 0..ch {
                let o = (y0 + cy) * buf_width;
                buffer[o + rect.x..o + rect_right].fill(theme_bg_px);
            }
        }

        // Ligatures / contextual alternates: runs of plain cells are shaped;
        // cells that belong to a shaped glyph skip their own glyph here and
        // the shaped glyphs are blended on top after the row.
        let sel_span = self.sel_span(row);
        let sel_bg = self.sel_bg;
        let mut lig_cds = std::mem::take(&mut self.scratch.cds);
        let mut covered = std::mem::take(&mut self.scratch.covered);
        let mut shaped = std::mem::take(&mut self.scratch.shaped);
        let mut brk = std::mem::take(&mut self.scratch.brk);
        let mut text = std::mem::take(&mut self.scratch.text);
        covered.clear();
        shaped.clear();
        if self.ligatures {
            self.resolve_row_cells_into(
                terminal, row, cells, rect, buf_width, show_cursor, images_visible, url_ranges,
                None, &mut lig_cds,
            );
            covered.resize(lig_cds.len(), false);
            self.find_ligatures_into(cells, &lig_cds, row, &mut covered, &mut shaped, &mut brk, &mut text);
        }

        for (col, cell) in cells.iter().enumerate() {
            let x0 = rect.x + col * cw;
            if x0 + cw > rect_right { continue; }

            // Kitty graphics: if this cell is covered by a placed image,
            // blit the corresponding slice of pixels and skip normal
            // glyph/background rendering for it entirely — mirrors how
            // real terminals leave blanks in the text grid under an
            // image placement.
            if images_visible {
                if let Some(ic) = terminal.image_store.get_cell(row, col) {
                    if let Some(img) = terminal.image_store.get_image(ic.image_id) {
                        blit_image_cell(buffer, buf_width, buf_height, img, ic, x0, y0, cw, ch);
                    }
                    continue;
                }
            }

            let (mut fg, mut bg) = (
                self.resolve_fg(cell),
                self.resolve(cell.bg, false),
            );
            if cell.reverse() { std::mem::swap(&mut fg, &mut bg); }
            if cell.dim() {
                fg = dim_rgb(fg, bg);
            }
            // Selection: its background behind the glyph, text kept readable.
            let selected = sel_span.is_some_and(|(a, b)| col >= a && col < b);
            if selected {
                bg = sel_bg;
                fg = self.theme.selection_text(fg, sel_bg);
            }
            let fill = cell.bg != Color::Default || cell.reverse() || selected;

            // Skip wide-char continuation placeholder
            if cell.c == '\0' { continue; }

            let is_url = !url_ranges.is_empty() && url_ranges.iter().any(|&(s, e)| col >= s && col < e);
            let is_cursor = show_cursor
                && row == self.view_cursor_row
                && col == terminal.cursor_col;
            let on_filled_block = is_cursor
                && self.window_focused
                && terminal.cursor_style == crate::terminal::CursorStyle::Block;
            if is_url && !on_filled_block && cell.c != ' ' && !cell.hidden() {
                fg = self.theme.cursor;
            }

            let style = font::style_bits(cell.bold(), cell.italic());
            let deco = if cell.hidden() { Deco::default() } else { cell_deco(cell) };
            let ul_rgb = match cell.underline_color() {
                Some(c) if deco.ul != UnderlineStyle::None => self.resolve(c, true),
                _ => fg,
            };

            let has_glyph = cell.c != ' ' && !cell.hidden() && !covered.get(col).copied().unwrap_or(false);
            let wide = has_glyph && font::is_wide(cell.c);

            if (has_glyph || deco.any()) && !wide && !is_cursor {
                // Fast path: one pre-blended (glyph, fg, bg) tile, copied row-wise.
                let under = if fill { bg } else { dbg };
                let fg_px = pack(fg.0, fg.1, fg.2);
                let bg_px = pack(under.0, under.1, under.2);
                let ul_px = pack(ul_rgb.0, ul_rgb.1, ul_rgb.2);
                let dbits = if deco.any() {
                    deco.bits() | (if deco.ul != UnderlineStyle::None { (ul_px as u64) << 8 } else { 0 })
                } else { 0 };
                let tkey = (if has_glyph { cell.c } else { ' ' }, fg_px, bg_px, dbits | (style as u64) << 40);
                if !self.tiles.promote(tkey) {
                    let dm = self.font.deco;
                    let bmp: &[u8] = if has_glyph { self.font.rasterize_styled(cell.c, style) } else { &[] };
                    let tile = build_tile(bmp, cw, ch, fg, fg_px, bg_px, deco.any().then_some((&deco, &dm, ul_px)));
                    self.tiles.insert(tkey, tile);
                }
                blit_tile(buffer, buf_width, x0, y0, cw, ch, self.tiles.get(&tkey));
            } else {
                self.draw_cell_slow(
                    cell, fg, bg, fill, is_cursor, wide, has_glyph, terminal.cursor_style,
                    style, deco, ul_rgb, buffer, buf_width, rect_right, x0, y0,
                );
            }

            // Combining marks from the cluster extras, overlaid on the base glyph.
            if cell.extra_id() != 0 && !cell.hidden() {
                let extra = cell.extra();
                let color = if on_filled_block { self.theme.bg } else { fg };
                self.overlay_marks(&extra, color, font::is_wide(cell.c), buffer, buf_width, rect_right, x0, y0);
            }

            // OSC 8 hyperlinks: dotted accent underline while Cmd is held
            // (all links) or when the pointer hovers the link.
            let link = cell.link();
            if link != 0 && (url_cmd || link == self.cur_hover_link) {
                let lw = (if font::is_wide(cell.c) { cw * 2 } else { cw }).min(rect_right.saturating_sub(x0));
                self.draw_link_underline(buffer, buf_width, buf_height, x0, y0, lw);
            }

            // Plain-text URL underline (wide-char width aware, clipped to pane right).
            if is_url && ch >= 2 {
                let uy = y0 + ch - 2;
                if uy < buf_height {
                    let accent = self.theme.cursor;
                    let ul_px = pack(accent.0, accent.1, accent.2);
                    let uw = (if font::is_wide(cell.c) { cw * 2 } else { cw }).min(rect_right.saturating_sub(x0));
                    for cx in 0..uw {
                        let idx = uy * buf_width + x0 + cx;
                        if idx < buffer.len() { buffer[idx] = ul_px; }
                    }
                }
            }
        }

        // Selection past the stored cells (trimmed scrollback rows).
        if let Some((x0, x1)) = self.sel_tail_px(row, cells.len(), rect, buf_width) {
            let px = pack_rgb(sel_bg);
            for cy in 0..ch {
                let o = (y0 + cy) * buf_width;
                buffer[o + x0..o + x1].fill(px);
            }
        }

        if !shaped.is_empty() {
            self.draw_shaped_cpu(buffer, buf_width, buf_height, rect, y0, &lig_cds, &shaped);
        }
        self.scratch.cds = lig_cds;
        self.scratch.covered = covered;
        self.scratch.shaped = shaped;
        self.scratch.brk = brk;
        self.scratch.text = text;
    }

    /// Pixel columns `x0..x1` of the selection on view `row` that lie past
    /// its `ncells` stored cells (trimmed scrollback rows), clipped to the pane.
    pub(super) fn sel_tail_px(&self, row: usize, ncells: usize, rect: PaneRect, buf_width: usize) -> Option<(usize, usize)> {
        let (c0, c1) = self.sel_span(row)?;
        let cw = self.font.cell_width;
        let max_col = rect.width / cw.max(1);
        let (c0, c1) = (c0.max(ncells), c1.min(max_col));
        let x1 = (rect.x + c1 * cw).min(buf_width);
        let x0 = rect.x + c0 * cw;
        (x1 > x0).then_some((x0, x1))
    }

    /// CPU path: blend shaped (ligature) glyphs over the finished row.
    #[allow(clippy::too_many_arguments)]
    fn draw_shaped_cpu(
        &mut self,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        y0: usize,
        cds: &[cells::Cd],
        shaped: &[(usize, font::ShapeFace, std::sync::Arc<shape::ShapedRun>)],
    ) {
        let right = (rect.x + rect.width).min(buf_width) as i32;
        let bottom = (y0 + self.font.cell_height).min(rect.bottom()).min(buf_height) as i32;
        for (start, face, run) in shaped {
            let synth = face.synth_bold as u8 | (face.synth_italic as u8) << 1;
            for sg in &run.glyphs {
                let Some(cd) = cds.get(start + sg.cell as usize) else { continue };
                let key = (face.slot, sg.gid, synth);
                if !self.gid_cache.promote(&key) {
                    let bmp = self.font.rasterize_gid(face.slot, sg.gid, face.synth_bold, face.synth_italic);
                    self.gid_cache.insert(key, bmp);
                }
                let bm = self.gid_cache.get_cur(&key);
                let ox = cd.x0 as i32 + sg.x_off as i32 + bm.x;
                let oy = y0 as i32 + sg.y_off as i32 + bm.y;
                let fg_px = pack(cd.text.0, cd.text.1, cd.text.2);
                for gy in 0..bm.h {
                    let py = oy + gy as i32;
                    if py < y0 as i32 || py >= bottom { continue; }
                    for gx in 0..bm.w {
                        let cov = bm.data[gy * bm.w + gx] as u32;
                        if cov == 0 { continue; }
                        let px = ox + gx as i32;
                        if px < rect.x as i32 || px >= right { continue; }
                        let idx = py as usize * buf_width + px as usize;
                        buffer[idx] = if cov >= 250 { fg_px } else { blend(cd.text, buffer[idx], cov) };
                    }
                }
            }
        }
    }

    /// Rasterize each combining mark in `extra` and blend it over the base
    /// glyph's cell box at (`x0`, `y0`), clipped to `rect_right`.
    #[allow(clippy::too_many_arguments)]
    fn overlay_marks(
        &mut self, extra: &str, color: Rgb, wide: bool,
        buffer: &mut [u32], buf_width: usize, rect_right: usize, x0: usize, y0: usize,
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let w = if wide { cw * 2 } else { cw };
        let max_cx = w.min(rect_right.min(buf_width).saturating_sub(x0));
        for m in extra.chars().filter(|&c| font::is_overlay_mark(c)) {
            let bmp = self.font.rasterize_mark(m, wide);
            for cy in 0..ch {
                for cx in 0..max_cx {
                    let cov = bmp[cy * w + cx] as u32;
                    if cov == 0 { continue; }
                    let idx = (y0 + cy) * buf_width + x0 + cx;
                    if idx < buffer.len() {
                        buffer[idx] = blend(color, buffer[idx], cov);
                    }
                }
            }
        }
    }

    /// Dotted underline in the accent color (hyperlink affordance), phase-aligned
    /// across cell boundaries.
    fn draw_link_underline(
        &self, buffer: &mut [u32], buf_width: usize, buf_height: usize,
        x0: usize, y0: usize, w: usize,
    ) {
        let uy = y0 + self.font.cell_height.saturating_sub(2);
        if uy >= buf_height { return; }
        let cw = self.font.cell_width;
        let a = self.theme.cursor;
        let px = pack(a.0, a.1, a.2);
        for cx in (0..w).filter(|&cx| font::link_dot_on(cx, cw)) {
            let idx = uy * buf_width + x0 + cx;
            if x0 + cx < buf_width && idx < buffer.len() { buffer[idx] = px; }
        }
    }

    /// Per-pixel blending path: cursor cells, wide glyphs, and cells without
    /// a glyph (background only). Clipped strictly to `rect_right`.
    #[allow(clippy::too_many_arguments)]
    fn draw_cell_slow(
        &mut self,
        cell: &Cell,
        fg: Rgb,
        bg: Rgb,
        fill: bool,
        is_cursor: bool,
        wide: bool,
        has_glyph: bool,
        cursor_style: crate::terminal::CursorStyle,
        style: u8,
        deco: Deco,
        ul_rgb: Rgb,
        buffer: &mut [u32],
        buf_width: usize,
        rect_right: usize,
        x0: usize,
        y0: usize,
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let max_w = rect_right.min(buf_width).saturating_sub(x0);
        if max_w == 0 {
            return;
        }
        let scale = self.effective_scale();
        let cur_t = (2.0 * scale).round().max(2.0) as usize;
        let hol_t = scale.round().max(1.0) as usize;
        let focused = self.window_focused;
        let hollow_cursor = is_cursor && !focused;
        let filled_block = is_cursor && focused && cursor_style == crate::terminal::CursorStyle::Block;

        // Determine cursor width (2 cells for wide chars), clipped to pane right.
        let cursor_w = (if is_cursor {
            use unicode_width::UnicodeWidthChar;
            cell.c.width().unwrap_or(1).max(1) * cw
        } else {
            cw
        })
        .min(max_w);

        // Background fill
        if fill || filled_block {
            let fill_rgb = if filled_block { self.theme.cursor } else { bg };
            let px = pack(fill_rgb.0, fill_rgb.1, fill_rgb.2);
            let fill_w = (if is_cursor { cursor_w } else if wide { cw * 2 } else { cw }).min(max_w);
            for cy in 0..ch {
                let offset = (y0 + cy) * buf_width + x0;
                if offset + fill_w <= buffer.len() {
                    buffer[offset..offset + fill_w].fill(px);
                }
            }
        }

        // Unfocused hollow block cursor outline
        if hollow_cursor && cursor_w > 0 {
            let px = pack(self.theme.cursor.0, self.theme.cursor.1, self.theme.cursor.2);
            let t = hol_t.min(cursor_w).min(ch);
            for cy in 0..t {
                let top_off = (y0 + cy) * buf_width + x0;
                if top_off + cursor_w <= buffer.len() {
                    buffer[top_off..top_off + cursor_w].fill(px);
                }
                let bot_off = (y0 + ch - 1 - cy) * buf_width + x0;
                if bot_off + cursor_w <= buffer.len() {
                    buffer[bot_off..bot_off + cursor_w].fill(px);
                }
            }
            for cy in t..ch.saturating_sub(t) {
                let left_off = (y0 + cy) * buf_width + x0;
                if left_off + t <= buffer.len() {
                    buffer[left_off..left_off + t].fill(px);
                }
                if cursor_w > t {
                    let right_off = (y0 + cy) * buf_width + x0 + cursor_w - t;
                    if right_off + t <= buffer.len() {
                        buffer[right_off..right_off + t].fill(px);
                    }
                }
            }
        }

        // Bar cursor (scaled thickness on left edge)
        if is_cursor && focused && cursor_style == crate::terminal::CursorStyle::Bar {
            let bar_px = pack(self.theme.cursor.0, self.theme.cursor.1, self.theme.cursor.2);
            let bw = cur_t.min(cursor_w);
            for cy in 0..ch {
                let offset = (y0 + cy) * buf_width + x0;
                if offset + bw <= buffer.len() {
                    buffer[offset..offset + bw].fill(bar_px);
                }
            }
        }

        // Underline cursor (scaled thickness at bottom edge, clipped to pane right)
        if is_cursor && focused && cursor_style == crate::terminal::CursorStyle::Underline {
            let ul_px = pack(self.theme.cursor.0, self.theme.cursor.1, self.theme.cursor.2);
            let h = cur_t.min(ch);
            for dy in 0..h {
                let uy = y0 + ch.saturating_sub(1 + dy);
                let offset = uy * buf_width + x0;
                if offset + cursor_w <= buffer.len() {
                    buffer[offset..offset + cursor_w].fill(ul_px);
                }
            }
        }

        if has_glyph {
            let text_color = if filled_block { self.theme.bg } else { fg };
            let fg_px = pack(text_color.0, text_color.1, text_color.2);
            let gw = if wide { cw * 2 } else { cw };
            let draw_w = gw.min(max_w);
            let bitmap = if wide { self.font.rasterize_wide_styled(cell.c, style) } else { self.font.rasterize_styled(cell.c, style) };
            for cy in 0..ch {
                let row_off = (y0 + cy) * buf_width + x0;
                let bmp_off = cy * gw;
                for cx in 0..draw_w {
                    let coverage = bitmap[bmp_off + cx] as u32;
                    if coverage == 0 { continue; }
                    let idx = row_off + cx;
                    if idx < buffer.len() {
                        buffer[idx] = if coverage >= 250 { fg_px } else {
                            blend(text_color, buffer[idx], coverage)
                        };
                    }
                }
            }
        }

        if deco.any() {
            let text_color = if filled_block { self.theme.bg } else { fg };
            let ul_c = if cell.underline_color().is_some() && !filled_block { ul_rgb } else { text_color };
            let w = (if wide { cw * 2 } else { cursor_w.max(cw) }).min(max_w);
            let dm = self.font.deco;
            font::paint_decor(
                buffer, buf_width, x0, y0, w, ch, &deco, &dm,
                pack(text_color.0, text_color.1, text_color.2), pack(ul_c.0, ul_c.1, ul_c.2),
            );
        }
    }

    /// Blend every unfocused pane toward the theme background so the active
    /// pane stands out. The hovered pane is dimmed half as much. Supports both
    /// opaque CPU pixels and translucent GPU UI-layer pixels (`UI_TRANSPARENT`),
    /// dimming Kitty images and pane content uniformly.
    fn dim_unfocused_panes(
        &self,
        layouts: &[(usize, PaneRect, bool)],
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        hover_pane: Option<usize>,
    ) {
        let bg_rgb = self.theme.bg;
        let bg = [bg_rgb.0 as i32, bg_rgb.1 as i32, bg_rgb.2 as i32];
        for (idx, rect, is_active) in layouts {
            if *is_active { continue; }
            let kf = if hover_pane == Some(*idx) { UNFOCUSED_DIM * 0.5 } else { UNFOCUSED_DIM };
            let k = (kf.clamp(0.0, 1.0) * 256.0) as i32;
            let a = ((k as f32 / 256.0) * 255.0).round() as u32;
            let x0 = rect.x.min(buf_width);
            let x1 = rect.right().min(buf_width);
            for y in rect.y..rect.bottom().min(buf_height) {
                let row = &mut buffer[y * buf_width + x0..y * buf_width + x1];
                for px in row.iter_mut() {
                    let p = *px;
                    if p >> 24 != 0 {
                        *px = crate::ui::blend_ui(p, bg_rgb, a);
                    } else {
                        let r = ((p >> 16) & 0xff) as i32;
                        let g = ((p >> 8) & 0xff) as i32;
                        let b = (p & 0xff) as i32;
                        let r = r + (((bg[0] - r) * k) >> 8);
                        let g = g + (((bg[1] - g) * k) >> 8);
                        let b = b + (((bg[2] - b) * k) >> 8);
                        *px = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                    }
                }
            }
        }
    }

    /// Ghostty-style dividers: luminance-aware muted by default, tinted with
    /// the cursor color where they touch the active pane, and highlighted in a
    /// second pass while hovered or dragged so T-junctions never notch them.
    fn render_pane_borders(
        &self,
        layouts: &[(usize, PaneRect, bool)],
        borders: &[SplitBorder],
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        ui: &SplitUiState,
    ) {
        let scale = self.effective_scale();
        let base_t = scale.round().max(1.0) as isize;
        let muted = crate::config::mix_rgb(self.theme.bg, self.theme.fg, 0.14);
        let muted_px = pack_rgb(muted);
        let tint_px = blend(self.theme.cursor, muted_px, 153); // cursor @ 60%
        let hot = self.theme.cursor;
        let hot_px = pack_rgb(hot);
        let active = layouts.iter().find(|l| l.2).map(|l| l.1);

        let is_hot = |i: usize| match ui.dragging_border {
            Some(d) => d == i,
            None => ui.hover_border == Some(i),
        };

        // Pass 1: non-hot borders; Pass 2: hot/dragged border on top (no T-junction notches).
        for pass_hot in [false, true] {
            for (i, b) in borders.iter().enumerate() {
                let hot_border = is_hot(i);
                if hot_border != pass_hot {
                    continue;
                }
                let horizontal = b.dir == SplitDir::Horizontal;
                let (span0, span1) = if horizontal {
                    (b.area.y, b.area.bottom())
                } else {
                    (b.area.x, b.area.right())
                };
                // Part of the divider that touches the active pane.
                let tinted = active.and_then(|a| {
                    let (touches, a0, a1) = if horizontal {
                        (a.right() == b.pos || a.x == b.pos + BORDER, a.y, a.bottom())
                    } else {
                        (a.bottom() == b.pos || a.y == b.pos + BORDER, a.x, a.right())
                    };
                    let (s, e) = (a0.max(span0), a1.min(span1));
                    (touches && s < e).then_some((s, e))
                });
                let at = |t: usize, off: isize| -> Option<usize> {
                    let across = b.pos.checked_add_signed(off)?;
                    let (x, y) = if horizontal { (across, t) } else { (t, across) };
                    (x < buf_width && y < buf_height).then(|| y * buf_width + x)
                };
                for t in span0..span1 {
                    if !hot_border {
                        let px = match tinted {
                            Some((s, e)) if t >= s && t < e => tint_px,
                            _ => muted_px,
                        };
                        for off in 0..base_t {
                            if let Some(idx) = at(t, off) { buffer[idx] = px; }
                        }
                    } else {
                        for off in 0..base_t {
                            if let Some(idx) = at(t, off) { buffer[idx] = hot_px; }
                        }
                        let glow = base_t;
                        for off in (-glow..0).chain(base_t..base_t + glow) {
                            if let Some(idx) = at(t, off) {
                                buffer[idx] = blend(hot, buffer[idx], 120);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Luminance-aware scrollback `[N/M]` pill drawn onto the transient output
    /// buffer (top-right of the scrolled pane).
    fn draw_scrollback_indicator(
        &mut self,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        label: &str,
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let scale = self.effective_scale();
        let tk = crate::ui::kit::Tokens::with_scale(&self.theme, cw.max(1), ch.max(1), scale);
        let pad_x = (6.0 * scale).round() as usize;
        let pad_y = (2.0 * scale).round() as usize;
        let margin = (6.0 * scale).round() as usize;
        let bw = label.chars().count() * cw + 2 * pad_x;
        let bh = ch + 2 * pad_y;
        if rect.width < bw + margin || rect.height < bh + margin {
            return;
        }
        let x = rect.right().saturating_sub(bw + margin);
        let y = rect.y + margin;
        let r = crate::ui::kit::Rect::new(x, y, bw, bh);
        let mut cx = crate::ui::kit::Ctx::new(buffer, buf_width, buf_height, &mut self.font, &tk);
        cx.fill_rrect(r, tk.radius_sm, tk.border_strong);
        cx.fill_rrect(r.inset(1, 1), tk.radius_sm.saturating_sub(1), tk.elevated);
        cx.text(x + pad_x, y + pad_y, label, tk.accent);
    }

    /// Unobtrusive top-right "ZOOM" pill on a zoomed pane (stays clear of
    /// bottom-right status bars and Change Review chips).
    fn draw_zoom_badge(
        &mut self,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        rect: PaneRect,
        has_scrollback_pill: bool,
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let scale = self.effective_scale();
        let tk = crate::ui::kit::Tokens::with_scale(&self.theme, cw.max(1), ch.max(1), scale);
        let label = "ZOOM";
        let pad_x = (6.0 * scale).round() as usize;
        let pad_y = (2.0 * scale).round() as usize;
        let margin = (6.0 * scale).round() as usize;
        let bw = label.len() * cw + 2 * pad_x;
        let bh = ch + 2 * pad_y;
        let y_off = if has_scrollback_pill { bh + margin } else { 0 };
        if rect.width < bw + 2 * margin || rect.height < bh + y_off + 2 * margin {
            return;
        }
        let x = rect.right().saturating_sub(bw + margin);
        let y = rect.y + margin + y_off;
        let r = crate::ui::kit::Rect::new(x, y, bw, bh);
        let fg = if crate::ui::kit::contrast((0, 0, 0), tk.accent) > crate::ui::kit::contrast((255, 255, 255), tk.accent) {
            (0, 0, 0)
        } else {
            (255, 255, 255)
        };
        let mut cx = crate::ui::kit::Ctx::new(buffer, buf_width, buf_height, &mut self.font, &tk);
        cx.fill_rrect_ex(r, tk.radius_sm, tk.accent, 215, crate::ui::kit::draw::ALL);
        cx.text(x + pad_x, y + pad_y, label, fg);
    }

    /// Render a snapshot grid (used by TimeWarp playback) with its top-left
    /// cell at (`offset_x`, `offset_y`) (the padded content area origin).
    #[allow(clippy::too_many_arguments)]
    pub fn render_snapshot(
        &mut self,
        grid: &[Vec<crate::terminal::Cell>],
        cursor_row: usize,
        cursor_col: usize,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        (offset_x, offset_y): (usize, usize),
    ) {
        let cw = self.font.cell_width;
        let ch = self.font.cell_height;
        let rows_view = if self.secret_mask {
            mask_visible_rows(VisibleRows::Slice(grid))
        } else {
            VisibleRows::Slice(grid)
        };

        for row in 0..rows_view.len() {
            let grid_row = rows_view.row(row);
            let y0 = offset_y + row * ch;
            if y0 + ch > buf_height { continue; }
            for (col, cell) in grid_row.iter().enumerate() {
                if cell.c == '\0' { continue; }
                let x0 = offset_x + col * cw;
                if x0 + cw > buf_width { continue; }

                let (mut fg, mut bg) = (self.resolve_fg(cell), self.resolve(cell.bg, false));
                if cell.reverse() { std::mem::swap(&mut fg, &mut bg); }
                if cell.dim() { fg = dim_rgb(fg, bg); }

                let is_cursor = row == cursor_row && col == cursor_col;
                let has_glyph = cell.c != ' ' && !cell.hidden();
                let wide = has_glyph && font::is_wide(cell.c);
                let gw = if wide { cw * 2 } else { cw };
                let max_w = buf_width.saturating_sub(x0);
                let draw_w = gw.min(max_w);

                let fill = if is_cursor { self.theme.cursor } else { bg };
                if is_cursor || cell.bg != Color::Default || cell.reverse() {
                    let px = pack(fill.0, fill.1, fill.2);
                    for cy in 0..ch {
                        let offset = (y0 + cy) * buf_width + x0;
                        if offset + draw_w <= buffer.len() {
                            buffer[offset..offset + draw_w].fill(px);
                        }
                    }
                }

                if has_glyph {
                    let text_color = if is_cursor { self.theme.bg } else { fg };
                    let style = font::style_bits(cell.bold(), cell.italic());
                    let bitmap = if wide {
                        self.font.rasterize_wide_styled(cell.c, style)
                    } else {
                        self.font.rasterize_styled(cell.c, style)
                    };
                    for cy in 0..ch {
                        for cx in 0..draw_w {
                            let coverage = bitmap[cy * gw + cx] as u32;
                            if coverage == 0 { continue; }
                            let idx = (y0 + cy) * buf_width + x0 + cx;
                            if idx < buffer.len() {
                                buffer[idx] = blend(text_color, buffer[idx], coverage);
                            }
                        }
                    }
                }
                if cell.extra_id() != 0 && !cell.hidden() {
                    let extra = cell.extra();
                    let color = if is_cursor { self.theme.bg } else { fg };
                    self.overlay_marks(&extra, color, font::is_wide(cell.c), buffer, buf_width, buf_width, x0, y0);
                }
                if !cell.hidden() {
                    let deco = cell_deco(cell);
                    if deco.any() {
                        let ul_c = cell.underline_color().map_or(if is_cursor { self.theme.bg } else { fg }, |c| self.resolve(c, true));
                        let tc = if is_cursor { self.theme.bg } else { fg };
                        let dm = self.font.deco;
                        font::paint_decor(buffer, buf_width, x0, y0, draw_w, ch, &deco, &dm,
                            pack(tc.0, tc.1, tc.2), pack(ul_c.0, ul_c.1, ul_c.2));
                    }
                }
            }
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.invalidate();
    }

    pub fn render_overlay(
        &mut self,
        prefs: &crate::ui::Preferences,
        buffer: &mut [u32],
        width: u32,
        height: u32,
    ) {
        prefs.render(buffer, width as usize, height as usize, &mut self.font, &self.theme);
    }

    /// Foreground of `cell`, honoring "bold is bright" for palette 0-7.
    #[inline]
    fn resolve_fg(&self, cell: &Cell) -> Rgb {
        if self.bold_is_bright && cell.bold() {
            if let Color::Indexed(i @ 0..=7) = cell.fg {
                return self.indexed(i + 8);
            }
        }
        self.resolve(cell.fg, true)
    }

    /// Enable/disable drawing bold text with bright palette colors (0-7 -> 8-15).
    pub fn set_bold_is_bright(&mut self, on: bool) {
        if self.bold_is_bright != on {
            self.bold_is_bright = on;
            self.invalidate();
        }
    }

    /// Default foreground, honoring DECSCNM.
    #[inline]
    fn def_fg(&self) -> Rgb { if self.scr_reverse { self.theme.bg } else { self.theme.fg } }

    /// Default background, honoring DECSCNM.
    #[inline]
    fn def_bg(&self) -> Rgb { if self.scr_reverse { self.theme.fg } else { self.theme.bg } }

    /// Indexed color: OSC 4 override of the current pane, else the theme.
    #[inline]
    fn indexed(&self, idx: u8) -> Rgb {
        match self.pal_over.get(idx as usize) {
            Some(Some(c)) => *c,
            _ => self.theme.resolve_indexed(idx),
        }
    }

    /// Latch per-pane screen state (DECSCNM, OSC 4 overrides) for `resolve`.
    fn set_screen_state(&mut self, terminal: &Terminal) {
        self.scr_reverse = terminal.reverse_screen;
        self.pal_over.clear();
        if terminal.palette_gen != 0 {
            self.pal_over.extend((0..=255u8).map(|i| terminal.palette_override(i)));
        }
    }

    fn clear_screen_state(&mut self) {
        self.scr_reverse = false;
        self.pal_over.clear();
    }

    fn resolve(&self, color: Color, is_fg: bool) -> Rgb {
        match color {
            Color::Default => if is_fg { self.def_fg() } else { self.def_bg() },
            Color::Indexed(idx) => self.indexed(idx),
            Color::Rgb(r, g, b) => (r, g, b),
        }
    }
}

use crate::ui::{pack, pack_rgb, darken};

/// Blit the slice of `img` that belongs in one terminal cell (as identified
/// by `ic.offset_x`/`offset_y`, the cell's position within the image's
/// placement span) into the pixel rectangle `[x0, x0+cw) x [y0, y0+ch)`.
/// Scales via nearest-neighbor sampling, so the image is stretched to
/// exactly fill however many cells its placement spans.
#[allow(clippy::too_many_arguments)]
fn blit_image_cell(
    buffer: &mut [u32],
    buf_width: usize,
    buf_height: usize,
    img: &TermImage,
    ic: ImageCell,
    x0: usize,
    y0: usize,
    cw: usize,
    ch: usize,
) {
    if img.width == 0 || img.height == 0 {
        return;
    }
    let expected = img.width as usize * img.height as usize * 4;
    if img.data.len() < expected {
        return;
    }

    let (span_rows, span_cols) = img
        .placement
        .as_ref()
        .map(|p| (p.cell_rows.max(1), p.cell_cols.max(1)))
        .unwrap_or((1, 1));

    // The full placement spans (span_cols*cw, span_rows*ch) pixels; this one
    // cell is a (cw, ch) slice of that, offset by (offset_x*cw, offset_y*ch).
    let full_w = (span_cols * cw).max(1);
    let full_h = (span_rows * ch).max(1);

    for dy in 0..ch {
        let py = y0 + dy;
        if py >= buf_height {
            break;
        }
        let out_y = ic.offset_y as usize * ch + dy;
        let src_y = (out_y * img.height as usize / full_h).min(img.height as usize - 1);
        for dx in 0..cw {
            let px = x0 + dx;
            if px >= buf_width {
                break;
            }
            let out_x = ic.offset_x as usize * cw + dx;
            let src_x = (out_x * img.width as usize / full_w).min(img.width as usize - 1);
            let si = (src_y * img.width as usize + src_x) * 4;
            let a = img.data[si + 3] as u32;
            if a == 0 {
                continue;
            }
            let idx = py * buf_width + px;
            if idx >= buffer.len() {
                continue;
            }
            let src_rgb = (img.data[si], img.data[si + 1], img.data[si + 2]);
            buffer[idx] = if a >= 250 {
                pack(src_rgb.0, src_rgb.1, src_rgb.2)
            } else {
                blend(src_rgb, buffer[idx], a)
            };
        }
    }
}

#[inline]
fn blend(fg: Rgb, base: u32, alpha: u32) -> u32 {
    if alpha >= 250 {
        return pack(fg.0, fg.1, fg.2);
    }
    if base >> 24 != 0 {
        // GPU text: `base` is a (partially) transparent UI-layer pixel.
        return crate::ui::blend_ui(base, fg, alpha);
    }
    let inv = 255 - alpha;
    let br = (base >> 16) & 0xff;
    let bg = (base >> 8) & 0xff;
    let bb = base & 0xff;
    let r = (fg.0 as u32 * alpha + br * inv) / 255;
    let g = (fg.1 as u32 * alpha + bg * inv) / 255;
    let b = (fg.2 as u32 * alpha + bb * inv) / 255;
    pack(r as u8, g as u8, b as u8)
}

/// Ghostty-style tab shape: top-rounded rect with fractional-coverage
/// anti-aliased corners and DPI-scaled radius/margins, flush bottom.
fn fill_tab_shape(
    buffer: &mut [u32],
    buf_width: usize,
    x0: usize,
    x1: usize,
    bar_height: usize,
    color: Rgb,
    scale: f32,
) {
    let margin = (4.0 * scale).round() as usize;
    let top = (3.0 * scale).round() as usize;
    let pl = x0 + margin;
    let pr = x1.saturating_sub(margin);
    if pl >= pr || top >= bar_height {
        return;
    }
    let w = pr - pl;
    let h = bar_height - top;
    let r = (8.0 * scale).min((w as f32) * 0.5).min(h as f32);
    let r_ceil = r.ceil() as usize;
    let px = pack_rgb(color);
    let max_x = pr.min(buf_width);

    for y in top..bar_height {
        let row_off = y * buf_width;
        if row_off >= buffer.len() {
            break;
        }
        let in_top_band = y < top + r_ceil;
        if !in_top_band {
            let end = (row_off + max_x).min(buffer.len());
            if row_off + pl < end {
                buffer[row_off + pl..end].fill(px);
            }
            continue;
        }
        let fy = y as f32 + 0.5;
        let cy = top as f32 + r;
        let lx = pl as f32 + r;
        let rx = pr as f32 - r;
        for x in pl..max_x {
            let fx = x as f32 + 0.5;
            let cov = if fx < lx {
                let d = (fx - lx).hypot(fy - cy) - r;
                (0.5 - d).clamp(0.0, 1.0)
            } else if fx > rx {
                let d = (fx - rx).hypot(fy - cy) - r;
                (0.5 - d).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if cov <= 0.0 {
                continue;
            }
            let idx = row_off + x;
            if idx >= buffer.len() {
                break;
            }
            if cov >= 0.999 {
                buffer[idx] = px;
            } else {
                buffer[idx] = blend(color, buffer[idx], (cov * 255.0).round() as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Attrs, CursorStyle};

    const COLS: usize = 200;
    const ROWS: usize = 60;

    fn test_renderer() -> Renderer {
        let path = crate::config::find_font_path();
        Renderer::new(&path, 28.0, Theme::catppuccin_mocha())
    }

    /// Deterministic pseudo-random "program output" for row `seed`.
    fn fill_row(cells: &mut [Cell], seed: usize) {
        let mut x = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        for (i, cell) in cells.iter_mut().enumerate() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let r = (x >> 8) as u32;
            cell.c = if i % 9 == 0 { ' ' } else { (b'!' + (r % 90) as u8) as char };
            // Realistic palette use: a handful of distinct colors, not noise.
            cell.fg = match r % 6 {
                0 | 1 => Color::Default,
                2 => Color::Indexed(((r >> 4) % 8) as u8 + 1),
                3 => Color::Rgb(200, 120 + ((r >> 8) % 3) as u8 * 40, 90),
                _ => Color::Indexed(2),
            };
            cell.bg = if r.is_multiple_of(23) { Color::Indexed(4) } else { Color::Default };
            cell.set_attrs(&Attrs { bold: r.is_multiple_of(7), reverse: r.is_multiple_of(31), ..Attrs::default() });
        }
    }

    fn make_terminal() -> Terminal {
        let mut t = Terminal::new(COLS, ROWS);
        for (r, row) in t.grid.iter_mut().enumerate() {
            fill_row(row, r);
        }
        t.cursor_row = ROWS - 1;
        t.cursor_col = 5;
        t
    }

    fn rect(r: &Renderer) -> (PaneRect, usize, usize) {
        let w = COLS * r.cell_width();
        let h = ROWS * r.cell_height();
        (PaneRect { x: 0, y: 0, width: w, height: h }, w, h)
    }

    /// Render `t` the way a fresh renderer would (every row, empty cache).
    fn render_fresh(r: &mut Renderer, t: &Terminal, cmd_held: bool, start: Instant) -> Vec<u32> {
        r.start_time = start;
        let (rc, w, h) = rect(r);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let mut buf = vec![bg; w * h];
        r.cur_pane = NO_CACHE;
        r.full_frame = true;
        r.render_pane_inner(t, &mut buf, w, h, rc, true, cmd_held);
        buf
    }

    #[test]
    fn tile_cache_is_bounded_and_promotes() {
        let mut c = TileCache::default();
        for i in 0..10_000u32 {
            c.insert(('a', i, 0, 0), vec![i; 4].into_boxed_slice());
            assert!(c.cur.len() + c.old.len() <= TILE_CACHE_CAP);
        }
        // Recent entries survive; a hit in the old generation is promoted.
        assert!(c.promote(('a', 9_999, 0, 0)));
        assert!(!c.promote(('a', 0, 0, 0)));
        let old_key = *c.old.keys().next().unwrap();
        assert!(c.promote(old_key));
        assert_eq!(c.get(&old_key).len(), 4);
    }

    /// Damage-tracked rendering must be pixel-identical to a full repaint,
    /// across edits, cursor movement/styles, scrolling and scrollback view.
    #[test]
    fn damage_tracking_matches_full_render() {
        let mut r = test_renderer();
        let (rc, w, h) = rect(&r);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let mut back = vec![bg; w * h];
        let mut t = make_terminal();

        let mut counter = 0usize;
        let n = &mut counter;
        let mut fr = test_renderer();
        let fr = &mut fr;
        let mut step = |r: &mut Renderer, back: &mut Vec<u32>, t: &Terminal, first: bool, cmd: bool| {
            *n += 1;
            r.cur_pane = 0;
            r.full_frame = first;
            if first { r.pane_rows.clear(); }
            r.render_pane_inner(t, back, w, h, rc, true, cmd);
            let fresh = render_fresh(fr, t, cmd, r.start_time);
            let bad = back.iter().zip(&fresh).position(|(a, b)| a != b);
            if let Some(b) = bad { eprintln!("ch={} cw={} row={} a={:08x} b={:08x}", r.cell_height(), r.cell_width(), b / w / r.cell_height(), back[b], fresh[b]); }
            assert!(bad.is_none(), "diverged at pixel {:?} (x={}, y={}) in step {}", bad, bad.unwrap() % w, bad.unwrap() / w, *n);
        };

        step(&mut r, &mut back, &t, true, false);
        // idle frame: nothing changes, nothing repainted
        step(&mut r, &mut back, &t, false, false);
        assert!(r.dirty_rows.iter().all(|d| !d));
        // edit one row
        fill_row(&mut t.grid[10], 999);
        step(&mut r, &mut back, &t, false, false);
        assert_eq!(r.dirty_rows.iter().filter(|d| **d).count(), 1);
        // cursor moves: only old and new cursor rows repaint
        t.cursor_row = 20;
        t.cursor_col = 7;
        step(&mut r, &mut back, &t, false, false);
        assert_eq!(r.dirty_rows.iter().filter(|d| **d).count(), 2);
        // cursor styles
        for style in [CursorStyle::Bar, CursorStyle::Underline, CursorStyle::Block] {
            t.cursor_style = style;
            t.cursor_col = 8;
            step(&mut r, &mut back, &t, false, false);
        }
        // wide char under the cursor
        t.grid[20][8].c = '\u{4e2d}';
        t.grid[20][9].c = '\0';
        step(&mut r, &mut back, &t, false, false);
        // scroll by one line (new text at bottom)
        let first = t.grid.remove(0);
        t.scrollback.push_back(first);
        let mut last = vec![Cell::default(); COLS];
        fill_row(&mut last, 12345);
        t.grid.push(last);
        step(&mut r, &mut back, &t, false, false);
        // Cmd held (URL underline) then released
        t.grid[3][0].c = 'h';
        for (i, c) in "http://example.com/x".chars().enumerate() { t.grid[3][i].c = c; }
        step(&mut r, &mut back, &t, true, true);
        step(&mut r, &mut back, &t, true, false);
        // scrollback view + indicator
        t.scroll_offset = 4;
        step(&mut r, &mut back, &t, false, false);
        t.scroll_offset = 9;
        step(&mut r, &mut back, &t, false, false);
        t.scroll_offset = 0;
        step(&mut r, &mut back, &t, false, false);
    }

    /// Scrollback rows are stored without their trailing default blanks; a view
    /// that includes them must be pixel-identical to one whose rows are padded.
    #[test]
    fn trimmed_scrollback_rows_render_like_padded_rows() {
        let build = || {
            let mut t = Terminal::new(COLS, ROWS);
            let mut p = vte::Parser::new();
            let mut h = crate::terminal::AnsiHandler::new(&mut t);
            for i in 0..(ROWS * 2) {
                // Short lines, some with colored/reversed text and a colored blank tail.
                let line = match i % 4 {
                    0 => format!("\x1b[3{}mline {i}\x1b[0m\r\n", 1 + i % 6),
                    1 => format!("plain text {i}\r\n"),
                    2 => format!("\x1b[44m   bg {i}   \x1b[0m\r\n"),
                    _ => "\r\n".to_string(),
                };
                for b in line.bytes() {
                    p.advance(&mut h, b);
                }
            }
            t
        };
        let t = build();
        let mut padded = build();
        assert!(t.scrollback.iter().any(|r| r.len() < COLS / 2), "scrollback rows should be stored trimmed");
        for row in padded.scrollback.iter_mut() {
            row.resize(COLS, Cell::default());
        }
        let start = Instant::now();
        let mut ra = test_renderer();
        let mut rb = test_renderer();
        for offset in [0, 3, 40, t.scrollback.len()] {
            let (mut a, mut b) = (build(), build());
            for row in b.scrollback.iter_mut() {
                row.resize(COLS, Cell::default());
            }
            a.scroll_offset = offset;
            b.scroll_offset = offset;
            let fa = render_fresh(&mut ra, &a, false, start);
            let fb = render_fresh(&mut rb, &b, false, start);
            assert!(fa == fb, "trimmed vs padded scrollback differ at offset {offset}");
        }
        // Incremental (damage-tracked) rendering while scrolling through trimmed rows.
        let (rc, w, h) = rect(&ra);
        let bg = pack(ra.theme.bg.0, ra.theme.bg.1, ra.theme.bg.2);
        let mut back = vec![bg; w * h];
        let mut fr = test_renderer();
        let mut tt = build();
        for (i, offset) in [0usize, 5, 6, 30, 2, 0].into_iter().enumerate() {
            tt.scroll_offset = offset;
            ra.cur_pane = 0;
            ra.full_frame = i == 0;
            if i == 0 { ra.pane_rows.clear(); }
            ra.render_pane_inner(&tt, &mut back, w, h, rc, true, false);
            let fresh = render_fresh(&mut fr, &padded_copy(&tt), false, ra.start_time);
            assert!(back == fresh, "damage-tracked render of trimmed rows diverged at step {i}");
        }
    }

    /// Clone of the visible state with scrollback rows padded to full width.
    fn padded_copy(t: &Terminal) -> Terminal {
        let mut c = Terminal::new(t.cols, t.rows);
        c.scrollback = t.scrollback.iter().map(|r| {
            let mut v = r.clone();
            v.resize(COLS, Cell::default());
            v
        }).collect();
        for (dst, src) in c.grid.iter_mut().zip(t.grid.iter()) {
            dst.clone_from(src);
        }
        c.cursor_row = t.cursor_row;
        c.cursor_col = t.cursor_col;
        c.scroll_offset = t.scroll_offset;
        c
    }

    #[test]
    fn collapsed_block_view_matches_full_render() {
        let mut r = test_renderer();
        let (rc, w, h) = rect(&r);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let mut back = vec![bg; w * h];
        let mut fr = test_renderer();
        let mut t = make_terminal();
        // Move 8 rows into scrollback so folds can pull older lines in.
        for _ in 0..8 {
            let first = t.grid.remove(0);
            t.scrollback.push_back(first);
            let mut last = vec![Cell::default(); COLS];
            fill_row(&mut last, 777 + t.scrollback.len());
            t.grid.push(last);
        }
        let base = t.scrollback.len();
        t.blocks.on_prompt_start(base + 3);
        t.blocks.on_command_start(base + 3, 0);
        t.blocks.on_command_output(base + 4, "ls".into());
        t.blocks.on_command_finished(base + 9, Some(0));

        let mut first = true;
        let mut step = |r: &mut Renderer, back: &mut Vec<u32>, t: &Terminal, label: &str| {
            r.cur_pane = 0;
            r.full_frame = first;
            if first { r.pane_rows.clear(); }
            first = false;
            r.render_pane_inner(t, back, w, h, rc, true, false);
            let fresh = render_fresh(&mut fr, t, false, r.start_time);
            assert!(back.iter().zip(&fresh).all(|(a, b)| a == b), "diverged: {label}");
        };
        step(&mut r, &mut back, &t, "expanded");
        t.blocks.toggle_collapse(0);
        step(&mut r, &mut back, &t, "collapsed");
        assert!(crate::blocks_ui::view::folded_view(&t).is_some());
        t.cursor_col = 3;
        step(&mut r, &mut back, &t, "cursor move while collapsed");
        t.scroll_offset = 5;
        step(&mut r, &mut back, &t, "scrolled while collapsed");
        t.scroll_offset = 0;
        t.blocks.toggle_collapse(0);
        step(&mut r, &mut back, &t, "re-expanded");
    }

    /// Reference implementation of the pre-optimisation renderer for the
    /// common (non-cursor, narrow glyph) cells: per-pixel alpha blending.
    fn legacy_render(r: &mut Renderer, t: &Terminal, buffer: &mut [u32], w: usize) {
        let (cw, ch) = (r.font.cell_width, r.font.cell_height);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        buffer.fill(bg);
        for (row, cells) in t.grid.iter().enumerate() {
            for (col, cell) in cells.iter().enumerate() {
                let (x0, y0) = (col * cw, row * ch);
                let (mut fg, mut cbg) = (r.resolve(cell.fg, true), r.resolve(cell.bg, false));
                if cell.reverse() { std::mem::swap(&mut fg, &mut cbg); }
                if cell.bg != Color::Default || cell.reverse() {
                    let px = pack(cbg.0, cbg.1, cbg.2);
                    for cy in 0..ch {
                        let o = (y0 + cy) * w + x0;
                        buffer[o..o + cw].fill(px);
                    }
                }
                if cell.c != ' ' {
                    let fg_px = pack(fg.0, fg.1, fg.2);
                    let bitmap = r.font.rasterize(cell.c);
                    for cy in 0..ch {
                        for cx in 0..cw {
                            let cov = bitmap[cy * cw + cx] as u32;
                            if cov == 0 { continue; }
                            let idx = (y0 + cy) * w + x0 + cx;
                            buffer[idx] = if cov >= 250 { fg_px } else { blend(fg, buffer[idx], cov) };
                        }
                    }
                }
            }
        }
    }

    fn time_ms(frames: usize, mut f: impl FnMut(usize)) -> f64 {
        let t0 = Instant::now();
        for i in 0..frames { f(i); }
        t0.elapsed().as_secs_f64() * 1000.0 / frames as f64
    }

    /// `cargo test --release --bin rift -- --ignored --nocapture bench_render`
    #[test]
    #[ignore]
    fn bench_render() {
        const N: usize = 200;
        let mut r = test_renderer();
        let (rc, w, h) = rect(&r);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let mut t = make_terminal();
        let mut out = vec![bg; w * h]; // stands in for the softbuffer buffer
        let mut back = vec![bg; w * h];
        println!("grid {COLS}x{ROWS}, cell {}x{}, buffer {w}x{h}", r.cell_width(), r.cell_height());

        let legacy = time_ms(N, |_| legacy_render(&mut r, &t, &mut out, w));

        // Full repaint every frame (resize / theme change / worst case).
        let full = time_ms(N, |_| {
            r.cur_pane = 0;
            r.full_frame = true;
            r.pane_rows.clear();
            r.render_pane_inner(&t, &mut back, w, h, rc, true, false);
            out.copy_from_slice(&back);
        });

        // Nothing changed (e.g. overlay-only frame).
        r.full_frame = false;
        let idle = time_ms(N, |_| {
            r.cur_pane = 0;
            r.render_pane_inner(&t, &mut back, w, h, rc, true, false);
            out.copy_from_slice(&back);
        });

        // Typing: one row edited + cursor moves along it.
        let typing = time_ms(N, |i| {
            t.grid[ROWS - 1][5 + i % 100].c = (b'a' + (i % 26) as u8) as char;
            t.cursor_col = 6 + i % 100;
            r.cur_pane = 0;
            r.render_pane_inner(&t, &mut back, w, h, rc, true, false);
            out.copy_from_slice(&back);
        });

        // `cat bigfile`: every frame scrolls ~3 lines of new text in.
        let mut seed = 1000;
        let cat = time_ms(N, |_| {
            for _ in 0..3 {
                let mut line = t.grid.remove(0);
                fill_row(&mut line, seed);
                seed += 1;
                t.grid.push(line);
            }
            r.cur_pane = 0;
            r.render_pane_inner(&t, &mut back, w, h, rc, true, false);
            out.copy_from_slice(&back);
        });

        let copy = time_ms(N, |_| out.copy_from_slice(&back));
        println!("legacy full frame (fill + per-pixel blend) : {legacy:8.3} ms");
        println!("new    full repaint (tile cache) + memcpy  : {full:8.3} ms");
        println!("new    idle (hash only) + memcpy           : {idle:8.3} ms");
        println!("new    keystroke (1 row + cursor) + memcpy : {typing:8.3} ms");
        println!("new    cat flood (3 lines/frame) + memcpy  : {cat:8.3} ms");
        println!("       (memcpy of back buffer alone        : {copy:8.3} ms)");
    }

    /// Every decoration / style variant must change pixels vs plain text,
    /// and decorated cells must match between tile path and slow path
    /// (cursor on the cell uses the slow path). Also dumps a gallery PNG.
    #[test]
    fn decorations_and_styles_render() {
        use crate::terminal::grid::UnderlineStyle as U;
        let path = crate::config::find_font_path();
        if !std::path::Path::new(&path).exists() { return; }
        let mut r = Renderer::new(&path, 20.0, Theme::catppuccin_mocha());
        let (cw, ch) = (r.cell_width(), r.cell_height());
        type StyleVariant<'a> = (&'a str, Box<dyn Fn(&mut crate::terminal::Attrs)>);
        let variants: Vec<StyleVariant<'_>> = vec![
            ("plain", Box::new(|_| {})),
            ("bold", Box::new(|a| a.bold = true)),
            ("italic", Box::new(|a| a.italic = true)),
            ("bolditalic", Box::new(|a| { a.bold = true; a.italic = true; })),
            ("single", Box::new(|a| a.underline_style = U::Single)),
            ("legacy_ul", Box::new(|a| a.underline = true)),
            ("double", Box::new(|a| a.underline_style = U::Double)),
            ("curly", Box::new(|a| a.underline_style = U::Curly)),
            ("dotted", Box::new(|a| a.underline_style = U::Dotted)),
            ("dashed", Box::new(|a| a.underline_style = U::Dashed)),
            ("strike", Box::new(|a| a.strikethrough = true)),
            ("overline", Box::new(|a| a.overline = true)),
            ("ul_color", Box::new(|a| { a.underline_style = U::Curly; a.underline_color = Some(Color::Rgb(255, 0, 0)); })),
        ];
        let cols = 12;
        let rows = variants.len();
        let (w, h) = (cols * cw, rows * ch);
        let render = |r: &mut Renderer, t: &Terminal| {
            let mut buf = vec![0u32; w * h];
            r.cur_pane = NO_CACHE;
            r.full_frame = true;
            r.render_pane_inner(t, &mut buf, w, h, PaneRect { x: 0, y: 0, width: w, height: h }, false, false);
            buf
        };
        let mut t = Terminal::new(cols, rows);
        for (ri, (_, f)) in variants.iter().enumerate() {
            for (ci, c) in "Hello gjpq 中".chars().enumerate().take(cols) {
                t.grid[ri][ci].c = c;
                t.grid[ri][ci].update_attrs(|a| f(a));
            }
        }
        let buf = render(&mut r, &t);
        crate::audit::write_png(&crate::audit::scratch_dir("png").join("styles_gallery.png"), w, h, &buf);
        let band = |buf: &[u32], row: usize| buf[row * ch * w..(row + 1) * ch * w].to_vec();
        let plain = band(&buf, 0);
        for (ri, (name, _)) in variants.iter().enumerate().skip(1) {
            if *name == "legacy_ul" { assert_eq!(band(&buf, ri), band(&buf, 4), "legacy underline == Single"); continue; }
            assert_ne!(band(&buf, ri), plain, "{name} must change pixels");
        }
        // A blank cell with an underline still draws it; hidden suppresses it.
        let mut t2 = Terminal::new(4, 1);
        t2.grid[0][1].update_attrs(|a| a.underline_style = U::Double);
        let b = render(&mut r, &t2);
        let refpx = b[3 * cw];
        let cell1 = |b: &[u32]| -> Vec<u32> { (0..ch).flat_map(|y| b[y * w + cw..y * w + 2 * cw].to_vec()).collect() };
        assert!(cell1(&b).iter().any(|p| *p != refpx), "underlined space");
        t2.grid[0][1].update_attrs(|a| a.hidden = true);
        let b = render(&mut r, &t2);
        assert!(cell1(&b).iter().all(|p| *p == refpx), "hidden hides decorations");
    }

    #[test]
    fn synthetic_styles_work_without_faces() {
        let mut bmp = vec![0u8; 8 * 10];
        for y in 2..8 { bmp[y * 8 + 3] = 255; }
        let orig = bmp.clone();
        font::embolden_for_test(&mut bmp, 8, 10);
        assert!(bmp.iter().filter(|v| **v > 0).count() > orig.iter().filter(|v| **v > 0).count());
        let mut sh = orig.clone();
        font::shear_for_test(&mut sh, 8, 10, 8);
        assert_ne!(sh, orig);
        // top of the stem leans right of the bottom
        let cx = |row: usize| (0..8).max_by_key(|x| sh[row * 8 + x]).unwrap();
        assert!(cx(2) > cx(7));
    }

    #[test]
    fn bold_is_bright_remaps_palette() {
        let path = crate::config::find_font_path();
        if !std::path::Path::new(&path).exists() { return; }
        let mut r = Renderer::new(&path, 16.0, Theme::rift_neon());
        let mut c = Cell::default();
        c.fg = Color::Indexed(1);
        c.update_attrs(|a| a.bold = true);
        let plain = r.resolve_fg(&c);
        r.set_bold_is_bright(true);
        assert_eq!(r.resolve_fg(&c), r.theme.resolve_indexed(9));
        assert_ne!(plain, r.resolve_fg(&c));
        c.fg = Color::Indexed(9);
        assert_eq!(r.resolve_fg(&c), r.theme.resolve_indexed(9));
    }

    /// SGR 7 on a default-background cell must paint the swapped background;
    /// otherwise the glyph is drawn in the bg color on a bg-colored cell and
    /// vanishes (zsh highlights pasted text with reverse video).
    #[test]
    fn reverse_video_on_default_bg_is_visible() {
        let path = crate::config::resolve_font_path(&crate::config::Config::default());
        if !std::path::Path::new(&path).exists() {
            return;
        }
        let mut r = Renderer::new(&path, 16.0, crate::config::Theme::catppuccin_mocha());
        let (cw, ch) = (r.cell_width(), r.cell_height());
        let mut t = Terminal::new(4, 1);
        t.grid[0][0].c = 'X';
        t.grid[0][0].update_attrs(|a| a.reverse = true);
        t.grid[0][1].update_attrs(|a| a.reverse = true); // reversed blank
        let (w, h) = (cw * 4, ch);
        let mut buf = vec![0u32; w * h];
        let rect = PaneRect { x: 0, y: 0, width: w, height: h };
        r.render_pane_inner(&t, &mut buf, w, h, rect, false, false);
        let fg = r.theme.fg;
        let fg_px = pack(fg.0, fg.1, fg.2);
        // The reversed blank cell is filled with the old foreground color.
        assert_eq!(buf[(ch / 2) * w + cw + cw / 2], fg_px);
        // The reversed 'X' cell has a foreground-colored background somewhere.
        assert!((0..ch).any(|y| (0..cw).any(|x| buf[y * w + x] == fg_px)));
    }


    // ── terminal-core follow-ups: hash inputs, DECSCNM, OSC 4, marks, links ──

    fn feed_bytes(t: &mut Terminal, bytes: &[u8]) {
        let mut p = vte::Parser::new();
        let mut h = crate::terminal::AnsiHandler::new(t);
        for &b in bytes { p.advance(&mut h, b); }
    }

    /// Renders a `cols x 1` terminal; None when no font is installed.
    fn render_small(r: &mut Renderer, t: &Terminal, cols: usize, cmd_held: bool) -> Vec<u32> {
        let (w, h) = (cols * r.cell_width(), r.cell_height());
        let mut buf = vec![0u32; w * h];
        r.cur_pane = NO_CACHE;
        r.full_frame = true;
        r.render_pane_inner(t, &mut buf, w, h, PaneRect { x: 0, y: 0, width: w, height: h }, false, cmd_held);
        buf
    }

    fn small_renderer() -> Option<Renderer> {
        let path = crate::config::resolve_font_path(&crate::config::Config::default());
        if !std::path::Path::new(&path).exists() { return None; }
        Some(Renderer::new(&path, 16.0, crate::config::Theme::catppuccin_mocha()))
    }

    #[test]
    fn row_hash_covers_cluster_and_link() {
        let mut a = vec![Cell::default(); 3];
        a[1].c = 'e';
        let base = hash_cells(0, &a, 0);
        let mut b = a.clone();
        b[1].set_cluster("\u{301}");
        assert_ne!(hash_cells(0, &b, 0), base, "cluster extras change the hash");
        let mut c = a.clone();
        c[1].set_link(2);
        assert_ne!(hash_cells(0, &c, 0), base, "link id changes the hash");
        assert_ne!(hash_cells(0, &c, 2), hash_cells(0, &c, 0), "hover on the link changes the hash");
        assert_eq!(hash_cells(0, &a, 2), base, "hover elsewhere does not");
    }

    #[test]
    fn decscnm_swaps_default_colors() {
        let Some(mut r) = small_renderer() else { return };
        let mut t = Terminal::new(4, 1);
        let normal = render_small(&mut r, &t, 4, false);
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let fg = pack(r.theme.fg.0, r.theme.fg.1, r.theme.fg.2);
        assert_eq!(normal[1], bg);
        feed_bytes(&mut t, b"\x1b[?5h");
        let rev = render_small(&mut r, &t, 4, false);
        assert_eq!(rev[1], fg, "screen background becomes the theme foreground");
        // Hash differs so cached rows repaint.
        let screen_sig = |t: &Terminal| t.reverse_screen as u64 | (t.palette_gen as u64) << 1;
        assert_ne!(screen_sig(&t), 0);
        // State does not leak into later non-pane drawing.
        assert_eq!(r.def_bg(), r.theme.bg);
    }

    #[test]
    fn osc4_override_recolors_indexed_cells() {
        let Some(mut r) = small_renderer() else { return };
        let mut t = Terminal::new(3, 1);
        t.grid[0][0].bg = Color::Indexed(1);
        let before = render_small(&mut r, &t, 3, false);
        feed_bytes(&mut t, b"\x1b]4;1;rgb:12/34/56\x07");
        let after = render_small(&mut r, &t, 3, false);
        let want = pack(0x12, 0x34, 0x56);
        let mid = r.cell_height() / 2 * (3 * r.cell_width()) + 2;
        assert_ne!(before[mid], want);
        assert_eq!(after[mid], want);
        feed_bytes(&mut t, b"\x1b]104;1\x07");
        assert_eq!(render_small(&mut r, &t, 3, false), before);
    }

    #[test]
    fn combining_mark_is_overlaid_on_base() {
        let Some(mut r) = small_renderer() else { return };
        let mut t = Terminal::new(3, 1);
        t.grid[0][0].c = 'e';
        let plain = render_small(&mut r, &t, 3, false);
        feed_bytes(&mut t, b"\x1b[H");
        let mut t2 = Terminal::new(3, 1);
        feed_bytes(&mut t2, "e\u{301}".as_bytes());
        assert!(t2.grid[0][0].has_cluster(), "terminal stores the combining mark");
        let marked = render_small(&mut r, &t2, 3, false);
        assert_ne!(plain, marked, "mark adds ink");
        // Ink stays inside the base cell.
        let cw = r.cell_width();
        let w = 3 * cw;
        let ch = r.cell_height();
        for y in 0..ch { for x in cw..w { assert_eq!(plain[y * w + x], marked[y * w + x]); } }
    }

    #[test]
    fn osc8_link_underlines_on_cmd_and_hover() {
        let Some(mut r) = small_renderer() else { return };
        let mut t = Terminal::new(4, 1);
        feed_bytes(&mut t, b"\x1b]8;;http://x.test\x07ab\x1b]8;;\x07cd");
        assert!(t.grid[0][0].link() != 0);
        let idle = render_small(&mut r, &t, 4, false);
        r.cur_pane = NO_CACHE;
        let cmd = render_small(&mut r, &t, 4, true);
        assert_ne!(idle, cmd, "Cmd-held underlines links");
        // Hover (no Cmd): only the linked cells change.
        r.link_hover = Some((NO_CACHE, 0, 1));
        let hov = render_small(&mut r, &t, 4, false);
        assert_ne!(hov, idle);
        let (cw, ch) = (r.cell_width(), r.cell_height());
        let w = 4 * cw;
        for y in 0..ch { for x in 2 * cw..w { assert_eq!(hov[y * w + x], idle[y * w + x]); } }
    }

    // ── overwritten glyphs (footer interleaving) ──

    /// Feed `steps` one by one; after each, the damage-tracked render must be
    /// pixel-identical to a from-scratch render of the same terminal.
    fn assert_tracked_equals_fresh(r: &mut Renderer, cols: usize, rows: usize, steps: &[&str], what: &str) {
        let (cw, ch) = (r.cell_width(), r.cell_height());
        let (w, h) = (cols * cw, rows * ch);
        let rc = PaneRect { x: 0, y: 0, width: w, height: h };
        let bg = pack(r.theme.bg.0, r.theme.bg.1, r.theme.bg.2);
        let mut back = vec![bg; w * h];
        let mut fr = small_renderer().expect("font");
        fr.set_ligatures(r.ligatures());
        let mut t = Terminal::new(cols, rows);
        r.pane_rows.clear();
        for (i, step) in steps.iter().enumerate() {
            feed_bytes(&mut t, step.as_bytes());
            r.cur_pane = 0;
            r.full_frame = i == 0;
            r.render_pane_inner(&t, &mut back, w, h, rc, false, false);
            let fresh = {
                let mut buf = vec![bg; w * h];
                fr.cur_pane = NO_CACHE;
                fr.full_frame = true;
                fr.render_pane_inner(&t, &mut buf, w, h, rc, false, false);
                buf
            };
            let bad = back.iter().zip(&fresh).position(|(a, b)| a != b);
            assert!(
                bad.is_none(),
                "{what}: step {i} ({step:?}) diverged from a fresh render at x={} y={} (row {}, col {})",
                bad.unwrap() % w, bad.unwrap() / w, bad.unwrap() / w / ch, bad.unwrap() % w / cw
            );
        }
    }

    #[test]
    fn rewritten_footer_does_not_interleave_old_glyphs() {
        for lig in [false, true] {
            let Some(mut r) = small_renderer() else { return };
            r.set_ligatures(lig);
            let left = "Image in clipboard \u{b7} ctrl+v to paste";
            let steps = [
                // footer: left hint, right-aligned counter via CHA
                "\x1b[1;1H\x1b[2mImage in clipboard \u{b7} ctrl+v to paste\x1b[0m\x1b[1;50H57929 tokens",
                // app rewrites the whole line in place (no EL first)
                "\x1b[1;1H-- INSERT --\x1b[1;50H58011 tokens",
                // right segment moved left onto the old left text
                "\x1b[1;1H\x1b[2KImage in clipboard \u{b7} ctrl+v to paste\x1b[1;30H57929 tokens",
                // EL 0 after a partial overwrite
                "\x1b[1;5Hxyz\x1b[K",
                // wide glyphs overwritten by narrow ones and vice versa
                "\x1b[2;1H\u{4e2d}\u{6587}\u{4e2d}\u{6587}ab\x1b[2;1Hxy",
                "\x1b[2;2H\u{4e2d}",
                // styled overwrite: bold / italic / reverse on top of plain
                "\x1b[3;1Hplain plain plain\x1b[3;1H\x1b[1mBOLD\x1b[0m \x1b[3mital\x1b[0m \x1b[7mrev\x1b[0m",
                "\x1b[3;1H\x1b[4munder\x1b[0m \x1b[9mstrike\x1b[0m",
                // ECH + REP + ICH/DCH shifting cells
                "\x1b[1;1Habcdefghij\x1b[1;3H\x1b[3X\x1b[1;1H\x1b[2@zz\x1b[1;1H\x1b[2P",
                "\x1b[1;10Hx\x1b[3b",
            ];
            let _ = left;
            assert_tracked_equals_fresh(&mut r, 70, 4, &steps, &format!("ligatures={lig}"));
        }
    }

    /// A pane never draws outside its rect, even when its terminal is still
    /// wider/taller than the rect (resize in flight, dock just opened).
    #[test]
    fn pane_drawing_is_clipped_to_its_rect() {
        for lig in [false, true] {
            let Some(mut r) = small_renderer() else { return };
            r.set_ligatures(lig);
            let (cw, ch) = (r.cell_width(), r.cell_height());
            let (w, h) = (60 * cw, 14 * ch);
            let rect = PaneRect { x: 17 * cw + 3, y: ch + 5, width: 20 * cw + 2, height: 6 * ch + 1 };
            let mut t = Terminal::new(50, 12); // wider and taller than the rect
            for i in 0..12 {
                feed_bytes(&mut t, format!("\x1b[7mRow {i:02}\x1b[0m => != -> <= ==== \u{4e2d}\u{6587} \x1b[4munderlined\x1b[0m tail-tail-tail-tail-tail\r\n").as_bytes());
            }
            feed_bytes(&mut t, b"\x1b[1;1H");
            const SENTINEL: u32 = 0x00ab_cdef;
            let mut buf = vec![SENTINEL; w * h];
            r.cur_pane = NO_CACHE;
            r.full_frame = true;
            r.render_pane_inner(&t, &mut buf, w, h, rect, true, false);
            let mut inside = 0;
            for y in 0..h {
                for x in 0..w {
                    let in_rect = x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height;
                    if in_rect {
                        inside += (buf[y * w + x] != SENTINEL) as usize;
                    } else {
                        assert_eq!(buf[y * w + x], SENTINEL, "drew outside the pane rect at x={x} y={y} (lig={lig})");
                    }
                }
            }
            assert!(inside > 0);
        }
    }

    // ── Selection (painted behind the glyphs) ──

    struct SelRig {
        r: Renderer,
        wm: WindowManager,
        w: usize,
        h: usize,
    }

    impl SelRig {
        fn new(cols: usize, rows: usize, text: &str) -> Option<Self> {
            let r = small_renderer()?;
            let (w, h) = (cols * r.cell_width(), rows * r.cell_height());
            let mut wm = WindowManager::headless(cols, rows);
            wm.active_pane_mut().feed(text.as_bytes());
            // Park the cursor on the last row, away from the selection.
            wm.active_pane_mut().feed(format!("\x1b[{rows};1H").as_bytes());
            Some(Self { r, wm, w, h })
        }

        /// One damage-tracked frame (the persistent back buffer is kept).
        fn frame(&mut self) -> Vec<u32> {
            let mut buf = vec![0u32; self.w * self.h];
            let blocks = crate::tools::blocks::BlockManager::new();
            let area = PaneRect { x: 0, y: 0, width: self.w, height: self.h };
            self.r.render_tabbed(&self.wm, area, &mut buf, self.w as u32, self.h as u32, &blocks);
            buf
        }

        /// The same state rendered by a fresh renderer (no damage tracking).
        fn fresh(&self, sel: Option<&crate::window::Selection>) -> Vec<u32> {
            let mut r = small_renderer().unwrap();
            r.set_selection(self.wm.active_tab().active, sel, true);
            let mut buf = vec![0u32; self.w * self.h];
            let blocks = crate::tools::blocks::BlockManager::new();
            let area = PaneRect { x: 0, y: 0, width: self.w, height: self.h };
            r.render_tabbed(&self.wm, area, &mut buf, self.w as u32, self.h as u32, &blocks);
            buf
        }

        fn select(&mut self, sel: Option<&crate::window::Selection>) {
            let pane = self.wm.active_tab().active;
            self.r.set_selection(pane, sel, true);
        }

        /// Pixels of cell (row, col).
        fn cell(&self, buf: &[u32], row: usize, col: usize) -> Vec<u32> {
            let (cw, ch) = (self.r.cell_width(), self.r.cell_height());
            (0..ch).flat_map(|y| (0..cw).map(move |x| (x, y)))
                .map(|(x, y)| buf[(row * ch + y) * self.w + col * cw + x])
                .collect()
        }

        /// Top-left pixel of cell (row, col): background, never glyph ink.
        fn corner(&self, buf: &[u32], row: usize, col: usize) -> u32 {
            buf[row * self.r.cell_height() * self.w + col * self.r.cell_width()]
        }

        fn sel_px(&self) -> u32 { pack_rgb(self.r.theme.selection_bg()) }
        fn bg_px(&self) -> u32 { pack_rgb(self.r.theme.bg) }
    }

    fn stream(a: (usize, usize), b: (usize, usize)) -> crate::window::Selection {
        let mut s = crate::window::Selection::new();
        s.start_at(a.0, a.1);
        s.extend_to(b.0, b.1);
        s.finish();
        s
    }

    fn unpack(p: u32) -> Rgb { ((p >> 16) as u8, (p >> 8) as u8, p as u8) }

    #[test]
    fn selected_glyphs_keep_their_fg_color() {
        let Some(mut t) = SelRig::new(30, 4, "hello world\r\n") else { return };
        let plain = t.frame();
        let sel = stream((0, 0), (0, 4));
        t.select(Some(&sel));
        let on = t.frame();
        let fg = pack_rgb(t.r.theme.fg);
        let sel_px = t.sel_px();
        for col in 0..5 {
            let (a, b) = (t.cell(&plain, 0, col), t.cell(&on, 0, col));
            // Full-coverage glyph pixels are exactly the fg in both frames:
            // the selection never tints the text itself.
            let ink: Vec<usize> = (0..a.len()).filter(|&i| a[i] == fg).collect();
            assert!(!ink.is_empty(), "col {col} has glyph ink");
            for &i in &ink {
                assert_eq!(b[i], fg, "col {col}: glyph pixel tinted");
            }
            // Background pixels became the selection color.
            for i in 0..a.len() {
                if a[i] == t.bg_px() {
                    assert_eq!(b[i], sel_px, "col {col}: bg pixel {i} not selected");
                }
            }
        }
        // Unselected cells are untouched.
        assert_eq!(t.cell(&plain, 0, 8), t.cell(&on, 0, 8));
    }

    #[test]
    fn selection_bg_fills_empty_cells() {
        let Some(mut t) = SelRig::new(30, 4, "a    b\r\n") else { return };
        let sel = stream((0, 0), (0, 5));
        t.select(Some(&sel));
        let on = t.frame();
        let sel_px = t.sel_px();
        for col in 1..5 {
            assert!(t.cell(&on, 0, col).iter().all(|p| *p == sel_px), "blank col {col} filled");
        }
    }

    #[test]
    fn stream_selection_skips_trailing_space_on_middle_rows() {
        let Some(mut t) = SelRig::new(40, 5, "first line\r\nmid\r\nthe last line\r\n") else { return };
        let sel = stream((0, 6), (2, 2));
        t.select(Some(&sel));
        let on = t.frame();
        let (sel_px, bg) = (t.sel_px(), t.bg_px());
        // Row 0: from col 6 through the text end (10) + one line-break cell.
        assert_eq!(t.corner(&on, 0, 5), bg);
        assert_eq!(t.corner(&on, 0, 10), sel_px);
        assert_eq!(t.corner(&on, 0, 11), bg);
        // Row 1 ("mid"): text + one cell, then nothing up to the pane edge.
        for col in 0..4 { assert_eq!(t.corner(&on, 1, col), sel_px, "mid col {col}"); }
        for col in 4..40 { assert_eq!(t.corner(&on, 1, col), bg, "trailing col {col}"); }
        // Row 2: up to the end column.
        assert_eq!(t.corner(&on, 2, 2), sel_px);
        assert_eq!(t.corner(&on, 2, 3), bg);
    }

    #[test]
    fn block_selection_is_rectangular() {
        let Some(mut t) = SelRig::new(40, 5, "x\r\nmuch longer line of text\r\n\r\n") else { return };
        let mut b = crate::window::Selection::new();
        b.start_block(0, 6);
        b.extend_to(2, 3);
        b.finish();
        t.select(Some(&b));
        let on = t.frame();
        let (sel_px, bg) = (t.sel_px(), t.bg_px());
        for row in 0..=2 {
            for col in 3..=6 { assert_eq!(t.corner(&on, row, col), sel_px, "({row},{col})"); }
            assert_eq!(t.corner(&on, row, 2), bg);
            assert_eq!(t.corner(&on, row, 7), bg);
        }
        assert_eq!(t.corner(&on, 3, 4), bg);
    }

    #[test]
    fn reverse_video_under_selection_stays_readable() {
        let Some(mut t) = SelRig::new(30, 4, "\x1b[7mREV\x1b[0m plain\r\n") else { return };
        let plain = t.frame();
        // Reverse video: the cell background is the theme fg.
        assert_eq!(t.corner(&plain, 0, 0), pack_rgb(t.r.theme.fg));
        let sel = stream((0, 0), (0, 2));
        t.select(Some(&sel));
        let on = t.frame();
        let sel_bg = t.r.theme.selection_bg();
        assert_eq!(t.corner(&on, 0, 0), pack_rgb(sel_bg));
        // The glyph keeps a readable color on the selection background.
        let cell = t.cell(&on, 0, 0);
        let ink = cell.iter().copied().filter(|p| *p != pack_rgb(sel_bg))
            .max_by(|a, b| crate::config::contrast_ratio(unpack(*a), sel_bg)
                .total_cmp(&crate::config::contrast_ratio(unpack(*b), sel_bg)))
            .expect("glyph ink");
        assert!(crate::config::contrast_ratio(unpack(ink), sel_bg) >= crate::config::MIN_SELECTION_CONTRAST);
    }

    #[test]
    fn damage_tracking_follows_the_selection() {
        let text = "line zero\r\nline one\r\nline two\r\nline three\r\nline four\r\n";
        let Some(mut t) = SelRig::new(30, 7, text) else { return };
        let plain = t.frame();
        t.frame();
        assert!(t.r.dirty_rows.iter().all(|d| !d), "idle frame repaints nothing");
        // New selection: only its rows repaint.
        let mut sel = crate::window::Selection::new();
        sel.start_at(1, 2);
        sel.extend_to(2, 3);
        t.select(Some(&sel));
        let f = t.frame();
        assert_eq!(t.r.dirty_rows.iter().filter(|d| **d).count(), 2);
        assert_eq!(f, t.fresh(Some(&sel)));
        // Dragging one row further: the old end row and the new row repaint.
        sel.extend_to(3, 1);
        t.select(Some(&sel));
        let f = t.frame();
        let dirty: Vec<usize> = (0..t.r.dirty_rows.len()).filter(|&i| t.r.dirty_rows[i]).collect();
        assert_eq!(dirty, vec![2, 3]);
        assert_eq!(f, t.fresh(Some(&sel)));
        // Unchanged selection: nothing repaints.
        t.frame();
        assert!(t.r.dirty_rows.iter().all(|d| !d));
        // Selection gone: its rows return to the plain rendering.
        t.select(None);
        let f = t.frame();
        assert_eq!(t.r.dirty_rows.iter().filter(|d| **d).count(), 3);
        assert_eq!(f, plain);
    }

    #[test]
    fn unfocused_selection_is_dimmed_not_hidden() {
        let Some(mut t) = SelRig::new(30, 4, "hello\r\n") else { return };
        let sel = stream((0, 0), (0, 4));
        let pane = t.wm.active_tab().active;
        t.r.set_selection(pane, Some(&sel), false);
        let on = t.frame();
        let c = t.corner(&on, 0, 1);
        assert_ne!(c, t.bg_px());
        assert_ne!(c, t.sel_px());
    }

    #[test]
    fn cursor_blink_disabled_and_unfocused_hollow_cursor() {
        let Some(mut t) = SelRig::new(20, 4, "hi") else { return };
        let crow = t.wm.active_pane().terminal.cursor_row;
        let ccol = t.wm.active_pane().terminal.cursor_col;
        // Switch terminal to Bar cursor and force odd 500ms blink-off phase.
        t.wm.active_pane_mut().terminal.cursor_style = crate::terminal::CursorStyle::Bar;
        t.r.start_time = std::time::Instant::now() - std::time::Duration::from_millis(600);
        t.r.set_cursor_blink(false);
        let steady = t.frame();
        let cursor_cell = t.cell(&steady, crow, ccol);
        let cur_px = pack_rgb(t.r.theme.cursor);
        assert!(cursor_cell.contains(&cur_px), "Bar cursor must remain visible when cursor_blink is disabled");

        // Unfocused window renders hollow outline (border has cursor color, center has bg).
        t.r.set_window_focused(false);
        let unfocused = t.frame();
        let cw = t.r.font.cell_width;
        let ch = t.r.font.cell_height;
        let cell = t.cell(&unfocused, crow, ccol);
        assert_eq!(cell[0], cur_px, "top-left corner of hollow cursor should be cursor color");
        assert_eq!(cell[(ch / 2) * cw + (cw / 2)], t.bg_px(), "center of hollow cursor should remain background");
    }

    #[test]
    fn secret_mask_redacts_single_and_wrapped_rows_and_toggles() {
        let Some(mut t) = SelRig::new(30, 5, "API_KEY=supersecretvalue123456\r\nhello world") else { return };
        let plain = t.frame();
        assert!(!t.r.secret_mask());
        t.r.set_secret_mask(true);
        assert!(t.r.secret_mask());
        let masked = t.frame();
        assert_ne!(masked, plain, "enabling secret_mask must visibly change rendered secret row");

        // Verify direct row masking redacts both single-row and soft-wrapped multi-row secrets.
        let term = &t.wm.active_pane().terminal;
        let mv = mask_visible_rows(VisibleRows::Slice(term.grid.as_slice()));
        let row0 = crate::terminal::grid::cells_text(mv.row(0));
        let row1 = crate::terminal::grid::cells_text(mv.row(1));
        assert!(!row0.contains("supersecretvalue123456"), "secret must be masked: {row0:?}");
        assert!(row0.contains("REDACTED"), "row should show REDACTED placeholder: {row0:?}");
        assert_eq!(row1.trim(), "hello world", "non-secret row must remain untouched");

        // Toggling back off restores exact unmasked frame.
        t.r.set_secret_mask(false);
        assert_eq!(t.frame(), plain);
    }

    #[test]
    fn reset_cursor_blink_resets_phase_without_moving_start_time() {
        let Some(mut t) = SelRig::new(20, 4, "hi") else { return };
        let orig_start = std::time::Instant::now() - std::time::Duration::from_millis(750);
        t.r.start_time = orig_start;
        let (phase_before, _) = t.r.blink_phase_and_next();
        assert!(phase_before >= 1);
        t.r.reset_cursor_blink();
        assert_eq!(t.r.start_time, orig_start, "reset_cursor_blink must not disturb shader start_time");
        let (phase_after, next) = t.r.blink_phase_and_next();
        assert_eq!(phase_after, 0);
        assert!(next > std::time::Instant::now());
    }

    #[test]
    fn scrollbar_metrics_reflect_collapsed_command_blocks() {
        let mut t = Terminal::new(40, 10);
        for _ in 0..90 {
            t.scrollback.push_back(vec![Cell::default(); 40]);
        }
        // 100 raw lines total (90 scrollback + 10 grid); block output spans 20..=69 (50 lines).
        t.blocks.on_prompt_start(19);
        t.blocks.on_command_start(19, 0);
        t.blocks.on_command_output(20, "cargo test".into());
        t.blocks.on_command_finished(69, Some(0));
        assert_eq!(scrollbar_metrics(&t), (10, 90, 0));

        // Collapsing 50 output lines into 1 placeholder row saves 49 rows -> 51 visual total, 41 visual scrollback.
        t.blocks.toggle_collapse(0);
        assert_eq!(scrollbar_metrics(&t), (10, 41, 0));
        t.scroll_offset = 80;
        assert_eq!(scrollbar_metrics(&t), (10, 41, 31));
    }
}

