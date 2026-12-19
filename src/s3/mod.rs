//! S3 storage: buckets, and the objects in them as folders and files.
//!
//! Built on the `rust-s3` client, listing one page at a time. A store is the
//! app's connection; its secret key is in the Keychain.

pub mod filter;
pub mod info;
pub mod manage;
pub mod places;
pub mod preview;
pub mod share;
pub mod view;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};

use s3::creds::Credentials;
use s3::{Bucket, Region};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::db::SavedConnection;

/// How far an upload or download is; shared with the view that shows it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// Bytes to move, as far as known (a folder's grows as it is walked).
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

/// The error of a transfer the user stopped.
pub const CANCELLED: &str = "Cancelled";

impl Progress {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(CANCELLED.to_string())
        } else {
            Ok(())
        }
    }

    /// A stopped transfer fails somewhere inside the client; say why.
    fn explain(&self, error: String) -> String {
        if self.cancel.load(Ordering::Relaxed) {
            CANCELLED.to_string()
        } else {
            error
        }
    }
}

/// A file being read or written that counts its bytes, and fails once the
/// transfer is stopped.
struct Counted<T> {
    inner: T,
    progress: Arc<Progress>,
}

impl<T> Counted<T> {
    fn stopped(&self) -> Option<std::io::Error> {
        self.progress
            .cancel
            .load(Ordering::Relaxed)
            .then(|| std::io::Error::other(CANCELLED))
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Counted<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if let Some(stopped) = self.stopped() {
            return Poll::Ready(Err(stopped));
        }
        let before = buf.filled().len();
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &read {
            let n = (buf.filled().len() - before) as u64;
            self.progress.done.fetch_add(n, Ordering::Relaxed);
        }
        read
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Counted<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if let Some(stopped) = self.stopped() {
            return Poll::Ready(Err(stopped));
        }
        let written = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &written {
            self.progress.done.fetch_add(*n as u64, Ordering::Relaxed);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Objects listed per request.
pub(crate) const PAGE: usize = 1000;

/// A signed-in store.
pub struct Store {
    region: Region,
    credentials: Credentials,
    path_style: bool,
    /// The profile's bucket ("" = none chosen).
    pub default_bucket: String,
    /// Buckets the key may list (empty when listing them isn't allowed).
    pub buckets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// The whole key; a folder's ends with `/`.
    pub key: String,
    pub is_dir: bool,
    pub size: u64,
    /// As the server gives it (`2026-01-31T10:00:00.000Z`).
    pub modified: String,
}

pub struct Page {
    pub entries: Vec<Entry>,
    /// Where the next page starts, when there is more.
    pub next: Option<String>,
}

/// The folder a key (or a folder's prefix) is in: `a/b/c` and `a/b/c/` are
/// both in `a/b/`; a top-level one is in ``.
pub fn parent(prefix: &str) -> String {
    match prefix.trim_end_matches('/').rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => String::new(),
    }
}

/// The last part of a key, without a folder's trailing slash.
pub fn name_of(key: &str) -> &str {
    let key = key.trim_end_matches('/');
    key.rsplit('/').next().unwrap_or(key)
}

/// A key as `x-amz-copy-source` wants it: URL-encoded, slashes kept.
pub(crate) fn copy_source(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `a/name.png` as `a/name 2.png`; a folder `a/f/` as `a/f 2/`.
pub fn numbered(key: &str, n: usize) -> String {
    let dir = key.ends_with('/');
    let bare = key.trim_end_matches('/');
    let (folder, name) = match bare.rsplit_once('/') {
        Some((folder, name)) => (format!("{folder}/"), name),
        None => (String::new(), bare),
    };
    let numbered = match name.rsplit_once('.') {
        Some((stem, ext)) if !dir && !stem.is_empty() => format!("{stem} {n}.{ext}"),
        _ => format!("{name} {n}"),
    };
    format!("{folder}{numbered}{}", if dir { "/" } else { "" })
}

/// The type to give a new text file, by its name.
fn text_type(key: &str) -> &'static str {
    match key
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => "application/json",
        Some("yaml" | "yml") => "application/yaml",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("md" | "markdown") => "text/markdown",
        Some("xml") => "application/xml",
        Some("svg") => "image/svg+xml",
        _ => "text/plain; charset=utf-8",
    }
}

/// A bucket name S3 accepts: 3 to 63 lowercase letters, digits, dots and
/// hyphens, beginning and ending with a letter or digit.
pub fn bucket_name_ok(name: &str) -> Result<(), String> {
    let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let fits = (3..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && edge(name.chars().next())
        && edge(name.chars().last())
        && !name.contains("..");
    if fits {
        Ok(())
    } else {
        Err(
            "A bucket name is 3 to 63 lowercase letters, digits, dots or hyphens, \
             beginning and ending with a letter or digit."
                .into(),
        )
    }
}

/// What the user typed as a folder: no leading slash, one trailing slash
/// (none for the top).
pub fn as_prefix(typed: &str) -> String {
    let parts: Vec<&str> = typed.split('/').filter(|p| !p.trim().is_empty()).collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}/", parts.join("/"))
    }
}

pub(crate) fn ok(status: u16, what: &str) -> Result<(), String> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(match status {
            403 => format!("{what}: access denied (403)."),
            404 => format!("{what}: not found (404)."),
            _ => format!("{what}: the server answered {status}."),
        })
    }
}

/// Sign in: check the profile's bucket answers, and list the buckets the
/// key may see. Runs on the tokio runtime.
pub async fn connect(conn: SavedConnection, secret: String) -> Result<Store, String> {
    let profile = conn.s3.clone().ok_or("This profile has no S3 settings.")?;
    if secret.trim().is_empty() {
        return Err("Enter the secret access key.".to_string());
    }
    let credentials = Credentials::new(
        Some(conn.user.trim()),
        Some(secret.trim()),
        None,
        None,
        None,
    )
    .map_err(|e| e.to_string())?;
    let region = if profile.endpoint.trim().is_empty() {
        profile
            .region
            .trim()
            .parse::<Region>()
            .map_err(|e| format!("Region: {e}"))?
    } else {
        Region::Custom {
            region: profile.region.trim().to_string(),
            endpoint: profile.endpoint.trim().trim_end_matches('/').to_string(),
        }
    };
    let mut store = Store {
        region,
        credentials,
        path_style: profile.path_style,
        default_bucket: profile.bucket.trim().to_string(),
        buckets: Vec::new(),
    };
    let listed = Bucket::list_buckets(store.region.clone(), store.credentials.clone()).await;
    match listed {
        Ok(list) => {
            store.buckets = list.bucket_names().collect();
            store.buckets.sort();
        }
        // A key for one bucket often may not list them all.
        Err(e) if store.default_bucket.is_empty() => {
            return Err(format!(
                "Could not list the buckets ({e}). Enter a bucket in the profile."
            ));
        }
        Err(_) => {}
    }
    if !store.default_bucket.is_empty() {
        // Proof the key works there.
        store.list(&store.default_bucket, "", None).await?;
        if !store.buckets.contains(&store.default_bucket) {
            store.buckets.insert(0, store.default_bucket.clone());
        }
    }
    Ok(store)
}

impl Store {
    /// One line for "Test": what the key reached.
    pub fn summary(&self) -> String {
        match self.buckets.len() {
            1 => format!("bucket {}", self.buckets[0]),
            n => format!("{n} buckets"),
        }
    }

    fn bucket(&self, name: &str) -> Result<Box<Bucket>, String> {
        let bucket = Bucket::new(name, self.region.clone(), self.credentials.clone())
            .map_err(|e| e.to_string())?;
        Ok(if self.path_style {
            bucket.with_path_style()
        } else {
            bucket
        })
    }

    /// One page of a folder: its folders, then its files, by name.
    pub async fn list(
        &self,
        bucket: &str,
        prefix: &str,
        from: Option<String>,
    ) -> Result<Page, String> {
        let (page, status) = self
            .bucket(bucket)?
            .list_page(
                prefix.to_string(),
                Some("/".to_string()),
                from,
                None,
                Some(PAGE),
            )
            .await
            .map_err(|e| format!("Could not list {bucket}/{prefix}: {e}"))?;
        ok(status, &format!("Listing {bucket}/{prefix}"))?;
        let mut entries: Vec<Entry> = page
            .common_prefixes
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !name_of(&p.prefix).is_empty())
            .map(|p| Entry {
                name: name_of(&p.prefix).to_string(),
                key: p.prefix,
                is_dir: true,
                size: 0,
                modified: String::new(),
            })
            .collect();
        entries.extend(
            page.contents
                .into_iter()
                // (The folder's own marker object is not one of its files.)
                .filter(|o| o.key != prefix && !o.key.ends_with('/'))
                .map(|o| Entry {
                    name: name_of(&o.key).to_string(),
                    key: o.key,
                    is_dir: false,
                    size: o.size,
                    modified: o.last_modified,
                }),
        );
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(Page {
            entries,
            next: page.next_continuation_token.filter(|_| page.is_truncated),
        })
    }

    /// Every key under a prefix, with its size (folders are not listed
    /// apart).
    async fn keys_under(&self, bucket: &str, prefix: &str) -> Result<Vec<(String, u64)>, String> {
        let handle = self.bucket(bucket)?;
        let mut keys = Vec::new();
        let mut from = None;
        loop {
            let (page, status) = handle
                .list_page(prefix.to_string(), None, from, None, Some(PAGE))
                .await
                .map_err(|e| format!("Could not list {bucket}/{prefix}: {e}"))?;
            ok(status, &format!("Listing {bucket}/{prefix}"))?;
            keys.extend(page.contents.into_iter().map(|o| (o.key, o.size)));
            from = page.next_continuation_token.filter(|_| page.is_truncated);
            if from.is_none() {
                return Ok(keys);
            }
        }
    }

    /// Upload a file, or a folder with all in it, into `prefix`; under
    /// `name` when given, else the file's own name.
    pub async fn upload_as(
        &self,
        bucket: &str,
        local: &Path,
        prefix: &str,
        name: Option<&str>,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        let handle = self.bucket(bucket)?;
        let name = match name {
            Some(name) => name.to_string(),
            None => local
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .ok_or("That path has no name.")?,
        };
        // (path on disk, key)
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        let mut folders = vec![(local.to_path_buf(), format!("{prefix}{name}"))];
        while let Some((path, key)) = folders.pop() {
            let meta = tokio::fs::metadata(&path)
                .await
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if !meta.is_dir() {
                progress.total.fetch_add(meta.len(), Ordering::Relaxed);
                files.push((path, key));
                continue;
            }
            let mut dir = tokio::fs::read_dir(&path)
                .await
                .map_err(|e| format!("{}: {e}", path.display()))?;
            while let Some(entry) = dir.next_entry().await.map_err(|e| e.to_string())? {
                let child = entry.file_name().to_string_lossy().to_string();
                folders.push((entry.path(), format!("{key}/{child}")));
            }
        }
        for (path, key) in &files {
            progress.check()?;
            let file = tokio::fs::File::open(path)
                .await
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let mut file = Counted {
                inner: file,
                progress: progress.clone(),
            };
            let sent = handle
                .put_object_stream(&mut file, key)
                .await
                .map_err(|e| progress.explain(format!("Could not upload {key}: {e}")))?;
            ok(sent.status_code(), &format!("Uploading {key}"))?;
        }
        Ok(files.len())
    }

    /// Download an object to a file, or a folder's objects into a folder.
    /// Returns how many files came down.
    /// `size`: a single object's size, when known.
    pub async fn download(
        &self,
        bucket: &str,
        key: &str,
        size: u64,
        local: &Path,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        let handle = self.bucket(bucket)?;
        // (key, path on disk)
        let targets: Vec<(String, PathBuf)> = if key.ends_with('/') {
            self.keys_under(bucket, key)
                .await?
                .into_iter()
                .filter(|(k, _)| !k.ends_with('/'))
                .map(|(k, size)| {
                    progress.total.fetch_add(size, Ordering::Relaxed);
                    // Never outside the folder asked for.
                    let inside: PathBuf = k[key.len()..]
                        .split('/')
                        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
                        .collect();
                    (k, local.join(inside))
                })
                .collect()
        } else {
            progress.total.fetch_add(size, Ordering::Relaxed);
            vec![(key.to_string(), local.to_path_buf())]
        };
        for (key, path) in &targets {
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir)
                    .await
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            progress.check()?;
            let file = tokio::fs::File::create(path)
                .await
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let mut file = Counted {
                inner: file,
                progress: progress.clone(),
            };
            let got = handle
                .get_object_to_writer(key, &mut file)
                .await
                .map_err(|e| progress.explain(format!("Could not download {key}: {e}")))
                .and_then(|status| ok(status, &format!("Downloading {key}")));
            // (A half-written file is not left behind.)
            if let Err(e) = got {
                drop(file);
                let _ = tokio::fs::remove_file(path).await;
                return Err(e);
            }
        }
        Ok(targets.len())
    }

    /// Delete objects and folders (with everything under them), up to a
    /// thousand objects a request. Returns how many objects went.
    pub async fn delete_many(&self, bucket: &str, keys: &[String]) -> Result<usize, String> {
        let handle = self.bucket(bucket)?;
        let mut all: Vec<String> = Vec::new();
        for key in keys {
            if key.ends_with('/') {
                // (Its own marker, when it has one, is listed too.)
                all.extend(
                    self.keys_under(bucket, key)
                        .await?
                        .into_iter()
                        .map(|(k, _)| k),
                );
            } else {
                all.push(key.clone());
            }
        }
        // What is inside a folder before the folder itself (a store on
        // files, as the local one is, won't remove a folder with files).
        all.sort();
        all.dedup();
        all.reverse();
        let mut gone = 0;
        for chunk in all.chunks(1000) {
            let ids: Vec<s3::serde_types::ObjectIdentifier> = chunk
                .iter()
                .map(|k| s3::serde_types::ObjectIdentifier {
                    key: k.clone(),
                    version_id: None,
                })
                .collect();
            match handle.delete_objects(ids).await {
                Ok(result) => {
                    if let Some(e) = result.errors.first() {
                        return Err(format!("Could not delete {}: {}", e.key, e.message));
                    }
                    gone += chunk.len();
                }
                // A store without batch delete: one at a time.
                Err(_) => {
                    for key in chunk {
                        let done = handle
                            .delete_object(key)
                            .await
                            .map_err(|e| format!("Could not delete {key}: {e}"))?;
                        ok(done.status_code(), &format!("Deleting {key}"))?;
                        gone += 1;
                    }
                }
            }
        }
        Ok(gone)
    }

    /// A folder is an empty object whose key ends with `/`.
    pub async fn make_folder(&self, bucket: &str, key: &str) -> Result<(), String> {
        let made = self
            .bucket(bucket)?
            .put_object(key, &[])
            .await
            .map_err(|e| format!("Could not create {key}: {e}"))?;
        ok(made.status_code(), &format!("Creating {key}"))
    }

    /// The buckets the key may list, by name.
    pub async fn bucket_names(&self) -> Result<Vec<String>, String> {
        let listed = Bucket::list_buckets(self.region.clone(), self.credentials.clone())
            .await
            .map_err(|e| format!("Could not list the buckets: {e}"))?;
        let mut names: Vec<String> = listed.bucket_names().collect();
        names.sort();
        Ok(names)
    }

    /// Make a bucket (in the store's region).
    pub async fn create_bucket(&self, name: &str) -> Result<(), String> {
        bucket_name_ok(name)?;
        // The client names the region in the request for any endpoint but
        // Amazon's own us-east-1, and a store in us-east-1 refuses that:
        // there, a signed PUT with no body makes the bucket.
        let us_east =
            matches!(&self.region, Region::Custom { region, .. } if region == "us-east-1");
        if us_east {
            let url = self
                .bucket(name)?
                .presign_put("/", 300, None, None)
                .await
                .map_err(|e| format!("Could not create the bucket {name}: {e}"))?;
            let status = reqwest::Client::new()
                .put(url)
                .send()
                .await
                .map_err(|e| format!("Could not create the bucket {name}: {e}"))?
                .status()
                .as_u16();
            return match status {
                409 => Err(format!(
                    "A bucket named {name} exists already (perhaps someone else's)."
                )),
                _ => ok(status, &format!("Creating the bucket {name}")),
            };
        }
        let config = s3::BucketConfiguration::default();
        let (region, credentials) = (self.region.clone(), self.credentials.clone());
        let made = if self.path_style {
            Bucket::create_with_path_style(name, region, credentials, config).await
        } else {
            Bucket::create(name, region, credentials, config).await
        }
        .map_err(|e| format!("Could not create the bucket {name}: {e}"))?;
        ok(made.response_code, &format!("Creating the bucket {name}")).map_err(|e| {
            match made.response_code {
                409 => format!("A bucket named {name} exists already (perhaps someone else's)."),
                _ => e,
            }
        })
    }

    /// Delete a bucket, which must be empty.
    pub async fn delete_bucket(&self, name: &str) -> Result<(), String> {
        let status = self
            .bucket(name)?
            .delete()
            .await
            .map_err(|e| format!("Could not delete the bucket {name}: {e}"))?;
        match status {
            409 => Err(format!(
                "The bucket {name} isn't empty. Delete what is in it first."
            )),
            _ => ok(status, &format!("Deleting the bucket {name}")),
        }
    }

    /// The first `limit` bytes of an object (all of it when it is smaller),
    /// for a preview.
    pub async fn fetch(&self, bucket: &str, key: &str, limit: u64) -> Result<Vec<u8>, String> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let got = self
            .bucket(bucket)?
            .get_object_range(key, 0, Some(limit - 1))
            .await
            .map_err(|e| format!("Could not read {key}: {e}"))?;
        ok(got.status_code(), &format!("Reading {key}"))?;
        Ok(got.bytes().to_vec())
    }

    /// Files under `prefix` whose path below it contains `needle` (any
    /// case), at most `max` of them; stops early when `cancel` is set.
    /// Returns the hits and whether the walk was cut short.
    pub async fn search(
        &self,
        bucket: &str,
        prefix: &str,
        needle: &str,
        filters: filter::Filters,
        max: usize,
        cancel: Arc<AtomicBool>,
    ) -> Result<(Vec<Entry>, bool), String> {
        let handle = self.bucket(bucket)?;
        let needle = needle.to_lowercase();
        let now = chrono::Utc::now();
        let mut hits = Vec::new();
        let mut from = None;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok((hits, true));
            }
            let (page, status) = handle
                .list_page(prefix.to_string(), None, from, None, Some(PAGE))
                .await
                .map_err(|e| format!("Could not search {bucket}/{prefix}: {e}"))?;
            ok(status, &format!("Searching {bucket}/{prefix}"))?;
            for o in page.contents {
                let below = o.key.get(prefix.len()..).unwrap_or(&o.key);
                if o.key.ends_with('/') || !below.to_lowercase().contains(&needle) {
                    continue;
                }
                let hit = Entry {
                    name: below.to_string(),
                    key: o.key,
                    is_dir: false,
                    size: o.size,
                    modified: o.last_modified,
                };
                if filters.keep(&hit, now) {
                    hits.push(hit);
                }
                if hits.len() >= max {
                    return Ok((hits, true));
                }
            }
            from = page.next_continuation_token.filter(|_| page.is_truncated);
            if from.is_none() {
                return Ok((hits, false));
            }
        }
    }

    /// Whether something is at `key`: an object, or for a folder (`/` at
    /// the end) anything under it.
    pub async fn exists(&self, bucket: &str, key: &str) -> Result<bool, String> {
        let handle = self.bucket(bucket)?;
        if key.ends_with('/') {
            let (page, status) = handle
                .list_page(key.to_string(), Some("/".into()), None, None, Some(1))
                .await
                .map_err(|e| format!("Could not look at {key}: {e}"))?;
            ok(status, &format!("Looking at {key}"))?;
            return Ok(
                !page.contents.is_empty() || page.common_prefixes.is_some_and(|p| !p.is_empty())
            );
        }
        handle
            .object_exists(key)
            .await
            .map_err(|e| format!("Could not look at {key}: {e}"))
    }

    /// A key like `key` that nothing is at: `name 2.png`, `folder 2/`…
    pub async fn free_key(&self, bucket: &str, key: &str) -> Result<String, String> {
        if !self.exists(bucket, key).await? {
            return Ok(key.to_string());
        }
        for n in 2..1000 {
            let next = numbered(key, n);
            if !self.exists(bucket, &next).await? {
                return Ok(next);
            }
        }
        Err(format!("No free name like {key}."))
    }

    /// Copy an object, or a folder with everything under it, to `to`
    /// (in this bucket or another of the store). `size`: a single
    /// object's. Returns how many objects were copied. Within a bucket the
    /// store copies; between buckets each object comes down and goes up.
    pub async fn copy(
        &self,
        from_bucket: &str,
        from: &str,
        size: u64,
        to_bucket: &str,
        to: &str,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        let source = self.bucket(from_bucket)?;
        let target = self.bucket(to_bucket)?;
        let items: Vec<(String, String, u64)> = if from.ends_with('/') {
            let mut keys = self.keys_under(from_bucket, from).await?;
            if keys.is_empty() {
                // An empty folder known only by its marker.
                keys.push((from.to_string(), 0));
            }
            keys.into_iter()
                .map(|(k, size)| {
                    let below = k[from.len()..].to_string();
                    (k, format!("{to}{below}"), size)
                })
                .collect()
        } else {
            vec![(from.to_string(), to.to_string(), size)]
        };
        let total: u64 = items.iter().map(|(_, _, s)| s).sum();
        progress.total.fetch_add(total, Ordering::Relaxed);
        // (One of its own: copies run side by side, in one window or two.)
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "thumbi-s3-copy-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        for (from_key, to_key, size) in &items {
            progress.check()?;
            if from_key.ends_with('/') {
                // (A folder marker: nothing to carry.)
                target
                    .put_object(to_key, &[])
                    .await
                    .map_err(|e| format!("Could not create {to_key}: {e}"))
                    .and_then(|r| ok(r.status_code(), &format!("Creating {to_key}")))?;
            } else if from_bucket == to_bucket {
                let status = source
                    .copy_object_internal(copy_source(from_key), to_key)
                    .await
                    .map_err(|e| format!("Could not copy {from_key}: {e}"))?;
                ok(status, &format!("Copying {from_key}"))?;
            } else {
                let mut file = tokio::fs::File::create(&scratch)
                    .await
                    .map_err(|e| e.to_string())?;
                let got = source
                    .get_object_to_writer(from_key, &mut file)
                    .await
                    .map_err(|e| format!("Could not read {from_key}: {e}"))
                    .and_then(|status| ok(status, &format!("Reading {from_key}")));
                drop(file);
                let put = match got {
                    Ok(()) => {
                        let mut file = tokio::fs::File::open(&scratch)
                            .await
                            .map_err(|e| e.to_string())?;
                        target
                            .put_object_stream(&mut file, to_key)
                            .await
                            .map_err(|e| format!("Could not write {to_key}: {e}"))
                            .and_then(|r| ok(r.status_code(), &format!("Writing {to_key}")))
                    }
                    Err(e) => Err(e),
                };
                let _ = tokio::fs::remove_file(&scratch).await;
                put?;
            }
            progress.done.fetch_add(*size, Ordering::Relaxed);
        }
        Ok(items.len())
    }

    /// Move (copy, then delete the original) an object or a folder.
    pub async fn move_to(
        &self,
        from_bucket: &str,
        from: &str,
        size: u64,
        to_bucket: &str,
        to: &str,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        if from_bucket == to_bucket && from == to {
            return Ok(0);
        }
        if from_bucket == to_bucket && from.ends_with('/') && to.starts_with(from) {
            return Err("A folder can't go inside itself.".into());
        }
        let count = self
            .copy(from_bucket, from, size, to_bucket, to, progress)
            .await?;
        self.delete_many(from_bucket, &[from.to_string()])
            .await
            .map_err(|e| format!("Copied, but the original stays: {e}"))?;
        Ok(count)
    }

    /// Write a text file (new, or over what is there), keeping its type
    /// when it has one.
    pub async fn put_text(&self, bucket: &str, key: &str, text: &str) -> Result<(), String> {
        let handle = self.bucket(bucket)?;
        let kept = match handle.head_object(key).await {
            Ok((head, 200)) => head.content_type,
            _ => None,
        };
        let content_type = kept.unwrap_or_else(|| text_type(key).to_string());
        let put = handle
            .put_object_with_content_type(key, text.as_bytes(), &content_type)
            .await
            .map_err(|e| format!("Could not save {key}: {e}"))?;
        ok(put.status_code(), &format!("Saving {key}"))
    }

    /// Write bytes (a pasted image) as an object.
    pub async fn put_bytes(
        &self,
        bucket: &str,
        key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<(), String> {
        let put = self
            .bucket(bucket)?
            .put_object_with_content_type(key, bytes, content_type)
            .await
            .map_err(|e| format!("Could not upload {key}: {e}"))?;
        ok(put.status_code(), &format!("Uploading {key}"))
    }

    /// A link that downloads the object without the key, for `seconds`.
    pub async fn link(&self, bucket: &str, key: &str, seconds: u32) -> Result<String, String> {
        self.bucket(bucket)?
            .presign_get(key, seconds, None)
            .await
            .map_err(|e| format!("Could not make a link: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{as_prefix, name_of, parent};

    #[test]
    fn keep_both_numbers_the_name() {
        assert_eq!(super::numbered("a/logo.png", 2), "a/logo 2.png");
        assert_eq!(super::numbered("notes", 3), "notes 3");
        assert_eq!(super::numbered("a/b/", 2), "a/b 2/");
        assert_eq!(super::numbered(".env", 2), ".env 2");
        assert_eq!(super::copy_source("a b/ü+x.txt"), "a%20b/%C3%BC%2Bx.txt");
    }

    #[test]
    fn bucket_names_follow_the_s3_rules() {
        for good in ["abc", "my-bucket.2026", "a1b"] {
            assert!(super::bucket_name_ok(good).is_ok(), "{good}");
        }
        for bad in [
            "ab",
            "My-Bucket",
            "-abc",
            "abc-",
            "a..b",
            "with space",
            "a_b",
        ] {
            assert!(super::bucket_name_ok(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_split_into_folders_and_names() {
        assert_eq!(parent("a/b/c"), "a/b/");
        assert_eq!(parent("a/b/c/"), "a/b/");
        assert_eq!(parent("a/"), "");
        assert_eq!(parent(""), "");
        assert_eq!(name_of("a/b/c.txt"), "c.txt");
        assert_eq!(name_of("a/b/"), "b");
        assert_eq!(name_of("top"), "top");
        assert_eq!(as_prefix("/a//b/"), "a/b/");
        assert_eq!(as_prefix("a"), "a/");
        assert_eq!(as_prefix(" / "), "");
    }

    /// Against a real store: set `THUMBI_TEST_S3` to its endpoint and
    /// `THUMBI_TEST_S3_KEY` / `_SECRET` / `_BUCKET` (an empty test bucket).
    #[test]
    fn lists_uploads_downloads_and_deletes() {
        let var = |name: &str| std::env::var(name);
        let (Ok(endpoint), Ok(key), Ok(secret), Ok(bucket)) = (
            var("THUMBI_TEST_S3"),
            var("THUMBI_TEST_S3_KEY"),
            var("THUMBI_TEST_S3_SECRET"),
            var("THUMBI_TEST_S3_BUCKET"),
        ) else {
            return;
        };
        let mut conn = crate::db::dev_default();
        conn.engine = crate::engine::Engine::S3;
        conn.user = key;
        conn.s3 = Some(crate::db::S3Profile {
            region: "us-east-1".into(),
            endpoint,
            bucket: bucket.clone(),
            path_style: true,
        });
        let dir = std::env::temp_dir().join(format!("s3-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("up/sub")).unwrap();
        std::fs::write(dir.join("up/a.txt"), "alpha").unwrap();
        std::fs::write(dir.join("up/sub/b.txt"), "beta").unwrap();
        crate::db::runtime().block_on(async {
            let other = super::connect(conn.clone(), secret.clone()).await.unwrap();
            let store = super::connect(conn, secret).await.unwrap();
            assert!(store.buckets.contains(&bucket));
            let progress = std::sync::Arc::new(super::Progress::default());
            assert_eq!(
                store
                    .upload_as(&bucket, &dir.join("up"), "t/", None, &progress)
                    .await
                    .unwrap(),
                2
            );
            let moved = |p: &super::Progress| {
                (
                    p.done.load(std::sync::atomic::Ordering::Relaxed),
                    p.total.load(std::sync::atomic::Ordering::Relaxed),
                )
            };
            assert_eq!(moved(&progress), (9, 9));
            store.make_folder(&bucket, "t/empty/").await.unwrap();
            let page = store.list(&bucket, "t/", None).await.unwrap();
            let names: Vec<_> = page.entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["empty", "up"]);
            let page = store.list(&bucket, "t/up/", None).await.unwrap();
            let names: Vec<_> = page
                .entries
                .iter()
                .map(|e| (e.name.as_str(), e.is_dir, e.size))
                .collect();
            assert_eq!(names, [("sub", true, 0), ("a.txt", false, 5)]);
            assert_eq!(
                store
                    .download(&bucket, "t/up/", 0, &dir.join("down"), &progress)
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(moved(&progress), (18, 18));
            // A stopped transfer says so and leaves no file.
            progress
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let stopped = store
                .download(
                    &bucket,
                    "t/up/a.txt",
                    5,
                    &dir.join("stopped.txt"),
                    &progress,
                )
                .await;
            assert_eq!(stopped.unwrap_err(), super::CANCELLED);
            assert!(!dir.join("stopped.txt").exists());
            assert_eq!(
                std::fs::read_to_string(dir.join("down/sub/b.txt")).unwrap(),
                "beta"
            );
            assert!(
                store
                    .link(&bucket, "t/up/a.txt", 60)
                    .await
                    .unwrap()
                    .contains("X-Amz-Signature")
            );
            // A preview reads the start of a file.
            assert_eq!(store.fetch(&bucket, "t/up/a.txt", 3).await.unwrap(), b"alp");
            // Search finds a file in a folder below, by any case.
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (hits, cut) = store
                .search(&bucket, "t/", "B.TX", Default::default(), 10, stop)
                .await
                .unwrap();
            let found: Vec<_> = hits.iter().map(|e| e.name.as_str()).collect();
            assert_eq!((found, cut), (vec!["up/sub/b.txt"], false));
            // Rename: the file is under its new name only.
            store
                .move_to(
                    &bucket,
                    "t/up/a.txt",
                    5,
                    &bucket,
                    "t/up/c.txt",
                    &Default::default(),
                )
                .await
                .unwrap();
            let page = store.list(&bucket, "t/up/", None).await.unwrap();
            let names: Vec<_> = page.entries.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["sub", "c.txt"]);
            assert_eq!(
                store
                    .delete_many(&bucket, &["t/".to_string()])
                    .await
                    .unwrap(),
                3
            );
            // Details: headers changed in place, tags, usage, a ZIP's list.
            store
                .put_text(&bucket, "i/n.json", "{\"a\":1}")
                .await
                .unwrap();
            let info = store.info(&bucket, "i/n.json").await.unwrap();
            assert_eq!(info.content_type, "application/json");
            assert!(!info.etag.is_empty());
            let headers = super::info::Headers {
                content_type: "text/plain".into(),
                cache_control: "max-age=60".into(),
                content_disposition: String::new(),
            };
            let meta = vec![("owner".to_string(), "me".to_string())];
            store
                .set_headers(&bucket, "i/n.json", &headers, &meta)
                .await
                .unwrap();
            let info = store.info(&bucket, "i/n.json").await.unwrap();
            assert_eq!(
                (info.content_type.as_str(), info.cache_control.as_str()),
                ("text/plain", "max-age=60")
            );
            assert_eq!(info.metadata, meta);
            assert_eq!(
                store.fetch(&bucket, "i/n.json", 7).await.unwrap(),
                b"{\"a\":1}"
            );
            let tags = vec![("env".to_string(), "dev".to_string())];
            store.set_tags(&bucket, "i/n.json", &tags).await.unwrap();
            assert_eq!(
                store.info(&bucket, "i/n.json").await.unwrap().tags,
                Ok(tags)
            );
            store.set_tags(&bucket, "i/n.json", &[]).await.unwrap();
            assert_eq!(
                store.info(&bucket, "i/n.json").await.unwrap().tags,
                Ok(vec![])
            );
            let zip = dir.join("z");
            std::fs::create_dir_all(zip.join("in")).unwrap();
            std::fs::write(zip.join("in/x.txt"), "xyz").unwrap();
            if std::process::Command::new("zip")
                .current_dir(&zip)
                .args(["-qr", "t.zip", "in"])
                .status()
                .is_ok_and(|s| s.success())
            {
                store
                    .upload_as(&bucket, &zip.join("t.zip"), "i/", None, &Default::default())
                    .await
                    .unwrap();
                let size = std::fs::metadata(zip.join("t.zip")).unwrap().len();
                let (entries, _) = store.zip_entries(&bucket, "i/t.zip", size).await.unwrap();
                assert_eq!(entries[0].name, "in/x.txt");
                assert_eq!(entries[0].size, 3);
            }
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let usage = store.usage(&bucket, "i/", stop).await.unwrap();
            assert!(usage.objects >= 1 && usage.bytes >= 7);
            assert_eq!(
                usage.by_class.values().map(|c| c.0).sum::<u64>(),
                usage.objects
            );
            store
                .delete_many(&bucket, &["i/".to_string()])
                .await
                .unwrap();
            // Sharing: an upload link takes a PUT; snippet settings.
            assert_eq!(store.region_name(), "us-east-1");
            assert!(store.endpoint().starts_with("http://127.0.0.1"));
            let link = store.upload_link(&bucket, "s/put.txt", 300).await.unwrap();
            let put = reqwest::Client::new()
                .put(link)
                .body("put!")
                .send()
                .await
                .unwrap();
            assert!(put.status().is_success());
            assert_eq!(store.fetch(&bucket, "s/put.txt", 4).await.unwrap(), b"put!");
            // Sync: push what is new here, pull what is new there.
            let here = dir.join("sync");
            std::fs::create_dir_all(here.join("d")).unwrap();
            std::fs::write(here.join("d/mine.txt"), "mine").unwrap();
            let plan = super::share::plan_sync(
                &super::share::local_files(&here).unwrap(),
                &store.remote_files(&bucket, "s/").await.unwrap(),
            );
            assert_eq!(plan.push, [("d/mine.txt".to_string(), 4)]);
            assert_eq!(plan.pull, [("put.txt".to_string(), 4)]);
            let p = std::sync::Arc::new(super::Progress::default());
            store
                .push(&bucket, "s/", &here, &["d/mine.txt".into()], &p)
                .await
                .unwrap();
            store
                .pull(&bucket, "s/", &here, &plan.pull, &p)
                .await
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(here.join("put.txt")).unwrap(),
                "put!"
            );
            let again = super::share::plan_sync(
                &super::share::local_files(&here).unwrap(),
                &store.remote_files(&bucket, "s/").await.unwrap(),
            );
            assert!(again.push.is_empty() && again.pull.is_empty(), "{again:?}");
            // Between two stores: a folder comes across whole.
            assert_eq!(
                store
                    .copy_to_store(&bucket, "s/", 0, &other, &bucket, "s2/", &p)
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(
                other.fetch(&bucket, "s2/d/mine.txt", 4).await.unwrap(),
                b"mine"
            );
            store
                .delete_many(&bucket, &["s/".to_string(), "s2/".to_string()])
                .await
                .unwrap();
            // Bucket settings, in a bucket of their own.
            let set = format!("thumbi-set-{}", std::process::id());
            store.create_bucket(&set).await.unwrap();
            use super::manage::{CorsRule, RuleKind, Versioning, new_rule};
            assert_eq!(store.versioning(&set).await.unwrap(), Versioning::Off);
            if std::env::var("THUMBI_TEST_S3_VERSIONS").is_ok() {
                store.set_versioning(&set, true).await.unwrap();
                assert_eq!(store.versioning(&set).await.unwrap(), Versioning::Enabled);
                store.put_text(&set, "v.txt", "one").await.unwrap();
                store.put_text(&set, "v.txt", "two!").await.unwrap();
                let versions = store.versions(&set, "v.txt").await.unwrap();
                assert_eq!(versions.len(), 2, "{versions:?}");
                assert!(versions[0].latest && versions[0].size == 4);
                let old = versions[1].id.clone();
                let link = store.version_link(&set, "v.txt", &old).await.unwrap();
                let got = reqwest::get(link).await.unwrap().text().await.unwrap();
                assert_eq!(got, "one");
                store.restore_version(&set, "v.txt", &old).await.unwrap();
                assert_eq!(store.fetch(&set, "v.txt", 3).await.unwrap(), b"one");
                assert_eq!(store.versions(&set, "v.txt").await.unwrap().len(), 3);
                for v in store.versions(&set, "v.txt").await.unwrap() {
                    store.delete_version(&set, "v.txt", &v.id).await.unwrap();
                }
                assert!(store.versions(&set, "v.txt").await.unwrap().is_empty());
            }
            let rule = CorsRule {
                origins: vec!["https://app.example".into()],
                methods: vec!["GET".into(), "PUT".into()],
                headers: vec!["*".into()],
                expose: vec![],
                max_age: Some(600),
            };
            match store.set_cors(&set, std::slice::from_ref(&rule)).await {
                Ok(()) => {
                    assert_eq!(store.cors(&set).await.unwrap(), [rule]);
                    store.set_cors(&set, &[]).await.unwrap();
                    assert!(store.cors(&set).await.unwrap().is_empty());
                }
                Err(e) => eprintln!("no CORS on this store: {e}"),
            }
            match store
                .set_lifecycle(&set, vec![new_rule(RuleKind::DeleteAfter, 30, "logs/")])
                .await
            {
                Ok(()) => {
                    let rules = store.lifecycle(&set).await.unwrap();
                    assert_eq!(rules.len(), 1);
                    store.set_lifecycle(&set, vec![]).await.unwrap();
                }
                Err(e) => eprintln!("no lifecycle on this store: {e}"),
            }
            store.leave_unfinished(&set, "big.bin").await.unwrap();
            let left = store.unfinished(&set, "").await.unwrap();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].key, "big.bin");
            store.abort(&set, &left[0]).await.unwrap();
            assert!(store.unfinished(&set, "").await.unwrap().is_empty());
            store.delete_bucket(&set).await.unwrap();
            // Buckets: made, listed, refused while not empty, deleted.
            let extra = format!("thumbi-test-{}", std::process::id());
            store.create_bucket(&extra).await.unwrap();
            assert!(store.bucket_names().await.unwrap().contains(&extra));
            // Copy, move, keep both, text, batch delete; a key with a space.
            let p = std::sync::Arc::new(super::Progress::default());
            store
                .put_text(&bucket, "c/my notes.txt", "hello")
                .await
                .unwrap();
            store.put_text(&bucket, "c/sub/x.json", "{}").await.unwrap();
            assert!(store.exists(&bucket, "c/my notes.txt").await.unwrap());
            assert!(store.exists(&bucket, "c/").await.unwrap());
            assert!(!store.exists(&bucket, "nope/").await.unwrap());
            assert_eq!(
                store.free_key(&bucket, "c/my notes.txt").await.unwrap(),
                "c/my notes 2.txt"
            );
            assert_eq!(
                store
                    .copy(
                        &bucket,
                        "c/my notes.txt",
                        5,
                        &bucket,
                        "c/my notes 2.txt",
                        &p
                    )
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(
                store.fetch(&bucket, "c/my notes 2.txt", 5).await.unwrap(),
                b"hello"
            );
            // A folder into another bucket, then renamed (moved) there.
            assert_eq!(
                store
                    .copy(&bucket, "c/", 0, &extra, "c/", &p)
                    .await
                    .unwrap(),
                3
            );
            assert_eq!(
                store
                    .move_to(&extra, "c/", 0, &extra, "d/", &p)
                    .await
                    .unwrap(),
                3
            );
            assert!(!store.exists(&extra, "c/").await.unwrap());
            assert_eq!(store.fetch(&extra, "d/sub/x.json", 2).await.unwrap(), b"{}");
            assert!(
                store
                    .move_to(&extra, "d/", 0, &extra, "d/sub/d/", &p)
                    .await
                    .is_err()
            );
            assert_eq!(
                store
                    .delete_many(&extra, &["d/".to_string()])
                    .await
                    .unwrap(),
                3
            );
            store
                .delete_many(&bucket, &["c/".to_string()])
                .await
                .unwrap();
            store.make_folder(&extra, "keep/").await.unwrap();
            let refused = store.delete_bucket(&extra).await.unwrap_err();
            assert!(refused.contains("isn't empty"), "{refused}");
            store
                .delete_many(&extra, &["keep/".to_string()])
                .await
                .unwrap();
            store.delete_bucket(&extra).await.unwrap();
            assert!(!store.bucket_names().await.unwrap().contains(&extra));
            assert!(
                store
                    .list(&bucket, "t/", None)
                    .await
                    .unwrap()
                    .entries
                    .is_empty()
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
