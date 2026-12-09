//! What is known about an object beyond its name and size (its headers,
//! storage class and tags), changing those, how much a folder or bucket
//! holds, and what is inside a ZIP file read without downloading it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{PAGE, Store, copy_source, ok};

/// An object's details.
#[derive(Clone, Debug)]
pub struct Info {
    pub content_type: String,
    pub cache_control: String,
    pub content_disposition: String,
    pub content_encoding: String,
    pub etag: String,
    pub storage_class: String,
    pub encryption: String,
    pub version_id: String,
    /// `x-amz-meta-*`, by name.
    pub metadata: Vec<(String, String)>,
    /// Tags, or why they could not be read (some stores have none).
    pub tags: Result<Vec<(String, String)>, String>,
}

/// The headers that can be changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Headers {
    pub content_type: String,
    pub cache_control: String,
    pub content_disposition: String,
}

/// How much is under a prefix.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub objects: u64,
    pub bytes: u64,
    /// By storage class: (objects, bytes).
    pub by_class: BTreeMap<String, (u64, u64)>,
    /// Stopped before the end.
    pub cut: bool,
}

/// A file inside a ZIP.
#[derive(Clone, Debug, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    pub size: u64,
    pub packed: u64,
    /// `2026-01-31 10:00`.
    pub modified: String,
}

/// The ZIP's table of contents is read only up to this size.
const ZIP_DIR_MAX: u64 = 16 * 1024 * 1024;
/// Entries listed, at most.
pub const ZIP_ENTRIES_MAX: usize = 5000;

impl Store {
    pub async fn info(&self, bucket: &str, key: &str) -> Result<Info, String> {
        let handle = self.bucket(bucket)?;
        let (head, status) = handle
            .head_object(key)
            .await
            .map_err(|e| format!("Could not read {key}: {e}"))?;
        ok(status, &format!("Reading {key}"))?;
        // The storage class comes with a listing, not a HEAD.
        let storage_class = match handle
            .list_page(key.to_string(), None, None, None, Some(1))
            .await
        {
            Ok((page, _)) => page
                .contents
                .into_iter()
                .find(|o| o.key == key)
                .and_then(|o| o.storage_class),
            Err(_) => None,
        };
        let tags = match handle.get_object_tagging(key).await {
            Ok((tags, 200)) => Ok(tags.into_iter().map(|t| (t.key(), t.value())).collect()),
            Ok((_, status)) => Err(format!("The store answered {status} for tags.")),
            Err(e) => Err(format!("No tags here: {e}")),
        };
        let mut metadata: Vec<(String, String)> =
            head.metadata.unwrap_or_default().into_iter().collect();
        metadata.sort();
        Ok(Info {
            content_type: head.content_type.unwrap_or_default(),
            cache_control: head.cache_control.unwrap_or_default(),
            content_disposition: head.content_disposition.unwrap_or_default(),
            content_encoding: head.content_encoding.unwrap_or_default(),
            etag: head.e_tag.unwrap_or_default().trim_matches('"').to_string(),
            storage_class: storage_class.unwrap_or_else(|| "STANDARD".into()),
            encryption: head.server_side_encryption.unwrap_or_default(),
            version_id: head.version_id.unwrap_or_default(),
            metadata,
            tags,
        })
    }

    /// Change the headers: the object is copied onto itself with new ones
    /// (its own metadata kept; tags stay with it).
    pub async fn set_headers(
        &self,
        bucket: &str,
        key: &str,
        headers: &Headers,
        metadata: &[(String, String)],
    ) -> Result<(), String> {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let handle = self.bucket(bucket)?;
        let value =
            |v: &str| HeaderValue::from_str(v).map_err(|_| format!("“{v}” can't be a header."));
        let mut map = HeaderMap::new();
        map.insert(
            "x-amz-copy-source",
            value(&format!("/{bucket}/{}", copy_source(key)))?,
        );
        map.insert("x-amz-metadata-directive", value("REPLACE")?);
        for (name, v) in [
            ("content-type", &headers.content_type),
            ("cache-control", &headers.cache_control),
            ("content-disposition", &headers.content_disposition),
        ] {
            if !v.trim().is_empty() {
                map.insert(name, value(v.trim())?);
            }
        }
        for (name, v) in metadata {
            let name = HeaderName::from_bytes(format!("x-amz-meta-{name}").as_bytes())
                .map_err(|_| format!("“{name}” can't be a metadata name."))?;
            map.insert(name, value(v)?);
        }
        let url = handle
            .presign_put(key, 300, Some(map.clone()), None)
            .await
            .map_err(|e| format!("Could not change {key}: {e}"))?;
        let answer = reqwest::Client::new()
            .put(url)
            .headers(map)
            .send()
            .await
            .map_err(|e| format!("Could not change {key}: {e}"))?;
        let status = answer.status().as_u16();
        let body = answer.text().await.unwrap_or_default();
        // A copy can answer 200 with an error inside.
        if body.contains("<Error>") {
            let why = between(&body, "<Message>", "</Message>").unwrap_or("the store refused");
            return Err(format!("Could not change {key}: {why}."));
        }
        ok(status, &format!("Changing {key}"))
    }

    /// Replace the object's tags (none: all removed).
    pub async fn set_tags(
        &self,
        bucket: &str,
        key: &str,
        tags: &[(String, String)],
    ) -> Result<(), String> {
        let handle = self.bucket(bucket)?;
        let status = if tags.is_empty() {
            handle
                .delete_object_tagging(key)
                .await
                .map_err(|e| format!("Could not remove the tags: {e}"))?
                .status_code()
        } else {
            handle
                .put_object_tagging(key, tags)
                .await
                .map_err(|e| format!("Could not save the tags: {e}"))?
                .status_code()
        };
        ok(status, "Saving the tags")
    }

    /// Count everything under `prefix` ("" = the bucket). Stops when
    /// `cancel` is set.
    pub async fn usage(
        &self,
        bucket: &str,
        prefix: &str,
        cancel: Arc<AtomicBool>,
    ) -> Result<Usage, String> {
        let handle = self.bucket(bucket)?;
        let mut usage = Usage::default();
        let mut from = None;
        loop {
            if cancel.load(Ordering::Relaxed) {
                usage.cut = true;
                return Ok(usage);
            }
            let (page, status) = handle
                .list_page(prefix.to_string(), None, from, None, Some(PAGE))
                .await
                .map_err(|e| format!("Could not list {bucket}/{prefix}: {e}"))?;
            ok(status, &format!("Listing {bucket}/{prefix}"))?;
            for o in page.contents {
                // (Folder markers hold nothing.)
                if o.key.ends_with('/') && o.size == 0 {
                    continue;
                }
                usage.objects += 1;
                usage.bytes += o.size;
                let class = o.storage_class.unwrap_or_else(|| "STANDARD".into());
                let slot = usage.by_class.entry(class).or_default();
                slot.0 += 1;
                slot.1 += o.size;
            }
            from = page.next_continuation_token.filter(|_| page.is_truncated);
            if from.is_none() {
                return Ok(usage);
            }
        }
    }

    /// What is inside a ZIP of `size` bytes, from its table of contents
    /// (read with two or three small range requests). Also says whether
    /// the list was cut at [`ZIP_ENTRIES_MAX`].
    pub async fn zip_entries(
        &self,
        bucket: &str,
        key: &str,
        size: u64,
    ) -> Result<(Vec<ZipEntry>, bool), String> {
        let read = |from: u64, len: u64| async move {
            let got = self
                .bucket(bucket)?
                .get_object_range(key, from, Some(from + len - 1))
                .await
                .map_err(|e| format!("Could not read {key}: {e}"))?;
            ok(got.status_code(), &format!("Reading {key}"))?;
            Ok::<_, String>(got.bytes().to_vec())
        };
        if size < 22 {
            return Err("This is not a ZIP file.".into());
        }
        let tail_len = size.min(65_557);
        let tail = read(size - tail_len, tail_len).await?;
        let dir = match end_of_directory(&tail)? {
            Directory::Found { offset, size: len } => (offset, len),
            Directory::Zip64(at) => {
                let record = read(at, 56).await?;
                zip64_directory(&record)?
            }
        };
        let (offset, len) = dir;
        if len > ZIP_DIR_MAX {
            return Err("This ZIP lists too many files to show here.".into());
        }
        if offset + len > size || len == 0 {
            return Ok((Vec::new(), false));
        }
        let bytes = read(offset, len).await?;
        Ok(central_directory(&bytes))
    }
}

/// The text between `start` and `end` in `s`.
fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = s.find(start)? + start.len();
    let to = s[from..].find(end)? + from;
    Some(&s[from..to])
}

fn u16_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 2)
        .map(|x| u16::from_le_bytes([x[0], x[1]]) as u64)
}

fn u32_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 4)
        .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as u64)
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8)
        .map(|x| u64::from_le_bytes(x.try_into().unwrap_or_default()))
}

#[derive(Debug, PartialEq)]
enum Directory {
    Found {
        offset: u64,
        size: u64,
    },
    /// The ZIP64 end record is at this offset.
    Zip64(u64),
}

/// Find the table of contents from the end of the file (`tail`).
fn end_of_directory(tail: &[u8]) -> Result<Directory, String> {
    let at = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("This is not a ZIP file.")?;
    let size = u32_at(tail, at + 12).ok_or("Broken ZIP.")?;
    let offset = u32_at(tail, at + 16).ok_or("Broken ZIP.")?;
    if (size == 0xFFFF_FFFF || offset == 0xFFFF_FFFF) && at >= 20 {
        let locator = at - 20;
        if tail[locator..locator + 4] == [0x50, 0x4b, 0x06, 0x07] {
            return Ok(Directory::Zip64(
                u64_at(tail, locator + 8).ok_or("Broken ZIP.")?,
            ));
        }
    }
    Ok(Directory::Found { offset, size })
}

/// The ZIP64 end record: (offset, size) of the table of contents.
fn zip64_directory(record: &[u8]) -> Result<(u64, u64), String> {
    if record.get(..4) != Some(&[0x50, 0x4b, 0x06, 0x06]) {
        return Err("Broken ZIP.".into());
    }
    let size = u64_at(record, 40).ok_or("Broken ZIP.")?;
    let offset = u64_at(record, 48).ok_or("Broken ZIP.")?;
    Ok((offset, size))
}

/// MS-DOS date and time as `2026-01-31 10:00`.
fn dos_time(date: u64, time: u64) -> String {
    let (y, m, d) = (1980 + (date >> 9), (date >> 5) & 15, date & 31);
    let (h, min) = (time >> 11, (time >> 5) & 63);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}")
}

/// The entries of a table of contents (folders left out).
fn central_directory(b: &[u8]) -> (Vec<ZipEntry>, bool) {
    let mut out = Vec::new();
    let mut at = 0;
    while b.get(at..at + 4) == Some(&[0x50, 0x4b, 0x01, 0x02]) {
        if out.len() >= ZIP_ENTRIES_MAX {
            return (out, true);
        }
        let field = |off: usize| u16_at(b, at + off).unwrap_or(0) as usize;
        let (name_len, extra_len, note_len) = (field(28), field(30), field(32));
        let mut packed = u32_at(b, at + 20).unwrap_or(0);
        let mut size = u32_at(b, at + 24).unwrap_or(0);
        let time = u16_at(b, at + 12).unwrap_or(0);
        let date = u16_at(b, at + 14).unwrap_or(0);
        let name_at = at + 46;
        let Some(name) = b.get(name_at..name_at + name_len) else {
            break;
        };
        let name = String::from_utf8_lossy(name).to_string();
        // ZIP64: the real sizes are in an extra field.
        let extra = b
            .get(name_at + name_len..name_at + name_len + extra_len)
            .unwrap_or(&[]);
        let mut e = 0;
        while e + 4 <= extra.len() {
            let id = u16_at(extra, e).unwrap_or(0);
            let len = u16_at(extra, e + 2).unwrap_or(0) as usize;
            if id == 1 {
                let mut p = e + 4;
                if size == 0xFFFF_FFFF {
                    size = u64_at(extra, p).unwrap_or(size);
                    p += 8;
                }
                if packed == 0xFFFF_FFFF {
                    packed = u64_at(extra, p).unwrap_or(packed);
                }
            }
            e += 4 + len;
        }
        if !name.ends_with('/') {
            out.push(ZipEntry {
                name,
                size,
                packed,
                modified: dos_time(date, time),
            });
        }
        at = name_at + name_len + extra_len + note_len;
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_table_of_contents_reads() {
        // Made with `zip`, which every Mac has.
        let dir = std::env::temp_dir().join(format!("thumbi-zip-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in/sub")).unwrap();
        std::fs::write(dir.join("in/a.txt"), "alpha alpha alpha").unwrap();
        std::fs::write(dir.join("in/sub/b.txt"), "beta").unwrap();
        let made = std::process::Command::new("zip")
            .current_dir(&dir)
            .args(["-qr", "t.zip", "in"])
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("no zip command; skipped");
            return;
        }
        let bytes = std::fs::read(dir.join("t.zip")).unwrap();
        let tail = &bytes[bytes.len().saturating_sub(65_557)..];
        let Directory::Found { offset, size } = end_of_directory(tail).unwrap() else {
            panic!("not zip64");
        };
        let (entries, cut) = central_directory(&bytes[offset as usize..(offset + size) as usize]);
        let mut names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.size)).collect();
        names.sort();
        assert_eq!(names, [("in/a.txt", 17), ("in/sub/b.txt", 4)]);
        assert!(!cut);
        assert_eq!(entries[0].modified.len(), 16);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(end_of_directory(b"not a zip at all, just words....").is_err());
    }

    #[test]
    fn dos_times_read() {
        // 2026-01-31 10:05
        let date = ((2026 - 1980) << 9) | (1 << 5) | 31;
        let time = (10 << 11) | (5 << 5);
        assert_eq!(dos_time(date, time), "2026-01-31 10:05");
        assert_eq!(
            between(
                "<Error><Message>No</Message></Error>",
                "<Message>",
                "</Message>"
            ),
            Some("No")
        );
    }
}
