//! A workspace's open pull requests (child module of `app`): those of the
//! repositories its linked code comes from, and of the ones added by hand,
//! in one list. A click opens one on the review page. Everything here only
//! reads; see [`crate::github::open`].

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputEvent;
use gpui_kit::component::spinner::Spinner;

use super::board_view::reviewing::need_color;
use super::board_view::{cure, face, own_gh, tag};
use super::*;
use crate::github::checkout::{self, Branch, Folder};
use crate::github::create::{self, Made};
use crate::github::open::{self, Checks, Item, Need, Open, Review};
use crate::github::pull::Place;
use crate::github::{Problem, Source};
use crate::workspaces::Workspace;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};

/// How old the list gets before it is read again.
const STALE: Duration = Duration::from_secs(120);
/// How often a login that was missing is looked for again.
const RETRY: Duration = Duration::from_secs(10);
/// A row's height: its two lines and the room around them.
const ROW_H: f32 = 64.;
/// The same, in the strip beside a review.
const STRIP_ROW_H: f32 = 52.;

/// How often workspaces' pull requests are looked at for counting, and
/// how old a count gets before it is read again.
const COUNT_TICK: Duration = Duration::from_secs(30);
const RECOUNT: Duration = Duration::from_secs(5 * 60);

/// `THUMBI_RECOUNT_SECS`: count sooner (UI checks).
fn recount() -> Duration {
    crate::env::var("RECOUNT_SECS")
        .and_then(|s| s.parse().ok())
        .map_or(RECOUNT, Duration::from_secs)
}

/// What needed you when each workspace was last read, in every window:
/// notifications are for what is new since.
static KNOWN: std::sync::Mutex<BTreeMap<String, BTreeSet<String>>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Past this many at once, one notification says how many.
const TOLD_ONE_BY_ONE: usize = 3;

/// What newly needs you in a workspace since it was last read. The first
/// reading of a run only learns what there is: that much the badge says.
fn news<'a>(
    known: &mut BTreeMap<String, BTreeSet<String>>,
    workspace: &str,
    open: &'a Open,
) -> Vec<(&'a Item, Need)> {
    let now: Vec<(&Item, Need, String)> = open
        .pulls
        .iter()
        .filter_map(|p| {
            let need = p.need(&open.login)?;
            Some((p, need, format!("{}#{}:{need:?}", p.repo, p.number)))
        })
        .collect();
    let keys: BTreeSet<String> = now.iter().map(|(_, _, k)| k.clone()).collect();
    let Some(before) = known.insert(workspace.to_string(), keys) else {
        return Vec::new();
    };
    now.into_iter()
        .filter(|(_, _, k)| !before.contains(k))
        // (You just opened it: that it can be merged is no news.)
        .filter(|(p, need, _)| *need != Need::Merge || !p.waited_for_nothing())
        .map(|(p, need, _)| (p, need))
        .collect()
}

/// A notification's id: what its click opens.
fn notice_id(workspace: &str, pull: Option<&Item>) -> String {
    match pull {
        Some(p) => format!("pull|{workspace}|{}|{}", p.repo, p.number),
        None => format!("pulls|{workspace}"),
    }
}

/// Tell what newly needs you, in notifications, unless the workspace is
/// quiet. (Read on its page, it is only learnt.)
fn tell_news(w: &Workspace, open: &Open, tell: bool) {
    let new = news(&mut KNOWN.lock().unwrap(), &w.id, open);
    if !tell || w.pulls_quiet || new.is_empty() {
        return;
    }
    if new.len() <= TOLD_ONE_BY_ONE {
        for (p, need) in new {
            crate::notices::post(
                &notice_id(&w.id, Some(p)),
                &format!("{} #{} {}", p.repo, p.number, need.told()),
                &w.name,
                &p.title,
            );
        }
        return;
    }
    let mut names: Vec<String> = new
        .iter()
        .take(TOLD_ONE_BY_ONE)
        .map(|(p, _)| format!("{} #{}", p.repo, p.number))
        .collect();
    names.push(format!("and {} more", new.len() - TOLD_ONE_BY_ONE));
    crate::notices::post(
        &notice_id(&w.id, None),
        &format!("{} pull requests need you", new.len()),
        &w.name,
        &names.join(", "),
    );
}

/// What waits for you in a workspace's pull requests: how many pull
/// requests need each thing done (in [`Need::ALL`]'s order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts([usize; 5]);

impl Counts {
    fn of(open: &Open) -> Counts {
        let mut by = [0; 5];
        for need in open.needs() {
            if let Some(ix) = Need::ALL.iter().position(|n| *n == need) {
                by[ix] += 1;
            }
        }
        Counts(by)
    }

    fn total(self) -> usize {
        self.0.iter().sum()
    }

    /// "2 to review, 1 with failing checks".
    fn said(self) -> String {
        Need::ALL
            .iter()
            .zip(self.0)
            .filter(|(_, n)| *n > 0)
            .map(|(need, n)| need.counted(n))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The parts of the list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    /// Something waits for you to do it.
    Yours,
    /// Nothing for you to do yet: a review by someone else, or checks.
    Others,
    Drafts,
}

/// One row of the list.
#[derive(Clone, Copy)]
enum Row {
    /// The pull request folders' heading.
    Folders,
    /// One of them.
    Folder(usize),
    Head(Section, usize),
    /// What a section says when nothing is in it.
    Nothing(&'static str),
    Pull(usize),
}

/// The page, while it is open.
pub(super) struct PullsPage {
    /// Which opening of the page this is, for what comes back late.
    id: String,
    /// The workspace, by id.
    workspace: String,
    /// The profile whose login reads them (empty: this computer's).
    profile: String,
    /// Its repositories, and whether each comes from linked code.
    repos: Vec<(String, bool)>,
    read: Option<Result<Open, Problem>>,
    loading: bool,
    /// Counts the readings asked for: only the last one's answer is taken.
    turn: u64,
    asked: Instant,
    read_at: Option<chrono::DateTime<chrono::Local>>,
    search: Entity<InputState>,
    _search: Subscription,
    add: Entity<InputState>,
    _add: Subscription,
    /// The folders Open in Editor made, each with where its pull request
    /// is ("OPEN", "MERGED", "CLOSED"; empty when unknown). None until read.
    folders: Option<Vec<(Folder, String)>>,
    folders_turn: u64,
    /// Being removed.
    removing: BTreeSet<std::path::PathBuf>,
}

impl PullsPage {
    pub(super) fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    pub(super) fn loading(&self) -> bool {
        self.loading
    }
}

/// A pull request folder that can go: its pull request is done with, and
/// nothing in it is left uncommitted.
fn done_with((folder, state): &(Folder, String)) -> bool {
    !folder.changes && (state == "MERGED" || state == "CLOSED")
}

/// The repositories a workspace's pull requests come from: its linked
/// folders' GitHub remotes, then the ones added by hand.
pub(super) fn repos_of(w: &Workspace) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for folder in crate::workspaces::code_folders(&w.code) {
        for repo in open::remotes(&folder) {
            if !out.iter().any(|(r, _)| r.eq_ignore_ascii_case(&repo)) {
                out.push((repo, true));
            }
        }
    }
    for repo in &w.repos {
        if !out.iter().any(|(r, _)| r.eq_ignore_ascii_case(repo)) {
            out.push((repo.clone(), false));
        }
    }
    out
}

/// The same, with the repositories of its board's cards.
fn repos_with(w: &Workspace, cards: Option<&Vec<String>>) -> Vec<(String, bool)> {
    let mut out = repos_of(w);
    for repo in cards.into_iter().flatten() {
        if !out.iter().any(|(r, _)| r.eq_ignore_ascii_case(repo)) {
            out.push((repo.clone(), true));
        }
    }
    out
}

/// The login a workspace reads pull requests with: the one chosen for
/// them, else its board's, else this computer's.
pub(super) fn login_of(w: &Workspace) -> String {
    w.github
        .profile
        .clone()
        .or_else(|| w.board.as_ref().map(|b| b.profile.clone()))
        .filter(|p| p.is_empty() || w.environments.iter().any(|e| e.id == *p))
        .unwrap_or_default()
}

/// A notification's workspace, and its pull request if it is about one.
fn open_notice_parts(id: &str) -> Option<(String, Option<Place>)> {
    let mut parts = id.split('|');
    let (kind, workspace) = (parts.next()?, parts.next()?.to_string());
    let place = match kind {
        "pull" => {
            let (owner, repo) = parts.next()?.split_once('/')?;
            Some(Place {
                owner: owner.to_string(),
                repo: repo.to_string(),
                number: parts.next()?.parse().ok()?,
            })
        }
        "pulls" => None,
        _ => return None,
    };
    Some((workspace, place))
}

/// A pull request being made of a linked folder's branch.
pub(super) struct PrForm {
    /// The linked folder.
    path: String,
    branch: Branch,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    draft: bool,
    busy: bool,
}

/// See [`super::open_notice`].
pub(super) fn open_notice(id: String, may_open_window: bool, cx: &mut App) {
    let Some((workspace, place)) = open_notice_parts(&id) else {
        return;
    };
    let mains = crate::windows::mains(cx);
    let home = crate::windows::front(cx)
        .into_iter()
        .chain(mains)
        .find(|(_, app)| app.read(cx).screen == AppScreen::Connection);
    let Some((handle, app)) = home else {
        if may_open_window {
            crate::new_window(cx);
            cx.defer(move |cx| open_notice(id, false, cx));
        }
        return;
    };
    cx.activate(true);
    let _ = cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        app.update(cx, |this, cx| {
            this.open_noticed(&workspace, place, window, cx)
        });
    });
}

/// A branch's open pull request, as last read: what its line shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BranchPull {
    pub number: u32,
    pub draft: bool,
    pub checks: Option<Checks>,
    pub review: Option<Review>,
    pub conflicts: bool,
}

impl BranchPull {
    fn of(item: &Item) -> Self {
        BranchPull {
            number: item.number,
            draft: item.draft,
            checks: item.checks,
            review: item.review,
            conflicts: item.conflicts,
        }
    }

    /// Only its number known yet (it was just made).
    fn made(number: u32) -> Self {
        BranchPull {
            number,
            draft: false,
            checks: None,
            review: None,
            conflicts: false,
        }
    }

    /// Where it stands, in a few words, and the colour to show it in: the
    /// most pressing first. `None`: nothing to say yet.
    fn standing(
        &self,
        t: &gpui_kit::component::theme::Theme,
    ) -> Option<(IconName, Hsla, &'static str)> {
        let warn = t.warning;
        Some(if self.conflicts {
            (IconName::TriangleAlert, t.red, "Conflicts")
        } else if self.checks == Some(Checks::Failed) {
            (IconName::CircleX, t.red, "Checks failed")
        } else if self.review == Some(Review::Changes) {
            (IconName::CircleX, t.red, "Changes asked")
        } else if self.checks == Some(Checks::Running) {
            (IconName::Clock, warn, "Checks running")
        } else if self.draft {
            (IconName::Clock, t.muted_foreground, "Draft")
        } else if self.review == Some(Review::Required) {
            (IconName::Clock, warn, "Needs a review")
        } else if self.review == Some(Review::Approved) {
            (IconName::CircleCheck, t.green, "Approved")
        } else if self.checks == Some(Checks::Passed) {
            (IconName::CircleCheck, t.green, "Checks passed")
        } else {
            return None;
        })
    }

    /// All of it, for the tooltip.
    fn told(&self) -> String {
        let mut said = vec![format!("Its pull request #{}", self.number)];
        if self.draft {
            said.push("a draft".into());
        }
        if self.conflicts {
            said.push("conflicts with its base".into());
        }
        match self.checks {
            Some(Checks::Passed) => said.push("checks passed".into()),
            Some(Checks::Failed) => said.push("checks failed".into()),
            Some(Checks::Running) => said.push("checks running".into()),
            None => {}
        }
        match self.review {
            Some(Review::Approved) => said.push("approved".into()),
            Some(Review::Changes) => said.push("changes asked".into()),
            Some(Review::Required) => said.push("needs a review".into()),
            None => {}
        }
        format!("{}. Open it.", said.join(", "))
    }
}

impl ThumbiApp {
    /// Which branches of these repositories have an open pull request.
    fn learn_branches(&mut self, repos: &[String], open: &Open) {
        for repo in repos {
            let of: std::collections::HashMap<String, BranchPull> = open
                .pulls
                .iter()
                .filter(|p| p.repo.eq_ignore_ascii_case(repo))
                .map(|p| (p.head().to_string(), BranchPull::of(p)))
                .collect();
            self.open_branches.insert(repo.to_lowercase(), of);
        }
    }

    /// The open pull request of a branch, as last read.
    fn pull_of(&self, branch: &Branch) -> Option<&BranchPull> {
        self.open_branches
            .get(&branch.repo.to_lowercase())?
            .get(&branch.name)
    }

    /// Read the branches of the open workspace's linked folders.
    pub(super) fn load_branches(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let links = w.code.clone();
        // (What is new on GitHub, now and then: "3 behind" needs it.)
        let now = std::time::Instant::now();
        let stale = |path: &str| {
            self.fetched
                .get(path)
                .is_none_or(|at| now.duration_since(*at) > FETCH_EVERY)
        };
        let mut fetch: std::collections::HashSet<String> = std::collections::HashSet::new();
        for link in &links {
            for folder in link.folders() {
                let path = folder.to_string_lossy().to_string();
                if stale(&path) {
                    fetch.insert(path);
                }
            }
            if stale(&link.path) {
                fetch.insert(link.path.clone());
            }
        }
        for path in &fetch {
            self.fetched.insert(path.clone(), now);
        }
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (read, listed) = cx
                .background_executor()
                .spawn(async move {
                    // A workspace file's folders each have their branch.
                    let mut listed: Vec<(String, Vec<String>)> = Vec::new();
                    let mut paths: Vec<String> = Vec::new();
                    for link in &links {
                        if link.is_workspace_file() {
                            let folders: Vec<String> = link
                                .folders()
                                .iter()
                                .map(|f| f.to_string_lossy().to_string())
                                .collect();
                            paths.extend(folders.iter().cloned());
                            listed.push((link.path.clone(), folders));
                        } else {
                            paths.push(link.path.clone());
                        }
                    }
                    let read = paths
                        .into_iter()
                        .map(|p| {
                            let folder = std::path::Path::new(&p);
                            if fetch.contains(&p)
                                && let Some(b) = checkout::branch(folder)
                            {
                                // (Offline or refused: what was known stays.)
                                let _ = checkout::fetch(folder, &b.remote);
                            }
                            let branch = checkout::branch(folder);
                            (p, branch)
                        })
                        .collect::<Vec<_>>();
                    (read, listed)
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.learn_merged(&read, cx);
                let mut changed = false;
                for (path, folders) in listed {
                    if this.listed_folders.get(&path) != Some(&folders) {
                        this.listed_folders.insert(path, folders);
                        changed = true;
                    }
                }
                for (path, branch) in read {
                    if this.branches.get(&path) != Some(&branch) {
                        this.branches.insert(path, branch);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A linked folder's branch, and the button to make a pull request of
    /// it.
    pub(super) fn branch_of(&self, path: &str, ix: usize, cx: &mut Context<Self>) -> Option<Div> {
        let branch = self.branches.get(path)?.as_ref()?;
        let t = cx.theme();
        let muted = t.muted_foreground;
        let mut said = branch.name.clone();
        if branch.name != branch.base && branch.ahead > 0 {
            said.push_str(&format!(" · {} ahead", branch.ahead));
        }
        if branch.unpushed > 0 && branch.upstream {
            said.push_str(&format!(" · {} not pushed", branch.unpushed));
        }
        if branch.behind > 0 {
            said.push_str(&format!(" · {} behind", branch.behind));
        }
        let syncing = self.syncing.contains(path);
        let (pull_at, push_at) = (path.to_string(), path.to_string());
        let asking = self.pr_form.as_ref().is_some_and(|f| f.path == path);
        // (Merged: there is nothing to push or to ask for any more.)
        let merged = self.merged_view(path, branch, ix, cx);
        let done = merged.is_some();
        let commit = self.commit_button(path, branch, ix, cx);
        let at = path.to_string();
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(Icon::new(IconName::GitBranch).size(px(13.)))
                        .child(said),
                )
                .children(merged)
                .children(commit)
                .when_some(
                    self.pull_of(branch)
                        .filter(|_| branch.offers_pull() && !done)
                        .cloned(),
                    |d, pull| {
                        let n = pull.number;
                        let standing = pull.standing(cx.theme());
                        let place = branch.repo.split_once('/').map(|(owner, repo)| Place {
                            owner: owner.to_string(),
                            repo: repo.to_string(),
                            number: n,
                        });
                        let login = self
                            .collection_ix()
                            .map(|w| login_of(&self.workspaces[w]))
                            .unwrap_or_default();
                        d.child(
                            Button::new(("ws-code-open-pull", ix))
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::GitPullRequest).size(px(13.)))
                                .label(format!("#{n}"))
                                .tooltip(pull.told())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(place) = place.clone() {
                                        this.review_with(place, Some(login.clone()), window, cx);
                                    }
                                })),
                        )
                        .children(standing.map(|(icon, color, said)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(zrem(12.))
                                .text_color(color)
                                .child(Icon::new(icon).size(px(13.)))
                                .child(said)
                        }))
                    },
                )
                .when(branch.can_pull(), |d| {
                    d.child(
                        Button::new(("ws-code-git-pull", ix))
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::ArrowDown).size(px(13.)))
                            .label("Pull")
                            .tooltip(format!(
                                "Bring in {} from GitHub (no merge needed)",
                                count_of(branch.behind, "new commit")
                            ))
                            .loading(syncing)
                            .disabled(syncing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.sync_branch(&pull_at, true, cx)
                            })),
                    )
                })
                .when(branch.can_push() && !done, |d| {
                    d.child(
                        Button::new(("ws-code-git-push", ix))
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::ArrowUp).size(px(13.)))
                            .label("Push")
                            .tooltip(format!(
                                "Send {} to GitHub",
                                count_of(branch.unpushed, "commit")
                            ))
                            .loading(syncing)
                            .disabled(syncing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.sync_branch(&push_at, false, cx)
                            })),
                    )
                })
                .when(branch.diverged(), |d| {
                    d.child(
                        div()
                            .id(("ws-code-diverged", ix))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(zrem(12.))
                            .text_color(cx.theme().warning)
                            .child(Icon::new(IconName::TriangleAlert).size(px(13.)))
                            .child("Both changed")
                            .tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(
                                    "It has commits of its own and GitHub has new ones: \
                                     merge or rebase them in a terminal or your editor.",
                                )
                                .build(window, cx)
                            }),
                    )
                })
                .when(
                    branch.offers_pull() && !done && !asking && self.pull_of(branch).is_none(),
                    |d| {
                        d.child(
                            Button::new(("ws-code-pull", ix))
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::GitPullRequest).size(px(13.)))
                                .label("Create Pull Request")
                                .tooltip(format!(
                                    "Make a pull request of {} into {}",
                                    branch.name, branch.base
                                ))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.ask_pull_for(&at, window, cx)
                                })),
                        )
                    },
                ),
        )
    }

    /// Pull a linked folder's branch from GitHub, or push it there.
    fn sync_branch(&mut self, path: &str, pull: bool, cx: &mut Context<Self>) {
        let Some(branch) = self.branches.get(path).cloned().flatten() else {
            return;
        };
        if !self.syncing.insert(path.to_string()) {
            return;
        }
        cx.notify();
        let at = path.to_string();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let folder = std::path::PathBuf::from(&at);
            let done = cx
                .background_executor()
                .spawn(async move {
                    match pull {
                        true => checkout::pull(&folder, &branch),
                        false => checkout::push(&folder, &branch).map(|()| {
                            format!(
                                "{} is pushed to GitHub.",
                                count_of(branch.unpushed, "commit")
                            )
                        }),
                    }
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.syncing.remove(&at);
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(why) => this.toast(false, why),
                }
                this.load_branches(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask what the pull request is to say.
    fn ask_pull_for(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.branches.get(path).cloned().flatten() else {
            return;
        };
        let (title, body) = (branch.title(), branch.description());
        let title_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Title");
            st.set_value(title, window, cx);
            st
        });
        let body_input = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder("What it changes, and why (optional)");
            st.set_value(body, window, cx);
            st
        });
        title_input.update(cx, |st, cx| st.focus(window, cx));
        self.close_commit(cx);
        self.pr_form = Some(PrForm {
            path: path.to_string(),
            branch,
            title: title_input,
            body: body_input,
            draft: false,
            busy: false,
        });
        cx.notify();
    }

    /// Push the branch if it needs to be, make the pull request, and open
    /// it.
    fn create_pull(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| self.workspaces[ix].clone()) else {
            return;
        };
        let Some(form) = self.pr_form.as_mut().filter(|f| !f.busy) else {
            return;
        };
        let title = form.title.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.toast(false, "Give the pull request a title.");
            cx.notify();
            return;
        }
        form.busy = true;
        let branch = form.branch.clone();
        let folder = std::path::PathBuf::from(&form.path);
        let ask = create::Ask {
            repo: branch.repo.clone(),
            branch: branch.name.clone(),
            base: branch.base.clone(),
            title,
            body: form.body.read(cx).value().trim().to_string(),
            draft: form.draft,
        };
        let login = login_of(&w);
        let source = Source {
            profile: login.clone(),
            workspace: w,
        };
        let (path, repo_name) = (form.path.clone(), ask.repo.clone());
        let branch_name = ask.branch.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    if branch.unpushed > 0 || !branch.upstream {
                        checkout::push(&folder, &branch)?;
                    }
                    create::create(&source, &ask).map_err(|p| p.explain())
                })
                .await;
            let opened = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(form) = this.pr_form.as_mut().filter(|f| f.path == path) {
                    form.busy = false;
                }
                this.load_branches(cx);
                cx.notify();
                let (number, said) = match done {
                    Ok(Made::New(n)) => (n, format!("Pull request #{n} is made.")),
                    Ok(Made::There(n)) => (
                        n,
                        format!("This branch has a pull request already: #{n}. It is opened."),
                    ),
                    Err(why) => {
                        this.toast(false, format!("The pull request wasn't made. {why}"));
                        return None;
                    }
                };
                this.pr_form = None;
                this.open_branches
                    .entry(repo_name.to_lowercase())
                    .or_default()
                    .insert(branch_name.clone(), BranchPull::made(number));
                this.toast(true, said);
                let (owner, repo) = repo_name.split_once('/')?;
                let place = Place {
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    number,
                };
                Some((this.own_window?, place))
            });
            if let Ok(Some((handle, place))) = opened {
                let _ = cx.update_window(handle, |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.review_with(place, Some(login), window, cx)
                    });
                });
            }
        })
        .detach();
    }

    /// The form under a linked folder, while a pull request is made of it.
    /// Under a linked workspace file: each folder it lists that is on a
    /// branch, with what can be done with it (and the form, when asked).
    pub(super) fn listed_folder_rows(&self, ix: usize, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(link) = self
            .collection_ix()
            .and_then(|w| self.workspaces[w].code.get(ix))
        else {
            return Vec::new();
        };
        let Some(folders) = self.listed_folders.get(&link.path).cloned() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (j, folder) in folders.iter().enumerate() {
            // (Ids apart from the linked rows' own.)
            let id = 10_000 + ix * 100 + j;
            let Some(branch) = self.branch_of(folder, id, cx) else {
                continue;
            };
            let name = std::path::Path::new(folder)
                .file_name()
                .map_or(folder.clone(), |n| n.to_string_lossy().to_string());
            let t = cx.theme();
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(52.))
                    .pr(px(16.))
                    .py(px(4.))
                    .child(
                        Icon::new(IconName::Folder)
                            .size(px(13.))
                            .text_color(t.muted_foreground),
                    )
                    .child(div().min_w_0().truncate().text_size(zrem(12.)).child(name))
                    .child(div().flex_1())
                    .child(branch),
            );
            out.extend(self.commit_form_view(folder, cx));
            out.extend(self.pr_form_view(folder, cx));
        }
        out
    }

    pub(super) fn pr_form_view(&self, path: &str, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.pr_form.as_ref().filter(|f| f.path == path)?;
        let t = cx.theme();
        let b = &form.branch;
        let mut said = vec![format!(
            "{} into {} of {}: {}.",
            b.name,
            b.base,
            b.repo,
            match b.ahead {
                1 => "1 commit".to_string(),
                n => format!("{n} commits"),
            }
        )];
        match (b.upstream, b.unpushed) {
            (false, _) => said.push(format!("It is pushed to {} first.", b.remote)),
            (true, 0) => {}
            (true, 1) => said.push("1 commit isn't pushed yet: it is pushed first.".into()),
            (true, n) => said.push(format!(
                "{n} commits aren't pushed yet: they're pushed first."
            )),
        }
        if b.changes {
            said.push("Changes not committed are left out.".into());
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mx(px(16.))
                .my(px(10.))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.primary.opacity(0.4))
                .bg(t.primary.opacity(0.05))
                .child(
                    div()
                        .text_size(zrem(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("New pull request"),
                )
                .child(Input::new(&form.title))
                .child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.input)
                        .bg(t.background)
                        .px(px(8.))
                        .py(px(4.))
                        .child(Textarea::new(&form.body).appearance(false).bordered(false)),
                )
                .child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(t.muted_foreground)
                        .child(said.join(" ")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Checkbox::new("ws-pr-draft")
                                .label("As a draft")
                                .checked(form.draft)
                                .on_click(cx.listener(|this, on: &bool, _, cx| {
                                    if let Some(form) = this.pr_form.as_mut() {
                                        form.draft = *on;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("ws-pr-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(form.busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pr_form = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ws-pr-create")
                                .small()
                                .primary()
                                .label(match (b.upstream, b.unpushed) {
                                    (true, 0) => "Create Pull Request",
                                    _ => "Push and Create Pull Request",
                                })
                                .loading(form.busy)
                                .disabled(form.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.create_pull(cx))),
                        ),
                ),
        )
    }

    /// A workspace's pull requests, or one of them.
    fn open_noticed(
        &mut self,
        workspace: &str,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.workspaces.iter().find(|w| w.id == workspace) else {
            return;
        };
        let (name, login) = (w.name.clone(), login_of(w));
        if self.collection.as_ref() != Some(&name) {
            self.open_collection(name, cx);
        }
        self.open_pulls(window, cx);
        if let Some(place) = place {
            self.review_with(place, Some(login), window, cx);
        }
        cx.notify();
    }

    fn pulls_workspace(&self) -> Option<&Workspace> {
        let page = self.pulls.as_ref()?;
        self.workspaces.iter().find(|w| w.id == page.workspace)
    }

    /// Open the workspace's open pull requests: on its board, or as a list
    /// of their own when it has none.
    pub(super) fn open_pulls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        if w.board.is_some() {
            return self.open_reviews(window, cx);
        }
        self.board = None;
        self.start_pulls(window, cx);
        self.load_folders(cx);
        self.load_pulls(cx);
    }

    /// Have the workspace's pull requests at hand, not read yet.
    pub(super) fn start_pulls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let (workspace, profile, repos) = (
            w.id.clone(),
            login_of(w),
            repos_with(w, self.card_repos.get(&w.id)),
        );
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search pull requests…"));
        let search_sub = cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let add = cx.new(|cx| {
            InputState::new(window, cx).placeholder("owner/repo or its link, then Return")
        });
        let add_sub = cx.subscribe(&add, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.add_repo(cx);
            }
        });
        let id = crate::workspaces::env::new_id();
        self.pulls = Some(PullsPage {
            id: id.clone(),
            workspace,
            profile,
            repos,
            read: None,
            loading: false,
            turn: 0,
            asked: Instant::now(),
            read_at: None,
            search,
            _search: search_sub,
            add,
            _add: add_sub,
            folders: None,
            folders_turn: 0,
            removing: BTreeSet::new(),
        });
        // Read again while it is in front, as the board is.
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(RETRY).await;
                let open = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    if this.pulls.as_ref().is_none_or(|p| p.id != id) {
                        return false;
                    }
                    this.refresh_pulls(cx);
                    true
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn refresh_pulls(&mut self, cx: &mut Context<Self>) {
        let in_front = self.screen == AppScreen::Connection
            // (Beside a review on the board, they still show.)
            && (self.review.is_none() || self.board.is_some())
            && self.pulls_workspace().map(|w| &w.name) == self.collection.as_ref()
            && cx.active_window().is_some();
        let Some(page) = self.pulls.as_ref().filter(|_| in_front) else {
            return;
        };
        let soon = matches!(&page.read, Some(Err(p)) if p.fixable());
        if soon || page.asked.elapsed() >= STALE {
            self.load_pulls(cx);
        }
    }

    /// Read them (again); what is shown stays until they are here.
    pub(super) fn load_pulls(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.pulls_workspace().cloned() else {
            return;
        };
        // (A folder linked since, or a remote added, counts at once.)
        let repos = repos_with(&w, self.card_repos.get(&w.id));
        let Some(page) = self.pulls.as_mut() else {
            return;
        };
        page.repos = repos;
        page.asked = Instant::now();
        if page.repos.is_empty() {
            page.read = None;
            page.loading = false;
            cx.notify();
            return;
        }
        page.turn += 1;
        page.loading = true;
        let (id, turn) = (page.id.clone(), page.turn);
        let names: Vec<String> = page.repos.iter().map(|(r, _)| r.clone()).collect();
        let source = Source {
            profile: page.profile.clone(),
            workspace: w,
        };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let asked = names.clone();
            let read = cx
                .background_executor()
                .spawn(async move { open::open(&source, &names) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Ok(open) = &read {
                    this.learn_branches(&asked, open);
                }
                let Some(page) = this.pulls.as_mut().filter(|p| p.id == id && p.turn == turn)
                else {
                    return;
                };
                page.loading = false;
                match (&page.read, read) {
                    // What was read before stays when a reading fails.
                    (Some(Ok(_)), Err(problem)) if !problem.fixable() => {
                        this.toast(
                            false,
                            format!(
                                "Pull requests couldn't be read again. {}",
                                problem.explain()
                            ),
                        );
                    }
                    (_, read) => {
                        if read.is_ok() {
                            page.read_at = Some(chrono::Local::now());
                        }
                        page.read = Some(read);
                    }
                }
                // (The cards may stand by them.)
                this.regroup_board(cx);
                let seen = this.pulls.as_ref().and_then(|p| match &p.read {
                    Some(Ok(open)) => Some((Counts::of(open), p.workspace.clone())),
                    _ => None,
                });
                if let (Some(w), Some(Ok(open))) = (
                    this.pulls_workspace(),
                    this.pulls.as_ref().and_then(|p| p.read.as_ref()),
                ) {
                    tell_news(w, open, false);
                }
                if let Some((counts, workspace)) = seen {
                    this.pull_counts
                        .insert(workspace.clone(), (Instant::now(), Some(counts)));
                    // (Only behind the board's cards, they weren't asked
                    // for: nothing is counted or told for that.)
                    if this.board.is_none() || this.reviews_shown() {
                        this.saw_pulls(&workspace, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Remember that a workspace's pull requests were read, so they are
    /// counted from then on.
    fn saw_pulls(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) else {
            return;
        };
        if w.pulls_seen {
            return;
        }
        w.pulls_seen = true;
        let earlier = self.collection_notice.take();
        self.persist_workspaces(cx);
        if let Some(notice) = std::mem::replace(&mut self.collection_notice, earlier) {
            self.toast(false, notice);
        }
    }

    /// Count what waits for you, a workspace at a time: one after the
    /// other when they are due, each at most every few minutes.
    pub(super) fn watch_pull_counts(cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let mut wait = Duration::from_secs(5);
            loop {
                cx.background_executor().timer(wait).await;
                wait = COUNT_TICK;
                if weak
                    .update(cx, |this: &mut ThumbiApp, cx| {
                        this.count_next(cx);
                        // (A commit or push since shows on its folder.)
                        if this.collection.is_some() && this.screen == AppScreen::Connection {
                            this.load_branches(cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    fn count_next(&mut self, cx: &mut Context<Self>) {
        if self.counting_pulls {
            return;
        }
        let due = self.workspaces.iter().find(|w| {
            w.pulls_seen
                && self
                    .pull_counts
                    .get(&w.id)
                    .is_none_or(|(at, _)| at.elapsed() >= recount())
        });
        let Some(w) = due.cloned() else {
            return;
        };
        let repos: Vec<String> = repos_with(&w, self.card_repos.get(&w.id))
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        if repos.is_empty() {
            self.pull_counts.insert(w.id, (Instant::now(), None));
            return;
        }
        self.counting_pulls = true;
        let id = w.id.clone();
        let source = Source {
            profile: login_of(&w),
            workspace: w,
        };
        let asked = repos.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { open::open(&source, &repos) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.counting_pulls = false;
                if let Ok(open) = &read {
                    this.learn_branches(&asked, open);
                }
                if let (Ok(open), Some(w)) = (&read, this.workspaces.iter().find(|w| w.id == id)) {
                    tell_news(w, open, true);
                }
                let counts = read.ok().map(|open| Counts::of(&open));
                let was = this.pull_counts.insert(id, (Instant::now(), counts));
                if was.and_then(|(_, c)| c) != counts {
                    cx.notify();
                }
                // On to the next one that is due.
                this.count_next(cx);
            });
        })
        .detach();
    }

    /// What waits for you in a workspace, as one badge that opens its pull
    /// requests; none when nothing does.
    pub(super) fn pull_badges(&self, w: &Workspace, cx: &mut Context<Self>) -> Option<Div> {
        let counts = self.pull_counts.get(&w.id)?.1?;
        let total = counts.total();
        if total == 0 {
            return None;
        }
        let t = cx.theme();
        let (dark, color) = (t.is_dark(), t.warning);
        let tip = format!("Needs you: {}. Click to see them.", counts.said());
        let name = w.name.clone();
        let badge = div()
            .id(SharedString::from(format!("ws-pulls-need-{}", w.id)))
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .h(zrem(22.))
            .px(px(8.))
            .rounded_full()
            .border_1()
            .border_color(color.opacity(0.55))
            .bg(color.opacity(if dark { 0.22 } else { 0.14 }))
            .text_size(zrem(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(super::board_view::readable(color, dark))
            .cursor_pointer()
            .child(Icon::new(IconName::GitPullRequest).size(px(13.)))
            .child(format!("{total} need you"))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if this.collection.as_ref() != Some(&name) {
                    this.open_collection(name.clone(), cx);
                }
                this.open_pulls(window, cx);
            }));
        Some(div().flex_none().child(badge))
    }

    /// Return in the box: add the repository typed.
    fn add_repo(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.pulls else {
            return;
        };
        let typed = page.add.read(cx).value().to_string();
        let Some(repo) = open::repo_of(&typed) else {
            self.toast(
                false,
                "That isn't a repository on github.com. Type owner/repo, or paste its link.",
            );
            cx.notify();
            return;
        };
        let id = page.workspace.clone();
        let known = page
            .repos
            .iter()
            .any(|(r, _)| r.eq_ignore_ascii_case(&repo));
        if !known && let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
            w.repos.push(repo);
            self.persist_workspaces(cx);
        }
        if let Some(page) = &self.pulls {
            let add = page.add.clone();
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, cx| {
                        add.update(cx, |s, cx| s.set_value("", window, cx))
                    });
                }
            });
        }
        self.load_pulls(cx);
    }

    fn remove_repo(&mut self, repo: String, cx: &mut Context<Self>) {
        let Some(id) = self.pulls.as_ref().map(|p| p.workspace.clone()) else {
            return;
        };
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
            w.repos.retain(|r| *r != repo);
            self.persist_workspaces(cx);
        }
        self.load_pulls(cx);
    }

    /// Read them with another login, which pull requests are then read with.
    /// Find the pull request folders beside the linked ones, their sizes,
    /// and whether their pull requests are done with.
    fn load_folders(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.pulls_workspace().cloned() else {
            return;
        };
        let Some(page) = self.pulls.as_mut() else {
            return;
        };
        page.folders_turn += 1;
        let (id, turn) = (page.id.clone(), page.folders_turn);
        let source = Source {
            profile: page.profile.clone(),
            workspace: w.clone(),
        };
        let mains = crate::workspaces::code_folders(&w.code);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let folders: Vec<Folder> =
                        mains.iter().flat_map(|m| checkout::folders(m)).collect();
                    let pulls: Vec<(String, u32)> = folders
                        .iter()
                        .filter(|f| !f.repo.is_empty())
                        .map(|f| (f.repo.clone(), f.number))
                        .collect();
                    // (Unknown when GitHub can't be asked: then nothing
                    // counts as done with.)
                    let states = match pulls.is_empty() {
                        true => Default::default(),
                        false => open::states(&source, &pulls).unwrap_or_default(),
                    };
                    folders
                        .into_iter()
                        .map(|f| {
                            let state = states
                                .get(&(f.repo.clone(), f.number))
                                .cloned()
                                .unwrap_or_default();
                            (f, state)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this
                    .pulls
                    .as_mut()
                    .filter(|p| p.id == id && p.folders_turn == turn)
                {
                    page.folders = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Remove these pull request folders, one after another.
    fn remove_folders(&mut self, folders: Vec<Folder>, cx: &mut Context<Self>) {
        let Some(page) = self.pulls.as_mut() else {
            return;
        };
        if folders.is_empty() {
            return;
        }
        page.removing.extend(folders.iter().map(|f| f.path.clone()));
        let id = page.id.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (count, freed) = (folders.len(), folders.iter().map(|f| f.size).sum::<u64>());
            let failed = cx
                .background_executor()
                .spawn(async move {
                    folders
                        .iter()
                        .filter_map(|f| {
                            checkout::remove(f).err().map(|why| {
                                let name = f.path.file_name().unwrap_or_default();
                                format!("{} wasn't removed: {why}", name.to_string_lossy())
                            })
                        })
                        .collect::<Vec<String>>()
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this.pulls.as_mut().filter(|p| p.id == id) {
                    page.removing.clear();
                }
                let removed = count - failed.len();
                if removed > 0 {
                    this.toast(
                        true,
                        format!(
                            "Removed {}, {} freed. Branches stay, with their commits.",
                            match removed {
                                1 => "1 pull request folder".to_string(),
                                n => format!("{n} pull request folders"),
                            },
                            crate::server::files::size_text(if failed.is_empty() {
                                freed
                            } else {
                                0
                            })
                        )
                        .replace(", 0 B freed", ""),
                    );
                }
                for why in failed {
                    this.toast(false, why);
                }
                this.load_folders(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Open a pull request folder in the editor of the folder it came from.
    fn open_folder(&mut self, folder: Folder, cx: &mut Context<Self>) {
        let Some(w) = self.pulls_workspace() else {
            return;
        };
        let editor = w
            .code
            .iter()
            .find(|l| std::path::Path::new(&l.path) == folder.main)
            .map_or_else(crate::workspaces::Editor::preferred, |l| l.editor);
        let link = crate::workspaces::CodeLink {
            path: folder.path.to_string_lossy().to_string(),
            editor,
        };
        if let Err(why) = link.open_in(editor) {
            self.toast(false, why);
            cx.notify();
        }
    }

    fn toggle_pull_notices(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.pulls.as_ref().map(|p| p.workspace.clone()) else {
            return;
        };
        let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) else {
            return;
        };
        w.pulls_quiet = !w.pulls_quiet;
        let said = match w.pulls_quiet {
            true => "Notifications of these pull requests are off.",
            false => "You'll be told when a pull request here newly needs you.",
        };
        self.persist_workspaces(cx);
        self.toast(true, said.to_string());
        cx.notify();
    }

    fn set_pulls_login(&mut self, profile: String, cx: &mut Context<Self>) {
        let Some(page) = &mut self.pulls else {
            return;
        };
        if page.profile == profile {
            return;
        }
        page.profile = profile.clone();
        page.read = None;
        page.read_at = None;
        let id = page.workspace.clone();
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
            w.github.profile = Some(profile);
            self.persist_workspaces(cx);
        }
        self.load_pulls(cx);
    }

    /// Esc: back to the workspace's page. False when it wasn't open.
    pub(super) fn leave_pulls(&mut self, cx: &mut Context<Self>) -> bool {
        let left = self.screen == AppScreen::Connection
            && self.review.is_none()
            && self.board.is_none()
            && self.pulls.take().is_some();
        if left {
            cx.notify();
        }
        left
    }

    fn cure_pulls(&mut self, command: String, cx: &mut Context<Self>) {
        let Some(w) = self.pulls_workspace() else {
            return;
        };
        let (name, profile) = (
            w.name.clone(),
            self.pulls.as_ref().map(|p| p.profile.clone()),
        );
        self.sign_in_to_github(&name, &profile.unwrap_or_default(), command, cx);
    }

    // ---- drawing ----

    /// The whole page, in place of the workspace's.
    pub(super) fn render_pulls(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = &self.pulls else {
            return div().into_any_element();
        };
        let w = &self.workspaces[wix];
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .font_family(crate::settings::ui_font())
            .text_color(cx.theme().foreground)
            .child(self.pulls_bar(w, page, cx))
            .child(self.pulls_repos(page, cx))
            .child(self.pulls_body(w, page, cx))
            .into_any_element()
    }

    fn pulls_bar(&self, w: &Workspace, page: &PullsPage, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let back = crate::ui::back_button("pulls-back", w.name.clone()).on_click(cx.listener(
            |this, _, _, cx| {
                this.pulls = None;
                cx.notify();
            },
        ));
        let who = match &page.read {
            Some(Ok(open)) if !open.login.is_empty() => format!("as {}", open.login),
            _ => String::new(),
        };
        crate::ui::back_bar(back, cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_size(zrem(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Pull Requests"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(zrem(12.))
                            .text_color(muted)
                            .child(who),
                    ),
            )
            .child(self.pulls_login(w, page))
            .child(self.pulls_bell(w, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(240.))
                    .child(crate::ui::search_input(&page.search, cx)),
            )
            .child(if page.loading {
                div()
                    .flex_none()
                    .size(px(21.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().small())
                    .into_any_element()
            } else {
                crate::ui::icon_button("pulls-refresh", IconName::RefreshCw, "Read Again")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_pulls(cx);
                        this.load_folders(cx);
                    }))
                    .into_any_element()
            })
    }

    fn pulls_login(&self, w: &Workspace, page: &PullsPage) -> impl IntoElement + use<> {
        // Whose login reads them.
        let mut logins = vec![(String::new(), "This Computer".to_string())];
        logins.extend(
            w.environments
                .iter()
                .map(|e| (e.id.clone(), e.name.clone())),
        );
        let current = logins
            .iter()
            .find(|(id, _)| *id == page.profile)
            .map_or("This Computer".to_string(), |(_, name)| name.clone());
        let chosen = page.profile.clone();
        Button::new("pulls-login")
            .toolbar()
            .outline()
            .label(format!("Login: {current}"))
            .tooltip("Whose GitHub login reads them")
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &logins {
                    let id = id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(id == chosen)
                            .on_click(move |_, window, cx| {
                                let id = id.clone();
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.set_pulls_login(id, cx)
                                });
                            }),
                    );
                }
                menu
            })
    }

    fn pulls_bell(&self, w: &Workspace, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = w.pulls_quiet;
        crate::ui::icon_button(
            "pulls-notify",
            if quiet {
                IconName::BellOff
            } else {
                IconName::Bell
            },
            if quiet {
                "Notifications off: click to be told when one newly needs you"
            } else {
                "Notifications on: you're told when one newly needs you. Click to turn them off"
            },
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_pull_notices(cx)))
    }

    /// The board's Reviews view: the same list, under the board's bar.
    pub(super) fn board_pulls(&self, w: &Workspace, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = &self.pulls else {
            return div().flex_1().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(16.))
                    .h(px(50.))
                    .child(self.board_views(w, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(zrem(12.))
                            .text_color(muted)
                            .child("Open pull requests. Click one to review it here."),
                    )
                    .child(self.pulls_login(w, page))
                    .child(self.pulls_bell(w, cx)),
            )
            .child(self.pulls_repos(page, cx))
            .child(self.pulls_body(w, page, cx))
            .into_any_element()
    }

    /// The list is what shows now: count what waits in it from now on, and
    /// look for its folders.
    pub(super) fn list_shown(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.pulls else {
            return;
        };
        let read = matches!(page.read, Some(Ok(_)));
        let (id, folders) = (page.workspace.clone(), page.folders.is_some());
        if read {
            self.saw_pulls(&id, cx);
        }
        if !folders {
            self.load_folders(cx);
        }
    }

    /// The board is another project's, or read with another login.
    pub(super) fn pulls_anew(&mut self, cx: &mut Context<Self>) {
        let Some(login) = self.pulls_workspace().map(login_of) else {
            return;
        };
        if let Some(page) = &mut self.pulls {
            page.profile = login;
            page.read = None;
            page.read_at = None;
        }
        self.regroup_board(cx);
        self.load_pulls(cx);
    }

    pub(super) fn pulls_read(&self) -> bool {
        matches!(
            self.pulls.as_ref().and_then(|p| p.read.as_ref()),
            Some(Ok(_))
        )
    }

    /// The open pull requests that were read, and who reads them.
    pub(super) fn open_pull_items(&self) -> (&[Item], &str) {
        match self.pulls.as_ref().and_then(|p| p.read.as_ref()) {
            Some(Ok(open)) => (&open.pulls, &open.login),
            _ => (&[], ""),
        }
    }

    /// The pull request after this one, in the list's order, round to the
    /// first: where it is, its title, and the login to read it with.
    pub(super) fn next_pull(&self, place: &Place) -> Option<(Place, String, String)> {
        let page = self.pulls.as_ref()?;
        let (pulls, login) = self.open_pull_items();
        let order = in_order(pulls, login, "").concat();
        let at = order.iter().position(|&ix| is_at(&pulls[ix], place));
        let next = match at {
            Some(at) => order[(at + 1) % order.len()],
            None => *order.first()?,
        };
        let item = &pulls[next];
        (Some(next) != at.map(|at| order[at]))
            .then(|| (place_of(item), item.title.clone(), page.profile.clone()))
    }

    /// The pull requests in a strip, beside the one being reviewed.
    pub(super) fn pulls_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme();
        let (muted, border, fg) = (t.muted_foreground, t.border, t.foreground);
        let page = self.pulls.as_ref()?;
        let here = self.review.as_ref()?.place()?.clone();
        let (pulls, login) = self.open_pull_items();
        if !pulls.iter().any(|p| !is_at(p, &here)) {
            return None;
        }
        // A heading's row, then its pull requests'.
        let mut rows: Vec<(Section, Option<usize>)> = Vec::new();
        let sections = [Section::Yours, Section::Others, Section::Drafts];
        for (section, of) in sections.into_iter().zip(in_order(pulls, login, "")) {
            if !of.is_empty() {
                rows.push((section, None));
                rows.extend(of.into_iter().map(|ix| (section, Some(ix))));
            }
        }
        let list = {
            let (pulls, login) = (Rc::new(pulls.to_vec()), login.to_string());
            let (app, profile, rows) = (cx.entity(), page.profile.clone(), Rc::new(rows));
            let mut list = uniform_list("pulls-strip", rows.len(), move |range, _, cx| {
                let t = cx.theme();
                range
                    .map(|row| match rows[row] {
                        (section, None) => div()
                            .w_full()
                            .h(zrem(STRIP_ROW_H))
                            .flex()
                            .items_end()
                            .px(px(14.))
                            .pb(px(6.))
                            .text_size(zrem(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(match section {
                                Section::Yours => "Needs you",
                                Section::Others => "Nothing to do yet",
                                Section::Drafts => "Drafts",
                            })
                            .into_any_element(),
                        (_, Some(ix)) => {
                            let item = &pulls[ix];
                            let place = place_of(item);
                            let selected = is_at(item, &here);
                            let (says, color) = match (item.draft, item.need(&login)) {
                                (true, _) => ("Draft", muted),
                                (_, Some(need)) => (
                                    need.action(),
                                    super::board_view::readable(need_color(need, t), t.is_dark()),
                                ),
                                (_, None) => (item.waits_for(), muted),
                            };
                            let (app, profile) = (app.clone(), profile.clone());
                            div()
                                .id(("pulls-strip-row", row))
                                .w_full()
                                .h(zrem(STRIP_ROW_H))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap(px(2.))
                                .px(px(14.))
                                .cursor_pointer()
                                .when(selected, |d| d.bg(crate::theme::selection(t)))
                                .when(!selected, |d| d.hover(move |d| d.bg(muted.opacity(0.07))))
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(zrem(13.))
                                        .text_color(fg)
                                        .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                                        .child(item.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .gap_1()
                                        .text_size(zrem(12.))
                                        .text_color(muted)
                                        .child(
                                            div().min_w_0().truncate().child(format!(
                                                "{} #{} ·",
                                                place.repo, item.number
                                            )),
                                        )
                                        .child(div().flex_none().text_color(color).child(says)),
                                )
                                .on_click(move |_, window, cx| {
                                    if selected {
                                        return;
                                    }
                                    let (place, profile) = (place.clone(), profile.clone());
                                    app.update(cx, |this, cx| {
                                        this.review_with(place, Some(profile), window, cx)
                                    })
                                })
                                .into_any_element()
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .size_full();
            list.style().restrict_scroll_to_axis = Some(true);
            list
        };
        Some(
            div()
                .flex_none()
                .w(px(250.))
                .h_full()
                .border_r_1()
                .border_color(border)
                .child(list)
                .into_any_element(),
        )
    }

    /// The repositories, and the box to add one.
    fn pulls_repos(&self, page: &PullsPage, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let unseen: Vec<String> = match &page.read {
            Some(Ok(open)) => open.unseen.clone(),
            _ => Vec::new(),
        };
        let mut chips = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2();
        for (ix, (repo, from_code)) in page.repos.iter().enumerate() {
            let missing = unseen.contains(repo);
            let repo_for_click = repo.clone();
            chips = chips.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(10.))
                    .pr(px(if *from_code { 10. } else { 4. }))
                    .h(zrem(26.))
                    .rounded_full()
                    .border_1()
                    .border_color(if missing { t.red.opacity(0.6) } else { border })
                    .text_size(zrem(13.))
                    .text_color(if missing { t.red } else { fg })
                    .child(
                        Icon::new(if *from_code {
                            IconName::Folder
                        } else {
                            IconName::Bookmark
                        })
                        .size(px(13.))
                        .text_color(muted),
                    )
                    .child(repo.clone())
                    .when(!*from_code, |d| {
                        d.child(
                            crate::ui::icon_button_dense(
                                ("pulls-repo-remove", ix),
                                IconName::Close,
                                "Remove from this list",
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.remove_repo(repo_for_click.clone(), cx),
                            )),
                        )
                    }),
            );
        }
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap_3()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(border.opacity(0.6))
            .child(
                div()
                    .flex_none()
                    .pt(px(4.))
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child("Repositories"),
            )
            .child(chips)
            .child(
                div()
                    .flex_none()
                    .w(px(280.))
                    .child(Input::new(&page.add).small()),
            )
            .children((!unseen.is_empty()).then(|| {
                div()
                    .flex_none()
                    .pt(px(4.))
                    .text_size(zrem(12.))
                    .text_color(t.red)
                    .child(format!(
                        "{} can't be read with this login",
                        if unseen.len() == 1 {
                            "One".to_string()
                        } else {
                            unseen.len().to_string()
                        }
                    ))
            }))
    }

    fn pulls_body(&self, w: &Workspace, page: &PullsPage, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let centered = |child: AnyElement| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px(px(24.))
                .child(child)
                .into_any_element()
        };
        if page.repos.is_empty() {
            return centered(
                div()
                    .max_w(px(480.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .text_center()
                    .child(
                        Icon::new(IconName::GitPullRequest)
                            .size(px(30.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .text_size(zrem(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Which repositories?"),
                    )
                    .child(div().text_size(zrem(13.)).text_color(muted).child(
                        "Link this project's code folder on the workspace's page, and \
                                 its GitHub repositories are found from it. Or add one above: \
                                 type owner/repo, or paste its link.",
                    ))
                    .into_any_element(),
            );
        }
        let open = match &page.read {
            None => return centered(Spinner::new().into_any_element()),
            Some(Err(problem)) => {
                return centered(
                    self.github_problem(
                        problem,
                        cure(problem, own_gh(w, &page.profile), None),
                        |this, cx| this.load_pulls(cx),
                        |this, command, cx| this.cure_pulls(command, cx),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            Some(Ok(open)) => open,
        };
        let words = page.search.read(cx).value().trim().to_lowercase();
        let login = open.login.as_str();
        let [yours, others, drafts] = in_order(&open.pulls, login, &words);
        let mut rows = vec![Row::Head(Section::Yours, yours.len())];
        if yours.is_empty() {
            rows.push(Row::Nothing(
                match (words.is_empty(), open.pulls.is_empty()) {
                    (_, true) => "No open pull requests in these repositories.",
                    (true, false) => "Nothing needs you right now.",
                    (false, false) => "None of yours matches.",
                },
            ));
        }
        rows.extend(yours.into_iter().map(Row::Pull));
        if !others.is_empty() {
            rows.push(Row::Head(Section::Others, others.len()));
            rows.extend(others.into_iter().map(Row::Pull));
        }
        if !drafts.is_empty() {
            rows.push(Row::Head(Section::Drafts, drafts.len()));
            rows.extend(drafts.into_iter().map(Row::Pull));
        }
        let folders = page.folders.clone().unwrap_or_default();
        if !folders.is_empty() {
            rows.push(Row::Folders);
            rows.extend((0..folders.len()).map(Row::Folder));
        }
        let mut said = Vec::new();
        if open.more {
            said.push("The 100 updated last of a repository are shown".to_string());
        }
        if let Some(at) = page.read_at {
            said.push(format!("Read at {}", at.format("%H:%M")));
        }
        let list = {
            let pulls = Rc::new(open.pulls.clone());
            let (login, app, profile) = (open.login.clone(), cx.entity(), page.profile.clone());
            let rows = Rc::new(rows);
            let (folders, removing) = (Rc::new(folders), Rc::new(page.removing.clone()));
            let mut list = uniform_list("pulls-list", rows.len(), move |range, _, cx| {
                range
                    .map(|ix| match rows[ix] {
                        Row::Head(section, n) => section_row(section, n, cx),
                        Row::Nothing(text) => nothing_row(text, cx),
                        Row::Pull(p) => pull_row(&pulls[p], ix, &login, &profile, &app, cx),
                        Row::Folders => folders_row(&folders, &removing, &app, cx),
                        Row::Folder(f) => folder_row(&folders[f], f, &removing, &app, cx),
                    })
                    .collect::<Vec<_>>()
            })
            .size_full();
            list.style().restrict_scroll_to_axis = Some(true);
            list
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(list))
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(cx.theme().border.opacity(0.6))
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(said.join(" · ")),
            )
            .into_any_element()
    }
}

/// A section's heading: what is in it, and what that means for you.
fn section_row(section: Section, n: usize, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (icon, color, title, about) = match section {
        Section::Yours => (
            IconName::User,
            t.warning,
            "Needs you",
            "Your turn: each says what to do.",
        ),
        Section::Others => (
            IconName::Clock,
            t.muted_foreground,
            "Nothing to do yet",
            "Each says what it waits for.",
        ),
        Section::Drafts => (
            IconName::GitPullRequestDraft,
            t.muted_foreground,
            "Drafts",
            "Still being written.",
        ),
    };
    let readable = super::board_view::readable(color, t.is_dark());
    div()
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_end()
        .gap_2()
        .px(px(18.))
        .pb(px(8.))
        .border_b_1()
        .border_color(t.border)
        .child(Icon::new(icon).size(px(16.)).text_color(readable))
        .child(
            div()
                .text_size(zrem(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if section == Section::Yours {
                    readable
                } else {
                    t.foreground
                })
                .child(title),
        )
        .child(
            div()
                .px(px(7.))
                .rounded_full()
                .bg(color.opacity(0.16))
                .text_size(zrem(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(readable)
                .child(n.to_string()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(zrem(12.))
                .text_color(t.muted_foreground)
                .child(about),
        )
        .into_any_element()
}

/// The pull request folders' heading: how much room they take, and a
/// button to remove the ones done with.
fn folders_row(
    folders: &Rc<Vec<(Folder, String)>>,
    removing: &Rc<BTreeSet<std::path::PathBuf>>,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let size: u64 = folders.iter().map(|(f, _)| f.size).sum();
    let gone: Vec<Folder> = folders
        .iter()
        .filter(|f| done_with(f) && !removing.contains(&f.0.path))
        .map(|(f, _)| f.clone())
        .collect();
    let freed: u64 = gone.iter().map(|f| f.size).sum();
    let app = app.clone();
    div()
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_end()
        .gap_2()
        .px(px(18.))
        .pb(px(8.))
        .border_b_1()
        .border_color(t.border)
        .child(
            Icon::new(IconName::Folder)
                .size(px(16.))
                .text_color(t.muted_foreground),
        )
        .child(
            div()
                .text_size(zrem(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Pull request folders"),
        )
        .child(
            div()
                .px(px(7.))
                .rounded_full()
                .bg(t.muted_foreground.opacity(0.16))
                .text_size(zrem(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(folders.len().to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zrem(12.))
                .text_color(t.muted_foreground)
                .child(format!(
                    "Made by Open in Editor, beside your code: {} in all.",
                    crate::server::files::size_text(size)
                )),
        )
        .child(
            Button::new("pulls-folders-clean")
                .small()
                .outline()
                .icon(IconName::Delete)
                .label(match gone.len() {
                    0 => "Nothing to remove".to_string(),
                    n => format!(
                        "Remove merged and closed ({n}, {})",
                        crate::server::files::size_text(freed)
                    ),
                })
                .disabled(gone.is_empty())
                .tooltip(
                    "Removes the folders of merged and closed pull requests with nothing \
                     uncommitted. Their branches stay.",
                )
                .on_click(move |_, _, cx| {
                    let gone = gone.clone();
                    app.update(cx, |this, cx| this.remove_folders(gone, cx));
                }),
        )
        .into_any_element()
}

/// One pull request folder: where it is, how big, and whether it can go.
fn folder_row(
    (folder, state): &(Folder, String),
    ix: usize,
    removing: &Rc<BTreeSet<std::path::PathBuf>>,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
    let name = folder
        .path
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().to_string());
    let (said, color) = match state.as_str() {
        "MERGED" => ("Merged", t.magenta),
        "CLOSED" => ("Closed", t.red),
        "OPEN" => ("Open", t.green),
        _ => ("Unknown", muted),
    };
    let busy = removing.contains(&folder.path);
    let mut meta = vec![
        format!("{} #{}", folder.repo, folder.number),
        crate::server::files::size_text(folder.size),
    ];
    if let Some(parent) = folder.path.parent() {
        meta.push(crate::kube::kubeconfig::tilde(parent));
    }
    let (open_app, remove_app) = (app.clone(), app.clone());
    let (to_open, to_remove) = (folder.clone(), folder.clone());
    let why_not = if folder.changes {
        "It has changes not committed: commit or discard them first"
    } else {
        "Remove this folder. Its branch stays, with its commits"
    };
    div()
        .id(("pulls-folder", ix))
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_center()
        .gap_3()
        .px(px(18.))
        .border_b_1()
        .border_color(border.opacity(0.5))
        .child(Icon::new(IconName::Folder).size(px(18.)).text_color(muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .truncate()
                        .text_size(zrem(14.))
                        .text_color(fg)
                        .child(name),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(meta.join(" · ")),
                ),
        )
        .children(folder.changes.then(|| {
            div()
                .flex_none()
                .text_size(zrem(12.))
                .text_color(super::board_view::readable(t.warning, t.is_dark()))
                .child("Has uncommitted changes")
        }))
        .child(
            div()
                .flex_none()
                .w(px(80.))
                .flex()
                .justify_end()
                .child(tag(said, color, t)),
        )
        .child(
            Button::new(("pulls-folder-open", ix))
                .small()
                .ghost()
                .label("Open")
                .tooltip("Open it in the editor")
                .on_click(move |_, _, cx| {
                    let folder = to_open.clone();
                    open_app.update(cx, |this, cx| this.open_folder(folder, cx));
                }),
        )
        .child(match busy {
            true => div()
                .flex_none()
                .w(px(70.))
                .flex()
                .justify_center()
                .child(Spinner::new().small())
                .into_any_element(),
            false => Button::new(("pulls-folder-remove", ix))
                .small()
                .outline()
                .w(px(70.))
                .label("Remove")
                .disabled(folder.changes)
                .tooltip(why_not)
                .on_click(move |_, _, cx| {
                    let folder = to_remove.clone();
                    remove_app.update(cx, |this, cx| this.remove_folders(vec![folder], cx));
                })
                .into_any_element(),
        })
        .into_any_element()
}

/// The row of a section with nothing in it.
fn nothing_row(text: &'static str, cx: &App) -> AnyElement {
    let t = cx.theme();
    div()
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_center()
        .gap_2()
        .px(px(18.))
        .border_b_1()
        .border_color(t.border.opacity(0.6))
        .text_size(zrem(13.))
        .text_color(t.muted_foreground)
        .child(
            Icon::new(IconName::CircleCheck)
                .size(px(16.))
                .text_color(t.green),
        )
        .child(text)
        .into_any_element()
}

/// Hours from `when` to `now`.
fn hours_since(when: &str, now: chrono::DateTime<chrono::Utc>) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(when).ok()?;
    Some((now - at.with_timezone(&chrono::Utc)).num_hours().max(0))
}

/// How long it waited, short: "5 h", "2 days".
fn waited_for(hours: i64) -> String {
    match hours {
        ..1 => "just asked".to_string(),
        1..24 => format!("waiting {hours} h"),
        24..48 => "waiting 1 day".to_string(),
        _ => format!("waiting {} days", hours / 24),
    }
}

/// The pull requests with these words, in the list's order: yours first,
/// the most pressing first; then the others by when they were updated, as
/// GitHub gave them; then drafts.
fn in_order(pulls: &[Item], login: &str, words: &str) -> [Vec<usize>; 3] {
    let [mut yours, mut others, mut drafts] = [Vec::new(), Vec::new(), Vec::new()];
    for (ix, pull) in pulls.iter().enumerate().filter(|(_, p)| p.matches(words)) {
        match pull.need(login) {
            Some(_) => yours.push(ix),
            None if pull.draft => drafts.push(ix),
            None => others.push(ix),
        }
    }
    // (Reviews asked of you: the one waiting longest first.)
    yours.sort_by_key(|&ix| {
        let need = pulls[ix].need(login);
        let since = match need {
            Some(Need::Review) => pulls[ix].asked_at(login),
            _ => "",
        };
        (need, since)
    });
    [yours, others, drafts]
}

fn place_of(item: &Item) -> Place {
    let (owner, repo) = item.repo.split_once('/').unwrap_or((&item.repo, ""));
    Place {
        owner: owner.to_string(),
        repo: repo.to_string(),
        number: item.number,
    }
}

/// It is the pull request there. (GitHub's names have no case.)
fn is_at(item: &Item, place: &Place) -> bool {
    item.number == place.number
        && item
            .repo
            .eq_ignore_ascii_case(&format!("{}/{}", place.owner, place.repo))
}

/// One pull request: what it is, and what it waits for.
fn pull_row(
    item: &Item,
    row: usize,
    login: &str,
    profile: &str,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
    let (icon, color) = match item.draft {
        true => (IconName::GitPullRequestDraft, muted),
        false => (IconName::GitPullRequest, t.green),
    };
    let now = chrono::Utc::now();
    let name = item.repo.split('/').nth(1).unwrap_or(&item.repo);
    let mut meta = vec![
        format!("#{}", item.number),
        name.to_string(),
        item.author.clone(),
    ];
    let when = crate::github::ago(&item.updated, now);
    if !when.is_empty() {
        meta.push(format!("updated {when}"));
    }
    meta.push(item.branch.clone());
    let mut tags = div().flex_none().flex().items_center().gap_1();
    for label in item.labels.iter().take(2) {
        tags = tags.child(tag(label.name.clone(), rgb(label.color).into(), t));
    }
    // What happens next: yours to do, in words and colour, or what it
    // waits for, quietly.
    let next = match (item.draft, item.need(login)) {
        (true, _) => div().text_size(zrem(12.)).text_color(muted).child("Draft"),
        (false, Some(need)) => {
            let color = need_color(need, t);
            // How long you were asked to review it, the longer the redder.
            let waited = (need == Need::Review)
                .then(|| item.asked_at(login))
                .and_then(|asked| Some((asked, hours_since(asked, now)?)));
            let waited = waited.map(|(asked, hours)| {
                let color = match hours {
                    ..24 => muted,
                    24..72 => super::board_view::readable(t.warning, t.is_dark()),
                    _ => t.red,
                };
                let tip = SharedString::from(format!(
                    "You were asked to review it {}.",
                    crate::github::ago(asked, now)
                ));
                div()
                    .id(("pulls-waited", row))
                    .flex_none()
                    .text_size(zrem(12.))
                    .text_color(color)
                    .child(waited_for(hours))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
            });
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(waited)
                .child(tag(need.action(), color, t).font_weight(FontWeight::SEMIBOLD))
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(14.))
                        .text_color(muted),
                )
        }
        (false, None) => div()
            .text_size(zrem(12.))
            .text_color(muted)
            .child(item.waits_for()),
    };
    let checks = item.checks.map(|c| {
        let (icon, color, said) = match c {
            Checks::Passed => (IconName::CircleCheck, t.green, "Passed"),
            Checks::Failed => (IconName::CircleX, t.red, "Failed"),
            Checks::Running => (IconName::Clock, t.warning, "Running"),
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(Icon::new(icon).size(px(14.)).text_color(color))
            .child(said)
    });
    let place = place_of(item);
    let (app, profile) = (app.clone(), profile.to_string());
    div()
        .id(("pulls-row", row))
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_center()
        .gap_3()
        .px(px(18.))
        .border_b_1()
        .border_color(border.opacity(0.6))
        .cursor_pointer()
        .hover(move |d| d.bg(muted.opacity(0.07)))
        .child(Icon::new(icon).size(px(18.)).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(zrem(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(item.title.clone()),
                        )
                        .child(tags),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(meta.join(" · ")),
                ),
        )
        .child(
            div()
                .flex_none()
                .w(px(260.))
                .flex()
                .justify_end()
                .child(next),
        )
        .child(
            div()
                .flex_none()
                .w(px(84.))
                .text_size(zrem(12.))
                .text_color(fg)
                .children(checks),
        )
        .child(
            div()
                .flex_none()
                .w(px(70.))
                .text_size(zrem(12.))
                .text_color(muted)
                .child(match item.comments {
                    0 => String::new(),
                    1 => "1 comment".to_string(),
                    n => format!("{n} comments"),
                }),
        )
        .child(
            div()
                .flex_none()
                .w(px(76.))
                .flex()
                .justify_end()
                .gap_0p5()
                .children(item.people.iter().take(3).map(|p| face(p))),
        )
        .on_click(move |_, window, cx| {
            let (place, profile) = (place.clone(), profile.clone());
            app.update(cx, |this, cx| {
                this.review_with(place, Some(profile), window, cx)
            })
        })
        .into_any_element()
}

/// How often a linked folder's remote is asked what is new.
const FETCH_EVERY: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// "1 commit", "3 commits".
pub(super) fn count_of(n: u32, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

#[cfg(test)]
mod tests {
    // (Not all of it: gpui has a `test` of its own.)
    use super::{hours_since, in_order, login_of, news, open_notice_parts, repos_of, waited_for};
    use crate::github::open::{Checks, Item, Need, Open, Review};
    use crate::workspaces::{CodeLink, Editor, Workspace};

    fn pull(number: u32, f: impl Fn(&mut Item)) -> Item {
        let mut it = Item {
            repo: "acme/web".into(),
            number,
            title: "T".into(),
            url: None,
            draft: false,
            author: "ann".into(),
            updated: String::new(),
            branch: String::new(),
            review: Some(Review::Required),
            checks: None,
            conflicts: false,
            comments: 0,
            labels: Vec::new(),
            people: Vec::new(),
            reviewers: vec!["me".into()],
            added: 0,
            removed: 0,
            created: String::new(),
            asked: Vec::new(),
            closes: Vec::new(),
        };
        f(&mut it);
        it
    }

    #[test]
    fn says_how_long_a_review_waited() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-21T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(hours_since("2026-12-21T09:30:00Z", now), Some(2));
        assert_eq!(hours_since("2026-12-18T12:00:00Z", now), Some(72));
        assert_eq!(hours_since("", now), None);
        let said: Vec<String> = [0, 5, 30, 72].map(waited_for).into();
        assert_eq!(
            said,
            [
                "just asked",
                "waiting 5 h",
                "waiting 1 day",
                "waiting 3 days"
            ]
        );
    }

    #[test]
    fn what_waits_for_you_comes_first_then_drafts_last() {
        let none = |it: &mut Item| it.reviewers.clear();
        let pulls = [
            pull(1, none),
            pull(2, |it| {
                none(it);
                it.draft = true;
            }),
            pull(3, |it| it.created = "2026-12-20".into()),
            pull(4, |it| it.created = "2026-12-18".into()),
        ];
        // (The review asked for longest ago first.)
        let order = in_order(&pulls, "me", "");
        assert_eq!(order, [vec![3, 2], vec![0], vec![1]]);
        assert_eq!(in_order(&pulls, "me", "#3").concat(), [2]);
    }

    #[test]
    fn tells_only_what_newly_needs_you() {
        let mut known = Default::default();
        let read = |pulls: Vec<Item>| Open {
            login: "me".into(),
            pulls,
            unseen: Vec::new(),
            more: false,
        };
        // The first reading only learns what there is.
        let first = read(vec![pull(1, |_| {}), pull(2, |p| p.reviewers.clear())]);
        assert!(news(&mut known, "w", &first).is_empty());
        // The same again: nothing new.
        assert!(news(&mut known, "w", &first).is_empty());
        // A new one asks for you; one of yours gets conflicts.
        let second = read(vec![
            pull(1, |_| {}),
            pull(2, |p| p.reviewers.clear()),
            pull(3, |_| {}),
            pull(4, |p| {
                p.author = "me".into();
                p.reviewers.clear();
                p.conflicts = true;
            }),
        ]);
        let new: Vec<(u32, Need)> = news(&mut known, "w", &second)
            .into_iter()
            .map(|(p, n)| (p.number, n))
            .collect();
        assert_eq!(new, [(3, Need::Review), (4, Need::Conflicts)]);
        // Another workspace learns on its own.
        assert!(news(&mut known, "other", &second).is_empty());
        // What it needs changes: that is new too.
        let third = read(vec![pull(4, |p| {
            p.author = "me".into();
            p.reviewers.clear();
            p.review = Some(Review::Approved);
        })]);
        let new: Vec<Need> = news(&mut known, "w", &third)
            .into_iter()
            .map(|(_, n)| n)
            .collect();
        assert_eq!(new, [Need::Merge]);
        // One you just opened can be merged, which you know; once its
        // checks passed, it is told.
        let mine = |checks| {
            read(vec![pull(5, |p| {
                p.author = "me".into();
                p.reviewers.clear();
                p.review = None;
                p.checks = checks;
            })])
        };
        assert!(news(&mut known, "w", &mine(None)).is_empty());
        assert!(news(&mut known, "w", &mine(Some(Checks::Running))).is_empty());
        let passed = mine(Some(Checks::Passed));
        assert_eq!(news(&mut known, "w", &passed).len(), 1);
    }

    #[test]
    fn a_notice_says_what_it_opens() {
        let one = open_notice_parts("pull|w1|acme/web|41").unwrap();
        assert_eq!(one.0, "w1");
        let place = one.1.unwrap();
        assert_eq!(
            (place.owner.as_str(), place.repo.as_str(), place.number),
            ("acme", "web", 41)
        );
        assert_eq!(
            open_notice_parts("pulls|w1").unwrap(),
            ("w1".to_string(), None)
        );
        assert!(open_notice_parts("pull|w1|nonsense|x").is_none());
        assert!(open_notice_parts("something else").is_none());
    }

    #[test]
    fn repositories_come_from_linked_code_then_by_hand() {
        let dir = std::env::temp_dir().join(format!("thumbi-repos-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(
            dir.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/web.git\n",
        )
        .unwrap();
        let w = Workspace {
            code: vec![CodeLink {
                path: dir.display().to_string(),
                editor: Editor::ALL[0],
            }],
            repos: vec!["Acme/Web".into(), "acme/api".into()],
            ..Default::default()
        };
        assert_eq!(
            repos_of(&w),
            [
                ("acme/web".to_string(), true),
                ("acme/api".to_string(), false)
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_login_is_the_one_chosen_for_pull_requests() {
        let mut w = Workspace::default();
        assert_eq!(login_of(&w), "");
        w.board = Some(crate::github::Board {
            profile: "gone".into(),
            ..Default::default()
        });
        // (A profile deleted since: this computer's.)
        assert_eq!(login_of(&w), "");
        w.github.profile = Some(String::new());
        assert_eq!(login_of(&w), "");
    }
}
