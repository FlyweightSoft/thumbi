//! Files on a server that has no SFTP. Folders are read and changed by
//! running `ls`, `mkdir`, `mv`, `rm` and `chmod` there, and file bytes move
//! over the SCP protocol (`scp -f` / `scp -t`), one file per channel.
//!
//! POSIX commands handle the file system and the SCP wire protocol the
//! bytes, using this app's connection and progress types.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use russh::ChannelMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::Session;
use super::sftp::{Entry, Progress, join};

type Channel = russh::Channel<russh::client::Msg>;

/// Bytes sent per write.
const CHUNK: usize = 64 * 1024;

pub struct Remote {
    session: Arc<Session>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// A path as one shell word.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The last field of a path.
fn name_of(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// Take the next space-separated field off the front of `rest`.
fn field<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let text = rest.trim_start();
    if text.is_empty() {
        return None;
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (head, tail) = text.split_at(end);
    *rest = tail;
    Some(head)
}

/// Permission bits from `rwxr-sr-t`.
fn mode_bits(text: &str) -> Option<u32> {
    let chars: Vec<char> = text.chars().take(9).collect();
    if chars.len() < 9 {
        return None;
    }
    let mut mode = 0;
    for (i, c) in chars.iter().enumerate() {
        let bit = 1 << (8 - i);
        match (i % 3, c) {
            (_, '-') => {}
            (0, 'r') | (1, 'w') | (2, 'x') => mode |= bit,
            // setuid / setgid / sticky, with (lower) or without the x bit.
            (2, 's' | 't') => mode |= bit | 0o4000 >> (i / 3),
            (2, 'S' | 'T') => mode |= 0o4000 >> (i / 3),
            _ => return None,
        }
    }
    Some(mode)
}

/// One line of `ls -lAn`, with the date either as Unix seconds (GNU
/// `--time-style=+%s`) or the usual three fields.
fn parse_line(line: &str) -> Option<Entry> {
    let mut rest = line;
    let kind = field(&mut rest)?;
    let mut letters = kind.chars();
    let first = letters.next()?;
    let mode = mode_bits(letters.as_str())?;
    field(&mut rest)?; // links
    field(&mut rest)?; // owner
    field(&mut rest)?; // group
    let mut size = field(&mut rest)?;
    if size.ends_with(',') {
        // A device: "major, minor" stands where the size would.
        size = field(&mut rest)?;
    }
    let when = field(&mut rest)?;
    let modified = when.parse::<i64>().ok();
    if modified.is_none() {
        field(&mut rest)?;
        field(&mut rest)?;
    }
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    let is_link = first == 'l';
    let name = match name.split_once(" -> ") {
        Some((name, _)) if is_link => name,
        _ => name,
    };
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(Entry {
        name: name.to_string(),
        is_dir: first == 'd',
        is_link,
        size: size.parse().unwrap_or(0),
        modified,
        mode: Some(mode),
    })
}

fn parse_listing(text: &str) -> Vec<Entry> {
    text.lines().filter_map(parse_line).collect()
}

/// What a command printed, and how it ended.
struct Output {
    out: Vec<u8>,
    err: Vec<u8>,
    code: Option<u32>,
}

/// The reading side of an `scp` channel.
struct Wire {
    channel: Channel,
    buf: Vec<u8>,
    at: usize,
    err: Vec<u8>,
}

impl Wire {
    /// Why the other side stopped: what it wrote to stderr, if anything.
    fn ended(&self) -> String {
        match String::from_utf8_lossy(&self.err).trim() {
            "" => "The server closed the transfer.".to_string(),
            said => said.to_string(),
        }
    }

    /// Wait until there are unread bytes.
    async fn fill(&mut self) -> Result<(), String> {
        while self.at == self.buf.len() {
            match self.channel.wait().await {
                Some(ChannelMsg::Data { data }) => {
                    self.buf = data.to_vec();
                    self.at = 0;
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => self.err.extend_from_slice(&data),
                Some(ChannelMsg::Close) | None => return Err(self.ended()),
                Some(_) => {}
            }
        }
        Ok(())
    }

    async fn byte(&mut self) -> Result<u8, String> {
        self.fill().await?;
        self.at += 1;
        Ok(self.buf[self.at - 1])
    }

    async fn line(&mut self) -> Result<String, String> {
        let mut line = Vec::new();
        loop {
            match self.byte().await? {
                b'\n' => return Ok(String::from_utf8_lossy(&line).to_string()),
                b => line.push(b),
            }
        }
    }

    /// Up to `most` unread bytes.
    async fn some(&mut self, most: usize) -> Result<&[u8], String> {
        self.fill().await?;
        let end = self.buf.len().min(self.at + most);
        let bytes = &self.buf[self.at..end];
        self.at = end;
        Ok(bytes)
    }

    /// The other side's answer to what was just sent: 0, or an error line.
    async fn ack(&mut self) -> Result<(), String> {
        match self.byte().await? {
            0 => Ok(()),
            _ => Err(self.line().await?.trim().to_string()),
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.channel.data(bytes).await.map_err(err)
    }
}

impl Remote {
    pub fn new(session: Arc<Session>) -> Remote {
        Remote { session }
    }

    async fn channel(&self, command: String) -> Result<Channel, String> {
        let channel = self
            .session
            .handle
            .channel_open_session()
            .await
            .map_err(|e| format!("Can't open a channel: {e}"))?;
        channel.exec(true, command).await.map_err(err)?;
        Ok(channel)
    }

    async fn output(&self, command: String) -> Result<Output, String> {
        let mut channel = self.channel(command).await?;
        let mut output = Output {
            out: Vec::new(),
            err: Vec::new(),
            code: None,
        };
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Data { data }) => output.out.extend_from_slice(&data),
                Some(ChannelMsg::ExtendedData { data, .. }) => output.err.extend_from_slice(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => output.code = Some(exit_status),
                Some(ChannelMsg::Failure) => {
                    return Err("The server won't run commands.".to_string());
                }
                Some(ChannelMsg::Close) | None => break,
                Some(_) => {}
            }
        }
        Ok(output)
    }

    /// What a command printed; its complaint if it failed.
    async fn run(&self, command: String) -> Result<String, String> {
        let output = self.output(command).await?;
        if output.code == Some(0) {
            return Ok(String::from_utf8_lossy(&output.out).to_string());
        }
        Err(match String::from_utf8_lossy(&output.err).trim() {
            "" => "The command failed on the server.".to_string(),
            said => said.to_string(),
        })
    }

    pub async fn home(&self) -> Result<String, String> {
        Ok(self.run("pwd".to_string()).await?.trim_end().to_string())
    }

    pub async fn resolve(&self, path: &str) -> Result<String, String> {
        let command = match path.trim() {
            "" | "~" => "pwd".to_string(),
            p => match p.strip_prefix("~/") {
                Some(rest) => format!("cd -- \"$HOME\"/{} && pwd", quote(rest)),
                None => format!("cd -- {} && pwd", quote(p)),
            },
        };
        Ok(self.run(command).await?.trim_end().to_string())
    }

    pub async fn list(&self, dir: &str) -> Result<Vec<Entry>, String> {
        let dir = join(dir, "");
        // GNU ls gives exact times; others (BSD, BusyBox) refuse the flag.
        let exact = format!(
            "LC_ALL=C ls -lAn --time-style=+%s -- {} 2>/dev/null",
            quote(&dir)
        );
        let text = match self.run(exact).await {
            Ok(text) => text,
            Err(_) => {
                self.run(format!("LC_ALL=C ls -lAn -- {}", quote(&dir)))
                    .await?
            }
        };
        let mut entries = parse_listing(&text);
        // A link shows as what it points to.
        let links: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].is_link).collect();
        if !links.is_empty() {
            let names: Vec<String> = links.iter().map(|&i| quote(&entries[i].name)).collect();
            let command = format!(
                "cd -- {} && for n in {}; do if [ -d \"$n\" ]; then echo d; else echo f; fi; done",
                quote(&dir),
                names.join(" ")
            );
            if let Ok(kinds) = self.run(command).await {
                for (&i, kind) in links.iter().zip(kinds.lines()) {
                    entries[i].is_dir = kind == "d";
                }
            }
        }
        Ok(entries)
    }

    pub async fn make_dir(&self, path: &str) -> Result<(), String> {
        self.run(format!("mkdir -- {}", quote(path))).await?;
        Ok(())
    }

    pub async fn make_file(&self, path: &str) -> Result<(), String> {
        let q = quote(path);
        self.run(format!(
            "if [ -e {q} ] || [ -L {q} ]; then echo 'A file with that name exists.' >&2; exit 1; fi; : > {q}"
        ))
        .await?;
        Ok(())
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let (from, to) = (quote(from), quote(to));
        self.run(format!(
            "if [ -e {to} ] || [ -L {to} ]; then echo 'That name is taken.' >&2; exit 1; fi; mv -- {from} {to}"
        ))
        .await?;
        Ok(())
    }

    pub async fn set_mode(&self, path: &str, mode: u32) -> Result<(), String> {
        self.run(format!("chmod -- {:o} {}", mode & 0o7777, quote(path)))
            .await?;
        Ok(())
    }

    /// Delete a file, or a folder and everything in it (`rm` removes a
    /// link, it doesn't follow it).
    pub async fn remove(&self, path: &str) -> Result<(), String> {
        if path.trim_end_matches('/').is_empty() {
            return Err("That folder can't be deleted.".to_string());
        }
        self.run(format!("rm -rf -- {}", quote(path))).await?;
        Ok(())
    }

    async fn is_dir(&self, path: &str) -> Result<bool, String> {
        let q = quote(path);
        let kind = self
            .run(format!(
                "if [ -d {q} ]; then echo d; elif [ -e {q} ]; then echo f; else echo 'No such file.' >&2; exit 1; fi"
            ))
            .await?;
        Ok(kind.trim() == "d")
    }

    /// Copy a remote file or folder to `local`.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        progress: &Progress,
    ) -> Result<(), String> {
        let is_dir = self.is_dir(remote).await?;
        self.download_one(remote, local, is_dir, progress).await
    }

    async fn download_one(
        &self,
        remote: &str,
        local: &Path,
        is_dir: bool,
        progress: &Progress,
    ) -> Result<(), String> {
        cancelled(progress)?;
        if !is_dir {
            return self.fetch(remote, local, progress).await;
        }
        tokio::fs::create_dir_all(local).await.map_err(err)?;
        for item in self.list(remote).await? {
            // A name can't leave the folder being written.
            if item.name.contains('/') {
                continue;
            }
            let path = join(remote, &item.name);
            let to = local.join(&item.name);
            Box::pin(self.download_one(&path, &to, item.is_dir, progress)).await?;
        }
        Ok(())
    }

    /// One file from the server, by `scp -f`.
    async fn fetch(&self, remote: &str, local: &Path, progress: &Progress) -> Result<(), String> {
        let channel = self.channel(format!("scp -f -- {}", quote(remote))).await?;
        let mut wire = Wire {
            channel,
            buf: Vec::new(),
            at: 0,
            err: Vec::new(),
        };
        let done = Self::receive(&mut wire, local, progress).await;
        let _ = wire.channel.close().await;
        done
    }

    async fn receive(wire: &mut Wire, local: &Path, progress: &Progress) -> Result<(), String> {
        wire.send(&[0]).await?;
        let header = loop {
            let line = wire.line().await?;
            match line.chars().next() {
                Some('C') => break line,
                // File times, sent only when asked for.
                Some('T') => wire.send(&[0]).await?,
                Some('\u{1}' | '\u{2}') => return Err(line[1..].trim().to_string()),
                _ => return Err(format!("Unexpected answer from scp: {line}")),
            }
        };
        let mut size: u64 = header
            .split(' ')
            .nth(1)
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("Unexpected answer from scp: {header}"))?;
        progress.total.fetch_add(size, Ordering::Relaxed);
        let mut to = tokio::fs::File::create(local).await.map_err(err)?;
        wire.send(&[0]).await?;
        while size > 0 {
            cancelled(progress)?;
            let most = usize::try_from(size).unwrap_or(usize::MAX);
            let bytes = wire.some(most).await?;
            let n = bytes.len() as u64;
            to.write_all(bytes).await.map_err(err)?;
            size -= n;
            progress.done.fetch_add(n, Ordering::Relaxed);
        }
        to.flush().await.map_err(err)?;
        wire.ack().await?;
        wire.send(&[0]).await
    }

    /// Copy a local file or folder to `remote`.
    pub async fn upload(
        &self,
        local: &Path,
        remote: &str,
        progress: &Progress,
    ) -> Result<(), String> {
        cancelled(progress)?;
        let meta = tokio::fs::metadata(local).await.map_err(err)?;
        if !meta.is_dir() {
            return self.store(local, remote, meta.len(), progress).await;
        }
        self.run(format!("mkdir -p -- {}", quote(remote))).await?;
        let mut items = tokio::fs::read_dir(local).await.map_err(err)?;
        while let Some(item) = items.next_entry().await.map_err(err)? {
            let name = item.file_name().to_string_lossy().to_string();
            Box::pin(self.upload(&item.path(), &join(remote, &name), progress)).await?;
        }
        Ok(())
    }

    /// One file to the server, by `scp -t`.
    async fn store(
        &self,
        local: &Path,
        remote: &str,
        size: u64,
        progress: &Progress,
    ) -> Result<(), String> {
        progress.total.fetch_add(size, Ordering::Relaxed);
        let channel = self.channel(format!("scp -t -- {}", quote(remote))).await?;
        let mut wire = Wire {
            channel,
            buf: Vec::new(),
            at: 0,
            err: Vec::new(),
        };
        let done = Self::send_file(&mut wire, local, name_of(remote), size, progress).await;
        let _ = wire.channel.close().await;
        done
    }

    async fn send_file(
        wire: &mut Wire,
        local: &Path,
        name: &str,
        size: u64,
        progress: &Progress,
    ) -> Result<(), String> {
        wire.ack().await?;
        // The receiver writes to the path it was started with; the name
        // here only has to be one line.
        let name = name.replace(['\n', '\r'], "_");
        wire.send(format!("C0644 {size} {name}\n").as_bytes())
            .await?;
        wire.ack().await?;
        let mut from = tokio::fs::File::open(local).await.map_err(err)?;
        let mut buf = vec![0u8; CHUNK];
        let mut left = size;
        while left > 0 {
            cancelled(progress)?;
            let most = usize::try_from(left).unwrap_or(CHUNK).min(CHUNK);
            let n = from.read(&mut buf[..most]).await.map_err(err)?;
            if n == 0 {
                return Err("The file got shorter while it was sent.".to_string());
            }
            wire.send(&buf[..n]).await?;
            left -= n as u64;
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        wire.send(&[0]).await?;
        wire.ack().await?;
        wire.channel.eof().await.map_err(err)
    }
}

fn cancelled(progress: &Progress) -> Result<(), String> {
    if progress.cancel.load(Ordering::Relaxed) {
        Err(super::sftp::CANCELLED.to_string())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{mode_bits, parse_listing, quote};

    #[test]
    fn quotes_a_path_as_one_word() {
        assert_eq!(quote("/a b/c"), "'/a b/c'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn reads_permission_letters() {
        assert_eq!(mode_bits("rwxr-xr-x"), Some(0o755));
        assert_eq!(mode_bits("rw-------"), Some(0o600));
        assert_eq!(mode_bits("rwsr-sr-t"), Some(0o7755));
        assert_eq!(mode_bits("rwSr--r-T"), Some(0o5644));
        assert_eq!(mode_bits("rwx"), None);
    }

    #[test]
    fn reads_gnu_and_bsd_listings() {
        let gnu = "total 12\n\
            drwxr-xr-x 2 1000 1000 4096 1764700000 sub dir\n\
            -rw-r--r-- 1 1000 1000   17 1764700001 note.txt\n\
            lrwxrwxrwx 1 0 0 7 1764700002 link -> /target\n\
            crw-rw-rw- 1 0 0 1, 3 1764700003 null\n";
        let e = parse_listing(gnu);
        let seen: Vec<_> = e
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir, e.is_link, e.size, e.modified))
            .collect();
        assert_eq!(
            seen,
            [
                ("sub dir", true, false, 4096, Some(1764700000)),
                ("note.txt", false, false, 17, Some(1764700001)),
                ("link", false, true, 7, Some(1764700002)),
                ("null", false, false, 3, Some(1764700003)),
            ]
        );
        assert_eq!(e[1].mode, Some(0o644));

        let bsd = "total 8\n\
            -rw-r--r--@ 1 501  20  5 Dec  3 10:11 a -> b.txt\n\
            drwx------+ 3 501  20  96 Jan 12  2025 .hidden\n";
        let e = parse_listing(bsd);
        assert_eq!(e[0].name, "a -> b.txt");
        assert_eq!((e[0].size, e[0].modified), (5, None));
        assert_eq!((e[1].name.as_str(), e[1].is_dir), (".hidden", true));
        assert_eq!(e[1].mode, Some(0o700));
    }
}
