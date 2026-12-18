use crate::app::keymap::{Action, Keymap};
use crate::config::Theme;
use crate::renderer::font::FontManager;

pub struct Welcome {
    pub visible: bool,
    page: usize,
    total_pages: usize,
}

impl Welcome {
    pub fn new_auto() -> Self {
        let marker = crate::config::rift_dir()
            .unwrap_or_else(|| std::path::PathBuf::from(".").join("rift"))
            .join(".welcome_shown");
        let is_first = !marker.exists();
        if is_first {
            if let Some(parent) = marker.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&marker, "shown");
        }
        Self {
            visible: is_first,
            page: 0,
            total_pages: 4,
        }
    }

    /// Closed guide (windows after the first never show the first-run guide).
    pub fn hidden() -> Self {
        Self { visible: false, page: 0, total_pages: 4 }
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        self.page = 0;
    }

    pub fn handle_key(&mut self, key: WelcomeKey) {
        match key {
            WelcomeKey::Escape | WelcomeKey::Q => self.visible = false,
            WelcomeKey::Right | WelcomeKey::Enter | WelcomeKey::Space => {
                if self.page + 1 < self.total_pages {
                    self.page += 1;
                } else {
                    self.visible = false;
                }
            }
            WelcomeKey::Left => {
                if self.page > 0 {
                    self.page -= 1;
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        self.render_with_keymap(buffer, width, height, font, theme, &Keymap::default());
    }

    /// Render the welcome guide using live shortcut labels from `keymap` and
    /// the live crate version (`crate::config::VERSION`).
    pub fn render_with_keymap(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
        keymap: &Keymap,
    ) {
        use super::kit::{Ctx, PanelSpec, Rect, Tokens};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(0.7);

        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + 11 * tk.row_h;
        let rect = cx.centered_cols(58, want);
        if rect.w < 100 || rect.h < 100 {
            return;
        }
        let page_title = ["Welcome", "Tabs & Panes", "AI & Agents", "Tools & Config"][self.page.min(3)];
        let last = self.page + 1 == self.total_pages;
        let hints: &[(&str, &str)] = if last {
            &[("Enter", "start"), ("Esc", "skip")]
        } else {
            &[("Left/Right", "page"), ("Enter", "next"), ("Esc", "skip")]
        };
        let counter = format!("{} / {}", self.page + 1, self.total_pages);
        let spec = PanelSpec::new("Welcome to rift")
            .sub(page_title)
            .badge(&counter, super::kit::Tone::Neutral)
            .hints(hints);
        let body = cx.panel(rect, &spec);
        // Reserve the last row for the page dots.
        let content = Rect::new(body.x, body.y, body.w, body.h.saturating_sub(tk.row_h));

        let lbl = |a: Action, fallback: &str| {
            let s = keymap.label_for(a);
            if s.is_empty() { fallback.to_string() } else { s }
        };

        match self.page {
            0 => Self::page_welcome(&mut cx, content, keymap),
            1 => {
                let items: Vec<(String, &str)> = vec![
                    (lbl(Action::NewTab, "Cmd+T"), "New tab"),
                    (lbl(Action::CloseTab, "Cmd+Shift+W"), "Close tab"),
                    (lbl(Action::PrevTab, "Cmd+Shift+["), "Previous tab"),
                    (lbl(Action::NextTab, "Cmd+Shift+]"), "Next tab"),
                    (lbl(Action::SplitRight, "Cmd+D"), "Split right"),
                    (lbl(Action::SplitDown, "Cmd+Shift+D"), "Split down"),
                    (lbl(Action::Search, "Cmd+F"), "Find in scrollback"),
                ];
                let tab_tip = if cfg!(target_os = "macos") {
                    "Active pane has accent border. Cmd+1..9 jumps to tabs."
                } else {
                    "Active pane has accent border. Alt+1..9 jumps to tabs."
                };
                Self::page_shortcuts(&mut cx, content, &items, &[tab_tip]);
            }
            2 => {
                let items: Vec<(String, &str)> = vec![
                    (lbl(Action::CommandPalette, "Cmd+Shift+P"), "Command palette"),
                    (lbl(Action::AgentMissionControl, "Cmd+Shift+;"), "Agent Mission Control"),
                    (lbl(Action::AgentNextAttention, "Cmd+Shift+."), "Next agent needing you"),
                    (lbl(Action::AiAssistant, "Cmd+Shift+A"), "AI assistant sidebar"),
                    (if cfg!(target_os = "macos") { "Cmd+K".into() } else { "Palette".into() }, "Ask AI inline"),
                    (lbl(Action::ReviewChanges, "Cmd+Shift+J"), "Review git changes"),
                    (lbl(Action::Recording, "Cmd+Shift+R"), "Record session (.cast)"),
                ];
                Self::page_shortcuts(&mut cx, content, &items, &["Command blocks (OSC 133) support copy, collapse & rerun."]);
            }
            _ => Self::page_features(&mut cx, content, keymap),
        }

        // Page dots, centred on the last body row.
        let dot = 2 * tk.sp.xs;
        let gap = tk.sp.sm;
        let total_w = self.total_pages * dot + self.total_pages.saturating_sub(1) * gap;
        let mut dx = body.x + body.w.saturating_sub(total_w) / 2;
        let dy = body.bottom().saturating_sub(tk.row_h) + (tk.row_h - dot) / 2;
        for i in 0..self.total_pages {
            let c = if i == self.page { tk.accent } else { tk.border_strong };
            cx.fill_rrect(Rect::new(dx, dy, dot, dot), dot / 2, c);
            dx += dot + gap;
        }
    }

    fn page_welcome(cx: &mut super::kit::Ctx, r: super::kit::Rect, keymap: &Keymap) {
        let tk = cx.tk;
        let mut y = r.y;
        if y + tk.row_h > r.bottom() { return; }
        cx.line_fit(r.x, y, r.w, "rift", tk.accent);
        y += tk.row_h;
        if y + tk.row_h > r.bottom() { return; }
        let ver = format!("Rust Terminal Workbench v{}", crate::config::VERSION);
        cx.line_fit(r.x, y, r.w, &ver, tk.text_muted);
        y += tk.row_h + tk.row_h / 2;
        if y + tk.row_h > r.bottom() { return; }
        cx.line_fit(r.x, y, r.w, "Welcome!", tk.text);
        y += tk.row_h;
        for line in [
            "Fast terminal with command blocks,",
            "AI agent supervision, SSH, browser,",
            "GPU shaders, and developer tools.",
        ] {
            if y + tk.row_h > r.bottom() { return; }
            cx.line_fit(r.x, y, r.w, line, tk.text_muted);
            y += tk.row_h;
        }
        y += tk.row_h / 2;
        if y + tk.row_h > r.bottom() { return; }
        cx.line_fit(r.x, y, r.w, "Watch it first: Help > Tutorials\u{2026}", tk.accent);
        y += tk.row_h;
        if y + tk.row_h > r.bottom() { return; }
        let reopen = keymap.label_for(Action::Welcome);
        let hint = format!("{reopen} reopens this guide.");
        cx.line_fit(r.x, y, r.w, &hint, tk.text_faint);
    }

    /// Key-cap column + description column.
    fn page_shortcuts(cx: &mut super::kit::Ctx, r: super::kit::Rect, items: &[(String, &str)], tips: &[&str]) {
        let tk = cx.tk;
        let mut y = r.y;
        let key_w = items.iter().map(|(k, _)| cx.tw(k)).max().unwrap_or(0) + 2 * (tk.sp.xs + 2 * tk.scale);
        let desc_x = r.x + key_w + tk.sp.lg;
        for (key, desc) in items {
            if y + tk.row_h > r.bottom() {
                break;
            }
            cx.kbd_chip(r.x, y, tk.row_h, key);
            cx.line_fit(desc_x, y, r.right().saturating_sub(desc_x), desc, tk.text);
            y += tk.row_h;
        }
        y += tk.row_h / 2;
        for tip in tips {
            if y + tk.row_h > r.bottom() {
                break;
            }
            cx.line_fit(r.x, y, r.w, tip, tk.text_muted);
            y += tk.row_h;
        }
    }

    fn page_features(cx: &mut super::kit::Ctx, r: super::kit::Rect, keymap: &Keymap) {
        let tk = cx.tk;
        let items: Vec<(String, &str)> = vec![
            (keymap.label_for(Action::Preferences), "Preferences"),
            (keymap.label_for(Action::Ssh), "SSH connect"),
            (keymap.label_for(Action::Welcome), "This guide"),
        ];
        let key_w = items.iter().map(|(k, _)| cx.tw(k)).max().unwrap_or(0) + 2 * (tk.sp.xs + 2 * tk.scale);
        let desc_x = r.x + key_w + tk.sp.lg;
        let mut y = r.y;
        for (key, desc) in &items {
            if y + tk.row_h > r.bottom() {
                return;
            }
            cx.kbd_chip(r.x, y, tk.row_h, key);
            cx.line_fit(desc_x, y, r.right().saturating_sub(desc_x), desc, tk.text);
            y += tk.row_h;
        }
        y += tk.row_h / 2;
        if y + tk.row_h > r.bottom() {
            return;
        }
        cx.section(r.x, y, r.w, "Built-in");
        y += tk.row_h;
        for line in [
            "10 themes, GPU effects, MCP server,",
            "Git/Docker/CI panels, SSH, Browser,",
            "Command blocks, Time warp, HUD",
        ] {
            if y + tk.row_h > r.bottom() {
                break;
            }
            cx.line_fit(r.x + tk.sp.xs, y, r.w.saturating_sub(tk.sp.xs), line, tk.text_muted);
            y += tk.row_h;
        }
        let cfg_y = y + tk.row_h / 2;
        if cfg_y + tk.row_h <= r.bottom() {
            let cfg_path = crate::config::rift_dir()
                .map(|d| d.join("config.toml").display().to_string())
                .unwrap_or_else(|| "~/.config/rift/config.toml".into());
            cx.line_fit(r.x, cfg_y, r.w, &cfg_path, tk.text_faint);
        }
    }
}

pub enum WelcomeKey {
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Q,
}

#[cfg(test)]
mod qa_tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn renders_every_page() {
        for page in 0..4 {
            let w = Welcome { visible: true, page, total_pages: 4 };
            each_theme(&format!("welcome{page}"), |b, ww, hh, f, t| w.render(b, ww, hh, f, t));
        }
    }
}
