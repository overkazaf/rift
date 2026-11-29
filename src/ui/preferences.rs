use std::cell::RefCell;

use crate::app::keymap::{Action, Keymap, ACTIONS, EXTENDED_ACTIONS};
use crate::config::{Config, Theme};
use crate::input::{OptionAsMeta, ShiftEnter};
use crate::renderer::font::FontManager;
use crate::ui::kit::Rect;

pub struct Preferences {
    pub visible: bool,
    sections: Vec<Section>,
    active_section: usize,
    active_item: usize,
    copy_on_select: bool,
    scroll_on_input: bool,
    cursor_blink: bool,
    layout: RefCell<PrefsLayout>,
}

#[allow(dead_code)]
#[derive(Default, Clone)]
struct PrefsLayout {
    panel: Rect,
    tab_rects: Vec<Rect>,
    row_rects: Vec<(usize, Rect)>,
}

struct Section {
    name: &'static str,
    items: Vec<PrefItem>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumKind {
    Cols,
    Rows,
    Scrollback,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToggleKind {
    CursorBlink,
    CopyOnSelect,
    ScrollOnInput,
}

enum PrefItem {
    ThemeSelect {
        label: &'static str,
        current: String,
        options: Vec<&'static str>,
    },
    FontSize {
        label: &'static str,
        current: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    Number {
        label: &'static str,
        kind: NumKind,
        current: usize,
        min: usize,
        max: usize,
        step: usize,
    },
    Toggle {
        label: &'static str,
        kind: ToggleKind,
        current: bool,
    },
    OptionMeta {
        label: &'static str,
        current: OptionAsMeta,
    },
    ShiftEnterMode {
        label: &'static str,
        current: ShiftEnter,
    },
    Info {
        label: &'static str,
        value: String,
    },
}

fn option_meta_label(v: OptionAsMeta) -> &'static str {
    match v {
        OptionAsMeta::Left => "Left",
        OptionAsMeta::Right => "Right",
        OptionAsMeta::Both => "Both",
        OptionAsMeta::None => "None",
    }
}

fn shift_enter_label(v: ShiftEnter) -> &'static str {
    match v {
        ShiftEnter::EscCr => "esc-cr",
        ShiftEnter::CsiU => "csi-u",
        ShiftEnter::Lf => "lf",
    }
}

impl Preferences {
    pub fn new(config: &Config) -> Self {
        let mut p = Self {
            visible: false,
            sections: Vec::new(),
            active_section: 0,
            active_item: 0,
            copy_on_select: !cfg!(target_os = "macos"),
            scroll_on_input: true,
            cursor_blink: false,
            layout: RefCell::new(PrefsLayout::default()),
        };
        p.sync_from_config(config, &Keymap::default(), "softbuffer (CPU)");
        p
    }

    /// Update the input-behavior flags stored in preferences (called by Wave 2
    /// from `Config::copy_on_select` / `Config::scroll_on_input`).
    #[allow(dead_code)]
    pub fn set_input_flags(&mut self, copy_on_select: bool, scroll_on_input: bool, cursor_blink: bool) {
        self.copy_on_select = copy_on_select;
        self.scroll_on_input = scroll_on_input;
        self.cursor_blink = cursor_blink;
    }

    /// Rebuild every section from the live `Config`, active `Keymap`, and
    /// active renderer description so Preferences is never stale after zoom,
    /// theme switches, or config edits.
    pub fn sync_from_config(&mut self, config: &Config, keymap: &Keymap, renderer_label: &str) {
        let theme_names: Vec<&'static str> = Config::available_themes().to_vec();
        let font_label = config
            .font_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("System Monospace")
            .to_string();

        let mut key_items: Vec<PrefItem> = Vec::with_capacity(ACTIONS.len() + EXTENDED_ACTIONS.len());
        for def in ACTIONS {
            key_items.push(PrefItem::Info {
                label: def.desc,
                value: keymap.display(def.action),
            });
        }
        for def in EXTENDED_ACTIONS {
            key_items.push(PrefItem::Info {
                label: def.desc,
                value: keymap.display_extended(def.action),
            });
        }

        self.sections = vec![
            Section {
                name: "Look",
                items: vec![
                    PrefItem::ThemeSelect {
                        label: "Theme",
                        current: config.theme_name.clone(),
                        options: theme_names,
                    },
                    PrefItem::FontSize {
                        label: "Font Size",
                        current: config.font_size,
                        min: 8.0,
                        max: 32.0,
                        step: 1.0,
                    },
                    PrefItem::FontSize {
                        label: "Opacity",
                        current: config.opacity,
                        min: 0.3,
                        max: 1.0,
                        step: 0.05,
                    },
                ],
            },
            Section {
                name: "Term",
                items: vec![
                    PrefItem::Number {
                        label: "Columns",
                        kind: NumKind::Cols,
                        current: config.cols as usize,
                        min: 40,
                        max: 320,
                        step: 4,
                    },
                    PrefItem::Number {
                        label: "Rows",
                        kind: NumKind::Rows,
                        current: config.rows as usize,
                        min: 10,
                        max: 100,
                        step: 2,
                    },
                    PrefItem::Toggle {
                        label: "Cursor Blink",
                        kind: ToggleKind::CursorBlink,
                        current: self.cursor_blink,
                    },
                    PrefItem::Number {
                        label: "Scrollback",
                        kind: NumKind::Scrollback,
                        current: config.scrollback_lines,
                        min: 1_000,
                        max: 100_000,
                        step: 1_000,
                    },
                    PrefItem::Toggle {
                        label: "Copy on Select",
                        kind: ToggleKind::CopyOnSelect,
                        current: self.copy_on_select,
                    },
                    PrefItem::Toggle {
                        label: "Scroll on Input",
                        kind: ToggleKind::ScrollOnInput,
                        current: self.scroll_on_input,
                    },
                    PrefItem::OptionMeta {
                        label: "Option as Meta",
                        current: config.input.option_as_meta,
                    },
                    PrefItem::ShiftEnterMode {
                        label: "Shift+Enter",
                        current: config.input.shift_enter,
                    },
                ],
            },
            Section {
                name: "FX",
                items: vec![
                    PrefItem::Info { label: "CRT", value: keymap.display(Action::EffectCrt) },
                    PrefItem::Info { label: "Glitch", value: keymap.display(Action::EffectGlitch) },
                    PrefItem::Info { label: "Neon Glow", value: keymap.display(Action::EffectNeon) },
                    PrefItem::Info { label: "Matrix Rain", value: keymap.display(Action::EffectMatrix) },
                    PrefItem::Info { label: "Amber", value: keymap.display(Action::EffectAmber) },
                    PrefItem::Info { label: "Hologram", value: keymap.display(Action::EffectHologram) },
                    PrefItem::Info { label: "Effects Off", value: keymap.display(Action::EffectOff) },
                ],
            },
            Section {
                name: "AI",
                items: vec![
                    PrefItem::Info { label: "Provider", value: config.llm.provider.clone() },
                    PrefItem::Info { label: "Model", value: config.llm.model.clone() },
                    PrefItem::Info { label: "API URL", value: config.llm.api_url.clone() },
                    PrefItem::Info {
                        label: "Status",
                        value: if config.llm.enabled { "Active".into() } else { "Off".into() },
                    },
                    PrefItem::Info { label: "AI Panel", value: keymap.display(Action::AiAssistant) },
                ],
            },
            Section {
                name: "Keys",
                items: key_items,
            },
            Section {
                name: "About",
                items: vec![
                    PrefItem::Info {
                        label: "Version",
                        value: format!("rift v{}", crate::config::VERSION),
                    },
                    PrefItem::Info { label: "Renderer", value: renderer_label.to_string() },
                    PrefItem::Info { label: "Font", value: font_label },
                    PrefItem::Info { label: "Language", value: "Rust".into() },
                    PrefItem::Info { label: "Config", value: "~/.config/rift/config.toml".into() },
                ],
            },
        ];

        if self.active_section >= self.sections.len() {
            self.active_section = 0;
        }
        let max_item = self.sections[self.active_section].items.len().saturating_sub(1);
        if self.active_item > max_item {
            self.active_item = max_item;
        }
    }

    #[allow(dead_code)]
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
    }

    /// Legacy key handler returning [`PrefsAction`] (backward-compatible with
    /// Wave 1 callers). Prefer [`handle_key_ex`](Self::handle_key_ex) for full
    /// Term/Input live settings.
    #[allow(dead_code)]
    pub fn handle_key(&mut self, key: PrefsKey) -> Option<PrefsAction> {
        match self.handle_key_ex(key)? {
            PrefsChange::ThemeChanged(t) => Some(PrefsAction::ThemeChanged(t)),
            PrefsChange::FontSizeChanged(s) => Some(PrefsAction::FontSizeChanged(s)),
            PrefsChange::OpacityChanged(v) => Some(PrefsAction::OpacityChanged(v)),
            PrefsChange::SaveConfig => Some(PrefsAction::SaveConfig),
            _ => None,
        }
    }

    /// Full-fidelity key handler returning every live setting change.
    pub fn handle_key_ex(&mut self, key: PrefsKey) -> Option<PrefsChange> {
        match key {
            PrefsKey::Escape => {
                self.visible = false;
                Some(PrefsChange::Closed)
            }
            PrefsKey::Up => {
                if self.active_item > 0 {
                    self.active_item -= 1;
                } else if self.active_section > 0 {
                    self.active_section -= 1;
                    self.active_item = self.sections[self.active_section].items.len().saturating_sub(1);
                }
                None
            }
            PrefsKey::Down => {
                let section = &self.sections[self.active_section];
                if self.active_item + 1 < section.items.len() {
                    self.active_item += 1;
                } else if self.active_section + 1 < self.sections.len() {
                    self.active_section += 1;
                    self.active_item = 0;
                }
                None
            }
            PrefsKey::Left => self.adjust_current(-1),
            PrefsKey::Right | PrefsKey::Enter => self.adjust_current(1),
            PrefsKey::Tab => {
                self.active_section = (self.active_section + 1) % self.sections.len();
                self.active_item = 0;
                None
            }
            PrefsKey::Save => Some(PrefsChange::SaveConfig),
        }
    }

    /// Mouse wheel scrolling inside the active section list.
    #[allow(dead_code)]
    pub fn handle_wheel(&mut self, delta_lines: i32) {
        if !self.visible || delta_lines == 0 {
            return;
        }
        let len = self.sections[self.active_section].items.len();
        if len == 0 {
            return;
        }
        if delta_lines > 0 {
            self.active_item = self.active_item.saturating_sub(delta_lines as usize);
        } else {
            self.active_item = (self.active_item + delta_lines.unsigned_abs() as usize).min(len - 1);
        }
    }

    /// Mouse left-click inside/outside the Preferences panel:
    /// - outside closes the dialog,
    /// - section tabs switch section,
    /// - clicking a row selects it (clicking an already-selected editable row
    ///   cycles/increments it, or left/right half of its value adjusts -1/+1).
    #[allow(dead_code)]
    pub fn handle_click(&mut self, x: usize, y: usize) -> Option<PrefsChange> {
        if !self.visible {
            return None;
        }
        let l = self.layout.borrow().clone();
        if !l.panel.contains(x, y) {
            self.visible = false;
            return Some(PrefsChange::Closed);
        }
        for (i, r) in l.tab_rects.iter().enumerate() {
            if r.contains(x, y) && i < self.sections.len() {
                self.active_section = i;
                self.active_item = 0;
                return None;
            }
        }
        for (idx, r) in &l.row_rects {
            if r.contains(x, y) {
                let was_selected = self.active_item == *idx;
                self.active_item = *idx;
                if was_selected || x >= r.x + r.w * 45 / 100 {
                    let mid = r.x + r.w * 72 / 100;
                    let delta = if x < mid && x >= r.x + r.w * 45 / 100 { -1 } else { 1 };
                    return self.adjust_current(delta);
                }
                return None;
            }
        }
        None
    }

    fn adjust_current(&mut self, delta: i32) -> Option<PrefsChange> {
        let item = &mut self.sections[self.active_section].items[self.active_item];
        match item {
            PrefItem::ThemeSelect { current, options, .. } => {
                let idx = options.iter().position(|&o| o == current.as_str()).unwrap_or(0);
                let new_idx = (idx as i32 + delta).rem_euclid(options.len() as i32) as usize;
                *current = options[new_idx].to_string();
                Some(PrefsChange::ThemeChanged(current.clone()))
            }
            PrefItem::FontSize { label, current, min, max, step } => {
                *current = ((*current + *step * delta as f32) * 100.0).round() / 100.0;
                *current = current.clamp(*min, *max);
                match *label {
                    "Opacity" => Some(PrefsChange::OpacityChanged(*current)),
                    _ => Some(PrefsChange::FontSizeChanged(*current)),
                }
            }
            PrefItem::Number { kind, current, min, max, step, .. } => {
                let next = (*current as isize + delta as isize * *step as isize).clamp(*min as isize, *max as isize) as usize;
                *current = next;
                match *kind {
                    NumKind::Cols => Some(PrefsChange::ColsChanged(next as u16)),
                    NumKind::Rows => Some(PrefsChange::RowsChanged(next as u16)),
                    NumKind::Scrollback => Some(PrefsChange::ScrollbackChanged(next)),
                }
            }
            PrefItem::Toggle { kind, current, .. } => {
                *current = !*current;
                let v = *current;
                let k = *kind;
                match k {
                    ToggleKind::CursorBlink => {
                        self.cursor_blink = v;
                        Some(PrefsChange::CursorBlinkChanged(v))
                    }
                    ToggleKind::CopyOnSelect => {
                        self.copy_on_select = v;
                        Some(PrefsChange::CopyOnSelectChanged(v))
                    }
                    ToggleKind::ScrollOnInput => {
                        self.scroll_on_input = v;
                        Some(PrefsChange::ScrollOnInputChanged(v))
                    }
                }
            }
            PrefItem::OptionMeta { current, .. } => {
                const ALL: [OptionAsMeta; 4] = [
                    OptionAsMeta::Left,
                    OptionAsMeta::Right,
                    OptionAsMeta::Both,
                    OptionAsMeta::None,
                ];
                let idx = ALL.iter().position(|&v| v == *current).unwrap_or(0);
                *current = ALL[(idx as i32 + delta).rem_euclid(ALL.len() as i32) as usize];
                Some(PrefsChange::OptionAsMetaChanged(*current))
            }
            PrefItem::ShiftEnterMode { current, .. } => {
                const ALL: [ShiftEnter; 3] = [ShiftEnter::EscCr, ShiftEnter::CsiU, ShiftEnter::Lf];
                let idx = ALL.iter().position(|&v| v == *current).unwrap_or(0);
                *current = ALL[(idx as i32 + delta).rem_euclid(ALL.len() as i32) as usize];
                Some(PrefsChange::ShiftEnterChanged(*current))
            }
            PrefItem::Info { .. } => None,
        }
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        use super::kit::{center_scroll, Ctx, PanelSpec, Tokens, Tone};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);

        // Stable panel size across sections: fits up to 10 rows.
        let max_rows = self.sections.iter().map(|s| s.items.len()).max().unwrap_or(1).min(10);
        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + (max_rows + 1) * tk.row_h + tk.sp.sm;
        let rect = cx.centered_cols(76, want);
        let section = &self.sections[self.active_section];
        let spec = PanelSpec::new("Preferences")
            .sub(section.name)
            .hints(&[("Up/Down", "select"), ("Left/Right", "change"), ("Tab", "section"), ("S", "save"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        let names: Vec<&str> = self.sections.iter().map(|s| s.name).collect();
        cx.tabs(body.x, body.y, body.w, &names, self.active_section);
        // Compute clickable tab rects matching `Ctx::tabs` spacing.
        let mut tab_rects = Vec::with_capacity(names.len());
        let mut tx = body.x;
        for name in &names {
            let tw = cx.tw(name) + 2 * tk.sp.md;
            tab_rects.push(Rect::new(tx, body.y, tw, tk.row_h));
            tx += tw + tk.sp.xs;
        }
        cx.divider(body.x, body.y + tk.row_h, body.w);

        let list = Rect::new(body.x, body.y + tk.row_h + tk.sp.sm, body.w, body.h.saturating_sub(tk.row_h + tk.sp.sm));
        let vis = cx.rows_fit(list.h);
        let scroll = center_scroll(self.active_item, section.items.len(), vis);
        let sb = if section.items.len() > vis { tk.sp.sm } else { 0 };
        let rw = list.w.saturating_sub(sb);
        let value_x = list.x + rw * 45 / 100;
        let mut row_rects = Vec::with_capacity(vis);

        for (n, item) in section.items.iter().skip(scroll).take(vis).enumerate() {
            let i = scroll + n;
            let row = Rect::new(list.x, list.y + n * tk.row_h, rw, tk.row_h);
            row_rects.push((i, row));
            let selected = i == self.active_item;
            cx.row_bg(row, selected, false);

            let label_x = row.x + tk.sp.md + 2 * tk.scale;
            let value_w = row.right().saturating_sub(value_x + tk.sp.md);
            let label = match item {
                PrefItem::ThemeSelect { label, .. }
                | PrefItem::FontSize { label, .. }
                | PrefItem::Number { label, .. }
                | PrefItem::Toggle { label, .. }
                | PrefItem::OptionMeta { label, .. }
                | PrefItem::ShiftEnterMode { label, .. }
                | PrefItem::Info { label, .. } => *label,
            };
            let label_color = if selected { tk.text } else { tk.text_muted };
            cx.line_fit(label_x, row.y, value_x.saturating_sub(label_x + tk.sp.md), label, label_color);

            let adj_color = if selected { tk.accent } else { tk.text };
            match item {
                PrefItem::ThemeSelect { current, .. } => {
                    cx.line_fit(value_x, row.y, value_w, &format!("< {} >", current), adj_color);
                }
                PrefItem::FontSize { label, current, .. } => {
                    let val = if *label == "Opacity" {
                        format!("< {:.0}% >", current * 100.0)
                    } else {
                        format!("< {:.0}px >", current)
                    };
                    cx.line_fit(value_x, row.y, value_w, &val, adj_color);
                }
                PrefItem::Number { current, .. } => {
                    cx.line_fit(value_x, row.y, value_w, &format!("< {} >", current), adj_color);
                }
                PrefItem::Toggle { current, .. } => {
                    let (t, tone) = if *current { ("ON", Tone::Success) } else { ("OFF", Tone::Neutral) };
                    cx.badge_line(value_x, row.y, t, tone);
                }
                PrefItem::OptionMeta { current, .. } => {
                    cx.line_fit(value_x, row.y, value_w, &format!("< {} >", option_meta_label(*current)), adj_color);
                }
                PrefItem::ShiftEnterMode { current, .. } => {
                    cx.line_fit(value_x, row.y, value_w, &format!("< {} >", shift_enter_label(*current)), adj_color);
                }
                PrefItem::Info { value, .. } => {
                    cx.line_fit(value_x, row.y, value_w, value, tk.text_muted);
                }
            }
        }
        cx.scrollbar(list, section.items.len(), vis, scroll);
        *self.layout.borrow_mut() = PrefsLayout { panel: rect, tab_rects, row_rects };
    }
}

pub enum PrefsKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
    Tab,
    Save,
}

#[allow(dead_code)]
pub enum PrefsAction {
    ThemeChanged(String),
    FontSizeChanged(f32),
    OpacityChanged(f32),
    SaveConfig,
}

/// Extended preference change events covering every live editable control.
#[derive(Clone, Debug, PartialEq)]
pub enum PrefsChange {
    ThemeChanged(String),
    FontSizeChanged(f32),
    OpacityChanged(f32),
    ColsChanged(u16),
    RowsChanged(u16),
    CursorBlinkChanged(bool),
    ScrollbackChanged(usize),
    CopyOnSelectChanged(bool),
    ScrollOnInputChanged(bool),
    OptionAsMetaChanged(OptionAsMeta),
    ShiftEnterChanged(ShiftEnter),
    SaveConfig,
    Closed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_from_config_reflects_live_version_keymap_and_term_controls() {
        let mut cfg = Config::default();
        cfg.scrollback_lines = 25_000;
        let km = Keymap::build(&[("new_tab".into(), vec!["ctrl+shift+8".into()])]);
        let mut p = Preferences::new(&cfg);
        p.sync_from_config(&cfg, &km, "wgpu (GPU)");

        // About section uses live crate VERSION & renderer label
        let about = p.sections.iter().find(|s| s.name == "About").unwrap();
        let ver = about.items.iter().find_map(|i| match i {
            PrefItem::Info { label: "Version", value } => Some(value.as_str()),
            _ => None,
        });
        assert_eq!(ver, Some(format!("rift v{}", crate::config::VERSION).as_str()));
        let rend = about.items.iter().find_map(|i| match i {
            PrefItem::Info { label: "Renderer", value } => Some(value.as_str()),
            _ => None,
        });
        assert_eq!(rend, Some("wgpu (GPU)"));

        // Keys section shows live overridden keymap
        let keys = p.sections.iter().find(|s| s.name == "Keys").unwrap();
        assert!(keys.items.iter().any(|i| matches!(i, PrefItem::Info { value, .. } if value == "Ctrl+Shift+8")));

        // Term section items return concrete PrefsChange events
        p.visible = true;
        p.handle_key_ex(PrefsKey::Tab); // Term
        assert_eq!(p.handle_key_ex(PrefsKey::Right), Some(PrefsChange::ColsChanged(cfg.cols + 4)));
        p.handle_key_ex(PrefsKey::Down); // Rows
        p.handle_key_ex(PrefsKey::Down); // Cursor Blink
        assert_eq!(p.handle_key_ex(PrefsKey::Enter), Some(PrefsChange::CursorBlinkChanged(true)));
        p.handle_key_ex(PrefsKey::Down); // Scrollback
        assert_eq!(p.handle_key_ex(PrefsKey::Right), Some(PrefsChange::ScrollbackChanged(26_000)));
        p.handle_key_ex(PrefsKey::Down); // Copy on Select
        assert!(matches!(p.handle_key_ex(PrefsKey::Enter), Some(PrefsChange::CopyOnSelectChanged(_))));
        p.handle_key_ex(PrefsKey::Down); // Scroll on Input
        assert_eq!(p.handle_key_ex(PrefsKey::Enter), Some(PrefsChange::ScrollOnInputChanged(false)));
        p.handle_key_ex(PrefsKey::Down); // Option as Meta
        assert_eq!(p.handle_key_ex(PrefsKey::Right), Some(PrefsChange::OptionAsMetaChanged(OptionAsMeta::Right)));
        p.handle_key_ex(PrefsKey::Down); // Shift+Enter
        assert_eq!(p.handle_key_ex(PrefsKey::Right), Some(PrefsChange::ShiftEnterChanged(ShiftEnter::CsiU)));
    }
}
