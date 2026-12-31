//! The Containers tab: what Docker, Podman or nerdctl runs on the server,
//! with what each container uses, and its images. It runs the server's own
//! command line; logs and shells open in terminal tabs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::*;

use super::live::{self, Live};
use crate::ssh::Session;
use crate::ssh::exec::{Followed, quote};
use crate::theme::TextCaption as _;
use crate::ui::{caption, icon_button_dense, segment, segmented, zrem};

const ROW_H: f32 = 30.;

/// Where Docker often is, though a shell that isn't a login shell doesn't
/// look there.
const PATH: &str = "PATH=$PATH:/usr/local/bin:/opt/bin:/snap/bin";

/// Finds the engine (through `sudo` where that needs no password and the
/// login may not use it directly), then prints the containers and what they
/// use, again and again. `docker stats` takes two seconds by itself.
const SCRIPT: &str = r#"export PATH
e=
for b in docker podman nerdctl; do
command -v $b >/dev/null 2>&1 && { e=$b; break; }
done
[ "$e" ] || { echo "Docker, Podman and nerdctl aren't installed on this server." >&2; exit 1; }
if ! why=$($e ps -q 2>&1 >/dev/null); then
if sudo -n $e ps -q >/dev/null 2>&1; then e="sudo -n $e"; else echo "$why" >&2; exit 1; fi
fi
echo "@engine $e"
case $e in
*docker) f='{{.ID}}|{{.Names}}|{{.Image}}|{{.Status}}|{{.Ports}}|{{.Label "com.docker.compose.project"}}';;
*) f='{{.ID}}|{{.Names}}|{{.Image}}|{{.Status}}|{{.Ports}}|';;
esac
while :; do
echo @list
$e ps -a --format "$f" || exit 1
echo @use
$e stats --no-stream --format '{{.Name}}|{{.CPUPerc}}|{{.MemUsage}}' 2>/dev/null
echo @end
sleep 3
done"#;

#[derive(Clone, Debug, PartialEq)]
struct Container {
    id: String,
    name: String,
    image: String,
    status: String,
    ports: String,
    /// Its Docker Compose project.
    project: String,
}

impl Container {
    fn read(line: &str) -> Option<Self> {
        let mut parts = line.splitn(6, '|').map(|p| p.trim().to_string());
        let mut next = || parts.next();
        Some(Self {
            id: next().filter(|id| !id.is_empty())?,
            name: next()?,
            image: next()?,
            status: next()?,
            ports: short_ports(&next()?),
            project: next()?,
        })
    }

    fn running(&self) -> bool {
        self.status.starts_with("Up")
    }

    fn unhealthy(&self) -> bool {
        self.status.contains("(unhealthy)") || self.status.starts_with("Restarting")
    }
}

/// `0.0.0.0:80->80/tcp, [::]:80->80/tcp` says one thing twice.
fn short_ports(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for port in text.split(", ") {
        let port = ["0.0.0.0:", "[::]:", ":::"]
            .iter()
            .find_map(|p| port.strip_prefix(p))
            .unwrap_or(port);
        let port = port.strip_suffix("/tcp").unwrap_or(port);
        if !port.is_empty() && !out.contains(&port) {
            out.push(port);
        }
    }
    out.join(", ")
}

#[derive(Clone, Debug, PartialEq)]
struct Image {
    id: String,
    name: String,
    size: String,
    created: String,
}

impl Image {
    fn read(line: &str) -> Option<Self> {
        let mut parts = line.splitn(5, '|').map(str::trim);
        let id = parts.next().filter(|id| !id.is_empty())?.to_string();
        let (repository, tag) = (parts.next()?, parts.next()?);
        Some(Self {
            name: if repository == "<none>" {
                "(untagged)".to_string()
            } else {
                format!("{repository}:{tag}")
            },
            id,
            size: parts.next()?.to_string(),
            created: parts.next()?.to_string(),
        })
    }

    /// What to call it when removing it: a tag of its own, or its id.
    fn reference(&self) -> &str {
        if self.name == "(untagged)" || self.name.ends_with(":<none>") {
            &self.id
        } else {
            &self.name
        }
    }
}

pub enum ContainersEvent {
    /// Type this into a new terminal.
    Terminal(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Containers,
    Images,
}

pub struct ContainersView {
    session: Arc<Session>,
    live: Live,
    /// How the engine is called here: `docker`, `sudo -n podman`.
    engine: String,
    containers: Vec<Container>,
    /// Each one's share of a core and memory, by name.
    usage: HashMap<String, (String, String)>,
    /// What is being read, until it is whole.
    incoming: Vec<Container>,
    incoming_usage: HashMap<String, (String, String)>,
    in_usage: bool,
    listed: bool,
    images: Option<Vec<Image>>,
    page: Page,
    filter: Entity<InputState>,
    shown: Vec<usize>,
    /// Containers and images something is being done to, by id.
    busy: HashSet<String>,
    problem: Option<String>,
    notice: Option<String>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ContainersEvent> for ContainersView {}

impl Focusable for ContainersView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ContainersView {
    pub fn new(session: Arc<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let _subscription = cx.subscribe(&filter, |this: &mut Self, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                this.arrange(cx);
                cx.notify();
            }
        });
        Self {
            session,
            live: Live::new(),
            engine: String::new(),
            containers: Vec::new(),
            usage: HashMap::new(),
            incoming: Vec::new(),
            incoming_usage: HashMap::new(),
            in_usage: false,
            listed: false,
            images: None,
            page: Page::Containers,
            filter,
            shown: Vec::new(),
            busy: HashSet::new(),
            problem: None,
            notice: None,
            focus: cx.focus_handle(),
            _subscription,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        let task = live::start(
            self.session.clone(),
            format!("{PATH}\n{SCRIPT}"),
            |this: &mut Self| &mut this.live,
            Self::take,
            cx,
        );
        self.live.run(task);
    }

    fn take(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let mut changed = false;
        for followed in batch {
            match followed {
                Followed::Line(line) => changed |= self.line(&line),
                Followed::Ended(why) => {
                    self.problem = Some(if why.is_empty() {
                        "The list of containers stopped.".to_string()
                    } else {
                        why
                    });
                    changed = true;
                }
            }
        }
        if changed {
            self.arrange(cx);
        }
        // (Even without a change: being drawn is what keeps it running.)
        cx.notify();
    }

    /// Take a line; whether there is something new to show.
    fn line(&mut self, line: &str) -> bool {
        match line.split_once(' ').unwrap_or((line, "")) {
            ("@engine", engine) => self.engine = engine.to_string(),
            ("@list", _) => {
                self.incoming.clear();
                self.in_usage = false;
            }
            // The list is whole: show it without waiting for the usage.
            ("@use", _) => {
                self.in_usage = true;
                self.incoming_usage.clear();
                self.containers = std::mem::take(&mut self.incoming);
                self.containers
                    .sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
                self.listed = true;
                return true;
            }
            ("@end", _) => {
                self.usage = std::mem::take(&mut self.incoming_usage);
                return true;
            }
            _ if self.in_usage => {
                let mut parts = line.split('|').map(str::trim);
                if let (Some(name), Some(cpu), Some(memory)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    // `12MiB / 7.6GiB`: the limit is the same on every row.
                    let used = memory.split(" / ").next().unwrap_or(memory);
                    self.incoming_usage
                        .insert(name.to_string(), (cpu.to_string(), used.to_string()));
                }
            }
            _ => self.incoming.extend(Container::read(line)),
        }
        false
    }

    fn arrange(&mut self, cx: &App) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&filter);
        self.shown = match self.page {
            Page::Containers => (0..self.containers.len())
                .filter(|ix| {
                    let c = &self.containers[*ix];
                    has(&c.name) || has(&c.image) || has(&c.project) || has(&c.ports)
                })
                .collect(),
            Page::Images => {
                let images = self.images.as_deref().unwrap_or_default();
                (0..images.len())
                    .filter(|ix| has(&images[*ix].name) || has(&images[*ix].id))
                    .collect()
            }
        };
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if page == Page::Images {
            self.load_images(cx);
        }
        self.arrange(cx);
        cx.notify();
    }

    /// A command for the engine, as it is called on this server.
    fn command(&self, arguments: &str) -> String {
        let command = format!("{PATH}; export PATH; {} {arguments}", self.engine);
        format!("sh -c {}", quote(&command))
    }

    fn load_images(&mut self, cx: &mut Context<Self>) {
        let command = self.command(
            "images --format '{{.ID}}|{{.Repository}}|{{.Tag}}|{{.Size}}|{{.CreatedSince}}'",
        );
        let session = self.session.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let listed =
                crate::db::run_db(async move { crate::ssh::exec::run(&session, &command).await })
                    .await;
            let _ = weak.update(cx, |this, cx| {
                match listed {
                    Ok(text) => this.images = Some(text.lines().filter_map(Image::read).collect()),
                    Err(e) => this.notice = Some(e),
                }
                this.arrange(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Have the engine do something to the container or image `id`.
    fn act(&mut self, id: String, arguments: String, cx: &mut Context<Self>) {
        if !self.busy.insert(id.clone()) {
            return;
        }
        self.notice = None;
        cx.notify();
        let command = self.command(&arguments);
        let session = self.session.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done =
                crate::db::run_db(async move { crate::ssh::exec::run(&session, &command).await })
                    .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy.remove(&id);
                this.notice = done.err();
                match this.page {
                    // Look again now instead of in a few seconds.
                    Page::Containers => this.start(cx),
                    Page::Images => this.load_images(cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// …after asking.
    fn act_asking(
        &mut self,
        id: String,
        arguments: String,
        question: String,
        detail: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &question,
            Some(detail),
            "Remove",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if answer.await {
                let _ = weak.update(cx, |this, cx| this.act(id, arguments, cx));
            }
        })
        .detach();
    }

    fn logs(&self, id: &str, cx: &mut Context<Self>) {
        let command = self.command(&format!("logs --tail 500 -f {}", quote(id)));
        cx.emit(ContainersEvent::Terminal(command));
    }

    fn shell(&self, id: &str, cx: &mut Context<Self>) {
        let inside = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";
        let command = self.command(&format!("exec -it {} sh -c {}", quote(id), quote(inside)));
        cx.emit(ContainersEvent::Terminal(command));
    }

    fn render_container(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme();
        let (fg, muted, green, red) = (t.foreground, t.muted_foreground, t.green, t.red);
        let c = self.containers.get(*self.shown.get(row)?)?;
        let busy = self.busy.contains(&c.id);
        let running = c.running();
        let (cpu, memory) = match self.usage.get(&c.name) {
            Some((cpu, memory)) if running => (cpu.clone(), memory.clone()),
            _ => Default::default(),
        };
        let cell = |w: f32| div().flex_none().w(px(w)).truncate();
        // (Weak: the last right-click menu outlives the view, and would keep
        // its SSH connection open after Disconnect.)
        let this = cx.weak_entity();
        let menu = {
            let (id, name) = (c.id.clone(), c.name.clone());
            move |menu: PopupMenu| {
                let act = |label: &'static str, verb: &'static str| {
                    let (this, id) = (this.clone(), id.clone());
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let arguments = format!("{verb} {}", quote(&id));
                        let _ = this.update(cx, |view, cx| view.act(id.clone(), arguments, cx));
                    })
                };
                let (logs, logs_id) = (this.clone(), id.clone());
                let menu =
                    menu.item(PopupMenuItem::new("Follow Logs").on_click(move |_, _, cx| {
                        let _ = logs.update(cx, |view, cx| view.logs(&logs_id, cx));
                    }));
                let menu = if running {
                    let (shell, shell_id) = (this.clone(), id.clone());
                    menu.item(
                        PopupMenuItem::new("Open a Shell").on_click(move |_, _, cx| {
                            let _ = shell.update(cx, |view, cx| view.shell(&shell_id, cx));
                        }),
                    )
                    .item(PopupMenuItem::separator())
                    .item(act("Restart", "restart"))
                    .item(act("Stop", "stop"))
                } else {
                    menu.item(PopupMenuItem::separator())
                        .item(act("Start", "start"))
                };
                let (remove, id, name) = (this.clone(), id.clone(), name.clone());
                menu.item(PopupMenuItem::separator()).item(
                    PopupMenuItem::new("Remove…").disabled(running).on_click(
                        move |_, window, cx| {
                            let _ = remove.update(cx, |view, cx| {
                                view.act_asking(
                                    id.clone(),
                                    format!("rm {}", quote(&id)),
                                    format!("Remove the container “{name}”?"),
                                    "What it wrote outside its volumes is lost. \
                                     Its image and volumes stay.",
                                    window,
                                    cx,
                                )
                            });
                        },
                    ),
                )
            }
        };
        let more = menu.clone();
        Some(
            div()
                .id(("container-row", row))
                .w_full()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .text_size(zrem(12.))
                .text_color(fg)
                .when(busy, |d| d.opacity(0.5))
                .hover(|d| d.bg(fg.opacity(0.04)))
                .child(
                    div()
                        .flex_none()
                        .size(px(8.))
                        .rounded_full()
                        .bg(if c.unhealthy() {
                            red
                        } else if running {
                            green
                        } else {
                            muted.opacity(0.4)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.))
                        .truncate()
                        .child(c.name.clone()),
                )
                .child(cell(110.).text_color(muted).child(c.project.clone()))
                .child(cell(180.).text_color(muted).child(c.image.clone()))
                .child(cell(170.).text_color(muted).child(c.status.clone()))
                .child(cell(60.).text_right().child(cpu))
                .child(cell(80.).text_right().child(memory))
                .child(cell(150.).text_color(muted).child(c.ports.clone()))
                .child(
                    icon_button_dense(("container-more", row), IconName::Ellipsis, "Actions")
                        .disabled(busy)
                        .dropdown_menu(move |m, _, _| more(m)),
                )
                .context_menu(move |m, _, _| menu(m))
                .into_any_element(),
        )
    }

    fn render_image(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let image = self.images.as_ref()?.get(*self.shown.get(row)?)?;
        let busy = self.busy.contains(&image.id);
        let cell = |w: f32| div().flex_none().w(px(w)).truncate();
        let (id, name, reference) = (
            image.id.clone(),
            image.name.clone(),
            image.reference().to_string(),
        );
        Some(
            div()
                .id(("image-row", row))
                .w_full()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .text_size(zrem(12.))
                .text_color(fg)
                .when(busy, |d| d.opacity(0.5))
                .hover(|d| d.bg(fg.opacity(0.04)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(image.name.clone()),
                )
                .child(cell(120.).text_color(muted).child(image.id.clone()))
                .child(cell(80.).text_right().child(image.size.clone()))
                .child(cell(130.).text_color(muted).child(image.created.clone()))
                .child(
                    icon_button_dense(("image-remove", row), IconName::Trash, "Remove…")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.act_asking(
                                id.clone(),
                                format!("rmi {}", quote(&reference)),
                                format!("Remove the image “{name}”?"),
                                "It is downloaded or built again when it is next needed. \
                                 An image a container uses stays.",
                                window,
                                cx,
                            )
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_heading(&self, cx: &App) -> Div {
        let row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(26.));
        let column = |label: &'static str, w: f32| caption(label, cx).flex_none().w(px(w));
        match self.page {
            Page::Containers => row
                .child(div().flex_none().w(px(8.)))
                .child(caption("Name", cx).flex_1().min_w(px(120.)))
                .child(column("Project", 110.))
                .child(column("Image", 180.))
                .child(column("Status", 170.))
                .child(column("CPU", 60.).justify_end())
                .child(column("Memory", 80.).justify_end())
                .child(column("Ports", 150.)),
            Page::Images => row
                .child(caption("Image", cx).flex_1())
                .child(column("ID", 120.))
                .child(column("Size", 80.).justify_end())
                .child(column("Created", 130.)),
        }
        .child(div().flex_none().w(px(17.)))
    }
}

impl Render for ContainersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.live.drawn() {
            self.start(cx);
        }
        let t = cx.theme();
        let (muted, border, red, background) = (t.muted_foreground, t.border, t.red, t.background);
        let root = div()
            .id("containers-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .font_family(crate::settings::ui_font());
        if let Some(problem) = &self.problem {
            return root.child(super::stopped(
                "containers-again",
                problem.clone(),
                cx.listener(|this, _, _, cx| {
                    this.start(cx);
                    cx.notify();
                }),
                cx,
            ));
        }
        if !self.listed {
            return root.child(crate::theme::empty_state("Looking for containers…", cx));
        }
        let (page, count) = (self.page, self.shown.len());
        let list = uniform_list(
            "container-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| match page {
                        Page::Containers => this.render_container(row, cx),
                        Page::Images => this.render_image(row, cx),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        let filtered = !self.filter.read(cx).value().trim().is_empty();
        let empty = match page {
            _ if filtered => "Nothing matches",
            Page::Containers => "No containers on this server",
            Page::Images if self.images.is_none() => "Reading the images…",
            Page::Images => "No images on this server",
        };
        let running = self.containers.iter().filter(|c| c.running()).count();
        let summary = match page {
            Page::Containers => format!("{running} of {} running", self.containers.len()),
            Page::Images => match self.images.as_ref().map_or(0, Vec::len) {
                1 => "1 image".to_string(),
                n => format!("{n} images"),
            },
        };
        root.child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .child(
                    segmented(cx)
                        .child(
                            segment(
                                "containers-list",
                                "Containers",
                                page == Page::Containers,
                                cx,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show(Page::Containers, cx)),
                            ),
                        )
                        .child(
                            segment("containers-images", "Images", page == Page::Images, cx)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.show(Page::Images, cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .w(px(220.))
                        .child(crate::ui::search_input_dense(&self.filter, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .text_color(if self.notice.is_some() { red } else { muted })
                        .child(self.notice.clone().unwrap_or(summary)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(muted)
                        .child(self.engine.replace("sudo -n ", "sudo ")),
                ),
        )
        .child(self.render_heading(cx).border_y_1().border_color(border))
        .child(div().flex_1().min_h_0().map(|d| {
            if count == 0 {
                d.child(crate::theme::empty_state(empty, cx))
            } else {
                d.child(list)
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Container, Image, short_ports};

    #[test]
    fn reads_containers() {
        let c = Container::read(
            "ab12|web|nginx:1|Up 3 hours (healthy)|0.0.0.0:80->80/tcp, [::]:80->80/tcp|shop",
        )
        .unwrap();
        assert!(c.running() && !c.unhealthy());
        assert_eq!((c.ports.as_str(), c.project.as_str()), ("80->80", "shop"));
        let c = Container::read("ab12|job|busybox|Exited (0) 2 days ago||").unwrap();
        assert!(!c.running() && c.ports.is_empty());
        assert!(Container::read("").is_none());
        assert_eq!(
            short_ports("127.0.0.1:53->53/udp, 9000/tcp"),
            "127.0.0.1:53->53/udp, 9000"
        );
    }

    #[test]
    fn reads_images() {
        let i = Image::read("ab12|postgres|17|696MB|3 weeks ago").unwrap();
        assert_eq!(i.reference(), "postgres:17");
        let i = Image::read("ab12|<none>|<none>|1MB|now").unwrap();
        assert_eq!((i.name.as_str(), i.reference()), ("(untagged)", "ab12"));
    }
}
