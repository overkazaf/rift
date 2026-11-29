//! Tab bar interaction: click / hover / "+" / close "×", scrollable overflow
//! chevrons, right-click tab context menu, drag-to-reorder, middle-click close,
//! inline rename (double-click), and consolidated tab activation.

use std::time::Instant;

use winit::event::KeyEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use super::mouse::MULTI_CLICK_MS;
use super::{shortcuts, App};
use crate::ui::context_menu::{self, TabMenuCmd};
use crate::ui::tabbar::{self, TabBarHit, TabBarViewport, TabEditor, TabHit};
use crate::ui::MenuAction;
use crate::window::manager::TabEvent;

/// Pixels the pointer must travel before a press becomes a tab drag.
const DRAG_THRESHOLD: usize = 6;

#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    pub from_x: usize,
    /// Where the dragged tab is now.
    pub cur: usize,
    pub active: bool,
}

#[derive(Default)]
pub struct TabUi {
    pub hover: Option<TabHit>,
    pub drag: Option<TabDrag>,
    last_click: Option<(Instant, usize)>,
    pub editor: Option<TabEditor>,
    /// Leftmost visible tab index when tabs overflow `MIN_TAB_COLS`.
    pub scroll_offset: usize,
}

impl TabUi {
    /// Index of the tab being dragged (only once the drag has started).
    pub fn dragging(&self) -> Option<usize> {
        self.drag.filter(|d| d.active).map(|d| d.cur)
    }
}

pub fn bar_viewport(app: &App) -> Option<TabBarViewport> {
    let w = app.win.window.as_ref()?.inner_size().width as usize;
    Some(tabbar::layout_scrolled(
        w,
        app.win.wm.tab_count(),
        app.tab_bar_height(),
        app.win.renderer.cell_width(),
        app.win.mui.tabs.scroll_offset,
    ))
}

fn close_w(app: &App) -> usize {
    app.win.renderer.cell_width() * 2
}

fn hit_scrolled(app: &App, x: usize) -> Option<TabBarHit> {
    let vp = bar_viewport(app)?;
    tabbar::hit_test_scrolled(&vp, x, close_w(app), app.win.wm.tab_count() > 1)
}

fn to_tab_hit(h: TabBarHit) -> Option<TabHit> {
    match h {
        TabBarHit::Tab(i) => Some(TabHit::Tab(i)),
        TabBarHit::Close(i) => Some(TabHit::Close(i)),
        TabBarHit::Plus => Some(TabHit::Plus),
        TabBarHit::ScrollLeft | TabBarHit::ScrollRight => None,
    }
}

/// Keep the active tab scrolled into the visible viewport.
pub fn ensure_active_visible(app: &mut App) {
    let Some(w) = app.win.window.as_ref().map(|w| w.inner_size().width as usize) else { return };
    app.win.mui.tabs.scroll_offset = tabbar::ensure_tab_visible(
        app.win.wm.active_tab,
        app.win.wm.tab_count(),
        w,
        app.tab_bar_height(),
        app.win.renderer.cell_width(),
        app.win.mui.tabs.scroll_offset,
    );
}

// ── Mutations that keep outside indexes consistent ──────────────────────

/// Apply pending tab-list changes to the webview's tab index and the editor.
/// Returns true when anything changed.
pub fn sync_tab_events(app: &mut App) -> bool {
    let events = app.win.wm.take_tab_events();
    if events.is_empty() {
        return false;
    }
    for ev in events {
        match ev {
            TabEvent::Closed(c) => {
                if let Some(t) = app.win.webview_tab {
                    match tabbar::remap_after_close(t, c) {
                        Some(n) => app.win.webview_tab = Some(n),
                        None => crate::network::browser::close(app),
                    }
                }
                if let Some(mut ed) = app.win.mui.tabs.editor.take() {
                    if let Some(n) = tabbar::remap_after_close(ed.idx, c) {
                        ed.idx = n;
                        app.win.mui.tabs.editor = Some(ed);
                    }
                }
            }
            TabEvent::Moved { from, to } => {
                if let Some(t) = app.win.webview_tab {
                    app.win.webview_tab = Some(tabbar::remap_after_move(t, from, to));
                }
                if let Some(ed) = app.win.mui.tabs.editor.as_mut() {
                    ed.idx = tabbar::remap_after_move(ed.idx, from, to);
                }
            }
        }
    }
    app.win.mui.tabs.hover = None;
    ensure_active_visible(app);
    shortcuts::sync_webview_for_tab(app);
    super::overlays::sync_active_context_to_tools(app);
    app.update_title();
    app.request_redraw();
    true
}

/// Consolidated tab activation entry point: clears selection & IME, resets
/// scrollbar, sends DECSET 1004 focus out/in, flushes lazy resize, ensures
/// tab visibility in the scrolled bar, syncs webview & active CWD, updates title.
pub fn activate_tab(app: &mut App, idx: usize) {
    if idx >= app.win.wm.tab_count() {
        return;
    }
    let old = app.win.wm.active_tab;
    if idx != old {
        // Leaving old tab's active pane: notify focus-out (DECSET 1004).
        if let Some(p) = app.win.wm.tabs.get_mut(old).and_then(|t| {
            let a = t.active;
            t.pane_mut(a)
        }) {
            if p.terminal.focus_reporting {
                p.write(b"\x1b[O");
            }
        }
        app.win.selection.clear();
        app.win.mui.scrollbar.reset();
        app.win.mouse_tracker.reset();
        super::overlays::clear_ime(app);
        app.win.wm.switch_tab(idx);
        // Entering new tab's active pane: notify focus-in (DECSET 1004).
        let new_pane = app.win.wm.active_pane_mut();
        if new_pane.terminal.focus_reporting {
            new_pane.write(b"\x1b[I");
        }
    }
    ensure_active_visible(app);
    shortcuts::sync_webview_for_tab(app);
    super::overlays::sync_active_context_to_tools(app);
    app.update_title();
    app.request_redraw();
}

/// User-facing close-tab policy: closes the whole tab `idx`, confirming ONLY
/// when any pane in that tab has a running foreground job, SSH session, or
/// active supervised agent (or closing the window if it is the last tab).
pub fn request_close_tab(app: &mut App, idx: usize) {
    if idx >= app.win.wm.tab_count() {
        return;
    }
    if app.win.wm.tab_count() <= 1 {
        super::window_ops::request_close(app, app.win.id, true, false);
        return;
    }
    let running = super::window_ops::tab_running_processes(&app.win.wm.tabs[idx], &app.agents);
    if running > 0 {
        crate::ui::confirm::show_close_tab(app, idx);
        app.request_redraw();
    } else {
        close_tab(app, idx);
    }
}

/// Actually close tab `idx` without re-confirming.
pub(crate) fn close_tab(app: &mut App, idx: usize) {
    if app.win.wm.tab_count() <= 1 || idx >= app.win.wm.tab_count() {
        return;
    }
    app.win.selection.clear();
    app.win.mui.scrollbar.reset();
    app.win.mouse_tracker.reset();
    super::overlays::clear_ime(app);
    app.win.wm.close_tab_at(idx);
    sync_tab_events(app);
    app.update_title();
    app.request_redraw();
}

// ── Mouse ───────────────────────────────────────────────────────────────

/// Left press inside the tab bar.
pub fn press(app: &mut App, event_loop: &ActiveEventLoop) {
    let x = app.win.cursor_x;
    match hit_scrolled(app, x) {
        Some(TabBarHit::ScrollLeft) => {
            app.win.mui.tabs.scroll_offset = app.win.mui.tabs.scroll_offset.saturating_sub(1);
        }
        Some(TabBarHit::ScrollRight) => {
            let max = app.win.wm.tab_count().saturating_sub(1);
            app.win.mui.tabs.scroll_offset = (app.win.mui.tabs.scroll_offset + 1).min(max);
        }
        Some(TabBarHit::Plus) => {
            shortcuts::handle_menu_action(app, MenuAction::NewTab, event_loop);
        }
        Some(TabBarHit::Close(i)) => request_close_tab(app, i),
        Some(TabBarHit::Tab(i)) => {
            let now = Instant::now();
            let double = matches!(
                app.win.mui.tabs.last_click,
                Some((t, j)) if j == i && now.duration_since(t).as_millis() <= MULTI_CLICK_MS
            );
            if double {
                app.win.mui.tabs.last_click = None;
                app.win.mui.tabs.drag = None;
                start_edit(app, i);
                return;
            }
            app.win.mui.tabs.last_click = Some((now, i));
            activate_tab(app, i);
            app.win.mui.tabs.drag = Some(TabDrag { from_x: x, cur: i, active: false });
        }
        None => {}
    }
    app.request_redraw();
}

/// Middle click in the tab bar closes the tab under the pointer.
pub fn middle_click(app: &mut App) {
    let x = app.win.cursor_x;
    if let Some(TabBarHit::Tab(i) | TabBarHit::Close(i)) = hit_scrolled(app, x) {
        request_close_tab(app, i);
    }
}

/// Right click in the tab bar opens the tab context menu for the hovered tab.
pub fn right_click(app: &mut App) {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    let Some(vp) = bar_viewport(app) else { return };
    let Some(idx) = tabbar::right_click_tab(&vp, x) else { return };
    let items = context_menu::build_tab_items(idx, app.win.wm.tab_count(), &app.keymap);
    app.win.tab_menu.open(x, y, items);
    app.request_redraw();
}

/// Dismiss tab context menu if open.
pub fn dismiss_tab_menu(app: &mut App) -> bool {
    if app.win.tab_menu.visible {
        app.win.tab_menu.close();
        app.request_redraw();
        true
    } else {
        false
    }
}

fn win_size(app: &App) -> (usize, usize) {
    app.win.window.as_ref().map_or((800, 600), |w| {
        let s = w.inner_size();
        (s.width as usize, s.height as usize)
    })
}

/// Left click while the tab context menu is visible.
pub fn handle_tab_menu_press(app: &mut App, event_loop: &ActiveEventLoop) -> bool {
    if !app.win.tab_menu.visible {
        return false;
    }
    let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let (ww, wh) = win_size(app);
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);
    match app.win.tab_menu.item_at(x, y, cw, ch, ww, wh) {
        Some(i) => {
            if let Some(cmd) = app.win.tab_menu.command(i) {
                app.win.tab_menu.close();
                run_tab_menu_cmd(app, cmd, event_loop);
            }
        }
        None => {
            if !app.win.tab_menu.contains(x, y, cw, ch, ww, wh) {
                app.win.tab_menu.close();
            }
        }
    }
    app.request_redraw();
    true
}

/// Cursor motion while the tab context menu is visible.
pub fn handle_tab_menu_move(app: &mut App) -> bool {
    if !app.win.tab_menu.visible {
        return false;
    }
    let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let (ww, wh) = win_size(app);
    let item = app.win.tab_menu.item_at(app.win.cursor_x, app.win.cursor_y, cw, ch, ww, wh);
    if app.win.tab_menu.hover(item) {
        app.request_redraw();
    }
    true
}

/// Keyboard navigation for the tab context menu.
pub fn handle_tab_menu_key(app: &mut App, event: &KeyEvent, event_loop: &ActiveEventLoop) -> bool {
    match &event.logical_key {
        Key::Named(NamedKey::Escape) => app.win.tab_menu.close(),
        Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::Tab) => app.win.tab_menu.move_sel(1),
        Key::Named(NamedKey::ArrowUp) => app.win.tab_menu.move_sel(-1),
        Key::Named(NamedKey::Home) => app.win.tab_menu.select_edge(false),
        Key::Named(NamedKey::End) => app.win.tab_menu.select_edge(true),
        Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
            if let Some(cmd) = app.win.tab_menu.sel.and_then(|i| app.win.tab_menu.command(i)) {
                app.win.tab_menu.close();
                run_tab_menu_cmd(app, cmd, event_loop);
            }
        }
        _ => {}
    }
    app.request_redraw();
    true
}

fn run_tab_menu_cmd(app: &mut App, cmd: TabMenuCmd, event_loop: &ActiveEventLoop) {
    match cmd {
        TabMenuCmd::Rename(idx) => start_edit(app, idx),
        TabMenuCmd::Duplicate(idx) => {
            if idx < app.win.wm.tab_count() {
                activate_tab(app, idx);
                let p = app.win.wm.active_pane();
                let (c, r) = (p.terminal.cols, p.terminal.rows);
                app.win.wm.new_tab(c, r);
                let new_idx = app.win.wm.active_tab;
                activate_tab(app, new_idx);
            }
        }
        TabMenuCmd::Close(idx) => request_close_tab(app, idx),
        TabMenuCmd::CloseOthers(keep) => {
            if keep < app.win.wm.tab_count() {
                activate_tab(app, keep);
                let mut cur_keep = keep;
                for i in (0..app.win.wm.tab_count()).rev() {
                    if i == cur_keep {
                        continue;
                    }
                    if super::window_ops::tab_running_processes(&app.win.wm.tabs[i], &app.agents) == 0 {
                        close_tab(app, i);
                        if i < cur_keep {
                            cur_keep -= 1;
                        }
                    }
                }
                activate_tab(app, cur_keep);
            }
        }
        TabMenuCmd::CloseToRight(idx) => {
            for i in ((idx + 1)..app.win.wm.tab_count()).rev() {
                if super::window_ops::tab_running_processes(&app.win.wm.tabs[i], &app.agents) == 0 {
                    close_tab(app, i);
                }
            }
            ensure_active_visible(app);
        }
        TabMenuCmd::MoveToNewWindow(idx) => {
            if app.win.wm.tab_count() <= 1 || idx >= app.win.wm.tab_count() {
                return;
            }
            let cwd = app.win.wm.tabs[idx].active_pane().terminal.cwd.clone();
            super::window_ops::open_window(
                app,
                event_loop,
                super::window_ops::OpenSpec { cwd, ..Default::default() },
            );
            close_tab(app, idx);
        }
    }
    app.request_redraw();
}

/// Pointer motion: hover tracking and drag-reorder. Returns true while a
/// tab press is in progress (the motion belongs to the tab bar).
pub fn on_cursor_moved(app: &mut App) -> bool {
    let (x, y) = (app.win.cursor_x, app.win.cursor_y);

    if let Some(mut d) = app.win.mui.tabs.drag {
        if !d.active && x.abs_diff(d.from_x) >= DRAG_THRESHOLD {
            d.active = true;
        }
        if d.active {
            if let Some(vp) = bar_viewport(app) {
                let target = vp
                    .tabs
                    .iter()
                    .find(|&&(_, (a, b))| x >= a && x < b)
                    .map(|&(idx, _)| idx)
                    .unwrap_or_else(|| {
                        if let Some(&(first, (a, _))) = vp.tabs.first() {
                            if x < a { return first; }
                        }
                        vp.tabs.last().map_or(d.cur, |&(last, _)| last)
                    });
                if target != d.cur && app.win.wm.move_tab(d.cur, target) {
                    d.cur = target;
                    sync_tab_events(app);
                }
            }
            app.win.mui.tabs.hover = Some(TabHit::Tab(d.cur));
            app.request_redraw();
        }
        app.win.mui.tabs.drag = Some(d);
        return true;
    }

    let new = if y < app.tab_bar_height() {
        hit_scrolled(app, x).and_then(to_tab_hit)
    } else {
        None
    };
    if new != app.win.mui.tabs.hover {
        app.win.mui.tabs.hover = new;
        app.request_redraw();
    }
    false
}

/// Left button released: ends a tab drag. True when one was in progress.
pub fn end_drag(app: &mut App) -> bool {
    let was = app.win.mui.tabs.drag.take().is_some();
    if was {
        app.request_redraw();
    }
    was
}

// ── Rename ──────────────────────────────────────────────────────────────

pub fn start_edit(app: &mut App, idx: usize) {
    let Some(tab) = app.win.wm.tabs.get(idx) else { return };
    app.win.mui.tabs.editor = Some(TabEditor::new(idx, &tab.title));
    if let (Some(vp), Some(w)) = (bar_viewport(app), app.win.window.as_ref()) {
        if let Some(&(_, slot)) = vp.tabs.iter().find(|&&(i, _)| i == idx) {
            let (x, y, fw, fh) = tabbar::editor_rect(slot, app.tab_bar_height());
            app.win.ime_area = None;
            w.set_ime_cursor_area(
                winit::dpi::PhysicalPosition::new(x as i32, y as i32),
                winit::dpi::PhysicalSize::new(fw.max(1) as u32, fh.max(1) as u32),
            );
        }
    }
    app.request_redraw();
}

pub fn commit_edit(app: &mut App) {
    if let Some(ed) = app.win.mui.tabs.editor.take() {
        app.win.wm.rename_tab(ed.idx, &ed.text);
        super::overlays::clear_ime(app);
        app.update_title();
        app.request_redraw();
    }
}

pub fn cancel_edit(app: &mut App) {
    if app.win.mui.tabs.editor.take().is_some() {
        super::overlays::clear_ime(app);
        app.request_redraw();
    }
}

/// A press that is not on the editor's own field commits the rename.
pub fn press_outside_editor(app: &mut App) {
    let Some(ed) = &app.win.mui.tabs.editor else { return };
    let inside = bar_viewport(app)
        .and_then(|vp| vp.tabs.iter().find(|&&(i, _)| i == ed.idx).map(|&(_, slot)| slot))
        .map_or(false, |slot| {
            let (x, y, w, h) = tabbar::editor_rect(slot, app.tab_bar_height());
            let (px, py) = (app.win.cursor_x, app.win.cursor_y);
            px >= x && px < x + w && py >= y && py < y + h
        });
    if !inside {
        commit_edit(app);
    }
}

/// Insert committed IME text into the rename field. False when not editing.
pub fn insert_text(app: &mut App, text: &str) -> bool {
    match app.win.mui.tabs.editor.as_mut() {
        Some(ed) => {
            ed.insert_str(text);
            app.request_redraw();
            true
        }
        None => false,
    }
}

/// Key handling while renaming (consumes every key).
pub fn handle_key(app: &mut App, event: &KeyEvent) -> bool {
    let m = app.win.modifiers;
    let Some(ed) = app.win.mui.tabs.editor.as_mut() else { return false };
    match &event.logical_key {
        Key::Named(NamedKey::Enter) => {
            commit_edit(app);
            return true;
        }
        Key::Named(NamedKey::Escape) => {
            cancel_edit(app);
            return true;
        }
        Key::Named(NamedKey::Backspace) => ed.backspace(),
        Key::Named(NamedKey::Delete) => ed.delete(),
        Key::Named(NamedKey::ArrowLeft) => ed.left(),
        Key::Named(NamedKey::ArrowRight) => ed.right(),
        Key::Named(NamedKey::Home) => ed.home(),
        Key::Named(NamedKey::End) => ed.end(),
        Key::Named(NamedKey::Space) if !m.super_key() && !m.control_key() => ed.insert_str(" "),
        Key::Character(s) if m.super_key() => match s.to_ascii_lowercase().as_str() {
            "v" => {
                if let Some(text) = crate::window::selection::paste_from_clipboard() {
                    ed.insert_str(&crate::window::selection::sanitize_paste(text.lines().next().unwrap_or(""), false));
                }
            }
            "a" => ed.select_all(),
            "c" => crate::window::selection::copy_to_clipboard(&ed.text),
            "x" => {
                crate::window::selection::copy_to_clipboard(&ed.text);
                ed.select_all();
                ed.backspace();
            }
            _ => {}
        },
        Key::Character(s) if !m.control_key() => ed.insert_str(s),
        _ => {}
    }
    app.request_redraw();
    true
}
