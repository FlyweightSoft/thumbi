//! Updates outside macOS (where Sparkle does it all): the feed each release
//! publishes, checking a download before it is used, and how it goes in:
//! on Windows a script that installs it once Thumbi has quit; on Linux the
//! tar.gz build's files swapped in place (a running program's files can be
//! replaced there), while a system package only hears that an update is out.
//!
//! The release workflow (.github/scripts/update-feed.sh) signs every
//! Windows download and the Linux tar.gz with the same key as the macOS one
//! (the private half is the `SPARKLE_ED_KEY` secret, the public half
//! `assets/sparkle-public-key.txt`, built in here) and lists them in
//! `updates.json` beside the downloads:
//!
//! ```json
//! { "version": "0.2.2",
//!   "files": { "Thumbi-0.2.2-windows-x64.msi":
//!                { "sha256": "…", "signature": "…base64 Ed25519…" } } }
//! ```
//!
//! A download is used only when both its SHA-256 and its signature match.
// (Used on Windows and Linux; the rest only test it.)
#![cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Where the newest release's feed is.
pub const FEED_URL: &str =
    "https://github.com/flyweightsoft/thumbi/releases/latest/download/updates.json";

/// The public half of the update signing key.
const PUBLIC_KEY: &str = include_str!("../assets/sparkle-public-key.txt");

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Feed {
    pub version: String,
    pub files: BTreeMap<String, Signed>,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Signed {
    pub sha256: String,
    pub signature: String,
}

/// How this copy of Thumbi was installed, which decides how it updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// The installer (Program Files, for all users): the new installer runs
    /// with no window, after Windows asks for permission once.
    Msi,
    /// The portable zip, in a folder of the user's: replaced in place.
    #[cfg_attr(not(windows), allow(dead_code))]
    Portable,
    /// Linux, the tar.gz unpacked into a folder of the user's (`~/.local`):
    /// its files swapped for the new ones. The folder is the one holding
    /// `bin/thumbi`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Archive,
    /// Linux, a system package (deb, rpm, Arch): the package manager owns
    /// the files, so Thumbi only says an update is out.
    Package,
}

impl Install {
    /// From where the program runs: under Program Files it was installed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn of(exe: &Path, program_files: &[&Path]) -> Self {
        if program_files.iter().any(|p| exe.starts_with(p)) {
            Install::Msi
        } else {
            Install::Portable
        }
    }
}

impl Install {
    /// Linux: from where the program runs. Under /usr or /opt it came from
    /// a package; in a `bin` folder whose parent `can_write` it came from the
    /// tar.gz (and that parent is where its files go).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn of_linux(exe: &Path, can_write: impl Fn(&Path) -> bool) -> Self {
        let system = ["/usr/", "/opt/"].iter().any(|p| exe.starts_with(p));
        let prefix = exe
            .parent()
            .filter(|bin| bin.file_name().is_some_and(|n| n == "bin"))
            .and_then(Path::parent);
        match prefix {
            Some(prefix) if !system && can_write(prefix) => Install::Archive,
            _ => Install::Package,
        }
    }
}

impl Feed {
    pub fn parse(json: &str) -> Result<Feed, String> {
        serde_json::from_str(json).map_err(|e| format!("The update feed can't be read: {e}"))
    }

    /// Newer than `current`?
    pub fn is_newer(&self, current: &str) -> bool {
        crate::whats_new::parse(&self.version) > crate::whats_new::parse(current)
    }

    /// The file for this install and processor (`x86_64` / `aarch64`).
    pub fn pick(&self, install: Install, arch: &str) -> Option<(&str, &Signed)> {
        let name = match install {
            Install::Msi | Install::Portable => {
                let arch = match arch {
                    "x86_64" => "x64",
                    "aarch64" => "arm64",
                    _ => return None,
                };
                let ext = if install == Install::Msi {
                    "msi"
                } else {
                    "zip"
                };
                format!("Thumbi-{}-windows-{arch}.{ext}", self.version)
            }
            Install::Archive if arch == "x86_64" => {
                format!("Thumbi-{}-linux-x86_64.tar.gz", self.version)
            }
            Install::Archive | Install::Package => return None,
        };
        self.files
            .get_key_value(&name)
            .map(|(n, s)| (n.as_str(), s))
    }

    /// Where file `name` of this release downloads from.
    pub fn url(&self, name: &str) -> String {
        format!(
            "https://github.com/flyweightsoft/thumbi/releases/download/v{}/{name}",
            self.version
        )
    }
}

/// Is `data` the file the release signed? Checks its SHA-256 and its
/// Ed25519 signature against the key built into the app.
pub fn verify(data: &[u8], signed: &Signed) -> Result<(), String> {
    verify_with(PUBLIC_KEY, data, signed)
}

fn verify_with(public_key: &str, data: &[u8], signed: &Signed) -> Result<(), String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let digest = hex::encode(Sha256::digest(data));
    if !digest.eq_ignore_ascii_case(signed.sha256.trim()) {
        return Err("The download is damaged (its checksum doesn't match).".into());
    }
    let key = b64
        .decode(public_key.trim())
        .map_err(|_| "The update key built into Thumbi is unreadable.".to_string())?;
    let signature = b64
        .decode(signed.signature.trim())
        .map_err(|_| "The download's signature is unreadable.".to_string())?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(data, &signature)
        .map_err(|_| "The download isn't signed by Thumbi's release key.".to_string())
}

/// Put every file under `stage` at the same place under `prefix` (Linux,
/// the tar.gz update). Each old file is kept beside as `<name>.old` until
/// all the new ones are in; if one fails, every file put in so far goes
/// back to its old version. A running program keeps its old file open, so
/// Thumbi itself can be among them.
pub fn swap_in(stage: &Path, prefix: &Path) -> std::io::Result<()> {
    let mut files = Vec::new();
    collect(stage, Path::new(""), &mut files)?;
    // (Thumbi itself last: until then nothing it needs has changed.)
    files.sort_by_key(|f| f == Path::new("bin/thumbi"));
    let mut done: Vec<(std::path::PathBuf, bool)> = Vec::new();
    let mut result = Ok(());
    for rel in &files {
        let to = prefix.join(rel);
        let old = old_of(&to);
        let had = to.exists();
        let step = (|| {
            if let Some(dir) = to.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if had {
                std::fs::rename(&to, &old)?;
            }
            std::fs::rename(stage.join(rel), &to)
        })();
        match step {
            Ok(()) => done.push((to, had)),
            Err(e) => {
                if had && !to.exists() {
                    let _ = std::fs::rename(&old, &to);
                }
                result = Err(e);
                break;
            }
        }
    }
    for (to, had) in &done {
        let old = old_of(to);
        if result.is_err() {
            if *had {
                let _ = std::fs::rename(&old, to);
            } else {
                let _ = std::fs::remove_file(to);
            }
        } else if *had {
            let _ = std::fs::remove_file(&old);
        }
    }
    result
}

fn old_of(path: &Path) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    path.with_file_name(name)
}

fn collect(dir: &Path, rel: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir.join(rel))? {
        let entry = entry?;
        let path = rel.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            collect(dir, &path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// A path inside a PowerShell single-quoted string.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// The PowerShell script that installs `file` once Thumbi (process `pid`)
/// has quit, then opens Thumbi again (the new version, or the old one if
/// anything failed: nothing is left half-replaced).
pub fn install_script(install: Install, pid: u32, file: &Path, exe: &Path) -> String {
    let dir = exe.parent().unwrap_or(Path::new("."));
    let exe_q = quoted(exe);
    let file_q = quoted(file);
    let wait = format!("Wait-Process -Id {pid} -ErrorAction SilentlyContinue\n");
    let body = match install {
        // msiexec replaces the old version or rolls itself back.
        Install::Msi => format!(
            "try {{\n\
             \x20 Start-Process msiexec.exe -Verb RunAs -Wait -ArgumentList @('/i', ('\"' + {file_q} + '\"'), '/qn', '/norestart')\n\
             }} finally {{\n\
             \x20 Remove-Item -LiteralPath {file_q} -Force -ErrorAction SilentlyContinue\n\
             \x20 Start-Process -FilePath {exe_q}\n\
             }}\n"
        ),
        // (Linux swaps its files in itself; see `swap_in`.)
        Install::Archive | Install::Package => String::new(),
        // Unpacked beside, the old program kept until the new one is in.
        Install::Portable => {
            let stage = quoted(&dir.join("Thumbi.update"));
            let old = quoted(&dir.join("Thumbi.old.exe"));
            let dir_q = quoted(dir);
            format!(
                "try {{\n\
                 \x20 Remove-Item -LiteralPath {stage} -Recurse -Force -ErrorAction SilentlyContinue\n\
                 \x20 Expand-Archive -LiteralPath {file_q} -DestinationPath {stage} -Force\n\
                 \x20 Move-Item -LiteralPath {exe_q} -Destination {old} -Force\n\
                 \x20 try {{\n\
                 \x20   Get-ChildItem -LiteralPath {stage} | Copy-Item -Destination {dir_q} -Recurse -Force\n\
                 \x20   Remove-Item -LiteralPath {old} -Force -ErrorAction SilentlyContinue\n\
                 \x20 }} catch {{\n\
                 \x20   Move-Item -LiteralPath {old} -Destination {exe_q} -Force\n\
                 \x20 }}\n\
                 }} finally {{\n\
                 \x20 Remove-Item -LiteralPath {stage} -Recurse -Force -ErrorAction SilentlyContinue\n\
                 \x20 Remove-Item -LiteralPath {file_q} -Force -ErrorAction SilentlyContinue\n\
                 \x20 Start-Process -FilePath {exe_q}\n\
                 }}\n"
            )
        }
    };
    format!("$ErrorActionPreference = 'Stop'\n{wait}{body}")
}

#[cfg(test)]
mod tests {
    use super::{Feed, Install, Signed, install_script, swap_in, verify_with};
    use base64::Engine as _;
    use ring::signature::KeyPair as _;
    use sha2::{Digest, Sha256};
    use std::path::Path;

    fn feed() -> Feed {
        Feed::parse(
            r#"{"version":"0.2.2","files":{
                "Thumbi-0.2.2-windows-x64.msi":{"sha256":"aa","signature":"bb"},
                "Thumbi-0.2.2-windows-arm64.zip":{"sha256":"cc","signature":"dd"}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn picks_the_file_for_this_install() {
        let f = feed();
        assert!(f.is_newer("0.2.1") && !f.is_newer("0.2.2") && !f.is_newer("0.10.0"));
        assert_eq!(
            f.pick(Install::Msi, "x86_64").map(|p| p.0),
            Some("Thumbi-0.2.2-windows-x64.msi")
        );
        assert_eq!(
            f.pick(Install::Portable, "aarch64").map(|p| p.0),
            Some("Thumbi-0.2.2-windows-arm64.zip")
        );
        assert!(f.pick(Install::Portable, "x86_64").is_none());
        assert_eq!(
            f.url("a.msi"),
            "https://github.com/flyweightsoft/thumbi/releases/download/v0.2.2/a.msi"
        );
        let tgz = Feed::parse(
            r#"{"version":"0.2.2","files":{"Thumbi-0.2.2-linux-x86_64.tar.gz":{"sha256":"a","signature":"b"}}}"#,
        )
        .unwrap();
        assert_eq!(
            tgz.pick(Install::Archive, "x86_64").map(|p| p.0),
            Some("Thumbi-0.2.2-linux-x86_64.tar.gz")
        );
        assert!(tgz.pick(Install::Package, "x86_64").is_none());
        let yes = |_: &Path| true;
        assert_eq!(
            Install::of_linux(Path::new("/home/a/.local/bin/thumbi"), yes),
            Install::Archive
        );
        assert_eq!(
            Install::of_linux(Path::new("/home/a/.local/bin/thumbi"), |_| false),
            Install::Package
        );
        assert_eq!(
            Install::of_linux(Path::new("/usr/bin/thumbi"), yes),
            Install::Package
        );
        assert_eq!(
            Install::of_linux(Path::new("/home/a/thumbi"), yes),
            Install::Package
        );
        let pf = Path::new("C:/Program Files");
        assert_eq!(
            Install::of(Path::new("C:/Program Files/Thumbi/Thumbi.exe"), &[pf]),
            Install::Msi
        );
        assert_eq!(
            Install::of(Path::new("C:/Users/a/Thumbi/Thumbi.exe"), &[pf]),
            Install::Portable
        );
    }

    #[test]
    fn takes_only_a_signed_download() {
        let b64 = base64::engine::general_purpose::STANDARD;
        let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let public = b64.encode(pair.public_key().as_ref());
        let data = b"the new Thumbi";
        let good = Signed {
            sha256: hex::encode(Sha256::digest(data)),
            signature: b64.encode(pair.sign(data).as_ref()),
        };
        assert_eq!(verify_with(&public, data, &good), Ok(()));
        // A different file, or one signed by another key, is refused.
        assert!(verify_with(&public, b"something else", &good).is_err());
        let other = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8u8; 32]).unwrap();
        let forged = Signed {
            signature: b64.encode(other.sign(data).as_ref()),
            ..good.clone()
        };
        assert!(
            verify_with(&public, data, &forged)
                .unwrap_err()
                .contains("isn't signed")
        );
    }

    /// Sparkle's `sign_update` signs the way [`verify_with`] checks, with
    /// a throwaway key: `THUMBI_TEST_SPARKLE=<key file>|<signature>|<file>`
    /// (the key file as `sign_update --ed-key-file` reads it).
    #[test]
    #[ignore]
    fn reads_sparkle_signatures() {
        let v = std::env::var("THUMBI_TEST_SPARKLE").unwrap();
        let mut parts = v.split('|');
        let (key_file, signature, file) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let b64 = base64::engine::general_purpose::STANDARD;
        let seed = b64
            .decode(std::fs::read_to_string(key_file).unwrap().trim())
            .unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed[..32]).unwrap();
        let public = b64.encode(pair.public_key().as_ref());
        let public = public.as_str();
        let data = std::fs::read(file).unwrap();
        let signed = Signed {
            sha256: hex::encode(Sha256::digest(&data)),
            signature: signature.into(),
        };
        assert_eq!(verify_with(public, &data, &signed), Ok(()));
    }

    #[test]
    fn scripts_wait_then_reopen() {
        let exe = Path::new("C:/Users/o'neil/Thumbi/Thumbi.exe");
        let s = install_script(Install::Portable, 42, Path::new("C:/t/u.zip"), exe);
        assert!(s.contains("Wait-Process -Id 42"));
        assert!(s.contains("'C:/Users/o''neil/Thumbi/Thumbi.exe'"));
        assert!(s.contains("Thumbi.old.exe"));
        assert!(s.trim_end().ends_with('}'));
        let s = install_script(Install::Msi, 42, Path::new("C:/t/u.msi"), exe);
        assert!(s.contains("msiexec.exe -Verb RunAs") && s.contains("'/qn'"));
    }

    #[test]
    fn swaps_files_in_and_back_out() {
        let root = std::env::temp_dir().join(format!("thumbi-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (stage, prefix) = (root.join("stage"), root.join("prefix"));
        for d in [
            stage.join("bin"),
            stage.join("share/doc"),
            prefix.join("bin"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(prefix.join("bin/thumbi"), "old").unwrap();
        std::fs::write(prefix.join("bin/sqls"), "old sqls").unwrap();
        std::fs::write(stage.join("bin/thumbi"), "new").unwrap();
        std::fs::write(stage.join("bin/sqls"), "new sqls").unwrap();
        std::fs::write(stage.join("share/doc/NOTICE"), "notice").unwrap();
        swap_in(&stage, &prefix).unwrap();
        assert_eq!(
            std::fs::read_to_string(prefix.join("bin/thumbi")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(prefix.join("share/doc/NOTICE")).unwrap(),
            "notice"
        );
        assert!(!prefix.join("bin/thumbi.old").exists());

        // A failure part-way puts everything back.
        std::fs::create_dir_all(stage.join("bin")).unwrap();
        std::fs::write(stage.join("bin/sqls"), "newer sqls").unwrap();
        std::fs::write(stage.join("bin/thumbi"), "newer").unwrap();
        // (A file where a folder has to be made: that step fails.)
        std::fs::remove_dir_all(prefix.join("share")).unwrap();
        std::fs::write(prefix.join("share"), "in the way").unwrap();
        std::fs::create_dir_all(stage.join("share/doc")).unwrap();
        std::fs::write(stage.join("share/doc/NOTICE"), "n").unwrap();
        assert!(swap_in(&stage, &prefix).is_err());
        assert_eq!(
            std::fs::read_to_string(prefix.join("bin/thumbi")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(prefix.join("bin/sqls")).unwrap(),
            "new sqls"
        );
        assert!(!prefix.join("bin/sqls.old").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
