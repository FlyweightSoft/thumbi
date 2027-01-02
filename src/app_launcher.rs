//! The four looks of the home page (child module of `app`), chosen in
//! Settings ▸ Interface ▸ Launcher. What the page finds, chooses and opens
//! is the same in all of them: see `home_view`.
//!
//! - Two Panes: the workspaces on the left, the chosen one on the right.
//! - Recent: the connections used last, then the workspaces.
//! - Cards: a card for each workspace with its connections on it.
//! - Search: one search, with what was used last under it.

use super::home_view::{Found, Pick, SHORTCUTS, ago, tag_dot};
use super::workspaces_view::{DragWorkspace, ws_group_key};
use super::*;
use crate::settings::Launcher;
use crate::tool_window::ToolKind;
use crate::ui::menu::PopupMenu;
use crate::ui::spinner::Spinner;
use crate::workspaces::Workspace;

/// The narrowest a card gets, at the usual size of the text.
const CARD_MIN: f32 = 270.;
const CARD_GAP: f32 = 14.;
const PAGE: f32 = 20.;
/// A card lists no more connections than this.
const ON_CARD: usize = 5;
/// A page without workspaces lists no more connections than this.
const MOST_LISTED: usize = 12;

const ABOUT: &str = "A workspace keeps the connections, code and scripts of one project together.";

/// How many cards sit side by side in a window this wide, and the width
/// that makes them fill it. `scale`: how much larger than usual the text is.
fn cards(window: f32, scale: f32) -> (usize, f32) {
    let least = CARD_MIN * scale.max(1.);
    let room = (window - 2. * PAGE).max(CARD_MIN);
    let across = ((room + CARD_GAP) / (least + CARD_GAP)).floor().max(1.);
    let width = ((room - (across - 1.) * CARD_GAP) / across).floor();
    (across as usize, width)
}

/// How bright a color is to the eye (WCAG's relative luminance).
fn luminance(c: Hsla) -> f32 {
    let c = Rgba::from(c);
    let line = |v: f32| match v <= 0.04045 {
        true => v / 12.92,
        false => ((v + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * line(c.r) + 0.7152 * line(c.g) + 0.0722 * line(c.b)
}

/// A workspace's color, deep enough for white text on it.
fn deep(color: u32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    // (A large area of it at full strength is hard on the eyes.)
    c.s *= 0.75;
    // (White on it has a contrast of 4.5 or more.)
    while 1.05 / (luminance(c) + 0.05) < 4.5 && c.l > 0. {
        c.l -= 0.01;
    }
    c
}

fn small_heading(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .text_size(zrem(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn heading(text: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .text_size(zrem(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A name over a quieter line.
fn two_lines(name: impl Into<SharedString>, below: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .truncate()
                .text_size(zrem(13.))
                .line_height(zrem(18.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(name.into()),
        )
        .child(
            div()
                .truncate()
                .text_size(zrem(12.))
                .line_height(zrem(16.))
                .text_color(cx.theme().muted_foreground)
                .child(below.into()),
        )
}

/// A list with an edge around it.
fn framed(cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .rounded(crate::theme::RADIUS_LG)
        .border_1()
        .border_color(cx.theme().border)
        .overflow_hidden()
}

fn connections(n: usize) -> String {
    format!("{n} connection{}", if n == 1 { "" } else { "s" })
}

impl ThumbiApp {
    pub(super) fn launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let query = self.home_query(cx);
        let width = f32::from(window.viewport_size().width);
        match crate::settings::launcher() {
            Launcher::Panes => self.launcher_panes(&query, width, cx),
            Launcher::Recent => self.launcher_recent(&query, cx),
            Launcher::Cards => self.launcher_cards(&query, width, cx),
            Launcher::Search => self.launcher_search(&query, cx),
        }
    }

    // ---- what they share ----

    /// A line that opens something, in a side column.
    fn nav_line(
        &self,
        id: impl Into<ElementId>,
        icon: IconName,
        label: impl Into<SharedString>,
        on: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let (muted, fg, primary) = (t.muted_foreground, t.foreground, t.primary);
        let label = label.into();
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .h(px(30.))
            .px(px(8.))
            .rounded(crate::theme::RADIUS_MD)
            .text_size(zrem(13.))
            .text_color(fg)
            .cursor_pointer()
            .when(on, |d| {
                d.bg(primary.opacity(0.14)).font_weight(FontWeight::MEDIUM)
            })
            .when(!on, |d| d.hover(move |d| d.bg(muted.opacity(0.12))))
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(if on { primary } else { muted }),
            )
            .child(div().min_w_0().truncate().child(label))
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    /// What opens a window or a terminal, for a side column.
    fn nav_tools(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut lines = Vec::new();
        if let Some(text) = self.terminals_running(cx) {
            let icon = IconName::Activity;
            let line = self.nav_line("home-terminals", icon, text, false, cx, |this, _, cx| {
                this.show_local(cx)
            });
            lines.push(line.into_any_element());
        }
        let terminal = self.nav_line(
            "home-terminal",
            IconName::SquareTerminal,
            "New Terminal",
            false,
            cx,
            |this, _, cx| this.open_plain_terminal(cx),
        );
        lines.push(terminal.into_any_element());
        for (id, icon, label, tool) in [
            (
                "home-all",
                IconName::Database,
                "All Connections",
                ToolKind::Connections,
            ),
            (
                "home-services",
                IconName::Server,
                "Local Services",
                ToolKind::Services,
            ),
            (
                "home-installed",
                IconName::Wrench,
                "Installed Tools",
                ToolKind::Installed,
            ),
        ] {
            let line = self.nav_line(id, icon, label, false, cx, move |this, _, cx| {
                this.open_tool(tool, cx)
            });
            lines.push(line.into_any_element());
        }
        lines
    }

    fn terminals_running(&self, cx: &App) -> Option<String> {
        match self.local_count(cx) {
            0 => None,
            1 => Some("1 terminal is running".into()),
            n => Some(format!("{n} terminals are running")),
        }
    }

    /// One quiet line that opens the connections in no workspace.
    fn loose_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // (Without workspaces they are all listed.)
        if self.workspaces_by_use().is_empty() {
            return None;
        }
        let text = match self.loose_connections().len() {
            0 => return None,
            1 => "1 connection is not in a workspace".to_string(),
            n => format!("{n} connections are not in a workspace"),
        };
        let icon = IconName::Database;
        let line = self.nav_line("home-loose", icon, text, false, cx, |this, _, cx| {
            this.open_tool(ToolKind::Connections, cx)
        });
        Some(div().flex().child(line).into_any_element())
    }

    /// The box a group's name is typed in, while it is.
    fn group_naming(&self, group: &str) -> Option<Div> {
        let (_, input, _) = self
            .ws_group_renaming
            .as_ref()
            .filter(|(name, _, _)| name == group)?;
        Some(
            div()
                .flex_none()
                .w(px(168.))
                .child(Input::new(input).small()),
        )
    }

    fn new_connection_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("home-new-conn")
            .primary()
            .icon(Icon::new(IconName::Plus).size(px(14.)))
            .label("New Connection")
            .on_click(
                cx.listener(|_, _, _, cx| crate::dialog::ConnDialog::open(Some(cx.entity()), cx)),
            )
    }

    /// Before there is a workspace: what one is for, then the connections.
    fn without_workspaces(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let all = self.form.saved.len();
        let mut list = framed(cx);
        for ix in self.home_recents(MOST_LISTED) {
            list = list.child(self.recent_row("home-conn", None, ix, false, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(zrem(13.))
                            .text_color(muted)
                            .child(ABOUT),
                    )
                    .child(
                        Button::new("home-first-ws")
                            .toolbar_icon(IconName::FolderPlus)
                            .label("New Workspace")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_workspace(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(heading("Connections"))
                    .when(all > MOST_LISTED, |d| {
                        d.child(
                            Button::new("home-all-connections")
                                .toolbar()
                                .label(format!("All {all} Connections"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_tool(ToolKind::Connections, cx)
                                })),
                        )
                    })
                    // (The other launchers always have one.)
                    .when(crate::settings::launcher() == Launcher::Panes, |d| {
                        d.child(self.new_connection_button(cx).ml_2())
                    }),
            )
            .child(list)
    }

    /// Open a connection from one of a workspace's own lists.
    fn open_of_workspace(
        &mut self,
        workspace: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (One that is being opened is waited for.)
        if self.form.busy {
            return;
        }
        if let Some(ix) = self.saved_ix(id) {
            self.touch_workspace(workspace, cx);
            self.open_saved(ix, window, cx);
        }
    }

    /// Open every folder a workspace links, or choose the first.
    fn open_code_from_home(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.workspaces.iter().find(|w| w.id == id).cloned() else {
            return;
        };
        if w.code.is_empty() {
            self.open_collection(w.name, cx);
            self.add_code(window, cx);
            return;
        }
        let failed: Vec<String> = (w.code.iter())
            .filter_map(|link| link.open_in(link.editor).err())
            .collect();
        if !failed.is_empty() {
            self.toast(false, failed.join(" "));
        }
        cx.notify();
    }

    fn board_from_home(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_collection(name.to_string(), cx);
        self.open_board(window, cx);
    }

    /// When a workspace, or a connection of it, was last open.
    fn last_open(&self, w: &Workspace) -> Option<String> {
        let conn = w.last_connection(&self.form.saved);
        ago(w.last_used.max(conn.and_then(|c| c.last_used)))
    }

    // ---- Two Panes ----

    fn launcher_panes(&mut self, query: &str, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let rail = self.panes_rail(if width < 860. { 216. } else { 256. }, cx);
        let right = if !query.is_empty() {
            self.home_results(query, cx)
        } else {
            match self.home_pick() {
                Pick::Workspace(id) => match self.workspaces.iter().find(|w| w.id == id) {
                    Some(w) => self.workspace_pane(w, cx),
                    None => div().flex_1().into_any_element(),
                },
                Pick::Loose => self.loose_pane(cx),
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(rail)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(right),
            )
            .into_any_element()
    }

    fn panes_rail(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (muted, border, primary) = (t.muted_foreground, t.border, t.primary);
        let chrome = crate::theme::chrome(cx);
        let pick = self.home_pick();
        let order: Vec<&Workspace> = self.home_order();
        let all = self.workspaces_by_use();
        let groups = self.ws_group_names();
        let row = |w: &Workspace, cx: &mut Context<Self>| {
            let n = order.iter().position(|o| o.id == w.id);
            self.rail_row(w, n, pick == Pick::Workspace(w.id.clone()), cx)
        };
        let mut list = div().flex().flex_col().gap(px(2.));
        if groups.is_empty() {
            list = list
                .children(
                    (!all.is_empty())
                        .then(|| small_heading("Workspaces", cx).px(px(8.)).pb(px(4.))),
                )
                .children(all.iter().map(|w| row(w, cx)));
        } else {
            // While a workspace is dragged, "No Group" shows even when empty,
            // so there is somewhere to drop it out of its group.
            let dragging = cx.has_active_drag();
            for group in groups.iter().map(|g| Some(g.as_str())).chain([None]) {
                let held: Vec<&&Workspace> = (all.iter())
                    .filter(|w| w.group.as_deref() == group)
                    .collect();
                if held.is_empty() && group.is_none() && !dragging {
                    continue;
                }
                let folded = crate::settings::group_collapsed(&ws_group_key(group));
                let to = group.map(String::from);
                let empty = held.is_empty().then(|| {
                    div()
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child("Drag a workspace here.")
                });
                let rows = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(held.iter().map(|w| row(w, cx)))
                    .children(empty);
                list = list.child(
                    div()
                        .pb(px(6.))
                        .rounded(crate::theme::RADIUS_MD)
                        .drag_over::<DragWorkspace>(move |style, _, _, _| {
                            style.bg(primary.opacity(0.08))
                        })
                        .on_drop(cx.listener(move |this, drag: &DragWorkspace, _, cx| {
                            this.move_ws_to_group(&drag.name, to.clone(), cx);
                            cx.notify();
                        }))
                        .child(self.ws_group_heading(group, held.len(), folded, cx))
                        .child(crate::ui::fold::Fold::new(
                            SharedString::from(format!("fold-{}", ws_group_key(group))),
                            !folded,
                            rows,
                        )),
                );
            }
        }
        // (Without workspaces they are what the right side shows.)
        let loose = self.loose_connections().len();
        if loose > 0 {
            let on = pick == Pick::Loose;
            let label = match all.is_empty() {
                true => connections(loose),
                false => format!("Not in a workspace ({loose})"),
            };
            let icon = IconName::Database;
            list = list.child(
                self.nav_line("home-loose", icon, label, on, cx, |this, _, cx| {
                    this.home.pick = Some(Pick::Loose);
                    this.clear_conn_search = true;
                    cx.notify();
                }),
            );
        }
        div()
            .flex_none()
            .w(px(width))
            .h_full()
            .flex()
            .flex_col()
            .bg(chrome)
            .border_r_1()
            .border_color(border)
            .child(div().p(px(10.)).child(self.home_search(false, cx)))
            .child(
                div()
                    .id("home-rail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.home.rail)
                    .px(px(10.))
                    .pb(px(8.))
                    .child(list),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .p(px(10.))
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                self.nav_line(
                                    "home-new-ws",
                                    IconName::Plus,
                                    "New Workspace",
                                    false,
                                    cx,
                                    |this, window, cx| this.new_workspace(window, cx),
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(
                                crate::ui::icon_button(
                                    "home-new-group",
                                    IconName::FolderPlus,
                                    "New Group",
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.new_ws_group(window, cx);
                                    },
                                )),
                            ),
                    )
                    .children(self.nav_tools(cx)),
            )
    }

    /// In the chosen row of the left pane: after an arrow key, scrolls the
    /// pane until that row is in sight.
    fn scrolls_here(&self) -> impl IntoElement + use<> {
        let (follow, scroll) = (self.home.follow.clone(), self.home.rail.clone());
        canvas(
            move |row, window, _| {
                if !follow.take() {
                    return;
                }
                let pane = scroll.bounds();
                let by = if row.top() < pane.top() {
                    pane.top() - row.top()
                } else if row.bottom() > pane.bottom() {
                    pane.bottom() - row.bottom()
                } else {
                    return;
                };
                let at = scroll.offset();
                scroll.set_offset(point(at.x, at.y + by));
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
        .top_0()
        .left_0()
    }

    /// A workspace in the left pane: a click shows it, two open its page.
    fn rail_row(
        &self,
        w: &Workspace,
        n: Option<usize>,
        on: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, primary) = (t.muted_foreground, t.primary);
        let (id, name, menu) = (w.id.clone(), w.name.clone(), w.name.clone());
        let drag = DragWorkspace {
            name: w.name.clone(),
        };
        div()
            .id(SharedString::from(format!("home-ws-{}", w.id)))
            .role(Role::Button)
            .aria_label(w.name.clone())
            .on_drag(drag, |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(8.))
            .py(px(6.))
            .rounded(crate::theme::RADIUS_MD)
            .cursor_pointer()
            .when(on, |d| {
                d.relative()
                    .bg(primary.opacity(0.14))
                    .child(self.scrolls_here())
            })
            .when(!on, |d| d.hover(move |d| d.bg(muted.opacity(0.12))))
            .child(crate::icons::workspace_badge(&w.name, 28.))
            .child(two_lines(
                w.name.clone(),
                connections(w.connections.len()),
                cx,
            ))
            .children(n.filter(|n| *n < SHORTCUTS).map(|n| {
                div()
                    .flex_none()
                    .child(Self::kbd_hint(&format!("cmd-{}", n + 1)))
            }))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                this.home.pick = Some(Pick::Workspace(id.clone()));
                this.clear_conn_search = true;
                if ev.click_count() > 1 {
                    this.open_collection(name.clone(), cx);
                }
                cx.notify();
            }))
            .context_menu(move |m, window, cx| Self::workspace_menu(menu.clone(), m, window, cx))
            .into_any_element()
    }

    /// One of the ways into a workspace, with what it opens under its name.
    fn way_in(id: &'static str, icon: IconName, name: &str, below: String, cx: &App) -> Button {
        let primary = cx.theme().primary;
        Button::new(id)
            .outline()
            .h(px(52.))
            .flex_1()
            .min_w(px(140.))
            .justify_start()
            .gap(px(10.))
            .px(px(12.))
            .rounded(crate::theme::RADIUS_LG)
            .child(
                Icon::new(icon)
                    .size(px(17.))
                    .flex_none()
                    .text_color(primary),
            )
            .child(two_lines(name.to_string(), below, cx))
    }

    /// A click that does something to this workspace, by its name.
    fn on_named(
        w: &Workspace,
        run: fn(&mut Self, String, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let (this, name) = (cx.entity(), w.name.clone());
        move |_, window, cx| {
            let name = name.clone();
            this.update(cx, |this, cx| run(this, name, window, cx))
        }
    }

    fn workspace_pane(&self, w: &Workspace, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let header = div()
            .flex()
            .items_center()
            .gap(px(14.))
            .child(crate::icons::workspace_badge(&w.name, 44.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(20.))
                            .line_height(zrem(26.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(w.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(13.))
                            .text_color(muted)
                            .child(match self.last_open(w) {
                                Some(ago) => format!("Last opened {ago}"),
                                None => "Not opened yet".to_string(),
                            }),
                    ),
            )
            .child(
                Button::new("pane-edit")
                    .outline()
                    .icon(Icon::new(IconName::Pencil).size(px(13.)))
                    .label("Edit")
                    .on_click(Self::on_named(
                        w,
                        |this, name, window, cx| {
                            this.open_collection(name, cx);
                            this.edit_collection(window, cx);
                        },
                        cx,
                    )),
            )
            .child(
                Button::new("pane-open")
                    .primary()
                    .label("Open Workspace")
                    .on_click(Self::on_named(
                        w,
                        |this, name, _, cx| this.open_collection(name, cx),
                        cx,
                    )),
            );

        let code = {
            let id = w.id.clone();
            let titles: Vec<String> = w.code.iter().map(|c| c.title()).collect();
            let below = match titles.is_empty() {
                true => "Link a folder".to_string(),
                false => titles.join(", "),
            };
            Self::way_in("pane-code", IconName::Code, "Open Code", below, cx).on_click(
                cx.listener(move |this, _, window, cx| this.open_code_from_home(&id, window, cx)),
            )
        };
        let waiting = self.pulls_waiting(w);
        let reviews = Self::way_in(
            "pane-reviews",
            IconName::GitPullRequest,
            "Reviews",
            match waiting {
                0 => "Pull requests".to_string(),
                n => format!("{n} need you"),
            },
            cx,
        )
        .on_click(Self::on_named(
            w,
            |this, name, window, cx| {
                this.open_collection(name, cx);
                this.open_pulls(window, cx);
            },
            cx,
        ));
        let board = Self::way_in(
            "pane-board",
            IconName::SquareKanban,
            "Board",
            match &w.board {
                Some(b) if !b.title.is_empty() => b.title.clone(),
                Some(b) => format!("{} #{}", b.owner, b.number),
                None => "Choose a project".to_string(),
            },
            cx,
        )
        .on_click(Self::on_named(
            w,
            |this, name, window, cx| this.board_from_home(&name, window, cx),
            cx,
        ));
        let ways = div()
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .child(self.terminal_way_in(w, cx))
            .child(code)
            .child(reviews)
            .child(board);

        let mut list = framed(cx);
        let held: Vec<usize> = (w.connections.iter())
            .filter_map(|id| self.saved_ix(id))
            .collect();
        if held.is_empty() {
            list = list.child(
                div()
                    .p(px(16.))
                    .text_size(zrem(13.))
                    .text_color(muted)
                    .child("No connections yet. Use Add Connection: make a new one, or pick one you have saved."),
            );
        }
        for ix in held {
            list = list.child(self.recent_row("pane-conn", None, ix, false, cx));
        }
        div()
            .id(SharedString::from(format!("pane-{}", w.id)))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .px(px(24.))
                    .py(px(20.))
                    .child(header)
                    .child(ways)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(heading("Connections"))
                            .child(self.add_connection_button(w, cx)),
                    )
                    .child(list),
            )
            .into_any_element()
    }

    /// A terminal of the workspace's profile; of several, the one chosen.
    fn terminal_way_in(&self, w: &Workspace, cx: &mut Context<Self>) -> Button {
        let below = match w.environments.as_slice() {
            [] => "On this computer".to_string(),
            [one] => one.name.clone(),
            many => format!("{} profiles", many.len()),
        };
        let icon = IconName::SquareTerminal;
        let button = Self::way_in("pane-terminal", icon, "Terminal", below, cx);
        let name = w.name.clone();
        match w.environments.as_slice() {
            [] => button.on_click(cx.listener(|this, _, _, cx| this.open_plain_terminal(cx))),
            [one] => {
                let env = one.id.clone();
                button.on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.open_env_terminal(&name, &env, None, cx)
                    }),
                )
            }
            many => {
                let envs: Vec<(String, String)> = (many.iter())
                    .map(|e| (e.id.clone(), e.name.clone()))
                    .collect();
                button.dropdown_menu(move |mut menu, _, _| {
                    for (env, label) in &envs {
                        let (name, env) = (name.clone(), env.clone());
                        menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                            move |_, window, cx| {
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.open_env_terminal(&name, &env, None, cx)
                                });
                            },
                        ));
                    }
                    menu
                })
            }
        }
    }

    /// The connections in no workspace; before there is one, all of them.
    fn loose_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let none = self.workspaces_by_use().is_empty();
        let body = if none {
            self.without_workspaces(cx)
        } else {
            let mut list = framed(cx);
            for ix in self.loose_connections() {
                list = list.child(self.recent_row("pane-loose", None, ix, false, cx));
            }
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(heading("Not in a workspace"))
                        .child(self.new_connection_button(cx)),
                )
                .child(list)
        };
        div()
            .id("pane-loose")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(body.px(px(24.)).py(px(20.)))
            .into_any_element()
    }

    // ---- Recent ----

    fn launcher_recent(&mut self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let chrome = crate::theme::chrome(cx);
        let filter = self.home_group();
        let mut side = div()
            .id("home-side")
            .flex_none()
            .w(px(192.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(10.))
            .bg(chrome)
            .border_r_1()
            .border_color(border)
            .child(self.nav_line(
                "home-home",
                IconName::LayoutGrid,
                "Home",
                filter.is_none(),
                cx,
                |this, _, cx| {
                    this.home.group = None;
                    this.clear_conn_search = true;
                    cx.notify();
                },
            ))
            .children(self.nav_tools(cx))
            .child(
                small_heading("Groups", cx)
                    .px(px(8.))
                    .pt(px(14.))
                    .pb(px(4.)),
            );
        for group in self.ws_group_names() {
            side = side.child(match self.group_naming(&group) {
                Some(naming) => naming.into_any_element(),
                None => self.group_line(group, filter.as_deref(), cx),
            });
        }
        side = side.child(self.nav_line(
            "home-new-group",
            IconName::FolderPlus,
            "New Group",
            false,
            cx,
            |this, window, cx| {
                this.new_ws_group(window, cx);
            },
        ));
        let top = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(22.))
            .pt(px(16.))
            .pb(px(12.))
            .child(div().flex_1().min_w_0().child(self.home_search(false, cx)))
            .child(
                Button::new("home-new-ws")
                    .outline()
                    .icon(Icon::new(IconName::FolderPlus).size(px(14.)))
                    .label("New Workspace")
                    .on_click(cx.listener(|this, _, window, cx| this.new_workspace(window, cx))),
            )
            .child(self.new_connection_button(cx));
        let body = if query.is_empty() {
            self.recent_page(filter.is_none(), cx)
        } else {
            self.home_results(query, cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(side)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(top)
                    .child(body),
            )
            .into_any_element()
    }

    /// A group in the side column: a click narrows the page to it, and a
    /// workspace dropped on it joins it.
    fn group_line(
        &self,
        group: String,
        filter: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let primary = cx.theme().primary;
        let on = filter == Some(group.as_str());
        let (to, drop, menu) = (group.clone(), group.clone(), group.clone());
        let id = SharedString::from(format!("home-group-{group}"));
        self.nav_line(id, IconName::Folder, group, on, cx, move |this, _, cx| {
            this.home.group = Some(to.clone());
            this.clear_conn_search = true;
            cx.notify();
        })
        .drag_over::<DragWorkspace>(move |style, _, _, _| style.bg(primary.opacity(0.14)))
        .on_drop(cx.listener(move |this, drag: &DragWorkspace, _, cx| {
            this.move_ws_to_group(&drag.name, Some(drop.clone()), cx);
            cx.notify();
        }))
        .context_menu(move |m, _, _| Self::ws_group_menu(menu.clone(), m))
        .into_any_element()
    }

    fn recent_page(&self, everything: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(22.))
            .pb(px(PAGE));
        let recent: Vec<usize> = self.recent_indexes().into_iter().take(3).collect();
        if everything && !recent.is_empty() {
            let mut line = div().flex().gap(px(12.));
            for (n, ix) in recent.into_iter().enumerate() {
                line = line.child(self.recent_tile(ix, n == 0, cx));
            }
            page = page
                .child(div().flex().child(heading("Pick up where you left off")))
                .child(line);
        }
        let order: Vec<Workspace> = self.home_order().into_iter().cloned().collect();
        if self.workspaces_by_use().is_empty() {
            page = page.child(self.without_workspaces(cx));
        } else {
            let mut list = framed(cx);
            if order.is_empty() {
                list = list.child(
                    div()
                        .p(px(16.))
                        .text_size(zrem(13.))
                        .text_color(cx.theme().muted_foreground)
                        .child("Nothing here yet. Drag a workspace onto this group, or right-click one and choose Move to Group."),
                );
            }
            for (n, w) in order.iter().enumerate() {
                list = list.child(self.workspace_line(w, n, cx));
            }
            page = page
                .child(div().flex().pt(px(6.)).child(heading("Workspaces")))
                .child(list)
                .children(self.loose_line(cx).filter(|_| everything));
        }
        div()
            .id("home-recent")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(page)
            .into_any_element()
    }

    /// A connection used lately, as a large tile.
    fn recent_tile(&self, ix: usize, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let conn = &self.form.saved[ix];
        let t = cx.theme();
        let (muted, border, primary) = (t.muted_foreground, t.border, t.primary);
        let opening = self.form.busy && self.form.selected == Some(ix);
        let full = format!(
            "{} · {}",
            crate::workspaces::qualified_name(&self.workspaces, conn),
            connection_detail(conn)
        );
        div()
            .id(("home-recent-tile", ix))
            .role(Role::Button)
            .aria_label(conn.name.clone())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(14.))
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(if first { primary.opacity(0.4) } else { border })
            .when(first, |d| d.bg(primary.opacity(0.08)))
            .cursor_pointer()
            .hover(move |d| d.border_color(primary.opacity(0.7)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(crate::icons::engine_badge(conn.engine, 34.))
                    .child(match opening {
                        true => Spinner::new().xsmall().color(muted).into_any_element(),
                        false => div().children(conn.tag.map(tag_dot)).into_any_element(),
                    }),
            )
            .child(two_lines(
                conn.name.clone(),
                match opening {
                    true => "Connecting…".to_string(),
                    false => self.whose_and_when(conn),
                },
                cx,
            ))
            .tooltip(move |window, cx| {
                crate::ui::tooltip::Tooltip::new(full.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_found(Found::Connection(ix), window, cx);
            }))
            .context_menu(move |menu, window, cx| Self::connection_menu(ix, menu, window, cx))
            .into_any_element()
    }

    /// A workspace as a line: its name, then each of its connections.
    fn workspace_line(&self, w: &Workspace, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let (name, menu) = (w.name.clone(), w.name.clone());
        let drag = DragWorkspace {
            name: w.name.clone(),
        };
        let below = match &w.group {
            Some(group) => format!("{group} · {}", w.summary()),
            None => w.summary(),
        };
        let held: Vec<usize> = (w.connections.iter())
            .filter_map(|id| self.saved_ix(id))
            .collect();
        let more = held.len().saturating_sub(ON_CARD);
        let engines: Vec<_> = (held.into_iter().take(ON_CARD))
            .map(|ix| {
                let conn = &self.form.saved[ix];
                let tag = conn.tag.map(|t| format!(" · {}", t.label()));
                let tip = format!("Open “{}”{}", conn.name, tag.unwrap_or_default());
                let (workspace, id) = (w.name.clone(), conn.id.clone());
                div()
                    .id(SharedString::from(format!("line-{}-{}", w.id, conn.id)))
                    .role(Role::Button)
                    .aria_label(tip.clone())
                    .flex_none()
                    .rounded(px(6.))
                    .hover(|d| d.opacity(0.75))
                    .child(crate::icons::engine_badge(conn.engine, 22.))
                    .tooltip(move |window, cx| {
                        crate::ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_of_workspace(&workspace, &id, window, cx);
                    }))
            })
            .collect();
        div()
            .id(SharedString::from(format!("home-ws-{}", w.id)))
            .role(Role::Button)
            .aria_label(w.name.clone())
            .on_drag(drag, |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(52.))
            .px(px(12.))
            .when(n > 0, |d| d.border_t_1().border_color(border.opacity(0.7)))
            .cursor_pointer()
            .hover(move |d| d.bg(muted.opacity(0.08)))
            .child(crate::icons::workspace_badge(&w.name, 32.))
            .child(two_lines(w.name.clone(), below, cx))
            .children(self.pull_badges(w, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .children(engines)
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .text_size(zrem(12.))
                                .text_color(muted)
                                .child(format!("+{more}")),
                        )
                    }),
            )
            .children(self.row_terminal_button(w, true, cx))
            .children((n < SHORTCUTS).then(|| {
                div()
                    .flex_none()
                    .child(Self::kbd_hint(&format!("cmd-{}", n + 1)))
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open_collection(name.clone(), cx)))
            .context_menu(move |m, window, cx| Self::workspace_menu(menu.clone(), m, window, cx))
            .into_any_element()
    }

    // ---- Cards ----

    fn launcher_cards(&mut self, query: &str, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, primary) = (t.muted_foreground, t.border, t.primary);
        let chrome = crate::theme::chrome(cx);
        let (_, card) = cards(width, crate::settings::ui_text() / 12.25);
        let filter = self.home_group();
        let groups = self.ws_group_names();
        let mut chips = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.));
        if groups.is_empty() {
            chips = chips.child(heading("Workspaces"));
        } else {
            chips = chips.child(self.group_chip(None, filter.is_none(), cx));
            for group in groups {
                let on = filter.as_ref() == Some(&group);
                chips = chips.child(match self.group_naming(&group) {
                    Some(naming) => naming.into_any_element(),
                    None => self.group_chip(Some(group), on, cx),
                });
            }
        }
        let top = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(PAGE))
            .py(px(14.))
            .child(chips)
            .child(
                div()
                    .flex_none()
                    .w(px(250.))
                    .child(self.home_search(false, cx)),
            )
            .child(self.new_menu());
        let body = if !query.is_empty() {
            self.home_results(query, cx)
        } else if self.workspaces_by_use().is_empty() {
            div()
                .id("home-cards-none")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(self.without_workspaces(cx).px(px(PAGE)).pb(px(PAGE)))
                .into_any_element()
        } else {
            let order: Vec<Workspace> = self.home_order().into_iter().cloned().collect();
            let mut grid = div().flex().flex_wrap().gap(px(CARD_GAP));
            for (n, w) in order.iter().enumerate() {
                grid = grid.child(self.workspace_card(w, n, card, cx));
            }
            let dashes = muted.opacity(0.5);
            grid = grid.child(
                div()
                    .id("home-new-ws")
                    .role(Role::Button)
                    .aria_label("New Workspace")
                    .w(px(card))
                    .min_h(px(112.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .px(px(16.))
                    .rounded(crate::theme::RADIUS_LG)
                    .border_1()
                    .border_dashed()
                    .border_color(dashes)
                    .text_size(zrem(12.))
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(move |d| d.border_color(primary).bg(primary.opacity(0.06)))
                    .child(Icon::new(IconName::Plus).size(px(18.)))
                    .child(
                        div()
                            .text_size(zrem(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("New Workspace"),
                    )
                    .child(
                        div()
                            .text_center()
                            .child("Keep a project's connections and code together"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.new_workspace(window, cx))),
            );
            div()
                .id("home-cards")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .px(px(PAGE))
                        .pb(px(PAGE))
                        .child(grid)
                        .children(self.loose_line(cx).filter(|_| filter.is_none())),
                )
                .into_any_element()
        };
        let mut tools = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .px(px(PAGE - 8.))
            .py(px(8.))
            .border_t_1()
            .border_color(border);
        tools = tools.children(self.nav_tools(cx));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(chrome)
            .child(top)
            .child(body)
            .child(tools)
            .into_any_element()
    }

    /// "New": everything that can be made, in one menu.
    fn new_menu(&self) -> Button {
        Button::new("home-new")
            .primary()
            .icon(Icon::new(IconName::Plus).size(px(14.)))
            .label("New")
            .dropdown_caret(true)
            .dropdown_menu(|menu: PopupMenu, _, _| {
                menu.item(
                    PopupMenuItem::new("New Connection…").on_click(|_, window, cx| {
                        crate::dialog::ConnDialog::open(app_of(window, cx), cx)
                    }),
                )
                .item(
                    PopupMenuItem::new("New Workspace…").on_click(|_, window, cx| {
                        with_app(app_of(window, cx), cx, |this, cx| {
                            this.new_workspace(window, cx)
                        });
                    }),
                )
                .item(PopupMenuItem::new("New Group").on_click(|_, window, cx| {
                    with_app(app_of(window, cx), cx, |this, cx| {
                        this.new_ws_group(window, cx);
                    });
                }))
            })
    }

    /// A group as a chip over the cards (`None`: all of them).
    fn group_chip(&self, group: Option<String>, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, bg, muted, primary) = (t.foreground, t.background, t.muted_foreground, t.primary);
        let label = group.clone().unwrap_or_else(|| "All".to_string());
        let to = group.clone();
        let chip = div()
            .id(SharedString::from(match &group {
                Some(group) => format!("home-chip-{group}"),
                None => "home-chips-all".to_string(),
            }))
            .role(Role::Button)
            .aria_label(label.clone())
            .flex_none()
            .flex()
            .items_center()
            .h(px(28.))
            .px(px(12.))
            .rounded_full()
            .text_size(zrem(13.))
            .cursor_pointer()
            .when(on, |d| {
                d.bg(fg).text_color(bg).font_weight(FontWeight::MEDIUM)
            })
            .when(!on, |d| {
                d.text_color(muted)
                    .hover(move |d| d.bg(muted.opacity(0.14)))
            })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.home.group = to.clone();
                this.clear_conn_search = true;
                cx.notify();
            }))
            .drag_over::<DragWorkspace>(move |style, _, _, _| style.bg(primary.opacity(0.3)));
        let Some(group) = group else {
            return chip
                .on_drop(cx.listener(|this, drag: &DragWorkspace, _, cx| {
                    this.move_ws_to_group(&drag.name, None, cx);
                    cx.notify();
                }))
                .into_any_element();
        };
        let drop = group.clone();
        chip.on_drop(cx.listener(move |this, drag: &DragWorkspace, _, cx| {
            this.move_ws_to_group(&drag.name, Some(drop.clone()), cx);
            cx.notify();
        }))
        .context_menu(move |m, _, _| Self::ws_group_menu(group.clone(), m))
        .into_any_element()
    }

    /// A workspace with its connections on it: each opens with a click.
    fn workspace_card(
        &self,
        w: &Workspace,
        n: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, border, surface) = (t.muted_foreground, t.border, t.popover);
        let color = deep(crate::icons::workspace_color(&w.name));
        let (open, menu, code, board) =
            (w.name.clone(), w.name.clone(), w.id.clone(), w.name.clone());
        let drag = DragWorkspace {
            name: w.name.clone(),
        };
        let held: Vec<usize> = (w.connections.iter())
            .filter_map(|id| self.saved_ix(id))
            .collect();
        let more = held.len().saturating_sub(ON_CARD);
        let none = held.is_empty();
        let rows: Vec<_> = (held.into_iter().take(ON_CARD))
            .map(|ix| {
                let conn = &self.form.saved[ix];
                let opening = self.form.busy && self.form.selected == Some(ix);
                let tip = connection_detail(conn);
                let (workspace, id) = (w.name.clone(), conn.id.clone());
                div()
                    .id(SharedString::from(format!("card-{}-{}", w.id, conn.id)))
                    .role(Role::Button)
                    .aria_label(conn.name.clone())
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(px(32.))
                    .px(px(12.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(muted.opacity(0.1)))
                    .child(match opening {
                        true => div()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().xsmall().color(muted))
                            .into_any_element(),
                        false => crate::icons::engine_badge(conn.engine, 22.),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(zrem(13.))
                            .child(conn.name.clone()),
                    )
                    .children(conn.tag.map(tag_dot))
                    .tooltip(move |window, cx| {
                        crate::ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_of_workspace(&workspace, &id, window, cx);
                    }))
                    .context_menu(move |menu, window, cx| {
                        Self::connection_menu(ix, menu, window, cx)
                    })
            })
            .collect();
        let quiet = |text: String| {
            div()
                .px(px(12.))
                .py(px(6.))
                .text_size(zrem(12.))
                .text_color(muted)
                .child(text)
        };
        let title = div()
            .id(SharedString::from(format!("home-ws-{}", w.id)))
            .role(Role::Button)
            .aria_label(w.name.clone())
            .on_drag(drag, |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(42.))
            .px(px(12.))
            // (The card's own corners don't cut what is in it.)
            .rounded_t(crate::theme::RADIUS_LG - px(1.))
            .bg(color)
            .text_color(gpui::white())
            .cursor_pointer()
            .hover(|d| d.opacity(0.92))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(zrem(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(w.name.clone()),
            )
            .children(
                (n < SHORTCUTS)
                    .then(|| crate::kbd::caps_colored(&format!("cmd-{}", n + 1), gpui::white())),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_collection(open.clone(), cx)))
            .context_menu(move |m, window, cx| Self::workspace_menu(menu.clone(), m, window, cx));
        div()
            .w(px(width))
            .flex_none()
            .flex()
            .flex_col()
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(border)
            .bg(surface)
            .overflow_hidden()
            .child(title)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .py(px(6.))
                    .children(rows)
                    .when(none, |d| d.child(quiet("No connections yet".to_string())))
                    .when(more > 0, |d| {
                        d.child(quiet(format!("{more} more on its page")))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .h(px(38.))
                    .px(px(6.))
                    .border_t_1()
                    .border_color(border.opacity(0.7))
                    .children(self.row_terminal_button(w, true, cx))
                    .child(
                        crate::ui::icon_button(
                            SharedString::from(format!("card-code-{}", w.id)),
                            IconName::Code,
                            match w.code.is_empty() {
                                true => "Link a Folder",
                                false => "Open Code",
                            },
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.open_code_from_home(&code, window, cx),
                        )),
                    )
                    .child(
                        crate::ui::icon_button(
                            SharedString::from(format!("card-board-{}", w.id)),
                            IconName::SquareKanban,
                            match &w.board {
                                Some(_) => "Open Board",
                                None => "Choose a Board",
                            },
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.board_from_home(&board, window, cx),
                        )),
                    )
                    .child(div().flex_1())
                    .children(self.pull_badges(w, cx)),
            )
            .into_any_element()
    }

    // ---- Search ----

    fn launcher_search(&mut self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let body = if query.is_empty() {
            self.search_start(cx)
        } else {
            self.home_results(query, cx)
        };
        // A group just made is named here: this page lists no groups.
        let naming = self.ws_group_renaming.as_ref().map(|(name, _, _)| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(8.))
                .px(px(12.))
                .child(small_heading("Group name", cx))
                .children(self.group_naming(name))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .justify_center()
                    .px(px(PAGE))
                    .pt(px(PAGE))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(680.))
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(self.home_search(true, cx))
                            .children(naming)
                            .child(body),
                    ),
            )
            .child(self.home_actions(cx))
            .into_any_element()
    }

    /// With nothing typed: what was used last, then the workspaces.
    fn search_start(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.home_list("");
        let at = self.home_choice("", list.len());
        let recents = list
            .iter()
            .filter(|f| matches!(f, Found::Connection(_)))
            .count();
        let mut rows = Vec::new();
        for (n, found) in list.into_iter().enumerate() {
            // (`search_child` counts on a heading before each of the two.)
            if n == 0 || n == recents {
                let text = match found {
                    Found::Connection(_) => "Recent",
                    Found::Workspace(_) => "Workspaces",
                };
                rows.push(
                    small_heading(text, cx)
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .into_any_element(),
                );
            }
            let extra = match &found {
                Found::Connection(_) => None,
                Found::Workspace(name) => (self.workspaces.iter())
                    .find(|w| w.name == *name)
                    .and_then(|w| self.pull_badges(w, cx))
                    .map(|d| d.into_any_element()),
            };
            let keys = (n >= recents && n - recents < SHORTCUTS)
                .then(|| format!("cmd-{}", n - recents + 1));
            rows.push(self.found_row(n, found, n == at, true, extra, keys, cx));
        }
        if let Some(text) = self.terminals_running(cx) {
            let icon = IconName::Activity;
            rows.push(
                self.nav_line("home-terminals", icon, text, false, cx, |this, _, cx| {
                    this.show_local(cx)
                })
                .into_any_element(),
            );
        }
        rows.extend(self.loose_line(cx));
        div()
            .id("home-start")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.home.scroll)
            .flex()
            .flex_col()
            .pb(px(12.))
            .children(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{CARD_GAP, CARD_MIN, PAGE, cards, deep, luminance};

    #[test]
    fn cards_fill_the_window() {
        assert_eq!(cards(1000., 1.), (3, 310.));
        assert_eq!(cards(720., 1.), (2, 333.));
        // (Larger text, wider cards.)
        assert_eq!(cards(720., 1.5), (1, 680.));
        for window in [100., 310., 719., 1001., 1600., 3440.] {
            let (across, width) = cards(window, 1.);
            let used = across as f32 * (width + CARD_GAP) - CARD_GAP + 2. * PAGE;
            assert!(used <= window.max(310.) && width >= CARD_MIN, "{window}");
        }
    }

    #[test]
    fn white_reads_on_every_workspace_color() {
        for name in [
            "Shop", "Client", "Blog", "a", "b", "c", "d", "e", "f", "g", "h",
        ] {
            let c = deep(crate::icons::workspace_color(name));
            assert!(1.05 / (luminance(c) + 0.05) >= 4.5, "{name}");
        }
    }
}
