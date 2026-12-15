//! install.rs on Linux: installing for this user, the single running instance.
//!
//! `veloria --install` copies the program to `~/.local/lib/veloria/veloria`, links it as
//! `~/.local/bin/veloria`, and adds a menu entry (`~/.local/share/applications/veloria.desktop`)
//! that registers it for web pages and http/https links, so it can be the default browser
//! (`xdg-settings`). Updates replace the file in `~/.local/lib/veloria`.
//!
//! One window per profile: the first instance listens on a Unix socket; a later launch
//! sends it its URLs and exits.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The program's file name in the install folder (veloria.exe on Windows).
pub const EXE_NAME: &str = "veloria";
const DESKTOP_ID: &str = "veloria.desktop";
const ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo256.png"));

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn xdg(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(default))
}

pub fn install_dir() -> PathBuf {
    home().join(".local/lib/veloria")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(EXE_NAME)
}

fn bin_link() -> PathBuf {
    home().join(".local/bin").join(EXE_NAME)
}

fn desktop_file() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("applications").join(DESKTOP_ID)
}

fn icon_file() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("icons/hicolor/256x256/apps/veloria.png")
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
    // `--after <pid>` waits for a restarting copy to exit.
    let mut urls = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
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
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    for _ in 0..150 {
        if !proc_dir.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Quotes a path for a .desktop Exec= line.
fn exec_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !s.chars().any(|c| c.is_whitespace() || "\"'\\`$<>~|&;*?#()%".contains(c)) {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out.replace('%', "%%")
}

fn desktop_entry(exe: &Path) -> String {
    let exe = exec_quote(exe);
    format!(
        "[Desktop Entry]\nType=Application\nName=Veloria\nGenericName=Web Browser\nComment=Μικρός browser για λίγη RAM\nExec={exe} %U\nIcon=veloria\nTerminal=false\nCategories=Network;WebBrowser;\nMimeType=text/html;application/xhtml+xml;x-scheme-handler/http;x-scheme-handler/https;\nStartupWMClass=veloria\nStartupNotify=true\n"
    )
}

fn write_menu_entry(exe: &Path) -> Result<(), String> {
    let desktop = desktop_file();
    if let Some(dir) = desktop.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&desktop, desktop_entry(exe)).map_err(|e| e.to_string())?;
    let icon = icon_file();
    if let Some(dir) = icon.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(icon, ICON_PNG);
    if let Some(dir) = desktop.parent() {
        let _ = std::process::Command::new("update-desktop-database").arg(dir).status();
    }
    Ok(())
}

/// Copy the running program into place and add it to the menu. Returns the installed program.
pub fn install(_silent: bool) -> Result<PathBuf, String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = installed_exe();
    if !is_installed_copy() {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        // A running program can be replaced by renaming over it, never by writing into it.
        let tmp = dir.join(format!("{EXE_NAME}.new"));
        std::fs::copy(&me, &tmp).map_err(|e| format!("αντιγραφή: {e}"))?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &target).map_err(|e| format!("αντιγραφή: {e}"))?;
    }
    let link = bin_link();
    if let Some(d) = link.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::read_link(&link).ok().as_deref() != Some(target.as_path()) {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).map_err(|e| format!("{}: {e}", link.display()))?;
    }
    write_menu_entry(&target)?;
    Ok(target)
}

/// The menu entry of the installed copy, written again (its path may have changed).
pub fn refresh() -> Result<(), String> {
    write_menu_entry(&installed_exe())
}

/// Make Veloria the desktop's default browser.
pub fn make_default() -> Result<(), String> {
    if !desktop_file().exists() {
        install(true)?;
    }
    let ok = std::process::Command::new("xdg-settings")
        .args(["set", "default-web-browser", DESKTOP_ID])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    for mime in ["x-scheme-handler/http", "x-scheme-handler/https", "text/html"] {
        let _ = std::process::Command::new("xdg-mime").args(["default", DESKTOP_ID, mime]).status();
    }
    if ok { Ok(()) } else { Err("το xdg-settings απέτυχε".into()) }
}

pub fn run_installer(silent: bool) {
    match install(silent) {
        Ok(exe) => {
            println!("Το Veloria {VERSION} εγκαταστάθηκε: {}", exe.display());
            if !silent {
                let _ = std::process::Command::new(&exe).spawn();
            }
        }
        Err(e) => eprintln!("Η εγκατάσταση απέτυχε: {e}"),
    }
}

/// Removes the program, its menu entry and link. The profile (`~/.local/share/veloria`) stays.
pub fn run_uninstaller(_silent: bool) {
    for p in [desktop_file(), icon_file()] {
        let _ = std::fs::remove_file(p);
    }
    if std::fs::read_link(bin_link()).ok().as_deref() == Some(installed_exe().as_path()) {
        let _ = std::fs::remove_file(bin_link());
    }
    let _ = std::fs::remove_dir_all(install_dir());
    println!("Το Veloria απεγκαταστάθηκε. Τα δεδομένα σου έμειναν στο ~/.local/share/veloria");
}

// ---------------------------------------------------------------- single instance

/// The running instance's socket, kept until `listen` takes it.
pub struct Instance {
    path: PathBuf,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

static LISTENER: Mutex<Option<UnixListener>> = Mutex::new(None);

/// One socket per profile (tests run with other data folders), in the runtime folder.
fn socket_path(data_dir: &Path) -> PathBuf {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data_dir.to_string_lossy().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join(format!("veloria-{h:016x}.sock"))
}

/// Become the running instance, or hand the URLs to the one that is (and
/// return None: this process should exit).
pub fn claim(data_dir: &Path, urls: &[String]) -> Option<Instance> {
    let path = socket_path(data_dir);
    if let Ok(mut stream) = UnixStream::connect(&path) {
        // An empty line asks for a new window's worth: just a new tab with the home page.
        let text = if urls.is_empty() { "\n".to_string() } else { urls.join("\n") + "\n" };
        if stream.write_all(text.as_bytes()).is_ok() {
            return None;
        }
    }
    let _ = std::fs::remove_file(&path); // left by a browser that crashed
    match UnixListener::bind(&path) {
        Ok(l) => {
            *LISTENER.lock().unwrap() = Some(l);
            Some(Instance { path })
        }
        Err(e) => {
            eprintln!("single instance: {e}");
            Some(Instance { path: PathBuf::new() })
        }
    }
}

/// In the running instance: call `on_open` with the URLs other launches send.
pub fn listen(_data_dir: PathBuf, on_open: impl Fn(Vec<String>) + Send + 'static) {
    let Some(listener) = LISTENER.lock().unwrap().take() else { return };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let urls: Vec<String> = BufReader::new(stream).lines().map_while(Result::ok).map(|l| l.trim().to_string()).collect();
            if !urls.is_empty() {
                on_open(urls);
            }
        }
    });
}
