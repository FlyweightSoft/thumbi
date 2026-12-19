//! The workspace of a Kubernetes cluster: a resource browser (see
//! [`browser`]) and a console, a command box and what the commands
//! answered. The cluster and the namespace are the app's; commands cannot
//! point anywhere else. Anything that changes the cluster is asked about
//! first, and on a production cluster by typing its name.

mod browser;
mod changes;
mod dock;
mod logs;
mod overview;

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use super::Cluster;
use super::dashboard::{self, Access, DashboardSession};
use super::executor::{self, CommandOutput};
use super::manifests::{ManifestEvent, ManifestPanel};
use super::parser::{self, Command};
use super::record::Environment;
use super::safety::{self, Severity};
use crate::theme::TextCaption as _;
use browser::Browser;
use dock::{Action, Dock};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Selectable as _};

/// What the workspace shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Browse,
    Console,
}

/// The namespace that means "every namespace".
const ALL: &str = "*";
/// Older answers are dropped once this many lines are kept.
const MAX_LINES: usize = 20_000;
const ROW_H: f32 = 20.;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The command of entry `usize` (an index into `entries`).
    Prompt(usize),
    Head,
    Text,
    Good,
    Bad,
    Note,
}

#[derive(Clone)]
struct Line {
    kind: Kind,
    text: SharedString,
}

/// One command and its answer.
struct Entry {
    id: usize,
    namespace: String,
    command: String,
    out: Vec<(Kind, String)>,
    running: bool,
    /// An apply's manifest and the file it came from, for Run Again.
    applied: Option<(String, Option<std::path::PathBuf>)>,
}

/// A command that changes the cluster, waiting for a yes.
struct Pending {
    command: Command,
    text: String,
    /// The manifest of an `apply`.
    body: Option<String>,
    summary: String,
    /// Where it runs (a browser row's own namespace, or the selected one).
    namespace: String,
    /// Not a command: a shell or a copy into a container.
    action: Option<Action>,
    /// The file an apply's manifest was read from.
    source: Option<std::path::PathBuf>,
}

pub struct ClusterView {
    cluster: Arc<Cluster>,
    namespace: String,
    mode: Mode,
    browser: Browser,
    dock: Dock,
    edit: changes::EditState,
    /// Made on the first frame (an input needs the window).
    input: Option<Entity<InputState>>,
    confirm_input: Option<Entity<InputState>>,
    history: Vec<String>,
    /// Where up / down is in `history` (None = a new line).
    history_at: Option<usize>,
    entries: Vec<Entry>,
    lines: Vec<Line>,
    next_id: usize,
    pending: Option<Pending>,
    /// The manifest folder beside the output (made when first shown).
    manifests: Option<Entity<ManifestPanel>>,
    show_manifests: bool,
    /// The dashboard's local proxy, while it runs.
    dashboard: Option<DashboardSession>,
    dashboard_busy: bool,
    /// Asking whether an admin account may be created for the dashboard.
    dashboard_ask: bool,
    scroll: UniformListScrollHandle,
    /// Give the command box (or the confirmation) the keyboard next frame.
    focus_input: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ClusterView {
    /// How many pod shells are open, and how many ports are forwarded.
    pub fn open_work(&self) -> (usize, usize) {
        let shells = (self.dock.tabs.iter())
            .filter(|t| matches!(t, dock::DockTab::Shell { .. }))
            .count();
        (shells, self.dock.forwards.len())
    }

    /// A manifest is open with changes not saved.
    pub fn unsaved(&self, cx: &App) -> bool {
        self.manifests
            .as_ref()
            .is_some_and(|m| m.read(cx).dirty(cx))
    }
}

impl Focusable for ClusterView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A table as lines of padded columns (the header first).
fn table_lines(headers: &[String], rows: &[Vec<String>]) -> Vec<String> {
    let columns = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut widths = vec![0usize; columns];
    for row in std::iter::once(headers).chain(rows.iter().map(Vec::as_slice)) {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let format = |row: &[String]| {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            line.push_str(cell);
            if i + 1 < row.len() {
                let pad = widths[i] - cell.chars().count() + 2;
                line.extend(std::iter::repeat_n(' ', pad));
            }
        }
        line
    };
    std::iter::once(headers)
        .chain(rows.iter().map(Vec::as_slice))
        .map(format)
        .collect()
}

/// An answer as the lines shown for it.
fn output_lines(output: CommandOutput) -> Vec<(Kind, String)> {
    let text = |body: String| {
        body.trim_end()
            .lines()
            .map(|l| (Kind::Text, l.to_string()))
            .collect::<Vec<_>>()
    };
    match output {
        CommandOutput::Table { headers, rows } => {
            if rows.is_empty() {
                return vec![(Kind::Note, "Nothing found.".to_string())];
            }
            let count = rows.len();
            let mut lines: Vec<_> = table_lines(&headers, &rows)
                .into_iter()
                .enumerate()
                .map(|(i, l)| (if i == 0 { Kind::Head } else { Kind::Text }, l))
                .collect();
            lines.push((
                Kind::Note,
                format!("{count} {}", if count == 1 { "row" } else { "rows" }),
            ));
            lines
        }
        CommandOutput::Yaml { body } | CommandOutput::Text { body } => {
            let lines = text(body);
            if lines.is_empty() {
                vec![(Kind::Note, "(empty)".to_string())]
            } else {
                lines
            }
        }
        CommandOutput::Ok { message } => vec![(Kind::Good, message)],
    }
}

impl ClusterView {
    pub fn new(cluster: Arc<Cluster>, cx: &mut Context<Self>) -> Self {
        let namespace = cluster.record.default_namespace.clone();
        let mut view = Self {
            cluster,
            namespace,
            mode: Mode::Browse,
            browser: Browser::new(cx),
            dock: Dock::new(),
            edit: Default::default(),
            input: None,
            confirm_input: None,
            history: Vec::new(),
            history_at: None,
            entries: Vec::new(),
            lines: Vec::new(),
            next_id: 0,
            pending: None,
            manifests: None,
            show_manifests: false,
            dashboard: None,
            dashboard_busy: false,
            dashboard_ask: false,
            scroll: UniformListScrollHandle::new(),
            focus_input: true,
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        // Something to look at, and proof the sign-in works.
        view.start_browser(cx);
        view
    }

    fn is_prod(&self) -> bool {
        self.cluster.record.environment.is_prod()
    }

    fn namespace_label(&self) -> String {
        if self.namespace == ALL {
            "All namespaces".to_string()
        } else {
            self.namespace.clone()
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("get pods · describe deploy NAME · logs POD --tail 100 · help")
        });
        self._subscriptions.push(cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.submit(window, cx);
                }
            },
        ));
        self.input = Some(input);
        let name = self.cluster.record.name.clone();
        let confirm = cx.new(|cx| InputState::new(window, cx).placeholder(name));
        self._subscriptions.push(cx.subscribe_in(
            &confirm,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.confirm(window, cx),
                // The Run button follows what is typed.
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));
        self.confirm_input = Some(confirm);
    }

    fn set_input(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.input {
            input.update(cx, |s, cx| s.set_value(text, window, cx));
        }
    }

    /// Up / down in the command box walk through earlier commands.
    fn step_history(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.is_empty() {
            return;
        }
        let at = match (self.history_at, back) {
            (None, true) => Some(self.history.len() - 1),
            (None, false) => None,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) => (i + 1 < self.history.len()).then_some(i + 1),
        };
        self.history_at = at;
        let text = at.map(|i| self.history[i].clone()).unwrap_or_default();
        self.set_input(text, window, cx);
    }

    fn rebuild(&mut self) {
        // Keep what fits, newest first.
        let mut kept = 0;
        let mut first = self.entries.len();
        for (ix, entry) in self.entries.iter().enumerate().rev() {
            kept += entry.out.len() + 2;
            if kept > MAX_LINES && ix + 1 < self.entries.len() {
                break;
            }
            first = ix;
        }
        self.entries.drain(..first);
        self.lines.clear();
        for (ix, entry) in self.entries.iter().enumerate() {
            let place = if entry.namespace == ALL {
                "all namespaces"
            } else {
                &entry.namespace
            };
            self.lines.push(Line {
                kind: Kind::Prompt(ix),
                text: format!("{place} ❯ {}", entry.command).into(),
            });
            if entry.running {
                self.lines.push(Line {
                    kind: Kind::Note,
                    text: "Running…".into(),
                });
            }
            for (kind, text) in &entry.out {
                self.lines.push(Line {
                    kind: *kind,
                    text: text.clone().into(),
                });
            }
            self.lines.push(Line {
                kind: Kind::Text,
                text: "".into(),
            });
        }
        if !self.lines.is_empty() {
            self.scroll
                .scroll_to_item(self.lines.len() - 1, ScrollStrategy::Bottom);
        }
    }

    /// Show `command` with a ready answer (a mistake, a refusal).
    fn answer(&mut self, command: String, out: Vec<(Kind, String)>, cx: &mut Context<Self>) {
        self.entries.push(Entry {
            id: self.next_id,
            namespace: self.namespace.clone(),
            command,
            out,
            running: false,
            applied: None,
        });
        self.next_id += 1;
        self.rebuild();
        cx.notify();
    }

    /// Read a typed command: run it, or ask first when it changes things.
    fn start(&mut self, text: String, cx: &mut Context<Self>) {
        let command = match parser::parse(&text) {
            Ok(command) => command,
            Err(e) => return self.answer(text, vec![(Kind::Bad, e.to_string())], cx),
        };
        if matches!(command, Command::Apply { .. }) {
            return self.answer(
                text,
                vec![(
                    Kind::Bad,
                    "Use the Apply File… button to apply a manifest.".to_string(),
                )],
                cx,
            );
        }
        if safety::classify(&command) == Severity::Destructive {
            if self.read_only() {
                return self.answer(
                    text,
                    vec![(
                        Kind::Bad,
                        "This connection is read-only: it never changes the cluster. (Edit the connection to change that.)".to_string(),
                    )],
                    cx,
                );
            }
            let namespace = self.namespace.clone();
            return self.ask(command, text, namespace, cx);
        }
        self.run(text, command, None, cx);
    }

    /// Ask before `command` runs in `namespace`.
    fn ask(&mut self, command: Command, text: String, namespace: String, cx: &mut Context<Self>) {
        if self.read_only() {
            self.browser.note = Some((
                false,
                "This connection is read-only: it never changes the cluster.".into(),
            ));
            cx.notify();
            return;
        }
        let summary = safety::summarize(&command, &namespace);
        self.pending = Some(Pending {
            command,
            text,
            body: None,
            summary,
            namespace,
            action: None,
            source: None,
        });
        self.focus_input = true;
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &self.input else {
            return;
        };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() || self.pending.is_some() {
            return;
        }
        self.set_input(String::new(), window, cx);
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        self.history_at = None;
        if text == "clear" {
            return self.clear(cx);
        }
        self.start(text, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.retain(|e| e.running);
        self.rebuild();
        cx.notify();
    }

    fn run(
        &mut self,
        text: String,
        command: Command,
        body: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let namespace = self.namespace.clone();
        self.run_in(text, command, body, namespace, cx);
    }

    fn run_in(
        &mut self,
        text: String,
        command: Command,
        body: Option<String>,
        namespace: String,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(Entry {
            id,
            namespace: namespace.clone(),
            command: text,
            out: Vec::new(),
            running: true,
            applied: body.clone().map(|b| (b, None)),
        });
        self.rebuild();
        cx.notify();
        let client = self.cluster.client.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(async move {
                executor::execute(client, &namespace, command, body)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                // From the browser: say what happened there, and look again.
                if this.mode == Mode::Browse {
                    this.browser.note = Some(match &result {
                        Ok(CommandOutput::Ok { message }) => (true, message.clone()),
                        Ok(_) => (true, "Done.".to_string()),
                        Err(e) => (false, e.lines().next().unwrap_or_default().to_string()),
                    });
                    this.load_table(false, cx);
                    this.load_details(false, cx);
                    this.load_counts(cx);
                }
                // (Gone when the output was cleared meanwhile.)
                if let Some(entry) = this.entries.iter_mut().find(|e| e.id == id) {
                    entry.running = false;
                    entry.out = match result {
                        Ok(output) => output_lines(output),
                        Err(e) => e.lines().map(|l| (Kind::Bad, l.to_string())).collect(),
                    };
                }
                this.rebuild();
                cx.notify();
            });
        })
        .detach();
    }

    /// What has to be typed before a change runs: the cluster's name on
    /// production, the namespace it touches on staging (or the cluster's
    /// name for a cluster-wide change); nothing on development.
    fn confirm_word(&self) -> Option<String> {
        let name = self.cluster.record.name.clone();
        match self.cluster.record.environment {
            Environment::Prod => Some(name),
            Environment::Staging => Some(
                self.pending
                    .as_ref()
                    .map(|p| p.namespace.clone())
                    .filter(|ns| !ns.is_empty() && ns != ALL)
                    .unwrap_or(name),
            ),
            Environment::Dev => None,
        }
    }

    /// The word was typed, or none is asked for.
    fn confirmed(&self, cx: &App) -> bool {
        match self.confirm_word() {
            None => true,
            Some(word) => self
                .confirm_input
                .as_ref()
                .is_some_and(|i| i.read(cx).value().trim() == word),
        }
    }

    fn read_only(&self) -> bool {
        self.cluster.record.read_only
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.confirmed(cx) {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        if let Some(input) = &self.confirm_input {
            input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.focus_input = true;
        if let Some(action) = pending.action {
            return self.run_action(action, cx);
        }
        self.run_in(
            pending.text,
            pending.command,
            pending.body,
            pending.namespace,
            cx,
        );
        if let (Some(source), Some(entry)) = (pending.source, self.entries.last_mut())
            && let Some((_, from)) = entry.applied.as_mut()
        {
            *from = Some(source);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.take().is_some() {
            if let Some(input) = &self.confirm_input {
                input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            }
            self.focus_input = true;
            cx.notify();
        }
    }

    /// Open the Kubernetes Dashboard in the browser, through a local proxy.
    fn open_dashboard(&mut self, access: Access, cx: &mut Context<Self>) {
        if self.dashboard_busy {
            return;
        }
        self.dashboard_ask = false;
        // Still running: show it again.
        if let Some(session) = self.dashboard.as_ref().filter(|s| s.alive()) {
            cx.open_url(&session.url);
            return;
        }
        self.dashboard = None;
        self.dashboard_busy = true;
        cx.notify();
        let client = self.cluster.client.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let opened = crate::db::run_db(async move {
                dashboard::open(client, access)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                this.dashboard_busy = false;
                match opened {
                    Ok(session) => {
                        cx.open_url(&session.url);
                        this.dashboard = Some(session);
                        this.answer(
                            "open dashboard".to_string(),
                            vec![(
                                Kind::Good,
                                "The dashboard is open in the browser. Its proxy runs until you disconnect."
                                    .to_string(),
                            )],
                            cx,
                        );
                    }
                    // No admin account to sign in with: ask before making one.
                    Err(e) if e.contains(dashboard::NEEDS_ACCOUNT) => {
                        this.dashboard_ask = true;
                        this.focus_input = true;
                        cx.notify();
                    }
                    Err(e) => this.answer(
                        "open dashboard".to_string(),
                        e.lines().map(|l| (Kind::Bad, l.to_string())).collect(),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// The question before an admin account is made for the dashboard.
    fn render_dashboard_ask(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, red) = (t.foreground, t.muted_foreground, t.red);
        let word = self.confirm_word();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(red.opacity(0.1))
            .border_t_1()
            .border_color(red.opacity(0.5))
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(fg)
                    .child(
                        "The dashboard has no admin account to sign in with. Create the ServiceAccount “thumbi-admin” with cluster-admin rights? It stays in the cluster.",
                    ),
            )
            .when_some(word, |d, word| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(muted)
                        .child(format!("Type “{word}”")),
                )
                .children(self.confirm_input.as_ref().map(|input| {
                    div()
                        .w(px(180.))
                        .flex_none()
                        .child(Input::new(input).small())
                }))
            })
            .child(
                Button::new("dash-cancel")
                    .label("Cancel")
                    .cancel()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dashboard_ask = false;
                        this.focus_input = true;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("dash-limited")
                    .small()
                    .label("Use Limited Access")
                    .tooltip("Sign In as the Dashboard's Own Account; Creates Nothing")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_dashboard(Access::Limited, cx)
                    })),
            )
            .child(
                Button::new("dash-create")
                    .small()
                    .danger()
                    .label("Create Admin Account")
                    .disabled(!self.confirmed(cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(input) = &this.confirm_input {
                            input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        }
                        this.open_dashboard(Access::CreateAdmin, cx)
                    })),
            )
    }

    fn toggle_manifests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.manifests.is_none() {
            let panel = cx.new(|cx| ManifestPanel::new(window, cx));
            self._subscriptions
                .push(cx.subscribe(&panel, |this, _, ev: &ManifestEvent, cx| {
                    let ManifestEvent::Apply { name, body } = ev;
                    this.ask_apply(name.clone(), body.clone(), None, cx);
                }));
            self.manifests = Some(panel);
        }
        self.show_manifests = !self.show_manifests;
        cx.notify();
    }

    /// Ask before applying a manifest (a picked file, or the editor's text).
    fn ask_apply(
        &mut self,
        name: String,
        body: String,
        source: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() {
            return;
        }
        if self.read_only() {
            return self.answer(
                format!("apply {name}"),
                vec![(
                    Kind::Bad,
                    "This connection is read-only: it never changes the cluster.".to_string(),
                )],
                cx,
            );
        }
        let documents = body.split("\n---").filter(|d| !d.trim().is_empty()).count();
        let target = if self.namespace == ALL {
            "all namespaces".to_string()
        } else {
            format!("namespace '{}'", self.namespace)
        };
        self.pending = Some(Pending {
            command: Command::Apply {
                paste_id: name.clone(),
            },
            text: format!("apply {name}"),
            body: Some(body),
            namespace: self.namespace.clone(),
            action: None,
            source,
            summary: format!(
                "APPLY '{name}' ({documents} {}) into {target}",
                if documents == 1 {
                    "document"
                } else {
                    "documents"
                }
            ),
        });
        self.focus_input = true;
        cx.notify();
    }

    /// "Apply File…": pick a manifest, then ask before applying it.
    fn apply_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Apply".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let source = path.clone();
            let body = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let text = format!("apply {name}");
                match body {
                    Ok(body) => this.ask_apply(name.clone(), body, Some(source), cx),
                    Err(e) => this.answer(
                        text,
                        vec![(Kind::Bad, format!("Could not read the file: {e}"))],
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn copy_entry(&self, ix: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.get(ix) {
            let text = entry
                .out
                .iter()
                .map(|(_, l)| l.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn run_again(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        if let Some(entry) = self.entries.get(ix) {
            let text = entry.command.clone();
            match (text.strip_prefix("apply "), entry.applied.clone()) {
                // An applied file: read again (it may have changed), else
                // the manifest as it was.
                (Some(name), Some((body, source))) => {
                    let body = source
                        .as_ref()
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .unwrap_or(body);
                    self.ask_apply(name.to_string(), body, source, cx);
                }
                (Some(_), None) => {}
                (None, _) => self.start(text, cx),
            }
        }
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, red, green, accent) =
            (t.foreground, t.muted_foreground, t.red, t.green, t.primary);
        let Some(line) = self.lines.get(ix) else {
            return div().h(px(ROW_H)).into_any_element();
        };
        let row = div()
            .id(("kube-line", ix))
            .group("kube-line")
            .h(px(ROW_H))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .font_family(crate::settings::editor_font())
            .whitespace_nowrap();
        let text = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(line.text.clone());
        match line.kind {
            Kind::Prompt(entry) => row
                .child(text.text_color(accent).font_weight(FontWeight::MEDIUM))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .invisible()
                        .group_hover("kube-line", |d| d.visible())
                        .child(
                            Button::new(("kube-again", ix))
                                .ghost()
                                .xsmall()
                                .label("Run Again")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.run_again(entry, cx)),
                                ),
                        )
                        .child(
                            Button::new(("kube-copy", ix))
                                .ghost()
                                .xsmall()
                                .label("Copy")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.copy_entry(entry, cx)),
                                ),
                        ),
                )
                .into_any_element(),
            Kind::Head => row
                .child(text.text_color(muted).font_weight(FontWeight::MEDIUM))
                .into_any_element(),
            Kind::Text => row.child(text.text_color(fg)).into_any_element(),
            Kind::Good => row.child(text.text_color(green)).into_any_element(),
            Kind::Bad => row.child(text.text_color(red)).into_any_element(),
            Kind::Note => row.child(text.text_color(muted)).into_any_element(),
        }
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, red) = (t.muted_foreground, t.border, t.red);
        let chrome = crate::theme::chrome(cx);
        let this = cx.entity();
        let current = self.namespace.clone();
        let mut names = self.cluster.namespaces.clone();
        // Not allowed to list them: the profile's own is still there.
        let default = self.cluster.record.default_namespace.clone();
        if !names.contains(&default) {
            names.insert(0, default);
        }
        let environment = self.cluster.record.environment;
        let namespace = Button::new("kube-namespace")
            .small()
            .label(self.namespace_label())
            .dropdown_caret(true)
            .tooltip("Namespace")
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.scrollable(true).max_h(px(420.));
                for name in std::iter::once(ALL.to_string()).chain(names.iter().cloned()) {
                    let this = this.clone();
                    let label = if name == ALL {
                        "All namespaces".to_string()
                    } else {
                        name.clone()
                    };
                    menu = menu.item(PopupMenuItem::new(label).checked(name == current).on_click(
                        move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.namespace = name.clone();
                                view.focus_input = true;
                                view.browser_namespace_changed(cx);
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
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
            .child(div().text_sm().text_color(muted).child("Namespace"))
            .child(namespace)
            .child(
                div()
                    .px_1p5()
                    .rounded(crate::theme::RADIUS_SM)
                    .text_caption()
                    .when(environment.is_prod(), |d| {
                        d.bg(red.opacity(0.15)).text_color(red)
                    })
                    .when(environment == Environment::Staging, |d| {
                        d.bg(t.yellow.opacity(0.15)).text_color(t.yellow)
                    })
                    .when(environment == Environment::Dev, |d| d.text_color(muted))
                    .child(environment.label()),
            )
            .when(self.read_only(), |d| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(crate::theme::RADIUS_SM)
                        .text_caption()
                        .bg(t.primary.opacity(0.15))
                        .text_color(t.primary)
                        .child("Read-only"),
                )
            })
            .child(
                div()
                    .text_caption()
                    .text_color(muted)
                    .child(format!("Kubernetes {}", self.cluster.version)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .child(
                        Button::new("kube-mode-browse")
                            .small()
                            .ghost()
                            .label("Browse")
                            .selected(self.mode == Mode::Browse)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode = Mode::Browse;
                                this.load_table(false, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("kube-mode-console")
                            .small()
                            .ghost()
                            .label("Console")
                            .selected(self.mode == Mode::Console)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode = Mode::Console;
                                this.focus_input = true;
                                cx.notify();
                            })),
                    ),
            )
            .when(!self.dock.forwards.is_empty(), |d| {
                let n = self.dock.forwards.len();
                d.child(
                    Button::new("kube-forwards")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::ArrowRightLeft).size(px(13.)))
                        .label(n.to_string())
                        .tooltip(if n == 1 {
                            "1 Port Forward Running"
                        } else {
                            "Port Forwards Running"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.show_forwards(cx))),
                )
            })
            .child(div().w(px(8.)))
            .child(
                Button::new("kube-apply")
                    .small()
                    .label("Apply File…")
                    .disabled(self.pending.is_some())
                    .tooltip("Apply a YAML Manifest")
                    .on_click(cx.listener(|this, _, window, cx| this.apply_file(window, cx))),
            )
            .child(
                Button::new("kube-dashboard")
                    .small()
                    .label(if self.dashboard_busy {
                        "Opening…"
                    } else {
                        "Dashboard"
                    })
                    .disabled(self.dashboard_busy || self.dashboard_ask || self.pending.is_some())
                    .tooltip("Open the Kubernetes Dashboard in the Browser")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_dashboard(Access::Existing, cx)),
                    ),
            )
            .child(
                Button::new("kube-manifests")
                    .small()
                    .label("Manifests")
                    // Lit while the manifests are shown: a switch, not the
                    // screen's main action.
                    .map(|b| gpui_kit::component::Selectable::selected(b, self.show_manifests))
                    .tooltip("Edit and Apply a Folder of Manifests")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_manifests(window, cx))),
            )
            .when(self.mode == Mode::Console, |d| {
                d.child(
                    Button::new("kube-clear")
                        .small()
                        .label("Clear")
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
            })
    }

    /// The question before a command that changes the cluster.
    fn render_confirm(&self, pending: &Pending, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, red) = (t.foreground, t.muted_foreground, t.red);
        let word = self.confirm_word();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(red.opacity(0.1))
            .border_t_1()
            .border_color(red.opacity(0.5))
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(fg)
                    .font_family(crate::settings::editor_font())
                    .child(pending.summary.clone()),
            )
            .when_some(word, |d, word| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(muted)
                        .child(format!("Type “{word}” to confirm")),
                )
                .children(self.confirm_input.as_ref().map(|input| {
                    div()
                        .w(px(180.))
                        .flex_none()
                        .child(Input::new(input).small())
                }))
            })
            .child(
                Button::new("kube-cancel")
                    .label("Cancel")
                    .cancel()
                    .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
            )
            .child(
                Button::new("kube-confirm")
                    .small()
                    .danger()
                    .label("Run")
                    .disabled(!self.confirmed(cx))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
    }
}

impl Render for ClusterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        self.ensure_browser_inputs(window, cx);
        self.ensure_dock_inputs(window, cx);
        self.ensure_change_inputs(window, cx);
        self.focus_dock(window, cx);
        // (The browser has no command box to give the keyboard to.)
        let browsing = self.mode == Mode::Browse && self.pending.is_none() && !self.dashboard_ask;
        if std::mem::take(&mut self.focus_input) && !browsing {
            // A production confirmation is typed; anything else goes to the
            // command box.
            let target = if (self.pending.is_some() || self.dashboard_ask)
                && self.confirm_word().is_some()
            {
                &self.confirm_input
            } else {
                &self.input
            };
            if let Some(input) = target {
                input.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
        let t = cx.theme();
        let (muted, border, red, background, accent) =
            (t.muted_foreground, t.border, t.red, t.background, t.primary);
        let prod = self.is_prod();
        let count = self.lines.len();
        let list = uniform_list(
            "kube-lines",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .py_1();
        let confirm = self
            .pending
            .as_ref()
            .map(|pending| self.render_confirm(pending, cx).into_any_element())
            .or_else(|| {
                self.dashboard_ask
                    .then(|| self.render_dashboard_ask(cx).into_any_element())
            });
        let asking = self.pending.is_some() || self.dashboard_ask;
        let panel = self.manifests.clone().filter(|_| self.show_manifests);
        // Up / down in the command box walk the history (not in the
        // manifest editor, where they move the cursor).
        let command_row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_t_1()
            .border_color(border)
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                cx.stop_propagation();
                this.step_history(true, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                cx.stop_propagation();
                this.step_history(false, window, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .font_family(crate::settings::editor_font())
                    .text_color(if prod { red } else { accent })
                    .child(format!("{} ❯", self.namespace_label())),
            )
            .children(self.input.as_ref().map(|input| {
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(crate::settings::editor_font())
                    .child(Input::new(input).small().disabled(asking))
            }))
            .child(
                Button::new("kube-run")
                    .small()
                    .primary()
                    .label("Run")
                    .disabled(asking)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .child(
                div()
                    .flex_none()
                    .text_caption()
                    .text_color(muted)
                    .child("↑ ↓ history"),
            );
        let ask = self.render_ask(cx);
        let dock = self.render_dock(cx);
        div()
            .id("cluster-view")
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.dock.drag.is_some() {
                    this.dock_dragged(f32::from(e.position.y), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.dock.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            // A production cluster is marked all along the top.
            .when(prod, |d| d.border_t_2().border_color(red))
            .child(self.render_top_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(if self.mode == Mode::Browse {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_browser(cx))
                            .children(ask)
                            .children(dock)
                            .children(confirm)
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(list)
                            .children(ask)
                            .children(dock)
                            .children(confirm)
                            .child(command_row)
                    })
                    .children(panel.map(|panel| {
                        div()
                            .w(px(480.))
                            .flex_none()
                            .h_full()
                            .border_l_1()
                            .border_color(border)
                            .child(panel)
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    // (Not `super::*`: the kit's glob brings its own `test` macro.)
    use super::{CommandOutput, Kind, output_lines, table_lines};

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tables_line_up_their_columns() {
        let lines = table_lines(
            &strings(&["NAME", "READY", "AGE"]),
            &[
                strings(&["web-7d9f", "1/1", "3d"]),
                strings(&["db", "0/1", "12m"]),
            ],
        );
        assert_eq!(
            lines,
            vec![
                "NAME      READY  AGE",
                "web-7d9f  1/1    3d",
                "db        0/1    12m",
            ]
        );
    }

    #[test]
    fn an_empty_table_says_so_and_a_full_one_counts_its_rows() {
        let empty = output_lines(CommandOutput::Table {
            headers: strings(&["NAME"]),
            rows: Vec::new(),
        });
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].1, "Nothing found.");
        let one = output_lines(CommandOutput::Table {
            headers: strings(&["NAME"]),
            rows: vec![strings(&["a"])],
        });
        assert_eq!(one.last().map(|l| l.1.as_str()), Some("1 row"));
        assert!(one[0].0 == Kind::Head && one[1].0 == Kind::Text);
    }
}
