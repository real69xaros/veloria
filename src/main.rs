//! Veloria: a small browser shell on WebView2 that keeps RAM low.
//!
//! - only a few tabs keep a live WebView; background tabs are suspended,
//!   their memory trimmed to the pagefile, then discarded
//! - tabs are unloaded early when the whole system runs low on RAM
//! - network adblock (adblock-rust) + element hiding
//! - Edge-style efficiency mode for background renderers
//! - reader view (Readability.js) and a per-tab task manager
//!
//! Every optimization is controlled from settings.toml / the settings page.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock;
mod bookmarks;
mod downloads;
mod extensions;
mod history;
#[cfg(windows)]
mod hooks;
#[cfg(target_os = "linux")]
#[path = "linux/hooks.rs"]
mod hooks;
mod keys;
mod memory;
mod platform;
mod privacy;
#[cfg(windows)]
mod procs;
#[cfg(target_os = "linux")]
#[path = "linux/procs.rs"]
mod procs;
mod reader;
#[cfg(windows)]
mod install;
#[cfg(target_os = "linux")]
#[path = "linux/install.rs"]
mod install;
mod settings;
mod ubo;
mod update;

use adblock::{SharedBlocker, TabHooks};
use serde::Serialize;
use serde_json::{Value, json};
use settings::{Settings, THEMES, theme_css};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_3, ICoreWebView2_8};
#[cfg(windows)]
use webview2_com::TrySuspendCompletedHandler;
#[cfg(windows)]
use windows::core::{BOOL, Interface};
use platform::{BuildChild, MemoryUsageLevel};
#[cfg(target_os = "linux")]
use platform::{BuilderShim, ViewShim};
use wry::http::Request;
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};
#[cfg(windows)]
use wry::{WebViewBuilderExtWindows, WebViewExtWindows};
#[cfg(target_os = "linux")]
use wry::WebViewExtUnix;

/// Height of the tab strip + toolbar, in logical pixels (must match ui/chrome.html).
const CHROME_H: f64 = 78.0;
const TICK: Duration = Duration::from_secs(2);

const CHROME_HTML: &str = include_str!("../ui/chrome.html");
const SETTINGS_HTML: &str = include_str!("../ui/settings.html");
const PAGES_HTML: &str = include_str!("../ui/pages.html");
const TASKMGR_HTML: &str = include_str!("../ui/taskmgr.html");
const INJECT_JS: &str = include_str!("../ui/inject.js");
const EXT_POPUP_JS: &str = include_str!("../ui/ext-popup.js");
const OYO_WRAPPER_JS: &str = include_str!("../ui/oyo-wrapper.js");
const OYO_JS: &str = include_str!("../ui/vendor/oyo.user.js");
const POPUP_HTML: &str = include_str!("../ui/popup.html");
const ICONS_JS: &str = include_str!("../ui/icons.js");
const LOGO_SVG: &str = include_str!("../assets/logo.svg");
/// Address of the settings page, which opens as a tab of its own.
const SETTINGS_URL: &str = "veloria://settings";
/// The settings address before the rename (old sessions and history).
const OLD_SETTINGS_URL: &str = "featherweight://settings";
/// Height of one row in ui/popup.html (+ its padding and border).
const POPUP_ROW: f64 = 36.0;
/// Row height of the tab right-click menu (ui/popup.html .menu .row).
const MENU_ROW: f64 = 32.0;
const POPUP_PAD: f64 = 12.0;
/// Session cookies are made persistent this often (and on close).
const KEEP_COOKIES_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often the open tab gets a short "low memory" signal, so Chromium runs
/// garbage collection and drops caches (pages like YouTube grow over time).
const MEMORY_PULSE_EVERY: Duration = Duration::from_secs(10 * 60);
const MEMORY_PULSE_LENGTH: Duration = Duration::from_secs(3);

enum UserEvent {
    Chrome(String),
    Overlay(String),
    /// From ui/popup.html (address bar suggestions, extensions menu).
    Popup(String),
    Title(u64, String),
    /// (tab, url, page finished loading)
    Url(u64, String, bool),
    /// A page's content got the keyboard focus: close dropdowns.
    ContentFocused,
    /// (tab, page is now fullscreen)
    Fullscreen(u64, bool),
    /// (tab, address) also for same-document navigations
    Source(u64, String),
    #[cfg_attr(not(windows), allow(dead_code))]
    ExtDownloaded(Result<extensions::Record, String>),
    /// (store id, WebView2 id or error)
    ExtAdded(String, Result<String, String>),
    ExtList(Vec<(String, String, bool)>),
    ExtChanged,
    /// Session cookies were made persistent; the number is how many.
    CookiesKept(usize),
    NewTab(String),
    Suspended(u64, bool),
    Renderers(Vec<procs::Renderer>),
    Filters(Result<Option<adblock::BuiltEngine>, String>),
    Reader(u64, String),
    /// The WebView2 browser process exited: every view is dead.
    BrowserDied,
    /// A tab's renderer crashed or hung.
    TabCrashed(u64),
    /// (tab, zoom factor) after Ctrl+wheel, Ctrl+plus/minus or our own change.
    Zoom(u64, f64),
    /// (tab, address of the page's icon).
    Favicon(u64, String),
    /// (tab, message) from one of the browser's own pages (ui/pages.html).
    Page(u64, String),
    Download(downloads::Event),
    /// Another launch (a link from another app, the Start menu) asks for these pages.
    OpenUrls(Vec<String>),
    Update(Result<update::Outcome, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum TabState {
    Active,
    Hidden,
    Suspended,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    TaskManager,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PopupMode {
    Suggest,
    Extensions,
    TabMenu,
    Downloads,
    /// A notification card.
    Toast,
}

/// A page or extension asks for a new window.
/// - A real pop-up (window.open with a size: sign-in, payment, chat windows) and any window an
///   extension opens (Bitwarden's passkey and unlock windows, `chrome-extension://…`) get their
///   own window: window.opener and window.close() work, and extension pages, made for a small
///   window, are drawn properly (as a tab they came out broken).
/// - Plain links with target=_blank become tabs.
fn new_window(proxy: &EventLoopProxy<UserEvent>, url: String, sized: bool) -> NewWindowResponse {
    if sized || url.starts_with("chrome-extension://") {
        return NewWindowResponse::Allow;
    }
    let _ = proxy.send_event(UserEvent::NewTab(url));
    NewWindowResponse::Deny
}

/// The look of a notification, from its wording.
fn toast_kind(text: &str) -> &'static str {
    let t = text.to_lowercase();
    if t.contains("απέτυχε") || t.contains("σφάλμα") {
        "err"
    } else if ["ολοκληρώθηκε", "προστέθηκε", "αφαιρέθηκε", "διαγράφηκε", "εγκαταστάθηκε", "κατέβηκε", "εισαγωγή από", "φορτώθηκε ξανά"].iter().any(|w| t.contains(w)) {
        "ok"
    } else if ["χαμηλή μνήμη", "ανενεργό", "δεν "].iter().any(|w| t.contains(w)) {
        "warn"
    } else {
        "info"
    }
}

struct Tab {
    id: u64,
    url: String,
    title: String,
    /// The browser's own settings page.
    internal: bool,
    view: Option<WebView>,
    state: TabState,
    last_active: Instant,
    hidden_since: Instant,
    pinned: bool,
    audio: bool,
    hooks: TabHooks,
    /// Set while the tab shows reader view: the article's original URL.
    reader_of: Option<String>,
    frame_id: Option<u32>,
    mem_bytes: u64,
    eco: bool,
    trimmed: bool,
    muted: bool,
    /// Between a page load's Started and Finished (the bar shows a spinner).
    loading: bool,
    /// InPrivate: no history, no session, cookies forgotten when closed.
    private: bool,
    /// Page zoom (1.0 = 100%); remembered per site.
    zoom: f64,
}

impl Tab {
    fn mem_mb(&self) -> f64 {
        self.mem_bytes as f64 / (1024.0 * 1024.0)
    }
}

struct App {
    window: Window,
    proxy: EventLoopProxy<UserEvent>,
    ctx: WebContext,
    data_dir: PathBuf,
    settings: Settings,
    /// Browser args the running WebView2 environment was created with.
    /// Changing them needs a restart.
    env_args: String,
    /// `browser_args()` of the settings the browser started with.
    started_args: String,
    chrome: WebView,
    /// Dropdown under the toolbar: address bar suggestions / extensions menu.
    /// Dropdown for suggestions and menus. Built on first use, destroyed after a minute unused.
    popup: Option<WebView>,
    /// The popup page has loaded and runs scripts.
    popup_ready: bool,
    /// Scripts and a show that wait for the popup page to load.
    popup_pending: Vec<String>,
    popup_show: Option<(PopupMode, Rect)>,
    popup_idle_since: Instant,
    popup_mode: Option<PopupMode>,
    /// An extension's own popup page (its toolbar menu).
    ext_popup: Option<WebView>,
    history: history::History,
    bookmarks: bookmarks::Bookmarks,
    downloads: downloads::Downloads,
    /// The bookmarks bar is shown (setting on and something on it).
    bookmark_bar: bool,
    /// Zoom per site (host -> factor), `zoom.json`.
    zooms: HashMap<String, f64>,
    /// Site → address of its icon, for the new tab page.
    favicons: HashMap<String, String>,
    /// Address bar suggestions last shown (for picking with the keyboard).
    suggestions: Vec<history::Suggestion>,
    extensions: Vec<extensions::Record>,
    /// Recently closed tabs, for Ctrl+Shift+T.
    closed: Vec<String>,
    session_saved: String,
    last_cookie_keep: Instant,
    last_memory_pulse: Instant,
    /// When the current pulse ends (the open tab goes back to normal).
    pulse_until: Option<Instant>,
    minimized: bool,
    /// Set when the window was closed and we wait for cookies to be saved.
    closing: Option<Instant>,
    /// A page (video) fills the whole screen; the bar is hidden.
    fullscreen: bool,
    overlay: Option<(Overlay, WebView)>,
    tabs: Vec<Tab>,
    active: Option<u64>,
    next_id: u64,
    meter: memory::Meter,
    mem_mb: Option<u64>,
    sys_mem: Option<(u32, u64, u64)>,
    blocker: SharedBlocker,
    adblock_status: String,
    renderers: Vec<procs::Renderer>,
    eco_pids: HashSet<u32>,
    trimmed_pids: HashSet<u32>,
    debug_stats: bool,
    next_update_check: Instant,
    update_status: String,
    /// Set when the app should exit (after a relaunch or on close).
    quit: bool,
}

fn logical_size(window: &Window) -> LogicalSize<f64> {
    window.inner_size().to_logical(window.scale_factor())
}

fn chrome_bounds(window: &Window) -> Rect {
    let size = logical_size(window);
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(size.width, chrome_h()).into(),
    }
}

fn content_bounds(window: &Window) -> Rect {
    let size = logical_size(window);
    Rect {
        position: LogicalPosition::new(0.0, chrome_h()).into(),
        size: LogicalSize::new(size.width, (size.height - chrome_h()).max(0.0)).into(),
    }
}

/// Turn what the user typed into a URL: keep real URLs, add https:// to bare
/// domains, send everything else to the search engine.
/// The browser's own pages besides settings, opened as `veloria://<name>`.
const PAGES: &[&str] = &["bookmarks", "history", "downloads", "newtab"];

fn page_of(url: &str) -> Option<&'static str> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("veloria://").or_else(|| lower.strip_prefix("about:"))?;
    let rest = rest.trim_end_matches('/');
    PAGES.iter().copied().find(|p| *p == rest)
}

fn page_title(page: &str) -> &'static str {
    match page {
        "bookmarks" => "Σελιδοδείκτες",
        "history" => "Ιστορικό",
        "downloads" => "Λήψεις",
        _ => "Νέα καρτέλα",
    }
}

fn normalize_url(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return "about:blank".into();
    }
    if let Some(page) = page_of(text) {
        return format!("veloria://{page}");
    }
    if text.eq_ignore_ascii_case(SETTINGS_URL) || text.eq_ignore_ascii_case(OLD_SETTINGS_URL) || text.eq_ignore_ascii_case("about:settings") {
        return SETTINGS_URL.into();
    }
    if let Ok(url) = url::Url::parse(text) {
        if matches!(url.scheme(), "http" | "https" | "about" | "file" | "data" | "chrome-extension") {
            return url.into();
        }
    }
    let looks_like_host = !text.contains(' ')
        && (text.contains('.') || text.starts_with("localhost"))
        && !text.ends_with('.');
    if looks_like_host {
        // Local servers and routers rarely speak https.
        let host = text.split(['/', ':', '?', '#']).next().unwrap_or_default();
        let local = host == "localhost"
            || host.ends_with(".localhost")
            || host.ends_with(".local")
            || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_private() || ip.is_loopback());
        let scheme = if local { "http" } else { "https" };
        if let Ok(url) = url::Url::parse(&format!("{scheme}://{text}")) {
            if url.host_str().is_some_and(|h| h.contains('.') || h == "localhost") {
                return url.into();
            }
        }
    }
    search_url(text)
}

fn search_url(text: &str) -> String {
    url::Url::parse_with_params("https://duckduckgo.com/", &[("q", text.trim())])
        .map(String::from)
        .unwrap_or_else(|_| "about:blank".into())
}

/// A UI page with the theme's colours filled in.
fn themed(html: &str, theme: &str) -> String {
    html.replace("/*THEME*/", &theme_css(theme))
        .replace("/*ICONS*/", ICONS_JS)
        .replace("<!--LOGO-->", LOGO_SVG)
}

fn themes_json() -> Value {
    THEMES
        .iter()
        .map(|t| json!({ "id": t.id, "name": t.name, "colors": t.colors }))
        .collect()
}

fn inject_script(settings: &Settings) -> String {
    let config = serde_json::to_string(settings).unwrap_or_else(|_| "{}".into());
    // A local, not a window property: pages must not read the user's settings (or fingerprint them).
    let mut script = format!("{{\nconst __FW = {config};\n{INJECT_JS}\n}}");
    if settings.scripts.youtube_optimizer {
        script.push('\n');
        script.push_str(&OYO_WRAPPER_JS.replace("/*OYO*/", OYO_JS));
    }
    script
}

#[cfg(target_os = "linux")]
fn playing_audio(view: &WebView) -> bool {
    use webkit2gtk::WebViewExt;
    view.webview().is_playing_audio()
}

/// WebKitGTK cannot freeze a page: the tab stays as it is until it is discarded.
#[cfg(target_os = "linux")]
fn try_suspend(_view: &WebView, proxy: &EventLoopProxy<UserEvent>, id: u64) {
    let _ = proxy.send_event(UserEvent::Suspended(id, false));
}

#[cfg(windows)]
fn playing_audio(view: &WebView) -> bool {
    let Ok(wv) = view.webview().cast::<ICoreWebView2_8>() else {
        return false;
    };
    let mut playing = BOOL(0);
    unsafe { wv.IsDocumentPlayingAudio(&mut playing).is_ok() && playing.as_bool() }
}

#[cfg(windows)]
fn try_suspend(view: &WebView, proxy: &EventLoopProxy<UserEvent>, id: u64) {
    let Ok(wv) = view.webview().cast::<ICoreWebView2_3>() else {
        let _ = proxy.send_event(UserEvent::Suspended(id, false));
        return;
    };
    let proxy = proxy.clone();
    let handler = TrySuspendCompletedHandler::create(Box::new(move |result, ok| {
        let _ = proxy.send_event(UserEvent::Suspended(id, result.is_ok() && ok));
        Ok(())
    }));
    // If the call fails the handler never runs; the tick retries later.
    let _ = unsafe { wv.TrySuspend(&handler) };
}

impl App {
    // ----- tabs --------------------------------------------------------------

    /// Hooks every page view gets: shortcuts, focus, crash recovery.
    fn hook_view(&self, view: &WebView, id: u64) {
        let p = self.proxy.clone();
        downloads::attach(&view.webview(), move |event| {
            let _ = p.send_event(UserEvent::Download(event));
        });
        let p = self.proxy.clone();
        hooks::on_zoom(&view.controller(), move |z| {
            let _ = p.send_event(UserEvent::Zoom(id, z));
        });
        hooks::set_tracking_prevention(&view.webview(), &self.settings.privacy.tracking_prevention);
        if self.settings.privacy.strip_tracking {
            hooks::on_navigation_strip_tracking(&view.webview());
        }
        let p = self.proxy.clone();
        hooks::on_favicon(&view.webview(), move |uri| {
            let _ = p.send_event(UserEvent::Favicon(id, uri));
        });
        let p = self.proxy.clone();
        hooks::on_source_changed(&view.webview(), move |url| {
            let _ = p.send_event(UserEvent::Source(id, url));
        });
        if self.tabs.iter().any(|t| t.id == id && t.muted) {
            hooks::set_muted(&view.webview(), true);
        }
        let p = self.proxy.clone();
        hooks::on_fullscreen(&view.webview(), move |full| {
            let _ = p.send_event(UserEvent::Fullscreen(id, full));
        });
        let p = self.proxy.clone();
        hooks::on_shortcuts(&view.controller(), move |cmd| {
            let _ = p.send_event(UserEvent::Chrome(cmd.to_string()));
        });
        let p = self.proxy.clone();
        hooks::on_focus(&view.controller(), move || {
            let _ = p.send_event(UserEvent::ContentFocused);
        });
        let p = self.proxy.clone();
        procs::on_process_failed(&view.webview(), move |failure| {
            let _ = p.send_event(match failure {
                procs::Failure::Browser => UserEvent::BrowserDied,
                procs::Failure::Renderer => UserEvent::TabCrashed(id),
            });
        });
    }

    /// The settings page as a tab.
    fn build_settings_view(&mut self, id: u64) -> wry::Result<WebView> {
        let proxy = self.proxy.clone();
        let init = format!(
            "window.__SETTINGS = {}; window.__ADBLOCK = {}; window.__THEMES = {}; window.__EXT = {}; window.__APP = {};",
            serde_json::to_string(&self.settings).unwrap_or_else(|_| "{}".into()),
            json!({ "rules": self.blocker.borrow().rules, "status": self.adblock_status }),
            themes_json(),
            self.extensions_json(),
            json!({ "version": install::VERSION, "installed": install::is_installed_copy(), "update": self.update_status }),
        );
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_focused(false)
            .with_html(themed(SETTINGS_HTML, &self.settings.appearance.theme))
            .with_bounds(content_bounds(&self.window))
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_initialization_script(init)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = proxy.send_event(UserEvent::Overlay(req.into_body()));
            })
            .build_child(&self.window)?;
        self.hook_view(&view, id);
        Ok(view)
    }

    fn build_tab_view(&mut self, id: u64, url: &str, hooks: &TabHooks) -> wry::Result<WebView> {
        if url == SETTINGS_URL {
            return self.build_settings_view(id);
        }
        if let Some(page) = page_of(url) {
            return self.build_page_view(id, page);
        }
        let (p1, p2, p3) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let nav_hooks = hooks.clone();
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_focused(false)
            .with_url(url)
            .with_bounds(content_bounds(&self.window))
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_incognito(self.tabs.iter().any(|t| t.id == id && t.private))
            .with_hotkeys_zoom(true)
            .with_initialization_script(inject_script(&self.settings))
            .with_navigation_handler(move |url| {
                // Main-frame navigation: the adblock needs the page URL as the
                // request source, and the blocked counter starts over.
                *nav_hooks.page_url.borrow_mut() = url;
                nav_hooks.blocked.set(0);
                true
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p1.send_event(UserEvent::Title(id, title));
            })
            .with_on_page_load_handler(move |event, url| {
                let finished = matches!(event, PageLoadEvent::Finished);
                let _ = p2.send_event(UserEvent::Url(id, url, finished));
            })
            .with_new_window_req_handler(move |url, features| new_window(&p3, url, features.size.is_some()))
            .build_child(&self.window)?;
        self.hook_view(&view, id);
        if self.settings.adblock.enabled {
            let _ = adblock::attach(
                &view.webview(),
                &view.environment(),
                &self.blocker,
                hooks,
                self.settings.exceptions.clone(),
                self.settings.adblock.cosmetic,
                self.settings.privacy.gpc,
            );
        }
        Ok(view)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn active_view(&self) -> Option<&WebView> {
        let id = self.active?;
        self.tabs.iter().find(|t| t.id == id)?.view.as_ref()
    }

    fn new_tab(&mut self, url: &str) {
        let id = self.push_tab(url, None, false);
        self.activate(id);
    }

    /// Add a tab without loading it (it loads when activated).
    fn push_tab(&mut self, url: &str, title: Option<&str>, pinned: bool) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let now = Instant::now();
        let url = normalize_url(url);
        let internal = url == SETTINGS_URL || page_of(&url).is_some();
        self.tabs.push(Tab {
            id,
            hooks: TabHooks::new(&url),
            internal,
            title: title.map(str::to_string).unwrap_or_else(|| {
                if url == SETTINGS_URL { "Ρυθμίσεις".into() } else { page_title(page_of(&url).unwrap_or("newtab")).into() }
            }),
            url,
            view: None,
            state: TabState::Discarded,
            last_active: now,
            hidden_since: now,
            pinned,
            audio: false,
            reader_of: None,
            frame_id: None,
            mem_bytes: 0,
            eco: false,
            trimmed: false,
            loading: false,
            muted: false,
            private: false,
            zoom: 1.0,
        });
        id
    }

    /// The settings tab: switch to it, or open it.
    fn open_settings(&mut self, section: Option<&str>) {
        let existing = self.tabs.iter().find(|t| t.url == SETTINGS_URL).map(|t| t.id);
        match existing {
            Some(id) => self.activate(id),
            None => self.new_tab(SETTINGS_URL),
        }
        if let (Some(section), Some(view)) = (section, self.active_view()) {
            let _ = view.evaluate_script(&format!("window.goto && goto({})", json!(section)));
        }
    }

    fn cycle_tab(&mut self, dir: i64) {
        let n = self.tabs.len() as i64;
        if n == 0 {
            return;
        }
        let i = self.active.and_then(|id| self.index_of(id)).unwrap_or(0) as i64;
        let next = self.tabs[(i + dir).rem_euclid(n) as usize].id;
        self.activate(next);
    }

    fn focus_url(&self) {
        let _ = self.chrome.focus();
        let _ = self.chrome.evaluate_script("window.focusUrl && focusUrl()");
    }

    // ----- session (tabs of last time) ----------------------------------------

    fn session_json(&self) -> String {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .filter(|t| !t.private)
            .map(|t| json!({ "url": t.reader_of.as_deref().unwrap_or(&t.url), "title": t.title, "pinned": t.pinned }))
            .collect();
        let active = self.active.and_then(|id| self.tabs.iter().filter(|t| !t.private).position(|t| t.id == id));
        json!({ "tabs": tabs, "active": active }).to_string()
    }

    fn save_session(&mut self) {
        let json = self.session_json();
        if json != self.session_saved && std::fs::write(self.data_dir.join("session.json"), &json).is_ok() {
            self.session_saved = json;
        }
    }

    /// Reopen last time's tabs, all unloaded except the active one.
    fn restore_session(&mut self) -> bool {
        let Some(session) = std::fs::read_to_string(self.data_dir.join("session.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        else {
            return false;
        };
        let Some(tabs) = session.get("tabs").and_then(Value::as_array).filter(|t| !t.is_empty()) else {
            return false;
        };
        let mut ids = Vec::new();
        for t in tabs {
            let Some(url) = t.get("url").and_then(Value::as_str) else { continue };
            let url = if url == OLD_SETTINGS_URL { SETTINGS_URL } else { url };
            let title = t.get("title").and_then(Value::as_str);
            let pinned = t.get("pinned").and_then(Value::as_bool).unwrap_or(false);
            ids.push(self.push_tab(url, title, pinned));
        }
        let active = session.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
        match ids.get(active).or(ids.last()) {
            Some(&id) => {
                self.activate(id);
                true
            }
            None => false,
        }
    }

    /// Every few minutes the open tab is told memory is low for a moment, so a
    /// page that has been open for hours does not keep everything it ever used.
    fn memory_pulse(&mut self, now: Instant) {
        if let Some(until) = self.pulse_until {
            if now >= until {
                self.pulse_until = None;
                if !self.minimized {
                    if let Some(view) = self.active_view() {
                        let _ = view.set_memory_usage_level(MemoryUsageLevel::Normal);
                    }
                }
            }
            return;
        }
        if self.minimized || self.last_memory_pulse.elapsed() < MEMORY_PULSE_EVERY {
            return;
        }
        self.last_memory_pulse = now;
        if let Some(view) = self.active_view() {
            let _ = view.set_memory_usage_level(MemoryUsageLevel::Low);
            self.pulse_until = Some(now + MEMORY_PULSE_LENGTH);
        }
    }

    /// A minimized window needs no memory for drawing: the open tab goes low too.
    fn on_minimized(&mut self) {
        let minimized = self.window.is_minimized();
        if minimized == self.minimized {
            return;
        }
        self.minimized = minimized;
        let level = if minimized { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
        if let Some(view) = self.active_view() {
            let _ = view.set_memory_usage_level(level);
        }
    }

    fn hide(&mut self, id: u64) {
        if let Some(tab) = self.tab_mut(id) {
            if let Some(view) = &tab.view {
                let _ = view.set_visible(false);
                // Background tabs give memory back right away, not only once suspended.
                let _ = view.set_memory_usage_level(MemoryUsageLevel::Low);
                tab.state = TabState::Hidden;
            }
            tab.hidden_since = Instant::now();
        }
    }

    /// Create the WebView of a discarded tab again (reload from its URL).
    fn revive(&mut self, index: usize) {
        let id = self.tabs[index].id;
        let url = self.tabs[index].url.clone();
        let hooks = self.tabs[index].hooks.clone();
        *hooks.page_url.borrow_mut() = url.clone();
        hooks.blocked.set(0);
        match self.build_tab_view(id, &url, &hooks) {
            Ok(view) => {
                self.tabs[index].view = Some(view);
                self.tabs[index].reader_of = None;
                self.tabs[index].frame_id = None;
            }
            Err(err) => eprintln!("could not create tab {id}: {err}"),
        }
    }

    fn activate(&mut self, id: u64) {
        if self.active != Some(id) {
            self.set_fullscreen(false);
        }
        self.close_overlay();
        self.hide_popup();
        self.close_ext_popup();
        if let Some(prev) = self.active.filter(|&prev| prev != id) {
            self.hide(prev);
        }
        let Some(index) = self.index_of(id) else { return };
        if self.tabs[index].view.is_none() {
            self.revive(index);
        }
        let tab = &mut self.tabs[index];
        if let Some(view) = &tab.view {
            // Making a suspended WebView visible resumes it.
            let _ = view.set_memory_usage_level(MemoryUsageLevel::Normal);
            let _ = view.set_visible(true);
            // The new tab page leaves the focus in the address bar: taking it here
            // made the bar let go of what was being typed.
            if page_of(&tab.url) != Some("newtab") {
                let _ = view.focus();
            }
        }
        tab.state = TabState::Active;
        tab.last_active = Instant::now();
        self.active = Some(id);
        self.enforce_alive_limit();
        self.push_state();
    }

    fn close_tab(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else { return };
        let tab = self.tabs.remove(index);
        if !tab.internal && !tab.private {
            self.closed.push(tab.reader_of.unwrap_or(tab.url));
            if self.closed.len() > 25 {
                self.closed.remove(0);
            }
        }
        if self.active == Some(id) {
            self.active = None;
            if self.tabs.is_empty() {
                let home = self.settings.home.clone();
                self.new_tab(&home);
                return;
            }
            let next = self.tabs[index.min(self.tabs.len() - 1)].id;
            self.activate(next);
        } else {
            self.push_state();
        }
    }

    fn discard(tab: &mut Tab) {
        tab.view = None; // dropping the WebView frees its renderer
        tab.loading = false;
        tab.state = TabState::Discarded;
        tab.frame_id = None;
        tab.mem_bytes = 0;
        tab.eco = false;
        tab.trimmed = false;
        tab.reader_of = None;
    }

    fn discard_tab(&mut self, id: u64) {
        if self.active == Some(id) {
            return;
        }
        if let Some(tab) = self.tab_mut(id) {
            Self::discard(tab);
        }
        self.push_state();
    }

    /// Firefox-style unload ranking: the tab that has been idle longest and
    /// holds the most memory goes first. Never the active tab, pinned tabs,
    /// or (if set) tabs playing sound.
    fn pick_victim(&self) -> Option<usize> {
        let now = Instant::now();
        let keep_audio = self.settings.tabs.keep_audio_tabs;
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| Some(t.id) != self.active && !t.pinned && t.view.is_some())
            .filter(|(_, t)| !(keep_audio && t.audio))
            .map(|(i, t)| {
                let idle = now.duration_since(t.hidden_since.max(t.last_active)).as_secs_f64() + 1.0;
                (i, idle * (1.0 + t.mem_mb() / 100.0))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Keep at most `max_alive` live WebViews.
    fn enforce_alive_limit(&mut self) {
        loop {
            let alive = self.tabs.iter().filter(|t| t.view.is_some()).count();
            if alive <= self.settings.tabs.max_alive {
                break;
            }
            match self.pick_victim() {
                Some(i) => Self::discard(&mut self.tabs[i]),
                None => break,
            }
        }
    }

    /// When the whole system is short of RAM, unload one tab per tick.
    fn relieve_memory_pressure(&mut self) {
        let limit = u32::from(self.settings.tabs.low_memory_percent);
        let Some((load, _, _)) = self.sys_mem else { return };
        if limit == 0 || load < limit {
            return;
        }
        if let Some(i) = self.pick_victim() {
            let title = self.tabs[i].title.clone();
            Self::discard(&mut self.tabs[i]);
            self.toast(&format!("Χαμηλή μνήμη: αποδεσμεύτηκε το «{title}»"));
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.drop_idle_popup(now);
        if now >= self.next_update_check {
            self.next_update_check = now + Duration::from_secs(24 * 3600);
            if self.settings.updates.auto && install::is_installed_copy() {
                self.check_update();
            }
        }
        let suspend_after = Duration::from_secs(self.settings.tabs.suspend_after_secs);
        let discard_after = Duration::from_secs(self.settings.tabs.discard_after_mins * 60);
        let keep_audio = self.settings.tabs.keep_audio_tabs;

        for tab in self.tabs.iter_mut() {
            let Some(view) = &tab.view else { continue };
            tab.audio = playing_audio(view);
            tab.frame_id = procs::main_frame_id(&view.webview());
            if Some(tab.id) == self.active || tab.pinned {
                continue;
            }
            if keep_audio && tab.audio {
                tab.hidden_since = now;
                continue;
            }
            let idle = now.duration_since(tab.hidden_since);
            if idle >= discard_after {
                Self::discard(tab);
            } else if idle >= suspend_after && tab.state == TabState::Hidden {
                try_suspend(view, &self.proxy, tab.id);
                tab.state = TabState::Suspended;
            }
        }

        self.meter.refresh();
        self.mem_mb = self.meter.total_mb();
        self.sys_mem = procs::system_memory();
        self.relieve_memory_pressure();
        self.enforce_alive_limit();

        let proxy = self.proxy.clone();
        procs::request_renderers(&self.chrome.environment(), move |list| {
            let _ = proxy.send_event(UserEvent::Renderers(list));
        });
        self.push_state();
        self.push_taskmgr();
        self.history.save_if_dirty(&self.data_dir);
        self.save_session();
        if self.settings.privacy.keep_sessions && self.last_cookie_keep.elapsed() >= KEEP_COOKIES_EVERY {
            // Also during the session, so a crash does not log you out.
            self.last_cookie_keep = Instant::now();
            hooks::keep_session_cookies(&self.chrome.webview(), |_| {});
        }
        self.memory_pulse(now);
        if self.debug_stats {
            let _ = std::fs::write(self.data_dir.join("stats.json"), self.taskmgr_json().to_string());
        }
    }

    /// Per-tab RAM, efficiency mode and working-set trimming, from the
    /// renderer → main-frame map WebView2 reports.
    fn on_renderers(&mut self, renderers: Vec<procs::Renderer>) {
        for tab in &mut self.tabs {
            tab.mem_bytes = 0;
            tab.eco = false;
            tab.trimmed = false;
        }
        let eco_on = self.settings.efficiency.background_ecoqos;
        let trim_on = self.settings.efficiency.trim_suspended;
        let mut seen = HashSet::new();

        for r in &renderers {
            seen.insert(r.pid);
            let owners: Vec<usize> = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| t.frame_id.is_some_and(|f| r.top_frame_ids.contains(&f)))
                .map(|(i, _)| i)
                .collect();
            if owners.is_empty() {
                continue; // the toolbar, settings page or a renderer not yet mapped
            }
            let share = self.meter.bytes_of(r.pid) / owners.len() as u64;
            for &i in &owners {
                self.tabs[i].mem_bytes += share;
            }

            let background = owners.iter().all(|&i| Some(self.tabs[i].id) != self.active);
            let want_eco = eco_on && background;
            if want_eco != self.eco_pids.contains(&r.pid) && procs::set_efficiency(r.pid, want_eco) {
                if want_eco {
                    self.eco_pids.insert(r.pid);
                } else {
                    self.eco_pids.remove(&r.pid);
                }
            }

            let all_suspended = owners.iter().all(|&i| self.tabs[i].state == TabState::Suspended);
            if trim_on && all_suspended {
                if !self.trimmed_pids.contains(&r.pid) && procs::trim_working_set(r.pid) {
                    self.trimmed_pids.insert(r.pid);
                }
            } else {
                self.trimmed_pids.remove(&r.pid);
            }

            for &i in &owners {
                self.tabs[i].eco |= self.eco_pids.contains(&r.pid);
                self.tabs[i].trimmed |= self.trimmed_pids.contains(&r.pid);
            }
        }
        self.eco_pids.retain(|pid| seen.contains(pid));
        self.trimmed_pids.retain(|pid| seen.contains(pid));
        self.renderers = renderers;
        self.push_taskmgr();
    }

    // ----- UI state -----------------------------------------------------------

    fn push_state(&self) {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                json!({
                    "id": t.id, "title": t.title, "url": if page_of(&t.url) == Some("newtab") { "" } else { t.reader_of.as_deref().unwrap_or(&t.url) },
                    "state": t.state, "pinned": t.pinned, "audio": t.audio,
                    "mem_mb": t.mem_mb().round(), "reader": t.reader_of.is_some(),
                    "blocked": t.hooks.blocked.get(), "internal": t.internal, "loading": t.loading, "muted": t.muted, "private": t.private, "zoom": t.zoom,
                })
            })
            .collect();
        let alive = self.tabs.iter().filter(|t| t.view.is_some()).count();
        let state = json!({
            "tabs": tabs,
            "active": self.active,
            "mem_mb": self.mem_mb,
            "alive": alive,
            "adblock": self.settings.adblock.enabled && self.blocker.borrow().is_ready(),
            "bookmarked": self.active.and_then(|id| self.tabs.iter().find(|t| t.id == id)).is_some_and(|t| self.bookmarks.find(t.reader_of.as_deref().unwrap_or(&t.url)).is_some()),
        });
        let _ = self.chrome.evaluate_script(&format!("window.render && render({state})"));
    }

    fn push_taskmgr(&self) {
        let Some((Overlay::TaskManager, view)) = &self.overlay else { return };
        let data = self.taskmgr_json();
        let _ = view.evaluate_script(&format!("window.update && update({data})"));
    }

    /// Everything the task manager shows (also written to stats.json when FW_DEBUG_STATS=1).
    fn taskmgr_json(&self) -> Value {
        let tabs_mb: f64 = self.tabs.iter().map(Tab::mem_mb).sum();
        let total = self.mem_mb.unwrap_or(0) as f64;
        let rules = self.blocker.borrow().rules;
        let adblock = if !self.settings.adblock.enabled {
            "ανενεργό".to_string()
        } else if rules > 0 {
            format!("{rules} κανόνες{}", if self.adblock_status.is_empty() { String::new() } else { format!(", {}", self.adblock_status) })
        } else {
            format!("φορτώνει {}", self.adblock_status)
        };
        let data = json!({
            "total_mb": self.mem_mb,
            "tabs_mb": tabs_mb.round(),
            "other_mb": (total - tabs_mb).max(0.0).round(),
            "sys": self.sys_mem.map(|(load, total, avail)| json!({"load": load, "total_mb": total, "avail_mb": avail})),
            "low_mem_pct": self.settings.tabs.low_memory_percent,
            "adblock": adblock,
            "tabs": self.tabs.iter().map(|t| json!({
                "id": t.id, "title": t.title, "url": t.reader_of.as_deref().unwrap_or(&t.url),
                "state": t.state, "pinned": t.pinned, "audio": t.audio,
                "mem_mb": t.mem_mb(), "blocked": t.hooks.blocked.get(),
                "eco": t.eco, "trimmed": t.trimmed,
            })).collect::<Vec<_>>(),
        });
        data
    }

    /// A notification card at the top right, over the page. While a menu or the
    /// suggestions use the popup, it falls back to the small one in the toolbar.
    fn toast(&mut self, text: &str) {
        let kind = toast_kind(text);
        if self.popup_mode.is_some_and(|m| m != PopupMode::Toast) || self.popup_show.as_ref().is_some_and(|(m, _)| *m != PopupMode::Toast) {
            let arg = json!({ "text": text, "kind": kind });
            let _ = self.chrome.evaluate_script(&format!("window.toast && toast({arg})"));
            return;
        }
        self.popup_eval(format!("window.showToast && showToast({})", json!({ "text": text, "kind": kind })));
        let (x, y, w) = self.toast_place();
        self.show_popup_at(PopupMode::Toast, x, y, w, 84.0);
    }

    /// Left, top and width of the notification card.
    fn toast_place(&self) -> (f64, f64, f64) {
        let width = logical_size(&self.window).width;
        let w = 380.0_f64.min(width - 16.0).max(200.0);
        let top = if self.fullscreen { 8.0 } else { chrome_h() + 4.0 };
        // Clear of the page's scrollbar.
        ((width - w - 20.0).max(0.0), top, w)
    }

    /// Where pages go: under the bar, or the whole window in fullscreen.
    fn page_bounds(&self) -> Rect {
        if !self.fullscreen {
            return content_bounds(&self.window);
        }
        let size = logical_size(&self.window);
        Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(size.width, size.height).into() }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        self.fullscreen = on;
        self.update_bookmark_bar();
        self.hide_popup();
        self.close_ext_popup();
        self.window.set_fullscreen(on.then_some(tao::window::Fullscreen::Borderless(None)));
        let _ = self.chrome.set_visible(!on);
        self.resize();
    }

    fn resize(&mut self) {
        self.hide_popup();
        self.close_ext_popup();
        let _ = self.chrome.set_bounds(chrome_bounds(&self.window));
        let bounds = self.page_bounds();
        for view in self.tabs.iter().filter_map(|t| t.view.as_ref()) {
            let _ = view.set_bounds(bounds);
        }
        if let Some((_, view)) = &self.overlay {
            let _ = view.set_bounds(bounds);
        }
    }

    // ----- overlays (settings, task manager) ---------------------------------

    fn open_overlay(&mut self, kind: Overlay) {
        if self.overlay.as_ref().is_some_and(|(k, _)| *k == kind) {
            return;
        }
        self.overlay = None;
        self.hide_popup();
        self.close_ext_popup();
        let proxy = self.proxy.clone();
        let html = match kind {
            Overlay::TaskManager => TASKMGR_HTML,
        };
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_focused(false)
            .with_html(themed(html, &self.settings.appearance.theme))
            .with_bounds(content_bounds(&self.window))
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = proxy.send_event(UserEvent::Overlay(req.into_body()));
            })
            .build_child(&self.window);
        match view {
            Ok(view) => {
                if let Some(v) = self.active_view() {
                    let _ = v.set_visible(false);
                }
                self.overlay = Some((kind, view));
            }
            Err(err) => eprintln!("could not open overlay: {err}"),
        }
    }

    fn close_overlay(&mut self) {
        if self.overlay.take().is_some() {
            if let Some(v) = self.active_view() {
                let _ = v.set_visible(true);
            }
        }
    }

    fn toggle_overlay(&mut self, kind: Overlay) {
        if self.overlay.as_ref().is_some_and(|(k, _)| *k == kind) {
            self.close_overlay();
        } else {
            self.open_overlay(kind);
        }
    }

    // ----- dropdown (suggestions, extensions menu) ----------------------------

    fn show_popup(&mut self, mode: PopupMode, x: f64, y: f64, w: f64, rows: usize, extra: f64) {
        self.show_popup_at(mode, x, y, w, rows as f64 * POPUP_ROW + POPUP_PAD + extra);
    }

    fn show_popup_at(&mut self, mode: PopupMode, x: f64, y: f64, w: f64, h: f64) {
        let size = logical_size(&self.window);
        let y = y.min((size.height - h).max(0.0));
        let max_w = logical_size(&self.window).width;
        let x = x.clamp(0.0, (max_w - w).max(0.0));
        let rect = Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w, h).into() };
        if self.popup_ready && self.popup.is_some() {
            self.place_popup(mode, rect);
        } else {
            self.build_popup();
            self.popup_show = Some((mode, rect));
        }
    }

    fn place_popup(&mut self, mode: PopupMode, rect: Rect) {
        let Some(popup) = &self.popup else { return };
        let _ = popup.set_bounds(rect);
        let _ = popup.set_visible(true);
        hooks::raise(popup.hwnd());
        self.popup_mode = Some(mode);
    }

    fn build_popup(&mut self) {
        if self.popup.is_some() {
            return;
        }
        let proxy = self.proxy.clone();
        let built = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_focused(false)
            .with_html(themed(POPUP_HTML, &self.settings.appearance.theme))
            .with_bounds(Rect { position: LogicalPosition::new(0.0, chrome_h()).into(), size: LogicalSize::new(10.0, 10.0).into() })
            .with_visible(false)
            .with_transparent(true)
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = proxy.send_event(UserEvent::Popup(req.into_body()));
            })
            .build_child(&self.window);
        match built {
            Ok(view) => {
                let _ = view.set_memory_usage_level(MemoryUsageLevel::Low);
                self.popup = Some(view);
                self.popup_ready = false;
            }
            Err(e) => eprintln!("could not create the popup: {e}"),
        }
    }

    /// Run `script` in the popup, building it first if needed.
    fn popup_eval(&mut self, script: String) {
        if self.popup_ready {
            if let Some(popup) = &self.popup {
                let _ = popup.evaluate_script(&script);
            }
            return;
        }
        self.build_popup();
        self.popup_pending.push(script);
    }

    fn on_popup_ready(&mut self) {
        self.popup_ready = true;
        let Some(popup) = &self.popup else { return };
        for script in std::mem::take(&mut self.popup_pending) {
            let _ = popup.evaluate_script(&script);
        }
        if let Some((mode, rect)) = self.popup_show.take() {
            self.place_popup(mode, rect);
        }
    }

    /// The popup costs a renderer process (~20 MB); drop it when it has not been used for a minute.
    fn drop_idle_popup(&mut self, now: Instant) {
        if self.popup.is_some() && self.popup_mode.is_none() && self.popup_show.is_none() && now.duration_since(self.popup_idle_since) > Duration::from_secs(60) {
            self.popup = None;
            self.popup_ready = false;
            self.popup_pending.clear();
        }
    }

    fn hide_popup(&mut self) {
        self.popup_show = None;
        if self.popup_mode.take().is_some() {
            if let Some(popup) = &self.popup {
                let _ = popup.set_visible(false);
            }
            self.popup_idle_since = Instant::now();
        }
    }

    /// Address bar typing: history matches, shown under the bar.
    fn suggest(&mut self, msg: &Value) {
        let q = msg.get("q").and_then(Value::as_str).unwrap_or_default().to_string();
        if !self.settings.privacy.history || q.trim().is_empty() {
            self.hide_popup();
            return;
        }
        let (inline, items) = self.history.suggest(&q, 8);
        let inline = inline.filter(|_| msg.get("inline").and_then(Value::as_bool).unwrap_or(false));
        let reply = json!({ "q": q, "inline": inline, "items": items });
        let _ = self.chrome.evaluate_script(&format!("window.suggestions && suggestions({reply})"));
        self.suggestions = items;
        let data = json!({ "items": self.suggestions, "search": q.trim(), "selected": -1 });
        self.popup_eval(format!("window.showSuggest && showSuggest({data})"));
        let num = |k: &str| msg.pointer(&format!("/rect/{k}")).and_then(Value::as_f64).unwrap_or(0.0);
        let rows = self.suggestions.len() + 1;
        self.show_popup(PopupMode::Suggest, num("x") - 2.0, num("y") + 2.0, num("w") + 4.0, rows, 0.0);
    }

    fn extensions_json(&self) -> Value {
        self.extensions
            .iter()
            .map(|e| json!({
                "store_id": e.store_id, "name": e.name, "version": e.version, "icon": e.icon,
                "popup": e.popup, "options": e.options, "wv_id": e.wv_id, "enabled": e.enabled,
            }))
            .collect()
    }

    /// Web Store id of the page in the active tab, if it is an extension's page.
    fn store_page_id(&self) -> Option<String> {
        let id = self.active?;
        let url = &self.tabs.iter().find(|t| t.id == id)?.url;
        if !url.contains("chromewebstore.google.com/detail") && !url.contains("chrome.google.com/webstore/detail") {
            return None;
        }
        extensions::parse_store_id(url)
    }

    fn toggle_ext_menu(&mut self, msg: &Value) {
        if self.popup_mode == Some(PopupMode::Extensions) || self.ext_popup.is_some() {
            self.hide_popup();
            self.close_ext_popup();
            return;
        }
        let store_page = self.store_page_id().is_some();
        let list = self.extensions_json();
        self.popup_eval(format!("window.showExtensions && showExtensions({list}, {store_page})"));
        let num = |k: &str| msg.pointer(&format!("/rect/{k}")).and_then(Value::as_f64).unwrap_or(0.0);
        let w = 330.0;
        let rows = self.extensions.len().max(1) + 2 + usize::from(store_page);
        let extra = 9.0 * (1.0 + f64::from(u8::from(store_page)));
        self.show_popup(PopupMode::Extensions, num("x") + num("w") - w, chrome_h(), w, rows, extra);
    }

    // ----- tab right-click menu ----------------------------------------------

    fn show_tab_menu(&mut self, msg: &Value) {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else { return };
        let Some(index) = self.index_of(id) else { return };
        let tab = &self.tabs[index];
        let right = self.tabs[index + 1..].iter().any(|t| !t.pinned);
        let others = self.tabs.iter().any(|t| t.id != id && !t.pinned);
        let youtube = self.settings.scripts.youtube_optimizer
            && tab.view.is_some()
            && url::Url::parse(&tab.url).ok().and_then(|u| u.host_str().map(|h| h == "youtube.com" || h.ends_with(".youtube.com"))).unwrap_or(false);
        let item = |a: &str, label: &str, icon: &str, key: &str, on: bool| {
            json!({ "a": a, "label": label, "icon": icon, "key": key, "disabled": !on })
        };
        let mut items = json!([
            item("new_right", "Νέα καρτέλα δεξιά", "plus", "", true),
            item("reload", "Ανανέωση", "reload", "F5", true),
            item("duplicate", "Διπλότυπο", "", "", !tab.internal),
            item("pin", if tab.pinned { "Ξεκαρφίτσωμα" } else { "Καρφίτσωμα" }, "pin", "", true),
            item("mute", if tab.muted { "Κατάργηση σίγασης" } else { "Σίγαση καρτέλας" }, "audio", "", true),
            item("discard", "Αποδέσμευση από τη μνήμη", "", "",
                self.active != Some(id) && tab.state != TabState::Discarded),
            "-",
            item("youtube", "Ρυθμίσεις YouTube", "settings", "", youtube),
            item("close", "Κλείσιμο", "close", "Ctrl+W", true),
            item("close_others", "Κλείσιμο άλλων καρτελών", "", "", others),
            item("close_right", "Κλείσιμο καρτελών στα δεξιά", "", "", right),
            "-",
            item("reopen", "Επαναφορά κλειστής καρτέλας", "history", "Ctrl+Shift+T", !self.closed.is_empty()),
        ]);
        if let Some(list) = items.as_array_mut() {
            list.retain(|v| youtube || v.get("a").and_then(Value::as_str) != Some("youtube"));
        }
        let list = items.as_array().cloned().unwrap_or_default();
        let seps = list.iter().filter(|v| v.as_str() == Some("-")).count() as f64;
        let rows = list.len() as f64 - seps;
        self.popup_eval(format!("window.showMenu && showMenu({items}, {id})"));
        let num = |k: &str| msg.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        // rows of 32px, separators of 9px, box padding and border
        let h = rows * MENU_ROW + seps * 9.0 + 12.0;
        self.show_popup_at(PopupMode::TabMenu, num("x"), num("y"), 320.0, h);
    }

    /// Move the last tab (just created) to `index`.
    fn move_last_to(&mut self, index: usize) {
        if let Some(tab) = self.tabs.pop() {
            let index = index.min(self.tabs.len());
            self.tabs.insert(index, tab);
        }
    }

    fn tab_action(&mut self, id: u64, action: &str) {
        self.hide_popup();
        let Some(index) = self.index_of(id) else { return };
        match action {
            "new_right" => {
                let home = self.settings.home.clone();
                let new = self.push_tab(&home, None, false);
                self.move_last_to(index + 1);
                self.activate(new);
            }
            "reload" => match self.tabs[index].view.as_ref() {
                Some(view) => {
                    let _ = view.reload();
                }
                None => self.activate(id),
            },
            "duplicate" => {
                let tab = &self.tabs[index];
                let url = tab.reader_of.clone().unwrap_or_else(|| tab.url.clone());
                let title = tab.title.clone();
                let new = self.push_tab(&url, Some(&title), false);
                self.move_last_to(index + 1);
                self.activate(new);
            }
            "pin" => self.tabs[index].pinned = !self.tabs[index].pinned,
            "mute" => {
                let tab = &mut self.tabs[index];
                tab.muted = !tab.muted;
                if let Some(view) = &tab.view {
                    hooks::set_muted(&view.webview(), tab.muted);
                }
            }
            "youtube" => {
                self.activate(id);
                if let Some(view) = &self.tabs[index].view {
                    let _ = view.evaluate_script("window.__veloriaOyo && window.__veloriaOyo()");
                }
            }
            "discard" => self.discard_tab(id),
            "close" => self.close_tab(id),
            "close_others" | "close_right" => {
                let doomed: Vec<u64> = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| !t.pinned && t.id != id && (action == "close_others" || *i > index))
                    .map(|(_, t)| t.id)
                    .collect();
                if self.active.is_some_and(|a| doomed.contains(&a)) {
                    self.activate(id);
                }
                for doomed in doomed {
                    self.close_tab(doomed);
                }
            }
            "reopen" => {
                if let Some(url) = self.closed.pop() {
                    self.new_tab(&url);
                }
            }
            _ => {}
        }
        self.push_state();
    }

    fn close_ext_popup(&mut self) {
        self.ext_popup = None;
    }

    /// An extension's toolbar popup (its own page), under the extensions button.
    fn open_ext_popup(&mut self, wv_id: &str) {
        self.hide_popup();
        let Some(ext) = self.extensions.iter().find(|e| e.wv_id.as_deref() == Some(wv_id)).cloned() else { return };
        if !ext.enabled {
            self.open_settings(Some("s-ext"));
            self.toast(&format!("Το «{}» είναι ανενεργό", ext.name));
            return;
        }
        let Some(page) = ext.popup.or(ext.options.clone()) else {
            self.toast(&format!("Το «{}» δεν έχει μενού", ext.name));
            return;
        };
        let url = format!("chrome-extension://{wv_id}/{}", page.trim_start_matches('/'));
        let size = logical_size(&self.window);
        let (w, h) = (380.0_f64.min(size.width), 600.0_f64.min(size.height - chrome_h()));
        let proxy = self.proxy.clone();
        let active_url = self.active.and_then(|id| self.index_of(id)).map(|i| self.tabs[i].url.clone()).unwrap_or_default();
        let active_tab_script = format!("{{\nconst __ACTIVE = {};\n{EXT_POPUP_JS}\n}}", serde_json::to_string(&active_url).unwrap_or_default());
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_url(&url)
            .with_initialization_script(&active_tab_script)
            .with_bounds(Rect {
                position: LogicalPosition::new((size.width - w - 8.0).max(0.0), chrome_h()).into(),
                size: LogicalSize::new(w, h).into(),
            })
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_new_window_req_handler(move |url, features| new_window(&proxy, url, features.size.is_some()))
            .build_child(&self.window);
        match view {
            Ok(view) => {
                let _ = view.focus();
                self.ext_popup = Some(view);
            }
            Err(err) => self.toast(&format!("Σφάλμα επέκτασης: {err}")),
        }
    }

    // ----- extensions --------------------------------------------------------

    fn save_extensions(&self) {
        extensions::save_registry(&self.data_dir, &self.extensions);
    }

    fn push_extensions(&self, msg: Option<&str>) {
        let list = self.extensions_json();
        let msg = msg.map(|m| json!(m)).unwrap_or(Value::Null);
        for view in self.tabs.iter().filter(|t| t.internal).filter_map(|t| t.view.as_ref()) {
            let _ = view.evaluate_script(&format!("window.extUpdate && extUpdate({list}, {msg})"));
        }
    }

    fn install_extension(&mut self, input: &str) {
        #[cfg(target_os = "linux")]
        {
            let _ = input;
            let text = "Οι επεκτάσεις Chrome δεν υποστηρίζονται στο Linux (μηχανή WebKitGTK)";
            self.push_extensions(Some(text));
            self.toast(text);
            return;
        }
        #[cfg(windows)]
        {
            let Some(store_id) = extensions::parse_store_id(input) else {
                self.push_extensions(Some("Μη έγκυρη διεύθυνση επέκτασης"));
                return;
            };
            let text = format!("Λήψη επέκτασης {store_id}");
            self.push_extensions(Some(&text));
            self.toast(&text);
            let proxy = self.proxy.clone();
            let data_dir = self.data_dir.clone();
            std::thread::spawn(move || {
                let result = extensions::download(&data_dir, &store_id);
                let _ = proxy.send_event(UserEvent::ExtDownloaded(result));
            });
        }
    }

    fn add_extension_to_profile(&self, record: &extensions::Record) {
        let proxy = self.proxy.clone();
        let store_id = record.store_id.clone();
        extensions::add(&self.chrome.webview(), &record.dir, move |result| {
            let _ = proxy.send_event(UserEvent::ExtAdded(store_id, result));
        });
    }

    fn on_ext_downloaded(&mut self, result: Result<extensions::Record, String>) {
        match result {
            Ok(record) => {
                self.extensions.retain(|e| e.store_id != record.store_id);
                self.add_extension_to_profile(&record);
                self.extensions.push(record);
                self.save_extensions();
            }
            Err(err) => {
                let text = format!("Η εγκατάσταση απέτυχε: {err}");
                self.push_extensions(Some(&text));
                self.toast(&text);
            }
        }
    }

    fn on_ext_added(&mut self, store_id: &str, result: Result<String, String>) {
        let Some(ext) = self.extensions.iter_mut().find(|e| e.store_id == store_id) else { return };
        let text = match result {
            Ok(wv_id) => {
                ext.wv_id = Some(wv_id);
                ext.enabled = true;
                format!("Εγκαταστάθηκε: {}", ext.name)
            }
            Err(err) => format!("Δεν ήταν δυνατή η φόρτωση του «{}»: {err}", ext.name),
        };
        self.save_extensions();
        self.push_extensions(Some(&text));
        self.toast(&text);
    }

    /// At start: match the profile's extensions to ours; add any that are missing.
    fn on_ext_list(&mut self, list: Vec<(String, String, bool)>) {
        let mut missing = Vec::new();
        for ext in &mut self.extensions {
            match ext.wv_id.as_ref().and_then(|id| list.iter().find(|(lid, _, _)| lid == id)) {
                Some((_, _, enabled)) => ext.enabled = *enabled,
                None if ext.dir.join("manifest.json").exists() => missing.push(ext.clone()),
                None => {}
            }
        }
        for record in &missing {
            self.add_extension_to_profile(record);
        }
        self.save_extensions();
        self.push_extensions(None);
    }

    fn remove_extension(&mut self, store_id: &str) {
        let Some(index) = self.extensions.iter().position(|e| e.store_id == store_id) else { return };
        let ext = self.extensions.remove(index);
        self.close_ext_popup();
        let dir = ext.dir.clone();
        let proxy = self.proxy.clone();
        let done = move || {
            let _ = std::fs::remove_dir_all(&dir);
            let _ = proxy.send_event(UserEvent::ExtChanged);
        };
        match &ext.wv_id {
            Some(id) => extensions::change(&self.chrome.webview(), id, None, done),
            None => done(),
        }
        self.save_extensions();
        self.push_extensions(Some(&format!("Αφαιρέθηκε: {}", ext.name)));
    }

    fn toggle_extension(&mut self, wv_id: &str, on: bool) {
        if let Some(ext) = self.extensions.iter_mut().find(|e| e.wv_id.as_deref() == Some(wv_id)) {
            ext.enabled = on;
        }
        let proxy = self.proxy.clone();
        extensions::change(&self.chrome.webview(), wv_id, Some(on), move || {
            let _ = proxy.send_event(UserEvent::ExtChanged);
        });
        self.save_extensions();
    }

    fn extension_options(&mut self, wv_id: &str) {
        let page = self.extensions.iter().find(|e| e.wv_id.as_deref() == Some(wv_id)).and_then(|e| e.options.clone());
        if let Some(page) = page {
            self.new_tab(&format!("chrome-extension://{wv_id}/{}", page.trim_start_matches('/')));
        }
    }

    // ----- theme -------------------------------------------------------------

    fn apply_theme(&self, theme: &str) {
        let css = json!(theme_css(theme));
        let script = format!("window.setTheme && setTheme({css})");
        let _ = self.chrome.evaluate_script(&script);
        if let Some(popup) = &self.popup {
            let _ = popup.evaluate_script(&script);
        }
        for view in self.tabs.iter().filter(|t| t.internal).filter_map(|t| t.view.as_ref()) {
            let _ = view.evaluate_script(&script);
        }
        if let Some((_, view)) = &self.overlay {
            let _ = view.evaluate_script(&script);
        }
    }

    // ----- adblock -----------------------------------------------------------

    fn start_filter_build(&mut self) {
        if !self.settings.adblock.enabled {
            self.blocker.borrow_mut().clear();
            self.adblock_status.clear();
            return;
        }
        // Load the engine saved last time right away (milliseconds), then let
        // the background thread refresh the lists if they are old.
        match adblock::load_cached(&self.data_dir, &self.settings.adblock) {
            Some(cached) if self.blocker.borrow_mut().load(&cached) => self.adblock_status.clear(),
            _ => {
                self.blocker.borrow_mut().clear();
                self.adblock_status = "ενημέρωση λιστών".into();
            }
        }
        let proxy = self.proxy.clone();
        let data_dir = self.data_dir.clone();
        let cfg = self.settings.adblock.clone();
        std::thread::spawn(move || {
            let result = adblock::build_in_background(&data_dir, &cfg);
            let _ = proxy.send_event(UserEvent::Filters(result));
        });
    }

    fn on_filters(&mut self, result: Result<Option<adblock::BuiltEngine>, String>) {
        match result {
            Ok(None) => {} // cached engine is current
            Ok(Some(built)) => {
                // Linux: the lists' WebKit rules changed with them.
                #[cfg(target_os = "linux")]
                adblock::rules_changed();
                if self.blocker.borrow_mut().load(&built) {
                    self.adblock_status = built.summary;
                } else {
                    self.adblock_status = "σφάλμα φόρτωσης".into();
                }
            }
            Err(err) => self.adblock_status = format!("σφάλμα: {err}"),
        }
        self.push_state();
        self.push_taskmgr();
    }

    // ----- reader view -------------------------------------------------------

    fn toggle_reader(&mut self) {
        let Some(id) = self.active else { return };
        let Some(index) = self.index_of(id) else { return };
        if let Some(original) = self.tabs[index].reader_of.take() {
            self.tabs[index].url = original.clone();
            if let Some(view) = &self.tabs[index].view {
                let _ = view.load_url(&original);
            }
            self.push_state();
            return;
        }
        let Some(view) = &self.tabs[index].view else { return };
        let proxy = self.proxy.clone();
        let _ = view.evaluate_script_with_callback(reader::EXTRACT_JS, move |raw| {
            let _ = proxy.send_event(UserEvent::Reader(id, raw));
        });
    }

    fn on_reader(&mut self, id: u64, raw: &str) {
        let Some(article) = reader::parse_result(raw) else {
            self.toast("Η σελίδα δεν υποστηρίζει ανάγνωση");
            return;
        };
        let html = reader::page(&article, &self.settings.reader);
        let Some(index) = self.index_of(id) else { return };
        let tab = &mut self.tabs[index];
        let Some(view) = &tab.view else { return };
        tab.reader_of = Some(article.url.clone());
        tab.url = article.url;
        let _ = view.load_html(&html);
        self.push_state();
    }

    // ----- settings ----------------------------------------------------------

    fn apply_settings(&mut self, new: Settings) {
        let new = new.sanitized();
        let restart_needed = new.browser_args() != self.started_args;
        let saved = new.save(&self.data_dir).is_ok();
        let old = std::mem::replace(&mut self.settings, new);

        if old.adblock.enabled != self.settings.adblock.enabled
            || old.adblock.easylist != self.settings.adblock.easylist
            || old.adblock.easyprivacy != self.settings.adblock.easyprivacy
            || old.adblock.cookie_notices != self.settings.adblock.cookie_notices
            || old.adblock.ublock != self.settings.adblock.ublock
            || old.adblock.privacy_lists != self.settings.adblock.privacy_lists
        {
            self.start_filter_build();
        }
        if !self.settings.efficiency.background_ecoqos {
            for pid in self.eco_pids.drain() {
                procs::set_efficiency(pid, false);
            }
        }
        hooks::apply_profile(
            &self.chrome.webview(),
            self.settings.privacy.save_passwords,
            &self.settings.appearance.site_scheme,
        );
        self.apply_theme(&self.settings.appearance.theme.clone());
        self.update_bookmark_bar();

        // Injected scripts and request handlers are fixed per WebView, so
        // rebuild live page tabs: background tabs are discarded (they reload
        // on click), the active tab is rebuilt in place. The settings page stays.
        let active = self.active;
        for tab in self.tabs.iter_mut().filter(|t| Some(t.id) != active && !t.internal) {
            if tab.view.is_some() {
                Self::discard(tab);
            }
        }
        if let Some(index) = active.and_then(|id| self.index_of(id)).filter(|&i| !self.tabs[i].internal) {
            self.tabs[index].view = None;
            self.revive(index);
            if let Some(view) = &self.tabs[index].view {
                let _ = view.set_visible(self.overlay.is_none());
            }
        }
        let script = format!("window.saved && saved({saved}, {restart_needed})");
        for view in self.tabs.iter().filter(|t| t.internal).filter_map(|t| t.view.as_ref()) {
            let _ = view.evaluate_script(&script);
        }
        self.push_state();
    }

    // ----- messages ----------------------------------------------------------

    fn go(&mut self, raw: &str, search: bool) {
        let url = if search { search_url(raw) } else { normalize_url(raw) };
        self.close_overlay();
        self.hide_popup();
        self.close_ext_popup();
        if url == SETTINGS_URL {
            self.open_settings(None);
            return;
        }
        if let Some(page) = page_of(&url) {
            match self.active.filter(|&id| self.tabs.iter().any(|t| t.id == id && page_of(&t.url) == Some("newtab"))) {
                Some(id) => self.navigate_tab(id, &url),
                None => self.open_page(page),
            }
            return;
        }
        let Some(active) = self.active else {
            self.new_tab(&url);
            return;
        };
        // The new tab page turns into the page that was asked for.
        if self.tabs.iter().any(|t| t.id == active && page_of(&t.url).is_some()) {
            self.navigate_tab(active, &url);
            return;
        }
        let internal = self.tab_mut(active).is_some_and(|t| t.internal);
        if internal {
            // The settings page never navigates away; open a new tab instead.
            self.new_tab(&url);
            return;
        }
        if let Some(tab) = self.tab_mut(active) {
            tab.url = url.clone();
            tab.reader_of = None;
        }
        match self.active_view() {
            Some(view) => {
                let _ = view.load_url(&url);
                let _ = view.focus();
            }
            None => self.activate(active),
        }
        self.push_state();
    }

    fn on_chrome_message(&mut self, body: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(body) else { return };
        let id = msg.get("id").and_then(Value::as_u64);
        let cmd = msg.get("cmd").and_then(Value::as_str).unwrap_or_default();
        // Anything but typing in the address bar closes its dropdown.
        if !cmd.starts_with("suggest") && !matches!(cmd, "extensions" | "ext_close" | "forget" | "ready" | "url_focus") {
            self.hide_popup();
        }
        match cmd {
            "ready" => {
                self.push_state();
                self.update_bookmark_bar();
                self.push_downloads();
                if self.tabs.len() == 1 && self.tabs[0].url == normalize_url(&self.settings.home) {
                    self.focus_url();
                }
            }
            "new" => {
                let url = if self.settings.tabs.new_tab_page { "veloria://newtab".to_string() } else { self.settings.home.clone() };
                self.new_tab(&url);
                self.focus_url();
            }
            "bookmark" => self.toggle_bookmark(),
            "bm_move" => {
                let id = msg.get("id").and_then(Value::as_u64).unwrap_or(0);
                self.bookmarks.reorder(id, msg.get("before").and_then(Value::as_u64));
                self.bookmarks_changed();
            }
            "zoom" => {
                // step 0 = back to 100%, otherwise one step up or down the usual levels.
                const LEVELS: [f64; 13] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
                let step = msg.get("step").and_then(Value::as_i64).unwrap_or(0);
                let current = self.active.and_then(|id| self.tabs.iter().find(|t| t.id == id)).map(|t| t.zoom).unwrap_or(1.0);
                let next = match step {
                    0 => 1.0,
                    s if s > 0 => LEVELS.iter().copied().find(|&l| l > current + 0.001).unwrap_or(2.0),
                    _ => LEVELS.iter().rev().copied().find(|&l| l < current - 0.001).unwrap_or(0.25),
                };
                if let Some(view) = self.active_view() {
                    let _ = view.zoom(next);
                }
                if let Some(active) = self.active {
                    self.on_zoom(active, next);
                }
            }
            "private" => {
                let id = self.push_tab("veloria://newtab", None, false);
                // The new tab page is ours; the private tab starts at the home page instead.
                let home = normalize_url(&self.settings.home);
                if let Some(tab) = self.tab_mut(id) {
                    tab.private = true;
                    tab.internal = false;
                    tab.url = home;
                    tab.title = "Ιδιωτική καρτέλα".into();
                }
                self.activate(id);
                self.toast("Ιδιωτική καρτέλα: δεν κρατά ιστορικό ούτε cookies");
                self.focus_url();
            }
            "toggle_bar" => self.toggle_bookmark_bar(),
            "bm_open" => {
                let url = msg.get("url").and_then(Value::as_str).unwrap_or_default().to_string();
                if msg.get("tab").and_then(Value::as_bool).unwrap_or(false) {
                    let id = self.push_tab(&url, None, false);
                    if let Some(active) = self.active { self.move_after(id, active); }
                    self.push_state();
                } else {
                    self.go(&url, false);
                }
            }
            "downloads" => self.show_downloads_popup(&msg),
            "page" => {
                let page = msg.get("page").and_then(Value::as_str).unwrap_or_default().to_string();
                if let Some(p) = page_of(&format!("veloria://{page}")) { self.open_page(p); }
            }
            "select" => {
                let n = msg.get("n").and_then(Value::as_u64).unwrap_or(1) as usize;
                // Ctrl+9 is always the last tab, as in other browsers.
                let index = if n >= 9 { self.tabs.len().saturating_sub(1) } else { n.saturating_sub(1) };
                if let Some(id) = self.tabs.get(index).map(|t| t.id) { self.activate(id); }
            }
            "home" => {
                let home = self.settings.home.clone();
                self.go(&home, false);
            }
            "fullscreen" => {
                let on = !self.fullscreen;
                self.set_fullscreen(on);
            }
            "reopen" => {
                if let Some(url) = self.closed.pop() {
                    self.new_tab(&url);
                }
            }
            "switch" => {
                if let Some(id) = id {
                    self.activate(id);
                }
            }
            "cycle" => self.cycle_tab(msg.get("dir").and_then(Value::as_i64).unwrap_or(1)),
            "close" => {
                if let Some(id) = id.or(self.active) {
                    self.close_tab(id);
                }
            }
            "pin" => {
                if let Some(tab) = id.and_then(|id| self.tab_mut(id)) {
                    tab.pinned = !tab.pinned;
                }
                self.push_state();
            }
            "focus_url" => self.focus_url(),
            "go" => {
                let url = msg.get("url").and_then(Value::as_str).unwrap_or_default().to_string();
                let search = msg.get("search").and_then(Value::as_bool).unwrap_or(false);
                self.go(&url, search);
            }
            "url_focus" => self.build_popup(),
            "suggest" => self.suggest(&msg),
            "suggest_sel" => {
                let i = msg.get("i").and_then(Value::as_i64).unwrap_or(-1);
                self.popup_eval(format!("window.select && select({i})"));
            }
            "suggest_close" => {
                if self.popup_mode == Some(PopupMode::Suggest) {
                    self.hide_popup();
                }
            }
            "forget" => {
                if let Some(url) = msg.get("url").and_then(Value::as_str) {
                    self.history.forget(url);
                    self.suggestions.retain(|s| s.url != url);
                    let data = json!({ "items": self.suggestions, "search": "", "selected": -1 });
                    self.popup_eval(format!("window.showSuggest && showSuggest({data})"));
                }
            }
            "extensions" => self.toggle_ext_menu(&msg),
            "tab_menu" => self.show_tab_menu(&msg),
            "tab_action" => {
                if let Some(id) = id {
                    let action = msg.get("a").and_then(Value::as_str).unwrap_or_default().to_string();
                    self.tab_action(id, &action);
                }
            }
            "ext_close" => {
                if matches!(self.popup_mode, Some(PopupMode::Extensions | PopupMode::TabMenu)) {
                    self.hide_popup();
                }
                self.close_ext_popup();
            }
            "back" => {
                if let Some(v) = self.active_view() {
                    let _ = v.go_back();
                }
            }
            "forward" => {
                if let Some(v) = self.active_view() {
                    let _ = v.go_forward();
                }
            }
            "reload" => {
                if let Some(v) = self.active_view() {
                    let _ = v.reload();
                }
            }
            "reader" => self.toggle_reader(),
            "settings" => self.open_settings(None),
            "taskmgr" => self.toggle_overlay(Overlay::TaskManager),
            _ => {}
        }
    }

    fn on_popup_message(&mut self, body: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(body) else { return };
        let text = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        match text("cmd").as_str() {
            "popup_ready" => self.on_popup_ready(),
            "toast_done" => {
                if self.popup_mode == Some(PopupMode::Toast) {
                    self.hide_popup();
                }
            }
            "toast_size" => {
                let h = msg.get("h").and_then(Value::as_f64).unwrap_or(0.0).clamp(60.0, 200.0);
                if self.popup_mode == Some(PopupMode::Toast) {
                    let (x, y, w) = self.toast_place();
                    if let Some(popup) = &self.popup {
                        let _ = popup.set_bounds(Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w, h).into() });
                    }
                }
            }
            "dl" => {
                let id = msg.get("id").and_then(Value::as_u64).unwrap_or(0);
                self.download_action(&text("a"), id);
            }
            "pick" => {
                let search = msg.get("search").and_then(Value::as_bool).unwrap_or(false);
                self.go(&text("url"), search);
            }
            "ext_open" => self.open_ext_popup(&text("id")),
            "menu" => {
                if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                    self.tab_action(id, &text("a"));
                }
            }
            "menu_close" => self.hide_popup(),
            "ext_manage" => {
                self.hide_popup();
                self.open_settings(Some("s-ext"));
            }
            "ext_store" => {
                self.hide_popup();
                self.new_tab("https://chromewebstore.google.com/category/extensions");
                self.toast("Άνοιξε τη σελίδα μιας επέκτασης στο Web Store");
            }
            "ext_install_current" => {
                self.hide_popup();
                if let Some(id) = self.store_page_id() {
                    self.install_extension(&id);
                }
            }
            _ => {}
        }
    }

    /// Messages from the settings tab and the task manager overlay.
    fn on_overlay_message(&mut self, body: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(body) else { return };
        let id = msg.get("id").and_then(Value::as_u64);
        let text = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        match text("cmd").as_str() {
            "save" => {
                if let Some(settings) = msg
                    .get("settings")
                    .and_then(|s| serde_json::from_value::<Settings>(s.clone()).ok())
                {
                    self.apply_settings(settings);
                }
            }
            "reset" => {
                self.apply_settings(Settings::default());
                // Reload the page so the form shows the defaults.
                if let Some(index) = self.tabs.iter().position(|t| t.url == SETTINGS_URL) {
                    self.tabs[index].view = None;
                    if self.active == Some(self.tabs[index].id) {
                        self.revive(index);
                    } else {
                        self.tabs[index].state = TabState::Discarded;
                    }
                }
            }
            "close" => {
                if self.overlay.is_some() {
                    self.close_overlay();
                } else if let Some(tab) = self.tabs.iter().find(|t| t.url == SETTINGS_URL) {
                    let id = tab.id;
                    self.close_tab(id);
                }
            }
            "preview_theme" => self.apply_theme(&text("theme")),
            "clear_history" => {
                self.history.clear();
                self.history.save_if_dirty(&self.data_dir);
                self.toast("Το ιστορικό διαγράφηκε");
            }
            "ext_install" => self.install_extension(&text("input")),
            "ext_remove" => self.remove_extension(&text("store_id")),
            "ext_toggle" => {
                let on = msg.get("on").and_then(Value::as_bool).unwrap_or(true);
                self.toggle_extension(&text("id"), on);
            }
            "ext_options" => self.extension_options(&text("id")),
            "tm_ready" => self.push_taskmgr(),
            "check_update" => {
                if install::is_installed_copy() {
                    self.check_update();
                } else {
                    self.set_update_status("Οι ενημερώσεις γίνονται στην εγκατεστημένη έκδοση".into());
                }
            }
            "restart" => self.restart(),
            "install" => match install::install(true) {
                Ok(_) => self.toast("Το Veloria εγκαταστάθηκε. Θα το βρεις στο Start και στην επιφάνεια εργασίας"),
                Err(e) => self.toast(&format!("Η εγκατάσταση απέτυχε: {e}")),
            },
            "default_browser" => {
                #[cfg(windows)]
                let _ = std::process::Command::new("explorer")
                    .arg("ms-settings:defaultapps?registeredAppUser=Veloria")
                    .spawn();
                #[cfg(target_os = "linux")]
                match install::make_default() {
                    Ok(()) => self.toast("Το Veloria είναι πλέον ο προεπιλεγμένος browser"),
                    Err(e) => self.toast(&format!("Δεν έγινε προεπιλογή: {e}")),
                }
            }
            "switch" => {
                if let Some(id) = id {
                    self.activate(id);
                }
            }
            "pin" => {
                if let Some(tab) = id.and_then(|id| self.tab_mut(id)) {
                    tab.pinned = !tab.pinned;
                }
                self.push_state();
                self.push_taskmgr();
            }
            "discard" => {
                if let Some(id) = id {
                    self.discard_tab(id);
                    self.push_taskmgr();
                }
            }
            "close_tab" => {
                if let Some(id) = id {
                    let was_active = self.active == Some(id);
                    self.close_tab(id);
                    // Closing the active tab activates another, which closes this page.
                    if !was_active {
                        self.push_taskmgr();
                    }
                }
            }
            _ => {}
        }
    }

    fn on_url(&mut self, id: u64, url: String, finished: bool) {
        let record_history = self.settings.privacy.history;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        tab.loading = !finished;
        if tab.internal {
            return; // its page is about:blank; keep veloria://settings
        }
        match &tab.reader_of {
            // Reader page itself (about:blank) or a late event of the article.
            Some(original) if !url.starts_with("http") || url == *original => {}
            Some(_) => {
                tab.reader_of = None;
                tab.url = url;
            }
            None => tab.url = url,
        }
        if finished && record_history && tab.reader_of.is_none() && !tab.private {
            let (url, title) = (tab.url.clone(), tab.title.clone());
            self.history.record(&url, &title);
        }
        self.push_state();
    }

    /// The address changed without a page load (single-page apps).
    fn on_source(&mut self, id: u64, url: String) {
        let record_history = self.settings.privacy.history;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        if tab.internal || tab.reader_of.is_some() || !url.starts_with("http") || tab.url == url {
            return;
        }
        tab.url = url;
        if record_history && !tab.loading && !tab.private {
            let (url, title) = (tab.url.clone(), tab.title.clone());
            self.history.record(&url, &title);
        }
        self.push_state();
    }

    fn on_user_event(&mut self, event: UserEvent) {
        match event {
            UserEvent::OpenUrls(urls) => {
                for url in urls {
                    let url = if url.is_empty() { self.settings.home.clone() } else { url };
                    self.new_tab(&url);
                }
                self.window.set_minimized(false);
                self.window.set_focus();
            }
            UserEvent::Update(result) => self.on_update(result),
            UserEvent::Page(id, body) => self.on_page_message(id, &body),
            UserEvent::Download(event) => self.on_download(event),
            UserEvent::Zoom(id, z) => self.on_zoom(id, z),
            UserEvent::Favicon(id, uri) => self.on_favicon(id, uri),
            UserEvent::Chrome(body) => self.on_chrome_message(&body),
            UserEvent::Overlay(body) => self.on_overlay_message(&body),
            UserEvent::Popup(body) => self.on_popup_message(&body),
            UserEvent::Title(id, title) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.title = title.clone();
                    let url = tab.url.clone();
                    if self.settings.privacy.history {
                        self.history.set_title(&url, &title);
                    }
                }
                self.push_state();
            }
            UserEvent::Url(id, url, finished) => {
                self.on_url(id, url, finished);
                self.apply_site_zoom(id);
            }
            UserEvent::Source(id, url) => self.on_source(id, url),
            UserEvent::Fullscreen(id, full) => {
                if Some(id) == self.active || !full {
                    self.set_fullscreen(full);
                }
            }
            UserEvent::ContentFocused => {
                // The address bar keeps the chrome's focus otherwise, and stops following the page.
                let _ = self.chrome.evaluate_script("window.contentFocused && contentFocused()");
                self.hide_popup();
                self.close_ext_popup();
            }
            UserEvent::NewTab(url) => self.new_tab(&url),
            UserEvent::Suspended(id, ok) => {
                if !ok {
                    if let Some(tab) = self.tab_mut(id) {
                        if tab.state == TabState::Suspended {
                            // Retry after another full wait.
                            tab.state = TabState::Hidden;
                            tab.hidden_since = Instant::now();
                        }
                    }
                    self.push_state();
                }
            }
            UserEvent::Renderers(list) => self.on_renderers(list),
            UserEvent::Filters(result) => self.on_filters(result),
            UserEvent::Reader(id, raw) => self.on_reader(id, &raw),
            UserEvent::ExtDownloaded(result) => self.on_ext_downloaded(result),
            UserEvent::ExtAdded(store_id, result) => self.on_ext_added(&store_id, result),
            UserEvent::ExtList(list) => self.on_ext_list(list),
            UserEvent::ExtChanged => self.push_extensions(None),
            UserEvent::CookiesKept(n) => {
                eprintln!("kept {n} session cookies");
                if self.closing.is_some() {
                    self.quit = true;
                }
            }
            UserEvent::BrowserDied => self.relaunch(),
            UserEvent::TabCrashed(id) => self.on_tab_crashed(id),
        }
    }

    /// Window closed: save everything, keep session cookies, then exit.
    // ----- updates -------------------------------------------------------------

    fn check_update(&mut self) {
        self.set_update_status("Έλεγχος...".into());
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(UserEvent::Update(update::check_and_stage()));
        });
    }

    fn on_update(&mut self, result: Result<update::Outcome, String>) {
        let status = match result {
            Ok(update::Outcome::Current) => "Έχεις την τελευταία έκδοση".to_string(),
            Ok(update::Outcome::Ready(v)) => {
                self.toast(&format!("Η έκδοση {v} κατέβηκε. Εφαρμόζεται με την επανεκκίνηση"));
                format!("ready:{v}")
            }
            Err(e) => format!("Σφάλμα: {e}"),
        };
        self.set_update_status(status);
    }

    fn set_update_status(&mut self, status: String) {
        self.update_status = status;
        if let Some(view) = self.tabs.iter().find(|t| t.url == SETTINGS_URL).and_then(|t| t.view.as_ref()) {
            let _ = view.evaluate_script(&format!("window.onUpdate && onUpdate({})", json!(self.update_status)));
        }
    }

    /// Start the (possibly just updated) exe and close this one; tabs come back
    /// through the session.
    fn restart(&mut self) {
        self.save_session();
        let exe = if install::is_installed_copy() { install::installed_exe() } else { std::env::current_exe().unwrap_or_default() };
        let spawned = std::process::Command::new(exe)
            .args(["--after", &std::process::id().to_string()])
            .spawn();
        if spawned.is_ok() {
            self.begin_close();
        }
    }

    fn begin_close(&mut self) {
        if self.closing.is_some() {
            self.quit = true;
            return;
        }
        let _ = self.window.set_visible(false);
        self.history.save_if_dirty(&self.data_dir);
        self.save_session();
        if self.settings.privacy.keep_sessions {
            self.closing = Some(Instant::now());
            let proxy = self.proxy.clone();
            hooks::keep_session_cookies(&self.chrome.webview(), move |n| {
                let _ = proxy.send_event(UserEvent::CookiesKept(n));
            });
        } else {
            self.quit = true;
        }
    }

    /// The WebView2 browser process is gone, so every view in this window is
    /// dead (black bar, white page). Start a fresh copy with the same tabs and exit.
    fn relaunch(&mut self) {
        if self.quit {
            return; // every dead view reports it; act once
        }
        self.quit = true;
        let urls: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| !t.private)
            .map(|t| t.reader_of.clone().unwrap_or_else(|| t.url.clone()))
            .filter(|u| u.starts_with("http") || u == SETTINGS_URL || page_of(u).is_some())
            .collect();
        if let Ok(exe) = std::env::current_exe() {
            // --after: the new copy waits for this one, or it would hand its tabs back to it.
            let _ = std::process::Command::new(exe).arg("--after").arg(std::process::id().to_string()).args(urls).spawn();
        }
    }

    fn on_tab_crashed(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else { return };
        if self.tabs[index].view.is_none() {
            return;
        }
        Self::discard(&mut self.tabs[index]);
        if self.active == Some(id) {
            self.revive(index);
            if let Some(view) = &self.tabs[index].view {
                let _ = view.set_visible(self.overlay.is_none());
            }
            self.tabs[index].state = TabState::Active;
            self.toast("Η σελίδα φορτώθηκε ξανά μετά από σφάλμα");
        }
        self.push_state();
    }
}

/// Where settings, filter lists and the WebView2 profile live.
/// `FW_DATA_DIR` overrides it (tests use their own folder, so they never
/// touch the WebView2 processes of a browser that is already open).
#[cfg(target_os = "linux")]
fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FW_DATA_DIR") {
        return PathBuf::from(dir);
    }
    // ~/.local/share/veloria
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("veloria")
}

#[cfg(windows)]
fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FW_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Veloria");
    let old = base.join("Featherweight");
    if !dir.exists() && old.exists() {
        // Renamed from Featherweight: keep logins, history and extensions. If the
        // old browser is still open its files are locked; use the old folder then.
        if std::fs::rename(&old, &dir).is_err() {
            return old;
        }
        // The WebView2 profile and the extension registry store absolute paths
        // under the old folder; a junction keeps those working.
        let _ = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&old)
            .arg(&dir)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status();
    }
    dir
}

/// The logo, drawn by build.rs from assets/logo.svg (256×256 RGBA).
#[cfg(target_os = "linux")]
fn app_icon() -> Option<tao::window::Icon> {
    let rgba = include_bytes!(concat!(env!("OUT_DIR"), "/logo256.rgba"));
    tao::window::Icon::from_rgba(rgba.to_vec(), 256, 256).ok()
}

/// The logo, from the icon resource that build.rs puts in the exe.
#[cfg(windows)]
fn app_icon() -> Option<tao::window::Icon> {
    use tao::platform::windows::IconExtWindows;
    tao::window::Icon::from_resource(1, None).ok()
}

fn main() -> wry::Result<()> {
    let start_urls = match install::mode() {
        install::Mode::Install { silent } => {
            install::run_installer(silent);
            return Ok(());
        }
        install::Mode::Uninstall { silent } => {
            install::run_uninstaller(silent);
            return Ok(());
        }
        install::Mode::Browser(urls) => urls,
    };
    let data_dir = data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    // One window per profile: a second launch hands its pages to the first.
    let Some(_instance) = install::claim(&data_dir, &start_urls) else { return Ok(()) };
    let settings = Settings::load(&data_dir);
    let _ = settings.save(&data_dir); // writes defaults / new keys

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Veloria")
        .with_window_icon(app_icon())
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .build(&event_loop)
        .expect("could not create window");

    // Before the browser starts their workers: extensions installed by an older
    // version get the chrome.windows.create fix too (see ui/ext-shim.js).
    let patched_extensions: Vec<String> = extensions::load_registry(&data_dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|record| record.enabled && extensions::patch_service_worker(&record.dir))
        .filter_map(|record| record.wv_id)
        .collect();

    let webview_dir = data_dir.join("webview");
    let mut ctx = WebContext::new(Some(webview_dir.clone()));
    let started_args = settings.browser_args();
    let mut env_args = started_args.clone();
    // For tests only: lets a script inspect pages over the DevTools protocol.
    if let Some(port) = std::env::var("FW_DEBUG_PORT").ok().filter(|p| p.parse::<u16>().is_ok()) {
        env_args.push_str(&format!(" --remote-debugging-port={port}"));
    }
    if let Ok(extra) = std::env::var("FW_EXTRA_ARGS") {
        env_args.push(' ');
        env_args.push_str(&extra);
    }
    let theme = settings.appearance.theme.clone();

    let chrome = {
        let proxy = proxy.clone();
        WebViewBuilder::new_with_web_context(&mut ctx)
            .with_html(themed(CHROME_HTML, &theme))
            .with_bounds(chrome_bounds(&window))
            .with_additional_browser_args(&env_args)
            .with_browser_extensions_enabled(true)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = proxy.send_event(UserEvent::Chrome(req.into_body()));
            })
            .build_child(&window)?
    };
    {
        let proxy = proxy.clone();
        procs::on_process_failed(&chrome.webview(), move |failure| {
            if let procs::Failure::Browser = failure {
                let _ = proxy.send_event(UserEvent::BrowserDied);
            }
        });
    }
    hooks::apply_profile(&chrome.webview(), settings.privacy.save_passwords, &settings.appearance.site_scheme);
    // The bar is a small static page: let WebView2 keep its renderer lean.
    let _ = chrome.set_memory_usage_level(MemoryUsageLevel::Low);

    // The dropdown under the toolbar, created once and kept hidden.
    let first_run_extensions = extensions::load_registry(&data_dir).is_none();
    let mut app = App {
        window,
        proxy,
        ctx,
        history: history::History::load(&data_dir),
        bookmarks: bookmarks::Bookmarks::load(&data_dir),
        downloads: downloads::Downloads::load(&data_dir),
        bookmark_bar: false,
        zooms: std::fs::read_to_string(data_dir.join("zoom.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
        favicons: std::fs::read_to_string(data_dir.join("favicons.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
        extensions: extensions::load_registry(&data_dir).unwrap_or_default(),
        data_dir,
        settings,
        env_args,
        started_args,
        chrome,
        popup: None,
        popup_ready: false,
        popup_pending: Vec::new(),
        popup_show: None,
        popup_idle_since: Instant::now(),
        popup_mode: None,
        ext_popup: None,
        suggestions: Vec::new(),
        closed: Vec::new(),
        session_saved: String::new(),
        last_cookie_keep: Instant::now(),
        last_memory_pulse: Instant::now(),
        pulse_until: None,
        minimized: false,
        closing: None,
        fullscreen: false,
        overlay: None,
        tabs: Vec::new(),
        active: None,
        next_id: 1,
        meter: memory::Meter::new(&webview_dir),
        mem_mb: None,
        sys_mem: None,
        blocker: SharedBlocker::default(),
        adblock_status: String::new(),
        renderers: Vec::new(),
        eco_pids: HashSet::new(),
        trimmed_pids: HashSet::new(),
        next_update_check: Instant::now() + Duration::from_secs(60),
        update_status: String::new(),
        debug_stats: std::env::var_os("FW_DEBUG_STATS").is_some(),
        quit: false,
    };
    app.start_filter_build();

    // Extensions: install the defaults the first time, else check the profile still has ours.
    if first_run_extensions {
        app.save_extensions();
        for (store_id, _) in extensions::DEFAULTS {
            app.install_extension(store_id);
        }
    } else {
        // Patched just now: their workers must be loaded again to run the fix.
        for wv_id in &patched_extensions {
            extensions::reload(&app.chrome.webview(), wv_id);
        }
        let proxy = app.proxy.clone();
        extensions::list(&app.chrome.webview(), move |list| {
            let _ = proxy.send_event(UserEvent::ExtList(list));
        });
    }

    {
        let proxy = app.proxy.clone();
        install::listen(app.data_dir.clone(), move |urls| {
            let _ = proxy.send_event(UserEvent::OpenUrls(urls));
        });
    }
    if install::is_installed_copy() {
        std::thread::spawn(|| {
            update::cleanup(&install::install_dir());
            let _ = install::refresh();
        });
    }

    // Command-line URLs open as tabs; without any, last time's tabs or the home page.
    let restored = start_urls.is_empty() && app.settings.privacy.restore_tabs && app.restore_session();
    if !restored {
        let urls = if start_urls.is_empty() { vec![app.settings.home.clone()] } else { start_urls };
        for url in &urls {
            app.new_tab(url);
        }
    }

    let mut next_tick = Instant::now() + TICK;
    event_loop.run(move |event, _, control_flow| {
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if app.closing.is_none() {
                    app.tick();
                }
                next_tick = Instant::now() + TICK;
            }
            Event::UserEvent(user_event) => app.on_user_event(user_event),
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                app.on_minimized();
                app.resize();
            }
            Event::WindowEvent { event: WindowEvent::ScaleFactorChanged { .. }, .. } => {
                app.resize()
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => app.begin_close(),
            _ => {}
        }
        // Do not wait for the cookies forever.
        if app.closing.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            app.quit = true;
        }
        if app.quit {
            // Close the pages first, so WebView2 shuts down cleanly and
            // writes its cookies to disk.
            app.closing.get_or_insert_with(Instant::now);
            app.ext_popup = None;
            app.overlay = None;
            app.tabs.clear();
            *control_flow = ControlFlow::Exit;
            return;
        }
        let wake = match app.closing {
            Some(t) => t + Duration::from_secs(3),
            None => next_tick,
        };
        *control_flow = ControlFlow::WaitUntil(wake);
    });
}

// ----- the browser's own pages, bookmarks, downloads ----------------------------

/// Height of the bookmarks bar when shown (the bar webview grows by this much).
const BOOKMARK_BAR_H: f64 = 30.0;
static BOOKMARK_BAR_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tab strip + toolbar (+ bookmarks bar).
fn chrome_h() -> f64 {
    if BOOKMARK_BAR_SHOWN.load(std::sync::atomic::Ordering::Relaxed) {
        CHROME_H + BOOKMARK_BAR_H
    } else {
        CHROME_H
    }
}

#[cfg(target_os = "linux")]
fn downloads_folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Linux: open a file or folder with its app; "/select," shows the file's folder.
#[cfg(target_os = "linux")]
fn explorer(args: &[&str]) {
    for arg in args {
        let (select, path) = match arg.strip_prefix("/select,") {
            Some(p) => (true, p),
            None => (false, *arg),
        };
        let path = PathBuf::from(path.trim_matches('"'));
        let target = if select { path.parent().map(Path::to_path_buf).unwrap_or(path) } else { path };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

#[cfg(windows)]
fn downloads_folder() -> PathBuf {
    install::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(windows)]
fn explorer(args: &[&str]) {
    let mut cmd = std::process::Command::new("explorer");
    // explorer wants `/select,"path"` as one raw argument.
    cmd.raw_arg(args.join(" "));
    let _ = cmd.spawn();
}

impl App {
    fn build_page_view(&mut self, id: u64, page: &str) -> wry::Result<WebView> {
        let proxy = self.proxy.clone();
        let init = format!("window.__PAGE = {}; window.__DATA = {};", json!(page), self.page_data(page, ""));
        let view = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_focused(false)
            .with_html(themed(PAGES_HTML, &self.settings.appearance.theme))
            .with_bounds(content_bounds(&self.window))
            .with_additional_browser_args(&self.env_args)
            .with_browser_extensions_enabled(true)
            .with_initialization_script(init)
            .with_ipc_handler(move |req: Request<String>| {
                let _ = proxy.send_event(UserEvent::Page(id, req.into_body()));
            })
            .build_child(&self.window)?;
        let _ = view.set_memory_usage_level(MemoryUsageLevel::Low);
        self.hook_view(&view, id);
        Ok(view)
    }

    fn page_data(&self, page: &str, query: &str) -> Value {
        match page {
            "bookmarks" => json!({
                "items": self.bookmarks.items,
                "sources": bookmarks::import_sources().iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            }),
            "history" => json!({ "items": self.history.recent(query, 500) }),
            "downloads" => json!({ "items": self.downloads.items }),
            _ => {
                let icon = |url: &str| zoom_host(url).and_then(|h| self.favicons.get(&h).cloned());
                let top: Vec<Value> = self.history.top_sites(8).iter().map(|s| json!({ "url": s.url, "title": s.title, "icon": icon(&s.url) })).collect();
                let marks: Vec<Value> = self.bookmarks.items.iter().filter(|b| b.bar).take(8).map(|b| json!({ "url": b.url, "title": b.title, "icon": icon(&b.url) })).collect();
                json!({ "top": top, "bookmarks": marks })
            }
        }
    }

    /// Fresh data to every open page of this kind.
    fn push_pages(&self, page: &str) {
        let data = self.page_data(page, "");
        for tab in self.tabs.iter().filter(|t| page_of(&t.url) == Some(page)) {
            if let Some(view) = &tab.view {
                let _ = view.evaluate_script(&format!("window.update && update({}, {data})", json!(page)));
            }
        }
    }

    /// Switch to the page's tab, or open it.
    fn open_page(&mut self, page: &str) {
        let url = format!("veloria://{page}");
        if page != "newtab" {
            if let Some(id) = self.tabs.iter().find(|t| t.url == url).map(|t| t.id) {
                self.activate(id);
                return;
            }
        }
        self.new_tab(&url);
    }

    /// Load `url` in tab `id` in place of whatever it shows (also an internal page).
    fn navigate_tab(&mut self, id: u64, url: &str) {
        let url = normalize_url(url);
        if url == SETTINGS_URL || page_of(&url).is_some() {
            let Some(index) = self.index_of(id) else { return };
            if page_of(&url).is_some() && page_of(&self.tabs[index].url).is_some() {
                // Page to page: same view, new contents.
                let page = page_of(&url).unwrap_or("newtab");
                self.tabs[index].url = url.clone();
                self.tabs[index].title = page_title(page).into();
                if let Some(view) = &self.tabs[index].view {
                    let _ = view.evaluate_script(&format!("window.update && update({}, {})", json!(page), self.page_data(page, "")));
                }
                self.push_state();
                return;
            }
        }
        let Some(index) = self.index_of(id) else { return };
        let tab = &mut self.tabs[index];
        let was_internal = tab.internal;
        tab.internal = url == SETTINGS_URL || page_of(&url).is_some();
        tab.url = url.clone();
        tab.reader_of = None;
        if was_internal || tab.internal {
            // Internal pages have their own kind of view: build a new one.
            tab.view = None;
            if self.active == Some(id) {
                self.revive(index);
                if let Some(view) = &self.tabs[index].view {
                    let _ = view.set_visible(true);
                    let _ = view.focus();
                }
            } else {
                self.tabs[index].state = TabState::Discarded;
            }
        } else if let Some(view) = &tab.view {
            let _ = view.load_url(&url);
        }
        self.push_state();
    }

    fn on_page_message(&mut self, id: u64, body: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(body) else { return };
        let text = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let num = |k: &str| msg.get(k).and_then(Value::as_u64).unwrap_or(0);
        match text("cmd").as_str() {
            "open" => {
                if msg.get("tab").and_then(Value::as_bool).unwrap_or(false) {
                    let new = self.push_tab(&text("url"), None, false);
                    self.move_after(new, id);
                    self.push_state();
                } else {
                    self.navigate_tab(id, &text("url"));
                }
            }
            "go" => self.navigate_tab(id, &text("url")),
            "focus_url" => {
                if self.active == Some(id) {
                    self.focus_url();
                }
            }
            "page" => self.navigate_tab(id, &format!("veloria://{}", text("page"))),
            "bm_remove" => {
                self.bookmarks.remove(num("id"));
                self.bookmarks_changed();
            }
            "bm_update" => {
                let bar = msg.get("bar").and_then(Value::as_bool).unwrap_or(false);
                self.bookmarks.update(num("id"), &text("title"), &normalize_url(&text("url")), &text("folder"), bar);
                self.bookmarks_changed();
            }
            "bm_import" => {
                let from = text("from");
                if let Some((_, path)) = bookmarks::import_sources().into_iter().find(|(n, _)| *n == from) {
                    match self.bookmarks.import_chromium(&path) {
                        Ok(n) => self.toast(&format!("Εισαγωγή από {from}: {n} σελιδοδείκτες")),
                        Err(e) => self.toast(&format!("Η εισαγωγή απέτυχε: {e}")),
                    }
                    self.bookmarks_changed();
                }
            }
            "hist_query" => {
                let data = self.page_data("history", &text("q"));
                if let Some(view) = self.tab_view(id) {
                    let _ = view.evaluate_script(&format!("window.update && update('history', {data})"));
                }
            }
            "hist_forget" => {
                self.history.forget(&text("url"));
                self.history.save_if_dirty(&self.data_dir);
            }
            "hist_clear" => {
                let secs = num("secs");
                let since = if secs == 0 {
                    0
                } else {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                        .saturating_sub(secs)
                };
                self.history.clear_since(since);
                self.history.save_if_dirty(&self.data_dir);
                self.push_pages("history");
                self.toast("Το ιστορικό διαγράφηκε");
            }
            "dl" => self.download_action(&text("a"), num("id")),
            _ => {}
        }
    }

    fn tab_view(&self, id: u64) -> Option<&WebView> {
        self.tabs.iter().find(|t| t.id == id)?.view.as_ref()
    }

    /// Put tab `id` right after tab `after` in the strip.
    fn move_after(&mut self, id: u64, after: u64) {
        let (Some(from), Some(_)) = (self.index_of(id), self.index_of(after)) else { return };
        let tab = self.tabs.remove(from);
        let to = self.index_of(after).map(|i| i + 1).unwrap_or(self.tabs.len());
        self.tabs.insert(to, tab);
    }

    // ----- bookmarks

    fn bookmarks_changed(&mut self) {
        self.bookmarks.save_if_dirty(&self.data_dir);
        self.update_bookmark_bar();
        self.push_pages("bookmarks");
        self.push_pages("newtab");
        self.push_state();
    }

    /// Ctrl+D / the star: bookmark the open page, or remove it.
    fn toggle_bookmark(&mut self) {
        let Some(tab) = self.active.and_then(|id| self.tabs.iter().find(|t| t.id == id)) else { return };
        let url = tab.reader_of.clone().unwrap_or_else(|| tab.url.clone());
        if !url.starts_with("http") {
            return;
        }
        let title = tab.title.clone();
        // The first bookmarks go on the bar, so it is there to see.
        let on_bar = self.bookmarks.bar().count() < 12;
        if self.bookmarks.toggle(&url, &title, on_bar) {
            self.toast(if on_bar { "Προστέθηκε στη μπάρα σελιδοδεικτών" } else { "Προστέθηκε στους σελιδοδείκτες" });
        } else {
            self.toast("Αφαιρέθηκε από τους σελιδοδείκτες");
        }
        self.bookmarks_changed();
    }

    /// Show or hide the bookmarks bar to match the setting and the bookmarks.
    fn update_bookmark_bar(&mut self) {
        let show = self.settings.appearance.bookmarks_bar && self.bookmarks.bar().next().is_some() && !self.fullscreen;
        let items: Vec<Value> = if show {
            self.bookmarks.bar().map(|b| json!({ "id": b.id, "title": b.title, "url": b.url })).collect()
        } else {
            Vec::new()
        };
        let _ = self.chrome.evaluate_script(&format!("window.setBookmarks && setBookmarks({})", json!(items)));
        if show != self.bookmark_bar {
            self.bookmark_bar = show;
            BOOKMARK_BAR_SHOWN.store(show, std::sync::atomic::Ordering::Relaxed);
            self.resize();
        }
    }

    fn toggle_bookmark_bar(&mut self) {
        self.settings.appearance.bookmarks_bar = !self.settings.appearance.bookmarks_bar;
        let _ = self.settings.save(&self.data_dir);
        if self.settings.appearance.bookmarks_bar && self.bookmarks.bar().next().is_none() {
            self.toast("Η μπάρα εμφανίζεται μόλις προσθέσεις σελιδοδείκτη (Ctrl+D)");
        }
        self.update_bookmark_bar();
    }

    // ----- downloads

    fn on_download(&mut self, event: downloads::Event) {
        let started = matches!(event, downloads::Event::Started(_));
        let finished = match &event {
            downloads::Event::State(_, s) => Some(s.clone()),
            _ => None,
        };
        let id = self.downloads.apply(event);
        let name = self.downloads.get(id).map(|d| d.name.clone()).unwrap_or_default();
        if started {
            self.toast(&format!("Λήψη: {name}"));
        }
        match finished.as_deref() {
            Some("done") => {
                self.toast(&format!("Ολοκληρώθηκε: {name}"));
                self.downloads.save_if_dirty(&self.data_dir);
            }
            Some("failed") => {
                self.toast(&format!("Η λήψη απέτυχε: {name}"));
                self.downloads.save_if_dirty(&self.data_dir);
            }
            Some(_) => self.downloads.save_if_dirty(&self.data_dir),
            None => {}
        }
        self.push_downloads();
    }

    fn push_downloads(&self) {
        let items: Vec<&downloads::Item> = self.downloads.items.iter().take(30).collect();
        let summary = self.downloads_summary();
        let _ = self.chrome.evaluate_script(&format!("window.setDownloads && setDownloads({summary})"));
        if self.popup_mode == Some(PopupMode::Downloads) {
            let list: Vec<&downloads::Item> = items.iter().take(6).copied().collect();
            if let Some(popup) = &self.popup {
                let _ = popup.evaluate_script(&format!("window.showDownloads && showDownloads({})", json!(list)));
            }
        }
        self.push_pages("downloads");
    }

    /// For the toolbar button: shown after a download this session, with progress.
    fn downloads_summary(&self) -> Value {
        let running: Vec<&downloads::Item> = self.downloads.items.iter().filter(|d| d.state == "progress").collect();
        let (got, total) = running.iter().fold((0i64, 0i64), |(g, t), d| (g + d.received, t + d.total.max(0)));
        let pct = if total > 0 { (100 * got / total) as i64 } else { -1 };
        json!({ "running": running.len(), "pct": pct })
    }

    fn show_downloads_popup(&mut self, msg: &Value) {
        if self.popup_mode == Some(PopupMode::Downloads) {
            self.hide_popup();
            return;
        }
        let list: Vec<&downloads::Item> = self.downloads.items.iter().take(6).collect();
        let rows = list.len().max(1) + 2;
        self.popup_eval(format!("window.showDownloads && showDownloads({})", json!(list)));
        let num = |k: &str| msg.pointer(&format!("/rect/{k}")).and_then(Value::as_f64).unwrap_or(0.0);
        let w = 360.0;
        let h = rows as f64 * 44.0 + 28.0;
        self.show_popup_at(PopupMode::Downloads, num("x") + num("w") - w, chrome_h(), w, h);
    }

    fn download_action(&mut self, action: &str, id: u64) {
        let path = self.downloads.get(id).map(|d| d.path.clone()).unwrap_or_default();
        match action {
            "open" if !path.is_empty() => explorer(&[&format!("\"{path}\"")]),
            "show" if !path.is_empty() => explorer(&[&format!("/select,\"{path}\"")]),
            "folder" => {
                let dir = self
                    .downloads
                    .items
                    .iter()
                    .find_map(|d| Path::new(&d.path).parent().map(Path::to_path_buf))
                    .unwrap_or_else(downloads_folder);
                explorer(&[&format!("\"{}\"", dir.display())]);
            }
            "cancel" | "pause" | "resume" => {
                if let Some(state) = downloads::control(id, action) {
                    self.downloads.set_state(id, &state);
                }
            }
            "remove" => self.downloads.remove(id),
            "clear" => self.downloads.clear(),
            "all" => {
                self.hide_popup();
                self.open_page("downloads");
                return;
            }
            _ => {}
        }
        self.downloads.save_if_dirty(&self.data_dir);
        self.push_downloads();
    }
}

fn zoom_host(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().map(|h| h.trim_start_matches("www.").to_lowercase())
}

impl App {
    /// Remember the site's icon (not for private tabs), for the new tab page.
    fn on_favicon(&mut self, id: u64, uri: String) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return };
        if tab.private || tab.internal || !uri.starts_with("http") || uri.len() > 2048 {
            return;
        }
        let Some(host) = zoom_host(&tab.url) else { return };
        if self.favicons.get(&host) == Some(&uri) {
            return;
        }
        if self.favicons.len() >= 400 && !self.favicons.contains_key(&host) {
            // Keep the file small: forget icons of sites that are no longer frequent.
            let keep: std::collections::HashSet<String> = self.history.top_sites(50).iter().filter_map(|s| zoom_host(&s.url)).collect();
            self.favicons.retain(|h, _| keep.contains(h));
        }
        self.favicons.insert(host, uri);
        if let Ok(json) = serde_json::to_string(&self.favicons) {
            let _ = std::fs::write(self.data_dir.join("favicons.json"), json);
        }
    }

    fn on_zoom(&mut self, id: u64, z: f64) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        if (tab.zoom - z).abs() < 0.001 {
            return;
        }
        tab.zoom = z;
        if !tab.private && !tab.internal {
            if let Some(host) = zoom_host(&tab.url) {
                if (z - 1.0).abs() < 0.01 {
                    self.zooms.remove(&host);
                } else {
                    self.zooms.insert(host, (z * 100.0).round() / 100.0);
                }
                if let Ok(json) = serde_json::to_string(&self.zooms) {
                    let _ = std::fs::write(self.data_dir.join("zoom.json"), json);
                }
            }
        }
        if Some(id) == self.active {
            self.push_state();
        }
    }

    /// WebView2 keeps one zoom per view; set the site's own when the site changes.
    fn apply_site_zoom(&mut self, id: u64) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        if tab.internal {
            return;
        }
        let want = zoom_host(&tab.url).and_then(|h| self.zooms.get(&h).copied()).unwrap_or(1.0);
        if (want - tab.zoom).abs() > 0.001 {
            if let Some(view) = &tab.view {
                let _ = view.zoom(want);
                tab.zoom = want;
            }
        }
    }
}
