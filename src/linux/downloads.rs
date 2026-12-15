//! Downloads on WebKitGTK: every download of the profile comes through the WebContext's
//! `download-started`. Files go to the Downloads folder (a free name is picked); progress
//! is reported a few times a second. WebKitGTK cannot pause a download: only cancel.

use super::{Event, Item, next_id, now};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
use webkit2gtk::{DownloadExt, URIResponseExt, WebContextExt, WebViewExt};

thread_local! {
    /// Running downloads by id, for cancel (UI thread only).
    static OPS: RefCell<HashMap<u64, webkit2gtk::Download>> = RefCell::default();
    /// Contexts whose downloads are already hooked (one hook per profile / private context).
    static HOOKED: RefCell<Vec<webkit2gtk::WebContext>> = const { RefCell::new(Vec::new()) };
}

/// `name`, or `name (2).ext`, `name (3).ext`… whichever does not exist yet in `dir`.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let name = Path::new(name).file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "download".into());
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(&name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..10_000).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|c| !c.exists()).unwrap_or(first)
}

/// Hook the downloads of the view's profile. `send` gets every change.
pub fn attach(view: &webkit2gtk::WebView, send: impl Fn(Event) + Clone + 'static) {
    // WebKitGTK ignores a response it cannot show unless told to download it, and it
    // shows an "attachment" it can show: both become downloads, like other browsers.
    view.connect_decide_policy(|_, decision, kind| {
        use gtk::prelude::Cast;
        use webkit2gtk::{PolicyDecisionExt, ResponsePolicyDecisionExt};
        if kind != webkit2gtk::PolicyDecisionType::Response {
            return false;
        }
        let Some(r) = decision.downcast_ref::<webkit2gtk::ResponsePolicyDecision>() else { return false };
        let attachment = r
            .response()
            .and_then(|res| res.http_headers())
            .and_then(|h| h.one("Content-Disposition"))
            .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("attachment"));
        if attachment || !r.is_mime_type_supported() {
            decision.download();
            return true;
        }
        false
    });
    let Some(ctx) = view.context() else { return };
    let new = HOOKED.with(|h| {
        let mut h = h.borrow_mut();
        if h.contains(&ctx) {
            false
        } else {
            h.push(ctx.clone());
            true
        }
    });
    if !new {
        return;
    }
    ctx.connect_download_started(move |_, download| {
        let id = next_id();
        let url = download.request().and_then(|r| webkit2gtk::URIRequestExt::uri(&r)).map(|u| u.to_string()).unwrap_or_default();
        let path_slot: Rc<RefCell<String>> = Rc::default();

        let s = send.clone();
        let slot = path_slot.clone();
        let url_started = url.clone();
        download.connect_decide_destination(move |d, suggested| {
            let dir = crate::downloads_folder();
            let _ = std::fs::create_dir_all(&dir);
            let path = free_path(&dir, suggested);
            if let Ok(uri) = glib::filename_to_uri(&path, None) {
                d.set_destination(&uri);
            }
            *slot.borrow_mut() = path.to_string_lossy().to_string();
            let total = d.response().map(|r| r.content_length() as i64).filter(|t| *t > 0).unwrap_or(-1);
            s(Event::Started(Item {
                id,
                url: url_started.clone(),
                name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                path: path.to_string_lossy().to_string(),
                received: 0,
                total,
                state: "progress".into(),
                started: now(),
            }));
            true
        });

        let s = send.clone();
        let last = Cell::new(Instant::now());
        download.connect_received_data(move |d, _| {
            if last.get().elapsed().as_millis() < 250 {
                return;
            }
            last.set(Instant::now());
            let total = d.response().map(|r| r.content_length() as i64).filter(|t| *t > 0).unwrap_or(-1);
            s(Event::Progress(id, d.received_data_length() as i64, total));
        });

        let failed = Rc::new(Cell::new(false));
        let s = send.clone();
        let f = failed.clone();
        download.connect_failed(move |_, err| {
            f.set(true);
            let cancelled = err.matches(webkit2gtk::DownloadError::CancelledByUser);
            OPS.with(|o| o.borrow_mut().remove(&id));
            s(Event::State(id, if cancelled { "cancelled" } else { "failed" }.into()));
        });
        let s = send.clone();
        download.connect_finished(move |d| {
            OPS.with(|o| o.borrow_mut().remove(&id));
            if failed.get() {
                return; // `failed` already said how it ended
            }
            let got = d.received_data_length() as i64;
            s(Event::Progress(id, got, got));
            s(Event::State(id, "done".into()));
        });
        OPS.with(|o| o.borrow_mut().insert(id, download.clone()));
    });
}

/// "cancel" a running download. Pause / resume are not possible on WebKitGTK.
pub fn control(id: u64, action: &str) -> Option<String> {
    // Cloned first: cancel() reports `failed` at once, which takes the entry out of OPS.
    let op = OPS.with(|o| o.borrow().get(&id).cloned())?;
    match action {
        "cancel" => {
            op.cancel();
            Some("cancelled".to_string())
        }
        _ => None,
    }
}
