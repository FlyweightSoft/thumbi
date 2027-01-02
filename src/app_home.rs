//! The home page (child module of `app`): a search over everything saved,
//! the workspaces with the one used last first, and what starts something
//! new. How it is laid out is a setting: see `launcher_view`.
//!
//! The search has the focus, so typing finds: ↑ and ↓ choose, Enter opens
//! and Escape empties it. ⌘1–⌘5 open the workspaces used last.

use crate::ui::input::{Enter, Escape, MoveDown, MoveUp};
use crate::ui::spinner::Spinner;

use super::*;
use crate::settings::Launcher;
use crate::tool_window::ToolKind;

/// The page's margin on both sides.
const MARGIN: f32 = 20.;
/// How many workspaces have a shortcut (⌘1–⌘5).
pub(super) const SHORTCUTS: usize = 5;
/// A search shows no more connections than this.
const MOST_FOUND: usize = 8;
/// The Search launcher starts with this many connections used last.
const STARTS_WITH: usize = 4;

/// Where a word is found best: at the start of a name, then in it, then
/// in what else there is to know.
fn rank(name: &str, rest: &[&str], query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.contains(query) {
        Some(1)
    } else if rest.iter().any(|r| r.to_lowercase().contains(query)) {
        Some(2)
    } else {
        None
    }
}

/// Something the search found.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Found {
    /// A workspace, by its name.
    Workspace(String),
    /// A saved connection, by its place in the list.
    Connection(usize),
}

/// What the Two Panes launcher shows on the right.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Pick {
    /// A workspace, by its id.
    Workspace(String),
    /// The connections in no workspace.
    Loose,
}

/// Where the Search launcher has the `at`th thing among its children: a
/// heading comes before the connections, and one before the workspaces.
fn search_child(at: usize, connections: usize) -> usize {
    match connections > 0 && at >= connections {
        true => at + 2,
        false => at + 1,
    }
}

/// "3 hours ago", of a time in Unix seconds.
pub(super) fn ago(at: Option<i64>) -> Option<String> {
    let at = chrono::DateTime::from_timestamp(at?, 0)?;
    Some(crate::github::ago(&at.to_rfc3339(), chrono::Utc::now()))
}

/// What the home page remembers between two frames.
#[derive(Default)]
pub(super) struct HomeState {
    /// The chosen result, and the search it is of: another search starts
    /// at its first.
    chosen: (String, usize),
    pub(super) scroll: ScrollHandle,
    /// The left pane scrolls apart from what was found beside it.
    pub(super) rail: ScrollHandle,
    /// What was clicked in the left pane.
    pub(super) pick: Option<Pick>,
    /// The open workspace is the one Two Panes shows beside the list.
    pub(super) beside: bool,
    /// The arrow keys moved it: scroll to where it is.
    pub(super) follow: std::rc::Rc<std::cell::Cell<bool>>,
    /// The group the page is narrowed to.
    pub(super) group: Option<String>,
    /// The window's size when the page was last left, to return to.
    pub(super) size: Option<Size<Pixels>>,
    /// The page's search could be typed in, in the last frame.
    searchable: bool,
}

impl ThumbiApp {
    /// An open workspace shows in place of the home page. (In Two Panes it
    /// is beside the list, but what opens from it takes the whole window.)
    pub(super) fn workspace_covers(&self) -> bool {
        let beside = crate::settings::launcher() == Launcher::Panes
            && self.env_edit.is_none()
            && self.issue.is_none()
            && self.review.is_none()
            && self.board.is_none()
            && self.pulls.is_none();
        self.collection.is_some() && !beside
    }

    /// The home page itself shows, with nothing over it.
    fn home_in_front(&self) -> bool {
        self.screen == AppScreen::Connection
            && !self.workspace_covers()
            && self.collection_edit.is_none()
            && self.ws_new.is_none()
            && self.migrate.is_none()
            && self.palette.is_none()
    }

    /// Nothing is saved or running: the page says how to begin instead.
    fn nothing_yet(&self, cx: &App) -> bool {
        self.form.saved.is_empty()
            && self.workspaces.len() == self.draft_untouched() as usize
            && self.local_count(cx) == 0
    }

    /// With nothing else to type in, what is typed on the home page is
    /// searched for.
    ///
    /// Once the page is left, or a popup covers it, the search must not keep
    /// the focus: out of sight it would swallow every shortcut, and Enter
    /// would open what it had found.
    pub(super) fn focus_home_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.conn_search.read(cx).focus_handle(cx);
        let home = self.home_in_front();
        let was = std::mem::replace(&mut self.home.searchable, home);
        if was && !home && search.is_focused(window) {
            self.focus.focus(window, cx);
        } else if home && !self.nothing_yet(cx) && self.focus.is_focused(window) {
            search.focus(window, cx);
        }
    }

    /// What is searched for on the home page.
    pub(super) fn home_query(&self, cx: &App) -> String {
        self.conn_search.read(cx).value().trim().to_lowercase()
    }

    /// What a search finds, the best first, and how many connections more
    /// there are than shown.
    fn find_at_home(&self, query: &str) -> (Vec<Found>, usize) {
        let unused = self.draft_untouched();
        let mut workspaces: Vec<(u8, String)> = self
            .workspaces
            .iter()
            .filter(|w| !(unused && self.ws_draft.as_ref().is_some_and(|(id, _)| *id == w.id)))
            .filter_map(|w| {
                let group = w.group.as_deref().unwrap_or_default();
                Some((rank(&w.name, &[group], query)?, w.name.clone()))
            })
            .collect();
        workspaces.sort_by_key(|(rank, _)| *rank);
        let mut connections: Vec<(u8, usize)> = self
            .form
            .saved
            .iter()
            .enumerate()
            .filter_map(|(ix, c)| {
                let whole = crate::workspaces::qualified_name(&self.workspaces, c);
                let tag = c.tag.map_or("", |t| t.label());
                let rest = [&whole, c.engine.label(), &c.host, &c.database, tag];
                Some((rank(&c.name, &rest, query)?, ix))
            })
            .collect();
        // (Of those found as well, the one used last.)
        connections.sort_by_key(|(rank, ix)| {
            let used = self.form.saved[*ix].last_used.unwrap_or(0);
            (*rank, std::cmp::Reverse(used))
        });
        let more = connections.len().saturating_sub(MOST_FOUND);
        let mut found: Vec<(u8, Found)> = workspaces
            .into_iter()
            .map(|(rank, name)| (rank, Found::Workspace(name)))
            .chain(
                connections
                    .into_iter()
                    .take(MOST_FOUND)
                    .map(|(rank, ix)| (rank, Found::Connection(ix))),
            )
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        (found.into_iter().map(|(_, f)| f).collect(), more)
    }

    /// The group the page is narrowed to, while there is one of that name.
    pub(super) fn home_group(&self) -> Option<String> {
        let group = self.home.group.clone()?;
        self.ws_group_names().contains(&group).then_some(group)
    }

    /// The workspaces in the order the page lists them: ⌘1–⌘5 open the
    /// first ones.
    pub(super) fn home_order(&self) -> Vec<&crate::workspaces::Workspace> {
        let mut all = self.workspaces_by_use();
        match crate::settings::launcher() {
            Launcher::Panes => {
                let groups = self.ws_group_names();
                let folded = |group: Option<&str>| {
                    !groups.is_empty()
                        && crate::settings::group_collapsed(&workspaces_view::ws_group_key(group))
                };
                all.retain(|w| !folded(w.group.as_deref()));
                // (Stable: in a group, the one used last stays first.)
                all.sort_by_key(|w| {
                    let of = |g: &String| groups.iter().position(|name| name == g);
                    w.group.as_ref().and_then(of).unwrap_or(groups.len())
                });
            }
            Launcher::Recent | Launcher::Cards => {
                if let Some(group) = self.home_group() {
                    all.retain(|w| w.group.as_ref() == Some(&group));
                }
            }
            Launcher::Search => {}
        }
        all
    }

    /// What the right pane shows: what was clicked, else the first.
    pub(super) fn home_pick(&self) -> Pick {
        let all = self.workspaces_by_use();
        match &self.home.pick {
            Some(Pick::Workspace(id)) if all.iter().any(|w| w.id == *id) => {
                Pick::Workspace(id.clone())
            }
            Some(Pick::Loose) if !self.loose_connections().is_empty() => Pick::Loose,
            _ => match self.home_order().first().or(all.first()) {
                Some(w) => Pick::Workspace(w.id.clone()),
                None => Pick::Loose,
            },
        }
    }

    /// This many connections: the ones used last, then the others.
    pub(super) fn home_recents(&self, most: usize) -> Vec<usize> {
        let mut list = self.recent_indexes();
        let others: Vec<usize> = (0..self.form.saved.len())
            .filter(|ix| !list.contains(ix))
            .collect();
        list.extend(others);
        list.truncate(most);
        list
    }

    /// What ↑, ↓ and Enter go through: what is found or, in the Search
    /// launcher with nothing typed, what it starts with.
    pub(super) fn home_list(&self, query: &str) -> Vec<Found> {
        if !query.is_empty() {
            return self.find_at_home(query).0;
        }
        if crate::settings::launcher() != Launcher::Search {
            return Vec::new();
        }
        let workspaces = self.workspaces_by_use();
        // (With no workspaces, there is room for more.)
        let most = match workspaces.is_empty() {
            true => MOST_FOUND,
            false => STARTS_WITH,
        };
        (self.home_recents(most).into_iter().map(Found::Connection))
            .chain(workspaces.iter().map(|w| Found::Workspace(w.name.clone())))
            .collect()
    }

    /// Whose a connection is, and when it was last open.
    pub(super) fn whose_and_when(&self, conn: &SavedConnection) -> String {
        // Whose it is says more than what it is: the badge shows that.
        let users = crate::workspaces::using(&self.workspaces, &conn.id, &self.form.saved);
        let of = match users.as_slice() {
            [one] => one.name.clone(),
            _ => conn.engine.label().to_string(),
        };
        match ago(conn.last_used) {
            Some(used) => format!("{of} · {used}"),
            None => of,
        }
    }

    /// The chosen one of `count` results.
    pub(super) fn home_choice(&self, query: &str, count: usize) -> usize {
        match &self.home.chosen {
            (of, at) if of == query => (*at).min(count.saturating_sub(1)),
            _ => 0,
        }
    }

    /// ↑ and ↓ in the search. False when there is nothing to choose from.
    fn step_at_home(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if !self.home_in_front() {
            return false;
        }
        let query = self.home_query(cx);
        let step = |at: usize, count: usize| match (down, at) {
            (true, at) if at + 1 < count => at + 1,
            (true, _) => 0,
            (false, 0) => count.saturating_sub(1),
            (false, at) => at - 1,
        };
        // In Two Panes they go through the workspaces.
        if query.is_empty() && crate::settings::launcher() == Launcher::Panes {
            let order: Vec<String> = self.home_order().iter().map(|w| w.id.clone()).collect();
            let pick = self.home_pick();
            let at = (order.iter()).position(|id| pick == Pick::Workspace(id.clone()));
            let next = at.map_or(0, |at| step(at, order.len()));
            let Some(id) = order.into_iter().nth(next) else {
                return false;
            };
            self.home.pick = Some(Pick::Workspace(id));
            self.home.follow.set(true);
            cx.notify();
            return true;
        }
        let list = self.home_list(&query);
        if list.is_empty() {
            return false;
        }
        let at = step(self.home_choice(&query, list.len()), list.len());
        let row = match query.is_empty() {
            true => {
                let connections = |f: &&Found| matches!(f, Found::Connection(_));
                search_child(at, list.iter().filter(connections).count())
            }
            false => at,
        };
        self.home.chosen = (query, at);
        self.home.scroll.scroll_to_item(row);
        cx.notify();
        true
    }

    /// Enter in the search.
    fn open_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.home_in_front() {
            return;
        }
        let query = self.home_query(cx);
        let list = self.home_list(&query);
        let found = match list.get(self.home_choice(&query, list.len())) {
            Some(found) => Some(found.clone()),
            // In Two Panes, the workspace that shows.
            None if query.is_empty() && crate::settings::launcher() == Launcher::Panes => {
                let pick = self.home_pick();
                (self.workspaces.iter())
                    .find(|w| pick == Pick::Workspace(w.id.clone()))
                    .map(|w| Found::Workspace(w.name.clone()))
            }
            None => None,
        };
        if let Some(found) = found {
            self.open_found(found, window, cx);
        }
    }

    pub(super) fn open_found(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
        match found {
            Found::Workspace(name) => {
                self.clear_conn_search = true;
                self.open_collection(name, cx);
                cx.notify();
            }
            // (One that is being opened is waited for.)
            Found::Connection(_) if self.form.busy => {}
            Found::Connection(ix) => self.on_pick_saved(ix, true, window, cx),
        }
    }

    /// A terminal with this computer's own logins, in the home folder.
    pub(super) fn open_plain_terminal(&mut self, cx: &mut Context<Self>) {
        let start = crate::local::Start {
            title: "Terminal".to_string(),
            production: false,
            variables: Vec::new(),
            folder: dirs::home_dir(),
            command: None,
        };
        let local = self.local_view(cx);
        local.update(cx, |view, cx| view.open(start, cx));
        self.show_local(cx);
    }

    // ---- drawing ----

    pub(super) fn render_connection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // (It was open only beside the list, and another layout was chosen.)
        if self.home.beside && crate::settings::launcher() != Launcher::Panes {
            self.home.beside = false;
            self.close_collection(cx);
        }
        // An open workspace shows its own page in place of this one.
        if let Some(ix) = self.collection_ix().filter(|_| self.workspace_covers()) {
            let page = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .child(self.render_collection(ix, cx))
                .into_any_element();
            return self.with_ai_beside(page, window, cx);
        }
        if !self.nothing_yet(cx) {
            return self.launcher(window, cx);
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.home_welcome(cx))
            .child(self.home_actions(cx))
            .into_any_element()
    }

    /// The search, and while a connection opens what is being done.
    pub(super) fn home_search(&self, large: bool, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        // Opening a connection takes a moment: say so here, where the eye is.
        let busy = match &self.form.notice {
            Some((true, message)) if self.form.busy => Some(message.clone()),
            _ => None,
        };
        let input = crate::ui::search_input(&self.conn_search, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            // (Before the box itself has them: it moves its cursor with them.)
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.step_at_home(true, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.step_at_home(false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                this.open_choice(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.home_in_front() && !this.conn_search.read(cx).value().is_empty() {
                    this.clear_conn_search = true;
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(match large {
                true => input
                    .h(px(46.))
                    .px(px(14.))
                    .text_size(zrem(16.))
                    .line_height(zrem(22.))
                    .rounded(crate::theme::RADIUS_LG),
                false => input,
            })
            .children(busy.map(|message| {
                div()
                    .flex_none()
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(Spinner::new().xsmall().color(muted))
                    .child(div().min_w_0().truncate().child(message))
            }))
    }

    /// The saved connections in no workspace, the one used last first.
    pub(super) fn loose_connections(&self) -> Vec<usize> {
        let held: std::collections::HashSet<&str> = (self.workspaces.iter())
            .flat_map(|w| w.connections.iter().map(String::as_str))
            .collect();
        let mut loose = self.home_recents(usize::MAX);
        loose.retain(|ix| !held.contains(self.form.saved[*ix].id.as_str()));
        loose
    }

    /// ⌘1–⌘5 on the home page: the workspaces as it lists them.
    /// With no workspaces, the connections.
    pub(super) fn open_nth_at_home(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.home_in_front() {
            return;
        }
        let names: Vec<String> = (self.home_order().iter()).map(|w| w.name.clone()).collect();
        let found = if self.workspaces_by_use().is_empty() {
            self.recent_indexes().get(n).copied().map(Found::Connection)
        } else {
            names.into_iter().nth(n).map(Found::Workspace)
        };
        if let Some(found) = found {
            self.open_found(found, window, cx);
        }
    }

    /// What the search found, as one list.
    pub(super) fn home_results(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let (found, more) = self.find_at_home(query);
        if found.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .text_size(zrem(13.))
                .text_color(muted)
                .child("No connection or workspace matches your search.")
                .child("Press Escape to clear it.")
                .into_any_element();
        }
        let at = self.home_choice(query, found.len());
        let count = found.len();
        let rows: Vec<AnyElement> = (found.into_iter().enumerate())
            .map(|(n, found)| self.found_row(n, found, n == at, false, None, None, cx))
            .collect();
        div()
            .id(("home-results", count))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.home.scroll)
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(MARGIN - 12.))
            .children(rows)
            .when(more > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(12.))
                        .py(px(8.))
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(format!(
                            "{more} more {}. Type more to narrow it down.",
                            if more == 1 {
                                "connection"
                            } else {
                                "connections"
                            }
                        )),
                )
            })
            .into_any_element()
    }

    /// A workspace or connection in a list that ↑ and ↓ go through.
    /// `recent`: when it was last open says more than where it is. `keys`:
    /// its shortcut, while it isn't the chosen one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn found_row(
        &self,
        n: usize,
        found: Found,
        chosen: bool,
        recent: bool,
        extra: Option<AnyElement>,
        keys: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, primary) = (t.muted_foreground, t.foreground, t.primary);
        let (badge, name, detail, tag, opening) = match &found {
            Found::Workspace(name) => {
                let w = self.workspaces.iter().find(|w| w.name == *name);
                let summary = w.map(|w| w.summary()).unwrap_or_default();
                (
                    crate::icons::workspace_badge(name, 30.),
                    name.clone(),
                    match recent {
                        true => summary,
                        false => format!("Workspace · {summary}"),
                    },
                    None,
                    false,
                )
            }
            Found::Connection(ix) => {
                let c = &self.form.saved[*ix];
                (
                    crate::icons::engine_badge(c.engine, 30.),
                    match recent {
                        true => c.name.clone(),
                        false => crate::workspaces::qualified_name(&self.workspaces, c),
                    },
                    match recent {
                        true => self.whose_and_when(c),
                        false => connection_detail(c),
                    },
                    c.tag,
                    self.form.busy && self.form.selected == Some(*ix),
                )
            }
        };
        let of = found.clone();
        let hint = match (opening, chosen) {
            (true, _) => Some(Spinner::new().xsmall().color(muted).into_any_element()),
            (false, true) => Some(Self::kbd_hint("enter")),
            (false, false) => keys.map(|keys| Self::kbd_hint(&keys)),
        };
        div()
            .id(("home-found", n))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(if recent { 44. } else { 50. }))
            .px(px(12.))
            .rounded(crate::theme::RADIUS_MD)
            .cursor_pointer()
            .when(chosen, |d| d.bg(primary.opacity(0.14)))
            .when(!chosen, |d| d.hover(|d| d.bg(muted.opacity(0.08))))
            .child(badge)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(zrem(14.))
                                    .line_height(zrem(19.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(name),
                            )
                            .children(tag.map(tag_dot)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(12.))
                            .line_height(zrem(16.))
                            .text_color(muted)
                            .child(detail),
                    ),
            )
            .children(extra)
            .children(hint.map(|hint| div().flex_none().child(hint)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_found(found.clone(), window, cx);
            }))
            .context_menu(move |menu, window, cx| match &of {
                Found::Connection(ix) => Self::connection_menu(*ix, menu, window, cx),
                Found::Workspace(name) => Self::workspace_menu(name.clone(), menu, window, cx),
            })
            .into_any_element()
    }

    /// The first time: what Thumbi is for, and the two ways to begin.
    fn home_welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg) = (t.muted_foreground, t.foreground);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .px(px(32.))
            .child(DbIcon::App.icon_px(72.))
            .child(
                div()
                    .pt(px(6.))
                    .text_size(zrem(22.))
                    .line_height(zrem(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("Welcome to Thumbi"),
            )
            .child(
                div()
                    .max_w(px(440.))
                    .text_center()
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child(
                        "Add a database or server to open it from here with one click. \
                         A workspace keeps the connections, code and scripts of one \
                         project together.",
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new("empty-new-conn")
                            .primary()
                            .label("New Connection…")
                            .on_click(|_, window, cx| {
                                crate::dialog::ConnDialog::open(app_of(window, cx), cx)
                            }),
                    )
                    .when(crate::migrate::available(), |d| {
                        d.child(
                            Button::new("empty-migrate")
                                .outline()
                                .label("Import from TablePlus…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.migrate_from_tableplus(window, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Along the bottom, always in the same place: what starts something
    /// new, then what opens what is there.
    pub(super) fn home_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (border, chrome) = (t.border, crate::theme::chrome(cx));
        div()
            .flex_none()
            .grid()
            .grid_cols(3)
            .gap(px(2.))
            .px(px(MARGIN - 12.))
            .py(px(8.))
            .border_t_1()
            .border_color(border)
            .bg(chrome)
            .child(self.home_action(
                "welcome-new-conn",
                IconName::Plus,
                "New Connection…",
                "cmd-n",
                cx,
                |_, _, cx| crate::dialog::ConnDialog::open(Some(cx.entity()), cx),
            ))
            .child(self.home_action(
                "welcome-workspace",
                IconName::FolderPlus,
                "New Workspace…",
                "",
                cx,
                |this, w, cx| this.new_workspace(w, cx),
            ))
            .child(self.home_action(
                "welcome-terminal",
                IconName::SquareTerminal,
                "New Terminal",
                "",
                cx,
                |this, _, cx| this.open_plain_terminal(cx),
            ))
            .child(self.home_action(
                "welcome-open",
                IconName::FolderOpen,
                "All Connections…",
                "cmd-shift-o",
                cx,
                |this, _, cx| this.open_tool(ToolKind::Connections, cx),
            ))
            .child(self.home_action(
                "welcome-servers",
                IconName::Server,
                "Local Services",
                "",
                cx,
                |this, _, cx| this.open_tool(ToolKind::Services, cx),
            ))
            .child(self.home_action(
                "welcome-installed",
                IconName::Wrench,
                "Installed Tools",
                "",
                cx,
                |this, _, cx| this.open_tool(ToolKind::Installed, cx),
            ))
    }

    fn home_action(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        keys: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let (muted, fg) = (t.muted_foreground, t.foreground);
        div()
            .id(id)
            .min_w_0()
            .h(px(32.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(crate::theme::RADIUS_MD)
            .cursor_pointer()
            .hover(move |d| d.bg(muted.opacity(0.14)))
            .child(Icon::new(icon).size(px(15.)).text_color(muted))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(zrem(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(label),
            )
            .when(!keys.is_empty(), |d| d.child(Self::kbd_hint(keys)))
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }
}

/// A connection's tag (Production, Local…) on a pill of its colour.
pub(super) fn tag_dot(tag: db::ConnTag) -> Div {
    let color = crate::theme::on_surface(tag.color());
    div()
        .flex_none()
        .px(px(6.))
        .rounded_full()
        .bg(color.opacity(0.14))
        .text_size(zrem(11.))
        .line_height(zrem(17.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(tag.label())
}

#[cfg(test)]
mod tests {
    use super::{rank, search_child};

    #[test]
    fn headings_are_counted_when_scrolling_to_a_row() {
        // Heading, 2 connections, heading, workspaces.
        assert_eq!([0, 1, 2, 3].map(|at| search_child(at, 2)), [1, 2, 4, 5]);
        // Heading, workspaces.
        assert_eq!([0, 1].map(|at| search_child(at, 0)), [1, 2]);
    }

    #[test]
    fn names_come_before_what_else_matches() {
        assert_eq!(rank("Shop db", &["10.0.0.1"], "shop"), Some(0));
        assert_eq!(rank("My Shop", &["shop"], "shop"), Some(1));
        assert_eq!(rank("Main", &["PostgreSQL"], "postgres"), Some(2));
        assert_eq!(rank("Main", &["PostgreSQL"], "mysql"), None);
    }
}
