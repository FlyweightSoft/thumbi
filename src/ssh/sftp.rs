//! Files on a server over SFTP: listing, the usual file operations, and
//! uploads / downloads that report their progress and can be cancelled.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileAttributes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::Session;

/// One name in a remote folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// A folder (or a link to one).
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: Option<i64>,
    /// Permission bits (`0o755`).
    pub mode: Option<u32>,
}

/// How far a transfer is; shared with the view that shows it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// Bytes known so far (a folder's total grows as it is walked).
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    fn cancelled(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(CANCELLED.to_string())
        } else {
            Ok(())
        }
    }
}

/// The error of a transfer the user stopped.
pub const CANCELLED: &str = "Cancelled";

/// Bytes moved per read.
const CHUNK: usize = 256 * 1024;

/// How the files are reached.
enum Via {
    Sftp(SftpSession),
    /// No SFTP on the server: shell commands and `scp` instead.
    Scp(super::scp::Remote),
}

pub struct Sftp {
    via: Via,
    /// Transfers running at once.
    gate: tokio::sync::Semaphore,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `dir/name` on the server.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The folder a path is in (`/` is its own parent).
pub fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => trimmed[..i].to_string(),
    }
}

/// `rwxr-xr-x` for permission bits.
pub fn mode_text(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let bits = mode >> shift & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

impl Sftp {
    /// Start the server's SFTP subsystem on a signed-in connection; a
    /// server that refuses it is reached with shell commands and `scp`.
    pub async fn open(session: &Arc<Session>) -> Result<Sftp, String> {
        let mut channel = session
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("Can't open a file channel: {e}"))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| format!("Can't ask for SFTP: {e}"))?;
        let accepted = loop {
            match channel.wait().await {
                Some(russh::ChannelMsg::Success) => break true,
                Some(russh::ChannelMsg::Failure | russh::ChannelMsg::Close) | None => break false,
                Some(_) => {}
            }
        };
        let via = if accepted {
            let fs = SftpSession::new(channel.into_stream())
                .await
                .map_err(|e| format!("SFTP didn't start: {e}"))?;
            Via::Sftp(fs)
        } else {
            Via::Scp(super::scp::Remote::new(session.clone()))
        };
        Ok(Sftp {
            via,
            gate: tokio::sync::Semaphore::new(3),
        })
    }

    /// Files reached without SFTP (shell commands and `scp`).
    pub fn over_scp(&self) -> bool {
        matches!(self.via, Via::Scp(_))
    }

    /// The SFTP session, for the recursive transfer helpers (only called
    /// once the SCP case has been handled).
    fn fs(&self) -> Result<&SftpSession, String> {
        match &self.via {
            Via::Sftp(fs) => Ok(fs),
            Via::Scp(_) => Err("The server has no SFTP.".to_string()),
        }
    }

    /// The folder a session starts in, as an absolute path.
    pub async fn home(&self) -> Result<String, String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.home().await,
        };
        Ok(fs.canonicalize(".").await.map_err(err)?.to_string())
    }

    /// An absolute path for what the user typed (`~`, `..`, relative).
    pub async fn resolve(&self, path: &str) -> Result<String, String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.resolve(path).await,
        };
        let path = match path.trim() {
            "" | "~" => ".".to_string(),
            p => match p.strip_prefix("~/") {
                Some(rest) => rest.to_string(),
                None => p.to_string(),
            },
        };
        Ok(fs.canonicalize(path).await.map_err(err)?.to_string())
    }

    pub async fn list(&self, dir: &str) -> Result<Vec<Entry>, String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.list(dir).await,
        };
        let mut out = Vec::new();
        for item in fs.read_dir(dir).await.map_err(err)? {
            let name = item.file_name().to_string();
            if name == "." || name == ".." {
                continue;
            }
            let meta: FileAttributes = item.metadata();
            let is_link = meta.is_symlink();
            // A link shows as what it points to.
            let is_dir = if is_link {
                fs.metadata(join(dir, &name))
                    .await
                    .is_ok_and(|m| m.is_dir())
            } else {
                meta.is_dir()
            };
            out.push(Entry {
                name,
                is_dir,
                is_link,
                size: meta.size.unwrap_or(0),
                modified: meta.mtime.map(i64::from),
                mode: meta.permissions.map(|p| p & 0o7777),
            });
        }
        Ok(out)
    }

    pub async fn make_dir(&self, path: &str) -> Result<(), String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.make_dir(path).await,
        };
        fs.create_dir(path).await.map_err(err)
    }

    pub async fn make_file(&self, path: &str) -> Result<(), String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.make_file(path).await,
        };
        if fs.try_exists(path).await.map_err(err)? {
            return Err("A file with that name exists.".to_string());
        }
        let mut file = fs.create(path).await.map_err(err)?;
        file.shutdown().await.map_err(err)
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.rename(from, to).await,
        };
        if fs.try_exists(to).await.map_err(err)? {
            return Err("That name is taken.".to_string());
        }
        fs.rename(from, to).await.map_err(err)
    }

    pub async fn set_mode(&self, path: &str, mode: u32) -> Result<(), String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.set_mode(path, mode).await,
        };
        let attrs = FileAttributes {
            permissions: Some(mode & 0o7777),
            ..FileAttributes::empty()
        };
        fs.set_metadata(path, attrs).await.map_err(err)
    }

    /// Delete a file, or a folder and everything in it. A link is removed,
    /// never followed.
    pub async fn remove(&self, path: &str) -> Result<(), String> {
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(remote) => return remote.remove(path).await,
        };
        let meta = fs.symlink_metadata(path).await.map_err(err)?;
        if !meta.is_dir() {
            return fs.remove_file(path).await.map_err(err);
        }
        for item in fs.read_dir(path).await.map_err(err)? {
            let name = item.file_name().to_string();
            if name == "." || name == ".." {
                continue;
            }
            Box::pin(self.remove(&join(path, &name))).await?;
        }
        fs.remove_dir(path).await.map_err(err)
    }

    /// Copy a remote file or folder to `local`.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        progress: &Progress,
    ) -> Result<(), String> {
        let _turn = self.gate.acquire().await.map_err(err)?;
        let fs = match &self.via {
            Via::Sftp(fs) => fs,
            Via::Scp(scp) => return scp.download(remote, local, progress).await,
        };
        let meta = fs.metadata(remote).await.map_err(err)?;
        self.download_one(remote, local, &meta, progress).await
    }

    async fn download_one(
        &self,
        remote: &str,
        local: &Path,
        meta: &FileAttributes,
        progress: &Progress,
    ) -> Result<(), String> {
        progress.cancelled()?;
        let fs = self.fs()?;
        if meta.is_dir() {
            tokio::fs::create_dir_all(local).await.map_err(err)?;
            for item in fs.read_dir(remote).await.map_err(err)? {
                let name = item.file_name().to_string();
                // A name can't leave the folder being written.
                if name == "." || name == ".." || name.contains('/') {
                    continue;
                }
                let path = join(remote, &name);
                // Links are followed: what they point to is what's copied.
                let meta = fs.metadata(&path).await.map_err(err)?;
                Box::pin(self.download_one(&path, &local.join(&name), &meta, progress)).await?;
            }
            return Ok(());
        }
        progress
            .total
            .fetch_add(meta.size.unwrap_or(0), Ordering::Relaxed);
        let mut from = fs.open(remote).await.map_err(err)?;
        let mut to = tokio::fs::File::create(local).await.map_err(err)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            progress.cancelled()?;
            let n = from.read(&mut buf).await.map_err(err)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n]).await.map_err(err)?;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        to.flush().await.map_err(err)
    }

    /// Copy a local file or folder to `remote`.
    pub async fn upload(
        &self,
        local: PathBuf,
        remote: &str,
        progress: &Progress,
    ) -> Result<(), String> {
        let _turn = self.gate.acquire().await.map_err(err)?;
        if let Via::Scp(scp) = &self.via {
            return scp.upload(&local, remote, progress).await;
        }
        self.upload_one(&local, remote, progress).await
    }

    async fn upload_one(
        &self,
        local: &Path,
        remote: &str,
        progress: &Progress,
    ) -> Result<(), String> {
        progress.cancelled()?;
        let fs = self.fs()?;
        let meta = tokio::fs::metadata(local).await.map_err(err)?;
        if meta.is_dir() {
            if !fs.try_exists(remote).await.map_err(err)? {
                fs.create_dir(remote).await.map_err(err)?;
            }
            let mut items = tokio::fs::read_dir(local).await.map_err(err)?;
            while let Some(item) = items.next_entry().await.map_err(err)? {
                let name = item.file_name().to_string_lossy().to_string();
                Box::pin(self.upload_one(&item.path(), &join(remote, &name), progress)).await?;
            }
            return Ok(());
        }
        progress.total.fetch_add(meta.len(), Ordering::Relaxed);
        let mut from = tokio::fs::File::open(local).await.map_err(err)?;
        let mut to = fs.create(remote).await.map_err(err)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            progress.cancelled()?;
            let n = from.read(&mut buf).await.map_err(err)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n]).await.map_err(err)?;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        to.shutdown().await.map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::{Progress, Sftp, join, mode_text, parent};

    #[test]
    fn remote_paths_join_and_split() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/var/log", "syslog"), "/var/log/syslog");
        assert_eq!(parent("/var/log"), "/var");
        assert_eq!(parent("/var"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(mode_text(0o754), "rwxr-xr--");
    }

    /// Against a real server (see `ssh::tests`); works in a scratch folder
    /// given by `THUMBI_TEST_SFTP_DIR`.
    #[test]
    fn lists_edits_and_transfers_files() {
        let (Ok(port), Ok(key), Ok(dir)) = (
            std::env::var("THUMBI_TEST_SSH"),
            std::env::var("THUMBI_TEST_SSH_KEY"),
            std::env::var("THUMBI_TEST_SFTP_DIR"),
        ) else {
            return;
        };
        let login = crate::ssh::Login {
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            user: std::env::var("USER").unwrap(),
            key_path: Some(key),
            secret: None,
        };
        crate::db::runtime().block_on(async {
            let session = std::sync::Arc::new(crate::ssh::login(login, None).await.unwrap());
            let sftp = Sftp::open(&session).await.unwrap();
            assert_eq!(
                sftp.over_scp(),
                std::env::var("THUMBI_TEST_NO_SFTP").is_ok()
            );
            assert!(sftp.home().await.unwrap().starts_with('/'));
            let root = join(&dir, "remote");
            let _ = sftp.remove(&root).await;
            sftp.make_dir(&root).await.unwrap();
            sftp.make_dir(&join(&root, "sub")).await.unwrap();
            sftp.make_file(&join(&root, "empty.txt")).await.unwrap();

            // Upload a folder with a file bigger than one chunk.
            let local = std::path::PathBuf::from(&dir).join("local");
            let _ = std::fs::remove_dir_all(&local);
            std::fs::create_dir_all(local.join("inner")).unwrap();
            let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
            std::fs::write(local.join("inner/big.bin"), &big).unwrap();
            std::fs::write(local.join("note.txt"), b"hello").unwrap();
            let up = Progress::default();
            sftp.upload(local.clone(), &join(&root, "up"), &up)
                .await
                .unwrap();
            assert_eq!(up.done.load(std::sync::atomic::Ordering::Relaxed), 700_005);

            let mut names: Vec<_> = sftp.list(&root).await.unwrap();
            names.sort_by(|a, b| a.name.cmp(&b.name));
            let listed: Vec<_> = names.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
            assert_eq!(listed, [("empty.txt", false), ("sub", true), ("up", true)]);

            sftp.rename(&join(&root, "empty.txt"), &join(&root, "renamed.txt"))
                .await
                .unwrap();
            sftp.set_mode(&join(&root, "renamed.txt"), 0o600)
                .await
                .unwrap();
            let entry = sftp
                .list(&root)
                .await
                .unwrap()
                .into_iter()
                .find(|e| e.name == "renamed.txt")
                .unwrap();
            assert_eq!(entry.mode, Some(0o600));

            // Download it back and compare.
            let back = std::path::PathBuf::from(&dir).join("back");
            let _ = std::fs::remove_dir_all(&back);
            let down = Progress::default();
            sftp.download(&join(&root, "up"), &back, &down)
                .await
                .unwrap();
            assert_eq!(std::fs::read(back.join("inner/big.bin")).unwrap(), big);
            assert_eq!(std::fs::read(back.join("note.txt")).unwrap(), b"hello");

            // A cancelled transfer stops with that error.
            let stopped = Progress::default();
            stopped
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let result = sftp.download(&join(&root, "up"), &back, &stopped).await;
            assert_eq!(result.unwrap_err(), super::CANCELLED);

            sftp.remove(&root).await.unwrap();
            assert!(sftp.list(&root).await.is_err());
        });
    }
}
