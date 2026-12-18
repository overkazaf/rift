//! Overlay painting for command blocks. Everything is drawn on the *output*
//! buffer after the damage-tracked pane render, recomputed each frame from
//! the current view and block state (never cached in the back buffer).

use super::view::{self, Toolbar, ViewRow};
use super::pane_geom;
use crate::renderer::Renderer;
use crate::window::WindowManager;
use super::BlocksUi;
use crate::config::Rgb;
use crate::ui::kit::Tokens;
use crate::ui::{dim, pack_rgb};
use crate::window::PaneRect;

const GUTTER_W: usize = 3;

/// How far left of the pane's text the gutter bar starts:
/// - For left-edge panes, centred in the window's left padding (`2 * inset`).
/// - For non-left-edge split panes, returns `0` so the gutter bar sits inside
///   `rect.x` and stays completely clear of the split divider's hit tolerance
///   (`divider_hit_tolerance`), making right-side split gutters clickable.
pub fn gutter_room(inset: usize, left_edge: bool) -> usize {
    if !left_edge {
        return 0;
    }
    let gap = 2 * inset;
    if gap >= GUTTER_W + 2 { gap - (gap - GUTTER_W) / 2 } else { 0 }
}

/// Per-span facts gathered before painting (so the wm borrow ends before we
/// need `&mut` access to the font).
struct SpanPaint {
    first: usize,
    last: usize,
    failed: bool,
    running: bool,
    selected: bool,
    hovered: bool,
    /// Last view row that belongs to the prompt/command (brighter bar).
    cmd_last: Option<usize>,
    /// First row is the block's first line (draw a separator above it).
    starts_here: bool,
    /// Row holding the command line + cells' last used column.
    chip_row: Option<(usize, usize)>,
    chip: (String, String, &'static str),
}

fn blend(base: u32, c: Rgb, alpha: u32) -> u32 {
    if base >> 24 != 0 {
        return crate::ui::blend_ui(base, c, alpha);
    }
    let inv = 255 - alpha;
    let r = ((base >> 16) & 0xff) * inv / 255 + c.0 as u32 * alpha / 255;
    let g = ((base >> 8) & 0xff) * inv / 255 + c.1 as u32 * alpha / 255;
    let b = (base & 0xff) * inv / 255 + c.2 as u32 * alpha / 255;
    (r.min(255) << 16) | (g.min(255) << 8) | b.min(255)
}

#[allow(clippy::too_many_arguments)]
fn tint(buf: &mut [u32], w: usize, x0: usize, x1: usize, y0: usize, y1: usize, c: Rgb, alpha: u32) {
    let x0 = x0.min(w);
    let x1 = x1.min(w);
    if w == 0 || x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let o = y * w;
        if o + x1 > buf.len() {
            break;
        }
        for px in &mut buf[o + x0..o + x1] {
            *px = blend(*px, c, alpha);
        }
    }
}

fn fill(buf: &mut [u32], w: usize, x0: usize, x1: usize, y0: usize, y1: usize, px: u32) {
    let x0 = x0.min(w);
    let x1 = x1.min(w);
    if w == 0 || x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let o = y * w;
        if o + x1 > buf.len() {
            break;
        }
        buf[o + x0..o + x1].fill(px);
    }
}

pub fn draw(
    wm: &WindowManager,
    renderer: &mut Renderer,
    ui: &BlocksUi,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    content_area: PaneRect,
) {
    let w = width as usize;
    let h = height as usize;
    let cw = renderer.cell_width();
    let ch = renderer.cell_height();
    let theme_bg = renderer.theme.bg;
    let t_secs = renderer.start_time.elapsed().as_secs_f32();
    let active_tab = wm.active_tab;
    let layouts = wm.pane_layouts(content_area);
    let hover = ui.hover.filter(|hv| hv.tab == active_tab);
    let selected = ui.selected.filter(|s| s.0 == active_tab);

    // Gather (pane rect, spans, toolbar) first.
    struct PanePlan {
        rect: PaneRect,
        spans: Vec<SpanPaint>,
        toolbar: Option<(Toolbar, Option<view::Button>, usize)>,
    }
    let mut plans: Vec<PanePlan> = Vec::new();
    for (idx, rect, _active) in &layouts {
        let Some(pane) = wm.active_tab().pane(*idx) else { continue };
        let t = &pane.terminal;
        let Some(geom) = pane_geom(t) else { continue };
        let mut spans = Vec::new();
        let mut toolbar = None;
        for s in &geom.spans {
            let Some(b) = t.blocks.get(s.block) else { continue };
            let failed = !b.running && b.exit_code.is_some_and(|c| c != 0);
            let min_line = b.prompt_line.min(b.output_start);
            let starts_here = matches!(geom.view[s.first], ViewRow::Line(l) if l == min_line);
            let cmd_last = (s.first..=s.last)
                .rev()
                .find(|&r| matches!(geom.view[r], ViewRow::Line(l) if l < b.output_start));
            let chip_row = view::row_of_line(&geom.view, b.command_line)
                .filter(|r| (s.first..=s.last).contains(r) && matches!(geom.view[*r], ViewRow::Line(_)))
                .map(|r| {
                    let line = geom.view[r].abs();
                    let sb = t.scrollback.len();
                    let cells = if line < sb { t.scrollback.get(line) } else { t.grid.get(line - sb) };
                    let used = cells
                        .and_then(|c| c.iter().rposition(|c| c.c != ' ' && c.c != '\0'))
                        .map_or(0, |i| i + 1);
                    (r, used)
                });
            let dur = if b.running { t.blocks.running_osc_elapsed_ms().unwrap_or(0) } else { b.duration_ms };
            let (badge, d) = view::chip_parts(b.running, b.exit_code, dur);
            let sep = view::chip_sep(b.running, b.exit_code);
            let is_hover = hover.is_some_and(|hv| hv.pane == *idx && hv.block == s.block);
            if is_hover {
                let tb = view::toolbar_layout(
                    rect.x, rect.width, rect.y + s.first * ch, cw, ch, b.running, b.collapsed,
                );
                toolbar = Some((tb, hover.and_then(|hv| hv.button), s.first));
            }
            spans.push(SpanPaint {
                first: s.first,
                last: s.last,
                failed,
                running: b.running,
                selected: selected.is_some_and(|sel| sel.1 == *idx && sel.2 == s.block),
                hovered: is_hover,
                cmd_last,
                starts_here,
                chip_row,
                chip: (badge, d, sep),
            });
        }
        plans.push(PanePlan { rect: *rect, spans, toolbar });
    }

    let scale = renderer.effective_scale();
    let tk = Tokens::with_scale(&renderer.theme, cw.max(1), ch.max(1), scale);
    let gutter_w = ((GUTTER_W as f32) * scale).round().max(2.0) as usize;
    let pulse = 0.5 + 0.5 * (t_secs * std::f32::consts::TAU / 1.4).sin();
    let sep_c = tk.border_strong;
    let ok_c = tk.accent;
    let fail_c = tk.danger;
    let chip_bg = tk.surface_alt;
    let chip_bg_px = pack_rgb(chip_bg);
    let dim_text = tk.text_muted;

    // With window padding the left-edge gutter sits in the gap left of text;
    // non-left-edge split panes draw at `rect.x` clear of the split divider.
    for plan in &plans {
        let r = plan.rect;
        let x_end = (r.x + r.width).min(w);
        let y_max = (r.y + r.height).min(h);
        let gx = r.x.saturating_sub(gutter_room(wm.pane_inset, r.x <= content_area.x));
        for sp in &plan.spans {
            let y0 = r.y + sp.first * ch;
            let y1 = (r.y + (sp.last + 1) * ch).min(y_max);
            if y0 >= y1 {
                continue;
            }
            // Failed blocks: faint danger tint over the whole region.
            if sp.failed {
                tint(buffer, w, r.x, x_end, y0, y1, fail_c, 16);
            }
            if sp.selected {
                tint(buffer, w, r.x, x_end, y0, y1, ok_c, 30);
            } else if sp.hovered {
                tint(buffer, w, r.x, x_end, y0, y1, tk.text, 6);
            }
            // Separator above the block.
            if sp.starts_here && sp.first > 0 {
                tint(buffer, w, r.x, x_end, y0, (y0 + 1).min(y_max), sep_c, 90);
            }
            // Gutter bar: bright on the command rows, dimmer on the output.
            let base = if sp.failed { fail_c } else { ok_c };
            let (bar_hi, bar_lo) = if sp.running {
                let f = 0.35 + 0.65 * pulse;
                (dim(base, f), dim(base, f * 0.6))
            } else {
                (base, crate::config::mix_rgb(base, theme_bg, 0.5))
            };
            let bw = if sp.selected { gutter_w + (2.0 * scale).round() as usize } else { gutter_w };
            for row in sp.first..=sp.last {
                let ry0 = r.y + row * ch;
                let ry1 = (ry0 + ch).min(y_max);
                if ry0 >= ry1 {
                    continue;
                }
                let is_cmd = sp.cmd_last.is_some_and(|c| row <= c);
                let px = pack_rgb(if is_cmd { bar_hi } else { bar_lo });
                fill(buffer, w, gx, (gx + bw).min(x_end), ry0, ry1, px);
            }
        }
    }

    // Header chips (after tints so they stay crisp), skipped under the toolbar
    // or selected-block hint bar, and when command text would run underneath.
    for plan in &plans {
        let r = plan.rect;
        let x_end = (r.x + r.width).min(w);
        for sp in &plan.spans {
            if sp.hovered || sp.selected {
                continue;
            }
            let Some((row, used)) = sp.chip_row else { continue };
            let (badge, dur, sep) = &sp.chip;
            let text_w = (crate::ui::tabbar::text_cols(badge) + crate::ui::tabbar::text_cols(sep) + crate::ui::tabbar::text_cols(dur)) * cw;
            let pill_w = text_w + 12;
            let margin = super::view::EDGE_MARGIN.max(crate::ui::scrollbar::hit_rect_width(cw));
            let right = x_end.saturating_sub(margin);
            if pill_w + 8 * cw > right.saturating_sub(r.x) {
                continue;
            }
            let x = right - pill_w;
            if (used + 2) * cw + r.x > x {
                continue;
            }
            let y = r.y + row * ch;
            if y + ch > h {
                continue;
            }
            fill(buffer, w, x, (x + pill_w).min(x_end), y + 1, y + ch - 1, chip_bg_px);
            let badge_c = if sp.running {
                dim(ok_c, 0.35 + 0.65 * pulse)
            } else if sp.failed {
                fail_c
            } else {
                ok_c
            };
            let bx = crate::ui::tabbar::draw_text(buffer, w, h, &mut renderer.font, badge, x + 6, y, (x + pill_w).min(x_end), badge_c);
            let rest = format!("{sep}{dur}");
            crate::ui::tabbar::draw_text(buffer, w, h, &mut renderer.font, &rest, bx, y, (x + pill_w).min(x_end), dim_text);
        }
    }

    // Selected-block action hint bar (shown when selected and not covered by hover toolbar).
    let hint_text = if cfg!(target_os = "macos") {
        "\u{2318}\u{21a9} Rerun \u{00b7} \u{2318}C Copy \u{00b7} Esc dismiss"
    } else {
        "Ctrl+Shift+Enter Rerun \u{00b7} Ctrl+Shift+C Copy \u{00b7} Esc"
    };
    for plan in &plans {
        let r = plan.rect;
        let x_end = (r.x + r.width).min(w);
        let y_max = (r.y + r.height).min(h);
        for sp in &plan.spans {
            if !sp.selected || sp.hovered {
                continue;
            }
            let y0 = r.y + sp.first * ch;
            let y1 = y0 + ch;
            if y1 > y_max || y1 > h {
                continue;
            }
            let margin = super::view::EDGE_MARGIN.max(crate::ui::scrollbar::hit_rect_width(cw));
            let avail = x_end.saturating_sub(r.x + margin);
            let (shown, cols) = crate::ui::tabbar::fit_title_ellipsized(hint_text, avail.saturating_sub(12) / cw.max(1));
            if cols == 0 {
                continue;
            }
            let pill_w = (cols * cw + 12).min(avail);
            let x0 = x_end.saturating_sub(margin + pill_w).max(r.x);
            let x1 = (x0 + pill_w).min(x_end);
            fill(buffer, w, x0, x1, y0, y1, pack_rgb(tk.elevated));
            let border_px = pack_rgb(ok_c);
            fill(buffer, w, x0, x1, y0, y0 + 1, border_px);
            fill(buffer, w, x0, x1, y1 - 1, y1, border_px);
            fill(buffer, w, x0, x0 + 1, y0, y1, border_px);
            fill(buffer, w, x1.saturating_sub(1), x1, y0, y1, border_px);
            crate::ui::tabbar::draw_text(buffer, w, h, &mut renderer.font, &shown, x0 + 6, y0, x1.saturating_sub(4), tk.text);
        }
    }

    // Hover toolbar (clipped strictly to pane `x_end`).
    for plan in &plans {
        let Some((tb, hot, _first)) = &plan.toolbar else { continue };
        let pane_right = (plan.rect.x + plan.rect.width).min(w);
        if tb.w == 0 || tb.x >= pane_right || tb.y + tb.h > h {
            continue;
        }
        let bar_bg = tk.elevated;
        let border = tk.border_strong;
        let x1 = (tb.x + tb.w).min(pane_right);
        let y1 = tb.y + tb.h;
        if x1 <= tb.x {
            continue;
        }
        fill(buffer, w, tb.x, x1, tb.y, y1, pack_rgb(bar_bg));
        // 1px outline
        let border_px = pack_rgb(border);
        fill(buffer, w, tb.x, x1, tb.y, tb.y + 1, border_px);
        fill(buffer, w, tb.x, x1, y1 - 1, y1, border_px);
        fill(buffer, w, tb.x, (tb.x + 1).min(x1), tb.y, y1, border_px);
        fill(buffer, w, x1.saturating_sub(1), x1, tb.y, y1, border_px);
        for (i, b) in tb.buttons.iter().enumerate() {
            let bx0 = b.x0.min(pane_right);
            let bx1 = b.x1.min(pane_right);
            if bx0 >= bx1 {
                continue;
            }
            let is_hot = Some(b.button) == *hot;
            if is_hot {
                tint(buffer, w, bx0, bx1, tb.y + 1, y1.saturating_sub(1), ok_c, 70);
            }
            if i > 0 && bx0 < x1 {
                fill(buffer, w, bx0, (bx0 + 1).min(x1), tb.y + 3, y1.saturating_sub(3), border_px);
            }
            let col = if is_hot { ok_c } else { tk.text };
            crate::ui::tabbar::draw_text(buffer, w, h, &mut renderer.font, b.label, bx0 + cw, tb.y, bx1, col);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_and_fill_clamp_out_of_bounds_without_panicking_or_wrapping() {
        let (w, h) = (16usize, 4usize);
        let mut buf = vec![0u32; w * h];
        // Inverted range (x0 > x1) and past-right-edge x0 > w must safely no-op.
        tint(&mut buf, w, 20, 16, 0, 2, (255, 0, 0), 100);
        fill(&mut buf, w, 20, 25, 0, 2, 0x00ff_0000);
        assert!(buf.iter().all(|&p| p == 0));
        // Partial right-edge clip must not wrap onto the next row.
        fill(&mut buf, w, 14, 20, 0, 1, 0x0011_2233);
        assert_eq!(buf[14], 0x0011_2233);
        assert_eq!(buf[15], 0x0011_2233);
        assert_eq!(buf[16], 0, "must not wrap onto row 1");
    }

    #[test]
    fn non_left_edge_gutter_stays_clear_of_split_divider() {
        // Non-left-edge split panes must return 0 room so gutter renders at rect.x
        // outside divider_hit_tolerance.
        assert_eq!(gutter_room(10, false), 0);
        assert_eq!(gutter_room(5, false), 0);
        // Left-edge panes can still center in window left padding.
        assert!(gutter_room(10, true) > 0);
    }
}
