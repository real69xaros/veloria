//! procs.rs on Linux: the system's memory (/proc/meminfo), a process's own memory
//! (/proc/<pid>/smaps_rollup), lower priority for background work (nice) and a
//! page renderer that died.
//!
//! WebKitGTK does not say which web process draws which tab, so the per-tab list of
//! renderers is empty: the task manager shows the browser's total.

use webkit2gtk::WebViewExt;

/// A renderer process and the main frames (tabs) whose documents or iframes it hosts.
#[derive(Debug, Clone)]
pub struct Renderer {
    pub pid: u32,
    pub top_frame_ids: Vec<u32>,
}

/// No per-tab process list on WebKitGTK.
pub fn request_renderers(_environment: &webkit2gtk::WebView, done: impl FnOnce(Vec<Renderer>) + 'static) {
    done(Vec::new());
}

/// What died, as far as the browser cares.
pub enum Failure {
    /// Every view of the window is dead (never on WebKitGTK: each tab's process is on its own).
    #[allow(dead_code)]
    Browser,
    /// This view's page renderer crashed or ran out of memory.
    Renderer,
}

/// Call `on_failure` when the web process behind this view ends.
pub fn on_process_failed(view: &webkit2gtk::WebView, on_failure: impl Fn(Failure) + 'static) {
    view.connect_web_process_terminated(move |_, reason| {
        // The browser closing the view itself is not a failure.
        if reason != webkit2gtk::WebProcessTerminationReason::TerminatedByApi {
            on_failure(Failure::Renderer);
        }
    });
}

/// Main frame ids come from WebView2 only.
pub fn main_frame_id(_view: &webkit2gtk::WebView) -> Option<u32> {
    None
}

/// "Efficiency mode": a background process runs at lower priority (nice 10) or back at 0.
pub fn set_efficiency(pid: u32, on: bool) -> bool {
    unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, if on { 10 } else { 0 }) == 0 }
}

/// Linux swaps out idle pages by itself; there is no call to push one process out.
pub fn trim_working_set(_pid: u32) -> bool {
    false
}

/// Memory only this process uses: private pages + its swapped-out pages (like Windows' private bytes).
pub fn private_bytes(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let kb = |name: &str| -> u64 {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    Some((kb("Private_Clean:") + kb("Private_Dirty:") + kb("Swap:")) * 1024)
}

/// System RAM: (percent in use, total MB, available MB).
pub fn system_memory() -> Option<(u32, u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_meminfo(&text)
}

fn parse_meminfo(text: &str) -> Option<(u32, u64, u64)> {
    let kb = |name: &str| -> Option<u64> {
        text.lines().find(|l| l.starts_with(name))?.split_whitespace().nth(1)?.parse().ok()
    };
    let total = kb("MemTotal:")?;
    let avail = kb("MemAvailable:")?;
    if total == 0 {
        return None;
    }
    let load = ((total - avail.min(total)) * 100 / total) as u32;
    Some((load, total >> 10, avail >> 10))
}

#[cfg(test)]
mod tests {
    #[test]
    fn meminfo() {
        let t = "MemTotal:       16000000 kB\nMemFree:  1 kB\nMemAvailable:    4000000 kB\n";
        assert_eq!(super::parse_meminfo(t), Some((75, 15625, 3906)));
        assert!(super::system_memory().is_some());
    }
}
