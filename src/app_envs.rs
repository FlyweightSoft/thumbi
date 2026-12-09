//! A workspace's environments on its page (child module of `app`): the
//! rows with their Open Terminal buttons, the editor for one environment
//! (name, variables as `.env` text, which CLIs get private config), and
//! the hand-over to the local terminals.

use std::path::PathBuf;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::PopupMenu;

use super::*;
use crate::workspaces::Workspace;
use crate::workspaces::env::{Cli, DOKPLOY_VARIABLES, Environment};

/// One environment being edited.
pub(super) struct EnvEdit {
    id: String,
    name: Entity<InputState>,
    /// `NAME=value` lines.
    variables: Entity<EditorState>,
    production: bool,
    private: Vec<Cli>,
    /// What the last action said (a copy that worked, a save that didn't).
    note: Option<(bool, String)>,
}

/// The folders a workspace's terminals can start in: its linked folders,
/// and the folder of each linked `.code-workspace` file.
pub(super) fn folders(workspace: &Workspace) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for link in &workspace.code {
        let path = PathBuf::from(&link.path);
        let folder = if link.is_workspace_file() {
            path.parent().map(PathBuf::from)
        } else {
            Some(path)
        };
        if let Some(folder) = folder.filter(|f| f.is_dir())
            && !out.contains(&folder)
        {
            out.push(folder);
        }
    }
    out
}

impl ThumbiApp {
    /// The local terminals are what the big screen shows.
    pub(super) fn local_shown(&self) -> bool {
        self.screen == AppScreen::Server
            && self.server.is_none()
            && self.cluster.is_none()
            && self.storage.is_none()
    }

    /// How many local terminal tabs are running.
    pub(super) fn local_count(&self, cx: &App) -> usize {
        self.local.as_ref().map_or(0, |l| l.read(cx).count())
    }

    /// The local terminals, made the first time they are wanted.
    pub(super) fn local_view(&mut self, cx: &mut Context<Self>) -> Entity<crate::local::LocalView> {
        if let Some(local) = &self.local {
            return local.clone();
        }
        let local = cx.new(crate::local::LocalView::new);
        // The last terminal closed: back to the workspace it came from.
        cx.subscribe(&local, |this, _, _: &crate::local::Emptied, cx| {
            this.leave_local = true;
            cx.notify();
        })
        .detach();
        self.local = Some(local.clone());
        local
    }

    /// Bring the running terminals to the front.
    pub(super) fn show_local(&mut self, cx: &mut Context<Self>) {
        let local = self.local_view(cx);
        local.update(cx, |view, cx| view.refocus(cx));
        self.conn_manager = false;
        self.server_label = Some("Terminals".to_string());
        self.screen = AppScreen::Server;
        cx.notify();
    }

    /// Start a terminal for an environment, in `folder` (or the first
    /// linked folder, or the home folder).
    pub(super) fn open_env_terminal(
        &mut self,
        workspace: &str,
        env_id: &str,
        folder: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(w) = self.workspaces.iter().find(|w| w.name == workspace) else {
            return;
        };
        let Some(env) = w.environments.iter().find(|e| e.id == env_id) else {
            return;
        };
        let variables = match env.build(w) {
            Ok(variables) => variables,
            Err(e) => {
                self.collection_notice = Some(e);
                cx.notify();
                return;
            }
        };
        let folder = folder
            .or_else(|| folders(w).into_iter().next())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        let start = crate::local::Start {
            title: format!("{} · {}", w.name, env.name),
            production: env.production,
            variables,
            folder,
            command: None,
        };
        let local = self.local_view(cx);
        local.update(cx, |view, cx| view.open(start, cx));
        self.show_local(cx);
    }

    fn new_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.open_workspace_mut() else {
            return;
        };
        let taken = |name: &str| w.environments.iter().any(|e| e.name == name);
        let name = ["dev", "staging", "prod"]
            .into_iter()
            .map(String::from)
            .find(|n| !taken(n))
            .unwrap_or_else(|| {
                let mut n = w.environments.len() + 1;
                while taken(&format!("env {n}")) {
                    n += 1;
                }
                format!("env {n}")
            });
        let env = Environment::new(name);
        let id = env.id.clone();
        w.environments.push(env);
        self.persist_workspaces(cx);
        self.edit_environment(&id, window, cx);
    }

    fn edit_environment(&mut self, env_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let Some(env) = w.environments.iter().find(|e| e.id == env_id) else {
            return;
        };
        let (text, note) = match env.text(w) {
            Ok(text) => (text, None),
            Err(e) => (String::new(), Some((false, e))),
        };
        let (id, production, private) = (env.id.clone(), env.production, env.private.clone());
        let env_name = env.name.clone();
        let name = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder("Profile name (dev, staging, prod…)");
            st.set_value(env_name, window, cx);
            st
        });
        let variables = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false);
            st.set_value(text, window, cx);
            st
        });
        self.env_edit = Some(EnvEdit {
            id,
            name,
            variables,
            production,
            private,
            note,
        });
        cx.notify();
    }

    fn save_environment(&mut self, cx: &mut Context<Self>) {
        let (Some(edit), Some(wix)) = (&self.env_edit, self.collection_ix()) else {
            return;
        };
        let name = edit.name.read(cx).value().trim().to_string();
        let text = edit.variables.read(cx).value().to_string();
        let (id, production, private) = (edit.id.clone(), edit.production, edit.private.clone());
        let problem = if name.is_empty() {
            Some("Give the profile a name.".to_string())
        } else if self.workspaces[wix]
            .environments
            .iter()
            .any(|e| e.name == name && e.id != id)
        {
            Some(format!("This workspace already has “{name}”."))
        } else {
            None
        };
        let stored = match problem {
            Some(problem) => Err(problem),
            None => {
                let header = self.workspaces[wix].clone();
                match self.workspaces[wix]
                    .environments
                    .iter_mut()
                    .find(|e| e.id == id)
                {
                    Some(env) => env.store(&header, &text).map(|()| {
                        env.name = name;
                        env.production = production;
                        env.private = private;
                    }),
                    None => Ok(()),
                }
            }
        };
        match stored {
            Ok(()) => {
                self.env_edit = None;
                self.persist_workspaces(cx);
            }
            Err(e) => {
                if let Some(edit) = &mut self.env_edit {
                    edit.note = Some((false, e));
                }
                cx.notify();
            }
        }
    }

    fn duplicate_environment(&mut self, env_id: &str, cx: &mut Context<Self>) {
        let Some(wix) = self.collection_ix() else {
            return;
        };
        let header = self.workspaces[wix].clone();
        let Some(from) = header.environments.iter().find(|e| e.id == env_id) else {
            return;
        };
        let mut name = format!("{} copy", from.name);
        let mut n = 2;
        while header.environments.iter().any(|e| e.name == name) {
            name = format!("{} copy {n}", from.name);
            n += 1;
        }
        let mut copy = Environment::new(name);
        copy.private = from.private.clone();
        // The variables go along; the private CLI logins don't.
        let copied = from
            .text(&header)
            .and_then(|text| copy.store(&header, &text));
        if let Err(e) = copied {
            self.collection_notice = Some(e);
        }
        self.workspaces[wix].environments.push(copy);
        self.persist_workspaces(cx);
    }

    fn delete_environment(&mut self, env_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
            return;
        };
        let Some(env) = w.environments.iter().find(|e| e.id == env_id) else {
            return;
        };
        let workspace = w.name.clone();
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &format!("Delete the profile “{}”?", env.name),
            Some("Its variables and its private CLI logins are removed."),
            "Delete",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let Some(w) = this.workspaces.iter_mut().find(|w| w.name == workspace) else {
                    return;
                };
                let header = w.clone();
                if let Some(ix) = w.environments.iter().position(|e| e.id == env_id) {
                    w.environments.remove(ix).forget(&header);
                }
                this.persist_workspaces(cx);
            });
        })
        .detach();
    }

    /// The edited environment's CLI starts signed in as the user already is.
    fn copy_login(&mut self, cli: Cli, cx: &mut Context<Self>) {
        let (Some(edit), Some(wix)) = (&self.env_edit, self.collection_ix()) else {
            return;
        };
        let w = &self.workspaces[wix];
        let note = match w.environments.iter().find(|e| e.id == edit.id) {
            Some(env) => match env.copy_login(w, cli) {
                Ok(0) => (
                    false,
                    format!("No {} config of yours to copy.", cli.label()),
                ),
                Ok(n) => (
                    true,
                    format!(
                        "Copied your {} config ({n} file{}).",
                        cli.label(),
                        if n == 1 { "" } else { "s" }
                    ),
                ),
                Err(e) => (false, e),
            },
            None => return,
        };
        if let Some(edit) = &mut self.env_edit {
            edit.note = Some(note);
        }
        cx.notify();
    }

    /// "Open Terminal" for an environment: a button, or with several
    /// folders linked a menu of them.
    fn terminal_button(
        id: SharedString,
        workspace: &Workspace,
        env: &Environment,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = Button::new(id)
            .toolbar_icon(IconName::SquareTerminal)
            .label("Open Terminal")
            .tooltip("A Shell With This Profile's Keys and Private CLI Config");
        let (name, env_id) = (workspace.name.clone(), env.id.clone());
        let places = folders(workspace);
        if places.len() < 2 {
            return button
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_env_terminal(&name, &env_id, None, cx);
                }))
                .into_any_element();
        }
        button
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for place in &places {
                    let (name, env_id, folder) = (name.clone(), env_id.clone(), place.clone());
                    let label = place
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| place.to_string_lossy().to_string());
                    menu = menu.item(PopupMenuItem::new(format!("In {label}")).on_click(
                        move |_, _, cx| {
                            let view = cx.global::<ThumbiHandle>().0.clone();
                            view.update(cx, |this, cx| {
                                this.open_env_terminal(&name, &env_id, Some(folder.clone()), cx)
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }

    /// "Terminal" on a workspace's row in the list: its one environment,
    /// or a menu of them.
    pub(super) fn row_terminal_button(
        &self,
        workspace: &Workspace,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let first = workspace.environments.first()?;
        let button = Button::new(SharedString::from(format!(
            "ws-row-term-{}",
            workspace.name
        )))
        .toolbar_icon(IconName::SquareTerminal)
        .label("Terminal");
        let name = workspace.name.clone();
        if workspace.environments.len() == 1 {
            let env_id = first.id.clone();
            return Some(
                button
                    .tooltip(format!("Open a Terminal for “{}”", first.name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_env_terminal(&name, &env_id, None, cx);
                    }))
                    .into_any_element(),
            );
        }
        let envs: Vec<(String, String)> = workspace
            .environments
            .iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        Some(
            button
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (env_id, label) in &envs {
                        let (name, env_id) = (name.clone(), env_id.clone());
                        menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                            move |_, _, cx| {
                                let view = cx.global::<ThumbiHandle>().0.clone();
                                view.update(cx, |this, cx| {
                                    this.open_env_terminal(&name, &env_id, None, cx)
                                });
                            },
                        ));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    fn environment_menu(env_id: String, menu: PopupMenu, _: &mut Window, _: &mut App) -> PopupMenu {
        let (open, edit, copy, delete) = (env_id.clone(), env_id.clone(), env_id.clone(), env_id);
        let app = |cx: &mut App| cx.global::<ThumbiHandle>().0.clone();
        menu.item(
            PopupMenuItem::new("Open Terminal").on_click(move |_, _, cx| {
                app(cx).update(cx, |this, cx| {
                    if let Some(name) = this.collection.clone() {
                        this.open_env_terminal(&name, &open, None, cx);
                    }
                });
            }),
        )
        .item(PopupMenuItem::new("Edit…").on_click(move |_, window, cx| {
            app(cx).update(cx, |this, cx| this.edit_environment(&edit, window, cx));
        }))
        .item(PopupMenuItem::new("Duplicate").on_click(move |_, _, cx| {
            app(cx).update(cx, |this, cx| this.duplicate_environment(&copy, cx));
        }))
        .separator()
        .item(crate::theme::danger_item(
            "Delete…",
            move |_, window, cx| {
                app(cx).update(cx, |this, cx| {
                    this.delete_environment(delete.clone(), window, cx)
                });
            },
        ))
    }

    /// The Environments part of a workspace's page.
    pub(super) fn environments_section(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, red) = (t.muted_foreground, t.foreground, t.border, t.red);
        let ui = crate::settings::ui_font();
        let w = &self.workspaces[wix];
        // A profile whose name says nothing about its environment stays
        // under every filter.
        let filter = self.env_filter;
        let fits = |env: &Environment| match (filter, env.tag()) {
            (Some(want), Some(tag)) => want == tag,
            _ => true,
        };
        let shown = w.environments.iter().filter(|e| fits(e)).count();
        let count = match filter {
            Some(_) if !w.environments.is_empty() => {
                format!("{shown} of {}", w.environments.len())
            }
            _ => w.environments.len().to_string(),
        };
        let mut section = div()
            .flex()
            .flex_col()
            .child(super::workspaces_view::section_heading(
                IconName::SquareTerminal,
                "Profiles",
                count,
                Some(
                    Button::new("ws-env-new")
                        .toolbar_icon(IconName::Plus)
                        .label("New Profile")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_environment(window, cx);
                        }))
                        .into_any_element(),
                ),
                cx,
            ));
        if w.environments.is_empty() {
            section = section.child(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .text_size(zrem(13.))
                    .font_family(ui.clone())
                    .text_color(muted)
                    .child(
                        "A profile holds this project's keys and gives its CLIs (aws, \
                         kubectl, gcloud…) config of their own. Its terminal never sees \
                         another project's logins.",
                    ),
            );
        }
        if !w.environments.is_empty() && shown == 0 {
            section = section.child(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .text_size(zrem(13.))
                    .font_family(ui.clone())
                    .text_color(muted)
                    .child("No profile is for this environment."),
            );
        }
        for (ix, env) in w.environments.iter().enumerate() {
            if !fits(env) {
                continue;
            }
            let (edit_id, menu_id) = (env.id.clone(), env.id.clone());
            section = section.child(
                div()
                    .id(("ws-env", ix))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .w_full()
                    .h(px(52.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(border.opacity(0.5))
                    .child(
                        div()
                            .flex_none()
                            .size(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::SquareTerminal)
                                    .size(px(18.))
                                    .text_color(if env.production { red } else { muted }),
                            ),
                    )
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
                                    .gap_2()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(zrem(14.))
                                            .line_height(zrem(19.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .font_family(ui.clone())
                                            .text_color(fg)
                                            .child(env.name.clone()),
                                    )
                                    .when(env.production, |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .text_size(zrem(12.))
                                                .font_family(ui.clone())
                                                .text_color(red)
                                                .child("production"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(12.))
                                    .line_height(zrem(16.))
                                    .font_family(ui.clone())
                                    .text_color(muted)
                                    .child(env.summary()),
                            ),
                    )
                    .child(
                        Button::new(("ws-env-edit", ix))
                            .toolbar_icon(IconName::Pencil)
                            .label("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_environment(&edit_id, window, cx);
                            })),
                    )
                    .child(Self::terminal_button(
                        SharedString::from(format!("ws-env-term-{ix}")),
                        w,
                        env,
                        cx,
                    ))
                    .context_menu(move |menu, window, cx| {
                        Self::environment_menu(menu_id.clone(), menu, window, cx)
                    }),
            );
        }
        section.into_any_element()
    }

    /// The page while one environment is edited.
    pub(super) fn render_env_editor(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.env_edit else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (muted, fg, border, red, green) =
            (t.muted_foreground, t.foreground, t.border, t.red, t.green);
        let ui = crate::settings::ui_font();
        let folder = self.workspaces[wix]
            .environments
            .iter()
            .find(|e| e.id == edit.id)
            .map(|e| e.folder(&self.workspaces[wix]));
        let heading =
            |text: &'static str| crate::ui::caption_in(text, muted).px(px(20.)).mt(px(10.));
        let hint = |text: String| {
            div()
                .px(px(20.))
                .pb(px(8.))
                .text_size(zrem(12.))
                .font_family(ui.clone())
                .text_color(muted)
                .child(text)
        };

        let workspace = self.workspaces[wix].name.clone();
        let header = crate::ui::back_bar(
            crate::ui::back_button("env-back", workspace.clone()).on_click(cx.listener(
                |this, _, _, cx| {
                    this.env_edit = None;
                    cx.notify();
                },
            )),
            cx,
        )
        .child(
            div()
                .w(px(180.))
                .child(Input::new(&edit.name).small().font_family(ui.clone())),
        )
        .child(
            Checkbox::new("env-production")
                .label("Production")
                .checked(edit.production)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    if let Some(edit) = &mut this.env_edit {
                        edit.production = *checked;
                    }
                    cx.notify();
                })),
        )
        .child(div().flex_1())
        .child(
            Button::new("env-cancel")
                .small()
                .outline()
                .label("Cancel")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.env_edit = None;
                    cx.notify();
                })),
        )
        .child(
            Button::new("env-save")
                .primary()
                .small()
                .label("Save")
                .on_click(cx.listener(|this, _, _, cx| this.save_environment(cx))),
        );

        let mut clis = div().flex().flex_col();
        for (ix, cli) in Cli::ALL.into_iter().enumerate() {
            let ticked = edit.private.contains(&cli);
            clis = clis.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(34.))
                    .px(px(20.))
                    .child(
                        div().w(px(96.)).flex_none().child(
                            Checkbox::new(("env-cli", ix))
                                .label(cli.label())
                                .checked(ticked)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(edit) = &mut this.env_edit {
                                        edit.private.retain(|c| *c != cli);
                                        if *checked {
                                            edit.private.push(cli);
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(zrem(12.))
                            .font_family(ui.clone())
                            .text_color(muted)
                            .child(cli.note().unwrap_or("")),
                    )
                    .when(ticked && cli != Cli::Helm, |d| {
                        d.child(
                            Button::new(("env-cli-copy", ix))
                                .toolbar_icon(IconName::Copy)
                                .label("Copy My Current Login")
                                .tooltip("Start From the Config You Already Have for This CLI")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_login(cli, cx);
                                })),
                        )
                    }),
            );
        }

        let body = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_end()
                    .child(heading("VARIABLES"))
                    .child(div().flex_1())
                    .child(
                        div().pr(px(20.)).pb(px(2.)).child(
                            Button::new("env-dokploy")
                                .toolbar_icon(IconName::Plus)
                                .label("Add Dokploy Variables")
                                .tooltip("Dokploy Has No Config Folder to Move: It Takes Its Server and Token From Variables")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let Some(edit) = &this.env_edit else {
                                        return;
                                    };
                                    edit.variables.update(cx, |st, cx| {
                                        let mut text = st.value().to_string();
                                        if text.contains("DOKPLOY_URL") {
                                            return;
                                        }
                                        if !text.is_empty() && !text.ends_with('\n') {
                                            text.push('\n');
                                        }
                                        text.push_str(DOKPLOY_VARIABLES);
                                        st.set_value(text, window, cx);
                                    });
                                })),
                        ),
                    ),
            )
            .child(hint(
                "One per line, NAME=value, as in a .env file (paste one in). They are kept in \
                 the Keychain, not in a file."
                    .to_string(),
            ))
            .child(
                div()
                    .mx(px(20.))
                    .h(px(170.))
                    .border_1()
                    .border_color(border)
                    .rounded(crate::theme::RADIUS_SM)
                    .overflow_hidden()
                    .child(Editor::new(&edit.variables).bordered(false).h_full()),
            )
            .child(heading("PRIVATE CLI CONFIG"))
            .child(hint(
                "A ticked CLI keeps its logins and settings in a folder of this profile's \
                 own, so it starts signed out here and never touches your usual config."
                    .to_string(),
            ))
            .child(clis)
            .children(folder.map(|folder| {
                div()
                    .pt(px(8.))
                    .child(hint(format!("Kept in {}", folder.to_string_lossy())))
            }));

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .text_color(fg)
            .child(header)
            .child(crate::ui::page_header(
                crate::ui::icon_tile(IconName::SlidersHorizontal, None, cx),
                "Environment Profile",
                format!(
                    "Variables and CLI logins {workspace} runs with while this profile is chosen"
                ),
                crate::icons::workspace_color(&workspace),
                cx,
            ))
            .children(edit.note.clone().map(|(good, note)| {
                div()
                    .flex_none()
                    .px(px(20.))
                    .py(px(6.))
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .text_color(if good { green } else { red })
                    .child(note)
            }))
            .child(
                div()
                    .id("env-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }
}
