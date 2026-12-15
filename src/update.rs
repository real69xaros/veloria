//! Automatic updates from GitHub Releases.
//!
//! A release carries `VeloriaSetup.exe` (the same exe, which installs itself)
//! and `VeloriaSetup.exe.sha256`. The installed copy checks once a day, on a
//! background thread; a newer version is downloaded next to the running exe,
//! checked against its hash and swapped in by renaming (a running exe can be
//! renamed, not overwritten). It takes effect at the next start.

use crate::install;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;

pub const REPO: &str = "real69xaros/veloria";
#[cfg(windows)]
const ASSET: &str = "VeloriaSetup.exe";
/// Linux releases carry the program itself (and its .sha256).
#[cfg(target_os = "linux")]
const ASSET: &str = "veloria-linux-x86_64";

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Already the newest version.
    Current,
    /// This version was downloaded and is used from the next start.
    Ready(String),
}

fn agent() -> ureq::Agent {
    agent_with(10)
}

fn agent_with(max_redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .max_redirects(max_redirects)
        .max_redirects_will_error(false)
        .user_agent(concat!("Veloria/", env!("CARGO_PKG_VERSION")))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// "v1.2.3" / "1.2" -> (1, 2, 3); None for anything else.
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Check, and when there is a newer release, download and stage it.
pub fn check_and_stage() -> Result<Outcome, String> {
    check_and_stage_into(install::VERSION, &install::install_dir())
}

/// The tag of the latest release, from the releases page's redirect
/// (`/releases/latest` → `/releases/tag/v1.2.3`). Unlike api.github.com it has
/// no 60-requests-an-hour limit per address.
fn latest_tag_from_page() -> Result<String, String> {
    let response = agent_with(0)
        .get(&format!("https://github.com/{REPO}/releases/latest"))
        .call()
        .map_err(|e| e.to_string())?;
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| format!("http status: {}", response.status()))?;
    tag_from_location(location).ok_or_else(|| format!("unexpected redirect: {location}"))
}

fn tag_from_location(location: &str) -> Option<String> {
    let tag = location.split("/releases/tag/").nth(1)?.split(['?', '#']).next()?;
    parse_version(tag).map(|_| tag.to_string())
}

/// The same from the API (the fallback).
fn latest_tag_from_api() -> Result<String, String> {
    let text = agent()
        .get(&format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let release: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    release["tag_name"].as_str().filter(|t| parse_version(t).is_some()).map(str::to_string).ok_or_else(|| "no tag".into())
}

fn latest_tag() -> Result<String, String> {
    latest_tag_from_page().or_else(|page_err| latest_tag_from_api().map_err(|api_err| format!("{page_err}; api: {api_err}")))
}

fn check_and_stage_into(current: &str, dir: &Path) -> Result<Outcome, String> {
    let agent = agent();
    let tag = latest_tag()?;
    if !is_newer(&tag, current) {
        return Ok(Outcome::Current);
    }
    // Both files of that one release (not "latest", which could move in between).
    let exe_url = format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}");
    let sum_url = format!("{exe_url}.sha256");
    let expected = agent
        .get(&sum_url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let expected = expected.split_whitespace().next().unwrap_or_default().to_lowercase();
    let bytes = agent
        .get(&exe_url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(128 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    if hex(&Sha256::digest(&bytes)) != expected {
        return Err("το αρχείο που κατέβηκε δεν ταιριάζει με το hash".into());
    }
    stage(dir, &bytes)?;
    Ok(Outcome::Ready(tag.trim_start_matches(['v', 'V']).to_string()))
}

/// Put `bytes` in place of `dir\veloria.exe`, keeping the running file as an `old` copy.
/// Linux: write the new program next to the running one and rename it over it
/// (the running program keeps its old file until it exits).
#[cfg(target_os = "linux")]
pub fn stage(dir: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let target = dir.join(install::EXE_NAME);
    let new = dir.join(format!("{}.new", install::EXE_NAME));
    std::fs::write(&new, bytes).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    std::fs::rename(&new, &target).map_err(|e| e.to_string())
}

/// Nothing is left behind on Linux (see `stage`).
#[cfg(target_os = "linux")]
pub fn cleanup(_dir: &Path) {}

#[cfg(windows)]
pub fn stage(dir: &Path, bytes: &[u8]) -> Result<(), String> {
    let target = dir.join("veloria.exe");
    let new = dir.join("veloria.new.exe");
    std::fs::write(&new, bytes).map_err(|e| e.to_string())?;
    cleanup(dir);
    if target.exists() {
        // The running exe may itself be an old copy from an update not yet
        // applied; pick a free name.
        let old = (0..100)
            .map(|i| dir.join(format!("veloria.old{i}.exe")))
            .find(|p| !p.exists())
            .ok_or("πάρα πολλά παλιά αρχεία")?;
        std::fs::rename(&target, &old).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&new, &target).map_err(|e| e.to_string())
}

/// Delete old copies left by earlier updates (the ones no longer running).
#[cfg(windows)]
pub fn cleanup(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.starts_with("veloria.old") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-beta"), Some((1, 2, 3)));
    }

    #[test]
    fn tag_from_redirect() {
        assert_eq!(tag_from_location("https://github.com/a/b/releases/tag/v0.2.2").as_deref(), Some("v0.2.2"));
        assert_eq!(tag_from_location("/a/b/releases/tag/v1.0?x=1").as_deref(), Some("v1.0"));
        // No release yet: GitHub sends the releases list instead.
        assert_eq!(tag_from_location("https://github.com/a/b/releases"), None);
        assert_eq!(tag_from_location("https://github.com/a/b/releases/tag/nightly"), None);
    }

    /// The redirect lookup alone, against the real repository.
    #[test]
    #[ignore]
    fn live_tag_from_page() {
        let tag = latest_tag_from_page().unwrap();
        println!("latest from page: {tag}");
        assert!(parse_version(&tag).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn stage_swaps_and_keeps_old() {
        let dir = std::env::temp_dir().join(format!("veloria-stage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("veloria.exe"), b"v1").unwrap();
        stage(&dir, b"v2").unwrap();
        assert_eq!(std::fs::read(dir.join("veloria.exe")).unwrap(), b"v2");
        assert_eq!(std::fs::read(dir.join("veloria.old0.exe")).unwrap(), b"v1");
        stage(&dir, b"v3").unwrap(); // cleanup removes old0 first (not running here)
        assert_eq!(std::fs::read(dir.join("veloria.exe")).unwrap(), b"v3");
        assert!(!dir.join("veloria.new.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Against the real GitHub release: `cargo test -- --ignored live_release`.
    #[test]
    #[ignore]
    fn live_release() {
        let dir = std::env::temp_dir().join(format!("veloria-live-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("veloria.exe"), b"old").unwrap();
        match check_and_stage_into("0.0.1", &dir).unwrap() {
            Outcome::Ready(v) => println!("staged {v}"),
            Outcome::Current => panic!("expected a newer release"),
        }
        assert!(std::fs::metadata(dir.join("veloria.exe")).unwrap().len() > 1_000_000);
        assert!(matches!(check_and_stage_into(install::VERSION, &dir).unwrap(), Outcome::Current));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
