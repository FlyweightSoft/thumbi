//! A followed log: one pod's container, or every pod of a workload
//! interleaved (each marked with its pod). Filter, timestamps, the
//! previous container's log, follow or hold still, copy and save.

use std::collections::VecDeque;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::*;
use kube::Client;

use crate::kube::stream::{self, LogMsg, LogSource, PodContainers, Stopper};
use crate::theme::TextCaption as _;

/// Lines kept (the oldest go first).
const KEEP: usize = 20_000;
const ROW_H: f32 = 18.;

struct Line {
    source: usize,
    time: String,
    text: String,
}

pub struct LogView {
    client: Client,
    namespace: String,
    /// `pod/web-1`, `deployment/web`.
    pub title: String,
    pods: Vec<PodContainers>,
    /// Which container (by name); a pod without it uses its own default.
    container: String,
    previous: bool,
    timestamps: bool,
    follow: bool,
    lines: VecDeque<Line>,
    /// Why each source stopped (None: still going).
    ended: Vec<Option<String>>,
    filter: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _stop: Option<Stopper>,
    _subscriptions: Vec<Subscription>,
}

impl LogView {
    pub fn new(
        client: Client,
        namespace: String,
        title: String,
        pods: Vec<PodContainers>,
        container: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter lines"));
        let sub = cx.subscribe(&filter, |_, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        });
        let container = container
            .or_else(|| pods.first().map(|p| p.default.clone()))
            .unwrap_or_default();
        let mut view = LogView {
            client,
            namespace,
            title,
            pods,
            container,
            previous: false,
            timestamps: false,
            follow: true,
            lines: VecDeque::new(),
            ended: Vec::new(),
            filter,
            scroll: UniformListScrollHandle::new(),
            _stop: None,
            _subscriptions: vec![sub],
        };
        view.restart(cx);
        view
    }

    /// (Re)start reading with the current choices.
    fn restart(&mut self, cx: &mut Context<Self>) {
        self.lines.clear();
        let sources: Vec<LogSource> = self
            .pods
            .iter()
            .map(|p| LogSource {
                pod: p.pod.clone(),
                container: if p.containers.contains(&self.container) {
                    self.container.clone()
                } else {
                    p.default.clone()
                },
            })
            .collect();
        self.ended = vec![None; sources.len()];
        let tail = if sources.len() > 1 { 200 } else { 1000 };
        let (mut rx, stop) = stream::follow_logs(
            self.client.clone(),
            self.namespace.clone(),
            sources,
            tail,
            self.previous,
        );
        self._stop = Some(stop);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < 2000
                    && let Ok(more) = rx.try_recv()
                {
                    batch.push(more);
                }
                let alive = weak.update(cx, |this: &mut LogView, cx| {
                    for msg in batch {
                        match msg {
                            LogMsg::Line { source, time, text } => {
                                if this.lines.len() >= KEEP {
                                    this.lines.pop_front();
                                }
                                this.lines.push_back(Line { source, time, text });
                            }
                            LogMsg::Ended { source, why } => {
                                if let Some(slot) = this.ended.get_mut(source) {
                                    *slot = Some(why.unwrap_or_default());
                                }
                            }
                        }
                    }
                    if this.follow && !this.lines.is_empty() {
                        let last = this.shown_in(cx).len().saturating_sub(1);
                        this.scroll.scroll_to_item(last, ScrollStrategy::Bottom);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).value().trim().to_lowercase()
    }

    /// Indexes of the lines the filter lets through.
    fn shown_in(&self, cx: &App) -> Vec<usize> {
        let filter = self.filter_text(cx);
        if filter.is_empty() {
            return (0..self.lines.len()).collect();
        }
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.text.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .collect()
    }

    fn line_text(&self, line: &Line) -> String {
        let mut out = String::new();
        if self.pods.len() > 1 {
            out.push_str(&format!("[{}] ", short_pod(&self.pods[line.source].pod)));
        }
        if self.timestamps && !line.time.is_empty() {
            out.push_str(&line.time);
            out.push(' ');
        }
        out.push_str(&line.text);
        out
    }

    fn all_text(&self, cx: &App) -> String {
        self.shown_in(cx)
            .into_iter()
            .map(|i| self.line_text(&self.lines[i]))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.all_text(cx);
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let name = format!("{}.log", self.title.replace(['/', ':'], "-"));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |_, _| {
            if let Ok(Ok(Some(path))) = rx.await {
                let _ = std::fs::write(path, text);
            }
        })
        .detach();
    }

    fn containers(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for p in &self.pods {
            for c in &p.containers {
                if !all.contains(c) {
                    all.push(c.clone());
                }
            }
        }
        all
    }
}

/// `web-7d4b9c-x2kq` → `x2kq` (the part that tells a workload's pods apart).
fn short_pod(pod: &str) -> &str {
    pod.rsplit('-').next().unwrap_or(pod)
}

/// A line's colour: errors red, warnings yellow.
fn line_tone(text: &str, cx: &App) -> Hsla {
    let t = cx.theme();
    let lower = text.to_ascii_lowercase();
    if lower.contains("error") || lower.contains("panic") || lower.contains("fatal") {
        t.red
    } else if lower.contains("warn") {
        t.yellow
    } else {
        t.foreground
    }
}

impl Render for LogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, accent) = (t.muted_foreground, t.border, t.primary);
        let shown = self.shown_in(cx);
        let count = shown.len();
        let containers = self.containers();
        let this = cx.entity();
        let toggle = |id: &'static str, label: &'static str, on: bool, tip: &'static str| {
            Button::new(id)
                .xsmall()
                .ghost()
                .label(label)
                .selected(on)
                .tooltip(tip)
        };
        let ended: Vec<String> = self
            .ended
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let why = e.as_ref()?;
                let who = if self.pods.len() > 1 {
                    format!("{}: ", short_pod(&self.pods[i].pod))
                } else {
                    String::new()
                };
                Some(if why.is_empty() {
                    format!("{who}log ended")
                } else {
                    format!("{who}{why}")
                })
            })
            .collect();
        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .w(px(200.))
                    .child(crate::ui::search_input_dense(&self.filter, cx)),
            )
            .when(containers.len() > 1, |d| {
                let current = self.container.clone();
                d.child(
                    Button::new("log-container")
                        .xsmall()
                        .ghost()
                        .label(format!("Container: {current}"))
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for c in containers.clone() {
                                let this = this.clone();
                                menu = menu.item(
                                    gpui_kit::component::menu::PopupMenuItem::new(c.clone())
                                        .checked(c == current)
                                        .on_click(move |_, _, cx| {
                                            this.update(cx, |v, cx| {
                                                v.container = c.clone();
                                                v.restart(cx);
                                            })
                                        }),
                                );
                            }
                            menu
                        }),
                )
            })
            .child(
                toggle(
                    "log-follow",
                    "Follow",
                    self.follow,
                    "Keep the newest line in view",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.follow = !this.follow;
                    cx.notify();
                })),
            )
            .child(
                toggle(
                    "log-times",
                    "Timestamps",
                    self.timestamps,
                    "Show when each line was written",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.timestamps = !this.timestamps;
                    cx.notify();
                })),
            )
            .child(
                toggle(
                    "log-previous",
                    "Previous",
                    self.previous,
                    "The log of the container before its last restart",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.previous = !this.previous;
                    this.restart(cx);
                })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_caption()
                    .text_color(muted)
                    .child(if count == self.lines.len() {
                        format!("{count} lines")
                    } else {
                        format!("{count} of {} lines", self.lines.len())
                    }),
            )
            .child(
                Button::new("log-copy")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Copy).size(px(12.)))
                    .tooltip("Copy the Lines Shown")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let text = this.all_text(cx);
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })),
            )
            .child(
                Button::new("log-save")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::ArrowDownToLine).size(px(12.)))
                    .tooltip("Save the Lines Shown…")
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                Button::new("log-clear")
                    .xsmall()
                    .ghost()
                    .label("Clear")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.lines.clear();
                        cx.notify();
                    })),
            );
        let multi = self.pods.len() > 1;
        let body = if self.lines.is_empty() {
            div()
                .flex_1()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child(if ended.is_empty() {
                    "Waiting for lines…".to_string()
                } else {
                    String::new()
                })
                .into_any_element()
        } else {
            uniform_list(
                "log-lines",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let shown = this.shown_in(cx);
                    range
                        .filter_map(|ix| {
                            let line = this.lines.get(*shown.get(ix)?)?;
                            let tone = line_tone(&line.text, cx);
                            let muted = cx.theme().muted_foreground;
                            Some(
                                div()
                                    .h(px(ROW_H))
                                    .px_2()
                                    .flex()
                                    .gap_2()
                                    .whitespace_nowrap()
                                    .when(multi, |d| {
                                        d.child(div().flex_none().text_color(accent).child(
                                            short_pod(&this.pods[line.source].pod).to_string(),
                                        ))
                                    })
                                    .when(this.timestamps && !line.time.is_empty(), |d| {
                                        d.child(
                                            div().flex_none().text_color(muted).child(
                                                line.time
                                                    .get(..23)
                                                    .unwrap_or(&line.time)
                                                    .replace('T', " "),
                                            ),
                                        )
                                    })
                                    .child(div().text_color(tone).child(line.text.clone()))
                                    .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .font_family(crate::settings::editor_font())
                    .text_xs()
                    .child(body),
            )
            .when(!ended.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .border_t_1()
                        .border_color(border)
                        .text_caption()
                        .text_color(muted)
                        .truncate()
                        .child(ended.join(" · ")),
                )
            })
    }
}
