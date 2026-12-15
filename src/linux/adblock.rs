//! Ad blocking on WebKitGTK.
//!
//! WebKitGTK has no hook that can stop a single request, so the network part uses WebKit's
//! content filters (Safari's content blocker rules): adblock-rust turns the filter lists
//! into those rules when the engine is built (`webkit.json`), WebKit compiles them once into
//! its filter store (`filters/webkit-store`) and every tab gets the compiled filter. The lists'
//! generic element hiding (`##.ad-box`) comes with them as `css-display-none` rules.
//!
//! uBlock's scriptlets (YouTube video ads) and each site's own hiding rules are added as a
//! document-start script for the site a tab navigates to, as on Windows.

use super::{SharedBlocker, TabHooks, host_of, is_exception};
use gtk::prelude::{Cast, ObjectExt};
use std::cell::RefCell;
use std::ffi::{CString, c_void};
use std::path::{Path, PathBuf};
use webkit2gtk::ffi;
use webkit2gtk::glib::translate::ToGlibPtr;
use webkit2gtk::{
    NavigationPolicyDecisionExt, PolicyDecisionType, URIRequestExt, UserContentInjectedFrames, UserContentManagerExt,
    UserScript, UserScriptInjectionTime, WebViewExt,
};

/// Converts the lists to WebKit rules and writes them to `webkit.json`. Runs on the build thread.
pub fn write_webkit_rules(dir: &Path, set: adblock::lists::FilterSet, notes: &mut Vec<String>) {
    match set.into_content_blocking() {
        Ok((rules, _)) => match serde_json::to_vec(&rules) {
            Ok(json) => {
                let tmp = dir.join("webkit.json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, dir.join(super::WEBKIT_RULES));
                }
                notes.push(format!("webkit: {} κανόνες", rules.len()));
            }
            Err(e) => notes.push(format!("webkit: {e}")),
        },
        Err(()) => notes.push("webkit: η μετατροπή απέτυχε".into()),
    }
}

/// Rules that switch blocking off on the user's exception sites, appended to the lists.
fn exception_rules(exceptions: &[String]) -> String {
    let domains: Vec<String> = exceptions.iter().map(|h| h.trim().trim_start_matches("www.").to_lowercase()).filter(|h| !h.is_empty()).map(|h| format!("*{h}")).collect();
    if domains.is_empty() {
        return String::new();
    }
    serde_json::json!({ "trigger": { "url-filter": ".*", "if-domain": domains }, "action": { "type": "ignore-previous-rules" } }).to_string()
}

/// The filter's name in the store: changes with the rules file and with the exceptions.
fn identifier(rules: &Path, exceptions: &[String]) -> Option<String> {
    let meta = std::fs::metadata(rules).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in format!("{}|{mtime}|{}", meta.len(), exceptions.join(",")).bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    Some(format!("veloria-{h:016x}"))
}

/// A compiled filter (owned reference).
struct Filter(*mut ffi::WebKitUserContentFilter);
impl Drop for Filter {
    fn drop(&mut self) {
        unsafe { ffi::webkit_user_content_filter_unref(self.0) };
    }
}

#[derive(Default)]
struct State {
    store: Option<*mut ffi::WebKitUserContentFilterStore>,
    /// The filter last asked for and, once compiled, the filter itself.
    id: String,
    filter: Option<Filter>,
    /// The exception sites the filter was asked for with.
    exceptions: Vec<String>,
    /// Every tab's content manager (weak: closed tabs drop out).
    managers: Vec<glib::WeakRef<webkit2gtk::UserContentManager>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn add_filter(manager: &webkit2gtk::UserContentManager, filter: &Filter) {
    unsafe { ffi::webkit_user_content_manager_add_filter(manager.to_glib_none().0, filter.0) };
}

type Done = Box<dyn FnOnce(*mut gio::ffi::GAsyncResult)>;

unsafe extern "C" fn on_ready(_source: *mut glib::gobject_ffi::GObject, result: *mut gio::ffi::GAsyncResult, data: *mut c_void) {
    let done: Box<Done> = unsafe { Box::from_raw(data.cast()) };
    done(result);
}

fn store(dir: &Path) -> *mut ffi::WebKitUserContentFilterStore {
    STATE.with(|s| {
        *s.borrow_mut().store.get_or_insert_with(|| {
            let path = CString::new(dir.join("webkit-store").to_string_lossy().as_bytes()).unwrap_or_default();
            unsafe { ffi::webkit_user_content_filter_store_new(path.as_ptr()) }
        })
    })
}

/// The compiled filter arrived (or failed): hand it to every manager that waits for it.
fn finished(id: &str, filter: *mut ffi::WebKitUserContentFilter, error: *mut glib::ffi::GError) {
    if filter.is_null() {
        let msg = if error.is_null() { String::new() } else { unsafe { glib::translate::from_glib_full::<_, glib::Error>(error) }.to_string() };
        eprintln!("adblock: WebKit filter could not be compiled: {msg}");
        return;
    }
    let filter = Filter(filter);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.id != id {
            return; // a newer filter was asked for meanwhile
        }
        // Every open tab switches to the new filter.
        s.managers.retain(|w| w.upgrade().is_some());
        for m in s.managers.iter().filter_map(|w| w.upgrade()) {
            m.remove_all_filters();
            add_filter(&m, &filter);
        }
        s.filter = Some(filter);
    });
}

/// Compile `rules` (+ exception rules) into the store as `id`.
fn save(store: *mut ffi::WebKitUserContentFilterStore, id: String, rules: &Path, exceptions: &[String]) {
    let Ok(mut json) = std::fs::read(rules) else { return };
    let extra = exception_rules(exceptions);
    if !extra.is_empty() && json.last() == Some(&b']') {
        json.pop();
        json.extend_from_slice(format!(",{extra}]").as_bytes());
    }
    let bytes = glib::Bytes::from_owned(json);
    let cid = CString::new(id.clone()).unwrap_or_default();
    let done: Done = Box::new(move |result| {
        let mut error = std::ptr::null_mut();
        let filter = unsafe { ffi::webkit_user_content_filter_store_save_finish(store, result, &mut error) };
        finished(&id, filter, error);
    });
    unsafe {
        ffi::webkit_user_content_filter_store_save(
            store,
            cid.as_ptr(),
            bytes.to_glib_none().0,
            std::ptr::null_mut(),
            Some(on_ready),
            Box::into_raw(Box::new(done)).cast(),
        );
    }
}

/// Load `id` from the store, compiling it first if it is not there.
fn load_or_save(dir: PathBuf, id: String, exceptions: Vec<String>) {
    let store = store(&dir);
    let cid = CString::new(id.clone()).unwrap_or_default();
    let done: Done = Box::new(move |result| {
        let filter = unsafe { ffi::webkit_user_content_filter_store_load_finish(store, result, std::ptr::null_mut()) };
        if filter.is_null() {
            save(store, id, &dir.join(super::WEBKIT_RULES), &exceptions);
        } else {
            finished(&id, filter, std::ptr::null_mut());
        }
    });
    unsafe {
        ffi::webkit_user_content_filter_store_load(store, cid.as_ptr(), std::ptr::null_mut(), Some(on_ready), Box::into_raw(Box::new(done)).cast());
    }
}

/// Compile the filter for the current rules file and `exceptions` unless it is the one
/// in use or being compiled. Every registered tab gets it once it is ready.
fn ensure_filter(exceptions: &[String]) {
    let dir = crate::data_dir().join("filters");
    let Some(id) = identifier(&dir.join(super::WEBKIT_RULES), exceptions) else { return };
    let start = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.exceptions = exceptions.to_vec();
        if s.id == id {
            return false;
        }
        s.id = id.clone();
        s.filter = None;
        true
    });
    if start {
        load_or_save(dir, id, exceptions.to_vec());
    }
}

/// Give the tab the network filter: now if it is compiled, else once it is.
fn network_filter(manager: &webkit2gtk::UserContentManager, exceptions: &[String]) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.managers.retain(|w| w.upgrade().is_some());
        s.managers.push(manager.downgrade());
    });
    ensure_filter(exceptions);
    STATE.with(|s| {
        if let Some(f) = &s.borrow().filter {
            add_filter(manager, f);
        }
    });
}

/// New filter lists were built (webkit.json changed): open tabs move to the new filter.
pub fn rules_changed() {
    let exceptions = STATE.with(|s| s.borrow().exceptions.clone());
    ensure_filter(&exceptions);
}

/// Global Privacy Control for scripts ("do not sell or share my data"). The `Sec-GPC`
/// header itself cannot be added on WebKitGTK.
const GPC_JS: &str = "try{Object.defineProperty(Navigator.prototype,'globalPrivacyControl',{get:()=>true,configurable:true})}catch(e){}";

/// Hook a tab's view: network filter, scriptlets and the site's hiding rules.
pub fn attach(
    view: &webkit2gtk::WebView,
    _environment: &webkit2gtk::WebView,
    blocker: &SharedBlocker,
    _hooks: &TabHooks,
    exceptions: Vec<String>,
    cosmetic: bool,
    gpc: bool,
) -> Result<(), String> {
    let manager = view.user_content_manager().ok_or("no user content manager")?;
    network_filter(&manager, &exceptions);

    // (host, script) registered for the site the tab is on.
    let current: RefCell<(String, Option<UserScript>)> = RefCell::default();
    let blocker = blocker.clone();
    view.connect_decide_policy(move |_, decision, kind| {
        if kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let Some(nav) = decision.downcast_ref::<webkit2gtk::NavigationPolicyDecision>() else { return false };
        let Some(uri) = nav.navigation_action().and_then(|a| a.request()).and_then(|r| URIRequestExt::uri(&r)).map(|u| u.to_string()) else {
            return false;
        };
        let host = host_of(&uri);
        if host == current.borrow().0 {
            return false; // same site: the registered script already fits
        }
        if let Some(old) = current.borrow_mut().1.take() {
            manager.remove_script(&old);
        }
        current.borrow_mut().0 = host.clone();
        if !uri.starts_with("http") {
            return false;
        }
        let mut body = String::new();
        if gpc {
            body += GPC_JS;
            body.push('\n');
        }
        if !is_exception(&uri, &exceptions) {
            let blocker = blocker.borrow();
            // Scriptlets first: they must run before any of the page's scripts.
            body += &blocker.scriptlets(&uri).unwrap_or_default();
            if cosmetic {
                if let Some(css) = blocker.hide_css(&uri) {
                    let css = serde_json::to_string(&css).unwrap_or_default();
                    body += &format!(
                        "\n(()=>{{const put=()=>{{const r=document.documentElement;if(!r)return false;if(document.getElementById('fw-cosmetic'))return true;const s=document.createElement('style');s.id='fw-cosmetic';s.textContent={css};(document.head||r).appendChild(s);return true;}};if(!put()){{const o=new MutationObserver(()=>{{if(put())o.disconnect();}});o.observe(document,{{childList:true}});}}}})();\n"
                    );
                }
            }
        }
        if body.trim().is_empty() {
            return false;
        }
        let host_js = serde_json::to_string(&host).unwrap_or_default();
        let source = format!("if(location.hostname.replace(/^www\\./,'')==={host_js}){{\n{body}\n}}");
        let script = UserScript::new(&source, UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start, &[], &[]);
        manager.add_script(&script);
        current.borrow_mut().1 = Some(script);
        false // let the navigation go on
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn exceptions_become_one_rule() {
        assert_eq!(super::exception_rules(&[]), "");
        let r: serde_json::Value = serde_json::from_str(&super::exception_rules(&["www.example.com".into(), "a.org".into()])).unwrap();
        assert_eq!(r["trigger"]["if-domain"], serde_json::json!(["*example.com", "*a.org"]));
        assert_eq!(r["action"]["type"], "ignore-previous-rules");
    }

    #[test]
    fn lists_convert_to_webkit_rules() {
        let mut set = adblock::lists::FilterSet::new(true);
        set.add_filter_list("||ads.example.com^\n##.ad-banner\nexample.org##.sponsored\n".into(), Default::default());
        let dir = std::env::temp_dir().join(format!("veloria-cb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut notes = Vec::new();
        super::write_webkit_rules(&dir, set, &mut notes);
        let rules: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(dir.join(super::super::WEBKIT_RULES)).unwrap()).unwrap();
        assert!(rules.iter().any(|r| r["action"]["type"] == "block"), "{rules:?}");
        assert!(rules.iter().any(|r| r["action"]["type"] == "css-display-none"), "{rules:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
