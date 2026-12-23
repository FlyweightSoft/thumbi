//! A workspace's GitHub project (child module of `app`): the section on
//! its page, and the page that opens from there: choosing the project
//! and the login to read it with, its cards as columns or as a table,
//! and a card's details. A card's status can be changed, from its details
//! or by dragging it to another column; the rest of what can be done with
//! one is in [`card`]. See [`crate::github`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputEvent;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;

#[path = "app_card.rs"]
pub(super) mod card;
#[path = "app_reviewing.rs"]
pub(super) mod reviewing;

use super::workspaces_view::{section_card, section_heading};
use super::*;
use crate::github::{
    self, Board, By, Card, Details, Group, Kind, Listing, Place, Problem, Project, Source, State,
};
use crate::workspaces::Workspace;
use crate::workspaces::env::{Cli, is_separate};

/// How old the cards get before they are read again.
const STALE: Duration = Duration::from_secs(120);
/// How often a login that was missing is looked for again.
const RETRY: Duration = Duration::from_secs(10);
/// A card's height: its three rows, which grow with the text, and the
/// room around them, which doesn't.
fn card_height() -> Pixels {
    zrem(22. + 2. * 20. + 20.) + px(46.)
}
const ROW_H: f32 = 40.;
/// A column's width on the board.
const COLUMN_W: f32 = 300.;
/// How many labels the filter bar offers.
const LABELS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Number,
    Title,
    Status,
    Priority,
    People,
    Labels,
    Milestone,
    Repository,
}

impl Column {
    const ALL: [(Column, &str, f32); 8] = [
        (Column::Number, "#", 90.),
        (Column::Title, "Title", 0.),
        (Column::Status, "Status", 150.),
        (Column::Priority, "Priority", 84.),
        (Column::People, "People", 120.),
        (Column::Labels, "Labels", 220.),
        (Column::Milestone, "Milestone", 130.),
        (Column::Repository, "Repository", 140.),
    ];
}

/// Choosing the project: whose login, and what it can see.
struct Choosing {
    /// A profile's id, or empty for this computer's login.
    profile: String,
    search: Entity<InputState>,
    _search: Subscription,
    /// Whose projects to list, when looked up by name.
    owner: Option<String>,
    listing: Option<Result<Listing, Problem>>,
    looking: bool,
}

/// The page, while it is open.
pub(super) struct BoardPage {
    /// Which opening of the page this is, for what comes back late.
    id: String,
    /// The workspace, by id.
    workspace: String,
    choosing: Option<Choosing>,
    /// Counts the listings asked for: only the last one's answer is taken.
    /// (Not in `choosing`: an answer may come when that is a new one.)
    listings: u64,
    project: Option<Arc<Project>>,
    problem: Option<Problem>,
    loading: bool,
    /// Counts the projects chosen: cards of an earlier one are dropped.
    turn: u64,
    /// When the cards were last asked for.
    asked: Instant,
    read_at: Option<chrono::DateTime<chrono::Local>>,
    search: Entity<InputState>,
    _search: Subscription,
    /// Only cards with all of these labels.
    labels: Vec<String>,
    mine: bool,
    open_only: bool,
    sort: (Column, bool),
    /// What is shown, worked out when it changes and not on each frame.
    groups: Rc<Vec<Group>>,
    shown: usize,
    /// The card whose details show, by its id.
    card: Option<String>,
    /// Those details, with the id of the card they are of.
    details: Option<(String, Result<Details, Problem>)>,
    /// Counts the details asked for: only the last one's answer is taken.
    detail_reads: u64,
    /// The cards whose new status GitHub hasn't taken yet, by their ids.
    saving: HashSet<String>,
    /// Counts the changes sent and answered: cards asked for before one
    /// may not have it.
    changes: u64,
    /// Why the last change wasn't made.
    unsaved: Option<Problem>,
    tending: card::Tending,
    /// Its pull requests show, in place of its cards.
    reviews: bool,
    /// How wide the board was drawn last.
    width: Rc<std::cell::Cell<f32>>,
}

impl BoardPage {
    fn card(&self) -> Option<&Card> {
        let id = self.card.as_ref()?;
        self.project.as_ref()?.cards.iter().find(|c| c.id == *id)
    }

    /// Work out the groups again, for a project shown as `board` says.
    fn regroup(&mut self, board: &Board, pulls: Option<&reviewing::OnCards>, cx: &App) {
        let Some(project) = self.project.clone() else {
            self.groups = Rc::default();
            return;
        };
        let words = self.search.read(cx).value().trim().to_lowercase();
        let mut cards: Vec<usize> = (0..project.cards.len())
            .filter(|&ix| {
                let c = &project.cards[ix];
                (!self.open_only || c.state.is_open())
                    && (!self.mine || c.people.contains(&project.login))
                    && self
                        .labels
                        .iter()
                        .all(|l| c.labels.iter().any(|has| has.name == *l))
                    && c.matches(&words)
            })
            .collect();
        self.shown = cards.len();
        let key = if !board.cards {
            self.sort_cards(&project, &mut cards);
            &board.groups
        } else {
            &board.columns
        };
        let by = match project.by(key) {
            // (Columns of nothing would be one long list.)
            By::Nothing if board.cards => project.by(""),
            by => by,
        };
        self.groups = Rc::new(match by {
            By::Next => reviewing::next_groups(&project, &cards, pulls, board.cards),
            by => project.groups(&by, &cards, board.cards),
        });
    }

    fn sort_cards(&self, project: &Project, cards: &mut [usize]) {
        let (column, down) = self.sort;
        let statuses: HashMap<&str, usize> = project
            .status()
            .iter()
            .flat_map(|f| f.options.iter().flatten().enumerate())
            .map(|(ix, (name, _))| (name.as_str(), ix))
            .collect();
        let status = project.status().map(|f| f.name.as_str()).unwrap_or("");
        let priorities: HashMap<&str, usize> = project
            .fields
            .iter()
            .filter(|f| f.name.eq_ignore_ascii_case("priority"))
            .flat_map(|f| f.options.iter().flatten().enumerate())
            .map(|(ix, (name, _))| (name.as_str(), ix))
            .collect();
        // A list's choices sort as the project has them, not by name.
        let place = |of: &HashMap<&str, usize>, s: &str| {
            let at = of.get(s).copied().unwrap_or(usize::MAX);
            (at as u64, s.to_lowercase())
        };
        // What has nothing in the column goes last, whichever way it runs.
        let key = |ix: usize| -> Option<(u64, String)> {
            let c = &project.cards[ix];
            let words =
                |s: Option<&str>| s.filter(|s| !s.is_empty()).map(|s| (0, s.to_lowercase()));
            match column {
                Column::Number => c.number.map(|n| (n, String::new())),
                Column::Title => words(Some(&c.title)),
                Column::Status => c.value(status).map(|s| place(&statuses, s)),
                Column::Priority => project.priority(c).map(|s| place(&priorities, s)),
                Column::People => words(c.people.first().map(String::as_str)),
                Column::Labels => words(c.labels.first().map(|l| l.name.as_str())),
                Column::Milestone => words(c.milestone.as_deref()),
                Column::Repository => words(Some(&c.repo)),
            }
        };
        cards.sort_by_cached_key(|&ix| key(ix));
        let empty = cards.iter().take_while(|&&ix| key(ix).is_none()).count();
        cards.rotate_left(empty);
        if down {
            let filled = cards.len() - empty;
            cards[..filled].reverse();
        }
    }

    /// The labels to filter by: the ones chosen, then the most used.
    fn label_choices(&self) -> Vec<String> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for label in self
            .project
            .iter()
            .flat_map(|p| &p.cards)
            .flat_map(|c| &c.labels)
        {
            *counts.entry(&label.name).or_default() += 1;
        }
        let mut often: Vec<(&str, usize)> = counts.into_iter().collect();
        often.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let mut out: Vec<String> = often
            .into_iter()
            .take(LABELS)
            .map(|(name, _)| name.to_string())
            .collect();
        // (One chosen before its cards went stays, to be taken off.)
        for label in &self.labels {
            if !out.contains(label) {
                out.push(label.clone());
            }
        }
        out
    }
}

pub(super) fn state_look(
    card_kind: Kind,
    state: State,
    t: &gpui_kit::component::theme::Theme,
) -> (IconName, Hsla) {
    let purple: Hsla = rgb(0x9b5de5).into();
    match (card_kind, state) {
        (Kind::Hidden, _) => (IconName::Lock, t.muted_foreground),
        (Kind::Draft, _) => (IconName::CircleDashed, t.muted_foreground),
        (Kind::Pull, State::Merged) => (IconName::GitMerge, purple),
        (Kind::Pull, State::Draft) => (IconName::GitPullRequestDraft, t.muted_foreground),
        (Kind::Pull, State::Closed) => (IconName::GitPullRequestClosed, t.red),
        (Kind::Pull, _) => (IconName::GitPullRequest, t.green),
        (_, State::NotPlanned) => (IconName::CircleSlash, t.muted_foreground),
        (_, State::Closed) => (IconName::CircleCheck, purple),
        _ => (IconName::CircleDot, t.green),
    }
}

/// A person, as two letters on a colour of their own.
pub(super) fn face(login: &str) -> Div {
    let hue = login
        .bytes()
        .fold(0u32, |h, b| (h.wrapping_mul(31) + b as u32) % 360);
    let letters: String = login.chars().take(2).collect::<String>().to_uppercase();
    div()
        .flex_none()
        .size(zrem(22.))
        .rounded_full()
        .bg(hsla(hue as f32 / 360., 0.5, 0.42, 1.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(zrem(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(white())
        .child(letters)
}

pub(super) fn pill(text: impl Into<SharedString>, color: Hsla, fg: Hsla) -> Div {
    div()
        .flex_none()
        .max_w(zrem(180.))
        .truncate()
        .px(px(8.))
        .rounded_full()
        .border_1()
        .border_color(color.opacity(0.35))
        .bg(color.opacity(0.16))
        .text_size(zrem(12.))
        .line_height(zrem(18.))
        .text_color(fg)
        .child(text.into())
}

/// A label or a choice in its own colour, its words readable on the page:
/// darker on a light one and lighter on a dark one, so that a pale
/// colour (GitHub's labels are often pale) doesn't fade into it.
pub(super) fn tag(
    text: impl Into<SharedString>,
    color: Hsla,
    t: &gpui_kit::component::theme::Theme,
) -> Div {
    pill(text, color, readable(color, t.is_dark()))
}

/// The colour's own hue, light or dark enough to read as text.
pub(super) fn readable(color: Hsla, dark: bool) -> Hsla {
    match dark {
        true => hsla(color.h, color.s.min(0.85), color.l.max(0.75), 1.),
        false => hsla(color.h, color.s.min(0.85), color.l.min(0.32), 1.),
    }
}

fn dot(color: Hsla) -> Div {
    div().flex_none().size(zrem(10.)).rounded_full().bg(color)
}

/// A card's priority in its own colour: the project's for it, or the
/// warning one for a label.
fn priority_color(project: &Project, value: &str, t: &gpui_kit::component::theme::Theme) -> Hsla {
    project
        .fields
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case("priority"))
        .and_then(|f| f.options.as_ref())
        .and_then(|o| o.iter().find(|(name, _)| name == value))
        .map_or(t.warning, |(_, c)| rgb(*c).into())
}

fn color_of(group: &Group, muted: Hsla) -> Hsla {
    group.color.map_or(muted, |c| rgb(c).into())
}

/// "#12 · web", or what it is when it has no number.
fn card_place(card: &Card) -> String {
    let repo = card.repo.split('/').nth(1).unwrap_or_default();
    match (card.number, card.kind) {
        (Some(n), _) if !repo.is_empty() => format!("#{n} · {repo}"),
        (Some(n), _) => format!("#{n}"),
        (None, Kind::Draft) => "Draft".to_string(),
        (None, _) => String::new(),
    }
}

/// This profile's `gh` keeps a login of its own.
pub(super) fn own_gh(w: &Workspace, profile: &str) -> bool {
    w.environments
        .iter()
        .any(|e| e.id == profile && is_separate(&e.private, Cli::Gh))
}

/// What to look for among the projects listed. The name or link that was
/// looked up isn't also a search in what it found.
fn search_words(typed: &str, looked_up: Option<&str>) -> String {
    match github::place(typed) {
        Some(Place::Owner(name)) if Some(name.as_str()) == looked_up => String::new(),
        _ => typed.trim().to_lowercase(),
    }
}

/// The command that puts a missing login right. A profile's own `gh`
/// keeps its login in the profile's folder, not in this Mac's keychain.
/// `scope`: the permission to ask for too.
pub(super) fn cure(
    problem: &Problem,
    separate: bool,
    scope: Option<&str>,
) -> Option<(&'static str, String)> {
    let (label, command, scope) = match problem {
        Problem::SignedOut | Problem::NoLogin => ("Sign In", "login", scope),
        Problem::NoPermission(None) => ("Give Permission", "refresh", scope),
        // (Only asked for once something is changed.)
        Problem::ReadOnly(None) => ("Give Permission", "refresh", Some("project")),
        _ => return None,
    };
    let mut command = format!("gh auth {command} --hostname {}", github::HOST);
    if let Some(scope) = scope {
        command.push_str(&format!(" -s {scope}"));
    }
    Some((
        label,
        // (A profile sent to a folder by a secret has its own login too.)
        match separate || *problem == Problem::NoLogin {
            true => format!("{command} --insecure-storage"),
            false => command,
        },
    ))
}

impl ThumbiApp {
    /// The board's project, when it is open and read.
    pub(super) fn board_project(&self) -> Option<Arc<Project>> {
        self.board.as_ref()?.project.clone()
    }

    /// Read the open board again, if one is open.
    pub(super) fn reload_board(&mut self, cx: &mut Context<Self>) {
        if self.board.as_ref().is_some_and(|p| p.choosing.is_none()) {
            self.load_board(cx);
        }
    }

    fn board_workspace(&self) -> Option<&Workspace> {
        let page = self.board.as_ref()?;
        self.workspaces.iter().find(|w| w.id == page.workspace)
    }

    fn set_board(&mut self, change: impl FnOnce(&mut Board), cx: &mut Context<Self>) {
        let Some(id) = self.board.as_ref().map(|p| p.workspace.clone()) else {
            return;
        };
        let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) else {
            return;
        };
        change(w.board.get_or_insert_default());
        // A failed save is said here: the workspace's page, which would,
        // isn't in sight. What that page was saying already stays there.
        let earlier = self.collection_notice.take();
        self.persist_workspaces(cx);
        if let Some(notice) = std::mem::replace(&mut self.collection_notice, earlier) {
            self.toast(false, notice);
        }
        self.regroup_board(cx);
    }

    pub(super) fn regroup_board(&mut self, cx: &mut Context<Self>) {
        let board = self
            .board_workspace()
            .and_then(|w| w.board.clone())
            .unwrap_or_default();
        let pulls = self.pulls_read().then(|| self.on_cards());
        if let Some(page) = &mut self.board {
            page.regroup(&board, pulls.as_ref(), cx);
        }
        cx.notify();
    }

    /// Open the workspace's board, or the choice of one.
    pub(super) fn open_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let (workspace, chosen) = (w.id.clone(), w.board.is_some());
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search cards…"));
        let sub = cx.subscribe(&search, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.regroup_board(cx);
            }
        });
        let id = crate::workspaces::env::new_id();
        self.board = Some(BoardPage {
            id: id.clone(),
            workspace,
            choosing: None,
            listings: 0,
            project: None,
            problem: None,
            loading: false,
            turn: 0,
            asked: Instant::now(),
            read_at: None,
            search,
            _search: sub,
            labels: Vec::new(),
            mine: false,
            open_only: false,
            sort: (Column::Number, true),
            groups: Rc::default(),
            shown: 0,
            card: None,
            details: None,
            detail_reads: 0,
            saving: HashSet::new(),
            changes: 0,
            unsaved: None,
            tending: Default::default(),
            reviews: false,
            width: Rc::default(),
        });
        self.start_pulls(window, cx);
        if chosen {
            self.load_board(cx);
            self.load_pulls(cx);
        } else {
            self.choose_project(window, cx);
        }
        // Read again while it is in front: now and then, and soon when a
        // login was missing (it is being put right in a terminal).
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(RETRY).await;
                let open = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    if this.board.as_ref().is_none_or(|p| p.id != id) {
                        return false;
                    }
                    this.refresh_board(cx);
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

    fn refresh_board(&mut self, cx: &mut Context<Self>) {
        let in_front = self.screen == AppScreen::Connection
            && self.review.is_none()
            && self.board_workspace().map(|w| &w.name) == self.collection.as_ref()
            && cx.active_window().is_some();
        let Some(page) = self.board.as_ref().filter(|_| in_front) else {
            return;
        };
        match &page.choosing {
            Some(choosing) => {
                if let Some(Err(problem)) = &choosing.listing
                    && problem.fixable()
                    && !choosing.looking
                {
                    self.list_projects(choosing.owner.clone(), cx);
                }
            }
            None => {
                let soon = page.problem.as_ref().is_some_and(Problem::fixable);
                if soon || page.asked.elapsed() >= STALE {
                    self.load_board(cx);
                }
            }
        }
    }

    /// Read the cards (again); what is shown stays until they are here.
    fn load_board(&mut self, cx: &mut Context<Self>) {
        let Some((source, board)) = self.board_workspace().and_then(|w| {
            let board = w.board.clone()?;
            let source = Source {
                workspace: w.clone(),
                profile: board.profile.clone(),
            };
            Some((source, board))
        }) else {
            return;
        };
        let Some(page) = self.board.as_mut().filter(|p| !p.loading) else {
            return;
        };
        page.loading = true;
        page.asked = Instant::now();
        let (id, turn, changes) = (page.id.clone(), page.turn, page.changes);
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { github::project(&source, &board.owner, board.number) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.board.as_mut().filter(|p| p.id == id && p.turn == turn)
                else {
                    return;
                };
                page.loading = false;
                // A status was changed meanwhile, and these may be from
                // before it. The last change to be answered reads again.
                if page.changes != changes || !page.saving.is_empty() {
                    if page.saving.is_empty() {
                        this.load_board(cx);
                    }
                    cx.notify();
                    return;
                }
                let fine = read.is_ok();
                let title = match read {
                    Ok(project) => {
                        let title = project.title.clone();
                        page.project = Some(Arc::new(project));
                        page.problem = None;
                        page.read_at = Some(chrono::Local::now());
                        // A card that left the project has no details.
                        if page.card().is_none() {
                            page.card = None;
                            page.details = None;
                        }
                        Some(title)
                    }
                    Err(problem) => {
                        page.problem = Some(problem);
                        None
                    }
                };
                // Renamed on GitHub.
                let known = this.board_workspace().and_then(|w| w.board.as_ref());
                match title {
                    Some(title) if known.is_some_and(|b| b.title != title) => {
                        this.set_board(|b| b.title = title, cx)
                    }
                    _ => this.regroup_board(cx),
                }
                if fine {
                    this.load_details(cx);
                    this.repos_of_cards(cx);
                }
            });
        })
        .detach();
    }

    // ---- choosing the project ----

    fn choose_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.board_workspace() else {
            return;
        };
        // The login it has, or the project's own one if a profile has
        // that, or this computer's.
        let profile = match &w.board {
            Some(board) if w.environments.iter().any(|e| e.id == board.profile) => {
                board.profile.clone()
            }
            Some(board) if board.profile.is_empty() => String::new(),
            _ => w
                .environments
                .iter()
                .find(|e| is_separate(&e.private, Cli::Gh))
                .map(|e| e.id.clone())
                .unwrap_or_default(),
        };
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(
                "Find a project, or paste its link or an owner's name and press Return",
            )
        });
        let sub = cx.subscribe(&search, |this, _, ev: &InputEvent, cx| match ev {
            InputEvent::PressEnter { .. } => this.look_up_place(cx),
            InputEvent::Change => {
                // Emptied after looking someone up: back to one's own.
                let back = this
                    .board
                    .as_ref()
                    .and_then(|p| p.choosing.as_ref())
                    .is_some_and(|c| c.owner.is_some() && c.search.read(cx).value().is_empty());
                if back {
                    this.list_anew(None, cx);
                }
                cx.notify()
            }
            _ => {}
        });
        if let Some(page) = &mut self.board {
            page.choosing = Some(Choosing {
                profile,
                search,
                _search: sub,
                owner: None,
                listing: None,
                looking: false,
            });
        }
        self.list_projects(None, cx);
    }

    /// The same, with what was listed taken away first: it was another
    /// login's or another owner's.
    fn list_anew(&mut self, owner: Option<String>, cx: &mut Context<Self>) {
        if let Some(choosing) = self.board.as_mut().and_then(|p| p.choosing.as_mut()) {
            choosing.listing = None;
        }
        self.list_projects(owner, cx);
    }

    /// What the login chosen can see: everything of its own, or `owner`'s.
    fn list_projects(&mut self, owner: Option<String>, cx: &mut Context<Self>) {
        let Some(workspace) = self.board_workspace().cloned() else {
            return;
        };
        let Some(page) = &mut self.board else {
            return;
        };
        let id = page.id.clone();
        let Some(choosing) = &mut page.choosing else {
            return;
        };
        page.listings += 1;
        let turn = page.listings;
        choosing.looking = true;
        choosing.owner = owner.clone();
        let source = Source {
            workspace,
            profile: choosing.profile.clone(),
        };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { github::projects(&source, owner.as_deref()) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(choosing) = this
                    .board
                    .as_mut()
                    .filter(|p| p.id == id && p.listings == turn)
                    .and_then(|p| p.choosing.as_mut())
                {
                    choosing.looking = false;
                    choosing.listing = Some(read);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Return in the search box: a link opens its project, a name lists
    /// its owner's.
    fn look_up_place(&mut self, cx: &mut Context<Self>) {
        let Some(choosing) = self.board.as_ref().and_then(|p| p.choosing.as_ref()) else {
            return;
        };
        match github::place(&choosing.search.read(cx).value()) {
            Some(Place::Project(owner, number)) => {
                self.use_project(owner, number, String::new(), cx)
            }
            Some(Place::Owner(owner)) => self.list_anew(Some(owner), cx),
            None => {
                self.toast(
                    false,
                    "That is neither a GitHub project's link nor an owner's name.",
                );
                cx.notify();
            }
        }
    }

    fn use_project(&mut self, owner: String, number: u32, title: String, cx: &mut Context<Self>) {
        let Some(page) = &mut self.board else {
            return;
        };
        let Some(choosing) = page.choosing.take() else {
            return;
        };
        page.turn += 1;
        page.loading = false;
        page.project = None;
        page.problem = None;
        page.read_at = None;
        page.saving.clear();
        page.unsaved = None;
        page.labels.clear();
        page.card = None;
        page.details = None;
        self.set_board(
            |board| {
                // (How it is shown stays, unless it is another project.)
                if (&board.owner, board.number) != (&owner, number) {
                    board.columns = String::new();
                    board.groups = String::new();
                }
                board.owner = owner;
                board.number = number;
                board.title = title;
                board.profile = choosing.profile;
            },
            cx,
        );
        self.load_board(cx);
        self.pulls_anew(cx);
    }

    fn remove_board(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.board.take()
            && let Some(w) = self.workspaces.iter_mut().find(|w| w.id == page.workspace)
        {
            w.board = None;
            self.persist_workspaces(cx);
        }
        self.pulls = None;
        cx.notify();
    }

    /// Run what puts the login right in a terminal, with the same profile.
    fn cure_board(&mut self, command: String, cx: &mut Context<Self>) {
        let Some(w) = self.board_workspace() else {
            return;
        };
        let profile = match self.board.as_ref().and_then(|p| p.choosing.as_ref()) {
            Some(choosing) => choosing.profile.clone(),
            None => w.board.clone().unwrap_or_default().profile,
        };
        let name = w.name.clone();
        self.sign_in_to_github(&name, &profile, command, cx);
    }

    pub(super) fn sign_in_to_github(
        &mut self,
        name: &str,
        profile: &str,
        command: String,
        cx: &mut Context<Self>,
    ) {
        let title = "gh sign-in".to_string();
        // (An older notice isn't about this.)
        self.collection_notice = None;
        if profile.is_empty() {
            self.run_on_this_mac(name, title, command, cx);
        } else {
            self.run_in_env(name, profile, None, Some((title, command)), cx);
            // (A profile that can't start its terminal says why there.)
            if let Some(notice) = self.collection_notice.take() {
                self.toast(false, notice);
            }
        }
    }

    // ---- a card's status ----

    /// Give a card another status (None: no status). It shows at once, and
    /// goes back if GitHub doesn't take it.
    fn set_card_status(&mut self, id: String, to: Option<String>, cx: &mut Context<Self>) {
        let Some(workspace) = self.board_workspace().cloned() else {
            return;
        };
        let Some(page) = &mut self.board else {
            return;
        };
        // (One change of a card at a time: two could arrive in either order.)
        if page.saving.contains(&id) {
            return;
        }
        let Some(project) = &mut page.project else {
            return;
        };
        let Some(change) = project.change(&id, to.as_deref()) else {
            return;
        };
        let had = Arc::make_mut(project).put(&id, to);
        page.saving.insert(id.clone());
        page.changes += 1;
        page.unsaved = None;
        let (opening, turn) = (page.id.clone(), page.turn);
        let source = Source {
            profile: workspace.board.clone().unwrap_or_default().profile,
            workspace,
        };
        self.regroup_board(cx);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let set = cx
                .background_executor()
                .spawn(async move { github::set_status(&source, &change) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let page = this
                    .board
                    .as_mut()
                    .filter(|p| p.id == opening && p.turn == turn);
                let Some(page) = page else {
                    // The board was left: said where the user is now.
                    if let Err(problem) = set {
                        this.toast(
                            false,
                            format!("A card's status wasn't changed. {}", problem.explain()),
                        );
                        cx.notify();
                    }
                    return;
                };
                page.saving.remove(&id);
                page.changes += 1;
                if let Err(problem) = set {
                    if let Some(project) = &mut page.project {
                        Arc::make_mut(project).put(&id, had);
                    }
                    page.unsaved = Some(problem);
                }
                let done = page.saving.is_empty();
                this.regroup_board(cx);
                // What GitHub has now: a project can close an issue that is
                // done, and a change that wasn't answered may have been made.
                if done {
                    this.load_board(cx);
                }
            });
        })
        .detach();
    }

    /// The menu that changes a card's status.
    fn status_menu(&self, page: &BoardPage, card: &Card, muted: Hsla) -> Option<AnyElement> {
        let project = page.project.as_ref()?;
        let saving = page.saving.contains(&card.id);
        status_picker(
            project,
            card,
            saving,
            "board-card-status".into(),
            muted,
            |b| b.outline().min_w(px(150.)),
        )
    }

    // ---- a card's details ----

    fn open_card(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.board {
            page.card = match &page.card {
                // Clicked again: closed.
                Some(open) if *open == id => None,
                _ => Some(id),
            };
        }
        self.load_details(cx);
        cx.notify();
    }

    /// Escape: the details close first. False when there were none.
    pub(super) fn close_card(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.screen == AppScreen::Connection
            && self.board.as_mut().is_some_and(|p| p.card.take().is_some());
        if closed {
            cx.notify();
        }
        closed
    }

    /// Read the open card's comments and links, when it opens and with
    /// each reading of the cards: a pull request's checks finish without
    /// the card itself changing. What is shown stays until then.
    fn load_details(&mut self, cx: &mut Context<Self>) {
        self.load_offers(cx);
        let Some(workspace) = self.board_workspace().cloned() else {
            return;
        };
        let Some(page) = &mut self.board else {
            return;
        };
        let Some(card) = page.card() else {
            return;
        };
        let (id, content) = (card.id.clone(), card.content.clone());
        if content.is_empty() {
            return;
        }
        let source = Source {
            profile: workspace.board.clone().unwrap_or_default().profile,
            workspace,
        };
        page.detail_reads += 1;
        let (opening, turn) = (page.id.clone(), page.detail_reads);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = cx
                .background_executor()
                .spawn(async move { github::details(&source, &content) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this
                    .board
                    .as_mut()
                    .filter(|p| p.id == opening && p.detail_reads == turn)
                    .filter(|p| p.card.as_ref() == Some(&id))
                {
                    match (&mut page.details, read) {
                        // What was read before stays, and says that it is old.
                        (Some((of, Ok(known))), Err(problem)) if *of == id => {
                            known.note = Some(format!(
                                "This couldn't be read again. {}",
                                problem.explain()
                            ));
                        }
                        (details, read) => *details = Some((id, read)),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---- drawing ----

    /// The board's part of a workspace's page.
    pub(super) fn board_section(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg) = (t.muted_foreground, t.foreground);
        let ui = crate::settings::ui_font();
        let w = &self.workspaces[wix];
        let (label, icon) = match &w.board {
            Some(_) => ("Open Board", IconName::SquareKanban),
            None => ("Choose Project", IconName::Plus),
        };
        let heading = section_heading(
            IconName::SquareKanban,
            "GitHub Board",
            w.board.iter().count().to_string(),
            Some(
                // (Narrow, beside the AI chat: the buttons wrap.)
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .flex_shrink(1.)
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .children(self.pull_badges(w, cx).map(|d| d.mr_1()))
                    .child(
                        Button::new("ws-pulls")
                            .toolbar_icon(IconName::GitPullRequest)
                            // (On the board, when there is one.)
                            .label(match w.board.is_some() {
                                true => "Reviews",
                                false => "Pull Requests",
                            })
                            .tooltip("The open pull requests, what waits for you first")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_pulls(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("ws-pull-open")
                            .toolbar_icon(IconName::Link)
                            .label("Open by Link")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.ask_for_pull(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("ws-new-issue")
                            .toolbar_icon(IconName::Plus)
                            .label("New Issue")
                            .tooltip("Write one, or say a few words and let the AI write it.")
                            .on_click(cx.listener(|this, _, window, cx| {
                                // (On the board too, when there is one.)
                                let board = this
                                    .collection_ix()
                                    .is_some_and(|ix| this.workspaces[ix].board.is_some());
                                if board {
                                    this.open_board(window, cx);
                                }
                                this.new_issue(window, cx)
                            })),
                    )
                    .child(
                        Button::new("ws-board-open")
                            .toolbar_icon(icon)
                            .label(label)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_board(window, cx)),
                            ),
                    )
                    .into_any_element(),
            ),
            cx,
        );
        let line = div()
            .px(px(16.))
            .py(px(12.))
            .text_size(zrem(13.))
            .font_family(ui)
            .text_color(muted);
        let line = match &w.board {
            None => line.child(
                "Show this project's GitHub board here: its issues and pull requests by status.",
            ),
            Some(board) => {
                let login = match w.environments.iter().find(|e| e.id == board.profile) {
                    Some(env) => format!("with the {} profile's login", env.name),
                    None if board.profile.is_empty() => "with this computer's login".to_string(),
                    None => "its profile was deleted".to_string(),
                };
                line.flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .id("ws-board-name")
                            .flex_none()
                            .max_w(px(420.))
                            .truncate()
                            .text_size(zrem(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .hover(|d| d.underline())
                            .cursor_pointer()
                            .child(match board.title.is_empty() {
                                true => format!("Project #{}", board.number),
                                false => board.title.clone(),
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_board(window, cx)),
                            ),
                    )
                    .child(div().min_w_0().truncate().child(format!(
                        "{} · project #{} · {login}",
                        board.owner, board.number
                    )))
            }
        };
        section_card(cx)
            .child(heading)
            .child(line)
            .into_any_element()
    }

    /// The whole page, in place of the workspace's.
    pub(super) fn render_board(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = &self.board else {
            return div().into_any_element();
        };
        let w = &self.workspaces[wix];
        let body = match &page.choosing {
            Some(choosing) => self.render_choosing(w, choosing, cx),
            None if page.reviews => self.board_pulls(w, cx),
            None => self.render_project(w, page, cx),
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .font_family(crate::settings::ui_font())
            .text_color(cx.theme().foreground)
            .child(super::review_view::measure(page.width.clone()))
            .child(self.board_bar(w, page, cx))
            .child(body)
            .into_any_element()
    }

    /// The bar over the page: the way back, and what can be done here.
    fn board_bar(&self, w: &Workspace, page: &BoardPage, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        // The pull requests are a page of their own: from there, back to the
        // board.
        let reviews = page.reviews && page.choosing.is_none();
        let to = match reviews {
            true => "Board".to_string(),
            false => w.name.clone(),
        };
        let back = crate::ui::back_button("board-back", to).on_click(cx.listener(
            move |this, _, _, cx| {
                if reviews {
                    return this.show_reviews(false, cx);
                }
                // From the choice of another project, back to the board.
                let has = this.board_workspace().is_some_and(|w| w.board.is_some());
                match &mut this.board {
                    Some(page) if has && page.choosing.is_some() => {
                        page.choosing = None;
                        if page.project.is_none() {
                            this.load_board(cx);
                        }
                    }
                    _ => {
                        this.board = None;
                        this.pulls = None;
                        this.review = None;
                    }
                }
                cx.notify();
            },
        ));
        let bar = crate::ui::back_bar(back, cx);
        if page.choosing.is_some() {
            return bar.child(div().flex_1()).when(w.board.is_some(), |d| {
                d.child(
                    Button::new("board-remove")
                        .small()
                        .outline()
                        .label("Remove Board")
                        .tooltip("The workspace stops showing it. Nothing changes on GitHub.")
                        .on_click(cx.listener(|this, _, _, cx| this.remove_board(cx))),
                )
            });
        }
        let board = w.board.clone().unwrap_or_default();
        let title = page
            .project
            .as_ref()
            .map(|p| p.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or(board.title);
        let url = page.project.as_ref().and_then(|p| p.url.clone());
        let place = match &page.project {
            Some(p) => format!("{} #{} · as {}", p.owner, p.number, p.login),
            None => format!("{} #{}", board.owner, board.number),
        };
        let (title, place) = match reviews {
            true => ("Reviews".into(), title),
            false => (title, place),
        };
        let bar = bar.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zrem(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(place),
                ),
        );
        // Over a review: only where it is, and the way to the rest.
        if self.review.is_some() {
            return bar.when(!reviews, |d| d.child(self.reviews_button(cx)));
        }
        let pulls = self.pulls.as_ref().filter(|_| page.reviews);
        let search = pulls.map_or(&page.search, |p| p.search());
        let loading = pulls.map_or(page.loading, |p| p.loading());
        let bar = bar
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .child(crate::ui::search_input(search, cx)),
            )
            .child(if loading {
                div()
                    .flex_none()
                    .size(px(21.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().small())
                    .into_any_element()
            } else {
                crate::ui::icon_button("board-refresh", IconName::RefreshCw, "Read Again")
                    .on_click(cx.listener(|this, _, _, cx| this.board_follows(cx)))
                    .into_any_element()
            });
        // What is done with the board itself stays on the board.
        if reviews {
            return bar;
        }
        bar.children(url.map(|url| {
            crate::ui::icon_button("board-web", IconName::ExternalLink, "Open on GitHub")
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
        .child(self.reviews_button(cx))
        .child(
            Button::new("board-new-issue")
                .small()
                .primary()
                .icon(Icon::new(IconName::Plus).size(px(13.)))
                .label("New Issue")
                .tooltip("Write one, or say a few words and let the AI write it.")
                .on_click(cx.listener(|this, _, window, cx| this.new_issue(window, cx))),
        )
        .child(
            Button::new("board-change")
                .toolbar()
                .label("Change Project")
                .on_click(cx.listener(|this, _, window, cx| this.choose_project(window, cx))),
        )
    }

    fn board_problem(
        &self,
        w: &Workspace,
        profile: &str,
        problem: &Problem,
        cx: &mut Context<Self>,
    ) -> Div {
        let cure = cure(problem, own_gh(w, profile), Some("read:project"));
        self.github_problem(
            problem,
            cure,
            |this, cx| match this.board.as_ref().is_some_and(|p| p.choosing.is_some()) {
                true => {
                    let owner = this
                        .board
                        .as_ref()
                        .and_then(|p| p.choosing.as_ref())
                        .and_then(|c| c.owner.clone());
                    this.list_projects(owner, cx)
                }
                false => this.load_board(cx),
            },
            |this, command, cx| this.cure_board(command, cx),
            cx,
        )
    }

    /// What went wrong, and the ways to put it right: the command for it,
    /// with its button's label.
    pub(super) fn github_problem(
        &self,
        problem: &Problem,
        cure: Option<(&'static str, String)>,
        retry: fn(&mut Self, &mut Context<Self>),
        run: fn(&mut Self, String, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = cx.theme().muted_foreground;
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .px(px(24.))
            .py(px(40.))
            .child(
                Icon::new(IconName::SquareKanban)
                    .size(px(28.))
                    .text_color(muted),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child(problem.explain()),
            )
            .children(cure.as_ref().map(|(_, command)| {
                div()
                    .text_size(zrem(12.))
                    .font_family(crate::settings::editor_font())
                    .text_color(muted)
                    .child(command.clone())
            }))
            .when(*problem == Problem::NoGh, |d| {
                d.child(
                    Button::new("board-get-gh")
                        .small()
                        .outline()
                        .label("How to Install It")
                        .on_click(|_, _, cx| cx.open_url("https://cli.github.com")),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("board-retry")
                            .small()
                            .outline()
                            .label("Try Again")
                            .on_click(cx.listener(move |this, _, _, cx| retry(this, cx))),
                    )
                    .children(cure.map(|(label, command)| {
                        Button::new("board-cure")
                            .small()
                            .primary()
                            .label(label)
                            .tooltip("Runs the command above in a terminal here")
                            .on_click(
                                cx.listener(move |this, _, _, cx| run(this, command.clone(), cx)),
                            )
                    })),
            )
    }

    fn render_choosing(
        &self,
        w: &Workspace,
        choosing: &Choosing,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let hover = muted.opacity(0.08);
        // Whose login reads it: said first, as it decides what is listed.
        let mut logins = vec![(String::new(), "This Computer".to_string())];
        logins.extend(
            w.environments
                .iter()
                .map(|e| (e.id.clone(), e.name.clone())),
        );
        let picker = (logins.len() > 1).then(|| {
            let mut track = crate::ui::segmented(cx);
            for (ix, (id, name)) in logins.into_iter().enumerate() {
                let active = id == choosing.profile;
                track = track.child(
                    crate::ui::segment(("board-login", ix), name, active, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(choosing) =
                                this.board.as_mut().and_then(|p| p.choosing.as_mut())
                            {
                                choosing.profile = id.clone();
                            }
                            let owner = this
                                .board
                                .as_ref()
                                .and_then(|p| p.choosing.as_ref())
                                .and_then(|c| c.owner.clone());
                            this.list_anew(owner, cx);
                        }),
                    ),
                );
            }
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .text_size(zrem(13.))
                        .text_color(muted)
                        .child("GitHub login of"),
                )
                .child(track)
        });
        let typed = choosing.search.read(cx).value();
        let words = search_words(&typed, choosing.owner.as_deref());
        let mut list = div().flex().flex_col();
        match &choosing.listing {
            None => {
                list = list.child(
                    div()
                        .flex()
                        .justify_center()
                        .py(px(40.))
                        .child(Spinner::new()),
                );
            }
            Some(Err(problem)) => {
                list = list.child(self.board_problem(w, &choosing.profile, problem, cx));
            }
            Some(Ok(listing)) => {
                let found: Vec<_> = listing
                    .projects
                    .iter()
                    .filter(|p| {
                        let hay = format!("{} {} #{}", p.owner, p.title, p.number).to_lowercase();
                        words.split_whitespace().all(|word| hay.contains(word))
                    })
                    .collect();
                // A link or an owner that isn't among these can be looked up.
                if found.is_empty() {
                    list = list.child(
                        div()
                            .px(px(16.))
                            .py(px(20.))
                            .text_size(zrem(13.))
                            .text_color(muted)
                            .child(if listing.projects.is_empty() {
                                let whose = choosing.owner.as_ref().unwrap_or(&listing.login);
                                format!("No open projects of {whose} that this login can see.")
                            } else {
                                "No project here matches. Press Return to look up that link or \
                                 owner on GitHub."
                                    .to_string()
                            }),
                    );
                }
                for (ix, p) in found.into_iter().enumerate() {
                    let (owner, number, title) = (p.owner.clone(), p.number, p.title.clone());
                    list = list.child(
                        div()
                            .id(("board-project", ix))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px(px(16.))
                            .h(zrem(44.))
                            .border_b_1()
                            .border_color(border.opacity(0.5))
                            .hover(move |d| d.bg(hover))
                            .cursor_pointer()
                            .child(
                                Icon::new(IconName::SquareKanban)
                                    .size(px(16.))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zrem(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(p.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(zrem(12.))
                                    .text_color(muted)
                                    .child(format!("{} #{}", p.owner, p.number)),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(zrem(12.))
                                    .text_color(muted)
                                    .child(format!(
                                        "{} card{}",
                                        p.cards,
                                        if p.cards == 1 { "" } else { "s" }
                                    )),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.use_project(owner.clone(), number, title.clone(), cx)
                            })),
                    );
                }
                list = list.children(listing.note.clone().map(|note| {
                    div()
                        .px(px(16.))
                        .py(px(10.))
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(note)
                }));
            }
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(crate::ui::page_header(
                crate::ui::icon_tile(IconName::SquareKanban, None, cx),
                "Choose a GitHub Project",
                format!(
                    "{} shows its board. Only a status you change here changes on GitHub.",
                    w.name
                ),
                crate::icons::workspace_color(&w.name),
                cx,
            ))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(px(20.))
                    .py(px(14.))
                    .children(picker)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(crate::ui::search_input(&choosing.search, cx)),
                            )
                            .when(choosing.looking && choosing.listing.is_some(), |d| {
                                d.child(Spinner::new().small())
                            }),
                    ),
            )
            .child(
                div()
                    .id("board-projects")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(4.))
                    .child(list),
            )
            .into_any_element()
    }

    fn render_project(
        &self,
        w: &Workspace,
        page: &BoardPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let board = w.board.clone().unwrap_or_default();
        let Some(project) = page.project.clone() else {
            let waiting = div().flex_1().flex().items_center().justify_center();
            return match &page.problem {
                Some(problem) => waiting.child(self.board_problem(w, &board.profile, problem, cx)),
                None => waiting.child(Spinner::new()),
            }
            .into_any_element();
        };
        let cards = if !board.cards {
            self.render_table(&project, page, cx)
        } else {
            self.render_columns(&project, page, cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.board_filters(&board, &project, page, cx))
            // The cards stay, and it says that they are old.
            .children(page.problem.as_ref().map(|problem| {
                self.board_trouble(
                    w,
                    &board,
                    "board-old-cure",
                    "These cards couldn't be read again.",
                    problem,
                    cx,
                )
            }))
            .children(page.unsaved.as_ref().map(|problem| {
                self.board_trouble(
                    w,
                    &board,
                    "board-unsaved-cure",
                    "The status wasn't changed.",
                    problem,
                    cx,
                )
                .child(
                    crate::ui::icon_button("board-unsaved-close", IconName::Close, "Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(page) = &mut this.board {
                                page.unsaved = None;
                            }
                            cx.notify();
                        })),
                )
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(cards)
                    .children(page.card().map(|card| self.render_card(page, card, cx))),
            )
            .into_any_element()
    }

    /// A line over the cards: what went wrong, and what puts it right.
    fn board_trouble(
        &self,
        w: &Workspace,
        board: &Board,
        id: &'static str,
        what: &str,
        problem: &Problem,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px(px(16.))
            .py(px(6.))
            .text_size(zrem(12.))
            .text_color(cx.theme().red)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("{what} {}", problem.explain())),
            )
            .children(
                cure(problem, own_gh(w, &board.profile), Some("read:project")).map(
                    |(label, command)| {
                        Button::new(id)
                            .small()
                            .primary()
                            .label(label)
                            .tooltip(format!("Runs {command} in a terminal here"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cure_board(command.clone(), cx)
                            }))
                    },
                ),
            )
    }

    /// Board or table, by what, and which cards.
    fn board_filters(
        &self,
        board: &Board,
        project: &Project,
        page: &BoardPage,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = cx.theme();
        let (muted, primary) = (t.muted_foreground, t.primary);
        let by = project.by(if !board.cards {
            &board.groups
        } else {
            &board.columns
        });
        let mut choices = project.choices();
        if !board.cards {
            choices.push(By::Nothing);
        }
        let (current, table) = (by.clone(), !board.cards);
        let by = Button::new("board-by")
            .toolbar()
            .outline()
            .label(format!(
                "{}: {}",
                if table { "Group by" } else { "Columns" },
                by.label()
            ))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for by in &choices {
                    let key = by.key();
                    menu = menu.item(
                        PopupMenuItem::new(by.label())
                            .checked(*by == current)
                            .on_click(move |_, window, cx| {
                                let key = key.clone();
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.set_board(
                                        |b| match table {
                                            true => b.groups = key,
                                            false => b.columns = key,
                                        },
                                        cx,
                                    )
                                });
                            }),
                    );
                }
                menu
            });
        let (fg, border) = (t.foreground, t.border);
        let chip = |id: SharedString, label: String, on: bool| {
            div()
                .id(id)
                .flex_none()
                .px(px(11.))
                .rounded_full()
                .border_1()
                .text_size(zrem(13.))
                .line_height(zrem(24.))
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(primary.opacity(0.16))
                        .border_color(primary.opacity(0.6))
                        .text_color(primary)
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!on, |d| {
                    d.border_color(border)
                        .text_color(fg.opacity(0.8))
                        .hover(move |d| d.bg(muted.opacity(0.12)).text_color(fg))
                })
                .child(label)
        };
        let mut chips = div()
            .id("board-chips")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .child(
                chip("board-open-only".into(), "Open".into(), page.open_only).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(page) = &mut this.board {
                            page.open_only = !page.open_only;
                        }
                        this.regroup_board(cx);
                    }),
                ),
            )
            .child(
                chip("board-mine".into(), "Mine".into(), page.mine).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(page) = &mut this.board {
                            page.mine = !page.mine;
                        }
                        this.regroup_board(cx);
                    },
                )),
            );
        for label in page.label_choices() {
            let on = page.labels.contains(&label);
            chips = chips.child(
                chip(format!("board-label-{label}").into(), label.clone(), on).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(page) = &mut this.board {
                            match page.labels.iter().position(|l| *l == label) {
                                Some(ix) => {
                                    page.labels.remove(ix);
                                }
                                None => page.labels.push(label.clone()),
                            }
                        }
                        this.regroup_board(cx);
                    }),
                ),
            );
        }
        let all = project.cards.len();
        let mut said = match page.shown == all {
            true => format!("{all} card{}", if all == 1 { "" } else { "s" }),
            false => format!("{} of {all} cards", page.shown),
        };
        if let Some(more) = project.more {
            said.push_str(&format!(" (the first of {more})"));
        }
        if let Some(at) = page.read_at {
            said.push_str(&format!(" · read {}", at.format("%H:%M")));
        }
        // How a status is changed: dragging, while the columns are the
        // statuses; else a way back to them.
        let status = project.changeable().map(|f| f.name.clone());
        let hint = status.filter(|_| board.cards).map(|name| {
            let line = div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .text_size(zrem(12.))
                .text_color(muted);
            if project.by(&board.columns) == By::Field(name.clone()) {
                line.child(Icon::new(IconName::Move).size(px(13.)))
                    .child("Drag a card to another column to change its status")
                    .into_any_element()
            } else {
                Button::new("board-status-columns")
                    .toolbar()
                    .outline()
                    .icon(Icon::new(IconName::Move).size(px(13.)))
                    .label(format!("Columns by {name}, to drag cards"))
                    .tooltip(format!("Dragging a card changes its {name}"))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_board(|b| b.columns.clear(), cx)),
                    )
                    .into_any_element()
            }
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px(px(16.))
            .h(px(50.))
            .children(self.board_workspace().map(|w| self.board_views(w, cx)))
            .child(by)
            .child(chips)
            .children(hint)
            .child(
                div()
                    .flex_none()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(said),
            )
    }

    fn render_columns(
        &self,
        project: &Arc<Project>,
        page: &BoardPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, border, primary) = (t.muted_foreground, t.border, t.primary);
        let (fg, dark) = (t.foreground, t.is_dark());
        let w = self.board_workspace();
        let by = project.by(w.and_then(|w| w.board.as_ref()).map_or("", |b| &b.columns));
        // Columns that stand for the status take cards from one another.
        let status = project
            .changeable()
            .filter(|f| by == By::Field(f.name.clone()));
        let moves = status.is_some();
        let pulls = self.on_cards();
        let mut columns = div()
            .id("board-columns")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .gap(px(12.))
            .px(px(16.))
            .pb(px(16.))
            // (Or the wheel over a column would move the board sideways.)
            .restrict_scroll_to_axis()
            .overflow_x_scroll();
        for (gix, group) in page.groups.iter().enumerate() {
            let color = color_of(group, muted);
            let list = {
                let (project, groups) = (project.clone(), page.groups.clone());
                let (open, saving) = (page.card.clone(), page.saving.clone());
                let (app, pulls) = (cx.entity(), pulls.clone());
                let mut list = uniform_list(
                    SharedString::from(format!("board-column-{}", group.name)),
                    group.cards.len(),
                    move |range, _, cx| {
                        range
                            .map(|row| {
                                let card = &project.cards[groups[gix].cards[row]];
                                let selected = open.as_ref() == Some(&card.id);
                                let moves = moves
                                    && card.kind != Kind::Hidden
                                    && !saving.contains(&card.id);
                                {
                                    let chip = reviewing::review_chip(
                                        &pulls,
                                        card,
                                        ("board-card-pull", row).into(),
                                        &app,
                                        cx,
                                    );
                                    card_tile(
                                        &project,
                                        card,
                                        row,
                                        (selected, moves),
                                        chip,
                                        &app,
                                        cx,
                                    )
                                }
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .size_full();
                list.style().restrict_scroll_to_axis = Some(true);
                list
            };
            // (One whose status was deleted since takes none.)
            let takes = status.is_some_and(|f| {
                group.name.is_empty() || f.ids.iter().any(|(name, _)| *name == group.name)
            });
            let to = (!group.name.is_empty()).then(|| group.name.clone());
            columns = columns.child(
                div()
                    .when(takes, |d| {
                        d.drag_over::<DragCard>(move |style, _, _, _| {
                            style.border_color(primary).bg(primary.opacity(0.08))
                        })
                        .on_drop(cx.listener(
                            move |this, drag: &DragCard, _, cx| {
                                this.set_card_status(drag.id.clone(), to.clone(), cx)
                            },
                        ))
                    })
                    .flex_none()
                    .w(px(COLUMN_W))
                    .h_full()
                    .flex()
                    .flex_col()
                    .rounded(crate::theme::RADIUS_LG)
                    .border_1()
                    .border_color(border.opacity(0.7))
                    .bg(color.opacity(if dark { 0.08 } else { 0.06 }))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(14.))
                            .h(px(44.))
                            // The column's own colour, along its top.
                            .border_t_2()
                            .border_color(color)
                            .rounded_t(crate::theme::RADIUS_LG)
                            .child(dot(color))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zrem(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(match group.name.is_empty() {
                                        true => by.none(),
                                        false => group.name.clone(),
                                    }),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(8.))
                                    .rounded_full()
                                    .bg(muted.opacity(0.14))
                                    .text_size(zrem(12.))
                                    .line_height(zrem(20.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(group.cards.len().to_string()),
                            ),
                    )
                    .child(div().flex_1().min_h_0().child(list)),
            );
        }
        if page.groups.is_empty() {
            columns = columns.child(
                div()
                    .flex_1()
                    .pt(px(40.))
                    .text_center()
                    .text_size(zrem(14.))
                    .text_color(muted)
                    .child("No cards match."),
            );
        }
        columns.into_any_element()
    }

    fn render_table(
        &self,
        project: &Arc<Project>,
        page: &BoardPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let w = self.board_workspace();
        let by = project.by(w.and_then(|w| w.board.as_ref()).map_or("", |b| &b.groups));
        // A heading's row, then its cards'.
        let rows: Rc<Vec<(usize, Option<usize>)>> = Rc::new(
            page.groups
                .iter()
                .enumerate()
                .flat_map(|(gix, group)| {
                    let heading = (by != By::Nothing).then_some((gix, None));
                    heading
                        .into_iter()
                        .chain(group.cards.iter().map(move |&ix| (gix, Some(ix))))
                })
                .collect(),
        );
        let mut heading = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(36.))
            .border_b_1()
            .border_color(border)
            .text_size(zrem(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted);
        for (ix, (column, label, width)) in Column::ALL.into_iter().enumerate() {
            let (sorted, down) = (page.sort.0 == column, page.sort.1);
            heading = heading.child(
                cell(width)
                    .id(("board-head", ix))
                    .cursor_pointer()
                    .hover(move |d| d.text_color(fg))
                    .when(sorted, |d| d.text_color(fg))
                    .child(match (sorted, down) {
                        (false, _) => label.to_string(),
                        (true, false) => format!("{label} ↑"),
                        (true, true) => format!("{label} ↓"),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(page) = &mut this.board {
                            page.sort = match page.sort {
                                (c, down) if c == column => (column, !down),
                                _ => (column, false),
                            };
                        }
                        this.regroup_board(cx);
                    })),
            );
        }
        let list = {
            let (project, groups) = (project.clone(), page.groups.clone());
            let (open, app) = (page.card.clone(), cx.entity());
            let pulls = self.on_cards();
            let saving = page.saving.clone();
            let mut list = uniform_list("board-table", rows.len(), move |range, _, cx| {
                range
                    .map(|row| match rows[row] {
                        (gix, None) => {
                            let group = &groups[gix];
                            div()
                                .w_full()
                                .h(zrem(ROW_H))
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_4()
                                .bg(muted.opacity(0.10))
                                .text_size(zrem(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(dot(color_of(group, muted)))
                                .child(match group.name.is_empty() {
                                    true => by.none(),
                                    false => group.name.clone(),
                                })
                                .child(
                                    div()
                                        .text_color(muted)
                                        .font_weight(FontWeight::NORMAL)
                                        .child(group.cards.len().to_string()),
                                )
                                .into_any_element()
                        }
                        (_, Some(ix)) => {
                            let card = &project.cards[ix];
                            let selected = open.as_ref() == Some(&card.id);
                            let saving = saving.contains(&card.id);
                            {
                                let chip = reviewing::review_chip(
                                    &pulls,
                                    card,
                                    ("board-row-pull", row).into(),
                                    &app,
                                    cx,
                                );
                                table_row(&project, card, row, (selected, saving), chip, &app, cx)
                            }
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .size_full();
            list.style().restrict_scroll_to_axis = Some(true);
            list
        };
        div()
            .id("board-table-scroll")
            .restrict_scroll_to_axis()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .child(
                div()
                    .h_full()
                    .w_full()
                    .min_w(table_width())
                    .flex()
                    .flex_col()
                    .child(heading)
                    .when(page.groups.is_empty(), |d| {
                        d.child(
                            div()
                                .py(px(40.))
                                .text_center()
                                .text_size(zrem(13.))
                                .text_color(muted)
                                .child("No cards match."),
                        )
                    })
                    .child(div().flex_1().min_h_0().child(list)),
            )
            .into_any_element()
    }

    /// The open card, beside the others.
    fn render_card(&self, page: &BoardPage, card: &Card, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, red) = (t.muted_foreground, t.border, t.red);
        let (icon, color) = state_look(card.kind, card.state, t);
        let now = chrono::Utc::now();
        let row = |name: &str, value: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(zrem(28.))
                .text_size(zrem(13.))
                .line_height(zrem(22.))
                .child(
                    div()
                        .flex_none()
                        .w(px(104.))
                        .truncate()
                        .text_color(muted)
                        .child(name.to_string()),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let said = |s: String| div().child(s).into_any_element();
        let mut facts = div().flex().flex_col().gap_1();
        if !card.repo.is_empty() {
            facts = facts.child(row("Repository", said(card.repo.clone())));
        }
        if !card.author.is_empty() {
            let opened = match github::ago(&card.created, now) {
                when if when.is_empty() => card.author.clone(),
                when => format!("{} · {when}", card.author),
            };
            facts = facts.child(row("Opened by", said(opened)));
        }
        let assign = self.card_people_menu(page, card);
        if !card.people.is_empty() || assign.is_some() {
            let mut people = div().flex().flex_wrap().items_center().gap_2();
            for login in &card.people {
                people = people.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(face(login))
                        .child(login.clone()),
                );
            }
            facts = facts.child(row(
                "Assigned to",
                people.children(assign).into_any_element(),
            ));
        }
        let label_menu = self.card_labels_menu(page, card);
        if !card.labels.is_empty() || label_menu.is_some() {
            let mut labels = div().flex().flex_wrap().items_center().gap_1();
            for label in &card.labels {
                labels = labels.child(tag(label.name.clone(), rgb(label.color).into(), t));
            }
            facts = facts.child(row(
                "Labels",
                labels.children(label_menu).into_any_element(),
            ));
        }
        if let Some(milestone) = &card.milestone {
            facts = facts.child(row("Milestone", said(milestone.clone())));
        }
        let menu = self.status_menu(page, card, muted);
        let status = page
            .project
            .as_ref()
            .and_then(|p| p.changeable())
            .filter(|_| menu.is_some())
            .map(|f| f.name.clone());
        if let (Some(name), Some(menu)) = (&status, menu) {
            facts = facts.child(row(name, div().flex().child(menu).into_any_element()));
        }
        for (name, value) in card
            .values
            .iter()
            .filter(|(n, _)| Some(n) != status.as_ref())
        {
            let value = match page.project.as_deref() {
                Some(p) if name.eq_ignore_ascii_case("priority") => div()
                    .flex()
                    .child(tag(value.clone(), priority_color(p, value, t), t))
                    .into_any_element(),
                _ => said(value.clone()),
            };
            facts = facts.child(row(name, value));
        }
        let read = page
            .details
            .as_ref()
            .filter(|(of, _)| *of == card.id)
            .map(|(_, read)| read);
        let mut more = div().flex().flex_col().gap_3();
        match read {
            _ if card.content.is_empty() => {}
            None => more = more.child(Spinner::new().small()),
            Some(Err(problem)) => {
                more = more.child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(red)
                        .child(format!("Comments couldn't be read. {}", problem.explain())),
                )
            }
            Some(Ok(details)) => {
                more = more.children(
                    details
                        .note
                        .clone()
                        .map(|note| div().text_size(zrem(12.)).text_color(red).child(note)),
                );
                for (name, value) in &details.facts {
                    facts = facts.child(row(name, said(value.clone())));
                }
                if !details.linked.is_empty() {
                    let other = match card.kind {
                        Kind::Pull => Kind::Issue,
                        _ => Kind::Pull,
                    };
                    let mut linked = div().flex().flex_col();
                    for (ix, link) in details.linked.iter().enumerate() {
                        let (icon, color) = state_look(other, link.state, t);
                        linked = linked.child(
                            div()
                                .id(("board-linked", ix))
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(Icon::new(icon).size(px(13.)).text_color(color))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(format!("#{} {}", link.number, link.title)),
                                )
                                .when_some(link.url.clone(), |d, url| {
                                    // A pull request opens here.
                                    let pull = github::pull::place(&url);
                                    d.cursor_pointer().hover(|d| d.underline()).on_click(
                                        cx.listener(move |this, _, window, cx| match &pull {
                                            Some(pull) => {
                                                this.review_card(pull.clone(), window, cx)
                                            }
                                            None => cx.open_url(&url),
                                        }),
                                    )
                                }),
                        );
                    }
                    let name = match other {
                        Kind::Issue => "Closes",
                        _ => "Pull requests",
                    };
                    facts = facts.child(row(name, linked.into_any_element()));
                }
                more = more.child(
                    div()
                        .text_size(zrem(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(match (details.total, details.comments.len() as u64) {
                            (0, _) => "No comments".to_string(),
                            (1, _) => "1 comment".to_string(),
                            (all, read) if all > read => {
                                format!("The last {read} of {all} comments")
                            }
                            (all, _) => format!("{all} comments"),
                        }),
                );
                for (ix, comment) in details.comments.iter().enumerate() {
                    more = more.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p(px(10.))
                            .rounded(crate::theme::RADIUS_MD)
                            .bg(muted.opacity(0.07))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(zrem(12.))
                                    .child(face(&comment.author))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(comment.author.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(muted)
                                            .child(github::ago(&comment.created, now)),
                                    ),
                            )
                            .child(markdown(
                                format!("board-comment-{}-{ix}", card.id),
                                &comment.body,
                            )),
                    );
                }
            }
        }
        let editing = self.card_editing(card, cx);
        let is_edited = editing.is_some();
        let doing = self.card_doing(card, cx).filter(|_| !is_edited);
        let edit = self.card_edit_button(card, cx);
        let commenting = self.card_commenting(card, cx);
        div()
            .flex_none()
            .w(px(440.))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_t_1()
            .border_color(border)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(18.))
                    .pr(px(10.))
                    .h(px(46.))
                    .text_size(zrem(13.))
                    .child(Icon::new(icon).size(px(16.)).text_color(color))
                    .child(match card.kind {
                        Kind::Draft => "Draft",
                        Kind::Hidden => "",
                        _ => card.state.label(),
                    })
                    .child(div().flex_1().min_w_0().truncate().text_color(muted).child(
                        match card.number {
                            Some(n) => format!("#{n}"),
                            None => String::new(),
                        },
                    ))
                    .children(
                        (card.kind == Kind::Pull)
                            .then(|| github::pull::place(card.url.as_deref()?))
                            .flatten()
                            .map(|pull| {
                                Button::new("board-card-review")
                                    .small()
                                    .primary()
                                    .label("Review")
                                    .tooltip("Read its changes, discussion and checks here")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.review_card(pull.clone(), window, cx)
                                    }))
                            }),
                    )
                    .children(card.url.clone().map(|url| {
                        Button::new("board-card-web")
                            .toolbar_icon(IconName::ExternalLink)
                            .label("Open on GitHub")
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    }))
                    .child(
                        crate::ui::close_button("board-card-close").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.close_card(cx);
                            },
                        )),
                    ),
            )
            .child(
                div()
                    // (Each card from its top.)
                    .id(SharedString::from(format!("board-card-{}", card.id)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px(px(18.))
                    .pb(px(24.))
                    .children(editing)
                    .when(!is_edited, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(zrem(18.))
                                        .line_height(zrem(25.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(card.title.clone()),
                                )
                                .children(edit),
                        )
                    })
                    .children(doing)
                    .child(facts)
                    .when(card.kind != Kind::Hidden && !is_edited, |d| {
                        d.child(match card.body.is_empty() {
                            true => div()
                                .text_size(zrem(13.))
                                .text_color(muted)
                                .child("No description.")
                                .into_any_element(),
                            false => markdown(format!("board-body-{}", card.id), &card.body),
                        })
                    })
                    .child(more)
                    .children(commenting),
            )
            .into_any_element()
    }
}

/// GitHub's Markdown as GitHub shows it: inline code on a quiet grey
/// chip, not the accent (dark words on bright blue are hard to read). A
/// middle grey, faint, suits light and dark themes alike.
fn github_text() -> gpui_kit::component::text::TextViewStyle {
    gpui_kit::component::text::TextViewStyle::default().inline_code(HighlightStyle {
        background_color: Some(hsla(0., 0., 0.5, 0.16)),
        ..Default::default()
    })
}

pub(super) fn markdown(id: String, text: &str) -> AnyElement {
    div()
        .text_size(zrem(13.))
        .child(
            TextView::markdown(SharedString::from(id), text.to_string())
                .style(github_text())
                .selectable(true)
                // Text from GitHub, written by anyone: only web links open.
                .on_link_click(|url, _, _, cx| {
                    if url.starts_with("https://") || url.starts_with("http://") {
                        cx.open_url(url);
                    }
                }),
        )
        .into_any_element()
}

/// The least the title gets.
const TITLE_W: f32 = 200.;

/// The least width all the columns fit in, with the gaps between them and
/// the room at both ends: the table scrolls sideways below that.
fn table_width() -> Pixels {
    let columns: f32 = Column::ALL.iter().map(|(_, _, w)| w).sum();
    px(TITLE_W + columns + 12. * (Column::ALL.len() - 1) as f32 + 2. * 16.)
}

/// A table cell of this width, or of what is left.
/// A card's status, as a button whose menu changes it on GitHub: its
/// colour's dot (a spinner while it is saved), the status, a caret. None
/// where it can't be changed here.
fn status_picker(
    project: &Project,
    card: &Card,
    saving: bool,
    id: ElementId,
    muted: Hsla,
    style: fn(Button) -> Button,
) -> Option<AnyElement> {
    let field = project.changeable().filter(|_| card.kind != Kind::Hidden)?;
    let current = card.value(&field.name).map(String::from);
    let none = By::Field(field.name.clone()).none();
    let color = current
        .as_ref()
        .and_then(|c| field.options.iter().flatten().find(|(name, _)| name == c))
        .map_or(muted, |(_, c)| rgb(*c).into());
    let mut choices: Vec<(String, Option<String>)> = field
        .ids
        .iter()
        .map(|(name, _)| (name.clone(), Some(name.clone())))
        .collect();
    choices.push((none.clone(), None));
    let card = card.id.clone();
    Some(
        style(Button::new(id))
            .tooltip("Change its status on GitHub")
            .child(match saving {
                true => Spinner::new().small().into_any_element(),
                false => dot(color).into_any_element(),
            })
            .child(current.clone().unwrap_or(none))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (label, to) in &choices {
                    let (id, to) = (card.clone(), to.clone());
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(to == current)
                            .on_click(move |_, window, cx| {
                                let (id, to) = (id.clone(), to.clone());
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.set_card_status(id, to, cx)
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element(),
    )
}

fn cell(width: f32) -> Div {
    let d = div().truncate();
    match width {
        0. => d.flex_1().min_w(px(TITLE_W)),
        w => d.flex_none().w(px(w)),
    }
}

fn faces(people: &[String]) -> Div {
    let mut out = div().flex().items_center().gap_0p5();
    for login in people.iter().take(3) {
        out = out.child(face(login));
    }
    if people.len() > 3 {
        out = out.child(
            div()
                .text_size(zrem(10.))
                .child(format!("+{}", people.len() - 3)),
        );
    }
    out
}

fn open_on_click(
    app: &Entity<ThumbiApp>,
    card: &Card,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (app, id) = (app.clone(), card.id.clone());
    move |_, _, cx| app.update(cx, |this, cx| this.open_card(id.clone(), cx))
}

/// A card on its way to another column.
#[derive(Clone)]
struct DragCard {
    id: String,
    title: String,
}

impl Render for DragCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .max_w(px(280.))
            .truncate()
            .px(px(12.))
            .py(px(10.))
            .rounded(crate::theme::RADIUS_MD)
            .bg(t.background)
            .border_1()
            .border_color(t.primary)
            .shadow_md()
            .text_size(zrem(14.))
            .font_weight(FontWeight::MEDIUM)
            .font_family(crate::settings::ui_font())
            .text_color(t.foreground)
            .child(self.title.clone())
    }
}

/// A card in its column. All are one height, so a long column only draws
/// the ones on screen.
fn card_tile(
    project: &Project,
    card: &Card,
    row: usize,
    (selected, moves): (bool, bool),
    chip: Option<AnyElement>,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let (muted, fg) = (t.muted_foreground, t.foreground);
    let (icon, color) = state_look(card.kind, card.state, t);
    let mut tags = div()
        .flex_none()
        .w_full()
        .h(zrem(20.))
        .flex()
        .gap_1()
        .overflow_hidden()
        .children(chip);
    let priority = project.priority(card);
    if let Some(priority) = priority {
        let color = priority_color(project, priority, t);
        tags = tags.child(tag(priority.to_string(), color, t).font_weight(FontWeight::SEMIBOLD));
    }
    for label in card
        .labels
        .iter()
        .filter(|l| Some(l.name.as_str()) != priority)
    {
        tags = tags.child(tag(label.name.clone(), rgb(label.color).into(), t));
    }
    if let Some(milestone) = &card.milestone {
        tags = tags.child(pill(milestone.clone(), muted, fg.opacity(0.75)));
    }
    div()
        .w_full()
        .h(card_height())
        .px(px(8.))
        .pb(px(8.))
        .child(
            div()
                .id(("board-card", row))
                .size_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .rounded(crate::theme::RADIUS_MD)
                .border_1()
                .border_color(if selected { t.primary } else { t.border })
                .when(selected, |d| d.bg(t.primary.opacity(0.06)))
                .when(!selected, |d| d.bg(t.background))
                .shadow_xs()
                .cursor_pointer()
                .when(!selected, |d| d.hover(move |d| d.border_color(muted)))
                .when(moves, |d| d.cursor_grab())
                .child(
                    div()
                        .flex_none()
                        .h(zrem(22.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(Icon::new(icon).size(px(14.)).text_color(color))
                        .child(div().flex_1().min_w_0().truncate().child(card_place(card)))
                        .child(faces(&card.people)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .text_size(zrem(14.))
                        .line_height(zrem(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(card.title.clone()),
                )
                .child(tags)
                .when(moves, |d| {
                    let drag = DragCard {
                        id: card.id.clone(),
                        title: card.title.clone(),
                    };
                    d.on_drag(drag, |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    })
                })
                .on_click(open_on_click(app, card)),
        )
        .into_any_element()
}

fn table_row(
    project: &Project,
    card: &Card,
    row: usize,
    (selected, saving): (bool, bool),
    mut chip: Option<AnyElement>,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
    let (icon, color) = state_look(card.kind, card.state, t);
    let status = project.status().and_then(|field| {
        let value = card.value(&field.name)?;
        let color = field
            .options
            .iter()
            .flatten()
            .find(|(name, _)| name == value)
            .map_or(muted, |(_, c)| rgb(*c).into());
        Some((value.to_string(), color))
    });
    let mut line = div()
        .id(("board-row", row))
        .w_full()
        .h(zrem(ROW_H))
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .border_b_1()
        .border_color(border.opacity(0.6))
        .text_size(zrem(13.))
        .cursor_pointer()
        .when(selected, |d| d.bg(crate::theme::selection(t)))
        .when(!selected, |d| d.hover(move |d| d.bg(muted.opacity(0.06))));
    for (column, _, width) in Column::ALL {
        let cell = cell(width);
        line = line.child(match column {
            Column::Number => cell
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(muted)
                .child(Icon::new(icon).size(px(14.)).text_color(color))
                .children(card.number.map(|n| format!("#{n}"))),
            Column::Title => cell
                .flex()
                .items_center()
                .gap_2()
                .text_size(zrem(14.))
                .text_color(fg)
                .child(div().min_w_0().truncate().child(card.title.clone()))
                .children(chip.take()),
            // (A menu to change it, where it can be; its click isn't the
            // row's.)
            Column::Status => match status_picker(
                project,
                card,
                saving,
                ElementId::from(("board-row-status", row)),
                muted,
                |b| b.ghost().small(),
            ) {
                Some(picker) => cell.child(
                    div()
                        .id(("board-row-status-cell", row))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(picker),
                ),
                None => cell
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .children(status.clone().map(|(name, color)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(color))
                            .child(name)
                    })),
            },
            Column::Priority => cell.flex().children(
                project
                    .priority(card)
                    .map(|p| tag(p.to_string(), priority_color(project, p, t), t)),
            ),
            Column::People => cell.child(faces(&card.people)),
            Column::Labels => {
                let mut cell = cell.flex().gap_1();
                for label in &card.labels {
                    cell = cell.child(tag(label.name.clone(), rgb(label.color).into(), t));
                }
                cell
            }
            Column::Milestone => cell
                .text_color(muted)
                .child(card.milestone.clone().unwrap_or_default()),
            Column::Repository => cell
                .text_color(muted)
                .child(card.repo.split('/').nth(1).unwrap_or_default().to_string()),
        });
    }
    line.on_click(open_on_click(app, card)).into_any_element()
}

#[cfg(test)]
mod tests {
    // (Not all of it: gpui has a `test` of its own.)
    use super::{Problem, cure, search_words};

    #[test]
    fn an_owner_looked_up_is_not_also_searched_for() {
        for typed in [
            "acme",
            " @acme ",
            "https://github.com/orgs/acme/projects?query=x",
        ] {
            assert_eq!(search_words(typed, Some("acme")), "", "{typed}");
        }
        // Then a search in what was found, or before anything was looked up.
        assert_eq!(search_words("Road Map", Some("acme")), "road map");
        assert_eq!(search_words("acme", None), "acme");
    }

    #[test]
    fn the_cure_is_shown_for_what_a_terminal_can_put_right() {
        let command =
            |p: &Problem, separate| cure(p, separate, Some("read:project")).map(|(_, c)| c);
        assert_eq!(
            command(&Problem::SignedOut, true).as_deref(),
            Some("gh auth login --hostname github.com -s read:project --insecure-storage")
        );
        assert_eq!(
            command(&Problem::NoPermission(None), false).as_deref(),
            Some("gh auth refresh --hostname github.com -s read:project")
        );
        // To change a status the login needs more than to read it.
        assert_eq!(
            command(&Problem::ReadOnly(None), true).as_deref(),
            Some("gh auth refresh --hostname github.com -s project --insecure-storage")
        );
        // Pull requests need nothing beyond what any login has.
        assert_eq!(
            cure(&Problem::SignedOut, false, None)
                .map(|(_, c)| c)
                .as_deref(),
            Some("gh auth login --hostname github.com")
        );
        // gh won't change a token that isn't its own.
        let token = Problem::NoPermission(Some("GH_TOKEN".into()));
        assert_eq!(command(&token, false), None);
        assert_eq!(command(&Problem::Other("x".into()), false), None);
    }
}
