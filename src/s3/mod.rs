//! S3 storage: buckets, and the objects in them as folders and files.
//!
//! Built on the `rust-s3` client, listing one page at a time. A store is the
//! app's connection; its secret key is in the Keychain.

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
const PAGE: usize = 1000;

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

fn ok(status: u16, what: &str) -> Result<(), String> {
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

    /// Upload a file, or a folder with everything in it, into `prefix`.
    /// Returns how many files went up.
    pub async fn upload(
        &self,
        bucket: &str,
        local: &Path,
        prefix: &str,
        progress: &Arc<Progress>,
    ) -> Result<usize, String> {
        let handle = self.bucket(bucket)?;
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .ok_or("That path has no name.")?;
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

    /// Delete an object, or a folder with everything under it. Returns how
    /// many objects were deleted.
    pub async fn delete(&self, bucket: &str, key: &str) -> Result<usize, String> {
        let handle = self.bucket(bucket)?;
        let keys: Vec<String> = if key.ends_with('/') {
            self.keys_under(bucket, key)
                .await?
                .into_iter()
                .map(|(key, _)| key)
                .collect()
        } else {
            vec![key.to_string()]
        };
        for key in &keys {
            let done = handle
                .delete_object(key)
                .await
                .map_err(|e| format!("Could not delete {key}: {e}"))?;
            ok(done.status_code(), &format!("Deleting {key}"))?;
        }
        Ok(keys.len())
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
            let store = super::connect(conn, secret).await.unwrap();
            assert!(store.buckets.contains(&bucket));
            let progress = std::sync::Arc::new(super::Progress::default());
            assert_eq!(
                store
                    .upload(&bucket, &dir.join("up"), "t/", &progress)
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
            assert_eq!(store.delete(&bucket, "t/").await.unwrap(), 3);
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
