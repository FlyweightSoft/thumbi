//! The Monitor tab: how the server is doing right now (processor, memory,
//! network, disks), its processes and the ports it listens on.

use std::collections::VecDeque;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::*;

use super::live::{self, Live};
use super::vitals::{self, Reader, Sample, bytes};
use crate::ssh::Session;
use crate::ssh::exec::Followed;
use crate::theme::TextCaption as _;
use crate::ui::{caption, segment, segmented, zrem};

/// Samples the charts show.
const KEPT: usize = 90;
const ROW_H: f32 = 26.;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Processes,
    Ports,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Cpu,
    Memory,
    Name,
}

pub struct MonitorView {
    session: Arc<Session>,
    live: Live,
    reader: Reader,
    sample: Option<Sample>,
    /// Processor and memory in percent, then bytes in and out per second.
    history: [VecDeque<f32>; 4],
    page: Page,
    sort: Sort,
    filter: Entity<InputState>,
    /// The rows shown, as places in the sample's tasks or the ports.
    shown: Vec<usize>,
    /// Why the script stopped.
    problem: Option<String>,
    /// What went wrong with the last thing asked for.
    notice: Option<String>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl Focusable for MonitorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MonitorView {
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
            reader: Reader::default(),
            sample: None,
            history: Default::default(),
            page: Page::Processes,
            sort: Sort::Cpu,
            filter,
            shown: Vec::new(),
            problem: None,
            notice: None,
            focus: cx.focus_handle(),
            _subscription,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.reader = Reader::default();
        // (There is a hole where nobody looked.)
        self.history = Default::default();
        let task = live::start(
            self.session.clone(),
            vitals::script(),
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
                Followed::Line(line) => {
                    let Some(sample) = self.reader.line(&line) else {
                        continue;
                    };
                    if let Some(cpu) = sample.cpu {
                        let memory = share(sample.mem_used, sample.mem_total);
                        let now = [cpu, memory, sample.received as f32, sample.sent as f32];
                        for (kept, value) in self.history.iter_mut().zip(now) {
                            if kept.len() == KEPT {
                                kept.pop_front();
                            }
                            kept.push_back(value);
                        }
                    }
                    self.sample = Some(sample);
                    changed = true;
                }
                Followed::Ended(why) => {
                    self.problem = Some(if why.is_empty() {
                        "The monitor stopped.".to_string()
                    } else {
                        why
                    });
                    cx.notify();
                }
            }
        }
        if changed {
            self.arrange(cx);
            cx.notify();
        }
    }

    /// Work out which rows are shown, in which order. (When something
    /// changes, not each time it is drawn.)
    fn arrange(&mut self, cx: &App) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&filter);
        self.shown.clear();
        match self.page {
            Page::Processes => {
                let Some(sample) = &self.sample else { return };
                let tasks = &sample.tasks;
                self.shown.extend((0..tasks.len()).filter(|ix| {
                    let task = &tasks[*ix];
                    filter.is_empty()
                        || has(&task.name)
                        || task.pid.to_string() == filter
                        || (self.reader.commands.get(&task.pid))
                            .is_some_and(|(user, command)| has(user) || has(command))
                }));
                self.shown.sort_by(|a, b| {
                    let (a, b) = (&tasks[*a], &tasks[*b]);
                    match self.sort {
                        Sort::Cpu => b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)),
                        Sort::Memory => b.memory.cmp(&a.memory),
                        Sort::Name => a.name.cmp(&b.name),
                    }
                    .then(a.pid.cmp(&b.pid))
                });
            }
            Page::Ports => {
                let ports = &self.reader.ports;
                self.shown.extend((0..ports.len()).filter(|ix| {
                    let port = &ports[*ix];
                    filter.is_empty()
                        || has(&port.process)
                        || has(&port.address)
                        || port.port.to_string().contains(&filter)
                }));
                self.shown.sort_by_key(|ix| ports[*ix].port);
            }
        }
    }

    fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.arrange(cx);
        cx.notify();
    }

    fn sort_by(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.sort = sort;
        self.arrange(cx);
        cx.notify();
    }

    /// Ask a process to end, or with `force` end it at once.
    fn end(&mut self, pid: u32, name: &str, force: bool, w: &mut Window, cx: &mut Context<Self>) {
        let (message, detail, verb, signal) = if force {
            (
                format!("Force “{name}” ({pid}) to end?"),
                "It gets no chance to save its work.",
                "Force to End",
                "KILL",
            )
        } else {
            (
                format!("End “{name}” ({pid})?"),
                "It is asked to finish and close.",
                "End Process",
                "TERM",
            )
        };
        let answer =
            crate::dialog_keys::confirm(w, PromptLevel::Warning, &message, Some(detail), verb, cx);
        let session = self.session.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if !answer.await {
                return;
            }
            let command = format!("kill -{signal} {pid}");
            let done =
                crate::db::run_db(async move { crate::ssh::exec::run(&session, &command).await })
                    .await;
            let _ = weak.update(cx, |this, cx| {
                this.notice = done.err();
                cx.notify();
            });
        })
        .detach();
    }

    fn render_cards(&self, sample: &Sample, cx: &App) -> Div {
        let t = cx.theme();
        let (blue, green, orange) = (t.primary, t.green, t.yellow);
        let [cpu, memory, received, sent] = &self.history;
        let cores = match sample.cores {
            1 => "1 core".to_string(),
            n => format!("{n} cores"),
        };
        let [one, five, fifteen] = sample.load;
        let swap = match sample.swap_total {
            0 => "No swap".to_string(),
            total => format!(
                "Swap {} of {}",
                bytes(sample.swap_used as f64),
                bytes(total as f64)
            ),
        };
        let peak = (received.iter().chain(sent)).fold(1024f32, |a, b| a.max(*b));
        div()
            .flex_none()
            .flex()
            .gap_3()
            .child(card(
                "Processor",
                match sample.cpu {
                    Some(cpu) => format!("{cpu:.0}%"),
                    None => "…".to_string(),
                },
                format!("{cores} · load {one:.2}  {five:.2}  {fifteen:.2}"),
                chart(vec![(cpu.clone(), blue)], 100.),
                cx,
            ))
            .child(card(
                "Memory",
                format!("{:.0}%", share(sample.mem_used, sample.mem_total)),
                format!(
                    "{} of {} · {swap}",
                    bytes(sample.mem_used as f64),
                    bytes(sample.mem_total as f64)
                ),
                chart(vec![(memory.clone(), green)], 100.),
                cx,
            ))
            .child(card(
                "Network",
                format!("{}/s", bytes(sample.received + sample.sent)),
                format!(
                    "↓ {}/s · ↑ {}/s",
                    bytes(sample.received),
                    bytes(sample.sent)
                ),
                chart(vec![(received.clone(), blue), (sent.clone(), orange)], peak),
                cx,
            ))
    }

    fn render_disks(&self, sample: &Sample, cx: &App) -> Div {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let (blue, yellow, red) = (t.primary, t.yellow, t.red);
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap_x_6()
            .gap_y_2()
            .children(self.reader.disks.iter().map(|disk| {
                let used = share(disk.used, disk.total);
                let color = match used {
                    u if u >= 95. => red,
                    u if u >= 85. => yellow,
                    _ => blue,
                };
                div()
                    .w(px(230.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_caption()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(fg)
                                    .child(disk.mount.clone()),
                            )
                            .child(div().flex_none().text_color(muted).child(format!(
                                "{} of {}",
                                bytes(disk.used as f64),
                                bytes(disk.total as f64)
                            ))),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded_full()
                            .bg(fg.opacity(0.08))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .w(relative(used / 100.))
                                    .bg(color),
                            ),
                    )
            }))
            .child(
                div()
                    .self_end()
                    .text_caption()
                    .text_color(muted)
                    .child(format!(
                        "Disks: read {}/s · write {}/s",
                        bytes(sample.read),
                        bytes(sample.written)
                    )),
            )
    }

    fn render_heading(&self, cx: &mut Context<Self>) -> Div {
        let row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(ROW_H));
        match self.page {
            Page::Processes => {
                let fg = cx.theme().foreground;
                let sort = self.sort;
                let column = |label: &'static str, by: Sort| {
                    caption(label, cx)
                        .id(label)
                        .cursor_pointer()
                        .when(sort == by, |d| d.text_color(fg))
                        .on_click(cx.listener(move |this, _, _, cx| this.sort_by(by, cx)))
                };
                let (name, cpu, memory) = (
                    column("Name", Sort::Name).w(px(160.)),
                    column("CPU", Sort::Cpu).w(px(60.)).justify_end(),
                    column("Memory", Sort::Memory).w(px(80.)).justify_end(),
                );
                row.child(caption("PID", cx).w(px(64.)))
                    .child(name)
                    .child(cpu)
                    .child(memory)
                    .child(caption("User", cx).w(px(90.)))
                    .child(caption("Command", cx).flex_1())
            }
            Page::Ports => row
                .child(caption("Port", cx).w(px(64.)))
                .child(caption("Protocol", cx).w(px(80.)))
                .child(caption("Listens on", cx).w(px(220.)))
                .child(caption("Process", cx).flex_1()),
        }
    }

    fn render_row(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let ix = *self.shown.get(row)?;
        let cell = |w: f32| div().flex_none().w(px(w)).truncate();
        let base = div()
            .id(("monitor-row", row))
            .w_full()
            .h(px(ROW_H))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .text_size(zrem(12.))
            .text_color(fg)
            .hover(|d| d.bg(fg.opacity(0.04)));
        let (pid, name, line) = match self.page {
            Page::Processes => {
                let task = self.sample.as_ref()?.tasks.get(ix)?;
                let (user, command) = match self.reader.commands.get(&task.pid) {
                    Some((user, command)) => (user.clone(), command.clone()),
                    None => Default::default(),
                };
                let line = base
                    .child(cell(64.).text_color(muted).child(task.pid.to_string()))
                    .child(cell(160.).child(task.name.clone()))
                    .child(cell(60.).text_right().child(format!("{:.1}%", task.cpu)))
                    .child(cell(80.).text_right().child(bytes(task.memory as f64)))
                    .child(cell(90.).text_color(muted).child(user))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(muted)
                            .child(command),
                    );
                (Some(task.pid), task.name.clone(), line)
            }
            Page::Ports => {
                let port = self.reader.ports.get(ix)?;
                let who = match (&port.pid, port.process.as_str()) {
                    (_, "") => "Not visible to this user".to_string(),
                    (Some(pid), name) => format!("{name} ({pid})"),
                    (None, name) => name.to_string(),
                };
                let line = base
                    .child(cell(64.).child(port.port.to_string()))
                    .child(cell(80.).text_color(muted).child(port.protocol.clone()))
                    .child(cell(220.).child(port.address.clone()))
                    .child(div().flex_1().min_w_0().truncate().child(who));
                (port.pid, port.process.clone(), line)
            }
        };
        let Some(pid) = pid else {
            return Some(line.into_any_element());
        };
        // (Weak: the last right-click menu outlives the view, and would keep
        // its SSH connection open after Disconnect.)
        let this = cx.weak_entity();
        Some(
            line.context_menu(move |menu, _, _| {
                let item = |label: &'static str, force: bool| {
                    let (this, name) = (this.clone(), name.clone());
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |view, cx| view.end(pid, &name, force, window, cx));
                    })
                };
                menu.item(PopupMenuItem::new("Copy PID").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(pid.to_string()))
                }))
                .item(PopupMenuItem::separator())
                .item(item("End Process…", false))
                .item(item("Force to End…", true))
            })
            .into_any_element(),
        )
    }
}

fn share(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        return 0.;
    }
    (part as f64 / whole as f64 * 100.) as f32
}

fn card(
    title: &'static str,
    value: String,
    detail: String,
    chart: impl IntoElement,
    cx: &App,
) -> Div {
    let t = cx.theme();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded(crate::theme::RADIUS_LG)
        .border_1()
        .border_color(t.border)
        .child(caption(title, cx))
        .child(
            div()
                .text_size(zrem(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.foreground)
                .child(value),
        )
        .child(
            div()
                .truncate()
                .text_caption()
                .text_color(t.muted_foreground)
                .child(detail),
        )
        .child(div().h(px(44.)).w_full().child(chart))
}

/// Lines over the last [`KEPT`] samples, the newest at the right edge.
fn chart(lines: Vec<(VecDeque<f32>, Hsla)>, top: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let step = w / (KEPT - 1) as f32;
            for (values, color) in &lines {
                if values.len() < 2 {
                    continue;
                }
                let left = w - step * (values.len() - 1) as f32;
                let at = |ix: usize, value: f32| {
                    let y = h - 1. - (value / top).clamp(0., 1.) * (h - 2.);
                    bounds.origin + point(px(left + step * ix as f32), px(y))
                };
                let mut line = PathBuilder::stroke(px(1.5));
                let mut area = PathBuilder::fill();
                area.move_to(bounds.origin + point(px(left), px(h)));
                for (ix, value) in values.iter().enumerate() {
                    let p = at(ix, *value);
                    if ix == 0 {
                        line.move_to(p);
                    } else {
                        line.line_to(p);
                    }
                    area.line_to(p);
                }
                area.line_to(bounds.origin + point(px(w), px(h)));
                area.close();
                if let Ok(area) = area.build() {
                    window.paint_path(area, color.opacity(0.12));
                }
                if let Ok(line) = line.build() {
                    window.paint_path(line, *color);
                }
            }
        },
    )
    .size_full()
}

impl Render for MonitorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.live.drawn() {
            self.start(cx);
        }
        let t = cx.theme();
        let (muted, border, red, background) = (t.muted_foreground, t.border, t.red, t.background);
        let root = div()
            .id("monitor-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .font_family(crate::settings::ui_font());
        if let Some(problem) = &self.problem {
            return root.child(super::stopped(
                "monitor-again",
                problem.clone(),
                cx.listener(|this, _, _, cx| {
                    this.start(cx);
                    cx.notify();
                }),
                cx,
            ));
        }
        let Some(sample) = &self.sample else {
            return root.child(crate::theme::empty_state("Reading the server…", cx));
        };
        let host = &self.reader.host;
        let about = [
            host.name.clone(),
            host.os.clone(),
            host.kernel.clone(),
            format!("up {}", vitals::uptime(sample.uptime)),
        ];
        let about: Vec<String> = about.into_iter().filter(|s| !s.is_empty()).collect();
        let (page, count) = (self.page, self.shown.len());
        let list = uniform_list(
            "monitor-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| this.render_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        let empty = match page {
            Page::Processes => "No process matches",
            Page::Ports => "No listening ports to show",
        };
        root.child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_3()
                .p_3()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(muted)
                        .child(about.join(" · ")),
                )
                .child(self.render_cards(sample, cx))
                .child(self.render_disks(sample, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            segmented(cx)
                                .child(
                                    segment(
                                        "monitor-processes",
                                        "Processes",
                                        page == Page::Processes,
                                        cx,
                                    )
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.show(Page::Processes, cx)
                                        }),
                                    ),
                                )
                                .child(
                                    segment("monitor-ports", "Ports", page == Page::Ports, cx)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.show(Page::Ports, cx)
                                            }),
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
                                .child(
                                    self.notice
                                        .clone()
                                        .unwrap_or_else(|| format!("{count} shown")),
                                ),
                        ),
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
