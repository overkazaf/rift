mod ansi;
mod extras;
mod fastpath;
mod reflow;
#[cfg(test)]
mod tests;
pub mod grid;
pub mod images;
pub mod semantic;

pub use ansi::AnsiHandler;
#[allow(unused_imports)]
pub use grid::{Attrs, Cell, Color, ExtraRef, Grid};
pub use extras::{Hyperlink, Notification};
pub use reflow::{MAX_COLS, MAX_ROWS};
pub use images::{ImageCell, ImageStore, TermImage};
pub use semantic::SemanticMark;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum MouseMode {
    None,
    Press,
    ButtonTrack,
    AnyEvent,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum MouseEncoding {
    Default,
    Sgr,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum CursorStyle {
    Block,
    Underline,
    Bar,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Charset {
    Ascii,
    LineDrawing,
}

/// DECSC / DECRC state.
#[derive(Clone, Copy)]
pub(crate) struct SavedCursor {
    row: usize,
    col: usize,
    fg: Color,
    bg: Color,
    attrs: Attrs,
    origin: bool,
    g0: Charset,
    g1: Charset,
    active_charset: usize,
    wrap_next: bool,
}

impl Default for SavedCursor {
    fn default() -> Self {
        Self {
            row: 0,
            col: 0,
            fg: Color::Default,
            bg: Color::Default,
            attrs: Attrs::default(),
            origin: false,
            g0: Charset::Ascii,
            g1: Charset::Ascii,
            active_charset: 0,
            wrap_next: false,
        }
    }
}

pub enum ClipboardRequest {
    Set(String),
    Query,
    /// OSC 52 refused by `[security] osc52` (or over the size cap). The app
    /// layer turns this into a one-time toast; `query` = it was a read.
    Blocked { query: bool, oversized: bool },
}

/// Tracks framing of an SOS/PM/APC string (`ESC X`/`ESC ^`/`ESC _` ... ST)
/// at the raw-byte level. This exists because `vte`'s state machine has no
/// `Perform` callback for this content — unlike DCS, which gets
/// `hook`/`put`/`unhook`, bytes inside one of these strings are silently
/// discarded by `vte`'s state table. We track the framing ourselves, in
/// parallel with (and harmlessly alongside) the normal `vte` feed, purely so
/// we can recover Kitty graphics protocol commands (`ESC _ G ... ST`).
#[derive(PartialEq, Eq, Clone, Copy)]
enum ApcScan {
    Idle,
    Esc,
    Apc,
    ApcEsc,
}

pub struct Terminal {
    pub grid: Grid,
    pub cols: usize,
    pub rows: usize,

    pub cursor_row: usize,
    pub cursor_col: usize,
    pub cursor_visible: bool,

    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,

    pub scroll_top: usize,
    pub scroll_bottom: usize,

    pub app_cursor_keys: bool,
    pub(crate) app_keypad: bool,
    pub title: Option<String>,
    pub bell: bool,
    pub response_queue: Vec<Vec<u8>>,

    saved: SavedCursor,
    saved_alt: SavedCursor,
    main_scroll_region: (usize, usize),
    alt_grid: Grid,
    alt_cursor: (usize, usize),
    using_alt_screen: bool,
    wrap_next: bool,
    tab_stops: Vec<bool>,

    pub scrollback: std::collections::VecDeque<Vec<Cell>>,
    max_scrollback: usize,
    pub scroll_offset: usize,
    /// When `true`, new output snaps `scroll_offset` back to the live bottom;
    /// when `false` (default), scrolled-up viewports stay pinned on their text.
    pub scroll_on_output: bool,
    /// Monotonic count of lines evicted from the front of `scrollback ++ grid`.
    evicted_lines: u64,
    /// Monotonic epoch bumped whenever absolute selection coordinates become
    /// invalid (width-changing reflow, alt-screen switch, clear_scrollback/buffer, RIS).
    selection_epoch: u64,

    pub mouse_mode: MouseMode,
    pub mouse_encoding: MouseEncoding,
    pub cursor_style: CursorStyle,
    pub bracketed_paste: bool,
    pub focus_reporting: bool,
    pub insert_mode: bool,
    pub alt_scroll: bool,
    pub g0_charset: Charset,
    pub g1_charset: Charset,
    pub active_charset: usize,
    pub clipboard_request: Option<ClipboardRequest>,

    /// Shell-reported working directory (OSC 7 / OSC 1337;CurrentDir).
    pub cwd: Option<String>,
    /// Recent OSC 133 semantic marks (bounded).
    pub marks: Vec<SemanticMark>,
    /// Exact command blocks built from OSC 133 marks (per terminal/pane).
    pub blocks: crate::tools::blocks::BlockManager,

    pub image_store: ImageStore,
    apc_scan: ApcScan,
    apc_buffer: Vec<u8>,

    // ── Stage A hardening state ──
    /// DECOM (?6): cursor addressing is relative to the scroll region.
    pub origin_mode: bool,
    /// DECAWM (?7): auto-wrap at the right margin (default on).
    pub autowrap: bool,
    /// DECSCNM (?5): reverse the whole screen's fg/bg (renderer swaps).
    pub reverse_screen: bool,
    sync_output: bool,
    sync_since: Option<std::time::Instant>,
    /// Lowest absolute line the cursor reached inside the current
    /// synchronized-output (DEC 2026) update.
    sync_min_line: Option<usize>,
    /// Top (absolute line) of the region an inline TUI (ink / Claude Code)
    /// repaints with "cursor up N, erase below": the lowest line touched by its
    /// last synchronized update. Resizes crop this region instead of
    /// reflowing it, so the app's relative cursor math stays valid.
    frame_top: Option<usize>,
    mouse_1000: bool,
    mouse_1002: bool,
    mouse_1003: bool,
    kitty_main: Vec<u32>,
    kitty_alt: Vec<u32>,
    title_stack: Vec<Option<String>>,
    /// OSC 1 icon title.
    pub icon_title: Option<String>,
    /// OSC 8 link table; index 0 is a placeholder ("no link").
    pub hyperlinks: Vec<Hyperlink>,
    cur_link: u16,
    /// Desktop notifications requested via OSC 9 / OSC 777;notify. The app
    /// drains this (see [`Terminal::take_notifications`]).
    pub notifications: Vec<Notification>,
    reported_fg: (u8, u8, u8),
    reported_bg: (u8, u8, u8),
    reported_cursor: (u8, u8, u8),
    reported_palette: [(u8, u8, u8); 16],
    palette_overrides: Vec<Option<(u8, u8, u8)>>,
    /// Bumped whenever OSC 4 / 104 changes the palette overrides.
    pub palette_gen: u32,
    last_printed: Option<char>,
    /// Interned (link, underline colour) id stamped on new cells, and the
    /// inputs it was computed from.
    pen_x: u16,
    pen_link: u16,
    pen_ulc: Option<Color>,
    pen_recycle_gen: u64,
    /// Per-terminal mirror of interned `Extra` entries created by this terminal,
    /// enabling lock-free, zero-allocation borrowing via [`Terminal::cell_extra`].
    pub(crate) local_extras: std::collections::HashMap<u16, grid::Extra>,
    local_extras_gen: u64,
    /// Monotonic counter bumped on any scroll operation (content or viewport).
    scroll_gen: u64,
    /// Net full-screen scroll lines since the last [`Terminal::take_scroll_delta`]
    /// (`>0` = scrolled up / content moved up, `<0` = scrolled down).
    scroll_delta: i32,
    /// True while `scroll_delta` accurately represents a pure full-screen shift
    /// that a renderer may apply via pixel memmove / GPU row-slot rotation.
    scroll_shift_valid: bool,
    /// Spare scrollback row buffers by coarse capacity class (see `take_row_buf`).
    row_pool: Vec<Vec<Vec<Cell>>>,
}

/// Coarse scrollback row capacity classes (in cells). Fewer classes than a
/// fine 8-cell granule dramatically improves buffer reuse across mixed-length
/// log lines while bounding internal slack to <= ~33%.
const ROW_CLASSES: [usize; 12] = [0, 16, 32, 64, 96, 128, 192, 256, 384, 512, 1024, 2048];
/// Spare buffers kept per capacity class.
const ROW_POOL_PER_CLASS: usize = 128;

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.clamp(1, MAX_ROWS);
        let grid = Grid::blank(cols, rows);
        let alt_grid = Grid::blank(cols, rows);
        let mut tab_stops = vec![false; cols];
        for i in (0..cols).step_by(8) {
            tab_stops[i] = true;
        }
        Self {
            grid,
            cols,
            rows,
            cursor_row: 0,
            cursor_col: 0,
            cursor_visible: true,
            fg: Color::Default,
            bg: Color::Default,
            attrs: Attrs::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            app_cursor_keys: false,
            app_keypad: false,
            title: None,
            bell: false,
            response_queue: Vec::new(),
            saved: SavedCursor::default(),
            saved_alt: SavedCursor::default(),
            main_scroll_region: (0, rows - 1),
            alt_grid,
            alt_cursor: (0, 0),
            using_alt_screen: false,
            wrap_next: false,
            tab_stops,
            scrollback: std::collections::VecDeque::new(),
            max_scrollback: 10000,
            scroll_offset: 0,
            scroll_on_output: false,
            evicted_lines: 0,
            selection_epoch: 0,
            mouse_mode: MouseMode::None,
            mouse_encoding: MouseEncoding::Default,
            cursor_style: CursorStyle::Block,
            bracketed_paste: false,
            focus_reporting: false,
            insert_mode: false,
            // DECSET 1007 defaults on (iTerm2 / Ghostty): the wheel scrolls
            // full-screen apps with arrow keys until they opt out.
            alt_scroll: true,
            g0_charset: Charset::Ascii,
            g1_charset: Charset::Ascii,
            active_charset: 0,
            clipboard_request: None,
            cwd: None,
            marks: Vec::new(),
            blocks: crate::tools::blocks::BlockManager::new(),
            image_store: ImageStore::new(),
            apc_scan: ApcScan::Idle,
            apc_buffer: Vec::new(),
            origin_mode: false,
            autowrap: true,
            reverse_screen: false,
            sync_output: false,
            sync_since: None,
            sync_min_line: None,
            frame_top: None,
            mouse_1000: false,
            mouse_1002: false,
            mouse_1003: false,
            kitty_main: Vec::new(),
            kitty_alt: Vec::new(),
            title_stack: Vec::new(),
            icon_title: None,
            hyperlinks: vec![Hyperlink::default()],
            cur_link: 0,
            notifications: Vec::new(),
            reported_fg: (0xd8, 0xd8, 0xd8),
            reported_bg: (0x10, 0x10, 0x14),
            reported_cursor: (0xd8, 0xd8, 0xd8),
            reported_palette: extras::XTERM_PALETTE16,
            palette_overrides: vec![None; 256],
            palette_gen: 0,
            last_printed: None,
            pen_x: 0,
            pen_link: 0,
            pen_ulc: None,
            pen_recycle_gen: grid::extra_recycle_gen(),
            local_extras: std::collections::HashMap::new(),
            local_extras_gen: grid::extra_recycle_gen(),
            scroll_gen: 0,
            scroll_delta: 0,
            scroll_shift_valid: false,
            row_pool: Vec::new(),
        }
    }

    /// Refresh `local_extras` if the global `Interner` recycled slots since our
    /// last sync (rare: only after >65,535 unique extras in one process).
    pub(crate) fn refresh_local_extras_if_recycled(&mut self) {
        let cur_gen = grid::extra_recycle_gen();
        if self.local_extras_gen == cur_gen {
            return;
        }
        self.local_extras_gen = cur_gen;
        let ids: Vec<u16> = self.local_extras.keys().copied().collect();
        for id in ids {
            match grid::extra_entry(id) {
                Some(e) => {
                    self.local_extras.insert(id, e);
                }
                None => {
                    self.local_extras.remove(&id);
                }
            }
        }
    }

    /// Ensure interned extra `id` is mirrored in `self.local_extras`.
    #[inline]
    pub(crate) fn sync_local_extra_id(&mut self, id: u16) {
        if id == 0 {
            return;
        }
        self.refresh_local_extras_if_recycled();
        if let std::collections::hash_map::Entry::Vacant(slot) = self.local_extras.entry(id) {
            if let Some(e) = grid::extra_entry(id) {
                slot.insert(e);
            }
        }
    }

    /// Extra id (hyperlink + SGR 58 colour) for newly written cells.
    #[inline]
    pub(crate) fn pen_extra(&mut self) -> u16 {
        let cur_gen = grid::extra_recycle_gen();
        if self.pen_link != self.cur_link
            || self.pen_ulc != self.attrs.underline_color
            || (self.pen_x != 0 && self.pen_recycle_gen != cur_gen)
        {
            self.pen_link = self.cur_link;
            self.pen_ulc = self.attrs.underline_color;
            let id = grid::intern_extra("", self.cur_link, self.pen_ulc).unwrap_or(0);
            self.pen_x = id;
            self.pen_recycle_gen = grid::extra_recycle_gen();
            if id != 0 {
                self.record_local_extra(id, "", self.cur_link, self.pen_ulc);
            }
        }
        self.pen_x
    }

    #[inline]
    pub(crate) fn record_local_extra(&mut self, id: u16, cluster: &str, link: u16, ulc: Option<Color>) {
        if id == 0 {
            return;
        }
        self.refresh_local_extras_if_recycled();
        let ulc_packed = grid::pack_ulc(ulc);
        if let Some(existing) = self.local_extras.get(&id) {
            if existing.link == link && existing.ulc_packed == ulc_packed && existing.cluster == cluster {
                return;
            }
        }
        self.local_extras.insert(id, grid::Extra {
            cluster: cluster.to_string(),
            link,
            ulc,
            ulc_packed,
        });
    }

    /// Lock-free, zero-allocation lookup of a cell's extra data (combining
    /// cluster, OSC 8 hyperlink id, SGR 58 underline colour) for renderers.
    #[allow(dead_code)]
    #[inline]
    pub fn cell_extra(&self, cell: &Cell) -> ExtraRef<'_> {
        let id = cell.extra_id();
        if id == 0 {
            return ExtraRef::EMPTY;
        }
        let fresh = self.local_extras_gen == grid::extra_recycle_gen();
        if fresh {
            if let Some(e) = self.local_extras.get(&id) {
                grid::touch_extra_slot(id);
                return ExtraRef { cluster: e.cluster.as_str(), link: e.link, ulc: e.ulc };
            }
        }
        // Fallback when a cell was mutated outside Terminal or after global slot
        // recycling: read accurate link/ulc directly and verify any cached cluster.
        let link = cell.link();
        let ulc = cell.underline_color();
        let cluster = if fresh {
            self.local_extras.get(&id).map_or("", |e| e.cluster.as_str())
        } else if let Some(e) = self.local_extras.get(&id) {
            if grid::with_extra(id, |g| g.cluster == e.cluster).unwrap_or(false) {
                e.cluster.as_str()
            } else {
                ""
            }
        } else {
            ""
        };
        ExtraRef { cluster, link, ulc }
    }

    /// Lock-free OSC 8 hyperlink id lookup for a cell belonging to this terminal.
    #[inline]
    pub fn cell_link(&self, cell: &Cell) -> u16 {
        let id = cell.extra_id();
        if id == 0 {
            return 0;
        }
        if self.local_extras_gen == grid::extra_recycle_gen() {
            if let Some(e) = self.local_extras.get(&id) {
                grid::touch_extra_slot(id);
                return e.link;
            }
        }
        cell.link()
    }

    /// Lock-free SGR 58 underline colour lookup for a cell belonging to this terminal.
    #[allow(dead_code)]
    #[inline]
    pub fn cell_underline_color(&self, cell: &Cell) -> Option<Color> {
        let id = cell.extra_id();
        if id == 0 {
            return None;
        }
        if self.local_extras_gen == grid::extra_recycle_gen() {
            if let Some(e) = self.local_extras.get(&id) {
                grid::touch_extra_slot(id);
                return e.ulc;
            }
        }
        cell.underline_color()
    }

    /// Lock-free grapheme-cluster extra string lookup (`""` if none).
    #[allow(dead_code)]
    #[inline]
    pub fn cell_cluster(&self, cell: &Cell) -> &str {
        self.cell_extra(cell).cluster
    }

    /// Monotonic count of lines evicted from the front of `scrollback ++ grid`.
    #[allow(dead_code)] // Phase-3 hook for Selection::sync_terminal
    #[inline]
    pub fn evicted_lines(&self) -> u64 {
        self.evicted_lines
    }

    /// Monotonic epoch bumped whenever absolute selection coordinates are
    /// invalidated (width-changing reflow, alt-screen switch, clear_scrollback/buffer, RIS).
    #[allow(dead_code)] // Phase-3 hook for Selection::sync_terminal
    #[inline]
    pub fn selection_epoch(&self) -> u64 {
        self.selection_epoch
    }

    #[inline]
    pub(crate) fn invalidate_selection(&mut self) {
        self.selection_epoch = self.selection_epoch.wrapping_add(1);
    }

    /// Record that `n` lines were dropped from the top of `scrollback ++ grid`
    /// and shift blocks, semantic marks, and inline TUI frame tracking together.
    pub(crate) fn shift_top_lines(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.evicted_lines = self.evicted_lines.saturating_add(n as u64);
        self.blocks.shift_lines(n);
        self.shift_marks(n);
        self.shift_frame_top(n);
    }

    fn shift_marks(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.marks.retain_mut(|m| {
            if m.line < n {
                false
            } else {
                m.line -= n;
                true
            }
        });
    }

    // ── Dirty / scroll damage tracking (for incremental CPU & GPU renderers) ──

    /// Fast composite generation signature of all visually observable state
    /// (grid cells, cursor, scrollback offset, reverse video, palette, images).
    /// Renderers can compare this against their last painted generation to skip
    /// unchanged panes in O(1).
    #[allow(dead_code)]
    #[inline]
    pub fn content_gen(&self) -> u64 {
        const SEED: u64 = 0x517c_c1b7_2722_0a95;
        let mix = |h: u64, v: u64| (h.rotate_left(5) ^ v).wrapping_mul(SEED);
        let mut h = mix(self.grid.content_gen(), self.scroll_gen);
        h = mix(h, (self.cursor_row as u64) << 32 | self.cursor_col as u64);
        h = mix(
            h,
            (self.cursor_visible as u64)
                | (self.cursor_style as u64) << 1
                | (self.reverse_screen as u64) << 4
                | (self.using_alt_screen as u64) << 5
                | (self.palette_gen as u64) << 32,
        );
        h = mix(h, (self.scroll_offset as u64) << 32 | self.scrollback.len() as u64);
        mix(h, self.image_store.generation())
    }

    /// Monotonic counter bumped on every scroll operation.
    #[allow(dead_code)]
    #[inline]
    pub fn scroll_gen(&self) -> u64 {
        self.scroll_gen
    }

    /// Whether [`Terminal::take_scroll_delta`] reflects a pure full-screen
    /// scroll shift (no intervening partial-region scroll, clear, or resize).
    #[allow(dead_code)]
    #[inline]
    pub fn can_scroll_shift(&self) -> bool {
        self.scroll_shift_valid && self.scroll_delta != 0 && self.scroll_offset == 0
    }

    /// Inspect the accumulated full-screen scroll delta without consuming it.
    #[allow(dead_code)]
    #[inline]
    pub fn peek_scroll_delta(&self) -> i32 {
        if self.scroll_shift_valid { self.scroll_delta } else { 0 }
    }

    /// Consume and reset the accumulated full-screen scroll delta (`>0` lines
    /// scrolled up, `<0` lines scrolled down; `0` if none or invalidated).
    #[allow(dead_code)]
    #[inline]
    pub fn take_scroll_delta(&mut self) -> i32 {
        let d = if self.scroll_shift_valid { self.scroll_delta } else { 0 };
        self.scroll_delta = 0;
        self.scroll_shift_valid = true;
        d
    }

    /// Mark that the accumulated scroll delta cannot be used for a pixel shift.
    #[inline]
    pub(crate) fn invalidate_scroll_shift(&mut self) {
        self.scroll_shift_valid = false;
        self.scroll_delta = 0;
    }

    /// Whether visible row `row` has been mutated since [`Terminal::clear_dirty`].
    #[allow(dead_code)]
    #[inline]
    pub fn row_dirty(&self, row: usize) -> bool {
        self.grid.row_dirty(row)
    }

    /// Clear per-row dirty flags and re-arm pure scroll-delta accumulation.
    #[allow(dead_code)]
    #[inline]
    pub fn clear_dirty(&mut self) {
        self.grid.clear_dirty();
        self.scroll_delta = 0;
        self.scroll_shift_valid = true;
    }

    // ── Character output ──

    pub fn put_char(&mut self, c: char) {
        use unicode_width::UnicodeWidthChar;

        // Apply charset mapping (G0/G1 line drawing)
        let charset = if self.active_charset == 0 { self.g0_charset } else { self.g1_charset };
        let c = if charset == Charset::LineDrawing { map_line_drawing(c) } else { c };
        let ascii = (' '..='~').contains(&c);

        if self.scroll_on_output && self.scroll_offset != 0 {
            self.scroll_to_bottom();
        }

        // Combining marks, variation selectors, ZWJ sequences, skin tones and
        // regional-indicator pairs join the previous cell instead of advancing.
        if !ascii && self.try_attach(c) {
            return;
        }

        let char_width = if ascii { 1 } else { c.width().unwrap_or(1).max(1).min(self.cols) };

        if self.wrap_next {
            self.wrap_next = false;
            if self.autowrap {
                self.soft_wrap(false);
            }
            // DECAWM off: the next glyph overwrites the last column.
        }

        // Wrap if wide char won't fit on current line
        if self.cursor_col + char_width > self.cols {
            if self.autowrap {
                self.soft_wrap(true);
            } else {
                return;
            }
        }

        // Insert mode: shift existing chars right before writing, repairing
        // any wide char split at `cursor_col` or pushed off the right edge.
        if self.insert_mode {
            let r = self.cursor_row;
            let cols = self.cols;
            let col = self.cursor_col;
            let shift = char_width.min(cols - col);
            if shift > 0 {
                let row = &mut self.grid.rows[r];
                if col > 0 && row[col].c == '\0' && !row[col].is_spacer() {
                    row[col - 1] = Cell::default();
                    row[col] = Cell::default();
                }
                let cut = cols - shift;
                if cut > col && row[cut].c == '\0' && !row[cut].is_spacer() {
                    row[cut - 1] = Cell::default();
                }
                row[col..].rotate_right(shift);
                row[col..col + shift].fill(Cell::default());
                self.grid.raise(r, cols);
            }
        }

        let col = self.cursor_col;
        let x = self.pen_extra();
        let cell = Cell::with_pen(c, self.fg, self.bg, self.attrs.bits(), x);
        let cols = self.cols;
        let r = self.cursor_row;
        let mut cleared_extra = 0u16;
        {
            let row = &mut self.grid.rows[r];
            // Overwriting the right half of a wide char orphans its left half.
            // (An end-of-row spacer is not the right half of anything.)
            if row[col].c == '\0' && !row[col].is_spacer() && col > 0 {
                row[col - 1].c = ' ';
                row[col - 1].clear_cluster();
                cleared_extra = row[col - 1].extra_id();
            }
            row[col] = cell;
            // Wide char: mark next cell as continuation placeholder
            if char_width == 2 && col + 1 < cols {
                let mut cont = cell;
                cont.c = '\0';
                row[col + 1] = cont;
            }
            // Overwriting the left half of a wide char orphans its continuation.
            let after = col + char_width;
            if after < cols && row[after].c == '\0' && !row[after].is_spacer() {
                row[after].c = ' ';
            }
        }
        if cleared_extra != 0 {
            self.sync_local_extra_id(cleared_extra);
        }
        self.grid.raise(r, (col + char_width).min(cols));
        self.last_printed = Some(c);

        self.cursor_col += char_width;
        if self.cursor_col >= self.cols {
            self.cursor_col = self.cols - 1;
            self.wrap_next = true;
        }
    }

    /// Auto-wrap: flag the current row as soft-wrapped (for reflow) and move
    /// to the start of the next line. `spacer` leaves a placeholder in the
    /// last column when a wide glyph did not fit.
    fn soft_wrap(&mut self, spacer: bool) {
        let last = self.cols - 1;
        let (fg, bg) = (self.fg, self.bg);
        let r = self.cursor_row;
        let row = &mut self.grid.rows[r];
        if spacer && self.cursor_col <= last {
            let mut sp = Cell::blank_with(fg, bg);
            sp.c = '\0';
            sp.set_spacer(true);
            row[last] = sp;
        }
        row[last].set_wrap(true);
        self.grid.raise(r, last + 1);
        self.cursor_col = 0;
        self.linefeed();
    }

    /// Previous written cell (the one a combining mark would attach to).
    fn prev_cell_pos(&self) -> Option<(usize, usize)> {
        let row = self.cursor_row;
        let mut col = if self.wrap_next {
            self.cursor_col
        } else if self.cursor_col == 0 {
            return None;
        } else {
            self.cursor_col - 1
        };
        if self.grid[row][col].c == '\0' && col > 0 {
            col -= 1;
        }
        Some((row, col))
    }

    /// Try to attach `c` to the previous cell's grapheme cluster. Returns
    /// true when `c` was consumed (attached or swallowed).
    fn try_attach(&mut self, c: char) -> bool {
        use unicode_width::UnicodeWidthChar;
        let cp = c as u32;
        let zero_w = c.width() == Some(0) && cp >= 0x80;
        let tone = (0x1F3FB..=0x1F3FF).contains(&cp);
        let ri = (0x1F1E6..=0x1F1FF).contains(&cp);
        let maybe_joined = cp >= 0x80;
        if !(zero_w || tone || ri || maybe_joined) {
            return false;
        }
        let Some((r, col)) = self.prev_cell_pos() else {
            // A lone combining mark at the start of a line has nothing to join.
            return zero_w;
        };
        let prev = self.grid[r][col];
        if prev.c == '\0' {
            return zero_w;
        }
        let prev_extra = prev.extra();
        let joined = prev_extra.ends_with('\u{200d}');
        let attach = if zero_w || joined {
            true
        } else if ri {
            (0x1F1E6..=0x1F1FF).contains(&(prev.c as u32)) && !prev.has_cluster()
        } else if tone {
            prev.c as u32 >= 0x203C
        } else {
            false
        };
        if !attach {
            return false;
        }
        let attached_to_cluster = prev_extra.chars().count() < 16;
        if attached_to_cluster {
            let mut ne = prev_extra;
            ne.push(c);
            self.grid.rows[r][col].set_cluster(&ne);
            let x = self.grid.rows[r][col].extra_id();
            if x != 0 {
                let link = prev.link();
                let ulc = prev.underline_color();
                self.record_local_extra(x, &ne, link, ulc);
            }
            self.grid.raise(r, (col + 1).min(self.cols));
        }
        // Emoji presentation (VS16) and regional-indicator pairs are wide.
        let widen = (c == '\u{fe0f}' && prev.c as u32 >= 0xA9) || ri;
        if attached_to_cluster && widen && prev.c.width() == Some(1) && r == self.cursor_row {
            if !self.wrap_next && self.cursor_col == col + 1 && col + 1 < self.cols {
                let mut cont = prev;
                cont.c = '\0';
                cont.clear_cluster();
                cont.set_wrap(false);
                let cont_x = cont.extra_id();
                self.grid.rows[r][col + 1] = cont;
                if col + 2 < self.cols
                    && self.grid.rows[r][col + 2].c == '\0'
                    && !self.grid.rows[r][col + 2].is_spacer()
                {
                    self.grid.rows[r][col + 2].c = ' ';
                }
                if cont_x != 0 {
                    self.sync_local_extra_id(cont_x);
                }
                self.grid.raise(r, (col + 2).min(self.cols));
                self.cursor_col += 1;
                if self.cursor_col >= self.cols {
                    self.cursor_col = self.cols - 1;
                    self.wrap_next = true;
                }
            } else if self.wrap_next
                && col + 1 == self.cols
                && self.cursor_col == col
                && self.autowrap
                && self.cols >= 2
            {
                let mut moved = self.grid.rows[r][col];
                moved.set_wrap(false);
                let mut cont = prev;
                cont.c = '\0';
                cont.clear_cluster();
                cont.set_wrap(false);
                let cont_x = cont.extra_id();

                self.wrap_next = false;
                self.soft_wrap(true);
                let nr = self.cursor_row;
                self.grid.rows[nr][0] = moved;
                self.grid.rows[nr][1] = cont;
                if 2 < self.cols
                    && self.grid.rows[nr][2].c == '\0'
                    && !self.grid.rows[nr][2].is_spacer()
                {
                    self.grid.rows[nr][2].c = ' ';
                }
                if cont_x != 0 {
                    self.sync_local_extra_id(cont_x);
                }
                self.grid.raise(nr, 2);
                if self.cols == 2 {
                    self.cursor_col = 1;
                    self.wrap_next = true;
                } else {
                    self.cursor_col = 2;
                    self.wrap_next = false;
                }
            }
        }
        true
    }

    // ── Cursor movement ──

    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols - 1);
        self.wrap_next = false;
    }

    /// CUP / HVP / VPA addressing: honours DECOM (relative to the scroll
    /// region, confined to it). Rows and columns are 0-based.
    pub fn set_cursor_addressed(&mut self, row: usize, col: usize) {
        let row = self.addressed_row(row);
        self.set_cursor(row, col);
    }

    /// VPA: move to an addressed row keeping the column.
    pub fn set_row_addressed(&mut self, row: usize) {
        let row = self.addressed_row(row);
        self.cursor_row = row;
        self.wrap_next = false;
    }

    fn addressed_row(&self, row: usize) -> usize {
        if self.origin_mode {
            (self.scroll_top + row).min(self.scroll_bottom)
        } else {
            row.min(self.rows - 1)
        }
    }

    pub fn cursor_up(&mut self, n: usize) {
        // Stops at the top margin when the cursor is inside the scroll region.
        let limit = if self.cursor_row >= self.scroll_top { self.scroll_top } else { 0 };
        self.cursor_row = self.cursor_row.saturating_sub(n).max(limit);
        self.wrap_next = false;
    }

    pub fn cursor_down(&mut self, n: usize) {
        let limit = if self.cursor_row <= self.scroll_bottom { self.scroll_bottom } else { self.rows - 1 };
        self.cursor_row = (self.cursor_row + n).min(limit);
        self.wrap_next = false;
    }

    pub fn cursor_forward(&mut self, n: usize) {
        self.cursor_col = (self.cursor_col + n).min(self.cols - 1);
        self.wrap_next = false;
    }

    pub fn cursor_back(&mut self, n: usize) {
        self.cursor_col = self.cursor_col.saturating_sub(n);
        self.wrap_next = false;
    }

    pub(crate) fn active_saved_cursor_mut(&mut self) -> &mut SavedCursor {
        if self.using_alt_screen { &mut self.saved_alt } else { &mut self.saved }
    }

    /// DECSC: cursor position, rendition, charsets, origin mode, pending wrap.
    /// Main and alternate screens keep independent saved cursor slots.
    pub fn save_cursor(&mut self) {
        let sc = SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            fg: self.fg,
            bg: self.bg,
            attrs: self.attrs,
            origin: self.origin_mode,
            g0: self.g0_charset,
            g1: self.g1_charset,
            active_charset: self.active_charset,
            wrap_next: self.wrap_next,
        };
        *self.active_saved_cursor_mut() = sc;
    }

    /// DECRC.
    pub fn restore_cursor(&mut self) {
        let s = if self.using_alt_screen { self.saved_alt } else { self.saved };
        self.cursor_row = s.row.min(self.rows - 1);
        self.cursor_col = s.col.min(self.cols - 1);
        self.fg = s.fg;
        self.bg = s.bg;
        self.attrs = s.attrs;
        self.origin_mode = s.origin;
        self.g0_charset = s.g0;
        self.g1_charset = s.g1;
        self.active_charset = s.active_charset;
        self.wrap_next = s.wrap_next;
    }

    // ── Line control ──

    pub fn linefeed(&mut self) {
        self.wrap_next = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cursor_row < self.rows - 1 {
            self.cursor_row += 1;
        }
    }

    pub fn carriage_return(&mut self) {
        self.cursor_col = 0;
        self.wrap_next = false;
    }

    pub fn backspace(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
            self.wrap_next = false;
        }
    }

    pub fn tab(&mut self) {
        self.tab_forward(1);
    }

    /// CHT / HT: advance `n` tab stops.
    pub fn tab_forward(&mut self, n: usize) {
        for _ in 0..n.min(self.cols) {
            loop {
                self.cursor_col += 1;
                if self.cursor_col >= self.cols {
                    self.cursor_col = self.cols - 1;
                    break;
                }
                if self.tab_stops.get(self.cursor_col).copied().unwrap_or(false) {
                    break;
                }
            }
        }
        self.wrap_next = false;
    }

    /// CBT: retreat `n` tab stops.
    pub fn tab_backward(&mut self, n: usize) {
        for _ in 0..n.min(self.cols) {
            loop {
                if self.cursor_col == 0 {
                    break;
                }
                self.cursor_col -= 1;
                if self.tab_stops.get(self.cursor_col).copied().unwrap_or(false) {
                    break;
                }
            }
        }
        self.wrap_next = false;
    }

    /// HTS: set a tab stop at the cursor column.
    pub fn set_tab_stop(&mut self) {
        if let Some(t) = self.tab_stops.get_mut(self.cursor_col) {
            *t = true;
        }
    }

    /// TBC: 0 = clear stop at cursor, 3 = clear all.
    pub fn clear_tab_stops(&mut self, mode: u16) {
        match mode {
            0 => {
                if let Some(t) = self.tab_stops.get_mut(self.cursor_col) {
                    *t = false;
                }
            }
            3 => self.tab_stops.iter_mut().for_each(|t| *t = false),
            _ => {}
        }
    }

    pub fn reverse_index(&mut self) {
        self.wrap_next = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_down(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
        self.note_sync_cursor();
    }

    // ── Erase ──

    /// Erase `start..end` on row `r` with `blank`, expanding by one cell at
    /// either boundary if erasing would split a wide character in half.
    fn erase_span(&mut self, r: usize, start: usize, end: usize, blank: Cell) {
        let cols = self.cols;
        let end = end.min(cols);
        if start >= end || start >= cols {
            return;
        }
        let row = &self.grid.rows[r];
        let fill_start = if start > 0 && row[start].c == '\0' && !row[start].is_spacer() {
            start - 1
        } else {
            start
        };
        let fill_end = if end < cols && row[end].c == '\0' && !row[end].is_spacer() {
            end + 1
        } else {
            end
        };
        self.grid.fill_span(r, fill_start, fill_end, blank);
    }

    pub fn erase_display(&mut self, mode: u16) {
        let blank = Cell::blank_with(self.fg, self.bg);
        let cols = self.cols;
        match mode {
            0 => {
                self.erase_span(self.cursor_row, self.cursor_col, cols, blank);
                for row in (self.cursor_row + 1)..self.rows {
                    self.grid.fill_row(row, blank);
                }
            }
            1 => {
                for row in 0..self.cursor_row {
                    self.grid.fill_row(row, blank);
                }
                let end = self.cursor_col.min(cols - 1) + 1;
                self.erase_span(self.cursor_row, 0, end, blank);
            }
            3 => self.clear_scrollback(),
            2 => {
                self.frame_top = None;
                self.invalidate_scroll_shift();
                self.image_store.clear();
                for row in 0..self.grid.rows.len() {
                    self.grid.fill_row(row, blank);
                }
                if !self.using_alt_screen {
                    // `clear` / Ctrl+L: no block chrome over the blank screen.
                    self.blocks.on_screen_erased(self.scrollback.len());
                }
            }
            _ => {}
        }
    }

    pub fn erase_line(&mut self, mode: u16) {
        let blank = Cell::blank_with(self.fg, self.bg);
        let (r, cols) = (self.cursor_row, self.cols);
        match mode {
            0 => self.erase_span(r, self.cursor_col, cols, blank),
            1 => {
                let end = self.cursor_col.min(cols - 1) + 1;
                self.erase_span(r, 0, end, blank);
            }
            2 => self.grid.fill_row(r, blank),
            _ => {}
        }
    }

    pub fn erase_chars(&mut self, n: usize) {
        let blank = Cell::blank_with(self.fg, self.bg);
        let end = (self.cursor_col + n).min(self.cols);
        self.erase_span(self.cursor_row, self.cursor_col, end, blank);
    }

    // ── Insert / Delete ──

    pub fn insert_chars(&mut self, n: usize) {
        let blank = Cell::blank_with(self.fg, self.bg);
        let col = self.cursor_col;
        let cols = self.cols;
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }
        let r = self.cursor_row;
        let row = &mut self.grid.rows[r];
        // Inserting inside the right half of a wide char orphans its left half.
        if col > 0 && row[col].c == '\0' && !row[col].is_spacer() {
            row[col - 1] = blank;
            row[col] = blank;
        }
        // Shifting right may push only the right half of a wide char off the edge.
        let cut = cols - n;
        if cut > col && row[cut].c == '\0' && !row[cut].is_spacer() {
            row[cut - 1] = blank;
        }
        row[col..].rotate_right(n);
        row[col..col + n].fill(blank);
        self.grid.raise(r, cols);
        self.wrap_next = false;
    }

    pub fn delete_chars(&mut self, n: usize) {
        let blank = Cell::blank_with(self.fg, self.bg);
        let col = self.cursor_col;
        let cols = self.cols;
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }
        let r = self.cursor_row;
        let row = &mut self.grid.rows[r];
        // Deleting starting at the right half of a wide char orphans its left half.
        if col > 0 && row[col].c == '\0' && !row[col].is_spacer() {
            row[col - 1] = blank;
        }
        // Deleting the left half of a wide char orphans the continuation shifting left.
        if col + n < cols && row[col + n].c == '\0' && !row[col + n].is_spacer() {
            row[col + n] = blank;
        }
        row[col..].rotate_left(n);
        row[cols - n..].fill(blank);
        if !blank.is_default_blank() {
            self.grid.raise(r, cols);
        } else {
            self.grid.mark_row_dirty(r);
        }
        self.wrap_next = false;
    }

    pub fn insert_lines(&mut self, n: usize) {
        if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
            let n = n.min(self.scroll_bottom - self.cursor_row + 1);
            self.cursor_col = 0;
            self.wrap_next = false;
            let blank = Cell::blank_with(self.fg, self.bg);
            // The bottom `n` rows fall off; their allocations become the new blank rows.
            let (top, bottom) = (self.cursor_row, self.scroll_bottom);
            self.grid.refresh_hints();
            self.grid.rows[top..=bottom].rotate_right(n);
            self.grid.hi[top..=bottom].rotate_right(n);
            self.grid.dirty_rows[top..=bottom].fill(true);
            for r in top..top + n {
                self.grid.fill_row(r, blank);
            }
            self.invalidate_scroll_shift();
        }
    }

    pub fn delete_lines(&mut self, n: usize) {
        if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
            let n = n.min(self.scroll_bottom - self.cursor_row + 1);
            self.cursor_col = 0;
            self.wrap_next = false;
            let blank = Cell::blank_with(self.fg, self.bg);
            let (top, bottom) = (self.cursor_row, self.scroll_bottom);
            self.grid.refresh_hints();
            self.grid.rows[top..=bottom].rotate_left(n);
            self.grid.hi[top..=bottom].rotate_left(n);
            self.grid.dirty_rows[top..=bottom].fill(true);
            for r in bottom + 1 - n..=bottom {
                self.grid.fill_row(r, blank);
            }
            self.invalidate_scroll_shift();
        }
    }

    // ── Scrolling ──

    pub fn scroll_up(&mut self, n: usize) {
        let n = n.min(self.scroll_bottom - self.scroll_top + 1);
        if self.scroll_top >= self.scroll_bottom || n == 0 {
            return;
        }
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        let full_screen = top == 0 && bottom + 1 == self.rows;
        let blank = Cell::blank_with(self.fg, self.bg);
        let blank_is_default = blank.is_default_blank();
        let keep_history = top == 0 && !self.using_alt_screen && self.max_scrollback > 0;
        self.grid.refresh_hints();
        for _ in 0..n {
            // Rotate the top row to the bottom: only the row headers move, the
            // cell storage stays put and is recycled as the new blank line.
            self.grid.rows[top..=bottom].rotate_left(1);
            self.grid.hi[top..=bottom].rotate_left(1);
            self.grid.dirty_rows[top..=bottom].rotate_left(1);
            if !keep_history {
                if top == 0 && !self.using_alt_screen {
                    self.shift_top_lines(1);
                }
                self.grid.fill_row(bottom, blank);
                continue;
            }
            // Scrollback keeps only the used part of the row (`hi` bounds it, so
            // the blank tail is never even read), in a buffer recycled from the
            // line evicted from the other end: no malloc/free per scrolled line.
            let hi = self.grid.hi[bottom] as usize;
            let keep = grid::trimmed_len(&self.grid.rows[bottom][..hi]);
            if self.scrollback.len() >= self.max_scrollback {
                self.shift_top_lines(1);
                if let Some(old) = self.scrollback.pop_front() {
                    self.recycle_row(old);
                }
            }
            let mut stored = self.take_row_buf(keep);
            stored.extend_from_slice(&self.grid.rows[bottom][..keep]);
            self.scrollback.push_back(stored);
            // Keep a scrolled-up viewport pinned to the exact lines the user is
            // reading unless `scroll_on_output` is enabled.
            if self.scroll_offset > 0 {
                if self.scroll_on_output {
                    self.scroll_offset = 0;
                } else {
                    self.scroll_offset = (self.scroll_offset + 1).min(self.scrollback.len());
                }
            }
            // Cells at `hi..` are already default blanks.
            if blank_is_default {
                self.grid.rows[bottom][..hi].fill(blank);
                self.grid.hi[bottom] = 0;
                self.grid.mark_row_dirty(bottom);
            } else {
                self.grid.fill_row(bottom, blank);
            }
        }
        self.scroll_gen = self.scroll_gen.wrapping_add(1);
        if full_screen && self.scroll_shift_valid {
            self.scroll_delta = self.scroll_delta.saturating_add(n as i32);
        } else {
            if !full_screen {
                self.grid.dirty_rows[top..=bottom].fill(true);
            }
            self.invalidate_scroll_shift();
        }
    }

    /// Coarse capacity class index for a scrollback row of `len` cells.
    #[inline]
    fn row_class(len: usize) -> Option<usize> {
        ROW_CLASSES.iter().position(|&cap| cap >= len)
    }

    /// Exact capacity class index for a pooled buffer's capacity (only buffers
    /// matching one of `ROW_CLASSES` are recycled).
    #[inline]
    fn exact_row_class(cap: usize) -> Option<usize> {
        if cap == 0 {
            return None;
        }
        ROW_CLASSES.binary_search(&cap).ok()
    }

    /// An empty buffer able to hold `len` cells, from the spare pool when possible.
    pub(crate) fn take_row_buf(&mut self, len: usize) -> Vec<Cell> {
        if len == 0 {
            return Vec::new();
        }
        if let Some(class) = Self::row_class(len) {
            if let Some(v) = self.row_pool.get_mut(class).and_then(|p| p.pop()) {
                return v;
            }
            return Vec::with_capacity(ROW_CLASSES[class]);
        }
        Vec::with_capacity(len)
    }

    /// Return an evicted scrollback row's buffer to the spare pool.
    pub(crate) fn recycle_row(&mut self, mut v: Vec<Cell>) {
        v.clear();
        let Some(class) = Self::exact_row_class(v.capacity()) else {
            return;
        };
        if self.row_pool.len() <= class {
            self.row_pool.resize_with(class + 1, Vec::new);
        }
        if self.row_pool[class].len() < ROW_POOL_PER_CLASS {
            self.row_pool[class].push(v);
        }
    }

    pub fn scroll_down(&mut self, n: usize) {
        let n = n.min(self.scroll_bottom - self.scroll_top + 1);
        if self.scroll_top >= self.scroll_bottom || n == 0 {
            return;
        }
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        let full_screen = top == 0 && bottom + 1 == self.rows;
        let blank = Cell::blank_with(self.fg, self.bg);
        self.grid.refresh_hints();
        for _ in 0..n {
            self.grid.rows[top..=bottom].rotate_right(1);
            self.grid.hi[top..=bottom].rotate_right(1);
            self.grid.dirty_rows[top..=bottom].rotate_right(1);
            self.grid.fill_row(top, blank);
        }
        self.scroll_gen = self.scroll_gen.wrapping_add(1);
        if full_screen && self.scroll_shift_valid {
            self.scroll_delta = self.scroll_delta.saturating_sub(n as i32);
        } else {
            if !full_screen {
                self.grid.dirty_rows[top..=bottom].fill(true);
            }
            self.invalidate_scroll_shift();
        }
    }

    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        let top = top.min(self.rows - 1);
        let bottom = bottom.min(self.rows - 1);
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
            self.set_cursor_addressed(0, 0);
        }
    }

    // ── Alternate screen ──

    pub fn enter_alt_screen(&mut self) {
        if !self.using_alt_screen {
            self.alt_cursor = (self.cursor_row, self.cursor_col);
            self.main_scroll_region = (self.scroll_top, self.scroll_bottom);
            std::mem::swap(&mut self.grid, &mut self.alt_grid);
            self.cursor_row = 0;
            self.cursor_col = 0;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows.saturating_sub(1);
            self.wrap_next = false;
            self.scroll_offset = 0;
            self.saved_alt = SavedCursor::default();
            self.using_alt_screen = true;
            for r in 0..self.grid.rows.len() {
                self.grid.fill_row(r, Cell::default());
            }
            self.grid.mark_all_dirty();
            self.invalidate_scroll_shift();
            self.invalidate_selection();
        }
    }

    pub fn exit_alt_screen(&mut self) {
        if self.using_alt_screen {
            std::mem::swap(&mut self.grid, &mut self.alt_grid);
            self.cursor_row = self.alt_cursor.0.min(self.rows - 1);
            self.cursor_col = self.alt_cursor.1.min(self.cols - 1);
            let max_r = self.rows.saturating_sub(1);
            let (mt, mb) = (self.main_scroll_region.0.min(max_r), self.main_scroll_region.1.min(max_r));
            if mt < mb {
                self.scroll_top = mt;
                self.scroll_bottom = mb;
            } else {
                self.scroll_top = 0;
                self.scroll_bottom = max_r;
            }
            self.wrap_next = false;
            self.scroll_offset = 0;
            self.using_alt_screen = false;
            self.grid.mark_all_dirty();
            self.invalidate_scroll_shift();
            self.invalidate_selection();
        }
    }

    // ── Resize / Reset ──

    /// Full reset (RIS). Keeps the theme-reported colours and scrollback size
    /// the app configured.
    pub fn reset(&mut self) {
        let mut fresh = Self::new(self.cols, self.rows);
        fresh.max_scrollback = self.max_scrollback;
        fresh.scroll_on_output = self.scroll_on_output;
        fresh.evicted_lines = self.evicted_lines;
        fresh.selection_epoch = self.selection_epoch.wrapping_add(1);
        fresh.reported_fg = self.reported_fg;
        fresh.reported_bg = self.reported_bg;
        fresh.reported_cursor = self.reported_cursor;
        fresh.reported_palette = self.reported_palette;
        *self = fresh;
    }

    // ── Scrollback ──

    /// Fill `out` with references to the currently visible rows without
    /// allocating a fresh `Vec` each frame.
    pub fn visible_rows_into<'a>(&'a self, out: &mut Vec<&'a Vec<Cell>>) {
        out.clear();
        if self.using_alt_screen || self.scroll_offset == 0 {
            out.extend(self.grid.iter());
        } else {
            let total = self.scrollback.len() + self.grid.len();
            let end = total.saturating_sub(self.scroll_offset);
            let start = end.saturating_sub(self.rows);
            out.reserve(end.saturating_sub(start));
            for i in start..end {
                if i < self.scrollback.len() {
                    out.push(&self.scrollback[i]);
                } else {
                    let grid_idx = i - self.scrollback.len();
                    if grid_idx < self.grid.len() {
                        out.push(&self.grid[grid_idx]);
                    }
                }
            }
        }
    }

    pub fn visible_rows(&self) -> Vec<&Vec<Cell>> {
        let mut rows = Vec::with_capacity(self.rows);
        self.visible_rows_into(&mut rows);
        rows
    }

    pub fn scroll_view_up(&mut self, n: usize) {
        if self.using_alt_screen {
            return;
        }
        let prev = self.scroll_offset;
        self.scroll_offset = (self.scroll_offset + n).min(self.scrollback.len());
        if self.scroll_offset != prev {
            self.scroll_gen = self.scroll_gen.wrapping_add(1);
            self.invalidate_scroll_shift();
        }
    }

    pub fn scroll_view_down(&mut self, n: usize) {
        let prev = self.scroll_offset;
        self.scroll_offset = self.scroll_offset.saturating_sub(n);
        if self.scroll_offset != prev {
            self.scroll_gen = self.scroll_gen.wrapping_add(1);
            self.invalidate_scroll_shift();
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        if self.scroll_offset != 0 {
            self.scroll_offset = 0;
            self.scroll_gen = self.scroll_gen.wrapping_add(1);
            self.invalidate_scroll_shift();
        }
    }

    pub fn is_scrolled_back(&self) -> bool {
        self.scroll_offset > 0
    }

    /// True while the alternate screen (vim, less, ...) is showing.
    pub fn is_alt_screen(&self) -> bool {
        self.using_alt_screen
    }

    /// DECKPAM / DECKPNM application keypad mode (`ESC =` / `ESC >`).
    pub fn app_keypad(&self) -> bool {
        self.app_keypad
    }

    /// Row `abs` of `scrollback ++ grid` (absolute line index).
    pub fn abs_line(&self, abs: usize) -> Option<&[Cell]> {
        let sb = self.scrollback.len();
        if abs < sb {
            self.scrollback.get(abs).map(|r| r.as_slice())
        } else {
            self.grid.get(abs - sb).map(|r| r.as_slice())
        }
    }

    /// Absolute index of the first visible row for the current scroll offset.
    pub fn view_top_abs(&self) -> usize {
        self.scrollback.len().saturating_sub(self.scroll_offset)
    }

    /// Erase scrollback and the visible screen (Clear Buffer). The cursor
    /// keeps its position; the shell is expected to redraw its prompt.
    pub fn clear_buffer(&mut self) {
        // Absolute line numbers (command blocks) shift down by what we drop.
        let dropped = self.scrollback.len();
        while let Some(old) = self.scrollback.pop_front() {
            self.recycle_row(old);
        }
        self.scroll_offset = 0;
        self.image_store.clear();
        let blank = Cell::blank_with(self.fg, self.bg);
        for r in 0..self.grid.rows.len() {
            self.grid.fill_row(r, blank);
        }
        self.invalidate_scroll_shift();
        self.scroll_gen = self.scroll_gen.wrapping_add(1);
        self.evicted_lines = self.evicted_lines.saturating_add(dropped as u64);
        self.blocks.on_buffer_cleared(dropped);
        self.marks.clear();
        self.frame_top = None;
        self.sync_min_line = None;
        self.invalidate_selection();
    }

    /// ED 3: drop the scrollback only (the visible screen is untouched).
    pub fn clear_scrollback(&mut self) {
        let dropped = self.scrollback.len();
        while let Some(old) = self.scrollback.pop_front() {
            self.recycle_row(old);
        }
        self.scroll_offset = 0;
        self.scroll_gen = self.scroll_gen.wrapping_add(1);
        self.shift_top_lines(dropped);
        self.invalidate_selection();
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    // ── Kitty graphics (APC) ──

    /// Feed one raw PTY byte to the out-of-band APC scanner. See [`ApcScan`]
    /// for why this has to happen outside of `vte`'s `Perform` callbacks.
    /// Returns `true` iff this byte was `0x07` (BEL) terminating an APC
    /// string, so callers driving `vte::Parser` in parallel can feed a
    /// synthetic `ESC \` to exit `vte`'s `SosPmApcString` state (which does
    /// not treat `0x07` as a string terminator).
    pub fn feed_apc_byte(&mut self, byte: u8) -> bool {
        const MAX_APC_LEN: usize = 64 * 1024 * 1024;
        // VT500/ECMA-48: CAN (0x18) and SUB (0x1a) immediately abort any in-flight
        // escape or control string (including APC).
        if byte == 0x18 || byte == 0x1a {
            if self.apc_scan != ApcScan::Idle {
                self.clear_apc_buffer();
                self.apc_scan = ApcScan::Idle;
            }
            return false;
        }
        match self.apc_scan {
            ApcScan::Idle => {
                if byte == 0x1b {
                    self.apc_scan = ApcScan::Esc;
                }
            }
            ApcScan::Esc => match byte {
                b'_' => {
                    self.clear_apc_buffer();
                    self.apc_scan = ApcScan::Apc;
                }
                // Match `vte`'s `Escape` state: ESC, C0 controls (except CAN/SUB
                // handled above), and DEL (0x7f) execute/ignore in place without
                // leaving `Escape`.
                0x00..=0x17 | 0x19 | 0x1b | 0x1c..=0x1f | 0x7f => {}
                _ => self.apc_scan = ApcScan::Idle,
            },
            ApcScan::Apc => match byte {
                0x1b => self.apc_scan = ApcScan::ApcEsc,
                // C1 ST (0x9c) terminates `SosPmApcString` natively in `vte`.
                0x9c => {
                    self.dispatch_apc();
                    self.apc_scan = ApcScan::Idle;
                }
                // Lenient: accept BEL as a terminator too; signal caller so it
                // can exit `vte`'s `SosPmApcString` with synthetic `ESC \`.
                0x07 => {
                    self.dispatch_apc();
                    self.apc_scan = ApcScan::Idle;
                    return true;
                }
                _ => {
                    if self.apc_buffer.len() < MAX_APC_LEN {
                        self.apc_buffer.push(byte);
                    }
                }
            },
            ApcScan::ApcEsc => match byte {
                b'\\' => {
                    self.dispatch_apc();
                    self.apc_scan = ApcScan::Idle;
                }
                b'_' => {
                    // Unterminated APC followed directly by a fresh `ESC _`.
                    self.clear_apc_buffer();
                    self.apc_scan = ApcScan::Apc;
                }
                // Stay in `ApcEsc` across extra ESC or C0/DEL bytes, matching `vte`.
                0x00..=0x17 | 0x19 | 0x1b | 0x1c..=0x1f | 0x7f => {}
                _ => {
                    // Not a valid ST after all — abandon this APC string.
                    self.clear_apc_buffer();
                    self.apc_scan = ApcScan::Idle;
                }
            },
        }
        false
    }

    pub(super) fn clear_apc_buffer(&mut self) {
        const APC_RETAIN_CAP: usize = 64 * 1024;
        self.apc_buffer.clear();
        if self.apc_buffer.capacity() > APC_RETAIN_CAP {
            self.apc_buffer.shrink_to(APC_RETAIN_CAP);
        }
    }

    fn dispatch_apc(&mut self) {
        if self.apc_buffer.first() == Some(&b'G') {
            let (row, col) = (self.cursor_row, self.cursor_col);
            self.image_store.handle_kitty_command(row, col, &self.apc_buffer[1..]);
        }
        self.clear_apc_buffer();
    }
}

fn map_line_drawing(c: char) -> char {
    match c {
        'j' => '┘', 'k' => '┐', 'l' => '┌', 'm' => '└',
        'n' => '┼', 'q' => '─', 't' => '├', 'u' => '┤',
        'v' => '┴', 'w' => '┬', 'x' => '│',
        'a' => '▒', 'f' => '°', 'g' => '±',
        'h' => '▒', 'i' => '▒',
        'o' => '⎺', 'p' => '⎻', 'r' => '⎼', 's' => '⎽',
        '`' => '◆', '~' => '·',
        'y' => '≤', 'z' => '≥',
        '{' => 'π', '|' => '≠', '}' => '£',
        _ => c,
    }
}
