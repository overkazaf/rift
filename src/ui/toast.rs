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

    /// Relative display priority so routine Info/Success toasts never silently
    /// clobber an active Warning/Danger security notice.
    pub fn priority(self) -> u8 {
        match self {
            ToastSeverity::Info => 0,
            ToastSeverity::Success => 1,
            ToastSeverity::Warning => 2,
            ToastSeverity::Danger => 3,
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

/// Per-window toast manager (auto-dismisses on timer with exact wakeup deadline
/// so idle CPU stays at 0; lower-severity toasts queue behind unexpired
/// Warning/Danger notices instead of clobbering them).
#[derive(Default)]
pub struct ToastManager {
    current: Option<Toast>,
    pending: Option<Toast>,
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
        let next = Toast { message, severity, shown_at: now, ttl };
        if let Some(cur) = &self.current {
            if !cur.is_expired(now) && severity.priority() < cur.severity.priority() {
                // Keep higher-priority warning/danger visible; queue the lower-priority
                // toast to show once it expires.
                if self.pending.as_ref().is_none_or(|p| severity.priority() >= p.severity.priority()) {
                    self.pending = Some(next);
                }
                return;
            }
        }
        self.current = Some(next);
    }

    /// Show a non-expiring (long-TTL) toast for deterministic headless renders.
    pub fn show_pinned(&mut self, message: impl Into<String>, severity: ToastSeverity) {
        self.show_with_ttl(message, severity, Duration::from_secs(3600), Instant::now());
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
        self.pending = None;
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

    /// Expire the toast if due (promoting any queued lower-severity toast).
    /// Returns `(changed, next_deadline)` so the event loop only redraws on
    /// expiry and sleeps until `next_deadline`.
    pub fn tick(&mut self, now: Instant) -> (bool, Option<Instant>) {
        match &self.current {
            Some(t) if t.is_expired(now) => {
                if let Some(mut next) = self.pending.take() {
                    next.shown_at = now;
                    let deadline = next.expires_at();
                    self.current = Some(next);
                    (true, Some(deadline))
                } else {
                    self.current = None;
                    (true, None)
                }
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
            // Final allowed line: append as much as fits + mandatory ellipsis.
            if !cur.is_empty() && cur_cols + 2 <= max_cols {
                cur.push(' ');
                cur_cols += 1;
            }
            let budget = max_cols.saturating_sub(1);
            let mut out = if cur_cols <= budget {
                cur
            } else {
                force_ellipsize_cells(&cur, max_cols)
            };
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
                    lines.push(force_ellipsize_cells(head, max_cols));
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

fn force_ellipsize_cells(s: &str, max_cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if max_cols == 0 {
        return String::new();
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

    let margin = tk.sp.lg.min(width / 8);
    let max_box_w = width.saturating_sub(2 * margin).min(width);
    let icon_gap = tk.cw * 2 + tk.sp.sm;
    let pad_x = tk.sp.md;
    let pad_y = tk.sp.xs;
    let stripe_w = (3 * tk.scale).max(3);
    let chrome_w = 2 * pad_x + icon_gap + stripe_w;
    let inner_max_w = max_box_w.saturating_sub(chrome_w);
    let max_cols = (inner_max_w / tk.cw.max(1)).clamp(1, 72);

    let lines = wrap_toast_lines(message, max_cols, 2);
    let text_cols = lines
        .iter()
        .map(|l| l.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>())
        .max()
        .unwrap_or(1);
    let box_w = (text_cols * tk.cw + chrome_w).min(max_box_w);
    let box_h = (lines.len() * tk.row_h + 2 * pad_y).min(height.saturating_sub(2 * tk.sp.xs));
    if box_w < chrome_w / 2 || box_h < tk.ch {
        return;
    }

    let x = width.saturating_sub(box_w) / 2;
    // Hug the bottom edge cleanly below modal footers and below `spinner_toast`.
    let y = height.saturating_sub(box_h + tk.sp.xs);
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
    let icon_y = cx.text_y(r.y + pad_y, tk.row_h.min(r.h.saturating_sub(2 * pad_y)));
    cx.text(icon_x, icon_y, severity.icon(), accent);

    let tx = icon_x + tk.cw + tk.sp.sm;
    let avail_w = r.right().saturating_sub(tx + pad_x);
    let mut ty = r.y + pad_y;
    for line in &lines {
        if ty + tk.row_h > r.bottom() {
            break;
        }
        cx.line_fit(tx, ty, avail_w, line, tk.text);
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
        // Exact-width overflow on final line MUST still append ellipsis.
        let exact = wrap_toast_lines("1234567890 extra", 10, 1);
        assert_eq!(exact.len(), 1);
        assert!(exact[0].ends_with('\u{2026}'), "expected ellipsis on exact-width overflow, got {:?}", exact);
    }

    #[test]
    fn info_toast_does_not_clobber_active_warning_or_danger() {
        let mut mgr = ToastManager::new();
        let t0 = Instant::now();
        mgr.show_with_ttl("OSC 52 blocked", ToastSeverity::Warning, Duration::from_secs(3), t0);
        mgr.show_with_ttl("Copied", ToastSeverity::Info, Duration::from_secs(2), t0 + Duration::from_millis(200));
        assert_eq!(mgr.active_at(t0 + Duration::from_millis(500)).unwrap().message, "OSC 52 blocked");
        // After warning expires, the queued info toast surfaces.
        let (changed, next) = mgr.tick(t0 + Duration::from_secs(3));
        assert!(changed);
        assert!(next.is_some());
        assert_eq!(mgr.active_at(t0 + Duration::from_secs(3)).unwrap().message, "Copied");
        // Danger still overrides Warning immediately.
        mgr.show_with_ttl("Danger!", ToastSeverity::Danger, Duration::from_secs(3), t0 + Duration::from_secs(3));
        assert_eq!(mgr.active_at(t0 + Duration::from_secs(3)).unwrap().message, "Danger!");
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
