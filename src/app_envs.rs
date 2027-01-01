//! A workspace's environments on its page (child module of `app`): the
//! rows with their Open Terminal buttons, the page of one profile (its
//! CLIs with where each comes from and who it is signed in as, and its
//! secrets), the page of this Mac's secrets, and the hand-over to the
//! local terminals.

use std::path::PathBuf;
use std::time::Duration;

use crate::ui::checkbox::Checkbox;
use crate::ui::input::InputEvent;
use crate::ui::menu::PopupMenu;
use gpui_kit::component::input::{Editor, EditorState};

use super::*;
use crate::workspaces::Workspace;
use crate::workspaces::env::{
    self, Cli, DOKPLOY_VARIABLES, Environment, From as Origin, Login, Look, Shared,
};

/// One environment being edited, or this Mac's secrets.
pub(super) struct EnvEdit {
    /// The secrets as they were when last read or saved.
    as_read: String,
    /// The rest of the profile as it was then.
    was: Kept,
    /// Empty for this Mac's secrets.
    id: String,
    name: Entity<InputState>,
    /// `NAME=value` lines.
    variables: Entity<EditorState>,
    production: bool,
    private: Vec<Cli>,
    /// What the last action said (a copy that worked, a save that didn't).
    note: Option<(bool, String)>,
    /// The names of this Mac's secrets (none on their own page).
    shared: Vec<String>,
    /// The secrets as `.env` text, values and all, not as rows.
    as_text: bool,
    /// The secret being added or changed.
    line: Option<SecretLine>,
    logins: Vec<(Cli, Login)>,
    /// What the user's shell sets itself, over the profile's.
    shell: Vec<String>,
    /// The Keychain didn't give the secrets: they aren't shown, and above
    /// all aren't written back as none.
    unread: bool,
    /// Show the CLIs that aren't installed too.
    all_clis: bool,
}

struct SecretLine {
    /// The name it had (a change, not an addition).
    was: Option<String>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// Return in the value keeps it.
    _enter: Subscription,
}

impl EnvEdit {
    fn this_mac(&self) -> bool {
        self.id.is_empty()
    }

    /// The secrets' names as they stand in the text.
    fn names(&self, cx: &App) -> Vec<String> {
        env::parse(&self.variables.read(cx).value())
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// Something was typed or ticked here and not saved yet.
    fn unsaved(&self, cx: &App) -> bool {
        let boxes = self.line.as_ref().is_some_and(|line| {
            let typed = |input: &Entity<InputState>| !input.read(cx).value().is_empty();
            typed(&line.value) || (line.was.is_none() && typed(&line.name))
        });
        let secrets = !self.unread && self.variables.read(cx).value().as_ref() != self.as_read;
        let rest = !self.this_mac()
            && (self.name.read(cx).value().trim() != self.was.name
                || self.production != self.was.production
                || in_order(&self.private) != self.was.private);
        boxes || secrets || rest
    }

    /// Those of them with nothing after the `=`.
    fn empty(&self, cx: &App) -> Vec<String> {
        env::parse(&self.variables.read(cx).value())
            .into_iter()
            .filter(|(_, value)| value.is_empty())
            .map(|(name, _)| name)
            .collect()
    }
}

/// What a profile's page writes besides its secrets.
#[derive(Default, PartialEq)]
struct Kept {
    name: String,
    production: bool,
    private: Vec<env::Cli>,
}

/// The same CLIs in one order: the list's own changes when it is read back.
fn in_order(private: &[env::Cli]) -> Vec<env::Cli> {
    let all = env::Cli::ALL.into_iter();
    all.filter(|cli| private.contains(cli)).collect()
}

impl Kept {
    fn of(env: &Environment) -> Self {
        Self {
            name: env.name.clone(),
            production: env.production,
            private: in_order(&env.private),
        }
    }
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

    /// The profile page has something on it that isn't saved.
    pub(super) fn profile_unsaved(&self, cx: &App) -> bool {
        self.env_edit.as_ref().is_some_and(|edit| edit.unsaved(cx))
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
        self.run_in_env(workspace, env_id, folder, None, cx);
    }

    /// The same, with a command typed into it: what to call it, and the
    /// command.
    pub(super) fn run_in_env(
        &mut self,
        workspace: &str,
        env_id: &str,
        folder: Option<PathBuf>,
        command: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.touch_workspace(workspace, cx);
        let Some(w) = self.workspaces.iter().find(|w| w.name == workspace) else {
            return;
        };
        let Some(env) = w.environments.iter().find(|e| e.id == env_id) else {
            return;
        };
        let variables = match env.build(w) {
            Ok(variables) => variables,
            Err(e) => {
                // (The profile's page covers the workspace's, notice and all.)
                match &mut self.env_edit {
                    Some(edit) => edit.note = Some((false, e)),
                    None => self.collection_notice = Some(e),
                }
                cx.notify();
                return;
            }
        };
        let (title, command) = match command {
            Some((title, command)) => (
                format!("{} · {} · {title}", w.name, env.name),
                Some(command),
            ),
            None => (format!("{} · {}", w.name, env.name), None),
        };
        let folder = folder
            .or_else(|| folders(w).into_iter().next())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        let start = crate::local::Start {
            title,
            production: env.production,
            variables,
            folder,
            command,
        };
        let local = self.local_view(cx);
        local.update(cx, |view, cx| view.open(start, cx));
        self.show_local(cx);
    }

    /// A command in a terminal with no profile: this computer's own
    /// logins, as any terminal has them.
    pub(super) fn run_on_this_mac(
        &mut self,
        workspace: &str,
        title: String,
        command: String,
        cx: &mut Context<Self>,
    ) {
        let start = crate::local::Start {
            title: format!("{workspace} · {title}"),
            production: false,
            variables: Vec::new(),
            folder: dirs::home_dir(),
            command: Some(command),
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
        let Some(env) = w.environments.iter().find(|e| e.id == env_id).cloned() else {
            return;
        };
        let text = env.text(w);
        self.open_env_page(Some(&env), text, window, cx);
        // Which CLIs there are, and who is signed in: looked at again
        // while the page is open, as a sign-in in a terminal changes it.
        self.rescan_installed(cx);
        let id = env.id;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let shell = cx
                .background_executor()
                .spawn(async { crate::installed::shell_sets(&env::deciding_names()) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, _| {
                if let Some(edit) = &mut this.env_edit {
                    edit.shell = shell;
                }
            });
            loop {
                let Ok(Some(look)) =
                    weak.update(cx, |this: &mut ThumbiApp, cx| this.login_look(&id, cx))
                else {
                    return;
                };
                let logins = cx.background_executor().spawn(async move { look() }).await;
                let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    if let Some(edit) = this.env_edit.as_mut().filter(|e| e.id == id)
                        && edit.logins != logins
                    {
                        edit.logins = logins;
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    /// What finds out who is signed in, as the page stands. `None` once
    /// the page is closed.
    fn login_look(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<impl FnOnce() -> Vec<(Cli, Login)> + Send + 'static + use<>> {
        let edit = self.env_edit.as_ref().filter(|e| e.id == id)?;
        let w = &self.workspaces[self.collection_ix()?];
        let folder = w.environments.iter().find(|e| e.id == id)?.folder(w);
        let empty = edit.empty(cx);
        let secrets: Vec<String> = env::origins(&edit.private, &edit.names(cx), &edit.shared)
            .into_iter()
            .filter(|(name, from)| !matches!(from, Origin::HeldBack(_)) && !empty.contains(name))
            .map(|(name, _)| name)
            .collect();
        let look = Look {
            private: edit.private.clone(),
            secrets,
            shell: edit.shell.clone(),
            folder,
            home: dirs::home_dir().unwrap_or_default(),
        };
        Some(move || {
            Cli::ALL
                .into_iter()
                .map(|cli| (cli, env::login(cli, &look)))
                .collect()
        })
    }

    /// The page of the secrets every profile gets.
    fn edit_this_mac(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Shared::load().text();
        self.open_env_page(None, text, window, cx);
    }

    fn open_env_page(
        &mut self,
        env: Option<&Environment>,
        text: Result<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unread = text.is_err();
        let (text, note) = match text {
            Ok(text) => (text, None),
            Err(e) => (String::new(), Some((false, e))),
        };
        let env_name = env.map(|e| e.name.clone()).unwrap_or_default();
        let name = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder("Profile name (dev, staging, prod…)");
            st.set_value(env_name, window, cx);
            st
        });
        let read = text.clone();
        let variables = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false);
            st.set_value(text, window, cx);
            st
        });
        self.env_edit = Some(EnvEdit {
            as_read: read,
            was: env.map(Kept::of).unwrap_or_default(),
            id: env.map(|e| e.id.clone()).unwrap_or_default(),
            name,
            variables,
            production: env.is_some_and(|e| e.production),
            private: env.map(|e| e.private.clone()).unwrap_or_default(),
            note,
            shared: match env {
                Some(_) => Shared::load().names,
                None => Vec::new(),
            },
            as_text: false,
            line: None,
            logins: Vec::new(),
            shell: Vec::new(),
            unread,
            all_clis: false,
        });
        cx.notify();
    }

    /// Save and go back.
    fn save_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.apply_environment(window, cx) {
            self.env_edit = None;
            cx.notify();
        }
    }

    /// Save and stay. False when it couldn't be (the page says why).
    fn apply_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // A secret still in its boxes is meant to be kept.
        if self.env_edit.as_ref().is_some_and(|e| e.line.is_some())
            && !self.keep_secret_line(window, cx)
        {
            return false;
        }
        let (Some(edit), Some(wix)) = (&self.env_edit, self.collection_ix()) else {
            return false;
        };
        let text = edit.variables.read(cx).value().to_string();
        let unread = edit.unread;
        // Saving writes all of it: not over what another window saved since.
        if !edit.this_mac() {
            let env = (self.workspaces[wix].environments.iter()).find(|e| e.id == edit.id);
            if env.is_some_and(|env| Kept::of(env) != edit.was) {
                let why = "This profile was changed in another window. Copy what you typed, \
                           then go back and open this page again.";
                return self.env_saved(Err(why.to_string()), cx);
            }
        }
        if !unread {
            let now = if edit.this_mac() {
                Shared::load().text()
            } else {
                let w = &self.workspaces[wix];
                match w.environments.iter().find(|e| e.id == edit.id) {
                    Some(env) => env.text(w),
                    None => Ok(edit.as_read.clone()),
                }
            };
            // (Blank text is kept as none at all.)
            let blank = |text: &str| text.trim().is_empty();
            let same = |now: &str| now == edit.as_read || (blank(now) && blank(&edit.as_read));
            if now.is_ok_and(|now| !same(&now)) {
                let why = "These secrets were changed in another window. Copy what you typed, \
                           then go back and open this page again.";
                return self.env_saved(Err(why.to_string()), cx);
            }
        }
        if edit.this_mac() {
            let stored = if unread {
                Err("The secrets weren't read, so there is nothing to save.".to_string())
            } else {
                Shared::load().store(&text)
            };
            return self.env_saved(stored, cx);
        }
        let name = edit.name.read(cx).value().trim().to_string();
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
                    // (Secrets that weren't read are left as they are.)
                    Some(env) => (if unread {
                        Ok(())
                    } else {
                        env.store(&header, &text)
                    })
                    .map(|()| {
                        env.name = name;
                        env.production = production;
                        env.private = private;
                    }),
                    None => Err("This profile was deleted.".to_string()),
                }
            }
        };
        if stored.is_ok() {
            self.persist_workspaces(cx);
        }
        self.env_saved(stored, cx)
    }

    fn env_saved(&mut self, stored: Result<(), String>, cx: &mut Context<Self>) -> bool {
        let ok = stored.is_ok();
        let saved = self.collection_ix().map(|ix| &self.workspaces[ix]);
        if let Some(edit) = &mut self.env_edit {
            if ok {
                let env = saved.and_then(|w| w.environments.iter().find(|e| e.id == edit.id));
                edit.was = env.map(Kept::of).unwrap_or_default();
                edit.as_read = edit.variables.read(cx).value().to_string();
            }
            edit.note = stored.err().map(|e| (false, e));
        }
        cx.notify();
        ok
    }

    /// Ask the Keychain again for secrets it didn't give.
    fn read_secrets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.env_edit else {
            return;
        };
        let text = if edit.this_mac() {
            Shared::load().text()
        } else {
            let Some(w) = self.collection_ix().map(|ix| &self.workspaces[ix]) else {
                return;
            };
            match w.environments.iter().find(|e| e.id == edit.id) {
                Some(env) => env.text(w),
                None => return,
            }
        };
        if let Some(edit) = &mut self.env_edit {
            match text {
                Ok(text) => {
                    edit.as_read = text.clone();
                    edit.variables
                        .update(cx, |st, cx| st.set_value(text, window, cx));
                    edit.unread = false;
                    edit.note = None;
                }
                Err(e) => edit.note = Some((false, e)),
            }
        }
        cx.notify();
    }

    /// Open the boxes for a secret: a new one, or `name`'s new value.
    fn edit_secret(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // (One already in the boxes is kept first.)
        if !self.keep_secret_line(window, cx) {
            return;
        }
        let Some(edit) = &mut self.env_edit else {
            return;
        };
        let was = name.map(str::to_string);
        let name = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("NAME");
            st.set_value(was.clone().unwrap_or_default(), window, cx);
            st
        });
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Value")
        });
        let first = if was.is_some() { &value } else { &name };
        first.read(cx).focus_handle(cx).focus(window, cx);
        let enter = cx.subscribe_here(&value, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.keep_secret_line(window, cx);
            }
        });
        edit.line = Some(SecretLine {
            was,
            name,
            value,
            _enter: enter,
        });
        edit.note = None;
        cx.notify();
    }

    /// Put the secret in the boxes into the text. False when it can't be.
    fn keep_secret_line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(edit) = &mut self.env_edit else {
            return false;
        };
        let Some(line) = &edit.line else {
            return true;
        };
        let name = line.name.read(cx).value().trim().to_string();
        let value = line.value.read(cx).value().to_string();
        if value.is_empty() && (name.is_empty() || line.was.is_some()) {
            edit.line = None;
            cx.notify();
            return true;
        }
        // The box takes the line ends out of what is pasted, and a key
        // without them is broken.
        let joined = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| {
                let text = text.trim();
                text.contains('\n') && text.replace(['\r', '\n'], "") == value.trim()
            });
        let problem = if joined || value.starts_with("-----BEGIN ") {
            Some(
                "That value has several lines, and a secret is one. Keep it in a file and \
                 make the secret its path.",
            )
        } else if !env::valid_name(&name) {
            Some("A secret's name is letters, digits and _, and doesn't start with a digit.")
        } else if value.is_empty() {
            Some("Give the secret a value, or cancel it.")
        } else {
            None
        };
        if let Some(problem) = problem {
            edit.note = Some((false, problem.to_string()));
            cx.notify();
            return false;
        }
        edit.variables.update(cx, |st, cx| {
            let text = env::set_line(&st.value(), &name, &value);
            st.set_value(text, window, cx);
        });
        edit.line = None;
        edit.note = None;
        cx.notify();
        true
    }

    fn remove_secret(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.env_edit {
            edit.variables.update(cx, |st, cx| {
                let text = env::remove_line(&st.value(), name);
                st.set_value(text, window, cx);
            });
            cx.notify();
        }
    }

    /// Save that a CLI is separate, and nothing else on the page: what is
    /// about to be put in its folder is for nothing otherwise.
    fn save_separate(&mut self, cli: Cli, cx: &mut Context<Self>) {
        let wix = self.collection_ix();
        let (Some(edit), Some(wix)) = (&mut self.env_edit, wix) else {
            return;
        };
        if let Some(env) = self.workspaces[wix]
            .environments
            .iter_mut()
            .find(|e| e.id == edit.id)
            && !env::is_separate(&env.private, cli)
        {
            env::set_separate(&mut env.private, cli, true);
            env::set_separate(&mut edit.was.private, cli, true);
            edit.was.private = in_order(&edit.was.private);
            self.persist_workspaces(cx);
        }
    }

    /// Run a CLI's sign-in in the profile's terminal.
    fn sign_in(&mut self, cli: Cli, command: &str, cx: &mut Context<Self>) {
        self.save_separate(cli, cx);
        let (Some(edit), Some(wix)) = (&self.env_edit, self.collection_ix()) else {
            return;
        };
        let w = &self.workspaces[wix];
        let Some(env) = w.environments.iter().find(|e| e.id == edit.id) else {
            return;
        };
        let command = env.sign_in_line(w, cli, command);
        let (workspace, id) = (w.name.clone(), env.id.clone());
        let title = format!("{} sign-in", cli.label());
        self.run_in_env(&workspace, &id, None, Some((title, command)), cx);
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
        let workspace = w.id.clone();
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
                let Some(w) = this.workspaces.iter_mut().find(|w| w.id == workspace) else {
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
        self.save_separate(cli, cx);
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
                        move |_, window, cx| {
                            with_app(app_of(window, cx), cx, |this, cx| {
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
        // Without its label, where something else needs the room.
        small: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let first = workspace.environments.first()?;
        let button = Button::new(SharedString::from(format!(
            "ws-row-term-{}",
            workspace.name
        )))
        .toolbar_icon(IconName::SquareTerminal)
        .when(!small, |b| b.label("Terminal"))
        .when(small, |b| b.px(px(4.)).tooltip("Open a Terminal"));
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
                            move |_, window, cx| {
                                with_app(app_of(window, cx), cx, |this, cx| {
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
        menu.item(
            PopupMenuItem::new("Open Terminal").on_click(move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    if let Some(name) = this.collection.clone() {
                        this.open_env_terminal(&name, &open, None, cx);
                    }
                });
            }),
        )
        .item(PopupMenuItem::new("Edit…").on_click(move |_, window, cx| {
            with_app(app_of(window, cx), cx, |this, cx| {
                this.edit_environment(&edit, window, cx)
            });
        }))
        .item(
            PopupMenuItem::new("Duplicate").on_click(move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
                    this.duplicate_environment(&copy, cx)
                });
            }),
        )
        .separator()
        .item(crate::theme::danger_item(
            "Delete…",
            move |_, window, cx| {
                with_app(app_of(window, cx), cx, |this, cx| {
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
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("ws-env-mac")
                                .toolbar_icon(IconName::KeyRound)
                                .label("This Mac's Secrets")
                                .tooltip("Secrets Every Profile of Every Workspace Gets")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.edit_this_mac(window, cx);
                                })),
                        )
                        .child(
                            Button::new("ws-env-new")
                                .toolbar_icon(IconName::Plus)
                                .label("New Profile")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_environment(window, cx);
                                })),
                        )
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
                        "A profile (dev, staging, prod…) is this Mac's setup with changes for \
                         this project: its own secrets, and its own logins for the CLIs you \
                         choose. Open its terminal and they are all in place.",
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

    /// The page of one profile, or of this Mac's secrets.
    pub(super) fn render_env_editor(&self, wix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.env_edit else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (fg, red, green) = (t.foreground, t.red, t.green);
        let ui = crate::settings::ui_font();
        let workspace = self.workspaces[wix].name.clone();
        let this_mac = edit.this_mac();
        let mut header = crate::ui::back_bar(
            crate::ui::back_button("env-back", workspace.clone()).on_click(cx.listener(
                |this, _, _, cx| {
                    this.env_edit = None;
                    cx.notify();
                },
            )),
            cx,
        );
        if !this_mac {
            header = header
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
                );
        }
        let header = header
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
                    .on_click(cx.listener(|this, _, window, cx| this.save_environment(window, cx))),
            );
        let title = if this_mac {
            crate::ui::page_header(
                crate::ui::icon_tile(IconName::KeyRound, None, cx),
                "This Mac's Secrets",
                "Every profile of every workspace gets these, unless it has its own",
                crate::ui::APP_TINT,
                cx,
            )
        } else {
            crate::ui::page_header(
                crate::ui::icon_tile(IconName::SlidersHorizontal, None, cx),
                "Profile",
                format!("This Mac's setup, with what you change here for {workspace}"),
                crate::icons::workspace_color(&workspace),
                cx,
            )
        };
        let mut body = div().flex().flex_col().pb(px(16.));
        if !this_mac {
            body = body.child(self.profile_clis(edit, cx));
        }
        body = body.child(self.profile_secrets(edit, cx));

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .text_color(fg)
            .child(header)
            .child(title)
            .children(edit.note.clone().map(|(good, note)| {
                div()
                    .flex_none()
                    .px(px(20.))
                    .py(px(6.))
                    .text_size(zrem(12.))
                    .font_family(ui)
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

    /// A part's caption, with what can be done to all of it on the right.
    fn profile_heading(text: &'static str, actions: Div, cx: &App) -> Div {
        div()
            .flex()
            .items_end()
            .mt(px(10.))
            .child(crate::ui::caption_in(text, cx.theme().muted_foreground).px(px(20.)))
            .child(div().flex_1())
            .child(actions.flex().gap_2().pr(px(20.)).pb(px(2.)))
    }

    fn profile_hint(text: impl Into<SharedString>, cx: &App) -> Div {
        div()
            .px(px(20.))
            .pb(px(8.))
            .text_size(zrem(12.))
            .font_family(crate::settings::ui_font())
            .text_color(cx.theme().muted_foreground)
            .child(text.into())
    }

    /// The CLIs: where each comes from and who it is signed in as.
    fn profile_clis(&self, edit: &EnvEdit, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let looked = self.installed_at("").is_some();
        let here = |cli: Cli| matches!(self.installed_at(cli.label()), Some(Some(_)));
        let (shown, rest): (Vec<Cli>, Vec<Cli>) = Cli::ALL
            .into_iter()
            .partition(|cli| here(*cli) || env::is_separate(&edit.private, *cli));
        let mut out = div()
            .flex()
            .flex_col()
            .child(Self::profile_heading("CLIS AND LOGINS", div(), cx))
            .child(Self::profile_hint(
                "Each one is signed in as you are on this Mac. Separate gives it a login and \
                 settings of this profile's own, which no other profile's terminal uses.",
                cx,
            ));
        if !looked {
            out = out.child(Self::profile_hint("Looking for your CLIs…", cx));
        } else if shown.is_empty() {
            out = out.child(Self::profile_hint(
                "None of the CLIs a profile can keep separate is installed.",
                cx,
            ));
        }
        for cli in shown {
            out = out.child(self.cli_row(edit, cli, cx));
        }
        if looked && !rest.is_empty() {
            if edit.all_clis {
                for cli in rest {
                    out = out.child(self.cli_row(edit, cli, cx));
                }
            } else {
                let names: Vec<&str> = rest.iter().map(|c| c.label()).collect();
                out = out.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(20.))
                        .py(px(6.))
                        .text_size(zrem(12.))
                        .font_family(crate::settings::ui_font())
                        .text_color(muted)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("Not installed: {}", names.join(", "))),
                        )
                        .child(
                            Button::new("env-all-clis")
                                .toolbar()
                                .label("Show")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(edit) = &mut this.env_edit {
                                        edit.all_clis = true;
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        out
    }

    fn cli_row(&self, edit: &EnvEdit, cli: Cli, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, green, yellow) = (
            t.muted_foreground,
            t.foreground,
            t.border,
            t.green,
            t.yellow,
        );
        let ui = crate::settings::ui_font();
        let separate = env::is_separate(&edit.private, cli);
        let origin = match self.installed_at(cli.label()) {
            None => String::new(),
            Some(None) => "Not installed".to_string(),
            Some(Some(("Other", None))) => "Installed".to_string(),
            Some(Some(("Other", Some(version)))) => version,
            Some(Some((source, Some(version)))) => format!("{version} · {source}"),
            Some(Some((source, None))) => source.to_string(),
        };
        let login = edit
            .logins
            .iter()
            .find(|(c, _)| *c == cli)
            .map(|(_, login)| login.clone());
        let (who, color) = match &login {
            None => (String::new(), muted),
            Some(Login::ThisMac { found: true }) => ("Same as this Mac".to_string(), muted),
            Some(Login::ThisMac { found: false }) => {
                ("Same as this Mac (no login found)".to_string(), muted)
            }
            Some(Login::Variable(name)) => (format!("Uses {name}"), green),
            Some(Login::Shell(name)) => (
                format!("Uses {name} from your shell's startup files"),
                yellow,
            ),
            Some(Login::SignedIn) => ("Signed in · this profile".to_string(), green),
            Some(Login::SignedOut) => ("Not signed in · this profile".to_string(), yellow),
            Some(Login::SettingsOnly) => ("Settings · this profile".to_string(), muted),
        };
        let ix = cli as usize;
        let mut actions = div().flex_none().flex().items_center().gap_2();
        if !separate {
            actions = actions.child(
                Button::new(("env-cli-separate", ix))
                    .toolbar()
                    .outline()
                    .label("Separate")
                    .tooltip("Give This Profile Its Own Login")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_cli_separate(cli, true, cx);
                    })),
            );
        } else {
            let ways = cli.sign_in();
            // Only what is installed can be signed in to.
            let can = matches!(self.installed_at(cli.label()), Some(Some(_)));
            if can && login == Some(Login::SignedOut) {
                if let [(_, command)] = ways {
                    actions = actions.child(
                        Button::new(("env-cli-sign-in", ix))
                            .toolbar()
                            .primary()
                            .label("Sign In")
                            .tooltip(format!("Runs {command} in This Profile's Terminal"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sign_in(cli, command, cx);
                            })),
                    );
                } else if !ways.is_empty() {
                    actions = actions.child(
                        Button::new(("env-cli-sign-in", ix))
                            .toolbar()
                            .primary()
                            .label("Sign In")
                            .dropdown_caret(true)
                            .dropdown_menu(move |menu, _, _| sign_in_items(menu, cli, "")),
                    );
                }
            }
            let again = can && login != Some(Login::SignedOut) && !ways.is_empty();
            actions = actions.child(
                Button::new(("env-cli-more", ix))
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Ellipsis).size(px(15.)))
                    .tooltip("More")
                    .dropdown_menu(move |mut menu, _, _| {
                        if again {
                            menu = sign_in_items(menu, cli, "Sign In Again");
                        }
                        if cli.copies() {
                            menu = menu.item(
                                PopupMenuItem::new("Copy This Mac's Login Here").on_click(
                                    move |_, window, cx| {
                                        with_app(app_of(window, cx), cx, |this, cx| {
                                            this.copy_login(cli, cx)
                                        });
                                    },
                                ),
                            );
                        }
                        menu.item(PopupMenuItem::new("Use This Mac's Login").on_click(
                            move |_, window, cx| {
                                with_app(app_of(window, cx), cx, |this, cx| {
                                    this.set_cli_separate(cli, false, cx);
                                });
                            },
                        ))
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .mx(px(20.))
            .py(px(6.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(28.))
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .child(
                        div()
                            .w(px(76.))
                            .flex_none()
                            .text_size(zrem(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(cli.label()),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .truncate()
                            .text_color(muted)
                            .child(origin),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .child(who),
                    )
                    .child(actions),
            )
            .children(cli.note().filter(|_| separate).map(|note| {
                div()
                    .pl(px(88.))
                    .text_size(zrem(11.))
                    .font_family(ui)
                    .text_color(muted)
                    .child(note)
            }))
            .into_any_element()
    }

    fn set_cli_separate(&mut self, cli: Cli, on: bool, cx: &mut Context<Self>) {
        if let Some(edit) = &mut self.env_edit {
            env::set_separate(&mut edit.private, cli, on);
            // Looked at again within a second; the old answer is wrong now.
            edit.logins
                .retain(|(c, _)| env::is_separate(&edit.private, *c) != on || *c != cli);
        }
        cx.notify();
    }

    /// The secrets, a row each with where it comes from, or as text.
    fn profile_secrets(&self, edit: &EnvEdit, cx: &mut Context<Self>) -> Div {
        if edit.unread {
            let again = div().child(
                Button::new("env-read-again")
                    .toolbar_icon(IconName::RefreshCw)
                    .label("Try Again")
                    .on_click(cx.listener(|this, _, window, cx| this.read_secrets(window, cx))),
            );
            return div()
                .flex()
                .flex_col()
                .child(Self::profile_heading("SECRETS", again, cx))
                .child(Self::profile_hint(
                    "The Keychain didn't give them, so they can't be shown or changed. They \
                     are still there.",
                    cx,
                ));
        }
        let border = cx.theme().border;
        let as_text = edit.as_text;
        let actions = div()
            .child(
                Button::new("env-dokploy")
                    .toolbar_icon(IconName::Plus)
                    .label("Dokploy")
                    .tooltip("Add the Variables Dokploy Takes Its Server and Token From")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let Some(edit) = &mut this.env_edit else {
                            return;
                        };
                        // (Two empty ones would hide this Mac's.)
                        if edit.shared.iter().any(|n| n == "DOKPLOY_URL") {
                            edit.note = Some((
                                true,
                                "This Mac's secrets have Dokploy's already: Override the ones \
                                 that differ here."
                                    .to_string(),
                            ));
                            cx.notify();
                            return;
                        }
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
                        cx.notify();
                    })),
            )
            .child(
                Button::new("env-as-text")
                    .toolbar_icon(if as_text {
                        IconName::EyeOff
                    } else {
                        IconName::Pencil
                    })
                    .label(if as_text {
                        "Hide Values"
                    } else {
                        "Edit as .env"
                    })
                    .tooltip("Every Name and Value as Text, to Paste a .env File Into")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.env_edit.as_ref().is_some_and(|e| e.line.is_some())
                            && !this.keep_secret_line(window, cx)
                        {
                            return;
                        }
                        if let Some(edit) = &mut this.env_edit {
                            edit.as_text = !edit.as_text;
                        }
                        cx.notify();
                    })),
            )
            .when(!as_text, |d| {
                d.child(
                    Button::new("env-secret-new")
                        .toolbar_icon(IconName::Plus)
                        .label("Add Secret")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.edit_secret(None, window, cx);
                        })),
                )
            });
        let mut out = div()
            .flex()
            .flex_col()
            .child(Self::profile_heading("SECRETS", actions, cx))
            .child(Self::profile_hint(
                "Variables its terminals and scripts start with. The values are kept in the \
                 Keychain. One your shell's own startup files set wins over these.",
                cx,
            ));
        if as_text {
            return out.child(
                div()
                    .mx(px(20.))
                    .h(px(220.))
                    .border_1()
                    .border_color(border)
                    .rounded(crate::theme::RADIUS_SM)
                    .overflow_hidden()
                    .child(Editor::new(&edit.variables).bordered(false).h_full()),
            );
        }
        let rows = env::origins(&edit.private, &edit.names(cx), &edit.shared);
        let empty = edit.empty(cx);
        if rows.is_empty() && edit.line.is_none() {
            out = out.child(Self::profile_hint("No secrets yet.", cx));
        }
        // The boxes stand in for the row they change, or come first.
        let changing = edit.line.as_ref().and_then(|l| l.was.clone());
        if let Some(line) = edit.line.as_ref().filter(|_| changing.is_none()) {
            out = out.child(self.secret_boxes(line, cx));
        }
        for (ix, (name, from)) in rows.into_iter().enumerate() {
            out = match &edit.line {
                Some(line) if changing.as_ref() == Some(&name) => {
                    out.child(self.secret_boxes(line, cx))
                }
                _ => {
                    let dots = if empty.contains(&name) {
                        "Empty"
                    } else {
                        "••••••"
                    };
                    out.child(self.secret_row(ix, edit.this_mac(), name, dots, from, cx))
                }
            };
        }
        out
    }

    fn secret_boxes(&self, line: &SecretLine, cx: &mut Context<Self>) -> AnyElement {
        let mono = crate::settings::editor_font();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(20.))
            .py(px(6.))
            .child(
                div().w(px(220.)).flex_none().child(
                    Input::new(&line.name)
                        .small()
                        .font_family(mono.clone())
                        .disabled(line.was.is_some()),
                ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&line.value)
                        .small()
                        .font_family(mono)
                        .mask_toggle(),
                ),
            )
            .child(
                Button::new("env-secret-cancel")
                    .toolbar()
                    .outline()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(edit) = &mut this.env_edit {
                            edit.line = None;
                            edit.note = None;
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("env-secret-keep")
                    .toolbar()
                    .primary()
                    .label(if line.was.is_some() { "Change" } else { "Add" })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.keep_secret_line(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn secret_row(
        &self,
        ix: usize,
        this_mac: bool,
        name: String,
        dots: &'static str,
        from: Origin,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border) = (t.muted_foreground, t.foreground, t.border);
        let ui = crate::settings::ui_font();
        let says = match from {
            _ if this_mac => String::new(),
            Origin::Profile => "This profile".to_string(),
            Origin::Replaces => "This profile, not this Mac's".to_string(),
            Origin::ThisMac => "This Mac".to_string(),
            Origin::HeldBack(cli) => {
                format!("This Mac · not used: {} is separate", cli.label())
            }
        };
        let own = matches!(from, Origin::Profile | Origin::Replaces);
        let (change, remove) = (name.clone(), name.clone());
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .mx(px(20.))
            .min_h(px(38.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .text_size(zrem(12.))
            .child(
                div()
                    .w(px(220.))
                    .flex_none()
                    .truncate()
                    .font_family(crate::settings::editor_font())
                    .text_color(if matches!(from, Origin::HeldBack(_)) {
                        muted
                    } else {
                        fg
                    })
                    .child(name),
            )
            .child(div().w(px(52.)).flex_none().text_color(muted).child(dots))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(ui)
                    .text_color(muted)
                    .child(says),
            )
            .child(
                Button::new(("env-secret-change", ix))
                    .toolbar()
                    .when(!own, |b| b.outline())
                    .when(own, |b| b.ghost())
                    .label(if own { "Change" } else { "Override" })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_secret(Some(&change), window, cx);
                    })),
            )
            .when(own, |d| {
                d.child(
                    crate::ui::icon_button(("env-secret-remove", ix), IconName::Trash, "Remove")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_secret(&remove, window, cx);
                        })),
                )
            })
            .into_any_element()
    }
}

/// A CLI's ways to sign in as menu items. One way is called `only`.
fn sign_in_items(mut menu: PopupMenu, cli: Cli, only: &'static str) -> PopupMenu {
    let ways = cli.sign_in();
    for (label, command) in ways {
        let label = if ways.len() == 1 {
            only.to_string()
        } else if only.is_empty() {
            label.to_string()
        } else {
            format!("{only}: {label}")
        };
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            with_app(app_of(window, cx), cx, |this, cx| {
                this.sign_in(cli, command, cx)
            });
        }));
    }
    menu
}
