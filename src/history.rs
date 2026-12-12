//! Browsing history for the address bar: Firefox-style "frecency"
//! (how often × how recently) and inline completion of the top match.
//! Stored as `history.json` in the data folder.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// Unix seconds of the last visit.
    pub last: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    pub url: String,
    pub title: String,
}

#[derive(Default)]
pub struct History {
    entries: HashMap<String, Entry>,
    dirty: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The URL as people type it: no scheme, no "www.", no trailing slash.
pub fn display(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    rest.strip_suffix('/').unwrap_or(rest).to_string()
}

fn host(display: &str) -> &str {
    display.split(['/', '?', '#']).next().unwrap_or(display)
}

impl Entry {
    fn frecency(&self, now: u64) -> f64 {
        let days = now.saturating_sub(self.last) / 86_400;
        let weight = match days {
            0..=3 => 100.0,
            4..=13 => 70.0,
            14..=30 => 50.0,
            31..=90 => 30.0,
            _ => 10.0,
        };
        f64::from(self.visits) * weight
    }
}

impl History {
    pub fn load(data_dir: &Path) -> Self {
        let entries: Vec<Entry> = std::fs::read_to_string(data_dir.join("history.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self { entries: entries.into_iter().map(|e| (e.url.clone(), e)).collect(), dirty: false }
    }

    pub fn save_if_dirty(&mut self, data_dir: &Path) {
        if !self.dirty {
            return;
        }
        let now = now();
        let mut list: Vec<&Entry> = self.entries.values().collect();
        list.sort_by(|a, b| b.frecency(now).total_cmp(&a.frecency(now)));
        list.truncate(MAX_ENTRIES);
        if let Ok(text) = serde_json::to_string(&list) {
            if std::fs::write(data_dir.join("history.json"), text).is_ok() {
                self.dirty = false;
            }
        }
    }

    pub fn forget(&mut self, url: &str) {
        if self.entries.remove(url).is_some() {
            self.dirty = true;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.dirty = true;
    }

    /// Forget the pages visited since `since` (unix seconds); 0 forgets everything.
    pub fn clear_since(&mut self, since: u64) {
        let before = self.entries.len();
        self.entries.retain(|_, e| e.last < since);
        self.dirty |= self.entries.len() != before;
    }

    /// Newest first, filtered by words in the title or address.
    pub fn recent(&self, query: &str, limit: usize) -> Vec<&Entry> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let mut list: Vec<&Entry> = self
            .entries
            .values()
            .filter(|e| {
                let hay = format!("{} {}", e.title.to_lowercase(), e.url.to_lowercase());
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect();
        list.sort_by(|a, b| b.last.cmp(&a.last));
        list.truncate(limit);
        list
    }

    /// The most visited sites (one page per site), for the new tab page.
    pub fn top_sites(&self, limit: usize) -> Vec<Suggestion> {
        let mut best: HashMap<String, (&Entry, u32)> = HashMap::new();
        for e in self.entries.values() {
            let host = display(&e.url).split('/').next().unwrap_or_default().to_string();
            let slot = best.entry(host).or_insert((e, 0));
            slot.1 += e.visits;
            // Prefer the site's shortest address (its home page) as the link.
            if e.url.len() < slot.0.url.len() {
                slot.0 = e;
            }
        }
        let mut list: Vec<(&Entry, u32)> = best.into_values().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1));
        list.into_iter()
            .take(limit)
            .map(|(e, _)| Suggestion { url: e.url.clone(), title: e.title.clone() })
            .collect()
    }

    /// A finished main-frame load of an http(s) page.
    pub fn record(&mut self, url: &str, title: &str) {
        if !url.starts_with("http") {
            return;
        }
        let entry = self.entries.entry(url.to_string()).or_insert_with(|| Entry {
            url: url.to_string(),
            title: String::new(),
            visits: 0,
            last: 0,
        });
        entry.visits += 1;
        entry.last = now();
        if !title.is_empty() {
            entry.title = title.to_string();
        }
        self.dirty = true;
    }

    pub fn set_title(&mut self, url: &str, title: &str) {
        if let Some(entry) = self.entries.get_mut(url) {
            if entry.title != title && !title.is_empty() {
                entry.title = title.to_string();
                self.dirty = true;
            }
        }
    }

    /// Up to `limit` matches for what was typed, best first, plus the text that
    /// completes it inline (Firefox-style: the most visited site starting with it).
    pub fn suggest(&self, typed: &str, limit: usize) -> (Option<String>, Vec<Suggestion>) {
        let q = typed.trim().to_lowercase();
        if q.is_empty() {
            return (None, Vec::new());
        }
        let q_display = display(&q);
        let words: Vec<&str> = q.split_whitespace().collect();
        let now = now();

        let mut scored: Vec<(f64, &Entry)> = Vec::new();
        let mut hosts: HashMap<String, f64> = HashMap::new();
        for e in self.entries.values() {
            let d = display(&e.url).to_lowercase();
            let f = e.frecency(now);
            let prefix = d.starts_with(&q_display);
            if prefix {
                hosts.entry(host(&d).to_string()).and_modify(|s| *s += f).or_insert(f);
            }
            let title = e.title.to_lowercase();
            let all_words = words.iter().all(|w| d.contains(w) || title.contains(w));
            if prefix || all_words {
                scored.push((if prefix { f * 4.0 } else { f }, e));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let list: Vec<Suggestion> = scored
            .iter()
            .take(limit)
            .map(|(_, e)| Suggestion { url: e.url.clone(), title: e.title.clone() })
            .collect();

        // Inline completion only for what looks like the start of an address.
        let inline = if q.contains(' ') {
            None
        } else if !q_display.contains('/') {
            // "git" -> "github.com": the site whose pages were used the most.
            hosts
                .into_iter()
                .filter(|(h, _)| h.to_lowercase().starts_with(&q_display))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(h, _)| h.to_lowercase())
        } else {
            // "github.com/ru" -> "github.com/rust-lang": up to the next "/".
            scored.iter().find_map(|(_, e)| {
                let d = display(&e.url).to_lowercase();
                let rest = d.strip_prefix(&q_display)?;
                let cut = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                Some(format!("{q_display}{}", &rest[..cut]))
            })
        };
        // Keep the user's own letters and case; only append.
        let inline = inline.filter(|c| c.len() > q_display.len()).map(|c| format!("{}{}", typed.trim(), &c[q_display.len()..]));
        (inline, list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_most_visited_site() {
        let mut h = History::default();
        for _ in 0..5 {
            h.record("https://github.com/rust-lang/rust", "Rust");
        }
        h.record("https://gitlab.com/", "GitLab");
        let (inline, list) = h.suggest("git", 8);
        assert_eq!(inline.as_deref(), Some("github.com"));
        assert_eq!(list[0].url, "https://github.com/rust-lang/rust");
        assert_eq!(list.len(), 2);

        let (inline, _) = h.suggest("github.com/ru", 8);
        assert_eq!(inline.as_deref(), Some("github.com/rust-lang"));

        let (inline, list) = h.suggest("rust lang", 8);
        assert_eq!(inline, None);
        assert_eq!(list.len(), 1);
    }
}
