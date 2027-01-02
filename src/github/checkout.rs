//! A pull request's branch on this computer, to work on in an editor. It
//! is checked out into a git worktree beside a linked folder of its
//! repository, so the folder's own work is never touched. When GitHub says
//! it conflicts, its base is merged in without a commit, for the editor to
//! show the conflicts. Nothing is pushed or committed here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::create::Merged;
use super::open::named_remotes;
use crate::workspaces::CodeLink;

/// What to check out.
#[derive(Clone, Debug)]
pub struct Ask {
    /// The linked folder, a clone of the repository.
    pub folder: PathBuf,
    /// Its remote for the repository.
    pub remote: String,
    pub number: u32,
    /// The pull request's branch: "name", or "owner:name" from a fork.
    pub branch: String,
    pub base: String,
    /// GitHub can't merge it as it is.
    pub conflicts: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    /// The worktree, to open.
    pub path: PathBuf,
    /// What was done, in a sentence or two.
    pub said: String,
    /// The files that conflict, there.
    pub conflicted: Vec<String>,
}

/// A linked folder whose git remote is this repository ("owner/name"),
/// and that remote's name.
pub fn folder_for(links: &[CodeLink], repo: &str) -> Option<(PathBuf, String)> {
    crate::workspaces::code_folders(links)
        .into_iter()
        .filter(|p| p.is_dir())
        .find_map(|folder| {
            let remote = named_remotes(&folder)
                .into_iter()
                .find(|(_, r)| r.eq_ignore_ascii_case(repo))?
                .0;
            Some((folder, remote))
        })
}

/// A folder Open in Editor made beside a linked one, for a pull request.
#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    /// The linked folder it was made from.
    pub main: PathBuf,
    /// Its pull request's repository ("owner/name"), and number.
    pub repo: String,
    pub number: u32,
    /// Changes not committed (or a merge not finished): it isn't removed.
    pub changes: bool,
    /// Bytes, git's own files left out.
    pub size: u64,
}

/// The pull request folders made from this linked folder: its worktrees
/// beside it named `<name>-pr-<number>`.
pub fn folders(main: &Path) -> Vec<Folder> {
    let Some(name) = main.file_name().map(|n| n.to_string_lossy().to_string()) else {
        return Vec::new();
    };
    let parent = main.parent().unwrap_or(main);
    let remotes = super::open::named_remotes(main);
    let Ok(list) = git(main, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in list.lines() {
        let Some(path) = line.strip_prefix("worktree ").map(PathBuf::from) else {
            continue;
        };
        let number = path.file_name().and_then(|n| {
            n.to_str()?
                .strip_prefix(&format!("{name}-pr-"))?
                .parse()
                .ok()
        });
        let beside = path.parent().map(same) == Some(same(parent));
        let Some(number) = number.filter(|_| beside && path.is_dir()) else {
            continue;
        };
        // The remote its branch follows; else origin; else the first.
        let upstream = git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]).ok();
        let remote = upstream
            .as_deref()
            .and_then(|u| u.split_once('/'))
            .map(|(r, _)| r.to_string());
        let repo = remotes
            .iter()
            .find(|(r, _)| Some(r) == remote.as_ref())
            .or_else(|| remotes.iter().find(|(r, _)| r == "origin"))
            .or(remotes.first())
            .map(|(_, repo)| repo.clone())
            .unwrap_or_default();
        let changes = git(&path, &["status", "--porcelain"]).map_or(true, |s| !s.is_empty());
        out.push(Folder {
            size: size_of(&path),
            path,
            main: main.to_path_buf(),
            repo,
            number,
            changes,
        });
    }
    out
}

/// The branch a linked folder is on, and how far it is from its base.
#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    pub name: String,
    /// Its last commit.
    pub head: String,
    /// The remote it goes to, and that remote's repository ("owner/name").
    pub remote: String,
    pub repo: String,
    /// The remote's main branch, which a pull request would go into.
    pub base: String,
    /// Commits on it that aren't on the base.
    pub ahead: u32,
    /// Of those, the ones not pushed yet; all of them with no upstream.
    pub unpushed: u32,
    pub upstream: bool,
    /// Commits on its upstream it hasn't got, as last fetched.
    pub behind: u32,
    /// Changes not committed (a pull request leaves them out).
    pub changes: bool,
    /// What its commits say, the newest first: the title and the rest.
    pub commits: Vec<(String, String)>,
    /// The issue it was started for ("#12", or "owner/name#12").
    pub issue: Option<String>,
}

impl Branch {
    /// A pull request can be made of it.
    pub fn offers_pull(&self) -> bool {
        self.name != self.base && self.ahead > 0 && !self.repo.is_empty()
    }

    /// A title for its pull request: its commit's, or its name's.
    pub fn title(&self) -> String {
        match self.commits.as_slice() {
            [(subject, _)] => subject.clone(),
            _ => {
                let last = self.name.rsplit('/').next().unwrap_or(&self.name);
                // ("57-dark-mode": the issue's number is in the description.)
                let last = match (&self.issue, last.split_once('-')) {
                    (Some(_), Some((n, rest))) if n.bytes().all(|b| b.is_ascii_digit()) => rest,
                    _ => last,
                };
                let words = last.replace(['-', '_'], " ");
                let mut chars = words.trim().chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect(),
                    None => self.name.clone(),
                }
            }
        }
    }

    /// Its description: its commit's message, or what each commit says, and
    /// the issue it closes once it is merged.
    pub fn description(&self) -> String {
        let said = match self.commits.as_slice() {
            [(_, body)] => body.clone(),
            many => many
                .iter()
                .rev()
                .map(|(subject, _)| format!("- {subject}"))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        match &self.issue {
            Some(issue) if !mentions(&said, issue) => {
                format!("{said}\n\nCloses {issue}").trim_start().to_string()
            }
            _ => said,
        }
    }
}

/// It names the issue ("#12", and not only "#123").
fn mentions(text: &str, issue: &str) -> bool {
    text.match_indices(issue)
        .any(|(at, _)| !text[at + issue.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// A remote's main branch, as this clone knows it.
fn base_of(folder: &Path, remote: &str) -> Option<String> {
    git(
        folder,
        &[
            "symbolic-ref",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ],
    )
    .ok()
    .and_then(|b| b.split_once('/').map(|(_, b)| b.to_string()))
    .or_else(|| {
        ["main", "master"].into_iter().map(String::from).find(|b| {
            git(
                folder,
                &["rev-parse", "--verify", "-q", &format!("{remote}/{b}")],
            )
            .is_ok()
        })
    })
}

/// The setting that says which issue a branch was started for.
fn issue_key(branch: &str) -> String {
    format!("branch.{branch}.thumbiissue")
}

/// The issue a branch was started for ("owner/name#12").
fn issue_of(folder: &Path, branch: &str) -> Option<String> {
    git(folder, &["config", "--get", &issue_key(branch)])
        .ok()
        .filter(|i| !i.is_empty())
}

/// The issue to start on, and where.
#[derive(Clone, Debug)]
pub struct Start {
    /// The linked folder, a clone of the issue's repository.
    pub folder: PathBuf,
    /// Its remote for the repository.
    pub remote: String,
    /// "owner/name".
    pub repo: String,
    pub number: u32,
    pub title: String,
}

/// "57-dark-mode-for-the-grid", as GitHub names an issue's branch.
pub fn branch_name(number: u32, title: &str) -> String {
    let mut words = String::new();
    for word in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if !words.is_empty() && words.len() + word.len() > 48 {
            break;
        }
        if !words.is_empty() {
            words.push('-');
        }
        words.extend(word.chars().take(48).map(|c| c.to_ascii_lowercase()));
    }
    if words.is_empty() {
        words.push_str("issue");
    }
    format!("{number}-{words}")
}

/// Put the folder on a branch for the issue: the one it has already, here
/// or on the remote, or a new one from the newest main branch. Changes not
/// committed are never carried along: then nothing is done.
pub fn start(ask: &Start) -> Result<String, String> {
    let (folder, remote, n) = (ask.folder.as_path(), ask.remote.as_str(), ask.number);
    let mine = format!("{}#{n}", ask.repo);
    let wanted = branch_name(n, &ask.title);
    let named = |at: &str| -> Vec<String> {
        git(
            folder,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("{at}/{n}-*"),
            ],
        )
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix(&format!("{at}/")).map(String::from))
        .collect()
    };
    // (Its title may have changed since the branch was named.)
    let here = named("refs/heads").into_iter().find(|b| {
        *b == wanted || issue_of(folder, b).is_some_and(|i| i.eq_ignore_ascii_case(&mine))
    });
    let current = git(folder, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    let keep = |name: &str| {
        git(folder, &["config", &issue_key(name), &mine])
            .map(|_| ())
            .map_err(|why| format!("{name} couldn't be linked to #{n}: {why}"))
    };
    if let Some(name) = here.as_ref().filter(|b| Some(*b) == current.as_ref()) {
        keep(name)?;
        return Ok(format!("{name} is already checked out."));
    }
    let list = git(folder, &["worktree", "list", "--porcelain"])?;
    if let Some(path) = here.as_ref().and_then(|b| checked_out(&list, b)) {
        return Err(format!(
            "Its branch is checked out in another folder: {}.",
            path.display()
        ));
    }
    if !git(folder, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        let on = current.map_or_else(String::new, |b| format!(" on {b}"));
        return Err(format!(
            "{} has changes not committed{on}. Commit or stash them, then start again.",
            folder.display()
        ));
    }
    if let Some(name) = here {
        git(folder, &["switch", "--quiet", &name])?;
        keep(&name)?;
        return Ok(format!("Back on {name}."));
    }
    let old = match fetch(folder, remote) {
        Ok(()) => "",
        Err(_) => " GitHub couldn't be reached, so it starts from what was fetched last.",
    };
    let there = named(&format!("refs/remotes/{remote}"));
    let there = match there.as_slice() {
        [one] => Some(one.clone()),
        many => many.iter().find(|b| **b == wanted).cloned(),
    };
    if let Some(name) = there {
        let from = format!("{remote}/{name}");
        git(
            folder,
            &["switch", "--quiet", "--track", "-c", &name, &from],
        )?;
        keep(&name)?;
        return Ok(format!("On {name}, its branch on GitHub.{old}"));
    }
    let base = base_of(folder, remote)
        .ok_or_else(|| format!("The main branch of {remote} isn't known in this folder."))?;
    let from = format!("{remote}/{base}");
    git(
        folder,
        &["switch", "--quiet", "--no-track", "-c", &wanted, &from],
    )?;
    keep(&wanted)?;
    Ok(format!("{wanted} is made from {base}.{old}"))
}

/// The branch a folder is on; none when it isn't on one (or isn't a clone
/// with a remote).
pub fn branch(folder: &Path) -> Option<Branch> {
    let name = git(folder, &["symbolic-ref", "--short", "-q", "HEAD"]).ok()?;
    let remotes = super::open::named_remotes(folder);
    let upstream = git(folder, &["rev-parse", "--abbrev-ref", "@{upstream}"]).ok();
    let remote = upstream
        .as_deref()
        .and_then(|u| u.split_once('/'))
        .map(|(r, _)| r.to_string())
        .filter(|r| remotes.iter().any(|(n, _)| n == r))
        .or_else(|| {
            remotes
                .iter()
                .find(|(r, _)| r == "origin")
                .map(|(r, _)| r.clone())
        })
        .or_else(|| remotes.first().map(|(r, _)| r.clone()))?;
    let repo = remotes
        .iter()
        .find(|(r, _)| *r == remote)
        .map(|(_, repo)| repo.clone())
        .unwrap_or_default();
    let base = base_of(folder, &remote)?;
    let issue = issue_of(folder, &name)
        .and_then(|i| {
            i.rsplit_once('#')
                .map(|(of, n)| (of.to_string(), n.to_string()))
        })
        .map(|(of, n)| match of.eq_ignore_ascii_case(&repo) {
            true => format!("#{n}"),
            false => format!("{of}#{n}"),
        });
    let count = |range: &str| {
        git(folder, &["rev-list", "--count", range])
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    let ahead = count(&format!("{remote}/{base}..HEAD"));
    let (unpushed, behind) = match &upstream {
        Some(_) => (count("@{upstream}..HEAD"), count("HEAD..@{upstream}")),
        None => (ahead, 0),
    };
    let log = git(
        folder,
        &[
            "log",
            "--format=%s%x1f%b%x1e",
            "-n",
            "50",
            &format!("{remote}/{base}..HEAD"),
        ],
    )
    .unwrap_or_default();
    let commits = log
        .split('\x1e')
        .filter_map(|c| {
            let (subject, body) = c.trim().split_once('\x1f')?;
            Some((subject.trim().to_string(), body.trim().to_string()))
        })
        .collect();
    Some(Branch {
        head: git(folder, &["rev-parse", "HEAD"]).unwrap_or_default(),
        changes: git(folder, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty()),
        name,
        remote,
        repo,
        base,
        ahead,
        unpushed,
        upstream: upstream.is_some(),
        behind,
        commits,
        issue,
    })
}

impl Branch {
    /// It has commits to push and its upstream none it lacks (or it has no
    /// upstream yet, and isn't the base).
    pub fn can_push(&self) -> bool {
        self.unpushed > 0 && self.behind == 0 && (self.upstream || self.name != self.base)
    }

    /// Its upstream has new commits and it has none of its own to push, so
    /// they come in without a merge.
    pub fn can_pull(&self) -> bool {
        self.upstream && self.behind > 0 && self.unpushed == 0
    }

    /// Both: that is for a merge or a rebase, in a terminal.
    pub fn diverged(&self) -> bool {
        self.upstream && self.behind > 0 && self.unpushed > 0
    }
}

/// Ask the remote what is new, without changing the branch. Nothing waits
/// for a password; a remote that is slow or asks gives up.
pub fn fetch(folder: &Path, remote: &str) -> Result<(), String> {
    git_as(
        folder,
        &["fetch", "--quiet", "--no-tags", "--prune", remote],
        &[
            (
                "GIT_SSH_COMMAND",
                "ssh -o BatchMode=yes -o ConnectTimeout=10",
            ),
            ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
            ("GIT_HTTP_LOW_SPEED_TIME", "20"),
        ],
    )
    .map(|_| ())
}

/// Bring in the upstream's new commits, only where no merge is needed.
pub fn pull(folder: &Path, branch: &Branch) -> Result<String, String> {
    git(folder, &["pull", "--ff-only", "--no-rebase", "--quiet"])
        .map_err(|why| format!("{} wasn't pulled: {why}", branch.name))?;
    Ok(match branch.behind {
        1 => format!("1 new commit is pulled into {}.", branch.name),
        n => format!("{n} new commits are pulled into {}.", branch.name),
    })
}

/// Push a branch, following it from then on.
pub fn push(folder: &Path, branch: &Branch) -> Result<(), String> {
    git(folder, &["push", "-u", &branch.remote, &branch.name])
        .map(|_| ())
        .map_err(|why| format!("{} couldn't be pushed: {why}", branch.name))
}

/// Branches work goes on in after a pull request of theirs is merged.
const STAYING: [&str; 7] = [
    "main",
    "master",
    "dev",
    "develop",
    "staging",
    "production",
    "release",
];

/// Everything on the branch is in this merged pull request, so the branch
/// isn't needed any more.
pub fn is_finished(folder: &Path, branch: &Branch, pull: &Merged) -> bool {
    branch.name != branch.base
        && branch.name != pull.base
        && !STAYING.contains(&branch.name.as_str())
        && !branch.head.is_empty()
        && holds(folder, &pull.head, &branch.head)
}

/// `commit` is `head`, or is in its history. (One this clone hasn't got
/// can't be told: no.)
fn holds(folder: &Path, head: &str, commit: &str) -> bool {
    head == commit || git(folder, &["merge-base", "--is-ancestor", commit, head]).is_ok()
}

/// After its pull request is merged: go back to the branch it went into,
/// get what is new there, and remove the finished branch from this folder.
/// Changes not committed, or commits the pull request hasn't got, and
/// nothing is done.
pub fn finish(folder: &Path, seen: &Branch, pull: &Merged) -> Result<String, String> {
    let (name, remote) = (seen.name.as_str(), seen.remote.as_str());
    let now = branch(folder)
        .filter(|b| b.name == name)
        .ok_or_else(|| format!("The folder isn't on {name} any more, so nothing was changed."))?;
    if !is_finished(folder, &now, pull) {
        return Err(format!(
            "{name} has commits that aren't in #{}, so it stays as it is.",
            pull.number
        ));
    }
    if !git(folder, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err(format!(
            "{name} has changes not committed. Commit or stash them, then clean up again."
        ));
    }
    let offline = fetch(folder, remote).is_err();
    let known = |b: &str| {
        let at = format!("refs/remotes/{remote}/{b}");
        git(folder, &["rev-parse", "--verify", "-q", &at]).is_ok()
    };
    // (The branch it went into may be gone itself.)
    let base = match known(&pull.base) {
        true => pull.base.as_str(),
        false => now.base.as_str(),
    };
    let theirs = format!("{remote}/{base}");
    let list = git(folder, &["worktree", "list", "--porcelain"])?;
    if let Some(path) = checked_out(&list, base) {
        return Err(format!(
            "{base} is checked out in another folder ({}), so this one can't go to it.",
            path.display()
        ));
    }
    let here = format!("refs/heads/{base}");
    match git(folder, &["rev-parse", "--verify", "-q", &here]) {
        Ok(_) => git(folder, &["switch", "--quiet", base])?,
        Err(_) => git(
            folder,
            &["switch", "--quiet", "--track", "-c", base, &theirs],
        )?,
    };
    let updated = git(folder, &["merge", "--ff-only", "--quiet", &theirs]);
    let removed = git(folder, &["branch", "--quiet", "-D", name]);
    let mut said = match (&updated, offline) {
        (Ok(_), false) => format!("On {base}, with the latest from GitHub."),
        (Ok(_), true) => {
            format!("On {base}. GitHub couldn't be reached, so it may not be the latest.")
        }
        (Err(_), _) => {
            format!("On {base}. It has commits of its own, so the latest wasn't brought in.")
        }
    };
    said.push_str(&match removed {
        // (Its last commit, to bring it back with.)
        Ok(_) => format!(
            " {name} is removed (it was at {}).",
            now.head.get(..7).unwrap_or(&now.head)
        ),
        Err(why) => format!(" {name} wasn't removed: {why}"),
    });
    Ok(said)
}

/// A path as the system has it (/var is /private/var on macOS).
fn same(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// What a folder holds, in bytes; links aren't followed.
fn size_of(dir: &Path) -> u64 {
    let mut total = 0;
    let mut left = vec![dir.to_path_buf()];
    while let Some(dir) = left.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                left.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}

/// Remove a pull request folder. git refuses one with changes: they stay.
/// Its branch stays too, with any commits on it.
pub fn remove(folder: &Folder) -> Result<(), String> {
    let path = folder.path.to_string_lossy().to_string();
    git(&folder.main, &["worktree", "remove", &path])?;
    Ok(())
}

/// Run git in `dir`; its output, or what it said went wrong.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_as(dir, args, &[])
}

/// The same, with these in its environment.
fn git_as(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs(env.iter().copied())
        // Never wait for a password or an editor nobody sees.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git couldn't be run: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("hint:"))
        .unwrap_or("git failed");
    Err(line.trim_start_matches("fatal: ").to_string())
}

/// Where a branch is checked out, from `git worktree list --porcelain`.
fn checked_out(list: &str, branch: &str) -> Option<PathBuf> {
    let want = format!("branch refs/heads/{branch}");
    list.split("\n\n").find_map(|block| {
        let mut lines = block.lines();
        let path = lines.next()?.strip_prefix("worktree ")?;
        lines.any(|l| l == want).then(|| PathBuf::from(path))
    })
}

/// Check the pull request out, and merge its base in where it conflicts.
pub fn checkout(ask: &Ask) -> Result<Done, String> {
    let (n, remote, base) = (ask.number, ask.remote.as_str(), ask.base.as_str());
    let (fork, head) = match ask.branch.split_once(':') {
        Some((_, name)) => (true, name),
        None => (false, ask.branch.as_str()),
    };
    if head.is_empty() || base.is_empty() {
        return Err("GitHub didn't say which branches it is between.".into());
    }
    let local = if fork {
        format!("pr-{n}")
    } else {
        head.to_string()
    };
    // (Its own ref: a branch of the remote can't be in the way.)
    let pulled = format!("refs/thumbi/pull/{n}");
    let mut specs = vec![
        format!("+refs/pull/{n}/head:{pulled}"),
        format!("+refs/heads/{base}:refs/remotes/{remote}/{base}"),
    ];
    if !fork {
        specs.push(format!("+refs/heads/{head}:refs/remotes/{remote}/{head}"));
    }
    let mut fetch = vec!["fetch", "--quiet", "--no-tags", remote];
    fetch.extend(specs.iter().map(String::as_str));
    git(&ask.folder, &fetch).map_err(|e| format!("Couldn't fetch #{n} from {remote}: {e}"))?;
    let newest = if fork {
        pulled.clone()
    } else {
        format!("{remote}/{head}")
    };

    let list = git(&ask.folder, &["worktree", "list", "--porcelain"])?;
    let mut said = Vec::new();
    let (path, made) = match checked_out(&list, &local) {
        Some(path) => (path, false),
        None => {
            let name = ask
                .folder
                .file_name()
                .map_or("repo".into(), |n| n.to_string_lossy().to_string());
            let parent = ask.folder.parent().unwrap_or(&ask.folder);
            let path = parent.join(format!("{name}-pr-{n}"));
            if path.exists() {
                return Err(format!(
                    "{} is there already and isn't this branch's worktree. Move it away, \
                     then try again.",
                    path.display()
                ));
            }
            let at = path.to_string_lossy().to_string();
            let known = git(
                &ask.folder,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{local}"),
                ],
            )
            .is_ok();
            if known {
                git(&ask.folder, &["worktree", "add", "--quiet", &at, &local])?;
            } else if fork {
                git(
                    &ask.folder,
                    &["worktree", "add", "--quiet", "-b", &local, &at, &newest],
                )?;
            } else {
                git(
                    &ask.folder,
                    &[
                        "worktree", "add", "--quiet", "--track", "-b", &local, &at, &newest,
                    ],
                )?;
            }
            (path, !known)
        }
    };
    let merging = git(&path, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
    let clean = git(&path, &["status", "--porcelain"]).is_ok_and(|s| s.is_empty());
    // A worktree that was there has the newest commits if nothing is in
    // the way: work of its own stays as it is.
    if !made && !merging {
        let ahead = clean && git(&path, &["merge", "--ff-only", "--quiet", &newest]).is_err();
        if !clean || ahead {
            said.push(format!(
                "{local} has changes of its own there, so it wasn't updated."
            ));
        }
    }
    let (mut merged, mut refused) = (false, None);
    if ask.conflicts
        && !merging
        && git(&path, &["status", "--porcelain"]).is_ok_and(|s| s.is_empty())
    {
        let theirs = format!("{remote}/{base}");
        // git wants to know who merges, even when nothing is committed.
        // Where nobody was ever named, a stand-in does: the commit made
        // later is the user's own.
        let stand_in: &[(&str, &str)] = match git(&path, &["var", "GIT_COMMITTER_IDENT"]) {
            Ok(_) => &[],
            Err(_) => &[
                ("GIT_COMMITTER_NAME", "Thumbi"),
                ("GIT_COMMITTER_EMAIL", "thumbi@localhost"),
                ("GIT_AUTHOR_NAME", "Thumbi"),
                ("GIT_AUTHOR_EMAIL", "thumbi@localhost"),
            ],
        };
        match git_as(
            &path,
            &["merge", "--no-ff", "--no-commit", &theirs],
            stand_in,
        ) {
            Ok(_) => merged = true,
            Err(why) => refused = Some(why),
        }
    }
    let conflicted: Vec<String> = git(&path, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    let lead = match (conflicted.len(), merged || merging) {
        (0, true) => format!(
            "{base} merges into {local} without conflicts here. The merge is staged, \
             not committed."
        ),
        (0, false) => format!("{local} is checked out in {}.", path.display()),
        (1, _) => {
            format!("1 file conflicts with {base}. Fix it in the editor, then commit and push.")
        }
        (k, _) => {
            format!("{k} files conflict with {base}. Fix them in the editor, then commit and push.")
        }
    };
    said.insert(0, lead);
    // A merge that stopped short of its conflicts: why, in git's words.
    if let Some(why) = refused.filter(|_| conflicted.is_empty()) {
        said.push(format!("{base} couldn't be merged in: {why}"));
    }
    if fork && !conflicted.is_empty() {
        said.push(format!(
            "The branch is in a fork ({}): pushing to it needs its owner to allow edits.",
            ask.branch
        ));
    }
    Ok(Done {
        path,
        said: said.join(" "),
        conflicted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::Editor;

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn commit(dir: &Path, file: &str, text: &str, message: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        run(dir, &["add", "."]);
        run(dir, &["commit", "-q", "-m", message]);
    }

    /// A "GitHub" repository with a pull request #1 from `fix` that
    /// conflicts with main, and a clone of it.
    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("thumbi-co-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (hub, work) = (root.join("hub.git"), root.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        run(&root, &["init", "-q", "--bare", "-b", "main", "hub.git"]);
        run(&work, &["init", "-q", "-b", "main"]);
        commit(&work, "a.txt", "one\n", "start");
        run(&work, &["remote", "add", "origin", hub.to_str().unwrap()]);
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["checkout", "-q", "-b", "fix"]);
        commit(&work, "a.txt", "fixed\n", "fix");
        run(&work, &["push", "-q", "origin", "fix"]);
        run(&hub, &["update-ref", "refs/pull/1/head", "refs/heads/fix"]);
        run(&work, &["checkout", "-q", "main"]);
        commit(&work, "a.txt", "changed\n", "main moves on");
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["branch", "-q", "-D", "fix"]);
        let clone = root.join("app");
        run(&root, &["clone", "-q", hub.to_str().unwrap(), "app"]);
        (root, clone)
    }

    fn ask(clone: &Path, branch: &str, conflicts: bool) -> Ask {
        Ask {
            folder: clone.to_path_buf(),
            remote: "origin".into(),
            number: 1,
            branch: branch.into(),
            base: "main".into(),
            conflicts,
        }
    }

    #[test]
    fn a_branch_says_how_far_it_is_and_is_pushed() {
        let (root, clone) = setup("branch");
        // A GitHub remote, as linked folders have, that is the local one.
        let github = "git@github.com:acme/app.git";
        let hub = root.join("hub.git");
        run(
            &clone,
            &[
                "config",
                &format!("url.{}.insteadOf", hub.display()),
                github,
            ],
        );
        run(&clone, &["remote", "set-url", "origin", github]);
        // On the base: nothing to make a pull request of.
        let main = branch(&clone).unwrap();
        assert_eq!(
            (main.name.as_str(), main.base.as_str(), main.ahead),
            ("main", "main", 0)
        );
        // A new branch with two commits, not pushed.
        run(&clone, &["checkout", "-q", "-b", "feature/row-history"]);
        commit(&clone, "b.txt", "1\n", "Add the table");
        commit(&clone, "c.txt", "2\n", "Show it\n\nWith dates.");
        let b = branch(&clone).unwrap();
        assert_eq!(b.name, "feature/row-history");
        assert_eq!((b.remote.as_str(), b.base.as_str()), ("origin", "main"));
        assert_eq!(b.repo, "acme/app");
        assert!(b.offers_pull());
        assert_eq!(
            (b.ahead, b.unpushed, b.upstream, b.changes),
            (2, 2, false, false)
        );
        assert_eq!(b.title(), "Row history");
        assert_eq!(b.description(), "- Add the table\n- Show it");
        // Pushed: it follows the remote's from then on.
        push(&clone, &b).unwrap();
        let b = branch(&clone).unwrap();
        assert_eq!((b.ahead, b.unpushed, b.upstream), (2, 0, true));
        // One more, not pushed; and an edit not committed.
        commit(&clone, "d.txt", "3\n", "Sort it");
        std::fs::write(clone.join("d.txt"), "4\n").unwrap();
        let b = branch(&clone).unwrap();
        assert_eq!((b.ahead, b.unpushed, b.changes), (3, 1, true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_merged_branch_is_cleaned_up() {
        let (root, clone) = setup("finish");
        let github = "git@github.com:acme/app.git";
        let hub = root.join("hub.git").display().to_string();
        run(&clone, &["config", &format!("url.{hub}.insteadOf"), github]);
        run(&clone, &["remote", "set-url", "origin", github]);
        let on = || git(&clone, &["symbolic-ref", "--short", "HEAD"]).unwrap();
        run(&clone, &["checkout", "-q", "-b", "dark"]);
        commit(&clone, "dark.txt", "1\n", "Dark");
        let b = branch(&clone).unwrap();
        push(&clone, &b).unwrap();
        let pull = Merged {
            number: 7,
            head: b.head.clone(),
            base: "main".into(),
        };
        // Squashed into main on GitHub, and the branch deleted there.
        let work = root.join("work");
        commit(&work, "dark.txt", "1\n", "Dark (#7)");
        run(&work, &["push", "-q", "origin", "main", ":dark"]);
        let here = |file: &str| clone.join(file).exists();

        // A commit made after: it isn't in the pull request.
        commit(&clone, "more.txt", "1\n", "More");
        let more = branch(&clone).unwrap();
        assert!(!is_finished(&clone, &more, &pull));
        let why = finish(&clone, &more, &pull).unwrap_err();
        assert!(why.contains("aren't in #7"), "{why}");
        assert!(on() == "dark" && here("more.txt"));
        run(&clone, &["reset", "-q", "--hard", "HEAD~1"]);

        // Work not committed: nothing is touched.
        std::fs::write(clone.join("a.txt"), "mine\n").unwrap();
        let why = finish(&clone, &b, &pull).unwrap_err();
        assert!(why.contains("not committed"), "{why}");
        assert_eq!(on(), "dark");
        run(&clone, &["checkout", "-q", "a.txt"]);

        // A new file git doesn't know goes along.
        std::fs::write(clone.join("notes.txt"), "mine\n").unwrap();
        assert!(is_finished(&clone, &b, &pull));
        let said = finish(&clone, &b, &pull).unwrap();
        assert!(said.starts_with("On main, with the latest"), "{said}");
        assert!(said.contains(&format!("dark is removed (it was at {})", &b.head[..7])));
        assert_eq!(on(), "main");
        assert!(here("dark.txt") && here("notes.txt"));
        assert!(git(&clone, &["rev-parse", "--verify", "-q", "refs/heads/dark"]).is_err());
        // Main itself never is one to remove.
        let main = branch(&clone).unwrap();
        let pull = Merged {
            head: main.head.clone(),
            ..pull
        };
        assert!(!is_finished(&clone, &main, &pull));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_issue_is_started_on_a_branch_of_its_own() {
        let (root, clone) = setup("start");
        let ask = |title: &str| Start {
            folder: clone.clone(),
            remote: "origin".into(),
            repo: "acme/app".into(),
            number: 57,
            title: title.into(),
        };
        let on = || git(&clone, &["symbolic-ref", "--short", "HEAD"]).unwrap();
        // Work not committed stays where it is.
        std::fs::write(clone.join("a.txt"), "mine\n").unwrap();
        let why = start(&ask("Dark mode")).unwrap_err();
        assert!(why.contains("not committed on main"), "{why}");
        assert_eq!(on(), "main");
        let mine = std::fs::read_to_string(clone.join("a.txt")).unwrap();
        assert_eq!(mine, "mine\n");
        run(&clone, &["checkout", "-q", "a.txt"]);
        // From the newest main branch, wherever this folder is.
        let work = root.join("work");
        commit(&work, "new.txt", "1\n", "newer");
        run(&work, &["push", "-q", "origin", "main"]);
        run(&clone, &["checkout", "-q", "-b", "other"]);
        commit(&clone, "o.txt", "1\n", "other work");
        let said = start(&ask("Dark mode for the grid!")).unwrap();
        assert_eq!(said, "57-dark-mode-for-the-grid is made from main.");
        assert_eq!(on(), "57-dark-mode-for-the-grid");
        assert!(clone.join("new.txt").exists() && !clone.join("o.txt").exists());
        assert_eq!(issue_of(&clone, &on()).as_deref(), Some("acme/app#57"));
        // Again: it is there, and found when the issue's title changed.
        assert!(start(&ask("Other words")).unwrap().contains("already"));
        run(&clone, &["checkout", "-q", "other"]);
        let said = start(&ask("Other words")).unwrap();
        assert_eq!(said, "Back on 57-dark-mode-for-the-grid.");
        // One made on GitHub is followed.
        run(
            &work,
            &["push", "-q", "origin", "main:refs/heads/58-made-there"],
        );
        let there = Start {
            number: 58,
            ..ask("Made")
        };
        let said = start(&there).unwrap();
        assert_eq!(said, "On 58-made-there, its branch on GitHub.");
        let up = git(&clone, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
        assert_eq!(up.unwrap(), "origin/58-made-there");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_branch_is_named_after_its_issue() {
        assert_eq!(
            branch_name(7, "Fix: SSO on Safari (again)"),
            "7-fix-sso-on-safari-again"
        );
        assert_eq!(branch_name(7, "暗いモード"), "7-issue");
        let long = branch_name(7, &"word ".repeat(40));
        assert!(long.len() <= 52 && long.ends_with("word"), "{long}");
        assert!(branch_name(7, &"x".repeat(300)).len() <= 52);
    }

    #[test]
    fn a_started_branch_closes_its_issue() {
        let mut b = Branch {
            head: "abc".into(),
            name: "12-dark-mode".into(),
            remote: "origin".into(),
            repo: "acme/web".into(),
            base: "main".into(),
            ahead: 2,
            unpushed: 0,
            upstream: true,
            behind: 0,
            changes: false,
            commits: vec![("Two".into(), "".into()), ("One".into(), "".into())],
            issue: Some("#12".into()),
        };
        assert_eq!(b.title(), "Dark mode");
        assert_eq!(b.description(), "- One\n- Two\n\nCloses #12");
        b.commits = vec![("One".into(), "".into())];
        assert_eq!(b.description(), "Closes #12");
        b.commits = vec![("One".into(), "Fixes #12.".into())];
        assert_eq!(b.description(), "Fixes #12.");
        b.commits = vec![("One".into(), "As in #123.".into())];
        assert_eq!(b.description(), "As in #123.\n\nCloses #12");
        b.issue = None;
        assert_eq!(b.title(), "One");
    }

    #[test]
    fn a_branch_behind_its_upstream_is_pulled_and_one_ahead_pushed() {
        let (root, clone) = setup("behind");
        let other = root.join("other");
        let hub = root.join("hub.git");
        run(&root, &["clone", "-q", hub.to_str().unwrap(), "other"]);
        let github = "git@github.com:acme/app.git";
        let alias = format!("url.{}.insteadOf", hub.display());
        run(&clone, &["config", &alias, github]);
        run(&clone, &["remote", "set-url", "origin", github]);
        // Someone else pushes to main: once fetched, it is behind.
        commit(&other, "e.txt", "5\n", "Elsewhere");
        run(&other, &["push", "-q", "origin", "main"]);
        assert_eq!(branch(&clone).unwrap().behind, 0);
        fetch(&clone, "origin").unwrap();
        let b = branch(&clone).unwrap();
        assert_eq!((b.behind, b.unpushed), (1, 0));
        assert!(b.can_pull() && !b.can_push() && !b.diverged());
        assert_eq!(
            pull(&clone, &b).unwrap(),
            "1 new commit is pulled into main."
        );
        let b = branch(&clone).unwrap();
        assert_eq!((b.behind, b.unpushed), (0, 0));
        // One of its own: to push.
        commit(&clone, "f.txt", "6\n", "Here");
        let b = branch(&clone).unwrap();
        assert!(b.can_push() && !b.can_pull());
        // And one more elsewhere: both ways, for a terminal.
        commit(&other, "g.txt", "7\n", "There");
        run(&other, &["pull", "-q", "--no-rebase", "origin", "main"]);
        run(&other, &["push", "-q", "origin", "main"]);
        fetch(&clone, "origin").unwrap();
        let b = branch(&clone).unwrap();
        assert!(b.diverged() && !b.can_pull() && !b.can_push());
        assert!(pull(&clone, &b).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_commit_gives_its_title_and_message() {
        let b = Branch {
            head: "abc".into(),
            name: "fix/login".into(),
            remote: "origin".into(),
            repo: "acme/web".into(),
            base: "main".into(),
            ahead: 1,
            unpushed: 0,
            upstream: true,
            behind: 0,
            changes: false,
            commits: vec![("Fix the login loop".into(), "On Safari.".into())],
            issue: None,
        };
        assert!(b.offers_pull());
        assert_eq!(
            (b.title().as_str(), b.description().as_str()),
            ("Fix the login loop", "On Safari.")
        );
    }

    #[test]
    fn pull_request_folders_are_found_and_removed_when_clean() {
        let (root, clone) = setup("folders");
        // One left mid-merge, with its conflicts: kept.
        checkout(&ask(&clone, "fix", true)).unwrap();
        let found = folders(&clone);
        assert_eq!(found.len(), 1);
        let folder = &found[0];
        assert_eq!((folder.number, folder.changes), (1, true));
        assert!(folder.size > 0);
        assert!(remove(folder).is_err());
        assert!(folder.path.exists());
        // Finished: it goes, and its branch stays.
        run(&folder.path, &["merge", "--abort"]);
        assert!(!folders(&clone)[0].changes);
        remove(&folders(&clone)[0]).unwrap();
        assert!(!root.join("app-pr-1").exists());
        assert!(folders(&clone).is_empty());
        run(&clone, &["rev-parse", "--verify", "fix"]);
        // A folder of the same name that isn't a worktree isn't one.
        std::fs::create_dir_all(root.join("app-pr-2")).unwrap();
        assert!(folders(&clone).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_conflicting_pull_request_is_checked_out_with_its_conflicts() {
        let (root, clone) = setup("conflict");
        let done = checkout(&ask(&clone, "fix", true)).unwrap();
        assert_eq!(done.path, root.join("app-pr-1"));
        assert_eq!(done.conflicted, ["a.txt"], "{}", done.said);
        assert!(
            done.said.starts_with("1 file conflicts with main."),
            "{}",
            done.said
        );
        // Tracks the branch, so a push goes to the pull request.
        let upstream = git(&done.path, &["rev-parse", "--abbrev-ref", "@{u}"]).unwrap();
        assert_eq!(upstream, "origin/fix");
        // The folder itself is as it was.
        assert_eq!(git(&clone, &["status", "--porcelain"]).unwrap(), "");
        assert_eq!(git(&clone, &["branch", "--show-current"]).unwrap(), "main");
        // Asked again: the same worktree, the merge left as it is.
        let again = checkout(&ask(&clone, "fix", true)).unwrap();
        // (Where git says, which may be the same folder by another name.)
        let real = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(real(&again.path), real(&done.path));
        assert_eq!(again.conflicted, done.conflicted);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_without_conflicts_or_from_a_fork_is_only_checked_out() {
        let (root, clone) = setup("fork");
        let done = checkout(&ask(&clone, "someone:fix", false)).unwrap();
        assert!(done.conflicted.is_empty());
        assert_eq!(
            git(&done.path, &["branch", "--show-current"]).unwrap(),
            "pr-1"
        );
        // (git on Windows may end its lines with CRLF.)
        let text = std::fs::read_to_string(done.path.join("a.txt")).unwrap();
        assert_eq!(text.replace("\r\n", "\n"), "fixed\n");
        assert!(
            done.said.starts_with("pr-1 is checked out in"),
            "{}",
            done.said
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn something_else_in_the_way_is_not_touched() {
        let (root, clone) = setup("taken");
        std::fs::create_dir_all(root.join("app-pr-1")).unwrap();
        let err = checkout(&ask(&clone, "fix", false)).unwrap_err();
        assert!(err.contains("isn't this branch's worktree"), "{err}");
        let err = checkout(&Ask {
            remote: "nowhere".into(),
            ..ask(&clone, "fix", false)
        })
        .unwrap_err();
        assert!(err.starts_with("Couldn't fetch #1 from nowhere"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_folder_is_found_by_its_remote() {
        let (root, clone) = setup("find");
        let links = vec![CodeLink {
            path: clone.display().to_string(),
            editor: Editor::ALL[0],
        }];
        // (A local path isn't a GitHub remote.)
        assert_eq!(folder_for(&links, "acme/app"), None);
        run(
            &clone,
            &["remote", "add", "gh", "git@github.com:acme/app.git"],
        );
        assert_eq!(
            folder_for(&links, "Acme/App"),
            Some((clone.clone(), "gh".to_string()))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktrees_are_read_from_git() {
        let list = "worktree /a\nHEAD 1\nbranch refs/heads/main\n\n\
                    worktree /b\nHEAD 2\nbranch refs/heads/fix/x\n\nworktree /c\nHEAD 3\ndetached\n";
        assert_eq!(checked_out(list, "fix/x"), Some(PathBuf::from("/b")));
        assert_eq!(checked_out(list, "fix"), None);
    }
}
