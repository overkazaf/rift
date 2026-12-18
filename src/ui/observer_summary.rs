//! AI Observer summary overlay, drawn with the UI kit.

use crate::config::Theme;
use crate::renderer::font::FontManager;
use crate::ui::kit::{Ctx, PanelSpec, Rect, Tokens, Tone};

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverSummaryKey {
    Escape,
    ToggleObserver,
    Up,
    Down,
    PageUp,
    PageDown,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverSummaryAction {
    Close,
    ToggleObserver,
}

/// Interactive scroll / toggle state for the Observer Summary modal (for Phase-3
/// `app::overlays` wiring).
#[allow(dead_code)]
#[derive(Default, Debug)]
pub struct ObserverSummaryState {
    pub scroll: usize,
    pub last_visible: usize,
    pub last_total: usize,
    pub panel_rect: Rect,
}

#[allow(dead_code)]
impl ObserverSummaryState {
    pub fn reset(&mut self) {
        self.scroll = 0;
    }

    pub fn handle_key(&mut self, key: ObserverSummaryKey) -> Option<ObserverSummaryAction> {
        let max_scroll = self.last_total.saturating_sub(self.last_visible);
        match key {
            ObserverSummaryKey::Escape => Some(ObserverSummaryAction::Close),
            ObserverSummaryKey::ToggleObserver => Some(ObserverSummaryAction::ToggleObserver),
            ObserverSummaryKey::Up => {
                self.scroll = self.scroll.saturating_sub(1);
                None
            }
            ObserverSummaryKey::Down => {
                self.scroll = (self.scroll + 1).min(max_scroll);
                None
            }
            ObserverSummaryKey::PageUp => {
                let step = self.last_visible.max(1);
                self.scroll = self.scroll.saturating_sub(step);
                None
            }
            ObserverSummaryKey::PageDown => {
                let step = self.last_visible.max(1);
                self.scroll = (self.scroll + step).min(max_scroll);
                None
            }
        }
    }

    pub fn handle_wheel(&mut self, delta_lines: i32) {
        let max_scroll = self.last_total.saturating_sub(self.last_visible);
        if delta_lines > 0 {
            self.scroll = self.scroll.saturating_sub(delta_lines as usize);
        } else if delta_lines < 0 {
            self.scroll = (self.scroll + delta_lines.unsigned_abs() as usize).min(max_scroll);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        buffer: &mut [u32],
        w: usize,
        h: usize,
        font: &mut FontManager,
        theme: &Theme,
        summary: &str,
        enabled: bool,
    ) {
        let (rect, total, vis, clamped) =
            render_scrolled(buffer, w, h, font, theme, summary, enabled, self.scroll);
        self.panel_rect = rect;
        self.last_total = total;
        self.last_visible = vis;
        self.scroll = clamped;
    }
}

/// Render the observer summary modal at scroll offset 0 (backwards-compatible entry point).
#[allow(dead_code)]
pub fn render(
    buffer: &mut [u32],
    w: usize,
    h: usize,
    font: &mut FontManager,
    theme: &Theme,
    summary: &str,
    enabled: bool,
) {
    let _ = render_scrolled(buffer, w, h, font, theme, summary, enabled, 0);
}

/// Render the observer summary modal with vertical scroll offset.
/// Returns `(panel_rect, total_lines, visible_lines, clamped_scroll)`.
#[allow(clippy::too_many_arguments)]
pub fn render_scrolled(
    buffer: &mut [u32],
    w: usize,
    h: usize,
    font: &mut FontManager,
    theme: &Theme,
    summary: &str,
    enabled: bool,
    scroll: usize,
) -> (Rect, usize, usize, usize) {
    let tk = Tokens::new(theme, font.cell_width, font.cell_height);
    let mut cx = Ctx::new(buffer, w, h, font, &tk);
    cx.backdrop(tk.backdrop);

    let lines: Vec<&str> = summary.lines().collect();
    let want_h = cx.title_h() + cx.footer_h() + tk.sp.md * 2 + (lines.len() + 1) * tk.row_h;
    let rect = cx.centered_cols(56, want_h);
    let (badge, tone) = if enabled { ("ON", Tone::Success) } else { ("OFF", Tone::Neutral) };
    let hints: &[(&str, &str)] = if lines.len() > 8 {
        &[("Up/Down", "scroll"), ("V", "toggle observer"), ("Esc", "close")]
    } else {
        &[("V", "toggle observer"), ("Esc", "close")]
    };
    let body = cx.panel(rect, &PanelSpec::new("AI Observer").badge(badge, tone).hints(hints).no_close());

    let visible = body.h / tk.row_h.max(1);
    if lines.is_empty() {
        cx.empty_state(body, "No activity observed yet", "");
        return (rect, 0, visible, 0);
    }
    let scroll = scroll.min(lines.len().saturating_sub(visible));
    let sb = if lines.len() > visible { tk.sp.sm } else { 0 };
    let text_w = body.w.saturating_sub(sb);
    for (i, line) in lines.iter().skip(scroll).take(visible).enumerate() {
        let y = body.y + i * tk.row_h;
        let (text, color) = if let Some(h) = line.strip_prefix("##") {
            (h.trim_start_matches('#').trim(), tk.accent)
        } else if line.starts_with("  ") {
            (line.trim_start(), tk.text_muted)
        } else {
            (*line, tk.text)
        };
        let indent = if line.starts_with("  ") { tk.sp.md } else { 0 };
        cx.line_fit(body.x + indent, y, text_w.saturating_sub(indent), text, color);
    }
    if lines.len() > visible && visible > 0 {
        cx.scrollbar(body, lines.len(), visible, scroll);
    }
    (rect, lines.len(), visible, scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_toggles_and_scrolls_within_bounds() {
        let mut st = ObserverSummaryState { scroll: 0, last_visible: 5, last_total: 12, panel_rect: Rect::default() };
        assert_eq!(st.handle_key(ObserverSummaryKey::ToggleObserver), Some(ObserverSummaryAction::ToggleObserver));
        assert_eq!(st.handle_key(ObserverSummaryKey::Down), None);
        assert_eq!(st.scroll, 1);
        assert_eq!(st.handle_key(ObserverSummaryKey::PageDown), None);
        assert_eq!(st.scroll, 6);
        assert_eq!(st.handle_key(ObserverSummaryKey::PageDown), None);
        assert_eq!(st.scroll, 7); // clamped to 12 - 5
        st.handle_wheel(3);
        assert_eq!(st.scroll, 4);
        assert_eq!(st.handle_key(ObserverSummaryKey::Escape), Some(ObserverSummaryAction::Close));
    }
}
