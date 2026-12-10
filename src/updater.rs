//! In-app updates through Sparkle (macOS).
//!
//! Thumbi.app embeds Sparkle.framework (scripts/bundle.sh) and its Info.plist
//! points at the appcast published with each GitHub release (the release
//! workflow signs every update; the app takes only updates signed with the
//! key in assets/sparkle-public-key.txt). Sparkle checks once a day and
//! downloads new versions in the background; once one is ready it hands us
//! an "install now" block (`willInstallUpdateOnQuit`), which the status
//! bar's "Restart to Update" button calls. Ignored, the update installs when
//! Thumbi quits. "Check for Updates…" (menu / palette) runs Sparkle's own
//! interactive check with its standard windows.
//!
//! Your data stays: connections, settings and history live in the data
//! folder, outside the app that an update replaces, and passwords in the
//! keychain. Right before any update installs, the data folder's settings
//! are also copied to `backups/before-<version>` (see [`back_up_data`]).
//!
//! The bare `cargo run` binary has no bundle, so updates are off there.
//! `THUMBI_UPDATE_FEED=<url>` overrides the feed (local release testing);
//! `THUMBI_FAKE_UPDATE=<version>` shows the ready state without Sparkle.

use std::path::{Path, PathBuf};

use gpui_kit::*;

/// What the UI needs: whether updates work at all, and a ready update.
#[derive(Default)]
pub struct Updater {
    pub enabled: bool,
    /// Version of a downloaded update waiting for a restart.
    pub ready: Option<String>,
    /// The update has to be installed by hand (a Linux system package):
    /// `ready` names the version that is out.
    pub manual: bool,
}
impl Global for Updater {}

// (Elsewhere than macOS the early return can be the last statement.)
#[cfg_attr(not(target_os = "macos"), allow(clippy::needless_return))]
pub fn init(cx: &mut App) {
    cx.set_global(Updater::default());
    // `THUMBI_FAKE_UPDATE=0.2.0`: pretend an update is ready (UI checks).
    if let Some(v) = crate::env::var("FAKE_UPDATE") {
        cx.set_global(Updater {
            enabled: true,
            ready: Some(v),
            manual: crate::env::var_os("FAKE_MANUAL_UPDATE").is_some(),
        });
        return;
    }
    // Windows, Linux: our own check of the release feed (release builds).
    #[cfg(all(any(windows, target_os = "linux"), not(debug_assertions)))]
    own::start(cx);
    #[cfg(target_os = "macos")]
    if let Some(mut rx) = mac::start() {
        cx.global_mut::<Updater>().enabled = true;
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Some(version) = rx.recv().await {
                cx.update(|cx| {
                    cx.global_mut::<Updater>().ready = Some(version);
                    crate::menus::refresh(cx);
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<Updater>().is_some_and(|u| u.enabled)
}

pub fn ready(cx: &App) -> Option<String> {
    cx.try_global::<Updater>().and_then(|u| u.ready.clone())
}

/// The ready update is installed by hand (a Linux system package).
pub fn manual(cx: &App) -> bool {
    cx.try_global::<Updater>().is_some_and(|u| u.manual)
}

/// Look for an update now (menu / palette). macOS: Sparkle's interactive
/// check with its own windows. Windows, Linux: a check answered by a toast.
pub fn check_for_updates(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        mac::check();
    }
    #[cfg(any(windows, target_os = "linux"))]
    own::check(cx, true);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    let _ = cx;
}

/// Install the downloaded update now and relaunch.
pub fn restart_to_update(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        mac::install_now();
    }
    #[cfg(any(windows, target_os = "linux"))]
    own::install_now(cx);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    let _ = cx;
}

/// A toast in the main window (an update check's answer).
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn tell(cx: &mut App, ok: Option<bool>, msg: String) {
    if let Some(app) = cx
        .try_global::<crate::app::ThumbiHandle>()
        .map(|h| h.0.clone())
    {
        app.update(cx, |app, cx| {
            match ok {
                Some(ok) => app.toast(ok, msg),
                None => app.toast_info(msg),
            }
            cx.notify();
        });
    }
}

/// Folders of the data folder left out of the backup: local servers'
/// programs and databases, downloaded AI agents (an update touches neither),
/// downloaded updates, and the backups themselves.
const NOT_BACKED_UP: [&str; 4] = ["servers", "agents", "updates", "backups"];

/// Any other folder bigger than this is left out too (a backup is of
/// settings, not of downloads).
const BACKUP_FOLDER_MAX: u64 = 50 * 1024 * 1024;

/// How many backups are kept (the newest).
const BACKUPS_KEPT: usize = 3;

/// Copy the settings in data folder `dir` (connections, workspaces,
/// history, themes, …) to `dir/backups/before-<version>`, and remove all but
/// the newest few backups. Returns where it went.
pub fn back_up_data(dir: &Path, version: &str) -> std::io::Result<PathBuf> {
    let name: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let backups = dir.join("backups");
    let to = backups.join(format!("before-{name}"));
    if to.exists() {
        std::fs::remove_dir_all(&to)?;
    }
    std::fs::create_dir_all(&to)?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file = entry.file_name();
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let skip =
                NOT_BACKED_UP.iter().any(|s| file == *s) || size_of(&path) > BACKUP_FOLDER_MAX;
            if !skip {
                copy_dir(&path, &to.join(&file))?;
            }
        } else if kind.is_file() {
            std::fs::copy(&path, to.join(&file))?;
        }
    }
    // The newest few stay.
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&backups)?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("before-"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    for (_, old) in all.into_iter().skip(BACKUPS_KEPT) {
        if old != to {
            let _ = std::fs::remove_dir_all(old);
        }
    }
    Ok(to)
}

fn size_of(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size_of(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // (Not `super::*`: GPUI's own `test` attribute would shadow the standard one.)
    use super::back_up_data;

    #[test]
    fn backs_up_settings_and_keeps_the_newest() {
        let dir = std::env::temp_dir().join(format!("thumbi-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::create_dir_all(dir.join("servers/pg")).unwrap();
        std::fs::write(dir.join("connections.json"), "[1]").unwrap();
        std::fs::write(dir.join("themes/dark.json"), "{}").unwrap();
        std::fs::write(dir.join("servers/pg/data"), "big").unwrap();
        let to = back_up_data(&dir, "0.2.2").unwrap();
        assert_eq!(to, dir.join("backups/before-0.2.2"));
        assert_eq!(
            std::fs::read_to_string(to.join("connections.json")).unwrap(),
            "[1]"
        );
        assert!(to.join("themes/dark.json").exists());
        assert!(!to.join("servers").exists());
        assert!(!to.join("backups").exists());
        for v in ["0.2.3", "0.2.4", "0.2.5"] {
            std::thread::sleep(std::time::Duration::from_millis(20));
            back_up_data(&dir, v).unwrap();
        }
        let mut left: Vec<String> = std::fs::read_dir(dir.join("backups"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["before-0.2.3", "before-0.2.4", "before-0.2.5"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::sync::{Mutex, OnceLock};

    use block2::{Block, RcBlock};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol};
    use objc2::{AnyThread, class, define_class, msg_send};
    use objc2_foundation::NSString;
    use tokio::sync::mpsc;

    static READY: OnceLock<Mutex<mpsc::UnboundedSender<String>>> = OnceLock::new();

    thread_local! {
        // Sparkle holds its delegate weakly; both live for the whole run.
        static CONTROLLER: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
        static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
        static INSTALL_NOW: RefCell<Option<RcBlock<dyn Fn()>>> = const { RefCell::new(None) };
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; no Drop impl.
        #[unsafe(super(NSObject))]
        #[name = "ThumbiUpdaterDelegate"]
        struct Delegate;

        impl Delegate {
            /// An update finished downloading and will install on quit.
            /// Returning YES keeps Sparkle from prompting: we show our own
            /// button and call the block from it.
            #[unsafe(method(updater:willInstallUpdateOnQuit:immediateInstallationBlock:))]
            fn will_install_on_quit(&self, _updater: &AnyObject, item: &AnyObject, install: &Block<dyn Fn()>) -> Bool {
                let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
                INSTALL_NOW.with(|b| *b.borrow_mut() = Some(install.copy()));
                if let Some(tx) = READY.get() {
                    let _ = tx.lock().unwrap().send(version.map(|v| v.to_string()).unwrap_or_default());
                }
                Bool::YES
            }

            /// Right before an update installs, by any path (the button,
            /// quitting, Sparkle's own window): copy the data folder's
            /// settings aside first.
            #[unsafe(method(updater:willInstallUpdate:))]
            fn will_install(&self, _updater: &AnyObject, item: &AnyObject) {
                let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
                let version = version.map(|v| v.to_string()).unwrap_or_else(|| "update".into());
                if let Err(e) = super::back_up_data(&crate::db::app_dir(), &version) {
                    eprintln!("could not back up the data folder before updating: {e}");
                }
            }

            #[unsafe(method_id(feedURLStringForUpdater:))]
            fn feed_url(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
                crate::env::var("UPDATE_FEED").map(|s| NSString::from_str(&s))
            }
        }

        unsafe impl NSObjectProtocol for Delegate {}
    );

    /// Load the embedded framework and start the updater. None when not
    /// running from a bundle that ships Sparkle (e.g. `cargo run`).
    pub fn start() -> Option<mpsc::UnboundedReceiver<String>> {
        let exe = std::env::current_exe().ok()?;
        let framework = exe.parent()?.parent()?.join("Frameworks/Sparkle.framework");
        if !framework.exists() {
            return None;
        }
        let path = NSString::from_str(framework.to_str()?);
        let bundle: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(NSBundle), bundleWithPath: &*path] };
        let loaded: Bool = unsafe { msg_send![&*bundle?, load] };
        if !loaded.as_bool() {
            return None;
        }
        let cls = AnyClass::get(c"SPUStandardUpdaterController")?;

        let (tx, rx) = mpsc::unbounded_channel();
        READY.set(Mutex::new(tx)).ok()?;
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
        let controller: Option<Retained<AnyObject>> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![cls, alloc];
            msg_send![
                alloc,
                initWithStartingUpdater: Bool::YES,
                updaterDelegate: &*delegate,
                userDriverDelegate: std::ptr::null::<AnyObject>()
            ]
        };
        let controller = controller?;
        // Local release testing: look for the update right away.
        if crate::env::var_os("UPDATE_FEED").is_some() {
            let updater: Retained<AnyObject> = unsafe { msg_send![&*controller, updater] };
            let _: () = unsafe { msg_send![&*updater, checkForUpdatesInBackground] };
        }
        CONTROLLER.with(|c| *c.borrow_mut() = Some(controller));
        DELEGATE.with(|d| *d.borrow_mut() = Some(delegate));
        Some(rx)
    }

    pub fn check() {
        CONTROLLER.with(|c| {
            if let Some(controller) = c.borrow().as_ref() {
                let _: () = unsafe {
                    msg_send![&**controller, checkForUpdates: std::ptr::null::<AnyObject>()]
                };
            }
        });
    }

    pub fn install_now() {
        if let Some(block) = INSTALL_NOW.with(|b| b.borrow_mut().take()) {
            block.call(());
        }
    }
}

/// Thumbi's own updater, where Sparkle isn't (Windows, Linux): check the
/// release feed at start and then daily, download and verify the update in
/// the background, and install it on Restart to Update. A Linux system
/// package is only told that a new version is out.
#[cfg(any(windows, target_os = "linux"))]
mod own {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::Duration;

    use gpui_kit::*;

    use super::{Updater, tell};
    use crate::update_feed::{FEED_URL, Feed, Install};

    const VERSION: &str = env!("CARGO_PKG_VERSION");

    /// The verified download waiting for Restart to Update.
    static PENDING: Mutex<Option<(PathBuf, Install)>> = Mutex::new(None);

    fn updates_dir() -> PathBuf {
        crate::db::app_dir().join("updates")
    }

    #[cfg(windows)]
    fn install_kind(exe: &Path) -> Install {
        let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
            .collect();
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        Install::of(exe, &roots)
    }

    #[cfg(not(windows))]
    fn install_kind(exe: &Path) -> Install {
        // Writable: a file can be made there (and removed again).
        Install::of_linux(exe, |prefix| {
            let probe = prefix.join(".thumbi-update-probe");
            let ok = std::fs::write(&probe, b"").is_ok();
            let _ = std::fs::remove_file(&probe);
            ok
        })
    }

    #[cfg_attr(debug_assertions, allow(dead_code))]
    pub fn start(cx: &mut App) {
        cx.global_mut::<Updater>().enabled = true;
        cx.spawn(async move |cx: &mut AsyncApp| {
            // Not in the way of starting up; then once a day.
            cx.background_executor()
                .timer(Duration::from_secs(20))
                .await;
            loop {
                cx.update(|cx| check(cx, false));
                cx.background_executor()
                    .timer(Duration::from_secs(24 * 60 * 60))
                    .await;
            }
        })
        .detach();
    }

    /// Look for a newer release and download it. `asked`: the user asked,
    /// so "up to date" and failures are said too.
    pub fn check(cx: &mut App, asked: bool) {
        if let Some(version) = super::ready(cx) {
            if asked {
                let msg = if super::manual(cx) {
                    format!("Thumbi {version} is out: install it with your package manager.")
                } else {
                    "An update is ready: Restart to Update installs it.".into()
                };
                tell(cx, None, msg);
            }
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let install = install_kind(&exe);
        if asked {
            tell(cx, None, "Looking for an update…".into());
        }
        cx.spawn(async move |cx: &mut AsyncApp| {
            let found = crate::db::run_db(fetch(install)).await;
            cx.update(|cx| match found {
                Ok(Some((version, path))) => {
                    let updater = cx.global_mut::<Updater>();
                    updater.ready = Some(version);
                    updater.manual = path.is_none();
                    *PENDING.lock().unwrap() = path.map(|p| (p, install));
                    crate::menus::refresh(cx);
                    cx.refresh_windows();
                }
                Ok(None) if asked => tell(
                    cx,
                    Some(true),
                    format!("Thumbi {VERSION} is the newest version."),
                ),
                Err(e) if asked => tell(cx, Some(false), e),
                _ => {}
            });
        })
        .detach();
    }

    /// A newer release: its version and its file for this install,
    /// downloaded and verified (none for a system package, which only hears
    /// of it).
    async fn fetch(install: Install) -> Result<Option<(String, Option<PathBuf>)>, String> {
        let http = reqwest::Client::builder()
            .user_agent("Thumbi")
            .timeout(Duration::from_secs(15 * 60))
            .build()
            .map_err(|e| e.to_string())?;
        let answer = http
            .get(FEED_URL)
            .send()
            .await
            .map_err(|e| format!("Could not reach GitHub: {e}"))?;
        // A release without the feed (or none yet): nothing to update to.
        if answer.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let text = answer
            .error_for_status()
            .map_err(|e| format!("Could not read the update feed: {e}"))?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let feed = Feed::parse(&text)?;
        if !feed.is_newer(VERSION) {
            return Ok(None);
        }
        if install == Install::Package {
            return Ok(Some((feed.version.clone(), None)));
        }
        let Some((name, signed)) = feed.pick(install, std::env::consts::ARCH) else {
            return Ok(None);
        };
        let dir = updates_dir();
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| e.to_string())?;
        let path = dir.join(name);
        // Downloaded before (and still intact)?
        if let Ok(data) = tokio::fs::read(&path).await
            && crate::update_feed::verify(&data, signed).is_ok()
        {
            return Ok(Some((feed.version.clone(), Some(path))));
        }
        let data = http
            .get(feed.url(name))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| format!("Could not download the update: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("Could not download the update: {e}"))?;
        // Checked before it is ever written where the installer looks.
        crate::update_feed::verify(&data, signed)?;
        tokio::fs::write(&path, &data)
            .await
            .map_err(|e| format!("Could not save the update: {e}"))?;
        Ok(Some((feed.version.clone(), Some(path))))
    }

    /// Back up the data folder's settings, put the update in, and start
    /// Thumbi again.
    pub fn install_now(cx: &mut App) {
        let Some((file, install)) = PENDING.lock().unwrap().clone() else {
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let version = super::ready(cx).unwrap_or_else(|| "update".into());
        if let Err(e) = super::back_up_data(&crate::db::app_dir(), &version) {
            tell(
                cx,
                Some(false),
                format!("Could not back up your settings first, so the update waits: {e}"),
            );
            return;
        }
        match install {
            Install::Archive => install_archive(cx, &file, &exe),
            Install::Msi | Install::Portable => install_by_script(cx, install, &file, &exe),
            Install::Package => {}
        }
    }

    /// Linux, the tar.gz build: unpack beside its folder, swap the files in
    /// (a running program's files can be replaced), and open the new one.
    fn install_archive(cx: &mut App, file: &Path, exe: &Path) {
        let Some(prefix) = exe.parent().and_then(Path::parent) else {
            return;
        };
        let stage = prefix.join(".thumbi-update");
        let _ = std::fs::remove_dir_all(&stage);
        let unpacked = std::fs::create_dir_all(&stage)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let out = std::process::Command::new("tar")
                    .arg("-xzf")
                    .arg(file)
                    .arg("-C")
                    .arg(&stage)
                    .output()
                    .map_err(|e| e.to_string())?;
                if out.status.success() {
                    Ok(())
                } else {
                    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                }
            });
        let swapped = unpacked.and_then(|()| {
            if !stage.join("bin/thumbi").is_file() {
                return Err("the update has no bin/thumbi".into());
            }
            crate::update_feed::swap_in(&stage, prefix).map_err(|e| e.to_string())
        });
        let _ = std::fs::remove_dir_all(&stage);
        match swapped {
            Ok(()) => {
                let _ = std::fs::remove_file(file);
                match std::process::Command::new(exe).spawn() {
                    Ok(_) => cx.quit(),
                    Err(e) => tell(
                        cx,
                        Some(true),
                        format!("Updated. Open Thumbi again to use the new version ({e})."),
                    ),
                }
            }
            Err(e) => tell(
                cx,
                Some(false),
                format!("The update didn't go in, and this version is untouched: {e}"),
            ),
        }
    }

    /// Windows: a hidden PowerShell script installs the update once Thumbi
    /// has quit (and opens it again); then quit.
    fn install_by_script(cx: &mut App, install: Install, file: &Path, exe: &Path) {
        let script = updates_dir().join("install.ps1");
        let text = crate::update_feed::install_script(install, std::process::id(), file, exe);
        if let Err(e) = std::fs::write(&script, text) {
            tell(cx, Some(false), format!("Could not start the update: {e}"));
            return;
        }
        let mut command = std::process::Command::new("powershell.exe");
        command
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(&script);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            command.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
        }
        match command.spawn() {
            Ok(_) => cx.quit(),
            Err(e) => tell(cx, Some(false), format!("Could not start the update: {e}")),
        }
    }
}
