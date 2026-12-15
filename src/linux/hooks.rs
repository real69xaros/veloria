//! The small page hooks of hooks.rs on WebKitGTK: browser shortcuts inside pages, focus,
//! fullscreen, mute, address / icon / zoom changes, cookies that survive a restart,
//! tracking prevention and the colour scheme sites see.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{
    CookieManagerExt, LoadEvent, NavigationPolicyDecisionExt, PolicyDecisionExt, PolicyDecisionType, URIRequestExt,
    WebViewExt, WebsiteDataManagerExt,
};

pub use crate::keys::shortcut;

type View = webkit2gtk::WebView;

/// A GDK key value as the Windows virtual-key code `shortcut` knows.
fn vk_of(key: gdk::keys::Key) -> Option<u32> {
    use gdk::keys::constants as k;
    let v = *key;
    let upper = *key.to_upper();
    if (*k::A..=*k::Z).contains(&upper) {
        return Some(upper - *k::A + 'A' as u32);
    }
    if (*k::_0..=*k::_9).contains(&v) {
        return Some(v - *k::_0 + 0x30);
    }
    Some(match key {
        k::Tab | k::ISO_Left_Tab => 0x09,
        k::Escape => 0x1B,
        k::Left => 0x25,
        k::Right => 0x27,
        k::Home => 0x24,
        k::F5 => 0x74,
        k::F6 => 0x75,
        k::F9 => 0x78,
        k::F11 => 0x7A,
        k::plus | k::equal => 0xBB,
        k::minus => 0xBD,
        k::KP_Add => 0x6B,
        k::KP_Subtract => 0x6D,
        k::KP_0 => 0x60,
        _ => return None,
    })
}

/// Send browser shortcuts pressed inside a page to `on_command`.
pub fn on_shortcuts(view: &View, on_command: impl Fn(&'static str) + 'static) {
    view.connect_key_press_event(move |_, ev| {
        let m = ev.state();
        let Some(vk) = vk_of(ev.keyval()) else { return glib::Propagation::Proceed };
        let (ctrl, shift, alt) = (
            m.contains(gdk::ModifierType::CONTROL_MASK),
            m.contains(gdk::ModifierType::SHIFT_MASK),
            m.contains(gdk::ModifierType::MOD1_MASK),
        );
        match shortcut(vk, ctrl, shift, alt) {
            Some(cmd) => {
                on_command(cmd);
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
}

/// Call `on_focus` when this view gets the keyboard focus (a click in the page).
pub fn on_focus(view: &View, on_focus: impl Fn() + 'static) {
    view.connect_focus_in_event(move |_, _| {
        on_focus();
        glib::Propagation::Proceed
    });
}

/// Call `on_change(true/false)` when the page enters/leaves fullscreen. The page fills
/// the view (the browser makes the view as big as the window); the GTK window itself
/// is put in fullscreen by the browser, not by WebKit.
pub fn on_fullscreen(view: &View, on_change: impl Fn(bool) + 'static) {
    let on_change = std::rc::Rc::new(on_change);
    let enter = on_change.clone();
    view.connect_enter_fullscreen(move |_| {
        enter(true);
        true // handled: do not let WebKit resize the toplevel itself
    });
    view.connect_leave_fullscreen(move |_| {
        on_change(false);
        true
    });
}

/// Put a view above its siblings (dropdowns over the page): the last child of a
/// `gtk::Fixed` is drawn on top, so the view moves to the end at the same place.
pub fn raise(view: View) {
    let Some(fixed) = view.parent().and_then(|p| p.downcast::<gtk::Fixed>().ok()) else { return };
    let (x, y) = (fixed.child_x(&view), fixed.child_y(&view));
    let visible = view.is_visible();
    fixed.remove(&view);
    fixed.put(&view, x, y);
    view.set_visible(visible);
}

/// Tracking prevention: WebKit's Intelligent Tracking Prevention (any level but "none").
pub fn set_tracking_prevention(view: &View, level: &str) {
    if let Some(manager) = view.website_data_manager() {
        manager.set_itp_enabled(level != "none" && !level.is_empty());
    }
}

/// Main-frame navigations to an address with tracking parameters load the clean address instead.
pub fn on_navigation_strip_tracking(view: &View) {
    view.connect_decide_policy(|view, decision, kind| {
        if kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let Some(nav) = decision.downcast_ref::<webkit2gtk::NavigationPolicyDecision>() else { return false };
        let uri = nav
            .navigation_action()
            .and_then(|a| a.request())
            .and_then(|r| URIRequestExt::uri(&r))
            .map(|u| u.to_string())
            .unwrap_or_default();
        match crate::privacy::clean_url(&uri) {
            Some(clean) => {
                decision.ignore();
                view.load_uri(&clean);
                true
            }
            None => false,
        }
    });
}

/// Profile-wide options. Passwords: WebKitGTK has no password manager, so nothing to switch.
/// The colour scheme sites see (`prefers-color-scheme`) follows GTK's dark-theme preference.
pub fn apply_profile(_view: &View, _save_passwords: bool, site_scheme: &str) {
    if let Some(settings) = gtk::Settings::default() {
        match site_scheme {
            "dark" => settings.set_gtk_application_prefer_dark_theme(true),
            "light" => settings.set_gtk_application_prefer_dark_theme(false),
            _ => {} // "auto": whatever the desktop says
        }
    }
}

/// Cookies are kept on disk in the profile (wry's WebContext), so logins survive a restart.
/// WebKit keeps session cookies (no expiry) in memory only; those are written back
/// with an expiry 30 days ahead, like Chrome's "continue where you left off".
pub fn keep_session_cookies(view: &View, done: impl FnOnce(usize) + 'static) {
    use glib::translate::{FromGlibPtrFull, ToGlibPtr};
    let Some(manager) = view.website_data_manager().and_then(|m| m.cookie_manager()) else {
        done(0);
        return;
    };
    // webkit_cookie_manager_get_all_cookies (WebKitGTK 2.42; the Rust bindings stop at 2.40).
    unsafe extern "C" {
        fn webkit_cookie_manager_get_all_cookies(
            manager: *mut webkit2gtk::ffi::WebKitCookieManager,
            cancellable: *mut gio::ffi::GCancellable,
            callback: gio::ffi::GAsyncReadyCallback,
            data: *mut std::ffi::c_void,
        );
        fn webkit_cookie_manager_get_all_cookies_finish(
            manager: *mut webkit2gtk::ffi::WebKitCookieManager,
            result: *mut gio::ffi::GAsyncResult,
            error: *mut *mut glib::ffi::GError,
        ) -> *mut glib::ffi::GList;
    }
    type Done = Box<dyn FnOnce(Vec<soup::Cookie>)>;
    unsafe extern "C" fn ready(source: *mut glib::gobject_ffi::GObject, result: *mut gio::ffi::GAsyncResult, data: *mut std::ffi::c_void) {
        let done: Box<Done> = unsafe { Box::from_raw(data.cast()) };
        let mut cookies = Vec::new();
        unsafe {
            let list = webkit_cookie_manager_get_all_cookies_finish(source.cast(), result, std::ptr::null_mut());
            let mut node = list;
            while !node.is_null() {
                cookies.push(soup::Cookie::from_glib_full((*node).data.cast::<soup::ffi::SoupCookie>()));
                node = (*node).next;
            }
            glib::ffi::g_list_free(list);
        }
        done(cookies);
    }
    let mgr = manager.clone();
    let done: Done = Box::new(move |cookies| {
        let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64 + 30 * 86_400;
        let Ok(date) = glib::DateTime::from_unix_utc(expires) else {
            done(0);
            return;
        };
        let mut kept = 0;
        for mut cookie in cookies {
            if cookie.expires().is_none() {
                cookie.set_expires(&date);
                mgr.add_cookie(&mut cookie, None::<&gio::Cancellable>, |_| {});
                kept += 1;
            }
        }
        done(kept);
    });
    unsafe {
        webkit_cookie_manager_get_all_cookies(manager.to_glib_none().0, std::ptr::null_mut(), Some(ready), Box::into_raw(Box::new(done)).cast());
    }
}

/// Mute or unmute everything a page plays.
pub fn set_muted(view: &View, muted: bool) {
    view.set_is_muted(muted);
}

/// Call `on_change(url)` whenever the page's address changes, including same-document
/// navigations (history.pushState).
pub fn on_source_changed(view: &View, on_change: impl Fn(String) + 'static) {
    view.connect_uri_notify(move |v| {
        if let Some(uri) = v.uri() {
            on_change(uri.to_string());
        }
    });
}

/// The address of the page's icon, after every page load (WebKitGTK gives the icon's
/// pixels, not its address: the page is asked for its `<link rel=icon>`).
pub fn on_favicon(view: &View, on_change: impl Fn(String) + 'static) {
    let on_change = std::rc::Rc::new(on_change);
    view.connect_load_changed(move |v, event| {
        if event != LoadEvent::Finished {
            return;
        }
        let Some(page) = v.uri().map(|u| u.to_string()).filter(|u| u.starts_with("http")) else { return };
        let cb = on_change.clone();
        const JS: &str = "(()=>{const l=document.querySelector('link[rel~=\"icon\" i],link[rel=\"apple-touch-icon\" i]');return l&&l.href?l.href:''})()";
        v.evaluate_javascript(JS, None, None, None::<&gio::Cancellable>, move |r| {
            let href = r.ok().map(|v| javascriptcore::ValueExt::to_str(&v).to_string()).filter(|s| s.starts_with("http"));
            let href = href.or_else(|| url::Url::parse(&page).ok().and_then(|u| u.join("/favicon.ico").ok()).map(String::from));
            if let Some(h) = href {
                cb(h);
            }
        });
    });
}

/// Ctrl+wheel, Ctrl+plus/minus and our own changes to the page zoom.
pub fn on_zoom(view: &View, on_change: impl Fn(f64) + 'static) {
    view.connect_zoom_level_notify(move |v| on_change(v.zoom_level()));
}
