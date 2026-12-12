//! Installing, uninstalling and the single running instance.
//!
//! The same exe is the installer: renamed to `VeloriaSetup.exe` (or started
//! with `--install`) it copies itself to `%LOCALAPPDATA%\Programs\Veloria`,
//! adds Start menu and desktop shortcuts, registers as a browser (so Windows
//! can make it the default) and adds an entry to "Installed apps". Everything
//! is per user: no administrator rights.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    SHChangeNotify, SHGetKnownFolderPath, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ASFW_ANY, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MessageBoxW,
};
use windows::core::{HSTRING, Interface, PCWSTR};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Veloria";
const CLIENT_KEY: &str = r"Software\Clients\StartMenuInternet\Veloria";
const PROG_ID: &str = "VeloriaHTML";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Programs")
        .join("Veloria")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("veloria.exe")
}

/// Is this process the installed copy (the one that updates itself)?
pub fn is_installed_copy() -> bool {
    let (Ok(me), Ok(target)) = (std::env::current_exe(), installed_exe().canonicalize()) else { return false };
    me.canonicalize().map(|m| m == target).unwrap_or(false)
}

/// What the command line asks for, before any window opens.
pub enum Mode {
    Browser(Vec<String>),
    Install { silent: bool },
    Uninstall { silent: bool },
}

pub fn mode() -> Mode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args.iter().any(|a| a == "--silent");
    if args.iter().any(|a| a == "--install") {
        return Mode::Install { silent };
    }
    if args.iter().any(|a| a == "--uninstall") {
        return Mode::Uninstall { silent };
    }
    let named_setup = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .is_some_and(|s| s.contains("setup"));
    if named_setup && !is_installed_copy() {
        return Mode::Install { silent };
    }
    // `--single-argument <url>` is what Windows passes for links (see register);
    // `--after <pid>` waits for a restarting copy to exit.
    let mut urls = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--single-argument" => {
                let rest: Vec<String> = it.by_ref().collect();
                urls.push(rest.join(" "));
            }
            "--after" => {
                if let Some(pid) = it.next().and_then(|p| p.parse::<u32>().ok()) {
                    wait_for_process(pid);
                }
            }
            a if a.starts_with("--") => {}
            _ => urls.push(arg),
        }
    }
    Mode::Browser(urls)
}

fn wait_for_process(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 15_000);
            let _ = CloseHandle(h);
        }
    }
}

fn message(text: &str, question: bool) -> bool {
    let flags = if question { MB_YESNO | MB_ICONQUESTION } else { MB_OK | MB_ICONINFORMATION };
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Veloria"), flags) == IDYES }
}

/// Copy the running exe into place and register it. Returns the installed exe.
pub fn install(silent: bool) -> Result<PathBuf, String> {
    let installed = is_installed_copy();
    if !silent && !installed && !message(&format!("Εγκατάσταση του Veloria {VERSION};"), true) {
        return Err(String::new());
    }
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = installed_exe();
    if !installed {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        // A running copy cannot be overwritten, but it can be renamed.
        if target.exists() && std::fs::copy(&me, &target).is_err() {
            let old = dir.join("veloria.old.exe");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&target, &old).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&me, &target).map_err(|e| format!("αντιγραφή: {e}"))?;
    }
    register(&target).map_err(|e| format!("μητρώο: {e}"))?;
    let _ = shortcuts(&target);
    Ok(target)
}

/// Re-register the installed copy (its version in "Installed apps" changes with updates).
pub fn refresh() -> windows::core::Result<()> {
    register(&installed_exe())
}

pub fn run_installer(silent: bool) {
    match install(silent) {
        Ok(exe) => {
            if !silent {
                let _ = std::process::Command::new(&exe).spawn();
            }
        }
        Err(e) if e.is_empty() => {}
        Err(e) => {
            if !silent {
                message(&format!("Η εγκατάσταση απέτυχε: {e}"), false);
            }
        }
    }
}

pub fn run_uninstaller(silent: bool) {
    if !silent && !message("Να απεγκατασταθεί το Veloria;", true) {
        return;
    }
    unsafe {
        for key in [UNINSTALL_KEY, CLIENT_KEY, &format!(r"Software\Classes\{PROG_ID}")] {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
        }
        if let Ok(k) = open_key(r"Software\RegisteredApplications") {
            let _ = windows::Win32::System::Registry::RegDeleteValueW(k, &HSTRING::from("Veloria"));
            let _ = RegCloseKey(k);
        }
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
    for link in shortcut_paths() {
        let _ = std::fs::remove_file(link);
    }
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p| p.join("Veloria"));
    let remove_data = !silent
        && data.as_ref().is_some_and(|d| d.exists())
        && message("Να διαγραφούν και τα δεδομένα σου (ιστορικό, cookies, επεκτάσεις, ρυθμίσεις);", true);
    // The running exe cannot delete itself: a hidden cmd does it once we exit.
    let mut script = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", install_dir().display());
    if remove_data {
        if let Some(d) = data {
            script += &format!(" & rmdir /s /q \"{}\"", d.display());
        }
    }
    let _ = std::process::Command::new("cmd")
        .raw_arg(format!("/C {script}"))
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn open_key(path: &str) -> windows::core::Result<HKEY> {
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()?;
    }
    Ok(key)
}

/// Write string values (an empty name is the key's default value).
fn set(path: &str, values: &[(&str, &str)]) -> windows::core::Result<()> {
    let key = open_key(path)?;
    for (name, value) in values {
        let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
        let name = if name.is_empty() { HSTRING::new() } else { HSTRING::from(*name) };
        unsafe { RegSetValueExW(key, &name, None, REG_SZ, Some(bytes)).ok()? };
    }
    unsafe { RegCloseKey(key).ok()? };
    Ok(())
}

fn set_dword(path: &str, name: &str, value: u32) -> windows::core::Result<()> {
    let key = open_key(path)?;
    unsafe {
        RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes())).ok()?;
        RegCloseKey(key).ok()?;
    }
    Ok(())
}

/// "Installed apps" entry and browser registration (Default apps).
fn register(exe: &Path) -> windows::core::Result<()> {
    let exe_s = exe.display().to_string();
    let icon = format!("{exe_s},0");
    let open = format!("\"{exe_s}\" --single-argument %1");
    let size_kb = std::fs::metadata(exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    set(
        UNINSTALL_KEY,
        &[
            ("DisplayName", "Veloria"),
            ("DisplayVersion", VERSION),
            ("Publisher", "Veloria"),
            ("DisplayIcon", &icon),
            ("InstallLocation", &install_dir().display().to_string()),
            ("UninstallString", &format!("\"{exe_s}\" --uninstall")),
            ("QuietUninstallString", &format!("\"{exe_s}\" --uninstall --silent")),
        ],
    )?;
    set_dword(UNINSTALL_KEY, "NoModify", 1)?;
    set_dword(UNINSTALL_KEY, "NoRepair", 1)?;
    set_dword(UNINSTALL_KEY, "EstimatedSize", size_kb)?;

    let classes = format!(r"Software\Classes\{PROG_ID}");
    set(&classes, &[("", "Veloria HTML Document"), ("AppUserModelId", "Veloria")])?;
    set(&format!(r"{classes}\DefaultIcon"), &[("", &icon)])?;
    set(&format!(r"{classes}\shell\open\command"), &[("", &open)])?;

    set(CLIENT_KEY, &[("", "Veloria")])?;
    set(&format!(r"{CLIENT_KEY}\DefaultIcon"), &[("", &icon)])?;
    set(&format!(r"{CLIENT_KEY}\shell\open\command"), &[("", &format!("\"{exe_s}\""))])?;
    let caps = format!(r"{CLIENT_KEY}\Capabilities");
    set(
        &caps,
        &[
            ("ApplicationName", "Veloria"),
            ("ApplicationIcon", &icon),
            ("ApplicationDescription", "Ελαφρύς browser με χαμηλή χρήση μνήμης"),
        ],
    )?;
    set(&format!(r"{caps}\URLAssociations"), &[("http", PROG_ID), ("https", PROG_ID)])?;
    set(
        &format!(r"{caps}\FileAssociations"),
        &[(".htm", PROG_ID), (".html", PROG_ID), (".xhtml", PROG_ID), (".svg", PROG_ID), (".pdf", PROG_ID)],
    )?;
    set(&format!(r"{caps}\StartMenu"), &[("StartMenuInternet", "Veloria")])?;
    set(r"Software\RegisteredApplications", &[("Veloria", &caps)])?;
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

pub(crate) fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        path
    }
}

fn shortcut_paths() -> Vec<PathBuf> {
    [known_folder(&FOLDERID_Programs), known_folder(&FOLDERID_Desktop)]
        .into_iter()
        .flatten()
        .map(|d| d.join("Veloria.lnk"))
        .collect()
}

fn shortcuts(exe: &Path) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        for link in shortcut_paths() {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(exe.as_os_str()))?;
            shell.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
            shell.SetDescription(&HSTRING::from("Veloria"))?;
            if let Some(dir) = exe.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
            }
            let file: IPersistFile = shell.cast()?;
            file.Save(&HSTRING::from(link.as_os_str()), true)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- single instance

/// Keeps the running instance's mutex and event alive.
pub struct Instance {
    _mutex: HANDLE,
}

fn names(data_dir: &Path) -> (String, String) {
    // One instance per profile (tests run with other data folders).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data_dir.to_string_lossy().to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    (format!("Local\\Veloria-{h:016x}"), format!("Local\\Veloria-open-{h:016x}"))
}

/// Become the running instance, or hand the URLs to the one that is (and
/// return None: this process should exit).
pub fn claim(data_dir: &Path, urls: &[String]) -> Option<Instance> {
    let (mutex_name, event_name) = names(data_dir);
    unsafe {
        let mutex = CreateMutexW(None, false, &HSTRING::from(mutex_name)).ok()?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Some(Instance { _mutex: mutex });
        }
        let _ = CloseHandle(mutex);
        let queue = data_dir.join("open-queue.txt");
        let mut text = std::fs::read_to_string(&queue).unwrap_or_default();
        // An empty line asks for a new window's worth: just a new tab with the home page.
        text += &(if urls.is_empty() { "\n".to_string() } else { urls.join("\n") + "\n" });
        let _ = std::fs::write(&queue, text);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Ok(event) = CreateEventW(None, false, false, &HSTRING::from(event_name)) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
    None
}

/// In the running instance: call `on_open` with the URLs other launches send.
pub fn listen(data_dir: PathBuf, on_open: impl Fn(Vec<String>) + Send + 'static) {
    let (_, event_name) = names(&data_dir);
    std::thread::spawn(move || unsafe {
        let Ok(event) = CreateEventW(None, false, false, &HSTRING::from(event_name)) else { return };
        let queue = data_dir.join("open-queue.txt");
        let _ = std::fs::remove_file(&queue);
        loop {
            WaitForSingleObject(event, INFINITE);
            let text = std::fs::read_to_string(&queue).unwrap_or_default();
            let _ = std::fs::remove_file(&queue);
            let urls: Vec<String> = text.lines().map(|l| l.trim().to_string()).collect();
            if !urls.is_empty() {
                on_open(urls);
            }
        }
    });
}
