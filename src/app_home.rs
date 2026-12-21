//! The home page (child module of `app`): a search over everything saved,
//! the workspaces with the one used last first, and along the bottom what
//! starts something new.
//!
//! The search has the focus, so typing finds: ↑ and ↓ choose, Enter opens
//! and Escape empties it. ⌘1–⌘5 open the workspaces used last.

use gpui_kit::component::input::{Enter, Escape, MoveDown, MoveUp};
use gpui_kit::component::spinner::Spinner;

use super::*;
use crate::tool_window::ToolKind;

/// The page's margin on both sides.
const MARGIN: f32 = 20.;
/// The room between tiles.
pub(super) const GAP: f32 = 12.;
/// The narrowest a tile gets, at the usual size of the text.
const TILE_MIN: f32 = 208.;
/// How many tiles have a shortcut (⌘1–⌘5).
pub(super) const SHORTCUTS: usize = 5;
/// A search shows no more connections than this.
const MOST_FOUND: usize = 8;

/// How many tiles sit side by side in a window this wide, and the width
/// that makes them fill it. `scale`: how much larger than usual the text is.
fn tiles(window: f32, scale: f32) -> (usize, f32) {
    let least = TILE_MIN * scale.max(1.);
    let room = (window - 2. * MARGIN).max(TILE_MIN);
    let across = ((room + GAP) / (least + GAP)).floor().max(1.);
    let width = ((room - (across - 1.) * GAP) / across).floor();
    (across as usize, width)
}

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
enum Found {
    /// A workspace, by its name.
    Workspace(String),
    /// A saved connection, by its place in the list.
    Connection(usize),
}

/// What the home page remembers between two frames.
#[derive(Default)]
pub(super) struct HomeState {
    /// The chosen result, and the search it is of: another search starts
    /// at its first.
    chosen: (String, usize),
    scroll: ScrollHandle,
    /// How wide a tile is in the window as it is.
    pub(super) tile: f32,
    /// The window's size when the page was last left, to return to.
    pub(super) size: Option<Size<Pixels>>,
    /// The page's search could be typed in, in the last frame.
    searchable: bool,
}

impl ThumbiApp {
    /// The home page itself shows, with nothing over it.
    fn home_in_front(&self) -> bool {
        self.screen == AppScreen::Connection
            && self.collection.is_none()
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
    fn home_query(&self, cx: &App) -> String {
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

    /// The chosen one of `count` results.
    fn home_choice(&self, query: &str, count: usize) -> usize {
        match &self.home.chosen {
            (of, at) if of == query => (*at).min(count.saturating_sub(1)),
            _ => 0,
        }
    }

    /// ↑ and ↓ in the search. False when there is nothing to choose from.
    fn step_at_home(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let query = self.home_query(cx);
        if query.is_empty() || !self.home_in_front() {
            return false;
        }
        let count = self.find_at_home(&query).0.len();
        let at = self.home_choice(&query, count);
        let at = match (down, at) {
            (true, at) if at + 1 < count => at + 1,
            (true, _) => 0,
            (false, 0) => count.saturating_sub(1),
            (false, at) => at - 1,
        };
        self.home.chosen = (query, at);
        self.home.scroll.scroll_to_item(at);
        cx.notify();
        true
    }

    /// Enter in the search.
    fn open_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.home_query(cx);
        if query.is_empty() || !self.home_in_front() {
            return;
        }
        let (found, _) = self.find_at_home(&query);
        if let Some(found) = found.get(self.home_choice(&query, found.len())).cloned() {
            self.open_found(found, window, cx);
        }
    }

    fn open_found(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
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
    fn open_plain_terminal(&mut self, cx: &mut Context<Self>) {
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
        let (across, tile) = tiles(
            f32::from(window.viewport_size().width),
            crate::settings::ui_text() / 12.25,
        );
        self.home.tile = tile;
        // An open workspace shows its own page in place of this one.
        if let Some(ix) = self.collection_ix() {
            // (Beside a new issue, the AI that writes it.)
            let ai = (self.issue.is_some() && self.ai.open).then(|| {
                super::side_panel_in(
                    "ai-panel-in",
                    self.ai_width(),
                    gpui::deferred(self.render_ai_panel(window, cx)).with_priority(2),
                )
            });
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .child(self.render_collection(ix, cx)),
                )
                .children(ai)
                .into_any_element();
        }
        let query = self.home_query(cx);
        let new_here = self.nothing_yet(cx);
        let body = if new_here {
            self.home_welcome(cx)
        } else if query.is_empty() {
            self.home_overview(across, cx)
        } else {
            self.home_results(&query, cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(!new_here, |d| d.child(self.home_search(cx)))
            .child(body)
            .child(self.home_actions(cx))
            .into_any_element()
    }

    /// The band across the top with the search in it.
    fn home_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let glass = crate::ui::glass(t.background, crate::ui::APP_TINT, crate::ui::SOFT, cx);
        // Opening a connection takes a moment: say so here, where the eye is.
        let busy = match &self.form.notice {
            Some((true, message)) if self.form.busy => Some(message.clone()),
            _ => None,
        };
        div()
            .flex_none()
            .px(px(MARGIN))
            .py(px(14.))
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .bg(glass)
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(crate::ui::search_input(&self.conn_search, cx)),
            )
            .children(busy.map(|message| {
                div()
                    .flex_none()
                    .max_w(px(320.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .child(Spinner::new().xsmall().color(muted))
                    .child(div().min_w_0().truncate().child(message))
            }))
    }

    /// The workspaces; before there are any, the connections.
    fn home_overview(&self, across: usize, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut page = div().flex().flex_col().pb(px(MARGIN));

        let terminals = self.local_count(cx);
        if terminals > 0 {
            page = page.child(self.home_line(
                "home-terminals",
                IconName::SquareTerminal,
                match terminals {
                    1 => "1 terminal is running".to_string(),
                    n => format!("{n} terminals are running"),
                },
                cx,
                |this, cx| this.show_local(cx),
            ));
        }
        // (An unused "New Workspace" draft isn't one of them.)
        let total = self.workspaces.len() - self.draft_untouched() as usize;
        if total == 0 && !self.form.saved.is_empty() {
            page = page.child(self.home_connections(across, cx));
        }
        let group = (total > 0).then(|| {
            Button::new("ws-new-group")
                .ghost()
                .small()
                .icon(Icon::new(IconName::FolderPlus).size(px(14.)))
                .label("New Group")
                .tooltip("Group workspaces by company, client or anything else")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.new_ws_group(window, cx);
                }))
                .into_any_element()
        });
        let heading = workspaces_view::tile_section().child(home_heading("Workspaces", group, cx));
        page = page.child(match self.grouped_workspaces("", cx) {
            // With groups, each has a heading of its own below this one.
            Some((_, cards)) => div().child(heading).child(cards),
            None => {
                let mut tiles = self.workspace_rows("", None, cx);
                tiles.push(self.new_workspace_tile(cx));
                let about = (total == 0).then(|| {
                    div()
                        .pb(px(10.))
                        .text_size(zrem(13.))
                        .text_color(muted)
                        .child("A workspace keeps the connections, code and scripts of one project together.")
                });
                div().child(
                    heading
                        .children(about)
                        .child(workspaces_view::tile_grid(tiles)),
                )
            }
        });
        // What isn't on any tile is still there.
        let loose = match total {
            0 => 0,
            _ => self.loose_connections(),
        };
        if loose > 0 {
            page = page.child(self.home_line(
                "home-loose",
                IconName::Database,
                match loose {
                    1 => "1 connection is not in a workspace".to_string(),
                    n => format!("{n} connections are not in a workspace"),
                },
                cx,
                |this, cx| this.open_tool(ToolKind::Connections, cx),
            ));
        }
        div()
            .id("welcome-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(page)
            .into_any_element()
    }

    /// How many saved connections are in no workspace.
    fn loose_connections(&self) -> usize {
        let held: std::collections::HashSet<&str> = (self.workspaces.iter())
            .flat_map(|w| w.connections.iter().map(String::as_str))
            .collect();
        let loose = |c: &&SavedConnection| !held.contains(c.id.as_str());
        self.form.saved.iter().filter(loose).count()
    }

    /// With no workspace yet: the connections as tiles, the one used last
    /// first. ⌘1–⌘5 open those then.
    fn home_connections(&self, across: usize, cx: &mut Context<Self>) -> Div {
        let room = 2 * across;
        let recent = self.recent_indexes();
        let all = self.form.saved.len();
        let others = (0..all)
            .filter(|ix| !recent.contains(ix))
            .map(|ix| (None, ix));
        let shown = recent.iter().enumerate().map(|(n, &ix)| (Some(n), ix));
        let cards: Vec<AnyElement> = shown
            .chain(others)
            .take(room)
            .map(|(n, ix)| self.card(ix, n.filter(|n| *n < SHORTCUTS), cx))
            .collect();
        let more = (all > room).then(|| {
            Button::new("home-all-connections")
                .ghost()
                .small()
                .label(format!("All {all} Connections"))
                .on_click(cx.listener(|this, _, _, cx| this.open_tool(ToolKind::Connections, cx)))
                .into_any_element()
        });
        workspaces_view::tile_section()
            .child(home_heading("Connections", more, cx))
            .child(workspaces_view::tile_grid(cards))
    }

    /// ⌘1–⌘5 on the home page: the workspace used last, the one before…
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
        let names: Vec<String> = (self.workspaces_by_use().iter())
            .map(|w| w.name.clone())
            .collect();
        let found = if names.is_empty() {
            self.recent_indexes().get(n).copied().map(Found::Connection)
        } else {
            names.into_iter().nth(n).map(Found::Workspace)
        };
        if let Some(found) = found {
            self.open_found(found, window, cx);
        }
    }

    /// One quiet line that opens something.
    fn home_line(
        &self,
        id: &'static str,
        icon: IconName,
        text: String,
        cx: &mut Context<Self>,
        open: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Div {
        let muted = cx.theme().muted_foreground;
        workspaces_view::tile_section().child(
            div().flex().child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .px(px(8.))
                    .mx(px(-8.))
                    .rounded(crate::theme::RADIUS_MD)
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(move |d| d.bg(muted.opacity(0.14)))
                    .child(Icon::new(icon).size(px(14.)))
                    .child(text)
                    .child(Icon::new(IconName::ChevronRight).size(px(12.)))
                    .on_click(cx.listener(move |this, _, _, cx| open(this, cx))),
            ),
        )
    }

    /// A connection as a tile: its name, where it belongs and when it was
    /// last open. `n`: its place among the ones with a shortcut.
    fn card(&self, ix: usize, n: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let Some(conn) = self.form.saved.get(ix) else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let opening = self.form.busy && self.form.selected == Some(ix);
        let used = conn
            .last_used
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
            .map(|at| crate::github::ago(&at.to_rfc3339(), chrono::Utc::now()));
        // Whose it is says more than what it is: the badge shows that.
        let users = crate::workspaces::using(&self.workspaces, &conn.id, &self.form.saved);
        let of = match users.as_slice() {
            [one] => one.name.clone(),
            _ => conn.engine.label().to_string(),
        };
        let below = match (opening, used) {
            (true, _) => "Connecting…".to_string(),
            (false, Some(used)) => format!("{of} · {used}"),
            (false, None) => of,
        };
        let full = format!(
            "{} · {}",
            crate::workspaces::qualified_name(&self.workspaces, conn),
            connection_detail(conn)
        );
        let trailing = match (opening, n) {
            (true, _) => Some(Spinner::new().xsmall().color(muted).into_any_element()),
            (false, Some(n)) => Some(Self::kbd_hint(&format!("cmd-{}", n + 1))),
            _ => None,
        };
        self.tile(
            ("home-card", ix),
            crate::icons::engine_badge(conn.engine, 32.).into_any_element(),
            conn.name.clone(),
            below,
            conn.tag,
            trailing,
            cx,
        )
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_found(Found::Connection(ix), window, cx);
        }))
        .context_menu(move |menu, window, cx| Self::connection_menu(ix, menu, window, cx))
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(
        &self,
        id: (&'static str, usize),
        badge: AnyElement,
        name: String,
        below: String,
        tag: Option<db::ConnTag>,
        trailing: Option<AnyElement>,
        cx: &App,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let (muted, fg, primary) = (t.muted_foreground, t.foreground, t.primary);
        div()
            .id(id)
            .w(px(self.home.tile))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .p(px(12.))
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(t.border)
            .bg(t.popover)
            .cursor_pointer()
            .hover(move |d| d.border_color(primary.opacity(0.6)))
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
                            .child(below),
                    ),
            )
            .children(trailing.map(|t| div().flex_none().child(t)))
    }

    /// What the search found, as one list.
    fn home_results(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, primary) = (t.muted_foreground, t.foreground, t.primary);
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
        let rows = found.into_iter().enumerate().map(|(n, found)| {
            let (badge, name, detail, tag) = match &found {
                Found::Workspace(name) => {
                    let w = self.workspaces.iter().find(|w| w.name == *name);
                    (
                        crate::icons::workspace_badge(name, 30.).into_any_element(),
                        name.clone(),
                        format!("Workspace · {}", w.map(|w| w.summary()).unwrap_or_default()),
                        None,
                    )
                }
                Found::Connection(ix) => {
                    let c = &self.form.saved[*ix];
                    (
                        crate::icons::engine_badge(c.engine, 30.).into_any_element(),
                        crate::workspaces::qualified_name(&self.workspaces, c),
                        connection_detail(c),
                        c.tag,
                    )
                }
            };
            let of = found.clone();
            let row = div()
                .id(("home-found", n))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(50.))
                .px(px(12.))
                .rounded(crate::theme::RADIUS_MD)
                .cursor_pointer()
                .when(n == at, |d| d.bg(primary.opacity(0.14)))
                .when(n != at, |d| d.hover(|d| d.bg(muted.opacity(0.08))))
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
                .when(n == at, |d| {
                    d.child(div().flex_none().child(Self::kbd_hint("enter")))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_found(found.clone(), window, cx);
                }));
            row.context_menu(move |menu, window, cx| match &of {
                Found::Connection(ix) => Self::connection_menu(*ix, menu, window, cx),
                Found::Workspace(name) => Self::workspace_menu(name.clone(), menu, window, cx),
            })
            .into_any_element()
        });
        let rows: Vec<AnyElement> = rows.collect();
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
    fn home_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

/// A section's heading, with its action at the right.
fn home_heading(title: &'static str, action: Option<AnyElement>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(28.))
        .mb(px(6.))
        .child(
            div()
                .text_size(zrem(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().muted_foreground)
                .child(title),
        )
        .children(action)
}

/// A connection's tag (Production, Local…) on a pill of its colour.
fn tag_dot(tag: db::ConnTag) -> Div {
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
    use super::{GAP, MARGIN, rank, tiles};

    #[test]
    fn tiles_fill_the_window() {
        assert_eq!(tiles(1000., 1.), (4, 231.));
        assert_eq!(tiles(720., 1.), (3, 218.));
        // (Larger text, wider tiles.)
        assert_eq!(tiles(720., 20. / 14.), (2, 334.));
        for window in [100., 248., 719., 1001., 1600., 3440.] {
            let (across, width) = tiles(window, 1.);
            let used = across as f32 * (width + GAP) - GAP + 2. * MARGIN;
            assert!(used <= window.max(248.) && width >= 208., "{window}");
        }
    }

    #[test]
    fn names_come_before_what_else_matches() {
        assert_eq!(rank("Shop db", &["10.0.0.1"], "shop"), Some(0));
        assert_eq!(rank("My Shop", &["shop"], "shop"), Some(1));
        assert_eq!(rank("Main", &["PostgreSQL"], "postgres"), Some(2));
        assert_eq!(rank("Main", &["PostgreSQL"], "mysql"), None);
    }
}
