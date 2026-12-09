//! Getting a server's programs: download the archive with the system's
//! `curl`, check it, and unpack it with `tar` (both ship with macOS, Linux
//! and Windows). Source-only engines are built here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::Server;
use super::catalog::{Checksum, Entry, Form};

/// The error of an install the user stopped.
pub const CANCELLED: &str = "Cancelled";

/// How far an install is; shared with the view that shows it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    /// What is happening now, in a word or two.
    pub stage: Mutex<&'static str>,
}

impl Progress {
    fn stage(&self, stage: &'static str) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        if let Ok(mut now) = self.stage.lock() {
            *now = stage;
        }
        Ok(())
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Run a quiet command; its complaint if it fails.
pub(super) fn quiet(command: &mut Command) -> Result<String, String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", command.get_program().to_string_lossy()))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).to_string());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim();
    let tail: Vec<&str> = said.lines().rev().take(6).collect();
    Err(if tail.is_empty() {
        format!("{} failed.", command.get_program().to_string_lossy())
    } else {
        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
    })
}

/// The size a download will be, when the site says.
fn size_of(url: &str) -> u64 {
    let head = Command::new("curl")
        .args(["-sIL", "--max-time", "20", url])
        .stdin(Stdio::null())
        .output();
    let Ok(head) = head else {
        return 0;
    };
    String::from_utf8_lossy(&head.stdout)
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<u64>().ok())?
        })
        .next_back()
        .unwrap_or(0)
}

/// Download `url` to `to`, counting bytes as the file grows.
fn download(url: &str, to: &Path, progress: &Progress) -> Result<(), String> {
    progress.total.store(size_of(url), Ordering::Relaxed);
    progress.done.store(0, Ordering::Relaxed);
    let mut child = Command::new("curl")
        .args([
            "-L",
            "--fail",
            "--silent",
            "--show-error",
            "--retry",
            "2",
            "-o",
        ])
        .arg(to)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(to);
            return Err(CANCELLED.to_string());
        }
        if let Ok(meta) = std::fs::metadata(to) {
            progress.done.store(meta.len(), Ordering::Relaxed);
        }
        match child.try_wait().map_err(err)? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => {
                let mut said = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = stderr.read_to_string(&mut said);
                }
                let _ = std::fs::remove_file(to);
                return Err(format!("The download failed. {}", said.trim()));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(150)),
        }
    }
}

/// A file's SHA-256, in hex.
pub fn sha256(file: &Path) -> Result<String, String> {
    use sha2::Digest as _;
    use std::io::Read as _;
    let mut from = std::fs::File::open(file).map_err(err)?;
    let mut hash = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = from.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

/// Refuse an archive that isn't the one its publisher listed.
fn check(entry: &Entry, file: &Path) -> Result<(), String> {
    let want = match entry.checksum {
        Checksum::Published(sum) | Checksum::Recorded(sum) => sum.to_string(),
        Checksum::Beside => {
            let listed = quiet(Command::new("curl").args([
                "-L",
                "--fail",
                "--silent",
                "--show-error",
                "--max-time",
                "30",
                &format!("{}.sha256", entry.url),
            ]))
            .map_err(|e| format!("The checksum couldn't be fetched. {e}"))?;
            listed
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string()
        }
    };
    verify(file, &want)
}

fn verify(file: &Path, want: &str) -> Result<(), String> {
    let got = sha256(file)?;
    if want.len() == 64 && got.eq_ignore_ascii_case(want) {
        Ok(())
    } else {
        Err("The download doesn't match its checksum, so it wasn't installed.".to_string())
    }
}

/// Unpack a `.tar.gz`, leaving out the one top folder its content sits
/// under (`strip`; an archive with no such folder is unpacked as it is).
fn unpack(archive: &Path, into: &Path, strip: bool) -> Result<(), String> {
    std::fs::create_dir_all(into).map_err(err)?;
    quiet(
        Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(into)
            .args(["--strip-components", if strip { "1" } else { "0" }]),
    )
    .map(|_| ())
    .map_err(|e| format!("The archive couldn't be unpacked. {e}"))
}

/// Build Redis from its source and keep the two programs.
fn build_redis(source: &Path, into: &Path) -> Result<(), String> {
    let have = |tool: &str| {
        Command::new(tool)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !have("make") || !have("cc") {
        return Err(if cfg!(target_os = "macos") {
            "Redis is built on this Mac, which needs Apple's Command Line Tools. \
             Run `xcode-select --install` in a terminal, then try again."
                .to_string()
        } else {
            "Redis is built here, which needs `make` and a C compiler.".to_string()
        });
    }
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    quiet(
        Command::new("make")
            .current_dir(source)
            .arg(format!("-j{jobs}"))
            .args(["BUILD_TLS=no", "redis-server", "redis-cli"])
            .env_remove("MAKEFLAGS"),
    )
    .or_else(|_| {
        // (Older trees name no such targets at the top: build the lot.)
        quiet(
            Command::new("make")
                .current_dir(source)
                .arg(format!("-j{jobs}"))
                .arg("BUILD_TLS=no"),
        )
    })
    .map_err(|e| format!("Redis didn't build. {e}"))?;
    let bin = into.join("bin");
    std::fs::create_dir_all(&bin).map_err(err)?;
    for program in ["redis-server", "redis-cli"] {
        std::fs::copy(source.join("src").join(program), bin.join(program))
            .map_err(|e| format!("{program}: {e}"))?;
    }
    Ok(())
}

/// The mark that a server's programs are all there.
fn mark(programs: &Path) -> PathBuf {
    programs.join(".installed")
}

pub fn installed(server: &Server) -> bool {
    mark(&server.programs()).exists()
}

/// Download, check and unpack a server's programs. Blocks; run it off
/// the UI thread.
pub fn install(entry: &Entry, server: &Server, progress: &Progress) -> Result<(), String> {
    if installed(server) {
        return Ok(());
    }
    let work = super::root().join("downloads").join(server.id());
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(err)?;
    let done = install_in(entry, server, &work, progress);
    let _ = std::fs::remove_dir_all(&work);
    done
}

fn install_in(
    entry: &Entry,
    server: &Server,
    work: &Path,
    progress: &Progress,
) -> Result<(), String> {
    let archive = work.join("archive.tar.gz");
    progress.stage("Downloading")?;
    download(entry.url, &archive, progress)?;
    progress.stage("Checking")?;
    check(entry, &archive)?;
    let fresh = work.join("programs");
    match entry.form {
        Form::Programs => {
            progress.stage("Unpacking")?;
            unpack(&archive, &fresh, true)?;
        }
        Form::Program | Form::Wrapped => {
            progress.stage("Unpacking")?;
            // Beside the others' programs, in `bin`.
            let bin = fresh.join("bin");
            unpack(&archive, &bin, entry.form == Form::Wrapped)?;
            if !bin.join(server.kind.program()).is_file() {
                return Err(format!(
                    "The archive holds no `{}` program.",
                    server.kind.program()
                ));
            }
        }
        Form::Source => {
            progress.stage("Unpacking")?;
            let source = work.join("source");
            unpack(&archive, &source, true)?;
            progress.stage("Building")?;
            build_redis(&source, &fresh)?;
        }
    }
    progress.stage("Finishing")?;
    let programs = server.programs();
    let _ = std::fs::remove_dir_all(&programs);
    if let Some(parent) = programs.parent() {
        std::fs::create_dir_all(parent).map_err(err)?;
    }
    std::fs::rename(&fresh, &programs).map_err(err)?;
    std::fs::write(mark(&programs), entry.url).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::{sha256, verify};

    #[test]
    fn a_wrong_file_is_refused() {
        let file = std::env::temp_dir().join(format!(
            "workspace-sum-test-{}",
            crate::workspaces::env::new_id()
        ));
        std::fs::write(&file, b"abc").unwrap();
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(&file).unwrap(), sum);
        assert!(verify(&file, sum).is_ok());
        assert!(verify(&file, &sum.to_uppercase()).is_ok());
        assert!(verify(&file, &sum.replace('b', "c")).is_err());
        // No checksum is no pass.
        assert!(verify(&file, "").is_err());
        std::fs::remove_file(file).unwrap();
    }
}
