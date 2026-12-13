//! Small WebView2 hooks: browser shortcuts inside pages, focus, cookies
//! that survive a restart, password autofill, colour scheme, z-order.

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{AcceleratorKeyPressedEventHandler, FocusChangedEventHandler, GetCookiesCompletedHandler};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
use windows::core::{BOOL, Interface};

fn down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// The browser command for a key press, as the toolbar's IPC message.
/// Same keys as ui/chrome.html, so they work wherever the focus is.
pub fn shortcut(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<&'static str> {
    const TAB: u32 = 0x09;
    const ESC: u32 = 0x1B;
    const LEFT: u32 = 0x25;
    const RIGHT: u32 = 0x27;
    const F5: u32 = 0x74;
    const F9: u32 = 0x78;
    const F6: u32 = 0x75;
    const F11: u32 = 0x7A;
    const HOME: u32 = 0x24;
    const SELECT: [&str; 9] = [
        r#"{"cmd":"select","n":1}"#, r#"{"cmd":"select","n":2}"#, r#"{"cmd":"select","n":3}"#,
        r#"{"cmd":"select","n":4}"#, r#"{"cmd":"select","n":5}"#, r#"{"cmd":"select","n":6}"#,
        r#"{"cmd":"select","n":7}"#, r#"{"cmd":"select","n":8}"#, r#"{"cmd":"select","n":9}"#,
    ];
    let letter = |c: char| vk == c as u32;
    Some(match () {
        _ if ctrl && shift && letter('T') => r#"{"cmd":"reopen"}"#,
        _ if ctrl && letter('T') => r#"{"cmd":"new"}"#,
        _ if ctrl && letter('W') => r#"{"cmd":"close"}"#,
        _ if ctrl && (letter('L') || letter('K')) => r#"{"cmd":"focus_url"}"#,
        _ if ctrl && letter('R') => r#"{"cmd":"reload"}"#,
        _ if ctrl && shift && letter('B') => r#"{"cmd":"toggle_bar"}"#,
        _ if ctrl && shift && letter('O') => r#"{"cmd":"page","page":"bookmarks"}"#,
        _ if ctrl && shift && letter('N') => r#"{"cmd":"private"}"#,
        _ if ctrl && letter('D') => r#"{"cmd":"bookmark"}"#,
        _ if ctrl && letter('H') => r#"{"cmd":"page","page":"history"}"#,
        _ if ctrl && letter('J') => r#"{"cmd":"page","page":"downloads"}"#,
        _ if ctrl && letter('N') => r#"{"cmd":"new"}"#,
        _ if ctrl && !shift && (0x31..=0x39).contains(&vk) => SELECT[(vk - 0x31) as usize],
        _ if ctrl && (vk == 0xBB || vk == 0x6B) => r#"{"cmd":"zoom","step":1}"#,
        _ if ctrl && (vk == 0xBD || vk == 0x6D) => r#"{"cmd":"zoom","step":-1}"#,
        _ if ctrl && (vk == 0x30 || vk == 0x60) => r#"{"cmd":"zoom","step":0}"#,
        _ if vk == F6 => r#"{"cmd":"focus_url"}"#,
        _ if vk == F11 => r#"{"cmd":"fullscreen"}"#,
        _ if alt && vk == HOME => r#"{"cmd":"home"}"#,
        _ if ctrl && vk == TAB && shift => r#"{"cmd":"cycle","dir":-1}"#,
        _ if ctrl && vk == TAB => r#"{"cmd":"cycle","dir":1}"#,
        _ if shift && vk == ESC => r#"{"cmd":"taskmgr"}"#,
        _ if vk == F5 => r#"{"cmd":"reload"}"#,
        _ if vk == F9 => r#"{"cmd":"reader"}"#,
        _ if alt && vk == LEFT => r#"{"cmd":"back"}"#,
        _ if alt && vk == RIGHT => r#"{"cmd":"forward"}"#,
        _ => return None,
    })
}

/// Send browser shortcuts pressed inside a page to `on_command`.
pub fn on_shortcuts(controller: &ICoreWebView2Controller, on_command: impl Fn(&'static str) + 'static) {
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP;
        let mut vk = 0u32;
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
        }
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
            return Ok(());
        }
        if let Some(cmd) = shortcut(vk, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU)) {
            unsafe { args.SetHandled(true)? };
            on_command(cmd);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
    }
}

/// Call `on_focus` when this WebView gets the keyboard focus (a click in the page).
pub fn on_focus(controller: &ICoreWebView2Controller, on_focus: impl Fn() + 'static) {
    let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
        on_focus();
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = controller.add_GotFocus(&handler, &mut token);
    }
}

/// Call `on_change(true/false)` when the page enters/leaves fullscreen
/// (a video's ⛶ button, YouTube's F key).
pub fn on_fullscreen(webview: &ICoreWebView2, on_change: impl Fn(bool) + 'static) {
    let handler = webview2_com::ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
        if let Some(sender) = sender {
            let mut full = BOOL(0);
            unsafe { sender.ContainsFullScreenElement(&mut full)? };
            on_change(full.as_bool());
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.add_ContainsFullScreenElementChanged(&handler, &mut token);
    }
}

/// Put a child WebView above its siblings (dropdowns over the page).
pub fn raise(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Edge's tracking prevention for the view's profile (normal or private):
/// "strict" also blocks most trackers' cookies and storage across sites.
pub fn set_tracking_prevention(webview: &ICoreWebView2, level: &str) {
    let level = match level {
        "strict" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
        "balanced" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
        "basic" => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
        _ => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE,
    };
    unsafe {
        if let Ok(p3) = webview
            .cast::<ICoreWebView2_13>()
            .and_then(|w| w.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile3>())
        {
            let _ = p3.SetPreferredTrackingPreventionLevel(level);
        }
    }
}

/// Main-frame navigations to an address with tracking parameters load the clean address instead.
pub fn on_navigation_strip_tracking(webview: &ICoreWebView2) {
    let handler = webview2_com::NavigationStartingEventHandler::create(Box::new(move |sender, args| {
        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
        let mut uri = windows::core::PWSTR::null();
        unsafe { args.Uri(&mut uri)? };
        if let Some(clean) = crate::privacy::clean_url(&webview2_com::take_pwstr(uri)) {
            unsafe {
                args.SetCancel(true)?;
                sender.Navigate(&windows::core::HSTRING::from(clean))?;
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.add_NavigationStarting(&handler, &mut token);
    }
}

/// Profile-wide options: password/form autofill and what `prefers-color-scheme` sites see.
pub fn apply_profile(webview: &ICoreWebView2, save_passwords: bool, site_scheme: &str) {
    unsafe {
        let Ok(profile) = webview.cast::<ICoreWebView2_13>().and_then(|w| w.Profile()) else { return };
        let scheme = match site_scheme {
            "dark" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
            "light" => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            _ => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
        };
        let _ = profile.SetPreferredColorScheme(scheme);
        if let Ok(p6) = profile.cast::<ICoreWebView2Profile6>() {
            let _ = p6.SetIsPasswordAutosaveEnabled(save_passwords);
            let _ = p6.SetIsGeneralAutofillEnabled(save_passwords);
        }
    }
}

/// Turn session cookies (deleted when the browser closes) into cookies that
/// last 30 days, so logins without "remember me" survive a restart, like
/// Chrome's "continue where you left off". `done` runs when finished.
pub fn keep_session_cookies(webview: &ICoreWebView2, done: impl FnOnce(usize) + 'static) {
    let mut done = Some(done);
    let result = unsafe {
        webview.cast::<ICoreWebView2_2>().and_then(|w| w.CookieManager()).and_then(|manager| {
            let mgr = manager.clone();
            let mut cb = done.take();
            let handler = GetCookiesCompletedHandler::create(Box::new(move |_hr, list| {
                let mut kept = 0;
                if let Some(list) = list {
                    let expires = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0)
                        + 30.0 * 86_400.0;
                    let mut count = 0u32;
                    list.Count(&mut count)?;
                    for i in 0..count {
                        let cookie = list.GetValueAtIndex(i)?;
                        let mut session = BOOL(0);
                        cookie.IsSession(&mut session)?;
                        if session.as_bool() && cookie.SetExpires(expires).is_ok() && mgr.AddOrUpdateCookie(&cookie).is_ok() {
                            kept += 1;
                        }
                    }
                }
                if let Some(cb) = cb.take() {
                    cb(kept);
                }
                Ok(())
            }));
            manager.GetCookies(windows::core::w!(""), &handler)
        })
    };
    if let (Err(_), Some(cb)) = (result, done.take()) {
        cb(0);
    }
}

#[cfg(test)]
mod tests {
    use super::shortcut;

    #[test]
    fn keys() {
        assert_eq!(shortcut('L' as u32, true, false, false), Some(r#"{"cmd":"focus_url"}"#));
        assert_eq!(shortcut('T' as u32, true, true, false), Some(r#"{"cmd":"reopen"}"#));
        assert_eq!(shortcut('L' as u32, false, false, false), None);
        assert_eq!(shortcut(0x25, false, false, true), Some(r#"{"cmd":"back"}"#));
    }
}

/// Mute or unmute everything a page plays.
pub fn set_muted(webview: &ICoreWebView2, muted: bool) {
    if let Ok(webview) = webview.cast::<ICoreWebView2_8>() {
        unsafe {
            let _ = webview.SetIsMuted(muted);
        }
    }
}

/// Call `on_change(url)` whenever the page's address changes, including
/// same-document navigations (YouTube, Gmail and other single-page apps change
/// the address with `history.pushState`, which fires no page load).
pub fn on_source_changed(webview: &ICoreWebView2, on_change: impl Fn(String) + 'static) {
    let handler = webview2_com::SourceChangedEventHandler::create(Box::new(move |sender, _| {
        if let Some(sender) = sender {
            let mut source = windows::core::PWSTR::null();
            unsafe { sender.Source(&mut source)? };
            on_change(webview2_com::take_pwstr(source));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.add_SourceChanged(&handler, &mut token);
    }
}

/// The address of the page's icon, whenever the page shows a new one.
pub fn on_favicon(webview: &ICoreWebView2, on_change: impl Fn(String) + 'static) {
    let Ok(w15) = webview.cast::<ICoreWebView2_15>() else { return };
    let handler = webview2_com::FaviconChangedEventHandler::create(Box::new(move |sender, _| {
        if let Some(w) = sender.and_then(|s| s.cast::<ICoreWebView2_15>().ok()) {
            let mut uri = windows::core::PWSTR::null();
            unsafe { w.FaviconUri(&mut uri)? };
            on_change(webview2_com::take_pwstr(uri));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = w15.add_FaviconChanged(&handler, &mut token);
    }
}

/// Ctrl+wheel, Ctrl+plus/minus and our own changes to the page zoom.
pub fn on_zoom(controller: &ICoreWebView2Controller, on_change: impl Fn(f64) + 'static) {
    let handler = webview2_com::ZoomFactorChangedEventHandler::create(Box::new(move |sender, _| {
        if let Some(c) = sender {
            let mut z = 1.0f64;
            unsafe { c.ZoomFactor(&mut z)? };
            on_change(z);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = controller.add_ZoomFactorChanged(&handler, &mut token);
    }
}
