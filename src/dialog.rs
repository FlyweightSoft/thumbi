//! New-connection dialog: a separate floating window,
//! opened by cmd-n / "New Connection". Owns its own form state; on a
//! successful connect it hands the pool to the main view and closes itself.

use crate::theme::TextCaption as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Root;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

#[path = "dialog_firestore.rs"]
mod firestore;
#[path = "dialog_kube.rs"]
mod kube;
#[path = "dialog_mongo.rs"]
mod mongo;
#[path = "dialog_s3.rs"]
mod s3;
#[path = "dialog_sqlite.rs"]
mod sqlite;

use crate::app::{ThumbiApp, short_version};
use crate::conn::ConnectionForm;
use crate::db::{self, SslMode};
use crate::windows;

/// The dialog among an app's windows ([`windows::job`]), so cmd-n focuses
/// it instead of stacking a second one.
const JOB: &str = "connection";

pub struct ConnDialog {
    /// The app it was opened from: what Connect connects.
    app: WeakEntity<ThumbiApp>,
    /// The workspace a new connection was started from: saving it puts it
    /// there.
    /// (Its id.)
    adopt: Option<String>,
    /// The profile as it was opened or last saved: only what was changed
    /// here since is written.
    opened: db::SavedConnection,
    form: ConnectionForm,
    focus: FocusHandle,
    /// Tag picker (kit Select): "none" + the environment tags.
    tag_select: Entity<SelectState<Vec<SharedString>>>,
    ssl_select: Entity<SelectState<Vec<SharedString>>>,
    /// Connection-list group ("No group" + existing groups).
    group_select: Entity<SelectState<Vec<SharedString>>>,
    /// New connection: the engine grid is shown first (the form after a pick).
    choosing: bool,
    /// Highlighted engine in the grid.
    picked: crate::engine::Engine,
    /// "Import from URL": the URL field, shown once the button is pressed.
    url: Option<Entity<gpui_kit::component::input::InputState>>,
    /// MongoDB host inputs' change subscriptions, by position.
    mongo_host_subs: Vec<Subscription>,
    /// The last (layout, height) the window was asked to take: asked once,
    /// so a height the system refuses isn't requested every frame.
    asked: std::rc::Rc<std::cell::Cell<(u32, f32)>>,
    /// The "replaces the open connection" question was answered yes.
    replace_ok: bool,
    _subs: Vec<Subscription>,
}

const NO_TAG: &str = "none";
const NO_GROUP: &str = "No group";

/// Spells SSL modes in capitals.
fn ssl_label(m: SslMode) -> &'static str {
    match m {
        SslMode::Disable => "DISABLE",
        SslMode::Prefer => "PREFERRED",
        SslMode::Require => "REQUIRED",
    }
}
/// Width of the right-aligned label column.
const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;
const DIALOG_W: f32 = 600.;
/// Title bar height (the kit's `TITLE_BAR_HEIGHT`).
const TITLE_H: f32 = 34.;
/// Room kept above the buttons for the status line (two lines), so a
/// "Connecting…" or an error never moves anything.
const STATUS_H: f32 = 36.;
/// A caption over a set of engine tiles, or over one of the form's cards.
const SET_CAPTION_H: f32 = 24.;

/// The window hugs its content. Each layout (engine grid, an engine's form,
/// with or without the SSH card) has one height; nothing inside a layout
/// changes it. Heights are measured when first drawn and remembered here, so
/// the window opens, and moves between layouts, at its final size.
static HEIGHTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u32, f32>>> =
    std::sync::LazyLock::new(Default::default);

fn known_height(layout: u32) -> Option<f32> {
    HEIGHTS.lock().ok()?.get(&layout).copied()
}

/// One number per layout the window can show.
fn layout_key(
    choosing: bool,
    url_field: bool,
    grid_notice: bool,
    engine: crate::engine::Engine,
    ssh: bool,
    saved_server: bool,
) -> u32 {
    if choosing {
        1 | (url_field as u32) << 1 | (grid_notice as u32) << 2
    } else {
        (ssh as u32) << 1 | ((ssh && saved_server) as u32) << 2 | (engine as u32 + 1) << 8
    }
}

/// A first guess for a layout not drawn yet this session (the first frame
/// measures it and corrects the window).
fn estimated_height(choosing: bool, engine: crate::engine::Engine, ssh: bool) -> f32 {
    use crate::engine::Engine;
    let rem = crate::settings::get().ui_font_size;
    if choosing {
        // Title bar, the rows of tiles (four a row) in their frame, the
        // button row.
        let (dbs, rest) = (
            Engine::ALL.iter().filter(|e| e.is_database()).count(),
            Engine::ALL.iter().filter(|e| !e.is_database()).count(),
        );
        let rows = (dbs.div_ceil(4) + rest.div_ceil(4)) as f32;
        return (TITLE_H + 100. * rows - 6. + 2. * SET_CAPTION_H + 5.75 * rem).ceil();
    }
    let form = match engine {
        Engine::MongoDb => 640.,
        Engine::Redis => 340.,
        Engine::Ssh => 420.,
        Engine::Kube => 504.,
        Engine::Firestore => 400.,
        Engine::S3 => 500.,
        Engine::Sqlite => 290.,
        _ => 400.,
    };
    // (The header and the captions over the cards.)
    form + 106. + if ssh { 200. + SET_CAPTION_H } else { 0. }
}

impl ConnDialog {
    /// Pick a private key file for the SSH key field (`jump`: the jump
    /// host's), tick "Use" and write the path, `~` for the home folder.
    fn pick_ssh_key(&mut self, jump: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use Key".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let home = dirs::home_dir().unwrap_or_default();
            let text = match path.strip_prefix(&home) {
                Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
                _ => path.display().to_string(),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let input = if jump {
                    this.form.ssh_use_key = true;
                    this.form.ssh_key.clone()
                } else {
                    this.form.key_use = true;
                    this.form.key.clone()
                };
                input.update(cx, |s, cx| s.set_value(text, window, cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn new(
        app: WeakEntity<ThumbiApp>,
        adopt: Option<String>,
        opened: db::SavedConnection,
        form: ConnectionForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut items: Vec<SharedString> = vec![NO_TAG.into()];
        items.extend(
            db::ConnTag::ALL
                .iter()
                .map(|t| SharedString::from(t.label())),
        );
        let selected = form
            .tag
            .and_then(|t| db::ConnTag::ALL.iter().position(|x| *x == t))
            .map(|i| i + 1)
            .unwrap_or(0);
        let tag_select =
            cx.new(|cx| SelectState::new(items, Some(IndexPath::new(selected)), window, cx));
        let sub = cx.subscribe(
            &tag_select,
            |this, _, ev: &SelectEvent<Vec<SharedString>>, cx| {
                let SelectEvent::Confirm(value) = ev;
                this.form.tag = value.as_deref().and_then(db::ConnTag::from_label);
                cx.notify();
            },
        );
        // SSL mode.
        let ssl_items: Vec<SharedString> = SslMode::all()
            .iter()
            .map(|m| SharedString::from(ssl_label(*m)))
            .collect();
        let ssl_ix = SslMode::all()
            .iter()
            .position(|m| *m == form.ssl)
            .unwrap_or(1);
        let ssl_select =
            cx.new(|cx| SelectState::new(ssl_items, Some(IndexPath::new(ssl_ix)), window, cx));
        let ssl_sub = cx.subscribe(
            &ssl_select,
            |this, _, ev: &SelectEvent<Vec<SharedString>>, cx| {
                let SelectEvent::Confirm(value) = ev;
                if let Some(m) = SslMode::all()
                    .into_iter()
                    .find(|m| value.as_deref() == Some(ssl_label(*m)))
                {
                    this.form.ssl = m;
                }
                cx.notify();
            },
        );
        // Group: existing groups (incl. empty ones) + the profile's own.
        let current_group = ConnectionForm::text(&form.folder, cx).trim().to_string();
        let mut groups = db::load_groups();
        groups.extend(form.saved.iter().filter_map(|c| c.folder.clone()));
        if !current_group.is_empty() {
            groups.push(current_group.clone());
        }
        groups.sort_by_key(|g| g.to_lowercase());
        groups.dedup();
        let mut group_items: Vec<SharedString> = vec![NO_GROUP.into()];
        group_items.extend(groups.into_iter().map(SharedString::from));
        let group_ix = group_items
            .iter()
            .position(|g| !current_group.is_empty() && g.as_ref() == current_group)
            .unwrap_or(0);
        let group_select =
            cx.new(|cx| SelectState::new(group_items, Some(IndexPath::new(group_ix)), window, cx));
        let group_sub = cx.subscribe_in(
            &group_select,
            window,
            |this, _, ev: &SelectEvent<Vec<SharedString>>, window, cx| {
                let SelectEvent::Confirm(value) = ev;
                let v = value
                    .as_deref()
                    .filter(|v| *v != NO_GROUP)
                    .unwrap_or("")
                    .to_string();
                this.form
                    .folder
                    .update(cx, |s, cx| s.set_value(v, window, cx));
                cx.notify();
            },
        );
        let choosing = form.editing.is_none() && ConnectionForm::text(&form.name, cx).is_empty();
        let picked = form.engine;
        let mut subs = vec![sub, ssl_sub, group_sub];
        subs.extend(Self::mongo_subscriptions(&form, window, cx));
        let mut this = Self {
            app,
            adopt,
            opened,
            form,
            focus: cx.focus_handle(),
            tag_select,
            ssl_select,
            group_select,
            choosing,
            picked,
            url: None,
            mongo_host_subs: Vec::new(),
            asked: Default::default(),
            replace_ok: false,
            _subs: subs,
        };
        this.sync_mongo_host_subs(window, cx);
        this
    }

    /// Engine picked in the grid: prefill the form with its defaults.
    /// Which layout is showing (see [`layout_key`]).
    fn layout(&self) -> u32 {
        layout_key(
            self.choosing,
            self.url.is_some(),
            self.form.notice.is_some(),
            self.form.engine,
            self.form.ssh_enabled,
            self.form.tunnel_server().is_some(),
        )
    }

    /// After a change of layout: take its height right away when it's known,
    /// so the new content and the new size arrive together. (A layout not
    /// seen yet is measured on its first frame instead.)
    fn refit(&self, window: &mut Window, cx: &mut App) {
        let layout = self.layout();
        let Some(height) = known_height(layout) else {
            return;
        };
        let now = window.viewport_size();
        if (px(height) - now.height).abs() > px(0.5) {
            self.asked.set((layout, height));
            crate::window_size::animate_height(window, cx, px(height));
        }
    }

    fn choose_engine(
        &mut self,
        engine: crate::engine::Engine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let set = |e: &Entity<gpui_kit::component::input::InputState>,
                   v: String,
                   window: &mut Window,
                   cx: &mut App| {
            e.update(cx, |s, cx| s.set_value(v, window, cx));
        };
        self.form.engine = engine;
        let port = engine.default_port();
        set(
            &self.form.port,
            if port == 0 {
                String::new()
            } else {
                port.to_string()
            },
            window,
            cx,
        );
        let user = if engine == crate::engine::Engine::Ssh {
            // Who you are on this machine is the usual guess.
            std::env::var("USER").unwrap_or_default()
        } else {
            engine.default_user().to_string()
        };
        set(&self.form.user, user, window, cx);
        let db = match engine {
            crate::engine::Engine::Postgres => "postgres",
            crate::engine::Engine::Redis => "0",
            _ => "",
        };
        set(&self.form.database, db.to_string(), window, cx);
        if engine == crate::engine::Engine::S3 && self.form.s3_region.read(cx).value().is_empty() {
            set(&self.form.s3_region, "us-east-1".to_string(), window, cx);
        }
        if engine == crate::engine::Engine::MongoDb {
            self.load_mongo_uri(crate::conn_mongo::DEFAULT_URI, window, cx);
        }
        self.form.set_hints(window, cx);
        // A server is somewhere else: its host starts empty, to be typed.
        // The rest start on this machine (again, after a look at SSH).
        if engine == crate::engine::Engine::Ssh {
            set(&self.form.host, String::new(), window, cx);
        } else if self.form.host.read(cx).value().trim().is_empty() {
            set(&self.form.host, "127.0.0.1".to_string(), window, cx);
        }
        if engine == crate::engine::Engine::Firestore {
            // (Used by the emulator only.)
            set(&self.form.host, "127.0.0.1".to_string(), window, cx);
            self.form.ssh_enabled = false;
        }
        if engine == crate::engine::Engine::Sqlite {
            self.form.ssh_enabled = false;
        }
        self.choosing = false;
        // A leftover message from the grid (a bad URL) isn't the form's.
        self.form.notice = None;
        self.refit(window, cx);
        self.form.name.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Blank profile for "New Connection".
    fn blank() -> db::SavedConnection {
        db::SavedConnection {
            engine: crate::engine::Engine::Postgres,
            id: String::new(),
            name: String::new(),
            keychain_name: None,
            host: "127.0.0.1".to_string(),
            port: 5432,
            database: "postgres".to_string(),
            user: "postgres".to_string(),
            ssl: SslMode::Prefer,
            folder: None,
            tag: None,
            last_used: None,
            ssh: None,
            status_color: None,
            uri: None,
            key_path: None,
            kube: None,
            s3: None,
            firestore: None,
            forwards: Vec::new(),
            projects: Vec::new(),
        }
    }

    /// Edit (or duplicate, with `as_copy`) a saved profile in the dialog.
    pub fn open_edit(
        conn: db::SavedConnection,
        as_copy: bool,
        app: Option<Entity<ThumbiApp>>,
        cx: &mut App,
    ) {
        let mut conn = conn;
        if as_copy {
            conn.name = format!("{} copy", conn.name);
            conn.last_used = None;
            // A copy is a connection of its own (its own Keychain items).
            conn.id = String::new();
            conn.keychain_name = None;
        }
        Self::open_with(Some(conn), !as_copy, None, app, cx);
    }

    /// Open the dialog as a new centered window, as tall as its content.
    /// `app` is the one whose window it is opened from.
    pub fn open(app: Option<Entity<ThumbiApp>>, cx: &mut App) {
        Self::open_with(None, false, None, app, cx);
    }

    /// Open the dialog for a new connection that goes into `workspace` once
    /// it is saved.
    pub fn open_for_workspace(workspace: String, app: Option<Entity<ThumbiApp>>, cx: &mut App) {
        let all = crate::workspaces::load();
        let Some(workspace) = all.into_iter().find(|w| w.name == workspace).map(|w| w.id) else {
            return;
        };
        Self::open_with(None, false, Some(workspace), app, cx);
    }

    fn open_with(
        conn: Option<db::SavedConnection>,
        editing: bool,
        adopt: Option<String>,
        app: Option<Entity<ThumbiApp>>,
        cx: &mut App,
    ) {
        let Some(app) = app else {
            return;
        };
        if let Some(handle) = windows::job(JOB, app.entity_id(), cx)
            && cx
                .update_window(handle, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        // Open at the height of what will be shown: the engine grid for a
        // new connection, the form otherwise.
        let first = conn.as_ref();
        let choosing = !editing && first.is_none_or(|c| c.name.is_empty());
        let engine = first.map_or(crate::engine::Engine::Postgres, |c| c.engine);
        let ssh = first.is_some_and(|c| c.ssh.is_some());
        let height = known_height(layout_key(choosing, false, false, engine, ssh, false))
            .unwrap_or_else(|| estimated_height(choosing, engine, ssh));
        let bounds = Bounds::centered(None, size(px(DIALOG_W), px(height)), cx);
        let owner = app.downgrade();
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Sized by its content, not by hand.
                is_resizable: false,
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..TitleBar::window_options()
            },
            |window, cx| {
                let initial = conn.clone().unwrap_or_else(Self::blank);
                let mut form = ConnectionForm::new(window, cx, &initial);
                if editing {
                    form.editing = Some(initial.id.clone());
                }
                let view = cx.new(|cx| ConnDialog::new(owner, adopt, initial, form, window, cx));
                let this = view.downgrade();
                let open = move |cx: &App| this.upgrade().is_some_and(|v| !v.read(cx).choosing);
                windows::on_loss(
                    window,
                    move |cx| {
                        open(cx).then(|| "The connection form that is open will be closed.".into())
                    },
                    cx,
                );
                let focus = view.read(cx).focus.clone();
                focus.focus(window, cx);
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        match result {
            Ok(handle) => {
                windows::set_job(JOB, app.entity_id(), handle.into(), cx);
                windows::attach(handle.into(), &app, cx);
            }
            Err(e) => eprintln!("connection dialog failed to open: {e}"),
        }
    }

    /// The form as a profile plus the typed password (empty: use the saved
    /// one, looked up off the UI thread), or None after showing what's wrong.
    fn read_or_notice(&mut self, cx: &mut Context<Self>) -> Option<(db::SavedConnection, String)> {
        if self.form.engine == crate::engine::Engine::MongoDb {
            let problem = self.form.mongo.uri_error.clone().or_else(|| {
                self.form
                    .mongo_uri(cx)
                    .hosts
                    .is_empty()
                    .then(|| "Add at least one host on the General tab.".to_string())
            });
            if let Some(e) = problem {
                self.form.notice = Some((false, e));
                cx.notify();
                return None;
            }
        }
        let (conn, typed) = self.form.read_form(cx);
        // A new Firestore profile signing in with a key needs the key.
        if conn.engine == crate::engine::Engine::Firestore
            && self.form.fs_auth == db::FirestoreAuth::Key
            && typed.is_empty()
            && self.form.editing.is_none()
            && !conn.name.trim().is_empty()
        {
            self.form.notice = Some((
                false,
                "Choose the service-account key file (Firebase console ▸ Project settings ▸ \
                 Service accounts ▸ Generate new private key)."
                    .to_string(),
            ));
            cx.notify();
            return None;
        }
        if !conn.is_valid() {
            self.form.notice = Some((
                false,
                if conn.engine == crate::engine::Engine::Firestore {
                    "Fill in the name and the project id (and the emulator's host and port)."
                } else if conn.engine == crate::engine::Engine::Sqlite {
                    "Fill in the name and choose the database file."
                } else if conn.engine == crate::engine::Engine::S3 {
                    "Fill in the name, access key and region (the endpoint starts with https://)."
                } else if conn.engine == crate::engine::Engine::Kube {
                    "Fill in the name and the API server's address (https://…)."
                } else if matches!(
                    conn.engine,
                    crate::engine::Engine::Ssh
                        | crate::engine::Engine::MySql
                        | crate::engine::Engine::MariaDb
                ) {
                    "Fill in name, host, port and user."
                } else {
                    "Fill in name, host, port, database and user."
                }
                .to_string(),
            ));
            cx.notify();
            return None;
        }
        Some((conn, typed))
    }

    fn on_test(&mut self, _: &ClickEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_or_notice(cx) else {
            return;
        };
        let ssh_secret = self.form.ssh_secret_text(cx);
        self.form.busy = true;
        self.form.notice = Some((true, "Testing connection…".to_string()));
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let password = ConnectionForm::password_in_background(cx, &conn.id, typed).await;
            let result = db::test_connect(conn, password, Some(ssh_secret)).await;
            let _ = weak.update(cx, |this: &mut ConnDialog, cx| {
                this.form.busy = false;
                this.form.notice = Some(match result {
                    Ok(v) => (true, format!("OK — {}", short_version(&v))),
                    Err(e) => (false, e),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// A name is the connection's within each workspace it is in: two
    /// "Database"s may not share one (nor two connections in no workspace),
    /// but every workspace can have its own.
    /// Also refused: what another window deleted while it was edited here.
    fn name_taken_notice(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        if let Some(id) = &self.form.editing
            && db::by_id(&db::load_connections(), id).is_none()
        {
            self.form.notice = Some((false, "This connection was deleted meanwhile.".to_string()));
            cx.notify();
            return true;
        }
        // Where it is (editing) or is going (new, from a workspace's page).
        let within = match &self.form.editing {
            Some(id) => crate::workspaces::holding(&crate::workspaces::load(), id),
            None => {
                let all = crate::workspaces::load();
                let to = all
                    .into_iter()
                    .filter(|w| self.adopt.as_ref() == Some(&w.id));
                to.map(|w| w.name).collect()
            }
        };
        if !db::connection_name_taken(name, Some(&self.form.id), &within) {
            return false;
        }
        let place = match within.as_slice() {
            [] => "outside workspaces".to_string(),
            [one] => format!("in “{one}”"),
            _ => "in one of its workspaces".to_string(),
        };
        self.form.notice = Some((
            false,
            format!("A connection named “{name}” is already {place}. Pick another name."),
        ));
        cx.notify();
        true
    }

    /// What saving `conn` writes to the Keychain. `password`: the typed one
    /// (empty keeps the saved one).
    fn secrets(&self, conn: &db::SavedConnection, password: &str, ssh_secret: &str) -> Secrets {
        Secrets {
            id: conn.id.clone(),
            save_password: self.form.save_password,
            password: password.to_string(),
            ssh: conn.ssh.is_some(),
            ssh_secret: ssh_secret.to_string(),
        }
    }

    /// Write the profile to `connections.json` (Save, and Connect: a profile
    /// you connected to is kept), after its secrets are in the Keychain.
    fn save_profile(
        &mut self,
        conn: &db::SavedConnection,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // Saved under its id: in place when editing, else added.
        let original = self.form.editing.clone();
        let was = original.is_some().then_some(&self.opened);
        let (list, ix) =
            db::save_edited(was, conn.clone()).map_err(|e| format!("Save failed: {e:#}"))?;
        // (What the form holds, not what was merged into it: the window can
        // stay open, to be saved again.)
        self.opened = conn.clone();
        self.form.saved = list;
        self.form.selected = Some(ix);
        self.form.editing = Some(conn.id.clone());
        // The welcome screen lists saved connections — show it now, not only
        // after a restart.
        // A connection made from a workspace's page joins that workspace.
        let adopt = original.is_none().then(|| self.adopt.take()).flatten();
        let _ = self.app.update(cx, |app, cx| {
            app.reload_saved_connections(cx);
            if let Some(workspace) = adopt {
                app.adopt_into_workspace(&workspace, &conn.id, cx);
            }
        });
        Ok(())
    }

    fn on_save(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_or_notice(cx) else {
            return;
        };
        if self.name_taken_notice(&conn.name, cx) {
            return;
        }
        let secrets = self.secrets(&conn, &typed, &self.form.ssh_secret_text(cx));
        self.form.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let stored = cx
                .background_executor()
                .spawn(async move { secrets.store() })
                .await;
            let _ = weak.update_in(cx, |this: &mut ConnDialog, window, cx| {
                this.form.busy = false;
                match stored.and_then(|w| this.save_profile(&conn, cx).map(|()| w)) {
                    // Saved cleanly: done, close the window.
                    Ok(None) => window.remove_window(),
                    // A Keychain warning keeps it open so the message can be read.
                    Ok(Some(w)) => {
                        this.form.notice = Some((
                            false,
                            format!(
                                "Saved “{}” — but {w}; it won't survive a restart.",
                                conn.name
                            ),
                        ));
                    }
                    Err(e) => this.form.notice = Some((false, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_connect(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((conn, typed)) = self.read_or_notice(cx) else {
            return;
        };
        if self.name_taken_notice(&conn.name, cx) {
            return;
        }
        // Connecting replaces what the main window has open: ask first when
        // that would throw away unsaved changes or queries.
        let lost = (self.app.upgrade()).and_then(|main| main.read(cx).lost_work(cx));
        if let (Some(lost), false) = (lost, std::mem::take(&mut self.replace_ok)) {
            let answer = crate::dialog_keys::confirm(
                window,
                PromptLevel::Warning,
                &format!("Connect to “{}”?", conn.name),
                Some(&format!(
                    "It replaces the open connection: {lost} will be discarded."
                )),
                "Connect",
                cx,
            );
            cx.spawn_in(window, async move |weak, cx| {
                if !answer.await {
                    return;
                }
                let _ = weak.update_in(cx, |this: &mut ConnDialog, window, cx| {
                    this.replace_ok = true;
                    this.on_connect(&ClickEvent::default(), window, cx);
                });
            })
            .detach();
            return;
        }
        let ssh_secret = self.form.ssh_secret_text(cx);
        let secrets = self.secrets(&conn, &typed, &ssh_secret);
        self.form.busy = true;
        self.form.notice = Some((true, format!("Connecting to {}…", conn.name)));
        cx.notify();
        let dialog_window = window.window_handle();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let password = ConnectionForm::password_in_background(cx, &conn.id, typed).await;
            let result = db::open(conn.clone(), password.clone(), Some(ssh_secret)).await;
            // Connected: keep the profile's secrets (Keychain, off the UI
            // thread); the profile itself is written below.
            let stored = match &result {
                Ok(_) => Some(
                    cx.background_executor()
                        .spawn(async move { secrets.store() })
                        .await,
                ),
                Err(_) => None,
            };
            let _ = weak.update(cx, |this: &mut ConnDialog, cx| {
                this.form.busy = false;
                match result {
                    Ok(c) => {
                        // Before `connected_with`, which stamps the profile
                        // as recently used.
                        let saved = stored
                            .unwrap_or(Ok(None))
                            .and_then(|w| this.save_profile(&conn, cx).map(|()| w));
                        // (The window it is for; the dialog closes with it.)
                        let Some(main) = this.app.upgrade() else {
                            return;
                        };
                        main.update(cx, |app, cx| {
                            match saved {
                                Ok(None) => {}
                                Ok(Some(w)) => {
                                    app.toast(false, format!("Saved “{}” — but {w}", conn.name))
                                }
                                Err(e) => app.toast(false, e),
                            }
                            app.opened_with(c, &conn, &password, cx);
                        });
                        cx.notify();
                        let _ = cx.update_window(dialog_window, |_, window, _| {
                            window.remove_window();
                        });
                        // What it opened is there, whichever window the
                        // dialog was opened from.
                        crate::tool_window::in_main(main, cx, true, |_, _, _| {});
                    }
                    Err(e) => {
                        this.form.notice = Some((false, e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

/// The Keychain side of saving a profile: gathered on the UI thread, written
/// off it (a Keychain call can wait on a macOS access prompt).
struct Secrets {
    /// The connection's id: its Keychain items are under it, so a rename
    /// moves nothing.
    id: String,
    save_password: bool,
    /// The typed password; empty keeps the saved one.
    password: String,
    ssh: bool,
    ssh_secret: String,
}

impl Secrets {
    /// Write them. Ok carries a warning when the Keychain didn't keep the
    /// password; Err the message to show.
    fn store(self) -> Result<Option<String>, String> {
        let store_err = |e: String| format!("{} error: {e}", db::CREDENTIAL_STORE);
        // Verify the write by reading back: some environments (e.g. unsigned
        // dev builds) silently drop Keychain writes, and a false "Saved"
        // leaves the user locked out on restart with no explanation.
        let mut warning = None;
        if self.save_password && !self.password.is_empty() {
            db::save_password(&self.id, &self.password).map_err(store_err)?;
            warning = match db::load_password(&self.id) {
                Ok(back) if back == self.password => None,
                Ok(_) => Some(format!(
                    "the {} gave back a different password",
                    db::CREDENTIAL_STORE
                )),
                Err(e) => Some(format!(
                    "the password can't be read back from the {} ({e})",
                    db::CREDENTIAL_STORE
                )),
            };
        }
        if self.ssh && !self.ssh_secret.is_empty() {
            db::save_ssh_secret(&self.id, &self.ssh_secret).map_err(store_err)?;
        }
        Ok(warning)
    }
}

impl ConnDialog {
    fn render_inner(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let ok_green = cx.theme().green;
        let err_red = cx.theme().red;
        let background = cx.theme().background;
        let border = cx.theme().border;
        let busy = self.form.busy;

        // Result / progress line: right above the buttons, in room that is
        // always there, so it never covers a field or moves one (click to
        // dismiss).
        let notice = self.form.notice.clone().map(|(ok, text)| {
            let fg = if busy {
                muted
            } else if ok {
                ok_green
            } else {
                err_red
            };
            let full = SharedString::from(text.clone());
            div()
                .id("dlg-notice")
                .px_1()
                .text_sm()
                .line_height(px(17.))
                .line_clamp(2)
                .font_family(crate::settings::ui_font())
                .text_color(fg)
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.form.busy {
                        this.form.notice = None;
                        cx.notify();
                    }
                }))
                // A long error is cut at two lines: the whole of it on hover.
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
                .child(text)
        });

        // ---- connection form: cards of label/field rows ----
        let card_bg = cx.theme().group_box;
        let label = |text: &str| {
            div()
                .w(px(LABEL_W))
                .flex_none()
                .text_sm()
                .text_right()
                .text_color(foreground)
                .child(text.to_string())
        };
        let line = |children: Vec<AnyElement>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(36.))
                .children(children)
        };
        let grow = |el: AnyElement| div().flex_1().min_w_0().child(el).into_any_element();
        let fixed =
            |w: f32, el: AnyElement| div().w(px(w)).flex_none().child(el).into_any_element();
        let small_label = |text: &str| {
            div()
                .flex_none()
                .text_sm()
                .text_color(foreground)
                .child(text.to_string())
                .into_any_element()
        };
        let card = |rows: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .px_3()
                .py_1p5()
                .rounded(crate::theme::RADIUS_LG)
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .children(rows)
        };

        // Status color swatches: the selected one is a pill.
        let mut swatches = div().flex().items_center().gap_1p5();
        for (i, c) in db::STATUS_COLORS.iter().enumerate() {
            let selected = self.form.status_color.unwrap_or(0) == i;
            swatches = swatches.child(
                div()
                    .id(("dlg-color", i))
                    .h(px(22.))
                    .w(px(if selected { 44. } else { 22. }))
                    .rounded(crate::theme::RADIUS_MD)
                    .bg(rgb(*c))
                    .when(selected, |this| {
                        this.border_2().border_color(foreground.opacity(0.6))
                    })
                    .hover(|this| this.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.form.status_color = Some(i);
                        cx.notify();
                    })),
            );
        }

        let identity = card(vec![
            line(vec![
                label("Name").into_any_element(),
                grow(Input::new(&self.form.name).into_any_element()),
            ])
            .into_any_element(),
            line(vec![
                label("Status Color").into_any_element(),
                swatches.into_any_element(),
                div().flex_1().into_any_element(),
                small_label("Tag"),
                fixed(150., Select::new(&self.tag_select).into_any_element()),
            ])
            .into_any_element(),
            line(vec![
                label("Group").into_any_element(),
                grow(Select::new(&self.group_select).into_any_element()),
            ])
            .into_any_element(),
        ]);

        use crate::engine::Engine;
        let engine = self.form.engine;
        let keychain = Checkbox::new("dlg-save-pw")
            .label(format!("Store in {}", db::CREDENTIAL_STORE))
            .checked(self.form.save_password)
            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                this.form.save_password = *checked;
                cx.notify();
            }))
            .into_any_element();
        let secret_row = |label_text: &str, keychain: AnyElement| {
            line(vec![
                label(label_text).into_any_element(),
                grow(Input::new(&self.form.password).into_any_element()),
                fixed(150., keychain),
            ])
            .into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            line(vec![
                label(if engine == Engine::Ssh {
                    "Host"
                } else {
                    "Host/Socket"
                })
                .into_any_element(),
                grow(Input::new(&self.form.host).into_any_element()),
                small_label("Port"),
                fixed(90., Input::new(&self.form.port).into_any_element()),
            ])
            .into_any_element(),
        );
        if engine != Engine::Redis {
            rows.push(
                line(vec![
                    label("User").into_any_element(),
                    grow(Input::new(&self.form.user).into_any_element()),
                ])
                .into_any_element(),
            );
        }
        rows.push(secret_row(
            if engine == Engine::Ssh && self.form.key_use {
                "Passphrase"
            } else {
                "Password"
            },
            keychain,
        ));
        if engine == Engine::Ssh {
            rows.push(
                line(vec![
                    label("SSH Key").into_any_element(),
                    Checkbox::new("dlg-key")
                        .label("Use")
                        .checked(self.form.key_use)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.form.key_use = *checked;
                            cx.notify();
                        }))
                        .into_any_element(),
                    grow(
                        Input::new(&self.form.key)
                            .disabled(!self.form.key_use)
                            .into_any_element(),
                    ),
                    Button::new("dlg-key-browse")
                        .label("Browse…")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick_ssh_key(false, window, cx)),
                        )
                        .into_any_element(),
                ])
                .into_any_element(),
            );
            rows.push(
                div()
                    .pl(px(LABEL_W + 8.))
                    .pb_1()
                    .text_caption()
                    .text_color(muted)
                    .child("Leave the key empty to use ~/.ssh/id_ed25519 or id_rsa. In Browse, ⌘⇧. shows ~/.ssh.")
                    .into_any_element(),
            );
        } else {
            rows.push(
                line(vec![
                    label("Database").into_any_element(),
                    grow(Input::new(&self.form.database).into_any_element()),
                ])
                .into_any_element(),
            );
        }
        if !matches!(engine, Engine::Redis | Engine::MongoDb | Engine::Ssh) {
            rows.push(
                line(vec![
                    label("SSL mode").into_any_element(),
                    fixed(200., Select::new(&self.ssl_select).into_any_element()),
                ])
                .into_any_element(),
            );
        }
        let server = if engine == Engine::MongoDb {
            self.render_mongo(cx)
        } else if engine == Engine::Kube {
            self.render_kube(cx)
        } else if engine == Engine::S3 {
            self.render_s3(cx)
        } else if engine == Engine::Firestore {
            self.render_firestore(cx)
        } else if engine == Engine::Sqlite {
            self.render_sqlite(cx)
        } else {
            card(rows).into_any_element()
        };

        // Which server the tunnel goes through: one saved already (many
        // projects on one machine share it, and follow it when it
        // changes), or details typed here.
        let servers = self.form.tunnel_servers();
        let through = self
            .form
            .tunnel_server()
            .map(|s| (s.id.clone(), format!("{}@{}:{}", s.user, s.host, s.port)));
        let server_pick = (!servers.is_empty()).then(|| {
            let this = cx.entity();
            let current = through.as_ref().map(|(id, _)| id.clone());
            let current_label = current.as_ref().and_then(|id| {
                servers
                    .iter()
                    .find(|(sid, _)| sid == id)
                    .map(|(_, label)| label.clone())
            });
            let button = crate::ui::select_button(
                "dlg-ssh-server",
                current_label.unwrap_or_else(|| "Enter details…".to_string()),
            )
            .dropdown_menu(move |mut menu, _, _| {
                let pick = |to: Option<String>| {
                    let this = this.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let to = to.clone();
                        this.update(cx, |dialog, cx| {
                            dialog.form.ssh_server = to;
                            dialog.refit(window, cx);
                            cx.notify();
                        });
                    }
                };
                for (id, label) in &servers {
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(current.as_deref() == Some(id.as_str()))
                            .on_click(pick(Some(id.clone()))),
                    );
                }
                menu.separator().item(
                    PopupMenuItem::new("Enter details…")
                        .checked(current.is_none())
                        .on_click(pick(None)),
                )
            });
            line(vec![
                label("Through").into_any_element(),
                grow(button.into_any_element()),
            ])
            .into_any_element()
        });
        let ssh_card = self.form.ssh_enabled.then(|| {
            if let Some((_, address)) = &through {
                return card(
                    server_pick
                        .into_iter()
                        .chain([div()
                            .pl(px(LABEL_W + 8.))
                            .pb_1()
                            .text_caption()
                            .text_color(muted)
                            .child(format!(
                                "{address} · signs in as that saved server does, and follows \
                                 it when it changes."
                            ))
                            .into_any_element()])
                        .collect(),
                );
            }
            card(
                server_pick
                    .into_iter()
                    .chain([
                        line(vec![
                            label("Server").into_any_element(),
                            grow(Input::new(&self.form.ssh_host).into_any_element()),
                            small_label("Port"),
                            fixed(90., Input::new(&self.form.ssh_port).into_any_element()),
                        ])
                        .into_any_element(),
                        line(vec![
                            label("User").into_any_element(),
                            grow(Input::new(&self.form.ssh_user).into_any_element()),
                        ])
                        .into_any_element(),
                        line(vec![
                            label(if self.form.ssh_use_key {
                                "Passphrase"
                            } else {
                                "Password"
                            })
                            .into_any_element(),
                            grow(Input::new(&self.form.ssh_secret).into_any_element()),
                        ])
                        .into_any_element(),
                        line(vec![
                            label("SSH Key").into_any_element(),
                            Checkbox::new("dlg-ssh-key")
                                .label("Use")
                                .checked(self.form.ssh_use_key)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.form.ssh_use_key = *checked;
                                    cx.notify();
                                }))
                                .into_any_element(),
                            grow(
                                Input::new(&self.form.ssh_key)
                                    .disabled(!self.form.ssh_use_key)
                                    .into_any_element(),
                            ),
                            Button::new("dlg-ssh-key-browse")
                                .label("Browse…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.pick_ssh_key(true, window, cx)
                                }))
                                .into_any_element(),
                        ])
                        .into_any_element(),
                        div()
                            .pl(px(LABEL_W + 8.))
                            .pb_1()
                            .text_caption()
                            .text_color(muted)
                            .child("Leave the key empty to use ~/.ssh/id_ed25519 or id_rsa. In Browse, ⌘⇧. shows ~/.ssh.")
                            .into_any_element(),
                    ])
                    .collect(),
            )
        });

        let footer_btn = |id: &'static str, text: &'static str| {
            Button::new(id).label(text).footer().disabled(busy)
        };
        let ssh_on = self.form.ssh_enabled;
        // The SSH switch on the left; the answers on the right, the way
        // back (Back, or Cancel when editing) just before them.
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .when(
                !matches!(
                    engine,
                    Engine::Kube | Engine::S3 | Engine::Firestore | Engine::Sqlite
                ),
                |d| {
                    d.child(
                        Checkbox::new("dlg-ssh")
                            // A server is reached through another: its jump host.
                            .label(if engine == Engine::Ssh {
                                "Use a jump host"
                            } else {
                                "Connect over SSH"
                            })
                            .checked(ssh_on)
                            .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                this.form.ssh_enabled = *checked;
                                this.refit(window, cx);
                                cx.notify();
                            })),
                    )
                },
            )
            .child(div().flex_1())
            .when(self.form.editing.is_none(), |d| {
                d.child(
                    Button::new("dlg-back")
                        .label("Back")
                        .cancel()
                        .footer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.picked = this.form.engine;
                            this.choosing = true;
                            // The form's result line isn't the grid's.
                            this.form.notice = None;
                            this.refit(window, cx);
                            cx.notify();
                        })),
                )
            })
            // Editing has no engine grid to go back to: Cancel leaves.
            .when(self.form.editing.is_some(), |d| {
                d.child(
                    Button::new("dlg-cancel")
                        .label("Cancel")
                        .cancel()
                        .footer()
                        .on_click(|_, window, _| window.remove_window()),
                )
            })
            .child(footer_btn("dlg-save", "Save").on_click(cx.listener(Self::on_save)))
            .child(footer_btn("dlg-test", "Test").on_click(cx.listener(Self::on_test)))
            .child(
                footer_btn("dlg-connect", "Connect")
                    .primary()
                    .on_click(cx.listener(Self::on_connect)),
            );

        // What this form is for, at its top: the engine and one line.
        let hero = crate::ui::hero(
            crate::icons::engine_badge(engine, 36.),
            engine.label(),
            if self.form.editing.is_some() {
                "Change how this connection is reached"
            } else if engine == Engine::Sqlite {
                "Choose the file it is in"
            } else {
                "Say where it is and how to sign in"
            },
            cx,
        )
        .pb_1();
        let caption = |text: &'static str, card: AnyElement| {
            div()
                .flex()
                .flex_col()
                .child(crate::ui::caption_in(text, muted).px_3())
                .child(card)
        };
        let ssh_title = if engine == Engine::Ssh {
            "JUMP HOST"
        } else {
            "SSH TUNNEL"
        };
        let title = if self.choosing {
            "New Connection".to_string()
        } else if self.form.editing.is_some() {
            format!("Edit {} Connection", engine.label())
        } else {
            format!("{} Connection", engine.label())
        };

        // The window hugs its content: measure this layout, remember its
        // height, and take it now if the window isn't that tall yet (a
        // layout drawn for the first time; later ones come sized, `refit`).
        let layout = self.layout();
        let asked = self.asked.clone();
        let measure = canvas(
            move |bounds, window, cx| {
                let max = window
                    .display(cx)
                    .map(|d| d.bounds().size.height - px(80.))
                    .unwrap_or(px(900.));
                let height = (bounds.size.height + px(TITLE_H)).min(max).ceil();
                if let Ok(mut known) = HEIGHTS.lock() {
                    let was = known.insert(layout, f32::from(height));
                    // Development aid: the numbers `estimated_height` is tuned from.
                    if cfg!(debug_assertions) && was != Some(f32::from(height)) {
                        eprintln!("connection dialog layout {layout:#x}: {height:?} tall");
                    }
                }
                let now = window.viewport_size();
                let ask = (layout, f32::from(height));
                if (height - now.height).abs() > px(0.5) && asked.get() != ask {
                    // The first layout just takes its size; a later one
                    // (a row added, another tab) eases to it.
                    let first = asked.get().0 == 0;
                    asked.set(ask);
                    if first {
                        window.resize(size(now.width, height));
                    } else {
                        crate::window_size::animate_height(window, cx, height);
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar(title, cx))
            .child(
                div()
                    .id("dlg-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .px_5()
                            .pt_3()
                            .pb_4()
                            .child(measure)
                            .map(|d| {
                                if self.choosing {
                                    d.child(self.render_engine_grid(cx)).children(notice)
                                } else {
                                    d.child(hero)
                                        .child(caption("GENERAL", identity.into_any_element()))
                                        .child(caption(
                                            if engine.is_database() {
                                                "DATABASE"
                                            } else {
                                                "SERVER"
                                            },
                                            server,
                                        ))
                                        .children(ssh_card.map(|card| {
                                            caption(ssh_title, card.into_any_element())
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .h(px(STATUS_H))
                                                        .flex()
                                                        .items_center()
                                                        .children(notice),
                                                )
                                                .child(footer),
                                        )
                                }
                            }),
                    ),
            )
    }
}

impl ConnDialog {
    /// The engine grid of "New Connection".
    fn render_engine_grid(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::engine::Engine;
        let t = cx.theme();
        let (fg, muted, border, active) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.tokens.table_active,
        );
        let tile = |e: Engine| {
            let on = e == self.picked;
            div()
                .id(("engine", e as usize))
                .w(px(128.))
                .h(px(96.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded(crate::theme::RADIUS_LG)
                .border_1()
                .border_color(if on {
                    t.accent
                } else {
                    gpui::transparent_black()
                })
                .when(on, |d| d.bg(active))
                .hover(|d| d.bg(muted.opacity(0.1)))
                .child(crate::icons::engine_badge(e, 40.))
                .child(
                    div()
                        .text_caption()
                        .text_color(fg)
                        .text_center()
                        .child(e.label()),
                )
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    this.picked = e;
                    if ev.click_count() >= 2 {
                        this.choose_engine(e, window, cx);
                    }
                    cx.notify();
                }))
        };
        // Two sets, each named, so it is clear what the tiles are.
        let set = |title: &'static str, database: bool| {
            div()
                .flex()
                .flex_col()
                .child(
                    crate::ui::caption_in(title, muted)
                        .h(px(SET_CAPTION_H))
                        .px_3(),
                )
                .child(
                    div().flex().flex_wrap().gap_1().px_3().children(
                        Engine::ALL
                            .iter()
                            .copied()
                            .filter(|e| e.is_database() == database)
                            .map(&tile),
                    ),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .pt_1()
                    .pb_2()
                    .rounded(crate::theme::RADIUS_LG)
                    .border_1()
                    .border_color(border)
                    .child(set("DATABASES", true))
                    .child(set("SERVERS, CLUSTERS AND STORAGE", false)),
            )
            .children(self.url.as_ref().map(|url| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(url)))
                    .child(
                        Button::new("dlg-url-import")
                            .label("Import")
                            .primary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.import_url(window, cx)),
                            ),
                    )
                    .child(
                        crate::ui::icon_button(
                            "dlg-url-close",
                            gpui_kit::assets::IconName::Close,
                            "Close",
                        )
                        .with_size(gpui_kit::component::Size::Medium)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.url = None;
                            this.form.notice = None;
                            this.refit(window, cx);
                            cx.notify();
                        })),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(self.url.is_none(), |d| {
                        d.child(
                            Button::new("dlg-import-url")
                                .label("Import from URL")
                                .footer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_url_field(window, cx)
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("dlg-cancel")
                            .label("Cancel")
                            .footer()
                            .outline()
                            .on_click(cx.listener(|_, _, window, _| window.remove_window())),
                    )
                    .child(
                        Button::new("dlg-create")
                            .label("Create")
                            // Import is the default while the URL field is open.
                            .when(self.url.is_none(), |b| b.primary())
                            .footer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let e = this.picked;
                                this.choose_engine(e, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Return: Create on the engine grid, Connect on the form.
    fn on_default(
        &mut self,
        _: &crate::dialog_keys::DialogConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.busy {
            return;
        }
        if self.choosing && self.url.is_some() {
            self.import_url(window, cx);
        } else if self.choosing {
            let e = self.picked;
            self.choose_engine(e, window, cx);
        } else {
            self.on_connect(&ClickEvent::default(), window, cx);
        }
    }

    /// "Import from URL": show the URL field (pre-filled when the clipboard
    /// holds a connection URL). Import then fills the form from it
    /// (`postgresql://user@host:5432/db`, `mysql://…`, `redis://…`, …).
    fn show_url_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clip = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .map(|t| t.trim().to_string())
            .filter(|t| crate::engine::parse_url(t).is_some())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut st = gpui_kit::component::input::InputState::new(window, cx)
                .placeholder("postgresql://user@host:5432/database");
            st.set_value(clip, window, cx);
            st
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.url = Some(input);
        self.refit(window, cx);
        cx.notify();
    }

    fn import_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .url
            .as_ref()
            .map(|u| u.read(cx).value().to_string())
            .unwrap_or_default();
        let Some(parsed) = crate::engine::parse_url(text.trim()) else {
            self.form.notice = Some((
                false,
                "Enter a connection URL like mysql://user@host/db.".into(),
            ));
            self.refit(window, cx);
            cx.notify();
            return;
        };
        self.url = None;
        self.choose_engine(parsed.engine, window, cx);
        let set = |e: &Entity<gpui_kit::component::input::InputState>,
                   v: String,
                   window: &mut Window,
                   cx: &mut App| {
            e.update(cx, |s, cx| s.set_value(v, window, cx));
        };
        if let Some(h) = parsed.host {
            set(&self.form.host, h, window, cx);
        }
        if let Some(p) = parsed.port {
            set(&self.form.port, p.to_string(), window, cx);
        }
        if let Some(u) = parsed.user {
            set(&self.form.user, u, window, cx);
        }
        if let Some(p) = parsed.password {
            set(&self.form.password, p, window, cx);
        }
        if let Some(d) = parsed.database {
            set(&self.form.database, d, window, cx);
        }
        // MongoDB keeps the whole string: every host and option.
        if parsed.engine == crate::engine::Engine::MongoDb {
            self.load_mongo_uri(text.trim(), window, cx);
        }
        // A name to start from ("database_dev @ 127.0.0.1").
        if self.form.name.read(cx).value().trim().is_empty() {
            let host = self.form.host.read(cx).value().to_string();
            let db = self.form.database.read(cx).value().to_string();
            let name = match (db.is_empty(), host.is_empty()) {
                _ if parsed.engine == crate::engine::Engine::Sqlite => sqlite::name_of(&db),
                (false, false) => format!("{db} @ {host}"),
                (true, false) => host,
                (false, true) => db,
                (true, true) => String::new(),
            };
            if !name.is_empty() {
                set(&self.form.name, name, window, cx);
            }
        }
        cx.notify();
    }
}

impl Render for ConnDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .on_action(cx.listener(Self::on_default))
            .size_full()
            .relative()
            .child(self.render_inner(window, cx))
            .children(gpui_kit::component::Root::render_notification_layer(
                window, cx,
            ))
    }
}
