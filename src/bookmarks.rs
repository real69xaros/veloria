//! Bookmarks, stored as `bookmarks.json` in the data folder. A flat list:
//! each bookmark has a folder name ("" for none) and whether it is on the
//! bookmarks bar. Chrome, Edge and Brave bookmarks can be imported.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bookmark {
    pub id: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub bar: bool,
    #[serde(default)]
    pub added: u64,
}

#[derive(Default)]
pub struct Bookmarks {
    pub items: Vec<Bookmark>,
    dirty: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Same page for bookmark purposes: ignore a trailing slash and the fragment.
fn same(a: &str, b: &str) -> bool {
    let norm = |u: &str| u.split('#').next().unwrap_or(u).trim_end_matches('/').to_string();
    norm(a) == norm(b)
}

impl Bookmarks {
    pub fn load(data_dir: &Path) -> Self {
        let items = std::fs::read_to_string(data_dir.join("bookmarks.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self { items, dirty: false }
    }

    pub fn save_if_dirty(&mut self, data_dir: &Path) {
        if self.dirty {
            if let Ok(json) = serde_json::to_string(&self.items) {
                if std::fs::write(data_dir.join("bookmarks.json"), json).is_ok() {
                    self.dirty = false;
                }
            }
        }
    }

    fn next_id(&self) -> u64 {
        self.items.iter().map(|b| b.id).max().unwrap_or(0) + 1
    }

    pub fn find(&self, url: &str) -> Option<&Bookmark> {
        self.items.iter().find(|b| same(&b.url, url))
    }

    pub fn add(&mut self, url: &str, title: &str, folder: &str, bar: bool) -> u64 {
        let id = self.next_id();
        let title = if title.trim().is_empty() { url } else { title.trim() };
        self.items.push(Bookmark {
            id,
            title: title.to_string(),
            url: url.to_string(),
            folder: folder.to_string(),
            bar,
            added: now(),
        });
        self.dirty = true;
        id
    }

    /// Bookmark the page, or remove it if it already is. Returns the new state.
    pub fn toggle(&mut self, url: &str, title: &str, bar: bool) -> bool {
        if let Some(pos) = self.items.iter().position(|b| same(&b.url, url)) {
            self.items.remove(pos);
            self.dirty = true;
            false
        } else {
            self.add(url, title, "", bar);
            true
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|b| b.id != id);
        self.dirty = true;
    }

    pub fn update(&mut self, id: u64, title: &str, url: &str, folder: &str, bar: bool) {
        if let Some(b) = self.items.iter_mut().find(|b| b.id == id) {
            b.title = title.trim().to_string();
            b.url = url.trim().to_string();
            b.folder = folder.trim().to_string();
            b.bar = bar;
            self.dirty = true;
        }
    }

    /// Move a bookmark to sit before `before` (or to the end).
    pub fn reorder(&mut self, id: u64, before: Option<u64>) {
        let Some(from) = self.items.iter().position(|b| b.id == id) else { return };
        let item = self.items.remove(from);
        let to = before.and_then(|b| self.items.iter().position(|x| x.id == b)).unwrap_or(self.items.len());
        self.items.insert(to, item);
        self.dirty = true;
    }

    pub fn bar(&self) -> impl Iterator<Item = &Bookmark> {
        self.items.iter().filter(|b| b.bar)
    }

    /// Add the bookmarks of a Chromium `Bookmarks` file; skips ones already here.
    pub fn import_chromium(&mut self, path: &Path) -> Result<usize, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let json: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let roots = json.get("roots").ok_or("άγνωστη μορφή αρχείου")?;
        let mut found = Vec::new();
        for (root, bar) in [("bookmark_bar", true), ("other", false), ("synced", false)] {
            if let Some(node) = roots.get(root) {
                walk(node, "", bar, &mut found);
            }
        }
        let mut added = 0;
        for (title, url, folder, bar) in found {
            if self.find(&url).is_none() {
                self.add(&url, &title, &folder, bar);
                added += 1;
            }
        }
        Ok(added)
    }
}

fn walk(node: &Value, folder: &str, bar: bool, out: &mut Vec<(String, String, String, bool)>) {
    let Some(children) = node.get("children").and_then(Value::as_array) else { return };
    for child in children {
        let name = child.get("name").and_then(Value::as_str).unwrap_or_default();
        match child.get("type").and_then(Value::as_str) {
            Some("url") => {
                let url = child.get("url").and_then(Value::as_str).unwrap_or_default();
                if url.starts_with("http") {
                    // Only the bar's own top level goes on our bar; its folders become folders.
                    out.push((name.to_string(), url.to_string(), folder.to_string(), bar && folder.is_empty()));
                }
            }
            Some("folder") => {
                let sub = if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") };
                walk(child, &sub, bar, out);
            }
            _ => {}
        }
    }
}

/// Browsers on this PC with a bookmarks file: (name, path).
pub fn import_sources() -> Vec<(&'static str, PathBuf)> {
    let Some(base) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return Vec::new() };
    [
        ("Chrome", r"Google\Chrome\User Data\Default\Bookmarks"),
        ("Edge", r"Microsoft\Edge\User Data\Default\Bookmarks"),
        ("Brave", r"BraveSoftware\Brave-Browser\User Data\Default\Bookmarks"),
        ("Vivaldi", r"Vivaldi\User Data\Default\Bookmarks"),
    ]
    .into_iter()
    .map(|(name, rel)| (name, base.join(rel)))
    .filter(|(_, p)| p.exists())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_and_import() {
        let mut b = Bookmarks::default();
        assert!(b.toggle("https://a.com/", "A", true));
        assert!(b.find("https://a.com").is_some());
        assert!(!b.toggle("https://a.com", "A", true));
        assert!(b.items.is_empty());

        let dir = std::env::temp_dir().join(format!("veloria-bm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Bookmarks");
        std::fs::write(&file, r#"{"roots":{"bookmark_bar":{"children":[
            {"type":"url","name":"Rust","url":"https://rust-lang.org/"},
            {"type":"folder","name":"Dev","children":[{"type":"url","name":"GH","url":"https://github.com/"}]}]},
            "other":{"children":[{"type":"url","name":"X","url":"https://x.com/"},{"type":"url","name":"js","url":"javascript:void(0)"}]}}}"#).unwrap();
        assert_eq!(b.import_chromium(&file).unwrap(), 3);
        assert_eq!(b.import_chromium(&file).unwrap(), 0);
        let gh = b.find("https://github.com").unwrap();
        assert_eq!((gh.folder.as_str(), gh.bar), ("Dev", false));
        assert!(b.find("https://rust-lang.org").unwrap().bar);
        let ids: Vec<u64> = b.items.iter().map(|x| x.id).collect();
        b.reorder(ids[2], Some(ids[0]));
        assert_eq!(b.items[0].id, ids[2]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
