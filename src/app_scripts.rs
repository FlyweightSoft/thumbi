//! A workspace's scripts on its page (child module of `app`): the rows
//! read from each code folder's `workspace.scripts.json`, Run and Undo in
//! a terminal tab, and what the last run on this machine ended with.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::envs_view::folders;
use super::*;
use crate::workspaces::scripts::{self, Script, State};

/// One code folder and what its list file holds (`None`: it has none).
struct Listed {
    root: PathBuf,
    scripts: Option<Result<Vec<Script>, String>>,
}

/// A script running in a terminal tab.
struct Run {
    key: String,
    undo: bool,
    /// Where the shell writes the exit status when the script ends.
    marker: PathBuf,
}

#[derive(Default)]
pub(super) struct ScriptsState {
    /// The open workspace's code folders.
    lists: Vec<Listed>,
    states: HashMap<String, State>,
    runs: Vec<Run>,
    watching: bool,
}

impl ScriptsState {
    pub(super) fn load() -> Self {
        Self {
            states: scripts::load_states(),
            ..Default::default()
        }
    }

    pub(super) fn states(&self) -> &HashMap<String, State> {
        &self.states
    }

    /// What scripts did, as another window has it now.
    pub(super) fn set_states(&mut self, states: HashMap<String, State>) {
        self.states = states;
    }
}

fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| root.to_string_lossy().to_string())
}

impl ThumbiApp {
    /// Read the open workspace's list files again.
    pub(super) fn reload_scripts(&mut self, cx: &mut Context<Self>) {
        let roots = match self.collection.as_ref() {
            Some(name) => self
                .workspaces
                .iter()
                .find(|w| &w.name == name)
                .map(folders)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        self.scripts.lists = roots
            .into_iter()
            .map(|root| Listed {
                scripts: scripts::load(&root),
                root,
            })
            .collect();
        cx.notify();
    }

    /// A workspace was deleted: what its scripts did is forgotten.
    pub(super) fn forget_scripts_of(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        if scripts::forget_workspace(&mut self.scripts.states, workspace_id) {
            scripts::save_states(&self.scripts.states);
            self.share_lists(cx);
        }
    }

    /// Run a script (or its undo) in a terminal tab, asking first when the
    /// file says to, for an undo, and with a production profile.
    fn run_script(
        &mut self,
        root: PathBuf,
        name: String,
        undo: bool,
        env_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(script) = self.script(&root, &name) else {
            return;
        };
        let Some(command) = script.command(undo).map(str::to_string) else {
            return;
        };
        let production = env_id.as_ref().is_some_and(|id| {
            self.workspaces
                .iter()
                .flat_map(|w| w.environments.iter())
                .any(|e| &e.id == id && e.production)
        });
        if !(undo || script.confirm || production) {
            return self.start_script(root, name, undo, env_id, cx);
        }
        let title = if undo {
            format!("Undo “{name}”?")
        } else {
            format!("Run “{name}”?")
        };
        let mut detail = format!("This runs: {command}");
        if production {
            detail.push_str("\nIt runs with a production profile.");
        }
        let answer = crate::dialog_keys::confirm(
            window,
            if production || undo {
                PromptLevel::Warning
            } else {
                PromptLevel::Info
            },
            &title,
            Some(&detail),
            if undo { "Undo" } else { "Run" },
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.start_script(root, name, undo, env_id, cx);
            });
        })
        .detach();
    }

    fn script(&self, root: &Path, name: &str) -> Option<Script> {
        let listed = self.scripts.lists.iter().find(|l| l.root == root)?;
        let list = listed.scripts.as_ref()?.as_ref().ok()?;
        list.iter().find(|s| s.name == name).cloned()
    }

    fn start_script(
        &mut self,
        root: PathBuf,
        name: String,
        undo: bool,
        env_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(script) = self.script(&root, &name) else {
            return;
        };
        let Some(command) = script.command(undo).map(str::to_string) else {
            return;
        };
        let Some(w) = self
            .collection
            .as_ref()
            .and_then(|open| self.workspaces.iter().find(|w| &w.name == open))
        else {
            return;
        };
        let place = script.place(&root);
        if !place.is_dir() {
            self.collection_notice = Some(format!("{} is not a folder.", place.display()));
            cx.notify();
            return;
        }
        let mut production = false;
        let mut variables = Vec::new();
        if let Some(env) = env_id
            .as_ref()
            .and_then(|id| w.environments.iter().find(|e| &e.id == id))
        {
            production = env.production;
            variables = match env.build(w) {
                Ok(variables) => variables,
                Err(e) => {
                    self.collection_notice = Some(e);
                    cx.notify();
                    return;
                }
            };
        }
        let runs = scripts::runs_folder();
        if let Err(e) = std::fs::create_dir_all(&runs) {
            self.collection_notice = Some(format!("{}: {e}", runs.display()));
            cx.notify();
            return;
        }
        let marker = runs.join(format!("{}.exit", crate::workspaces::env::new_id()));
        variables.push((
            scripts::DONE_VARIABLE.to_string(),
            marker.to_string_lossy().to_string(),
        ));
        let key = scripts::key(&w.id, &root, &name);
        let start = crate::local::Start {
            title: format!("{} · {}{name}", w.name, if undo { "Undo " } else { "" }),
            production,
            variables,
            folder: Some(place),
            command: Some(scripts::line(&command)),
        };
        // A run of the same script that never reported is replaced.
        self.scripts.runs.retain(|run| {
            if run.key == key {
                let _ = std::fs::remove_file(&run.marker);
            }
            run.key != key
        });
        self.scripts.runs.push(Run { key, undo, marker });
        self.collection_notice = None;
        let local = self.local_view(cx);
        local.update(cx, |view, cx| view.open(start, cx));
        self.show_local(cx);
        self.watch_scripts(cx);
    }

    /// Note the scripts that have ended. True while any is still running.
    fn settle_scripts(&mut self, cx: &mut Context<Self>) -> bool {
        // With every terminal closed, nothing can report any more.
        let closed = self.local_count(cx) == 0;
        let mut changed = false;
        let mut left = Vec::new();
        for run in std::mem::take(&mut self.scripts.runs) {
            match scripts::finished(&run.marker) {
                Some(code) => {
                    let at = chrono::Local::now().timestamp();
                    self.scripts
                        .states
                        .insert(run.key.clone(), State::after(run.undo, code, at));
                    let _ = std::fs::remove_file(&run.marker);
                    changed = true;
                }
                None if closed => {
                    let _ = std::fs::remove_file(&run.marker);
                    changed = true;
                }
                None => left.push(run),
            }
        }
        self.scripts.runs = left;
        if changed {
            scripts::save_states(&self.scripts.states);
            self.share_lists(cx);
            cx.notify();
        }
        let others = windows::others(cx.entity_id(), cx);
        let elsewhere = others
            .iter()
            .any(|app| !app.read(cx).scripts.runs.is_empty());
        if self.scripts.runs.is_empty() && !elsewhere {
            // (Goes only when empty, and when no window's script has yet to
            // report there.)
            let _ = std::fs::remove_dir(scripts::runs_folder());
        }
        !self.scripts.runs.is_empty()
    }

    fn watch_scripts(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.scripts.watching, true) {
            return;
        }
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let go_on = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    let go_on = this.settle_scripts(cx);
                    this.scripts.watching = go_on;
                    go_on
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Run or Undo: a button, or with profiles a menu of which to use.
    #[allow(clippy::too_many_arguments)]
    fn script_button(
        id: SharedString,
        label: &'static str,
        icon: IconName,
        primary: bool,
        root: &Path,
        name: &str,
        undo: bool,
        profiles: &[(String, String)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // (Plain on every row: a page of rows is not a page of main actions.)
        let _ = primary;
        let button = Button::new(id).toolbar_icon(icon).label(label);
        let (root, name) = (root.to_path_buf(), name.to_string());
        if profiles.is_empty() {
            return button
                .tooltip(if undo {
                    "Run Its Undo Command in a Terminal"
                } else {
                    "Run It in a Terminal"
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_script(root.clone(), name.clone(), undo, None, window, cx);
                }))
                .into_any_element();
        }
        let profiles = profiles.to_vec();
        button
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let choices = profiles
                    .iter()
                    .map(|(id, label)| (Some(id.clone()), format!("With “{label}”")))
                    .chain([(None, "Without a Profile".to_string())]);
                for (env_id, label) in choices {
                    let (root, name) = (root.clone(), name.clone());
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        with_app(app_of(window, cx), cx, |this, cx| {
                            this.run_script(
                                root.clone(),
                                name.clone(),
                                undo,
                                env_id.clone(),
                                window,
                                cx,
                            )
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// The Scripts part of a workspace's page.
    pub(super) fn scripts_section(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, red, green) =
            (t.muted_foreground, t.foreground, t.border, t.red, t.green);
        let ui = crate::settings::ui_font();
        let w = &self.workspaces[wix];
        let profiles: Vec<(String, String)> = w
            .environments
            .iter()
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        let lists = &self.scripts.lists;
        let total: usize = lists
            .iter()
            .filter_map(|l| l.scripts.as_ref()?.as_ref().ok())
            .map(Vec::len)
            .sum();
        let with_file = lists.iter().filter(|l| l.scripts.is_some()).count();
        let reload = (!lists.is_empty()).then(|| {
            Button::new("ws-scripts-reload")
                .toolbar_icon(IconName::RefreshCw)
                .label("Reload")
                .tooltip(format!("Read {} Again", scripts::FILE))
                .on_click(cx.listener(|this, _, _, cx| this.reload_scripts(cx)))
                .into_any_element()
        });
        let mut section = div()
            .flex()
            .flex_col()
            .child(super::workspaces_view::section_heading(
                IconName::Play,
                "Scripts",
                total.to_string(),
                reload,
                cx,
            ));
        let hint = |text: String| {
            div()
                .px(px(16.))
                .py(px(10.))
                .text_size(zrem(13.))
                .font_family(ui.clone())
                .text_color(muted)
                .child(text)
        };
        if lists.is_empty() {
            return section
                .child(hint(
                    "Link a code folder above to run its scripts from here.".to_string(),
                ))
                .into_any_element();
        }
        if with_file == 0 {
            return section
                .child(hint(format!(
                    "Put a file named {} at the root of a linked folder. It lists the \
                     project's scripts by name: the command to run, and optionally the \
                     command that undoes it.",
                    scripts::FILE
                )))
                .child(
                    div().px(px(16.)).pb(px(10.)).child(
                        Button::new("ws-scripts-example")
                            .toolbar_icon(IconName::Copy)
                            .label("Copy an Example File")
                            .on_click(|_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    scripts::EXAMPLE.to_string(),
                                ));
                            }),
                    ),
                )
                .into_any_element();
        }
        let mut row_ix = 0usize;
        for listed in lists {
            let Some(result) = &listed.scripts else {
                continue;
            };
            if with_file > 1 {
                section = section.child(
                    div()
                        .px(px(16.))
                        .pt(px(8.))
                        .pb(px(2.))
                        .text_size(zrem(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .font_family(ui.clone())
                        .text_color(muted)
                        .child(folder_name(&listed.root)),
                );
            }
            let list = match result {
                Ok(list) => list,
                Err(e) => {
                    section = section.child(
                        div()
                            .px(px(16.))
                            .py(px(10.))
                            .text_size(zrem(13.))
                            .font_family(ui.clone())
                            .text_color(red)
                            .child(e.clone()),
                    );
                    continue;
                }
            };
            if list.is_empty() {
                section = section.child(hint(format!("{} lists no scripts.", scripts::FILE)));
            }
            for script in list {
                let ix = row_ix;
                row_ix += 1;
                let key = scripts::key(&w.id, &listed.root, &script.name);
                let state = self.scripts.states.get(&key).copied();
                let running = self.scripts.runs.iter().find(|r| r.key == key);
                let (mark, mark_color) = match (running, state) {
                    (Some(run), _) if run.undo => ("Undoing…".to_string(), fg),
                    (Some(_), _) => ("Running…".to_string(), fg),
                    (None, Some(state)) if state.failed() => (state.label(), red),
                    (None, Some(state)) if state.set_up() => (state.label(), green),
                    (None, Some(state)) => (state.label(), muted),
                    (None, None) => ("Not run yet".to_string(), muted),
                };
                let about = if script.about.trim().is_empty() {
                    script.run.trim().to_string()
                } else {
                    script.about.trim().to_string()
                };
                let set_up = state.is_some_and(State::set_up);
                let can_undo = script.command(true).is_some() && set_up && running.is_none();
                let mut row = div()
                    .id(("ws-script", ix))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .w_full()
                    .min_h(px(52.))
                    .py(px(6.))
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
                                Icon::new(IconName::Play)
                                    .size(px(17.))
                                    .text_color(if set_up { green } else { muted }),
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
                                            .child(script.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(zrem(12.))
                                            .font_family(ui.clone())
                                            .text_color(mark_color)
                                            .child(mark),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(zrem(12.))
                                    .line_height(zrem(16.))
                                    .font_family(ui.clone())
                                    .text_color(muted)
                                    .child(about),
                            ),
                    );
                if can_undo {
                    row = row.child(Self::script_button(
                        SharedString::from(format!("ws-script-undo-{ix}")),
                        "Undo",
                        IconName::Undo2,
                        false,
                        &listed.root,
                        &script.name,
                        true,
                        &profiles,
                        cx,
                    ));
                }
                row = row.child(Self::script_button(
                    SharedString::from(format!("ws-script-run-{ix}")),
                    if set_up { "Run Again" } else { "Run" },
                    IconName::Play,
                    !set_up,
                    &listed.root,
                    &script.name,
                    false,
                    &profiles,
                    cx,
                ));
                section = section.child(row);
            }
        }
        section.into_any_element()
    }
}
