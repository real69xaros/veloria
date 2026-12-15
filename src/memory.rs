//! Measures the RAM of the whole browser: our own process plus the
//! msedgewebview2.exe processes that belong to our WebView2 data folder
//! (other apps' WebView2 processes are left out). Linux: our WebKit child processes.

use std::collections::HashMap;
use std::path::Path;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub struct Meter {
    sys: Option<System>,
    /// Lower-case data folder path; our WebView2 processes carry it on their command line.
    #[cfg_attr(not(windows), allow(dead_code))]
    marker: String,
    /// Private bytes of each of our processes, from the last refresh
    /// (working set if Windows does not report them).
    per_pid: HashMap<u32, u64>,
}

impl Meter {
    pub fn new(webview_dir: &Path) -> Self {
        Self {
            sys: System::new().ok(),
            marker: webview_dir.to_string_lossy().to_lowercase(),
            per_pid: HashMap::new(),
        }
    }

    pub fn refresh(&mut self) {
        let Some(sys) = self.sys.as_mut() else { return };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_memory()
                .with_cmd(UpdateKind::OnlyIfNotSet),
        );
        let own_pid = std::process::id();
        // Linux: WebKit's web and network processes are our children (or grandchildren,
        // under the bubblewrap sandbox).
        #[cfg(target_os = "linux")]
        let ours = |pid: &sysinfo::Pid, p: &sysinfo::Process| {
            // sysinfo lists every thread as well: count each process once.
            if p.thread_kind().is_some() {
                return false;
            }
            let mut cur = Some(*pid);
            for _ in 0..5 {
                let Some(c) = cur else { return false };
                if c.as_u32() == own_pid {
                    return true;
                }
                cur = sys.process(c).and_then(|p| p.parent());
            }
            false
        };
        #[cfg(windows)]
        let ours = |pid: &sysinfo::Pid, p: &sysinfo::Process| {
            pid.as_u32() == own_pid
                || (p.name().eq_ignore_ascii_case("msedgewebview2.exe")
                    && p.cmd()
                        .iter()
                        .any(|arg| arg.to_string_lossy().to_lowercase().contains(&self.marker)))
        };
        self.per_pid = sys
            .processes()
            .iter()
            .filter(|(pid, p)| ours(pid, p))
            .map(|(pid, p)| (pid.as_u32(), crate::procs::private_bytes(pid.as_u32()).unwrap_or_else(|| p.memory())))
            .collect();
    }

    /// Memory of all our processes, in MB (from the last refresh).
    pub fn total_mb(&self) -> Option<u64> {
        self.sys.as_ref()?;
        Some(self.per_pid.values().sum::<u64>() >> 20)
    }

    /// Memory of one of our processes, in bytes.
    pub fn bytes_of(&self, pid: u32) -> u64 {
        self.per_pid.get(&pid).copied().unwrap_or(0)
    }
}
