//! Which WebView2 processes belong to which tab, plus the Windows calls that
//! act on them: EcoQoS (Edge's efficiency mode), working-set trimming (pages
//! move to the pagefile on the SSD) and the system's memory load.

use webview2_com::GetProcessExtendedInfosCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::ProcessStatus::{EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_QUOTA, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
};
use windows::core::{BOOL, Interface};

/// A renderer process and the main frames (tabs) whose documents or iframes it hosts.
#[derive(Debug, Clone)]
pub struct Renderer {
    pub pid: u32,
    pub top_frame_ids: Vec<u32>,
}

/// Ask WebView2 for its processes. The result arrives on the UI thread.
pub fn request_renderers(
    environment: &ICoreWebView2Environment,
    done: impl FnOnce(Vec<Renderer>) + 'static,
) {
    let Ok(env13) = environment.cast::<ICoreWebView2Environment13>() else { return };
    let handler = GetProcessExtendedInfosCompletedHandler::create(Box::new(move |result, list| {
        let mut out = Vec::new();
        if result.is_ok() {
            if let Some(list) = list {
                out = unsafe { parse(&list) };
            }
        }
        done(out);
        Ok(())
    }));
    unsafe {
        let _ = env13.GetProcessExtendedInfos(&handler);
    }
}

unsafe fn parse(list: &ICoreWebView2ProcessExtendedInfoCollection) -> Vec<Renderer> {
    let mut out = Vec::new();
    let mut count = 0u32;
    if unsafe { list.Count(&mut count) }.is_err() {
        return out;
    }
    for i in 0..count {
        let Ok(ext) = (unsafe { list.GetValueAtIndex(i) }) else { continue };
        let Ok(info) = (unsafe { ext.ProcessInfo() }) else { continue };
        let mut kind = COREWEBVIEW2_PROCESS_KIND_BROWSER;
        let mut pid = 0i32;
        unsafe {
            let _ = info.Kind(&mut kind);
            let _ = info.ProcessId(&mut pid);
        }
        if kind != COREWEBVIEW2_PROCESS_KIND_RENDERER || pid <= 0 {
            continue;
        }
        let mut top_frame_ids = Vec::new();
        if let Ok(frames) = unsafe { ext.AssociatedFrameInfos() } {
            if let Ok(iter) = unsafe { frames.GetIterator() } {
                loop {
                    let mut has = BOOL(0);
                    if unsafe { iter.HasCurrent(&mut has) }.is_err() || !has.as_bool() {
                        break;
                    }
                    if let Ok(frame) = unsafe { iter.GetCurrent() } {
                        if let Some(id) = unsafe { top_frame_id(&frame) } {
                            if !top_frame_ids.contains(&id) {
                                top_frame_ids.push(id);
                            }
                        }
                    }
                    let mut more = BOOL(0);
                    if unsafe { iter.MoveNext(&mut more) }.is_err() || !more.as_bool() {
                        break;
                    }
                }
            }
        }
        out.push(Renderer { pid: pid as u32, top_frame_ids });
    }
    out
}

/// Walk up to the main frame and return its id (same id as ICoreWebView2_20::FrameId).
unsafe fn top_frame_id(frame: &ICoreWebView2FrameInfo) -> Option<u32> {
    let mut current = frame.cast::<ICoreWebView2FrameInfo2>().ok()?;
    for _ in 0..32 {
        match unsafe { current.ParentFrameInfo() } {
            Ok(parent) => match parent.cast::<ICoreWebView2FrameInfo2>() {
                Ok(p) => current = p,
                Err(_) => break,
            },
            Err(_) => break,
        }
    }
    let mut id = 0u32;
    unsafe { current.FrameId(&mut id) }.ok()?;
    Some(id)
}

/// What died, as far as the browser cares.
pub enum Failure {
    /// The WebView2 browser process: every WebView in this window is dead.
    Browser,
    /// This WebView's page renderer crashed or hangs.
    Renderer,
}

/// Call `on_failure` when a process behind this WebView fails.
pub fn on_process_failed(webview: &ICoreWebView2, on_failure: impl Fn(Failure) + 'static) {
    use webview2_com::ProcessFailedEventHandler;
    let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
        unsafe { args.ProcessFailedKind(&mut kind)? };
        match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => on_failure(Failure::Browser),
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
            | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => on_failure(Failure::Renderer),
            _ => {} // GPU/utility processes restart by themselves
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.add_ProcessFailed(&handler, &mut token);
    }
}

/// Main frame id of a tab's WebView (changes when the tab navigates cross-site).
pub fn main_frame_id(webview: &ICoreWebView2) -> Option<u32> {
    let wv20 = webview.cast::<ICoreWebView2_20>().ok()?;
    let mut id = 0u32;
    unsafe { wv20.FrameId(&mut id) }.ok()?;
    (id != 0).then_some(id)
}

struct Process(HANDLE);

impl Process {
    fn open_query(pid: u32) -> Option<Self> {
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Process)
    }

    fn open(pid: u32) -> Option<Self> {
        let access = PROCESS_SET_INFORMATION | PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION;
        unsafe { OpenProcess(access, false, pid) }.ok().map(Process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Efficiency mode on (EcoQoS + below-normal priority) or back to normal.
pub fn set_efficiency(pid: u32, on: bool) -> bool {
    let Some(process) = Process::open(pid) else { return false };
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        let ok = SetProcessInformation(
            process.0,
            ProcessPowerThrottling,
            &state as *const _ as *const _,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok();
        let class = if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        let _ = SetPriorityClass(process.0, class);
        ok
    }
}

/// Ask Windows to move a process's pages out of RAM (to standby / the pagefile).
pub fn trim_working_set(pid: u32) -> bool {
    let Some(process) = Process::open(pid) else { return false };
    unsafe { EmptyWorkingSet(process.0) }.is_ok()
}

/// Private bytes of a process: memory only it uses ("memory footprint" in
/// Chrome's task manager). Unlike the working set, shared pages are not counted
/// again in every process.
pub fn private_bytes(pid: u32) -> Option<u64> {
    let process = Process::open_query(pid)?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe { GetProcessMemoryInfo(process.0, (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(), size) }.ok()?;
    Some(counters.PrivateUsage as u64)
}

/// System RAM: (percent in use, total MB, available MB).
pub fn system_memory() -> Option<(u32, u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.dwMemoryLoad, status.ullTotalPhys >> 20, status.ullAvailPhys >> 20))
}
