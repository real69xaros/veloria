//! Downloads: our own list and panel instead of WebView2's flyout.
//! Each tab's DownloadStarting is hooked; progress is reported at most a few
//! times a second. The list (last 200) is kept in `downloads.json`.

use serde::{Deserialize, Serialize};
use std::cell::Cell;
#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::collections::HashMap;
use std::path::Path;
#[cfg(windows)]
use std::time::Instant;
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::*;
#[cfg(windows)]
use webview2_com::{BytesReceivedChangedEventHandler, DownloadStartingEventHandler, StateChangedEventHandler, take_pwstr};
#[cfg(windows)]
use windows::core::{Interface, PWSTR};

#[cfg(target_os = "linux")]
#[path = "linux/downloads.rs"]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{attach, control};

const KEEP: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    pub url: String,
    pub path: String,
    pub name: String,
    pub received: i64,
    /// -1 when the server did not say.
    pub total: i64,
    /// "progress", "paused", "done", "failed" or "cancelled".
    pub state: String,
    pub started: u64,
}

pub enum Event {
    Started(Item),
    Progress(u64, i64, i64),
    State(u64, String),
}

#[cfg(windows)]
thread_local! {
    /// Running downloads by id, for cancel / pause / resume (UI thread only).
    static OPS: RefCell<HashMap<u64, ICoreWebView2DownloadOperation>> = RefCell::default();
}
thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// A new download id (UI thread).
fn next_id() -> u64 {
    NEXT_ID.with(|n| {
        n.set(n.get() + 1);
        n.get()
    })
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(windows)]
fn state_of(op: &ICoreWebView2DownloadOperation) -> String {
    let mut state = COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
    unsafe {
        let _ = op.State(&mut state);
    }
    match state {
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => "done".into(),
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => {
            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE;
            unsafe {
                let _ = op.InterruptReason(&mut reason);
            }
            if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
                "cancelled".into()
            } else {
                "failed".into()
            }
        }
        _ => {
            let mut paused = windows::core::BOOL(0);
            // A paused download is still "in progress"; it can be resumed.
            let mut can = windows::core::BOOL(0);
            unsafe {
                let _ = op.CanResume(&mut can);
            }
            paused.0 = can.0;
            if paused.as_bool() { "paused".into() } else { "progress".into() }
        }
    }
}

/// Hook a tab's downloads. `send` gets every change.
#[cfg(windows)]
pub fn attach(webview: &ICoreWebView2, send: impl Fn(Event) + Clone + 'static) {
    let Ok(wv4) = webview.cast::<ICoreWebView2_4>() else { return };
    let handler = DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        // Our panel replaces the built-in flyout.
        unsafe { args.SetHandled(true)? };
        let op = unsafe { args.DownloadOperation()? };
        let id = next_id();
        let (mut uri, mut path) = (PWSTR::null(), PWSTR::null());
        let (mut total, mut received) = (0i64, 0i64);
        unsafe {
            op.Uri(&mut uri)?;
            args.ResultFilePath(&mut path)?;
            let _ = op.TotalBytesToReceive(&mut total);
            let _ = op.BytesReceived(&mut received);
        }
        let path = take_pwstr(path);
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        send(Event::Started(Item {
            id,
            url: take_pwstr(uri),
            path,
            name,
            received,
            total,
            state: "progress".into(),
            started: now(),
        }));

        let s = send.clone();
        let last = Cell::new(Instant::now());
        let progress = BytesReceivedChangedEventHandler::create(Box::new(move |op, _| {
            if last.get().elapsed().as_millis() < 250 {
                return Ok(());
            }
            last.set(Instant::now());
            let Some(op) = op else { return Ok(()) };
            let (mut total, mut received) = (0i64, 0i64);
            unsafe {
                let _ = op.TotalBytesToReceive(&mut total);
                let _ = op.BytesReceived(&mut received);
            }
            s(Event::Progress(id, received, total));
            Ok(())
        }));
        let s = send.clone();
        let changed = StateChangedEventHandler::create(Box::new(move |op, _| {
            let Some(op) = op else { return Ok(()) };
            let state = state_of(&op);
            let (mut total, mut received) = (0i64, 0i64);
            unsafe {
                let _ = op.TotalBytesToReceive(&mut total);
                let _ = op.BytesReceived(&mut received);
            }
            s(Event::Progress(id, received, total));
            if state != "progress" && state != "paused" {
                OPS.with(|o| o.borrow_mut().remove(&id));
            }
            s(Event::State(id, state));
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            op.add_BytesReceivedChanged(&progress, &mut token)?;
            op.add_StateChanged(&changed, &mut token)?;
        }
        OPS.with(|o| o.borrow_mut().insert(id, op));
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = wv4.add_DownloadStarting(&handler, &mut token);
    }
}

/// "cancel", "pause" or "resume" a running download. Returns the new state.
#[cfg(windows)]
pub fn control(id: u64, action: &str) -> Option<String> {
    OPS.with(|o| {
        let ops = o.borrow();
        let op = ops.get(&id)?;
        unsafe {
            let _ = match action {
                "cancel" => op.Cancel(),
                "pause" => op.Pause(),
                "resume" => op.Resume(),
                _ => return None,
            };
        }
        Some(match action {
            "pause" => "paused".to_string(),
            "resume" => "progress".to_string(),
            _ => state_of(op),
        })
    })
}

#[derive(Default)]
pub struct Downloads {
    pub items: Vec<Item>,
    dirty: bool,
}

impl Downloads {
    pub fn load(data_dir: &Path) -> Self {
        let mut items: Vec<Item> = std::fs::read_to_string(data_dir.join("downloads.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Downloads that were running when the browser closed did not finish.
        for it in items.iter_mut().filter(|i| i.state == "progress" || i.state == "paused") {
            it.state = "failed".into();
        }
        // Ids continue after the stored ones.
        let max = items.iter().map(|i| i.id).max().unwrap_or(0);
        NEXT_ID.with(|n| n.set(n.get().max(max)));
        Self { items, dirty: false }
    }

    pub fn save_if_dirty(&mut self, data_dir: &Path) {
        if !self.dirty {
            return;
        }
        // Only settled states are worth keeping between runs.
        if let Ok(json) = serde_json::to_string(&self.items) {
            if std::fs::write(data_dir.join("downloads.json"), json).is_ok() {
                self.dirty = false;
            }
        }
    }

    pub fn apply(&mut self, event: Event) -> u64 {
        self.dirty = true;
        match event {
            Event::Started(item) => {
                let id = item.id;
                self.items.insert(0, item);
                self.items.truncate(KEEP);
                id
            }
            Event::Progress(id, received, total) => {
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    it.received = received;
                    it.total = total;
                }
                id
            }
            Event::State(id, state) => {
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    if state == "done" && it.total > 0 {
                        it.received = it.total;
                    }
                    it.state = state;
                }
                id
            }
        }
    }

    pub fn set_state(&mut self, id: u64, state: &str) {
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.state = state.to_string();
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
        self.dirty = true;
    }

    /// Forget finished entries (the files stay).
    pub fn clear(&mut self) {
        self.items.retain(|i| i.state == "progress" || i.state == "paused");
        self.dirty = true;
    }


    pub fn get(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }
}
