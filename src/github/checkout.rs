//! A pull request's branch on this computer, to work on in an editor. It
//! is checked out into a git worktree beside a linked folder of its
//! repository, so the folder's own work is never touched. When GitHub says
//! it conflicts, its base is merged in without a commit, for the editor to
//! show the conflicts. Nothing is pushed or committed here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    links
        .iter()
        .filter(|l| !l.is_workspace_file())
        .map(|l| PathBuf::from(&l.path))
        .filter(|p| p.is_dir())
        .find_map(|folder| {
            let remote = named_remotes(&folder)
                .into_iter()
                .find(|(_, r)| r.eq_ignore_ascii_case(repo))?
                .0;
            Some((folder, remote))
        })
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
        assert_eq!(
            std::fs::read_to_string(done.path.join("a.txt")).unwrap(),
            "fixed\n"
        );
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
