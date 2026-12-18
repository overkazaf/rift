//! Pixels for the tutorial list and the player (UI kit throughout).
//!
//! The demo stage is composed by the same code paths as a real frame
//! (`Renderer::render_tabbed_with_cmd`, `blocks_ui::draw`, `ai::inline::draw`,
//! the real command palette and Preview-Then-Accept modal) into an offscreen
//! buffer sized for the demo, then framed with a caption card, key overlay
//! and transport bar.

use super::cast::{Panel, Place};
use super::keys::{self, Seg};
use super::player::Player;
use super::DemoInfo;
use crate::app::keymap::Keymap;
use crate::config::{Rgb, Theme};
use crate::renderer::font::FontManager;
use crate::renderer::{Renderer, SplitUiState};
use crate::ui::kit::{Ctx, ListItem, PanelSpec, Rect, Tokens, Tone};

pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

// ───────────────────────────── list ─────────────────────────────

/// Hints of the tutorial list footer.
pub const PICKER_HINTS: &[(&str, &str)] = &[("Up/Down", "select"), ("Enter", "play"), ("Esc", "close")];

pub fn draw_picker(selected: usize, demos: &[(&DemoInfo, f64)], buf: &mut [u32], w: usize, h: usize, font: &mut FontManager, theme: &Theme) {
    let tk = Tokens::new(theme, font.cell_width, font.cell_height);
    let mut cx = Ctx::new(buf, w, h, font, &tk);
    cx.backdrop(0.6);
    // List, a divider, then the selected demo's summary and a reassurance line.
    let info_h = tk.sp.md + 2 * tk.row_h;
    let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + demos.len() * tk.row_h + info_h;
    let rect = cx.centered_cols(70, want.min(h.saturating_sub(2 * tk.sp.xl)));
    if rect.w < 120 || rect.h < 80 {
        return;
    }
    let spec = PanelSpec::new("Tutorials").sub("watch a feature, then try it").badge("SAMPLE SESSIONS", Tone::Neutral).hints(PICKER_HINTS);
    let body = cx.panel(rect, &spec);
    let metas: Vec<String> = demos.iter().map(|(_, d)| fmt_time(*d)).collect();
    let labels: Vec<String> = demos.iter().enumerate().map(|(i, (d, _))| format!("{}  {}", i + 1, d.title)).collect();
    let items: Vec<ListItem> = labels.iter().zip(&metas).map(|(l, m)| ListItem::new(l).meta(m)).collect();
    let list_h = body.h.saturating_sub(info_h);
    let list_r = Rect::new(body.x, body.y, body.w, list_h);
    let vis = cx.rows_fit(list_h).max(1);
    let scroll = crate::ui::kit::scroll_into_view(selected, 0, vis);
    cx.list(list_r, &items, Some(selected), scroll, None);
    let div_y = body.y + list_h + tk.sp.md / 2;
    cx.divider(body.x, div_y, body.w);
    let y = div_y + tk.sp.md / 2;
    if let Some((d, _)) = demos.get(selected) {
        cx.line_fit(body.x, y, body.w, d.summary, tk.text);
    }
    cx.line_fit(body.x, y + tk.row_h, body.w, "Playback never touches your shell. Esc returns to your terminal.", tk.text_faint);
}

// ───────────────────────────── player ─────────────────────────────

/// Footer hints while playing / when finished.
pub const PLAY_HINTS: &[(&str, &str)] = &[
    ("Space", "pause"),
    ("Left/Right", "step"),
    ("Shift+Left/Right", "5s"),
    ("1/2/4", "speed"),
    ("R", "restart"),
    ("L", "list"),
    ("Esc", "exit"),
];
pub const DONE_HINTS: &[(&str, &str)] = &[("R", "replay"), ("N", "next demo"), ("Left", "back a step"), ("L", "list"), ("Esc", "exit")];

/// Vertical rhythm and geometry of the player frame, shared by drawing and
/// tests. Everything is centred as one column; the stage keeps its pixel
/// size (it is a real terminal frame) and is clipped only when the window is
/// too small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerLayout {
    /// Header line (badge + title / step + SAMPLE badge).
    pub header: Rect,
    /// Window frame around the stage: 1px border + title strip + stage.
    pub frame: Rect,
    /// Title strip inside the frame (traffic lights, key overlay).
    pub strip: Rect,
    /// Where the stage pixels go (may extend past the window: clip!).
    pub stage: Rect,
    /// Space reserved for the caption card (its top/x/width; the card itself
    /// is as tall as its text).
    pub caption: Rect,
    /// Transport (progress row + hints row).
    pub transport: Rect,
}

impl PlayerLayout {
    pub fn compute(w: usize, h: usize, sw: usize, sh: usize, tk: &Tokens) -> Self {
        let sp = tk.sp;
        let header_h = tk.row_h;
        let strip_h = tk.row_h;
        let mut caption_h = caption_card_h(tk, 2);
        let transport_h = 2 * tk.row_h + sp.xs;
        // One spacing scale: lg between blocks, md between stage and caption.
        let (g_head, g_cap, g_trans) = (sp.lg, sp.md, sp.lg);
        let frame_w = sw + 2;
        let frame_h = sh + strip_h + 2;
        let margin_y = sp.lg;
        let mut fixed = header_h + g_head + g_cap + caption_h + g_trans + transport_h;
        if fixed + frame_h + 2 * margin_y > h {
            // Short window: one caption line (longer captions are ellipsized)
            // before the stage starts losing rows.
            caption_h = caption_card_h(tk, 1);
            fixed = header_h + g_head + g_cap + caption_h + g_trans + transport_h;
        }
        let total = fixed + frame_h;
        let top = if h > total + 2 * margin_y { (h - total) / 2 } else { margin_y };
        // Column: the frame width, but never closer than `xl` to the window sides.
        let margin_x = sp.xl;
        let col_w = frame_w.min(w.saturating_sub(2 * margin_x)).max(1);
        let col_x = w.saturating_sub(col_w) / 2;
        let fx = w.saturating_sub(frame_w) / 2;

        let header = Rect::new(col_x, top, col_w, header_h);
        let fy = header.bottom() + g_head;
        // Too short a window: the stage gives up its bottom rows first.
        let room = h.saturating_sub(fy.saturating_add(fixed.saturating_sub(header_h).saturating_sub(g_head)));
        let frame = Rect::new(fx, fy, frame_w, frame_h.min(room.max(strip_h + 2)));
        let strip = Rect::new(fx + 1, fy + 1, sw, strip_h);
        let stage = Rect::new(fx + 1, strip.bottom(), sw, sh);
        let caption = Rect::new(col_x, frame.bottom() + g_cap, col_w, caption_h);
        let transport = Rect::new(col_x, caption.bottom() + g_trans, col_w, transport_h);
        Self { header, frame, strip, stage, caption, transport }
    }
}

/// Caption line height (key chips fit, a little air between lines).
fn caption_lh(tk: &Tokens) -> usize {
    tk.row_h + tk.sp.xs
}

/// Height of a caption card showing `lines` lines.
fn caption_card_h(tk: &Tokens, lines: usize) -> usize {
    (lines.max(1) * caption_lh(tk)).saturating_sub(tk.sp.xs) + 2 * tk.sp.sm + tk.sp.xs
}

/// Hard cap on offscreen tutorial stage pixel dimensions to prevent OOM
/// on oversized `.cast` headers or HiDPI/Retina cell scales (~32 MiB max).
const MAX_STAGE_DIM: usize = 4096;
const MAX_STAGE_PIXELS: usize = 8 * 1024 * 1024;

fn clamp_stage_dims(sw: usize, sh: usize) -> (usize, usize) {
    let mut sw = sw.clamp(1, MAX_STAGE_DIM);
    let mut sh = sh.clamp(1, MAX_STAGE_DIM);
    if sw.saturating_mul(sh) > MAX_STAGE_PIXELS {
        sh = (MAX_STAGE_PIXELS / sw).max(1);
        if sw.saturating_mul(sh) > MAX_STAGE_PIXELS {
            sw = (MAX_STAGE_PIXELS / sh).max(1);
        }
    }
    (sw, sh)
}

/// Corner radius of the stage window.
fn frame_radius(tk: &Tokens) -> usize {
    10 * tk.scale
}

/// Compose the whole player frame into `buf` (`w * h`).
pub fn draw_player(p: &mut Player, buf: &mut [u32], w: usize, h: usize, renderer: &mut Renderer, km: &Keymap) {
    let (cw, ch) = (renderer.cell_width(), renderer.cell_height());
    p.set_cell((cw, ch));
    let theme = renderer.theme.clone();
    let tk = Tokens::new(&theme, cw, ch);
    // Backdrop a touch darker than the terminal so the stage window reads as a window.
    let backdrop = crate::ui::kit::mix(theme.bg, (0, 0, 0), 0.22);
    buf.fill(crate::ui::pack(backdrop.0, backdrop.1, backdrop.2));
    let bg = crate::ui::pack(theme.bg.0, theme.bg.1, theme.bg.2);

    let (raw_sw, raw_sh) = p.world().stage_size();
    let (sw, sh) = clamp_stage_dims(raw_sw, raw_sh);
    let l = PlayerLayout::compute(w, h, sw, sh, &tk);
    let rad = frame_radius(&tk);
    // Same colour as the tab bar, so title strip + tab bar read as one chrome.
    let chrome = crate::ui::darken(theme.bg, 30);

    // ---- stage (offscreen, real renderer)
    let mut stage = vec![bg; sw * sh];
    render_stage(p, &mut stage, sw, sh, renderer, km);
    {
        let mut cx = Ctx::new(buf, w, h, &mut renderer.font, &tk);
        cx.shadow(l.frame, rad);
        cx.fill_rrect(l.frame, rad, chrome);
    }
    // Clip to the frame (short windows) and to the buffer.
    let vis_h = sh.min(l.frame.bottom().saturating_sub(1 + l.stage.y)).min(h.saturating_sub(l.stage.y));
    blit_rounded(buf, w, &stage, sw, l.stage.x, l.stage.y, vis_h, rad.saturating_sub(1));

    let mut cx = Ctx::new(buf, w, h, &mut renderer.font, &tk);
    cx.stroke_rrect(l.frame, rad, 1, crate::ui::kit::mix(tk.border, tk.border_strong, 0.35));
    draw_strip(&mut cx, l.strip, chrome, p, km);

    // ---- header (column-aligned)
    let hr = l.header;
    let mut x = hr.x;
    x += cx.badge(x, hr.y, "TUTORIAL", Tone::Accent, hr.h) + tk.sp.md;
    let (step, steps) = p.step_index();
    let right_txt = if steps > 0 { format!("Step {}/{}", step.max(1), steps) } else { String::new() };
    let sample = "SAMPLE \u{00b7} nothing runs";
    let bw = cx.badge_w(sample);
    let rw = cx.tw(&right_txt);
    let right = hr.right();
    cx.badge(right.saturating_sub(bw), hr.y, sample, Tone::Warning, hr.h);
    let ty = cx.text_y(hr.y, hr.h);
    cx.text_right(right.saturating_sub(bw + tk.sp.md), ty, &right_txt, tk.text_muted);
    let title_max = right.saturating_sub(bw + rw + 2 * tk.sp.md + x);
    cx.text_fit(x, ty, title_max, &p.title, tk.text);

    // ---- caption card: exactly the stage width, as tall as its text (<= 2 lines)
    let caption = p.caption().to_string();
    if !caption.is_empty() {
        let segs = keys::segments(&caption, km);
        let card_w = l.frame.w.min(w.saturating_sub(2 * tk.sp.xl)).max(1);
        let card_x = w.saturating_sub(card_w) / 2;
        let bar_w = 2 * tk.scale;
        let text_x = card_x + tk.sp.lg + bar_w + tk.sp.md;
        let text_w = (card_x + card_w).saturating_sub(text_x + tk.sp.lg);
        let max_lines = if l.caption.h >= caption_card_h(&tk, 2) { 2 } else { 1 };
        let probe = Rect::new(text_x, 0, text_w, max_lines * caption_lh(&tk));
        let lines = draw_rich(&mut cx, probe, &segs, false).clamp(1, max_lines);
        // Fixed height (2 lines) so nothing jumps between captions; shorter
        // text is centred vertically.
        let card = Rect::new(card_x, l.caption.y, card_w, l.caption.h);
        cx.fill_rrect(card, tk.radius, tk.border);
        cx.fill_rrect(card.inset(1, 1), tk.radius.saturating_sub(1), tk.surface);
        let text_h = (lines * caption_lh(&tk)).saturating_sub(tk.sp.xs);
        let text_r = Rect::new(text_x, card.y + card.h.saturating_sub(text_h) / 2, text_w, lines * caption_lh(&tk));
        let bar = Rect::new(card_x + tk.sp.lg, text_r.y + tk.sp.xs, bar_w, text_h.saturating_sub(2 * tk.sp.xs));
        cx.fill_rrect(bar, bar_w / 2, tk.accent);
        draw_rich(&mut cx, text_r, &segs, true);
    }

    // ---- transport: progress row, then the key hints centred under it
    let tr = l.transport;
    let row1 = tr.y;
    let (state, tone) = if p.finished() {
        ("FINISHED", Tone::Success)
    } else if p.playing {
        ("PLAYING", Tone::Accent)
    } else {
        ("PAUSED", Tone::Warning)
    };
    let mut x = tr.x;
    x += cx.badge(x, row1, state, tone, tk.row_h) + tk.sp.sm;
    let speed = format!("{}\u{00d7}", p.speed);
    x += cx.badge(x, row1, &speed, Tone::Neutral, tk.row_h) + tk.sp.md;
    let time = format!("{} / {}", fmt_time(p.pos()), fmt_time(p.duration()));
    let tw = cx.tw(&time);
    cx.text_right(tr.right(), cx.text_y(row1, tk.row_h), &time, tk.text_muted);
    let bar = Rect::new(x, row1, tr.right().saturating_sub(x + tw + tk.sp.md), tk.row_h);
    let dur = p.duration().max(0.001);
    cx.progress(bar, (p.pos() / dur) as f32, Tone::Accent);
    // Step ticks on the bar.
    for s in p.steps() {
        let tx = bar.x + ((s / dur) * bar.w as f64) as usize;
        cx.vline(tx.min(bar.right().saturating_sub(1)), bar.y + (bar.h / 2).saturating_sub((4 * tk.scale).min(bar.h / 2)), 8 * tk.scale, tk.text_faint);
    }
    let hints = if p.finished() { DONE_HINTS } else { PLAY_HINTS };
    centered_hints(&mut cx, w, row1 + tk.row_h + tk.sp.xs, hints);
}

/// Key hints centred on the window; those that do not fit are dropped.
fn centered_hints(cx: &mut Ctx, w: usize, y: usize, hints: &[(&str, &str)]) {
    let tk = cx.tk;
    let avail = w.saturating_sub(2 * tk.sp.xl);
    let mut total = 0;
    let mut n = 0;
    for (k, l) in hints {
        let hw = cx.kbd_hint_w(k, l) + if n > 0 { tk.sp.lg } else { 0 };
        if total + hw > avail {
            break;
        }
        total += hw;
        n += 1;
    }
    cx.hint_row(w.saturating_sub(total) / 2, y, total + 1, tk.row_h, &hints[..n]);
}

/// Title strip of the stage window: traffic lights, a faint "rift", and the
/// key overlay (keycast) at the right, where it never covers terminal text.
fn draw_strip(cx: &mut Ctx, r: Rect, chrome: Rgb, p: &Player, km: &Keymap) {
    let tk = cx.tk;
    let d = (tk.ch / 2).max(6) | 1;
    let gap = d * 2 / 3;
    let dy = r.y + r.h.saturating_sub(d) / 2;
    let mut x = r.x + tk.sp.md + tk.sp.xs;
    for c in [(255, 95, 87), (254, 188, 46), (40, 200, 64)] {
        let c = crate::ui::kit::mix(c, tk.bg, 0.15);
        cx.fill_rrect(Rect::new(x, dy, d, d), d / 2, c);
        x += d + gap;
    }
    let title = "rift \u{2014} sample session";
    cx.text_center(r.x, cx.text_y(r.y, r.h), r.w, title, tk.text_faint);
    if let Some((k, label)) = p.key_overlay() {
        let key = keys::display(k, km);
        let label = keys::expand(label, km);
        let kw = cx.kbd_hint_w(&key, &label);
        let pad = tk.sp.sm;
        let pill_h = tk.row_h.saturating_sub(tk.sp.xs).min(r.h);
        let pill = Rect::new(r.right().saturating_sub(kw + 2 * pad + tk.sp.sm), r.y + r.h.saturating_sub(pill_h) / 2, kw + 2 * pad, pill_h);
        // Hide the centred title under the pill rather than overlapping glyphs.
        cx.fill(Rect::new(pill.x.saturating_sub(tk.sp.md), r.y, pill.w + tk.sp.md, r.h), chrome);
        cx.fill_rrect_ex(pill, pill_h / 2, tk.accent, 40, crate::ui::kit::draw::ALL);
        cx.kbd_hint(pill.x + pad, r.y + r.h.saturating_sub(tk.row_h) / 2, &key, &label);
    }
}

/// Copy `stage` (`sw` wide, `vis_h` rows) into `buf` at (`x`, `y`), clipped
/// to the buffer, with the two bottom corners rounded by `rad` (anti-aliased
/// against what is already there).
#[allow(clippy::too_many_arguments)]
fn blit_rounded(buf: &mut [u32], w: usize, stage: &[u32], sw: usize, x: usize, y: usize, vis_h: usize, rad: usize) {
    if w == 0 || sw == 0 || vis_h == 0 || x >= w {
        return;
    }
    let h = buf.len() / w;
    if y >= h {
        return;
    }
    let vis_w = sw.min(w.saturating_sub(x));
    let sh = vis_h.min(stage.len() / sw);
    if vis_w == 0 || sh == 0 {
        return;
    }
    let rad = rad.min(sw / 2).min(sh / 2);
    let radf = rad as f32;
    for row in 0..sh.min(h.saturating_sub(y)) {
        let o = (y + row) * w + x;
        let src = &stage[row * sw..row * sw + vis_w];
        let corner_row = rad > 0 && row.saturating_add(rad) >= sh;
        if !corner_row {
            buf[o..o + vis_w].copy_from_slice(src);
            continue;
        }
        let cy = sh.saturating_sub(rad) as f32;
        let right_cx = sw.saturating_sub(rad) as f32;
        for (i, &px) in src.iter().enumerate() {
            let cx = if i < rad {
                Some(radf)
            } else if i.saturating_add(rad) >= sw {
                Some(right_cx)
            } else {
                None
            };
            let cov = match cx {
                None => 1.0,
                Some(ccx) => {
                    let (dx, dy) = (i as f32 + 0.5 - ccx, row as f32 + 0.5 - cy);
                    (0.5 - ((dx * dx + dy * dy).sqrt() - radf)).clamp(0.0, 1.0)
                }
            };
            let a = (cov * 255.0).round() as u32;
            let c = ((px >> 16 & 0xff) as u8, (px >> 8 & 0xff) as u8, (px & 0xff) as u8);
            buf[o + i] = crate::ui::kit::draw::blend_px(buf[o + i], c, a);
        }
    }
}

/// The demo itself, drawn like a real Rift window into `stage`.
fn render_stage(p: &mut Player, stage: &mut [u32], sw: usize, sh: usize, renderer: &mut Renderer, km: &Keymap) {
    let world = p.world_mut();
    let area = world.content_area();
    let split_ui = SplitUiState { zoomed: world.wm.active_tab().is_zoomed(), ..Default::default() };
    // The demo has its own panes: never reuse the live window's damage state,
    // and draw its text on the CPU (the stage is blitted, not GPU-composited).
    #[cfg(feature = "gpu")]
    let gpu_text = renderer.gpu_text_active();
    #[cfg(feature = "gpu")]
    if gpu_text {
        renderer.set_gpu_suspended(true);
    }
    renderer.invalidate_all();
    renderer.render_tabbed_with_cmd(&world.wm, area, stage, sw as u32, sh as u32, false, &world.blocks, split_ui);
    crate::blocks_ui::draw::draw(&world.wm, renderer, &world.blocks_ui, stage, sw as u32, sh as u32, area);
    crate::ai::inline::draw(&world.wm, renderer, &mut world.inline_ai, stage, sw, sh, area, "");
    if let Some(pal) = &world.palette {
        pal.render(stage, sw, sh, &mut renderer.font, &renderer.theme);
    }
    if let Some(pv) = &world.preview {
        pv.render(stage, sw, sh, &mut renderer.font, &renderer.theme);
    }
    if let Some(panel) = world.panel.clone() {
        let tk = Tokens::new(&renderer.theme, renderer.font.cell_width, renderer.font.cell_height);
        let mut cx = Ctx::new(stage, sw, sh, &mut renderer.font, &tk);
        draw_panel(&mut cx, world.tab_bar_h(), world.dock, &panel, km);
    }
    #[cfg(feature = "gpu")]
    if gpu_text {
        renderer.set_gpu_suspended(false);
    }
    renderer.invalidate_all();
}

/// Mock panel (kit style) on the stage.
fn draw_panel(cx: &mut Ctx, top: usize, dock: Option<Rect>, p: &Panel, km: &Keymap) {
    let tk = cx.tk;
    let hints: Vec<(String, String)> = p.hints.iter().map(|(k, l)| (keys::expand(k, km), keys::expand(l, km))).collect();
    let hint_refs: Vec<(&str, &str)> = hints.iter().map(|(k, l)| (k.as_str(), l.as_str())).collect();
    let lines_h = p.lines.len().max(1) * tk.row_h;
    let want = cx.title_h() + if hints.is_empty() { 0 } else { cx.footer_h() } + 2 * tk.sp.md + lines_h;
    let (w, h) = (cx.w, cx.h);
    let m = tk.sp.md;
    let avail_h = h.saturating_sub(top + 2 * m);
    let side_w = (38 * tk.cw + 2 * tk.sp.lg).min(w.saturating_sub(2 * m));
    let rect = match p.place {
        Place::Center => {
            let r = cx.centered_cols(58.min(cx.cols(w.saturating_sub(4 * m))), want.min(avail_h));
            Rect::new(r.x, r.y.max(top + m), r.w, r.h)
        }
        // Docked like Mission Control (the panes were laid out beside it).
        Place::Left => dock.unwrap_or_else(|| Rect::new(m, top + m, side_w, want.min(avail_h))),
        Place::Right => Rect::new(w.saturating_sub(side_w + m), top + m, side_w, want.min(avail_h)),
        Place::Bottom => {
            let hh = want.min(avail_h);
            Rect::new(m, h.saturating_sub(hh + m), w.saturating_sub(2 * m), hh)
        }
    };
    let tone = if p.badge.eq_ignore_ascii_case("sample") { Tone::Warning } else { Tone::Accent };
    let mut spec = PanelSpec::new(&p.title).no_close().hints(&hint_refs);
    if !p.badge.is_empty() {
        spec = spec.badge(&p.badge, tone);
    }
    let body = cx.panel(rect, &spec);
    let mut y = body.y;
    for line in &p.lines {
        if y + tk.row_h > body.bottom() + tk.sp.md {
            break;
        }
        let text = keys::expand(line, km);
        let (t, c): (&str, Rgb) = if let Some(r) = text.strip_prefix("## ") {
            cx.section(body.x, y, body.w, r);
            y += tk.row_h;
            continue;
        } else if let Some(r) = text.strip_prefix("~ ") {
            (r, tk.text_muted)
        } else if let Some(r) = text.strip_prefix("! ") {
            (r, tk.warning)
        } else if let Some(r) = text.strip_prefix("+ ") {
            (r, tk.success)
        } else if let Some(r) = text.strip_prefix("> ") {
            (r, tk.accent)
        } else {
            (text.as_str(), tk.text)
        };
        cx.line_fit(body.x, y, body.w, t, c);
        y += tk.row_h;
    }
}

/// Caption text with inline key chips, word-wrapped into `r` (line height
/// [`caption_lh`]). Returns the number of lines used; with `draw` false
/// it only measures.
fn draw_rich(cx: &mut Ctx, r: Rect, segs: &[Seg], draw: bool) -> usize {
    let tk = cx.tk;
    // Tokens: (text, is_chip, space_before)
    let mut toks: Vec<(String, bool, bool)> = Vec::new();
    let mut pending_space = false;
    for s in segs {
        match s {
            Seg::Key(k) => {
                toks.push((k.clone(), true, pending_space || toks.is_empty()));
                pending_space = false;
            }
            Seg::Text(t) => {
                let starts_space = t.starts_with(' ');
                for (i, word) in t.split(' ').enumerate() {
                    if word.is_empty() {
                        continue;
                    }
                    let sp = if i == 0 { pending_space || starts_space } else { true };
                    toks.push((word.to_string(), false, sp));
                    pending_space = false;
                }
                pending_space = t.ends_with(' ');
            }
        }
    }
    let space = tk.cw;
    let chip_w = |cx: &Ctx, k: &str| cx.kbd_hint_w(k, "").saturating_sub(tk.sp.sm);
    let lh = caption_lh(tk);
    let max_lines = (r.h / lh).max(1);
    let mut used = 0usize;
    let (mut x, mut line) = (r.x, 0usize);
    for (text, chip, sp) in &toks {
        let tw = if *chip { chip_w(cx, text) } else { cx.tw(text) };
        let lead = if *sp && x > r.x { space } else { 0 };
        if x + lead + tw > r.right() && x > r.x {
            line += 1;
            x = r.x;
            if line >= max_lines {
                break;
            }
        } else {
            x += lead;
        }
        let y = r.y + line * lh;
        used = line + 1;
        if !draw {
            x += tw;
            continue;
        }
        if *chip {
            x += cx.kbd_chip(x, y, tk.row_h, text);
        } else {
            let t = if x + tw > r.right() { crate::ui::kit::ellipsize(text, cx.cols(r.right().saturating_sub(x))) } else { text.clone() };
            cx.line(x, y, &t, tk.text);
            x += cx.tw(&t);
        }
    }
    used
}
