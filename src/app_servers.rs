//! Local database servers on the welcome screen (child module of `app`):
//! the page that lists them, Add Server with its progress, Start / Stop /
//! Connect, and the saved connection each server gets.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit::component::input::InputEvent;
use gpui_kit::component::menu::PopupMenu;

use super::*;
use crate::servers::install::{self, Progress};
use crate::servers::{self, Kind, Server, catalog, run};

/// Work going on for one server.
pub(super) struct Job {
    /// "Installing", "Starting", "Stopping", "Removing".
    what: &'static str,
    progress: Arc<Progress>,
}

/// What the page keeps between frames.
#[derive(Default)]
pub(super) struct ServersState {
    list: Vec<Server>,
    /// The page stands in for the workspace list.
    shown: bool,
    /// Which servers answered when last looked (by id).
    up: HashMap<String, bool>,
    jobs: HashMap<String, Job>,
    notice: Option<String>,
    /// A server's port being retyped.
    port_edit: Option<(String, Entity<InputState>, Subscription)>,
    /// The loop that looks at the servers is going.
    watching: bool,
}

impl ServersState {
    pub(super) fn load() -> Self {
        Self {
            list: servers::load(),
            ..Default::default()
        }
    }

    pub(super) fn shown(&self) -> bool {
        self.shown
    }
}

/// Save the connection that opens a server (none for Mailpit), with its
/// secret in the Keychain when it takes one (the local S3 store).
fn save_server_connection(server: &Server) -> Result<(), String> {
    let Some(connection) = server.connection() else {
        return Ok(());
    };
    if let Some(secret) = server.secret() {
        db::save_password(&connection.id, secret)?;
    }
    db::upsert_connection(connection)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"))
}

impl ThumbiApp {
    pub(super) fn open_servers_page(&mut self, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Connection {
            return;
        }
        self.regroup_local_connections();
        self.ws_new = None;
        self.servers.shown = true;
        self.servers.notice = None;
        self.conn_manager = false;
        self.watch_servers(cx);
        cx.notify();
    }

    /// The group for these connections had another name at first: move
    /// them (and it) to the present one.
    pub(super) fn regroup_local_connections(&mut self) {
        let (old, new) = (servers::OLD_GROUP, servers::GROUP);
        let mut moved = false;
        for conn in self.form.saved.iter_mut() {
            if conn.folder.as_deref() == Some(old) {
                conn.folder = Some(new.to_string());
                moved = true;
            }
        }
        if moved {
            let _ = db::save_connections(&self.form.saved);
        }
        if let Some(at) = self.groups.iter().position(|g| g == old) {
            if self.groups.iter().any(|g| g == new) {
                self.groups.remove(at);
            } else {
                self.groups[at] = new.to_string();
            }
            let _ = db::save_groups(&self.groups);
        }
    }

    pub(super) fn close_servers_page(&mut self, cx: &mut Context<Self>) {
        self.servers.shown = false;
        self.servers.port_edit = None;
        cx.notify();
    }

    fn persist_servers(&mut self) {
        if let Err(e) = servers::save(&self.servers.list) {
            self.servers.notice = Some(format!("Save failed: {e:#}"));
        }
    }

    /// Look at the servers every second while the page shows or work is
    /// going on, so the rows follow what is really running.
    fn watch_servers(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.servers.watching, true) {
            return;
        }
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                let Ok(list) = weak.update(cx, |this: &mut ThumbiApp, _| this.servers.list.clone())
                else {
                    return;
                };
                let up: HashMap<String, bool> = cx
                    .background_executor()
                    .spawn(async move { list.iter().map(|s| (s.id(), run::running(s))).collect() })
                    .await;
                let go_on = weak.update(cx, |this: &mut ThumbiApp, cx| {
                    this.servers.up = up;
                    cx.notify();
                    let go_on = this.servers.shown || !this.servers.jobs.is_empty();
                    this.servers.watching = go_on;
                    go_on
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
            }
        })
        .detach();
    }

    /// Run blocking work for a server off the UI thread, then `after`.
    fn server_job(
        &mut self,
        server: &Server,
        what: &'static str,
        work: impl FnOnce(&Progress) -> Result<(), String> + Send + 'static,
        after: impl FnOnce(&mut ThumbiApp, Result<(), String>, &mut Context<ThumbiApp>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let id = server.id();
        if self.servers.jobs.contains_key(&id) {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.servers.jobs.insert(
            id.clone(),
            Job {
                what,
                progress: progress.clone(),
            },
        );
        self.servers.notice = None;
        self.watch_servers(cx);
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = cx
                .background_executor()
                .spawn(async move { work(&progress) })
                .await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                this.servers.jobs.remove(&id);
                after(this, done, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// One click: download, set up and start a server, and save a
    /// connection to it.
    fn add_server(&mut self, kind: Kind, version: &'static str, cx: &mut Context<Self>) {
        if servers::has(&self.servers.list, kind, version) {
            return;
        }
        let Some(entry) = catalog::find(kind, version) else {
            return;
        };
        let server = Server {
            kind,
            version: version.to_string(),
            port: servers::free_port(kind, &self.servers.list, servers::port_taken),
        };
        self.servers.list.push(server.clone());
        self.persist_servers();
        let (work_server, id) = (server.clone(), server.id());
        self.server_job(
            &server.clone(),
            "Installing",
            move |progress| {
                install::install(&entry, &work_server, progress)?;
                if let Ok(mut stage) = progress.stage.lock() {
                    *stage = "Starting";
                }
                run::start(&work_server)
            },
            move |this, done, cx| match done {
                Ok(()) => {
                    if let Err(e) = save_server_connection(&server) {
                        this.servers.notice = Some(format!("Save failed: {e}"));
                    }
                    this.reload_saved_connections(cx);
                }
                Err(e) => {
                    // Nothing half-installed stays in the list.
                    this.servers.list.retain(|s| s.id() != id);
                    this.persist_servers();
                    let _ = run::remove(&server);
                    servers::tidy(&this.servers.list);
                    if e != install::CANCELLED {
                        this.servers.notice = Some(e);
                    }
                }
            },
            cx,
        );
    }

    fn server_by_id(&self, id: &str) -> Option<Server> {
        self.servers.list.iter().find(|s| s.id() == id).cloned()
    }

    fn start_server(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(server) = self.server_by_id(id) else {
            return;
        };
        let work = server.clone();
        self.server_job(
            &server,
            "Starting",
            move |_| run::start(&work),
            |this, done, _| this.servers.notice = done.err(),
            cx,
        );
    }

    fn stop_server(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(server) = self.server_by_id(id) else {
            return;
        };
        let work = server.clone();
        self.server_job(
            &server,
            "Stopping",
            move |_| run::stop(&work),
            |this, done, _| this.servers.notice = done.err(),
            cx,
        );
    }

    /// Open the server's saved connection (Mailpit: its inbox, in the
    /// browser), starting the server first when it is stopped.
    fn connect_server(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server_by_id(id) else {
            return;
        };
        let conn_id = server.connection_id();
        // (Deleted by hand since: put it back.)
        if !self.form.saved.iter().any(|c| c.id == conn_id) {
            let _ = save_server_connection(&server);
            self.reload_saved_connections(cx);
        }
        let (id, web) = (server.id(), server.web_url());
        if self.servers.jobs.contains_key(&id) {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.servers.jobs.insert(
            id.clone(),
            Job {
                what: "Starting",
                progress,
            },
        );
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { run::start(&server) })
                .await;
            let _ = weak.update_in(cx, |this: &mut ThumbiApp, window, cx| {
                this.servers.jobs.remove(&id);
                match started {
                    Ok(()) => {
                        if let Some(web) = &web {
                            cx.open_url(web);
                        } else if let Some(ix) =
                            this.form.saved.iter().position(|c| c.id == conn_id)
                        {
                            this.servers.shown = false;
                            this.on_pick_saved(ix, true, window, cx);
                        }
                    }
                    Err(e) => this.servers.notice = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_server(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server_by_id(&id) else {
            return;
        };
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Delete {}?", server.title()),
            Some(
                "The server is stopped and removed with all the data in it. \
                 This can't be undone.",
            ),
            "Delete Server and Data",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                let work = server.clone();
                this.server_job(
                    &server.clone(),
                    "Removing",
                    move |_| run::remove(&work),
                    move |this, done, cx| match done {
                        Ok(()) => {
                            this.servers.list.retain(|s| s.id() != id);
                            this.persist_servers();
                            servers::tidy(&this.servers.list);
                            // Its saved connection goes with it.
                            let conn_id = server.connection_id();
                            if let Some(at) = this.form.saved.iter().position(|c| c.id == conn_id) {
                                let gone = this.form.saved.remove(at);
                                db::delete_secrets(&gone);
                                let _ = db::save_connections(&this.form.saved);
                                this.forget_in_workspaces(&conn_id, cx);
                            }
                            // And the group made for local servers, once empty.
                            let group = servers::GROUP;
                            let used = |c: &db::SavedConnection| c.folder.as_deref() == Some(group);
                            if !this.form.saved.iter().any(used)
                                && let Some(at) = this.groups.iter().position(|g| g == group)
                            {
                                this.groups.remove(at);
                                let _ = db::save_groups(&this.groups);
                            }
                        }
                        Err(e) => this.servers.notice = Some(e),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Retype a stopped server's port.
    fn edit_server_port(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server_by_id(&id) else {
            return;
        };
        if self.servers.up.get(&id).copied().unwrap_or(false) {
            self.servers.notice = Some("Stop the server to change its port.".to_string());
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Port");
            st.set_value(server.port.to_string(), window, cx);
            st
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_server_port(cx),
            _ => {}
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.servers.port_edit = Some((id, input, sub));
        cx.notify();
    }

    fn commit_server_port(&mut self, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.servers.port_edit.take() else {
            return;
        };
        cx.notify();
        let typed = input.read(cx).value().trim().parse::<u16>();
        let Some(at) = self.servers.list.iter().position(|s| s.id() == id) else {
            return;
        };
        let old = self.servers.list[at].clone();
        let port = match typed {
            Ok(port) if port == old.port => return,
            Ok(port) if port >= 1024 && port <= old.kind.top_port() => port,
            _ => {
                self.servers.notice = Some(format!(
                    "A port is a number from 1024 to {}.",
                    old.kind.top_port()
                ));
                return;
            }
        };
        let new = Server {
            port,
            ..old.clone()
        };
        // (The inbox of a Mailpit moves with it, and needs its port free.)
        let busy = |port: u16| {
            let others = self.servers.list.iter().filter(|s| s.id() != id);
            others.into_iter().any(|s| s.uses(port)) || servers::port_taken(port)
        };
        if let Some(port) = [Some(port), new.web_port()]
            .into_iter()
            .flatten()
            .find(|port| busy(*port))
        {
            self.servers.notice = Some(format!("Port {port} is already in use."));
            return;
        }
        self.servers.list[at].port = port;
        self.persist_servers();
        // The saved connection follows.
        let conn_id = old.connection_id();
        if let Some(conn) = self.form.saved.iter_mut().find(|c| c.id == conn_id) {
            conn.port = port;
            if let Some(s3) = conn.s3.as_mut() {
                s3.endpoint = new.s3_endpoint();
            }
            let _ = db::save_connections(&self.form.saved);
        }
        self.servers.notice = None;
    }

    /// "Add Service": every engine and version this computer can run.
    fn add_server_menu(&self, menu: PopupMenu) -> PopupMenu {
        let mut menu = menu.scrollable(true).max_h(px(460.));
        let entries = catalog::here();
        for (ix, kind) in Kind::ALL.into_iter().enumerate() {
            if ix > 0 {
                menu = menu.separator();
            }
            for entry in entries.iter().filter(|e| e.kind == kind) {
                let have = servers::has(&self.servers.list, kind, entry.version);
                let version = entry.version;
                let label = Server {
                    kind,
                    version: version.to_string(),
                    port: 0,
                }
                .title();
                let label = match entry.form {
                    catalog::Form::Source => format!("{label} (built on this computer)"),
                    catalog::Form::Programs | catalog::Form::Program | catalog::Form::Wrapped => {
                        label
                    }
                };
                menu = menu.item(PopupMenuItem::new(label).checked(have).on_click(
                    move |_, _, cx| {
                        let view = cx.global::<ThumbiHandle>().0.clone();
                        view.update(cx, |this, cx| this.add_server(kind, version, cx));
                    },
                ));
            }
        }
        menu
    }

    fn server_menu(id: String, up: bool, menu: PopupMenu) -> PopupMenu {
        let app = |cx: &mut App| cx.global::<ThumbiHandle>().0.clone();
        let Some(server) = servers::load().into_iter().find(|s| s.id() == id) else {
            return menu;
        };
        let (log, folder) = (server.log(), server.folder());
        let (port_id, delete_id) = (id.clone(), id);
        let (url, info) = (server.url(), server.connect_info());
        menu.item(
            PopupMenuItem::new("Copy Connection String").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
            }),
        )
        .item(
            PopupMenuItem::new("Copy Connect Info").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(info.clone()))
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new("Show Log in File Manager")
                .on_click(move |_, _, cx| cx.reveal_path(&log)),
        )
        .item(
            PopupMenuItem::new("Show Data Folder")
                .on_click(move |_, _, cx| cx.reveal_path(&folder)),
        )
        .item(
            PopupMenuItem::new(if up {
                "Change Port (stop it first)"
            } else {
                "Change Port…"
            })
            .on_click(move |_, window, cx| {
                app(cx).update(cx, |this, cx| {
                    this.edit_server_port(port_id.clone(), window, cx)
                });
            }),
        )
        .separator()
        .item(crate::theme::danger_item(
            "Delete…",
            move |_, window, cx| {
                app(cx).update(cx, |this, cx| {
                    this.delete_server(delete_id.clone(), window, cx)
                });
            },
        ))
    }

    fn server_row(&self, ix: usize, server: &Server, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (muted, fg, border, green) = (t.muted_foreground, t.foreground, t.border, t.green);
        let ui = crate::settings::ui_font();
        let id = server.id();
        let up = self.servers.up.get(&id).copied().unwrap_or(false);
        let job = self.servers.jobs.get(&id);
        let editing_port = self
            .servers
            .port_edit
            .as_ref()
            .filter(|(edited, _, _)| *edited == id)
            .map(|(_, input, _)| input.clone());
        let detail = match job {
            Some(job) => {
                let stage = job.progress.stage.lock().map(|s| *s).unwrap_or("");
                let (done, total) = (
                    job.progress.done.load(Ordering::Relaxed),
                    job.progress.total.load(Ordering::Relaxed),
                );
                match (job.what, stage) {
                    ("Installing", "Downloading") if total > 0 => format!(
                        "Downloading {}% of {}",
                        (done * 100 / total).min(100),
                        crate::server::files::size_text(total)
                    ),
                    ("Installing", "Downloading") => {
                        format!("Downloading {}", crate::server::files::size_text(done))
                    }
                    ("Installing", "") => "Getting ready…".to_string(),
                    ("Installing", stage) => format!("{stage}…"),
                    (what, _) => format!("{what}…"),
                }
            }
            // (Host, user and database are in the address under it.)
            None => match server.web_port() {
                Some(web) => format!(
                    "SMTP port {} · inbox on port {web} · no password",
                    server.port
                ),
                None if server.kind == Kind::S3 => format!(
                    "Port {} · access key {} · secret {} · bucket {}",
                    server.port,
                    servers::S3_ACCESS_KEY,
                    servers::S3_SECRET_KEY,
                    servers::S3_BUCKET
                ),
                None => format!("Port {} · no password", server.port),
            },
        };
        let has_inbox = server.web_port().is_some();
        let url = server.url();
        let copy_url = url.clone();
        let busy = job.is_some();
        let installing = job.is_some_and(|j| j.what == "Installing");
        let (toggle_id, connect_id, menu_id, more_id) =
            (id.clone(), id.clone(), id.clone(), id.clone());
        let cancel = job.map(|j| j.progress.clone());
        let mut row = div()
            .id(("local-server", ix))
            .flex()
            .items_center()
            .gap(px(12.))
            .w_full()
            .py(px(12.))
            .px(px(16.))
            .border_b_1()
            .border_color(border.opacity(0.5))
            .child(match server.kind.engine() {
                Some(engine) => crate::icons::engine_badge(engine, 36.),
                None => crate::icons::workspace_badge(server.kind.label(), 36.),
            })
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
                                    .truncate()
                                    .text_size(zrem(14.))
                                    .line_height(zrem(19.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(ui.clone())
                                    .text_color(fg)
                                    .child(server.title()),
                            )
                            .child({
                                let color = if up { green } else { muted };
                                div()
                                    .flex_none()
                                    .px(px(7.))
                                    .rounded_full()
                                    .bg(color.opacity(0.14))
                                    .text_size(zrem(11.))
                                    .line_height(zrem(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(ui.clone())
                                    .text_color(color)
                                    .child(if up { "Running" } else { "Stopped" })
                            }),
                    )
                    .child(match editing_port {
                        Some(input) => crate::ui::number_input(&input).into_any_element(),
                        None => div()
                            .truncate()
                            .text_size(zrem(12.))
                            .line_height(zrem(16.))
                            .font_family(ui.clone())
                            .text_color(muted)
                            .child(detail)
                            .into_any_element(),
                    })
                    // The connection string, to copy into other programs.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .mt(px(3.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .px_1p5()
                                    .rounded(crate::theme::RADIUS_SM)
                                    .bg(fg.opacity(0.06))
                                    .text_size(zrem(12.))
                                    .line_height(zrem(18.))
                                    .font_family(crate::settings::get().editor_font_family.clone())
                                    .text_color(fg)
                                    .child(url),
                            )
                            .child(
                                Button::new(("local-server-copy", ix))
                                    .ghost()
                                    .toolbar_icon(IconName::Copy)
                                    .label("Copy")
                                    .tooltip("Copy the Connection String")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                    }),
                            ),
                    ),
            );
        if installing {
            row = row.child(
                Button::new(("local-server-cancel", ix))
                    .label("Cancel")
                    .cancel()
                    .on_click(move |_, _, _| {
                        if let Some(progress) = &cancel {
                            progress.cancel.store(true, Ordering::Relaxed);
                        }
                    }),
            );
        } else {
            row = row
                .child(
                    Button::new(("local-server-toggle", ix))
                        .small()
                        .label(if up { "Stop" } else { "Start" })
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if up {
                                this.stop_server(&toggle_id, cx);
                            } else {
                                this.start_server(&toggle_id, cx);
                            }
                        })),
                )
                .child(
                    Button::new(("local-server-connect", ix))
                        .small()
                        .label(if has_inbox { "Open Inbox" } else { "Connect" })
                        .disabled(busy)
                        .tooltip(match (has_inbox, up) {
                            (true, true) => "Open Its Inbox in the Browser",
                            (true, false) => "Start It and Open Its Inbox in the Browser",
                            (false, true) => "Open This Server",
                            (false, false) => "Start This Server and Open It",
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.connect_server(&connect_id, window, cx);
                        })),
                )
                .child(
                    Button::new(("local-server-more", ix))
                        .small()
                        .label("More")
                        .dropdown_caret(true)
                        .disabled(busy)
                        .dropdown_menu(move |menu, _, _| {
                            Self::server_menu(more_id.clone(), up, menu)
                        }),
                );
        }
        row.context_menu(move |menu, _, _| Self::server_menu(menu_id.clone(), up, menu))
            .into_any_element()
    }

    /// Local Services: a popup over the window, as Connections is.
    pub(super) fn render_servers_page(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::ui::SheetIn as _;
        let t = cx.theme();
        let (muted, red) = (t.muted_foreground, t.red);
        let ui = crate::settings::ui_font();
        let this = cx.entity();
        let actions = div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                Button::new("servers-add")
                    .primary()
                    .toolbar_icon(IconName::Plus)
                    .label("Add Service")
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, cx| this.read(cx).add_server_menu(menu)),
            )
            .child(
                crate::ui::close_button("servers-close")
                    .on_click(cx.listener(|this, _, _, cx| this.close_servers_page(cx))),
            );
        let total = self.servers.list.len();
        let running = self
            .servers
            .list
            .iter()
            .filter(|s| self.servers.up.get(&s.id()).copied().unwrap_or(false))
            .count();
        let header = crate::ui::sheet_header(
            crate::ui::icon_tile(IconName::Server, None, cx),
            "Local Services",
            if total == 0 {
                "Databases and tools that run on this Mac".to_string()
            } else {
                format!("{total} installed · {running} running")
            },
            crate::ui::APP_TINT,
            cx,
        )
        .child(actions);
        let mut body = super::workspaces_view::section_card(cx).mx_0().mt(px(6.));
        if self.servers.list.is_empty() {
            body = body.child(
                div()
                    .px(px(28.))
                    .py(px(36.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .text_size(zrem(13.))
                    .font_family(ui.clone())
                    .text_color(muted)
                    .child("No local services yet.")
                    .child(div().text_center().child(
                        "Add Service downloads PostgreSQL, MySQL, MongoDB, Redis, S3 storage or Mailpit into \
                             this app's folder and starts it. Several versions can run side by side.",
                    )),
            );
        }
        for (ix, server) in self.servers.list.iter().enumerate() {
            body = body.child(self.server_row(ix, server, cx));
        }
        let card = crate::ui::sheet_card(cx)
            .id("servers-card")
            .w_full()
            .max_w(px(760.))
            .h_full()
            .max_h(px(560.))
            // Clicks inside the card don't close it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .children(self.servers.notice.clone().map(|notice| {
                div()
                    .id("servers-notice")
                    .flex_none()
                    .px(px(20.))
                    .py(px(6.))
                    .text_size(zrem(12.))
                    .font_family(ui.clone())
                    .text_color(red)
                    .child(notice)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.servers.notice = None;
                        cx.notify();
                    }))
            }))
            .child(
                div()
                    .id("servers-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().pb(px(12.)).child(body)),
            )
            .child(
                crate::ui::footer(
                    "Each service runs on this Mac, in this app's own folder",
                    cx,
                )
                .child(
                    div()
                        .text_size(zrem(12.))
                        .text_color(muted)
                        .child(crate::kbd::rich_colored("[esc] closes", muted)),
                ),
            );
        crate::ui::sheet_backdrop(cx)
            .id("servers-sheet")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_servers_page(cx)),
            )
            .child(card)
            .sheet_in("servers-sheet-in")
            .into_any_element()
    }
}
