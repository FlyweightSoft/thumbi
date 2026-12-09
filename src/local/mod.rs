//! Terminals on this computer, one tab per workspace environment: each
//! shell starts in the project's folder with that environment's variables
//! and private CLI config, so several projects run side by side without
//! sharing keys. The tabs stay running while the user is elsewhere in the
//! app.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::*;

use crate::actions::{CloseTab, NewSqlTab, NextTab, PrevTab};
use crate::term::{Terminal, TerminalEvent};

/// Most panes a tab is split into.
const MAX_PANES: usize = 4;

/// What a tab's shells start with.
#[derive(Clone)]
pub struct Start {
    /// "Workspace · environment".
    pub title: String,
    pub production: bool,
    pub variables: Vec<(String, String)>,
    pub folder: Option<PathBuf>,
    /// A line typed into the first shell as soon as it is up (a script).
    pub command: Option<String>,
}

struct Tab {
    start: Start,
    /// One terminal, or several side by side.
    panes: Vec<Entity<Terminal>>,
    /// The pane last typed in.
    at: usize,
}

pub struct LocalView {
    tabs: Vec<Tab>,
    active: usize,
    /// Why the last shell didn't start.
    error: Option<String>,
    /// Give the active terminal the keyboard on the next frame.
    focus_active: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// The last terminal was closed: there is nothing left to show here.
pub struct Emptied;

impl EventEmitter<Emptied> for LocalView {}

impl Focusable for LocalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl LocalView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            error: None,
            focus_active: false,
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        }
    }

    /// How many tabs are open.
    pub fn count(&self) -> usize {
        self.tabs.len()
    }

    /// Show the terminals with the keyboard in the one in front.
    pub fn refocus(&mut self, cx: &mut Context<Self>) {
        self.focus_active = true;
        cx.notify();
    }

    fn shell(&mut self, start: &Start, cx: &mut Context<Self>) -> Option<Entity<Terminal>> {
        match crate::term::local::open(start.variables.clone(), start.folder.clone(), 80, 24) {
            Ok(shell) => {
                let terminal = cx.new(|cx| Terminal::new(shell, cx));
                self._subscriptions
                    .push(cx.subscribe(&terminal, |_, _, _: &TerminalEvent, cx| cx.notify()));
                self.error = None;
                Some(terminal)
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// A terminal for an environment, in a new tab.
    pub fn open(&mut self, start: Start, cx: &mut Context<Self>) {
        if let Some(terminal) = self.shell(&start, cx) {
            // The script is run once: another terminal for this tab is a
            // plain shell in the same place.
            let mut start = start;
            if let Some(command) = start.command.take() {
                terminal.update(cx, |terminal, cx| terminal.run_text(&command, cx));
            }
            self.tabs.push(Tab {
                start,
                panes: vec![terminal],
                at: 0,
            });
            self.active = self.tabs.len() - 1;
        }
        self.focus_active = true;
        cx.notify();
    }

    /// Another terminal for the tab in front: beside it, or in a new tab.
    fn another(&mut self, split: bool, cx: &mut Context<Self>) {
        let Some(start) = self.tabs.get(self.active).map(|t| t.start.clone()) else {
            return;
        };
        if !split {
            return self.open(start, cx);
        }
        if self.tabs[self.active].panes.len() >= MAX_PANES {
            return;
        }
        if let Some(terminal) = self.shell(&start, cx) {
            let tab = &mut self.tabs[self.active];
            tab.panes.push(terminal);
            tab.at = tab.panes.len() - 1;
        }
        self.focus_active = true;
        cx.notify();
    }

    /// ⌘W: the pane typed in when the tab is split, else the tab.
    fn close_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && tab.panes.len() > 1
        {
            // Dropping the terminal closes its shell.
            tab.panes.remove(tab.at);
            tab.at = tab.at.min(tab.panes.len() - 1);
            self.focus_active = true;
            cx.notify();
            return;
        }
        self.close_tab(self.active, cx);
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            // (⌘W with nothing open.)
            cx.emit(Emptied);
            return;
        }
        self.tabs.remove(ix);
        if self.tabs.is_empty() {
            cx.emit(Emptied);
        }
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

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, background, red) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.background,
            t.red,
        );
        let chrome = crate::theme::chrome(cx);
        let mut bar = div()
            .h(px(crate::settings::bar_h() + 4.))
            .flex_none()
            .flex()
            .items_center()
            .bg(chrome)
            .border_b_1()
            .border_color(border);
        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = ix == self.active;
            let ended = tab.panes.iter().all(|t| t.read(cx).ended());
            let production = tab.start.production;
            bar = bar.child(
                div()
                    .id(("local-tab", ix))
                    .group("local-tab")
                    .h_full()
                    .max_w(px(260.))
                    .min_w(px(110.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pl_3()
                    .pr_1p5()
                    .border_r_1()
                    .border_color(border)
                    // A production tab is marked, in front or not.
                    .when(production, |d| d.border_t_2().border_color(red))
                    .text_sm()
                    .text_color(if active { fg } else { muted })
                    .when(active, |d| d.bg(background))
                    .when(!active, |d| d.hover(|d| d.bg(fg.opacity(0.05))))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_tab(ix, cx)))
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .size(px(13.))
                            .text_color(if production { red } else { muted }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(ended, |d| d.line_through())
                            .child(tab.start.title.clone()),
                    )
                    .child(
                        div()
                            .id(("local-tab-close", ix))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_color(muted)
                            .invisible()
                            .group_hover("local-tab", |d| d.visible())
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
        let none = self.tabs.is_empty();
        let full = self
            .tabs
            .get(self.active)
            .is_none_or(|t| t.panes.len() >= MAX_PANES);
        bar.child(
            div().px_1p5().child(
                Button::new("local-new")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .disabled(none)
                    .tooltip("Another Terminal for This Profile")
                    .on_click(cx.listener(|this, _, _, cx| this.another(false, cx))),
            ),
        )
        .child(
            Button::new("local-split")
                .small()
                .label("Split")
                .disabled(full)
                .tooltip("Another Terminal Beside This One")
                .on_click(cx.listener(|this, _, _, cx| this.another(true, cx))),
        )
        .child(div().flex_1())
        .children(self.tabs.get(self.active).and_then(|tab| {
            let folder = tab.start.folder.as_ref()?;
            Some(
                div()
                    .px_3()
                    .max_w(px(360.))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(folder.to_string_lossy().to_string()),
            )
        }))
    }
}

impl Render for LocalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_active) {
            match self.tabs.get(self.active) {
                Some(tab) => tab.panes[tab.at].focus_handle(cx).focus(window, cx),
                None => self.focus.focus(window, cx),
            }
        }
        // The pane clicked into is the one typed in.
        if let Some(tab) = self.tabs.get_mut(self.active)
            && let Some(focused) = tab
                .panes
                .iter()
                .position(|t| t.focus_handle(cx).contains_focused(window, cx))
        {
            tab.at = focused;
        }
        let t = cx.theme();
        let (border, accent, muted, red) = (t.border, t.primary, t.muted_foreground, t.red);
        let body = match self.tabs.get(self.active) {
            Some(tab) => {
                let split = tab.panes.len() > 1;
                div()
                    .size_full()
                    .flex()
                    .children(tab.panes.iter().enumerate().map(|(ix, terminal)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(ix > 0, |d| d.border_l_1().border_color(border))
                            // A line over the pane typed in.
                            .when(split, |d| {
                                d.border_t_2().border_color(if ix == tab.at {
                                    accent
                                } else {
                                    border
                                })
                            })
                            .child(terminal.clone())
                    }))
                    .into_any_element()
            }
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("No terminal open. Start one from a workspace's profile.")
                .into_any_element(),
        };
        div()
            .id("local-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &NewSqlTab, _, cx| this.another(false, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, _, cx| this.close_pane(cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.step_tab(-1, cx)))
            .child(self.render_tab_bar(cx))
            .children(self.error.clone().map(|e| {
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(red)
                    .child(e)
            }))
            .child(div().flex_1().min_h_0().child(body))
    }
}
