//! Installed Tools (child module of `app`): a popup over the window, as
//! Local Services is, showing what [`crate::installed`] found on this
//! computer: the problems first, then every command on the terminal's
//! PATH, the config the well-known tools keep, and the PATH itself.
//!
//! Nothing found here is run and no config file is opened: a fix is
//! copied for the user to paste into a terminal. The one thing that
//! changes the computer is Uninstall, which shows its command, asks, and
//! types it into a terminal here in the popup, where the user sees it
//! work. (Not one of the app's terminal tabs: those take the place of an
//! open database or server, and the popup opens over any of them.)

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::InputEvent;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

use super::*;
use crate::installed::{Command, ConfigFound, Folder, Scan, Tool, Uninstall};

/// How long a tool is marked New after it is installed or updated.
const NEW: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// The page of the popup in front.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Mine,
    Problems,
    Commands,
    Config,
    Path,
}

/// Which commands the list is narrowed to.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Narrow {
    /// All but the operating system's own.
    #[default]
    Added,
    All,
    /// One source ("Homebrew"…).
    Source(&'static str),
}

impl Narrow {
    fn takes(self, c: &Command) -> bool {
        match self {
            Narrow::Added => !c.is_system(),
            Narrow::All => true,
            Narrow::Source(source) => c.source == source,
        }
    }
}

/// What the popup keeps between frames.
#[derive(Default)]
pub(super) struct InstalledState {
    shown: bool,
    scan: Option<Arc<Scan>>,
    scanning: bool,
    tab: Tab,
    narrow: Narrow,
    /// My Tools by name, not the newest first.
    by_name: bool,
    search: Option<(Entity<InputState>, Subscription)>,
    /// The uninstall in front of the list, under way or just ended.
    removal: Option<Removal>,
}

/// An uninstall and the terminal it runs in.
struct Removal {
    name: String,
    /// Dropping it closes its shell.
    terminal: Entity<crate::term::Terminal>,
    /// The file its exit status is written to.
    marker: PathBuf,
    /// The exit status, once it has ended.
    code: Option<i32>,
}

impl Drop for Removal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.marker);
        // (Goes only when empty.)
        let _ = std::fs::remove_dir(removals_folder());
    }
}

/// Where uninstalls report their exit status.
fn removals_folder() -> PathBuf {
    crate::db::connections_path().with_file_name("uninstall-runs")
}

impl InstalledState {
    pub(super) fn shown(&self) -> bool {
        self.shown
    }
}

/// 2057 as "2,057".
fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A small coloured label ("Broken link", "Holds logins").
fn chip(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .rounded_full()
        .bg(color.opacity(0.14))
        .text_size(zrem(11.))
        .line_height(zrem(16.))
        .font_weight(FontWeight::MEDIUM)
        .font_family(crate::settings::ui_font())
        .text_color(color)
        .child(text.into())
}

/// "npm · @angular/cli", or the source alone when the package is the
/// command itself.
fn origin(c: &Command) -> String {
    match &c.package {
        Some(package) if *package != c.name => format!("{} · {package}", c.source),
        _ => c.source.to_string(),
    }
}

fn with_app(cx: &mut App, f: impl FnOnce(&mut ThumbiApp, &mut Context<ThumbiApp>)) {
    let view = cx.global::<ThumbiHandle>().0.clone();
    view.update(cx, f);
}

/// What the uninstall question says: the command as it will be typed,
/// what goes, what to know, and what stays.
fn uninstall_detail(tool: &Tool, uninstall: &Uninstall, configs: &[&ConfigFound]) -> String {
    let mut out = format!("This runs in a terminal here:\n\n{}\n", uninstall.command);
    let mut lines = Vec::new();
    match tool.commands.as_slice() {
        [] => {}
        some if some.len() <= 6 => lines.push(format!("Commands that go: {}.", some.join(", "))),
        some => lines.push(format!(
            "Commands that go: {} and {} more.",
            some[..5].join(", "),
            some.len() - 5
        )),
    }
    lines.extend(uninstall.notes.iter().cloned());
    let home = dirs::home_dir().unwrap_or_default();
    let stay: Vec<String> = configs
        .iter()
        .flat_map(|c| &c.paths)
        .map(|p| match p.strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => p.display().to_string(),
        })
        .collect();
    if !stay.is_empty() {
        let logins = configs.iter().any(|c| c.logins);
        lines.push(format!(
            "Its settings stay{}: {}.",
            if logins { " and may hold logins" } else { "" },
            stay.join(", ")
        ));
    }
    for line in lines {
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// Put `text` on the clipboard and say so.
fn copy(text: String, what: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    let what = what.to_string();
    with_app(cx, move |app, cx| {
        app.toast(true, what);
        cx.notify();
    });
}

impl ThumbiApp {
    pub(super) fn open_installed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One popup at a time.
        self.close_servers_page(cx);
        self.conn_manager = false;
        self.ws_new = None;
        if self.installed.search.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder("Search names, packages and folders…")
            });
            let sub = cx.subscribe(&input, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.installed.search = Some((input, sub));
        }
        self.installed.shown = true;
        // One that ended while the popup was closed has been told of.
        if self
            .installed
            .removal
            .as_ref()
            .is_some_and(|r| r.code.is_some())
        {
            self.installed.removal = None;
        }
        // Looked at again each time it opens: tools come and go.
        self.rescan_installed(cx);
        cx.notify();
    }

    pub(super) fn close_installed(&mut self, cx: &mut Context<Self>) {
        self.installed.shown = false;
        cx.notify();
    }

    /// The copy of a command the terminal runs, as the last look found it:
    /// where it came from and its version. `None` until there was a look.
    pub(super) fn installed_at(
        &self,
        name: &str,
    ) -> Option<Option<(&'static str, Option<String>)>> {
        let scan = self.installed.scan.as_ref()?;
        Some(
            scan.commands
                .iter()
                .find(|c| c.name == name && c.found())
                .map(|c| (c.source, c.version.clone())),
        )
    }

    pub(super) fn rescan_installed(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.installed.scanning, true) {
            return;
        }
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let scan = cx
                .background_executor()
                .spawn(async { crate::installed::scan() })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.installed.scan = Some(Arc::new(scan));
                this.installed.scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Show what uninstalling the tool at `path` runs, and run it if the
    /// user agrees.
    fn ask_uninstall(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scan) = self.installed.scan.clone() else {
            return;
        };
        let Some(tool) = scan.tools.iter().find(|t| t.path == path) else {
            return;
        };
        let Some(uninstall) = tool.uninstall.clone() else {
            return;
        };
        let detail = uninstall_detail(tool, &uninstall, &scan.config_of(tool));
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &format!("Uninstall “{}”?", tool.name),
            Some(&detail),
            "Uninstall",
            cx,
        );
        let name = tool.name.clone();
        cx.spawn_in(window, async move |weak, cx| {
            if !answer.await {
                return;
            }
            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                if let Err(e) = this.run_uninstall(name, &uninstall.command, &scan, window, cx) {
                    this.toast(false, e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_uninstall(
        &mut self,
        name: String,
        command: &str,
        scan: &Scan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.installed.removal.is_some() {
            return Err("Another uninstall is still open.".to_string());
        }
        let runs = removals_folder();
        std::fs::create_dir_all(&runs).map_err(|e| format!("{}: {e}", runs.display()))?;
        let marker = runs.join(format!("{}.exit", crate::workspaces::env::new_id()));
        let mut variables = vec![(
            crate::workspaces::scripts::DONE_VARIABLE.to_string(),
            marker.to_string_lossy().to_string(),
        )];
        // Only a Mac's terminals are login shells: elsewhere a PATH set at
        // login, which the command was found on, has to be handed over.
        if !cfg!(target_os = "macos")
            && let Some(path) = scan.path()
        {
            variables.push(("PATH".to_string(), path));
        }
        let shell = crate::term::local::open(variables, dirs::home_dir(), 80, 24)?;
        let terminal = cx.new(|cx| crate::term::Terminal::new(shell, cx));
        let line = crate::workspaces::scripts::line(command);
        terminal.update(cx, |terminal, cx| terminal.run_text(&line, cx));
        // For the password, if it asks for one.
        terminal.focus_handle(cx).focus(window, cx);
        self.installed.removal = Some(Removal {
            name,
            terminal,
            marker,
            code: None,
        });
        self.installed.shown = true;
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let go_on = weak.update(cx, |this: &mut ThumbiApp, cx| this.settle_removal(cx));
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        Ok(())
    }

    /// Say how the uninstall went once it has ended. True while it runs.
    fn settle_removal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(run) = self.installed.removal.as_mut() else {
            return false;
        };
        let code = crate::workspaces::scripts::finished(&run.marker)
            // (The shell was ended before it could report.)
            .or_else(|| run.terminal.read(cx).ended().then_some(-1));
        let Some(code) = code else {
            return true;
        };
        run.code = Some(code);
        let name = run.name.clone();
        if code == 0 {
            self.toast(true, format!("Uninstalled {name}"));
        } else {
            self.toast(false, format!("{name} wasn't uninstalled"));
            // Keep what the terminal says in front.
            self.installed.shown = true;
        }
        cx.notify();
        false
    }

    /// Back to the list: closes the terminal, and with it an uninstall
    /// that is still running.
    fn leave_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.installed.removal = None;
        self.focus.focus(window, cx);
        self.rescan_installed(cx);
        cx.notify();
    }

    /// The uninstall's terminal, in place of the lists.
    fn render_removal(&self, run: &Removal, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, border, green, red) = (t.muted_foreground, t.border, t.green, t.red);
        let (text, color) = match run.code {
            None => (
                format!(
                    "Uninstalling {}. Type here if it asks for something.",
                    run.name
                ),
                muted,
            ),
            Some(0) => (format!("Uninstalled {}.", run.name), green),
            Some(_) => (
                format!("{} wasn't uninstalled: the terminal says why.", run.name),
                red,
            ),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(zrem(13.))
                            .font_family(crate::settings::ui_font())
                            .text_color(color)
                            .child(text),
                    )
                    .child(
                        Button::new("installed-removal-back")
                            .small()
                            .outline()
                            .label(if run.code.is_some() {
                                "Back to List"
                            } else {
                                "Stop"
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.leave_removal(window, cx)),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(run.terminal.clone()))
            .into_any_element()
    }

    /// The search box's text, lower case.
    fn installed_query(&self, cx: &App) -> String {
        self.installed
            .search
            .as_ref()
            .map(|(input, _)| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default()
    }

    pub(super) fn render_installed(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::ui::SheetIn as _;
        let t = cx.theme();
        let muted = t.muted_foreground;
        let scan = self.installed.scan.clone();
        let sub = match (&scan, self.installed.scanning) {
            (None, _) => "Looking at your terminal's PATH…".to_string(),
            (Some(s), scanning) => format!(
                "{} commands · {} problem{} · {} hidden · {} tools with config{}",
                count(s.names()),
                s.problem_count(),
                if s.problem_count() == 1 { "" } else { "s" },
                s.hidden().count(),
                s.configs.len(),
                if scanning { " · looking again…" } else { "" }
            ),
        };
        let header = crate::ui::sheet_header(
            crate::ui::icon_tile(IconName::Wrench, None, cx),
            "Installed Tools",
            sub,
            crate::ui::APP_TINT,
            cx,
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    crate::ui::icon_button("installed-rescan", IconName::RefreshCw, "Look Again")
                        .disabled(self.installed.scanning)
                        .on_click(cx.listener(|this, _, _, cx| this.rescan_installed(cx))),
                )
                .child(
                    crate::ui::close_button("installed-close")
                        .on_click(cx.listener(|this, _, _, cx| this.close_installed(cx))),
                ),
        );

        let body = match (&self.installed.removal, &scan) {
            (Some(run), _) => self.render_removal(run, cx),
            (None, None) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(zrem(13.))
                .font_family(crate::settings::ui_font())
                .text_color(muted)
                .child("Looking at every folder on your PATH…")
                .into_any_element(),
            (None, Some(scan)) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.installed_toolbar(scan, cx))
                .child(match self.installed.tab {
                    Tab::Mine => self.installed_mine(scan, cx),
                    Tab::Problems => self.installed_problems(scan, cx),
                    Tab::Commands => self.installed_commands(scan, cx),
                    Tab::Config => self.installed_configs(scan, cx),
                    Tab::Path => self.installed_path(scan, cx),
                })
                .into_any_element(),
        };

        let card = crate::ui::sheet_card(cx)
            .id("installed-card")
            .w_full()
            .max_w(px(920.))
            .h_full()
            .max_h(px(640.))
            // Clicks inside the card don't close it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .child(
                crate::ui::footer(
                    "Nothing listed here is run, and config files aren't opened. Uninstall asks first.",
                    cx,
                )
                .child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        // (In the terminal, Escape is the shell's.)
                        .when(self.installed.removal.is_none(), |d| {
                            d.child(crate::kbd::rich_colored("[esc] closes", muted))
                        }),
                ),
            );
        crate::ui::sheet_backdrop(cx)
            .id("installed-sheet")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_installed(cx)),
            )
            .child(card)
            .sheet_in("installed-sheet-in")
            .into_any_element()
    }

    /// The tabs, the search box, and for commands the sources.
    fn installed_toolbar(&self, scan: &Scan, cx: &mut Context<Self>) -> Div {
        let tab = self.installed.tab;
        let tabs = [
            (Tab::Mine, format!("My Tools {}", count(scan.tools.len()))),
            (Tab::Problems, format!("Problems {}", scan.problem_count())),
            (
                Tab::Commands,
                format!("Commands {}", count(scan.commands.len())),
            ),
            (Tab::Config, format!("Config {}", scan.configs.len())),
            (Tab::Path, format!("PATH {}", scan.folders.len())),
        ];
        let mut segments = crate::ui::segmented(cx);
        for (ix, (which, label)) in tabs.into_iter().enumerate() {
            segments = segments.child(
                crate::ui::segment(("installed-tab", ix), label, tab == which, cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.installed.tab = which;
                        cx.notify();
                    }),
                ),
            );
        }
        let searchable = matches!(tab, Tab::Mine | Tab::Commands | Tab::Config);
        let mut bar = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(segments)
                    .child(div().flex_1())
                    .when_some(
                        self.installed.search.as_ref().filter(|_| searchable),
                        |d, (input, _)| {
                            d.child(div().w(px(280.)).child(crate::ui::search_input(input, cx)))
                        },
                    ),
            );
        if tab == Tab::Mine {
            let by_name = self.installed.by_name;
            let mut order = crate::ui::segmented(cx);
            for (ix, (label, name)) in [("Newest", false), ("Name", true)].into_iter().enumerate() {
                order = order.child(
                    crate::ui::segment(("installed-order", ix), label, by_name == name, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.installed.by_name = name;
                            cx.notify();
                        })),
                );
            }
            let system = scan.commands.iter().filter(|c| c.is_system()).count();
            let mut left_out = format!("Left out: {} system commands", count(system));
            if scan.dependencies > 0 {
                left_out.push_str(&format!(
                    " and {} Homebrew packages other tools needed",
                    count(scan.dependencies)
                ));
            }
            bar = bar.child(
                div().flex().items_center().gap_3().child(order).child(
                    div()
                        .text_size(zrem(12.))
                        .font_family(crate::settings::ui_font())
                        .text_color(cx.theme().muted_foreground)
                        .child(left_out),
                ),
            );
        }
        if tab == Tab::Commands {
            let added = scan.commands.iter().filter(|c| !c.is_system()).count();
            let mut choices = vec![
                (Narrow::Added, format!("Not system {}", count(added))),
                (Narrow::All, format!("All {}", count(scan.commands.len()))),
            ];
            choices.extend(
                scan.sources()
                    .into_iter()
                    .map(|(source, n)| (Narrow::Source(source), format!("{source} {}", count(n)))),
            );
            let mut sources = crate::ui::segmented(cx);
            for (ix, (narrow, label)) in choices.into_iter().enumerate() {
                sources = sources.child(
                    crate::ui::segment(
                        ("installed-source", ix),
                        label,
                        self.installed.narrow == narrow,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.installed.narrow = narrow;
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(div().flex().child(sources));
        }
        bar
    }

    /// What the user installed, a row a package, the newest first.
    fn installed_mine(&self, scan: &Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let query = self.installed_query(cx);
        let mut tools: Vec<&Tool> = scan
            .tools
            .iter()
            .filter(|t| {
                let has = |text: &str| text.to_lowercase().contains(&query);
                query.is_empty()
                    || has(&t.name)
                    || has(t.source)
                    || t.commands.iter().any(|c| has(c))
            })
            .collect();
        if self.installed.by_name {
            tools.sort_by_key(|t| t.name.to_lowercase());
        }
        let mut list = div().flex().flex_col().pb_3();
        if tools.is_empty() {
            list = list.child(
                div()
                    .py(px(48.))
                    .text_center()
                    .text_size(zrem(13.))
                    .font_family(crate::settings::ui_font())
                    .text_color(muted)
                    .child(if scan.tools.is_empty() {
                        "Nothing but the system's own commands here."
                    } else {
                        "No tools match."
                    }),
            );
        }
        for (ix, tool) in tools.into_iter().enumerate() {
            list = list.child(self.tool_row(ix, tool, cx));
        }
        div()
            .id("installed-mine")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn tool_row(&self, ix: usize, tool: &Tool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, green, red) =
            (t.muted_foreground, t.foreground, t.border, t.green, t.red);
        let ui = crate::settings::ui_font();
        let mono = crate::settings::editor_font();
        let fresh = tool
            .since
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age < NEW);
        let since = tool.since.map_or(String::new(), |at| {
            chrono::DateTime::<chrono::Local>::from(at)
                .format("%-d %b %Y")
                .to_string()
        });
        // Its commands, unless the one is named as it is.
        let commands = match tool.commands.as_slice() {
            [one] if *one == tool.name => String::new(),
            [] => "No commands on the PATH".to_string(),
            some => some.join("  "),
        };
        let reveal = tool.path.clone();
        let cell = |width: f32, text: String| {
            div()
                .flex_none()
                .w(px(width))
                .truncate()
                .text_size(zrem(12.))
                .font_family(ui.clone())
                .text_color(muted)
                .child(text)
        };
        div()
            .id(("installed-tool", ix))
            .flex()
            .items_center()
            .gap_3()
            .mx_2()
            .px_2()
            .py(px(7.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(ui.clone())
                                    .text_color(fg)
                                    .child(tool.name.clone()),
                            )
                            .when(fresh, |d| d.child(chip("New", green)))
                            .when(tool.broken, |d| d.child(chip("Can't run", red))),
                    )
                    .when(!commands.is_empty(), |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_size(zrem(11.))
                                .font_family(mono)
                                .text_color(muted)
                                .child(commands),
                        )
                    }),
            )
            .child(cell(90., tool.source.to_string()))
            .child(cell(110., tool.version.clone().unwrap_or_default()))
            .child(cell(90., since))
            .child(
                crate::ui::icon_button(
                    ("installed-tool-reveal", ix),
                    IconName::FolderOpen,
                    "Show in Folder",
                )
                .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
            )
            // (The column stays when there is nothing to run.)
            .child(
                div()
                    .flex_none()
                    .w(px(26.))
                    .when(tool.uninstall.is_some(), |d| {
                        let path = tool.path.clone();
                        d.child(
                            crate::ui::icon_button(
                                ("installed-tool-uninstall", ix),
                                IconName::Trash,
                                "Uninstall…",
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.ask_uninstall(&path, window, cx),
                            )),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Broken commands, bad PATH folders, and copies that never run.
    fn installed_problems(&self, scan: &Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, green, red, yellow) = (t.muted_foreground, t.green, t.red, t.yellow);
        let ui = crate::settings::ui_font();
        let broken: Vec<&Command> = scan.broken().collect();
        let folders: Vec<(usize, &Folder)> = scan
            .folders
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_problem())
            .collect();
        let hidden: Vec<&Command> = scan.hidden().collect();
        let mut list = div().flex().flex_col().pb_3();
        if broken.is_empty() && folders.is_empty() && hidden.is_empty() {
            list = list.child(
                div()
                    .px(px(28.))
                    .py(px(48.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(13.))
                    .font_family(ui)
                    .text_color(muted)
                    .child(chip("No problems", green))
                    .child("Every command on your PATH can run, and every folder on it is there."),
            );
        }
        if !broken.is_empty() {
            list = list.child(self.installed_caption("Commands that can't run", cx));
            for (ix, c) in broken.into_iter().enumerate() {
                let label = c.problem.as_ref().map_or("", |p| p.label());
                list = list.child(self.problem_row(("installed-broken", ix), c, label, red, cx));
            }
        }
        if !folders.is_empty() {
            list = list.child(self.installed_caption("PATH folders", cx));
            for (ix, (at, folder)) in folders.into_iter().enumerate() {
                list = list.child(self.folder_row(("installed-bad-folder", ix), at, folder, cx));
            }
        }
        if !hidden.is_empty() {
            list = list
                .child(self.installed_caption("Hidden by another copy earlier on the PATH", cx));
            for (ix, c) in hidden.into_iter().enumerate() {
                list =
                    list.child(self.problem_row(("installed-hidden", ix), c, "Hidden", yellow, cx));
            }
        }
        div()
            .id("installed-problems")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn installed_caption(&self, text: &str, cx: &App) -> Div {
        crate::ui::caption(text.to_uppercase(), cx)
            .px_4()
            .pt_3()
            .pb_1()
    }

    /// A command with a problem, what it means, and the fix to copy.
    fn problem_row(
        &self,
        id: (&'static str, usize),
        c: &Command,
        label: &str,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let ui = crate::settings::ui_font();
        let mono = crate::settings::editor_font();
        let fix = c.fix();
        let path = c.path.clone();
        let (fix_id, reveal_id) = ((id.0, id.1 * 2), (id.0, id.1 * 2 + 1));
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_3()
            .mx_2()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(mono.clone())
                                    .text_color(fg)
                                    .child(c.name.clone()),
                            )
                            .child(chip(label.to_string(), color)),
                    )
                    .child(
                        div()
                            .text_size(zrem(12.))
                            .font_family(ui)
                            .text_color(muted)
                            .child(c.explain()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(zrem(11.))
                            .font_family(mono)
                            .text_color(muted.opacity(0.8))
                            .child(match &fix {
                                Some(fix) => fix.clone(),
                                None => c.path.display().to_string(),
                            }),
                    ),
            )
            .when_some(fix, |d, fix| {
                d.child(
                    Button::new(fix_id)
                        .small()
                        .outline()
                        .icon(Icon::new(IconName::Copy).size(px(12.)))
                        .label("Copy Fix")
                        .tooltip("Copy the command that fixes it, to paste into a terminal")
                        .on_click(move |_, _, cx| {
                            copy(
                                fix.clone(),
                                "Copied. Paste it into a terminal to run it.",
                                cx,
                            )
                        }),
                )
            })
            .child(
                crate::ui::icon_button(reveal_id, IconName::FolderOpen, "Show in Folder")
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            )
            .into_any_element()
    }

    /// A folder on the PATH: its place, path, what's in it, what's wrong.
    fn folder_row(
        &self,
        id: (&'static str, usize),
        at: usize,
        folder: &Folder,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, red) = (t.muted_foreground, t.foreground, t.border, t.red);
        let ui = crate::settings::ui_font();
        let mono = crate::settings::editor_font();
        let label = folder.state.label();
        let explain = folder.explain();
        let ok = folder.state == crate::installed::FolderState::Ok;
        let path = folder.path.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_3()
            .mx_2()
            .px_2()
            .py(px(7.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(
                div()
                    .flex_none()
                    .w(px(24.))
                    .text_right()
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .text_color(muted)
                    .child((at + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(12.5))
                                    .font_family(mono)
                                    .text_color(if ok { fg } else { muted })
                                    .child(folder.path.display().to_string()),
                            )
                            .when(!label.is_empty(), |d| {
                                d.child(chip(label, if folder.is_problem() { red } else { muted }))
                            }),
                    )
                    .when(!explain.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(zrem(12.))
                                .font_family(ui.clone())
                                .text_color(muted)
                                .child(explain),
                        )
                    }),
            )
            .when(ok, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(zrem(12.))
                        .font_family(ui.clone())
                        .text_color(muted)
                        .child(match folder.commands {
                            1 => "1 command".to_string(),
                            n => format!("{} commands", count(n)),
                        }),
                )
                .child(
                    crate::ui::icon_button(
                        (id.0, id.1 + 100_000),
                        IconName::FolderOpen,
                        "Show in Folder",
                    )
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
            })
            .into_any_element()
    }

    /// Every command, in one long list drawn as it scrolls.
    fn installed_commands(&self, scan: &Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, red, yellow, border) =
            (t.muted_foreground, t.foreground, t.red, t.yellow, t.border);
        let ui = crate::settings::ui_font();
        let mono = crate::settings::editor_font();
        let query = self.installed_query(cx);
        let narrow = self.installed.narrow;
        let shown: Vec<usize> = scan
            .commands
            .iter()
            .enumerate()
            .filter(|(_, c)| narrow.takes(c))
            .filter(|(_, c)| {
                query.is_empty()
                    || c.name.to_lowercase().contains(&query)
                    || c.package
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains(&query))
                    || c.path.to_string_lossy().to_lowercase().contains(&query)
            })
            .map(|(ix, _)| ix)
            .collect();
        if shown.is_empty() {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(zrem(13.))
                .font_family(ui)
                .text_color(muted)
                .child("No commands match.")
                .into_any_element();
        }
        let column = |text: &'static str, width: Option<f32>| {
            let d = div().truncate().child(text);
            match width {
                Some(w) => d.flex_none().w(px(w)),
                None => d.flex_1().min_w_0(),
            }
        };
        let heading = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(26.))
            .border_b_1()
            .border_color(border)
            .text_size(zrem(11.))
            .font_weight(FontWeight::MEDIUM)
            .font_family(ui.clone())
            .text_color(muted)
            .child(column("Command", Some(180.)))
            .child(column("From", Some(190.)))
            .child(column("Version", Some(80.)))
            .child(column("Where", None));
        let scan = scan.clone();
        let list = uniform_list("installed-commands", shown.len(), move |range, _, _| {
            range
                .map(|row| {
                    let c = &scan.commands[shown[row]];
                    let status = match (&c.problem, &c.hidden_by) {
                        (Some(p), _) => Some((p.label(), red)),
                        (None, Some(_)) => Some(("Hidden", yellow)),
                        (None, None) => None,
                    };
                    let where_ = match &c.target {
                        Some(target) => format!("{} → {}", c.path.display(), target.display()),
                        None => c.path.display().to_string(),
                    };
                    let menu_command = c.clone();
                    div()
                        .id(("installed-command", row))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .h(px(28.))
                        .rounded(crate::theme::RADIUS_SM)
                        .hover(|d| d.bg(muted.opacity(0.06)))
                        .text_size(zrem(12.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(180.))
                                .truncate()
                                .font_family(mono.clone())
                                .text_color(match status {
                                    Some((_, color)) => color,
                                    None => fg,
                                })
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(190.))
                                .truncate()
                                .font_family(ui.clone())
                                .text_color(fg)
                                .child(origin(c)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(80.))
                                .truncate()
                                .font_family(ui.clone())
                                .text_color(muted)
                                .child(c.version.clone().unwrap_or_default()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono.clone())
                                .text_color(muted)
                                .child(where_),
                        )
                        .when_some(status, |d, (label, color)| d.child(chip(label, color)))
                        .context_menu(move |menu, _, _| command_menu(&menu_command, menu))
                })
                .collect::<Vec<_>>()
        })
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(heading)
            .child(div().flex_1().min_h_0().py_1().child(list))
            .into_any_element()
    }

    /// The known tools' config found in the home folder.
    fn installed_configs(&self, scan: &Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let query = self.installed_query(cx);
        let found: Vec<&ConfigFound> = scan
            .configs
            .iter()
            .filter(|c| {
                query.is_empty()
                    || c.tool.to_lowercase().contains(&query)
                    || c.paths
                        .iter()
                        .any(|p| p.to_string_lossy().to_lowercase().contains(&query))
            })
            .collect();
        let mut list = div().flex().flex_col().pb_3();
        if found.is_empty() {
            list = list.child(
                div()
                    .py(px(48.))
                    .text_center()
                    .text_size(zrem(13.))
                    .font_family(crate::settings::ui_font())
                    .text_color(muted)
                    .child(if scan.configs.is_empty() {
                        "No config from the tools Thumbi knows about."
                    } else {
                        "No config matches."
                    }),
            );
        }
        for (ix, config) in found.into_iter().enumerate() {
            list = list.child(self.config_row(ix, config, cx));
        }
        div()
            .id("installed-configs")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn config_row(&self, ix: usize, config: &ConfigFound, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, yellow, red) =
            (t.muted_foreground, t.foreground, t.border, t.yellow, t.red);
        let ui = crate::settings::ui_font();
        let mono = crate::settings::editor_font();
        let mut paths = div().flex().flex_col();
        for (n, path) in config.paths.iter().enumerate() {
            let reveal = path.clone();
            let shown = match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok()) {
                Some(rest) => format!("~/{}", rest.display()),
                None => path.display().to_string(),
            };
            paths = paths.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(zrem(12.))
                            .font_family(mono.clone())
                            .text_color(muted)
                            .child(shown),
                    )
                    .child(
                        crate::ui::icon_button_dense(
                            ("installed-config-reveal", ix * 100 + n),
                            IconName::FolderOpen,
                            "Show in Folder",
                        )
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                    ),
            );
        }
        div()
            .id(("installed-config", ix))
            .flex()
            .gap_3()
            .mx_2()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(zrem(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .font_family(ui)
                            .text_color(fg)
                            .child(config.tool),
                    )
                    .when(config.logins, |d| d.child(chip("Holds logins", yellow)))
                    .when(config.broken, |d| d.child(chip("Can't run", red)))
                    .when(!config.installed && !config.broken, |d| {
                        d.child(chip("Not installed", muted))
                    }),
            )
            .child(div().flex_1().min_w_0().child(paths))
            .into_any_element()
    }

    /// The PATH in order, and where it came from.
    fn installed_path(&self, scan: &Arc<Scan>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut list = div().flex().flex_col().pb_3().child(
            div()
                .px_4()
                .pb_2()
                .text_size(zrem(12.))
                .font_family(crate::settings::ui_font())
                .text_color(muted)
                .child(format!(
                    "{}, in the order the shell looks. The first folder with a command wins. \
                     Looked at in {} ms.",
                    scan.from.describe(),
                    scan.took.as_millis()
                )),
        );
        for (at, folder) in scan.folders.iter().enumerate() {
            list = list.child(self.folder_row(("installed-folder", at), at, folder, cx));
        }
        div()
            .id("installed-path")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }
}

/// A command's right-click menu.
fn command_menu(c: &Command, menu: PopupMenu) -> PopupMenu {
    let (name, path, reveal) = (c.name.clone(), c.path.display().to_string(), c.path.clone());
    let menu = menu
        .item(
            PopupMenuItem::new("Copy Name")
                .on_click(move |_, _, cx| copy(name.clone(), "Copied the name", cx)),
        )
        .item(
            PopupMenuItem::new("Copy Path")
                .on_click(move |_, _, cx| copy(path.clone(), "Copied the path", cx)),
        );
    let menu = match c.fix() {
        Some(fix) => menu.item(PopupMenuItem::new("Copy Fix").on_click(move |_, _, cx| {
            copy(
                fix.clone(),
                "Copied. Paste it into a terminal to run it.",
                cx,
            )
        })),
        None => menu,
    };
    menu.separator().item(
        PopupMenuItem::new("Show in Folder").on_click(move |_, _, cx| cx.reveal_path(&reveal)),
    )
}

#[cfg(test)]
mod tests {
    use super::{ConfigFound, Tool, Uninstall, uninstall_detail};

    #[test]
    fn the_question_shows_the_command_and_what_stays() {
        let names = |n: usize| (1..=n).map(|i| format!("c{i}")).collect::<Vec<_>>();
        let mut tool = Tool {
            name: "thing".into(),
            source: "Homebrew",
            version: None,
            since: None,
            commands: names(2),
            broken: false,
            path: "/x".into(),
            uninstall: None,
        };
        let how = Uninstall {
            command: "brew uninstall --formula thing".into(),
            notes: vec!["A note.".into()],
        };
        let config = ConfigFound {
            tool: "Thing",
            logins: true,
            installed: true,
            broken: false,
            paths: vec!["/etc/thing".into()],
        };
        let text = uninstall_detail(&tool, &how, &[&config]);
        assert!(text.contains("\n\nbrew uninstall --formula thing\n"));
        assert!(text.contains("Commands that go: c1, c2.\nA note.\n"));
        assert!(text.ends_with("Its settings stay and may hold logins: /etc/thing."));
        tool.commands = names(9);
        assert!(uninstall_detail(&tool, &how, &[]).contains("c1, c2, c3, c4, c5 and 4 more."));
    }

    #[test]
    fn counts_read_with_commas() {
        assert_eq!(super::count(7), "7");
        assert_eq!(super::count(2057), "2,057");
        assert_eq!(super::count(1234567), "1,234,567");
    }
}
