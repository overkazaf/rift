#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Underline shape (SGR 4:n). `None` defers to the legacy `Attrs::underline` bool.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum UnderlineStyle {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Default)]
pub struct Attrs {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
    pub hidden: bool,
    pub strikethrough: bool,
    pub overline: bool,
    /// SGR 5/6 (slow/rapid blink). Stored; the renderer may ignore it.
    pub blink: bool,
    /// Underline shape; `None` + `underline == true` means a single underline.
    pub underline_style: UnderlineStyle,
    /// SGR 58 underline color; `None` = use the foreground.
    pub underline_color: Option<Color>,
}

// Packed per-cell flag bits (see `Cell::flags`).
const F_BOLD: u16 = 1 << 0;
const F_DIM: u16 = 1 << 1;
const F_ITALIC: u16 = 1 << 2;
const F_UNDERLINE: u16 = 1 << 3;
const F_REVERSE: u16 = 1 << 4;
const F_HIDDEN: u16 = 1 << 5;
const F_STRIKE: u16 = 1 << 6;
const F_OVERLINE: u16 = 1 << 7;
const F_BLINK: u16 = 1 << 8;
const UL_SHIFT: u16 = 9; // 3 bits: UnderlineStyle
const UL_MASK: u16 = 0b111 << UL_SHIFT;
/// Only meaningful on the last cell of a row: the row soft-wrapped.
const F_WRAP: u16 = 1 << 12;
/// End-of-row spacer left when a wide cluster did not fit (a '\0' cell that
/// is *not* the right half of a wide glyph).
const F_SPACER: u16 = 1 << 13;
/// Everything that is a rendition attribute (excludes WRAP / SPACER).
const ATTR_MASK: u16 = F_WRAP.wrapping_sub(1);

impl Attrs {
    /// Effective underline shape, folding in the legacy `underline` flag.
    pub fn ul_style(&self) -> UnderlineStyle {
        match self.underline_style {
            UnderlineStyle::None if self.underline => UnderlineStyle::Single,
            s => s,
        }
    }

    /// Pack the rendition flags (not the underline color) into cell bits.
    #[inline]
    pub fn bits(&self) -> u16 {
        (self.bold as u16 * F_BOLD)
            | (self.dim as u16 * F_DIM)
            | (self.italic as u16 * F_ITALIC)
            | (self.underline as u16 * F_UNDERLINE)
            | (self.reverse as u16 * F_REVERSE)
            | (self.hidden as u16 * F_HIDDEN)
            | (self.strikethrough as u16 * F_STRIKE)
            | (self.overline as u16 * F_OVERLINE)
            | (self.blink as u16 * F_BLINK)
            | ((self.underline_style as u16) << UL_SHIFT)
    }

    /// Unpack rendition flags (underline color left `None`).
    #[inline]
    pub fn from_bits(f: u16) -> Self {
        Self {
            bold: f & F_BOLD != 0,
            dim: f & F_DIM != 0,
            italic: f & F_ITALIC != 0,
            underline: f & F_UNDERLINE != 0,
            reverse: f & F_REVERSE != 0,
            hidden: f & F_HIDDEN != 0,
            strikethrough: f & F_STRIKE != 0,
            overline: f & F_OVERLINE != 0,
            blink: f & F_BLINK != 0,
            underline_style: ul_from_bits((f & UL_MASK) >> UL_SHIFT),
            underline_color: None,
        }
    }
}

#[inline]
fn ul_from_bits(b: u16) -> UnderlineStyle {
    match b {
        1 => UnderlineStyle::Single,
        2 => UnderlineStyle::Double,
        3 => UnderlineStyle::Curly,
        4 => UnderlineStyle::Dotted,
        5 => UnderlineStyle::Dashed,
        _ => UnderlineStyle::None,
    }
}

/// One terminal cell, 16 bytes.
///
/// Rendition attributes live in `flags` (bitfield) and everything rare
/// (hyperlink id, grapheme-cluster extras, SGR 58 underline colour) is interned
/// process-wide into a single `u16` id, `x` (`0` = none of them). Use the
/// accessor methods rather than the raw fields.
#[derive(Clone, Copy)]
pub struct Cell {
    /// Base character of the grapheme cluster. `'\0'` marks the right half
    /// (continuation) of a wide cluster, or the spacer left at the end of a
    /// row when a wide cluster did not fit.
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    flags: u16,
    x: u16,
}

impl Default for Cell {
    #[inline]
    fn default() -> Self {
        Self { c: ' ', fg: Color::Default, bg: Color::Default, flags: 0, x: 0 }
    }
}

impl Cell {
    #[inline]
    pub fn blank_with(fg: Color, bg: Color) -> Self {
        Self { c: ' ', fg, bg, flags: 0, x: 0 }
    }

    /// Unstyled cell showing `c`.
    #[inline]
    pub fn plain(c: char) -> Self {
        Self { c, ..Self::default() }
    }

    /// Cell for `c` with the given pen (colors, packed attr bits, extra id).
    #[inline]
    pub fn with_pen(c: char, fg: Color, bg: Color, attr_bits: u16, x: u16) -> Self {
        Self { c, fg, bg, flags: attr_bits & ATTR_MASK, x }
    }

    /// Wide-cluster continuation / end-of-row spacer.
    #[inline]
    pub fn is_continuation(&self) -> bool {
        self.c == '\0'
    }

    /// True for a default blank: space, default colors, no attributes, no
    /// wrap flag, no link / cluster / underline colour.
    #[inline]
    pub fn is_default_blank(&self) -> bool {
        self.non_default_bits() == 0
    }

    /// Zero iff the cell is a default blank (branch-free so row scans and
    /// OR-reductions over several cells stay cheap).
    #[inline(always)]
    fn non_default_bits(&self) -> u64 {
        ((self.c as u32 ^ 0x20) as u64)
            | (self.flags as u64) << 32
            | (self.x as u64) << 48
            | (!matches!(self.fg, Color::Default)) as u64
            | (!matches!(self.bg, Color::Default)) as u64
    }

    // ── rendition flags ──
    #[inline] pub fn bold(&self) -> bool { self.flags & F_BOLD != 0 }
    #[inline] pub fn dim(&self) -> bool { self.flags & F_DIM != 0 }
    #[inline] pub fn italic(&self) -> bool { self.flags & F_ITALIC != 0 }
    #[inline] pub fn underline(&self) -> bool { self.flags & F_UNDERLINE != 0 }
    #[inline] pub fn reverse(&self) -> bool { self.flags & F_REVERSE != 0 }
    #[inline] pub fn hidden(&self) -> bool { self.flags & F_HIDDEN != 0 }
    #[inline] pub fn strikethrough(&self) -> bool { self.flags & F_STRIKE != 0 }
    #[inline] pub fn overline(&self) -> bool { self.flags & F_OVERLINE != 0 }
    #[inline] pub fn blink(&self) -> bool { self.flags & F_BLINK != 0 }

    /// Effective underline shape (folds in the legacy underline flag).
    #[inline]
    pub fn ul_style(&self) -> UnderlineStyle {
        match ul_from_bits((self.flags & UL_MASK) >> UL_SHIFT) {
            UnderlineStyle::None if self.flags & F_UNDERLINE != 0 => UnderlineStyle::Single,
            s => s,
        }
    }

    /// Raw rendition bits (attributes only, no wrap/spacer): equal bits and
    /// equal [`Cell::extra_id`] mean equal visual style.
    #[inline]
    pub fn attr_bits(&self) -> u16 {
        self.flags & ATTR_MASK
    }

    /// Full attribute set including the (interned) underline colour.
    pub fn attrs(&self) -> Attrs {
        let mut a = Attrs::from_bits(self.flags);
        if self.x != 0 {
            a.underline_color = with_extra(self.x, |e| e.ulc).flatten();
        }
        a
    }

    /// Replace the rendition attributes (keeps wrap / spacer, link, cluster).
    pub fn set_attrs(&mut self, a: &Attrs) {
        self.flags = (self.flags & !ATTR_MASK) | a.bits();
        if self.x != 0 || a.underline_color.is_some() {
            let e = extra_entry(self.x).unwrap_or_default();
            self.x = intern_extra(&e.cluster, e.link, a.underline_color).unwrap_or(self.x);
        }
    }

    /// Modify the attributes in place: `cell.update_attrs(|a| a.bold = true)`.
    pub fn update_attrs(&mut self, f: impl FnOnce(&mut Attrs)) {
        let mut a = self.attrs();
        f(&mut a);
        self.set_attrs(&a);
    }

    /// SGR 58 underline colour (`None` = follow the foreground).
    #[inline]
    pub fn underline_color(&self) -> Option<Color> {
        if self.x == 0 { None } else { with_extra(self.x, |e| e.ulc).flatten() }
    }

    // ── wrap / spacer ──
    #[inline] pub fn wrap(&self) -> bool { self.flags & F_WRAP != 0 }
    #[inline]
    pub fn set_wrap(&mut self, on: bool) {
        if on { self.flags |= F_WRAP } else { self.flags &= !F_WRAP }
    }
    /// End-of-row spacer ('\0' that is not a wide glyph's right half).
    #[inline] pub fn is_spacer(&self) -> bool { self.flags & F_SPACER != 0 }
    #[inline]
    pub fn set_spacer(&mut self, on: bool) {
        if on { self.flags |= F_SPACER } else { self.flags &= !F_SPACER }
    }

    // ── interned extras: hyperlink id, cluster extras, underline colour ──
    /// Interned id of (link, cluster, underline colour); `0` = none of them.
    #[inline]
    pub fn extra_id(&self) -> u16 {
        self.x
    }
    #[inline]
    pub fn set_extra_id(&mut self, x: u16) {
        self.x = x;
    }
    /// OSC 8 hyperlink id (index into `Terminal::hyperlinks`); `0` = none.
    #[inline]
    pub fn link(&self) -> u16 {
        if self.x == 0 { 0 } else { with_extra(self.x, |e| e.link).unwrap_or(0) }
    }
    pub fn set_link(&mut self, link: u16) {
        if self.x == 0 && link == 0 {
            return;
        }
        let e = extra_entry(self.x).unwrap_or_default();
        self.x = intern_extra(&e.cluster, link, e.ulc).unwrap_or(self.x);
    }
    /// Does the cell carry grapheme-cluster extras (combining marks, ...)?
    #[inline]
    pub fn has_cluster(&self) -> bool {
        self.x != 0 && with_extra(self.x, |e| !e.cluster.is_empty()).unwrap_or(false)
    }
    /// Drop the cluster extras (keeps link / underline colour).
    pub fn clear_cluster(&mut self) {
        if self.x != 0 {
            let e = extra_entry(self.x).unwrap_or_default();
            self.x = intern_extra("", e.link, e.ulc).unwrap_or(0);
        }
    }
    /// Replace the cluster extras with `extra` (keeps link / underline colour).
    pub fn set_cluster(&mut self, extra: &str) -> bool {
        let e = if self.x != 0 { extra_entry(self.x).unwrap_or_default() } else { Extra::default() };
        match intern_extra(extra, e.link, e.ulc) {
            Some(x) => {
                self.x = x;
                true
            }
            None => false,
        }
    }
    /// The extra code points of the cluster (empty when none).
    pub fn extra(&self) -> String {
        if self.x == 0 { String::new() } else { extra_entry(self.x).map(|e| e.cluster).unwrap_or_default() }
    }

    /// Append this cell's full text (base char + cluster extras) to `out`.
    /// Continuation cells append nothing.
    pub fn push_text(&self, out: &mut String) {
        if self.c == '\0' {
            return;
        }
        out.push(self.c);
        if self.x != 0 {
            with_extra(self.x, |e| out.push_str(&e.cluster));
        }
    }

    /// Full text of the cell (base + combining marks / ZWJ sequence).
    pub fn text(&self) -> String {
        let mut s = String::new();
        self.push_text(&mut s);
        s
    }
}

/// Length of `row` without trailing default blanks (how much of it a
/// scrollback row needs to keep).
#[inline]
pub fn trimmed_len(row: &[Cell]) -> usize {
    let mut end = row.len();
    while end > 0 && row[end - 1].is_default_blank() {
        end -= 1;
    }
    end
}

/// Compact a row for scrollback storage: drop trailing default blanks and
/// release the spare capacity. Readers treat missing cells as default blanks.
#[allow(dead_code)]
pub fn trim_row(row: &mut Vec<Cell>) {
    row.truncate(trimmed_len(row));
    row.shrink_to_fit();
}

// ── Screen grid with per-row extent hints ──

/// The visible screen: rows of cells plus, per row, an upper bound on how much
/// of it can be non-blank (`hi[r]`: every cell at index `>= hi[r]` is a default
/// blank), a per-row dirty bitset (`dirty_rows`), and a monotonic `content_gen`
/// counter. The hints let `scroll_up` store a row in scrollback without
/// scanning the blank tail, and let renderers skip clean rows/panes.
///
/// Reading is free (`Deref` to `Vec<Vec<Cell>>`). Any *untracked* mutable access
/// (`DerefMut`, indexing for write, `iter_mut`, ...) marks the hints stale and
/// all rows dirty; the terminal's hot paths use the tracked helpers instead.
#[derive(Default)]
pub struct Grid {
    pub(super) rows: Vec<Vec<Cell>>,
    pub(super) hi: Vec<u16>,
    pub(super) dirty: bool,
    pub(super) dirty_rows: Vec<bool>,
    pub(super) content_gen: u64,
}

impl Grid {
    /// A blank `cols` x `rows` screen.
    pub fn blank(cols: usize, rows: usize) -> Self {
        Self {
            rows: vec![vec![Cell::default(); cols]; rows],
            hi: vec![0; rows],
            dirty: false,
            dirty_rows: vec![true; rows],
            content_gen: 1,
        }
    }

    /// Take the rows out (consumes the hints).
    pub fn into_rows(self) -> Vec<Vec<Cell>> {
        self.rows
    }

    /// Monotonic generation bumped on every grid mutation.
    #[allow(dead_code)]
    #[inline]
    pub fn content_gen(&self) -> u64 {
        self.content_gen
    }

    /// Whether visible `row` has been mutated since the last [`Grid::clear_dirty`].
    #[allow(dead_code)]
    #[inline]
    pub fn row_dirty(&self, row: usize) -> bool {
        self.dirty_rows.get(row).copied().unwrap_or(true)
    }

    /// Per-row dirty flags (length matches `self.len()`).
    #[allow(dead_code)]
    #[inline]
    pub fn dirty_rows(&self) -> &[bool] {
        &self.dirty_rows
    }

    /// Mark a single visible row dirty and bump `content_gen`.
    #[inline]
    pub fn mark_row_dirty(&mut self, row: usize) {
        if let Some(d) = self.dirty_rows.get_mut(row) {
            *d = true;
        }
        self.content_gen = self.content_gen.wrapping_add(1);
    }

    /// Mark every visible row dirty and bump `content_gen`.
    #[inline]
    pub fn mark_all_dirty(&mut self) {
        if self.dirty_rows.len() != self.rows.len() {
            self.dirty_rows.resize(self.rows.len(), true);
        }
        self.dirty_rows.fill(true);
        self.content_gen = self.content_gen.wrapping_add(1);
    }

    /// Clear all per-row dirty flags (typically called by the renderer after
    /// painting dirty rows).
    #[allow(dead_code)]
    #[inline]
    pub fn clear_dirty(&mut self) {
        if self.dirty_rows.len() != self.rows.len() {
            self.dirty_rows.resize(self.rows.len(), false);
        }
        self.dirty_rows.fill(false);
    }

    /// Rebuild the hints if untracked mutation made them stale.
    #[inline]
    pub(super) fn refresh_hints(&mut self) {
        if self.dirty {
            self.hi = self.rows.iter().map(|r| trimmed_len(r) as u16).collect();
            if self.dirty_rows.len() != self.rows.len() {
                self.dirty_rows.resize(self.rows.len(), true);
            }
            self.dirty = false;
        }
    }

    /// Record that row `r` may now have non-blank cells below index `end`.
    #[inline]
    pub(super) fn raise(&mut self, r: usize, end: usize) {
        if let Some(h) = self.hi.get_mut(r) {
            if (*h as usize) < end {
                *h = end as u16;
            }
        }
        self.mark_row_dirty(r);
    }

    /// Fill all of row `r` with `blank`, keeping the hint exact.
    #[inline]
    pub(super) fn fill_row(&mut self, r: usize, blank: Cell) {
        self.rows[r].fill(blank);
        let n = if blank.is_default_blank() { 0 } else { self.rows[r].len() };
        if let Some(h) = self.hi.get_mut(r) {
            *h = n as u16;
        }
        self.mark_row_dirty(r);
    }

    /// Fill `rows[r][a..b]` with `blank`, keeping the hint an upper bound.
    #[inline]
    pub(super) fn fill_span(&mut self, r: usize, a: usize, b: usize, blank: Cell) {
        self.rows[r][a..b].fill(blank);
        if !blank.is_default_blank() {
            self.raise(r, b);
        } else {
            self.mark_row_dirty(r);
        }
    }
}

impl From<Vec<Vec<Cell>>> for Grid {
    fn from(rows: Vec<Vec<Cell>>) -> Self {
        let n = rows.len();
        Self { rows, hi: vec![0; n], dirty: true, dirty_rows: vec![true; n], content_gen: 1 }
    }
}

impl std::ops::Deref for Grid {
    type Target = Vec<Vec<Cell>>;
    #[inline]
    fn deref(&self) -> &Vec<Vec<Cell>> {
        &self.rows
    }
}

impl std::ops::DerefMut for Grid {
    /// Untracked mutation: the hints can no longer be trusted and rows are dirty.
    #[inline]
    fn deref_mut(&mut self) -> &mut Vec<Vec<Cell>> {
        self.dirty = true;
        self.mark_all_dirty();
        &mut self.rows
    }
}

impl<'a> IntoIterator for &'a Grid {
    type Item = &'a Vec<Cell>;
    type IntoIter = std::slice::Iter<'a, Vec<Cell>>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

impl<'a> IntoIterator for &'a mut Grid {
    type Item = &'a mut Vec<Cell>;
    type IntoIter = std::slice::IterMut<'a, Vec<Cell>>;
    fn into_iter(self) -> Self::IntoIter {
        self.dirty = true;
        self.mark_all_dirty();
        self.rows.iter_mut()
    }
}

/// Text of a row of cells: continuation cells skipped, clusters expanded.
pub fn cells_text(cells: &[Cell]) -> String {
    let mut s = String::with_capacity(cells.len());
    for c in cells {
        c.push_text(&mut s);
    }
    s
}

// ── Extras interner ──
//
// Cells stay `Copy` and small (16 bytes): rare per-cell data (hyperlink id,
// grapheme-cluster extras, SGR 58 underline colour) is interned into a `u16`
// id, `x` (`0` = none).
//
// Lock contention & allocation fixes:
// * Uses `RwLock` so hot read lookups (`link`, `underline_color`, `extra`,
//   `push_text`) take a shared read lock and `intern_extra` hits never take a
//   write lock.
// * Uses a zero-alloc FxHash bucket index (`HashMap<u64, Vec<u16>>`) so
//   looking up `(&str, u16, u32)` never allocates a `Box<str>`.
// * Uses a Clock (Second-Chance LRU) slot recycler once all 65,535 non-zero
//   slots are occupied, so long-running sessions with >65,535 unique OSC 8
//   hyperlinks or colored underlines never permanently exhaust the table.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Borrowed view of a cell's extra attributes (returned by `Terminal::cell_extra`
/// with zero locks and zero allocations).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtraRef<'a> {
    pub cluster: &'a str,
    pub link: u16,
    pub ulc: Option<Color>,
}

#[allow(dead_code)]
impl ExtraRef<'static> {
    pub const EMPTY: Self = Self { cluster: "", link: 0, ulc: None };
}

#[derive(Clone, Default)]
pub(crate) struct Extra {
    pub cluster: String,
    pub link: u16,
    pub ulc: Option<Color>,
    pub ulc_packed: u32,
}

const MAX_EXTRA_ID: usize = u16::MAX as usize;
const REF_WORDS: usize = (MAX_EXTRA_ID + 1) / 64; // 1024 words = 8 KB

pub(crate) struct Interner {
    items: Vec<Extra>,
    /// FxHash(cluster, link, ulc_packed) -> candidate slot ids (usually 1).
    buckets: std::collections::HashMap<u64, Vec<u16>>,
    /// Clock hand in `1..=u16::MAX` for second-chance eviction when full.
    clock: u16,
    /// Per-slot second-chance reference bit (updated atomically without locks).
    referenced: Arc<[AtomicU64; REF_WORDS]>,
    /// Monotonic counter bumped whenever a slot is recycled via `pick_victim`.
    recycle_gen: Arc<AtomicU64>,
}

#[inline]
fn extra_hash(cluster: &str, link: u16, packed: u32) -> u64 {
    const SEED: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = ((link as u64) << 32 | packed as u64).wrapping_mul(SEED);
    for &b in cluster.as_bytes() {
        h = (h.rotate_left(5) ^ b as u64).wrapping_mul(SEED);
    }
    h
}

impl Interner {
    pub(crate) fn new() -> Self {
        let mut refs = Vec::with_capacity(REF_WORDS);
        for _ in 0..REF_WORDS {
            refs.push(AtomicU64::new(0));
        }
        let referenced: Box<[AtomicU64; REF_WORDS]> = refs.into_boxed_slice().try_into().ok().unwrap();
        Self {
            items: vec![Extra::default()],
            buckets: std::collections::HashMap::new(),
            clock: 1,
            referenced: Arc::from(referenced),
            recycle_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    #[cfg(test)]
    pub(crate) fn intern(&mut self, cluster: &str, link: u16, ulc: Option<Color>) -> u16 {
        if cluster.is_empty() && link == 0 && ulc.is_none() {
            return 0;
        }
        let packed = pack_ulc(ulc);
        let h = extra_hash(cluster, link, packed);
        self.insert_or_recycle(h, cluster, link, ulc, packed)
    }

    #[cfg(test)]
    pub(crate) fn get(&self, id: u16) -> Option<&Extra> {
        let e = self.items.get(id as usize)?;
        if id != 0 {
            self.mark_used(id);
        }
        Some(e)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub(crate) fn bucket_entries(&self) -> usize {
        self.buckets.values().map(|v| v.len()).sum()
    }

    #[inline]
    fn mark_used(&self, id: u16) {
        let idx = (id as usize) >> 6;
        let bit = 1u64 << (id & 63);
        let word = &self.referenced[idx];
        if (word.load(Ordering::Relaxed) & bit) == 0 {
            word.fetch_or(bit, Ordering::Relaxed);
        }
    }

    #[inline]
    fn test_and_clear_used(&self, id: u16) -> bool {
        let idx = (id as usize) >> 6;
        let bit = 1u64 << (id & 63);
        let prev = self.referenced[idx].fetch_and(!bit, Ordering::Relaxed);
        (prev & bit) != 0
    }

    #[inline]
    fn find(&self, h: u64, cluster: &str, link: u16, packed: u32) -> Option<u16> {
        let bucket = self.buckets.get(&h)?;
        for &id in bucket {
            let e = &self.items[id as usize];
            if e.link == link && e.ulc_packed == packed && e.cluster == cluster {
                self.mark_used(id);
                return Some(id);
            }
        }
        None
    }

    /// Pick a victim slot in `1..=u16::MAX` using second-chance clock eviction.
    fn pick_victim(&mut self) -> u16 {
        loop {
            let id = self.clock;
            self.clock = if self.clock == u16::MAX { 1 } else { self.clock + 1 };
            if !self.test_and_clear_used(id) {
                return id;
            }
        }
    }

    fn insert_or_recycle(&mut self, h: u64, cluster: &str, link: u16, ulc: Option<Color>, packed: u32) -> u16 {
        if let Some(id) = self.find(h, cluster, link, packed) {
            return id;
        }
        let id = if self.items.len() <= MAX_EXTRA_ID {
            let id = self.items.len() as u16;
            self.items.push(Extra { cluster: cluster.to_string(), link, ulc, ulc_packed: packed });
            id
        } else {
            let victim = self.pick_victim();
            let old = &self.items[victim as usize];
            let old_h = extra_hash(&old.cluster, old.link, old.ulc_packed);
            if let Some(b) = self.buckets.get_mut(&old_h) {
                if let Some(pos) = b.iter().position(|&x| x == victim) {
                    b.swap_remove(pos);
                }
                if b.is_empty() {
                    self.buckets.remove(&old_h);
                }
            }
            self.items[victim as usize] = Extra { cluster: cluster.to_string(), link, ulc, ulc_packed: packed };
            self.recycle_gen.fetch_add(1, Ordering::Release);
            victim
        };
        self.buckets.entry(h).or_default().push(id);
        // Newly inserted entries start cold (ref bit = 0); subsequent reads or
        // duplicate-intern hits set the second-chance bit via `mark_used`. That
        // keeps one-shot floods O(1) to evict and preserves actively read entries.
        id
    }
}

struct GlobalInterner {
    lock: std::sync::RwLock<Interner>,
    referenced: Arc<[AtomicU64; REF_WORDS]>,
    recycle_gen: Arc<AtomicU64>,
}

fn global_interner() -> &'static GlobalInterner {
    static I: std::sync::OnceLock<GlobalInterner> = std::sync::OnceLock::new();
    I.get_or_init(|| {
        let inner = Interner::new();
        let referenced = inner.referenced.clone();
        let recycle_gen = inner.recycle_gen.clone();
        GlobalInterner { lock: std::sync::RwLock::new(inner), referenced, recycle_gen }
    })
}

fn interner() -> &'static std::sync::RwLock<Interner> {
    &global_interner().lock
}

/// Monotonic generation bumped whenever the global `Interner` recycles a slot.
/// Zero in normal sessions (< 65,535 unique extras); lets `Terminal::local_extras`
/// detect global slot reuse with a single atomic load.
#[inline]
pub(crate) fn extra_recycle_gen() -> u64 {
    global_interner().recycle_gen.load(Ordering::Acquire)
}

/// Lock-free second-chance touch of a global `Interner` slot so entries read
/// through `Terminal::local_extras` stay hot and avoid premature clock eviction.
#[inline]
pub(crate) fn touch_extra_slot(id: u16) {
    if id == 0 {
        return;
    }
    let idx = (id as usize) >> 6;
    let bit = 1u64 << (id & 63);
    let word = &global_interner().referenced[idx];
    if (word.load(Ordering::Relaxed) & bit) == 0 {
        word.fetch_or(bit, Ordering::Relaxed);
    }
}

impl Color {
    /// Compact, injective encoding (0 = Default).
    pub(crate) fn pack(self) -> u32 {
        match self {
            Color::Default => 0,
            Color::Indexed(n) => 1 << 24 | n as u32,
            Color::Rgb(r, g, b) => 2 << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32,
        }
    }
}

#[inline]
pub(crate) fn pack_ulc(ulc: Option<Color>) -> u32 {
    ulc.map_or(0, |c| match c {
        // `Some(Default)` must differ from `None`.
        Color::Default => 3 << 24,
        c => c.pack(),
    })
}

/// Intern a (cluster extras, link, underline colour) tuple. Never permanently
/// exhausts: once all 65,535 non-zero slots are full, the clock hand recycles
/// the least-recently-used slot.
pub(crate) fn intern_extra(cluster: &str, link: u16, ulc: Option<Color>) -> Option<u16> {
    if cluster.is_empty() && link == 0 && ulc.is_none() {
        return Some(0);
    }
    let packed = pack_ulc(ulc);
    let h = extra_hash(cluster, link, packed);
    // Fast read-only hit path (zero allocation, shared read lock).
    if let Ok(g) = interner().read() {
        if let Some(id) = g.find(h, cluster, link, packed) {
            return Some(id);
        }
    }
    let mut g = interner().write().ok()?;
    Some(g.insert_or_recycle(h, cluster, link, ulc, packed))
}

/// Run `f` on the interned tuple without cloning it.
pub(crate) fn with_extra<R>(id: u16, f: impl FnOnce(&Extra) -> R) -> Option<R> {
    let g = interner().read().ok()?;
    let e = g.items.get(id as usize)?;
    if id != 0 {
        g.mark_used(id);
    }
    Some(f(e))
}

pub(crate) fn extra_entry(id: u16) -> Option<Extra> {
    if id == 0 {
        return Some(Extra::default());
    }
    let g = interner().read().ok()?;
    let e = g.items.get(id as usize)?;
    g.mark_used(id);
    Some(e.clone())
}
