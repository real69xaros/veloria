//! What differs between WebView2 (Windows) and WebKitGTK (Linux) in how views are
//! made and placed. main.rs calls the same names on both:
//!
//! - `build_child(&window)`: a child view of the browser window. Windows: a child
//!   HWND. Linux: a widget in one `gtk::Fixed` that fills the window (works on X11
//!   and Wayland; `build_as_child` is X11 only).
//! - Linux has no WebView2 builder options or memory levels: those calls do nothing.
//! - `view.webview()` / `view.controller()` / `view.environment()` give what the
//!   platform's hooks take (the WebKitWebView on Linux).

use tao::window::Window;
use wry::{WebView, WebViewBuilder};

pub trait BuildChild {
    fn build_child(self, window: &Window) -> wry::Result<WebView>;
}

#[cfg(windows)]
impl BuildChild for WebViewBuilder<'_> {
    fn build_child(self, window: &Window) -> wry::Result<WebView> {
        self.build_as_child(window)
    }
}

#[cfg(windows)]
pub use wry::MemoryUsageLevel;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use gtk::prelude::*;
    use std::cell::RefCell;
    use wry::{WebViewBuilderExtUnix, WebViewExtUnix};

    thread_local! {
        /// The container every view lives in (UI thread only).
        static FIXED: RefCell<Option<gtk::Fixed>> = const { RefCell::new(None) };
    }

    /// The `gtk::Fixed` that fills the window, made on first use.
    pub fn container(window: &Window) -> gtk::Fixed {
        use tao::platform::unix::WindowExtUnix;
        FIXED.with(|f| {
            f.borrow_mut()
                .get_or_insert_with(|| {
                    let fixed = gtk::Fixed::new();
                    match window.default_vbox() {
                        Some(vbox) => vbox.pack_start(&fixed, true, true, 0),
                        None => window.gtk_window().add(&fixed),
                    }
                    fixed.show_all();
                    fixed
                })
                .clone()
        })
    }

    impl BuildChild for WebViewBuilder<'_> {
        fn build_child(self, window: &Window) -> wry::Result<WebView> {
            let fixed = container(window);
            self.build_gtk(&fixed)
        }
    }

    /// WebView2's memory levels; WebKitGTK manages its own memory.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MemoryUsageLevel {
        Normal,
        Low,
    }

    /// WebView2-only builder options, accepted and ignored.
    pub trait BuilderShim: Sized {
        fn with_additional_browser_args<S: Into<String>>(self, _args: S) -> Self {
            self
        }
        fn with_browser_extensions_enabled(self, _on: bool) -> Self {
            self
        }
    }
    impl BuilderShim for WebViewBuilder<'_> {}

    /// The WebKitWebView behind a view, under the names the Windows code uses.
    pub trait ViewShim {
        fn controller(&self) -> webkit2gtk::WebView;
        fn environment(&self) -> webkit2gtk::WebView;
        fn hwnd(&self) -> webkit2gtk::WebView;
        fn set_memory_usage_level(&self, _level: MemoryUsageLevel) -> wry::Result<()> {
            Ok(())
        }
    }
    impl ViewShim for WebView {
        fn controller(&self) -> webkit2gtk::WebView {
            self.webview()
        }
        fn environment(&self) -> webkit2gtk::WebView {
            self.webview()
        }
        fn hwnd(&self) -> webkit2gtk::WebView {
            self.webview()
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{BuilderShim, MemoryUsageLevel, ViewShim};
