//! Folders to come back to, per connection: bookmarks, and the ones
//! opened lately. Kept in `s3-places.json` beside the connections.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Recent folders kept, at most.
const RECENT_MAX: usize = 12;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub bucket: String,
    /// "" = the bucket's top; else ends with `/`.
    pub prefix: String,
}

impl Place {
    /// `bucket/folder/sub`.
    pub fn label(&self) -> String {
        format!("{}/{}", self.bucket, self.prefix.trim_end_matches('/'))
            .trim_end_matches('/')
            .to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Places {
    #[serde(default)]
    pub bookmarks: Vec<Place>,
    #[serde(default)]
    pub recent: Vec<Place>,
}

impl Places {
    /// Opened: first in the recent list (once).
    pub fn visited(&mut self, place: Place) {
        self.recent.retain(|p| *p != place);
        self.recent.insert(0, place);
        self.recent.truncate(RECENT_MAX);
    }

    pub fn is_bookmarked(&self, place: &Place) -> bool {
        self.bookmarks.contains(place)
    }

    /// Bookmark it, or take the bookmark away. Returns whether it is now
    /// bookmarked.
    pub fn toggle(&mut self, place: Place) -> bool {
        if let Some(i) = self.bookmarks.iter().position(|p| *p == place) {
            self.bookmarks.remove(i);
            false
        } else {
            self.bookmarks.push(place);
            true
        }
    }
}

fn path() -> std::path::PathBuf {
    crate::db::app_dir().join("s3-places.json")
}

fn load_all() -> BTreeMap<String, Places> {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The places of the connection named `connection`.
pub fn load(connection: &str) -> Places {
    load_all().remove(connection).unwrap_or_default()
}

pub fn save(connection: &str, places: &Places) {
    let mut all = load_all();
    all.insert(connection.to_string(), places.clone());
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = crate::db::write_atomic(&path(), &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(bucket: &str, prefix: &str) -> Place {
        Place {
            bucket: bucket.into(),
            prefix: prefix.into(),
        }
    }

    #[test]
    fn recent_folders_come_first_once() {
        let mut p = Places::default();
        p.visited(at("a", ""));
        p.visited(at("a", "x/"));
        p.visited(at("a", ""));
        assert_eq!(p.recent, [at("a", ""), at("a", "x/")]);
        for i in 0..20 {
            p.visited(at("b", &format!("{i}/")));
        }
        assert_eq!(p.recent.len(), RECENT_MAX);
        assert!(p.toggle(at("a", "x/")));
        assert!(p.is_bookmarked(&at("a", "x/")));
        assert!(!p.toggle(at("a", "x/")));
        assert_eq!(at("logs", "2026/01/").label(), "logs/2026/01");
        assert_eq!(at("logs", "").label(), "logs");
    }
}
