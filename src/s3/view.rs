//! The workspace of an S3 store: a bucket's objects as folders and files.
//!
//! - Back (the folder before), breadcrumbs to any folder above, or type a
//!   path.
//! - Search: typing filters the folder at once; Return searches every
//!   folder below this one.
//! - A preview pane for images, PDFs and text; double-click (or Space)
//!   opens it full size, ←/→ step through the files.
//! - Upload (a button, files dropped on the list, or ⌘V of files or an
//!   image); a name already taken is asked about: Replace, Keep Both, Skip.
//! - ⌘C / ⌘X / ⌘V copy and move within the store (another bucket too);
//!   rows dragged onto a folder or a breadcrumb move there.
//! - Download (to Downloads, or a folder chosen), open in the default app,
//!   new folder, new text file, rename (folders too), delete (asked
//!   first), and links to share for an hour, a day or a week.
//! - Text files are edited in place (Edit, then ⌘S). CSV shows as a table,
//!   Markdown rendered, JSON as a tree, a ZIP as its list of files.
//! - Info: headers (changed in place), storage class, tags; the size of a
//!   folder or a whole bucket, by storage class.
//! - A grid of thumbnails; filters by kind, size and age (with search,
//!   across every folder below).
//! - Sort by name, size or date; ⌘A, ↑/↓, Return, Space, Delete, ⌘[.
//! - Buckets: new and (empty) delete; save a connection that opens one
//!   bucket, and put it in a workspace.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, ResizableState, Selectable as _, Sizable as _,
    h_resizable, resizable_panel,
};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use super::preview::{self, Kind, Shown};
use details::{InfoState, RichCache, Thumb, UsageState};
use preview::Rich;
use settings::{SettingsState, VersionsState};
use sharing::SyncState;
use transfer::{Choice, Clip, DragRows, Incoming};

mod details;
mod settings;
mod sharing;
mod transfer;
use super::{Entry, Progress, Store, as_prefix, name_of, parent};
use crate::theme::TextCaption as _;
use crate::windows::{app_of, with_app};

/// How long a shared link works, by its menu name.
const LINKS: [(&str, u32); 3] = [
    ("for 1 hour", 3600),
    ("for 1 day", 86_400),
    ("for 7 days", 604_800),
];
/// Search stops after this many hits.
const SEARCH_MAX: usize = 2000;

enum JobState {
    Running,
    Done(String),
    Failed(String),
}

/// An upload, download or delete, shown in the strip at the bottom.
struct Job {
    id: usize,
    label: String,
    state: JobState,
    /// Bytes moved, for uploads and downloads.
    progress: Option<Arc<Progress>>,
}

/// What the bar under the toolbar is asking.
enum Ask {
    NewFolder,
    /// Rename this file.
    Rename(Entry),
    /// Delete these keys.
    Delete(Vec<String>),
    NewBucket,
    /// Delete this (empty) bucket.
    DeleteBucket(String),
    NewFile,
    /// These would land on names already taken.
    Conflict(Vec<Incoming>),
    /// A link to this file that lasts as long as typed.
    LinkFor(Entry),
    /// A link to upload a file (named next) here, for these seconds.
    UploadLink(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Size,
    Modified,
}

/// A search of every folder below `prefix`.
struct Search {
    needle: String,
    prefix: String,
    hits: Vec<Entry>,
    running: bool,
    /// Stopped before the end (too many hits, or stopped).
    cut: bool,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

enum PreviewState {
    Loading,
    Ready(Shown),
    Failed(String),
    /// Too big to fetch just to look at; or a kind with no preview.
    None(String),
}

struct Preview {
    entry: Entry,
    kind: Kind,
    state: PreviewState,
    /// Text is shown in a read-only editor…
    text: Option<Entity<EditorState>>,
    /// …until Edit.
    editing: bool,
    /// A table, rendered Markdown or a tree can show instead of the text…
    rich: Option<Rich>,
    /// …and does, until the toggle says Text.
    show_rich: bool,
    cache: RichCache,
}

pub struct StoreView {
    store: Arc<Store>,
    /// Where the line between the list and the preview pane was dragged.
    preview_split: Entity<ResizableState>,
    /// The saved connection it was opened with.
    conn: crate::db::SavedConnection,
    /// The buckets, as last listed (made and deleted ones included).
    buckets: Vec<String>,
    bucket: Option<String>,
    prefix: String,
    /// Folders visited before this one, for Back.
    history: Vec<(Option<String>, String)>,
    entries: Vec<Entry>,
    /// What the list shows: the folder (or the search's hits), filtered
    /// and sorted. Selection indexes into this.
    rows: Vec<Entry>,
    /// Where the next page starts, when the folder has more.
    next: Option<String>,
    loading: bool,
    error: Option<String>,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    sort: (SortBy, bool),
    filter: String,
    search: Option<Search>,
    preview_open: bool,
    /// The preview fills the window.
    viewer: bool,
    preview: Option<Preview>,
    jobs: Vec<Job>,
    next_job: usize,
    /// A timer is redrawing the progress bars.
    ticking: bool,
    /// Counts listings, so a slow old answer is not shown over a newer one.
    epoch: usize,
    ask: Option<Ask>,
    /// Typing a path in place of the breadcrumbs.
    edit_path: bool,
    /// Made on the first frame (inputs need the window).
    path_input: Option<Entity<InputState>>,
    name_input: Option<Entity<InputState>>,
    search_input: Option<Entity<InputState>>,
    /// Put the folder's path into the path field next frame.
    sync_path: bool,
    focus_name: bool,
    focus_path: bool,
    /// Empty the search field next frame.
    clear_filter: bool,
    /// Put this into the name field next frame.
    fill_name: Option<String>,
    /// What ⌘C or ⌘X picked up.
    clip: Option<Clip>,
    /// Select this key when the folder is next listed.
    select_next: Option<String>,
    /// Start editing this key's text when its preview is ready.
    edit_next: Option<String>,
    filters: super::filter::Filters,
    /// The side pane shows Info in place of the preview.
    info_pane: bool,
    info: Option<InfoState>,
    usage: Option<UsageState>,
    /// Tiles with thumbnails in place of the list.
    grid: bool,
    thumbs: HashMap<String, Thumb>,
    thumb_epoch: usize,
    places: super::places::Places,
    /// A folder here compared with this one.
    sync: Option<SyncState>,
    /// A second pane beside this one…
    split: Option<Entity<StoreView>>,
    /// …and each pane's other, listed again after a change.
    peer: Option<WeakEntity<StoreView>>,
    /// This is the second pane.
    secondary: bool,
    /// The bucket's settings, shown in place of the list.
    settings: Option<SettingsState>,
    /// A file's versions, in the Info pane.
    versions: Option<VersionsState>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for StoreView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A free path in `dir` for `name` (`name`, `name 2`, …).
fn free_path(dir: PathBuf, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} {n}{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// A free path in the Downloads folder for `name`.
fn download_path(name: &str) -> PathBuf {
    let dir = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);
    free_path(dir, name)
}

/// `2026-01-31T10:00:00.000Z` as `2026-01-31 10:00`.
fn when(modified: &str) -> String {
    match modified.split_once('T') {
        Some((day, time)) => format!("{day} {}", time.get(..5).unwrap_or(time)),
        None => modified.to_string(),
    }
}

fn sort_rows(rows: &mut [Entry], by: SortBy, ascending: bool) {
    rows.sort_by(|a, b| {
        let order = match by {
            SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Modified => a.modified.cmp(&b.modified),
        };
        // Folders first, whichever way.
        b.is_dir
            .cmp(&a.is_dir)
            .then(if ascending { order } else { order.reverse() })
    });
}

impl StoreView {
    pub fn new(
        store: Arc<Store>,
        conn: crate::db::SavedConnection,
        cx: &mut Context<Self>,
    ) -> Self {
        let bucket = if store.default_bucket.is_empty() {
            // The only one there is needs no picking.
            (store.buckets.len() == 1).then(|| store.buckets[0].clone())
        } else {
            Some(store.default_bucket.clone())
        };
        let buckets = store.buckets.clone();
        let places = super::places::load(&conn.id);
        let mut view = Self {
            store,
            conn,
            buckets,
            bucket,
            prefix: String::new(),
            history: Vec::new(),
            entries: Vec::new(),
            rows: Vec::new(),
            next: None,
            loading: false,
            error: None,
            selected: BTreeSet::new(),
            anchor: None,
            sort: (SortBy::Name, true),
            filter: String::new(),
            search: None,
            preview_open: true,
            preview_split: cx.new(|_| ResizableState::default()),
            viewer: false,
            preview: None,
            jobs: Vec::new(),
            next_job: 0,
            ticking: false,
            epoch: 0,
            ask: None,
            edit_path: false,
            path_input: None,
            name_input: None,
            search_input: None,
            sync_path: true,
            focus_name: false,
            focus_path: false,
            clear_filter: false,
            fill_name: None,
            clip: None,
            select_next: None,
            edit_next: None,
            filters: Default::default(),
            info_pane: false,
            info: None,
            usage: None,
            grid: false,
            thumbs: HashMap::new(),
            thumb_epoch: 0,
            places,
            sync: None,
            split: None,
            peer: None,
            secondary: false,
            settings: None,
            versions: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: Vec::new(),
        };
        view.reload(cx);
        view.note_visit();
        view
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input.is_some() {
            return;
        }
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("folder/in/the/bucket"));
        self._subscriptions.push(cx.subscribe_in(
            &path,
            window,
            |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let typed = input.read(cx).value().to_string();
                    this.edit_path = false;
                    this.go(as_prefix(&typed), cx);
                    this.focus.focus(window, cx);
                }
                InputEvent::Blur => {
                    this.edit_path = false;
                    cx.notify();
                }
                _ => {}
            },
        ));
        self.path_input = Some(path);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        self._subscriptions.push(cx.subscribe_in(
            &name,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.answer(window, cx);
                }
            },
        ));
        self.name_input = Some(name);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter · Return searches all folders")
        });
        self._subscriptions.push(cx.subscribe_in(
            &search,
            window,
            |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let text = input.read(cx).value().trim().to_string();
                    if text.is_empty() {
                        this.stop_search();
                    }
                    this.filter = text;
                    this.refresh_rows(cx);
                }
                InputEvent::PressEnter { .. } => this.start_search(cx),
                _ => {}
            },
        ));
        self.search_input = Some(search);
    }

    // ---- where ----

    /// Open a folder, remembering this one for Back.
    fn go(&mut self, prefix: String, cx: &mut Context<Self>) {
        if prefix != self.prefix || self.search.is_some() {
            self.history
                .push((self.bucket.clone(), self.prefix.clone()));
        }
        self.open(prefix, cx);
    }

    fn open(&mut self, prefix: String, cx: &mut Context<Self>) {
        self.prefix = prefix;
        self.forget_thumbs();
        self.note_visit();
        self.stop_search();
        self.clear_filter = true;
        self.viewer = false;
        self.reload(cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.search.is_some() {
            self.stop_search();
            self.clear_filter = true;
            self.refresh_rows(cx);
            return;
        }
        match self.history.pop() {
            Some((bucket, prefix)) => {
                self.bucket = bucket;
                self.open(prefix, cx);
            }
            None if !self.prefix.is_empty() => {
                let up = parent(&self.prefix);
                self.open(up, cx);
            }
            None => {}
        }
    }

    fn can_go_back(&self) -> bool {
        self.search.is_some() || !self.history.is_empty() || !self.prefix.is_empty()
    }

    fn pick_bucket(&mut self, bucket: String, cx: &mut Context<Self>) {
        self.settings = None;
        self.history
            .push((self.bucket.clone(), self.prefix.clone()));
        self.bucket = Some(bucket);
        self.open(String::new(), cx);
    }

    /// List the folder again from its start.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.next = None;
        self.sync_path = true;
        self.refresh_rows(cx);
        self.load(None, cx);
    }

    fn load(&mut self, from: Option<String>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            cx.notify();
            return;
        };
        self.epoch += 1;
        let epoch = self.epoch;
        self.loading = true;
        self.error = None;
        cx.notify();
        let (store, prefix) = (self.store.clone(), self.prefix.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let page =
                crate::db::run_db(async move { store.list(&bucket, &prefix, from).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.loading = false;
                match page {
                    Ok(page) => {
                        this.entries.extend(page.entries);
                        this.next = page.next;
                    }
                    Err(e) => this.error = Some(e),
                }
                this.refresh_rows(cx);
                if let Some(key) = this.select_next.take() {
                    match this.rows.iter().position(|e| e.key == key) {
                        Some(ix) => this.select(ix, cx),
                        // (On a later page, perhaps.)
                        None => this.edit_next = None,
                    }
                }
            });
        })
        .detach();
    }

    /// Work out what the list shows; keeps the selected files selected.
    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let keep: BTreeSet<String> = self
            .selected
            .iter()
            .filter_map(|&i| self.rows.get(i).map(|e| e.key.clone()))
            .collect();
        let source = match &self.search {
            Some(search) => &search.hits,
            None => &self.entries,
        };
        let needle = self.filter.to_lowercase();
        let now = chrono::Utc::now();
        let mut rows: Vec<Entry> = source
            .iter()
            .filter(|e| {
                self.search.is_some()
                    || needle.is_empty()
                    || e.name.to_lowercase().contains(&needle)
            })
            .filter(|e| self.filters.keep(e, now))
            .cloned()
            .collect();
        sort_rows(&mut rows, self.sort.0, self.sort.1);
        self.selected = rows
            .iter()
            .enumerate()
            .filter(|(_, e)| keep.contains(&e.key))
            .map(|(i, _)| i)
            .collect();
        if self.anchor.is_some_and(|a| a >= rows.len()) {
            self.anchor = None;
        }
        self.rows = rows;
        self.sync_preview(cx);
        self.sync_thumbs(cx);
        cx.notify();
    }

    fn set_sort(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == by {
            (by, !self.sort.1)
        } else {
            // Newest and biggest first; names A to Z.
            (by, by == SortBy::Name)
        };
        self.refresh_rows(cx);
    }

    // ---- search ----

    fn start_search(&mut self, cx: &mut Context<Self>) {
        let needle = self.filter.clone();
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        // (Filters alone search too: every file below that passes them.)
        if needle.is_empty() && !self.filters.active() {
            return;
        }
        self.stop_search();
        let cancel = Arc::new(AtomicBool::new(false));
        let prefix = self.prefix.clone();
        self.search = Some(Search {
            needle: needle.clone(),
            prefix: prefix.clone(),
            hits: Vec::new(),
            running: true,
            cut: false,
            error: None,
            cancel: cancel.clone(),
        });
        self.selected.clear();
        self.anchor = None;
        self.refresh_rows(cx);
        let store = self.store.clone();
        let filters = self.filters;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let stop = cancel.clone();
            let found = crate::db::run_db(async move {
                store
                    .search(&bucket, &prefix, &needle, filters, SEARCH_MAX, stop)
                    .await
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let Some(search) = this
                    .search
                    .as_mut()
                    .filter(|s| Arc::ptr_eq(&s.cancel, &cancel))
                else {
                    return;
                };
                search.running = false;
                match found {
                    Ok((hits, cut)) => {
                        search.hits = hits;
                        search.cut = cut;
                    }
                    Err(e) => search.error = Some(e),
                }
                this.refresh_rows(cx);
            });
        })
        .detach();
    }

    fn stop_search(&mut self) {
        if let Some(search) = self.search.take() {
            search.cancel.store(true, Ordering::Relaxed);
        }
    }

    // ---- selection ----

    fn picked(&self) -> Vec<Entry> {
        self.selected
            .iter()
            .filter_map(|&i| self.rows.get(i).cloned())
            .collect()
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.rows.len() {
            return;
        }
        self.selected = BTreeSet::from([ix]);
        self.anchor = Some(ix);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        self.sync_preview(cx);
        cx.notify();
    }

    fn click_row(
        &mut self,
        ix: usize,
        ev: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if ix >= self.rows.len() {
            return;
        }
        if ev.click_count() >= 2 {
            self.select(ix, cx);
            self.open_row(ix, cx);
            return;
        }
        let m = ev.modifiers();
        if m.shift {
            let from = self.anchor.unwrap_or(ix);
            self.selected = (from.min(ix)..=from.max(ix)).collect();
        } else if m.platform {
            if !self.selected.remove(&ix) {
                self.selected.insert(ix);
            }
            self.anchor = Some(ix);
        } else {
            self.selected = BTreeSet::from([ix]);
            self.anchor = Some(ix);
        }
        self.sync_preview(cx);
        cx.notify();
    }

    /// A folder opens; a file is shown full size (or opened in its app,
    /// when there is no preview for it).
    fn open_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.rows.get(ix).cloned() else {
            return;
        };
        if entry.is_dir {
            self.go(entry.key, cx);
        } else if preview::kind_of(&entry.name).viewable() {
            self.viewer = true;
            self.preview_open = true;
            self.sync_preview(cx);
            cx.notify();
        } else {
            self.open_in_app(entry, cx);
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let cmd = ks.modifiers.platform;
        // (Typing in the editor: ⌘S saves, Escape with no changes stops.)
        if self.editing() {
            if cmd && ks.key == "s" {
                self.save_edit(window, cx);
                cx.stop_propagation();
                return;
            }
            if ks.key == "escape" && !self.unsaved(cx) {
                self.discard_edit(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if !self.focus.is_focused(window) {
            return;
        }
        let current = self.anchor.or_else(|| self.selected.iter().next().copied());
        let last = self.rows.len().saturating_sub(1);
        let step = |next: usize, this: &mut Self, cx: &mut Context<Self>| {
            if ks.modifiers.shift
                && let Some(anchor) = this.anchor
            {
                this.selected = (anchor.min(next)..=anchor.max(next)).collect();
                this.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                this.sync_preview(cx);
                cx.notify();
            } else {
                this.select(next, cx);
            }
        };
        match ks.key.as_str() {
            "down" | "right" if self.viewer || ks.key == "down" => {
                if self.rows.is_empty() {
                    return;
                }
                let next = if self.viewer {
                    self.next_file(current, true)
                } else {
                    Some(current.map_or(0, |i| (i + 1).min(last)))
                };
                if let Some(next) = next {
                    step(next, self, cx);
                }
            }
            "up" | "left" if self.viewer || ks.key == "up" => {
                if self.rows.is_empty() {
                    return;
                }
                let next = if self.viewer {
                    self.next_file(current, false)
                } else {
                    Some(current.map_or(0, |i| i.saturating_sub(1)))
                };
                if let Some(next) = next {
                    step(next, self, cx);
                }
            }
            "enter" => {
                if let Some(ix) = current {
                    self.open_row(ix, cx);
                }
            }
            " " | "space" => {
                if self.viewer {
                    self.viewer = false;
                    cx.notify();
                } else if let Some(ix) = current {
                    self.open_row(ix, cx);
                }
            }
            "escape" => {
                if self.clip.as_ref().is_some_and(|c| c.cut) {
                    self.clip = None;
                } else if self.viewer {
                    self.viewer = false;
                } else if self.ask.is_some() {
                    self.ask = None;
                } else {
                    self.selected.clear();
                    self.sync_preview(cx);
                }
                cx.notify();
            }
            "backspace" | "delete" if cmd || ks.key == "delete" => {
                let keys: Vec<String> = self.picked().into_iter().map(|e| e.key).collect();
                if !keys.is_empty() {
                    self.ask(Ask::Delete(keys), cx);
                }
            }
            "backspace" | "[" if ks.key == "backspace" || cmd => self.back(cx),
            "c" if cmd => self.clip_selection(false, cx),
            "x" if cmd => self.clip_selection(true, cx),
            "v" if cmd => self.paste(cx),
            "e" if cmd => self.begin_edit(window, cx),
            "a" if cmd => {
                self.selected = (0..self.rows.len()).collect();
                self.sync_preview(cx);
                cx.notify();
            }
            "f" if cmd => {
                if let Some(input) = &self.search_input {
                    input.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            "l" if cmd => {
                self.edit_path = true;
                self.focus_path = true;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The next (or previous) file with a preview, from `from`.
    fn next_file(&self, from: Option<usize>, forward: bool) -> Option<usize> {
        let viewable = |i: &usize| {
            let e = &self.rows[*i];
            !e.is_dir && preview::kind_of(&e.name).viewable()
        };
        match (from, forward) {
            (Some(i), true) => (i + 1..self.rows.len()).find(viewable),
            (Some(i), false) => (0..i).rev().find(viewable),
            (None, _) => (0..self.rows.len()).find(viewable),
        }
    }

    // ---- preview ----

    /// Show the one selected file (fetched once per file).
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        self.sync_file_preview(cx);
        self.sync_info(cx);
    }

    fn sync_file_preview(&mut self, cx: &mut Context<Self>) {
        let one = match self.picked().as_slice() {
            [entry] if !entry.is_dir => Some(entry.clone()),
            _ => None,
        };
        // Unsaved edits are not dropped by clicking elsewhere.
        if self.editing()
            && one.as_ref().map(|e| &e.key) != self.preview.as_ref().map(|p| &p.entry.key)
        {
            let name = self
                .preview
                .as_ref()
                .map(|p| p.entry.name.clone())
                .unwrap_or_default();
            if self.unsaved(cx) {
                self.error = Some(format!("“{name}” has changes: Save or Discard them first."));
                return;
            }
            if let Some(p) = self.preview.as_mut() {
                p.editing = false;
            }
        }
        let Some(entry) = one.filter(|_| self.preview_open) else {
            if self.preview.is_some() {
                self.preview = None;
                self.viewer = false;
            }
            return;
        };
        if self
            .preview
            .as_ref()
            .is_some_and(|p| p.entry.key == entry.key)
        {
            return;
        }
        let kind = preview::kind_of(&entry.name);
        let state = if !kind.viewable() {
            PreviewState::None("No preview for this kind of file.".into())
        } else if kind.fetch_limit(entry.size).is_none() {
            PreviewState::None(format!(
                "Too large to preview ({}).",
                crate::server::files::size_text(entry.size)
            ))
        } else {
            PreviewState::Loading
        };
        let fetch = matches!(state, PreviewState::Loading);
        self.preview = Some(Preview {
            entry: entry.clone(),
            kind,
            state,
            text: None,
            editing: false,
            rich: Rich::of(&entry.name),
            show_rich: true,
            cache: RichCache::default(),
        });
        if fetch && let Some(bucket) = self.bucket.clone() {
            let store = self.store.clone();
            let limit = kind.fetch_limit(entry.size).unwrap_or(0);
            let key = entry.key.clone();
            cx.spawn(async move |weak, cx: &mut AsyncApp| {
                let fetch_key = key.clone();
                let size = entry.size;
                let shown = if kind == Kind::Zip {
                    crate::db::run_db(async move {
                        store
                            .zip_entries(&bucket, &fetch_key, size)
                            .await
                            .map(|(files, cut)| Shown::Zip(files, cut))
                    })
                    .await
                } else {
                    let bytes =
                        crate::db::run_db(
                            async move { store.fetch(&bucket, &fetch_key, limit).await },
                        )
                        .await;
                    match bytes {
                        Ok(bytes) => {
                            cx.background_executor()
                                .spawn(async move { preview::decode(kind, bytes, size) })
                                .await
                        }
                        Err(e) => Err(e),
                    }
                };
                let _ = weak.update(cx, |this: &mut StoreView, cx| {
                    let Some(p) = this.preview.as_mut().filter(|p| p.entry.key == key) else {
                        return;
                    };
                    p.state = match shown {
                        Ok(shown) => PreviewState::Ready(shown),
                        Err(e) => PreviewState::Failed(e),
                    };
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_open = !self.preview_open;
        if !self.preview_open {
            self.preview = None;
            self.viewer = false;
        }
        self.sync_preview(cx);
        cx.notify();
    }

    // ---- work ----

    /// How many transfers are running.
    pub fn moving(&self) -> usize {
        let running = |j: &&Job| j.progress.is_some() && matches!(j.state, JobState::Running);
        self.jobs.iter().filter(running).count()
    }

    /// Run one piece of work on the tokio runtime, shown in the strip; the
    /// folder is listed again after anything that changes it.
    fn job<F>(
        &mut self,
        label: String,
        changes: bool,
        progress: Option<Arc<Progress>>,
        work: F,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        let id = self.next_job;
        self.next_job += 1;
        let moving = progress.is_some();
        self.jobs.push(Job {
            id,
            label,
            state: JobState::Running,
            progress,
        });
        if moving {
            self.tick(cx);
        }
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(work).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = match result {
                        Ok(done) => JobState::Done(done),
                        Err(e) => JobState::Failed(e),
                    };
                }
                if changes {
                    if !this.editing() {
                        this.preview = None;
                    }
                    this.reload(cx);
                    // (A move between panes changes the other too.)
                    if let Some(peer) = this.peer.as_ref().and_then(|p| p.upgrade()) {
                        peer.update(cx, |p, cx| p.reload(cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Redraw the progress bars while something is moving.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                let running = weak.update(cx, |this: &mut StoreView, cx| {
                    cx.notify();
                    let running = this
                        .jobs
                        .iter()
                        .any(|j| j.progress.is_some() && matches!(j.state, JobState::Running));
                    this.ticking = running;
                    running
                });
                if !running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn choose_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| this.upload(paths, cx));
            }
        })
        .detach();
    }

    /// Into the Downloads folder, never over a file that is there.
    fn download(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        self.download_into(entries, None, cx);
    }

    /// Into `dir` (or Downloads), never over a file that is there.
    fn download_into(&mut self, entries: Vec<Entry>, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        for entry in entries {
            let (store, bucket, dir) = (self.store.clone(), bucket.clone(), dir.clone());
            let name = name_of(&entry.key).to_string();
            let label = format!("Download {name}");
            let progress = Arc::new(Progress::default());
            let moved = progress.clone();
            self.job(
                label,
                false,
                Some(progress),
                async move {
                    let to = match dir {
                        Some(dir) => free_path(dir, &name),
                        None => download_path(&name),
                    };
                    let count = store
                        .download(&bucket, &entry.key, entry.size, &to, &moved)
                        .await?;
                    Ok(match count {
                        1 => format!("saved to {}", to.display()),
                        n => format!("{n} files saved to {}", to.display()),
                    })
                },
                cx,
            );
        }
    }

    /// Download to a temporary folder and open with the file's app.
    fn open_in_app(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let store = self.store.clone();
        let name = name_of(&entry.key).to_string();
        let dir = std::env::temp_dir().join("thumbi-s3");
        let to = {
            let _ = std::fs::create_dir_all(&dir);
            free_path(dir, &name)
        };
        let progress = Arc::new(Progress::default());
        let moved = progress.clone();
        let id = self.next_job;
        let opened = to.clone();
        self.job(
            format!("Open {name}"),
            false,
            Some(progress),
            async move {
                store
                    .download(&bucket, &entry.key, entry.size, &to, &moved)
                    .await?;
                Ok("opened".to_string())
            },
            cx,
        );
        // Open it once the download is done.
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let state = weak.update(cx, |this: &mut StoreView, _| {
                    this.jobs
                        .iter()
                        .find(|j| j.id == id)
                        .map(|j| match j.state {
                            JobState::Running => 0,
                            JobState::Done(_) => 1,
                            JobState::Failed(_) => 2,
                        })
                });
                match state {
                    Ok(Some(0)) => continue,
                    Ok(Some(1)) => {
                        cx.update(|cx| cx.open_with_system(&opened));
                        break;
                    }
                    _ => break,
                }
            }
        })
        .detach();
    }

    fn copy_link(&mut self, entry: Entry, seconds: u32, span: &str, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let span = span.to_string();
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let key = entry.key.clone();
            let link =
                crate::db::run_db(async move { store.link(&bucket, &key, seconds).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let id = this.next_job;
                this.next_job += 1;
                let state = match link {
                    Ok(link) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(link));
                        JobState::Done(format!("copied; it works {span}"))
                    }
                    Err(e) => JobState::Failed(e),
                };
                this.jobs.push(Job {
                    id,
                    label: format!("Link to {}", name_of(&entry.key)),
                    state,
                    progress: None,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_path(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        let bucket = self.bucket.clone().unwrap_or_default();
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "s3://{bucket}/{}",
            entry.key
        )));
    }

    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.focus_name = matches!(
            ask,
            Ask::NewFolder
                | Ask::Rename(_)
                | Ask::NewBucket
                | Ask::NewFile
                | Ask::LinkFor(_)
                | Ask::UploadLink(_)
        );
        self.fill_name = match &ask {
            Ask::Rename(entry) => Some(name_of(&entry.key).to_string()),
            Ask::NewFolder | Ask::NewBucket => Some(String::new()),
            Ask::NewFile => Some("untitled.txt".into()),
            Ask::LinkFor(_) => Some("3d".into()),
            Ask::UploadLink(_) => Some(String::new()),
            Ask::Delete(_) | Ask::DeleteBucket(_) | Ask::Conflict(_) => None,
        };
        self.ask = Some(ask);
        cx.notify();
    }

    /// The bar's question was answered with yes.
    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = |this: &Self, cx: &App| {
            this.name_input
                .as_ref()
                .map(|i| i.read(cx).value().trim().trim_matches('/').to_string())
                .unwrap_or_default()
        };
        // (The bucket questions need no bucket open.)
        match self.ask.take() {
            Some(Ask::NewBucket) => {
                let name = typed(self, cx).to_lowercase();
                if let Err(e) = super::bucket_name_ok(&name) {
                    self.error = Some(e);
                    self.ask = Some(Ask::NewBucket);
                    cx.notify();
                    return;
                }
                self.error = None;
                self.bucket_job(format!("New bucket {name}"), name.clone(), true, cx);
                self.focus.focus(window, cx);
                return;
            }
            Some(Ask::DeleteBucket(name)) => {
                self.bucket_job(format!("Delete bucket {name}"), name, false, cx);
                self.focus.focus(window, cx);
                return;
            }
            other => self.ask = other,
        }
        let (Some(ask), Some(bucket)) = (self.ask.take(), self.bucket.clone()) else {
            return;
        };
        match ask {
            Ask::NewBucket | Ask::DeleteBucket(_) => {}
            // (Answered by its own buttons.)
            Ask::Conflict(items) => self.ask = Some(Ask::Conflict(items)),
            Ask::LinkFor(entry) => {
                let typed = typed(self, cx);
                match super::share::parse_duration(&typed) {
                    Ok(seconds) => {
                        self.error = None;
                        let span = format!("for {}", super::share::duration_text(seconds));
                        self.copy_link(entry, seconds, &span, cx);
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.ask = Some(Ask::LinkFor(entry));
                        cx.notify();
                        return;
                    }
                }
            }
            Ask::UploadLink(seconds) => {
                let name = typed(self, cx);
                if name.is_empty() || name.contains('/') {
                    self.error = Some("Name the file to come: no slashes.".to_string());
                    self.ask = Some(Ask::UploadLink(seconds));
                    cx.notify();
                    return;
                }
                self.error = None;
                let key = format!("{}{name}", self.prefix);
                self.copy_upload_link(key, seconds, cx);
            }
            Ask::NewFile => {
                let name = typed(self, cx);
                if name.is_empty() || name.contains('/') {
                    self.error = Some("A file name has no slashes.".to_string());
                    self.ask = Some(Ask::NewFile);
                    cx.notify();
                    return;
                }
                self.error = None;
                self.new_file(name, cx);
            }
            Ask::NewFolder => {
                let name = typed(self, cx);
                if name.is_empty() || name.contains('/') {
                    self.error = Some("A folder name has no slashes.".to_string());
                    self.ask = Some(Ask::NewFolder);
                    cx.notify();
                    return;
                }
                let key = format!("{}{name}/", self.prefix);
                let store = self.store.clone();
                self.job(
                    format!("New folder {name}"),
                    true,
                    None,
                    async move {
                        store.make_folder(&bucket, &key).await?;
                        Ok("created".to_string())
                    },
                    cx,
                );
            }
            Ask::Rename(entry) => {
                let name = typed(self, cx);
                if name.is_empty() || name.contains('/') {
                    self.error = Some("A name has no slashes.".to_string());
                    self.ask = Some(Ask::Rename(entry));
                    cx.notify();
                    return;
                }
                self.error = None;
                self.rename_entry(entry, name, cx);
            }
            Ask::Delete(keys) => {
                let label = match keys.as_slice() {
                    [one] => format!("Delete {}", name_of(one)),
                    many => format!("Delete {} items", many.len()),
                };
                let store = self.store.clone();
                self.job(
                    label,
                    true,
                    None,
                    async move {
                        let count = store.delete_many(&bucket, &keys).await?;
                        Ok(match count {
                            1 => "deleted".to_string(),
                            n => format!("{n} objects deleted"),
                        })
                    },
                    cx,
                );
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    // ---- buckets ----

    /// Make (`create`) or delete a bucket, shown in the strip; the list of
    /// buckets is read again after, and a new one is opened.
    fn bucket_job(&mut self, label: String, name: String, create: bool, cx: &mut Context<Self>) {
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            label,
            state: JobState::Running,
            progress: None,
        });
        cx.notify();
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let bucket = name.clone();
            let done = crate::db::run_db(async move {
                if create {
                    store.create_bucket(&bucket).await?;
                } else {
                    store.delete_bucket(&bucket).await?;
                }
                // (A key that may not list them all keeps the old list.)
                Ok::<_, String>(store.bucket_names().await.ok())
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let state = match done {
                    Ok(listed) => {
                        match listed {
                            Some(names) => this.buckets = names,
                            None if create => this.buckets.push(name.clone()),
                            None => this.buckets.retain(|b| *b != name),
                        }
                        if create {
                            this.pick_bucket(name.clone(), cx);
                            JobState::Done("created".into())
                        } else {
                            if this.bucket.as_deref() == Some(name.as_str()) {
                                this.bucket = None;
                                this.history.clear();
                                this.open(String::new(), cx);
                            }
                            JobState::Done("deleted".into())
                        }
                    }
                    Err(e) => JobState::Failed(e),
                };
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = state;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The name of the saved connection that opens `bucket`: this one,
    /// when that is the bucket it opens.
    fn bucket_connection_name(&self, bucket: &str) -> String {
        if self.conn.s3.as_ref().is_some_and(|p| p.bucket == bucket) {
            return self.conn.name.clone();
        }
        let base = self
            .conn
            .name
            .rsplit_once(" · ")
            .filter(|(_, tail)| self.conn.s3.as_ref().is_some_and(|p| p.bucket == *tail))
            .map_or(self.conn.name.as_str(), |(head, _)| head);
        format!("{base} · {bucket}")
    }

    /// The id of the saved connection that opens `bucket`, if there is one:
    /// this one, or a copy saved for it before (by its name).
    fn bucket_connection_id(&self, bucket: &str) -> Option<String> {
        if self.conn.s3.as_ref().is_some_and(|p| p.bucket == bucket) {
            return Some(self.conn.id.clone());
        }
        let name = self.bucket_connection_name(bucket);
        crate::db::load_connections()
            .into_iter()
            .find(|c| c.engine == crate::engine::Engine::S3 && c.name == name)
            .map(|c| c.id)
    }

    /// Save a copy of this connection that opens `bucket` (its secret
    /// copied in the Keychain). Returns its id.
    fn save_bucket_connection(&mut self, bucket: &str, cx: &mut Context<Self>) -> Option<String> {
        let name = self.bucket_connection_name(bucket);
        let existing = self.bucket_connection_id(bucket);
        let exists = existing.is_some();
        let new_id = existing.unwrap_or_else(crate::db::new_connection_id);
        let result = if exists {
            Ok(())
        } else {
            let mut conn = self.conn.clone();
            // A connection of its own: its own id and Keychain item.
            conn.id = new_id.clone();
            conn.keychain_name = None;
            conn.name = name.clone();
            conn.database = bucket.to_string();
            if let Some(profile) = conn.s3.as_mut() {
                profile.bucket = bucket.to_string();
            }
            conn.last_used = None;
            let secret = crate::db::load_password(&self.conn.id).unwrap_or_default();
            crate::db::save_password(&conn.id, &secret).and_then(|_| {
                crate::db::upsert_connection(conn)
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}"))
            })
        };
        let id = self.next_job;
        self.next_job += 1;
        let (state, saved) = match result {
            Ok(()) => {
                crate::windows::reload_connections(cx);
                let what = if exists { "saved already" } else { "saved" };
                (JobState::Done(what.into()), Some(new_id))
            }
            Err(e) => (JobState::Failed(e), None),
        };
        self.jobs.push(Job {
            id,
            label: format!("Connection “{name}”"),
            state,
            progress: None,
        });
        cx.notify();
        saved
    }

    /// Save the bucket's connection (when it isn't) and put it in a
    /// workspace.
    fn add_bucket_to_workspace(
        &mut self,
        bucket: &str,
        workspace: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.save_bucket_connection(bucket, cx) else {
            return;
        };
        // (After every window has read the connection just saved.)
        let (app, workspace_name) = (app_of(window, cx), workspace.to_string());
        cx.defer(move |cx| {
            with_app(app, cx, |app, cx| {
                app.add_to_workspace(&workspace_name, &id, cx)
            })
        });
        if let Some(job) = self.jobs.last_mut() {
            job.state = JobState::Done(format!("in the workspace “{workspace}”"));
        }
        cx.notify();
    }

    // ---- drawing ----

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let drop_on = t.primary.opacity(0.18);
        let chrome = crate::theme::chrome(cx);
        let this = cx.entity();
        let buckets = self.buckets.clone();
        let current = self.bucket.clone();
        let no_bucket = self.bucket.is_none();
        let bucket_button = Button::new("s3-bucket")
            .small()
            .icon(Icon::new(IconName::HardDrive).size(px(13.)))
            .label(
                self.bucket
                    .as_deref()
                    .unwrap_or("Choose a bucket")
                    .to_string(),
            )
            .dropdown_caret(true)
            .tooltip("Bucket")
            .dropdown_menu(move |menu, window, cx| {
                let mut menu = menu.scrollable(true).max_h(px(420.));
                for name in &buckets {
                    let (this, name) = (this.clone(), name.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(current.as_deref() == Some(name.as_str()))
                            .on_click(move |_, _, cx| {
                                this.update(cx, |view, cx| view.pick_bucket(name.clone(), cx));
                            }),
                    );
                }
                menu = menu
                    .separator()
                    .item(PopupMenuItem::new("New Bucket…").on_click({
                        let this = this.clone();
                        move |_, _, cx| this.update(cx, |view, cx| view.ask(Ask::NewBucket, cx))
                    }));
                let Some(bucket) = current.clone() else {
                    return menu;
                };
                menu = menu.item(crate::theme::danger_item(
                    format!("Delete Bucket “{bucket}”…"),
                    {
                        let (this, bucket) = (this.clone(), bucket.clone());
                        move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.ask(Ask::DeleteBucket(bucket.clone()), cx)
                            })
                        }
                    },
                ));
                {
                    let this = this.clone();
                    menu = menu.submenu("Copy As (This Folder)", window, cx, move |m, _, cx| {
                        this.update(cx, |view, cx| view.copy_as_menu(m, None, cx))
                    });
                }
                menu = menu.item(PopupMenuItem::new("Bucket Settings…").on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |view, cx| view.open_settings(cx))
                }));
                menu = menu.item(PopupMenuItem::new("Bucket Stats").on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |view, cx| view.start_usage(String::new(), cx))
                }));
                menu = menu.separator().item(
                    PopupMenuItem::new(format!("Save as Connection for “{bucket}”")).on_click({
                        let (this, bucket) = (this.clone(), bucket.clone());
                        move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.save_bucket_connection(&bucket, cx);
                            })
                        }
                    }),
                );
                // (Read when the menu opens. Its id: "" when it isn't saved
                // yet, so no workspace holds it.)
                let bucket_conn = this
                    .read(cx)
                    .bucket_connection_id(&bucket)
                    .unwrap_or_default();
                let workspaces = app_of(window, cx)
                    .map(|app| app.read(cx).workspaces_with(&bucket_conn))
                    .unwrap_or_default();
                if workspaces.is_empty() {
                    return menu;
                }
                let (this, workspaces) = (this.clone(), workspaces.clone());
                menu.submenu(
                    format!("Add “{bucket}” to Workspace"),
                    window,
                    cx,
                    move |mut sub, _, _| {
                        for (workspace, has) in &workspaces {
                            let (this, bucket, workspace) =
                                (this.clone(), bucket.clone(), workspace.clone());
                            sub = sub.item(
                                PopupMenuItem::new(workspace.clone())
                                    .checked(*has)
                                    .disabled(*has)
                                    .on_click(move |_, window, cx| {
                                        this.update(cx, |view, cx| {
                                            view.add_bucket_to_workspace(
                                                &bucket, &workspace, window, cx,
                                            )
                                        });
                                    }),
                            );
                        }
                        sub
                    },
                )
            });
        // Breadcrumbs: the bucket's top, then each folder down to here.
        let mut crumbs = div()
            .id("s3-crumbs")
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .flex()
            .items_center()
            .gap_0p5()
            .px_1()
            .rounded_md()
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .text_sm()
            .cursor_text()
            .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                // A click on the free space types a path.
                if ev.click_count() >= 1 {
                    this.edit_path = true;
                    this.focus_path = true;
                    cx.notify();
                }
            }));
        let crumb = |id: usize, text: String, to: String, last: bool, cx: &mut Context<Self>| {
            div()
                .id(("s3-crumb", id))
                .flex_none()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .text_color(if last { fg } else { muted })
                .when(last, |d| d.font_weight(FontWeight::MEDIUM))
                .hover(|d| d.bg(fg.opacity(0.06)).text_color(fg))
                .cursor_pointer()
                .child(text)
                .drag_over::<DragRows>(move |style, _, _, _| style.bg(drop_on))
                .on_drop(cx.listener({
                    let to = to.clone();
                    move |this, drag: &DragRows, _, cx| {
                        cx.stop_propagation();
                        this.drop_rows(drag, &to, cx)
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if this.prefix != to || this.search.is_some() {
                        this.go(to.clone(), cx);
                    }
                }))
        };
        let parts: Vec<&str> = self.prefix.split('/').filter(|p| !p.is_empty()).collect();
        crumbs = crumbs.child(crumb(
            0,
            self.bucket.clone().unwrap_or_else(|| "—".into()),
            String::new(),
            parts.is_empty(),
            cx,
        ));
        let mut to = String::new();
        for (i, part) in parts.iter().enumerate() {
            to.push_str(part);
            to.push('/');
            crumbs = crumbs
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(12.))
                        .text_color(muted)
                        .flex_none(),
                )
                .child(crumb(
                    i + 1,
                    part.to_string(),
                    to.clone(),
                    i + 1 == parts.len(),
                    cx,
                ));
        }
        let path = if self.edit_path {
            self.path_input
                .as_ref()
                .map(|input| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small().disabled(no_bucket))
                        .into_any_element()
                })
                .unwrap_or_else(|| crumbs.into_any_element())
        } else {
            crumbs.into_any_element()
        };
        div()
            .h(px(crate::settings::bar_h() + 8.))
            .flex_none()
            .flex()
            .items_center()
            .gap_1p5()
            .px_3()
            .bg(chrome)
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("s3-back")
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft).size(px(13.)))
                    .label("Back")
                    .disabled(!self.can_go_back())
                    .tooltip("Back (⌘[)")
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(bucket_button)
            .child(self.render_places(cx))
            .child(path)
            .child(self.render_filters(cx))
            .children(self.search_input.as_ref().map(|input| {
                div().w(px(280.)).flex_none().child(
                    Input::new(input)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).size(px(13.)).text_color(muted))
                        .disabled(no_bucket),
                )
            }))
            .child(
                crate::ui::icon_button("s3-reload", IconName::RefreshCw, "Reload")
                    .disabled(no_bucket)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.search.is_some() {
                            this.start_search(cx);
                        } else {
                            this.reload(cx);
                        }
                    })),
            )
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let border = t.border;
        let picked = self.picked();
        let none = picked.is_empty();
        let one_file = (picked.len() == 1 && !picked[0].is_dir).then(|| picked[0].clone());
        let one = (picked.len() == 1).then(|| picked[0].clone());
        let no_bucket = self.bucket.is_none();
        let for_download = picked.clone();
        let for_delete: Vec<String> = picked.iter().map(|e| e.key.clone()).collect();
        let this = cx.entity();
        let link_file = one_file.clone();
        let sep = || div().w(px(1.)).h(px(16.)).mx_1().bg(border).flex_none();
        div()
            .h(px(crate::settings::bar_h() + 4.))
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("s3-new-folder")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::FolderPlus).size(px(13.)))
                    .label("New Folder")
                    .disabled(no_bucket || self.search.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.ask(Ask::NewFolder, cx))),
            )
            .child(
                Button::new("s3-new-file")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::FilePlus).size(px(13.)))
                    .label("New File")
                    .disabled(no_bucket || self.search.is_some())
                    .tooltip("New Text File")
                    .on_click(cx.listener(|this, _, _, cx| this.ask(Ask::NewFile, cx))),
            )
            .child(
                Button::new("s3-upload")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Upload).size(px(13.)))
                    .label("Upload…")
                    .disabled(no_bucket || self.search.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.choose_upload(window, cx))),
            )
            .child(
                Button::new("s3-upload-link")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Share2).size(px(13.)))
                    .dropdown_caret(true)
                    .disabled(no_bucket || self.search.is_some())
                    .tooltip("A Link Someone Can Upload With")
                    .dropdown_menu({
                        let this = cx.entity();
                        move |menu, _, _| {
                            let mut menu = menu.label("Upload link, to this folder");
                            for (span, seconds) in LINKS {
                                let this = this.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("Working {span}…")).on_click(
                                        move |_, _, cx| {
                                            this.update(cx, |view, cx| {
                                                view.ask(Ask::UploadLink(seconds), cx)
                                            })
                                        },
                                    ),
                                );
                            }
                            menu
                        }
                    }),
            )
            .child(
                Button::new("s3-sync")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::FolderSync).size(px(13.)))
                    .label("Sync…")
                    .disabled(no_bucket || self.search.is_some())
                    .tooltip("Compare a Folder on This Mac with This One")
                    .on_click(cx.listener(|this, _, window, cx| this.choose_sync(window, cx))),
            )
            .child(sep())
            .child(
                Button::new("s3-open")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::ExternalLink).size(px(13.)))
                    .label("Open")
                    .disabled(one_file.is_none())
                    .tooltip("Open in Its App")
                    .on_click(cx.listener({
                        let file = one_file.clone();
                        move |this, _, _, cx| {
                            if let Some(entry) = file.clone() {
                                this.open_in_app(entry, cx);
                            }
                        }
                    })),
            )
            .child(
                Button::new("s3-download")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Download).size(px(13.)))
                    .label("Download")
                    .disabled(none)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.download(for_download.clone(), cx)),
                    ),
            )
            .child(
                Button::new("s3-link")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Link).size(px(13.)))
                    .label("Copy Link")
                    .dropdown_caret(true)
                    .disabled(one_file.is_none())
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu;
                        for (span, seconds) in LINKS {
                            let (this, file) = (this.clone(), link_file.clone());
                            menu = menu.item(PopupMenuItem::new(format!("Link {span}")).on_click(
                                move |_, _, cx| {
                                    if let Some(entry) = file.clone() {
                                        this.update(cx, |view, cx| {
                                            view.copy_link(entry, seconds, span, cx)
                                        });
                                    }
                                },
                            ));
                        }
                        menu
                    }),
            )
            .child(
                Button::new("s3-rename")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Pencil).size(px(13.)))
                    .label("Rename")
                    .disabled(one.is_none())
                    .on_click(cx.listener({
                        let file = one.clone();
                        move |this, _, _, cx| {
                            if let Some(entry) = file.clone() {
                                this.ask(Ask::Rename(entry), cx);
                            }
                        }
                    })),
            )
            .child(
                Button::new("s3-delete")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Trash).size(px(13.)))
                    .label("Delete")
                    .disabled(none)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ask(Ask::Delete(for_delete.clone()), cx)
                    })),
            )
            .child(div().flex_1())
            .child(self.render_split_button(cx))
            .child(
                Button::new("s3-grid")
                    .small()
                    .ghost()
                    .icon(
                        Icon::new(if self.grid {
                            IconName::List
                        } else {
                            IconName::LayoutGrid
                        })
                        .size(px(13.)),
                    )
                    .label(if self.grid { "List" } else { "Grid" })
                    .disabled(no_bucket)
                    .tooltip(if self.grid {
                        "Show as a List"
                    } else {
                        "Show as Thumbnails"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_grid(cx))),
            )
            .child(
                Button::new("s3-preview")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::PanelRight).size(px(13.)))
                    .label("Preview")
                    .selected(self.preview_open)
                    .tooltip("Show or Hide the Preview")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx))),
            )
    }

    fn render_ask(&self, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, border, red) = (t.foreground, t.border, t.red);
        let bar = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(border)
                .text_sm()
                .text_color(fg)
        };
        let cancel = |cx: &mut Context<Self>| {
            Button::new("s3-ask-cancel")
                .label("Cancel")
                .cancel()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.ask = None;
                    cx.notify();
                }))
        };
        let name_bar = |label: String, ok: &'static str, cx: &mut Context<Self>| {
            bar()
                .child(label)
                .children(self.name_input.as_ref().map(|input| {
                    div()
                        .w(px(320.))
                        .flex_none()
                        .child(Input::new(input).small())
                }))
                .child(div().flex_1())
                .child(cancel(cx))
                .child(
                    Button::new("s3-ask-ok")
                        .small()
                        .primary()
                        .label(ok)
                        .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
                )
                .into_any_element()
        };
        match ask {
            Ask::NewFolder => name_bar("New folder".into(), "Create", cx),
            Ask::NewFile => name_bar("New text file".into(), "Create", cx),
            Ask::LinkFor(entry) => name_bar(
                format!(
                    "Link to “{}” for (90m, 12h, 3d; a week at most)",
                    name_of(&entry.key)
                ),
                "Copy Link",
                cx,
            ),
            Ask::UploadLink(seconds) => name_bar(
                format!(
                    "Upload link for {}: the file's name",
                    super::share::duration_text(*seconds)
                ),
                "Copy Link",
                cx,
            ),
            Ask::Conflict(items) => {
                let what = match items.as_slice() {
                    [one] => format!("“{}” is here already.", name_of(&one.key)),
                    many => {
                        let names: Vec<&str> =
                            many.iter().take(3).map(|i| name_of(&i.key)).collect();
                        let more = many.len().saturating_sub(3);
                        format!(
                            "{} items are here already: {}{}",
                            many.len(),
                            names.join(", "),
                            if more > 0 {
                                format!(" and {more} more")
                            } else {
                                String::new()
                            }
                        )
                    }
                };
                let all = if items.len() > 1 { " All" } else { "" };
                let choice =
                    |id: &'static str, label: String, choice: Choice, cx: &mut Context<Self>| {
                        Button::new(id)
                            .small()
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| this.resolve(choice, cx)))
                    };
                bar()
                    .bg(t.warning.opacity(0.12))
                    .child(div().flex_1().min_w_0().truncate().child(what))
                    .child(choice("s3-skip", format!("Skip{all}"), Choice::Skip, cx))
                    .child(choice(
                        "s3-keep",
                        format!("Keep Both{}", if all.is_empty() { "" } else { " for All" }),
                        Choice::KeepBoth,
                        cx,
                    ))
                    .child(
                        choice("s3-replace", format!("Replace{all}"), Choice::Replace, cx)
                            .primary(),
                    )
                    .into_any_element()
            }
            Ask::NewBucket => name_bar("New bucket".into(), "Create Bucket", cx),
            Ask::DeleteBucket(name) => bar()
                .bg(red.opacity(0.1))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Delete the bucket “{name}”? It must be empty.")),
                )
                .child(cancel(cx))
                .child(
                    Button::new("s3-ask-ok")
                        .small()
                        .danger()
                        .label("Delete Bucket")
                        .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
                )
                .into_any_element(),
            Ask::Rename(entry) => {
                name_bar(format!("Rename “{}” to", name_of(&entry.key)), "Rename", cx)
            }
            Ask::Delete(keys) => {
                let folders = keys.iter().filter(|k| k.ends_with('/')).count();
                let what = match (keys.len(), folders) {
                    (1, 0) => format!("Delete “{}”?", name_of(&keys[0])),
                    (1, _) => format!(
                        "Delete the folder “{}” and everything in it?",
                        name_of(&keys[0])
                    ),
                    (n, 0) => format!("Delete {n} files?"),
                    (n, _) => format!("Delete {n} items and everything in their folders?"),
                };
                bar()
                    .bg(red.opacity(0.1))
                    .child(div().flex_1().min_w_0().truncate().child(what))
                    .child("This cannot be undone.")
                    .child(cancel(cx))
                    .child(
                        Button::new("s3-ask-ok")
                            .small()
                            .danger()
                            .label("Delete")
                            .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
                    )
                    .into_any_element()
            }
        }
    }

    fn row_menu(&self, ix: usize, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let Some(entry) = self.rows.get(ix).cloned() else {
            return menu;
        };
        let this = cx.entity();
        let for_act = entry.clone();
        let act = move |f: fn(&mut StoreView, Entry, &mut Context<StoreView>)| {
            let (this, entry) = (this.clone(), for_act.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |view, cx| f(view, entry.clone(), cx));
            }
        };
        let mut menu = menu.item(
            PopupMenuItem::new(if entry.is_dir { "Open" } else { "Preview" }).on_click(act(
                |view, entry, cx| {
                    if let Some(ix) = view.rows.iter().position(|e| e.key == entry.key) {
                        view.select(ix, cx);
                        view.open_row(ix, cx);
                    }
                },
            )),
        );
        menu = menu.item(
            PopupMenuItem::new(if entry.is_dir {
                "Calculate Size"
            } else {
                "Get Info"
            })
            .on_click(act(|view, entry, cx| {
                if let Some(ix) = view.rows.iter().position(|e| e.key == entry.key) {
                    view.select(ix, cx);
                }
                view.set_info_pane(true, cx);
                if entry.is_dir {
                    view.start_usage(entry.key, cx);
                }
            })),
        );
        if !entry.is_dir {
            menu = menu.item(PopupMenuItem::new("Show Versions").on_click(act(
                |view, entry, cx| {
                    if let Some(ix) = view.rows.iter().position(|e| e.key == entry.key) {
                        view.select(ix, cx);
                    }
                    view.set_info_pane(true, cx);
                    view.load_versions(entry.key, None, cx);
                },
            )));
            menu = menu
                .item(
                    PopupMenuItem::new("Open in Its App")
                        .on_click(act(|view, entry, cx| view.open_in_app(entry, cx))),
                )
                .separator();
            for (span, seconds) in LINKS {
                let (this, entry) = (cx.entity(), entry.clone());
                menu = menu.item(PopupMenuItem::new(format!("Copy Link {span}")).on_click(
                    move |_, _, cx| {
                        this.update(cx, |view, cx| {
                            view.copy_link(entry.clone(), seconds, span, cx)
                        });
                    },
                ));
            }
            menu = menu.item(
                PopupMenuItem::new("Copy Link for…")
                    .on_click(act(|view, entry, cx| view.ask(Ask::LinkFor(entry), cx))),
            );
        }
        if self.search.is_some() && !entry.is_dir {
            menu = menu.item(PopupMenuItem::new("Show in Folder").on_click(act(
                |view, entry, cx| {
                    let folder = parent(&entry.key);
                    view.go(folder, cx);
                },
            )));
        }
        if !entry.is_dir
            && preview::kind_of(&entry.name).viewable()
            && matches!(preview::kind_of(&entry.name), Kind::Text(_))
            && entry.size <= preview::TEXT_MAX
        {
            let this = cx.entity();
            let key = entry.key.clone();
            menu = menu.item(PopupMenuItem::new("Edit").on_click(move |_, window, cx| {
                this.update(cx, |view, cx| {
                    let open = view.preview.as_ref().is_some_and(|p| p.entry.key == key);
                    if open && view.can_edit() {
                        view.begin_edit(window, cx);
                    } else {
                        // When the preview is ready.
                        view.edit_next = Some(key.clone());
                        view.preview_open = true;
                        view.sync_preview(cx);
                    }
                })
            }));
        }
        let many = self.selected.len().max(1);
        let what = |verb: &str| match many {
            1 => verb.to_string(),
            n => format!("{verb} {n} Items"),
        };
        let has_clip = self.clip.is_some() && self.search.is_none();
        menu = menu
            .separator()
            .item(
                PopupMenuItem::new(what("Cut"))
                    .on_click(act(|view, _, cx| view.clip_selection(true, cx))),
            )
            .item(
                PopupMenuItem::new(what("Copy"))
                    .on_click(act(|view, _, cx| view.clip_selection(false, cx))),
            )
            .item(
                PopupMenuItem::new("Paste")
                    .disabled(!has_clip)
                    .on_click(act(|view, _, cx| view.paste(cx))),
            )
            .item(
                PopupMenuItem::new("Copy Path")
                    .on_click(act(|view, entry, cx| view.copy_path(&entry, cx))),
            )
            .separator()
            .item(
                PopupMenuItem::new(what("Download")).on_click(act(|view, _, cx| {
                    let picked = view.picked();
                    view.download(picked, cx)
                })),
            )
            .item(PopupMenuItem::new("Download To…").on_click({
                let this = cx.entity();
                move |_, window, cx| {
                    this.update(cx, |view, cx| {
                        let picked = view.picked();
                        view.download_to(picked, window, cx)
                    })
                }
            }));
        if many == 1 {
            menu = menu.item(
                PopupMenuItem::new("Rename…")
                    .on_click(act(|view, entry, cx| view.ask(Ask::Rename(entry), cx))),
            );
        }
        menu
    }

    /// The end of a row's menu: Delete.
    fn row_menu_end(&self, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let many = self.selected.len().max(1);
        let this = cx.entity();
        menu.separator().item(
            PopupMenuItem::new(match many {
                1 => "Delete…".to_string(),
                n => format!("Delete {n} Items…"),
            })
            .on_click(move |_, _, cx| {
                this.update(cx, |view, cx| {
                    let keys: Vec<String> = view.picked().into_iter().map(|e| e.key).collect();
                    view.ask(Ask::Delete(keys), cx)
                })
            }),
        )
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, active, accent) = (
            t.foreground,
            t.muted_foreground,
            t.tokens.table_active,
            t.accent,
        );
        let Some(entry) = self.rows.get(ix) else {
            return div().h(px(crate::settings::row_h())).into_any_element();
        };
        let on = self.selected.contains(&ix);
        let icon = if entry.is_dir {
            IconName::Folder
        } else {
            preview::kind_of(&entry.name).icon()
        };
        let this = cx.entity();
        let row = div()
            .id(("s3-row", ix))
            .h(px(crate::settings::row_h()))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .text_sm()
            .when(self.is_cut(&entry.key), |d| d.opacity(0.45));
        let row = self.draggable(row, ix, cx);
        row.when(on, |d| d.bg(active))
            .when(!on, |d| d.hover(|d| d.bg(fg.opacity(0.04))))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_row(ix, ev, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    if !this.selected.contains(&ix) {
                        this.select(ix, cx);
                    }
                }),
            )
            .context_menu(move |menu, window, cx| full_row_menu(&this, ix, menu, window, cx))
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .flex_none()
                    .text_color(if entry.is_dir { accent } else { muted }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(fg)
                    .when(entry.is_dir, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .w(px(90.))
                    .flex_none()
                    .text_right()
                    .text_color(muted)
                    .child(if entry.is_dir {
                        "—".to_string()
                    } else {
                        crate::server::files::size_text(entry.size)
                    }),
            )
            .child(
                div()
                    .w(px(140.))
                    .flex_none()
                    .text_color(muted)
                    .child(when(&entry.modified)),
            )
            .into_any_element()
    }

    /// Row `ix` (in the list or the grid) can be dragged, and a folder's
    /// takes what is dropped on it.
    fn draggable(&self, el: Stateful<Div>, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let drop_on = cx.theme().primary.opacity(0.18);
        let folder = self
            .rows
            .get(ix)
            .filter(|e| e.is_dir)
            .map(|e| e.key.clone());
        let el = match self.drag_rows(ix) {
            Some(drag) => el.on_drag(drag, |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            }),
            None => el,
        };
        match folder {
            Some(folder) => el
                .drag_over::<DragRows>(move |style, _, _, _| style.bg(drop_on))
                .on_drop(cx.listener(move |this, drag: &DragRows, _, cx| {
                    cx.stop_propagation();
                    this.drop_rows(drag, &folder, cx);
                })),
            None => el,
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let (by, up) = self.sort;
        let head = |id: &'static str, text: &'static str, me: SortBy, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .text_caption()
                .text_color(if by == me { fg } else { muted })
                .hover(|d| d.text_color(fg))
                .child(text)
                .when(by == me, |d| {
                    d.child(
                        Icon::new(if up {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(11.)),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_sort(me, cx)))
        };
        div()
            .h(px(24.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(border)
            .child(div().w(px(15.)).flex_none())
            .child(
                div()
                    .flex_1()
                    .child(head("s3-sort-name", "Name", SortBy::Name, cx)),
            )
            .child(
                div()
                    .w(px(90.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(head("s3-sort-size", "Size", SortBy::Size, cx)),
            )
            .child(div().w(px(140.)).flex_none().child(head(
                "s3-sort-date",
                "Modified",
                SortBy::Modified,
                cx,
            )))
    }

    fn render_preview(&self, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, chrome) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            crate::theme::chrome(cx),
        );
        let Some(p) = &self.preview else {
            let picked = self.selected.len();
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Icon::new(IconName::Eye).size(px(28.)).text_color(muted))
                .child(match picked {
                    0 => "Select a file to preview it.".to_string(),
                    1 => "Folders have no preview.".to_string(),
                    n => format!("{n} items selected."),
                })
                .into_any_element();
        };
        let entry = p.entry.clone();
        let name = name_of(&entry.key).to_string();
        let current = self.anchor;
        let has_prev = self.next_file(current, false).is_some();
        let has_next = self.next_file(current, true).is_some();
        let header = div()
            .flex_none()
            .h(px(crate::settings::bar_h() + 4.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .bg(chrome)
            .border_b_1()
            .border_color(border)
            .when(full, |d| {
                d.child(
                    Button::new("s3-viewer-close")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::ArrowLeft).size(px(13.)))
                        .label("Back to List")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.viewer = false;
                            cx.notify();
                        })),
                )
            })
            .child(
                Icon::new(p.kind.icon())
                    .size(px(14.))
                    .text_color(muted)
                    .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(name),
            )
            .when_some(p.rich.filter(|_| !p.editing), |d, rich| {
                let on = p.show_rich;
                d.child(
                    Button::new("s3-rich")
                        .small()
                        .ghost()
                        .label(if on { "Text" } else { rich.label() })
                        .tooltip(if on {
                            "Show the Text".to_string()
                        } else {
                            format!("Show as {}", rich.label())
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = this.preview.as_mut() {
                                p.show_rich = !p.show_rich;
                            }
                            cx.notify();
                        })),
                )
            })
            .when(matches!(p.kind, Kind::Text(_)) && !p.editing, |d| {
                let can = self.can_edit();
                d.child(
                    Button::new("s3-edit")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::Pencil).size(px(13.)))
                        .label("Edit")
                        .disabled(!can)
                        .tooltip(if can {
                            "Edit the Text (⌘E)"
                        } else {
                            "Too large to edit here"
                        })
                        .on_click(cx.listener(|this, _, window, cx| this.begin_edit(window, cx))),
                )
            })
            .when(p.editing, |d| {
                d.child(
                    Button::new("s3-discard")
                        .small()
                        .ghost()
                        .label("Discard")
                        .tooltip("Back to What Is Saved")
                        .on_click(cx.listener(|this, _, window, cx| this.discard_edit(window, cx))),
                )
                .child(
                    Button::new("s3-save")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::Save).size(px(13.)))
                        .label("Save")
                        .tooltip("Save (⌘S)")
                        .on_click(cx.listener(|this, _, window, cx| this.save_edit(window, cx))),
                )
            })
            .child(
                crate::ui::icon_button("s3-prev", IconName::ChevronLeft, "Previous File")
                    .disabled(!has_prev)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ix) = this.next_file(this.anchor, false) {
                            this.select(ix, cx);
                        }
                    })),
            )
            .child(
                crate::ui::icon_button("s3-next", IconName::ChevronRight, "Next File")
                    .disabled(!has_next)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ix) = this.next_file(this.anchor, true) {
                            this.select(ix, cx);
                        }
                    })),
            )
            .child(
                crate::ui::icon_button(
                    "s3-full",
                    if full {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    },
                    if full { "Smaller" } else { "Full Size" },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.viewer = !this.viewer;
                    cx.notify();
                })),
            )
            .child(
                crate::ui::icon_button("s3-pv-open", IconName::ExternalLink, "Open in Its App")
                    .on_click(cx.listener({
                        let entry = entry.clone();
                        move |this, _, _, cx| this.open_in_app(entry.clone(), cx)
                    })),
            )
            .child(
                crate::ui::icon_button("s3-pv-download", IconName::Download, "Download").on_click(
                    cx.listener({
                        let entry = entry.clone();
                        move |this, _, _, cx| this.download(vec![entry.clone()], cx)
                    }),
                ),
            );
        let message = |text: String, color: Hsla, cx: &mut Context<Self>| {
            let entry = entry.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_4()
                .text_sm()
                .text_color(color)
                .child(Icon::new(p.kind.icon()).size(px(40.)).text_color(muted))
                .child(div().text_center().child(text))
                .child(
                    Button::new("s3-pv-open-big")
                        .small()
                        .icon(Icon::new(IconName::ExternalLink).size(px(13.)))
                        .label("Open in Its App")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_in_app(entry.clone(), cx)),
                        ),
                )
                .into_any_element()
        };
        let mut rich = self.render_rich(cx);
        let body: AnyElement = match &p.state {
            PreviewState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("Loading preview…")
                .into_any_element(),
            PreviewState::Failed(e) => message(e.clone(), red, cx),
            PreviewState::None(why) => message(why.clone(), muted, cx),
            PreviewState::Ready(Shown::Image(image)) => div()
                .id("s3-pv-image")
                .size_full()
                .p_3()
                .flex()
                .items_center()
                .justify_center()
                .bg(fg.opacity(0.03))
                .child(
                    img(image.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            PreviewState::Ready(Shown::Pdf { pages, total }) => {
                let mut list = div()
                    .id("s3-pv-pdf")
                    .size_full()
                    .overflow_y_scroll()
                    .bg(fg.opacity(0.06))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .p_3();
                for page in pages {
                    // Size the box from the page's shape: an image left to its
                    // own height keeps its full pixel height (it is drawn at
                    // 2x) and sits in the middle of a tall grey band.
                    let size = page.size(0);
                    let ratio = size.width.0 as f32 / (size.height.0 as f32).max(1.);
                    list = list.child(
                        div()
                            .w_full()
                            .max_w(px(if full { 1000. } else { 720. }))
                            .flex_none()
                            .aspect_ratio(ratio)
                            .shadow_sm()
                            .border_1()
                            .border_color(border)
                            .bg(gpui::white())
                            .child(img(page.clone()).size_full()),
                    );
                }
                if *total > pages.len() {
                    list =
                        list.child(div().text_caption().text_color(muted).pb_2().child(format!(
                            "Showing {} of {total} pages. Open it to see the rest.",
                            pages.len()
                        )));
                }
                list.into_any_element()
            }
            PreviewState::Ready(Shown::Zip(files, cut)) => self.render_zip(files, *cut, cx),
            PreviewState::Ready(Shown::Text(..)) if rich.is_some() => {
                rich.take().unwrap_or_else(|| div().into_any_element())
            }
            PreviewState::Ready(Shown::Text(_, cut)) => match &p.text {
                Some(editor) => div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(editor).bordered(false).h_full()),
                    )
                    .when(*cut, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px_3()
                                .py_1()
                                .border_t_1()
                                .border_color(border)
                                .text_caption()
                                .text_color(muted)
                                .child("Showing the first 1 MB. Open it to see the rest."),
                        )
                    })
                    .into_any_element(),
                None => div().into_any_element(),
            },
        };
        let meta = div()
            .flex_none()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(border)
            .flex()
            .items_center()
            .gap_3()
            .text_caption()
            .text_color(muted)
            .child(crate::server::files::size_text(entry.size))
            .child(when(&entry.modified))
            .child(div().flex_1().min_w_0().truncate().child(entry.key.clone()));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .child(meta)
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, red) = (t.muted_foreground, t.border, t.red);
        let picked = self.picked();
        let bytes: u64 = picked.iter().map(|e| e.size).sum();
        // What is looked for: the name typed, the filters, or both.
        let sought = |s: &Search| {
            let f = self.filters.summary();
            match (s.needle.is_empty(), f.is_empty()) {
                (false, true) => format!("“{}”", s.needle),
                (false, false) => format!("“{}” ({f})", s.needle),
                _ => f,
            }
        };
        let mut left = match &self.search {
            Some(s) if s.running => {
                format!("Searching {} in {}/…", sought(s), self.where_(&s.prefix))
            }
            Some(s) => {
                let n = s.hits.len();
                format!(
                    "{n}{} found for {} in {}/",
                    if s.cut { "+" } else { "" },
                    sought(s),
                    self.where_(&s.prefix)
                )
            }
            None if self.filters.active() => format!(
                "{} of {} items ({}) · Return to search all folders",
                self.rows.len(),
                self.entries.len(),
                self.filters.summary()
            ),
            None if !self.filter.is_empty() => format!(
                "{} of {} items · Return to search all folders",
                self.rows.len(),
                self.entries.len()
            ),
            None => format!(
                "{} item{}{}",
                self.rows.len(),
                if self.rows.len() == 1 { "" } else { "s" },
                if self.next.is_some() {
                    " (more to load)"
                } else {
                    ""
                }
            ),
        };
        if !picked.is_empty() {
            left.push_str(&format!(" · {} selected", picked.len()));
            if bytes > 0 {
                left.push_str(&format!(" ({})", crate::server::files::size_text(bytes)));
            }
        }
        let error = self.search.as_ref().and_then(|s| s.error.clone());
        div()
            .h(px(22.))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(border)
            .text_caption()
            .text_color(muted)
            .child(div().flex_1().min_w_0().truncate().child(left))
            .children(error.map(|e| div().text_color(red).truncate().child(e)))
            .when(self.search.as_ref().is_some_and(|s| s.running), |d| {
                d.child(
                    Button::new("s3-search-stop")
                        .ghost()
                        .xsmall()
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(s) = &mut this.search {
                                s.cancel.store(true, Ordering::Relaxed);
                            }
                            cx.notify();
                        })),
                )
            })
    }

    fn where_(&self, prefix: &str) -> String {
        let bucket = self.bucket.clone().unwrap_or_default();
        format!("{bucket}/{}", prefix.trim_end_matches('/'))
            .trim_end_matches('/')
            .to_string()
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.jobs.is_empty() {
            return None;
        }
        let t = cx.theme();
        let (fg, muted, border, red, green) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.green);
        let running = self
            .jobs
            .iter()
            .any(|j| matches!(j.state, JobState::Running));
        let mut list = div()
            .id("s3-jobs")
            .flex_none()
            .max_h(px(120.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(border)
            .py_1();
        for job in self.jobs.iter().rev() {
            let id = job.id;
            let running = matches!(job.state, JobState::Running);
            let moved = job.progress.as_ref().map(|p| {
                (
                    p.done.load(Ordering::Relaxed),
                    p.total.load(Ordering::Relaxed),
                )
            });
            let (color, state) = match (&job.state, moved) {
                (JobState::Running, Some((done, total))) if total > 0 => (
                    muted,
                    format!(
                        "{} of {} · {:.0}%",
                        crate::server::files::size_text(done),
                        crate::server::files::size_text(total),
                        (done as f64 / total as f64 * 100.).min(100.)
                    ),
                ),
                (JobState::Running, _) => (muted, "working…".to_string()),
                (JobState::Done(done), _) => (green, done.clone()),
                (JobState::Failed(e), _) => (red, e.clone()),
            };
            let stop = job.progress.clone().filter(|_| running);
            list = list.child(
                div()
                    .h(px(20.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_caption()
                    .child(div().flex_none().text_color(fg).child(job.label.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .child(state),
                    )
                    .children(stop.map(|progress| {
                        crate::ui::icon_button_dense(
                            ("s3-job-stop", id),
                            IconName::CircleStop,
                            "Stop",
                        )
                        .on_click(move |_, _, _| {
                            progress.cancel.store(true, Ordering::Relaxed);
                        })
                    })),
            );
        }
        Some(
            div()
                .flex_none()
                .flex()
                .items_end()
                .child(div().flex_1().min_w_0().child(list))
                .when(!running, |d| {
                    d.child(
                        div().p_1().child(
                            Button::new("s3-jobs-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jobs.clear();
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .into_any_element(),
        )
    }
}

/// A row's right-click menu, with its Copy As submenu.
fn full_row_menu(
    this: &Entity<StoreView>,
    ix: usize,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (menu, entry) = this.update(cx, |view, cx| {
        (view.row_menu(ix, menu, cx), view.rows.get(ix).cloned())
    });
    let sub = this.clone();
    let menu = menu.submenu("Copy As", window, cx, move |m, _, cx| {
        sub.update(cx, |view, cx| view.copy_as_menu(m, entry.clone(), cx))
    });
    this.update(cx, |view, cx| view.row_menu_end(menu, cx))
}

impl Render for StoreView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        if std::mem::take(&mut self.sync_path)
            && let Some(input) = &self.path_input
        {
            let prefix = self.prefix.clone();
            input.update(cx, |s, cx| s.set_value(prefix, window, cx));
        }
        if std::mem::take(&mut self.clear_filter) {
            self.filter.clear();
            if let Some(input) = &self.search_input {
                input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            }
        }
        if let Some(name) = self.fill_name.take()
            && let Some(input) = &self.name_input
        {
            input.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        if std::mem::take(&mut self.focus_name)
            && let Some(input) = &self.name_input
        {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        if std::mem::take(&mut self.focus_path)
            && let Some(input) = &self.path_input
        {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        // A text preview needs its editor (made with the window).
        if let Some(p) = &mut self.preview
            && p.text.is_none()
            && let (PreviewState::Ready(Shown::Text(text, _)), Kind::Text(language)) =
                (&p.state, p.kind)
        {
            let text = text.clone();
            p.text = Some(cx.new(|cx| {
                let mut st = EditorState::new(window, cx)
                    .language(language)
                    .line_number(true)
                    .soft_wrap(false)
                    .default_value(text);
                st.set_readonly(true, cx);
                st
            }));
        }
        if self.edit_next.as_ref().is_some_and(|key| {
            self.preview
                .as_ref()
                .is_some_and(|p| &p.entry.key == key && p.text.is_some())
        }) {
            self.edit_next = None;
            self.begin_edit(window, cx);
        }
        self.ensure_info_inputs(window, cx);
        self.ensure_settings_inputs(window, cx);
        self.ensure_rich();
        let t = cx.theme();
        let (muted, border, red, background) = (t.muted_foreground, t.border, t.red, t.background);
        let count = self.rows.len();
        let list = uniform_list(
            "s3-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        let searching = self.search.as_ref().is_some_and(|s| s.running);
        let note = if self.bucket.is_none() {
            Some("Choose a bucket.".to_string())
        } else if count == 0 && (self.loading || searching) {
            Some(
                if searching {
                    "Searching…"
                } else {
                    "Loading…"
                }
                .to_string(),
            )
        } else if count == 0 && self.search.is_some() {
            Some("Nothing found.".to_string())
        } else if count == 0 && self.filters.active() && !self.loading {
            Some(format!(
                "Nothing here is {}. Press Return in the search field to look in every folder below.",
                self.filters.summary()
            ))
        } else if count == 0 && !self.filter.is_empty() {
            Some(format!(
                "No names here contain “{}”. Press Return to search all folders below.",
                self.filter
            ))
        } else if count == 0 && self.error.is_none() {
            Some("This folder is empty. Drop files here to upload them.".to_string())
        } else {
            None
        };
        let ask = self.ask.as_ref().map(|ask| self.render_ask(ask, cx));
        let jobs = self.render_jobs(cx);
        let more = self.next.clone().filter(|_| self.search.is_none());
        let list_pane =
            div()
                .size_full()
                .h_full()
                .flex()
                .flex_col()
                .child(self.render_header(cx))
                .child(match note {
                    Some(note) => div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .text_sm()
                        .text_center()
                        .text_color(muted)
                        .child(note)
                        .into_any_element(),
                    None if self.grid => self.render_grid(cx),
                    None => list.into_any_element(),
                })
                .children(more.map(|from| {
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .py_1()
                        .border_t_1()
                        .border_color(border)
                        .child(
                            Button::new("s3-more")
                                .small()
                                .label(if self.loading {
                                    "Loading…"
                                } else {
                                    "Load More"
                                })
                                .disabled(self.loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load(Some(from.clone()), cx)
                                })),
                        )
                }));
        let sync = self.render_settings(cx).or_else(|| self.render_sync(cx));
        let body = if let Some(sync) = sync {
            sync
        } else if self.viewer && self.preview.is_some() {
            div()
                .flex_1()
                .min_h_0()
                .child(self.render_preview(true, cx))
                .into_any_element()
        } else {
            // The line between the list and the preview pane can be dragged.
            let mut split = h_resizable("s3-preview-split")
                .with_state(&self.preview_split)
                .child(
                    resizable_panel()
                        .size_range(px(320.)..Pixels::MAX)
                        .child(list_pane),
                );
            if self.preview_open {
                let tab = |id: &'static str,
                           label: &'static str,
                           info: bool,
                           cx: &mut Context<Self>| {
                    Button::new(id)
                        .xsmall()
                        .ghost()
                        .label(label)
                        .selected(self.info_pane == info)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_info_pane(info, cx)))
                };
                let tabs = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(tab("s3-tab-preview", "Preview", false, cx))
                    .child(tab("s3-tab-info", "Info", true, cx));
                split = split.child(
                    resizable_panel()
                        .size(px(440.))
                        .size_range(px(280.)..px(1600.))
                        .flex_none()
                        .child(div().size_full().flex().flex_col().child(tabs).child(
                            div().flex_1().min_h_0().child(if self.info_pane {
                                self.render_info(cx)
                            } else {
                                self.render_preview(false, cx)
                            }),
                        )),
                );
            }
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(split)
                .into_any_element()
        };
        div()
            .id("store-view")
            .track_focus(&self.focus)
            .key_context("StoreView")
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.upload(dropped.paths().to_vec(), cx);
            }))
            // Rows from the other pane, dropped anywhere: into this folder.
            .on_drop(cx.listener(|this, drag: &DragRows, _, cx| {
                cx.stop_propagation();
                let here = this.prefix.clone();
                if this.search.is_none() {
                    this.drop_rows(drag, &here, cx);
                }
            }))
            .child(self.render_nav(cx))
            .child(self.render_actions(cx))
            .children(ask)
            .children(self.error.clone().map(|e| {
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(red)
                    .child(e)
            }))
            .child(match self.split.clone() {
                Some(pane) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(body))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .border_l_2()
                            .border_color(border)
                            .child(pane),
                    )
                    .into_any_element(),
                None => body,
            })
            .child(self.render_status(cx))
            .children(jobs)
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, SortBy, sort_rows, when};

    fn entry(name: &str, dir: bool, size: u64, modified: &str) -> Entry {
        Entry {
            name: name.into(),
            key: name.into(),
            is_dir: dir,
            size,
            modified: modified.into(),
        }
    }

    #[test]
    fn dates_drop_their_seconds() {
        assert_eq!(when("2026-01-31T10:00:59.000Z"), "2026-01-31 10:00");
        assert_eq!(when(""), "");
        assert_eq!(when("yesterday"), "yesterday");
    }

    #[test]
    fn folders_stay_first_whatever_the_sort() {
        let mut rows = vec![
            entry("b.png", false, 10, "2026-01-02"),
            entry("z", true, 0, ""),
            entry("a.pdf", false, 99, "2026-01-01"),
        ];
        sort_rows(&mut rows, SortBy::Size, false);
        let names: Vec<_> = rows.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["z", "a.pdf", "b.png"]);
        sort_rows(&mut rows, SortBy::Modified, true);
        let names: Vec<_> = rows.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["z", "a.pdf", "b.png"]);
    }
}
