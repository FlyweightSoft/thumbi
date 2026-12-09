//! Filters on what a folder or a search shows: kind, size, age.

use super::Entry;
use super::preview::{self, Kind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TypeFilter {
    #[default]
    Any,
    Folders,
    Images,
    Pdfs,
    Text,
    Archives,
    Media,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeFilter {
    #[default]
    Any,
    Under1M,
    From1To100M,
    Over100M,
    Over1G,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgeFilter {
    #[default]
    Any,
    Today,
    Week,
    Month,
    OlderMonth,
    OlderYear,
}

pub const TYPES: [(TypeFilter, &str); 7] = [
    (TypeFilter::Any, "Any Kind"),
    (TypeFilter::Folders, "Folders"),
    (TypeFilter::Images, "Images"),
    (TypeFilter::Pdfs, "PDFs"),
    (TypeFilter::Text, "Text and Code"),
    (TypeFilter::Archives, "Archives"),
    (TypeFilter::Media, "Audio and Video"),
];

pub const SIZES: [(SizeFilter, &str); 5] = [
    (SizeFilter::Any, "Any Size"),
    (SizeFilter::Under1M, "Under 1 MB"),
    (SizeFilter::From1To100M, "1 MB to 100 MB"),
    (SizeFilter::Over100M, "Over 100 MB"),
    (SizeFilter::Over1G, "Over 1 GB"),
];

pub const AGES: [(AgeFilter, &str); 6] = [
    (AgeFilter::Any, "Any Time"),
    (AgeFilter::Today, "Today"),
    (AgeFilter::Week, "Last 7 Days"),
    (AgeFilter::Month, "Last 30 Days"),
    (AgeFilter::OlderMonth, "Older Than 30 Days"),
    (AgeFilter::OlderYear, "Older Than a Year"),
];

const MB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub kind: TypeFilter,
    pub size: SizeFilter,
    pub age: AgeFilter,
}

impl Filters {
    /// How many are set.
    pub fn count(&self) -> usize {
        [
            self.kind != TypeFilter::Any,
            self.size != SizeFilter::Any,
            self.age != AgeFilter::Any,
        ]
        .iter()
        .filter(|on| **on)
        .count()
    }

    pub fn active(&self) -> bool {
        self.count() > 0
    }

    /// The filters in words: `Images · Over 100 MB`.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.kind != TypeFilter::Any {
            parts.push(label(&TYPES, self.kind));
        }
        if self.size != SizeFilter::Any {
            parts.push(label(&SIZES, self.size));
        }
        if self.age != AgeFilter::Any {
            parts.push(label(&AGES, self.age));
        }
        parts.join(" · ")
    }

    /// Whether `e` passes, `now` being the time (as the store writes it).
    /// Folders have no size or date: any filter but Folders hides them.
    pub fn keep(&self, e: &Entry, now: chrono::DateTime<chrono::Utc>) -> bool {
        if !self.active() {
            return true;
        }
        if e.is_dir {
            return self.kind == TypeFilter::Folders
                && self.size == SizeFilter::Any
                && self.age == AgeFilter::Any;
        }
        let kind = preview::kind_of(&e.name);
        let kind_ok = match self.kind {
            TypeFilter::Any => true,
            TypeFilter::Folders => false,
            TypeFilter::Images => matches!(kind, Kind::Image(_)),
            TypeFilter::Pdfs => kind == Kind::Pdf,
            TypeFilter::Text => matches!(kind, Kind::Text(_)),
            TypeFilter::Archives => matches!(kind, Kind::Archive | Kind::Zip),
            TypeFilter::Media => matches!(kind, Kind::Audio | Kind::Video),
        };
        let size_ok = match self.size {
            SizeFilter::Any => true,
            SizeFilter::Under1M => e.size < MB,
            SizeFilter::From1To100M => (MB..=100 * MB).contains(&e.size),
            SizeFilter::Over100M => e.size > 100 * MB,
            SizeFilter::Over1G => e.size > 1024 * MB,
        };
        let since = |days: i64| {
            (now - chrono::Duration::days(days))
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string()
        };
        // (ISO dates compare as text.)
        let m = e.modified.as_str();
        let age_ok = match self.age {
            AgeFilter::Any => true,
            AgeFilter::Today => m >= now.format("%Y-%m-%d").to_string().as_str(),
            AgeFilter::Week => m >= since(7).as_str(),
            AgeFilter::Month => m >= since(30).as_str(),
            AgeFilter::OlderMonth => m < since(30).as_str(),
            AgeFilter::OlderYear => m < since(365).as_str(),
        };
        kind_ok && size_ok && age_ok
    }
}

fn label<T: PartialEq + Copy>(list: &[(T, &'static str)], value: T) -> &'static str {
    list.iter()
        .find(|(v, _)| *v == value)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64, modified: &str) -> Entry {
        Entry {
            name: name.into(),
            key: name.into(),
            is_dir: false,
            size,
            modified: modified.into(),
        }
    }

    #[test]
    fn filters_pick_by_kind_size_and_age() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-09T12:00:00Z")
            .unwrap()
            .to_utc();
        let old = file("a.png", 200 * MB, "2025-01-01T00:00:00.000Z");
        let new = file("b.txt", 10, "2026-12-09T08:00:00.000Z");
        let folder = Entry {
            is_dir: true,
            ..file("f", 0, "")
        };
        let f = Filters {
            kind: TypeFilter::Images,
            ..Default::default()
        };
        assert!(f.keep(&old, now) && !f.keep(&new, now) && !f.keep(&folder, now));
        let f = Filters {
            age: AgeFilter::OlderYear,
            ..Default::default()
        };
        assert!(f.keep(&old, now) && !f.keep(&new, now));
        let f = Filters {
            age: AgeFilter::Today,
            size: SizeFilter::Under1M,
            ..Default::default()
        };
        assert!(!f.keep(&old, now) && f.keep(&new, now));
        assert_eq!(f.summary(), "Under 1 MB · Today");
        let f = Filters {
            kind: TypeFilter::Folders,
            ..Default::default()
        };
        assert!(f.keep(&folder, now) && !f.keep(&new, now));
        assert!(Filters::default().keep(&folder, now));
    }
}
