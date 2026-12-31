//! The workspace of an SSH server: terminals and file browsers in tabs, all
//! on the one signed-in connection.

mod containers;
pub(crate) mod files;
mod live;
mod monitor;
mod projects;
mod snippets;
mod tunnels;
mod vitals;

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use crate::actions::{CloseTab, NewSqlTab, NextTab, PrevTab};
use crate::db::SavedConnection;
use crate::ssh::Session;
use crate::term::{Terminal, TerminalEvent};
use containers::{ContainersEvent, ContainersView};
use files::FilesView;
use monitor::MonitorView;
use projects::{ProjectsEvent, ProjectsView};
use tunnels::TunnelsView;

/// Most panes a terminal tab is split into.
const MAX_PANES: usize = 4;

enum Tab {
    /// One terminal, or several side by side; `usize` is the pane last
    /// typed in.
    Terminal(Vec<Entity<Terminal>>, usize),
    Files(Entity<FilesView>),
    Tunnels(Entity<TunnelsView>),
    Projects(Entity<ProjectsView>),
    Monitor(Entity<MonitorView>),
    Containers(Entity<ContainersView>),
}

pub struct ServerView {
    conn: SavedConnection,
    session: Arc<Session>,
    tabs: Vec<Tab>,
    active: usize,
    /// The server's tunnels. They keep running while their tab is closed.
    tunnels: Option<Entity<TunnelsView>>,
    /// The projects on the server, once their tab was shown.
    projects: Option<Entity<ProjectsView>>,
    snippets: Vec<snippets::Snippet>,
    /// The "Save a Snippet" bar: its name and command fields, while shown.
    snippet_form: Option<(Entity<InputState>, Entity<InputState>)>,
    snippet_problem: Option<String>,
    /// A shell is being started.
    opening: bool,
    /// Why the last shell didn't start.
    error: Option<String>,
    /// Give the active terminal the keyboard on the next frame.
    focus_active: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for ServerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ServerView {
    /// The server's profile as it is now: another window may have added to
    /// it since this one connected.
    fn profile(&self) -> crate::db::SavedConnection {
        let saved = crate::db::load_connections();
        (saved.into_iter().find(|c| c.id == self.conn.id)).unwrap_or_else(|| self.conn.clone())
    }

    /// How many terminals are open.
    pub fn terminals(&self) -> usize {
        let panes = |t: &Tab| match t {
            Tab::Terminal(panes, _) => panes.len(),
            _ => 0,
        };
        self.tabs.iter().map(panes).sum()
    }

    /// How many tunnels are open.
    pub fn tunnels_open(&self, cx: &App) -> usize {
        self.tunnels.as_ref().map_or(0, |t| t.read(cx).running())
    }

    pub fn new(conn: SavedConnection, session: Arc<Session>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            conn,
            session,
            tabs: Vec::new(),
            active: 0,
            tunnels: None,
            projects: None,
            snippets: snippets::load(),
            snippet_form: None,
            snippet_problem: None,
            opening: false,
            error: None,
            focus_active: false,
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        view.new_terminal(false, cx);
        view
    }

    /// Open another shell on the server: in a new tab, or with `split`
    /// beside the terminal in front.
    pub fn new_terminal(&mut self, split: bool, cx: &mut Context<Self>) {
        self.open_terminal(split, None, cx);
    }

    /// …and with `run`, type that line into it first.
    fn open_terminal(&mut self, split: bool, run: Option<String>, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        self.opening = true;
        self.error = None;
        cx.notify();
        let session = self.session.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let shell =
                crate::db::run_db(async move { crate::ssh::shell::open(&session, 80, 24).await })
                    .await;
            let _ = weak.update(cx, |this: &mut ServerView, cx| {
                this.opening = false;
                match shell {
                    Ok(shell) => {
                        let terminal = cx.new(|cx| Terminal::new(shell, cx));
                        if let Some(line) = &run {
                            terminal.update(cx, |terminal, cx| terminal.run_text(line, cx));
                        }
                        // The tab shows the title the shell sets.
                        this._subscriptions.push(cx.subscribe(
                            &terminal,
                            |this, from, event: &TerminalEvent, cx| match event {
                                TerminalEvent::Title => cx.notify(),
                                TerminalEvent::Typed(bytes) => this.pass_on(&from, bytes, cx),
                            },
                        ));
                        match this.tabs.get_mut(this.active) {
                            Some(Tab::Terminal(panes, at)) if split && panes.len() < MAX_PANES => {
                                let shared = panes.len() > 1 && panes[0].read(cx).shared;
                                terminal.update(cx, |terminal, _| terminal.shared = shared);
                                panes.push(terminal);
                                *at = panes.len() - 1;
                            }
                            _ => {
                                this.tabs.push(Tab::Terminal(vec![terminal], 0));
                                this.active = this.tabs.len() - 1;
                            }
                        }
                        this.focus_active = true;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Browse the server's files in a new tab.
    pub fn new_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let files = cx.new(|cx| FilesView::new(session, window, cx));
        // The tab is named after the folder shown.
        self._subscriptions
            .push(cx.observe(&files, |_, _, cx| cx.notify()));
        self.tabs.push(Tab::Files(files));
        self.active = self.tabs.len() - 1;
        self.focus_active = true;
        cx.notify();
    }

    /// Show the server's tunnels (one tab, however often it is asked for).
    pub fn show_tunnels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| matches!(t, Tab::Tunnels(_))) {
            return self.show_tab(ix, cx);
        }
        let tunnels = match &self.tunnels {
            Some(tunnels) => tunnels.clone(),
            None => {
                let session = self.session.clone();
                let conn = self.profile();
                let tunnels = cx.new(|cx| TunnelsView::new(&conn, session, window, cx));
                // The tab counts the open ones.
                self._subscriptions
                    .push(cx.observe(&tunnels, |_, _, cx| cx.notify()));
                self.tunnels = Some(tunnels.clone());
                tunnels
            }
        };
        self.tabs.push(Tab::Tunnels(tunnels));
        self.active = self.tabs.len() - 1;
        self.focus_active = true;
        cx.notify();
    }

    /// Show the projects on the server (one tab, as the tunnels).
    pub fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let projects = match &self.projects {
            Some(projects) => {
                // Workspaces may have come and gone since.
                projects.update(cx, |view, cx| view.refresh(window, cx));
                projects.clone()
            }
            None => {
                let conn = self.profile();
                let projects = cx.new(|cx| ProjectsView::new(&conn, window, cx));
                self._subscriptions.push(cx.subscribe(
                    &projects,
                    |this, _, event: &ProjectsEvent, cx| match event {
                        ProjectsEvent::TerminalHere(folder) => {
                            this.open_terminal(false, Some(projects::cd_command(folder)), cx)
                        }
                    },
                ));
                self.projects = Some(projects.clone());
                projects
            }
        };
        if let Some(ix) = self.tabs.iter().position(|t| matches!(t, Tab::Projects(_))) {
            return self.show_tab(ix, cx);
        }
        self.tabs.push(Tab::Projects(projects));
        self.active = self.tabs.len() - 1;
        self.focus_active = true;
        cx.notify();
    }

    /// Show how the server is doing (one tab; it reads only while shown).
    pub fn show_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| matches!(t, Tab::Monitor(_))) {
            return self.show_tab(ix, cx);
        }
        let session = self.session.clone();
        let monitor = cx.new(|cx| MonitorView::new(session, window, cx));
        self.tabs.push(Tab::Monitor(monitor));
        self.show_tab(self.tabs.len() - 1, cx);
    }

    /// Show the server's containers (one tab, as the monitor).
    pub fn show_containers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = (self.tabs.iter()).position(|t| matches!(t, Tab::Containers(_))) {
            return self.show_tab(ix, cx);
        }
        let session = self.session.clone();
        let containers = cx.new(|cx| ContainersView::new(session, window, cx));
        self._subscriptions.push(cx.subscribe(
            &containers,
            |this, _, event: &ContainersEvent, cx| match event {
                ContainersEvent::Terminal(command) => {
                    this.open_terminal(false, Some(command.clone()), cx)
                }
            },
        ));
        self.tabs.push(Tab::Containers(containers));
        self.show_tab(self.tabs.len() - 1, cx);
    }

    /// The panes of the tab in front all get what is typed in one of them.
    fn typing_in_all(&self, cx: &App) -> bool {
        matches!(self.tabs.get(self.active), Some(Tab::Terminal(panes, _))
            if panes.len() > 1 && panes.iter().all(|t| t.read(cx).shared))
    }

    fn type_in_all(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(panes, _)) = self.tabs.get(self.active) {
            for terminal in panes {
                terminal.update(cx, |terminal, _| terminal.shared = on);
            }
            self.focus_active = true;
            cx.notify();
        }
    }

    /// Something was typed into a pane that shares it with those beside it.
    fn pass_on(&mut self, from: &Entity<Terminal>, bytes: &[u8], cx: &mut Context<Self>) {
        let beside = self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(panes, _) if panes.contains(from) => Some(panes.clone()),
            _ => None,
        });
        for terminal in beside.unwrap_or_default() {
            if terminal != *from {
                terminal.update(cx, |terminal, cx| terminal.receive(bytes.to_vec(), cx));
            }
        }
    }

    /// Type a snippet into the terminal in front.
    fn run_snippet(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(snippet) = self.snippets.get(ix) else {
            return;
        };
        match self.tabs.get(self.active) {
            Some(Tab::Terminal(panes, at)) => {
                let command = snippet.command.clone();
                panes[*at].update(cx, |terminal, cx| terminal.run_text(&command, cx));
                self.error = None;
                self.focus_active = true;
            }
            _ => self.error = Some("Show a terminal tab to run a snippet in.".to_string()),
        }
        cx.notify();
    }

    fn remove_snippet(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.snippets.len() {
            let gone = self.snippets.remove(ix);
            // (From the list as it is now: another window may have added.)
            self.snippets = snippets::load();
            self.snippets.retain(|s| *s != gone);
            self.error = snippets::save(&self.snippets).err();
            cx.notify();
        }
    }

    /// Show the bar that adds a snippet.
    fn ask_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name (optional)"));
        let command = cx.new(|cx| InputState::new(window, cx).placeholder("Command"));
        for input in [&name, &command] {
            self._subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, ev: &InputEvent, _, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        this.save_snippet(cx);
                    }
                },
            ));
        }
        command.read(cx).focus_handle(cx).focus(window, cx);
        self.snippet_form = Some((name, command));
        self.snippet_problem = None;
        cx.notify();
    }

    fn save_snippet(&mut self, cx: &mut Context<Self>) {
        let Some((name, command)) = &self.snippet_form else {
            return;
        };
        let (name, command) = (
            name.read(cx).value().to_string(),
            command.read(cx).value().to_string(),
        );
        // (To the list as it is now: another window may have changed it.)
        self.snippets = snippets::load();
        match snippets::put(&mut self.snippets, &name, &command)
            .and_then(|()| snippets::save(&self.snippets))
        {
            Ok(()) => {
                self.snippet_form = None;
                self.snippet_problem = None;
                self.focus_active = true;
            }
            Err(e) => self.snippet_problem = Some(e),
        }
        cx.notify();
    }

    fn render_snippet_form(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, command) = self.snippet_form.as_ref()?;
        let t = cx.theme();
        let (red, border) = (t.red, t.border);
        let chrome = crate::theme::chrome(cx);
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(chrome)
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .w(px(180.))
                        .flex_none()
                        .child(Input::new(name).small()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(crate::settings::editor_font())
                        .child(Input::new(command).small()),
                )
                .children(
                    self.snippet_problem
                        .clone()
                        .map(|problem| div().flex_none().text_sm().text_color(red).child(problem)),
                )
                .child(
                    Button::new("snippet-cancel")
                        .label("Cancel")
                        .cancel()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.snippet_form = None;
                            this.snippet_problem = None;
                            this.focus_active = true;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("snippet-save")
                        .small()
                        .primary()
                        .label("Save Snippet")
                        .on_click(cx.listener(|this, _, _, cx| this.save_snippet(cx))),
                )
                .into_any_element(),
        )
    }

    /// ⌘W: the pane typed in when the tab is split, else the whole tab.
    fn close_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(panes, at)) = self.tabs.get_mut(self.active)
            && panes.len() > 1
        {
            // Dropping the terminal closes its shell.
            panes.remove(*at);
            *at = (*at).min(panes.len() - 1);
            if let [alone] = panes.as_slice() {
                alone.update(cx, |terminal, _| terminal.shared = false);
            }
            self.focus_active = true;
            cx.notify();
            return;
        }
        self.close_tab(self.active, cx);
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        // Dropping the terminal closes its shell.
        self.tabs.remove(ix);
        if self.active > ix || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.focus_active = true;
        cx.notify();
    }

    fn show_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.focus_active = true;
            cx.notify();
        }
    }

    fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            self.show_tab((self.active as isize + by).rem_euclid(n) as usize, cx);
        }
    }

    fn tab_title(&self, ix: usize, cx: &App) -> String {
        match &self.tabs[ix] {
            Tab::Terminal(panes, at) => match panes[*at].read(cx).title() {
                Some(title) => title.to_string(),
                None => format!("{}@{}", self.conn.user, self.conn.host),
            },
            Tab::Files(files) => files.read(cx).title(),
            Tab::Tunnels(tunnels) => match tunnels.read(cx).running() {
                0 => "Tunnels".to_string(),
                n => format!("Tunnels ({n})"),
            },
            Tab::Projects(_) => "Projects".to_string(),
            Tab::Monitor(_) => "Monitor".to_string(),
            Tab::Containers(_) => "Containers".to_string(),
        }
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, background) =
            (t.foreground, t.muted_foreground, t.border, t.background);
        let chrome = crate::theme::chrome(cx);
        let mut bar = div()
            .h(px(crate::settings::bar_h() + 4.))
            .flex_none()
            .flex()
            .items_center()
            .bg(chrome)
            .border_b_1()
            .border_color(border);
        for ix in 0..self.tabs.len() {
            let active = ix == self.active;
            let (ended, icon) = match &self.tabs[ix] {
                Tab::Terminal(panes, _) => (
                    panes.iter().all(|t| t.read(cx).ended()),
                    IconName::SquareTerminal,
                ),
                Tab::Files(_) | Tab::Tunnels(_) | Tab::Projects(_) => (false, IconName::Folder),
                Tab::Monitor(_) => (false, IconName::Activity),
                Tab::Containers(_) => (false, IconName::Container),
            };
            let title = self.tab_title(ix, cx);
            bar = bar.child(
                div()
                    .id(("term-tab", ix))
                    .group("term-tab")
                    .h_full()
                    .max_w(px(220.))
                    .min_w(px(96.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pl_3()
                    .pr_1p5()
                    .border_r_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(if active { fg } else { muted })
                    .when(active, |d| d.bg(background))
                    .when(!active, |d| d.hover(|d| d.bg(fg.opacity(0.05))))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_tab(ix, cx)))
                    .child(Icon::new(icon).size(px(12.)).text_color(muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(ended, |d| d.line_through())
                            .child(title),
                    )
                    .child(
                        div()
                            .id(("term-tab-close", ix))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_color(muted)
                            .invisible()
                            .group_hover("term-tab", |d| d.visible())
                            .when(active, |d| d.visible())
                            .hover(|d| d.bg(fg.opacity(0.1)).text_color(fg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, cx);
                            }))
                            .child(Icon::new(IconName::Close).size(px(10.))),
                    ),
            );
        }
        bar.child(
            div().px_1p5().child(
                Button::new("term-new")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .disabled(self.opening)
                    .tooltip("New Terminal")
                    .on_click(cx.listener(|this, _, _, cx| this.new_terminal(false, cx))),
            ),
        )
        .child(
            Button::new("term-split")
                .small()
                .label("Split")
                .disabled(
                    self.opening
                        || !matches!(
                            self.tabs.get(self.active),
                            Some(Tab::Terminal(panes, _)) if panes.len() < MAX_PANES
                        ),
                )
                .tooltip("Another Terminal Beside This One")
                .on_click(cx.listener(|this, _, _, cx| this.new_terminal(true, cx))),
        )
        .when(
            matches!(self.tabs.get(self.active), Some(Tab::Terminal(panes, _)) if panes.len() > 1),
            |bar| {
                let on = self.typing_in_all(cx);
                bar.child(
                    div().pl_1p5().child(
                        Button::new("term-type-in-all")
                            .small()
                            .label("Type in All")
                            .selected(on)
                            .tooltip("Send What You Type to Every Pane of This Tab")
                            .on_click(cx.listener(move |this, _, _, cx| this.type_in_all(!on, cx))),
                    ),
                )
            },
        )
        .child(div().flex_1())
        .child(
            Button::new("monitor-show")
                .small()
                .label("Monitor")
                .tooltip("Processor, Memory, Disks, Processes and Ports")
                .on_click(cx.listener(|this, _, window, cx| this.show_monitor(window, cx))),
        )
        .child(div().w(px(6.)))
        .child(
            Button::new("containers-show")
                .small()
                .label("Containers")
                .tooltip("Docker or Podman on the Server")
                .on_click(cx.listener(|this, _, window, cx| this.show_containers(window, cx))),
        )
        .child(div().w(px(6.)))
        .child({
            let this = cx.entity();
            let list = self.snippets.clone();
            Button::new("snippets")
                .small()
                .label("Snippets")
                .dropdown_caret(true)
                .tooltip("Run a Saved Command in the Terminal")
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.scrollable(true).max_h(px(420.));
                    for (ix, snippet) in list.iter().enumerate() {
                        let this = this.clone();
                        menu = menu.item(PopupMenuItem::new(snippet.name.clone()).on_click(
                            move |_, _, cx| this.update(cx, |view, cx| view.run_snippet(ix, cx)),
                        ));
                    }
                    if !list.is_empty() {
                        menu = menu.item(PopupMenuItem::separator());
                    }
                    let add = this.clone();
                    menu = menu.item(PopupMenuItem::new("Save a Snippet…").on_click(
                        move |_, window, cx| {
                            add.update(cx, |view, cx| view.ask_snippet(window, cx))
                        },
                    ));
                    for (ix, snippet) in list.iter().enumerate() {
                        let this = this.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("Remove “{}”", snippet.name)).on_click(
                                move |_, _, cx| {
                                    this.update(cx, |view, cx| view.remove_snippet(ix, cx))
                                },
                            ),
                        );
                    }
                    menu
                })
        })
        .child(div().w(px(6.)))
        .child(
            Button::new("projects-show")
                .small()
                .label("Projects")
                .tooltip("The Workspaces on This Server and Where Each Lives")
                .on_click(cx.listener(|this, _, window, cx| this.show_projects(window, cx))),
        )
        .child(div().w(px(6.)))
        .child(
            Button::new("tunnels-show")
                .small()
                .label("Tunnels")
                .tooltip("Forward Local Ports Through the Server")
                .on_click(cx.listener(|this, _, window, cx| this.show_tunnels(window, cx))),
        )
        .child(
            div().px_2().child(
                Button::new("files-new")
                    .small()
                    .icon(IconName::Folder)
                    .label("Files")
                    .tooltip("Browse the Server's Files")
                    .on_click(cx.listener(|this, _, window, cx| this.new_files(window, cx))),
            ),
        )
    }

    /// Shown instead of a terminal: none open, one starting, or why not.
    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, red) = (t.muted_foreground, t.red);
        let message = if self.opening {
            "Starting a shell…".to_string()
        } else {
            "No terminal open.".to_string()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_sm()
            .text_color(muted)
            .child(message)
            .children(
                self.error
                    .clone()
                    .map(|e| div().max_w(px(460.)).text_center().text_color(red).child(e)),
            )
            .when(!self.opening, |d| {
                d.child(
                    Button::new("term-new-empty")
                        .small()
                        .primary()
                        .label("New Terminal")
                        .on_click(cx.listener(|this, _, _, cx| this.new_terminal(false, cx))),
                )
            })
    }
}

/// Shown where a tab's script has stopped: why, and a way to try again.
fn stopped(
    id: &'static str,
    why: String,
    again: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(div().max_w(px(520.)).text_center().child(why))
        .child(Button::new(id).small().label("Try Again").on_click(again))
}

impl Render for ServerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_active) {
            match self.tabs.get(self.active) {
                Some(Tab::Terminal(panes, at)) => panes[*at].focus_handle(cx).focus(window, cx),
                Some(Tab::Files(files)) => files.focus_handle(cx).focus(window, cx),
                Some(Tab::Tunnels(tunnels)) => tunnels.focus_handle(cx).focus(window, cx),
                Some(Tab::Projects(projects)) => projects.focus_handle(cx).focus(window, cx),
                Some(Tab::Monitor(monitor)) => monitor.focus_handle(cx).focus(window, cx),
                Some(Tab::Containers(list)) => list.focus_handle(cx).focus(window, cx),
                None => self.focus.focus(window, cx),
            }
        }
        // The pane clicked into is the one typed in.
        if let Some(Tab::Terminal(panes, at)) = self.tabs.get_mut(self.active)
            && let Some(focused) = panes
                .iter()
                .position(|t| t.focus_handle(cx).contains_focused(window, cx))
        {
            *at = focused;
        }
        let (border, accent) = (cx.theme().border, cx.theme().primary);
        let all = self.typing_in_all(cx);
        let body = match self.tabs.get(self.active) {
            Some(Tab::Terminal(panes, at)) => {
                let split = panes.len() > 1;
                div()
                    .size_full()
                    .flex()
                    .children(panes.iter().enumerate().map(|(ix, terminal)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(ix > 0, |d| d.border_l_1().border_color(border))
                            // A line over the pane typed in.
                            .when(split, |d| {
                                d.border_t_2().border_color(if all || ix == *at {
                                    accent
                                } else {
                                    border
                                })
                            })
                            .child(terminal.clone())
                    }))
                    .into_any_element()
            }
            Some(Tab::Files(files)) => files.clone().into_any_element(),
            Some(Tab::Tunnels(tunnels)) => tunnels.clone().into_any_element(),
            Some(Tab::Projects(projects)) => projects.clone().into_any_element(),
            Some(Tab::Monitor(monitor)) => monitor.clone().into_any_element(),
            Some(Tab::Containers(list)) => list.clone().into_any_element(),
            None => self.render_empty(cx).into_any_element(),
        };
        div()
            .id("server-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &NewSqlTab, _, cx| this.new_terminal(false, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| this.close_pane(cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.step_tab(-1, cx)))
            .child(self.render_tab_bar(cx))
            .children(self.render_snippet_form(cx))
            .children(
                // (With no tab open the empty screen shows the error itself.)
                self.error
                    .clone()
                    .filter(|_| !self.tabs.is_empty())
                    .map(|e| {
                        div()
                            .flex_none()
                            .px_3()
                            .py_1()
                            .text_sm()
                            .text_color(cx.theme().red)
                            .child(e)
                    }),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
