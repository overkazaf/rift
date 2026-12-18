use std::cell::RefCell;

use crate::config::Theme;
use crate::renderer::font::FontManager;
use crate::terminal::grid::Cell;
use crate::ui::kit::Rect;

/// Scrollback search overlay — Cmd+F / Ctrl+Shift+F.
pub struct SearchOverlay {
    pub visible: bool,
    pub query: String,
    /// Caret position in characters within `query`.
    pub cursor: usize,
    /// True when reopened with a preserved/seeded query so typing replaces it.
    pub selected_all: bool,
    pub case_sensitive: bool,
    pub regex_mode: bool,
    pub regex_error: Option<String>,
    pub matches: Vec<SearchMatch>,
    pub current_match: usize,
    layout: RefCell<SearchLayout>,
}

#[derive(Default, Clone, Copy)]
struct SearchLayout {
    bar: Rect,
    input: Rect,
    case_btn: Rect,
    regex_btn: Rect,
    prev_btn: Rect,
    next_btn: Rect,
    close_btn: Rect,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchHit {
    Input,
    Case,
    Regex,
    Prev,
    Next,
    Close,
    Inside,
    Outside,
}

/// Case folding that never changes the char count (so cell mapping stays 1:1):
/// first char of the Unicode lowercase mapping.
fn fold(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub row: usize,
    pub col_start: usize,
    pub col_end: usize,
}

#[allow(dead_code)]
impl SearchOverlay {
    pub fn new() -> Self {
        Self {
            visible: false,
            query: String::new(),
            cursor: 0,
            selected_all: false,
            case_sensitive: false,
            regex_mode: false,
            regex_error: None,
            matches: Vec::new(),
            current_match: 0,
            layout: RefCell::new(SearchLayout::default()),
        }
    }

    /// Toggle visibility while keeping the previous query selected (commercial
    /// Find UX: reopening Find never wipes what you just searched for).
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.cursor = self.query.chars().count();
            self.selected_all = !self.query.is_empty();
        }
    }

    /// Open Find, optionally seeding with single-line selected text (otherwise
    /// preserving the previous query with select-all active).
    pub fn open_with_seed(&mut self, seed: Option<&str>) {
        self.visible = true;
        if let Some(s) = seed.map(str::trim).filter(|s| !s.is_empty() && !s.contains('\n') && !s.contains('\r')) {
            self.query = s.to_string();
        }
        self.cursor = self.query.chars().count();
        self.selected_all = !self.query.is_empty();
    }

    fn take_selection(&mut self) -> bool {
        if !std::mem::take(&mut self.selected_all) {
            return false;
        }
        self.query.clear();
        self.cursor = 0;
        true
    }

    fn byte_at(&self, char_idx: usize) -> usize {
        self.query.char_indices().nth(char_idx).map_or(self.query.len(), |(b, _)| b)
    }

    pub fn insert_str(&mut self, s: &str) -> SearchAction {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        if !clean.is_empty() {
            self.take_selection();
            let at = self.byte_at(self.cursor);
            self.query.insert_str(at, &clean);
            self.cursor += clean.chars().count();
        }
        SearchAction::UpdateSearch
    }

    pub fn paste(&mut self, text: &str) -> SearchAction {
        let first = text.lines().next().unwrap_or("");
        self.insert_str(first)
    }

    pub fn select_all(&mut self) {
        self.selected_all = !self.query.is_empty();
        self.cursor = self.query.chars().count();
    }

    pub fn move_left(&mut self) {
        if std::mem::take(&mut self.selected_all) {
            self.cursor = 0;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    pub fn move_right(&mut self) {
        if !std::mem::take(&mut self.selected_all) {
            self.cursor = (self.cursor + 1).min(self.query.chars().count());
        }
    }

    pub fn move_home(&mut self) {
        self.selected_all = false;
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.selected_all = false;
        self.cursor = self.query.chars().count();
    }

    pub fn toggle_case(&mut self) -> SearchAction {
        self.case_sensitive = !self.case_sensitive;
        SearchAction::UpdateSearch
    }

    pub fn toggle_regex(&mut self) -> SearchAction {
        self.regex_mode = !self.regex_mode;
        SearchAction::UpdateSearch
    }

    pub fn next_match(&mut self) -> Option<SearchAction> {
        if self.matches.is_empty() {
            return None;
        }
        self.current_match = (self.current_match + 1) % self.matches.len();
        Some(SearchAction::JumpToMatch(self.current_match))
    }

    pub fn prev_match(&mut self) -> Option<SearchAction> {
        if self.matches.is_empty() {
            return None;
        }
        self.current_match = self.current_match.checked_sub(1).unwrap_or(self.matches.len() - 1);
        Some(SearchAction::JumpToMatch(self.current_match))
    }

    pub fn current_match_row(&self) -> Option<usize> {
        self.matches.get(self.current_match).map(|m| m.row)
    }

    /// O(log M) slice of matches whose absolute row falls in
    /// `[view_min_abs, view_max_abs]` (inclusive), paired with the starting
    /// index into `self.matches` so callers can identify `self.current_match`.
    pub fn visible_matches(&self, view_min_abs: usize, view_max_abs: usize) -> (usize, &[SearchMatch]) {
        if self.matches.is_empty() || view_min_abs > view_max_abs {
            return (0, &[]);
        }
        let lo = self.matches.partition_point(|m| m.row < view_min_abs);
        let hi = self.matches.partition_point(|m| m.row <= view_max_abs);
        (lo, &self.matches[lo..hi])
    }

    pub fn hit_test(&self, x: usize, y: usize) -> SearchHit {
        if !self.visible {
            return SearchHit::Outside;
        }
        let l = *self.layout.borrow();
        if !l.bar.contains(x, y) {
            return SearchHit::Outside;
        }
        if l.case_btn.contains(x, y) {
            SearchHit::Case
        } else if l.regex_btn.contains(x, y) {
            SearchHit::Regex
        } else if l.prev_btn.contains(x, y) {
            SearchHit::Prev
        } else if l.next_btn.contains(x, y) {
            SearchHit::Next
        } else if l.close_btn.contains(x, y) {
            SearchHit::Close
        } else if l.input.contains(x, y) {
            SearchHit::Input
        } else {
            SearchHit::Inside
        }
    }

    /// Handle a left click at `(x, y)` on the search bar.
    pub fn handle_click(&mut self, x: usize, y: usize) -> Option<SearchAction> {
        match self.hit_test(x, y) {
            SearchHit::Case => Some(self.toggle_case()),
            SearchHit::Regex => Some(self.toggle_regex()),
            SearchHit::Prev => self.prev_match(),
            SearchHit::Next => self.next_match(),
            SearchHit::Close => {
                self.visible = false;
                None
            }
            SearchHit::Input => {
                self.selected_all = false;
                None
            }
            SearchHit::Inside | SearchHit::Outside => None,
        }
    }

    pub fn handle_key(&mut self, key: SearchKey) -> Option<SearchAction> {
        match key {
            SearchKey::Char(c) => {
                self.take_selection();
                let at = self.byte_at(self.cursor);
                self.query.insert(at, c);
                self.cursor += 1;
                Some(SearchAction::UpdateSearch)
            }
            SearchKey::Space => {
                self.take_selection();
                let at = self.byte_at(self.cursor);
                self.query.insert(at, ' ');
                self.cursor += 1;
                Some(SearchAction::UpdateSearch)
            }
            SearchKey::Backspace => {
                if !self.take_selection() && self.cursor > 0 {
                    let a = self.byte_at(self.cursor - 1);
                    let b = self.byte_at(self.cursor);
                    self.query.replace_range(a..b, "");
                    self.cursor -= 1;
                }
                if self.query.is_empty() {
                    self.matches.clear();
                    self.current_match = 0;
                    self.regex_error = None;
                }
                Some(SearchAction::UpdateSearch)
            }
            SearchKey::Enter => self.next_match(),
            SearchKey::ShiftEnter => self.prev_match(),
            SearchKey::Escape => {
                self.visible = false;
                None
            }
        }
    }

    /// Search through scrollback buffer and visible grid.
    ///
    /// Works on *cells*, not bytes: reported columns are cell columns (so CJK and
    /// accented text highlight in the right place), wide-glyph continuation cells
    /// are skipped, and rows that soft-wrapped (`Cell::wrap` on the last cell) are
    /// searched as one logical line, so a match split across the wrap is found. A
    /// wrapped match is reported on its first row, highlighted up to that row's end.
    /// `self.matches` is always sorted ascending by `row` (for `visible_matches`).
    pub fn search(&mut self, scrollback: &std::collections::VecDeque<Vec<Cell>>, grid: &[Vec<Cell>]) {
        self.matches.clear();
        self.current_match = 0;
        self.regex_error = None;
        if self.query.is_empty() {
            return;
        }

        let compiled_re = if self.regex_mode {
            match MiniRegex::compile(&self.query, self.case_sensitive) {
                Ok(re) => Some(re),
                Err(e) => {
                    self.regex_error = Some(e);
                    return;
                }
            }
        } else {
            None
        };
        let literal_query: Vec<char> = if self.case_sensitive {
            self.query.chars().collect()
        } else {
            self.query.chars().map(fold).collect()
        };

        let sb = scrollback.len();
        let total = sb + grid.len();
        let row_at = |i: usize| -> &[Cell] { if i < sb { &scrollback[i] } else { &grid[i - sb] } };
        let cols = grid.first().map_or(0, |r| r.len());

        let mut chars: Vec<char> = Vec::new();
        let mut pos: Vec<(usize, usize, usize)> = Vec::new();
        let mut scratch = compiled_re.as_ref().map(|re| RegexScratch::new(re.prog.len()));
        let mut step_budget: usize = MAX_SEARCH_STEPS;
        let mut i = 0;
        while i < total && self.matches.len() < MAX_SEARCH_MATCHES && step_budget > 0 {
            chars.clear();
            pos.clear();
            loop {
                let row = row_at(i);
                let mut col = 0;
                while col < row.len() {
                    let cell = &row[col];
                    if cell.c == '\0' {
                        col += 1;
                        continue;
                    }
                    let mut next = col + 1;
                    while next < row.len() && row[next].c == '\0' {
                        next += 1;
                    }
                    chars.push(if self.case_sensitive { cell.c } else { fold(cell.c) });
                    pos.push((i, col, next));
                    col = next;
                }
                let wraps = row.last().is_some_and(|c| c.wrap());
                if !wraps {
                    for col in row.len()..cols {
                        chars.push(' ');
                        pos.push((i, col, col + 1));
                    }
                }
                i += 1;
                if !wraps || i >= total {
                    break;
                }
            }
            if let Some(ref re) = compiled_re {
                let sc = scratch.as_mut().expect("scratch matches compiled_re");
                // Trim trailing empty cells on logical lines for regex `$` anchors.
                let trimmed_len = chars
                    .iter()
                    .rposition(|&c| c != ' ')
                    .map_or(0, |k| k + 1);
                let hay = &chars[..trimmed_len];
                let mut st = 0;
                while st <= hay.len() && self.matches.len() < MAX_SEARCH_MATCHES && step_budget > 0 {
                    match re.find_at_scratch(hay, st, sc, &mut step_budget) {
                        Some((ms, me)) if me > ms => {
                            let (row, col_start, _) = pos[ms];
                            let (end_row, _, end_col) = pos[me - 1];
                            let col_end = if end_row == row { end_col } else { row_at(row).len() };
                            self.matches.push(SearchMatch { row, col_start, col_end });
                            st = me;
                        }
                        Some((ms, _)) => {
                            // Empty match at `ms`: advance past `ms` instead of re-scanning `st..=ms`.
                            st = ms + 1;
                        }
                        None => break,
                    }
                }
            } else {
                if chars.len() < literal_query.len() {
                    continue;
                }
                for st in 0..=chars.len() - literal_query.len() {
                    if self.matches.len() >= MAX_SEARCH_MATCHES {
                        break;
                    }
                    if chars[st] != literal_query[0] || chars[st..st + literal_query.len()] != literal_query[..] {
                        continue;
                    }
                    let (row, col_start, _) = pos[st];
                    let (end_row, _, end_col) = pos[st + literal_query.len() - 1];
                    let col_end = if end_row == row { end_col } else { row_at(row).len() };
                    self.matches.push(SearchMatch { row, col_start, col_end });
                }
            }
        }

        if !self.matches.is_empty() {
            self.current_match = self.matches.len() - 1;
        }
    }

    pub fn match_count(&self) -> usize {
        self.matches.len()
    }

    /// Render the floating find bar anchored at `top_y` (e.g. `tab_bar_height() + 8`)
    /// with optional IME composition `preedit`. Returns the input caret `Rect`
    /// for OS IME candidate-window placement.
    #[allow(clippy::too_many_arguments)]
    pub fn render_at(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
        top_y: usize,
        preedit: Option<(&str, Option<(usize, usize)>)>,
    ) -> Option<Rect> {
        use crate::ui::kit::{Ctx, Tokens};
        if !self.visible {
            return None;
        }
        let tk = Tokens::new(theme, font.cell_width.max(1), font.cell_height.max(1));
        let mut cx = Ctx::new(buffer, width, height, font, &tk);

        // Floating find bar, top-right below `top_y`:
        // [ input ............ ] [Aa] [.*]  n/m  [▲] [▼] [×]
        let bar_w = (58 * tk.cw).min(width.saturating_sub(2 * tk.sp.lg));
        let bar_h = tk.input_h + 2 * tk.sp.sm;
        let bar_y = top_y.min(height.saturating_sub(bar_h + tk.sp.sm));
        let bar = Rect::new(width.saturating_sub(bar_w + tk.sp.lg), bar_y, bar_w, bar_h);
        let inner = cx.float(bar);

        let gap = tk.sp.xs;
        let btn_h = inner.h;
        let close_w = tk.cw * 3;
        let nav_w = tk.cw * 3;
        let toggle_w = tk.cw * 4;

        let close_x = inner.right().saturating_sub(close_w);
        let next_x = close_x.saturating_sub(nav_w + gap);
        let prev_x = next_x.saturating_sub(nav_w + gap);

        let count_str = if self.regex_error.is_some() {
            "err".to_string()
        } else {
            format!(
                "{}/{}",
                if self.matches.is_empty() { 0 } else { self.current_match + 1 },
                self.matches.len()
            )
        };
        let count_w = cx.tw(&count_str).max(tk.cw * 3);
        let count_x = prev_x.saturating_sub(count_w + tk.sp.sm);
        let regex_x = count_x.saturating_sub(toggle_w + tk.sp.sm);
        let case_x = regex_x.saturating_sub(toggle_w + gap);

        let close_btn = Rect::new(close_x, inner.y, close_w, btn_h);
        let next_btn = Rect::new(next_x, inner.y, nav_w, btn_h);
        let prev_btn = Rect::new(prev_x, inner.y, nav_w, btn_h);
        let regex_btn = Rect::new(regex_x, inner.y, toggle_w, btn_h);
        let case_btn = Rect::new(case_x, inner.y, toggle_w, btn_h);
        let input = Rect::new(inner.x, inner.y, case_x.saturating_sub(inner.x + tk.sp.sm), inner.h);

        let draw_chip = |cx: &mut Ctx, r: Rect, label: &str, active: bool, danger: bool| {
            let bg = if danger {
                cx.tk.tint(crate::ui::kit::Tone::Danger, cx.tk.surface)
            } else if active {
                cx.tk.accent_soft
            } else {
                cx.tk.elevated
            };
            let edge = if danger {
                cx.tk.danger
            } else if active {
                cx.tk.accent
            } else {
                cx.tk.border
            };
            let fg = if danger {
                cx.tk.danger
            } else if active {
                cx.tk.accent
            } else {
                cx.tk.text_muted
            };
            cx.fill_rrect(r, cx.tk.radius_sm, edge);
            cx.fill_rrect(r.inset(1, 1), cx.tk.radius_sm.saturating_sub(1), bg);
            let ty = cx.text_y(r.y, r.h);
            cx.text_center(r.x, ty, r.w, label, fg);
        };

        draw_chip(&mut cx, case_btn, "Aa", self.case_sensitive, false);
        draw_chip(&mut cx, regex_btn, ".*", self.regex_mode, self.regex_error.is_some());
        draw_chip(&mut cx, prev_btn, "\u{25b2}", false, false);
        draw_chip(&mut cx, next_btn, "\u{25bc}", false, false);
        draw_chip(&mut cx, close_btn, "\u{00d7}", false, false);

        let count_color = if self.regex_error.is_some() || (self.matches.is_empty() && !self.query.is_empty()) {
            tk.danger
        } else {
            tk.text_muted
        };
        let cy = cx.text_y(inner.y, inner.h);
        cx.text(count_x, cy, &count_str, count_color);

        let sel = if self.selected_all && !self.query.is_empty() {
            Some((0, self.query.chars().count()))
        } else {
            None
        };
        let caret = cx.text_input_with_preedit(
            input,
            &self.query,
            self.cursor,
            sel,
            preedit,
            "Find in scrollback",
            true,
        );

        *self.layout.borrow_mut() = SearchLayout {
            bar,
            input,
            case_btn,
            regex_btn,
            prev_btn,
            next_btn,
            close_btn,
        };
        Some(caret)
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        let top_y = font.cell_height + 24;
        let _ = self.render_at(buffer, width, height, font, theme, top_y, None);
    }
}

pub enum SearchKey {
    Char(char),
    Space,
    Backspace,
    Enter,
    ShiftEnter,
    Escape,
}

pub enum SearchAction {
    UpdateSearch,
    JumpToMatch(usize),
}

// ───────────────────── Lightweight Bounded Regex VM ─────────────────────

#[derive(Clone, Debug)]
enum ClassAtom {
    Char(char),
    Range(char, char),
    Digit,
    Word,
    Space,
    NotDigit,
    NotWord,
    NotSpace,
}

impl ClassAtom {
    fn matches(&self, c: char) -> bool {
        match *self {
            ClassAtom::Char(x) => c == x,
            ClassAtom::Range(a, b) => c >= a && c <= b,
            ClassAtom::Digit => c.is_ascii_digit(),
            ClassAtom::Word => c.is_alphanumeric() || c == '_',
            ClassAtom::Space => c.is_whitespace(),
            ClassAtom::NotDigit => !c.is_ascii_digit(),
            ClassAtom::NotWord => !(c.is_alphanumeric() || c == '_'),
            ClassAtom::NotSpace => !c.is_whitespace(),
        }
    }
}

#[derive(Clone, Debug)]
enum Inst {
    Char(char),
    Any,
    Class { negated: bool, atoms: Vec<ClassAtom> },
    StartAnchor,
    EndAnchor,
    Jmp(usize),
    Split(usize, usize),
    Match,
}

const MAX_RE_DEPTH: usize = 64;
const MAX_RE_INSTS: usize = 4_096;
const MAX_SEARCH_STEPS: usize = 2_000_000;
const MAX_SEARCH_MATCHES: usize = 50_000;

struct RegexScratch {
    cur: Vec<usize>,
    next: Vec<usize>,
    seen: Vec<usize>,
    stack: Vec<usize>,
    gen: usize,
}

impl RegexScratch {
    fn new(states: usize) -> Self {
        Self {
            cur: Vec::with_capacity(states),
            next: Vec::with_capacity(states),
            seen: vec![0; states],
            stack: Vec::with_capacity(states.min(256)),
            gen: 0,
        }
    }

    #[inline]
    fn next_gen(&mut self) -> usize {
        if self.gen == usize::MAX {
            self.seen.fill(0);
            self.gen = 1;
        } else {
            self.gen += 1;
        }
        self.gen
    }
}

struct MiniRegex {
    prog: Vec<Inst>,
}

impl MiniRegex {
    fn compile(pattern: &str, case_sensitive: bool) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut p = ReParser { chars: &chars, pos: 0, case_sensitive, depth: 0 };
        let mut prog = p.parse_alt()?;
        if p.pos < p.chars.len() {
            return Err("unexpected ')'".into());
        }
        if prog.len() >= MAX_RE_INSTS {
            return Err("pattern too large".into());
        }
        prog.push(Inst::Match);
        Ok(Self { prog })
    }

    /// Thompson NFA simulation reusing scratch buffers and bounded by `budget`.
    fn find_at_scratch(
        &self,
        hay: &[char],
        from: usize,
        sc: &mut RegexScratch,
        budget: &mut usize,
    ) -> Option<(usize, usize)> {
        for start in from..=hay.len() {
            if *budget == 0 {
                return None;
            }
            if let Some(end) = self.match_from_scratch(hay, start, sc, budget) {
                return Some((start, end));
            }
        }
        None
    }

    fn match_from_scratch(
        &self,
        hay: &[char],
        start: usize,
        sc: &mut RegexScratch,
        budget: &mut usize,
    ) -> Option<usize> {
        sc.cur.clear();
        sc.next.clear();

        let add = |pc: usize, pos: usize, list: &mut Vec<usize>, seen: &mut [usize], stack: &mut Vec<usize>, gen: usize, prog: &[Inst], budget: &mut usize| {
            stack.clear();
            stack.push(pc);
            while let Some(ip) = stack.pop() {
                if ip >= prog.len() || seen[ip] == gen {
                    continue;
                }
                seen[ip] = gen;
                *budget = budget.saturating_sub(1);
                if *budget == 0 {
                    return;
                }
                match prog[ip] {
                    Inst::Jmp(t) => stack.push(t),
                    Inst::Split(a, b) => {
                        stack.push(b);
                        stack.push(a);
                    }
                    Inst::StartAnchor => {
                        if pos == 0 {
                            stack.push(ip + 1);
                        }
                    }
                    Inst::EndAnchor => {
                        if pos == hay.len() {
                            stack.push(ip + 1);
                        }
                    }
                    _ => list.push(ip),
                }
            }
        };

        let gen = sc.next_gen();
        add(0, start, &mut sc.cur, &mut sc.seen, &mut sc.stack, gen, &self.prog, budget);
        let mut best: Option<usize> = None;
        let mut pos = start;
        loop {
            if sc.cur.iter().any(|&ip| matches!(self.prog[ip], Inst::Match)) {
                best = Some(pos);
            }
            if pos >= hay.len() || sc.cur.is_empty() || *budget == 0 {
                break;
            }
            let c = hay[pos];
            pos += 1;
            let gen = sc.next_gen();
            sc.next.clear();
            for idx in 0..sc.cur.len() {
                let ip = sc.cur[idx];
                *budget = budget.saturating_sub(1);
                if *budget == 0 {
                    break;
                }
                let matched = match &self.prog[ip] {
                    Inst::Char(x) => c == *x,
                    Inst::Any => true,
                    Inst::Class { negated, atoms } => {
                        let hit = atoms.iter().any(|a| a.matches(c));
                        if *negated { !hit } else { hit }
                    }
                    _ => false,
                };
                if matched {
                    add(ip + 1, pos, &mut sc.next, &mut sc.seen, &mut sc.stack, gen, &self.prog, budget);
                }
            }
            std::mem::swap(&mut sc.cur, &mut sc.next);
        }
        best
    }
}

struct ReParser<'a> {
    chars: &'a [char],
    pos: usize,
    case_sensitive: bool,
    depth: usize,
}

impl<'a> ReParser<'a> {
    fn norm(&self, c: char) -> char {
        if self.case_sensitive { c } else { fold(c) }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> Result<Vec<Inst>, String> {
        let mut left = self.parse_concat()?;
        while self.peek() == Some('|') {
            self.next();
            let right = self.parse_concat()?;
            if left.len().saturating_add(right.len()).saturating_add(2) > MAX_RE_INSTS {
                return Err("pattern too large".into());
            }
            let mut out = Vec::with_capacity(left.len() + right.len() + 2);
            let r_start = 1 + left.len() + 1;
            let end = r_start + right.len();
            out.push(Inst::Split(1, r_start));
            shift_append(&mut out, left, 1);
            out.push(Inst::Jmp(end));
            shift_append(&mut out, right, r_start);
            left = out;
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> Result<Vec<Inst>, String> {
        let mut out = Vec::new();
        while let Some(c) = self.peek() {
            if c == ')' || c == '|' {
                break;
            }
            let atom = self.parse_quantified()?;
            let off = out.len();
            if off.saturating_add(atom.len()) > MAX_RE_INSTS {
                return Err("pattern too large".into());
            }
            shift_append(&mut out, atom, off);
        }
        Ok(out)
    }

    fn parse_quantified(&mut self) -> Result<Vec<Inst>, String> {
        let atom = self.parse_atom()?;
        match self.peek() {
            Some('*') => {
                self.next();
                let mut out = Vec::with_capacity(atom.len() + 2);
                let end = atom.len() + 2;
                out.push(Inst::Split(1, end));
                shift_append(&mut out, atom, 1);
                out.push(Inst::Jmp(0));
                Ok(out)
            }
            Some('+') => {
                self.next();
                let mut out = Vec::with_capacity(atom.len() + 1);
                let end = atom.len() + 1;
                shift_append(&mut out, atom, 0);
                out.push(Inst::Split(0, end));
                Ok(out)
            }
            Some('?') => {
                self.next();
                let mut out = Vec::with_capacity(atom.len() + 1);
                let end = atom.len() + 1;
                out.push(Inst::Split(1, end));
                shift_append(&mut out, atom, 1);
                Ok(out)
            }
            _ => Ok(atom),
        }
    }

    fn parse_atom(&mut self) -> Result<Vec<Inst>, String> {
        match self.next() {
            None => Err("unexpected end of pattern".into()),
            Some('(') => {
                if self.depth >= MAX_RE_DEPTH {
                    return Err("pattern nesting too deep".into());
                }
                self.depth += 1;
                let inner = self.parse_alt();
                self.depth -= 1;
                let inner = inner?;
                if self.next() != Some(')') {
                    return Err("unclosed '('".into());
                }
                Ok(inner)
            }
            Some('[') => self.parse_class(),
            Some('.') => Ok(vec![Inst::Any]),
            Some('^') => Ok(vec![Inst::StartAnchor]),
            Some('$') => Ok(vec![Inst::EndAnchor]),
            Some('\\') => {
                let esc = self.next().ok_or_else(|| "trailing '\\'".to_string())?;
                Ok(vec![match esc {
                    'd' => Inst::Class { negated: false, atoms: vec![ClassAtom::Digit] },
                    'D' => Inst::Class { negated: false, atoms: vec![ClassAtom::NotDigit] },
                    'w' => Inst::Class { negated: false, atoms: vec![ClassAtom::Word] },
                    'W' => Inst::Class { negated: false, atoms: vec![ClassAtom::NotWord] },
                    's' => Inst::Class { negated: false, atoms: vec![ClassAtom::Space] },
                    'S' => Inst::Class { negated: false, atoms: vec![ClassAtom::NotSpace] },
                    't' => Inst::Char('\t'),
                    c => Inst::Char(self.norm(c)),
                }])
            }
            Some('*' | '+' | '?') => Err("nothing to repeat".into()),
            Some(c) => Ok(vec![Inst::Char(self.norm(c))]),
        }
    }

    fn parse_class(&mut self) -> Result<Vec<Inst>, String> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut atoms = Vec::new();
        while let Some(c) = self.next() {
            if c == ']' && !atoms.is_empty() {
                return Ok(vec![Inst::Class { negated, atoms }]);
            }
            let first = if c == '\\' {
                match self.next() {
                    Some('d') => { atoms.push(ClassAtom::Digit); continue; }
                    Some('D') => { atoms.push(ClassAtom::NotDigit); continue; }
                    Some('w') => { atoms.push(ClassAtom::Word); continue; }
                    Some('W') => { atoms.push(ClassAtom::NotWord); continue; }
                    Some('s') => { atoms.push(ClassAtom::Space); continue; }
                    Some('S') => { atoms.push(ClassAtom::NotSpace); continue; }
                    Some(x) => self.norm(x),
                    None => return Err("unclosed '['".into()),
                }
            } else {
                self.norm(c)
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied().is_some_and(|n| n != ']') {
                self.next();
                let hi = self.next().ok_or_else(|| "unclosed '['".to_string())?;
                let hi = self.norm(hi);
                atoms.push(ClassAtom::Range(first.min(hi), first.max(hi)));
            } else {
                atoms.push(ClassAtom::Char(first));
            }
        }
        Err("unclosed '['".into())
    }
}

fn shift_append(out: &mut Vec<Inst>, items: Vec<Inst>, offset: usize) {
    for inst in items {
        out.push(match inst {
            Inst::Jmp(t) => Inst::Jmp(t + offset),
            Inst::Split(a, b) => Inst::Split(a + offset, b + offset),
            other => other,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn make_row(s: &str) -> Vec<Cell> {
        s.chars()
            .map(|c| {
                let mut cell = Cell::default();
                cell.c = c;
                cell
            })
            .collect()
    }

    #[test]
    fn visible_matches_binary_searches_sorted_rows() {
        let mut s = SearchOverlay::new();
        let mut sb = VecDeque::new();
        for i in 0..500 {
            sb.push_back(make_row(&format!("line {i} needle")));
        }
        let grid = vec![make_row("live 500 needle")];
        s.query = "needle".into();
        s.search(&sb, &grid);
        assert_eq!(s.match_count(), 501);
        let (start, vis) = s.visible_matches(100, 105);
        assert_eq!(start, 100);
        assert_eq!(vis.len(), 6);
        assert_eq!(vis.first().unwrap().row, 100);
        assert_eq!(vis.last().unwrap().row, 105);
        assert_eq!(s.visible_matches(600, 700).1.len(), 0);
    }

    #[test]
    fn case_sensitive_and_regex_modes_work() {
        let mut s = SearchOverlay::new();
        let sb = VecDeque::new();
        let grid = vec![make_row("Error 404"), make_row("error 500"), make_row("ok 200")];

        // Case-insensitive literal
        s.query = "Error".into();
        s.search(&sb, &grid);
        assert_eq!(s.match_count(), 2);

        // Case-sensitive literal
        s.toggle_case();
        s.search(&sb, &grid);
        assert_eq!(s.match_count(), 1);
        assert_eq!(s.matches[0].row, 0);

        // Regex mode (case-insensitive)
        s.toggle_case();
        s.toggle_regex();
        s.query = r"error\s+[45]\d+".into();
        s.search(&sb, &grid);
        assert_eq!(s.regex_error, None);
        assert_eq!(s.match_count(), 2);
        assert_eq!((s.matches[0].col_start, s.matches[0].col_end), (0, 9));

        // Invalid regex records error without panicking
        s.query = "[unclosed".into();
        s.search(&sb, &grid);
        assert!(s.regex_error.is_some());
        assert_eq!(s.match_count(), 0);
    }

    #[test]
    fn reopen_preserves_query_selected_and_seed_replaces() {
        let mut s = SearchOverlay::new();
        s.toggle();
        s.handle_key(SearchKey::Char('a'));
        s.handle_key(SearchKey::Char('b'));
        assert_eq!(s.query, "ab");
        s.toggle(); // close
        s.toggle(); // reopen
        assert_eq!(s.query, "ab");
        assert!(s.selected_all);
        // Typing replaces the preserved selection
        s.handle_key(SearchKey::Char('z'));
        assert_eq!(s.query, "z");
        assert!(!s.selected_all);
        // Seeding from selection
        s.open_with_seed(Some("panic"));
        assert_eq!(s.query, "panic");
        assert!(s.selected_all);
    }

    #[test]
    fn render_at_populates_clickable_hit_targets() {
        let mut s = SearchOverlay::new();
        s.open_with_seed(Some("hi"));
        let mut font = FontManager::new(&crate::config::find_font_path(), 15.0);
        let theme = Theme::catppuccin_mocha();
        let (w, h) = (900, 500);
        let mut buf = vec![0u32; w * h];
        let caret = s.render_at(&mut buf, w, h, &mut font, &theme, 40, None);
        assert!(caret.is_some());
        let l = *s.layout.borrow();
        assert!(l.bar.y >= 40);
        assert_eq!(s.hit_test(l.case_btn.x + 2, l.case_btn.y + 2), SearchHit::Case);
        assert_eq!(s.hit_test(l.regex_btn.x + 2, l.regex_btn.y + 2), SearchHit::Regex);
        assert_eq!(s.hit_test(l.prev_btn.x + 2, l.prev_btn.y + 2), SearchHit::Prev);
        assert_eq!(s.hit_test(l.next_btn.x + 2, l.next_btn.y + 2), SearchHit::Next);
        assert_eq!(s.hit_test(l.close_btn.x + 2, l.close_btn.y + 2), SearchHit::Close);
        assert_eq!(s.hit_test(5, 5), SearchHit::Outside);
        let _ = s.handle_click(l.case_btn.x + 2, l.case_btn.y + 2);
        assert!(s.case_sensitive);
    }

    #[test]
    fn deep_nested_regex_returns_error_without_stack_overflow() {
        let mut s = SearchOverlay::new();
        s.toggle_regex();
        s.query = "(".repeat(5000);
        let sb = VecDeque::new();
        let grid = vec![make_row("hello world")];
        s.search(&sb, &grid);
        assert!(s.regex_error.is_some());
        assert_eq!(s.match_count(), 0);
    }

    #[test]
    fn empty_matching_regex_on_long_line_is_bounded_and_fast() {
        let mut s = SearchOverlay::new();
        s.toggle_regex();
        s.query = "a*".into();
        let sb = VecDeque::new();
        let line = "b".repeat(4000) + "aaa";
        let grid = vec![make_row(&line)];
        let t0 = std::time::Instant::now();
        s.search(&sb, &grid);
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(s.match_count(), 1);
    }
}
