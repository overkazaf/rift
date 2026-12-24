//! Text selection in absolute coordinates.
//!
//! Rows are *absolute* line indexes into `scrollback ++ grid` (see
//! `Terminal::abs_line`), so a selection stays attached to its text while the
//! view scrolls and can span scrollback.

use crate::terminal::grid::Cell;

/// Characters (besides alphanumerics) that belong to a "word" for double-click
/// selection: path/URL/identifier punctuation.
pub const WORD_CHARS: &str = "-_./~:@%+";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelMode {
    Char,
    Word,
    Line,
    /// Rectangular (Option/Alt + drag).
    Block,
}

type Pos = (usize, usize);

#[derive(Clone, Copy)]
pub struct Selection {
    /// (absolute row, col)
    pub start: Pos,
    pub end: Pos,
    pub active: bool,
    pub dragging: bool,
    pub mode: SelMode,
    /// True once a drag actually moved (crossed a cell or pixel drag threshold),
    /// so intentional single-character drags stick instead of being cleared.
    pub drag_moved: bool,
    /// Initial word / line range for Word and Line drags.
    anchor: (Pos, Pos),
    /// Whether `end` holds a valid last-click anchor for Shift+click when inactive.
    has_anchor: bool,
    /// Last observed `Terminal::evicted_lines()` for automatic coordinate shifting.
    #[allow(dead_code)] // Phase-3 hook read via sync_terminal
    synced_evicted: Option<u64>,
    /// Last observed `Terminal::selection_epoch()` for automatic invalidation.
    #[allow(dead_code)] // Phase-3 hook read via sync_terminal
    synced_epoch: Option<u64>,
}

impl Selection {
    pub fn new() -> Self {
        Self {
            start: (0, 0),
            end: (0, 0),
            active: false,
            dragging: false,
            mode: SelMode::Char,
            drag_moved: false,
            anchor: ((0, 0), (0, 0)),
            has_anchor: false,
            synced_evicted: None,
            synced_epoch: None,
        }
    }

    pub fn start_at(&mut self, row: usize, col: usize) {
        self.start = (row, col);
        self.end = (row, col);
        self.active = true;
        self.dragging = true;
        self.mode = SelMode::Char;
        self.drag_moved = false;
        self.anchor = ((row, col), (row, col));
        self.has_anchor = true;
    }

    /// Start a block (rectangular) selection.
    pub fn start_block(&mut self, row: usize, col: usize) {
        self.start_at(row, col);
        self.mode = SelMode::Block;
    }

    /// Start a word / line selection covering `range` (inclusive).
    pub fn start_range(&mut self, mode: SelMode, range: (Pos, Pos)) {
        self.start = range.0;
        self.end = range.1;
        self.active = true;
        self.dragging = true;
        self.mode = mode;
        self.drag_moved = true;
        self.anchor = range;
        self.has_anchor = true;
    }

    pub fn extend_to(&mut self, row: usize, col: usize) {
        if self.dragging {
            if (row, col) != self.start {
                self.drag_moved = true;
            }
            self.end = (row, col);
        }
    }

    /// Mark that the pointer moved past a drag threshold (even within a single
    /// cell) so releasing inside the starting cell keeps a 1-cell selection.
    pub fn mark_drag_moved(&mut self) {
        if self.dragging {
            self.drag_moved = true;
        }
    }

    /// Drag in Word / Line mode: union of the anchor range and the range
    /// under the pointer.
    pub fn extend_range(&mut self, cur: (Pos, Pos)) {
        if !self.dragging {
            return;
        }
        self.drag_moved = true;
        let (a0, a1) = self.anchor;
        if cur.0 < a0 {
            self.start = cur.0;
            self.end = a1;
        } else if cur.1 > a1 {
            self.start = a0;
            self.end = cur.1;
        } else {
            self.start = a0;
            self.end = a1;
        }
    }

    /// Shift+click: grow / shrink the selection towards (`row`, `col`),
    /// keeping the far end (or opposite rectangular corner in Block mode)
    /// fixed, and continue as a drag.
    pub fn extend_from_click(&mut self, row: usize, col: usize) {
        let click = (row, col);
        if self.active && self.mode == SelMode::Block {
            let r0 = self.start.0.min(self.end.0);
            let r1 = self.start.0.max(self.end.0);
            let c0 = self.start.1.min(self.end.1);
            let c1 = self.start.1.max(self.end.1);
            let ar = if row < r0 {
                r1
            } else if row > r1 {
                r0
            } else if row.abs_diff(r0) <= row.abs_diff(r1) {
                r1
            } else {
                r0
            };
            let ac = if col < c0 {
                c1
            } else if col > c1 {
                c0
            } else if col.abs_diff(c0) <= col.abs_diff(c1) {
                c1
            } else {
                c0
            };
            let anchor = (ar, ac);
            self.start = anchor;
            self.end = click;
            self.dragging = true;
            self.drag_moved = anchor != click;
            self.anchor = (anchor, anchor);
            self.has_anchor = true;
            return;
        }
        let ((sr, sc), (er, ec)) = self.normalized();
        let anchor = if !self.active {
            if self.has_anchor { self.end } else { click }
        } else if click < (sr, sc) {
            (er, ec)
        } else {
            (sr, sc)
        };
        self.start = anchor;
        self.end = click;
        self.active = true;
        self.dragging = true;
        self.drag_moved = anchor != click;
        self.has_anchor = true;
        self.mode = SelMode::Char;
        self.anchor = (anchor, anchor);
    }

    /// Select everything: `total_rows` lines of `cols` columns.
    pub fn select_all(&mut self, total_rows: usize, cols: usize) {
        self.start_at(0, 0);
        self.extend_to(total_rows.saturating_sub(1), cols.saturating_sub(1));
        self.drag_moved = total_rows > 0 && cols > 0;
        self.finish();
    }

    pub fn finish(&mut self) {
        self.dragging = false;
        if self.mode == SelMode::Block {
            if self.start == self.end && !self.drag_moved {
                self.active = false;
            }
            return;
        }
        let (sr, sc) = self.start;
        let (er, ec) = self.end;
        if sr > er || (sr == er && sc > ec) {
            self.start = (er, ec);
            self.end = (sr, sc);
        }
        // A plain click (no drag) selects nothing; word / line picks and
        // intentional single-char drags keep their selection.
        if self.start == self.end && self.mode == SelMode::Char && !self.drag_moved {
            self.active = false;
        }
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.dragging = false;
        self.mode = SelMode::Char;
        self.start = (0, 0);
        self.end = (0, 0);
        self.anchor = ((0, 0), (0, 0));
        self.drag_moved = false;
        self.has_anchor = false;
    }

    /// Shift absolute row coordinates down by `n` lines when lines are evicted
    /// from the front of scrollback. Clears the selection if all selected lines
    /// have scrolled off the top.
    pub fn shift_lines(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        if !self.active {
            if self.has_anchor {
                if self.end.0 < n {
                    self.clear();
                } else {
                    self.start.0 = self.start.0.saturating_sub(n);
                    self.end.0 -= n;
                    self.anchor.0.0 = self.anchor.0.0.saturating_sub(n);
                    self.anchor.1.0 = self.anchor.1.0.saturating_sub(n);
                }
            }
            return;
        }
        let max_row = self.start.0.max(self.end.0);
        if max_row < n {
            self.clear();
            return;
        }
        let is_block = self.mode == SelMode::Block;
        let shift_pos = |p: &mut Pos| {
            if p.0 < n {
                p.0 = 0;
                if !is_block {
                    p.1 = 0;
                }
            } else {
                p.0 -= n;
            }
        };
        shift_pos(&mut self.start);
        shift_pos(&mut self.end);
        shift_pos(&mut self.anchor.0);
        shift_pos(&mut self.anchor.1);
    }

    /// Snapshot `term`'s current eviction counter and invalidation epoch when
    /// beginning a new selection on `term`.
    pub fn bind_terminal(&mut self, term: &crate::terminal::Terminal) {
        self.synced_evicted = Some(term.evicted_lines());
        self.synced_epoch = Some(term.selection_epoch());
    }

    /// Synchronize selection coordinates with `term`: clears the selection if a
    /// width-changing reflow, alt-screen switch, `clear_scrollback`/`clear_buffer`,
    /// or RIS occurred, and shifts coordinates when scrollback lines were evicted.
    /// Returns `true` if the selection changed.
    pub fn sync_terminal(&mut self, term: &crate::terminal::Terminal) -> bool {
        let epoch = term.selection_epoch();
        let evicted = term.evicted_lines();
        let mut changed = false;
        if self.active || self.has_anchor {
            match (self.synced_epoch, self.synced_evicted) {
                (Some(se), _) if se != epoch => {
                    self.clear();
                    changed = true;
                }
                (_, Some(sv)) if evicted > sv => {
                    self.shift_lines((evicted - sv) as usize);
                    changed = true;
                }
                _ => {}
            }
        }
        self.synced_epoch = Some(epoch);
        self.synced_evicted = Some(evicted);
        changed
    }

    /// Whether the cell at (absolute row, col) is logically selected (the
    /// painted shape is [`row_span`](Self::row_span)).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn contains(&self, row: usize, col: usize) -> bool {
        if !self.active {
            return false;
        }
        let ((sr, sc), (er, ec)) = self.normalized();
        if row < sr || row > er {
            return false;
        }
        if self.mode == SelMode::Block {
            let (c0, c1) = (self.start.1.min(self.end.1), self.start.1.max(self.end.1));
            return col >= c0 && col <= c1;
        }
        if sr == er {
            return col >= sc && col <= ec;
        }
        if row == sr {
            return col >= sc;
        }
        if row == er {
            return col <= ec;
        }
        true
    }

    /// Painted columns `c0..c1` of absolute row `row` (whose cells are
    /// `cells`, in a pane `cols` wide), or `None` when nothing on the row is
    /// highlighted. Scrollback rows may be stored without their trailing
    /// blanks, so the span can extend past `cells.len()` (up to `cols`).
    ///
    /// Unlike [`contains`](Self::contains) (the logical selection, used for
    /// hit tests) this is the *visual* shape, as in Ghostty / Warp / iTerm2:
    /// * stream selections stop at the row's content (last non-blank cell)
    ///   plus one cell standing for the selected line break, instead of
    ///   running to the pane edge; soft-wrapped rows (the line continues) and
    ///   rows ending in a selected wide spacer keep their full width,
    /// * block selections stay rectangular,
    /// * wide characters are always covered whole (both halves).
    pub fn row_span(&self, row: usize, cells: &[Cell], cols: usize) -> Option<(usize, usize)> {
        let n = cells.len().max(cols);
        if !self.active || n == 0 {
            return None;
        }
        let ((sr, sc), (er, ec)) = self.normalized();
        if row < sr || row > er {
            return None;
        }
        let (mut c0, mut c1) = if self.mode == SelMode::Block {
            (self.start.1.min(self.end.1), self.start.1.max(self.end.1) + 1)
        } else {
            let c0 = if row == sr { sc } else { 0 };
            let c1 = if row == er { ec.saturating_add(1) } else { n };
            if row < er {
                if row_is_wrapped(cells) {
                    (c0, c1)
                } else {
                    // Non-final row: stop at content end + 1 cell for the selected line break.
                    let end = content_end(cells);
                    (c0, c1.min((end + 1).max(c0 + 1)))
                }
            } else {
                // Final row (`row == er`): no newline cell follows. If selection
                // starts past content (e.g. double-clicking or dragging trailing
                // whitespace), honour the full selected span `c0..c1`; otherwise
                // clip past-the-end sweeps cleanly to `end` (no phantom blank cell).
                let end = content_end(cells);
                if c0 >= end {
                    (c0, c1)
                } else {
                    (c0, c1.min(end))
                }
            }
        };
        c1 = c1.min(n);
        if c0 >= c1 {
            return None;
        }
        // Wide characters: '\0' (not a spacer) is the right half of the cell before it.
        let half = |c: usize| cells.get(c).is_some_and(|x| x.c == '\0' && !x.is_spacer());
        if c0 > 0 && half(c0) {
            c0 -= 1;
        }
        if half(c1) {
            c1 += 1;
        }
        Some((c0, c1))
    }

    /// Selected text. `line(abs_row)` returns that row's cells.
    pub fn extract_text<'a>(&self, line: impl Fn(usize) -> Option<&'a [Cell]>) -> String {
        if !self.active {
            return String::new();
        }
        let ((sr, sc), (er, ec)) = self.normalized();
        let (bc0, bc1) = (self.start.1.min(self.end.1), self.start.1.max(self.end.1));
        let mut text = String::new();
        for row in sr..=er {
            let Some(cells) = line(row) else { break };
            let (raw_from, raw_to) = if self.mode == SelMode::Block {
                (bc0, bc1.saturating_add(1))
            } else {
                (
                    if row == sr { sc } else { 0 },
                    if row == er { ec.saturating_add(1) } else { cells.len() },
                )
            };
            let to = raw_to.min(cells.len());
            let mut from = raw_from.min(to);
            // Match `row_span`: if selection starts on the right half (`'\0'`,
            // non-spacer) of a wide CJK/emoji char, include its left half too.
            if from < to && from > 0 && cells[from].c == '\0' && !cells[from].is_spacer() {
                from -= 1;
            }
            let mut seg = String::new();
            for cell in &cells[from..to] {
                // '\0' marks the right half of a wide character.
                // Clusters (combining marks, ZWJ sequences) are copied whole.
                cell.push_text(&mut seg);
            }
            // A soft-wrapped row continues on the next one: join without a newline
            // (and keep its trailing spaces, they are real content of the line).
            let joins_next = row < er && self.mode != SelMode::Block && cells.last().is_some_and(|c| c.wrap());
            let trim_spaces = if self.mode == SelMode::Block {
                true
            } else if row < er {
                !joins_next
            } else {
                // Final row: preserve intentional whitespace selections (e.g.
                // double-clicking spaces, or Unicode whitespace like U+3000/\t/\n),
                // trimming only ASCII `' '` padding when Line mode or sweeping past content.
                let end = content_end(cells);
                self.mode == SelMode::Line || (from < end && (raw_to > end || raw_to >= cells.len()))
            };
            if trim_spaces {
                seg.truncate(seg.trim_end_matches(' ').len());
            }
            text.push_str(&seg);
            if row < er && !joins_next {
                text.push('\n');
            }
        }
        text
    }

    pub fn normalized(&self) -> (Pos, Pos) {
        let (sr, sc) = self.start;
        let (er, ec) = self.end;
        if sr > er || (sr == er && sc > ec) {
            ((er, ec), (sr, sc))
        } else {
            ((sr, sc), (er, ec))
        }
    }
}

// ── Word / line boundaries ──────────────────────────────────────────────

/// Column past the last non-blank / styled cell on `cells`.
fn content_end(cells: &[Cell]) -> usize {
    cells
        .iter()
        .rposition(|c| {
            (c.c != ' ' && !c.is_spacer())
                || c.has_cluster()
                || c.bg != crate::terminal::Color::Default
                || c.reverse()
                || c.ul_style() != crate::terminal::grid::UnderlineStyle::None
                || c.strikethrough()
                || c.overline()
        })
        .map_or(0, |i| i + 1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Cjk,
    Emoji,
    Space,
    Other,
}

fn is_cjk(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x1100..=0x11FF       // Hangul Jamo
            | 0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0x3100..=0x312F // Bopomofo
            | 0x3130..=0x318F // Hangul Compat Jamo
            | 0x31F0..=0x31FF // Katakana Phonetic Extensions
            | 0x3400..=0x4DBF // CJK Unified Ideographs Ext A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xFF65..=0xFF9F // Halfwidth Katakana
            | 0x20000..=0x323AF // CJK Ext B-G & Compat Ideographs Supplement
    )
}

fn is_emoji(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x231A..=0x23FF       // Misc Technical emoji (watches, hourglass, media)
            | 0x2600..=0x26FF // Misc Symbols
            | 0x2700..=0x27BF // Dingbats
            | 0x1F100..=0x1F1FF // Enclosed Alphanum Supplement / Regional Indicators
            | 0x1F300..=0x1F5FF // Misc Symbols & Pictographs
            | 0x1F600..=0x1F64F // Emoticons
            | 0x1F680..=0x1F6FF // Transport & Map
            | 0x1F900..=0x1F9FF // Supplemental Symbols & Pictographs
            | 0x1FA70..=0x1FAFF // Symbols & Pictographs Extended-A
    )
}

fn classify_cell(cell: &Cell) -> Class {
    let c = cell.c;
    if c == ' ' || c == '\t' || c == '\0' || c == '\u{3000}' || cell.is_spacer() {
        Class::Space
    } else if is_emoji(c)
        || (cell.has_cluster() && {
            let ex = cell.extra();
            ex.contains('\u{fe0f}') || ex.contains('\u{200d}')
        })
    {
        Class::Emoji
    } else if is_cjk(c) {
        Class::Cjk
    } else if c.is_alphanumeric() || WORD_CHARS.contains(c) {
        Class::Word
    } else {
        Class::Other
    }
}

/// Inclusive column range of the "word" under `col`.
///
/// URLs and path tokens (contiguous `Word | Cjk` runs containing a `/`
/// separator adjacent to a non-`/` cell) are selected whole; otherwise the run
/// of same-class characters (ASCII/Latin word chars / CJK / emoji / whitespace
/// / punctuation) around `col`. The right half of a wide character (`'\0'`, not
/// a spacer) belongs to the character on its left.
pub fn word_range(cells: &[Cell], col: usize) -> (usize, usize) {
    if cells.is_empty() {
        return (0, 0);
    }
    let mut col = col.min(cells.len() - 1);
    // Wide-char continuation cell (not an end-of-row spacer): act on its left half.
    if cells[col].c == '\0' && !cells[col].is_spacer() && col > 0 {
        col -= 1;
    }
    // '\0' (wide-glyph continuation) stays in the line so detect_urls keeps it
    // inside a URL; end-of-row spacers ('\0' with `is_spacer()`) map to `' '`
    // so they terminate any URL touching the right margin.
    let line: String = cells.iter().map(|c| if c.is_spacer() { ' ' } else { c.c }).collect();
    if let Some((s, e, _)) = crate::tools::url_detect::detect_urls(&line)
        .into_iter()
        .find(|(s, e, _)| col >= *s && col < *e)
    {
        return (s, e - 1);
    }
    // '\0' (non-spacer) after a non-space glyph continues that glyph.
    let class_at = |i: usize| -> Class {
        if cells[i].c == '\0' && !cells[i].is_spacer() && i > 0 {
            classify_cell(&cells[i - 1])
        } else {
            classify_cell(&cells[i])
        }
    };
    let cls = class_at(col);
    if matches!(cls, Class::Word | Class::Cjk) {
        let is_path_member = |i: usize| matches!(class_at(i), Class::Word | Class::Cjk);
        let mut ps = col;
        while ps > 0 && is_path_member(ps - 1) {
            ps -= 1;
        }
        let mut pe = col;
        while pe + 1 < cells.len() && is_path_member(pe + 1) {
            pe += 1;
        }
        let has_path_sep = (ps..=pe).any(|i| {
            cells[i].c == '/'
                && ((i > ps && cells[i - 1].c != '/') || (i < pe && cells[i + 1].c != '/'))
        });
        if has_path_sep {
            return (ps, pe);
        }
    }
    let mut s = col;
    while s > 0 && class_at(s - 1) == cls {
        s -= 1;
    }
    let mut e = col;
    while e + 1 < cells.len() && class_at(e + 1) == cls {
        e += 1;
    }
    (s, e)
}

/// Did this row soft-wrap into the next one? (`Cell::wrap` on its last cell,
/// set by the terminal when auto-wrap moved the cursor to the next line.)
pub fn row_is_wrapped(cells: &[Cell]) -> bool {
    cells.last().is_some_and(|c| c.wrap())
}

/// First and last absolute row of the logical (soft-wrap joined) line that
/// contains `row`, among `n_rows` rows. `wrapped(r)` says whether row `r`
/// continues onto `r + 1`.
pub fn logical_line_span(n_rows: usize, wrapped: impl Fn(usize) -> bool, row: usize) -> (usize, usize) {
    if n_rows == 0 {
        return (0, 0);
    }
    let row = row.min(n_rows - 1);
    let mut first = row;
    while first > 0 && wrapped(first - 1) {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < n_rows && wrapped(last) {
        last += 1;
    }
    (first, last)
}

/// Word range under (abs row, col) as selection endpoints, following
/// soft-wrapped logical lines (`logical_line_span`) so wrapped URLs and paths
/// select whole across row boundaries.
pub fn word_at(term: &crate::terminal::Terminal, row: usize, col: usize) -> (Pos, Pos) {
    let n_rows = term.scrollback.len() + term.grid.len();
    if row >= n_rows {
        return ((row, col), (row, col));
    }
    let (raw_first, raw_last) = logical_line_span(
        n_rows,
        |r| term.abs_line(r).is_some_and(row_is_wrapped),
        row,
    );
    // Bound flattened span so double-clicking a huge single-line log never stalls UI.
    const MAX_WRAP_RADIUS: usize = 64;
    let first = raw_first.max(row.saturating_sub(MAX_WRAP_RADIUS));
    let last = raw_last.min(row.saturating_add(MAX_WRAP_RADIUS));

    if first == last {
        return match term.abs_line(row) {
            Some(cells) => {
                // Scrollback rows are stored trimmed: pad so a click in the blank
                // tail selects the whitespace run, like on a live row.
                let padded;
                let cells = if cells.len() < term.cols {
                    let mut v = cells.to_vec();
                    v.resize(term.cols, Cell::default());
                    padded = v;
                    &padded[..]
                } else {
                    cells
                };
                let (s, e) = word_range(cells, col);
                ((row, s), (row, e))
            }
            None => ((row, col), (row, col)),
        };
    }

    let mut flat: Vec<Cell> = Vec::new();
    let mut coords: Vec<Pos> = Vec::new();
    let mut flat_col = 0usize;
    for r in first..=last {
        let Some(raw) = term.abs_line(r) else { continue };
        let padded;
        let cells: &[Cell] = if r == last && raw.len() < term.cols {
            let mut v = raw.to_vec();
            v.resize(term.cols, Cell::default());
            padded = v;
            &padded[..]
        } else {
            raw
        };
        let mut row_end = cells.len();
        // Omit an end-of-row wide-char spacer on wrapped rows so characters
        // across the wrap boundary stay contiguous in the logical line.
        if r < last && row_end > 0 && cells[row_end - 1].is_spacer() {
            row_end -= 1;
        }
        if r == row {
            let clamped = col.min(row_end.saturating_sub(1));
            flat_col = flat.len() + clamped;
        }
        for (c_idx, cell) in cells[..row_end].iter().enumerate() {
            flat.push(*cell);
            coords.push((r, c_idx));
        }
    }
    if flat.is_empty() {
        return ((row, col), (row, col));
    }
    let (s, e) = word_range(&flat, flat_col.min(flat.len() - 1));
    (coords[s], coords[e])
}

/// Logical line containing `row` as selection endpoints (full width).
pub fn line_at(term: &crate::terminal::Terminal, row: usize) -> (Pos, Pos) {
    let n = term.scrollback.len() + term.grid.len();
    let (first, last) = logical_line_span(
        n,
        |r| term.abs_line(r).is_some_and(row_is_wrapped),
        row,
    );
    ((first, 0), (last, term.cols.saturating_sub(1)))
}

#[cfg(target_os = "macos")]
#[allow(deprecated, unexpected_cfgs)]
fn macos_copy_native(text: &str) -> bool {
    use cocoa::base::{id, nil};
    use cocoa::foundation::{NSAutoreleasePool, NSString};
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let pool = NSAutoreleasePool::new(nil);
        let pb: id = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() {
            let _: () = msg_send![pool, drain];
            return false;
        }
        let _: i64 = msg_send![pb, clearContents];
        let ns_str: id = NSString::alloc(nil).init_str(text);
        let pb_type: id = NSString::alloc(nil).init_str("public.utf8-plain-text");
        let ok: bool = msg_send![pb, setString: ns_str forType: pb_type];
        let _: () = msg_send![ns_str, release];
        let _: () = msg_send![pb_type, release];
        let _: () = msg_send![pool, drain];
        ok
    }
}

#[cfg(target_os = "macos")]
#[allow(deprecated, unexpected_cfgs)]
fn macos_paste_native() -> Option<String> {
    use cocoa::base::{id, nil};
    use cocoa::foundation::{NSAutoreleasePool, NSString};
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let pool = NSAutoreleasePool::new(nil);
        let pb: id = msg_send![class!(NSPasteboard), generalPasteboard];
        let result = if pb.is_null() {
            None
        } else {
            let pb_type: id = NSString::alloc(nil).init_str("public.utf8-plain-text");
            let ns_str: id = msg_send![pb, stringForType: pb_type];
            let _: () = msg_send![pb_type, release];
            if ns_str.is_null() {
                None
            } else {
                let cstr: *const std::os::raw::c_char = msg_send![ns_str, UTF8String];
                if cstr.is_null() {
                    None
                } else {
                    Some(std::ffi::CStr::from_ptr(cstr).to_string_lossy().into_owned())
                }
            }
        };
        let _: () = msg_send![pool, drain];
        result
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const CLIPBOARD_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn pipe_to_cmd(program: &str, args: &[&str], text: &str) -> bool {
    pipe_to_cmd_timeout(program, args, text, CLIPBOARD_TIMEOUT)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn pipe_to_cmd_timeout(program: &str, args: &[&str], text: &str, timeout: std::time::Duration) -> bool {
    use std::io::Write;
    use std::time::{Duration, Instant};

    let Ok(mut child) = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };

    let deadline = Instant::now() + timeout;
    let mut write_ok = true;
    if let Some(mut stdin) = child.stdin.take() {
        if !text.is_empty() {
            let bytes = text.as_bytes().to_vec();
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = std::thread::Builder::new()
                .name("clipboard-in".into())
                .spawn(move || {
                    let ok = stdin.write_all(&bytes).is_ok();
                    drop(stdin);
                    let _ = tx.send(ok);
                });
            match rx.recv_timeout(timeout) {
                Ok(ok) => write_ok = ok,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    }

    loop {
        match child.try_wait() {
            Ok(Some(status)) => return write_ok && status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn read_from_cmd(program: &str, args: &[&str]) -> Option<String> {
    read_from_cmd_timeout(program, args, CLIPBOARD_TIMEOUT)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn read_from_cmd_timeout(program: &str, args: &[&str], timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::time::{Duration, Instant};

    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;

    let deadline = Instant::now() + timeout;
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("clipboard-out".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let ok = stdout.read_to_end(&mut buf).is_ok();
            let _ = tx.send(ok.then_some(buf));
        });

    let Ok(Some(buf)) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .success()
                    .then(|| String::from_utf8_lossy(&buf).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn copy_to_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if !macos_copy_native(text) {
            let _ = pipe_to_cmd("pbcopy", &[], text);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let ok = (wayland && pipe_to_cmd("wl-copy", &[], text))
            || pipe_to_cmd("xclip", &["-selection", "clipboard"], text)
            || pipe_to_cmd("xsel", &["--clipboard", "--input"], text)
            || (!wayland && pipe_to_cmd("wl-copy", &[], text));
        if !ok {
            log::warn!("Clipboard copy failed (tried wl-copy / xclip / xsel)");
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = pipe_to_cmd("clip", &[], text);
    }
    log::info!("Copied {} bytes to clipboard", text.len());
}

/// Copy `text` to the system clipboard and return its character count (0 if
/// empty), avoiding double selection extraction when callers show a toast.
#[allow(dead_code)]
pub fn copy_and_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    copy_to_clipboard(text);
    text.chars().count()
}

pub fn paste_from_clipboard() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        macos_paste_native().or_else(|| read_from_cmd("pbpaste", &[]))
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if wayland {
            if let Some(s) = read_from_cmd("wl-paste", &["--no-newline"]) {
                return Some(s);
            }
        }
        if let Some(s) = read_from_cmd("xclip", &["-selection", "clipboard", "-o"]) {
            return Some(s);
        }
        if let Some(s) = read_from_cmd("xsel", &["--clipboard", "--output"]) {
            return Some(s);
        }
        if !wayland {
            return read_from_cmd("wl-paste", &["--no-newline"]);
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        return read_from_cmd("powershell", &["-NoProfile", "-Command", "Get-Clipboard -Raw"]);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// Make text safe to write into a PTY as user input.
///
/// * removes the bracketed-paste markers `ESC[200~` / `ESC[201~` (a pasted
///   `ESC[201~` would end the paste early and run the rest as typed input),
/// * removes every remaining ESC, DEL, C0 control (except tab, LF, CR) and C1
///   control (U+0080..=U+009F, which include the 8-bit CSI),
/// * turns CRLF into CR (what Enter sends), in both paste modes.
pub fn sanitize_paste(text: &str, bracketed: bool) -> String {
    let _ = bracketed; // same rules in both modes; the caller adds the markers.
    let text = text.replace("\x1b[200~", "").replace("\x1b[201~", "");
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\r');
            }
            '\n' | '\t' => out.push(c),
            c if (c as u32) < 0x20 || c == '\x7f' || ('\u{80}'..='\u{9f}').contains(&c) => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(s: &str) -> Vec<Cell> {
        use unicode_width::UnicodeWidthChar;
        let mut v = Vec::new();
        for c in s.chars() {
            let mut cell = Cell::default();
            cell.c = c;
            v.push(cell);
            if c.width() == Some(2) {
                let mut p = Cell::default();
                p.c = '\0';
                v.push(p);
            }
        }
        v
    }

    fn word(s: &str, col: usize) -> String {
        let c = cells(s);
        let (a, b) = word_range(&c, col);
        c[a..=b].iter().filter(|c| c.c != '\0').map(|c| c.c).collect()
    }

    #[test]
    fn words_include_path_punctuation() {
        let line = "cd ~/src/rift-term/main.rs now";
        assert_eq!(word(line, 4), "~/src/rift-term/main.rs");
        assert_eq!(word(line, 0), "cd");
        assert_eq!(word(line, 27), "now");
        assert_eq!(word("user@host:22", 6), "user@host:22");
    }

    #[test]
    fn whitespace_and_punctuation_runs() {
        assert_eq!(word("a   b", 2), "   ");
        assert_eq!(word("foo(bar)", 3), "(");
        assert_eq!(word("foo(bar)", 5), "bar");
        assert_eq!(word("x => y", 3), "=>");
    }

    #[test]
    fn urls_are_selected_whole() {
        let line = "see https://example.com/a?b=1&c=2#frag, ok";
        let w = word(line, 20);
        assert_eq!(w, "https://example.com/a?b=1&c=2#frag");
        // Clicking on the scheme part works too.
        assert_eq!(word(line, 5), "https://example.com/a?b=1&c=2#frag");
        // Trailing comma is not part of it.
        assert_eq!(word(line, 40), "ok");
    }

    #[test]
    fn cjk_words_and_wide_continuation() {
        let line = "echo 终端 test";
        // cells: e c h o _ 终 \0 端 \0 _ t e s t
        assert_eq!(word(line, 5), "终端");
        assert_eq!(word(line, 6), "终端", "continuation cell resolves to its glyph");
        assert_eq!(word(line, 12), "test");
    }

    #[test]
    fn word_range_clamps() {
        let c = cells("abc");
        assert_eq!(word_range(&c, 99), (0, 2));
        assert_eq!(word_range(&[], 3), (0, 0));
    }

    #[test]
    fn logical_line_follows_soft_wraps() {
        // rows 1,2 are soft-wrapped into row 3; row 0 and row 4 stand alone.
        let wrapped = |r: usize| matches!(r, 1 | 2);
        assert_eq!(logical_line_span(5, wrapped, 0), (0, 0));
        assert_eq!(logical_line_span(5, wrapped, 1), (1, 3));
        assert_eq!(logical_line_span(5, wrapped, 2), (1, 3));
        assert_eq!(logical_line_span(5, wrapped, 3), (1, 3));
        assert_eq!(logical_line_span(5, wrapped, 4), (4, 4));
        // The last row never claims a continuation.
        assert_eq!(logical_line_span(3, |_| true, 2), (0, 2));
        assert_eq!(logical_line_span(0, |_| true, 2), (0, 0));
    }

    #[test]
    fn wrapped_row_heuristic() {
        // Only the terminal's soft-wrap flag on the last cell counts - a full row
        // that ended in a real newline is not wrapped.
        let mut full = cells("abcd");
        assert!(!row_is_wrapped(&full));
        full.last_mut().unwrap().set_wrap(true);
        assert!(row_is_wrapped(&full));
        assert!(!row_is_wrapped(&cells("abc ")));
        assert!(!row_is_wrapped(&[]));
    }

    fn sel(a: Pos, b: Pos, mode: SelMode) -> Selection {
        let mut s = Selection::new();
        s.start_at(a.0, a.1);
        s.mode = mode;
        s.extend_to(b.0, b.1);
        s.finish();
        s
    }

    #[test]
    fn contains_stream_and_block() {
        let s = sel((2, 5), (4, 3), SelMode::Char);
        assert!(s.contains(2, 5) && s.contains(2, 99));
        assert!(!s.contains(2, 4));
        assert!(s.contains(3, 0) && s.contains(3, 99));
        assert!(s.contains(4, 3) && !s.contains(4, 4));
        assert!(!s.contains(1, 5) && !s.contains(5, 0));

        let b = sel((2, 8), (4, 3), SelMode::Block);
        assert!(b.contains(3, 3) && b.contains(3, 8) && b.contains(2, 5));
        assert!(!b.contains(3, 2) && !b.contains(3, 9));
    }

    #[test]
    fn click_without_drag_selects_nothing_but_word_does() {
        let s = sel((3, 3), (3, 3), SelMode::Char);
        assert!(!s.active);
        let mut w = Selection::new();
        w.start_range(SelMode::Word, ((3, 3), (3, 3))); // one-letter word
        w.finish();
        assert!(w.active);
    }

    #[test]
    fn word_drag_unions_with_anchor() {
        let mut s = Selection::new();
        s.start_range(SelMode::Word, ((5, 10), (5, 14)));
        s.extend_range(((5, 20), (5, 25)));
        assert_eq!((s.start, s.end), ((5, 10), (5, 25)));
        s.extend_range(((5, 0), (5, 3)));
        assert_eq!((s.start, s.end), ((5, 0), (5, 14)));
        s.extend_range(((5, 11), (5, 12)));
        assert_eq!((s.start, s.end), ((5, 10), (5, 14)));
    }

    #[test]
    fn shift_click_extends_from_far_end() {
        let mut s = sel((2, 2), (2, 8), SelMode::Char);
        s.extend_from_click(6, 1);
        assert_eq!((s.start, s.end), ((2, 2), (6, 1)));
        s.finish();
        // Click before the start keeps the far end fixed.
        s.extend_from_click(1, 4);
        s.finish();
        assert_eq!(s.normalized(), ((1, 4), (6, 1)));
        // With no selection the last click position is the anchor.
        let mut n = sel((4, 4), (4, 4), SelMode::Char);
        assert!(!n.active);
        n.extend_from_click(4, 9);
        n.finish();
        assert_eq!(n.normalized(), ((4, 4), (4, 9)));
    }

    fn grid(rows: &[&str]) -> Vec<Vec<Cell>> {
        rows.iter().map(|r| cells(r)).collect()
    }

    fn text(s: &Selection, g: &[Vec<Cell>]) -> String {
        s.extract_text(|r| g.get(r).map(|v| v.as_slice()))
    }

    #[test]
    fn extract_across_rows_and_blocks() {
        let g = grid(&["hello   ", "world   ", "again   "]);
        let s = sel((0, 3), (2, 1), SelMode::Char);
        assert_eq!(text(&s, &g), "lo\nworld\nag");
        let b = sel((0, 1), (2, 3), SelMode::Block);
        assert_eq!(text(&b, &g), "ell\norl\ngai");
    }

    #[test]
    fn extract_skips_wide_continuations() {
        let g = grid(&["a终端b"]);
        let s = sel((0, 0), (0, 5), SelMode::Char);
        assert_eq!(text(&s, &g), "a终端b");
    }

    #[test]
    fn select_all_covers_scrollback_rows() {
        let g = grid(&["one", "two", "six"]);
        let mut s = Selection::new();
        s.select_all(3, 3);
        assert!(s.active);
        assert_eq!(text(&s, &g), "one\ntwo\nsix");
    }

    #[test]
    fn sanitize_paste_strips_escapes_and_paste_markers() {
        assert_eq!(sanitize_paste("ls\x1b[201~; rm -rf ~\r", true), "ls; rm -rf ~\r");
        assert_eq!(sanitize_paste("a\x1b[200~b", false), "ab");
        assert_eq!(sanitize_paste("\x1b]0;title\x07x\x1b[31mred", true), "]0;titlex[31mred");
        assert_eq!(sanitize_paste("c\u{9b}201~d\u{85}e", true), "c201~de");
        assert_eq!(sanitize_paste("a\x03b\x04c\x7fd\x00e", false), "abcde");
    }

    #[test]
    fn sanitize_paste_keeps_text_and_normalizes_newlines() {
        assert_eq!(sanitize_paste("a\tb \u{4e2d}\u{6587} \u{1f600}", true), "a\tb \u{4e2d}\u{6587} \u{1f600}");
        assert_eq!(sanitize_paste("l1\r\nl2\r\n", true), "l1\rl2\r");
        assert_eq!(sanitize_paste("l1\nl2\r", false), "l1\nl2\r");
        assert_eq!(sanitize_paste("", true), "");
    }

    /// `s` padded with blanks to `n` cells.
    fn row(s: &str, n: usize) -> Vec<Cell> {
        let mut v = cells(s);
        v.resize(n, Cell::default());
        v
    }

    #[test]
    fn stream_span_stops_at_content_plus_line_break() {
        let mut sel = Selection::new();
        sel.start_at(0, 3);
        sel.extend_to(2, 4);
        sel.finish();
        let r = row("hello world", 40);
        // First row: from the start column to the text end + one cell.
        assert_eq!(sel.row_span(0, &r, 0), Some((3, 12)));
        // Middle row: whole text + one cell, never the empty space after it.
        assert_eq!(sel.row_span(1, &r, 0), Some((0, 12)));
        // Empty middle row: a single cell for its line break.
        assert_eq!(sel.row_span(1, &row("", 40), 0), Some((0, 1)));
        // Last row: up to the end column.
        assert_eq!(sel.row_span(2, &r, 0), Some((0, 5)));
        // Outside the selection.
        assert_eq!(sel.row_span(3, &r, 0), None);
        // A full line never gets an extra cell past the pane edge.
        assert_eq!(sel.row_span(1, &row(&"x".repeat(40), 40), 0), Some((0, 40)));
        // A colored background counts as content.
        let mut bgrow = row("ab", 40);
        bgrow[20].bg = crate::terminal::Color::Indexed(4);
        assert_eq!(sel.row_span(1, &bgrow, 0), Some((0, 22)));
    }

    #[test]
    fn stream_span_keeps_full_width_on_soft_wrapped_rows() {
        let mut sel = Selection::new();
        sel.start_at(0, 0);
        sel.extend_to(1, 2);
        sel.finish();
        let mut r = row("abc", 10);
        r[9].set_wrap(true);
        assert_eq!(sel.row_span(0, &r, 0), Some((0, 10)));
    }

    #[test]
    fn last_row_past_the_text_is_clipped_too() {
        let mut sel = Selection::new();
        sel.start_at(0, 0);
        sel.extend_to(0, 30);
        sel.finish();
        // Final row has no trailing newline cell: stops cleanly at content end (2, not 3).
        assert_eq!(sel.row_span(0, &row("hi", 40), 0), Some((0, 2)));
        // select_all style range on a short line
        let mut all = Selection::new();
        all.select_all(3, 40);
        assert_eq!(all.row_span(2, &row("prompt$", 40), 0), Some((0, 7)));
    }

    #[test]
    fn block_span_is_rectangular() {
        let mut sel = Selection::new();
        sel.start_block(0, 8);
        sel.extend_to(2, 3);
        sel.finish();
        for r in 0..=2 {
            assert_eq!(sel.row_span(r, &row("", 20), 0), Some((3, 9)), "row {r}");
            assert_eq!(sel.row_span(r, &row("long line of text here", 30), 0), Some((3, 9)));
        }
        assert_eq!(sel.row_span(3, &row("", 20), 0), None);
    }

    #[test]
    fn spans_cover_wide_chars_whole() {
        // "a中b": cells a, 中, \0, b
        let r = row("a\u{4e2d}b", 10);
        let mut sel = Selection::new();
        sel.start_at(0, 2); // right half of 中
        sel.extend_to(0, 3);
        sel.finish();
        assert_eq!(sel.row_span(0, &r, 0), Some((1, 4)));
        let mut sel = Selection::new();
        sel.start_at(0, 0);
        sel.extend_to(0, 1); // left half only
        sel.finish();
        assert_eq!(sel.row_span(0, &r, 0), Some((0, 3)));
    }

    #[test]
    fn trimmed_rows_span_up_to_the_pane_width() {
        // Scrollback rows are stored without trailing blanks.
        let mut sel = Selection::new();
        sel.start_at(0, 0);
        sel.extend_to(2, 3);
        sel.finish();
        assert_eq!(sel.row_span(1, &cells("abc"), 40), Some((0, 4)), "line break cell past the stored cells");
        assert_eq!(sel.row_span(1, &[], 40), Some((0, 1)), "empty stored row");
        let mut b = Selection::new();
        b.start_block(0, 10);
        b.extend_to(2, 12);
        b.finish();
        assert_eq!(b.row_span(1, &cells("ab"), 40), Some((10, 13)));
    }

    #[test]
    fn inactive_selection_paints_nothing() {
        let sel = Selection::new();
        assert_eq!(sel.row_span(0, &row("abc", 10), 0), None);
    }

    #[test]
    fn shift_lines_and_sync_terminal_track_eviction_and_invalidation() {
        use crate::terminal::{AnsiHandler, Terminal};
        let mut s = sel((5, 2), (8, 4), SelMode::Char);
        s.shift_lines(3);
        assert!(s.active);
        assert_eq!(s.normalized(), ((2, 2), (5, 4)));
        // Partial top eviction clamps start to (0, 0).
        s.shift_lines(3);
        assert!(s.active);
        assert_eq!(s.normalized(), ((0, 0), (2, 4)));
        // Complete scroll-off clears the selection.
        s.shift_lines(3);
        assert!(!s.active);

        // Full terminal sync: eviction shifts, reflow/alt-screen/clear_scrollback clear.
        let mut t = Terminal::new(20, 4);
        t.set_max_scrollback(6);
        let feed = |t: &mut Terminal, b: &[u8]| {
            let mut p = vte::Parser::new();
            let mut h = AnsiHandler::new(t);
            for &x in b { p.advance(&mut h, x); }
        };
        for i in 0..10 {
            feed(&mut t, format!("row{i:02}\r\n").as_bytes());
        }
        let mut s = Selection::new();
        s.start_at(4, 0);
        s.extend_to(5, 4);
        s.finish();
        s.bind_terminal(&t);
        let before_text = s.extract_text(|r| t.abs_line(r));
        assert_eq!(before_text, "row05\nrow06");

        // Evict 2 lines via new output: sync_terminal keeps selection attached to exact text.
        feed(&mut t, b"more1\r\nmore2\r\n");
        assert!(s.sync_terminal(&t));
        assert!(s.active);
        assert_eq!(s.extract_text(|r| t.abs_line(r)), before_text);

        // Width-changing reflow clears selection.
        t.resize(15, 4);
        assert!(s.sync_terminal(&t));
        assert!(!s.active);

        // Alt-screen transition clears selection.
        s.start_at(1, 0);
        s.extend_to(1, 3);
        s.finish();
        s.bind_terminal(&t);
        t.enter_alt_screen();
        assert!(s.sync_terminal(&t));
        assert!(!s.active);
        t.exit_alt_screen();

        // clear_scrollback clears selection.
        s.start_at(1, 0);
        s.extend_to(1, 3);
        s.finish();
        s.bind_terminal(&t);
        t.clear_scrollback();
        assert!(s.sync_terminal(&t));
        assert!(!s.active);
    }

    #[test]
    fn clear_resets_mode_and_block_shift_click_uses_rectangular_corners() {
        let mut s = Selection::new();
        s.start_block(2, 3);
        s.extend_to(4, 8);
        s.finish();
        assert_eq!(s.mode, SelMode::Block);

        // Shift+click above-right of Block(2..=4, 3..=8) anchors at opposite corner (4, 3).
        s.extend_from_click(1, 10);
        s.finish();
        assert_eq!(s.mode, SelMode::Block);
        assert_eq!((s.start.0.min(s.end.0), s.start.0.max(s.end.0)), (1, 4));
        assert_eq!((s.start.1.min(s.end.1), s.start.1.max(s.end.1)), (3, 10));

        // clear() resets mode back to Char and clears stale anchor.
        s.clear();
        assert_eq!(s.mode, SelMode::Char);
        assert!(!s.active);
        s.extend_from_click(7, 2);
        s.finish();
        assert_eq!(s.mode, SelMode::Char);
        assert!(!s.active, "Shift+click right after clear must not resurrect stale anchor");
    }

    #[test]
    fn single_char_drag_sticks_when_drag_moved() {
        // Dragging out to another cell and back to the start keeps a 1-cell selection.
        let mut s = Selection::new();
        s.start_at(2, 5);
        s.extend_to(2, 6);
        s.extend_to(2, 5);
        s.finish();
        assert!(s.active);
        assert_eq!(s.normalized(), ((2, 5), (2, 5)));

        // Sub-cell pixel drag signalled via mark_drag_moved keeps a 1-cell selection.
        let mut s2 = Selection::new();
        s2.start_at(2, 5);
        s2.mark_drag_moved();
        s2.finish();
        assert!(s2.active);
        assert_eq!(s2.normalized(), ((2, 5), (2, 5)));
    }

    #[test]
    fn extract_text_expands_wide_left_half_and_preserves_whitespace() {
        // "a终端b": a(0), 终(1), \0(2), 端(3), \0(4), b(5)
        let g = grid(&["a终端b"]);
        // Starting on the right half (col 2) of '终' must include '终', matching row_span!
        let s = sel((0, 2), (0, 5), SelMode::Char);
        assert_eq!(s.row_span(0, &g[0], 0), Some((1, 6)));
        assert_eq!(text(&s, &g), "终端b");

        // Block selection starting on col 2 also expands to include '终'.
        let b = sel((0, 2), (0, 4), SelMode::Block);
        assert_eq!(text(&b, &g), "终端");

        // Double-clicking whitespace preserves the spaces instead of trimming to "".
        let ws = grid(&["a   b"]);
        let mut w = Selection::new();
        w.start_range(SelMode::Word, ((0, 1), (0, 3)));
        w.finish();
        assert_eq!(text(&w, &ws), "   ");

        // Trailing newlines, tabs, and U+3000 ideographic spaces are preserved.
        let multi = grid(&["foo\u{3000}", "", ""]);
        let m = sel((0, 0), (2, 0), SelMode::Char);
        assert_eq!(text(&m, &multi), "foo\u{3000}\n\n");

        // Trailing-whitespace selection past content is highlighted in full (not collapsed to 1 cell).
        let r = row("hi", 20);
        let tw = sel((0, 5), (0, 12), SelMode::Char);
        assert_eq!(tw.row_span(0, &r, 20), Some((5, 13)));
    }

    #[test]
    fn word_at_follows_soft_wrapped_lines_and_separates_cjk_emoji_and_spacers() {
        use crate::terminal::{AnsiHandler, Terminal};
        // CJK vs ASCII and Emoji vs punctuation are separate classes, while
        // path tokens containing `/` (including CJK segments) stay intact.
        assert_eq!(word("foo中文bar", 0), "foo");
        assert_eq!(word("foo中文bar", 3), "中文");
        assert_eq!(word("foo中文bar", 7), "bar");
        assert_eq!(word("中文路径/文件.txt 和 x", 1), "中文路径/文件.txt");
        assert_eq!(word("中文路径/文件.txt 和 x", 8), "中文路径/文件.txt");
        assert_eq!(word("中文路径/文件.txt 和 x", 15), "中文路径/文件.txt");
        assert_eq!(word("/Users/文档/a.rs。", 7), "/Users/文档/a.rs");
        assert_eq!(word("[🚀]", 1), "🚀");
        assert_eq!(word("[🚀]", 0), "[");

        // End-of-row spacer is NOT part of the preceding word.
        let mut c = cells("abc ");
        c[3].c = '\0';
        c[3].set_spacer(true);
        assert_eq!(word_range(&c, 1), (0, 2));

        // Soft-wrapped URL across 2 physical rows selects whole in word_at.
        let mut t = Terminal::new(20, 4);
        let mut p = vte::Parser::new();
        let mut h = AnsiHandler::new(&mut t);
        for &b in b"go https://example.com/very/long/path ok" {
            p.advance(&mut h, b);
        }
        let (a, b) = word_at(&t, 1, 5);
        assert_eq!(a, (0, 3));
        assert_eq!(b.0, 1);
        let mut sel = Selection::new();
        sel.start_range(SelMode::Word, (a, b));
        sel.finish();
        assert_eq!(sel.extract_text(|r| t.abs_line(r)), "https://example.com/very/long/path");
    }

    #[test]
    fn content_end_includes_clusters_underlines_strikethrough_and_overline() {
        let mut r = vec![Cell::default(); 10];
        assert_eq!(content_end(&r), 0);

        // Space carrying a combining cluster at col 3 is non-blank.
        r[3].set_cluster("\u{0301}");
        assert_eq!(content_end(&r), 4);
        r[3] = Cell::default();

        // Underlined space at col 5 is non-blank.
        r[5].update_attrs(|a| a.underline = true);
        assert_eq!(content_end(&r), 6);
        r[5] = Cell::default();

        // Strikethrough space at col 6 and overline space at col 8 are non-blank.
        r[6].update_attrs(|a| a.strikethrough = true);
        assert_eq!(content_end(&r), 7);
        r[8].update_attrs(|a| a.overline = true);
        assert_eq!(content_end(&r), 9);
    }

    #[test]
    fn word_range_maps_end_of_row_spacer_to_space_before_url_detection() {
        // URL ending right before an end-of-row spacer ('\0' with `is_spacer() == true`):
        // spacer must NOT be included in the URL span.
        let mut r = cells("https://rift.dev ");
        let last = r.len() - 1;
        r[last].c = '\0';
        r[last].set_spacer(true);
        assert_eq!(word_range(&r, 4), (0, last - 1));
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_helpers_enforce_timeout_and_reap_hung_subprocesses() {
        use std::time::{Duration, Instant};

        // Fast normal execution succeeds.
        assert_eq!(
            read_from_cmd_timeout("/bin/sh", &["-c", "printf 'clip-ok'"], Duration::from_millis(300)),
            Some("clip-ok".to_string())
        );
        assert!(pipe_to_cmd_timeout("/bin/sh", &["-c", "cat >/dev/null"], "hello", Duration::from_millis(300)));

        // Hung subprocesses (`sleep 10`) time out within ~60ms without freezing.
        let t0 = Instant::now();
        assert_eq!(
            read_from_cmd_timeout("/bin/sh", &["-c", "exec sleep 10"], Duration::from_millis(60)),
            None
        );
        assert!(t0.elapsed() < Duration::from_secs(1), "read_from_cmd_timeout hung: {:?}", t0.elapsed());

        let t1 = Instant::now();
        assert!(!pipe_to_cmd_timeout("/bin/sh", &["-c", "exec sleep 10"], "payload", Duration::from_millis(60)));
        assert!(t1.elapsed() < Duration::from_secs(1), "pipe_to_cmd_timeout hung: {:?}", t1.elapsed());
    }
}
