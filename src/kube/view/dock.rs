//! The panel along the bottom of a cluster: followed logs, shells in
//! containers, and the port forwards running now; plus the small bars that
//! ask what to forward or copy.
//!
//! A shell on a production cluster, and anything copied into a container,
//! go through the same confirmation as a command that changes the cluster.

use std::path::PathBuf;

use gpui_kit::component::menu::PopupMenuItem;

use super::logs::LogView;
use super::*;
use crate::kube::browse::KindInfo;
use crate::kube::stream::{self, PodContainers, PortChoice};
use crate::term::{Terminal, TerminalEvent};

pub(super) enum DockTab {
    Logs(Entity<LogView>),
    Shell {
        title: String,
        terminal: Entity<Terminal>,
    },
    Forwards,
}

pub(super) struct ForwardEntry {
    pub id: u64,
    /// `service/web 80`.
    pub label: String,
    pub namespace: String,
    pub forward: stream::Forward,
}

/// What a confirmation leads to besides a command.
pub(super) enum Action {
    Shell {
        namespace: String,
        pod: String,
        container: String,
    },
    Upload {
        namespace: String,
        pod: String,
        container: String,
        from: PathBuf,
        into: String,
    },
    Change(super::changes::ChangeAction),
}

/// What the bar above the panel asks.
pub(super) enum Ask {
    Forward {
        namespace: String,
        kind: KindInfo,
        name: String,
        ports: Vec<PortChoice>,
    },
    CopyOut {
        namespace: String,
        pod: PodContainers,
        container: String,
    },
    CopyIn {
        namespace: String,
        pod: PodContainers,
        container: String,
        from: PathBuf,
    },
}

pub(super) struct Dock {
    pub tabs: Vec<DockTab>,
    pub active: usize,
    pub height: f32,
    pub collapsed: bool,
    /// Dragging its top edge: where the mouse and the height started.
    pub drag: Option<(f32, f32)>,
    /// Give the keyboard to the shell in front at the next draw.
    pub focus: bool,
    pub forwards: Vec<ForwardEntry>,
    pub next_id: u64,
    pub ask: Option<Ask>,
    pub busy: bool,
    /// The bar's fields: a port, a path (`first`); the local port (`second`).
    pub first: Option<Entity<InputState>>,
    pub second: Option<Entity<InputState>>,
}

impl Dock {
    pub fn new() -> Self {
        Dock {
            tabs: Vec::new(),
            active: 0,
            height: 300.,
            collapsed: false,
            drag: None,
            focus: false,
            forwards: Vec::new(),
            next_id: 1,
            ask: None,
            busy: false,
            first: None,
            second: None,
        }
    }
}

/// `pod/web-1`, `deployment/web`.
fn label(kind: &KindInfo, name: &str) -> String {
    format!("{}/{name}", kind.kind.to_lowercase())
}

/// A local port for `remote`: the same, or 8000 up for the privileged ones.
pub fn local_port_for(remote: u16) -> u16 {
    if remote < 1024 { 8000 + remote } else { remote }
}

impl ClusterView {
    pub(super) fn ensure_dock_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock.first.is_some() {
            return;
        }
        let first = cx.new(|cx| InputState::new(window, cx));
        let second = cx.new(|cx| InputState::new(window, cx).placeholder("Local port"));
        for input in [&first, &second] {
            self._subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        this.ask_go(window, cx);
                    }
                },
            ));
        }
        self.dock.first = Some(first);
        self.dock.second = Some(second);
    }

    fn note(&mut self, ok: bool, text: impl Into<String>, cx: &mut Context<Self>) {
        self.browser.note = Some((ok, text.into()));
        cx.notify();
    }

    fn add_tab(&mut self, tab: DockTab, cx: &mut Context<Self>) {
        self.dock.tabs.push(tab);
        self.dock.active = self.dock.tabs.len() - 1;
        self.dock.collapsed = false;
        cx.notify();
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.dock.tabs.len() {
            self.dock.tabs.remove(ix);
            if self.dock.active >= self.dock.tabs.len() {
                self.dock.active = self.dock.tabs.len().saturating_sub(1);
            }
            cx.notify();
        }
    }

    /// Show the port forwards (opening their tab if needed).
    pub(super) fn show_forwards(&mut self, cx: &mut Context<Self>) {
        match self
            .dock
            .tabs
            .iter()
            .position(|t| matches!(t, DockTab::Forwards))
        {
            Some(ix) => {
                self.dock.active = ix;
                self.dock.collapsed = false;
                cx.notify();
            }
            None => self.add_tab(DockTab::Forwards, cx),
        }
    }

    // ---- logs ----

    /// Follow the logs of `name` (a pod, or a workload's pods).
    pub(super) fn open_logs(
        &mut self,
        kind: KindInfo,
        namespace: String,
        name: String,
        container: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.cluster.client.clone();
        let (ns, n) = (namespace.clone(), name.clone());
        cx.spawn_in(window, async move |weak, cx| {
            let pods =
                crate::db::run_db(async move { stream::pods_of(client, kind, &ns, &n, 8).await })
                    .await;
            let _ = weak.update_in(cx, |this, window, cx| match pods {
                Ok(pods) => {
                    let client = this.cluster.client.clone();
                    let title = label(&kind, &name);
                    let view = cx.new(|cx| {
                        LogView::new(client, namespace, title, pods, container, window, cx)
                    });
                    this.add_tab(DockTab::Logs(view), cx);
                }
                Err(e) => this.note(false, e, cx),
            });
        })
        .detach();
    }

    // ---- shell ----

    /// A shell in `name` (a pod, or a workload's first ready pod), in
    /// `container` or the pod's default one.
    pub(super) fn open_shell(
        &mut self,
        kind: KindInfo,
        namespace: String,
        name: String,
        container: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let client = self.cluster.client.clone();
        let (ns, n) = (namespace.clone(), name.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let pods =
                crate::db::run_db(async move { stream::pods_of(client, kind, &ns, &n, 1).await })
                    .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| match pods {
                Ok(pods) => {
                    let pod = pods[0].clone();
                    let container = container.unwrap_or(pod.default.clone());
                    let action = Action::Shell {
                        namespace,
                        pod: pod.pod,
                        container,
                    };
                    if this.is_prod() {
                        this.ask_action(action, cx);
                    } else {
                        this.run_action(action, cx);
                    }
                }
                Err(e) => this.note(false, e, cx),
            });
        })
        .detach();
    }

    fn start_shell(
        &mut self,
        namespace: String,
        pod: String,
        container: String,
        cx: &mut Context<Self>,
    ) {
        let client = self.cluster.client.clone();
        let title = format!("{pod} · {container}");
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let shell = crate::db::run_db(async move {
                stream::shell(client, &namespace, &pod, &container).await
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| match shell {
                Ok(shell) => {
                    let terminal = cx.new(|cx| Terminal::new(shell, cx));
                    this._subscriptions
                        .push(cx.subscribe(&terminal, |_, _, _: &TerminalEvent, cx| cx.notify()));
                    this.add_tab(DockTab::Shell { title, terminal }, cx);
                    this.dock.focus = true;
                }
                Err(e) => this.note(false, format!("Couldn't open a shell: {e}"), cx),
            });
        })
        .detach();
    }

    /// Ask before `action` (typing the cluster's name on production).
    pub(super) fn ask_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.read_only() {
            return self.note(
                false,
                "This connection is read-only: it never changes the cluster.",
                cx,
            );
        }
        let env = if self.is_prod() { " (production)" } else { "" };
        let (summary, namespace) = match &action {
            Action::Shell {
                namespace,
                pod,
                container,
            } => (
                format!(
                    "OPEN A SHELL in container '{container}' of pod '{pod}' in namespace '{namespace}'{env}"
                ),
                namespace.clone(),
            ),
            Action::Upload {
                namespace,
                pod,
                container,
                from,
                into,
            } => (
                format!(
                    "COPY '{}' INTO '{into}' of pod '{pod}' (container '{container}') in namespace '{namespace}'{env}",
                    from.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                ),
                namespace.clone(),
            ),
            Action::Change(change) => (format!("{}{env}", change.summary()), change.namespace()),
        };
        self.pending = Some(Pending {
            command: Command::Help,
            text: String::new(),
            body: None,
            summary,
            namespace,
            action: Some(action),
            source: None,
        });
        self.focus_input = true;
        cx.notify();
    }

    pub(super) fn run_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.read_only() {
            return self.note(
                false,
                "This connection is read-only: it never changes the cluster.",
                cx,
            );
        }
        match action {
            Action::Change(change) => self.run_change(change, cx),
            Action::Shell {
                namespace,
                pod,
                container,
            } => self.start_shell(namespace, pod, container, cx),
            Action::Upload {
                namespace,
                pod,
                container,
                from,
                into,
            } => {
                self.dock.busy = true;
                self.note(true, "Copying…", cx);
                let client = self.cluster.client.clone();
                let name = from
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let target = format!("{}/{name}", into.trim_end_matches('/'));
                cx.spawn(async move |weak, cx: &mut AsyncApp| {
                    let sent = crate::db::run_db(async move {
                        stream::upload(client, &namespace, &pod, &container, &from, &into).await
                    })
                    .await;
                    let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                        this.dock.busy = false;
                        match sent {
                            Ok(n) => this.note(
                                true,
                                format!("Copied {name} to {target} ({}).", stream::size_text(n)),
                                cx,
                            ),
                            Err(e) => this.note(false, format!("Couldn't copy: {e}"), cx),
                        }
                    });
                })
                .detach();
            }
        }
    }

    // ---- the bar's questions ----

    fn set_fields(
        &mut self,
        first: String,
        first_hint: &str,
        second: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = &self.dock.first {
            let hint = first_hint.to_string();
            input.update(cx, |s, cx| {
                s.set_placeholder(hint, window, cx);
                s.set_value(first, window, cx);
                s.focus(window, cx);
            });
        }
        if let (Some(input), Some(value)) = (&self.dock.second, second) {
            input.update(cx, |s, cx| s.set_value(value, window, cx));
        }
    }

    fn field(&self, which: &Option<Entity<InputState>>, cx: &App) -> String {
        which
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default()
    }

    /// Ask which port of `name` to forward, and to which local port.
    pub(super) fn ask_forward(
        &mut self,
        kind: KindInfo,
        namespace: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.cluster.client.clone();
        let (ns, n) = (namespace.clone(), name.clone());
        cx.spawn_in(window, async move |weak, cx| {
            let ports = crate::db::run_db(async move {
                let object = kind
                    .api(client, &ns)
                    .get(&n)
                    .await
                    .map_err(|e| e.to_string())?;
                let object = serde_json::to_value(object).map_err(|e| e.to_string())?;
                Ok(stream::ports_of(kind.kind, &object))
            })
            .await;
            let _ = weak.update_in(cx, |this, window, cx| match ports {
                Ok(ports) => {
                    let remote = ports.first().map(|p| p.port);
                    this.dock.ask = Some(Ask::Forward {
                        namespace,
                        kind,
                        name,
                        ports,
                    });
                    this.set_fields(
                        remote.map(|p| p.to_string()).unwrap_or_default(),
                        "Port",
                        Some(
                            remote
                                .map(|p| local_port_for(p).to_string())
                                .unwrap_or_default(),
                        ),
                        window,
                        cx,
                    );
                    cx.notify();
                }
                Err(e) => this.note(false, e, cx),
            });
        })
        .detach();
    }

    /// Ask which file or folder to copy out of `pod`.
    pub(super) fn ask_copy_out(
        &mut self,
        namespace: String,
        pod: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.cluster.client.clone();
        let kind = crate::kube::browse::KINDS[0];
        let ns = namespace.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let pods =
                crate::db::run_db(async move { stream::pods_of(client, kind, &ns, &pod, 1).await })
                    .await;
            let _ = weak.update_in(cx, |this, window, cx| match pods {
                Ok(mut pods) => {
                    let pod = pods.remove(0);
                    this.dock.ask = Some(Ask::CopyOut {
                        namespace,
                        container: pod.default.clone(),
                        pod,
                    });
                    this.set_fields(
                        String::new(),
                        "Path in the container, e.g. /var/log/app.log",
                        None,
                        window,
                        cx,
                    );
                    cx.notify();
                }
                Err(e) => this.note(false, e, cx),
            });
        })
        .detach();
    }

    /// Pick a file or folder here, then ask where in `pod` it goes.
    pub(super) fn ask_copy_in(
        &mut self,
        namespace: String,
        pod: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Copy Into Container".into()),
        });
        let client = self.cluster.client.clone();
        let kind = crate::kube::browse::KINDS[0];
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(from) = paths.into_iter().next() else {
                return;
            };
            let ns = namespace.clone();
            let pods =
                crate::db::run_db(async move { stream::pods_of(client, kind, &ns, &pod, 1).await })
                    .await;
            let _ = weak.update_in(cx, |this, window, cx| match pods {
                Ok(mut pods) => {
                    let pod = pods.remove(0);
                    this.dock.ask = Some(Ask::CopyIn {
                        namespace,
                        container: pod.default.clone(),
                        pod,
                        from,
                    });
                    this.set_fields("/tmp".into(), "Folder in the container", None, window, cx);
                    cx.notify();
                }
                Err(e) => this.note(false, e, cx),
            });
        })
        .detach();
    }

    /// The bar's main button (or Enter in one of its fields).
    fn ask_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock.busy {
            return;
        }
        let first = self.field(&self.dock.first, cx);
        match self.dock.ask.take() {
            None => {}
            Some(Ask::Forward {
                namespace,
                kind,
                name,
                ports,
            }) => {
                let second = self.field(&self.dock.second, cx);
                let (Ok(remote), Ok(local)) = (
                    first.parse::<u16>(),
                    if second.is_empty() {
                        Ok(0)
                    } else {
                        second.parse::<u16>()
                    },
                ) else {
                    self.note(false, "Ports are numbers from 1 to 65535.", cx);
                    self.dock.ask = Some(Ask::Forward {
                        namespace,
                        kind,
                        name,
                        ports,
                    });
                    return;
                };
                self.start_forward(kind, namespace, name, remote, local, cx);
            }
            Some(Ask::CopyOut {
                namespace,
                pod,
                container,
            }) => {
                if first.is_empty() {
                    self.dock.ask = Some(Ask::CopyOut {
                        namespace,
                        pod,
                        container,
                    });
                    return;
                }
                self.copy_out(namespace, pod.pod, container, first, window, cx);
            }
            Some(Ask::CopyIn {
                namespace,
                pod,
                container,
                from,
            }) => {
                let into = if first.is_empty() {
                    "/tmp".into()
                } else {
                    first
                };
                self.ask_action(
                    Action::Upload {
                        namespace,
                        pod: pod.pod,
                        container,
                        from,
                        into,
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn start_forward(
        &mut self,
        kind: KindInfo,
        namespace: String,
        name: String,
        remote: u16,
        local: u16,
        cx: &mut Context<Self>,
    ) {
        self.dock.busy = true;
        let client = self.cluster.client.clone();
        let (ns, n) = (namespace.clone(), name.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let forward = crate::db::run_db(async move {
                let (pod, port) =
                    stream::resolve_port(client.clone(), kind, &ns, &n, remote).await?;
                stream::forward(client, &ns, &pod, port, local).await
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                this.dock.busy = false;
                match forward {
                    Ok(forward) => {
                        let id = this.dock.next_id;
                        this.dock.next_id += 1;
                        let address = format!("localhost:{}", forward.local);
                        this.dock.forwards.push(ForwardEntry {
                            id,
                            label: format!("{} {remote}", label(&kind, &name)),
                            namespace,
                            forward,
                        });
                        this.note(true, format!("Forwarding {address} → {name}:{remote}"), cx);
                        this.show_forwards(cx);
                    }
                    Err(e) => this.note(false, e, cx),
                }
            });
        })
        .detach();
    }

    fn copy_out(
        &mut self,
        namespace: String,
        pod: String,
        container: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock.busy = true;
        let client = self.cluster.client.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let (c, ns, p, f, k) = (
                client.clone(),
                namespace.clone(),
                pod.clone(),
                path.clone(),
                container.clone(),
            );
            let folder =
                crate::db::run_db(async move { stream::is_folder(c, &ns, &p, &k, &f).await }).await;
            let folder = match folder {
                Ok(folder) => folder,
                Err(e) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.dock.busy = false;
                        this.note(false, e, cx);
                    });
                    return;
                }
            };
            let downloads = dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_default();
            let name = path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("download")
                .to_string();
            let dest = weak.update(cx, |_, cx| {
                if folder {
                    let rx = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Copy Here".into()),
                    });
                    futures::future::Either::Left(rx)
                } else {
                    futures::future::Either::Right(cx.prompt_for_new_path(&downloads, Some(&name)))
                }
            });
            let to = match dest {
                Ok(futures::future::Either::Left(rx)) => match rx.await {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    _ => None,
                },
                Ok(futures::future::Either::Right(rx)) => match rx.await {
                    Ok(Ok(Some(path))) => Some(path),
                    _ => None,
                },
                Err(_) => return,
            };
            let Some(to) = to else {
                let _ = weak.update(cx, |this, cx| {
                    this.dock.busy = false;
                    cx.notify();
                });
                return;
            };
            let shown = if folder { to.join(&name) } else { to.clone() };
            let got = crate::db::run_db(async move {
                stream::download(client, &namespace, &pod, &container, &path, folder, to).await
            })
            .await;
            let _ = weak.update(cx, |this, cx| {
                this.dock.busy = false;
                match got {
                    Ok(n) => this.note(
                        true,
                        format!("Copied to {} ({}).", shown.display(), stream::size_text(n)),
                        cx,
                    ),
                    Err(e) => this.note(false, format!("Couldn't copy: {e}"), cx),
                }
            });
        })
        .detach();
    }

    // ---- drawing ----

    pub(super) fn render_ask(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.dock.ask.as_ref()?;
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let this = cx.entity();
        let container_pick = |pod: &PodContainers, current: &str| {
            (pod.containers.len() > 1).then(|| {
                let (containers, current) = (pod.containers.clone(), current.to_string());
                let this = this.clone();
                Button::new("kube-ask-container")
                    .small()
                    .ghost()
                    .label(current.clone())
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        for c in containers.clone() {
                            let this = this.clone();
                            menu = menu.item(
                                PopupMenuItem::new(c.clone())
                                    .checked(c == current)
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |v, cx| {
                                            match &mut v.dock.ask {
                                                Some(Ask::CopyOut { container, .. })
                                                | Some(Ask::CopyIn { container, .. }) => {
                                                    *container = c.clone()
                                                }
                                                _ => {}
                                            }
                                            cx.notify();
                                        })
                                    }),
                            );
                        }
                        menu
                    })
            })
        };
        let mut bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_t_1()
            .border_color(border)
            .text_sm()
            .text_color(fg);
        let go_label;
        match ask {
            Ask::Forward {
                kind, name, ports, ..
            } => {
                go_label = "Start";
                bar = bar
                    .child(format!("Forward {} port", label(kind, name)))
                    .children(
                        self.dock
                            .first
                            .as_ref()
                            .map(|i| div().w(px(80.)).child(Input::new(i).small())),
                    );
                for (ix, p) in ports.iter().take(6).enumerate() {
                    let port = p.port;
                    bar = bar.child(
                        Button::new(("kube-port", ix))
                            .xsmall()
                            .ghost()
                            .label(format!("{port}"))
                            .tooltip(p.label.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_fields(
                                    port.to_string(),
                                    "Port",
                                    Some(local_port_for(port).to_string()),
                                    window,
                                    cx,
                                );
                            })),
                    );
                }
                bar = bar
                    .child(div().text_color(muted).child("to localhost:"))
                    .children(
                        self.dock
                            .second
                            .as_ref()
                            .map(|i| div().w(px(80.)).child(Input::new(i).small())),
                    );
            }
            Ask::CopyOut { pod, container, .. } => {
                go_label = "Choose Where…";
                bar = bar
                    .child(format!("Copy from {}", pod.pod))
                    .children(container_pick(pod, container))
                    .children(
                        self.dock
                            .first
                            .as_ref()
                            .map(|i| div().flex_1().child(Input::new(i).small())),
                    );
            }
            Ask::CopyIn {
                pod,
                container,
                from,
                ..
            } => {
                go_label = "Copy";
                bar = bar
                    .child(format!(
                        "Copy “{}” into {}",
                        from.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        pod.pod
                    ))
                    .children(container_pick(pod, container))
                    .child(div().text_color(muted).child("folder"))
                    .children(
                        self.dock
                            .first
                            .as_ref()
                            .map(|i| div().flex_1().child(Input::new(i).small())),
                    );
            }
        }
        Some(
            bar.child(div().flex_1())
                .child(
                    Button::new("kube-ask-cancel")
                        .label("Cancel")
                        .cancel()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dock.ask = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("kube-ask-go")
                        .small()
                        .primary()
                        .label(go_label)
                        .loading(self.dock.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.ask_go(window, cx))),
                )
                .into_any_element(),
        )
    }

    fn render_forwards(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, accent) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.primary);
        if self.dock.forwards.is_empty() {
            return div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child("No port forwards. Right-click a pod, a service or a workload and choose Port Forward….")
                .into_any_element();
        }
        let mut list = div()
            .id("kube-forwards")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (ix, f) in self.dock.forwards.iter().enumerate() {
            let id = f.id;
            let url = format!("http://localhost:{}", f.forward.local);
            let (open_url, copy) = (url.clone(), format!("localhost:{}", f.forward.local));
            let open = f.forward.open_now();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(border.opacity(0.5))
                    .text_sm()
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .font_family(crate::settings::editor_font())
                            .text_color(accent)
                            .child(format!("localhost:{}", f.forward.local)),
                    )
                    .child(div().text_color(muted).child("→"))
                    .child(div().text_color(fg).child(f.label.clone()))
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .child(f.namespace.clone()),
                    )
                    .child(div().flex_1())
                    .children(f.forward.last_error().map(|e| {
                        div()
                            .max_w(px(320.))
                            .truncate()
                            .text_caption()
                            .text_color(red)
                            .child(e)
                    }))
                    .child(div().text_caption().text_color(muted).child(match open {
                        0 => "idle".to_string(),
                        1 => "1 connection".to_string(),
                        n => format!("{n} connections"),
                    }))
                    .child(
                        Button::new(("kube-fwd-open", ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::ExternalLink).size(px(12.)))
                            .tooltip("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&open_url)),
                    )
                    .child(
                        Button::new(("kube-fwd-copy", ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Copy).size(px(12.)))
                            .tooltip("Copy Address")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            }),
                    )
                    .child(
                        Button::new(("kube-fwd-stop", ix))
                            .xsmall()
                            .label("Stop")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dock.forwards.retain(|f| f.id != id);
                                cx.notify();
                            })),
                    ),
            );
        }
        list.into_any_element()
    }

    pub(super) fn render_dock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.dock.tabs.is_empty() {
            return None;
        }
        let t = cx.theme();
        let (fg, muted, border, active_bg, background) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.list_active,
            t.background,
        );
        let mut strip = div()
            .flex_none()
            .h(px(30.))
            .flex()
            .items_center()
            .gap_0p5()
            .px_1()
            .border_t_1()
            .border_b_1()
            .border_color(border)
            .text_sm();
        for (ix, tab) in self.dock.tabs.iter().enumerate() {
            let (icon, title, ended) = match tab {
                DockTab::Logs(view) => (IconName::FileText, view.read(cx).title.clone(), false),
                DockTab::Shell { title, terminal } => (
                    IconName::SquareTerminal,
                    title.clone(),
                    terminal.read(cx).ended(),
                ),
                DockTab::Forwards => (
                    IconName::ArrowRightLeft,
                    format!("Port Forwards ({})", self.dock.forwards.len()),
                    false,
                ),
            };
            let active = ix == self.dock.active && !self.dock.collapsed;
            strip = strip.child(
                div()
                    .id(("kube-dock-tab", ix))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded(crate::theme::RADIUS_SM)
                    .max_w(px(260.))
                    .text_color(if ended { muted } else { fg })
                    .when(active, |d| d.bg(active_bg))
                    .when(!active, |d| d.hover(|d| d.bg(active_bg.opacity(0.5))))
                    .child(Icon::new(icon).size(px(13.)).text_color(muted))
                    .child(div().truncate().child(title))
                    .child(
                        Button::new(("kube-dock-close", ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Close).size(px(10.)))
                            .tooltip(match tab {
                                DockTab::Shell { .. } => "Close (Ends the Shell)",
                                DockTab::Logs(_) => "Close (Stops Following)",
                                DockTab::Forwards => "Close (Forwards Keep Running)",
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dock.active = ix;
                        this.dock.collapsed = false;
                        this.dock.focus = true;
                        cx.notify();
                    })),
            );
        }
        let collapsed = self.dock.collapsed;
        strip = strip.child(div().flex_1()).child(
            Button::new("kube-dock-collapse")
                .xsmall()
                .ghost()
                .icon(
                    Icon::new(if collapsed {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size(px(13.)),
                )
                .tooltip(if collapsed {
                    "Show the Panel"
                } else {
                    "Hide the Panel"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dock.collapsed = !this.dock.collapsed;
                    cx.notify();
                })),
        );
        let handle = div()
            .id("kube-dock-handle")
            .flex_none()
            .h(px(5.))
            .w_full()
            .cursor_row_resize()
            .hover(|d| d.bg(border))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.dock.drag = Some((f32::from(e.position.y), this.dock.height));
                    cx.stop_propagation();
                }),
            );
        let body = (!collapsed).then(|| {
            let content: AnyElement = match self.dock.tabs.get(self.dock.active) {
                Some(DockTab::Logs(view)) => view.clone().into_any_element(),
                Some(DockTab::Shell { terminal, .. }) => terminal.clone().into_any_element(),
                Some(DockTab::Forwards) | None => self.render_forwards(cx),
            };
            div()
                .flex_none()
                .h(px(self.dock.height))
                .min_h_0()
                .flex()
                .flex_col()
                .child(content)
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .bg(background)
                .when(!collapsed, |d| d.child(handle))
                .child(strip)
                .children(body)
                .into_any_element(),
        )
    }

    /// The drag of the panel's top edge (from the view's own mouse events).
    pub(super) fn dock_dragged(&mut self, y: f32, cx: &mut Context<Self>) {
        if let Some((start_y, start_h)) = self.dock.drag {
            self.dock.height = (start_h + start_y - y).clamp(120., 1000.);
            cx.notify();
        }
    }

    /// Give the keyboard to the shell in front, when asked to.
    pub(super) fn focus_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.dock.focus) || self.dock.collapsed {
            return;
        }
        if let Some(DockTab::Shell { terminal, .. }) = self.dock.tabs.get(self.dock.active) {
            terminal.focus_handle(cx).focus(window, cx);
        }
    }
}
