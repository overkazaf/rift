use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::window::Window;

/// Events produced by wry's callbacks (which run on the main thread but
/// outside our event handling) and consumed by `WebViewPane::poll_events`.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum WvEvent {
    LoadStarted,
    LoadFinished,
    Title(String),
    /// A navigation (any frame) is about to happen; used as a hint to refresh the URL.
    Navigated,
    /// `target=_blank` / `window.open`: load in this webview instead.
    NewWindow(String),
    /// The page received a mouse/keyboard focus (injected script via IPC).
    Focused,
}

/// Result of draining the event queue.
#[derive(Default, Debug, Clone, Copy)]
pub struct PollOutcome {
    pub changed: bool,
    pub focus_clicked: bool,
}

/// A load that never reports `Finished` (e.g. a failed navigation) is treated
/// as done after this long, so the progress bar cannot spin forever.
const LOAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Injected into every page so user-initiated clicks/keys inside the native
/// webview (which winit never sees) can tell the app that the browser has
/// keyboard focus. Checks `e.isTrusted` so synthetic JS events are ignored.
#[cfg(feature = "webview")]
const FOCUS_SCRIPT: &str = "(function(){var p=function(e){if(!e||!e.isTrusted)return;try{window.ipc.postMessage('focus')}catch(_){}};\
window.addEventListener('mousedown',p,true);window.addEventListener('keydown',p,true);})();";

/// Restrict `window.open` / `target=_blank` navigations to `http://` and
/// `https://` URLs with no control characters, blocking `file://` and custom
/// OS URL schemes.
#[allow(dead_code)]
pub(crate) fn is_safe_new_window_url(url: &str) -> bool {
    if url.chars().any(char::is_control) {
        return false;
    }
    let rest = if let Some(r) = url.get(..7).filter(|p| p.eq_ignore_ascii_case("http://")).map(|_| &url[7..]) {
        r
    } else if let Some(r) = url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..]) {
        r
    } else {
        return false;
    };
    !rest.is_empty() && !rest.starts_with(['/', '?', '#'])
}

/// Strict URL scheme allowlist for WebView navigations (`http://`, `https://`, `about:blank`).
pub(crate) fn is_allowed_navigation_url(url: &str) -> bool {
    if url.chars().any(char::is_control) {
        return false;
    }
    if url.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    is_safe_new_window_url(url)
}

#[allow(dead_code)]
pub struct WebViewPane {
    #[cfg(feature = "webview")]
    webview: wry::WebView,
    #[cfg(feature = "webview")]
    rx: std::sync::mpsc::Receiver<WvEvent>,
    /// Current main-frame URL (kept in sync with in-page navigation).
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub load_started: Option<Instant>,
    pub can_back: bool,
    pub can_forward: bool,
    pub visible: bool,
}

/// Logical (DPI-independent) bounds: x, y, w, h.
pub type LogicalBounds = (f64, f64, f64, f64);

impl WebViewPane {
    #[cfg(feature = "webview")]
    pub fn new(
        window: &Arc<Window>,
        url: &str,
        bounds: LogicalBounds,
        waker: Option<winit::event_loop::EventLoopProxy<()>>,
    ) -> Result<Self, String> {
        use std::sync::mpsc::channel;
        use wry::{NewWindowResponse, PageLoadEvent, WebViewBuilder};

        if !is_allowed_navigation_url(url) {
            return Err(format!("Disallowed WebView URL scheme: {url}"));
        }

        let (tx, rx) = channel::<WvEvent>();
        // Each handler gets its own sender; every send also wakes the event loop.
        let sender = move |tx: &std::sync::mpsc::Sender<WvEvent>, waker: &Option<winit::event_loop::EventLoopProxy<()>>, ev: WvEvent| {
            let _ = tx.send(ev);
            if let Some(w) = waker {
                let _ = w.send_event(());
            }
        };

        let (t1, w1) = (tx.clone(), waker.clone());
        let (t2, w2) = (tx.clone(), waker.clone());
        let (t3, w3) = (tx.clone(), waker.clone());
        let (t4, w4) = (tx.clone(), waker.clone());
        let (t5, w5) = (tx, waker);

        let webview = WebViewBuilder::new()
            .with_url(url)
            .with_bounds(logical_rect(bounds))
            .with_transparent(false)
            .with_devtools(true)
            .with_initialization_script(FOCUS_SCRIPT)
            .with_ipc_handler(move |req| {
                if req.body() == "focus" {
                    sender(&t5, &w5, WvEvent::Focused);
                }
            })
            .with_on_page_load_handler(move |ev, _url| {
                let e = match ev {
                    PageLoadEvent::Started => WvEvent::LoadStarted,
                    PageLoadEvent::Finished => WvEvent::LoadFinished,
                };
                sender(&t1, &w1, e);
            })
            .with_document_title_changed_handler(move |title| sender(&t2, &w2, WvEvent::Title(title)))
            .with_navigation_handler(move |nav_url| {
                if is_allowed_navigation_url(&nav_url) {
                    sender(&t3, &w3, WvEvent::Navigated);
                    true
                } else {
                    log::warn!("WebView blocked navigation with disallowed scheme: {nav_url}");
                    false
                }
            })
            .with_new_window_req_handler(move |url, _features| {
                if is_safe_new_window_url(&url) {
                    sender(&t4, &w4, WvEvent::NewWindow(url));
                } else {
                    log::warn!("WebView blocked NewWindow request with disallowed scheme: {url}");
                }
                NewWindowResponse::Deny
            })
            .build_as_child(window.as_ref())
            .map_err(|e| format!("WebView creation failed: {e}"))?;

        log::info!("WebView created: {url} at {bounds:?}");
        Ok(Self {
            webview,
            rx,
            url: url.to_string(),
            title: String::new(),
            loading: true,
            load_started: Some(Instant::now()),
            can_back: false,
            can_forward: false,
            visible: true,
        })
    }

    #[cfg(not(feature = "webview"))]
    pub fn new(
        _window: &Arc<Window>,
        url: &str,
        _bounds: LogicalBounds,
        _waker: Option<winit::event_loop::EventLoopProxy<()>>,
    ) -> Result<Self, String> {
        let _ = url;
        Err("WebView requires --features webview".to_string())
    }

    /// Drain pending wry events and refresh derived state (URL, history flags).
    #[allow(dead_code)]
    pub fn poll_events(&mut self) -> PollOutcome {
        self.poll_events_filtered(false)
    }

    /// Like [`poll_events`], optionally ignoring `WvEvent::Focused` IPC (e.g.
    /// while the user is actively editing the address bar so untrusted page JS
    /// cannot hijack focus).
    pub fn poll_events_filtered(&mut self, ignore_focus: bool) -> PollOutcome {
        let mut out = PollOutcome::default();
        #[cfg(not(feature = "webview"))]
        let _ = ignore_focus;
        #[cfg(feature = "webview")]
        {
            while let Ok(ev) = self.rx.try_recv() {
                out.changed = true;
                match ev {
                    WvEvent::LoadStarted => {
                        self.loading = true;
                        self.load_started = Some(Instant::now());
                    }
                    WvEvent::LoadFinished => {
                        self.loading = false;
                        self.load_started = None;
                    }
                    WvEvent::Title(t) => self.title = t,
                    WvEvent::Navigated => {}
                    WvEvent::NewWindow(url) => {
                        if is_safe_new_window_url(&url) {
                            self.navigate(&url);
                        } else {
                            log::warn!("WebView blocked NewWindow navigation: {url}");
                        }
                    }
                    WvEvent::Focused => {
                        if !ignore_focus {
                            out.focus_clicked = true;
                        }
                    }
                }
            }
            // Main-frame URL (also catches pushState navigation, which fires no handler).
            if let Ok(u) = self.webview.url() {
                if !u.is_empty() && u != self.url {
                    self.url = u;
                    out.changed = true;
                }
            }
            let back = self.webview.can_go_back().unwrap_or(false);
            let fwd = self.webview.can_go_forward().unwrap_or(false);
            if back != self.can_back || fwd != self.can_forward {
                self.can_back = back;
                self.can_forward = fwd;
                out.changed = true;
            }
        }
        if self.loading {
            if self.load_started.is_some_and(|t| t.elapsed() > LOAD_TIMEOUT) {
                self.loading = false;
                self.load_started = None;
            }
            // Keep the progress animation ticking.
            out.changed = true;
        }
        out
    }

    pub fn navigate(&mut self, url: &str) {
        if !is_allowed_navigation_url(url) {
            log::warn!("WebView refused navigate() to disallowed URL: {url}");
            return;
        }
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.load_url(url);
        }
        self.url = url.to_string();
        self.title.clear();
        self.loading = true;
        self.load_started = Some(Instant::now());
    }

    pub fn reload(&mut self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.reload();
        }
        self.loading = true;
        self.load_started = Some(Instant::now());
    }

    pub fn stop(&mut self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.evaluate_script("window.stop()");
        }
        self.loading = false;
        self.load_started = None;
    }

    pub fn go_back(&self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.go_back();
        }
    }

    pub fn go_forward(&self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.go_forward();
        }
    }

    /// Give the native webview keyboard focus.
    pub fn focus(&self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.focus();
        }
    }

    /// Hand keyboard focus back to the winit window's view.
    pub fn focus_parent(&self) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.focus_parent();
        }
    }

    pub fn set_bounds(&self, bounds: LogicalBounds) {
        #[cfg(feature = "webview")]
        {
            let _ = self.webview.set_bounds(logical_rect(bounds));
        }
        let _ = bounds;
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        #[cfg(feature = "webview")]
        {
            if !visible {
                // Close DevTools before hiding to avoid orphaned inspector panels
                if self.webview.is_devtools_open() {
                    self.webview.close_devtools();
                }
            }
            let _ = self.webview.set_visible(visible);
        }
    }

    #[allow(dead_code)]
    pub fn close_devtools(&self) {
        #[cfg(feature = "webview")]
        {
            if self.webview.is_devtools_open() {
                self.webview.close_devtools();
            }
        }
    }
}

#[cfg(feature = "webview")]
fn logical_rect((x, y, w, h): LogicalBounds) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(x, y).into(),
        size: wry::dpi::LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{is_allowed_navigation_url, is_safe_new_window_url};

    #[test]
    fn new_window_allows_only_http_and_https() {
        assert!(is_safe_new_window_url("https://example.com/path"));
        assert!(is_safe_new_window_url("http://localhost:3000"));
        assert!(is_safe_new_window_url("HTTPS://EXAMPLE.COM"));
        assert!(!is_safe_new_window_url("about:blank"));
        assert!(!is_safe_new_window_url("file:///etc/passwd"));
        assert!(!is_safe_new_window_url("javascript:alert(1)"));
        assert!(!is_safe_new_window_url("ssh://evil.example"));
        assert!(!is_safe_new_window_url("custom-app://open"));
        assert!(!is_safe_new_window_url("https:///etc/passwd"));
        assert!(!is_safe_new_window_url("https://example.com/\nfoo"));
    }

    #[test]
    fn navigation_allowlist_permits_only_http_https_and_about_blank() {
        assert!(is_allowed_navigation_url("https://example.com/path"));
        assert!(is_allowed_navigation_url("http://localhost:8080"));
        assert!(is_allowed_navigation_url("about:blank"));
        assert!(is_allowed_navigation_url("ABOUT:BLANK"));

        for blocked in [
            "file:///etc/passwd",
            "ssh://evil.example",
            "javascript:alert(1)",
            "vscode://file/etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "blob:https://example.com/uuid",
            "view-source:https://example.com",
            "about:srcdoc",
            "https:///etc/passwd",
            "http://?q=1",
            "https://example.com/\r\ninjected",
        ] {
            assert!(
                !is_allowed_navigation_url(blocked),
                "expected {blocked:?} to be blocked"
            );
        }
    }
}
