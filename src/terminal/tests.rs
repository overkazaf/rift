//! Unit tests for the Stage A terminal hardening (SGR, graphemes, reflow,
//! modes, kitty keyboard state, OSC handling).

use super::grid::{cells_text, UnderlineStyle};
use super::*;

fn feed(t: &mut Terminal, bytes: &[u8]) {
    let mut p = vte::Parser::new();
    let mut h = AnsiHandler::new(t);
    for &b in bytes {
        p.advance(&mut h, b);
    }
}

fn term(cols: usize, rows: usize, s: &str) -> Terminal {
    let mut t = Terminal::new(cols, rows);
    feed(&mut t, s.as_bytes());
    t
}

fn row(t: &Terminal, r: usize) -> String {
    cells_text(&t.grid[r]).trim_end().to_string()
}

fn reply(t: &mut Terminal) -> String {
    let v: Vec<u8> = t.response_queue.drain(..).flatten().collect();
    String::from_utf8_lossy(&v).into_owned()
}

// ── SGR ──

#[test]
fn sgr_colon_truecolor_with_and_without_colorspace() {
    let t = term(20, 2, "\x1b[38:2::255:100:0mA\x1b[38:2:1:2:3mB\x1b[48:2::9:8:7mC\x1b[38:5:200mD");
    assert!(t.grid[0][0].fg == Color::Rgb(255, 100, 0));
    assert!(t.grid[0][1].fg == Color::Rgb(1, 2, 3));
    assert!(t.grid[0][2].bg == Color::Rgb(9, 8, 7));
    assert!(t.grid[0][3].fg == Color::Indexed(200));
}

#[test]
fn sgr_semicolon_forms_still_work() {
    let t = term(20, 2, "\x1b[38;2;10;20;30;1mA\x1b[48;5;99;4mB");
    assert!(t.grid[0][0].fg == Color::Rgb(10, 20, 30));
    assert!(t.grid[0][0].bold());
    assert!(t.grid[0][1].bg == Color::Indexed(99));
    assert!(t.grid[0][1].underline());
}

#[test]
fn sgr_underline_styles_and_color() {
    let mut t = term(20, 2, "\x1b[4:3mA\x1b[4:0mB\x1b[4:2mC\x1b[4:4mD\x1b[4:5mE\x1b[0m\x1b[21mF");
    let ul = |t: &Terminal, c: usize| t.grid[0][c].ul_style();
    assert_eq!(ul(&t, 0), UnderlineStyle::Curly);
    assert_eq!(ul(&t, 1), UnderlineStyle::None);
    assert!(!t.grid[0][1].underline());
    assert_eq!(ul(&t, 2), UnderlineStyle::Double);
    assert_eq!(ul(&t, 3), UnderlineStyle::Dotted);
    assert_eq!(ul(&t, 4), UnderlineStyle::Dashed);
    assert_eq!(ul(&t, 5), UnderlineStyle::Double);
    feed(&mut t, b"\x1b[0m\x1b[4m\x1b[58:2::1:2:3mG\x1b[58;5;7mH\x1b[59mI");
    assert!(t.grid[0][6].underline_color() == Some(Color::Rgb(1, 2, 3)));
    assert!(t.grid[0][7].underline_color() == Some(Color::Indexed(7)));
    assert!(t.grid[0][8].underline_color().is_none());
}

#[test]
fn sgr_flags_pair_correctly() {
    let t = term(
        30,
        2,
        "\x1b[9mA\x1b[29mB\x1b[53mC\x1b[55mD\x1b[5mE\x1b[25mF\x1b[8mG\x1b[28mH\x1b[1;2mI\x1b[22mJ\x1b[1m\x1b[21mK",
    );
    let a = |c: usize| t.grid[0][c].attrs();
    assert!(a(0).strikethrough && !a(1).strikethrough);
    assert!(a(2).overline && !a(3).overline);
    assert!(a(4).blink && !a(5).blink);
    assert!(a(6).hidden && !a(7).hidden);
    assert!(a(8).bold && a(8).dim);
    assert!(!a(9).bold && !a(9).dim);
    // SGR 21 is double underline, not "bold off".
    assert!(a(10).bold && a(10).ul_style() == UnderlineStyle::Double);
}

#[test]
fn xtmodkeys_is_not_sgr() {
    let t = term(10, 2, "\x1b[>4;2mA");
    assert!(!t.grid[0][0].underline());
}

// ── Graphemes ──

#[test]
fn combining_mark_takes_no_cell() {
    let t = term(20, 2, "e\u{301}x");
    assert_eq!(t.cursor_col, 2);
    assert_eq!(t.grid[0][0].c, 'e');
    assert_eq!(t.grid[0][0].text(), "e\u{301}");
    assert_eq!(t.grid[0][1].c, 'x');
}

#[test]
fn zwj_sequence_is_one_wide_cluster() {
    let t = term(20, 2, "👩\u{200d}💻x");
    assert_eq!(t.cursor_col, 3);
    assert_eq!(t.grid[0][0].text(), "👩\u{200d}💻");
    assert_eq!(t.grid[0][1].c, '\0');
    assert_eq!(t.grid[0][2].c, 'x');
}

#[test]
fn vs16_widens_and_skin_tone_and_flags_attach() {
    let t = term(20, 2, "❤\u{fe0f}x");
    assert_eq!(t.cursor_col, 3);
    assert_eq!(t.grid[0][0].text(), "❤\u{fe0f}");
    assert_eq!(t.grid[0][1].c, '\0');

    let t = term(20, 2, "👍\u{1F3FD}x");
    assert_eq!(t.cursor_col, 3);
    assert_eq!(t.grid[0][0].text(), "👍\u{1F3FD}");

    let t = term(20, 2, "🇺🇸🇯🇵");
    assert_eq!(t.grid[0][0].text(), "🇺🇸");
    assert_eq!(t.grid[0][2].text(), "🇯🇵");
    assert_eq!(t.cursor_col, 4);
}

#[test]
fn cluster_text_helpers() {
    let t = term(20, 2, "ae\u{301}b");
    assert_eq!(cells_text(&t.grid[0]).trim_end(), "ae\u{301}b");
}

#[test]
fn wide_char_at_last_column_wraps_with_spacer() {
    let t = term(4, 3, "abc你");
    assert_eq!(t.cursor_row, 1);
    assert_eq!(t.cursor_col, 2);
    assert!(t.grid[0][3].wrap());
    assert_eq!(t.grid[1][0].c, '你');
}

// ── Reflow ──

#[test]
fn reflow_narrow_then_wide_roundtrips_and_tracks_cursor() {
    let mut t = term(40, 6, "0123456789 abcdefghij ABCDEFGHIJ klmnopqrst\r\nsecond\r\n$ ");
    let before: Vec<String> = (0..6).map(|r| row(&t, r)).collect();
    t.resize(15, 6);
    assert_eq!(row(&t, 0), "0123456789 abcd");
    assert!(t.grid[0][14].wrap());
    // cursor stays right after the prompt
    let (cr, cc) = (t.cursor_row, t.cursor_col);
    assert_eq!(row(&t, cr).trim_end(), "$");
    assert_eq!(cc, 2);
    t.resize(40, 6);
    let after: Vec<String> = (0..6).map(|r| row(&t, r)).collect();
    assert_eq!(before, after);
    assert_eq!((t.cursor_row, t.cursor_col), (3, 2));
}

#[test]
fn reflow_pushes_overflow_into_scrollback_and_keeps_cursor_visible() {
    let mut t = term(20, 4, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\nprompt$ ");
    // 40 a's = 2 rows + prompt row = 3 rows; narrow to 10 => 4 + 1 rows
    t.resize(10, 4);
    assert!(!t.scrollback.is_empty());
    assert_eq!(row(&t, t.cursor_row), "prompt$");
    assert_eq!(t.cursor_col, 8);
}

#[test]
fn wrap_next_cursor_survives_reflow() {
    let mut t = term(10, 3, "0123456789");
    assert!(t.wrap_next);
    t.resize(20, 3);
    feed(&mut t, b"X");
    assert_eq!(row(&t, 0), "0123456789X");
}

#[test]
fn shrink_rows_pushes_top_lines_and_grow_pulls_back() {
    let mut t = Terminal::new(10, 6);
    for i in 0..6 {
        feed(&mut t, format!("row{i}\r\n").as_bytes());
    }
    let sb0 = t.scrollback.len();
    t.resize(10, 3);
    assert!(t.scrollback.len() > sb0);
    assert_eq!(t.cursor_row, 2);
    let sb1 = t.scrollback.len();
    t.resize(10, 6);
    assert!(t.scrollback.len() < sb1);
    // everything is still there in order
    let all: Vec<String> = (0..t.scrollback.len() + t.rows)
        .map(|i| cells_text(t.abs_line(i).unwrap()).trim_end().to_string())
        .collect();
    let joined = all.join("|");
    assert!(joined.contains("row0|row1|row2|row3|row4|row5"), "{joined}");
}

#[test]
fn reflow_remaps_marks() {
    let mut t = Terminal::new(10, 8);
    feed(&mut t, b"aaaaaaaaaaaaaaaaaaaa\r\n");
    feed(&mut t, b"\x1b]133;A\x07$ ");
    let line_before = t.marks[0].line;
    assert_eq!(line_before, 2);
    t.resize(5, 8);
    // 20 a's now take 4 rows, so the prompt moved down by 2
    assert_eq!(t.marks[0].line, 4);
    assert_eq!(t.abs_cursor_line(), 4);
}

#[test]
fn resize_extremes_never_panic() {
    let mut t = Terminal::new(0, 0);
    assert_eq!((t.cols, t.rows), (1, 1));
    t.resize(0, 0);
    feed(&mut t, "wide 你好 text\r\n\r\n".as_bytes());
    t.resize(1, 100);
    t.resize(100, 1);
    t.resize(usize::MAX, usize::MAX);
    assert_eq!((t.cols, t.rows), (MAX_COLS, MAX_ROWS));
}

// ── Modes ──

#[test]
fn sync_output_2026() {
    let mut t = term(10, 2, "\x1b[?2026h");
    assert!(t.sync_pending());
    feed(&mut t, b"\x1b[?2026$p");
    assert_eq!(reply(&mut t), "\x1b[?2026;1$y");
    std::thread::sleep(std::time::Duration::from_millis(170));
    assert!(!t.sync_pending(), "safety timeout");
    feed(&mut t, b"\x1b[?2026l");
    assert!(!t.sync_pending());
    feed(&mut t, b"\x1b[?2026$p");
    assert_eq!(reply(&mut t), "\x1b[?2026;2$y");
}

#[test]
fn origin_mode_is_relative_to_scroll_region() {
    let mut t = term(10, 10, "\x1b[3;6r\x1b[?6h\x1b[1;1HX");
    assert_eq!(t.cursor_row, 2);
    assert_eq!(t.grid[2][0].c, 'X');
    feed(&mut t, b"\x1b[99;1H");
    assert_eq!(t.cursor_row, 5);
    feed(&mut t, b"\x1b[6n");
    assert_eq!(reply(&mut t), "\x1b[4;1R");
    feed(&mut t, b"\x1b[?6l\x1b[1;1H");
    assert_eq!(t.cursor_row, 0);
}

#[test]
fn autowrap_off_overwrites_last_column() {
    let mut t = term(5, 2, "\x1b[?7labcdefgh");
    assert_eq!(row(&t, 0), "abcdh");
    assert_eq!(t.cursor_row, 0);
    feed(&mut t, b"\x1b[?7h\x1b[1;1Habcdefg");
    assert_eq!(row(&t, 0), "abcde");
    assert_eq!(row(&t, 1), "fg");
}

#[test]
fn decsc_decrc_saves_attrs_charset_origin() {
    let mut t = term(10, 5, "\x1b[?6h\x1b[3;3H\x1b[1;31m\x1b(0\x1b7");
    feed(&mut t, b"\x1b[0m\x1b(B\x1b[?6l\x1b[1;1H\x1b8x");
    assert!(t.attrs.bold);
    assert!(t.fg == Color::Indexed(1));
    assert!(t.g0_charset == Charset::LineDrawing);
    assert!(t.origin_mode);
    assert_eq!(t.grid[2][2].c, '│'); // 'x' through the restored line-drawing charset
}

#[test]
fn mode_1048_saves_and_restores_cursor() {
    let t = term(10, 5, "\x1b[3;4H\x1b[?1048h\x1b[1;1H\x1b[?1048l");
    assert_eq!((t.cursor_row, t.cursor_col), (2, 3));
}

#[test]
fn decscnm_reverse_screen() {
    let mut t = term(10, 2, "\x1b[?5h");
    assert!(t.reverse_screen);
    feed(&mut t, b"\x1b[?5l");
    assert!(!t.reverse_screen);
}

#[test]
fn ed3_clears_scrollback_only() {
    let mut t = Terminal::new(10, 3);
    for i in 0..10 {
        feed(&mut t, format!("l{i}\r\n").as_bytes());
    }
    assert!(!t.scrollback.is_empty());
    feed(&mut t, b"visible\x1b[3J");
    assert_eq!(t.scrollback.len(), 0);
    assert!(row(&t, t.cursor_row).starts_with("visible"));
    // ED 2 leaves the scrollback alone
    for i in 0..10 {
        feed(&mut t, format!("m{i}\r\n").as_bytes());
    }
    let n = t.scrollback.len();
    feed(&mut t, b"\x1b[2J");
    assert_eq!(t.scrollback.len(), n);
}

#[test]
fn tab_stops_hts_tbc_cht_cbt() {
    let mut t = term(40, 2, "\x1b[3g\x1b[1;5H\x1bH\x1b[1;12H\x1bH\x1b[1;1H");
    feed(&mut t, b"\t");
    assert_eq!(t.cursor_col, 4);
    feed(&mut t, b"\t");
    assert_eq!(t.cursor_col, 11);
    feed(&mut t, b"\x1b[Z");
    assert_eq!(t.cursor_col, 4);
    feed(&mut t, b"\x1b[2I");
    assert_eq!(t.cursor_col, 39);
    feed(&mut t, b"\x1b[2Z");
    assert_eq!(t.cursor_col, 4);
    // TBC 0 clears the stop under the cursor
    feed(&mut t, b"\x1b[0g\x1b[1;1H\t");
    assert_eq!(t.cursor_col, 11);
}

#[test]
fn rep_and_hpa_vpr_hpr() {
    let mut t = term(20, 5, "ab\x1b[3b");
    assert_eq!(row(&t, 0), "abbbb");
    feed(&mut t, b"\x1b[1;1H\x1b[5`");
    assert_eq!(t.cursor_col, 4);
    feed(&mut t, b"\x1b[2a");
    assert_eq!(t.cursor_col, 6);
    feed(&mut t, b"\x1b[2e");
    assert_eq!(t.cursor_row, 2);
}

#[test]
fn decstr_soft_reset() {
    let mut t = term(10, 5, "\x1b[1;31m\x1b[?7l\x1b[?6h\x1b[2;4r\x1b[4h\x1b[?25l");
    feed(&mut t, b"\x1b[!p");
    assert!(t.autowrap && !t.origin_mode && !t.insert_mode && t.cursor_visible);
    assert!(!t.attrs.bold && t.fg == Color::Default);
    assert_eq!((t.scroll_top, t.scroll_bottom), (0, 4));
}

#[test]
fn title_stack_and_xtversion_and_da() {
    let mut t = term(10, 2, "\x1b]2;one\x07\x1b[22;0t\x1b]2;two\x07");
    assert_eq!(t.title.as_deref(), Some("two"));
    feed(&mut t, b"\x1b[23;0t");
    assert_eq!(t.title.as_deref(), Some("one"));
    feed(&mut t, b"\x1b[>q");
    let r = reply(&mut t);
    assert!(r.starts_with("\x1bP>|Rift ") && r.ends_with("\x1b\\"), "{r:?}");
    feed(&mut t, b"\x1b[c\x1b[>c");
    let r = reply(&mut t);
    assert!(r.contains("\x1b[?62;") && r.contains("\x1b[>"), "{r:?}");
}

#[test]
fn decrqm_reports_known_and_unknown_modes() {
    let mut t = term(10, 2, "\x1b[?7$p\x1b[?25l\x1b[?25$p\x1b[?9999$p\x1b[4$p");
    assert_eq!(reply(&mut t), "\x1b[?7;1$y\x1b[?25;2$y\x1b[?9999;0$y\x1b[4;2$y");
}

#[test]
fn mouse_modes_track_independently() {
    let mut t = term(10, 2, "\x1b[?1000h\x1b[?1002h");
    assert!(t.mouse_mode == MouseMode::ButtonTrack);
    feed(&mut t, b"\x1b[?1002l");
    assert!(t.mouse_mode == MouseMode::Press, "disabling 1002 must not kill 1000");
    feed(&mut t, b"\x1b[?1003h");
    assert!(t.mouse_mode == MouseMode::AnyEvent);
    feed(&mut t, b"\x1b[?1003l\x1b[?1000l");
    assert!(t.mouse_mode == MouseMode::None);
}

// ── Kitty keyboard ──

#[test]
fn kitty_keyboard_stack() {
    let mut t = term(10, 2, "");
    assert_eq!(t.kitty_keyboard_flags(), 0);
    feed(&mut t, b"\x1b[>1u");
    assert_eq!(t.kitty_keyboard_flags(), 1);
    feed(&mut t, b"\x1b[>11u");
    assert_eq!(t.kitty_keyboard_flags(), 11);
    assert_eq!(t.kitty_keyboard_stack_depth(), 2);
    feed(&mut t, b"\x1b[?u");
    assert_eq!(reply(&mut t), "\x1b[?11u");
    feed(&mut t, b"\x1b[=4;2u");
    assert_eq!(t.kitty_keyboard_flags(), 15);
    feed(&mut t, b"\x1b[=1;3u");
    assert_eq!(t.kitty_keyboard_flags(), 14);
    feed(&mut t, b"\x1b[=5;1u");
    assert_eq!(t.kitty_keyboard_flags(), 5);
    feed(&mut t, b"\x1b[<u");
    assert_eq!(t.kitty_keyboard_flags(), 1);
    feed(&mut t, b"\x1b[<5u");
    assert_eq!(t.kitty_keyboard_flags(), 0);
    assert_eq!(t.kitty_keyboard_stack_depth(), 0);
}

#[test]
fn kitty_keyboard_stacks_are_per_screen() {
    let mut t = term(10, 2, "\x1b[>3u");
    feed(&mut t, b"\x1b[?1049h");
    assert_eq!(t.kitty_keyboard_flags(), 0);
    feed(&mut t, b"\x1b[>8u");
    assert_eq!(t.kitty_keyboard_flags(), 8);
    feed(&mut t, b"\x1b[?1049l");
    assert_eq!(t.kitty_keyboard_flags(), 3);
}

// ── OSC ──

#[test]
fn osc8_hyperlinks() {
    let mut t = term(30, 3, "a\x1b]8;;https://x.test/p?q=1;2\x1b\\link\x1b]8;;\x1b\\z");
    assert_eq!(t.hyperlink_at(0, 0), None);
    assert_eq!(t.hyperlink_at(0, 1), Some("https://x.test/p?q=1;2"));
    assert_eq!(t.hyperlink_at(0, 3), Some("https://x.test/p?q=1;2"));
    assert_eq!(t.hyperlink_at(0, 4), Some("https://x.test/p?q=1;2"));
    assert_eq!(t.hyperlink_at(0, 5), None);
    assert_eq!(row(&t, 0), "alinkz");
    // ids dedupe and survive reflow/scroll
    feed(&mut t, b"\r\n\x1b]8;id=k;https://y.test\x07w\x1b]8;;\x07");
    assert_eq!(t.hyperlink_at(1, 0), Some("https://y.test"));
}

#[test]
fn osc9_and_osc777_notifications() {
    let mut t = term(10, 2, "\x1b]9;build done\x07\x1b]777;notify;Title;Body;more\x1b\\\x1b]9;4;1;50\x07");
    let n = t.take_notifications();
    assert_eq!(n.len(), 2);
    assert_eq!(n[0], Notification { title: String::new(), body: "build done".into() });
    assert_eq!(n[1], Notification { title: "Title".into(), body: "Body;more".into() });
    assert!(t.take_notifications().is_empty());
}

#[test]
fn osc_color_queries() {
    let mut t = term(10, 2, "");
    t.set_reported_colors((0xff, 0x80, 0x00), (0x01, 0x02, 0x03), (0xaa, 0xbb, 0xcc));
    feed(&mut t, b"\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]12;?\x07");
    assert_eq!(
        reply(&mut t),
        "\x1b]10;rgb:ffff/8080/0000\x07\x1b]11;rgb:0101/0202/0303\x1b\\\x1b]12;rgb:aaaa/bbbb/cccc\x07"
    );
}

#[test]
fn osc4_set_query_reset() {
    let mut t = term(10, 2, "");
    t.set_reported_palette(&[(1, 2, 3)]);
    feed(&mut t, b"\x1b]4;0;?\x07");
    assert_eq!(reply(&mut t), "\x1b]4;0;rgb:0101/0202/0303\x07");
    let g0 = t.palette_gen;
    feed(&mut t, b"\x1b]4;1;rgb:ff/00/80;2;#00ff00\x07");
    assert_eq!(t.palette_override(1), Some((255, 0, 128)));
    assert_eq!(t.palette_override(2), Some((0, 255, 0)));
    assert!(t.palette_gen != g0);
    feed(&mut t, b"\x1b]4;1;?\x07");
    assert_eq!(reply(&mut t), "\x1b]4;1;rgb:ffff/0000/8080\x07");
    feed(&mut t, b"\x1b]104;1\x07");
    assert_eq!(t.palette_override(1), None);
    assert_eq!(t.palette_override(2), Some((0, 255, 0)));
    feed(&mut t, b"\x1b]104\x07");
    assert_eq!(t.palette_override(2), None);
}

#[test]
fn osc1_icon_title() {
    let t = term(10, 2, "\x1b]1;icon\x07\x1b]2;win\x07");
    assert_eq!(t.icon_title.as_deref(), Some("icon"));
    assert_eq!(t.title.as_deref(), Some("win"));
}

// ── Parameter caps ──

#[test]
fn huge_repeat_counts_are_cheap() {
    let mut t = Terminal::new(200, 50);
    let start = std::time::Instant::now();
    for seq in ["\x1b[65535S", "\x1b[65535T", "\x1b[65535L", "\x1b[65535M", "\x1b[65535@", "\x1b[65535P", "\x1b[65535X", "a\x1b[65535b"] {
        for _ in 0..20 {
            feed(&mut t, seq.as_bytes());
        }
    }
    assert!(start.elapsed() < std::time::Duration::from_millis(200), "{:?}", start.elapsed());
    assert!(t.scrollback.len() <= 2100, "{}", t.scrollback.len());
}

// ── Compact scrollback / extent hints ──

/// Padded text of scrollback row `i` (rows are stored without their blank tail).
fn sb_text(t: &Terminal, i: usize) -> String {
    let mut r = t.scrollback[i].clone();
    r.resize(t.cols, Cell::default());
    cells_text(&r).trim_end().to_string()
}

#[test]
fn scrollback_rows_are_stored_trimmed_with_content_intact() {
    let mut t = Terminal::new(40, 3);
    for i in 0..10 {
        feed(&mut t, format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(t.scrollback.len(), 8);
    for i in 0..8 {
        assert_eq!(sb_text(&t, i), format!("line {i}"));
        assert_eq!(t.scrollback[i].len(), format!("line {i}").len(), "row {i} keeps only its used cells");
    }
    // An empty line is an empty row.
    feed(&mut t, b"\r\n\r\n\r\n\r\n\r\n");
    assert!(t.scrollback.iter().rev().take(2).all(|r| r.is_empty()));
    // The recycled screen rows are fully blank again (no stale text from hints).
    feed(&mut t, b"\r\n\r\n\r\n");
    assert!(t.grid.iter().all(|r| r.iter().all(|c| c.is_default_blank())));
}

#[test]
fn scrollback_keeps_styled_blanks_wraps_and_wide_cells() {
    let mut t = Terminal::new(10, 2);
    // Colored blank tail (BCE-style) must survive trimming; trailing default blanks must not.
    feed(&mut t, b"\x1b[44mab\x1b[K\x1b[0m\r\n");
    // Soft-wrapped line: the wrap flag lives on the (full-width) row's last cell.
    feed(&mut t, b"0123456789wrapped\r\n");
    // Wide char + combining mark + link-ish extras.
    feed(&mut t, "\u{4e2d}e\u{301}\r\n".as_bytes());
    feed(&mut t, b"\r\n\r\n");
    let r0 = &t.scrollback[0];
    assert_eq!(r0.len(), 10, "colored blanks are content");
    assert!(r0[5].bg == Color::Indexed(4) && r0[9].bg == Color::Indexed(4));
    let r1 = &t.scrollback[1];
    assert_eq!(r1.len(), 10);
    assert!(r1.last().unwrap().wrap());
    assert_eq!(sb_text(&t, 2), "wrapped");
    assert_eq!(sb_text(&t, 3), "\u{4e2d}e\u{301}");
    assert_eq!(t.scrollback[3][0].c, '\u{4e2d}');
    assert_eq!(t.scrollback[3][1].c, '\0');
    assert_eq!(t.scrollback[3][2].extra(), "\u{301}");
}

#[test]
fn scroll_region_and_alt_screen_keep_hints_consistent() {
    let mut t = Terminal::new(12, 5);
    feed(&mut t, b"top\r\nmid\r\nbot\x1b[2;4r");
    // Scroll inside a region (rows 2..4): content leaving the region is not lost or duplicated.
    feed(&mut t, b"\x1b[4;1Hx\n\ny\n");
    let rows: Vec<String> = (0..5).map(|r| row(&t, r)).collect();
    assert_eq!(rows[0], "top");
    // Alt screen: scrolling there never feeds scrollback and leaves no residue.
    let before = t.scrollback.len();
    feed(&mut t, b"\x1b[?1049h\x1b[2J\x1b[Halt\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n");
    assert_eq!(t.scrollback.len(), before);
    feed(&mut t, b"\x1b[?1049l");
    assert_eq!(row(&t, 0), "top");
    feed(&mut t, b"\x1b[?1049h");
    assert!(t.grid.iter().all(|r| r.iter().all(|c| c.is_default_blank())), "alt screen re-entered clean");
}

#[test]
fn direct_grid_writes_are_never_lost_by_extent_hints() {
    // Code that pokes `grid` directly (tests, tools) bypasses the tracked fast paths;
    // the hints must notice and the cell must still reach scrollback.
    let mut t = Terminal::new(20, 3);
    t.grid[0][17].c = 'Z';
    t.grid[0][17].fg = Color::Indexed(3);
    feed(&mut t, b"\x1b[3;1H\n");
    assert_eq!(t.scrollback.len(), 1);
    assert_eq!(t.scrollback[0].len(), 18);
    assert_eq!(t.scrollback[0][17].c, 'Z');
    // And again after the hints were rebuilt and tracked writes happened in between.
    feed(&mut t, b"abc");
    t.grid[0][15].c = 'Q';
    feed(&mut t, b"\n");
    assert_eq!(t.scrollback[1].len(), 16);
    assert_eq!(t.scrollback[1][15].c, 'Q');
}

#[test]
fn readers_handle_trimmed_scrollback_rows() {
    use crate::tools::search::SearchOverlay;
    use crate::window::Selection;
    let mut t = Terminal::new(30, 3);
    feed(&mut t, b"alpha beta  \r\nsecond line\r\nthird\r\n\r\nfifth\r\nsixth\r\n");
    assert!(t.scrollback.len() >= 4);
    assert!(t.scrollback.iter().all(|r| r.len() < 30));
    // Selection across trimmed rows (including a click far past the end of text).
    let mut sel = Selection::new();
    sel.start_at(0, 6);
    sel.extend_to(1, 29);
    assert_eq!(sel.extract_text(|r| t.abs_line(r)), "beta\nsecond line");
    let (a, b) = crate::window::selection::word_at(&t, 0, 25);
    assert_eq!((a.0, b.0), (0, 0));
    assert_eq!((a.1, b.1), (10, 29), "blank tail selects the whitespace run to the right edge");
    let (la, lb) = crate::window::selection::line_at(&t, 1);
    assert_eq!((la, lb), ((1, 0), (1, 29)));
    // Search sees trailing blanks of a trimmed row, and text on both kinds of rows.
    let mut so = SearchOverlay::new();
    so.query = "beta  ".to_string();
    so.search(&t.scrollback, &t.grid);
    assert_eq!(so.matches.len(), 1);
    so.query = "sixth".to_string();
    so.search(&t.scrollback, &t.grid);
    assert_eq!(so.matches.len(), 1);
    // Output text (copy output) and session scrollback extraction.
    let out = crate::blocks_ui::output_text(&t, 0, 2);
    assert_eq!(out, "alpha beta\nsecond line\nthird");
    // Hyperlink / cwd lookups on a short row do not index out of range.
    assert!(t.hyperlink_at_abs(0, 28).is_none());
}

// ── Resize vs. shell prompt (OSC 133) and inline TUIs ──

/// Whole buffer (scrollback + screen) as trimmed lines.
fn buffer_lines(t: &Terminal) -> Vec<String> {
    let mut v: Vec<String> = t.scrollback.iter().map(|r| cells_text(r).trim_end().to_string()).collect();
    v.extend((0..t.rows).map(|r| row(t, r)));
    v
}

/// What zsh + powerlevel10k (two-line prompt, right prompt) emits after SIGWINCH.
fn p10k_prompt(cols: usize) -> Vec<u8> {
    let right = "12:34:56";
    let mut s = String::new();
    s.push_str("\x1b]133;A\x07\x1b[1m~/proj  main \u{276f}\x1b[0m");
    s.push_str(&format!("\x1b[{}G{right}\r\n", cols.saturating_sub(right.len()) + 1));
    s.push_str("\u{276f} \x1b]133;B\x07");
    s.into_bytes()
}

fn count(lines: &[String], needle: &str) -> usize {
    lines.iter().filter(|l| l.contains(needle)).count()
}

#[test]
fn resize_at_prompt_erases_prompt_so_redraw_leaves_one_copy() {
    let mut t = Terminal::new(60, 10);
    feed(&mut t, b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a b c\r\n\x1b]133;D;0\x07");
    feed(&mut t, &p10k_prompt(60));
    assert!(t.at_shell_prompt());
    assert_eq!(count(&buffer_lines(&t), "~/proj"), 1);

    // Drag the window edge: many width changes, the shell repaints after each.
    for cols in [52, 44, 38, 30, 41, 55, 70, 33] {
        t.resize(cols, 10);
        // Right after the resize the old prompt is gone and the cursor sits
        // where the prompt started.
        let lines = buffer_lines(&t);
        assert_eq!(count(&lines, "~/proj"), 0, "stale prompt survived resize to {cols}: {lines:?}");
        assert_eq!(t.cursor_col, 0);
        assert_eq!(row(&t, t.cursor_row), "");
        feed(&mut t, &p10k_prompt(cols));
        let lines = buffer_lines(&t);
        assert_eq!(count(&lines, "~/proj"), 1, "duplicate prompt at {cols} cols: {lines:?}");
        assert_eq!(count(&lines, "12:34:56"), 1, "{lines:?}");
        assert_eq!(count(&lines, "a b c"), 1, "command output must survive: {lines:?}");
        assert!(t.at_shell_prompt());
    }
}

#[test]
fn resize_with_typed_input_and_wrapped_prompt_line() {
    let mut t = Terminal::new(30, 8);
    feed(&mut t, b"out1\r\nout2\r\n");
    feed(&mut t, b"\x1b]133;A\x07\x1b[32muser@host\x1b[0m ~/a/very/long/path/that/wraps \xe2\x9d\xaf \x1b]133;B\x07git status --short --branch");
    t.resize(20, 8);
    let lines = buffer_lines(&t);
    assert_eq!(count(&lines, "out1"), 1);
    assert_eq!(count(&lines, "user@host"), 0, "{lines:?}");
    assert_eq!(count(&lines, "git status"), 0, "{lines:?}");
    let r = t.cursor_row;
    assert_eq!(r, 2, "cursor returns to the prompt start line");
}

#[test]
fn resize_while_command_runs_or_without_osc133_still_reflows() {
    // No shell integration: plain reflow (nothing may be erased).
    let mut t = term(20, 6, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n$ ");
    t.resize(10, 6);
    assert!(buffer_lines(&t).join("").contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    // A command is running (after C): output stays.
    let mut t = Terminal::new(20, 6);
    feed(&mut t, b"\x1b]133;A\x07$ \x1b]133;B\x07sleep\r\n\x1b]133;C\x07progress 1234567890123456789012\r\n");
    t.resize(10, 6);
    assert_eq!(count(&buffer_lines(&t), "$"), 1);
    assert!(buffer_lines(&t).join("").contains("progress1234567890123456789012") || buffer_lines(&t).join("").contains("progress"));
    // Alt screen: never touched.
    let mut t = Terminal::new(20, 6);
    feed(&mut t, b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b[?1049hvim");
    t.resize(30, 6);
    assert!(!t.at_shell_prompt());
}

// ── Stale mouse tracking ──

#[test]
fn prompt_start_clears_mouse_tracking_left_by_a_killed_program() {
    let mut t = Terminal::new(40, 8);
    // A TUI enables SGR mouse mode, then dies without cleanup (Ctrl+C):
    // its `?1000l` never arrives.
    feed(&mut t, b"\x1b[?1000;1002;1006h");
    assert_ne!(t.mouse_mode, MouseMode::None);
    assert_eq!(t.mouse_encoding, MouseEncoding::Sgr);
    // The shell draws its next prompt (OSC 133 A). The stale mode must go,
    // or every click leaks an `ESC[<..M` report into the shell's input
    // (visible as `0;15;19M` at the prompt).
    feed(&mut t, b"\x1b]133;A\x07$ \x1b]133;B\x07");
    assert_eq!(t.mouse_mode, MouseMode::None);
    assert_eq!(t.mouse_encoding, MouseEncoding::Default);
    // Any-event mode clears the same way.
    feed(&mut t, b"\x1b[?1003h");
    assert_eq!(t.mouse_mode, MouseMode::AnyEvent);
    feed(&mut t, b"\x1b]133;A\x07$ \x1b]133;B\x07");
    assert_eq!(t.mouse_mode, MouseMode::None);
}

#[test]
fn stale_mouse_survives_without_shell_integration() {
    // No OSC 133 anywhere: mode must NOT be cleared at arbitrary output
    // (only prompt starts and process exits reset it).
    let mut t = Terminal::new(40, 8);
    feed(&mut t, b"\x1b[?1000hjust some output\r\n");
    assert_eq!(t.mouse_mode, MouseMode::Press);
}

// ── CJK wrap: nothing lost at line ends ──

#[test]
fn cjk_and_ascii_runs_across_wrap_lose_no_characters() {
    // A real mixed line whose wide chars land on last columns in several
    // widths; exercises put_char's wide wrap and print_ascii_run's stretch
    // boundaries. Every character must survive the soft wraps.
    let line = "go build ./... 全部通过,包内没有任何 TODO/FIXME/未实现的功能 (10 个任务计划)逐项核对";
    for cols in [9, 10, 11, 13, 17, 20, 21, 37] {
        let mut t = Terminal::new(cols, 8);
        let mut data = line.as_bytes().to_vec();
        data.extend_from_slice(b"\r\n");
        feed(&mut t, &data);
        let got = buffer_lines(&t).join("");
        for c in line.chars().filter(|c| !c.is_whitespace()) {
            assert!(got.contains(c), "cols={cols}: '{c}' lost; got {got:?}");
        }
    }
}

// ink-style inline TUI: box frame redrawn with "cursor up N + erase below".
fn ink_frame(cols: usize, tick: usize) -> Vec<String> {
    let inner = cols.saturating_sub(2);
    let pad = |s: String| {
        let mut s: String = s.chars().take(inner).collect();
        while s.chars().count() < inner {
            s.push(' ');
        }
        s
    };
    let mut v = vec![format!("\u{256d}{}\u{256e}", "\u{2500}".repeat(inner))];
    v.push(format!("\u{2502}{}\u{2502}", pad(" > who are you".into())));
    v.push(format!("\u{2502}{}\u{2502}", pad(format!(" \u{273b} Meandering\u{2026} ({tick}s \u{00b7} esc to interrupt)"))));
    v.push(format!("\u{2502}{}\u{2502}", pad(" context: 12345 tokens".into())));
    v.push(format!("\u{2502}{}\u{2502}", pad(" -- INSERT --".into())));
    v.push(format!("\u{2570}{}\u{256f}", "\u{2500}".repeat(inner)));
    v
}

/// One ink repaint: sync begin, move to the old frame top, erase, draw, sync end.
fn ink_repaint(prev_lines: usize, frame: &[String], style: u8) -> Vec<u8> {
    let mut s = String::from("\x1b[?2026h");
    if prev_lines > 0 {
        if style == 0 {
            s.push_str(&format!("\x1b[{prev_lines}A\x1b[G\x1b[J"));
        } else {
            // ansi-escapes eraseLines(n): [2K, up, [2K, up ... , [G
            let n = prev_lines + 1;
            for i in 0..n {
                s.push_str("\x1b[2K");
                if i + 1 < n {
                    s.push_str("\x1b[1A");
                }
            }
            s.push_str("\x1b[G");
        }
    }
    s.push_str(&frame.join("\r\n"));
    s.push_str("\r\n\x1b[?2026l");
    s.into_bytes()
}

fn history() -> &'static str {
    "$ claude\r\nWelcome to Claude Code\r\n/help for help\r\n"
}

fn screen_text(t: &Terminal) -> Vec<String> {
    buffer_lines(t)
}

#[test]
fn ink_redraw_after_resize_matches_a_fresh_render() {
    for style in [0u8, 1] {
        for (from, to) in [(60usize, 40usize), (60, 24), (40, 60), (50, 50 - 7), (30, 90)] {
            let mut t = Terminal::new(from, 14);
            feed(&mut t, history().as_bytes());
            feed(&mut t, &ink_repaint(0, &ink_frame(from, 1), style));
            feed(&mut t, &ink_repaint(6, &ink_frame(from, 2), style));
            // Window resized, SIGWINCH: the app repaints for the new width.
            t.resize(to, 14);
            feed(&mut t, &ink_repaint(6, &ink_frame(to, 3), style));

            let mut fresh = Terminal::new(to, 14);
            feed(&mut fresh, history().as_bytes());
            feed(&mut fresh, &ink_repaint(0, &ink_frame(to, 3), style));

            assert_eq!(screen_text(&t), screen_text(&fresh), "style {style}: {from} -> {to}");
            assert_eq!((t.cursor_row, t.cursor_col), (fresh.cursor_row, fresh.cursor_col), "cursor, style {style}: {from} -> {to}");
        }
    }
}

#[test]
fn ink_redraw_survives_a_resize_storm() {
    let mut t = Terminal::new(70, 14);
    feed(&mut t, history().as_bytes());
    feed(&mut t, &ink_repaint(0, &ink_frame(70, 1), 0));
    let mut w = 70;
    for (i, to) in [64usize, 58, 51, 47, 40, 36, 44, 58, 77, 90, 66].into_iter().enumerate() {
        t.resize(to, 14);
        feed(&mut t, &ink_repaint(6, &ink_frame(to, i + 2), 0));
        w = to;
    }
    let mut fresh = Terminal::new(w, 14);
    feed(&mut fresh, history().as_bytes());
    feed(&mut fresh, &ink_repaint(0, &ink_frame(w, 12), 0));
    assert_eq!(screen_text(&t), screen_text(&fresh));
}

#[test]
fn ink_frame_at_bottom_with_scroll_and_row_changes() {
    // The frame is pushed against the bottom, the screen scrolls, then both
    // the width and the height change.
    let mut t = Terminal::new(50, 8);
    for i in 0..10 {
        feed(&mut t, format!("line {i}\r\n").as_bytes());
    }
    feed(&mut t, &ink_repaint(0, &ink_frame(50, 1), 0));
    feed(&mut t, &ink_repaint(6, &ink_frame(50, 2), 0));
    t.resize(33, 10);
    feed(&mut t, &ink_repaint(6, &ink_frame(33, 3), 0));
    let lines = screen_text(&t);
    assert_eq!(count(&lines, "Meandering"), 1, "{lines:?}");
    assert_eq!(count(&lines, "\u{256d}"), 1, "{lines:?}");
    assert_eq!(count(&lines, "\u{2570}"), 1, "{lines:?}");
    assert_eq!(count(&lines, "line 9"), 1);
}

#[test]
fn plain_output_without_sync_updates_still_reflows() {
    // Only apps that use synchronized updates get the cropped-frame treatment.
    let mut t = term(20, 6, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\nend");
    t.resize(10, 6);
    assert_eq!(buffer_lines(&t).iter().filter(|l| l.starts_with("aaaaaaaaaa")).count(), 4);
}

#[test]
fn interner_recycles_past_65535_entries_and_local_extras_work_lock_free() {
    // Stress >65,535 distinct (cluster, link, ulc) entries on an isolated
    // Interner so parallel tests sharing the global table aren't disturbed.
    let mut table = super::grid::Interner::new();
    let hot_id = table.intern("\u{301}", 1, None);
    assert_ne!(hot_id, 0);
    let mut last_id = 0u16;
    for i in 0u32..70_000 {
        // Periodically touch `hot_id` so clock second-chance keeps it alive.
        if i % 1000 == 0 {
            let _ = table.get(hot_id);
        }
        let color = Color::Rgb(((i >> 16) & 0xff) as u8, ((i >> 8) & 0xff) as u8, (i & 0xff) as u8);
        let id = table.intern("", ((i % 65_000) + 1) as u16, Some(color));
        assert_ne!(id, 0, "exhausted interner at entry {i}");
        last_id = id;
    }
    // Table stays bounded at 65,536 (slot 0 + 65,535 live entries) with zero bucket leaks.
    assert_eq!(table.len(), 65_536);
    assert_eq!(table.bucket_entries(), 65_535);
    assert!(table.get(last_id).is_some());
    // Hot entry survived clock eviction.
    assert_eq!(table.get(hot_id).unwrap().cluster, "\u{301}");

    // Per-terminal lock-free accessors reflect links, underline colors, and clusters.
    let mut t = Terminal::new(40, 5);
    feed(&mut t, b"\x1b]8;;https://example.com\x1b\\\x1b[4:3;58;2;10;20;30me\xcc\x81\x1b[0m\x1b]8;;\x1b\\");
    let cell = &t.grid[0][0];
    let ex = t.cell_extra(cell);
    assert_eq!(ex.cluster, "\u{301}");
    assert_ne!(ex.link, 0);
    assert_eq!(t.hyperlink_uri(ex.link), Some("https://example.com"));
    assert_eq!(ex.ulc, Some(Color::Rgb(10, 20, 30)));
    assert_eq!(t.cell_link(cell), ex.link);
    assert_eq!(t.cell_underline_color(cell), Some(Color::Rgb(10, 20, 30)));
    assert_eq!(t.cell_cluster(cell), "\u{301}");
}

#[test]
fn dirty_row_and_scroll_delta_tracking() {
    let mut t = Terminal::new(20, 5);
    t.clear_dirty();
    for r in 0..5 {
        assert!(!t.row_dirty(r));
    }
    let g0 = t.content_gen();
    feed(&mut t, b"hello");
    assert_ne!(t.content_gen(), g0);
    assert!(t.row_dirty(0));
    assert!(!t.row_dirty(1));

    // Full-screen scroll_up accumulates scroll_delta and rotates dirty flags.
    t.clear_dirty();
    assert_eq!(t.take_scroll_delta(), 0);
    let sg0 = t.scroll_gen();
    feed(&mut t, b"\x1b[5;1H\r\nline5\r\nline6");
    assert!(t.scroll_gen() > sg0);
    assert!(t.can_scroll_shift());
    assert_eq!(t.peek_scroll_delta(), 2);
    assert_eq!(t.take_scroll_delta(), 2);
    assert_eq!(t.take_scroll_delta(), 0);

    // Partial scroll region invalidates scroll shift.
    t.clear_dirty();
    feed(&mut t, b"\x1b[2;4r\x1b[4;1H\r\n");
    assert!(!t.can_scroll_shift());
    assert_eq!(t.take_scroll_delta(), 0);

    // visible_rows_into matches visible_rows without extra allocation.
    let mut buf = Vec::new();
    t.visible_rows_into(&mut buf);
    assert_eq!(buf.len(), t.visible_rows().len());
}

#[test]
fn scroll_offset_preserved_on_output_and_evicted_lines_increments() {
    let mut t = Terminal::new(20, 4);
    t.set_max_scrollback(10);
    for i in 0..10 {
        feed(&mut t, format!("line-{i:02}\r\n").as_bytes());
    }
    assert_eq!(t.scrollback.len(), 7);
    assert_eq!(t.evicted_lines(), 0);

    // Scroll up 4 lines and record what is currently visible.
    t.scroll_view_up(4);
    assert_eq!(t.scroll_offset, 4);
    let before: Vec<String> = t.visible_rows().iter().map(|r| cells_text(r).trim_end().to_string()).collect();

    // New output arrives while scrolled up: scroll_offset increments to keep
    // the exact same lines pinned on screen (never yanked back to 0).
    feed(&mut t, b"new-a\r\nnew-b\r\n");
    assert_eq!(t.scroll_offset, 6);
    let after: Vec<String> = t.visible_rows().iter().map(|r| cells_text(r).trim_end().to_string()).collect();
    assert_eq!(before, after, "viewport must stay pinned when scrolled up");

    // Push past max_scrollback (10): evicted_lines increments monotonically,
    // and scroll_offset keeps climbing until clamped at scrollback.len().
    for i in 0..5 {
        feed(&mut t, format!("overflow-{i}\r\n").as_bytes());
    }
    assert_eq!(t.scrollback.len(), 10);
    assert_eq!(t.scroll_offset, 10);
    assert!(t.evicted_lines() >= 4, "evicted_lines={}", t.evicted_lines());

    // Opting into scroll_on_output snaps back to live bottom on output.
    t.scroll_to_bottom();
    assert_eq!(t.scroll_offset, 0);
    t.scroll_on_output = true;
    t.scroll_view_up(3);
    assert_eq!(t.scroll_offset, 3);
    feed(&mut t, b"snap");
    assert_eq!(t.scroll_offset, 0);
}

#[test]
fn alt_screen_isolates_saved_cursor_scroll_margins_wrap_next_and_scroll_offset() {
    let mut t = Terminal::new(10, 6);
    for i in 0..10 {
        feed(&mut t, format!("main-{i}\r\n").as_bytes());
    }
    // Configure main scroll region (rows 2..5 => 1..4), cursor at (3, 4), and scroll up.
    feed(&mut t, b"\x1b[2;5r\x1b[4;5H\x1b[1;32m");
    t.scroll_view_up(3);
    assert_eq!(t.scroll_offset, 3);
    let epoch0 = t.selection_epoch();

    // Enter alt screen via DECSET 1049.
    feed(&mut t, b"\x1b[?1049h");
    assert!(t.is_alt_screen());
    assert_ne!(t.selection_epoch(), epoch0);
    assert_eq!(t.scroll_offset, 0, "alt screen must not show main scrollback");
    assert_eq!((t.scroll_top, t.scroll_bottom), (0, 5), "alt screen resets scroll margins");
    assert!(!t.wrap_next);
    // Scrolling up on alt screen must be ignored.
    t.scroll_view_up(5);
    assert_eq!(t.scroll_offset, 0);

    // Inside alt screen: mutate scroll margins and overwrite alt saved cursor via DECSC.
    feed(&mut t, b"\x1b[3;6r\x1b[2;2H\x1b[31m\x1b7\x1b[5;8H");
    assert_eq!((t.scroll_top, t.scroll_bottom), (2, 5));
    feed(&mut t, b"\x1b8");
    assert_eq!((t.cursor_row, t.cursor_col), (1, 1));
    assert_eq!(t.fg, Color::Indexed(1));

    // Leave alt screen via DECRST 1049: main cursor, color, and scroll margins must be restored intact!
    let epoch1 = t.selection_epoch();
    feed(&mut t, b"\x1b[?1049l");
    assert!(!t.is_alt_screen());
    assert_ne!(t.selection_epoch(), epoch1);
    assert_eq!((t.cursor_row, t.cursor_col), (3, 4), "main saved cursor must survive alt DECSC");
    assert_eq!(t.fg, Color::Indexed(2), "main saved fg must survive alt DECSC");
    assert!(t.attrs.bold);
    assert_eq!((t.scroll_top, t.scroll_bottom), (1, 4), "alt scroll margins must not leak to main");
    assert_eq!(t.scroll_offset, 0);
}

#[test]
fn linefeed_and_reverse_index_clear_wrap_next() {
    let mut t = term(5, 4, "abcde");
    assert!(t.wrap_next);
    feed(&mut t, b"\n");
    assert!(!t.wrap_next);
    assert_eq!((t.cursor_row, t.cursor_col), (1, 4));

    let mut t = term(5, 4, "\x1b[2;1Habcde");
    assert!(t.wrap_next);
    feed(&mut t, b"\x1bM"); // RI
    assert!(!t.wrap_next);
    assert_eq!((t.cursor_row, t.cursor_col), (0, 4));
}

#[test]
fn erase_display_2_and_clear_buffer_clear_image_store() {
    let mut t = Terminal::new(20, 5);
    let id = t.image_store.add_image(1, 2, 2, vec![255u8; 16]);
    t.image_store.place_image(id, 0, 0, 1, 1);
    assert!(t.image_store.has_placements());
    feed(&mut t, b"\x1b[2J");
    assert!(!t.image_store.has_placements());
    assert!(t.image_store.get_image(id).is_none());

    let id2 = t.image_store.add_image(2, 2, 2, vec![255u8; 16]);
    t.image_store.place_image(id2, 0, 0, 1, 1);
    assert!(t.image_store.has_placements());
    t.clear_buffer();
    assert!(!t.image_store.has_placements());
}

#[test]
fn simple_resize_and_edit_ops_repair_split_wide_chars() {
    // Alt screen uses `simple_resize`: shrinking to 3 keeps intact wide char at cols 1..=2,
    // while shrinking to 2 blanks the severed left half at col 1.
    let mut t = term(5, 3, "\x1b[?1049ha中b");
    assert_eq!((t.grid[0][0].c, t.grid[0][1].c, t.grid[0][2].c, t.grid[0][3].c), ('a', '中', '\0', 'b'));
    t.resize(3, 3);
    assert_eq!((t.grid[0][0].c, t.grid[0][1].c, t.grid[0][2].c), ('a', '中', '\0'), "intact wide char must survive");
    t.resize(2, 3);
    assert_eq!((t.grid[0][0].c, t.grid[0][1].c), ('a', ' '), "severed left half must be blanked");

    // insert_chars splitting a wide char at cursor or right edge leaves no orphans.
    let mut t = term(5, 2, "a中b");
    // cursor at col 2 (right half of '中'), insert 1 char
    feed(&mut t, b"\x1b[1;3H\x1b[1@");
    assert_eq!(t.grid[0][1].c, ' ', "left half orphaned by insert_chars must be blanked");
    assert_ne!(t.grid[0][3].c, '\0', "shifted continuation must be blanked");

    // insert_chars pushing only right half of wide char off the right edge
    let mut t = term(4, 2, "ab中");
    feed(&mut t, b"\x1b[1;1H\x1b[1@");
    assert_eq!(t.grid[0][3].c, ' ', "severed wide char at right edge must be blanked");

    // delete_chars on left half of wide char must not orphan '\0' at col 0.
    let mut t = term(5, 2, "中ab");
    feed(&mut t, b"\x1b[1;1H\x1b[1P");
    assert_eq!(t.grid[0][0].c, ' ', "orphaned continuation after delete_chars must be blanked");
    assert_eq!(t.grid[0][1].c, 'a');

    // erase_chars / erase_line splitting wide char repairs both halves.
    let mut t = term(5, 2, "a中b");
    feed(&mut t, b"\x1b[1;3H\x1b[1X"); // erase right half of '中'
    assert_eq!(t.grid[0][1].c, ' ');
    assert_eq!(t.grid[0][2].c, ' ');
    assert_eq!(t.grid[0][3].c, 'b');

    let mut t = term(5, 2, "a中b");
    feed(&mut t, b"\x1b[1;2H\x1b[1K"); // erase from col 0 through left half of '中'
    assert_eq!(t.grid[0][1].c, ' ');
    assert_eq!(t.grid[0][2].c, ' ');
    assert_eq!(t.grid[0][3].c, 'b');
}

#[test]
fn marks_and_frame_top_shift_on_eviction_and_clear() {
    let mut t = Terminal::new(20, 4);
    t.set_max_scrollback(5);
    feed(&mut t, b"l0\r\nl1\r\n\x1b]133;A\x07$ \x1b[?2026hframe\r\n\x1b[?2026l");
    assert_eq!(t.marks.len(), 1);
    let mark0 = t.marks[0].line;
    let ft0 = t.frame_top.expect("frame_top set by sync update");
    assert_eq!(mark0, 2);
    assert_eq!(ft0, 2);

    // Push enough lines to evict 2 lines from scrollback.
    for i in 0..8 {
        feed(&mut t, format!("p{i}\r\n").as_bytes());
    }
    let ev = t.evicted_lines() as usize;
    assert!(ev >= 2);
    if mark0 >= ev {
        assert_eq!(t.marks[0].line, mark0 - ev);
    } else {
        assert!(t.marks.is_empty(), "evicted mark should be dropped");
    }

    // set_max_scrollback also shifts marks and frame_top.
    let mut t = Terminal::new(20, 4);
    t.set_max_scrollback(20);
    for i in 0..10 {
        feed(&mut t, format!("r{i}\r\n").as_bytes());
    }
    feed(&mut t, b"\x1b]133;A\x07\x1b[?2026hX\x1b[?2026l");
    let ml = t.marks[0].line;
    let fl = t.frame_top.unwrap();
    let sb_before = t.scrollback.len();
    t.set_max_scrollback(2);
    let dropped = sb_before - 2;
    assert_eq!(t.marks[0].line, ml - dropped);
    assert_eq!(t.frame_top, Some(fl - dropped));
}

#[test]
fn osc0_osc2_rejoin_semicolons_and_esc_keypad_mode() {
    let mut t = term(20, 4, "\x1b]2;foo;bar;baz\x07");
    assert_eq!(t.title.as_deref(), Some("foo;bar;baz"));
    feed(&mut t, b"\x1b]0;win;icon;title\x1b\\");
    assert_eq!(t.title.as_deref(), Some("win;icon;title"));
    assert_eq!(t.icon_title.as_deref(), Some("win;icon;title"));

    assert!(!t.app_keypad());
    feed(&mut t, b"\x1b=");
    assert!(t.app_keypad());
    feed(&mut t, b"\x1b>");
    assert!(!t.app_keypad());
    feed(&mut t, b"\x1b=\x1b[!p"); // DECSTR resets app_keypad
    assert!(!t.app_keypad());
}

#[test]
fn apc_handles_can_sub_double_esc_and_shrinks_buffer() {
    let mut t = Terminal::new(20, 4);
    // CAN (0x18) aborts an in-flight APC before ST.
    for &b in b"\x1b_Ga=T,f=32,s=1,v=1,i=11;AAAA\x18\x1b\\" {
        t.feed_apc_byte(b);
    }
    assert!(t.image_store.get_image(11).is_none());
    assert!(!t.apc_active());

    // SUB (0x1a) also aborts an in-flight APC.
    for &b in b"\x1b_Ga=T,f=32,s=1,v=1,i=12;AAAA\x1a\x1b\\" {
        t.feed_apc_byte(b);
    }
    assert!(t.image_store.get_image(12).is_none());

    // `ESC ESC _` still introduces a valid APC command.
    for &b in b"\x1b\x1b_Ga=T,f=32,s=1,v=1,i=13;AAAAAA==\x1b\\" {
        t.feed_apc_byte(b);
    }
    assert!(t.image_store.get_image(13).is_some());

    // Large APC buffer shrinks back after dispatch instead of pinning huge capacity.
    t.feed_apc_byte(0x1b);
    t.feed_apc_byte(b'_');
    for _ in 0..(256 * 1024) {
        t.feed_apc_byte(b'X');
    }
    assert!(t.apc_buffer.capacity() >= 256 * 1024);
    t.feed_apc_byte(0x1b);
    t.feed_apc_byte(b'\\');
    assert!(t.apc_buffer.capacity() <= 64 * 1024, "apc_buffer cap={}", t.apc_buffer.capacity());
}

#[test]
fn local_extras_stays_synced_after_clear_cluster_and_direct_cell_mutation() {
    let mut t = Terminal::new(20, 4);
    // Wide char with combining mark AND OSC 8 link + underline color.
    feed(&mut t, b"\x1b]8;;https://rift.dev\x1b\\\x1b[4;58;2;1;2;3m\xe4\xb8\xad\xcc\x81\x1b[0m\x1b]8;;\x1b\\");
    assert_eq!(t.cell_extra(&t.grid[0][0]).cluster, "\u{301}");
    assert_ne!(t.cell_extra(&t.grid[0][0]).link, 0);

    // Overwrite right half at col 1: triggers clear_cluster() on col 0, keeping link & ulc!
    feed(&mut t, b"\x1b[1;2HX");
    let link0 = {
        let ex0 = t.cell_extra(&t.grid[0][0]);
        assert_eq!(ex0.cluster, "");
        assert_ne!(ex0.link, 0, "clear_cluster must keep link synced in local_extras");
        assert_eq!(ex0.ulc, Some(Color::Rgb(1, 2, 3)), "clear_cluster must keep ulc synced in local_extras");
        ex0.link
    };

    // Direct Cell::set_link mutation outside Terminal still resolves via cell_extra fallback.
    t.grid[1][0].set_link(link0);
    assert_eq!(t.cell_extra(&t.grid[1][0]).link, link0);
}

#[test]
fn try_attach_raises_hi_and_handles_widening_orphans_and_margin_wrap() {
    // [P0-4]: Combining mark attached to an untouched blank cell raises `hi` so
    // scrollback truncation does not drop the combining cluster.
    let mut t = Terminal::new(6, 2);
    feed(&mut t, "\x1b[3C\u{0301}\r\nline1\r\n".as_bytes());
    assert_eq!(t.scrollback.len(), 1);
    assert!(t.scrollback[0].len() >= 3, "scrollback row must keep raised hi");
    assert_eq!(t.scrollback[0][2].extra(), "\u{0301}");

    // [P1-4](a): Widening a 1-cell char via VS16 into the left half of an
    // adjacent wide char resets the orphaned continuation at `col + 2` to `' '`.
    let mut t = term(5, 2, "a中b");
    feed(&mut t, "\x1b[1;1H\u{2764}\u{fe0f}".as_bytes());
    assert_eq!(t.grid[0][0].c, '\u{2764}');
    assert_eq!(t.grid[0][0].extra(), "\u{fe0f}");
    assert_eq!(t.grid[0][1].c, '\0');
    assert!(!t.grid[0][1].is_spacer());
    assert_eq!(t.grid[0][2].c, ' ', "orphaned continuation at col + 2 must be reset to space");
    assert_eq!(t.grid[0][3].c, 'b');

    // [P1-4](b): Widening at `col == cols - 1` with autowrap wraps onto the next
    // row with a spacer in `cols - 1` and a clean continuation cell at `(1, 1)`.
    let t = term(4, 3, "abc\u{2764}\u{fe0f}");
    assert!(t.grid[0][3].is_spacer() && t.grid[0][3].wrap());
    assert_eq!(t.grid[1][0].c, '\u{2764}');
    assert_eq!(t.grid[1][0].extra(), "\u{fe0f}");
    assert_eq!(t.grid[1][1].c, '\0');
    assert!(!t.grid[1][1].is_spacer());
    assert_eq!((t.cursor_row, t.cursor_col), (1, 2));

    // Regional-indicator pair widened at right margin also wraps cleanly.
    let t = term(4, 3, "abc\u{1F1FA}\u{1F1F8}");
    assert!(t.grid[0][3].is_spacer() && t.grid[0][3].wrap());
    assert_eq!(t.grid[1][0].c, '\u{1F1FA}');
    assert_eq!(t.grid[1][0].extra(), "\u{1F1F8}");
    assert_eq!(t.grid[1][1].c, '\0');
    assert_eq!((t.cursor_row, t.cursor_col), (1, 2));
}

#[test]
fn apc_terminates_on_c1_st_keeps_esc_across_c0_and_reports_bel() {
    let mut t = Terminal::new(20, 4);
    // C0 byte between ESC and `_`, terminated by C1 ST (0x9c).
    for &b in b"\x1b\n_Ga=T,f=32,s=1,v=1,i=71;AAAAAA==\x9c" {
        assert!(!t.feed_apc_byte(b));
    }
    assert!(t.image_store.get_image(71).is_some());
    assert!(!t.apc_active());

    // BEL (0x07) terminates APC and returns `true` exclusively on the BEL byte.
    let seq = b"\x1b_Ga=T,f=32,s=1,v=1,i=72;AAAAAA==\x07";
    for (idx, &b) in seq.iter().enumerate() {
        let bel = t.feed_apc_byte(b);
        assert_eq!(bel, idx + 1 == seq.len());
    }
    assert!(t.image_store.get_image(72).is_some());
    assert!(!t.apc_active());
}

#[test]
fn scroll_up_interior_region_preserves_scrollback_and_top_marks() {
    let mut t = Terminal::new(20, 5);
    feed(&mut t, b"\x1b]133;A\x07top\r\nr1\r\nr2\r\nr3\r\nr4");
    assert_eq!(t.marks[0].line, 0);
    // Interior scroll region rows 2..=4 (1-based `CSI 2;4 r` -> top = 1).
    feed(&mut t, b"\x1b[2;4r\x1b[2S");
    assert!(t.scrollback.is_empty(), "interior scroll region must not push into scrollback");
    assert_eq!(t.marks[0].line, 0, "top-of-screen mark must not shift on interior scroll");

    // Same invariant when `max_scrollback == 0`.
    t.set_max_scrollback(0);
    feed(&mut t, b"\x1b[2;4r\x1b[1S");
    assert_eq!(t.marks[0].line, 0);
}

#[test]
fn widening_multiline_prompt_falls_back_to_scrape_command_line() {
    let mut t = Terminal::new(20, 6);
    // Two-line prompt: `133;A` on row 0, `133;B` on row 1.
    feed(&mut t, b"\x1b]133;A\x07~/long/project/path\r\n% \x1b]133;B\x07rm -rf /tmp/x");
    assert_eq!(t.pending_command_line().as_deref(), Some("rm -rf /tmp/x"));

    // Widen terminal to 80 cols: `clear_prompt_for_resize` wipes rows 0.. and
    // clears stale `cmd_start = (1, 2)`. Simulate shell repainting on 1 line
    // without re-emitting `133;B`.
    t.resize(80, 6);
    feed(&mut t, b"~/long/project/path % rm -rf /tmp/x");
    assert_eq!(
        t.pending_command_line().as_deref(),
        Some("rm -rf /tmp/x"),
        "pending_command_line must scrape redrawn prompt after resize cleared cmd_start"
    );
}

#[test]
fn height_only_grow_adjusts_scroll_offset_and_decaln_invalidates_scroll_shift() {
    let mut t = Terminal::new(20, 3);
    for i in 0..8 {
        feed(&mut t, format!("line-{i}\r\n").as_bytes());
    }
    t.scroll_view_up(4);
    let top_before = t.view_top_abs();
    // Grow height from 3 -> 5 (width unchanged): pulls lines from scrollback.
    t.resize(20, 5);
    assert_eq!(t.view_top_abs(), top_before, "height-only grow must keep viewport pinned");

    // Prime `scroll_shift_valid` via `take_scroll_delta`, scroll once, then DECALN.
    let mut t = Terminal::new(10, 3);
    let _ = t.take_scroll_delta();
    t.scroll_up(1);
    assert!(t.can_scroll_shift());
    feed(&mut t, b"\x1b#8");
    assert!(!t.can_scroll_shift(), "DECALN must invalidate scroll_shift_valid");
    assert_eq!(t.take_scroll_delta(), 0);
}
