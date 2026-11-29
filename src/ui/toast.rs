#![allow(dead_code)]
//! Dedicated topmost toast notification layer.
//!
//! Designed to render *above* overlays and *below* blocking modals
//! (`ConfirmModal`, `ExecPreview`) so feedback (clipboard copies, zoom level,
//! split limits, preferences saved, security warnings) is always visible and
//! never silently clipped or hidden behind an overlay.

use std::time::{Duration, Instant};

use crate::config::Theme;
use crate::renderer::font::FontManager;
use crate::ui::kit::{Ctx, Rect, Tokens, Tone};

/// Default visibility duration for a toast message.
pub const DEFAULT_TOAST_TTL: Duration = Duration::from_millis(2400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastSeverity {
    Info,
    Success,
    Warning,
    Danger,
}

impl ToastSeverity {
    pub fn tone(self) -> Tone {
        match self {
            ToastSeverity::Info => Tone::Accent,
            ToastSeverity::Success => Tone::Success,
            ToastSeverity::Warning => Tone::Warning,
            ToastSeverity::Danger => Tone::Danger,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            ToastSeverity::Info => "i",
            ToastSeverity::Success => "\u{2713}",
            ToastSeverity::Warning => "!",
            ToastSeverity::Danger => "\u{2717}",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub message: String,
    pub severity: ToastSeverity,
    pub shown_at: Instant,
    pub ttl: Duration,
}

impl Toast {
    pub fn expires_at(&self) -> Instant {
        self.shown_at + self.ttl
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at()
    }
}

/// Per-window toast manager (latest toast replaces current; auto-dismisses on
/// timer with exact wakeup deadline so idle CPU stays at 0).
#[derive(Default)]
pub struct ToastManager {
    current: Option<Toast>,
}

impl ToastManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(&mut self, message: impl Into<String>, severity: ToastSeverity) {
        self.show_with_ttl(message, severity, DEFAULT_TOAST_TTL, Instant::now());
    }

    pub fn show_with_ttl(&mut self, message: impl Into<String>, severity: ToastSeverity, ttl: Duration, now: Instant) {
        let message = message.into();
        if message.trim().is_empty() {
            return;
        }
        self.current = Some(Toast { message, severity, shown_at: now, ttl });
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.show(message, ToastSeverity::Info);
    }

    pub fn success(&mut self, message: impl Into<String>) {
        self.show(message, ToastSeverity::Success);
    }

    pub fn warning(&mut self, message: impl Into<String>) {
        self.show(message, ToastSeverity::Warning);
    }

    pub fn danger(&mut self, message: impl Into<String>) {
        self.show(message, ToastSeverity::Danger);
    }

    pub fn clear(&mut self) {
        self.current = None;
    }

    pub fn active(&self) -> Option<&Toast> {
        self.active_at(Instant::now())
    }

    pub fn active_at(&self, now: Instant) -> Option<&Toast> {
        self.current.as_ref().filter(|t| !t.is_expired(now))
    }

    pub fn is_visible(&self) -> bool {
        self.active().is_some()
    }

    /// Expire the toast if due. Returns `(changed, next_deadline)` so the event
    /// loop only redraws on expiry and sleeps until `next_deadline`.
    pub fn tick(&mut self, now: Instant) -> (bool, Option<Instant>) {
        match &self.current {
            Some(t) if t.is_expired(now) => {
                self.current = None;
                (true, None)
            }
            Some(t) => (false, Some(t.expires_at())),
            None => (false, None),
        }
    }

    /// Render the active toast bottom-centred in the window (wrapped/ellipsized
    /// to fit even narrow windows — never silently dropped).
    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        let Some(toast) = self.active() else { return };
        render_toast(buffer, width, height, font, theme, &toast.message, toast.severity);
    }
}

/// Wrap `msg` into at most `max_lines` lines of `max_cols` terminal cells,
/// ellipsizing the final line if overflow remains.
pub fn wrap_toast_lines(msg: &str, max_cols: usize, max_lines: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let max_cols = max_cols.max(4);
    let max_lines = max_lines.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_cols = 0usize;

    let clean: String = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut words = clean.split(' ').peekable();
    while let Some(word) = words.next() {
        let w_cols: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
        let need = if cur.is_empty() { w_cols } else { cur_cols + 1 + w_cols };
        if need <= max_cols {
            if !cur.is_empty() {
                cur.push(' ');
                cur_cols += 1;
            }
            cur.push_str(word);
            cur_cols += w_cols;
            continue;
        }
        // Would overflow current line.
        if lines.len() + 1 == max_lines {
            // Final allowed line: append as much as fits + ellipsis.
            if !cur.is_empty() && cur_cols + 2 <= max_cols {
                cur.push(' ');
                cur_cols += 1;
            }
            let budget = max_cols.saturating_sub(1);
            let mut out = if cur_cols <= budget { cur } else { ellipsize_cells(&cur, max_cols) };
            let mut cols: usize = out.chars().map(|c| c.width().unwrap_or(0)).sum();
            if cols <= budget && !out.ends_with('\u{2026}') {
                for c in word.chars() {
                    let cw = c.width().unwrap_or(0);
                    if cols + cw > budget {
                        break;
                    }
                    out.push(c);
                    cols += cw;
                }
                out.push('\u{2026}');
            }
            lines.push(out);
            return lines;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_cols = 0;
        }
        if w_cols <= max_cols {
            cur.push_str(word);
            cur_cols = w_cols;
        } else {
            // Split an overlong token across lines.
            let mut rem = word;
            while !rem.is_empty() {
                let mut take_bytes = 0;
                let mut cols = 0;
                for (bi, c) in rem.char_indices() {
                    let cw = c.width().unwrap_or(0);
                    if cols + cw > max_cols && take_bytes > 0 {
                        break;
                    }
                    cols += cw;
                    take_bytes = bi + c.len_utf8();
                }
                if take_bytes == 0 {
                    break;
                }
                let head = &rem[..take_bytes];
                rem = &rem[take_bytes..];
                if rem.is_empty() {
                    cur.push_str(head);
                    cur_cols = cols;
                } else if lines.len() + 1 == max_lines {
                    lines.push(ellipsize_cells(head, max_cols));
                    return lines;
                } else {
                    lines.push(head.to_string());
                }
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn ellipsize_cells(s: &str, max_cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if max_cols == 0 {
        return String::new();
    }
    let total: usize = s.chars().map(|c| c.width().unwrap_or(0)).sum();
    if total <= max_cols {
        return s.to_string();
    }
    let budget = max_cols.saturating_sub(1);
    let mut out = String::new();
    let mut cols = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if cols + cw > budget {
            break;
        }
        out.push(c);
        cols += cw;
    }
    out.push('\u{2026}');
    out
}

pub fn render_toast(
    buffer: &mut [u32],
    width: usize,
    height: usize,
    font: &mut FontManager,
    theme: &Theme,
    message: &str,
    severity: ToastSeverity,
) {
    use unicode_width::UnicodeWidthChar;
    if width < 40 || height < 30 {
        return;
    }
    let tk = Tokens::new(theme, font.cell_width.max(1), font.cell_height.max(1));
    let mut cx = Ctx::new(buffer, width, height, font, &tk);

    let margin = tk.sp.lg;
    let max_box_w = width.saturating_sub(2 * margin).max(tk.cw * 8);
    let icon_gap = tk.cw * 2 + tk.sp.sm;
    let pad_x = tk.sp.md;
    let pad_y = tk.sp.sm;
    let stripe_w = (3 * tk.scale).max(3);
    let inner_max_w = max_box_w.saturating_sub(2 * pad_x + icon_gap + stripe_w);
    let max_cols = (inner_max_w / tk.cw.max(1)).clamp(4, 72);

    let lines = wrap_toast_lines(message, max_cols, 2);
    let text_cols = lines
        .iter()
        .map(|l| l.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>())
        .max()
        .unwrap_or(1);
    let box_w = (text_cols * tk.cw + 2 * pad_x + icon_gap + stripe_w).min(max_box_w);
    let box_h = (lines.len() * tk.row_h + 2 * pad_y).min(height.saturating_sub(margin));

    let x = width.saturating_sub(box_w) / 2;
    let y = height.saturating_sub(box_h + tk.sp.xl);
    let r = Rect::new(x, y, box_w, box_h);

    let tone = severity.tone();
    let accent = tk.tone(tone);
    cx.shadow(r, tk.radius);
    cx.fill_rrect(r, tk.radius, accent);
    cx.fill_rrect(r.inset(1, 1), tk.radius.saturating_sub(1), tk.elevated);
    // Left severity bar.
    let bar = Rect::new(r.x + tk.sp.xs, r.y + tk.sp.xs, stripe_w, r.h.saturating_sub(2 * tk.sp.xs));
    cx.fill_rrect(bar, tk.radius_sm, accent);

    let icon_x = bar.right() + tk.sp.sm;
    let icon_y = cx.text_y(r.y + pad_y, tk.row_h);
    cx.text(icon_x, icon_y, severity.icon(), accent);

    let tx = icon_x + tk.cw + tk.sp.sm;
    let mut ty = r.y + pad_y;
    for line in &lines {
        cx.line(tx, ty, line, tk.text);
        ty += tk.row_h;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_lifecycle_and_expiry() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        assert!(mgr.active_at(t0).is_none());
        mgr.show_with_ttl("Copied 12 chars", ToastSeverity::Success, Duration::from_millis(1000), t0);
        assert_eq!(mgr.active_at(t0 + Duration::from_millis(500)).unwrap().message, "Copied 12 chars");
        let (changed, next) = mgr.tick(t0 + Duration::from_millis(500));
        assert!(!changed);
        assert_eq!(next, Some(t0 + Duration::from_millis(1000)));
        let (changed, next) = mgr.tick(t0 + Duration::from_millis(1000));
        assert!(changed);
        assert!(next.is_none());
        assert!(mgr.active_at(t0 + Duration::from_millis(1000)).is_none());
    }

    #[test]
    fn wrap_toast_handles_long_messages_and_narrow_panes() {
        let msg = "A program asked to read your clipboard \u{2014} blocked (set [security] osc52 in config.toml)";
        let lines = wrap_toast_lines(msg, 30, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('\u{2026}'));
        for l in &lines {
            assert!(crate::ui::tabbar::text_cols(l) <= 30, "line too wide: {l}");
        }
        // Narrow pane with CJK text never drops or panics.
        let cjk = wrap_toast_lines("已复制终端输出内容到系统剪贴板", 10, 2);
        assert!(!cjk.is_empty());
        assert!(cjk.len() <= 2);
    }

    #[test]
    fn render_toast_works_in_narrow_window() {
        let mut font = FontManager::new(&crate::config::find_font_path(), 15.0);
        let theme = Theme::catppuccin_mocha();
        let (w, h) = (260, 120);
        let mut buf = vec![0u32; w * h];
        render_toast(
            &mut buf,
            w,
            h,
            &mut font,
            &theme,
            "A program asked to read your clipboard — blocked (set [security] osc52 in config.toml)",
            ToastSeverity::Warning,
        );
        assert!(buf.iter().any(|&p| p != 0), "toast must remain visible in narrow windows");
    }
}
