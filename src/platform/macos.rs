#![allow(deprecated, unexpected_cfgs)]

use cocoa::appkit::NSWindow;
use cocoa::base::{id, nil, NO, YES};
use objc::{msg_send, sel, sel_impl};
use winit::raw_window_handle::HasWindowHandle;

/// Compute `(alpha_value, is_opaque)` for `NSWindow` given a configured opacity.
///
/// NOTE: On macOS we adjust `NSWindow.alphaValue` directly and MUST NOT add a
/// full-bounds `NSVisualEffectView` subview onto `NSWindow.contentView`: in
/// winit, `contentView` IS `WinitView` (which hosts `wgpu`'s `CAMetalLayer` /
/// `softbuffer`'s layer), so any child subview composites *in front of* the
/// terminal layer and covers the window with a white/frosted sheet.
pub(crate) fn window_transparency_params(opacity: f64) -> (f64, bool) {
    let clamped = opacity.clamp(0.3, 1.0);
    if clamped >= 0.99 {
        (1.0, true)
    } else {
        (clamped, false)
    }
}

/// Apply native macOS window transparency. Restores full opacity when
/// `opacity >= 0.99`.
pub fn apply_transparency(window: &winit::window::Window, opacity: f64) {
    let Ok(handle) = window.window_handle() else { return };
    let winit::raw_window_handle::RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return };

    let (alpha, opaque) = window_transparency_params(opacity);
    unsafe {
        let ns_view: id = appkit.ns_view.as_ptr() as id;
        #[allow(clippy::let_unit_value)]
        let ns_window: id = msg_send![ns_view, window];
        if ns_window.is_null() {
            return;
        }

        if opaque {
            NSWindow::setAlphaValue_(ns_window, 1.0);
            NSWindow::setOpaque_(ns_window, YES);
        } else {
            NSWindow::setAlphaValue_(ns_window, alpha);
            NSWindow::setOpaque_(ns_window, NO);
            let clear: id = cocoa::appkit::NSColor::colorWithSRGBRed_green_blue_alpha_(nil, 0.0, 0.0, 0.0, 0.0);
            NSWindow::setBackgroundColor_(ns_window, clear);
        }

        log::info!("macOS: window transparency set to {:.0}%", alpha * 100.0);
    }
}

/// Set (or clear, with 0) the number shown on the Dock icon.
pub fn set_dock_badge(count: usize) {
    use cocoa::appkit::NSApp;
    use cocoa::foundation::NSString;
    unsafe {
        let app: id = NSApp();
        if app.is_null() {
            return;
        }
        let tile: id = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        if count == 0 {
            let _: () = msg_send![tile, setBadgeLabel: nil];
        } else {
            let label: id = NSString::alloc(nil).init_str(&count.to_string());
            let _: () = msg_send![tile, setBadgeLabel: label];
            let _: () = msg_send![label, release];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparency_params_clamp_and_restore_opacity() {
        assert_eq!(window_transparency_params(1.0), (1.0, true));
        assert_eq!(window_transparency_params(0.995), (1.0, true));
        assert_eq!(window_transparency_params(0.92), (0.92, false));
        assert_eq!(window_transparency_params(0.1), (0.3, false));
        assert_eq!(window_transparency_params(2.0), (1.0, true));
    }
}
