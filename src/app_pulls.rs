//! A workspace's open pull requests (child module of `app`): those of the
//! repositories its linked code comes from, and of the ones added by hand,
//! in one list. A click opens one on the review page. Everything here only
//! reads; see [`crate::github::open`].

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputEvent;
use gpui_kit::component::spinner::Spinner;

use super::board_view::{cure, face, own_gh, tag};
use super::*;
use crate::github::open::{self, Checks, Item, Need, Open};
use crate::github::pull::Place;
use crate::github::{Problem, Source};
use crate::workspaces::Workspace;

/// How old the list gets before it is read again.
const STALE: Duration = Duration::from_secs(120);
/// How often a login that was missing is looked for again.
const RETRY: Duration = Duration::from_secs(10);
/// A row's height: its two lines and the room around them.
const ROW_H: f32 = 64.;

/// How often workspaces' pull requests are looked at for counting, and
/// how old a count gets before it is read again.
const COUNT_TICK: Duration = Duration::from_secs(30);
const RECOUNT: Duration = Duration::from_secs(5 * 60);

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
    /// Waiting for someone else, or for checks.
    Others,
    Drafts,
}

/// One row of the list.
#[derive(Clone, Copy)]
enum Row {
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
}

/// The repositories a workspace's pull requests come from: its linked
/// folders' GitHub remotes, then the ones added by hand.
fn repos_of(w: &Workspace) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for link in w.code.iter().filter(|l| !l.is_workspace_file()) {
        for repo in open::remotes(std::path::Path::new(&link.path)) {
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

/// The login a workspace reads pull requests with: the one chosen for
/// them, else its board's, else this computer's.
fn login_of(w: &Workspace) -> String {
    w.github
        .profile
        .clone()
        .or_else(|| w.board.as_ref().map(|b| b.profile.clone()))
        .filter(|p| p.is_empty() || w.environments.iter().any(|e| e.id == *p))
        .unwrap_or_default()
}

impl ThumbiApp {
    fn pulls_workspace(&self) -> Option<&Workspace> {
        let page = self.pulls.as_ref()?;
        self.workspaces.iter().find(|w| w.id == page.workspace)
    }

    /// Open the workspace's list of open pull requests.
    pub(super) fn open_pulls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let (workspace, profile, repos) = (w.id.clone(), login_of(w), repos_of(w));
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
        self.board = None;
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
        });
        self.load_pulls(cx);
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
            && self.review.is_none()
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
    fn load_pulls(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.pulls_workspace().cloned() else {
            return;
        };
        // (A folder linked since, or a remote added, counts at once.)
        let repos = repos_of(&w);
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
            let read = cx
                .background_executor()
                .spawn(async move { open::open(&source, &names) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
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
                let seen = this.pulls.as_ref().and_then(|p| match &p.read {
                    Some(Ok(open)) => Some((Counts::of(open), p.workspace.clone())),
                    _ => None,
                });
                if let Some((counts, workspace)) = seen {
                    this.pull_counts
                        .insert(workspace.clone(), (Instant::now(), Some(counts)));
                    this.saw_pulls(&workspace, cx);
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
                    .update(cx, |this: &mut ThumbiApp, cx| this.count_next(cx))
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
                    .is_none_or(|(at, _)| at.elapsed() >= RECOUNT)
        });
        let Some(w) = due.cloned() else {
            return;
        };
        let repos: Vec<String> = repos_of(&w).into_iter().map(|(r, _)| r).collect();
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
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { open::open(&source, &repos) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.counting_pulls = false;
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
        let login = Button::new("pulls-login")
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
            });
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
            .child(login)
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
                    .on_click(cx.listener(|this, _, _, cx| this.load_pulls(cx)))
                    .into_any_element()
            })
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
        let found: Vec<usize> = (0..open.pulls.len())
            .filter(|&ix| open.pulls[ix].matches(&words))
            .collect();
        // Yours first, the most pressing first; then the rest by when
        // they were updated, as GitHub gave them.
        let mut yours: Vec<usize> = found
            .iter()
            .copied()
            .filter(|&ix| open.pulls[ix].need(login).is_some())
            .collect();
        yours.sort_by_key(|&ix| open.pulls[ix].need(login));
        let others: Vec<usize> = found
            .iter()
            .copied()
            .filter(|&ix| !open.pulls[ix].draft && open.pulls[ix].need(login).is_none())
            .collect();
        let drafts: Vec<usize> = found
            .iter()
            .copied()
            .filter(|&ix| open.pulls[ix].draft)
            .collect();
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
            let mut list = uniform_list("pulls-list", rows.len(), move |range, _, cx| {
                range
                    .map(|ix| match rows[ix] {
                        Row::Head(section, n) => section_row(section, n, cx),
                        Row::Nothing(text) => nothing_row(text, cx),
                        Row::Pull(p) => pull_row(&pulls[p], ix, &login, &profile, &app, cx),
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
            "Waiting on others",
            "Nothing for you to do: each says what it waits for.",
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
            let color = match need {
                Need::Review => t.primary,
                Need::Conflicts | Need::Failing => t.red,
                Need::Changes => t.warning,
                Need::Merge => t.green,
            };
            div()
                .flex()
                .items_center()
                .gap_1()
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
    let place = Place {
        owner: item.repo.split('/').next().unwrap_or_default().to_string(),
        repo: name.to_string(),
        number: item.number,
    };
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
                .w(px(210.))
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

#[cfg(test)]
mod tests {
    // (Not all of it: gpui has a `test` of its own.)
    use super::{login_of, repos_of};
    use crate::workspaces::{CodeLink, Editor, Workspace};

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
