//! User settings, stored as `settings.toml` in the app's data folder.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const CURRENT_VERSION: u32 = 4;

fn version_one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// File format version; files written before it existed read as 1.
    #[serde(default = "version_one")]
    pub version: u32,
    pub home: String,
    pub tabs: TabSettings,
    pub video: VideoSettings,
    pub images: ImageSettings,
    pub scripts: ScriptSettings,
    pub adblock: AdblockSettings,
    pub efficiency: EfficiencySettings,
    pub reader: ReaderSettings,
    pub advanced: AdvancedSettings,
    pub appearance: AppearanceSettings,
    pub privacy: PrivacySettings,
    pub updates: UpdateSettings,
    /// Hosts where every page optimization and the adblock are off (e.g. "instagram.com").
    pub exceptions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EfficiencySettings {
    /// Edge-style efficiency mode: background tabs' processes get EcoQoS + lower priority.
    pub background_ecoqos: bool,
    /// Trim suspended tabs' working set, so Windows moves their pages to the pagefile on the SSD.
    pub trim_suspended: bool,
}

impl Default for EfficiencySettings {
    fn default() -> Self {
        Self { background_ecoqos: true, trim_suspended: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderSettings {
    pub font_px: u32,
    /// "dark", "light" or "sepia".
    pub theme: String,
    /// Line width in characters.
    pub width_ch: u32,
}

impl Default for ReaderSettings {
    fn default() -> Self {
        Self { font_px: 19, theme: "dark".into(), width_ch: 70 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TabSettings {
    /// How many tabs may keep a live WebView (the active one included).
    pub max_alive: usize,
    /// A hidden tab is suspended (TrySuspend) after this many seconds.
    pub suspend_after_secs: u64,
    /// A hidden tab is discarded (WebView destroyed, URL kept) after this many minutes.
    pub discard_after_mins: u64,
    /// Never suspend or discard a tab that is playing sound.
    pub keep_audio_tabs: bool,
    /// Firefox-style: when the whole system's RAM use goes above this percent,
    /// background tabs are closed one by one (most expensive first). 0 = off.
    pub low_memory_percent: u8,
    /// Ctrl+T opens the Veloria new tab page (search, frequent sites) instead of the home page.
    pub new_tab_page: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// Videos start only after a click. Needs a restart (browser argument).
    pub block_autoplay: bool,
    /// Pause muted videos (previews, ad loops) when their tab goes to the background.
    /// Videos with sound keep playing, so music in a background tab is not cut.
    pub pause_hidden_media: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageMode {
    Off,
    /// Pick the smallest `srcset` candidate that still fits.
    Light,
    /// Light, plus cap requested size at `max_px` (network downscaling comes later).
    Aggressive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageSettings {
    pub mode: ImageMode,
    pub max_px: u32,
    pub lazy_load: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptSettings {
    pub remove_chat_widgets: bool,
    pub lazy_iframes: bool,
    /// Open YouTube Optimizer (userscript) on YouTube: H.264, no animations, fewer timers.
    pub youtube_optimizer: bool,
    /// Shows "Microslop" wherever a page says "Microsoft".
    pub microslop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdblockSettings {
    /// Network blocking with Brave's adblock-rust engine.
    pub enabled: bool,
    pub easylist: bool,
    pub easyprivacy: bool,
    /// Fanboy's cookie-notice list.
    pub cookie_notices: bool,
    /// uBlock Origin's own lists (Filters, Quick fixes, Unbreak, Privacy) and its
    /// scriptlets: what removes YouTube's video ads.
    pub ublock: bool,
    /// Hide ad placeholders with the lists' element-hiding rules.
    pub cosmetic: bool,
    /// More tracker and malware lists: Peter Lowe's servers, AdGuard Tracking
    /// Protection, uBlock's Badware risks and its block of sites reaching into the
    /// local network.
    pub privacy_lists: bool,
    /// Download fresh lists after this many days.
    pub update_days: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    /// Chromium `--process-per-site`: fewer renderer processes. Needs a restart.
    pub process_per_site: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            home: "https://duckduckgo.com".into(),
            tabs: TabSettings::default(),
            video: VideoSettings::default(),
            images: ImageSettings::default(),
            scripts: ScriptSettings::default(),
            adblock: AdblockSettings::default(),
            efficiency: EfficiencySettings::default(),
            reader: ReaderSettings::default(),
            advanced: AdvancedSettings::default(),
            appearance: AppearanceSettings::default(),
            privacy: PrivacySettings::default(),
            updates: UpdateSettings::default(),
            exceptions: Vec::new(),
        }
    }
}

impl Default for TabSettings {
    fn default() -> Self {
        Self {
            max_alive: 3,
            suspend_after_secs: 30,
            discard_after_mins: 10,
            keep_audio_tabs: true,
            low_memory_percent: 80,
            new_tab_page: true,
        }
    }
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self { block_autoplay: true, pause_hidden_media: true }
    }
}

impl Default for ImageSettings {
    fn default() -> Self {
        Self { mode: ImageMode::Light, max_px: 1280, lazy_load: true }
    }
}

impl Default for ScriptSettings {
    fn default() -> Self {
        Self { remove_chat_widgets: true, lazy_iframes: true, youtube_optimizer: true, microslop: true }
    }
}

impl Default for AdblockSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            easylist: true,
            easyprivacy: true,
            cookie_notices: false,
            ublock: true,
            cosmetic: true,
            privacy_lists: true,
            update_days: 4,
        }
    }
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self { process_per_site: false }
    }
}

impl Settings {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("settings.toml")
    }

    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(data_dir))
            .ok()
            .and_then(|s| toml::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .migrated()
            .sanitized()
    }

    /// Bring files from older versions up to date.
    fn migrated(mut self) -> Self {
        if self.version < 2 {
            // Version 1 had a placeholder adblock switch that was always off.
            self.adblock.enabled = true;
        }
        if self.version < 4 && self.appearance.theme == "dark" {
            // Renamed to Veloria: the old default theme becomes the brand theme.
            self.appearance.theme = "veloria".into();
        }
        self.version = CURRENT_VERSION;
        self
    }

    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(Self::path(data_dir), text)
    }

    /// Clamp values the UI or a hand-edited file could set out of range.
    pub fn sanitized(mut self) -> Self {
        self.tabs.max_alive = self.tabs.max_alive.clamp(1, 20);
        self.tabs.suspend_after_secs = self.tabs.suspend_after_secs.clamp(5, 3600);
        self.tabs.discard_after_mins = self.tabs.discard_after_mins.clamp(1, 24 * 60);
        self.images.max_px = self.images.max_px.clamp(320, 4096);
        self.tabs.low_memory_percent = self.tabs.low_memory_percent.min(98);
        self.adblock.update_days = self.adblock.update_days.clamp(1, 60);
        self.reader.font_px = self.reader.font_px.clamp(12, 40);
        self.reader.width_ch = self.reader.width_ch.clamp(40, 140);
        if !matches!(self.reader.theme.as_str(), "dark" | "light" | "sepia") {
            self.reader.theme = "dark".into();
        }
        if !THEMES.iter().any(|t| t.id == self.appearance.theme) {
            self.appearance.theme = "veloria".into();
        }
        if !matches!(self.appearance.site_scheme.as_str(), "auto" | "dark" | "light") {
            self.appearance.site_scheme = "auto".into();
        }
        if !matches!(self.privacy.tracking_prevention.as_str(), "strict" | "balanced" | "basic" | "off") {
            self.privacy.tracking_prevention = "strict".into();
        }
        self.exceptions = self
            .exceptions
            .iter()
            .map(|h| h.trim().trim_start_matches("www.").to_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        self
    }

    /// Chromium arguments. Every WebView in the process must get the same ones,
    /// or WebView2 refuses to share the browser process.
    pub fn browser_args(&self) -> String {
        let mut args =
            String::from("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection");
        args.push_str(if self.video.block_autoplay {
            " --autoplay-policy=document-user-activation-required"
        } else {
            " --autoplay-policy=no-user-gesture-required"
        });
        if self.advanced.process_per_site {
            args.push_str(" --process-per-site");
        }
        if self.privacy.webrtc_protect {
            // WebRTC (calls, Meet) keeps working but shows sites only the public address.
            args.push_str(" --force-webrtc-ip-handling-policy=default_public_interface_only");
        }
        args
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    /// One of `THEMES` (the browser's own pages: bar, settings, menus).
    pub theme: String,
    /// What sites see as `prefers-color-scheme`: "auto" (follow Windows), "dark" or "light".
    pub site_scheme: String,
    /// Bookmarks bar under the toolbar (Ctrl+Shift+B).
    pub bookmarks_bar: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self { theme: "veloria".into(), site_scheme: "auto".into(), bookmarks_bar: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacySettings {
    /// Reopen last time's tabs on start (they load when clicked).
    pub restore_tabs: bool,
    /// Keep "session" cookies (logins without "remember me") after closing,
    /// like Chrome's "continue where you left off".
    pub keep_sessions: bool,
    /// WebView2's built-in password and form autofill.
    pub save_passwords: bool,
    /// Remember visited pages for the address bar's suggestions.
    pub history: bool,
    /// Global Privacy Control: tell sites not to sell or share my data (Sec-GPC header).
    pub gpc: bool,
    /// Remove tracking parameters (utm_*, fbclid, gclid...) from addresses before loading them.
    pub strip_tracking: bool,
    /// WebView2 tracking prevention: "strict", "balanced", "basic" or "off".
    pub tracking_prevention: String,
    /// WebRTC does not reveal the local network addresses (needs a restart).
    pub webrtc_protect: bool,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            restore_tabs: true,
            keep_sessions: true,
            save_passwords: true,
            history: true,
            gpc: true,
            strip_tracking: true,
            tracking_prevention: "strict".into(),
            webrtc_protect: true,
        }
    }
}

/// A colour theme for the browser's own pages.
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    /// bg, tab, tab-hover, tab-active, card, input, fg, muted, line, accent, accent-fg
    pub colors: [&'static str; 11],
}

pub const THEMES: &[Theme] = &[
    Theme { id: "veloria", name: "Veloria", colors: ["#0b1320", "#111c2e", "#182740", "#1e3150", "#111c2e", "#0e1828", "#e6f1fb", "#8aa2bd", "#ffffff14", "#38bdf8", "#04202e"] },
    Theme { id: "veloria-light", name: "Veloria ανοιχτό", colors: ["#ebf5ff", "#d8eeff", "#c9e5fb", "#ffffff", "#ffffff", "#f5faff", "#1e3a5f", "#5a7593", "#1e3a5f1f", "#0e9bd8", "#ffffff"] },
    Theme { id: "dark", name: "Σκούρο", colors: ["#18191c", "#232428", "#2b2d31", "#33353b", "#222327", "#1b1c20", "#e9e9ec", "#9a9ca4", "#ffffff14", "#5aa9ff", "#0b1a2b"] },
    Theme { id: "light", name: "Ανοιχτό", colors: ["#e8eaee", "#d9dce2", "#cfd3da", "#ffffff", "#ffffff", "#f3f4f7", "#1d1f23", "#5f636b", "#0000001a", "#1a73e8", "#ffffff"] },
    Theme { id: "amoled", name: "Μαύρο (AMOLED)", colors: ["#000000", "#0d0d0f", "#17171a", "#1e1e22", "#0d0d0f", "#000000", "#f2f2f2", "#8d8d94", "#ffffff17", "#8ab4f8", "#08142a"] },
    Theme { id: "midnight", name: "Μεσάνυχτα", colors: ["#0f1424", "#182036", "#1f2943", "#263252", "#18203a", "#121a2e", "#e6ebff", "#94a0c4", "#ffffff14", "#7c9cff", "#0b1030"] },
    Theme { id: "forest", name: "Δάσος", colors: ["#111a15", "#18251e", "#1f3027", "#263a2f", "#18251e", "#0f1813", "#e4f1e8", "#8fab99", "#ffffff14", "#4fd18b", "#06200f"] },
    Theme { id: "rose", name: "Τριαντάφυλλο", colors: ["#1c1418", "#281c22", "#33232b", "#3d2a34", "#281c22", "#1a1216", "#f6e9ef", "#b393a3", "#ffffff14", "#ff7aa8", "#2b0a17"] },
    Theme { id: "sand", name: "Άμμος", colors: ["#efe6d8", "#e3d7c4", "#d9cab3", "#fbf6ee", "#fbf6ee", "#f6efe4", "#2e261c", "#6f6250", "#0000001a", "#b8641f", "#ffffff"] },
];

/// CSS custom properties for a theme, for the `<style id="theme">` of the UI pages.
pub fn theme_css(id: &str) -> String {
    let theme = THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0]);
    let names = ["bg", "tab", "tab-hover", "tab-active", "card", "input", "fg", "muted", "line", "accent", "accent-fg"];
    let light = matches!(theme.id, "light" | "sand" | "veloria-light");
    let mut css = String::from(":root{");
    for (name, value) in names.iter().zip(theme.colors) {
        css.push_str(&format!("--{name}:{value};"));
    }
    css.push_str(&format!(
        "--hover:{};--live:#3ecf8e;--sleep:#f0b429;--warn:#ff6b4a;--ok:#3ecf8e;color-scheme:{}}}",
        if light { "#0000000f" } else { "#ffffff1c" },
        if light { "light" } else { "dark" },
    ));
    css
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Download new versions in the background (installed copy only).
    pub auto: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { auto: true }
    }
}
