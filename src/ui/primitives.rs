use unicode_width::UnicodeWidthChar;

use crate::config::Rgb;
use crate::renderer::font::{self, FontManager};

pub fn render_text(
    buffer: &mut [u32],
    buf_width: usize,
    font: &mut FontManager,
    text: &str,
    x: usize,
    y: usize,
    color: Rgb,
) {
    let cw = font.cell_width;
    let ch = font.cell_height;
    let mut gx = x;
    for c in text.chars() {
        let cells = c.width().unwrap_or(0);
        if cells == 0 {
            continue;
        }
        let gw = cw * cells;
        if gx + gw > buf_width {
            break;
        }
        if c != ' ' {
            let wide = cells >= 2 && font::is_wide(c);
            let bitmap = if wide { font.rasterize_wide(c) } else { font.rasterize(c) };
            let stride = if wide { cw * 2 } else { cw };
            for cy in 0..ch {
                for cx in 0..stride {
                    let coverage = bitmap[cy * stride + cx] as u32;
                    if coverage == 0 {
                        continue;
                    }
                    let idx = (y + cy) * buf_width + gx + cx;
                    if idx < buffer.len() {
                        buffer[idx] = blend_ui(buffer[idx], color, coverage);
                    }
                }
            }
        }
        gx += gw;
    }
}

pub fn fill_rect(buffer: &mut [u32], buf_w: usize, x: usize, y: usize, w: usize, h: usize, px: u32) {
    if buf_w == 0 || x >= buf_w || w == 0 || h == 0 {
        return;
    }
    let cw = w.min(buf_w - x);
    for dy in 0..h {
        let off = (y + dy) * buf_w + x;
        if off >= buffer.len() {
            break;
        }
        let end = (off + cw).min(buffer.len());
        buffer[off..end].fill(px);
    }
}

pub fn draw_border(buffer: &mut [u32], buf_w: usize, x: usize, y: usize, w: usize, h: usize, px: u32) {
    for dx in 0..w {
        set_px(buffer, buf_w, y, x + dx, px);
        if h > 0 { set_px(buffer, buf_w, y + h - 1, x + dx, px); }
    }
    for dy in 0..h {
        set_px(buffer, buf_w, y + dy, x, px);
        if w > 0 { set_px(buffer, buf_w, y + dy, x + w - 1, px); }
    }
}

pub fn set_px(buffer: &mut [u32], width: usize, y: usize, x: usize, px: u32) {
    if x < width {
        let idx = y * width + x;
        if idx < buffer.len() {
            buffer[idx] = px;
        }
    }
}

/// UI-layer pixels are `0xTTRRGGBB`. With the GPU text renderer the top byte
/// `TT` is the pixel's *transparency*: `0x00` = opaque (what all drawing code
/// writes), `0xFF` = fully transparent (the GPU-rendered terminal shows
/// through), in between = a straight-alpha color of alpha `255 - TT`.
/// Blending helpers that read the destination must go through [`blend_ui`]
/// so overlays drawn over terminal text stay translucent instead of
/// replacing it. The CPU renderer never produces non-zero top bytes.
pub const UI_TRANSPARENT: u32 = 0xFF00_0000;

/// Composite color `c` at `a` (0..=255) over UI-layer pixel `dst`.
#[inline]
pub fn blend_ui(dst: u32, c: Rgb, a: u32) -> u32 {
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return pack(c.0, c.1, c.2);
    }
    let t = dst >> 24;
    if t == 0 {
        // Opaque destination: classic blend, result opaque.
        let inv = 255 - a;
        let r = (c.0 as u32 * a + ((dst >> 16) & 0xff) * inv + 127) / 255;
        let g = (c.1 as u32 * a + ((dst >> 8) & 0xff) * inv + 127) / 255;
        let b = (c.2 as u32 * a + (dst & 0xff) * inv + 127) / 255;
        return (r << 16) | (g << 8) | b;
    }
    // Translucent destination (alpha ad): "over" with straight alpha.
    let ad = 255 - t;
    let inv = 255 - a;
    let wd = ad * inv; // destination weight, scaled by 255
    let wc = a * 255; // new color weight, scaled by 255
    let total = wc + wd;
    if total == 0 {
        return UI_TRANSPARENT | (dst & 0x00ff_ffff);
    }
    let mix = |cc: u32, dd: u32| (cc * wc + dd * wd + total / 2) / total;
    let r = mix(c.0 as u32, (dst >> 16) & 0xff);
    let g = mix(c.1 as u32, (dst >> 8) & 0xff);
    let b = mix(c.2 as u32, dst & 0xff);
    let out_a = (total + 127) / 255;
    ((255 - out_a.min(255)) << 24) | (r << 16) | (g << 8) | b
}

#[inline]
pub fn pack(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

#[inline]
pub fn pack_rgb(c: Rgb) -> u32 {
    pack(c.0, c.1, c.2)
}

#[inline]
pub fn darken(c: Rgb, n: u8) -> Rgb {
    (c.0.saturating_sub(n), c.1.saturating_sub(n), c.2.saturating_sub(n))
}

#[inline]
pub fn lighten(c: Rgb, n: u8) -> Rgb {
    (c.0.saturating_add(n), c.1.saturating_add(n), c.2.saturating_add(n))
}

#[inline]
pub fn dim(c: Rgb, f: f32) -> Rgb {
    ((c.0 as f32 * f) as u8, (c.1 as f32 * f) as u8, (c.2 as f32 * f) as u8)
}

#[allow(dead_code)]
pub fn dim_backdrop(buffer: &mut [u32], factor: u32) {
    if factor <= 1 {
        return;
    }
    let a = 255 - 255 / factor;
    for px in buffer.iter_mut() {
        *px = blend_ui(*px, (0, 0, 0), a);
    }
}

/// Animated spinner — returns a frame character based on elapsed time.
/// Uses ASCII chars for maximum font compatibility.
pub fn spinner_char(elapsed_secs: f32) -> char {
    const FRAMES: &[char] = &['|', '/', '-', '\\'];
    let idx = (elapsed_secs * 8.0) as usize % FRAMES.len();
    FRAMES[idx]
}

/// Render an animated spinner with message
#[allow(clippy::too_many_arguments)]
pub fn render_spinner(
    buffer: &mut [u32], buf_width: usize,
    font: &mut FontManager,
    x: usize, y: usize,
    message: &str,
    accent: Rgb, text_color: Rgb,
    elapsed_secs: f32,
) {
    let spinner = spinner_char(elapsed_secs);
    let cw = font.cell_width;

    // Render spinner character in accent color
    let s = spinner.to_string();
    render_text(buffer, buf_width, font, &s, x, y, accent);

    // Render message
    render_text(buffer, buf_width, font, message, x + cw * 2, y, text_color);
}

/// Render a pulsing dot indicator (3 dots animating)
pub fn render_dots(
    buffer: &mut [u32], buf_width: usize,
    font: &mut FontManager,
    x: usize, y: usize,
    color: Rgb,
    elapsed_secs: f32,
) {
    let phase = (elapsed_secs * 3.0) as usize % 4;
    let dots = match phase {
        0 => "   ",
        1 => ".  ",
        2 => ".. ",
        _ => "...",
    };
    render_text(buffer, buf_width, font, dots, x, y, color);
}

pub fn trunc(s: &str, max: usize) -> &str {
    if max == 0 {
        return "";
    }
    match s.char_indices().nth(max) {
        Some((byte_pos, _)) => &s[..byte_pos],
        None => s,
    }
}

#[cfg(test)]
mod ui_blend_tests {
    use super::*;

    #[test]
    fn trunc_is_utf8_safe_for_multibyte_and_small_limits() {
        assert_eq!(trunc("hello", 0), "");
        assert_eq!(trunc("hello", 1), "h");
        assert_eq!(trunc("hello", 3), "hel");
        assert_eq!(trunc("hello", 10), "hello");
        assert_eq!(trunc("中文终端", 0), "");
        assert_eq!(trunc("中文终端", 1), "中");
        assert_eq!(trunc("中文终端", 2), "中文");
        assert_eq!(trunc("🚀🔥✨", 1), "🚀");
        assert_eq!(trunc("", 1), "");
    }

    #[test]
    fn opaque_destination_blends_as_before() {
        let d = pack(100, 100, 100);
        assert_eq!(blend_ui(d, (200, 0, 0), 0), d);
        assert_eq!(blend_ui(d, (200, 0, 0), 255), pack(200, 0, 0));
        let m = blend_ui(d, (200, 0, 0), 128);
        assert_eq!(m >> 24, 0);
        assert!((150..=152).contains(&((m >> 16) & 0xff)));
    }

    #[test]
    fn transparent_destination_becomes_translucent_color() {
        let m = blend_ui(UI_TRANSPARENT | pack(10, 10, 10), (200, 50, 20), 100);
        assert_eq!(255 - (m >> 24), 100, "alpha is the blend alpha");
        assert_eq!(m & 0xffffff, pack(200, 50, 20), "color is the overlay color");
        // Fully opaque overlay makes the pixel opaque.
        assert_eq!(blend_ui(UI_TRANSPARENT, (1, 2, 3), 255), pack(1, 2, 3));
        // Nothing drawn: stays transparent.
        assert_eq!(blend_ui(UI_TRANSPARENT | 5, (1, 2, 3), 0) >> 24, 0xff);
    }

    #[test]
    fn stacking_translucent_layers_accumulates_alpha() {
        let once = blend_ui(UI_TRANSPARENT, (0, 0, 0), 100);
        let twice = blend_ui(once, (0, 0, 0), 100);
        let alpha = |p: u32| 255 - (p >> 24);
        // 1 - (1-100/255)^2 ~= 0.63 -> ~161
        assert!((158..=164).contains(&alpha(twice)), "{}", alpha(twice));
    }

    #[test]
    fn fill_rect_clips_horizontally_without_wrapping() {
        let (w, h) = (10usize, 4usize);
        let mut buf = vec![0u32; w * h];
        // Starts at x=8 with width 5 -> must clip at x=10, never wrap onto row 1 col 0.
        fill_rect(&mut buf, w, 8, 0, 5, 1, 0x00ff_0000);
        assert_eq!(buf[8], 0x00ff_0000);
        assert_eq!(buf[9], 0x00ff_0000);
        assert_eq!(buf[10], 0, "must not wrap onto next scanline");
        // Starts past buf_w -> complete no-op.
        fill_rect(&mut buf, w, 12, 0, 4, 2, 0x0000_ff00);
        assert_eq!(buf[10], 0);
        assert_eq!(buf[12], 0);
    }

    #[test]
    fn blend_ui_clamps_alpha_at_or_above_255_without_underflow() {
        let expected = pack(200, 100, 50);
        for a in [255, 256, 512, u32::MAX] {
            assert_eq!(blend_ui(pack(10, 20, 30), (200, 100, 50), a), expected);
            assert_eq!(blend_ui(UI_TRANSPARENT, (200, 100, 50), a), expected);
        }
    }

    #[test]
    fn dim_backdrop_preserves_gpu_translucency_and_guards_factor() {
        let orig = [UI_TRANSPARENT, pack(180, 90, 30)];
        for factor in [0, 1] {
            let mut buf = orig;
            dim_backdrop(&mut buf, factor);
            assert_eq!(buf, orig, "factor {factor} must be a no-op");
        }
        let mut buf = orig;
        dim_backdrop(&mut buf, 3);
        // Transparent GPU UI pixel becomes translucent black (NOT opaque black 0x0000_0000).
        let top = buf[0] >> 24;
        assert!(top > 0 && top < 0xff, "expected translucent top byte, got {top:#x}");
        assert_eq!(255 - top, 170);
        assert_eq!(buf[0] & 0x00ff_ffff, 0);
        // Opaque CPU pixel stays opaque and dims RGB to ~1/3.
        assert_eq!(buf[1] >> 24, 0);
        assert!((59..=61).contains(&((buf[1] >> 16) & 0xff)));
        assert!((29..=31).contains(&((buf[1] >> 8) & 0xff)));
        assert!((9..=11).contains(&(buf[1] & 0xff)));
    }
}

