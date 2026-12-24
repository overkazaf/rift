use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::WindowAttributes;

use crate::ui::menubar::MenuBarEvent;
use crate::ui::toast::ToastSeverity;
use crate::window::Pane;

use super::App;
use super::shortcuts;

// ── Window creation ──

/// Attributes shared by every window.
pub fn window_attributes() -> WindowAttributes {
    WindowAttributes::default()
        .with_title("rift")
        .with_transparent(true)
        .with_inner_size(winit::dpi::LogicalSize::new(800.0, 600.0))
}

/// A renderer configured from `config` (one per window: each has its own
/// font atlas, damage tracking and GPU text state).
pub fn build_renderer(config: &crate::config::Config) -> crate::renderer::Renderer {
    let font_path = crate::config::resolve_font_path(config);
    let mut renderer = crate::renderer::Renderer::new(&font_path, config.font_size, config.theme.clone());
    renderer.set_bold_is_bright(config.bold_is_bright);
    renderer.opacity = config.opacity;
    renderer.shader.set_intensity(config.effect_intensity);
    renderer.shader.set_effect(config.effect);
    renderer
}

pub fn on_resumed(app: &mut App, event_loop: &ActiveEventLoop) {
    // The first window (id 0) exists once it has an OS window.
    if app.windows.os_of(0).is_some() { return; }

    let first_geometry = app.first_geometry.take();
    let mut attrs = window_attributes();
    let mut logical_size = None;
    if let Some(g) = first_geometry {
        logical_size = Some((g.w, g.h));
        attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(g.w as f64, g.h as f64));
        let monitors: Vec<_> = event_loop.available_monitors().map(|m| {
            let s = m.scale_factor();
            let (p, z) = (m.position().to_logical::<f64>(s), m.size().to_logical::<f64>(s));
            (p.x as i32, p.y as i32, z.width as u32, z.height as u32)
        }).collect();
        if super::window_ops::geometry_visible(&g, &monitors) {
            attrs = attrs.with_position(winit::dpi::LogicalPosition::new(g.x as f64, g.y as f64));
        }
    }
    let window = Arc::new(event_loop.create_window(attrs).unwrap());
    app.windows.bind(0, window.id());
    app.activate(0);
    app.menubar.init_for_nsapp();
    attach_window(app, window, logical_size);

    // Further windows of the restored session.
    let pending = std::mem::take(&mut app.pending_windows);
    for ws in pending {
        super::window_ops::open_window(app, event_loop, super::window_ops::OpenSpec::from_session(ws));
    }
    app.activate(0);
    if let Some(id) = app.restore_focus.take().and_then(|i| app.windows.ids().get(i).copied()) {
        app.focus_window(id);
    }
}

/// Wire an OS window into the ACTIVE window state: IME, icon, transparency,
/// font for the display's scale factor, GPU pipeline (preferred) or softbuffer
/// surface (CPU fallback only). `logical_size` overrides the cols x rows based size.
pub fn attach_window(app: &mut App, window: Arc<winit::window::Window>, logical_size: Option<(u32, u32)>) {
    // Enable IME (Pinyin, Kana, Hangul ...) so composed text arrives as Ime events.
    window.set_ime_allowed(true);

    // Set window icon (embedded at compile time)
    {
        let icon_bytes = include_bytes!("../../assets/icon.png");
        if let Some(icon) = load_icon_from_png(icon_bytes) {
            window.set_window_icon(Some(icon));
        }
    }

    // Native macOS window transparency
    if app.config.opacity < 0.99 {
        log::info!("Window opacity: {:.0}%", app.config.opacity * 100.0);
        #[cfg(target_os = "macos")]
        crate::platform::macos::apply_transparency(&window, app.config.opacity as f64);
    }
    let scale_factor = window.scale_factor();
    app.win.scale_factor = scale_factor;
    app.win.renderer.set_scale_factor(scale_factor as f32);
    app.win.renderer.set_cursor_blink(app.win.cursor_blink);
    app.win.renderer.set_window_focused(app.win.window_focused);
    app.win.renderer.set_secret_mask(app.secret_mask.enabled);
    app.win.renderer.tab_bar_pad = (16.0 * scale_factor).round() as usize;
    log::info!("Display scale_factor: {scale_factor}");

    // Avoid redundant double FontManager::new when scale_factor == 1.0
    let physical_font_size = app.win.active_font_size * scale_factor as f32;
    let font_path = crate::config::resolve_font_path(&app.config);
    app.win.renderer.reinit_font_if_needed(&font_path, physical_font_size);

    let (pw, ph) = match logical_size {
        Some((w, h)) => (w as f64, h as f64),
        None => {
            let cw = app.win.renderer.cell_width() as f64 / scale_factor;
            let ch = app.win.renderer.cell_height() as f64 / scale_factor;
            let tab_bar_logical = app.tab_bar_height() as f64 / scale_factor;
            // `cols` x `rows` cells plus the window padding on both sides.
            let (pad_x, pad_y) = (app.config.window_padding_x as f64, app.config.window_padding_y as f64);
            (app.config.cols as f64 * cw + 2.0 * pad_x, app.config.rows as f64 * ch + tab_bar_logical + 2.0 * pad_y)
        }
    };

    let applied = window.request_inner_size(winit::dpi::LogicalSize::new(pw, ph));

    // GPU-first: try initializing wgpu before allocating any softbuffer surface.
    #[cfg(feature = "gpu")]
    init_gpu(app, &window);
    #[cfg(not(feature = "gpu"))]
    if app.config.renderer == crate::config::RendererMode::Gpu {
        log::warn!("renderer = \"gpu\" but this build has no GPU support (cargo build --features gpu); using the CPU renderer");
    }

    // Only allocate softbuffer Context/Surface when GPU pipeline is absent!
    if app.gpu_pipeline_absent() {
        let context = softbuffer::Context::new(window.clone()).unwrap();
        let surface = softbuffer::Surface::new(&context, window.clone()).unwrap();
        app.win.context = Some(context);
        app.win.surface = Some(surface);
    }

    #[cfg(feature = "gpu")]
    let gpu_text = app.win.renderer.gpu_text_active();
    #[cfg(not(feature = "gpu"))]
    let gpu_text = false;
    app.win.renderer.set_ligatures(app.config.font_ligatures.unwrap_or(gpu_text));

    app.menubar.set_gpu_effects(app.win.renderer.shader.gpu_active());

    app.win.occluded = false;
    app.win.sched.clear_unavailable_backoff();
    let sz = applied.unwrap_or_else(|| window.inner_size());
    window.request_redraw();
    app.win.window = Some(window);
    handle_resize(app, sz.width, sz.height);
}

// ── Redraw ──

/// True while the startup splash should be on screen.
pub fn startup_active(app: &App) -> bool {
    app.config.startup_animation
        && !app.startup_skipped
        && app.startup_time.elapsed().as_secs_f32() < crate::ui::splash::SPLASH_SECS
}

/// True when any software-drawn overlay, chrome decoration, dock, toast, or
/// inline IME composition is active above the base terminal + tab-bar layer.
/// When `false` (and `ui_had_extras` is also `false`), the GPU path can update
/// only terminal instances with zero CPU buffer touch / upload.
#[cfg(feature = "gpu")]
fn has_dynamic_ui(
    app: &App,
    global_ui: bool,
    agents_dock_rect: &Option<crate::ui::kit::Rect>,
    blayout: &Option<crate::network::browser::chrome::BrowserLayout>,
) -> bool {
    if super::overlays::any_modal_open(app) {
        return true;
    }
    if app.win.mui.menu.visible
        || app.win.tab_menu.visible
        || app.win.mui.tabs.editor.is_some()
        || app.win.autocomplete.visible
        || app.win.blocks_ui.toasts.is_visible()
        || app.win.blocks_ui.hover.is_some()
        || app.win.blocks_ui.selected.is_some()
        || app.win.chat.visible
        || blayout.is_some()
        || app.win.hud_visible
        || agents_dock_rect.is_some()
        || !app.agents.sessions().is_empty()
        || app.win.error_notif.visible
        || app.win.teaching.enabled
        || app.win.ssh_connecting.is_some()
        || !app.win.ime_preedit.is_empty()
        || !app.win.hovered_files.is_empty()
        || app.win.inline_ai.popover.is_some()
        || app.win.inline_ai.fix.current.is_some()
        || !matches!(app.win.inline_ai.nl, crate::ai::inline::NlState::Idle)
        || app.win.inline_ai.active_toast().is_some()
        || !app.review.chips.is_empty()
        || app.review.next_deadline().is_some()
    {
        return true;
    }
    if global_ui
        && (app.agents_rt.progress_label().is_some()
            || app.workflows.progress_label().is_some()
            || crate::workflow::countdown_active(app))
    {
        return true;
    }
    // Command blocks (OSC 133) paint gutter bars / chips onto the UI buffer.
    app.win.wm.active_tab().panes().iter().any(|p| {
        !p.terminal.is_alt_screen() && p.terminal.blocks.osc_seen() && p.terminal.blocks.block_count() > 0
    })
}

/// True when UI overlays, popovers, docks, special modes, or drag-drop chrome
/// need immediate rendering even if a terminal pane is mid-DEC-2026 sync.
fn ui_bypasses_sync_hold(app: &App) -> bool {
    startup_active(app)
        || super::overlays::any_modal_open(app)
        || app.win.tutorial.playing()
        || app.win.timewarp_browser.active
        || app.win.mui.menu.visible
        || app.win.tab_menu.visible
        || app.win.mui.tabs.editor.is_some()
        || app.win.inline_ai.popover.is_some()
        || app.win.autocomplete.visible
        || app.win.chat.visible
        || app.browser_visible()
        || app.win.agents_ui.visible
        || !app.win.ime_preedit.is_empty()
        || !app.win.hovered_files.is_empty()
}

pub fn redraw(app: &mut App) {
    if app.win.occluded {
        app.win.renderer.mark_ui_dirty();
        app.win.needs_render = true;
        return;
    }

    // DEC 2026 synchronized output: only hold the whole frame when a single
    // terminal pane is syncing with no UI overlays/docks or other splits active
    // (never freeze UI overlays or sibling split panes for 150 ms).
    if app.win.wm.active_tab().pane_count() == 1
        && app.win.wm.active_pane().terminal.sync_pending()
        && !ui_bypasses_sync_hold(app)
    {
        app.win.sched.redraw_pending = true;
        return;
    }
    let Some(window) = app.win.window.clone() else { return };
    let size = window.inner_size();
    let (width, height) = (size.width, size.height);
    if width == 0 || height == 0 {
        return;
    }

    let global_ui = app.is_focused_window();
    let agents_dock_rect = crate::agents::runtime::current_dock_rect(app);
    let (geo_w, geo_h) = (width as usize, height as usize);
    let content_area = app.content_area_for(geo_w, geo_h);
    let blayout = app.browser_visible().then(|| app.browser_geometry_for(geo_w, geo_h));
    let splash = startup_active(app);
    let tbh = app.tab_bar_height();
    let hud_h = if app.win.hud_visible { app.win.renderer.cell_height() * 3 + 20 } else { 0 };

    app.win.renderer.tab_scroll = app.win.mui.tabs.scroll_offset;
    app.win.renderer.tab_bar_pad = (16.0 * app.win.scale_factor).round() as usize;
    app.win.renderer.set_scale_factor(app.win.scale_factor as f32);
    app.win.renderer.set_cursor_blink(app.win.cursor_blink);
    app.win.renderer.set_window_focused(app.win.window_focused);
    app.win.renderer.set_tab_bar_hover(app.win.mui.tabs.bar_hover);
    app.win.renderer.set_secret_mask(app.secret_mask.enabled);

    let cmd_held = app.win.modifiers.super_key();
    let split_ui = crate::renderer::SplitUiState {
        hover_pane: app.win.hover_pane,
        hover_border: app.win.hover_border,
        dragging_border: app.win.dragging_border,
        zoomed: app.win.wm.active_tab().is_zoomed(),
    };
    app.win.renderer.set_selection(
        app.win.wm.active_tab().active,
        Some(&app.win.selection),
        app.win.window_focused,
    );
    #[cfg(feature = "gpu")]
    let gpu_text_frame = app.win.renderer.gpu_text_active();
    let (hl_pane, hl_rects) =
        search_highlights(&app.win.wm, &app.win.search, &app.win.renderer, content_area);
    app.win.renderer.set_highlights(hl_pane, hl_rects);
    app.win.renderer.link_hover = app.win.link_hover;
    app.win.renderer.chrome = app.win.mui.chrome(Instant::now());
    app.win.renderer.chrome.mcp_clients = app.mcp.clients().min(u16::MAX as usize) as u16;

    // ── GPU-First Path (Zero Softbuffer, Zero-Upload on Terminal-Only Frames) ──
    #[cfg(feature = "gpu")]
    if app.win.gpu_pipeline.is_some() {
        use crate::renderer::gpu::PresentOutcome;

        let effect = app.win.renderer.active_effect();
        let time = app.win.renderer.start_time.elapsed().as_secs_f32();
        let opacity = if cfg!(target_os = "macos") { 1.0 } else { app.win.renderer.opacity };

        let special_mode = splash || app.win.tutorial.playing() || app.win.timewarp_browser.active;
        let dyn_ui = !special_mode && has_dynamic_ui(app, global_ui, &agents_dock_rect, &blayout);
        let ui_valid = app.win.gpu_pipeline.as_ref().is_some_and(|g| g.ui_valid_for(width, height));

        // Fast path: terminal-only frame -> 0 bytes CPU UI copy, 0 bytes GPU UI upload!
        if !special_mode && gpu_text_frame && ui_valid && !dyn_ui && !app.win.ui_had_extras && !app.win.renderer.ui_dirty() {
            super::ime::update_cursor_area(&app.win.wm, &app.win.renderer, &window, &mut app.win.ime_area, content_area);
            let need_ui = app.win.renderer.render_terminal_only(&app.win.wm, content_area, width, height, cmd_held, split_ui);
            if !need_ui {
                let t_present = Instant::now();
                let outcome = match app.win.gpu_pipeline.as_mut() {
                    Some(gpu) => {
                        let out = gpu.render_scene_status(
                            app.win.renderer.gpu.as_deref_mut(),
                            None,
                            true,
                            width,
                            height,
                            effect,
                            time,
                            opacity,
                        );
                        if out == PresentOutcome::Presented {
                            let st = gpu.last;
                            app.win.renderer.prof_add(crate::renderer::Phase::GpuInst, st.t_inst);
                            app.win.renderer.prof_add(crate::renderer::Phase::GpuUi, st.t_ui);
                        }
                        out
                    }
                    None => PresentOutcome::Unavailable,
                };
                match outcome {
                    PresentOutcome::Presented => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.needs_render = false;
                        if app.win.renderer.take_redraw_request() {
                            window.request_redraw();
                        }
                        finish_frame(app, t_present);
                    }
                    PresentOutcome::Reconfigured => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        window.request_redraw();
                    }
                    PresentOutcome::Unavailable => {
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        app.win.sched.note_unavailable(Instant::now());
                    }
                }
                return;
            }
        }

        // Reusable CPU UI buffer (never touches softbuffer!).
        let need_len = geo_w * geo_h;
        let mut ui_buf = std::mem::take(&mut app.win.ui_buf);
        if ui_buf.len() != need_len {
            ui_buf.resize(need_len, 0);
        }

        let frame_kind = paint_frame_into_buffer(
            app,
            &window,
            &mut ui_buf,
            width,
            height,
            splash,
            global_ui,
            agents_dock_rect,
            content_area,
            &blayout,
            tbh,
            hud_h,
            cmd_held,
            split_ui,
            gpu_text_frame,
        );

        let t_present = Instant::now();
        match frame_kind {
            FrameKind::Opaque => {
                let outcome = match app.win.gpu_pipeline.as_mut() {
                    Some(gpu) => gpu.render_frame_status(&ui_buf, width, height, effect, time),
                    None => PresentOutcome::Unavailable,
                };
                app.win.ui_buf = ui_buf;
                app.win.ui_had_extras = true;
                match outcome {
                    PresentOutcome::Presented => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.needs_render = false;
                        if splash {
                            window.request_redraw();
                        }
                    }
                    PresentOutcome::Reconfigured => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        window.request_redraw();
                    }
                    PresentOutcome::Unavailable => {
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        app.win.sched.note_unavailable(Instant::now());
                    }
                }
                return;
            }
            FrameKind::Normal => {
                let outcome = match app.win.gpu_pipeline.as_mut() {
                    Some(gpu) => {
                        let out = gpu.render_scene_status(
                            if gpu_text_frame { app.win.renderer.gpu.as_deref_mut() } else { None },
                            Some(&ui_buf),
                            gpu_text_frame,
                            width,
                            height,
                            effect,
                            time,
                            opacity,
                        );
                        if out == PresentOutcome::Presented {
                            let st = gpu.last;
                            app.win.renderer.prof_add(crate::renderer::Phase::GpuInst, st.t_inst);
                            app.win.renderer.prof_add(crate::renderer::Phase::GpuUi, st.t_ui);
                        }
                        out
                    }
                    None => PresentOutcome::Unavailable,
                };
                app.win.ui_buf = ui_buf;
                match outcome {
                    PresentOutcome::Presented => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.ui_had_extras = dyn_ui;
                        app.win.needs_render = false;
                        if app.win.renderer.take_redraw_request() {
                            window.request_redraw();
                        }
                        finish_frame(app, t_present);
                    }
                    PresentOutcome::Reconfigured => {
                        app.win.sched.clear_unavailable_backoff();
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        window.request_redraw();
                    }
                    PresentOutcome::Unavailable => {
                        // Surface temporarily unavailable (Timeout/Occluded): keep UI dirty
                        // and back off via `window_tick` / `Occluded(false)` instead of
                        // tight-looping `window.request_redraw()` inside `RedrawRequested`.
                        app.win.renderer.mark_ui_dirty();
                        app.win.needs_render = true;
                        app.win.sched.note_unavailable(Instant::now());
                    }
                }
                return;
            }
        }
    }

    // ── Softbuffer CPU Fallback Path ──
    let (Some(nz_w), Some(nz_h)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
        return;
    };
    let mut surface = match app.win.surface.take() {
        Some(s) => s,
        None => return,
    };
    if let Err(e) = surface.resize(nz_w, nz_h) {
        log::warn!("Surface resize failed: {e}");
        app.win.surface = Some(surface);
        return;
    }
    let Ok(mut buffer) = surface.buffer_mut() else {
        log::warn!("Surface buffer_mut failed, skipping frame");
        app.win.surface = Some(surface);
        app.win.needs_render = true;
        app.win.sched.note_unavailable(Instant::now());
        return;
    };

    let frame_kind = paint_frame_into_buffer(
        app,
        &window,
        &mut buffer,
        width,
        height,
        splash,
        global_ui,
        agents_dock_rect,
        content_area,
        &blayout,
        tbh,
        hud_h,
        cmd_held,
        split_ui,
        false,
    );

    // Pixel-level opacity fallback (non-macOS CPU path only).
    #[cfg(not(target_os = "macos"))]
    if matches!(frame_kind, FrameKind::Normal) && app.win.renderer.opacity < 0.99 {
        let alpha = (app.win.renderer.opacity * 255.0) as u32;
        for px in buffer.iter_mut() {
            let r = ((*px >> 16) & 0xff) * alpha / 255;
            let g = ((*px >> 8) & 0xff) * alpha / 255;
            let b = (*px & 0xff) * alpha / 255;
            *px = (r << 16) | (g << 8) | b;
        }
    }

    let t_present = Instant::now();
    if let Err(e) = buffer.present() {
        log::warn!("softbuffer present failed: {e}");
    }
    app.win.surface = Some(surface);
    app.win.sched.clear_unavailable_backoff();
    app.win.needs_render = false;
    match frame_kind {
        FrameKind::Opaque => {
            if splash {
                window.request_redraw();
            }
        }
        FrameKind::Normal => finish_frame(app, t_present),
    }
}

enum FrameKind {
    Opaque,
    Normal,
}

#[allow(clippy::too_many_arguments)]
fn paint_frame_into_buffer(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    splash: bool,
    global_ui: bool,
    agents_dock_rect: Option<crate::ui::kit::Rect>,
    content_area: crate::window::PaneRect,
    blayout: &Option<crate::network::browser::chrome::BrowserLayout>,
    tbh: usize,
    hud_h: usize,
    cmd_held: bool,
    split_ui: crate::renderer::SplitUiState,
    gpu_text_frame: bool,
) -> FrameKind {
    // Clear only this window's review chip hitboxes so redrawing Window B (or
    // entering splash/tutorial/timewarp) never wipes Window A's chip rects.
    app.review.clear_window_chips(app.win.id);

    // Startup splash (<= 1.2s, skippable, `startup_animation = false` disables)
    if splash {
        let t = app.startup_time.elapsed().as_secs_f32();
        let (cw, ch) = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
        let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, cw, ch);
        let secondary = app.win.renderer.theme.palette[6];
        let footer = format!(
            "v{}  |  by {}  |  ko-fi.com/john5555555555",
            crate::config::VERSION, crate::config::AUTHOR
        );
        let mut cx = crate::ui::kit::Ctx::new(buffer, width as usize, height as usize, &mut app.win.renderer.font, &tk);
        crate::ui::splash::draw(&mut cx, t, secondary, &footer);
        return FrameKind::Opaque;
    }

    // Tutorial player (Help > Tutorials)
    if app.win.tutorial.playing() {
        let cell = (app.win.renderer.cell_width(), app.win.renderer.cell_height());
        app.win.tutorial.start_pending(cell);
        app.win.tutorial.tick(Instant::now());
    }
    if let Some(player) = app.win.tutorial.player.as_mut() {
        crate::tools::tutorial::view::draw_player(player, buffer, width as usize, height as usize, &mut app.win.renderer, &app.keymap);
        return FrameKind::Opaque;
    }

    // TimeWarp mode: render snapshot instead of live terminal
    if app.win.timewarp_browser.active {
        let bg = crate::ui::pack(app.win.renderer.theme.bg.0, app.win.renderer.theme.bg.1, app.win.renderer.theme.bg.2);
        buffer.fill(bg);
        if let Some((grid, crow, ccol, age)) = app.win.timewarp.get(app.win.timewarp_browser.position) {
            app.win.renderer.render_snapshot(grid, crow, ccol, buffer, width as usize, height as usize, (content_area.x, content_area.y.max(tbh)));

            let ch = app.win.renderer.cell_height();
            let pos = app.win.timewarp_browser.position;
            let total = app.win.timewarp.snapshot_count();
            let age_secs = age.as_secs_f32();
            let status = format!(
                " [TIME WARP]  Frame {}/{} | {:.1}s ago | \u{2190}\u{2192} navigate | Shift+Arrow x10 | Esc exit ",
                total - pos, total, age_secs
            );
            let bar_y = (height as usize).saturating_sub(ch + 8);
            let bar_bg = crate::ui::pack(40, 20, 60);
            for y in bar_y..height as usize {
                let off = y * width as usize;
                let end = (off + width as usize).min(buffer.len());
                if off < buffer.len() { buffer[off..end].fill(bar_bg); }
            }
            crate::ui::render_text(
                buffer, width as usize, &mut app.win.renderer.font,
                &status, 8, bar_y + 4, (200, 160, 255),
            );
        }
        return FrameKind::Opaque;
    }

    // Normal mode: Terminal content + tab bar
    app.win.renderer.render_tabbed_with_cmd(&app.win.wm, content_area, buffer, width, height, cmd_held, &app.win.blocks, split_ui);
    // Command-block chrome (gutter bars, chips, toolbar) on the output buffer
    crate::blocks_ui::draw::draw(&app.win.wm, &mut app.win.renderer, &app.win.blocks_ui, buffer, width, height, content_area);
    // Change Review chips at each pane's bottom-right.
    let review_key = app.keymap.display(super::keymap::Action::ReviewChanges);
    let review_key = if review_key == "(unbound)" { String::new() } else { review_key };
    app.review.draw_chips(
        &app.win.wm, &mut app.win.renderer.font, &app.win.renderer.theme,
        buffer, width as usize, height as usize, content_area, &review_key, global_ui,
    );
    // Agent Mission Control: dock, tab badges, amber borders for waiting agents.
    {
        let dock_composing = app.win.agents_ui.composing();
        crate::agents::runtime::draw(
            &app.agents, &mut app.win.agents_ui, &app.win.wm, &mut app.win.renderer, buffer,
            width as usize, height as usize, content_area, agents_dock_rect, Instant::now(),
            if dock_composing { app.win.ime_preedit.as_str() } else { "" },
        );
    }
    let t_overlays = Instant::now();

    // IME: position OS candidate window & draw inline preedit text when terminal owns focus.
    let ime_owned_by_ui = super::overlays::any_modal_open(app)
        || app.win.mui.tabs.editor.is_some()
        || app.win.inline_ai.popover.is_some()
        || app.win.browser.editing
        || app.win.chat.focused
        || app.win.agents_ui.composing()
        || app.win.search.visible
        || app.win.command_palette.visible
        || app.win.ssh_dialog.visible
        || app.win.webview_dialog.visible
        || app.win.regex_playground.visible
        || app.win.history.visible
        || (global_ui && app.workflows.ui.text_input_active());
    if !ime_owned_by_ui {
        super::ime::update_cursor_area(&app.win.wm, &app.win.renderer, window, &mut app.win.ime_area, content_area);
        super::ime::render_preedit(
            &app.win.wm,
            &mut app.win.renderer,
            &app.win.ime_preedit,
            app.win.ime_preedit_cursor,
            buffer,
            width as usize,
            height as usize,
            content_area,
        );
    }

    // Inline AI: Cmd+K popover, suggestion / hint bars, toast
    let any_modal = super::overlays::any_modal_open(app);
    crate::ai::inline::draw(&app.win.wm, &mut app.win.renderer, &mut app.win.inline_ai, buffer, width as usize, height as usize, content_area, &app.win.ime_preedit);
    if !any_modal {
        if let Some(r) = app.win.inline_ai.ime_hint() {
            super::ime::set_cursor_area(window, &mut app.win.ime_area, (r.x, r.y, r.w, r.h));
        }
        if app.win.agents_ui.composing() {
            if let Some(r) = app.win.agents_ui.ime_rect {
                super::ime::set_cursor_area(window, &mut app.win.ime_area, (r.x, r.y, r.w, r.h));
            }
        }
    }

    // Search match highlights (CPU path — O(log M) binary search via visible_matches)
    if app.win.search.visible && !app.win.search.matches.is_empty() && !gpu_text_frame {
        let cw = app.win.renderer.cell_width();
        let ch = app.win.renderer.cell_height();
        let w = width as usize;
        let terminal = &app.win.wm.active_pane().terminal;
        let accent = app.win.renderer.theme.cursor;
        let row_abs = crate::blocks_ui::view::view_abs_rows(terminal);
        if let Some((min_abs, max_abs)) = visible_abs_bounds(&row_abs) {
            let pane_rect = app.win.wm.pane_layouts(content_area)
                .into_iter()
                .find(|(_, _, active)| *active)
                .map(|(_, r, _)| r)
                .unwrap_or(content_area);
            let max_col = pane_rect.width / cw.max(1);
            let (base_idx, vis_matches) = app.win.search.visible_matches(min_abs, max_abs);

            for (offset, m) in vis_matches.iter().enumerate() {
                let i = base_idx + offset;
                let Some(screen_row) = row_abs.iter().position(|r| *r == Some(m.row)) else { continue };
                let y0 = pane_rect.y + screen_row * ch;
                if y0 + ch > pane_rect.y + pane_rect.height { continue; }
                let is_current = i == app.win.search.current_match;

                for col in m.col_start..m.col_end.min(max_col) {
                    let x0 = pane_rect.x + col * cw;
                    let (hr, hg, hb) = if is_current { accent } else { crate::ui::dim(accent, 0.3) };
                    let alpha: u32 = if is_current { 120 } else { 60 };
                    let inv = 255 - alpha;
                    for cy in 0..ch {
                        for cx in 0..cw {
                            let idx = (y0 + cy) * w + x0 + cx;
                            if idx < buffer.len() {
                                let px = buffer[idx];
                                let r = ((px >> 16) & 0xff) * inv / 255 + hr as u32 * alpha / 255;
                                let g = ((px >> 8) & 0xff) * inv / 255 + hg as u32 * alpha / 255;
                                let b = (px & 0xff) * inv / 255 + hb as u32 * alpha / 255;
                                buffer[idx] = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
                            }
                        }
                    }
                }
            }
        }
    }

    // HUD — cyberpunk dashboard at bottom
    if app.win.hud_visible {
        let ch = app.win.renderer.cell_height();
        let bar_h = ch * 3 + 20;
        let h = height as usize;
        if h > bar_h + 4 {
            let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.cell_width(), ch);
            let mut cx = crate::ui::kit::Ctx::new(buffer, width as usize, h, &mut app.win.renderer.font, &tk);
            crate::tools::hud::draw(&mut cx, &app.win.hud, h - bar_h, bar_h);
        }
    }

    // Docked AI chat sidebar
    if let Some(area) = app.win.chat.dock_rect(width as usize, height as usize, tbh, hud_h) {
        app.win.chat.render(
            buffer, width as usize, height as usize,
            &mut app.win.renderer.font, &app.win.renderer.theme,
            area, &app.win.advisor, &app.win.ime_preedit,
        );
        if app.win.chat.focused && !any_modal {
            if let Some((x, y, w, h)) = app.win.chat.take_ime_area() {
                super::ime::set_cursor_area(window, &mut app.win.ime_area, (x as usize, y as usize, w as usize, h as usize));
            }
        }
    }

    // Browser chrome (toolbar, divider) drawn above the native WebView's area
    if let (Some(layout), Some(wv)) = (blayout, &app.win.webview) {
        crate::network::browser::render(
            buffer, width as usize, height as usize, layout, &mut app.win.browser, wv,
            app.win.webview_maximized, &mut app.win.renderer.font, &app.win.renderer.theme,
        );
        if app.win.browser.editing && !any_modal {
            let cw = app.win.renderer.cell_width().max(1);
            let ch = app.win.renderer.cell_height().max(1);
            let (tx, ty) = layout.field_text_origin(cw);
            let field_clip_x = layout.field.x.saturating_add(4);
            let field_clip_w = layout.field.w.saturating_sub(8);
            let cur_cols: usize = {
                use unicode_width::UnicodeWidthChar;
                app.win
                    .browser
                    .field
                    .chars()
                    .iter()
                    .take(app.win.browser.field.cursor())
                    .map(|c| c.width().unwrap_or(0))
                    .sum()
            };
            let caret_x = tx.saturating_add(cur_cols * cw).min(field_clip_x + field_clip_w.saturating_sub(cw));
            let area = if !app.win.ime_preedit.is_empty() {
                super::ime::render_preedit_clipped(
                    &mut app.win.renderer,
                    &app.win.ime_preedit,
                    app.win.ime_preedit_cursor,
                    buffer,
                    width as usize,
                    height as usize,
                    field_clip_x,
                    field_clip_w,
                    caret_x,
                    ty,
                )
                .unwrap_or((caret_x, ty, cw, ch))
            } else {
                (caret_x, ty, cw, ch)
            };
            super::ime::set_cursor_area(window, &mut app.win.ime_area, area);
        }
    }

    // ── Layer 2: Transient popovers & non-modal terminal overlays ──
    if app.win.autocomplete.visible {
        if let Some((_, cx, cy, _, _)) =
            super::ime::visible_cursor_cell_rect(&app.win.wm, &app.win.renderer, content_area)
        {
            app.win.autocomplete.render(
                buffer, width as usize, height as usize,
                &mut app.win.renderer.font, &app.win.renderer.theme, cx, cy,
            );
        }
    }
    if app.win.error_notif.visible {
        app.win.error_notif.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
    }
    if app.win.teaching.enabled {
        let (cx, cy) = match super::ime::visible_cursor_cell_rect(&app.win.wm, &app.win.renderer, content_area) {
            Some((_, cx, cy, _, _)) => (cx, cy),
            None => {
                let pr = super::ime::active_pane_rect(&app.win.wm, content_area);
                let ch = app.win.renderer.cell_height();
                (pr.x, pr.bottom().saturating_sub(ch).max(pr.y))
            }
        };
        app.win.teaching.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme, cx, cy);
    }
    if !app.win.hovered_files.is_empty() && !any_modal {
        render_drop_overlay(app, buffer, width as usize, height as usize, content_area);
    }
    if let Some(ed) = &app.win.mui.tabs.editor {
        let cw = app.win.renderer.cell_width();
        let reserve = super::tabs::mcp_reserve_px(app);
        let vp = crate::ui::tabbar::layout_scrolled_with_reserve(
            width as usize,
            app.win.wm.tab_count(),
            tbh,
            reserve,
            cw,
            app.win.mui.tabs.scroll_offset,
        );
        if let Some(&(_, slot)) = vp.tabs.iter().find(|&&(idx, _)| idx == ed.idx) {
            crate::ui::tabbar::render_editor(
                buffer, width as usize, height as usize,
                &mut app.win.renderer.font, &app.win.renderer.theme,
                ed, &app.win.ime_preedit, slot, tbh,
            );
        }
    }
    if app.win.mui.menu.visible {
        app.win.mui.menu.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
    }
    if app.win.tab_menu.visible {
        app.win.tab_menu.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
    }

    // ── Layer 3: Single active FullOverlay (matches `overlays::active_modal` 1:1) ──
    {
        use super::overlays::OverlayId;
        match super::overlays::active_modal(app) {
            Some(OverlayId::Tutorial) => {
                if let Some(sel) = app.win.tutorial.picker {
                    crate::tools::tutorial::view::draw_picker(
                        sel, &crate::tools::tutorial::TutorialUi::catalog(),
                        buffer, width as usize, height as usize,
                        &mut app.win.renderer.font, &app.win.renderer.theme,
                    );
                }
            }
            Some(OverlayId::Workflow) => {
                crate::workflow::render(&mut app.workflows, &app.agents, &mut app.win.renderer, buffer, width as usize, height as usize);
                if app.workflows.ui.text_input_active() {
                    if let Some(r) = app.workflows.ui.ime_rect() {
                        super::ime::set_cursor_area(window, &mut app.win.ime_area, r);
                    }
                }
            }
            Some(OverlayId::UiGallery) => {
                crate::ui::kit::gallery::render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::ObserverSummary) => {
                if let Some(ref summary) = app.win.observer_summary {
                    let (_, _, _, clamped) = crate::ui::observer_summary::render_scrolled(
                        buffer, width as usize, height as usize,
                        &mut app.win.renderer.font, &app.win.renderer.theme,
                        summary, app.observer.enabled, app.win.observer_scroll,
                    );
                    app.win.observer_scroll = clamped;
                }
            }
            Some(OverlayId::Welcome) => {
                app.win.welcome.render_with_keymap(
                    buffer, width as usize, height as usize,
                    &mut app.win.renderer.font, &app.win.renderer.theme,
                    &app.keymap,
                );
            }
            Some(OverlayId::Preferences) => {
                app.win.renderer.render_overlay(&app.win.prefs, buffer, width, height);
            }
            Some(OverlayId::CommandPalette) => {
                let ime_arg = (!app.win.ime_preedit.is_empty()).then_some((app.win.ime_preedit.as_str(), app.win.ime_preedit_cursor));
                if let Some(caret) = app.win.command_palette.render_with_ime(
                    buffer, width as usize, height as usize,
                    &mut app.win.renderer.font, &app.win.renderer.theme,
                    ime_arg,
                ) {
                    super::ime::set_cursor_area(window, &mut app.win.ime_area, (caret.x, caret.y, caret.w, caret.h));
                }
            }
            Some(OverlayId::Search) => {
                let top_y = tbh + (8.0 * app.win.scale_factor).round() as usize;
                let ime_arg = (!app.win.ime_preedit.is_empty()).then_some((app.win.ime_preedit.as_str(), app.win.ime_preedit_cursor));
                if let Some(caret) = app.win.search.render_at(
                    buffer, width as usize, height as usize,
                    &mut app.win.renderer.font, &app.win.renderer.theme,
                    top_y, ime_arg,
                ) {
                    super::ime::set_cursor_area(window, &mut app.win.ime_area, (caret.x, caret.y, caret.w, caret.h));
                }
            }
            Some(OverlayId::CompareView) => {
                app.win.compare_view.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::FileManager) => {
                app.win.file_manager.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::GitPanel) => {
                app.win.git_panel.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::Cicd) => {
                app.win.cicd.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::Heatmap) => {
                app.win.heatmap.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::Docker) => {
                app.win.docker.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::NetworkMonitor) => {
                app.win.network_monitor.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::ProcessTree) => {
                app.win.process_tree.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::McpOverlay) => {
                app.mcp.overlay.render(
                    buffer, width as usize, height as usize,
                    &mut app.win.renderer.font, &app.win.renderer.theme,
                    app.mcp.shared.as_deref(), &app.mcp.status,
                );
            }
            Some(OverlayId::PolicyLog) => {
                let area = agents_dock_rect.map(|d| crate::ui::kit::Rect::new(d.right(), 0, (width as usize).saturating_sub(d.right()), height as usize));
                app.win.agents_ui.policy_log.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme, area);
            }
            Some(OverlayId::Review) => {
                app.review.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::SystemInfo) => {
                app.win.system_info.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::PortDashboard) => {
                app.win.port_dashboard.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
            }
            Some(OverlayId::RegexPlayground) => {
                app.win.regex_playground.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
                render_regex_ime(app, window, buffer, width as usize, height as usize);
            }
            Some(OverlayId::History) => {
                app.win.history.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
                render_history_ime(app, window, buffer, width as usize, height as usize);
            }
            _ => {}
        }
        if global_ui && !app.workflows.overlay_visible() && crate::workflow::countdown_active(app) {
            crate::workflow::render(&mut app.workflows, &app.agents, &mut app.win.renderer, buffer, width as usize, height as usize);
        }
    }

    // Loading spinners for async operations
    if let Some(ref c) = app.win.ssh_connecting {
        let msg = format!("Connecting to {}@{}:{}", c.req.user, c.req.host, c.req.port);
        let elapsed = app.win.renderer.start_time.elapsed().as_secs_f32();
        let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.font.cell_width, app.win.renderer.font.cell_height);
        let mut cx = crate::ui::kit::Ctx::new(buffer, width as usize, height as usize, &mut app.win.renderer.font, &tk);
        cx.spinner_toast(&msg, elapsed);
    }
    if let Some(label) = app.agents_rt.progress_label().or_else(|| app.workflows.progress_label()).filter(|_| global_ui) {
        let elapsed = app.win.renderer.start_time.elapsed().as_secs_f32();
        let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.font.cell_width, app.win.renderer.font.cell_height);
        let mut cx = crate::ui::kit::Ctx::new(buffer, width as usize, height as usize, &mut app.win.renderer.font, &tk);
        cx.spinner_toast(label, elapsed);
    }

    // ── Layer 4: Blocking modals (`WebViewDialog` < `SshDialog` < toasts < `ExecPreview` < `Confirm`) ──
    let top_blocking = super::overlays::active_blocking(app);
    if app.win.webview_dialog.visible {
        app.win.webview_dialog.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
        if top_blocking == Some(super::overlays::OverlayId::WebViewDialog) {
            render_webview_dialog_ime(app, window, buffer, width as usize, height as usize);
        }
    }
    if app.win.ssh_dialog.visible {
        app.win.ssh_dialog.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
        if top_blocking == Some(super::overlays::OverlayId::SshDialog) {
            render_ssh_ime(app, window, buffer, width as usize, height as usize);
        }
    }

    // Dedicated topmost toast layer — rendered AFTER overlays/dialogs and BELOW strict blocking modals.
    app.win.blocks_ui.toasts.render(
        buffer, width as usize, height as usize,
        &mut app.win.renderer.font, &app.win.renderer.theme,
    );

    // Strict blocking modals: Preview-Then-Accept and ConfirmModal sit strictly on top.
    if app.win.exec_preview.visible {
        app.win.exec_preview.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
    }
    if app.win.confirm.visible() {
        app.win.confirm.render(buffer, width as usize, height as usize, &mut app.win.renderer.font, &app.win.renderer.theme);
    }

    app.win.renderer.prof_add(crate::renderer::Phase::Overlays, t_overlays.elapsed());
    FrameKind::Normal
}

/// Bookkeeping after a normal-mode frame was presented: profiling sample and
/// the timestamp the PTY-burst coalescing in `about_to_wait` paces against.
fn finish_frame(app: &mut App, t_present: Instant) {
    app.win.renderer.prof_add(crate::renderer::Phase::Present, t_present.elapsed());
    app.win.renderer.prof_frame_end();
    let s = &mut app.win.sched;
    s.last_redraw = Some(Instant::now());
    s.redraw_pending = false;
}

// ── Overlay IME preedit/anchor & Drag-and-Drop feedback helpers ──

fn overlay_text_display_cols(s: &str) -> usize {
    use unicode_width::UnicodeWidthChar;
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

fn overlay_panel_content(
    rect: crate::ui::kit::Rect,
    tk: &crate::ui::kit::Tokens,
) -> crate::ui::kit::Rect {
    let unit = (4 * tk.scale).max(1);
    let title_h = (tk.row_h + tk.sp.sm).div_ceil(unit) * unit;
    let footer_h = tk.row_h + tk.sp.xs;
    let top = rect.y + title_h.min(rect.h.saturating_sub(2));
    let bottom = rect.bottom().saturating_sub(footer_h);
    let cy = top + tk.sp.md;
    crate::ui::kit::Rect::new(
        rect.x + tk.sp.lg,
        cy,
        rect.w.saturating_sub(2 * tk.sp.lg),
        bottom.saturating_sub(cy + tk.sp.md),
    )
}

fn render_input_field_ime(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    w: usize,
    h: usize,
    input: crate::ui::kit::Rect,
    text: &str,
) {
    let cw = app.win.renderer.cell_width().max(1);
    let ch = app.win.renderer.cell_height().max(1);
    let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, cw, ch);
    let clip_x = input.x + tk.sp.sm;
    let clip_w = input.w.saturating_sub(2 * tk.sp.sm);
    let ty = input.y + input.h.saturating_sub(ch) / 2;
    let text_w = overlay_text_display_cols(text) * cw;
    let caret_x = clip_x.saturating_add(text_w).min(clip_x + clip_w.saturating_sub(cw));
    let area = if !app.win.ime_preedit.is_empty() {
        super::ime::render_preedit_clipped(
            &mut app.win.renderer,
            &app.win.ime_preedit,
            app.win.ime_preedit_cursor,
            buffer,
            w,
            h,
            clip_x,
            clip_w,
            caret_x,
            ty,
        )
        .unwrap_or((caret_x, ty, cw, ch))
    } else {
        (caret_x, ty, cw, ch)
    };
    super::ime::set_cursor_area(window, &mut app.win.ime_area, area);
}

fn render_webview_dialog_ime(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    w: usize,
    h: usize,
) {
    let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let unit = (4 * tk.scale).max(1);
    let title_h = (tk.row_h + tk.sp.sm).div_ceil(unit) * unit;
    let footer_h = tk.row_h + tk.sp.xs;
    let want = title_h + footer_h + 2 * tk.sp.md + tk.input_h;
    let rect = crate::ui::kit::layout::centered_px(w, h, 56 * tk.cw + 2 * tk.sp.lg, want, tk.sp.xl);
    let body = overlay_panel_content(rect, &tk);
    let input = crate::ui::kit::Rect::new(body.x, body.y, body.w, tk.input_h);
    let url = app.win.webview_dialog.url.clone();
    render_input_field_ime(app, window, buffer, w, h, input, &url);
}

fn render_history_ime(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    w: usize,
    h: usize,
) {
    let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let unit = (4 * tk.scale).max(1);
    let title_h = (tk.row_h + tk.sp.sm).div_ceil(unit) * unit;
    let footer_h = tk.row_h + tk.sp.xs;
    let chrome_h = title_h + footer_h + tk.input_h + tk.sp.sm + 2 * tk.sp.md;
    let max_total_h = (h * 3 / 5).max(tk.row_h * 10).min(h.saturating_sub(tk.row_h));
    let rows_budget = max_total_h.saturating_sub(chrome_h);
    let visible_rows = 10usize.min((rows_budget / tk.row_h.max(1)).max(1)).max(1);
    let sheet_h = (chrome_h + visible_rows * tk.row_h).min(h);
    let sheet = crate::ui::kit::layout::bottom_sheet(w, h, sheet_h + tk.sp.sm);
    let rect = crate::ui::kit::Rect::new(sheet.x + tk.sp.sm, sheet.y, sheet.w.saturating_sub(2 * tk.sp.sm), sheet_h);
    let body = overlay_panel_content(rect, &tk);
    let input = crate::ui::kit::Rect::new(body.x, body.y, body.w, tk.input_h);
    let query = app.win.history.query.clone();
    render_input_field_ime(app, window, buffer, w, h, input, &query);
}

fn render_regex_ime(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    w: usize,
    h: usize,
) {
    let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let rect = crate::ui::kit::layout::centered_px(w, h, 96 * tk.cw + 2 * tk.sp.lg, h * 85 / 100, tk.sp.xl);
    let body = overlay_panel_content(rect, &tk);
    match app.win.regex_playground.active_field {
        crate::tools::regex_playground::Field::Pattern => {
            let input = crate::ui::kit::Rect::new(body.x, body.y + tk.row_h, body.w, tk.input_h);
            let pat = app.win.regex_playground.pattern.clone();
            render_input_field_ime(app, window, buffer, w, h, input, &pat);
        }
        crate::tools::regex_playground::Field::TestText => {
            let y = body.y + tk.row_h + tk.input_h + tk.sp.sm + 2 * tk.row_h + tk.sp.xs + tk.row_h;
            let last_line = app.win.regex_playground.test_text.lines().last().unwrap_or("").to_string();
            let line_idx = app.win.regex_playground.test_text.split('\n').count().saturating_sub(1).min(5);
            let input = crate::ui::kit::Rect::new(body.x, y + tk.sp.sm + line_idx * tk.ch, body.w, tk.ch + tk.sp.xs);
            render_input_field_ime(app, window, buffer, w, h, input, &last_line);
        }
    }
}

fn render_ssh_ime(
    app: &mut App,
    window: &winit::window::Window,
    buffer: &mut [u32],
    w: usize,
    h: usize,
) {
    // SshDialog keeps mode/field_sel private (Phase-3 wiring: SshDialog::render_with_ime).
    // Anchor IME candidate window to the dialog input area and render an inline
    // preedit strip inside the dialog when composing.
    let tk = crate::ui::kit::Tokens::new(&app.win.renderer.theme, app.win.renderer.cell_width(), app.win.renderer.cell_height());
    let unit = (4 * tk.scale).max(1);
    let title_h = (tk.row_h + tk.sp.sm).div_ceil(unit) * unit;
    let footer_h = tk.row_h + tk.sp.xs;
    let field_h = tk.input_h + tk.sp.sm;
    let want = title_h + footer_h + 2 * tk.sp.md + 4 * field_h + tk.row_h;
    let rect = crate::ui::kit::layout::centered_px(w, h, 52 * tk.cw + 2 * tk.sp.lg, want, tk.sp.xl);
    let body = overlay_panel_content(rect, &tk);
    let ix = body.x + 7 * tk.cw;
    let strip = crate::ui::kit::Rect::new(
        ix,
        body.bottom().saturating_sub(tk.row_h),
        body.right().saturating_sub(ix),
        tk.row_h,
    );
    render_input_field_ime(app, window, buffer, w, h, strip, "");
}

/// Clean drop-target overlay drawn while OS files are dragged over the window.
fn render_drop_overlay(
    app: &mut App,
    buffer: &mut [u32],
    w: usize,
    h: usize,
    content_area: crate::window::PaneRect,
) {
    use crate::ui::kit::{Ctx, Rect, Tokens, Tone};
    let cw = app.win.renderer.cell_width().max(1);
    let ch = app.win.renderer.cell_height().max(1);
    let tk = Tokens::new(&app.win.renderer.theme, cw, ch);
    let mut cx = Ctx::new(buffer, w, h, &mut app.win.renderer.font, &tk);

    let area = Rect::new(
        content_area.x.min(w),
        content_area.y.min(h),
        content_area.width.min(w.saturating_sub(content_area.x)),
        content_area.height.min(h.saturating_sub(content_area.y)),
    );
    if area.w < 40 || area.h < 40 {
        return;
    }

    // Soft translucent highlight + crisp accent border around the terminal area.
    let frame = area.inset(tk.sp.sm, tk.sp.sm);
    cx.fill_rrect_ex(frame, tk.radius, tk.accent, 28, crate::ui::kit::draw::ALL);
    cx.stroke_rrect(frame, tk.radius, (2 * tk.scale).max(2), tk.accent);

    // Centered floating card summarizing the dragged file(s).
    let count = app.win.hovered_files.len();
    let title = if count == 1 {
        "Drop file to paste path".to_string()
    } else {
        format!("Drop {count} files to paste paths")
    };
    let first_name = app
        .win
        .hovered_files
        .first()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .or_else(|| app.win.hovered_files.first().map(|p| p.display().to_string()))
        .unwrap_or_default();
    let sub = if count > 1 {
        format!("{first_name} (+{} more)", count - 1)
    } else {
        first_name
    };

    let card_w = (44 * tk.cw + 2 * tk.sp.lg).min(frame.w.saturating_sub(2 * tk.sp.md)).max(20 * tk.cw.min(frame.w));
    let card_h = (2 * tk.row_h + 2 * tk.sp.md + tk.sp.xs).min(frame.h);
    let card = Rect::new(
        frame.x + frame.w.saturating_sub(card_w) / 2,
        frame.y + frame.h.saturating_sub(card_h) / 2,
        card_w,
        card_h,
    );
    let inner = cx.float(card);
    let bw = cx.badge_w("DROP");
    let tx = inner.x + tk.sp.sm;
    let ty = inner.y + tk.sp.xs;
    cx.badge_line(tx, ty, "DROP", Tone::Accent);
    let title_x = tx + bw + tk.sp.sm;
    if title_x < inner.right() {
        cx.line_fit(title_x, ty, inner.right() - title_x, &title, tk.text);
    }
    if !sub.is_empty() && ty + tk.row_h < inner.bottom() {
        cx.line_fit(tx, ty + tk.row_h, inner.w.saturating_sub(2 * tk.sp.sm), &sub, tk.text_muted);
    }
}

// ── Resize ──

pub fn handle_resize(app: &mut App, width: u32, height: u32) {
    if width == 0 || height == 0 { return; }
    let cw = app.win.renderer.cell_width();
    let ch = app.win.renderer.cell_height();
    let area = app.content_area_for(width as usize, height as usize);
    app.win.wm.pane_inset = app.padding().split_inset();
    if area.width > 0 {
        app.win.wm.resize_to(cw, ch, area);
        super::mouse::sync_selection(app);
    }
    super::tabs::ensure_active_visible(app);
    app.win.renderer.invalidate_all();

    crate::network::browser::apply_bounds(app);
}

// ── Event loop idle ──

/// Target minimum spacing between redraws while PTY output is streaming
/// (~vsync at 120Hz); keystroke-driven redraws are not throttled.
const PTY_FRAME_INTERVAL: Duration = Duration::from_millis(8);
/// Pacing for GPU/CPU shader animations (~60Hz).
const SHADER_ANIM_INTERVAL: Duration = Duration::from_millis(16);
/// Pacing for spinner / agent-activity / AI-streaming animations (10Hz).
const SPINNER_ANIM_INTERVAL: Duration = Duration::from_millis(100);
/// Safety-net poll while idle (<= 1/s).
const IDLE_POLL_MS: u64 = 1000;
/// Backoff interval when a GPU surface temporarily returns `PresentOutcome::Unavailable`
/// (`Occluded` / `Timeout`) without an explicit `WindowEvent::Occluded(true)`.
const PRESENT_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// Redraw scheduling state for `about_to_wait` / `redraw`.
#[derive(Default)]
pub struct Sched {
    last_redraw: Option<Instant>,
    /// Last paced animation frame (shader / spinner / agent-activity).
    last_anim: Option<Instant>,
    /// PTY output was processed but not yet drawn (throttled).
    redraw_pending: bool,
    /// Last cursor blink phase we requested a redraw for.
    pub(super) last_blink_phase: Option<u32>,
    /// Backoff deadline after `PresentOutcome::Unavailable` so `RedrawRequested` /
    /// `about_to_wait` never spin at 100% CPU while occluded or timed out.
    unavailable_until: Option<Instant>,
}

impl Sched {
    pub fn note_unavailable(&mut self, now: Instant) {
        self.unavailable_until = Some(now + PRESENT_RETRY_INTERVAL);
    }

    pub fn clear_unavailable_backoff(&mut self) {
        self.unavailable_until = None;
    }

    pub fn unavailable_deadline(&self, now: Instant) -> Option<Instant> {
        self.unavailable_until.filter(|&until| until > now)
    }
}

pub fn about_to_wait(app: &mut App, event_loop: &ActiveEventLoop) {
    about_to_wait_inner(app, event_loop);
    // Parse budget exhausted: output is still queued. Come straight back (after
    // the pending input / redraw events were dispatched) instead of sleeping;
    // rendering is paced separately by PTY_FRAME_INTERVAL.
    if app.all_window_states().any(|w| w.wm.has_backlog()) {
        event_loop.set_control_flow(ControlFlow::Poll);
    }
}

fn about_to_wait_inner(app: &mut App, event_loop: &ActiveEventLoop) {
    super::window_ops::flush_closes(app, event_loop);

    app.activate_focused();
    let in_startup = startup_active(app);

    let now = Instant::now();
    let any_visible_fast = app.all_window_states().any(|w| {
        !w.occluded
            && w.sched.unavailable_deadline(now).is_none()
            && (in_startup
                || w.renderer
                    .shader
                    .animating(w.renderer.start_time.elapsed().as_secs_f32()))
    });
    let poll_ms = if any_visible_fast { 16 } else { IDLE_POLL_MS };
    let mut wake_at = now + Duration::from_millis(poll_ms);
    if in_startup {
        for ws in app.all_window_states() {
            if !ws.occluded {
                if let Some(retry_at) = ws.sched.unavailable_deadline(now) {
                    wake_at = wake_at.min(retry_at);
                }
            }
        }
    }
    event_loop.set_control_flow(ControlFlow::WaitUntil(wake_at));

    if in_startup {
        app.request_redraw_all();
        return;
    }

    // Poll menu events (supports custom Quit -> multi-window running-process check)
    while let Some(ev) = app.menubar.poll_event_ex() {
        app.activate_focused();
        match ev {
            MenuBarEvent::Quit => super::window_ops::request_quit(app, event_loop),
            MenuBarEvent::Action(action) => shortcuts::handle_menu_action(app, action, event_loop),
        }
    }
    super::window_ops::flush_closes(app, event_loop);
    app.activate_focused();

    crate::mcp::host::poll(app);
    crate::update::ui::poll(app, event_loop);
    crate::review::poll(app);
    crate::workflow::poll(app, &mut wake_at);
    if let Some(d) = app.review.next_deadline() {
        wake_at = wake_at.min(d);
    }
    if app.review.busy() {
        wake_at = wake_at.min(Instant::now() + Duration::from_millis(250));
    }
    event_loop.set_control_flow(ControlFlow::WaitUntil(wake_at));

    crate::ai::consent::maybe_prompt(app);

    app.each_window(|app| window_tick(app, event_loop, &mut wake_at));
    app.activate_focused();

    crate::agents::runtime::poll(app, &mut wake_at);
    event_loop.set_control_flow(ControlFlow::WaitUntil(wake_at));
}

/// Poll all visible async dev-tool panels. Returns `(changed, any_loading)`.
fn poll_async_panels(app: &mut App) -> (bool, bool) {
    let mut changed = false;
    let mut loading = false;

    if app.win.git_panel.visible {
        if app.win.git_panel.poll_async() { changed = true; }
        loading |= app.win.git_panel.is_loading();
    }
    if app.win.cicd.visible {
        if app.win.cicd.poll_async() { changed = true; }
        loading |= app.win.cicd.is_loading();
    }
    if app.win.docker.visible {
        if app.win.docker.poll_async() { changed = true; }
        loading |= app.win.docker.is_loading();
    }
    if app.win.port_dashboard.visible {
        if app.win.port_dashboard.poll_async() { changed = true; }
        loading |= app.win.port_dashboard.is_loading();
    }
    if app.win.process_tree.visible {
        if app.win.process_tree.poll_async() { changed = true; }
        loading |= app.win.process_tree.is_loading();
    }
    if app.win.network_monitor.visible {
        if app.win.network_monitor.poll_async() { changed = true; }
        loading |= app.win.network_monitor.is_loading();
    }
    if app.win.system_info.visible {
        if app.win.system_info.poll_async() { changed = true; }
        loading |= app.win.system_info.is_loading();
    }
    if app.win.file_manager.visible {
        if app.win.file_manager.poll_async() { changed = true; }
        loading |= app.win.file_manager.is_loading();
    }
    if app.win.history.visible {
        if app.win.history.poll_async() { changed = true; }
        loading |= app.win.history.is_loading();
    }
    if app.win.heatmap.visible {
        if app.win.heatmap.poll_async() { changed = true; }
        loading |= app.win.heatmap.is_loading();
    }
    if app.win.hud.poll_async() {
        changed = true;
    }
    if app.win.hud_visible && app.win.hud.needs_update() {
        app.win.hud.set_cwd(super::overlays::active_cwd_path(app));
        app.win.hud.update();
    }
    if app.win.hud_visible {
        loading |= app.win.hud.is_loading();
    }
    (changed, loading)
}

/// `about_to_wait` work of ONE window (the active one).
fn window_tick(app: &mut App, event_loop: &ActiveEventLoop, wake_at: &mut Instant) {
    let now = Instant::now();
    let has_shader = app.win.renderer.shader.animating(app.win.renderer.start_time.elapsed().as_secs_f32());
    let agents_anim = crate::agents::runtime::animating(app);
    if agents_anim && !app.win.occluded {
        *wake_at = (*wake_at).min(now + SPINNER_ANIM_INTERVAL);
    }

    // Browser: drain webview events (title/url/loading/focus)
    crate::network::browser::poll(app);

    // Unknown SSH host keys: ask the user, show the fingerprint.
    if let Some(ref c) = app.win.ssh_connecting {
        let mut asked = Vec::new();
        while let Ok(p) = c.prompts.try_recv() {
            asked.push(p);
        }
        for p in asked {
            crate::ui::confirm::show_ssh_host_key(app, p);
            app.request_redraw();
        }
    }

    // Poll SSH connection
    let mut ssh_finished = false;
    if let Some(ref connecting) = app.win.ssh_connecting {
        if let Ok(result) = connecting.rx.try_recv() {
            let info = app.win.ssh_connecting.take().unwrap();
            ssh_finished = true;
            match result {
                Ok(ssh) => {
                    let id = app.win.wm.alloc_pane_id();
                    let (cols, rows) = super::shortcuts::full_tab_size(app);
                    let pane = Pane::from_ssh(id, cols, rows, ssh);
                    let title = if !info.req.alias.is_empty() {
                        info.req.alias.clone()
                    } else {
                        format!("{}@{}:{}", info.req.user, info.req.host, info.req.port)
                    };
                    let old_tab = app.win.wm.active_tab;
                    app.win.wm.add_ssh_tab(pane, &title);
                    let new_idx = app.win.wm.active_tab;
                    app.win.wm.active_tab = old_tab;
                    app.win.ssh_dialog.save_host(&info.req);
                    super::tabs::activate_tab(app, new_idx);
                    super::shortcuts::resize_from_window(app);
                    log::info!("SSH: connected as '{}', new tab opened", title);
                }
                Err(e) => {
                    log::error!("SSH: connection failed: {e}");
                    app.win.ssh_dialog.error_msg = Some(format!("Failed: {e}"));
                    if e.contains("HOST IDENTIFICATION HAS CHANGED") {
                        crate::ui::confirm::show_notice(app, "SSH host key changed", &e);
                    } else if !super::overlays::any_modal_open(app) {
                        app.win.ssh_dialog.visible = true;
                    } else {
                        app.toast(format!("SSH failed: {e}"), ToastSeverity::Danger);
                    }
                }
            }
            app.update_title();
        }
    }

    // Chat / Advisor polling
    let chat_changed = crate::ai::chat::poll(app);
    let advisor_busy = app.win.advisor.is_loading();
    app.win.advisor.poll();
    let advisor_changed = advisor_busy && !app.win.advisor.is_loading();

    // PTY write backpressure warning
    if let Some(msg) = app.win.wm.take_write_errors() {
        log::warn!("{msg}");
        app.toast(msg, ToastSeverity::Warning);
        app.request_redraw();
    }

    // Process PTY output from all panes (with audit output logging + selection sync)
    let t_pty = Instant::now();
    let pty_changed = app.process_all_output();
    if pty_changed {
        app.win.renderer.prof_add(crate::renderer::Phase::Pty, t_pty.elapsed());
        // Wake adaptive 1000ms idle agent polling immediately on PTY activity.
        app.agents_rt.wake_poll();
        // Theme colors are synced automatically on pane creation & theme change (not in hot loop).
        app.win.wm.flush_all_responses();
        app.update_title();

        // Feed tools with current terminal line
        {
            let term = &app.win.wm.active_pane().terminal;
            let row = term.cursor_row.min(term.grid.len().saturating_sub(1));
            let line: String = crate::terminal::grid::cells_text(&term.grid[row]);
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                if app.observer.enabled {
                    app.observer.on_output(trimmed);
                }
                let scrollback_line = term.scrollback.len() + row;
                if !term.blocks.osc_seen() {
                    app.win.blocks.on_output_line(trimmed, scrollback_line);
                }
                // Lazy error detection: zero grid-line Vec allocations unless a rule actually triggers past cooldown!
                if let Some(err) = app.win.error_detector.check_line_lazy(trimmed, scrollback_line, || {
                    term.grid.iter().map(|r| crate::terminal::grid::cells_text(r)).collect()
                }) {
                    app.win.error_notif.show(err, 10);
                    app.win.needs_render = true;
                }
            }
        }

        // Handle OSC 52 clipboard requests + bell for all panes
        let mut osc52_toast: Option<(&str, ToastSeverity)> = None;
        for tab in &mut app.win.wm.tabs {
            for pane in tab.panes_mut() {
                if let Some(req) = pane.terminal.clipboard_request.take() {
                    match req {
                        crate::terminal::ClipboardRequest::Set(b64_data) => {
                            let decoded = crate::tools::codec::base64_decode(&b64_data)
                                .ok()
                                .and_then(|bytes| String::from_utf8(bytes).ok());
                            if let Some(text) = decoded {
                                let masked = app.secret_mask.mask_cow(&text);
                                crate::window::selection::copy_to_clipboard(&masked);
                                osc52_toast = Some(("Clipboard set by program", ToastSeverity::Info));
                            }
                        }
                        crate::terminal::ClipboardRequest::Query => {
                            let text = crate::window::selection::paste_from_clipboard().unwrap_or_default();
                            let encoded = crate::tools::codec::base64_encode(text.as_bytes());
                            let response = format!("\x1b]52;c;{}\x07", encoded);
                            pane.terminal.response_queue.push(response.into_bytes());
                            pane.flush_responses();
                        }
                        crate::terminal::ClipboardRequest::Blocked { query, oversized } => {
                            let (flag, msg) = if query {
                                (&mut app.osc52_warned.0, "A program asked to read your clipboard \u{2014} blocked (set [security] osc52 in config.toml)")
                            } else if oversized {
                                (&mut app.osc52_warned.1, "A program tried to set a very large clipboard \u{2014} blocked")
                            } else {
                                (&mut app.osc52_warned.2, "A program tried to set your clipboard \u{2014} blocked (set [security] osc52 in config.toml)")
                            };
                            if !*flag {
                                *flag = true;
                                osc52_toast = Some((msg, ToastSeverity::Warning));
                            }
                        }
                    }
                }
                if pane.terminal.bell {
                    pane.terminal.bell = false;
                    #[cfg(target_os = "macos")]
                    if let Some(w) = &app.win.window {
                        if !app.win.window_focused {
                            w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
                        }
                    }
                }
            }
        }
        if let Some((msg, sev)) = osc52_toast {
            app.toast(msg, sev);
            app.win.needs_render = true;
        }

        // Long-command completion (OSC 133;D): notify when the user can't see the pane.
        {
            let focused = app.win.window_focused;
            let active_tab = app.win.wm.active_tab;
            let mut posted = 0;
            for (ti, tab) in app.win.wm.tabs.iter_mut().enumerate() {
                let (zoomed, active_leaf) = (tab.is_zoomed(), tab.active);
                for (pi, pane) in tab.panes_mut().into_iter().enumerate() {
                    let visible = focused && ti == active_tab && (!zoomed || pi == active_leaf);
                    for done in pane.terminal.blocks.take_finished() {
                        if posted < 3 && app.notifier.should_notify(&done, visible) {
                            posted += 1;
                            crate::tools::notify::Notifier::send("rift", &crate::tools::notify::Notifier::message(&done));
                        }
                    }
                }
            }
        }

        // OSC 9 / OSC 777 desktop notifications
        {
            let focused = app.win.window_focused;
            let active_tab = app.win.wm.active_tab;
            let mut posted = 0;
            for (ti, tab) in app.win.wm.tabs.iter_mut().enumerate() {
                let (zoomed, active_leaf) = (tab.is_zoomed(), tab.active);
                for (pi, pane) in tab.panes_mut().into_iter().enumerate() {
                    let notes = pane.terminal.take_notifications();
                    let visible = ti == active_tab && (!zoomed || pi == active_leaf);
                    if notes.is_empty() { continue; }
                    if crate::agents::runtime::route_notifications(
                        &mut app.agents, app.config.agents.notify, pane.id, &notes, Instant::now(),
                    ) {
                        continue;
                    }
                    if focused && visible { continue; }
                    for n in notes {
                        if posted >= 3 { break; }
                        posted += 1;
                        let title = if n.title.is_empty() { "rift" } else { n.title.as_str() };
                        crate::tools::notify::Notifier::send(title, &n.body);
                    }
                }
            }
        }

        // Capture snapshot for TimeWarp (throttled internally to 100ms)
        let pane = app.win.wm.active_pane();
        app.win.timewarp.capture(&pane.terminal.grid, pane.terminal.cursor_row, pane.terminal.cursor_col);
    }

    // Poll async dev-tool panels & HUD
    let (async_changed, async_loading) = poll_async_panels(app);

    // Scrollbar auto-hide, drag-select auto-scroll, tab-list bookkeeping.
    if let Some(t) = super::mouse::tick(app) {
        *wake_at = (*wake_at).min(t);
    }

    // Error notification auto-dismiss (redraw only if visibility flipped)
    let err_was = app.win.error_notif.visible;
    app.win.error_notif.tick();
    let err_changed = err_was != app.win.error_notif.visible;

    // Teaching mode poll LLM response
    app.win.teaching.poll();

    // Command blocks: running-block animation + toast expiry
    crate::blocks_ui::tick(app, wake_at);

    // Inline AI: background fix / `#` results, failure detection, spinner
    crate::ai::inline::tick(app, wake_at);

    // ── Paced Animation & Event-Driven Redraw Scheduling ──
    // Static overlays (Welcome, Prefs, Confirm, Search, Palette, Git, FileManager,
    // History, TimeWarp, HUD, etc.) do NOT spin-redraw while idle!
    let dirty = ssh_finished
        || chat_changed
        || advisor_changed
        || async_changed
        || err_changed
        || pty_changed
        || app.win.sched.redraw_pending
        || app.win.renderer.ui_dirty()
        || app.win.needs_render;

    if app.win.occluded {
        if dirty {
            app.win.needs_render = true;
            app.win.sched.redraw_pending = false;
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(*wake_at));
        return;
    }

    if let Some(retry_at) = app.win.sched.unavailable_deadline(now) {
        if dirty {
            app.win.needs_render = true;
            app.win.sched.redraw_pending = false;
        }
        *wake_at = (*wake_at).min(retry_at);
        event_loop.set_control_flow(ControlFlow::WaitUntil(*wake_at));
        return;
    }

    let immediate = ssh_finished || chat_changed || advisor_changed || async_changed || err_changed || app.win.needs_render;
    let mut requested = immediate;
    if immediate {
        app.request_redraw();
    }

    let ssh_pending = app.win.ssh_connecting.is_some();
    let ai_waiting = app.win.chat.animating() || (advisor_busy && app.win.chat.visible);
    let tutorial_anim = app.win.tutorial.animating();
    let slow_anim = agents_anim || ssh_pending || ai_waiting || tutorial_anim || async_loading;

    if has_shader || slow_anim {
        let interval = if has_shader { SHADER_ANIM_INTERVAL } else { SPINNER_ANIM_INTERVAL };
        let due = app.win.sched.last_anim.is_none_or(|t| now.duration_since(t) >= interval);
        if due {
            app.win.sched.last_anim = Some(now);
            if !requested {
                app.request_redraw();
                requested = true;
            }
            *wake_at = (*wake_at).min(now + interval);
        } else if let Some(last) = app.win.sched.last_anim {
            *wake_at = (*wake_at).min(last + interval);
        }
    }

    // Cursor blink (Bar/Underline, ~2Hz) — honored only when cursor_blink is
    // enabled AND the window is focused (zero 2Hz idle wakeups when unfocused).
    let blink_style = app.win.cursor_blink && app.win.window_focused && {
        let t = &app.win.wm.active_pane().terminal;
        t.cursor_visible
            && !t.is_scrolled_back()
            && t.cursor_style != crate::terminal::CursorStyle::Block
    };
    let mut blink_due = false;
    if blink_style {
        let (phase, next) = app.win.renderer.blink_phase_and_next();
        let sched = &mut app.win.sched;
        if sched.last_blink_phase != Some(phase) {
            sched.last_blink_phase = Some(phase);
            blink_due = true;
        }
        *wake_at = (*wake_at).min(next);
    }

    // PTY bursts: everything pending was just parsed above; draw at most once
    // per PTY_FRAME_INTERVAL while output keeps streaming (never throttled down
    // to slow_anim's 100ms cadence or dropped when slow_anim ends mid-interval).
    if pty_changed { app.win.sched.redraw_pending = true; }
    let (pending, last) = (app.win.sched.redraw_pending, app.win.sched.last_redraw);
    let any_sync_rem = app
        .win
        .wm
        .active_tab()
        .panes()
        .into_iter()
        .filter_map(|p| p.terminal.sync_remaining())
        .min();
    let hold_frame = app.win.wm.active_tab().pane_count() == 1
        && !ui_bypasses_sync_hold(app)
        && any_sync_rem.is_some();
    if let Some(rem) = any_sync_rem.filter(|_| pending) {
        *wake_at = (*wake_at).min(now + rem);
    }
    if pending && !hold_frame {
        let ready_at = last.map(|t| t + PTY_FRAME_INTERVAL);
        match ready_at {
            Some(t) if t > now => *wake_at = (*wake_at).min(t),
            _ => {
                if !requested {
                    app.request_redraw();
                    requested = true;
                }
                app.win.sched.redraw_pending = false;
                blink_due = false;
            }
        }
    }
    if blink_due && !requested {
        app.request_redraw();
    }
    event_loop.set_control_flow(ControlFlow::WaitUntil(*wake_at));
}

fn load_icon_from_png(png_data: &[u8]) -> Option<winit::window::Icon> {
    if png_data.len() < 33 || &png_data[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let width = u32::from_be_bytes([png_data[16], png_data[17], png_data[18], png_data[19]]);
    let height = u32::from_be_bytes([png_data[20], png_data[21], png_data[22], png_data[23]]);

    let mut idat_data = Vec::new();
    let mut pos = 8;
    while pos + 12 <= png_data.len() {
        let chunk_len = u32::from_be_bytes([png_data[pos], png_data[pos+1], png_data[pos+2], png_data[pos+3]]) as usize;
        let chunk_type = &png_data[pos+4..pos+8];
        if chunk_type == b"IDAT" && pos + 8 + chunk_len <= png_data.len() {
            idat_data.extend_from_slice(&png_data[pos+8..pos+8+chunk_len]);
        }
        pos += 12 + chunk_len;
    }

    use std::io::Read;
    let mut decoder = flate2::read::ZlibDecoder::new(&idat_data[..]);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).ok()?;

    let stride = (width as usize) * 4;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height as usize {
        let offset = row * (stride + 1) + 1;
        if offset + stride <= raw.len() {
            rgba.extend_from_slice(&raw[offset..offset + stride]);
        }
    }

    winit::window::Icon::from_rgba(rgba, width, height).ok()
}

/// Compute inclusive `(min_abs, max_abs)` bounds of visible rows for O(log M)
/// binary-search lookup into `SearchOverlay::visible_matches`.
fn visible_abs_bounds(row_abs: &[Option<usize>]) -> Option<(usize, usize)> {
    let mut min_v = usize::MAX;
    let mut max_v = 0usize;
    let mut any = false;
    for r in row_abs.iter().flatten().copied() {
        min_v = min_v.min(r);
        max_v = max_v.max(r);
        any = true;
    }
    any.then_some((min_v, max_v))
}

// ── GPU renderer glue ──

/// Start the wgpu pipeline according to `renderer` (config / `RIFT_RENDERER`).
#[cfg(feature = "gpu")]
fn init_gpu(app: &mut App, window: &Arc<winit::window::Window>) {
    use crate::config::RendererMode;
    let mode = std::env::var("RIFT_RENDERER")
        .ok()
        .and_then(|v| RendererMode::parse(&v))
        .unwrap_or(app.config.renderer);
    if mode == RendererMode::Cpu {
        log::info!("renderer = cpu: GPU pipeline disabled");
        return;
    }
    match crate::renderer::gpu::GpuPipeline::new(window.clone()) {
        Ok(pipeline) => {
            app.win.gpu_pipeline = Some(pipeline);
            app.win.renderer.shader.set_gpu_active(true);
            app.win.renderer.enable_gpu_text(true);
            log::info!("wgpu GPU pipeline initialized (renderer = {}, GPU text renderer on)", mode.as_str());
        }
        Err(e) if mode == RendererMode::Gpu => {
            log::error!("renderer = \"gpu\" but wgpu init failed: {e} - falling back to the CPU renderer");
        }
        Err(e) => {
            log::warn!("wgpu init failed: {e} - using the CPU renderer");
        }
    }
}

/// Search-match highlights of the active pane as per-row quads (O(log M) via
/// `visible_matches`), shared by both the GPU text path and CPU ligature splitting.
fn search_highlights(
    wm: &crate::window::WindowManager,
    search: &crate::tools::search::SearchOverlay,
    renderer: &crate::renderer::Renderer,
    content_area: crate::window::PaneRect,
) -> (usize, Vec<crate::renderer::HlRect>) {
    use crate::renderer::HlRect;
    let tab = wm.active_tab();
    let pane_idx = tab.active;
    let mut out = Vec::new();
    if !search.visible || search.matches.is_empty() {
        return (pane_idx, out);
    }
    let cw = renderer.cell_width().max(1);
    let rect = wm.pane_layouts(content_area)
        .into_iter()
        .find(|(i, _, _)| *i == pane_idx)
        .map(|(_, r, _)| r)
        .unwrap_or(content_area);
    let max_col = rect.width / cw;
    let row_abs = crate::blocks_ui::view::view_abs_rows(&wm.active_pane().terminal);
    let Some((min_abs, max_abs)) = visible_abs_bounds(&row_abs) else {
        return (pane_idx, out);
    };
    let accent = renderer.theme.cursor;
    let (base_idx, vis_matches) = search.visible_matches(min_abs, max_abs);
    for (offset, m) in vis_matches.iter().enumerate() {
        let i = base_idx + offset;
        let Some(row) = row_abs.iter().position(|r| *r == Some(m.row)) else { continue };
        let is_current = i == search.current_match;
        let (c, a) = if is_current { (accent, 120u8) } else { (crate::ui::dim(accent, 0.3), 60u8) };
        let c1 = m.col_end.min(max_col);
        if c1 > m.col_start {
            out.push(HlRect { row, c0: m.col_start, c1, rgba: [c.0, c.1, c.2, a] });
        }
    }
    (pane_idx, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sched_unavailable_backoff_waits_250ms_and_clears_on_unocclusion() {
        let mut sched = Sched::default();
        let t0 = Instant::now();
        assert_eq!(sched.unavailable_deadline(t0), None);

        sched.note_unavailable(t0);
        let expected = t0 + PRESENT_RETRY_INTERVAL;
        assert_eq!(sched.unavailable_deadline(t0), Some(expected));
        assert_eq!(
            sched.unavailable_deadline(t0 + Duration::from_millis(100)),
            Some(expected)
        );
        // Once the 250ms retry window elapses, redraw probing is allowed again.
        assert_eq!(sched.unavailable_deadline(expected), None);

        // Explicit un-occlusion / resize / focus clears the backoff immediately.
        sched.note_unavailable(t0);
        sched.clear_unavailable_backoff();
        assert_eq!(sched.unavailable_deadline(t0), None);
    }

    #[test]
    fn search_highlights_computes_rects_unconditionally_for_cpu_and_gpu() {
        let cfg = crate::config::Config::default();
        let renderer = build_renderer(&cfg);
        let mut wm = crate::window::WindowManager::headless(40, 10);
        wm.active_pane_mut().feed(b"foo->bar\r\nsecond == line");

        let cw = renderer.cell_width().max(1);
        let ch = renderer.cell_height().max(1);
        let area = crate::window::PaneRect {
            x: 0,
            y: 0,
            width: 40 * cw,
            height: 10 * ch,
        };

        let mut search = crate::tools::search::SearchOverlay::new();
        search.visible = true;
        search.matches = vec![
            crate::tools::search::SearchMatch { row: 0, col_start: 3, col_end: 5 },
            crate::tools::search::SearchMatch { row: 1, col_start: 7, col_end: 9 },
        ];
        search.current_match = 1;

        let (pane, rects) = search_highlights(&wm, &search, &renderer, area);
        assert_eq!(pane, 0);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].row, 0);
        assert_eq!(rects[0].c0, 3);
        assert_eq!(rects[0].c1, 5);
        assert_eq!(rects[0].rgba[3], 60);
        assert_eq!(rects[1].row, 1);
        assert_eq!(rects[1].c0, 7);
        assert_eq!(rects[1].c1, 9);
        assert_eq!(rects[1].rgba[3], 120);
    }
}
