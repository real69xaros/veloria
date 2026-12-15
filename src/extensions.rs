//! Chrome Web Store extensions on WebView2.
//!
//! WebView2 can run unpacked extensions (`ICoreWebView2Profile7::AddBrowserExtension`)
//! but has no store and no toolbar. So we download the store's CRX file,
//! unpack it to `extensions/<store id>/`, add it to the profile, and show
//! its popup page ourselves.
#![cfg_attr(not(windows), allow(dead_code))] // Linux runs no Chrome extensions

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::*;
#[cfg(windows)]
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    take_pwstr,
};
#[cfg(windows)]
use windows::core::{BOOL, HSTRING, Interface, PWSTR};

/// Installed on first start: (store id, name).
#[cfg(windows)]
pub const DEFAULTS: &[(&str, &str)] = &[
    ("mnjggcdmjocbbbhaepdhchncahnbgone", "SponsorBlock"),
    ("nngceckbapebfimnlniiiahkandclblb", "Bitwarden"),
];

/// One extension we installed, as saved in `extensions/registry.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub store_id: String,
    pub name: String,
    pub version: String,
    /// Unpacked folder.
    pub dir: PathBuf,
    /// Popup page, relative to the extension root (toolbar button).
    pub popup: Option<String>,
    /// Options page, relative to the extension root.
    pub options: Option<String>,
    /// Icon as a data: URL, for our menus.
    pub icon: Option<String>,
    /// The id WebView2 gave it (from the folder path); set once added.
    pub wv_id: Option<String>,
    pub enabled: bool,
}

fn registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("extensions").join("registry.json")
}

pub fn load_registry(data_dir: &Path) -> Option<Vec<Record>> {
    let text = std::fs::read_to_string(registry_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_registry(data_dir: &Path, records: &[Record]) {
    let _ = std::fs::create_dir_all(data_dir.join("extensions"));
    if let Ok(text) = serde_json::to_string_pretty(records) {
        let _ = std::fs::write(registry_path(data_dir), text);
    }
}

/// A store id from what the user pasted: the id itself or any store URL with it.
pub fn parse_store_id(input: &str) -> Option<String> {
    input
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|part| part.len() == 32 && part.chars().all(|c| ('a'..='p').contains(&c)))
        .map(str::to_string)
}

fn crx_url(store_id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=143.0&acceptformat=crx2,crx3&x=id%3D{store_id}%26uc"
    )
}

/// The zip inside a CRX2/CRX3 file.
fn crx_zip(bytes: &[u8]) -> Result<&[u8], String> {
    let u32_at = |i: usize| -> Result<usize, String> {
        bytes
            .get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| "ελλιπές αρχείο".to_string())
    };
    if bytes.get(..4) != Some(b"Cr24") {
        return Err("μη έγκυρο αρχείο επέκτασης".into());
    }
    let start = match u32_at(4)? {
        3 => 12 + u32_at(8)?,
        2 => 16 + u32_at(8)? + u32_at(12)?,
        v => return Err(format!("άγνωστη έκδοση CRX {v}")),
    };
    bytes.get(start..).ok_or_else(|| "ελλιπές αρχείο".into())
}

/// Resolve "__MSG_name__" from `_locales/<lang>/messages.json`.
fn localized(root: &Path, manifest: &Value, text: &str) -> String {
    let Some(key) = text.strip_prefix("__MSG_").and_then(|t| t.strip_suffix("__")) else {
        return text.to_string();
    };
    let default = manifest.get("default_locale").and_then(Value::as_str).unwrap_or("en");
    for lang in ["el", "en", "en_US", default] {
        let path = root.join("_locales").join(lang).join("messages.json");
        let Ok(raw) = std::fs::read_to_string(path) else { continue };
        let Ok(messages) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else { continue };
        if let Some(obj) = messages.as_object() {
            if let Some((_, v)) = obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                if let Some(m) = v.get("message").and_then(Value::as_str) {
                    return m.to_string();
                }
            }
        }
    }
    text.to_string()
}

pub(crate) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn icon_data_url(root: &Path, manifest: &Value) -> Option<String> {
    let icons = manifest
        .get("icons")
        .or_else(|| manifest.pointer("/action/default_icon"))
        .and_then(Value::as_object)?;
    // The smallest icon of at least 32 px, else the biggest.
    let mut sizes: Vec<(u32, &str)> = icons
        .iter()
        .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?)))
        .collect();
    sizes.sort();
    let path = sizes.iter().find(|(s, _)| *s >= 32).or(sizes.last())?.1;
    let bytes = std::fs::read(root.join(path.trim_start_matches('/'))).ok()?;
    let mime = if path.ends_with(".svg") { "image/svg+xml" } else { "image/png" };
    Some(format!("data:{mime};base64,{}", base64(&bytes)))
}

const SHIM: &str = include_str!("../ui/ext-shim.js");

/// Put `ui/ext-shim.js` at the top of the extension's service worker, once
/// (WebView2 runs unpacked extensions from their folder). Returns true when the
/// file was changed: the browser keeps running its cached copy of the worker
/// until the extension is turned off and on again (`reload`).
pub fn patch_service_worker(dir: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(dir.join("manifest.json")) else { return false };
    let Ok(manifest) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else { return false };
    let Some(worker) = manifest.pointer("/background/service_worker").and_then(Value::as_str) else { return false };
    let rel = worker.trim_start_matches("./").trim_start_matches('/');
    if rel.contains("..") {
        return false;
    }
    let path = dir.join(rel);
    let Ok(code) = std::fs::read_to_string(&path) else { return false };
    let mark = SHIM.lines().next().unwrap_or_default();
    if code.trim_start_matches('\u{feff}').starts_with(mark) {
        return false;
    }
    // An older shim (another version) is replaced, not stacked.
    let body = match code.find("/* veloria-ext-shim v") {
        Some(0) => code.split_once("\n/* end veloria-ext-shim */\n").map(|(_, rest)| rest).unwrap_or(&code),
        _ => code.trim_start_matches('\u{feff}'),
    };
    std::fs::write(&path, format!("{SHIM}/* end veloria-ext-shim */\n{body}")).is_ok()
}

/// Download and unpack a store extension (runs on a background thread).
pub fn download(data_dir: &Path, store_id: &str) -> Result<Record, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(90)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let bytes = agent
        .get(&crx_url(store_id))
        .call()
        .map_err(|e| format!("λήψη: {e}"))?
        .body_mut()
        .with_config()
        .limit(200 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| format!("λήψη: {e}"))?;
    if bytes.is_empty() {
        return Err("η επέκταση δεν βρέθηκε".into());
    }
    let zip = crx_zip(&bytes)?;

    let dir = data_dir.join("extensions").join(store_id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| format!("zip: {e}"))?;
    archive.extract(&dir).map_err(|e| format!("αποσυμπίεση: {e}"))?;
    // Chromium refuses unpacked extensions with "_"-prefixed folders other
    // than _locales; the store's signature folder is one of them.
    let _ = std::fs::remove_dir_all(dir.join("_metadata"));

    let raw = std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| format!("manifest: {e}"))?;
    let manifest: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| format!("manifest: {e}"))?;
    patch_service_worker(&dir);
    let text = |ptr: &str| manifest.pointer(ptr).and_then(Value::as_str).map(str::to_string);
    let name = text("/name").map(|n| localized(&dir, &manifest, &n)).unwrap_or_else(|| store_id.to_string());
    Ok(Record {
        store_id: store_id.to_string(),
        name,
        version: text("/version").unwrap_or_default(),
        popup: text("/action/default_popup").or_else(|| text("/browser_action/default_popup")),
        options: text("/options_ui/page").or_else(|| text("/options_page")),
        icon: icon_data_url(&dir, &manifest),
        dir,
        wv_id: None,
        enabled: true,
    })
}

// ----- WebView2 profile calls (UI thread) -----------------------------------

#[cfg(windows)]
fn profile(webview: &ICoreWebView2) -> windows::core::Result<ICoreWebView2Profile7> {
    unsafe { webview.cast::<ICoreWebView2_13>()?.Profile()?.cast::<ICoreWebView2Profile7>() }
}

#[cfg(windows)]
/// Add an unpacked extension; `done` gets its WebView2 id or an error.
pub fn add(webview: &ICoreWebView2, dir: &Path, done: impl FnOnce(Result<String, String>) + 'static) {
    let mut done = Some(done);
    let result = profile(webview).and_then(|p| {
        let path = HSTRING::from(dir);
        let mut cb = done.take();
        let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            let out = match (hr, ext) {
                (Ok(()), Some(ext)) => {
                    let mut id = PWSTR::null();
                    unsafe { ext.Id(&mut id)? };
                    Ok(take_pwstr(id))
                }
                (Err(e), _) => Err(e.message()),
                _ => Err("άγνωστο σφάλμα".into()),
            };
            if let Some(cb) = cb.take() {
                cb(out);
            }
            Ok(())
        }));
        unsafe { p.AddBrowserExtension(&path, &handler) }
    });
    if let (Err(e), Some(cb)) = (result, done.take()) {
        cb(Err(e.message()));
    }
}

#[cfg(windows)]
/// (id, name, enabled) of every extension in the profile.
pub fn list(webview: &ICoreWebView2, done: impl FnOnce(Vec<(String, String, bool)>) + 'static) {
    let mut done = Some(done);
    let result = profile(webview).and_then(|p| {
        let mut cb = done.take();
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_hr, list| {
            let mut out = Vec::new();
            if let Some(list) = list {
                let mut count = 0u32;
                unsafe { list.Count(&mut count)? };
                for i in 0..count {
                    let ext = unsafe { list.GetValueAtIndex(i)? };
                    let (mut id, mut name, mut on) = (PWSTR::null(), PWSTR::null(), BOOL(0));
                    unsafe {
                        ext.Id(&mut id)?;
                        ext.Name(&mut name)?;
                        ext.IsEnabled(&mut on)?;
                    }
                    out.push((take_pwstr(id), take_pwstr(name), on.as_bool()));
                }
            }
            if let Some(cb) = cb.take() {
                cb(out);
            }
            Ok(())
        }));
        unsafe { p.GetBrowserExtensions(&handler) }
    });
    if let (Err(_), Some(cb)) = (result, done.take()) {
        cb(Vec::new());
    }
}

#[cfg(windows)]
/// Turn an extension off and on, so its service worker is loaded again from disk.
/// Its stored data (accounts, settings) stays.
pub fn reload(webview: &ICoreWebView2, wv_id: &str) {
    let again = webview.clone();
    let id = wv_id.to_string();
    change(webview, wv_id, Some(false), move || change(&again, &id, Some(true), || {}));
}

#[cfg(windows)]
/// Enable/disable (`Some(bool)`) or remove (`None`) an extension by WebView2 id.
pub fn change(webview: &ICoreWebView2, wv_id: &str, enable: Option<bool>, done: impl FnOnce() + 'static) {
    let wanted = wv_id.to_string();
    let mut done = Some(done);
    let result = profile(webview).and_then(|p| {
        let mut cb = done.take();
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_hr, list| {
            let finish = cb.take();
            let Some(list) = list else {
                if let Some(f) = finish {
                    f();
                }
                return Ok(());
            };
            let mut count = 0u32;
            unsafe { list.Count(&mut count)? };
            for i in 0..count {
                let ext = unsafe { list.GetValueAtIndex(i)? };
                let mut id = PWSTR::null();
                unsafe { ext.Id(&mut id)? };
                if take_pwstr(id) != wanted {
                    continue;
                }
                let mut finish = finish;
                match enable {
                    Some(on) => {
                        let h = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| {
                            if let Some(f) = finish.take() {
                                f();
                            }
                            Ok(())
                        }));
                        unsafe { ext.Enable(on, &h)? };
                    }
                    None => {
                        let h = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
                            if let Some(f) = finish.take() {
                                f();
                            }
                            Ok(())
                        }));
                        unsafe { ext.Remove(&h)? };
                    }
                }
                return Ok(());
            }
            if let Some(f) = finish {
                f();
            }
            Ok(())
        }));
        unsafe { p.GetBrowserExtensions(&handler) }
    });
    if let (Err(_), Some(cb)) = (result, done.take()) {
        cb();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_ids() {
        assert_eq!(
            parse_store_id("https://chromewebstore.google.com/detail/sponsorblock-for-youtube/mnjggcdmjocbbbhaepdhchncahnbgone?hl=el").as_deref(),
            Some("mnjggcdmjocbbbhaepdhchncahnbgone")
        );
        assert_eq!(parse_store_id("nngceckbapebfimnlniiiahkandclblb").as_deref(), Some("nngceckbapebfimnlniiiahkandclblb"));
        assert_eq!(parse_store_id("hello"), None);
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }
}

// ---------------------------------------------------------------- Linux

/// WebKitGTK runs no Chrome extensions: nothing is installed on first start.
#[cfg(target_os = "linux")]
pub const DEFAULTS: &[(&str, &str)] = &[];

#[cfg(target_os = "linux")]
const NO_EXTENSIONS: &str = "Οι επεκτάσεις Chrome δεν υποστηρίζονται στο Linux (μηχανή WebKitGTK)";

#[cfg(target_os = "linux")]
pub fn add(_view: &webkit2gtk::WebView, _dir: &Path, done: impl FnOnce(Result<String, String>) + 'static) {
    done(Err(NO_EXTENSIONS.into()));
}

#[cfg(target_os = "linux")]
pub fn list(_view: &webkit2gtk::WebView, done: impl FnOnce(Vec<(String, String, bool)>) + 'static) {
    done(Vec::new());
}

#[cfg(target_os = "linux")]
pub fn reload(_view: &webkit2gtk::WebView, _wv_id: &str) {}

#[cfg(target_os = "linux")]
pub fn change(_view: &webkit2gtk::WebView, _wv_id: &str, _enable: Option<bool>, done: impl FnOnce() + 'static) {
    done();
}
