//! Resize and text reflow (child module of `terminal`).
//!
//! The primary screen and its scrollback are treated as one list of physical
//! rows. Rows whose last cell carries the `wrap` flag (set by auto-wrap) are
//! joined into logical lines, which are re-wrapped at the new width. The
//! cursor is tracked through the rewrap. Changing only the number of rows
//! pushes top lines into the scrollback (shrink) or pulls them back (grow),
//! like xterm / kitty, keeping the cursor row on screen.
//!
//! Absolute line numbers held by command blocks and semantic marks are
//! remapped to the new layout (`BlockManager::remap_lines`).

use super::{Cell, Color, Terminal};

/// Upper bounds on terminal dimensions (guards against absurd allocations).
pub const MAX_COLS: usize = 2000;
pub const MAX_ROWS: usize = 1000;

fn blank_row(cols: usize) -> Vec<Cell> {
    vec![Cell::default(); cols]
}

fn cell_is_blank(c: &Cell) -> bool {
    c.c == ' '
        && c.extra_id() == 0
        && c.bg == Color::Default
        && !c.reverse()
        && c.ul_style() == super::grid::UnderlineStyle::None
        && !c.strikethrough()
        && !c.overline()
}

fn simple_resize_row(r: &mut Vec<Cell>, cols: usize) {
    // Check BEFORE truncating whether `r[cols]` was the right half of a wide
    // char whose left half sits at `cols - 1`; if so, blank the severed left half.
    let split_wide = cols > 0 && r.get(cols).is_some_and(|c| c.c == '\0' && !c.is_spacer());
    r.truncate(cols);
    r.resize(cols, Cell::default());
    if split_wide {
        r[cols - 1] = Cell::default();
    }
}

fn simple_resize(grid: &mut Vec<Vec<Cell>>, cols: usize, rows: usize) {
    grid.truncate(rows);
    while grid.len() < rows {
        grid.push(blank_row(cols));
    }
    for r in grid.iter_mut() {
        simple_resize_row(r, cols);
    }
}

/// Lay `units` (cell, width) out in rows of `cols` cells. Returns the rows
/// and the (row, col) of unit `cursor_unit` when requested.
fn wrap_units(
    units: &[(Cell, usize)],
    cols: usize,
    cursor_unit: Option<usize>,
    cleared_extras: &mut Vec<u16>,
) -> (Vec<Vec<Cell>>, Option<(usize, usize)>) {
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut cur: Vec<Cell> = Vec::with_capacity(cols);
    let mut cur_w = 0usize;
    let mut pos = None;
    for (idx, (u, w)) in units.iter().enumerate() {
        let w = (*w).min(cols).max(1);
        if cur_w + w > cols {
            if cur_w < cols {
                // A wide cluster did not fit: leave a spacer.
                let mut sp = Cell::default();
                sp.c = '\0';
                sp.set_spacer(true);
                cur.push(sp);
            }
            if let Some(l) = cur.last_mut() {
                l.set_wrap(true);
            }
            cur.resize(cols, Cell::default());
            rows.push(std::mem::replace(&mut cur, Vec::with_capacity(cols)));
            cur_w = 0;
        }
        if Some(idx) == cursor_unit {
            pos = Some((rows.len(), cur_w));
        }
        let mut cell = *u;
        cell.set_wrap(false);
        cur.push(cell);
        if w == 2 {
            let mut c2 = cell;
            c2.c = '\0';
            c2.clear_cluster();
            let cx = c2.extra_id();
            if cx != 0 && cx != cell.extra_id() {
                cleared_extras.push(cx);
            }
            cur.push(c2);
        }
        cur_w += w;
    }
    cur.resize(cols, Cell::default());
    rows.push(cur);
    (rows, pos)
}

impl Terminal {
    /// Resize the terminal. Dimensions are clamped to `1..=MAX_COLS` x
    /// `1..=MAX_ROWS`. The primary screen reflows; the alternate screen is
    /// simply cropped / padded (full-screen apps repaint on SIGWINCH).
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.clamp(1, MAX_ROWS);
        if cols == self.cols && rows == self.rows {
            return;
        }
        let old_cols = self.cols;
        if cols != old_cols {
            self.clear_prompt_for_resize();
        }

        if self.using_alt_screen {
            let main = std::mem::take(&mut self.alt_grid).into_rows();
            let (g, cur) = self.reflow_main(main, self.alt_cursor, false, cols, rows);
            self.alt_grid = g.into();
            self.alt_cursor = cur;
            simple_resize(&mut self.grid, cols, rows);
            self.cursor_row = self.cursor_row.min(rows - 1);
            self.cursor_col = self.cursor_col.min(cols - 1);
        } else {
            let main = std::mem::take(&mut self.grid).into_rows();
            let wrap_next = self.wrap_next;
            let (g, cur) = self.reflow_main(main, (self.cursor_row, self.cursor_col), wrap_next, cols, rows);
            self.grid = g.into();
            self.cursor_row = cur.0.min(rows - 1);
            self.cursor_col = cur.1.min(cols - 1);
            simple_resize(&mut self.alt_grid, cols, rows);
        }

        if cols != old_cols {
            self.wrap_next = false;
            self.invalidate_selection();
        }
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.main_scroll_region = (0, rows - 1);
        self.saved.row = self.saved.row.min(rows - 1);
        self.saved.col = self.saved.col.min(cols - 1);
        self.saved_alt.row = self.saved_alt.row.min(rows - 1);
        self.saved_alt.col = self.saved_alt.col.min(cols - 1);
        self.alt_cursor = (self.alt_cursor.0.min(rows - 1), self.alt_cursor.1.min(cols - 1));
        self.tab_stops.resize(cols, false);
        for (i, stop) in self.tab_stops.iter_mut().enumerate().take(cols).skip(old_cols.min(cols)) {
            *stop = i % 8 == 0;
        }
        self.scroll_offset = self.scroll_offset.min(self.scrollback.len());
        self.grid.mark_all_dirty();
        self.invalidate_scroll_shift();
    }

    /// kitty / Ghostty "clear prompt on resize": at a shell prompt (OSC 133
    /// after `A`, before `C`) the shell repaints its prompt on SIGWINCH. If we
    /// reflowed the old prompt lines it would repaint below them and leave a
    /// cascade of copies, so erase from the prompt start line to the end of the
    /// screen first and park the cursor on that line, column 0.
    fn clear_prompt_for_resize(&mut self) {
        if self.using_alt_screen {
            return;
        }
        let Some(pl) = self.blocks.prompt_start_line() else { return };
        let sb = self.scrollback.len();
        // Only a prompt that is on the live screen and not below the cursor.
        if pl < sb || pl > self.abs_cursor_line() {
            return;
        }
        let row = pl - sb;
        if row >= self.rows {
            return;
        }
        let blank = Cell::default();
        for r in row..self.rows {
            self.grid.fill_row(r, blank);
        }
        if row > 0 {
            // The prompt starts a new logical line.
            if let Some(l) = self.grid.rows[row - 1].last_mut() {
                l.set_wrap(false);
            }
        }
        self.cursor_row = row;
        self.cursor_col = 0;
        self.wrap_next = false;
        // Drop pre-resize `cmd_start` / `cont_starts` coordinates (e.g. a
        // wrapped multi-line prompt that collapses to fewer rows when widened)
        // so `pending_command_line()` safely falls back to `scrape_command_line()`
        // until the shell emits a fresh `133;B`.
        self.blocks.on_prompt_start(pl);
        // Anything the app drew from here on is gone as well.
        if self.frame_top.is_some_and(|f| f >= pl) {
            self.frame_top = None;
        }
    }

    fn push_scrollback(&mut self, mut row: Vec<Cell>) {
        let len = super::grid::trimmed_len(&row);
        row.truncate(len);
        if row.capacity() > len.max(16) * 2 {
            row.shrink_to_fit();
        }
        self.scrollback.push_back(row);
        if self.scrollback.len() > self.max_scrollback {
            if let Some(old) = self.scrollback.pop_front() {
                self.recycle_row(old);
            }
            self.shift_top_lines(1);
        }
    }

    /// Reflow the primary screen `main` together with `self.scrollback`.
    /// `self.cols` still holds the OLD width. Returns the new grid and cursor.
    fn reflow_main(
        &mut self,
        mut main: Vec<Vec<Cell>>,
        cursor: (usize, usize),
        wrap_next: bool,
        new_cols: usize,
        new_rows: usize,
    ) -> (Vec<Vec<Cell>>, (usize, usize)) {
        if main.is_empty() {
            return ((0..new_rows).map(|_| blank_row(new_cols)).collect(), (0, 0));
        }
        let old_cols = self.cols;
        // Rows below the cursor that are blank are dropped and re-added as
        // padding, so the content (not the empty tail) drives scrolling.
        let mut keep_end = cursor.0.min(main.len() - 1);
        if let Some(last) = main.iter().rposition(|r| r.iter().any(|c| !cell_is_blank(c))) {
            keep_end = keep_end.max(last);
        }

        if new_cols == old_cols {
            // Row-count change only: move whole lines between grid and scrollback.
            main.truncate(keep_end + 1);
            let mut cur_row = cursor.0.min(main.len() - 1);
            let content = main.len();
            if content > new_rows {
                let shift = (content - new_rows).min(cur_row);
                let top: Vec<Vec<Cell>> = main.drain(..shift).collect();
                for row in top {
                    self.push_scrollback(row);
                }
                cur_row -= shift;
                main.truncate(new_rows);
            } else if content < new_rows && !self.scrollback.is_empty() {
                let pull = (new_rows - content).min(self.scrollback.len());
                let at = self.scrollback.len() - pull;
                let pulled: Vec<Vec<Cell>> = self.scrollback.drain(at..).collect();
                main.splice(0..0, pulled);
                cur_row += pull;
                self.scroll_offset = self.scroll_offset.saturating_sub(pull);
            }
            while main.len() < new_rows {
                main.push(blank_row(new_cols));
            }
            for r in main.iter_mut() {
                r.resize(new_cols, Cell::default());
            }
            return (main, (cur_row, cursor.1.min(new_cols - 1)));
        }

        // ── Column change: rewrap logical lines ──
        let nsb = self.scrollback.len();
        let trailing = main.len() - (keep_end + 1);
        let mut all: Vec<Vec<Cell>> = Vec::with_capacity(nsb + keep_end + 1);
        all.extend(self.scrollback.drain(..));
        all.extend(main.drain(..=keep_end));
        let keep_abs = nsb + keep_end;
        let cursor_abs = nsb + cursor.0.min(keep_end);
        let cursor_col = cursor.1;

        // Inline TUIs (ink / Claude Code) repaint their frame with "cursor up
        // N, erase below": those rows are cropped / padded, never rewrapped,
        // so N still points at the frame's first line after the resize.
        let mut tail = match self.frame_top {
            Some(f) if f <= cursor_abs && f < all.len() => f,
            _ => all.len(),
        };
        while tail > 0 && tail < all.len() && all[tail - 1].last().is_some_and(|c| c.wrap()) {
            tail -= 1;
        }

        let mut out: Vec<Vec<Cell>> = Vec::with_capacity(all.len());
        let mut remap: Vec<usize> = Vec::with_capacity(all.len());
        let mut cur_out = (0usize, 0usize);
        // Reused scratch buffer across all logical lines (avoids 10k+ allocs/resize).
        let mut units: Vec<(Cell, usize)> = Vec::with_capacity(old_cols.max(new_cols));
        let mut cleared_extras: Vec<u16> = Vec::new();
        let mut i = 0;
        while i < all.len() {
            if i >= tail {
                let mut row = std::mem::take(&mut all[i]);
                simple_resize_row(&mut row, new_cols);
                if let Some(l) = row.last_mut() {
                    l.set_wrap(false);
                }
                if i == cursor_abs {
                    cur_out = (out.len(), cursor_col.min(new_cols - 1));
                }
                remap.push(out.len());
                out.push(row);
                i += 1;
                continue;
            }
            let start = i;
            let mut end = i;
            while end + 1 < all.len() && all[end].last().is_some_and(|c| c.wrap()) {
                end += 1;
            }
            let has_cursor = cursor_abs >= start && cursor_abs <= end;
            // Fast path: single non-wrapped row without cursor whose content
            // already fits in `new_cols` — reuse its buffer in place with zero
            // intermediate `units` / `wrap_units` allocation.
            if start == end && !has_cursor {
                let take = all[start]
                    .iter()
                    .rposition(|c| !cell_is_blank(c))
                    .map_or(0, |p| p + 1);
                if take <= new_cols && !all[start][..take].iter().any(|c| c.is_spacer()) {
                    let mut row = std::mem::take(&mut all[start]);
                    row.truncate(take);
                    if let Some(l) = row.last_mut() {
                        l.set_wrap(false);
                    }
                    remap.push(out.len());
                    out.push(row);
                    i = end + 1;
                    continue;
                }
            }
            units.clear();
            let mut cursor_unit = 0usize;
            for (off, row) in all[start..=end].iter().enumerate() {
                let r = start + off;
                if has_cursor && r == cursor_abs {
                    let limit = if wrap_next { row.len() } else { cursor_col.min(row.len()) };
                    cursor_unit = units.len() + row[..limit].iter().filter(|c| !c.is_continuation()).count();
                }
                let take = if r == end {
                    row.iter().rposition(|c| !cell_is_blank(c)).map_or(0, |p| p + 1)
                } else {
                    row.len()
                };
                for (j, &c) in row[..take].iter().enumerate() {
                    if c.is_continuation() {
                        continue;
                    }
                    let wide = j + 1 < row.len() && row[j + 1].c == '\0' && !row[j + 1].is_spacer();
                    let w = if wide {
                        2
                    } else {
                        1
                    };
                    let mut u = c;
                    u.set_wrap(false);
                    units.push((u, w));
                }
            }
            if has_cursor {
                while units.len() <= cursor_unit {
                    units.push((Cell::default(), 1));
                }
            }
            let (lines, pos) = wrap_units(&units, new_cols, has_cursor.then_some(cursor_unit), &mut cleared_extras);
            let base = out.len();
            if let Some((rr, cc)) = pos {
                cur_out = (base + rr, cc);
            }
            let n = lines.len();
            for r in start..=end {
                remap.push(base + (r - start).min(n - 1));
            }
            out.extend(lines);
            i = end + 1;
        }

        let total = out.len();
        let (cr, cc) = cur_out;
        let grid_start = total.saturating_sub(new_rows).min(cr);
        let mut grid: Vec<Vec<Cell>> = out.split_off(grid_start);
        grid.truncate(new_rows);
        // Grid rows must always be padded to exact `new_cols` (fast-path rows
        // above were kept trimmed).
        for r in grid.iter_mut() {
            r.resize(new_cols, Cell::default());
        }
        while grid.len() < new_rows {
            grid.push(blank_row(new_cols));
        }
        let mut dropped = 0;
        let mut sb: std::collections::VecDeque<Vec<Cell>> = out.into();
        if sb.len() > self.max_scrollback {
            dropped = sb.len() - self.max_scrollback;
            for _ in 0..dropped {
                if let Some(old) = sb.pop_front() {
                    self.recycle_row(old);
                }
            }
        }
        for r in sb.iter_mut() {
            let len = super::grid::trimmed_len(r);
            r.truncate(len);
            // Avoid calling `shrink_to_fit` (realloc) on every row; only shrink
            // rows with substantial wasted capacity.
            if r.capacity() > len.max(16) * 2 {
                r.shrink_to_fit();
            }
        }
        self.scrollback = sb;

        for id in cleared_extras {
            self.sync_local_extra_id(id);
        }
        if dropped > 0 {
            self.evicted_lines = self.evicted_lines.saturating_add(dropped as u64);
        }
        let map_line = move |l: usize| -> usize {
            let n = if l <= keep_abs { remap[l] } else { total + (l - keep_abs - 1) };
            n.saturating_sub(dropped)
        };
        let _ = trailing;
        self.blocks.remap_lines(&map_line);
        for m in &mut self.marks {
            m.line = map_line(m.line);
        }
        self.frame_top = self.frame_top.map(map_line);

        (grid, (cr - grid_start, cc.min(new_cols - 1)))
    }
}
