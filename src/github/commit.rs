//! What a linked folder has changed and not committed: listed, looked at,
//! and committed, only the files chosen. Nothing is pushed here.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::patch::{self, Line};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Edited,
    Deleted,
    /// Both sides of a merge changed it, and that isn't settled.
    Conflict,
}

/// A changed file.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// From the repository's top folder, with "/".
    pub path: String,
    pub kind: Kind,
    /// git doesn't know it yet.
    untracked: bool,
    /// Lines added and removed; `None` for what isn't text.
    pub lines: Option<(u32, u32)>,
}

impl Change {
    /// It may hold passwords or keys, so it isn't chosen until the user
    /// does. (One git has already is no news.)
    pub fn secret(&self) -> bool {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        let name = name.to_lowercase();
        let sample = [".example", ".sample", ".template", ".dist"]
            .iter()
            .any(|end| name.ends_with(end));
        self.kind == Kind::New
            && !sample
            && (name == ".env"
                || name.starts_with(".env.")
                || [".pem", ".key", ".p12", ".pfx", ".keystore"]
                    .iter()
                    .any(|end| name.ends_with(end))
                || ["id_rsa", "id_ed25519", "id_ecdsa", "credentials.json"]
                    .contains(&name.as_str()))
    }
}

/// The most of an unknown file that is read to show or count it.
const LARGEST: u64 = 1024 * 1024;

/// Run git; its output, or what it (or a hook) said, its last lines.
fn run(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        // (A file named "*.txt" is that file.)
        .arg("--literal-pathspecs")
        .args(args)
        // Hooks need node and friends.
        .env("PATH", crate::acp_registry::search_path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git couldn't be run: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // (It may stop before it has read all: then it says why.)
        let _ = stdin.write_all(input);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git couldn't be run: {e}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    if said.contains("Please tell me who you are") {
        return Err(
            "git doesn't know your name yet. In a terminal, set it with git config --global \
             user.name and user.email, then commit again."
                .into(),
        );
    }
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty() && !l.starts_with("hint:"))
        .collect();
    Err(match lines.len() {
        0 => "git failed.".to_string(),
        n => lines[n.saturating_sub(8)..].join("\n"),
    })
}

/// The repository's top folder: a linked folder may be inside it.
fn top(folder: &Path) -> Result<PathBuf, String> {
    let out = run(folder, &["rev-parse", "--show-toplevel"], b"")?;
    let path = String::from_utf8_lossy(&out);
    Ok(PathBuf::from(path.trim_end_matches(['\n', '\r'])))
}

/// What `git status --porcelain -z` lists, by path.
fn read_status(out: &str) -> Vec<Change> {
    let mut all: BTreeMap<String, Change> = BTreeMap::new();
    for entry in out.split('\0') {
        let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        // (Another repository inside this one; and one that was added and
        // is gone again.)
        if path.is_empty() || path.ends_with('/') || matches!(code, "AD" | "!!") {
            continue;
        }
        let untracked = code == "??";
        let kind = match code {
            "DD" | "AA" => Kind::Conflict,
            c if c.contains('U') => Kind::Conflict,
            "??" => Kind::New,
            c if c.contains('D') => Kind::Deleted,
            c if c.starts_with('A') => Kind::New,
            _ => Kind::Edited,
        };
        all.entry(path.to_string())
            // (Taken out of git, and there again.)
            .and_modify(|c| {
                c.kind = Kind::Edited;
                c.untracked |= untracked;
            })
            .or_insert(Change {
                path: path.to_string(),
                kind,
                untracked,
                lines: None,
            });
    }
    all.into_values().collect()
}

/// "3\t1\tsrc/a.rs", by path; "-" for what isn't text.
fn read_counts(out: &str) -> BTreeMap<&str, (u32, u32)> {
    out.split('\0')
        .filter_map(|entry| {
            let mut parts = entry.splitn(3, '\t');
            let (added, removed) = (parts.next()?, parts.next()?);
            Some((parts.next()?, (added.parse().ok()?, removed.parse().ok()?)))
        })
        .collect()
}

/// The text of a file git doesn't know, when it is text of a usual size.
fn text_of(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LARGEST {
        return None;
    }
    String::from_utf8(std::fs::read(path).ok()?)
        .ok()
        .filter(|t| !t.contains('\0'))
}

/// The files changed and not committed.
pub fn changes(folder: &Path) -> Result<Vec<Change>, String> {
    let top = top(folder)?;
    let status = run(
        &top,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
        b"",
    )?;
    let mut all = read_status(&String::from_utf8_lossy(&status));
    let counts = run(
        &top,
        &["diff", "--numstat", "-z", "--no-renames", "HEAD"],
        b"",
    )
    .unwrap_or_default();
    let counts = String::from_utf8_lossy(&counts).to_string();
    let counts = read_counts(&counts);
    for change in &mut all {
        change.lines = match change.untracked && change.kind == Kind::New {
            true => text_of(&top.join(&change.path)).map(|t| (t.lines().count() as u32, 0)),
            false => counts.get(change.path.as_str()).copied(),
        };
    }
    Ok(all)
}

/// A file's changes as text, from its first "@@"; empty when there are no
/// lines to show.
fn patch_of(top: &Path, change: &Change) -> String {
    let out = run(
        top,
        &[
            "diff",
            "--no-ext-diff",
            "--no-color",
            "--no-renames",
            "HEAD",
            "--",
            &change.path,
        ],
        b"",
    )
    .unwrap_or_default();
    let out = String::from_utf8_lossy(&out);
    match out.starts_with("@@ ") {
        true => out.to_string(),
        false => out
            .find("\n@@ ")
            .map_or_else(String::new, |at| out[at + 1..].to_string()),
    }
}

/// A file's changed lines, to draw.
pub fn lines(folder: &Path, change: &Change) -> Result<Vec<Line>, String> {
    let top = top(folder)?;
    if change.untracked && change.kind == Kind::New {
        let text = text_of(&top.join(&change.path)).unwrap_or_default();
        return Ok(patch::plain(&text, patch::Kind::Added));
    }
    Ok(patch::parse(&patch_of(&top, change)).0)
}

/// The changes of these files as text for the AI, no more than `most`
/// characters of them.
pub fn told(folder: &Path, chosen: &[Change], most: usize) -> Result<String, String> {
    let top = top(folder)?;
    let mut out = String::new();
    for change in chosen {
        let what = match change.kind {
            Kind::New => "new",
            Kind::Deleted => "deleted",
            _ => "edited",
        };
        out.push_str(&format!("\n=== {} ({what})\n", change.path));
        let left = most.saturating_sub(out.chars().count());
        if left == 0 {
            out.push_str("(left out: too much to show)\n");
            continue;
        }
        let text = match change.untracked && change.kind == Kind::New {
            true => text_of(&top.join(&change.path)).unwrap_or_default(),
            false => patch_of(&top, change),
        };
        if text.is_empty() {
            out.push_str("(no text to show)\n");
            continue;
        }
        out.extend(text.chars().take(left));
        if text.chars().count() > left {
            out.push_str("\n(cut here: too much to show)\n");
        }
    }
    Ok(out)
}

/// What the latest commits say, one a line: how they are worded here.
pub fn recent(folder: &Path) -> String {
    let out = run(folder, &["log", "-n", "10", "--format=- %s"], b"").unwrap_or_default();
    String::from_utf8_lossy(&out).trim_end().to_string()
}

/// Commit these files as they are on disk, and nothing else: what was
/// staged besides them stays staged. `on` is the branch the user saw.
pub fn commit(folder: &Path, on: &str, chosen: &[Change], message: &str) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("Say what the commit does.".into());
    }
    if chosen.is_empty() {
        return Err("Choose the files to commit.".into());
    }
    let top = top(folder)?;
    let now = run(&top, &["symbolic-ref", "--short", "-q", "HEAD"], b"").unwrap_or_default();
    let now = String::from_utf8_lossy(&now).trim().to_string();
    if now != on {
        return Err(format!(
            "The folder isn't on {on} any more, so nothing was committed. Open this again."
        ));
    }
    let merging = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"]
        .iter()
        .any(|head| run(&top, &["rev-parse", "-q", "--verify", head], b"").is_ok());
    if merging || changes(folder)?.iter().any(|c| c.kind == Kind::Conflict) {
        return Err(
            "A merge isn't finished in this folder. Finish it in your editor or a terminal first."
                .into(),
        );
    }
    let list = |of: &mut dyn Iterator<Item = &Change>| {
        let mut out = Vec::new();
        for change in of {
            out.extend_from_slice(change.path.as_bytes());
            out.push(0);
        }
        out
    };
    // git commits only files it knows: the new ones are added first, and
    // taken out again if there is no commit.
    let new = list(&mut chosen.iter().filter(|c| c.untracked));
    const FROM_INPUT: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    let undo = || {
        if !new.is_empty() {
            let _ = run(&top, &["reset", "-q", FROM_INPUT[0], FROM_INPUT[1]], &new);
        }
    };
    if !new.is_empty()
        && let Err(why) = run(&top, &["add", FROM_INPUT[0], FROM_INPUT[1]], &new)
    {
        undo();
        return Err(why);
    }
    let all = list(&mut chosen.iter());
    if let Err(why) = run(
        &top,
        &[
            "commit",
            "--quiet",
            "--only",
            "-m",
            message,
            FROM_INPUT[0],
            FROM_INPUT[1],
        ],
        &all,
    ) {
        undo();
        return Err(why);
    }
    Ok(match chosen.len() {
        1 => format!("1 file is committed to {on}."),
        n => format!("{n} files are committed to {on}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name that git would read as a pattern. (Windows has no `*` in names.)
    const ODD: &str = if cfg!(windows) { "[a].txt" } else { "*.txt" };

    fn git(dir: &Path, args: &[&str]) -> String {
        String::from_utf8(run(dir, args, b"").unwrap()).unwrap()
    }

    fn setup(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("thumbi-ci-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.name", "T"]);
        git(&dir, &["config", "user.email", "t@example.com"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        for file in ["a.txt", "b.txt", "gone.txt", "src/c.txt"] {
            std::fs::write(dir.join(file), "one\ntwo\n").unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "start"]);
        dir
    }

    fn pick(all: &[Change], paths: &[&str]) -> Vec<Change> {
        let picked: Vec<Change> = (all.iter())
            .filter(|c| paths.contains(&c.path.as_str()))
            .cloned()
            .collect();
        assert_eq!(picked.len(), paths.len(), "{all:?}");
        picked
    }

    #[test]
    fn only_the_chosen_files_are_committed() {
        let dir = setup("only");
        std::fs::write(dir.join("a.txt"), "one\n2\nthree\n").unwrap();
        std::fs::write(dir.join("b.txt"), "staged\n").unwrap();
        git(&dir, &["add", "b.txt"]);
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        // (Names that mean something to git or a shell are only names.)
        for new in ["new é.txt", ODD, "left.txt"] {
            std::fs::write(dir.join(new), "hello\n").unwrap();
        }
        // Seen from a folder inside the repository too.
        let inside = dir.join("src");
        let all = changes(&inside).unwrap();
        let said: Vec<_> = (all.iter())
            .map(|c| (c.path.as_str(), c.kind, c.lines))
            .collect();
        assert_eq!(
            said,
            [
                (ODD, Kind::New, Some((1, 0))),
                ("a.txt", Kind::Edited, Some((2, 1))),
                ("b.txt", Kind::Edited, Some((1, 2))),
                ("gone.txt", Kind::Deleted, Some((0, 2))),
                ("left.txt", Kind::New, Some((1, 0))),
                ("new é.txt", Kind::New, Some((1, 0))),
            ]
        );
        let chosen = pick(&all, &[ODD, "a.txt", "gone.txt", "new é.txt"]);
        let told = told(&inside, &chosen, 10_000).unwrap();
        assert!(told.contains("=== a.txt (edited)\n@@") && told.contains("+three"));
        assert!(!told.contains("staged"));
        let said = commit(&inside, "main", &chosen, "Tidy\n\n# kept\n").unwrap();
        assert_eq!(said, "4 files are committed to main.");
        let files = git(&dir, &["show", "--name-only", "--format=%B", "-z", "HEAD"]);
        assert!(files.starts_with("Tidy\n\n# kept"), "{files}");
        for file in [ODD, "a.txt", "gone.txt", "new é.txt"] {
            assert!(files.contains(file), "{file}: {files}");
        }
        assert!(!files.contains("b.txt") && !files.contains("left.txt"));
        // The rest is as it was: staged, and not known to git.
        assert_eq!(
            git(&dir, &["status", "--porcelain"]),
            "M  b.txt\n?? left.txt\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_commit_leaves_everything_as_it_was() {
        let dir = setup("refused");
        std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let before = git(&dir, &["status", "--porcelain"]);
        let all = changes(&dir).unwrap();
        assert!(commit(&dir, "main", &all, " \n").is_err());
        assert!(commit(&dir, "main", &[], "x").is_err());
        let why = commit(&dir, "other", &all, "x").unwrap_err();
        assert!(why.contains("isn't on other"), "{why}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let hook = dir.join(".git/hooks/pre-commit");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            std::fs::write(
                &hook,
                "#!/bin/sh\necho 'lint: a.txt:1 is wrong' >&2\nexit 1\n",
            )
            .unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            let why = commit(&dir, "main", &all, "x").unwrap_err();
            assert!(why.contains("lint: a.txt:1 is wrong"), "{why}");
        }
        assert_eq!(git(&dir, &["status", "--porcelain"]), before);
        assert_eq!(git(&dir, &["rev-list", "--count", "HEAD"]), "1\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_merge_is_not_committed_here() {
        let dir = setup("merge");
        git(&dir, &["switch", "-q", "-c", "side"]);
        std::fs::write(dir.join("a.txt"), "side\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "side"]);
        git(&dir, &["switch", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "main"]);
        assert!(run(&dir, &["merge", "side"], b"").is_err());
        let all = changes(&dir).unwrap();
        assert_eq!(all[0].kind, Kind::Conflict);
        let why = commit(&dir, "main", &all, "x").unwrap_err();
        assert!(why.contains("merge isn't finished"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_that_may_hold_secrets_are_told() {
        let new = |path: &str, kind| Change {
            path: path.into(),
            kind,
            untracked: kind == Kind::New,
            lines: None,
        };
        for path in [".env", "api/.env.local", "certs/server.KEY", "id_rsa"] {
            assert!(new(path, Kind::New).secret(), "{path}");
        }
        for path in [".env.example", "src/env.rs", "monkey.rs"] {
            assert!(!new(path, Kind::New).secret(), "{path}");
        }
        assert!(!new(".env", Kind::Edited).secret());
    }
}
