//! Installed Tools: the commands a terminal on this computer can run,
//! where each one came from, the config the well-known tools keep in the
//! home folder, and what is wrong: links to files that are gone, files
//! that can't run, copies hidden by another earlier on the PATH, and PATH
//! folders that are missing or repeated.
//!
//! Nothing here runs the commands it finds. Versions come from what the
//! package managers leave on disk, and config files are only looked for,
//! never opened. The one program started is the user's own login shell,
//! once, to learn the PATH their terminal really has: an app opened from
//! the Dock or Finder only gets a bare one.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Where the PATH that was looked at came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathFrom {
    /// The login shell printed it (the shell's name).
    Shell(String),
    /// The shell didn't answer (why): the app's own PATH and the places
    /// tools usually live.
    Guess(String),
    /// No login shell to ask on this system: the app's own PATH.
    App,
}

impl PathFrom {
    pub fn describe(&self) -> String {
        match self {
            PathFrom::Shell(shell) => format!("The PATH your {shell} login shell sets up"),
            PathFrom::Guess(why) => {
                format!(
                    "Your shell didn't answer ({why}), so this is the app's own PATH and the usual places"
                )
            }
            PathFrom::App => "The PATH programs started from this app get".to_string(),
        }
    }
}

/// A folder on the PATH, in PATH order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub state: FolderState,
    /// The commands found in it.
    pub commands: usize,
    /// The system file that puts it on every PATH (`/etc/paths.d/…`),
    /// when one does.
    pub system: Option<PathBuf>,
}

impl Folder {
    /// Worth fixing: a folder the system itself lists may be missing.
    pub fn is_problem(&self) -> bool {
        match self.state {
            FolderState::Ok => false,
            FolderState::Missing => self.system.is_none(),
            _ => true,
        }
    }

    pub fn explain(&self) -> String {
        match (&self.state, &self.system) {
            (FolderState::Missing, Some(file)) => format!(
                "Listed by the system in {}; it's normal for it not to exist.",
                file.display()
            ),
            (state, _) => state.explain(),
        }
    }
}

/// The folders the system puts on every PATH (macOS `/etc/paths` and
/// `/etc/paths.d`), each with the file that lists it.
fn system_folders() -> HashMap<PathBuf, PathBuf> {
    let mut out = HashMap::new();
    if !cfg!(target_os = "macos") {
        return out;
    }
    let mut files = vec![PathBuf::from("/etc/paths")];
    if let Ok(entries) = std::fs::read_dir("/etc/paths.d") {
        let mut more: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        more.sort();
        files.extend(more);
    }
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for line in text.lines().map(str::trim).filter(|l| l.starts_with('/')) {
            out.entry(PathBuf::from(line))
                .or_insert_with(|| file.clone());
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderState {
    Ok,
    /// Nothing is there.
    Missing,
    /// It's a file, not a folder.
    NotFolder,
    /// Already on the PATH, at this place (counted from 1).
    Repeated(usize),
    /// Relative, or empty (the current folder): which programs run would
    /// depend on where the terminal is. Not looked in.
    Relative,
}

impl FolderState {
    pub fn label(&self) -> &'static str {
        match self {
            FolderState::Ok => "",
            FolderState::Missing => "Missing",
            FolderState::NotFolder => "Not a folder",
            FolderState::Repeated(_) => "Repeated",
            FolderState::Relative => "Relative",
        }
    }

    pub fn explain(&self) -> String {
        match self {
            FolderState::Ok => String::new(),
            FolderState::Missing => {
                "This folder doesn't exist. Something in your shell's startup files adds it; \
                 it can be taken out."
                    .to_string()
            }
            FolderState::NotFolder => "This is a file, not a folder.".to_string(),
            FolderState::Repeated(first) => format!(
                "Already on the PATH at place {first}. A startup file probably adds it each \
                 time it runs."
            ),
            FolderState::Relative => {
                "A relative entry: which program runs would depend on the folder the terminal \
                 is in. Not looked in."
                    .to_string()
            }
        }
    }
}

/// Why a command can't run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A link to a file that is gone (where it pointed).
    Dangling(PathBuf),
    /// The file is there but isn't marked as a program.
    NotExecutable,
    /// The `#!` line names a program that isn't installed.
    NoInterpreter(String),
}

impl Problem {
    pub fn label(&self) -> &'static str {
        match self {
            Problem::Dangling(_) => "Broken link",
            Problem::NotExecutable => "Can't run",
            Problem::NoInterpreter(_) => "Missing interpreter",
        }
    }
}

/// One file on the PATH.
#[derive(Clone, Debug)]
pub struct Command {
    pub name: String,
    /// Where it is in its PATH folder.
    pub path: PathBuf,
    /// The folder's place in [`Scan::folders`].
    pub folder: usize,
    /// Where the link leads, for a link.
    pub target: Option<PathBuf>,
    /// "Homebrew", "npm", "macOS"…
    pub source: &'static str,
    /// The formula, package, crate or app it belongs to.
    pub package: Option<String>,
    pub version: Option<String>,
    pub problem: Option<Problem>,
    /// Another copy earlier on the PATH runs instead of this one.
    pub hidden_by: Option<PathBuf>,
}

impl Command {
    /// Part of the operating system, not something the user added.
    pub fn is_system(&self) -> bool {
        is_system(self.source)
    }

    /// The shell would pick this file (it is there and marked as a
    /// program), whether or not it then works.
    fn found(&self) -> bool {
        !matches!(
            self.problem,
            Some(Problem::Dangling(_) | Problem::NotExecutable)
        )
    }

    /// What went wrong, in a sentence.
    pub fn explain(&self) -> String {
        let from = match (&self.package, self.source) {
            (Some(package), "App") => format!(" (from the {package} app)"),
            (Some(package), source) => format!(" ({source} {package})"),
            (None, _) => String::new(),
        };
        match &self.problem {
            Some(Problem::Dangling(to)) => format!(
                "Links to {}, which is gone{from}. It was probably uninstalled; the link \
                 is safe to remove.",
                to.display()
            ),
            Some(Problem::NotExecutable) => format!(
                "{} isn't marked as a program, so the shell skips it{from}.",
                self.target.as_deref().unwrap_or(&self.path).display()
            ),
            Some(Problem::NoInterpreter(what)) => {
                format!("It's a script that needs {what}, which isn't installed{from}.")
            }
            None => match &self.hidden_by {
                Some(winner) => format!(
                    "{} runs instead: it comes first on the PATH.",
                    winner.display()
                ),
                None => String::new(),
            },
        }
    }

    /// A command that fixes it, to copy into a terminal. Never run here.
    pub fn fix(&self) -> Option<String> {
        match &self.problem {
            Some(Problem::Dangling(_)) => Some(format!(
                "{}rm {}",
                sudo_for(self.path.parent()),
                quote(&self.path)
            )),
            Some(Problem::NotExecutable) => {
                let file = self.target.as_deref().unwrap_or(&self.path);
                Some(format!("{}chmod +x {}", sudo_for(Some(file)), quote(file)))
            }
            _ => None,
        }
    }
}

/// `sudo ` when the user can't change `path` themselves.
fn sudo_for(path: Option<&Path>) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let Some(path) = path else {
            return "";
        };
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return "";
        };
        // SAFETY: `c` is a valid NUL-terminated string for the call.
        if unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0 {
            ""
        } else {
            "sudo "
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        ""
    }
}

/// A path as one shell word.
fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+@:".contains(c))
    {
        return text.into_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A well-known tool and where it keeps its config, under the home folder.
pub struct Known {
    pub name: &'static str,
    /// Its commands: any one of them on the PATH counts as installed.
    pub commands: &'static [&'static str],
    /// Config files and folders, from the home folder (every system's
    /// places together: only those that exist are shown).
    pub paths: &'static [&'static str],
    /// The config can hold logins, tokens or keys. Never opened here.
    pub logins: bool,
}

const fn known(
    name: &'static str,
    commands: &'static [&'static str],
    paths: &'static [&'static str],
    logins: bool,
) -> Known {
    Known {
        name,
        commands,
        paths,
        logins,
    }
}

/// The tools whose config is looked for.
pub const KNOWN: &[Known] = &[
    // Clouds and hosting.
    known("AWS CLI", &["aws"], &[".aws"], true),
    known("Google Cloud", &["gcloud"], &[".config/gcloud"], true),
    known("Azure CLI", &["az"], &[".azure"], true),
    known("Oracle Cloud", &["oci"], &[".oci"], true),
    known(
        "DigitalOcean",
        &["doctl"],
        &["Library/Application Support/doctl", ".config/doctl"],
        true,
    ),
    known("Fly.io", &["flyctl", "fly"], &[".fly"], true),
    known(
        "Firebase",
        &["firebase"],
        &[".config/configstore/firebase-tools.json"],
        true,
    ),
    known("Heroku", &["heroku"], &[".netrc"], true),
    known("Supabase", &["supabase"], &[".supabase"], true),
    known(
        "Terraform",
        &["terraform"],
        &[".terraform.d", ".terraformrc"],
        true,
    ),
    known("Stripe", &["stripe"], &[".config/stripe"], true),
    known(
        "ngrok",
        &["ngrok"],
        &["Library/Application Support/ngrok", ".config/ngrok"],
        true,
    ),
    // Containers and Kubernetes.
    known("Docker", &["docker"], &[".docker"], true),
    known("kubectl", &["kubectl"], &[".kube"], true),
    known(
        "Helm",
        &["helm"],
        &["Library/Preferences/helm", ".config/helm"],
        false,
    ),
    known(
        "k9s",
        &["k9s"],
        &["Library/Application Support/k9s", ".config/k9s"],
        false,
    ),
    known("Minikube", &["minikube"], &[".minikube"], true),
    // Code hosts and version control.
    known(
        "Git",
        &["git"],
        &[".gitconfig", ".config/git", ".git-credentials"],
        true,
    ),
    known("GitHub CLI", &["gh"], &[".config/gh"], true),
    known(
        "GitLab CLI",
        &["glab"],
        &["Library/Application Support/glab-cli", ".config/glab-cli"],
        true,
    ),
    known("SSH", &["ssh"], &[".ssh"], true),
    // Languages and package managers.
    known("npm", &["npm"], &[".npmrc", ".npm"], true),
    known("Yarn", &["yarn"], &[".yarnrc", ".yarnrc.yml"], true),
    known(
        "pnpm",
        &["pnpm"],
        &["Library/pnpm", ".local/share/pnpm"],
        false,
    ),
    known("Bun", &["bun"], &[".bun", ".bunfig.toml"], false),
    known("Deno", &["deno"], &[".deno"], false),
    known("Cargo", &["cargo"], &[".cargo"], true),
    known("rustup", &["rustup"], &[".rustup"], false),
    known("uv", &["uv"], &[".config/uv"], false),
    known(
        "pip",
        &["pip3", "pip"],
        &[".config/pip", "Library/Application Support/pip", ".pip"],
        false,
    ),
    known("RubyGems", &["gem"], &[".gemrc", ".gem"], true),
    known(
        "Composer",
        &["composer"],
        &[".composer", ".config/composer"],
        true,
    ),
    known("Gradle", &["gradle"], &[".gradle"], true),
    known("Maven", &["mvn"], &[".m2"], true),
    known("Android tools", &["adb"], &[".android"], false),
    known("nvm", &["nvm"], &[".nvm"], false),
    known("rbenv", &["rbenv"], &[".rbenv"], false),
    known("pyenv", &["pyenv"], &[".pyenv"], false),
    known("mise", &["mise"], &[".config/mise"], false),
    // Databases.
    known(
        "PostgreSQL",
        &["psql"],
        &[".psqlrc", ".pgpass", ".pg_service.conf"],
        true,
    ),
    known("MySQL", &["mysql"], &[".my.cnf", ".mylogin.cnf"], true),
    known(
        "MongoDB Shell",
        &["mongosh"],
        &[".mongodb", ".mongoshrc.js"],
        false,
    ),
    known("Redis CLI", &["redis-cli"], &[".redisclirc"], true),
    // AI coding agents.
    known(
        "Claude Code",
        &["claude"],
        &[".claude", ".claude.json"],
        true,
    ),
    known("Codex", &["codex"], &[".codex"], true),
    known("Gemini CLI", &["gemini"], &[".gemini"], true),
    known("GitHub Copilot CLI", &["copilot"], &[".copilot"], true),
    known("Ollama", &["ollama"], &[".ollama"], false),
    // Shells and editors.
    known(
        "zsh",
        &["zsh"],
        &[".zshenv", ".zprofile", ".zshrc", ".zlogin"],
        false,
    ),
    known(
        "bash",
        &["bash"],
        &[".bash_profile", ".bashrc", ".profile"],
        false,
    ),
    known("fish", &["fish"], &[".config/fish"], false),
    known("Starship", &["starship"], &[".config/starship.toml"], false),
    known("tmux", &["tmux"], &[".tmux.conf", ".config/tmux"], false),
    known("Vim", &["vim"], &[".vimrc", ".vim"], false),
    known("Neovim", &["nvim"], &[".config/nvim"], false),
    known("VS Code", &["code"], &[".vscode"], false),
    known("VSCodium", &["codium"], &[".vscode-oss"], false),
];

/// A known tool's config found on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFound {
    pub tool: &'static str,
    pub logins: bool,
    /// One of its commands is on the PATH.
    pub installed: bool,
    /// Its command is on the PATH but can't run (a broken link…).
    pub broken: bool,
    pub paths: Vec<PathBuf>,
}

/// Something the user installed: one per package, however many commands
/// it has. What Homebrew only pulled in for another formula isn't one.
#[derive(Clone, Debug)]
pub struct Tool {
    pub name: String,
    pub source: &'static str,
    pub version: Option<String>,
    /// When it was installed, or last updated.
    pub since: Option<SystemTime>,
    /// Its commands on the PATH (none for a shell plugin, say).
    pub commands: Vec<String>,
    /// None of its commands can run.
    pub broken: bool,
    /// What to show in the file manager.
    pub path: PathBuf,
}

/// Everything found.
#[derive(Clone, Debug)]
pub struct Scan {
    /// What the user installed, the newest first.
    pub tools: Vec<Tool>,
    /// Homebrew formulae that are only there for others.
    pub dependencies: usize,
    pub from: PathFrom,
    pub folders: Vec<Folder>,
    /// By name (case aside), then in PATH order.
    pub commands: Vec<Command>,
    pub configs: Vec<ConfigFound>,
    pub took: Duration,
}

impl Scan {
    /// Commands that can't run.
    pub fn broken(&self) -> impl Iterator<Item = &Command> {
        self.commands.iter().filter(|c| c.problem.is_some())
    }

    /// Copies that never run: another comes first.
    pub fn hidden(&self) -> impl Iterator<Item = &Command> {
        self.commands
            .iter()
            .filter(|c| c.problem.is_none() && c.hidden_by.is_some())
    }

    /// PATH folders that are missing, repeated…
    pub fn bad_folders(&self) -> impl Iterator<Item = &Folder> {
        self.folders.iter().filter(|f| f.is_problem())
    }

    /// Broken commands and bad folders (hidden copies are only noted).
    pub fn problem_count(&self) -> usize {
        self.broken().count() + self.bad_folders().count()
    }

    /// How many command names the terminal can run.
    pub fn names(&self) -> usize {
        self.commands
            .iter()
            .filter(|c| c.found())
            .map(|c| c.name.as_str())
            .collect::<HashSet<_>>()
            .len()
    }

    /// Each source with its number of commands, the largest first.
    pub fn sources(&self) -> Vec<(&'static str, usize)> {
        let mut counts: HashMap<&'static str, usize> = HashMap::new();
        for c in &self.commands {
            *counts.entry(c.source).or_default() += 1;
        }
        let mut out: Vec<_> = counts.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        out
    }
}

/// Look at this computer: the terminal's PATH, every command on it and
/// the known config. Takes a second or two (the shell starting); run it
/// off the UI thread.
pub fn scan() -> Scan {
    let started = Instant::now();
    let home = dirs::home_dir().unwrap_or_default();
    let (path, from) = terminal_path();
    let mut scan = scan_path(&path, &home);
    scan.from = from;
    scan.took = started.elapsed();
    scan
}

const START: &str = "__THUMBI_PATH_START__";
const END: &str = "__THUMBI_PATH_END__";

/// The PATH a terminal gets, and where it came from.
#[cfg(unix)]
fn terminal_path() -> (OsString, PathFrom) {
    let shell = login_shell();
    let name = shell
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "login".to_string());
    // Interactive too, as a terminal starts it: many put PATH in .zshrc
    // or .bashrc. Without -i if that hangs or fails.
    let mut why = String::new();
    for flags in [&["-l", "-i", "-c"][..], &["-l", "-c"][..]] {
        match ask_shell(&shell, flags, Duration::from_secs(6)) {
            Ok(path) => return (path, PathFrom::Shell(name)),
            Err(e) => why = e,
        }
    }
    // Only the places that exist: the guessed ones aren't the user's.
    let guess = std::env::split_paths(&crate::acp_registry::search_path())
        .filter(|d| d.is_dir())
        .collect::<Vec<_>>();
    (
        std::env::join_paths(guess).unwrap_or_default(),
        PathFrom::Guess(why),
    )
}

#[cfg(not(unix))]
fn terminal_path() -> (OsString, PathFrom) {
    (std::env::var_os("PATH").unwrap_or_default(), PathFrom::App)
}

/// The user's login shell: `$SHELL`, else the account's.
#[cfg(unix)]
fn login_shell() -> PathBuf {
    if let Some(shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
        return shell.into();
    }
    use std::os::unix::ffi::OsStrExt as _;
    // SAFETY: getpwuid returns null or a pointer to a record that stays
    // valid until the next call; the shell is copied out at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            let shell = std::ffi::CStr::from_ptr((*pw).pw_shell);
            if !shell.to_bytes().is_empty() {
                return PathBuf::from(std::ffi::OsStr::from_bytes(shell.to_bytes()));
            }
        }
    }
    PathBuf::from("/bin/sh")
}

/// Start `shell` with `flags` and a line that prints its PATH between
/// markers. Whatever its startup files print around them is ignored; the
/// shell and anything it started are stopped once the PATH is in, or
/// after `wait`.
#[cfg(unix)]
fn ask_shell(shell: &Path, flags: &[&str], wait: Duration) -> Result<OsString, String> {
    use std::io::Read as _;
    use std::os::unix::process::CommandExt as _;
    use std::process::Stdio;

    // (`printenv` is a program, so this reads the same in sh, zsh, bash,
    // fish and nu.)
    let line = format!("echo {START}; printenv PATH; echo {END}");
    let mut command = std::process::Command::new(shell);
    // A new terminal window on a Mac starts from this, not from the PATH
    // of whatever started the app (a terminal's own additions would show
    // up twice). Elsewhere the desktop session's PATH is the start.
    if cfg!(target_os = "macos") {
        command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    }
    let mut child = command
        .args(flags)
        .arg(line)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own process group, so whatever it starts stops with it.
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    let Some(mut out) = child.stdout.take() else {
        return Err("no output".to_string());
    };
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    // (A program the shell left running may hold the pipe open: the
    // thread gives up its text as soon as the end marker is in.)
    let _ = std::thread::Builder::new()
        .name("installed-path".into())
        .spawn(move || {
            let mut text = Vec::new();
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 || text.len() > (1 << 20) {
                    break;
                }
                text.extend_from_slice(&buf[..n]);
                if text.windows(END.len()).any(|w| w == END.as_bytes()) {
                    break;
                }
            }
            let _ = tx.send(text);
        });
    let got = rx.recv_timeout(wait);
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: signals the process group made for this child alone
        // (its leader isn't reaped yet, so the id is still ours).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.wait();
    let text = got.map_err(|_| format!("no answer in {} s", wait.as_secs()))?;
    between_markers(&String::from_utf8_lossy(&text))
        .map(OsString::from)
        .ok_or_else(|| "no PATH in its answer".to_string())
}

/// The PATH line between the markers.
fn between_markers(out: &str) -> Option<String> {
    let after = out.split_once(START)?.1;
    let body = after.split_once(END)?.0;
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// What identifies a file whatever path reaches it.
type FileId = (u64, u64);

#[cfg(unix)]
fn file_id(meta: &std::fs::Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt as _;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_id(_meta: &std::fs::Metadata) -> Option<FileId> {
    None
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &std::fs::Metadata) -> bool {
    true
}

/// A file in a PATH folder as a command name: on Windows only programs
/// (by `PATHEXT`), named without the extension.
#[cfg(windows)]
fn command_name(file: &str) -> Option<String> {
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let lower = file.to_ascii_lowercase();
    exts.split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .find(|e| lower.ends_with(e.as_str()) && lower.len() > e.len())
        .map(|e| file[..file.len() - e.len()].to_string())
}

#[cfg(not(windows))]
fn command_name(file: &str) -> Option<String> {
    (!file.starts_with('.')).then(|| file.to_string())
}

/// `link` read from a link in `base`, as a path, `..` worked out without
/// asking the file system (it may be gone).
fn lexical(base: &Path, link: &Path) -> PathBuf {
    let joined = if link.is_absolute() {
        link.to_path_buf()
    } else {
        base.join(link)
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// What the package managers left on disk, read once per scan.
struct Lookup {
    home: PathBuf,
    cargo_bin: PathBuf,
    /// Cargo-installed programs: name to (crate, version).
    crates: HashMap<String, (String, String)>,
    rustup: Option<FileId>,
}

/// The programs rustup puts in Cargo's folder (all one file).
const RUSTUP_PROXIES: &[&str] = &[
    "cargo",
    "cargo-clippy",
    "cargo-fmt",
    "cargo-miri",
    "clippy-driver",
    "rls",
    "rust-analyzer",
    "rust-gdb",
    "rust-gdbgui",
    "rust-lldb",
    "rustc",
    "rustdoc",
    "rustfmt",
    "rustup",
];

impl Lookup {
    fn new(home: &Path) -> Lookup {
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cargo"));
        let cargo_bin = cargo_home.join("bin");
        let rustup = std::fs::metadata(cargo_bin.join("rustup"))
            .ok()
            .and_then(|m| file_id(&m));
        Lookup {
            home: home.to_path_buf(),
            crates: read_crates(&cargo_home.join(".crates2.json")),
            cargo_bin,
            rustup,
        }
    }

    /// Where a command came from: source, package, version.
    fn attribute(
        &self,
        path: &Path,
        real: &Path,
        id: Option<FileId>,
    ) -> (&'static str, Option<String>, Option<String>) {
        let parts: Vec<String> = real
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let after = |name: &str| -> Option<(usize, String)> {
            let at = parts.iter().position(|p| p == name)?;
            Some((at, parts.get(at + 1)?.clone()))
        };
        if let Some((at, formula)) = after("Cellar") {
            return ("Homebrew", Some(formula), parts.get(at + 2).cloned());
        }
        if let Some((at, cask)) = after("Caskroom") {
            return ("Homebrew", Some(cask), parts.get(at + 2).cloned());
        }
        if let Some((at, first)) = after("node_modules") {
            let (package, root) = if first.starts_with('@') {
                match parts.get(at + 2) {
                    Some(second) => (format!("{first}/{second}"), at + 3),
                    None => (first, at + 2),
                }
            } else {
                (first, at + 2)
            };
            let folder: PathBuf = parts[..root].iter().collect();
            return (
                "npm",
                Some(package),
                package_version(&folder.join("package.json")),
            );
        }
        if path.parent() == Some(self.cargo_bin.as_path()) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if (id.is_some() && id == self.rustup) || RUSTUP_PROXIES.contains(&name.as_str()) {
                return ("rustup", None, None);
            }
            return match self.crates.get(&name) {
                Some((krate, version)) => ("Cargo", Some(krate.clone()), Some(version.clone())),
                None => ("Cargo", None, None),
            };
        }
        let window = |a: &str, b: &str| {
            parts
                .windows(3)
                .find(|w| w[0] == a && w[1] == b)
                .map(|w| w[2].clone())
        };
        if let Some(tool) = window("uv", "tools") {
            return ("uv", Some(tool), None);
        }
        if let Some(package) = window("pipx", "venvs") {
            return ("pipx", Some(package), None);
        }
        if parts.iter().any(|p| p == ".nvm") {
            let version = window("versions", "node").map(|v| v.trim_start_matches('v').to_string());
            return ("nvm", Some("node".to_string()), version);
        }
        if parts.iter().any(|p| p == "shims") {
            for (folder, manager) in [
                (".pyenv", "pyenv"),
                (".rbenv", "rbenv"),
                (".asdf", "asdf"),
                ("mise", "mise"),
            ] {
                if parts.iter().any(|p| p == folder) {
                    return (manager, None, None);
                }
            }
        }
        if parts.iter().any(|p| p == ".volta") {
            return ("Volta", None, None);
        }
        if parts.iter().any(|p| p == "mise") && parts.iter().any(|p| p == "installs") {
            return ("mise", None, None);
        }
        if let Some(app) = parts.iter().find(|p| p.ends_with(".app")) {
            return ("App", Some(app.trim_end_matches(".app").to_string()), None);
        }
        if real.starts_with("/opt/homebrew") || real.starts_with("/home/linuxbrew") {
            // (Some casks unpack into Homebrew's share folder.)
            return ("Homebrew", after("share").map(|(_, package)| package), None);
        }
        if real.starts_with(self.home.join("go")) {
            return ("Go", None, None);
        }
        if let Some(source) = system_source(path, real) {
            return (source, None, None);
        }
        ("Other", None, None)
    }
}

/// The operating system's own programs, or a system package manager's.
#[cfg(target_os = "macos")]
fn system_source(path: &Path, real: &Path) -> Option<&'static str> {
    const SYSTEM: &[&str] = &[
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/libexec",
        "/System",
        "/Library/Apple",
    ];
    SYSTEM
        .iter()
        .any(|s| path.starts_with(s) || real.starts_with(s))
        .then_some("macOS")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_source(path: &Path, real: &Path) -> Option<&'static str> {
    let any = |s: &str| path.starts_with(s) || real.starts_with(s);
    if any("/snap") {
        Some("Snap")
    } else if path.to_string_lossy().contains("flatpak") {
        Some("Flatpak")
    } else if any("/nix") {
        Some("Nix")
    } else if any("/bin") || any("/sbin") || any("/usr/bin") || any("/usr/sbin") {
        Some("System")
    } else {
        None
    }
}

#[cfg(windows)]
fn system_source(path: &Path, real: &Path) -> Option<&'static str> {
    let text = format!("{}|{}", path.display(), real.display()).to_ascii_lowercase();
    [
        ("windowsapps", "App alias"),
        ("scoop", "Scoop"),
        ("winget", "winget"),
        ("chocolatey", "Chocolatey"),
        ("\\windows\\", "Windows"),
        ("program files", "Program Files"),
    ]
    .into_iter()
    .find(|(part, _)| text.contains(part))
    .map(|(_, source)| source)
}

/// `"version"` from a package.json.
fn package_version(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("version")?.as_str().map(str::to_string)
}

/// Cargo's record of `cargo install`: each program to its crate and version.
fn read_crates(file: &Path) -> HashMap<String, (String, String)> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(file) else {
        return out;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(installs) = value.get("installs").and_then(|v| v.as_object()) else {
        return out;
    };
    for (key, install) in installs {
        // "ripgrep 14.1.0 (registry+https://…)"
        let mut words = key.split_whitespace();
        let (Some(krate), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        for bin in install
            .get("bins")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
            .filter_map(|b| b.as_str())
        {
            out.insert(bin.to_string(), (krate.to_string(), version.to_string()));
        }
    }
    out
}

/// What a script's `#!` line runs: an absolute path, or for `env` the
/// program it looks up. None for anything that isn't a script.
fn interpreter(file: &Path) -> Option<Interpreter> {
    use std::io::Read as _;
    let mut head = [0u8; 256];
    let mut f = std::fs::File::open(file).ok()?;
    let n = f.read(&mut head).ok()?;
    let head = &head[..n];
    if !head.starts_with(b"#!") {
        return None;
    }
    let line = head[2..].split(|b| *b == b'\n').next()?;
    let line = String::from_utf8_lossy(line);
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if first.ends_with("/env") {
        // `env -S node --flag`, `env FOO=1 node`: the first plain word.
        let program = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
        return Some(Interpreter::Named(program.to_string()));
    }
    Some(Interpreter::Path(PathBuf::from(first)))
}

enum Interpreter {
    Path(PathBuf),
    Named(String),
}

/// Look in every folder of `path` (as a PATH value).
pub fn scan_path(path: &std::ffi::OsStr, home: &Path) -> Scan {
    let lookup = Lookup::new(home);
    let listed = system_folders();
    let mut folders: Vec<Folder> = Vec::new();
    let mut first: HashMap<PathBuf, usize> = HashMap::new();
    // Per command, the file's id, and the program its `#!` line looks up.
    let mut found: Vec<(Command, Option<FileId>, Option<String>)> = Vec::new();
    for raw in std::env::split_paths(path) {
        let at = folders.len();
        let state = if raw.as_os_str().is_empty() || raw.is_relative() {
            FolderState::Relative
        } else if let Some(&was) = first.get(&raw) {
            FolderState::Repeated(was + 1)
        } else if !raw.exists() {
            FolderState::Missing
        } else if !raw.is_dir() {
            FolderState::NotFolder
        } else {
            FolderState::Ok
        };
        if !matches!(state, FolderState::Relative | FolderState::Repeated(_)) {
            first.insert(raw.clone(), at);
        }
        let mut commands = 0;
        if state == FolderState::Ok {
            for (command, id, needs) in look_in(&raw, at, &lookup) {
                commands += usize::from(command.found());
                found.push((command, id, needs));
            }
        }
        folders.push(Folder {
            system: listed.get(&raw).cloned(),
            path: raw,
            state,
            commands,
        });
    }

    // Scripts whose `env` program isn't anywhere on the PATH.
    let names: HashSet<String> = found
        .iter()
        .filter(|(c, _, _)| c.found())
        .map(|(c, _, _)| c.name.clone())
        .collect();
    for (command, _, needs) in &mut found {
        if let Some(program) = needs.take()
            && command.problem.is_none()
            && !names.contains(&program)
        {
            command.problem = Some(Problem::NoInterpreter(program));
        }
    }

    // The first copy the shell would pick hides the others (the same
    // file reached through two folders doesn't count).
    let mut winner: HashMap<String, (PathBuf, Option<FileId>, PathBuf)> = HashMap::new();
    for (command, id, _) in &mut found {
        if !command.found() {
            continue;
        }
        let real = command
            .target
            .clone()
            .unwrap_or_else(|| command.path.clone());
        match winner.get(&command.name) {
            None => {
                winner.insert(command.name.clone(), (command.path.clone(), *id, real));
            }
            Some((path, wid, wreal)) => {
                let same = match (id, wid) {
                    (Some(a), Some(b)) => a == b,
                    _ => real == *wreal,
                };
                if !same {
                    command.hidden_by = Some(path.clone());
                }
            }
        }
    }

    let mut commands: Vec<Command> = found.into_iter().map(|(c, _, _)| c).collect();
    commands.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.folder.cmp(&b.folder))
    });
    let present: HashSet<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    let configs = find_configs(home, &names, &present);
    let (tools, dependencies) = find_tools(&commands, &brew_prefixes());
    Scan {
        tools,
        dependencies,
        from: PathFrom::App,
        folders,
        commands,
        configs,
        took: Duration::ZERO,
    }
}

/// A source that is the operating system itself.
fn is_system(source: &str) -> bool {
    matches!(source, "macOS" | "System" | "Windows")
}

/// Where Homebrew may be.
fn brew_prefixes() -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    ["/opt/homebrew", "/usr/local", "/home/linuxbrew/.linuxbrew"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

/// The folders in `folder`, hidden ones aside.
fn subfolders(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, path)| !name.starts_with('.') && path.is_dir())
        .collect()
}

/// When a file or link (not what it leads to) was last written.
fn written(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).ok()?.modified().ok()
}

/// Homebrew's note about an installed formula: whether it was asked for,
/// and when it was installed.
fn receipt(file: &Path) -> Option<(bool, Option<SystemTime>)> {
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    // (An old receipt may not say: shown rather than lost.)
    let asked = value
        .get("installed_on_request")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let at = value
        .get("time")
        .and_then(|v| v.as_u64())
        .and_then(|secs| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs)));
    Some((asked, at))
}

/// What the user installed, and how many Homebrew formulae are only
/// there for others. Homebrew's own folders are read, as many formulae
/// put nothing on the PATH; everything else comes from the commands.
fn find_tools(commands: &[Command], prefixes: &[PathBuf]) -> (Vec<Tool>, usize) {
    let mut tools: Vec<Tool> = Vec::new();
    let mut dependencies = 0;
    let mut brewed: HashSet<String> = HashSet::new();
    // The apps casks brought, whose commands lead into /Applications.
    let mut cask_apps: HashSet<String> = HashSet::new();
    let brew_tool = |name: String, version, since, path, apps: &[String]| {
        let own: Vec<&Command> = commands
            .iter()
            .filter(|c| match (c.source, &c.package) {
                ("Homebrew", Some(package)) => *package == name,
                ("App", Some(app)) => apps.contains(app),
                _ => false,
            })
            .collect();
        Tool {
            broken: !own.is_empty() && own.iter().all(|c| c.problem.is_some()),
            commands: own.iter().map(|c| c.name.clone()).collect(),
            name,
            source: "Homebrew",
            version,
            since,
            path,
        }
    };
    for prefix in prefixes {
        for (name, folder) in subfolders(&prefix.join("Cellar")) {
            // Several versions may be kept: the newest stands for them.
            let versions: Vec<_> = subfolders(&folder)
                .into_iter()
                .filter_map(|(version, path)| {
                    let (asked, at) = receipt(&path.join("INSTALL_RECEIPT.json"))?;
                    Some((at, version, path, asked))
                })
                .collect();
            let asked = versions.iter().any(|v| v.3);
            let Some((at, version, path, _)) = versions.into_iter().max_by_key(|v| v.0) else {
                continue;
            };
            brewed.insert(name.clone());
            if asked {
                tools.push(brew_tool(name, Some(version), at, path, &[]));
            } else {
                dependencies += 1;
            }
        }
        // Casks are always asked for.
        for (name, folder) in subfolders(&prefix.join("Caskroom")) {
            let newest = subfolders(&folder)
                .into_iter()
                .map(|(version, path)| (written(&path), version, path))
                .max_by_key(|v| v.0);
            let Some((at, version, path)) = newest else {
                continue;
            };
            brewed.insert(name.clone());
            let apps: Vec<String> = subfolders(&path)
                .into_iter()
                .filter_map(|(n, _)| n.strip_suffix(".app").map(str::to_string))
                .collect();
            tools.push(brew_tool(name, Some(version), at, path, &apps));
            cask_apps.extend(apps);
        }
    }

    // The rest, a package at a time.
    let mut groups: HashMap<(&'static str, String), Vec<&Command>> = HashMap::new();
    for c in commands {
        // A link to nothing is what's left of a tool, not a tool.
        if c.is_system() || matches!(c.problem, Some(Problem::Dangling(_))) {
            continue;
        }
        let name = match &c.package {
            Some(package) => package.clone(),
            // One toolchain behind all of rustup's commands.
            None if c.source == "rustup" => "rustup".to_string(),
            None => c.name.clone(),
        };
        if (c.source == "Homebrew" && brewed.contains(&name))
            || (c.source == "App" && cask_apps.contains(&name))
        {
            continue;
        }
        groups.entry((c.source, name)).or_default().push(c);
    }
    for ((source, name), own) in groups {
        let mut names: Vec<String> = own.iter().map(|c| c.name.clone()).collect();
        names.dedup();
        tools.push(Tool {
            name,
            source,
            version: own.iter().find_map(|c| c.version.clone()),
            since: own.iter().filter_map(|c| written(&c.path)).max(),
            commands: names,
            broken: own.iter().all(|c| c.problem.is_some()),
            path: own[0].path.clone(),
        });
    }
    tools.sort_by(|a, b| {
        b.since
            .cmp(&a.since)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    (tools, dependencies)
}

/// The commands in one PATH folder.
fn look_in(
    folder: &Path,
    at: usize,
    lookup: &Lookup,
) -> Vec<(Command, Option<FileId>, Option<String>)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return out;
    };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = command_name(&file) else {
            continue;
        };
        let path = entry.path();
        let Ok(own) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let link = own.file_type().is_symlink();
        let meta = std::fs::metadata(&path);
        let (real, target, problem, id, is_file) = match &meta {
            Ok(meta) => {
                if meta.is_dir() {
                    continue;
                }
                let real = if link {
                    std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone())
                } else {
                    path.clone()
                };
                let problem = (!executable(meta)).then_some(Problem::NotExecutable);
                (
                    real.clone(),
                    link.then_some(real),
                    problem,
                    file_id(meta),
                    meta.is_file(),
                )
            }
            Err(_) if link => {
                let to = std::fs::read_link(&path)
                    .map(|l| lexical(folder, &l))
                    .unwrap_or_default();
                (
                    to.clone(),
                    Some(to.clone()),
                    Some(Problem::Dangling(to)),
                    None,
                    false,
                )
            }
            Err(_) => continue,
        };
        let (source, package, version) = lookup.attribute(&path, &real, id);
        let system = is_system(source);
        if problem.is_some() {
            // The system's own odd files can't be changed, and a plain
            // file with an extension (a README, a .plist) is no command.
            let named_file = !link && Path::new(&file).extension().is_some();
            if system || (problem == Some(Problem::NotExecutable) && named_file) {
                continue;
            }
        }
        // Scripts: is what their `#!` line runs there? (Not the system's.)
        let mut problem = problem;
        let mut needs = None;
        if problem.is_none() && is_file && !system {
            match interpreter(&real) {
                Some(Interpreter::Path(p)) if !p.exists() => {
                    problem = Some(Problem::NoInterpreter(p.display().to_string()));
                }
                Some(Interpreter::Named(program)) => needs = Some(program),
                _ => {}
            }
        }
        out.push((
            Command {
                name,
                path,
                folder: at,
                target,
                source,
                package,
                version,
                problem,
                hidden_by: None,
            },
            id,
            needs,
        ));
    }
    out
}

/// The known tools' config under `home`; `names` are the commands found.
/// `present` are all the names on the PATH, broken ones too.
fn find_configs(home: &Path, names: &HashSet<String>, present: &HashSet<&str>) -> Vec<ConfigFound> {
    let mut out: Vec<ConfigFound> = KNOWN
        .iter()
        .filter_map(|k| {
            let paths: Vec<PathBuf> = k
                .paths
                .iter()
                .map(|p| home.join(p))
                .filter(|p| std::fs::symlink_metadata(p).is_ok())
                .collect();
            let installed = k.commands.iter().any(|c| names.contains(*c));
            (!paths.is_empty()).then(|| ConfigFound {
                tool: k.name,
                logins: k.logins,
                installed,
                broken: !installed && k.commands.iter().any(|c| present.contains(c)),
                paths,
            })
        })
        .collect();
    out.sort_by_key(|c| c.tool.to_lowercase());
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    fn base() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "installed-test-{}",
            crate::workspaces::env::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn program(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn get<'a>(scan: &'a Scan, name: &str, folder: usize) -> &'a Command {
        scan.commands
            .iter()
            .find(|c| c.name == name && c.folder == folder)
            .unwrap_or_else(|| panic!("{name} in folder {folder}"))
    }

    #[test]
    fn finds_broken_hidden_and_well_kept_commands() {
        let dir = base();
        let (one, two) = (dir.join("one"), dir.join("two"));
        program(&one.join("tool"), "#!/bin/sh\necho one\n");
        program(&two.join("tool"), "#!/bin/sh\necho two\n");
        // Not a program, and a link to a file that is gone.
        std::fs::write(one.join("plain"), "data").unwrap();
        symlink("../gone/thing", one.join("dangling")).unwrap();
        // Scripts whose interpreter isn't there.
        program(&two.join("needs-node"), "#!/usr/bin/env node\n");
        program(&two.join("needs-path"), "#!/no/such/bin/python\n");
        program(&two.join("has-tool"), "#!/usr/bin/env -S tool --flag\n");
        // A text file with an extension is no command and no problem.
        std::fs::write(two.join("README.md"), "hi").unwrap();
        let path =
            std::env::join_paths([one.clone(), two.clone(), dir.join("missing"), one.clone()])
                .unwrap();
        let scan = scan_path(&path, &dir);

        assert_eq!(get(&scan, "tool", 0).hidden_by, None);
        assert_eq!(get(&scan, "tool", 1).hidden_by, Some(one.join("tool")));
        assert_eq!(get(&scan, "plain", 0).problem, Some(Problem::NotExecutable));
        assert_eq!(
            get(&scan, "dangling", 0).problem,
            Some(Problem::Dangling(dir.join("gone/thing")))
        );
        assert_eq!(
            get(&scan, "needs-node", 1).problem,
            Some(Problem::NoInterpreter("node".into()))
        );
        assert_eq!(
            get(&scan, "needs-path", 1).problem,
            Some(Problem::NoInterpreter("/no/such/bin/python".into()))
        );
        assert_eq!(get(&scan, "has-tool", 1).problem, None);
        assert!(!scan.commands.iter().any(|c| c.name == "README.md"));

        let states: Vec<_> = scan.folders.iter().map(|f| f.state.clone()).collect();
        assert_eq!(
            states,
            [
                FolderState::Ok,
                FolderState::Ok,
                FolderState::Missing,
                FolderState::Repeated(1)
            ]
        );
        // tool, has-tool, needs-node, needs-path (found); plain and the
        // link aren't.
        assert_eq!(scan.names(), 4);
        assert_eq!(scan.broken().count(), 4);
        assert_eq!(scan.hidden().count(), 1);
        assert_eq!(scan.problem_count(), 6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_same_file_twice_hides_nothing() {
        let dir = base();
        program(&dir.join("real/tool"), "#!/bin/sh\n");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        symlink(dir.join("real/tool"), dir.join("a/tool")).unwrap();
        let path = std::env::join_paths([dir.join("a"), dir.join("real")]).unwrap();
        let scan = scan_path(&path, &dir);
        assert_eq!(scan.hidden().count(), 0);
        assert_eq!(scan.names(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn says_where_a_command_came_from() {
        let dir = base();
        let brew = dir.join("homebrew");
        program(&brew.join("Cellar/helm/3.16.2/bin/helm"), "x");
        std::fs::create_dir_all(brew.join("bin")).unwrap();
        symlink("../Cellar/helm/3.16.2/bin/helm", brew.join("bin/helm")).unwrap();
        let npm = dir.join("npm");
        program(&npm.join("lib/node_modules/@angular/cli/bin/ng.js"), "x");
        std::fs::write(
            npm.join("lib/node_modules/@angular/cli/package.json"),
            r#"{"name":"@angular/cli","version":"21.1.2"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(npm.join("bin")).unwrap();
        symlink(
            "../lib/node_modules/@angular/cli/bin/ng.js",
            npm.join("bin/ng"),
        )
        .unwrap();
        // A link left by a package that was removed still says whose it was.
        symlink(
            "../lib/node_modules/code-server/out/entry.js",
            npm.join("bin/code-server"),
        )
        .unwrap();
        // Cargo: a crate's program, and rustup's proxy.
        let cargo = dir.join(".cargo");
        program(&cargo.join("bin/rg"), "x");
        program(&cargo.join("bin/rustup"), "x");
        std::fs::hard_link(cargo.join("bin/rustup"), cargo.join("bin/rustc")).unwrap();
        std::fs::write(
            cargo.join(".crates2.json"),
            r#"{"installs":{"ripgrep 14.1.0 (registry+https://x)":{"bins":["rg"]}}}"#,
        )
        .unwrap();
        // An app's command.
        program(&dir.join("Docker.app/Contents/bin/docker"), "x");
        std::fs::create_dir_all(dir.join("local")).unwrap();
        symlink(
            dir.join("Docker.app/Contents/bin/docker"),
            dir.join("local/docker"),
        )
        .unwrap();

        let path = std::env::join_paths([
            brew.join("bin"),
            npm.join("bin"),
            cargo.join("bin"),
            dir.join("local"),
        ])
        .unwrap();
        // (CARGO_HOME, if set for the test run, would point elsewhere.)
        if std::env::var_os("CARGO_HOME").is_some() {
            std::fs::remove_dir_all(dir).unwrap();
            return;
        }
        let scan = scan_path(&path, &dir);
        let what = |name: &str| {
            let c = scan.commands.iter().find(|c| c.name == name).unwrap();
            (c.source, c.package.clone(), c.version.clone())
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(what("helm"), ("Homebrew", some("helm"), some("3.16.2")));
        assert_eq!(what("ng"), ("npm", some("@angular/cli"), some("21.1.2")));
        assert_eq!(what("code-server"), ("npm", some("code-server"), None));
        assert_eq!(what("rg"), ("Cargo", some("ripgrep"), some("14.1.0")));
        assert_eq!(what("rustc"), ("rustup", None, None));
        assert_eq!(what("docker"), ("App", some("Docker"), None));
        let gone = scan
            .commands
            .iter()
            .find(|c| c.name == "code-server")
            .unwrap();
        assert!(
            gone.explain().contains("npm code-server"),
            "{}",
            gone.explain()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lists_what_was_asked_for_one_row_a_package() {
        let dir = base();
        let brew = dir.join("brew");
        let formula = |name: &str, version: &str, asked: bool, time: u64| {
            let at = brew.join("Cellar").join(name).join(version);
            program(&at.join("bin").join(name), "x");
            std::fs::write(
                at.join("INSTALL_RECEIPT.json"),
                format!(r#"{{"installed_on_request":{asked},"time":{time}}}"#),
            )
            .unwrap();
        };
        formula("helm", "3.17.0", true, 1_000);
        formula("helm", "3.18.4", true, 3_000);
        formula("openssl", "3.0", false, 2_000);
        // Asked for, with nothing on the PATH.
        formula("zsh-plugin", "1.0", true, 2_000);
        std::fs::create_dir_all(brew.join("Caskroom/ngrok/3.5.0")).unwrap();
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        symlink(brew.join("Cellar/helm/3.18.4/bin/helm"), bin.join("helm")).unwrap();
        symlink(
            brew.join("Cellar/openssl/3.0/bin/openssl"),
            bin.join("openssl"),
        )
        .unwrap();
        // A cask's app, with its command.
        program(&dir.join("Apps/Codium.app/bin/codium"), "x");
        std::fs::create_dir_all(brew.join("Caskroom/vscodium/1.9")).unwrap();
        symlink(
            dir.join("Apps/Codium.app"),
            brew.join("Caskroom/vscodium/1.9/Codium.app"),
        )
        .unwrap();
        symlink(dir.join("Apps/Codium.app/bin/codium"), bin.join("codium")).unwrap();
        // One package with two commands, and what's left of another.
        for name in ["one", "two"] {
            program(&dir.join("lib/node_modules/pair").join(name), "x");
            symlink(dir.join("lib/node_modules/pair").join(name), bin.join(name)).unwrap();
        }
        symlink(dir.join("lib/node_modules/gone/x"), bin.join("gone")).unwrap();
        program(&bin.join("mine"), "x");

        let path = std::env::join_paths([bin]).unwrap();
        let scan = scan_path(&path, &dir);
        let (tools, dependencies) = find_tools(&scan.commands, &[brew]);
        assert_eq!(dependencies, 1);
        let mut rows: Vec<_> = tools
            .iter()
            .map(|t| (t.name.as_str(), t.source, t.commands.join(" ")))
            .collect();
        // The old receipts come last, the newest of them first.
        assert_eq!(rows[4].0, "helm");
        assert_eq!(rows[5].0, "zsh-plugin");
        assert_eq!(tools[4].version.as_deref(), Some("3.18.4"));
        rows.sort();
        assert_eq!(
            rows,
            [
                ("helm", "Homebrew", "helm".to_string()),
                ("mine", "Other", "mine".to_string()),
                ("ngrok", "Homebrew", String::new()),
                ("pair", "npm", "one two".to_string()),
                ("vscodium", "Homebrew", "codium".to_string()),
                ("zsh-plugin", "Homebrew", String::new()),
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finds_config_and_notes_logins() {
        let dir = base();
        std::fs::create_dir_all(dir.join(".kube")).unwrap();
        std::fs::create_dir_all(dir.join(".config/gh")).unwrap();
        std::fs::write(dir.join(".gitconfig"), "").unwrap();
        program(&dir.join("bin/kubectl"), "x");
        // Firebase's command is there but isn't marked as a program.
        std::fs::create_dir_all(dir.join(".config/configstore")).unwrap();
        std::fs::write(dir.join(".config/configstore/firebase-tools.json"), "").unwrap();
        std::fs::write(dir.join("bin/firebase"), "").unwrap();
        let path = std::env::join_paths([dir.join("bin")]).unwrap();
        let scan = scan_path(&path, &dir);
        let tools: Vec<_> = scan
            .configs
            .iter()
            .map(|c| (c.tool, c.installed, c.broken, c.logins))
            .collect();
        assert_eq!(
            tools,
            [
                ("Firebase", false, true, true),
                ("Git", false, false, true),
                ("GitHub CLI", false, false, true),
                ("kubectl", true, false, true)
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fixes_are_commands_to_copy() {
        let dir = base();
        symlink("/nowhere/x", dir.join("gone it's")).unwrap();
        let c = Command {
            name: "x".into(),
            path: dir.join("gone it's"),
            folder: 0,
            target: Some("/nowhere/x".into()),
            source: "Other",
            package: None,
            version: None,
            problem: Some(Problem::Dangling("/nowhere/x".into())),
            hidden_by: None,
        };
        let fix = c.fix().unwrap();
        assert!(fix.ends_with(r"gone it'\''s'"), "{fix}");
        assert!(fix.starts_with("rm '"), "{fix}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_the_path_between_the_markers() {
        let out = format!("Welcome!\n{START}\n/a/bin:/b/bin\n{END}\nbye\n");
        assert_eq!(between_markers(&out).as_deref(), Some("/a/bin:/b/bin"));
        assert_eq!(between_markers("no markers"), None);
        assert_eq!(between_markers(&format!("{START}\n\n{END}")), None);
    }

    #[test]
    fn asks_a_real_shell_for_its_path() {
        let path = ask_shell(Path::new("/bin/sh"), &["-c"], Duration::from_secs(10)).unwrap();
        assert!(!path.is_empty());
        // A shell that never answers is given up on (the PATH line is
        // only its `$0` here).
        let started = Instant::now();
        let err = ask_shell(
            Path::new("/bin/sh"),
            &["-c", "sleep 30;"],
            Duration::from_millis(300),
        );
        assert!(err.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn works_out_links_without_the_file_system() {
        assert_eq!(
            lexical(Path::new("/usr/local/bin"), Path::new("../lib/x/./y.js")),
            PathBuf::from("/usr/local/lib/x/y.js")
        );
        assert_eq!(
            lexical(Path::new("/a"), Path::new("/b/c")),
            PathBuf::from("/b/c")
        );
    }
}
