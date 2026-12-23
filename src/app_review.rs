//! One pull request (child module of `app`): its changes, what is said
//! about it and its checks, opened from a card of the board or by its
//! link. It reads with [`crate::github::pull`]; what is said back is in
//! [`write`].

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::Selectable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Copy, InputEvent};
use gpui_kit::component::spinner::Spinner;

use super::board_view::{cure, face, markdown, own_gh, pill, state_look};
use crate::github::review::{self as said_back, Event};
use gpui_kit::component::input::TextareaState;
use write::Writing;

#[path = "app_review_commits.rs"]
mod commits;
#[path = "app_review_tend.rs"]
mod tending;
use commits::Scope;
#[path = "app_review_viewed.rs"]
mod viewed;
#[path = "app_review_write.rs"]
mod write;
use super::*;
use crate::github::patch::{self, Line};
use crate::github::pull::{
    self, Change, File, Files, Method, Place, Pull, Thread, Tone, Verdict, Went,
};
use crate::github::{self, Kind, Problem, Source, State, checkout};
use crate::workspaces::Workspace;
pub(super) use write::{Unsent, read_kept};

/// How old it gets before it is read again.
const STALE: Duration = Duration::from_secs(120);
/// How often a login that was missing is looked for again.
const RETRY: Duration = Duration::from_secs(10);
/// How often it is started over when commits arrive while it is read.
const TRIES: usize = 3;

const FILE_H: f32 = 30.;
/// The least width for the code with its discussions beside it.
const CODE_AND_SIDE: f32 = 860.;
const LINE_H: f32 = 19.;
/// The room for the two line numbers and the sign.
const GUTTER_W: f32 = 116.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Changes,
    Talk,
    Checks,
}

/// A file's lines as they are drawn.
struct Shown {
    path: String,
    lines: Arc<Vec<Line>>,
    /// Where each run of changed lines starts.
    stops: Vec<usize>,
    /// The widest line.
    widest: usize,
    /// Line endings differ, and show.
    endings: bool,
    /// The discussions, by the line they are at.
    threads: HashMap<usize, usize>,
}

/// A part of the conversation.
#[derive(Clone, Copy, PartialEq)]
enum Item {
    Description,
    Said(usize),
    Heading(&'static str),
    Thread(usize),
    /// Where a comment on the whole of it is written.
    Write,
}

/// What is read in one go: all of it is of one version.
type Read = (Arc<Pull>, Arc<Files>);

/// The page, while it is open.
pub(super) struct ReviewPage {
    /// Which opening of the page this is, for what comes back late.
    id: String,
    /// Its branch is being checked out, to open in the editor.
    opening: bool,
    /// Merging is being asked about: how, and whether its branch goes too.
    merge: Option<(Method, bool)>,
    /// It is being merged (or asked to merge by itself, or not to).
    merging: bool,
    /// The merge asked about is one GitHub does by itself once it can.
    merge_later: bool,
    /// Its branch is being brought up to date with its base.
    updating: bool,
    /// The next version read is shown as it comes: the user made it.
    show_next: bool,
    /// What is being written, and its words.
    writing: Option<(Writing, Entity<TextareaState>)>,
    /// The review being finished: what it comes to, and what is said.
    finishing: Option<(Event, Entity<TextareaState>)>,
    /// Something written is being sent.
    sending: bool,
    /// The workspace, by id.
    workspace: String,
    /// A pull request is asked for, with this typed.
    link: Entity<InputState>,
    _link: Subscription,
    /// What is wrong with what was typed.
    complaint: Option<&'static str>,
    /// It was opened by its link, so there is a form to go back to.
    asked_for: bool,
    place: Option<Place>,
    /// Whose login reads it (a profile's id, or empty for this
    /// computer's). `None`: not chosen, and then nothing is read.
    profile: Option<String>,
    /// Counts the readings asked for: only the last one's answer is taken.
    turn: u64,
    loading: bool,
    asked: Instant,
    read_at: Option<chrono::DateTime<chrono::Local>>,
    problem: Option<Problem>,
    /// The login answers as this account, and was another one.
    stranger: Option<String>,
    pull: Option<Arc<Pull>>,
    files: Option<Arc<Files>>,
    /// A newer version, kept until asked for: what is being read doesn't
    /// move.
    newer: Option<Read>,
    tab: Tab,
    search: Entity<InputState>,
    _search: Subscription,
    unread_only: bool,
    /// The files listed: the ones that match.
    listed: Rc<Vec<usize>>,
    file: Option<String>,
    shown: Option<Rc<Shown>>,
    /// Whole files that were read, by path.
    whole: HashMap<String, Result<Arc<String>, String>>,
    reading: HashSet<String>,
    /// The files that show whole.
    unfolded: HashSet<String>,
    /// The run of changes last jumped to.
    stop: Option<usize>,
    /// The lines picked to copy, from the first one clicked.
    picked: Option<(usize, usize)>,
    picking: bool,
    keys: bool,
    items: Rc<Vec<Item>>,
    talk: ListState,
    file_scroll: UniformListScrollHandle,
    line_scroll: UniformListScrollHandle,
    /// How many lines were drawn there last.
    drawn: std::cell::Cell<usize>,
    /// How wide the open file's part of the page is.
    width: Rc<std::cell::Cell<f32>>,
    focus: FocusHandle,
    /// Logs, reviewers, labels and the rest being looked after.
    tending: tending::Tending,
    /// The conversation shows only discussions that aren't resolved.
    open_only: bool,
    /// The discussion last jumped to.
    at_thread: Option<usize>,
    /// Which of the changes show: all, one commit's, or since a review.
    scope: Scope,
    /// All of its changes, as last read, while others show.
    pr_files: Option<Arc<Files>>,
    /// The changes picked are being read.
    scope_loading: bool,
    /// Files whose tick is on its way to GitHub.
    ticking: HashSet<String>,
}

impl ReviewPage {
    pub(super) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    fn file(&self) -> Option<&File> {
        let path = self.file.as_ref()?;
        self.files.as_ref()?.files.iter().find(|f| f.path == *path)
    }

    fn words(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    /// Which files are listed.
    fn list(&mut self, cx: &App) {
        let words = self.words(cx);
        let files = self.files.iter().flat_map(|f| &f.files).enumerate();
        self.listed = Rc::new(
            files
                .filter(|(_, f)| f.matches(&words))
                .filter(|(_, f)| !self.unread_only || f.read != Some(true))
                .map(|(ix, _)| ix)
                .collect(),
        );
    }

    /// Work out the open file's lines.
    fn draw_file(&mut self) {
        self.picked = None;
        self.shown = self.file().and_then(|file| {
            let lines = match self.unfolded.contains(&file.path) {
                true => whole_lines(file, self.whole.get(&file.path)?.as_ref().ok()?)
                    .or_else(|| file.lines.clone())?,
                false => file.lines.clone()?,
            };
            let threads = self
                .pull
                .iter()
                .filter(|p| commits::threads_fit(&self.scope, p))
                .flat_map(|p| p.threads.iter().enumerate())
                .filter(|(_, t)| t.path == file.path && !t.outdated)
                .filter_map(|(tix, t)| Some((line_of(&lines, t)?, tix)))
                .collect();
            Some(Rc::new(Shown {
                path: file.path.clone(),
                stops: patch::stops(&lines),
                widest: widest(&lines),
                endings: patch::mixed_endings(&lines),
                threads,
                lines,
            }))
        });
    }

    fn open_file(&mut self, path: String) {
        if self.file.as_ref() != Some(&path) {
            self.line_scroll = UniformListScrollHandle::new();
            self.drawn.set(0);
            self.stop = None;
        }
        self.file = Some(path);
        self.draw_file();
        let at = self.file_row();
        if let Some(row) = at {
            self.file_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// The open file's row in the list.
    fn file_row(&self) -> Option<usize> {
        let path = self.file.as_ref()?;
        let files = &self.files.as_ref()?.files;
        self.listed.iter().position(|&ix| files[ix].path == *path)
    }

    /// Take what was read as what is shown.
    fn show(&mut self, read: Read, cx: &App) {
        let (pull, files) = read;
        let same_head = self.pull.as_ref().is_some_and(|p| p.head == pull.head);
        self.take_pull(pull);
        self.newer = None;
        self.pr_files = Some(files.clone());
        // (One commit's, or since a review, stay while nothing new came.)
        let files = match (&self.scope, self.files.clone()) {
            (Scope::All, _) => files,
            (_, Some(shown)) if same_head => shown,
            _ => {
                self.scope = Scope::All;
                self.scope_loading = false;
                files
            }
        };
        self.put_files(files, cx);
    }

    /// Show these changes: the open file stays open if it is among them.
    fn put_files(&mut self, files: Arc<Files>, cx: &App) {
        // (A file read whole was of the version before.)
        let same = |path: &String| {
            let sha = |files: &Files| {
                let of = files.files.iter().find(|f| f.path == *path);
                of.map(|f| f.sha.clone())
            };
            self.files.as_ref().and_then(|old| sha(old)) == sha(&files)
        };
        let kept: HashSet<String> = self.whole.keys().filter(|p| same(p)).cloned().collect();
        self.whole.retain(|path, _| kept.contains(path));
        self.unfolded.retain(|path| kept.contains(path));
        self.files = Some(files);
        self.list(cx);
        if self.file().is_none() {
            self.file = None;
            let first = self.listed.first().copied();
            let path = first.and_then(|ix| Some(self.files.as_ref()?.files[ix].path.clone()));
            match path {
                Some(path) => self.open_file(path),
                None => self.shown = None,
            }
        } else {
            // (The same lines: what is picked stays.)
            let (old, picked) = (self.shown.clone(), self.picked);
            self.draw_file();
            if old.map(|s| s.lines.clone()) == self.shown.as_ref().map(|s| s.lines.clone()) {
                self.picked = picked;
            }
        }
    }

    fn take_pull(&mut self, pull: Arc<Pull>) {
        let now = items(&pull, self.open_only);
        // What is at the top stays there, wherever it is in the list now.
        let at = self.talk.logical_scroll_top();
        let top = self.pull.as_ref().and_then(|old| {
            let after = self.items.get(at.item_ix..)?.iter().enumerate();
            after
                .filter_map(|(n, item)| {
                    let key = key(old, *item);
                    let ix = now.iter().position(|item| self::key(&pull, *item) == key)?;
                    let offset_in_item = if n == 0 { at.offset_in_item } else { px(0.) };
                    Some(ListOffset {
                        item_ix: ix,
                        offset_in_item,
                    })
                })
                .next()
        });
        self.talk.reset(now.len());
        if let Some(top) = top {
            self.talk.scroll_to(top);
        }
        self.items = Rc::new(now);
        self.pull = Some(pull);
    }

    /// Jump to the next run of changes (or the one before). False when
    /// there is none that way in this file.
    fn step(&mut self, forward: bool) -> bool {
        let Some(shown) = &self.shown else {
            return false;
        };
        let top = self.top_line();
        let rows = {
            let state = self.line_scroll.0.borrow();
            let size = state.last_item_size.unwrap_or_default().item.height;
            (f32::from(size) / self.line_height()) as usize
        };
        // From the last one jumped to, unless it was scrolled away from.
        let from = self
            .stop
            .and_then(|s| shown.stops.get(s).map(|&line| (s, line)))
            .filter(|(_, line)| (top..=top + rows).contains(line))
            .map(|(s, _)| s);
        let Some(next) = next_stop(&shown.stops, from, top, forward) else {
            return false;
        };
        let line = shown.stops[next];
        self.stop = Some(next);
        self.go_to(line);
        true
    }

    /// The line at the top of the window.
    fn top_line(&self) -> usize {
        let y = self.line_scroll.0.borrow().base_handle.offset().y;
        (f32::from(-y) / self.line_height()).max(0.) as usize
    }

    /// A line's height as it came out on this screen: it is rounded to
    /// whole dots, which adds up over a long file.
    fn line_height(&self) -> f32 {
        let size = self.line_scroll.0.borrow().last_item_size;
        let all = size.map_or(0., |s| f32::from(s.contents.height));
        match self.drawn.get() {
            n if n > 0 && all > 0. => all / n as f32,
            _ => f32::from(zrem(LINE_H)),
        }
    }

    fn go_to(&self, line: usize) {
        self.line_scroll
            .scroll_to_item_strict_with_offset(line, ScrollStrategy::Top, 4);
    }
}

/// The run of changes to jump to: from the one jumped to last, or from
/// the line at the top.
fn next_stop(stops: &[usize], from: Option<usize>, top: usize, forward: bool) -> Option<usize> {
    match (from, forward) {
        (Some(s), true) => Some(s + 1).filter(|s| *s < stops.len()),
        (Some(s), false) => s.checked_sub(1),
        (None, true) => stops.iter().position(|&line| line >= top),
        (None, false) => stops.iter().rposition(|&line| line < top),
    }
}

/// The widest line as drawn, to know how far it scrolls.
fn widest(lines: &[Line]) -> usize {
    // (A byte takes eight columns at the most, written out: lines too
    // short for that aren't looked at.)
    let (mut widest, mut most) = (0, 0);
    for (ix, line) in lines.iter().enumerate() {
        if line.text.len() * 8 <= most {
            continue;
        }
        let width = patch::width(&line.text);
        if width > most {
            (widest, most) = (ix, width);
        }
    }
    widest
}

/// A file read whole, with its changes marked where they are known.
fn whole_lines(file: &File, text: &str) -> Option<Arc<Vec<Line>>> {
    let lines = match (file.change, &file.lines) {
        (Change::Added, _) => patch::plain(text, patch::Kind::Added),
        (Change::Removed, _) => patch::plain(text, patch::Kind::Removed),
        (_, Some(changes)) => patch::within(changes, text)?,
        // (Which line each was before isn't known.)
        (_, None) => {
            let mut lines = patch::plain(text, patch::Kind::Same);
            lines.iter_mut().for_each(|l| l.old = None);
            lines
        }
    };
    Some(Arc::new(lines))
}

/// Where in the lines a discussion is.
fn line_of(lines: &[Line], thread: &Thread) -> Option<usize> {
    let at = thread.line?;
    lines.iter().position(|l| {
        l.kind != patch::Kind::Place && Some(at) == if thread.old_side { l.old } else { l.new }
    })
}

/// The conversation from top to bottom.
fn items(pull: &Pull, open_only: bool) -> Vec<Item> {
    let mut out = Vec::new();
    if !open_only {
        out.push(Item::Description);
        out.extend((0..pull.said.len()).map(Item::Said));
    }
    let group = |heading: &'static str, keep: fn(&Thread) -> bool| {
        let found: Vec<Item> = (0..pull.threads.len())
            .filter(|&ix| keep(&pull.threads[ix]))
            .map(Item::Thread)
            .collect();
        (!found.is_empty())
            .then_some(Item::Heading(heading))
            .into_iter()
            .chain(found)
    };
    out.extend(group("Open discussions", |t| !t.resolved && !t.outdated));
    out.extend(group("On older code", |t| !t.resolved && t.outdated));
    if !open_only {
        out.extend(group("Resolved", |t| t.resolved));
    }
    out.push(Item::Write);
    out
}

/// The discussions not resolved yet, in the order the conversation shows
/// them: those on the code as it is, then those on older code.
fn open_threads(pull: &Pull) -> Vec<usize> {
    let open = |outdated: bool| {
        (0..pull.threads.len())
            .filter(move |&ix| !pull.threads[ix].resolved && pull.threads[ix].outdated == outdated)
    };
    open(false).chain(open(true)).collect()
}

/// The one after `at` (or before it), round to the start again. With none
/// jumped to yet, the first (or the last).
fn next_thread(order: &[usize], at: Option<usize>, forward: bool) -> Option<usize> {
    let n = order.len();
    if n == 0 {
        return None;
    }
    let here = at.and_then(|at| order.iter().position(|&t| t == at));
    let ix = match (here, forward) {
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    Some(order[ix])
}

/// What a part of the conversation is, wherever it stands.
fn key(pull: &Pull, item: Item) -> (&str, &str, &str) {
    match item {
        Item::Description => ("", "", ""),
        Item::Heading(text) => ("", "", text),
        Item::Write => ("~", "", ""),
        Item::Said(ix) => {
            let said = &pull.said[ix].comment;
            ("", &said.author, &said.created)
        }
        Item::Thread(ix) => {
            let thread = &pull.threads[ix];
            let first = thread.comments.first();
            let first = first.map_or(("", ""), |c| (c.author.as_str(), c.created.as_str()));
            (&thread.path, first.0, first.1)
        }
    }
}

/// What is said of a file that has no lines to show.
fn no_lines(file: &File) -> String {
    let changed = file.added + file.removed;
    match (file.change, changed) {
        (_, n) if n > 0 => format!(
            "GitHub left this file's changes out, as it does with very large ones: \
             {} lines added, {} removed.",
            file.added, file.removed
        ),
        (Change::Renamed, _) => format!(
            "Renamed from {}, with no change inside.",
            file.was.as_deref().unwrap_or("another name")
        ),
        (Change::Added, _) => "A new file that is empty, or isn't text.".to_string(),
        (Change::Removed, _) => "A deleted file that was empty, or isn't text.".to_string(),
        _ => "GitHub names no changed lines: the file isn't text, or only its permissions \
              changed."
            .to_string(),
    }
}

/// "3 files", "1 file".
fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The lines to copy, as they are in the file.
fn copied(lines: &[Line], picked: (usize, usize)) -> Vec<&str> {
    let (from, to) = (picked.0.min(picked.1), picked.0.max(picked.1));
    lines
        .get(from..=to.min(lines.len().saturating_sub(1)))
        .unwrap_or_default()
        .iter()
        .filter(|l| !matches!(l.kind, patch::Kind::Place | patch::Kind::Note))
        .map(|l| l.text.as_str())
        .collect()
}

const KEYS: [(&str, &str); 12] = [
    ("J / K", "Next / previous file"),
    ("V", "Tick the file as viewed, and on to the next"),
    (
        "N / P",
        "Next / previous change (in Conversation: discussion)",
    ),
    ("D / ⇧D", "Next / previous open discussion"),
    ("] / [", "Next / previous commit, alone"),
    ("/", "Find a file or text in the changes"),
    ("W", "Whole file, or only its changes"),
    ("1 2 3", "Changes, Conversation, Checks"),
    ("⌘C", "Copy the lines picked"),
    ("C", "Comment on the lines picked"),
    ("?", "This list"),
    ("Esc", "Back"),
];

impl ThumbiApp {
    fn review_workspace(&self) -> Option<&Workspace> {
        let page = self.review.as_ref()?;
        self.workspaces.iter().find(|w| w.id == page.workspace)
    }

    /// Review a pull request of the board, with the board's login.
    pub(super) fn review_card(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let profile = w.board.as_ref().map(|b| b.profile.clone());
        self.review_with(place, profile, window, cx);
    }

    /// Review a pull request with this login (a profile's id, or empty for
    /// this computer's).
    pub(super) fn review_with(
        &mut self,
        place: Place,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_review(profile, window, cx);
        if let Some(page) = &mut self.review {
            page.place = Some(place);
            page.asked_for = false;
        }
        self.bring_back_unsent(window, cx);
        self.load_review(true, cx);
    }

    /// Ask which pull request to open.
    pub(super) fn ask_for_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        // (The board's login was chosen for this workspace too.)
        let login = w.github.profile.clone();
        let profile = login.or_else(|| w.board.as_ref().map(|b| b.profile.clone()));
        self.open_review(profile, window, cx);
        if let Some(page) = &self.review {
            page.link.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    fn open_review(
        &mut self,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let workspace = w.id.clone();
        let link = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/owner/repo/pull/12")
        });
        let link_sub =
            cx.subscribe_here(
                &link,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.open_link(window, cx),
                    InputEvent::Change => {
                        if let Some(page) = &mut this.review {
                            page.complaint = None;
                        }
                    }
                    _ => {}
                },
            );
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find in files and changes…"));
        let search_sub =
            cx.subscribe_here(
                &search,
                window,
                |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => this.relist(cx),
                    // On to the files found.
                    InputEvent::PressEnter { .. } => this.next_match(cx),
                    _ => {}
                },
            );
        let id = crate::workspaces::env::new_id();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.review = Some(ReviewPage {
            id: id.clone(),
            opening: false,
            merge: None,
            merging: false,
            merge_later: false,
            updating: false,
            show_next: false,
            writing: None,
            finishing: None,
            sending: false,
            workspace,
            link,
            _link: link_sub,
            complaint: None,
            asked_for: true,
            place: None,
            profile,
            turn: 0,
            loading: false,
            asked: Instant::now(),
            read_at: None,
            problem: None,
            stranger: None,
            pull: None,
            files: None,
            newer: None,
            tab: Tab::Changes,
            search,
            _search: search_sub,
            unread_only: false,
            listed: Rc::default(),
            file: None,
            shown: None,
            whole: HashMap::new(),
            reading: HashSet::new(),
            unfolded: HashSet::new(),
            stop: None,
            picked: None,
            picking: false,
            keys: false,
            items: Rc::default(),
            talk: ListState::new(0, ListAlignment::Top, px(400.)),
            file_scroll: UniformListScrollHandle::new(),
            line_scroll: UniformListScrollHandle::new(),
            drawn: Default::default(),
            width: Rc::default(),
            focus,
            tending: Default::default(),
            open_only: false,
            at_thread: None,
            scope: Scope::All,
            pr_files: None,
            scope_loading: false,
            ticking: HashSet::new(),
        });
        // Read again while it is in front, as the board is.
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(RETRY).await;
                let open = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    if this.review.as_ref().is_none_or(|p| p.id != id) {
                        return false;
                    }
                    this.refresh_review(cx);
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

    fn refresh_review(&mut self, cx: &mut Context<Self>) {
        let in_front = self.screen == AppScreen::Connection
            && self.review_workspace().map(|w| &w.name) == self.collection.as_ref()
            && cx.active_window().is_some();
        let Some(page) = self.review.as_ref().filter(|_| in_front) else {
            return;
        };
        let soon = page.problem.as_ref().is_some_and(Problem::fixable);
        if page.stranger.is_none() && (soon || page.asked.elapsed() >= STALE) {
            self.load_review(false, cx);
        }
    }

    /// Open what was typed.
    fn open_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &mut self.review else {
            return;
        };
        let Some(place) = pull::place(&page.link.read(cx).value()) else {
            page.complaint = Some(
                "That isn't a pull request on github.com. Paste its address, or type \
                 owner/repo#12.",
            );
            cx.notify();
            return;
        };
        if page.profile.is_none() {
            page.complaint = Some("Choose whose GitHub login to read it with.");
            cx.notify();
            return;
        }
        page.complaint = None;
        page.place = Some(place);
        page.focus.focus(window, cx);
        self.bring_back_unsent(window, cx);
        self.load_review(true, cx);
    }

    /// Read it (again). What is shown stays until then, and if there are
    /// new commits until they are asked for. `all`: the files too, though
    /// nothing says that they changed.
    fn load_review(&mut self, all: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.loading) else {
            return;
        };
        let (Some(place), Some(profile)) = (page.place.clone(), page.profile.clone()) else {
            return;
        };
        // The account this login was, when it was read with before.
        let account = workspace.github.accounts.get(&profile).cloned();
        page.loading = true;
        page.asked = Instant::now();
        page.turn += 1;
        let (id, turn) = (page.id.clone(), page.turn);
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            for _ in 0..TRIES {
                let (from, at) = (source.clone(), place.clone());
                let read = cx
                    .background_executor()
                    .spawn(async move { pull::pull(&from, &at) })
                    .await;
                let known = account.clone();
                let go_on = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    this.take_review(&id, turn, read, known, all, cx)
                });
                let Ok(Some(pull)) = go_on else {
                    return;
                };
                let (from, of) = (source.clone(), pull.clone());
                let files = cx
                    .background_executor()
                    .spawn(async move { pull::files(&from, &of) })
                    .await;
                // (Commits came in between: once more from the start.)
                if files == Ok(None) {
                    continue;
                }
                let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    let Some(page) = this.review_turn(&id, turn) else {
                        return;
                    };
                    page.loading = false;
                    match files {
                        Ok(files) => {
                            let read = (pull, Arc::new(files.unwrap_or_default()));
                            page.problem = None;
                            page.read_at = Some(chrono::Local::now());
                            match &page.pull {
                                Some(shown)
                                    if page.files.is_some()
                                        && moved(shown, &read.0)
                                        && !page.show_next =>
                                {
                                    page.newer = Some(read)
                                }
                                _ => {
                                    page.show_next = false;
                                    page.show(read, cx)
                                }
                            }
                        }
                        Err(problem) => page.problem = Some(problem),
                    }
                    cx.notify();
                });
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this.review_turn(&id, turn) {
                    page.loading = false;
                    page.problem = Some(Problem::Other(
                        "New commits keep arriving while it is read. Try again in a moment."
                            .to_string(),
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The page, if this answer is still the one it waits for.
    fn review_turn(&mut self, id: &str, turn: u64) -> Option<&mut ReviewPage> {
        self.review
            .as_mut()
            .filter(|p| p.id == id && p.turn == turn)
    }

    /// Take the first half of an answer. Gives it back when the files are
    /// to be read too.
    fn take_review(
        &mut self,
        id: &str,
        turn: u64,
        read: Result<Pull, Problem>,
        known: Option<String>,
        all: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Pull>> {
        let page = self.review_turn(id, turn)?;
        cx.notify();
        let pull = match read {
            Ok(pull) => Arc::new(pull),
            Err(problem) => {
                page.loading = false;
                page.problem = Some(problem);
                return None;
            }
        };
        if known.as_ref().is_some_and(|known| *known != pull.login) {
            // Someone else signed in: nothing that they see shows before
            // the user says so.
            page.loading = false;
            page.problem = None;
            page.stranger = Some(pull.login.clone());
            return None;
        }
        page.stranger = None;
        let changed = page.pull.as_ref().is_some_and(|shown| moved(shown, &pull));
        let files = all || changed || page.files.is_none();
        if !changed {
            page.take_pull(pull.clone());
            if page.files.is_some() {
                page.draw_file_keeping_picked();
            }
        }
        if !files {
            page.loading = false;
            page.problem = None;
            page.read_at = Some(chrono::Local::now());
            // (What was newer was taken back.)
            page.newer = None;
        }
        let profile = page.profile.clone().unwrap_or_default();
        let account = pull.login.clone();
        self.keep_github_login(profile, account, cx);
        files.then_some(pull)
    }

    /// Check its branch out beside the linked folder of its repository,
    /// with its conflicts when it has any, and open that in the editor.
    /// Ask how to merge it (or stop asking).
    fn ask_merge(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.review.as_mut().filter(|p| !p.merging) else {
            return;
        };
        let (asked, later) = match (&page.merge, &page.pull) {
            (None, Some(pull)) if pull.can_merge() => (
                Some((pull.methods[0], !pull.fork && !pull.deletes_branches)),
                false,
            ),
            // (GitHub doesn't delete the branch for it unless the
            // repository says so.)
            (None, Some(pull)) if pull.can_merge_later() => (Some((pull.methods[0], false)), true),
            _ => (None, false),
        };
        page.merge = asked;
        page.merge_later = later;
        cx.notify();
    }

    fn set_merge(&mut self, f: impl FnOnce(&mut (Method, bool)), cx: &mut Context<Self>) {
        if let Some(asked) = self.review.as_mut().and_then(|p| p.merge.as_mut()) {
            f(asked);
            cx.notify();
        }
    }

    /// Merge it as asked, then read it again.
    fn merge_pull(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.merging) else {
            return;
        };
        let (Some((method, delete)), Some(pull), Some(profile)) =
            (page.merge, page.pull.clone(), page.profile.clone())
        else {
            return;
        };
        page.merging = true;
        let later = page.merge_later;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    match later {
                        true => pull::merge_when_ready(&source, &pull, method),
                        false => pull::merge(&source, &pull, method, delete),
                    }
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.merging = false;
                match done {
                    Ok(said) => {
                        page.merge = None;
                        this.toast(true, said);
                        this.board_follows(cx);
                        // (A linked folder may be on its branch.)
                        this.fetched.clear();
                        this.merged.clear();
                        this.load_branches(cx);
                    }
                    Err(problem) => this.toast(
                        false,
                        match later {
                            true => {
                                format!("It wasn't set to merge by itself. {}", problem.explain())
                            }
                            false => format!("It wasn't merged. {}", problem.explain()),
                        },
                    ),
                }
                this.load_review(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The question before merging: how, what that does, and the button.
    fn merge_panel(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Option<Div> {
        let (method, delete) = page.merge?;
        let t = cx.theme();
        let muted = t.muted_foreground;
        let mut ways = div().flex().flex_wrap().gap_1();
        for (ix, way) in pull.methods.iter().copied().enumerate() {
            let button = Button::new(("review-merge-way", ix))
                .small()
                .label(way.label())
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_merge(|asked| asked.0 = way, cx)),
                );
            ways = ways.child(match way == method {
                true => button
                    .outline()
                    .icon(Icon::new(IconName::Check).size(px(13.)))
                    .selected(true),
                false => button.outline(),
            });
        }
        let later = page.merge_later;
        let mut said = vec![method.said(pull.commits, &pull.base)];
        if later {
            said.push(
                "GitHub merges it by itself once all it needs is there: the required checks \
                 passed and the approvals in. Until then you can cancel it here."
                    .into(),
            );
        } else {
            if pull.went(Went::Failed) + pull.went(Went::Running) + pull.went(Went::Missing) > 0 {
                said.push("Not every check has passed.".into());
            }
            said.push(
                "It can't be undone here: taking it back is a revert, a new pull request.".into(),
            );
        }
        let branch = match (pull.fork, pull.deletes_branches) {
            (false, false) if later => div()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(format!(
                    "Its branch {} stays after: the repository doesn't have GitHub delete it.",
                    pull.branch
                ))
                .into_any_element(),
            (true, _) => div()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(format!(
                    "Its branch is in a fork ({}): it stays.",
                    pull.branch
                ))
                .into_any_element(),
            (false, true) => div()
                .text_size(zrem(12.))
                .text_color(muted)
                .child(format!("GitHub deletes its branch {} after.", pull.branch))
                .into_any_element(),
            (false, false) => Checkbox::new("review-merge-delete")
                .label(format!("Delete its branch {} after", pull.branch))
                .checked(delete)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.set_merge(|asked| asked.1 = on, cx)
                }))
                .into_any_element(),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mt_1()
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.green.opacity(0.5))
                .bg(t.green.opacity(0.06))
                .child(
                    div()
                        .text_size(zrem(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(match later {
                            true => format!(
                                "Merge #{} into {} once it's ready?",
                                pull.place.number, pull.base
                            ),
                            false => format!("Merge #{} into {}?", pull.place.number, pull.base),
                        }),
                )
                .child(ways)
                .child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(t.foreground)
                        .child(said.join(" ")),
                )
                .child(branch)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("review-merge-go")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::GitMerge).size(px(14.)))
                                .label(match later {
                                    true => format!("{}, When Ready", method.label()),
                                    false => method.label().to_string(),
                                })
                                .loading(page.merging)
                                .disabled(page.merging)
                                .on_click(cx.listener(|this, _, _, cx| this.merge_pull(cx))),
                        )
                        .child(
                            Button::new("review-merge-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(page.merging)
                                .on_click(cx.listener(|this, _, _, cx| this.ask_merge(cx))),
                        ),
                ),
        )
    }

    /// That GitHub merges it by itself once it can, and a way to stop it.
    fn auto_merge_line(
        &self,
        page: &ReviewPage,
        pull: &Pull,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (method, by) = pull
            .auto_merge
            .as_ref()
            .filter(|_| pull.state == State::Open)?;
        let who = match by.eq_ignore_ascii_case(&pull.login) {
            true => "you".to_string(),
            false if by.is_empty() => "someone".to_string(),
            false => by.clone(),
        };
        let stop = pull.can_stop_auto_merge.then(|| {
            Button::new("review-merge-stop")
                .small()
                .ghost()
                .label("Cancel It")
                .tooltip("It won't merge by itself: merge it yourself when it's ready")
                .loading(page.merging)
                .disabled(page.merging)
                .on_click(cx.listener(|this, _, _, cx| this.stop_merge_when_ready(cx)))
        });
        let t = cx.theme();
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(zrem(12.))
                .child(
                    Icon::new(IconName::GitMerge)
                        .size(px(13.))
                        .text_color(t.green),
                )
                .child(div().min_w_0().child(format!(
                    "Merges into {} by itself once it's ready ({}, asked by {who}).",
                    pull.base,
                    method.label()
                )))
                .children(stop),
        )
    }

    fn stop_merge_when_ready(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.merging) else {
            return;
        };
        let (Some(pull), Some(profile)) = (page.pull.clone(), page.profile.clone()) else {
            return;
        };
        page.merging = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { pull::stop_merge_when_ready(&source, &pull) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.merging = false;
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(problem) => {
                        this.toast(false, format!("It wasn't cancelled. {}", problem.explain()))
                    }
                }
                this.load_review(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Bring its base's newer commits into its branch, then read it again.
    fn update_branch(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.review_workspace().cloned() else {
            return;
        };
        let Some(page) = self.review.as_mut().filter(|p| !p.updating) else {
            return;
        };
        let (Some(pull), Some(profile)) = (page.pull.clone(), page.profile.clone()) else {
            return;
        };
        page.updating = true;
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { pull::update_branch(&source, &pull) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.updating = false;
                page.show_next = done.is_ok();
                match done {
                    Ok(said) => this.toast(true, said),
                    Err(problem) => {
                        this.toast(false, format!("It wasn't updated. {}", problem.explain()))
                    }
                }
                this.load_review(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.review_workspace() else {
            return;
        };
        let Some(page) = self.review.as_ref().filter(|p| !p.opening) else {
            return;
        };
        let Some(pull) = &page.pull else {
            return;
        };
        let repo = format!("{}/{}", pull.place.owner, pull.place.repo);
        let Some((folder, remote)) = checkout::folder_for(&w.code, &repo) else {
            self.toast(
                false,
                format!(
                    "No linked folder of {w} is a clone of {repo}, nor a folder of a linked \
                     workspace file. Link one with Link Code on the workspace's page, and the \
                     pull request opens beside it.",
                    w = w.name
                ),
            );
            cx.notify();
            return;
        };
        let editor = w
            .code
            .iter()
            .find(|l| l.folders().contains(&folder))
            .map_or_else(crate::workspaces::Editor::preferred, |l| l.editor);
        let ask = checkout::Ask {
            folder,
            remote,
            number: pull.place.number,
            branch: pull.branch.clone(),
            base: pull.base.clone(),
            conflicts: pull.conflicts(),
        };
        let id = page.id.clone();
        if let Some(page) = &mut self.review {
            page.opening = true;
        }
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move {
                    let done = checkout::checkout(&ask)?;
                    let link = crate::workspaces::CodeLink {
                        path: done.path.to_string_lossy().to_string(),
                        editor,
                    };
                    link.open_in(editor)?;
                    Ok::<_, String>(done)
                })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if let Some(page) = this.review.as_mut().filter(|p| p.id == id) {
                    page.opening = false;
                }
                match done {
                    Ok(done) => this.toast(done.conflicted.is_empty(), done.said),
                    Err(why) => this.toast(false, why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Remember which account a login is, and the login itself when it was
    /// chosen for pull requests.
    fn keep_github_login(&mut self, profile: String, account: String, cx: &mut Context<Self>) {
        let Some(page) = &self.review else {
            return;
        };
        let (id, chosen) = (page.workspace.clone(), page.asked_for);
        let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) else {
            return;
        };
        let mut logins = w.github.clone();
        if chosen {
            logins.profile = Some(profile.clone());
        }
        logins.accounts.insert(profile, account);
        if w.github == logins {
            return;
        }
        w.github = logins;
        let earlier = self.collection_notice.take();
        self.persist_workspaces(cx);
        if let Some(notice) = std::mem::replace(&mut self.collection_notice, earlier) {
            self.toast(false, notice);
        }
    }

    /// Go on with the account that the login is now.
    fn accept_account(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &mut self.review else {
            return;
        };
        if let (Some(account), Some(profile)) = (page.stranger.take(), page.profile.clone()) {
            // (What the other account saw isn't this one's to see.)
            page.pull = None;
            page.files = None;
            page.newer = None;
            page.shown = None;
            page.whole.clear();
            page.unfolded.clear();
            // (What is being read was asked for with the other account known.)
            page.loading = false;
            self.keep_github_login(profile, account, cx);
            self.load_review(true, cx);
        }
    }

    /// What has the focus when nothing else does.
    pub(super) fn review_focus(&self) -> Option<&FocusHandle> {
        let shown = self.screen == AppScreen::Connection;
        self.review.as_ref().filter(|_| shown).map(|p| &p.focus)
    }

    /// Escape, and the way back: what is open on the page closes first.
    /// False when there is no page.
    pub(super) fn step_back_from_review(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.screen != AppScreen::Connection {
            return false;
        }
        // (What is written isn't lost to a key: out of the box first, then
        // it stays until sent or cancelled.)
        let focused = self.writing_focused(window, cx);
        let unsent = self.unsent(cx);
        let Some(page) = &mut self.review else {
            return false;
        };
        cx.notify();
        if focused {
            page.focus.focus(window, cx);
            return true;
        }
        if unsent {
            self.toast_info("Send what you wrote, or Cancel it, first.");
            return true;
        }
        if page.place.is_some() && page.search.read(cx).focus_handle(cx).is_focused(window) {
            page.focus.focus(window, cx);
            return true;
        }
        if std::mem::take(&mut page.keys) || page.picked.take().is_some() {
            return true;
        }
        self.leave_review(window, cx);
        true
    }

    /// Back to where it was opened from.
    fn leave_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match &self.review {
            // To the form it was opened from, to open another.
            Some(page) if page.asked_for && page.place.is_some() => {
                let (text, profile) = (page.link.read(cx).value(), page.profile.clone());
                self.ask_for_pull(window, cx);
                if let Some(page) = &mut self.review {
                    page.profile = profile;
                    page.link.update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            _ => self.review = None,
        }
    }

    fn cure_review(&mut self, command: String, cx: &mut Context<Self>) {
        let Some(name) = self.review_workspace().map(|w| w.name.clone()) else {
            return;
        };
        let profile = self.review.as_ref().and_then(|p| p.profile.clone());
        if let Some(profile) = profile {
            self.sign_in_to_github(&name, &profile, command, cx);
        }
    }

    fn relist(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.review {
            page.list(cx);
            if page.file_row().is_none()
                && let (Some(&ix), Some(files)) = (page.listed.first(), page.files.clone())
            {
                page.open_file(files.files[ix].path.clone());
            }
            cx.notify();
        }
    }

    /// The next (or previous) file listed. False when there is none.
    fn step_file(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(page) = &mut self.review else {
            return false;
        };
        let next = match (page.file_row(), forward) {
            (Some(row), true) => row + 1,
            (Some(row), false) if row > 0 => row - 1,
            (None, true) => 0,
            _ => return false,
        };
        let (Some(&ix), Some(files)) = (page.listed.get(next), page.files.clone()) else {
            return false;
        };
        page.tab = Tab::Changes;
        page.open_file(files.files[ix].path.clone());
        cx.notify();
        true
    }

    /// The next (or previous) change, on into the next file.
    fn step_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(page) = &mut self.review else {
            return;
        };
        page.tab = Tab::Changes;
        if !page.step(forward)
            && self.step_file(forward, cx)
            && let Some(page) = &mut self.review
            && let Some(shown) = page.shown.clone()
            && !shown.stops.is_empty()
        {
            let stop = if forward { 0 } else { shown.stops.len() - 1 };
            page.stop = Some(stop);
            page.go_to(shown.stops[stop]);
        }
        cx.notify();
    }

    /// Return in the search: the next line that has the words, on into the
    /// next file found.
    fn next_match(&mut self, cx: &mut Context<Self>) {
        let files = self.review.as_ref().map_or(0, |p| p.listed.len());
        // (Round to the open file again at the most.)
        for _ in 0..=files {
            let Some(page) = &mut self.review else {
                return;
            };
            page.tab = Tab::Changes;
            let words = page.words(cx);
            if words.is_empty() {
                return;
            }
            // (A file with no lines here was found by its name.)
            let from = page.picked.map_or(0, |(_, to)| to + 1);
            let found = page
                .shown
                .as_ref()
                .and_then(|s| (from..s.lines.len()).find(|&ix| has(&s.lines[ix], &words)));
            if let Some(line) = found {
                page.picked = Some((line, line));
                page.go_to(line);
                break;
            }
            // (On to the first file after the last.)
            if !self.step_file(true, cx)
                && let Some(page) = &mut self.review
                && let (Some(&ix), Some(files)) = (page.listed.first(), page.files.clone())
            {
                page.open_file(files.files[ix].path.clone());
            }
        }
        cx.notify();
    }

    /// Show the open file whole, or only its changes again.
    fn unfold_file(&mut self, cx: &mut Context<Self>) {
        let workspace = self.review_workspace().cloned();
        let Some(page) = &mut self.review else {
            return;
        };
        let (Some(file), Some(workspace)) = (page.file().cloned(), workspace) else {
            return;
        };
        if file.submodule() {
            return;
        }
        let path = file.path.clone();
        if page.unfolded.remove(&path) {
            page.redraw_in_place();
            cx.notify();
            return;
        }
        if matches!(page.whole.get(&path), Some(Ok(_))) {
            page.unfolded.insert(path);
            page.redraw_in_place();
            cx.notify();
            return;
        }
        let (Some(place), Some(profile)) = (page.place.clone(), page.profile.clone()) else {
            return;
        };
        if !page.reading.insert(path.clone()) {
            return;
        }
        let id = page.id.clone();
        let source = Source { workspace, profile };
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (at, of) = (place.clone(), file.clone());
            let read = cx
                .background_executor()
                .spawn(async move { pull::whole_file(&source, &at, &of) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(page) = this.review.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                page.reading.remove(&path);
                cx.notify();
                // Another version of it shows by now.
                let now = page.files.iter().flat_map(|f| &f.files);
                if !now.clone().any(|f| f.path == path && f.sha == file.sha) {
                    return;
                }
                let read = match read {
                    Ok(text) if whole_lines(&file, &text).is_none() => {
                        Err("The changes don't fit the file that GitHub gave.".to_string())
                    }
                    Ok(text) => Ok(Arc::new(text)),
                    Err(problem) => Err(problem.explain()),
                };
                let fine = read.is_ok();
                page.whole.insert(path.clone(), read);
                if fine {
                    page.unfolded.insert(path.clone());
                }
                if page.file.as_ref() == Some(&path) {
                    page.redraw_in_place();
                }
            });
        })
        .detach();
    }

    fn copy_lines(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.review else {
            return;
        };
        let (Some(shown), Some(picked)) = (&page.shown, page.picked) else {
            return;
        };
        let lines = copied(&shown.lines, picked);
        if lines.is_empty() {
            return;
        }
        let (n, text) = (lines.len(), lines.join("\n"));
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast(true, format!("Copied {}.", count(n, "line")));
        cx.notify();
    }

    /// Go to the next open discussion (or the one before): on the
    /// Changes tab at its lines, where it has them, otherwise in the
    /// conversation.
    fn step_discussion(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &mut self.review else {
            return;
        };
        let Some(pull) = page.pull.clone() else {
            return;
        };
        let Some(tix) = next_thread(&open_threads(&pull), page.at_thread, forward) else {
            self.toast_info("No discussion is open: all are resolved.");
            cx.notify();
            return;
        };
        page.at_thread = Some(tix);
        if page.tab == Tab::Changes && !pull.threads[tix].outdated {
            self.show_thread(tix, window, cx);
            return;
        }
        page.tab = Tab::Talk;
        if let Some(ix) = page.items.iter().position(|i| *i == Item::Thread(tix)) {
            page.talk.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn show_thread(&mut self, tix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // (Its lines are among all the changes.)
        if self.review.as_ref().is_some_and(|p| p.scope != Scope::All) {
            self.set_scope(Scope::All, cx);
        }
        let Some(page) = &mut self.review else {
            return;
        };
        let Some(thread) = page.pull.as_ref().and_then(|p| p.threads.get(tix)).cloned() else {
            return;
        };
        page.tab = Tab::Changes;
        page.open_file(thread.path.clone());
        // (Not among the files listed: list them all.)
        if page.file_row().is_none() {
            page.unread_only = false;
            page.search.update(cx, |s, cx| s.set_value("", window, cx));
            page.list(cx);
            page.open_file(thread.path.clone());
        }
        let line = page.shown.as_ref().and_then(|s| line_of(&s.lines, &thread));
        if let Some(line) = line {
            page.picked = Some((line, line));
            page.go_to(line);
        }
        cx.notify();
    }

    fn review_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing_focused(window, cx) {
            return;
        }
        let Some(page) = &mut self.review else {
            return;
        };
        // (A comment that was clicked has the focus, and its keys are the
        // page's still. What is typed isn't.)
        let typing = [&page.search, &page.link]
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window));
        if page.pull.is_none() || typing || !page.focus.contains_focused(window, cx) {
            return;
        }
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let typed = ks.key_char.as_deref().unwrap_or(&ks.key);
        if !"jJkKnNpPdDvVwWcC/?123[]".contains(typed) {
            return;
        }
        // (The comment that has the focus may go with what is shown next.)
        page.focus.focus(window, cx);
        match typed {
            "j" | "J" => {
                self.step_file(true, cx);
            }
            "k" | "K" => {
                self.step_file(false, cx);
            }
            "n" | "N" if page.tab == Tab::Talk => self.step_discussion(true, window, cx),
            "p" | "P" if page.tab == Tab::Talk => self.step_discussion(false, window, cx),
            "n" | "N" => self.step_change(true, cx),
            "p" | "P" => self.step_change(false, cx),
            "]" => self.step_commit(true, cx),
            "[" => self.step_commit(false, cx),
            "d" => self.step_discussion(true, window, cx),
            "D" => self.step_discussion(false, window, cx),
            "w" | "W" => self.unfold_file(cx),
            "v" | "V" => {
                page.tab = Tab::Changes;
                self.toggle_viewed(cx);
            }
            "c" | "C" => {
                if page.tab == Tab::Changes && page.picked.is_some() {
                    self.comment_on_lines(window, cx);
                }
                return;
            }
            "/" => {
                page.tab = Tab::Changes;
                page.search.update(cx, |s, cx| s.focus(window, cx));
            }
            "?" => page.keys = !page.keys,
            "1" => page.tab = Tab::Changes,
            "2" => page.tab = Tab::Talk,
            "3" => page.tab = Tab::Checks,
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }

    // ---- drawing ----

    /// The whole page, in place of the workspace's.
    pub(super) fn render_review(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = &self.review else {
            return div().into_any_element();
        };
        let w = &self.workspaces[wix];
        let on_board = self.board.is_some() && !page.asked_for;
        let body = match (&page.place, &page.stranger, &page.pull) {
            (None, _, _) => self.review_form(w, page, cx),
            (_, Some(account), _) => self.review_stranger(w, account, cx),
            (_, _, Some(pull)) => self.review_body(page, pull, cx),
            (_, _, None) => match &page.problem {
                Some(problem) => self.review_problem(w, page, problem, cx).into_any_element(),
                None => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element(),
            },
        };
        let review = div()
            .id("review-page")
            .track_focus(&page.focus)
            .on_key_down(cx.listener(Self::review_key))
            .on_action(cx.listener(|this, _: &Copy, window, cx| {
                // (Words picked in a comment come first: the window copies
                // them.)
                let picked = this.review.as_ref().is_some_and(|p| p.picked.is_some());
                if picked && selected_text(window, cx).trim().is_empty() {
                    this.copy_lines(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if let Some(page) = &mut this.review {
                        page.picking = false;
                    }
                }),
            )
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .font_family(crate::settings::ui_font())
            .text_color(cx.theme().foreground)
            .child(self.review_bar(w, page, cx))
            .child(body)
            .when(page.keys, |d| d.child(keys_card(cx)))
            .into_any_element();
        match on_board {
            true => self.on_board(w, review, cx),
            false => review,
        }
    }

    fn review_problem(
        &self,
        w: &Workspace,
        page: &ReviewPage,
        problem: &Problem,
        cx: &mut Context<Self>,
    ) -> Div {
        let profile = page.profile.as_deref().unwrap_or_default();
        self.github_problem(
            problem,
            cure(problem, own_gh(w, profile), None),
            |this, cx| this.load_review(true, cx),
            |this, command, cx| this.cure_review(command, cx),
            cx,
        )
    }

    /// The login became another account.
    fn review_stranger(&self, w: &Workspace, account: &str, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let profile = self.review.as_ref().and_then(|p| p.profile.as_ref());
        let before = profile
            .and_then(|p| w.github.accounts.get(p))
            .map_or("another account", String::as_str);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .px(px(24.))
            .py(px(40.))
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(28.))
                    .text_color(muted),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child(format!(
                        "{} read GitHub as {before} before, and this login is {account} now. \
                         Nothing more is shown until you say that this is right.",
                        w.name
                    )),
            )
            .child(
                Button::new("review-account")
                    .small()
                    .outline()
                    .label(format!("Use {account}"))
                    .on_click(cx.listener(|this, _, _, cx| this.accept_account(cx))),
            )
            .into_any_element()
    }

    /// Which pull request, and whose login reads it.
    fn review_form(&self, w: &Workspace, page: &ReviewPage, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, red) = (t.muted_foreground, t.red);
        let mut logins = vec![(String::new(), "This Computer".to_string())];
        logins.extend(
            w.environments
                .iter()
                .map(|e| (e.id.clone(), e.name.clone())),
        );
        let mut track = crate::ui::segmented(cx);
        for (ix, (id, name)) in logins.into_iter().enumerate() {
            let active = page.profile.as_ref() == Some(&id);
            track = track.child(
                crate::ui::segment(("review-login", ix), name, active, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(page) = &mut this.review {
                            page.profile = Some(id.clone());
                            page.complaint = None;
                        }
                        cx.notify();
                    },
                )),
            );
        }
        let label = |text: &'static str| {
            div()
                .flex_none()
                .w(zrem(120.))
                .text_size(zrem(13.))
                .text_color(muted)
                .child(text)
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(crate::ui::page_header(
                crate::ui::icon_tile(IconName::GitPullRequest, None, cx),
                "Open a Pull Request",
                "Read its changes, discussion and checks. Nothing on GitHub is changed.",
                crate::icons::workspace_color(&w.name),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .max_w(px(720.))
                    .px(px(20.))
                    .py(px(16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(label("GitHub login of"))
                            .child(
                                div()
                                    .id("review-logins")
                                    .min_w_0()
                                    .overflow_x_scroll()
                                    .child(track),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(label("Link"))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&page.link)
                                        .cleanable(true)
                                        .font_family(crate::settings::ui_font()),
                                ),
                            )
                            .child(
                                Button::new("review-open")
                                    .primary()
                                    .small()
                                    .label("Open")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_link(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(zrem(12.))
                            .text_color(if page.complaint.is_some() { red } else { muted })
                            .child(
                                page.complaint
                                    .unwrap_or("A github.com address, or owner/repo#12."),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn review_bar(&self, w: &Workspace, page: &ReviewPage, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let from = match self.board.is_some() && !page.asked_for {
            true => self.board_view_name().to_string(),
            false if page.place.is_some() && page.asked_for => "Open Another".to_string(),
            false => w.name.clone(),
        };
        let back = crate::ui::back_button("review-back", from)
            .on_click(cx.listener(|this, _, window, cx| this.leave_review(window, cx)));
        let bar = crate::ui::back_bar(back, cx);
        let Some(place) = &page.place else {
            return bar;
        };
        let title = page
            .pull
            .as_ref()
            .map_or_else(|| place.to_string(), |p| p.title.clone());
        let url = page.pull.as_ref().and_then(|p| p.url.clone());
        let read = match page.read_at {
            Some(at) => format!("Read Again (read at {})", at.format("%H:%M")),
            None => "Read Again".to_string(),
        };
        bar.child(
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
                .when(page.pull.is_some(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(zrem(12.))
                            .text_color(muted)
                            .child(place.to_string()),
                    )
                }),
        )
        .children(
            page.pull
                .as_ref()
                .filter(|p| matches!(p.state, State::Open | State::Draft))
                .map(|pull| {
                    let (label, tip) = match pull.conflicts() {
                        true => (
                            "Fix Conflicts in Editor",
                            format!(
                                "Check its branch out beside your linked folder, with {} merged \
                                 in, and open the conflicts in your editor",
                                pull.base
                            ),
                        ),
                        false => (
                            "Open in Editor",
                            "Check its branch out beside your linked folder, and open it in \
                             your editor"
                                .to_string(),
                        ),
                    };
                    Button::new("review-editor")
                        .toolbar()
                        .outline()
                        .icon(Icon::new(IconName::Code).size(px(14.)))
                        .label(label)
                        .tooltip(tip)
                        .loading(page.opening)
                        .disabled(page.opening)
                        .on_click(cx.listener(|this, _, _, cx| this.open_in_editor(cx)))
                }),
        )
        .children(
            (self.board.is_some() && !page.asked_for)
                .then(|| self.next_pull(place))
                .flatten()
                .map(|(next, title, profile)| {
                    Button::new("review-next-pull")
                        .toolbar()
                        .outline()
                        .label("Next")
                        .tooltip(format!("Next pull request: #{} {title}", next.number))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.review_with(next.clone(), Some(profile.clone()), window, cx)
                        }))
                }),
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
            crate::ui::icon_button("review-refresh", IconName::RefreshCw, read)
                .on_click(cx.listener(|this, _, _, cx| this.load_review(true, cx)))
                .into_any_element()
        })
        .children(url.map(|url| {
            crate::ui::icon_button("review-web", IconName::ExternalLink, "Open on GitHub")
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
        .child(
            Button::new("review-keys")
                .ghost()
                .small()
                .label("?")
                .tooltip("Keys (?)")
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(page) = &mut this.review {
                        page.keys = !page.keys;
                        page.focus.focus(window, cx);
                    }
                    cx.notify();
                })),
        )
    }

    fn review_body(
        &self,
        page: &ReviewPage,
        pull: &Arc<Pull>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = self.merge_panel(page, pull, cx);
        let finish = self.finish_panel(page, pull, cx);
        let auto = self.auto_merge_line(page, pull, cx);
        let review_button = self.review_button(page, cx);
        let tend_line = self.tend_line(page, pull, cx);
        let t = cx.theme();
        let (muted, border, red) = (t.muted_foreground, t.border, t.red);
        let (icon, color) = state_look(Kind::Pull, pull.state, t);
        let (tone, standing) = pull.standing();
        let tone = match tone {
            Tone::Good => t.green,
            Tone::Bad => t.red,
            Tone::Waiting => t.yellow,
            Tone::Over => muted,
        };
        let w = self.review_workspace();
        let profile = w.and_then(|w| {
            let id = page.profile.as_deref()?;
            let env = w.environments.iter().find(|e| e.id == id);
            Some(env.map_or("this computer", |e| e.name.as_str()).to_string())
        });
        let facts = [
            format!("{} wants {} in {}", pull.author, pull.branch, pull.base),
            count(pull.commits as usize, "commit"),
            github::ago(&pull.created, chrono::Utc::now()),
            format!("as {} ({})", pull.login, profile.unwrap_or_default()),
        ];
        let mut head = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(12.))
                    .child(Icon::new(icon).size(px(14.)).text_color(color))
                    .child(div().flex_none().child(pull.state.label()))
                    .child(
                        div().min_w_0().truncate().text_color(muted).child(
                            facts
                                .iter()
                                .filter(|f| !f.is_empty())
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" · "),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(13.))
                    .child(div().flex_none().size(zrem(9.)).rounded_full().bg(tone))
                    .child(div().min_w_0().child(standing))
                    .when(pull.can_merge() && page.merge.is_none(), |d| {
                        d.child(
                            Button::new("review-merge")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::GitMerge).size(px(14.)))
                                .label("Merge…")
                                .tooltip("Choose how to merge it, then confirm")
                                .on_click(cx.listener(|this, _, _, cx| this.ask_merge(cx))),
                        )
                    })
                    .when(pull.can_merge_later() && page.merge.is_none(), |d| {
                        d.child(
                            Button::new("review-merge-later")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::GitMerge).size(px(14.)))
                                .label("Merge When Ready…")
                                .tooltip("GitHub merges it by itself once checks pass and approvals are in")
                                .on_click(cx.listener(|this, _, _, cx| this.ask_merge(cx))),
                        )
                    })
                    .when(pull.can_update && pull.state == State::Open, |d| {
                        d.child(
                            Button::new("review-update")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                                .label("Update Branch")
                                .tooltip(format!(
                                    "{} has newer commits: merge them into {}. Its checks run again.",
                                    pull.base, pull.branch
                                ))
                                .loading(page.updating)
                                .disabled(page.updating)
                                .on_click(cx.listener(|this, _, _, cx| this.update_branch(cx))),
                        )
                    })
                    .children(review_button),
            )
            .children(auto)
            .children(panel)
            .children(finish);
        head = head.child(tend_line);
        for note in &pull.notes {
            head = head.child(
                div()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(note.clone()),
            );
        }
        if let Some(problem) = &page.problem {
            head = head.child(div().text_size(zrem(12.)).text_color(red).child(format!(
                "This couldn't be read again. {}",
                problem.explain()
            )));
        }
        let newer = page.newer.as_ref().map(|(newer, _)| {
            let text = match newer.commits.saturating_sub(pull.commits) {
                0 => "The pull request changed since.".to_string(),
                n => format!("{} since.", count(n as usize, "new commit")),
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px(px(16.))
                .py(px(6.))
                .bg(t.blue.opacity(0.12))
                .text_size(zrem(12.))
                .child(div().min_w_0().child(text))
                .child(
                    Button::new("review-newer")
                        .small()
                        .outline()
                        .label("Show Them")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(page) = &mut this.review
                                && let Some(read) = page.newer.take()
                            {
                                page.show(read, cx);
                            }
                            cx.notify();
                        })),
                )
        });
        let (failed, running) = (
            pull.went(Went::Failed),
            pull.went(Went::Running) + pull.went(Went::Missing),
        );
        let checks = match (pull.checks.len(), failed, running) {
            (0, _, _) => "Checks".to_string(),
            (n, 0, 0) if !pull.all_checks => format!("Checks · {n} read"),
            (n, 0, 0) => format!("Checks · all {n} fine"),
            (_, 0, n) => format!("Checks · {n} to come"),
            (_, n, _) => format!("Checks · {n} failed"),
        };
        let talk = match pull.open_threads() {
            0 => "Conversation".to_string(),
            n => format!("Conversation · {n} open"),
        };
        let mut tabs = crate::ui::segmented(cx);
        for (ix, (tab, label)) in [
            (Tab::Changes, format!("Changes · {}", pull.files)),
            (Tab::Talk, talk),
            (Tab::Checks, checks),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                crate::ui::segment(("review-tab", ix), label, page.tab == tab, cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(page) = &mut this.review {
                            page.tab = tab;
                        }
                        cx.notify();
                    }),
                ),
            );
        }
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px(px(16.))
            .py(px(8.))
            .border_b_1()
            .border_color(border)
            .child(tabs)
            .when(page.tab == Tab::Changes, |d| {
                d.child(self.review_tools(page, pull, cx))
            })
            .when(page.tab == Tab::Talk, |d| {
                d.child(self.talk_tools(page, pull, cx))
            });
        let body = match page.tab {
            Tab::Changes => self.review_changes(page, cx),
            Tab::Talk => self.review_talk(page, pull, cx),
            Tab::Checks => self.review_checks(page, pull, cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .children(newer)
            .child(bar)
            .child(body)
            .into_any_element()
    }

    /// What is done with the changes, beside the tabs.
    fn review_tools(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, green, red) = (t.muted_foreground, t.green, t.red);
        let files = page.files.as_deref();
        let read = files.map(|f| {
            let read = f.files.iter().filter(|f| f.read == Some(true)).count();
            format!("Read {read} of {}", count(f.files.len(), "file"))
        });
        let unread = page.unread_only;
        let all = page.scope == Scope::All;
        // (A commit's own, when one shows.)
        let (added, removed) = match files.filter(|_| !all) {
            Some(f) => f
                .files
                .iter()
                .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed)),
            None => (pull.added, pull.removed),
        };
        let read = read.filter(|_| all);
        let menu = self.scope_menu(page, pull, cx);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .text_size(zrem(12.))
            .child(menu)
            .child(
                div()
                    .flex_none()
                    .text_color(green)
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(red)
                    .child(format!("−{removed}")),
            )
            .child(div().flex_1())
            .children(read.map(|read| {
                div()
                    .id("review-read")
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(read)
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Files you ticked as viewed on GitHub",
                        )
                        .build(window, cx)
                    })
            }))
            .child(
                Button::new("review-unread")
                    .toolbar()
                    .label("Not Read Yet")
                    .selected(unread)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = &mut this.review {
                            page.unread_only = !page.unread_only;
                        }
                        this.relist(cx);
                    })),
            )
            .child(
                crate::ui::icon_button("review-prev", IconName::ArrowUp, "Previous Change (P)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_change(false, cx))),
            )
            .child(
                crate::ui::icon_button("review-next", IconName::ArrowDown, "Next Change (N)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_change(true, cx))),
            )
    }

    /// What is done with the conversation, beside the tabs.
    fn talk_tools(&self, page: &ReviewPage, pull: &Pull, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let order = open_threads(pull);
        let at = page
            .at_thread
            .and_then(|at| order.iter().position(|&t| t == at));
        let said = match (order.len(), at) {
            (0, _) => "All discussions are resolved".to_string(),
            (n, Some(i)) => format!("Open discussion {} of {n}", i + 1),
            (n, None) => count(n, "open discussion"),
        };
        let none = order.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .text_size(zrem(12.))
            .child(div().flex_1())
            .child(div().min_w_0().truncate().text_color(muted).child(said))
            .child(
                Button::new("review-open-only")
                    .toolbar()
                    .label("Open Only")
                    .tooltip("Show only the discussions not resolved yet")
                    .selected(page.open_only)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = &mut this.review {
                            page.open_only = !page.open_only;
                            if let Some(pull) = page.pull.clone() {
                                page.take_pull(pull);
                            }
                        }
                        cx.notify();
                    })),
            )
            .child(
                crate::ui::icon_button(
                    "review-prev-talk",
                    IconName::ArrowUp,
                    "Previous Open Discussion (P)",
                )
                .disabled(none)
                .on_click(
                    cx.listener(|this, _, window, cx| this.step_discussion(false, window, cx)),
                ),
            )
            .child(
                crate::ui::icon_button(
                    "review-next-talk",
                    IconName::ArrowDown,
                    "Next Open Discussion (N)",
                )
                .disabled(none)
                .on_click(
                    cx.listener(|this, _, window, cx| this.step_discussion(true, window, cx)),
                ),
            )
    }

    fn review_changes(&self, page: &ReviewPage, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let middle = |d: AnyElement| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(d)
                .into_any_element()
        };
        let Some(files) = &page.files else {
            return match &page.problem {
                // (It shows above.)
                Some(_) => div().flex_1().into_any_element(),
                None => middle(Spinner::new().into_any_element()),
            };
        };
        let left_out = files.total.saturating_sub(files.files.len() as u64);
        let mut comments: HashMap<&str, usize> = HashMap::new();
        let fit = page
            .pull
            .iter()
            .filter(|p| commits::threads_fit(&page.scope, p));
        for thread in fit.flat_map(|p| &p.threads) {
            *comments.entry(&thread.path).or_default() += thread.total.max(1) as usize;
        }
        let comments: Rc<Vec<usize>> = Rc::new(
            files
                .files
                .iter()
                .map(|f| comments.get(f.path.as_str()).copied().unwrap_or(0))
                .collect(),
        );
        let list = {
            let (files, listed, app) = (files.clone(), page.listed.clone(), cx.entity());
            let open = page.file.clone();
            let mut list = uniform_list("review-files", listed.len(), move |range, _, cx| {
                range
                    .map(|row| {
                        let ix = listed[row];
                        let file = &files.files[ix];
                        let open = open.as_ref() == Some(&file.path);
                        file_row(file, ix, comments[ix], open, &app, cx)
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&page.file_scroll)
            .size_full();
            list.style().restrict_scroll_to_axis = Some(true);
            list
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .flex_none()
                    .w(px(290.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .p(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(crate::ui::search_input(&page.search, cx)),
                            )
                            .child(
                                crate::ui::icon_button(
                                    "review-file-prev",
                                    IconName::ChevronUp,
                                    "Previous File (K)",
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.step_file(false, cx);
                                    },
                                )),
                            )
                            .child(
                                crate::ui::icon_button(
                                    "review-file-next",
                                    IconName::ChevronDown,
                                    "Next File (J)",
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.step_file(true, cx);
                                    },
                                )),
                            ),
                    )
                    .child(match page.listed.is_empty() {
                        true => div()
                            .flex_1()
                            .px(px(16.))
                            .py(px(12.))
                            .text_size(zrem(12.))
                            .text_color(muted)
                            .child("No file matches."),
                        false => div().flex_1().min_h_0().child(list),
                    })
                    .when(left_out > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(16.))
                                .py(px(8.))
                                .text_size(zrem(12.))
                                .text_color(muted)
                                .child(format!(
                                    "{left_out} more files aren't listed: GitHub gives only the \
                                     first {}. Open it on GitHub to see all.",
                                    files.files.len()
                                )),
                        )
                    }),
            )
            .child(match page.file() {
                Some(file) if !page.listed.is_empty() => self.review_file(page, file, cx),
                _ => middle(
                    div()
                        .text_size(zrem(13.))
                        .text_color(muted)
                        .child(match (files.files.is_empty(), &page.file) {
                            (true, _) => "It changes no files.",
                            (_, Some(_)) if page.file().is_none() => {
                                "GitHub didn't list this file. Open it on GitHub to see it."
                            }
                            _ => "",
                        })
                        .into_any_element(),
                ),
            })
            .into_any_element()
    }

    /// The open file: its name, its lines, and what is said about them.
    fn review_file(&self, page: &ReviewPage, file: &File, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, red) = (t.muted_foreground, t.border, t.red);
        let whole = page.unfolded.contains(&file.path);
        let reading = page.reading.contains(&file.path);
        let failed = match page.whole.get(&file.path) {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        };
        let picked = page
            .shown
            .as_ref()
            .zip(page.picked)
            .map_or(0, |(s, picked)| copied(&s.lines, picked).len());
        let name = match &file.was {
            Some(was) => format!("{was} → {}", file.path),
            None => file.path.clone(),
        };
        let path = file.path.clone();
        // A left-out file's lines aren't marked: only what it is now.
        let unmarked = whole
            && file.lines.is_none()
            && !matches!(file.change, Change::Added | Change::Removed);
        // (What has every line already: nothing more to show.)
        let can_unfold = !file.submodule()
            && (file.lines.is_none() || file.change == Change::Modified || file.was.is_some());
        let head =
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .h(px(36.))
                .border_b_1()
                .border_color(border)
                .text_size(zrem(12.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(patch::visible(&name, false)),
                )
                .child(
                    crate::ui::icon_button("review-path", IconName::Copy, "Copy the File's Name")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                            this.toast(true, "Copied the file's name.");
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .when(
                    picked > 0
                        && file.lines.is_some()
                        && page.scope == Scope::All
                        && !matches!(page.writing, Some((Writing::Line { .. }, _))),
                    |d| {
                        d.child(
                            Button::new("review-comment")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::MessageSquare).size(px(13.)))
                                .label("Comment")
                                .tooltip("C. Write a comment on the lines picked.")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.comment_on_lines(window, cx)
                                })),
                        )
                    },
                )
                .when(picked > 0, |d| {
                    d.child(
                        Button::new("review-copy")
                            .small()
                            .outline()
                            .label(format!("Copy {}", count(picked, "Line")))
                            .tooltip("⌘C. Shift-click picks more lines.")
                            .on_click(cx.listener(|this, _, _, cx| this.copy_lines(cx))),
                    )
                })
                .when(reading, |d| d.child(Spinner::new().small()))
                .children(file.read.filter(|_| page.scope == Scope::All).map(|read| {
                    Button::new("review-viewed")
                        .toolbar()
                        .icon(Icon::new(IconName::Check).size(px(13.)))
                        .label(if file.stale {
                            "Changed Since Viewed"
                        } else {
                            "Viewed"
                        })
                        .selected(read)
                        .tooltip(match read {
                            true => "V. Ticked here and on GitHub. Click to take the tick away.",
                            false => "V. Tick it here and on GitHub, and go on to the next file.",
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_viewed(cx)))
                }))
                .when(can_unfold && page.shown.is_some() && !reading, |d| {
                    d.child(
                        Button::new("review-whole")
                            .toolbar()
                            .label(match (whole, file.lines.is_some()) {
                                (true, true) => "Only Changes",
                                (true, false) => "Put Away",
                                _ => "Whole File",
                            })
                            .tooltip("W")
                            .on_click(cx.listener(|this, _, _, cx| this.unfold_file(cx))),
                    )
                });
        let note = |text: String, color: Hsla| {
            div()
                .flex_none()
                .px(px(12.))
                .py(px(6.))
                .text_size(zrem(12.))
                .text_color(color)
                .child(text)
        };
        let mut body = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head);
        if let Some(e) = failed {
            body = body.child(note(format!("The whole file couldn't be read. {e}"), red));
        }
        if unmarked {
            body = body.child(note(
                "Whole file: changes not marked, as GitHub left them out.".into(),
                muted,
            ));
        }
        if !whole && file.lines.as_ref().is_some_and(|l| patch::rewritten(l)) {
            body = body.child(note(
                "The GitHub CLI writes codes like \\u001b as \\^[ here. Whole File shows the new \
                 lines as they are."
                    .into(),
                muted,
            ));
        }
        if file.lines.is_some() && !file.whole {
            body = body.child(note(
                "GitHub left some of this file's changes out. Open it on GitHub to see all.".into(),
                red,
            ));
        }
        body = match &page.shown {
            Some(shown) => body.child(self.review_lines(page, shown, cx)),
            None => body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_size(zrem(13.))
                            .text_color(muted)
                            .child(no_lines(file)),
                    )
                    .when(!reading && !file.sha.is_empty(), |d| {
                        d.child(
                            Button::new("review-load")
                                .small()
                                .outline()
                                .label("Load This File")
                                .on_click(cx.listener(|this, _, _, cx| this.unfold_file(cx))),
                        )
                    }),
            ),
        };
        let threads: Vec<(usize, &Thread)> = page
            .pull
            .iter()
            .filter(|p| commits::threads_fit(&page.scope, p))
            .flat_map(|p| p.threads.iter().enumerate())
            .filter(|(_, t)| t.path == file.path && !t.outdated)
            .collect();
        // Beside the code, or under it where that would leave it no room.
        let below = page.width.get() < CODE_AND_SIDE;
        let writer = self.line_writer(page, &file.path, cx);
        let kept: Vec<Div> = self
            .drafts()
            .iter()
            .enumerate()
            .filter(|(_, d)| d.path == file.path)
            .map(|(ix, d)| (ix, d.clone()))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|(ix, d)| self.draft_card(ix, &d, cx))
            .collect();
        let any = !threads.is_empty() || writer.is_some() || !kept.is_empty();
        let side = any.then(|| {
            let mut side = div()
                .id(SharedString::from(format!("review-side-{}", file.path)))
                .flex_none()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_3()
                .p(px(10.))
                .border_color(border)
                .map(|d| match below {
                    true => d.w_full().max_h(relative(0.4)).border_t_1(),
                    false => d.w(px(300.)).h_full().border_l_1(),
                });
            side = side.children(writer).children(kept);
            for (tix, thread) in threads {
                side = side.child(self.thread_card(tix, thread, true, cx));
            }
            side
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .when(below, |d| d.flex_col())
            .child(measure(page.width.clone()))
            .child(body)
            .children(side)
            .into_any_element()
    }

    fn review_lines(
        &self,
        page: &ReviewPage,
        shown: &Rc<Shown>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (lines, app) = (shown.clone(), cx.entity());
        let words = page.words(cx);
        let picked = page.picked.map(|(a, b)| (a.min(b), a.max(b)));
        let at = page.stop.and_then(|s| shown.stops.get(s).copied());
        let scroll = page.line_scroll.clone();
        page.drawn.set(shown.lines.len());
        let kept: HashSet<usize> = self
            .drafts()
            .iter()
            .filter(|d| d.path == shown.path)
            .map(|d| &d.spot)
            .chain(page.writing.iter().filter_map(|(w, _)| match w {
                Writing::Line { path, spot, .. } if *path == shown.path => Some(spot),
                _ => None,
            }))
            .filter_map(|spot| said_back::at(&shown.lines, spot))
            .collect();
        let list = uniform_list(
            SharedString::from(format!("review-lines-{}", shown.path)),
            shown.lines.len(),
            move |range, _, cx| {
                // The numbers stay when the lines scroll sideways.
                let aside = -scroll.0.borrow().base_handle.offset().x;
                range
                    .map(|ix| {
                        let look = Look {
                            picked: picked.is_some_and(|(a, b)| (a..=b).contains(&ix)),
                            found: !words.is_empty() && has(&lines.lines[ix], &words),
                            here: at == Some(ix),
                            endings: lines.endings,
                            thread: lines.threads.get(&ix).copied(),
                            kept: kept.contains(&ix),
                            aside,
                        };
                        line_row(&lines.lines[ix], ix, look, &app, cx)
                    })
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&page.line_scroll)
        .with_width_from_item(Some(shown.widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .font_family(crate::settings::editor_font())
            .text_size(zrem(12.))
            .child(list)
            .into_any_element()
    }

    fn review_talk(
        &self,
        page: &ReviewPage,
        pull: &Arc<Pull>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items = page.items.clone();
        let pull = pull.clone();
        div()
            .flex_1()
            .min_h_0()
            .child(
                list(
                    page.talk.clone(),
                    cx.processor(move |this, ix: usize, _, cx| {
                        let Some(item) = items.get(ix) else {
                            return div().into_any_element();
                        };
                        div()
                            .w_full()
                            .px(px(20.))
                            .py(px(6.))
                            .child(
                                div()
                                    .max_w(px(860.))
                                    .child(this.talk_item(&pull, *item, cx)),
                            )
                            .into_any_element()
                    }),
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn talk_item(&self, pull: &Pull, item: Item, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, green, red) = (t.muted_foreground, t.green, t.red);
        match item {
            Item::Description => {
                let body = match pull.body.trim().is_empty() {
                    true => div()
                        .text_size(zrem(13.))
                        .text_color(muted)
                        .child("No description.")
                        .into_any_element(),
                    false => markdown("review-body".into(), &pull.body),
                };
                said_card(&pull.author, "opened it", None, &pull.created, muted).child(body)
            }
            Item::Said(ix) => {
                let said = &pull.said[ix];
                let (what, color) = match said.verdict {
                    Verdict::Comment => ("", None),
                    Verdict::Approved => ("approved it", Some(green)),
                    Verdict::Changes => ("requested changes", Some(red)),
                    Verdict::Dismissed => ("gave a review that no longer counts", None),
                };
                let card = said_card(
                    &said.comment.author,
                    what,
                    color,
                    &said.comment.created,
                    muted,
                );
                match said.comment.body.trim().is_empty() {
                    true => card,
                    false => card.child(markdown(format!("review-said-{ix}"), &said.comment.body)),
                }
            }
            Item::Heading(text) => div()
                .pt(px(12.))
                .text_size(zrem(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text),
            Item::Thread(tix) => return self.thread_card(tix, &pull.threads[tix], false, cx),
            Item::Write => {
                return match &self.review {
                    Some(page) => self.talk_writer(page, cx),
                    None => div().into_any_element(),
                };
            }
        }
        .into_any_element()
    }

    /// A discussion: where, the code, and what is said. `beside`: next to
    /// the code, so that isn't repeated.
    fn thread_card(
        &self,
        tix: usize,
        thread: &Thread,
        beside: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let muted = t.muted_foreground;
        let place = match (beside, thread.line) {
            (true, Some(_)) => thread.place()[thread.path.len() + 2..].to_string(),
            (true, None) => "the whole file".to_string(),
            (false, _) => thread.place(),
        };
        let mut head = div()
            .id(("review-thread", tix))
            .flex()
            .items_center()
            .gap_2()
            .text_size(zrem(12.))
            .text_color(muted)
            .child(div().min_w_0().truncate().child(place));
        if !thread.outdated {
            head = head.cursor_pointer().hover(|d| d.underline()).on_click(
                cx.listener(move |this, _, window, cx| this.show_thread(tix, window, cx)),
            );
        }
        if thread.resolved {
            head = head.child(pill("Resolved", t.green, t.foreground));
        }
        let here = !beside
            && self
                .review
                .as_ref()
                .is_some_and(|p| p.at_thread == Some(tix));
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(10.))
            .rounded(crate::theme::RADIUS_MD)
            .bg(muted.opacity(0.07))
            .border_1()
            .border_color(if here {
                t.blue
            } else {
                gpui::transparent_black()
            })
            .child(head);
        if !beside && !thread.about.is_empty() {
            card = card.child(write::code_of(&thread.about, cx));
        }
        for (ix, comment) in thread.comments.iter().enumerate() {
            card = card
                .child(who(&comment.author, "", None, &comment.created, muted))
                .child(markdown(
                    format!("review-thread-{beside}-{tix}-{ix}"),
                    &comment.body,
                ));
        }
        let more = thread.total.saturating_sub(thread.comments.len() as u64);
        if more > 0 {
            card = card.child(
                div()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(format!("{more} more on GitHub.")),
            );
        }
        if let Some(page) = &self.review {
            card = card.children(self.thread_actions(page, tix, thread, cx));
        }
        card.into_any_element()
    }
}

impl ReviewPage {
    /// Draw the file again and keep the lines picked: nothing of it moved.
    fn draw_file_keeping_picked(&mut self) {
        let picked = self.picked;
        self.draw_file();
        self.picked = picked;
    }

    /// Draw the file with more or fewer lines around the changes, and keep
    /// the line at the top where it is.
    fn redraw_in_place(&mut self) {
        let top = self.top_line();
        let key = |l: &Line| (l.old, l.new);
        let at = self.shown.as_ref().and_then(|s| {
            let from = s.lines.get(top..)?;
            from.iter()
                .find(|l| l.old.is_some() || l.new.is_some())
                .map(key)
        });
        self.draw_file();
        self.stop = None;
        let (Some(at), Some(shown)) = (at, &self.shown) else {
            return;
        };
        // (Going back to the changes alone, the line may be gone: the next
        // one that isn't.)
        let line = shown.lines.iter().position(|l| key(l) == at).or_else(|| {
            shown
                .lines
                .iter()
                .position(|l| l.new >= at.1 && l.new.is_some())
        });
        self.line_scroll
            .scroll_to_item_strict(line.unwrap_or(0), ScrollStrategy::Top);
    }
}

/// The words picked with the mouse, in a comment say.
#[allow(deprecated)] // (What replaces it isn't in reach from here.)
fn selected_text(window: &mut Window, cx: &mut App) -> String {
    use gpui_kit::component::WindowExt as _;
    window.selected_text(cx)
}

/// Keeps how wide its parent is, for the next time it is drawn.
pub(super) fn measure(width: Rc<std::cell::Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let now = f32::from(bounds.size.width);
            if (width.replace(now) < CODE_AND_SIDE) != (now < CODE_AND_SIDE) {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// A newer version than the one shown.
fn moved(shown: &Pull, now: &Pull) -> bool {
    let of = |p: &Pull| (p.head.clone(), p.base.clone(), p.files, p.added, p.removed);
    of(shown) != of(now)
}

fn has(line: &Line, words: &str) -> bool {
    line.text.to_lowercase().contains(words)
}

fn who(login: &str, what: &str, color: Option<Hsla>, created: &str, muted: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(zrem(12.))
        .child(face(login))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(login.to_string()),
        )
        .when(!what.is_empty(), |d| {
            d.child(
                div()
                    .flex_none()
                    .text_color(color.unwrap_or(muted))
                    .child(what.to_string()),
            )
        })
        .child(
            div()
                .flex_none()
                .text_color(muted)
                .child(github::ago(created, chrono::Utc::now())),
        )
}

fn said_card(login: &str, what: &str, color: Option<Hsla>, created: &str, muted: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p(px(10.))
        .rounded(crate::theme::RADIUS_MD)
        .bg(muted.opacity(0.07))
        .child(who(login, what, color, created, muted))
}

fn keys_card(cx: &App) -> Div {
    let t = cx.theme();
    let mut card = div()
        .absolute()
        .top(px(52.))
        .right(px(12.))
        .flex()
        .flex_col()
        .gap_1()
        .p(px(14.))
        .rounded(crate::theme::RADIUS_LG)
        .border_1()
        .border_color(t.border)
        .bg(t.popover)
        .shadow_lg()
        .occlude()
        .text_size(zrem(12.));
    for (key, what) in KEYS {
        card = card.child(
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .w(zrem(56.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(key),
                )
                .child(div().text_color(t.muted_foreground).child(what)),
        );
    }
    card
}

/// A file in the list: what happened to it, its name, and how much.
fn file_row(
    file: &File,
    ix: usize,
    comments: usize,
    open: bool,
    app: &Entity<ThumbiApp>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let (muted, fg) = (t.muted_foreground, t.foreground);
    let (mark, color) = match file.change {
        Change::Added => ("A", t.green),
        Change::Removed => ("D", t.red),
        Change::Renamed => ("R", t.blue),
        Change::Modified => ("M", t.yellow),
    };
    let (folder, name) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", file.path.as_str()),
    };
    let read = file.read == Some(true);
    let tick = viewed::tick_box(file, ix, app, cx);
    let (app, path) = (app.clone(), file.path.clone());
    let tip = SharedString::from(file.path.clone());
    div()
        .id(("review-file", ix))
        .w_full()
        .h(zrem(FILE_H))
        .flex()
        .items_center()
        .gap_2()
        .px(px(12.))
        .text_size(zrem(12.))
        .cursor_pointer()
        .when(open, |d| d.bg(t.primary.opacity(0.16)))
        .when(!open, |d| d.hover(|d| d.bg(muted.opacity(0.08))))
        .child(
            div()
                .flex_none()
                .w(zrem(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap_1()
                .child(
                    div()
                        .flex_none()
                        .max_w(zrem(170.))
                        .truncate()
                        .text_color(if read { muted } else { fg })
                        .child(patch::visible(name, false)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(zrem(11.))
                        .text_color(muted)
                        .child(folder.to_string()),
                ),
        )
        .when(comments > 0, |d| {
            d.child(
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded_full()
                    .bg(t.blue.opacity(0.18))
                    .text_size(zrem(11.))
                    .child(comments.to_string()),
            )
        })
        .child(
            div()
                .flex_none()
                .flex()
                .gap_1()
                .text_size(zrem(11.))
                .when(file.added > 0, |d| {
                    d.child(div().text_color(t.green).child(format!("+{}", file.added)))
                })
                .when(file.removed > 0, |d| {
                    d.child(div().text_color(t.red).child(format!("−{}", file.removed)))
                }),
        )
        .child(tick)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .on_click(move |_, _, cx| {
            app.update(cx, |this, cx| {
                if let Some(page) = &mut this.review {
                    page.open_file(path.clone());
                }
                cx.notify();
            })
        })
        .into_any_element()
}

/// The sign in front of a line and its colour.
fn sign(line: &Line, t: &gpui_kit::component::theme::Theme) -> (&'static str, Option<Hsla>) {
    match line.kind {
        patch::Kind::Added => ("+", Some(t.green)),
        patch::Kind::Removed => ("−", Some(t.red)),
        _ => (" ", None),
    }
}

/// How a line is drawn, beyond what it is.
struct Look {
    picked: bool,
    found: bool,
    /// The change last jumped to.
    here: bool,
    endings: bool,
    thread: Option<usize>,
    /// A comment of the user's is on it, not sent yet.
    kept: bool,
    /// How far the lines are scrolled sideways.
    aside: Pixels,
}

fn line_row(line: &Line, ix: usize, look: Look, app: &Entity<ThumbiApp>, cx: &App) -> AnyElement {
    let t = cx.theme();
    let (muted, blue) = (t.muted_foreground, t.blue);
    let (sign, tint) = sign(line, t);
    let tint = match line.kind {
        patch::Kind::Place => Some(blue),
        _ => tint,
    };
    let number = |n: Option<u32>| {
        div()
            .flex_none()
            .w(zrem(44.))
            .text_right()
            .children(n.map(|n| n.to_string()))
    };
    let place = line.kind == patch::Kind::Place;
    let text = match line.kind {
        patch::Kind::Place => match line.text.is_empty() {
            true => "…".to_string(),
            false => format!("…  {}", patch::visible(&line.text, false)),
        },
        _ => patch::visible(&line.text, look.endings),
    };
    let (down, over) = (app.clone(), app.clone());
    div()
        .id(("review-line", ix))
        .relative()
        .w_full()
        .h(zrem(LINE_H))
        .line_height(zrem(LINE_H))
        .whitespace_nowrap()
        .pl(zrem(GUTTER_W))
        .pr(px(24.))
        .when_some(tint, |d, tint| d.bg(tint.opacity(0.12)))
        .when(look.found, |d| d.bg(t.yellow.opacity(0.22)))
        .when(look.picked, |d| d.bg(blue.opacity(0.28)))
        .when(
            matches!(line.kind, patch::Kind::Place | patch::Kind::Note),
            |d| d.text_color(muted),
        )
        .child(text)
        .child(
            div()
                .absolute()
                .top_0()
                .left(look.aside)
                .h_full()
                .w(zrem(GUTTER_W - 6.))
                .bg(t.background)
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(muted)
                        .text_size(zrem(11.))
                        .when_some(tint, |d, tint| d.bg(tint.opacity(0.18)))
                        .when(look.picked, |d| d.bg(blue.opacity(0.28)))
                        .child(
                            div()
                                .flex_none()
                                .w(px(3.))
                                .h_full()
                                .when(look.here, |d| d.bg(t.primary))
                                .when(look.thread.is_some(), |d| d.bg(t.yellow))
                                .when(look.kept, |d| d.bg(t.blue)),
                        )
                        .when(!place, |d| {
                            d.child(number(line.old))
                                .child(number(line.new))
                                .child(div().flex_none().child(sign))
                        }),
                ),
        )
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let shift = ev.modifiers.shift;
            down.update(cx, |this, cx| {
                if let Some(page) = &mut this.review {
                    page.picked = match page.picked {
                        Some((from, _)) if shift => Some((from, ix)),
                        // Clicked again: let go of.
                        Some((a, b)) if (a, b) == (ix, ix) => None,
                        _ => Some((ix, ix)),
                    };
                    page.picking = page.picked.is_some();
                    page.focus.focus(window, cx);
                }
                cx.notify();
            })
        })
        .on_mouse_move(move |ev, _, cx| {
            if ev.pressed_button != Some(MouseButton::Left) {
                return;
            }
            over.update(cx, |this, cx| {
                if let Some(page) = this.review.as_mut().filter(|p| p.picking)
                    && let Some((from, to)) = page.picked
                    && to != ix
                {
                    page.picked = Some((from, ix));
                    cx.notify();
                }
            })
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{copied, next_stop, next_thread, patch};

    #[test]
    fn jumps_round_the_open_discussions() {
        let order = [4, 1, 7];
        assert_eq!(next_thread(&order, None, true), Some(4));
        assert_eq!(next_thread(&order, None, false), Some(7));
        assert_eq!(next_thread(&order, Some(4), true), Some(1));
        assert_eq!(next_thread(&order, Some(7), true), Some(4));
        assert_eq!(next_thread(&order, Some(4), false), Some(7));
        // (One resolved since: from the start again.)
        assert_eq!(next_thread(&order, Some(2), true), Some(4));
        assert_eq!(next_thread(&[], None, true), None);
    }

    #[test]
    fn jumps_from_one_change_to_the_next() {
        let stops = [3, 10, 40];
        assert_eq!(next_stop(&stops, None, 0, true), Some(0));
        assert_eq!(next_stop(&stops, Some(0), 0, true), Some(1));
        // The last one, though it can't reach the top of the window.
        assert_eq!(next_stop(&stops, Some(1), 6, true), Some(2));
        assert_eq!(next_stop(&stops, Some(2), 6, true), None);
        assert_eq!(next_stop(&stops, None, 11, true), Some(2));
        assert_eq!(next_stop(&stops, None, 11, false), Some(1));
        assert_eq!(next_stop(&stops, Some(0), 11, false), None);
        assert_eq!(next_stop(&[], None, 0, true), None);
    }

    #[test]
    fn copies_the_code_without_the_marks() {
        let (lines, _) = patch::parse("@@ -1,2 +1,2 @@ fn x\n-a\n\\ No newline\n+\tb\n c");
        assert_eq!(copied(&lines, (4, 0)), ["a", "\tb", "c"]);
        assert_eq!(copied(&lines, (3, 3)), ["\tb"]);
        assert_eq!(copied(&lines, (4, 99)), ["c"]);
        assert!(copied(&[], (0, 0)).is_empty());
    }
}
