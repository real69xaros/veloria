//! Network ad/tracker blocking with Brave's adblock-rust engine.
//!
//! Filter lists are downloaded to `<data>/filters/` and refreshed every few
//! days. The engine is built on a background thread, serialized, and loaded
//! on the UI thread (the engine itself is single-threaded). Every WebView gets
//! a WebResourceRequested handler that answers blocked requests with a 403
//! before anything is downloaded, plus element-hiding CSS on DOMContentLoaded.

use crate::settings::AdblockSettings;
use adblock::request::Request;
use adblock::{Engine, FilterSet, lists::ParseOptions};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::*;
#[cfg(windows)]
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, DOMContentLoadedEventHandler, NavigationStartingEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
#[cfg(windows)]
use windows::Win32::System::Com::IStream;
#[cfg(windows)]
use windows::core::{HSTRING, Interface, PWSTR, w};

#[cfg(target_os = "linux")]
#[path = "linux/adblock.rs"]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{attach, rules_changed};

/// The lists as WebKit content blocker rules (Linux), next to engine.dat.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const WEBKIT_RULES: &str = "webkit.json";

const LISTS: &[(&str, &str)] = &[
    ("easylist", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy", "https://easylist.to/easylist/easyprivacy.txt"),
    ("cookie_notices", "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt"),
    ("ublock", "https://ublockorigin.github.io/uAssets/filters/filters.txt"),
    ("ublock-quick-fixes", "https://ublockorigin.github.io/uAssets/filters/quick-fixes.txt"),
    ("ublock-unbreak", "https://ublockorigin.github.io/uAssets/filters/unbreak.txt"),
    ("ublock-privacy", "https://ublockorigin.github.io/uAssets/filters/privacy.txt"),
    // More trackers, malware and scam sites, and public sites probing the local network.
    // (AdGuard Tracking Protection was tried: 18 MB of rules, +26 MB RAM, mostly EasyPrivacy again.)
    ("extra-peterlowe", "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=0&mimetype=plaintext"),
    ("extra-badware", "https://ublockorigin.github.io/uAssets/filters/badware.txt"),
    ("extra-lan-block", "https://ublockorigin.github.io/uAssets/filters/lan-block.txt"),
];

fn enabled_lists(cfg: &AdblockSettings) -> Vec<(&'static str, &'static str)> {
    LISTS
        .iter()
        .copied()
        .filter(|(name, _)| match *name {
            "easylist" => cfg.easylist,
            "easyprivacy" => cfg.easyprivacy,
            "cookie_notices" => cfg.cookie_notices,
            name if name.starts_with("ublock") => cfg.ublock,
            name if name.starts_with("extra-") => cfg.privacy_lists,
            _ => false,
        })
        .collect()
}

/// Result of a background build, sent to the UI thread.
pub struct BuiltEngine {
    pub bytes: Vec<u8>,
    /// uBlock's scriptlets as adblock-rust resources (JSON), kept apart from the engine.
    pub resources: Option<String>,
    pub rules: usize,
    pub summary: String,
}

/// Which lists the cached engine was built from, e.g. "easylist,easyprivacy".
fn lists_key(cfg: &AdblockSettings) -> String {
    enabled_lists(cfg).iter().map(|(name, _)| *name).collect::<Vec<_>>().join(",")
}

/// The engine saved by the last build, if it was built from the same lists.
/// Loading it takes milliseconds, so blocking works from the very first page.
pub fn load_cached(data_dir: &Path, cfg: &AdblockSettings) -> Option<BuiltEngine> {
    let dir = data_dir.join("filters");
    let meta = std::fs::read_to_string(dir.join("engine.meta")).ok()?;
    let mut lines = meta.lines();
    if lines.next()? != lists_key(cfg) {
        return None;
    }
    let rules = lines.next()?.parse().ok()?;
    let bytes = std::fs::read(dir.join("engine.dat")).ok()?;
    let resources = std::fs::read_to_string(dir.join("resources.json")).ok();
    Some(BuiltEngine { bytes, resources, rules, summary: String::new() })
}

/// Download stale lists and build a serialized engine. Runs off the UI thread.
/// `Ok(None)` means the cached engine is still current: nothing to do.
pub fn build_in_background(
    data_dir: &Path,
    cfg: &AdblockSettings,
) -> Result<Option<BuiltEngine>, String> {
    let dir = data_dir.join("filters");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let max_age = Duration::from_secs(u64::from(cfg.update_days) * 24 * 3600);
    let is_stale = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > max_age)
            .unwrap_or(true)
    };
    let lists = enabled_lists(cfg);
    let any_stale = lists.iter().any(|(name, _)| is_stale(&dir.join(format!("{name}.txt"))))
        || (cfg.ublock && is_stale(&dir.join("resources.json")))
        // Linux blocks through WebKit content filters, built from the same lists.
        || (cfg!(target_os = "linux") && !dir.join(WEBKIT_RULES).exists());
    if !any_stale && load_cached(data_dir, cfg).is_some() {
        return Ok(None);
    }

    // Linux needs the raw rules again for the WebKit conversion (debug mode keeps them).
    let mut set = FilterSet::new(cfg!(target_os = "linux"));
    let mut rules = 0;
    let mut notes = Vec::new();
    for (name, url) in lists {
        let path = dir.join(format!("{name}.txt"));
        if is_stale(&path) {
            match download(url) {
                Ok(text) => {
                    let _ = std::fs::write(&path, &text);
                    notes.push(format!("{name}: ενημερώθηκε"));
                }
                Err(err) => notes.push(format!("{name}: σφάλμα λήψης ({err})")),
            }
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            rules += text
                .lines()
                .filter(|l| !l.is_empty() && !l.starts_with('!') && !l.starts_with('['))
                .count();
            // uBlock's own lists may use its "trusted" scriptlets, as in uBlock itself.
            let options = if name.starts_with("ublock") {
                ParseOptions { permissions: crate::ubo::TRUSTED, ..Default::default() }
            } else {
                ParseOptions::default()
            };
            set.add_filter_list(text, options);
        }
    }
    let resources = if cfg.ublock { scriptlet_resources(&dir, &is_stale, &mut notes) } else { None };
    #[cfg(target_os = "linux")]
    linux::write_webkit_rules(&dir, set.clone(), &mut notes);
    let engine = Engine::new_with_filter_set(set);
    let bytes = engine.serialize();
    let _ = std::fs::write(dir.join("engine.dat"), &bytes);
    let _ = std::fs::write(dir.join("engine.meta"), format!("{}\n{rules}\n", lists_key(cfg)));
    Ok(Some(BuiltEngine { bytes, resources, rules, summary: notes.join(", ") }))
}

/// uBlock's scriptlets, downloaded and converted when stale; the JSON is cached in
/// `resources.json`. On a failed download the previous copy is kept.
fn scriptlet_resources(dir: &Path, is_stale: &dyn Fn(&Path) -> bool, notes: &mut Vec<String>) -> Option<String> {
    let path = dir.join("resources.json");
    if !is_stale(&path) {
        return std::fs::read_to_string(&path).ok();
    }
    let names = download(crate::ubo::LIST_URL)
        .map(|listing| crate::ubo::file_names(&listing))
        .ok()
        .filter(|names| !names.is_empty())
        .unwrap_or_else(|| crate::ubo::FALLBACK_FILES.iter().map(|s| s.to_string()).collect());
    let mut files = Vec::new();
    for name in names {
        match download(&format!("{}{name}", crate::ubo::BASE_URL)) {
            Ok(text) => files.push((name, text)),
            Err(err) => {
                notes.push(format!("scriptlets: σφάλμα λήψης ({err})"));
                return std::fs::read_to_string(&path).ok();
            }
        }
    }
    let resources = crate::ubo::assemble(&files);
    let json = serde_json::to_string(&resources).ok()?;
    let _ = std::fs::write(&path, &json);
    notes.push(format!("scriptlets: {}", resources.len()));
    Some(json)
}

fn download(url: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        // Windows TLS (schannel) and the system certificate store; no Rustls.
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    agent
        .get(url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// The engine shared by every WebView handler on the UI thread.
#[derive(Default)]
pub struct Blocker {
    engine: Option<Engine>,
    pub rules: usize,
}

pub type SharedBlocker = Rc<RefCell<Blocker>>;

impl Blocker {
    pub fn load(&mut self, built: &BuiltEngine) -> bool {
        let mut engine = Engine::default();
        if engine.deserialize(&built.bytes).is_ok() {
            if let Some(json) = &built.resources {
                if let Ok(resources) = serde_json::from_str::<Vec<adblock::resources::Resource>>(json) {
                    engine.use_resources(resources);
                }
            }
            self.engine = Some(engine);
            self.rules = built.rules;
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.engine = None;
        self.rules = 0;
    }

    pub fn is_ready(&self) -> bool {
        self.engine.is_some()
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn should_block(&self, url: &str, source: &str, kind: &str) -> bool {
        let Some(engine) = &self.engine else { return false };
        let Ok(request) = Request::new(url, source, kind, "GET") else { return false };
        engine.check_network_request(&request).should_block()
    }

    /// The scriptlets for a page (`+js(...)` filters), ready to inject, or None.
    fn scriptlets(&self, url: &str) -> Option<String> {
        let engine = self.engine.as_ref()?;
        let script = engine.url_cosmetic_resources(url).injected_script;
        (!script.trim().is_empty()).then(|| crate::ubo::wrap(&script))
    }

    /// Generic element hiding (`##.ad-box` style rules) for the classes and ids the
    /// page reported; only the matching rules, as uBlock does.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn generic_css(&self, url: &str, classes: &[String], ids: &[String]) -> Option<String> {
        let engine = self.engine.as_ref()?;
        let resources = engine.url_cosmetic_resources(url);
        if resources.generichide {
            return None;
        }
        let selectors = engine.hidden_class_id_selectors(classes, ids, &resources.exceptions);
        if selectors.is_empty() {
            return None;
        }
        Some(selectors.iter().map(|s| format!("{s}{{display:none!important}}\n")).collect())
    }

    fn hide_css(&self, url: &str) -> Option<String> {
        let engine = self.engine.as_ref()?;
        let resources = engine.url_cosmetic_resources(url);
        if resources.hide_selectors.is_empty() {
            return None;
        }
        // One rule per selector, so one invalid selector cannot break the rest.
        let css: String = resources
            .hide_selectors
            .iter()
            .map(|s| format!("{s}{{display:none!important}}\n"))
            .collect();
        Some(css)
    }
}

/// Per-tab state the handlers need.
#[derive(Clone)]
pub struct TabHooks {
    /// URL of the tab's top document (updated on every main-frame navigation).
    pub page_url: Rc<RefCell<String>>,
    /// Requests blocked since the last main-frame navigation.
    pub blocked: Rc<Cell<u32>>,
}

impl TabHooks {
    pub fn new(url: &str) -> Self {
        Self { page_url: Rc::new(RefCell::new(url.to_string())), blocked: Rc::new(Cell::new(0)) }
    }
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_lowercase()))
        .unwrap_or_default()
}

fn is_exception(url: &str, exceptions: &[String]) -> bool {
    let host = host_of(url);
    exceptions.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

#[cfg(windows)]
fn request_type(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match context {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "sub_frame",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
        | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => "csp_report",
        _ => "other",
    }
}

/// Hook a tab's WebView: network blocking and element hiding.
#[cfg(windows)]
pub fn attach(
    webview: &ICoreWebView2,
    environment: &ICoreWebView2Environment,
    blocker: &SharedBlocker,
    hooks: &TabHooks,
    exceptions: Vec<String>,
    cosmetic: bool,
    gpc: bool,
) -> windows::core::Result<()> {
    unsafe {
        // Frames in other processes (ad iframes) only report requests with the
        // "source kinds" filter; fall back to the plain filter on old runtimes.
        // Service workers are left out on purpose: intercepting their fetches
        // breaks cross-origin images they pass through (Gmail's icons and
        // avatars). The page's own request is still checked before the worker
        // sees it, so blocking does not miss anything.
        let kinds = COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS(
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_DOCUMENT.0
                | COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_SHARED_WORKER.0,
        );
        match webview.cast::<ICoreWebView2_22>() {
            Ok(wv22) => wv22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                kinds,
            )?,
            Err(_) => webview.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?,
        }
    }

    let blocker_req = blocker.clone();
    let hooks_req = hooks.clone();
    let exceptions_req = exceptions.clone();
    let env = environment.clone();
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        let request = unsafe { args.Request()? };
        let mut uri = PWSTR::null();
        unsafe { request.Uri(&mut uri)? };
        let uri = take_pwstr(uri);
        if !uri.starts_with("http") {
            return Ok(());
        }
        if gpc {
            // Global Privacy Control: "do not sell or share my data" (legally binding in some places).
            if let Ok(headers) = unsafe { request.Headers() } {
                let _ = unsafe { headers.SetHeader(w!("Sec-GPC"), w!("1")) };
            }
        }
        let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER;
        unsafe { args.ResourceContext(&mut context)? };

        let page = hooks_req.page_url.borrow().clone();
        // Never block the tab's own top document.
        if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT && uri == page {
            return Ok(());
        }
        if is_exception(&page, &exceptions_req) {
            return Ok(());
        }
        if blocker_req.borrow().should_block(&uri, &page, request_type(context)) {
            let response = unsafe {
                env.CreateWebResourceResponse(None::<&IStream>, 403, w!("Blocked"), w!(""))?
            };
            unsafe { args.SetResponse(&response)? };
            hooks_req.blocked.set(hooks_req.blocked.get() + 1);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe { webview.add_WebResourceRequested(&handler, &mut token)? };

    // Scriptlets and the site's hiding rules have to be in place before the
    // page's own scripts run. A document-start script is registered for the URL
    // each top-level navigation goes to (the network round trip leaves plenty of
    // time); a host check keeps it from running on any other site.
    let current: Rc<RefCell<(String, Option<String>)>> = Rc::default(); // (host, script id)
    let blocker_nav = blocker.clone();
    let exceptions_nav = exceptions.clone();
    let starting = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
        let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
        let mut uri = PWSTR::null();
        unsafe { args.Uri(&mut uri)? };
        let uri = take_pwstr(uri);
        let host = host_of(&uri);
        if host == current.borrow().0 {
            return Ok(()); // same site: the registered script already fits
        }
        if let Some(old) = current.borrow_mut().1.take() {
            unsafe {
                let _ = sender.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(old));
            }
        }
        current.borrow_mut().0 = host.clone();
        if !uri.starts_with("http") || is_exception(&uri, &exceptions_nav) {
            return Ok(());
        }
        let blocker = blocker_nav.borrow();
        // Scriptlets first: they must run before any of the page's scripts.
        let mut body = blocker.scriptlets(&uri).unwrap_or_default();
        if cosmetic {
            if let Some(css) = blocker.hide_css(&uri) {
                // At document start there is no <html> yet: wait for it.
                let css = serde_json::to_string(&css).unwrap_or_default();
                body += &format!(
                    "\n(()=>{{const put=()=>{{const r=document.documentElement;if(!r)return false;if(document.getElementById('fw-cosmetic'))return true;const s=document.createElement('style');s.id='fw-cosmetic';s.textContent={css};(document.head||r).appendChild(s);return true;}};if(!put()){{const o=new MutationObserver(()=>{{if(put())o.disconnect();}});o.observe(document,{{childList:true}});}}}})();\n"
                );
            }
        }
        if body.is_empty() {
            return Ok(());
        }
        let host_js = serde_json::to_string(&host).unwrap_or_default();
        let script = format!("if(location.hostname.replace(/^www\\./,'')==={host_js}){{\n{body}\n}}");
        let slot = current.clone();
        let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_err, id| {
            slot.borrow_mut().1 = Some(id);
            Ok(())
        }));
        unsafe {
            let _ = sender.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &done);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe { webview.add_NavigationStarting(&starting, &mut token)? };

    // Generic hiding rules (`##.ad-box`): the page reports the classes and ids
    // it uses and gets back only the rules that match them.
    if cosmetic {
        unsafe {
            let _ = webview.AddScriptToExecuteOnDocumentCreated(
                &HSTRING::from(COLLECT_CLASSES_JS),
                None::<&ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>,
            );
        }
        let blocker_msg = blocker.clone();
        let hooks_msg = hooks.clone();
        let exceptions_msg = exceptions.clone();
        let received = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else { return Ok(()) };
            let mut json = PWSTR::null();
            unsafe { args.WebMessageAsJson(&mut json)? };
            let json = take_pwstr(json);
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&json) else { return Ok(()) };
            let Some(found) = msg.get("veloriaCosmetic") else { return Ok(()) };
            let list = |k: &str| -> Vec<String> {
                found.get(k).and_then(|v| v.as_array()).map(|a| {
                    a.iter().filter_map(|v| v.as_str()).take(5000).map(str::to_string).collect()
                }).unwrap_or_default()
            };
            let page = hooks_msg.page_url.borrow().clone();
            if !page.starts_with("http") || is_exception(&page, &exceptions_msg) {
                return Ok(());
            }
            if let Some(css) = blocker_msg.borrow().generic_css(&page, &list("c"), &list("i")) {
                let css = serde_json::to_string(&css).unwrap_or_default();
                let script = format!(
                    "(()=>{{let s=document.getElementById('fw-generic');if(!s){{s=document.createElement('style');s.id='fw-generic';(document.head||document.documentElement).appendChild(s);}}s.textContent+={css};}})()"
                );
                unsafe {
                    let _ = sender.ExecuteScript(&HSTRING::from(script), None::<&ICoreWebView2ExecuteScriptCompletedHandler>);
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe { webview.add_WebMessageReceived(&received, &mut token)? };
    }

    if cosmetic {
        let blocker_css = blocker.clone();
        let hooks_css = hooks.clone();
        let loaded = DOMContentLoadedEventHandler::create(Box::new(move |sender, _args| {
            let Some(sender) = sender else { return Ok(()) };
            let page = hooks_css.page_url.borrow().clone();
            if !page.starts_with("http") || is_exception(&page, &exceptions) {
                return Ok(());
            }
            if let Some(css) = blocker_css.borrow().hide_css(&page) {
                let css = serde_json::to_string(&css).unwrap_or_default();
                let script = format!(
                    "(()=>{{if(document.getElementById('fw-cosmetic'))return;const s=document.createElement('style');s.id='fw-cosmetic';s.textContent={css};(document.head||document.documentElement).appendChild(s);}})()"
                );
                unsafe {
                    let _ = sender.ExecuteScript(
                        &HSTRING::from(script),
                        None::<&ICoreWebView2ExecuteScriptCompletedHandler>,
                    );
                }
            }
            Ok(())
        }));
        if let Ok(wv2) = webview.cast::<ICoreWebView2_2>() {
            let mut token = 0i64;
            unsafe { wv2.add_DOMContentLoaded(&loaded, &mut token)? };
        }
    }
    Ok(())
}

/// Runs in every frame: collects the class names and ids in use and sends the
/// new ones to the browser, which answers with the generic hiding rules that
/// match. Batched, and stops after a few thousand names.
#[cfg(windows)]
const COLLECT_CLASSES_JS: &str = r#"(()=>{
if(window.top!==window||!window.chrome||!chrome.webview)return;
const seenC=new Set(),seenI=new Set();let c=[],i=[],timer=0,total=0;
const flush=()=>{timer=0;if(!c.length&&!i.length)return;
try{chrome.webview.postMessage({veloriaCosmetic:{c,i}})}catch(e){}c=[];i=[];};
const add=el=>{if(total>8000)return;
if(el.id&&!seenI.has(el.id)){seenI.add(el.id);i.push(el.id);total++;}
const cl=el.classList;if(cl)for(const n of cl)if(!seenC.has(n)){seenC.add(n);c.push(n);total++;}};
const scan=root=>{if(root.nodeType!==1)return;add(root);
for(const el of root.querySelectorAll('[id],[class]'))add(el);
if(!timer&&(c.length||i.length))timer=setTimeout(flush,120);};
const start=()=>{scan(document.documentElement);
new MutationObserver(ms=>{for(const m of ms){if(m.type==='attributes')add(m.target);else for(const n of m.addedNodes)scan(n);}
if(!timer&&(c.length||i.length))timer=setTimeout(flush,250);})
.observe(document.documentElement,{childList:true,subtree:true,attributes:true,attributeFilter:['class','id']});};
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',start,{once:true});else start();
})();"#;

#[cfg(test)]
mod tests {
    /// `FW_FILTERS_DIR`: a profile's `filters` folder (engine.dat + resources.json).
    #[test]
    fn cached_engine_has_youtube_scriptlets() {
        let Ok(dir) = std::env::var("FW_FILTERS_DIR") else { return };
        let dir = std::path::Path::new(&dir);
        let built = super::BuiltEngine {
            bytes: std::fs::read(dir.join("engine.dat")).unwrap(),
            resources: std::fs::read_to_string(dir.join("resources.json")).ok(),
            rules: 0,
            summary: String::new(),
        };
        let mut blocker = super::Blocker::default();
        assert!(blocker.load(&built));
        let json = built.resources.as_deref().unwrap();
        let parsed = serde_json::from_str::<Vec<adblock::resources::Resource>>(json);
        eprintln!("resources parse: {:?}", parsed.as_ref().map(|r| r.len()).map_err(|e| e.to_string()));
        let script = blocker.scriptlets("https://www.youtube.com/watch?v=x");
        eprintln!("script len: {:?}", script.as_ref().map(|s| s.len()));
        assert!(script.is_some());
    }
}
