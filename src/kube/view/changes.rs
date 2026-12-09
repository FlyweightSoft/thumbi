//! Changing a resource from the detail pane: editing its YAML (with a diff
//! the server has checked), its rollout (history, rolling back, pausing),
//! a node (cordon, drain), its labels and annotations. Every change is
//! asked about first; a read-only connection makes none.

use gpui_kit::component::input::{Editor, EditorState};
use serde_json::Value;

use super::dock::Action;
use super::*;
use crate::kube::browse::{Details, KindInfo, Tone};
use crate::kube::change::{self, Change, DiffLine, DrainPlan, MetaField, Preview, Rollout};

/// A change made from the detail pane.
pub(super) enum ChangeAction {
    SaveEdit {
        kind: KindInfo,
        namespace: String,
        name: String,
        object: Value,
        /// The live object the edit was reviewed against.
        reviewed: String,
    },
    Undo {
        kind: KindInfo,
        namespace: String,
        name: String,
        revision: i64,
    },
    Pause {
        kind: KindInfo,
        namespace: String,
        name: String,
        paused: bool,
    },
    Cordon {
        node: String,
        on: bool,
    },
    Drain {
        plan: DrainPlan,
    },
    Meta {
        kind: KindInfo,
        namespace: String,
        name: String,
        field: MetaField,
        key: String,
        value: Option<String>,
    },
    /// Delete one object (of a kind the command language doesn't name).
    Delete {
        kind: KindInfo,
        namespace: String,
        name: String,
    },
}

impl ChangeAction {
    /// The namespace it touches ("" for a cluster-wide change).
    pub fn namespace(&self) -> String {
        match self {
            ChangeAction::SaveEdit {
                kind, namespace, ..
            }
            | ChangeAction::Meta {
                kind, namespace, ..
            }
            | ChangeAction::Delete {
                kind, namespace, ..
            } if kind.namespaced => namespace.clone(),
            ChangeAction::Undo { namespace, .. } | ChangeAction::Pause { namespace, .. } => {
                namespace.clone()
            }
            _ => String::new(),
        }
    }

    /// The line the confirmation shows.
    pub fn summary(&self) -> String {
        let place = |kind: &KindInfo, namespace: &str| {
            if kind.namespaced {
                format!(" in namespace '{namespace}'")
            } else {
                String::new()
            }
        };
        match self {
            ChangeAction::SaveEdit {
                kind,
                namespace,
                name,
                ..
            } => format!(
                "SAVE YOUR EDIT of {} '{name}'{}",
                kind.kind,
                place(kind, namespace)
            ),
            ChangeAction::Undo {
                kind,
                namespace,
                name,
                revision,
            } => format!(
                "ROLL BACK {} '{name}' to revision {revision}{}",
                kind.kind,
                place(kind, namespace)
            ),
            ChangeAction::Pause {
                kind,
                namespace,
                name,
                paused,
            } => format!(
                "{} THE ROLLOUT of {} '{name}'{}",
                if *paused { "PAUSE" } else { "RESUME" },
                kind.kind,
                place(kind, namespace)
            ),
            ChangeAction::Delete {
                kind,
                namespace,
                name,
            } => format!("DELETE {} '{name}'{}", kind.kind, place(kind, namespace)),
            ChangeAction::Cordon { node, on } => {
                if *on {
                    format!("CORDON node '{node}': no new pods will be scheduled there")
                } else {
                    format!("UNCORDON node '{node}': pods can be scheduled there again")
                }
            }
            ChangeAction::Drain { plan } => {
                let mut text = format!(
                    "DRAIN node '{}': cordon it and evict {} pods",
                    plan.node,
                    plan.evicted().count()
                );
                if !plan.lost.is_empty() {
                    text.push_str(&format!(
                        " ({} with no controller are deleted for good)",
                        plan.lost.len()
                    ));
                }
                text
            }
            ChangeAction::Meta {
                kind,
                namespace,
                name,
                field,
                key,
                value,
            } => match value {
                Some(v) => format!(
                    "SET {} {key}={v} on {} '{name}'{}",
                    field.singular(),
                    kind.kind,
                    place(kind, namespace)
                ),
                None => format!(
                    "REMOVE {} {key} from {} '{name}'{}",
                    field.singular(),
                    kind.kind,
                    place(kind, namespace)
                ),
            },
        }
    }
}

/// A drain being planned or run.
pub(super) struct Drain {
    pub plan: Option<Result<DrainPlan, String>>,
    pub log: Vec<String>,
    pub running: bool,
}

#[derive(Default)]
pub(super) struct EditState {
    /// The resource being edited (kind, namespace, name).
    pub target: Option<(KindInfo, String, String)>,
    pub editor: Option<Entity<EditorState>>,
    /// What the server says the edit changes.
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub busy: bool,
    pub rollout: Option<Result<Rollout, String>>,
    pub drain: Option<Drain>,
    /// Adding a label or annotation, in `meta_input`.
    pub meta_add: Option<MetaField>,
    pub meta_input: Option<Entity<InputState>>,
}

fn rollout_kind(kind: &KindInfo) -> bool {
    matches!(kind.kind, "Deployment" | "StatefulSet" | "DaemonSet")
}

impl ClusterView {
    pub(super) fn ensure_change_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.meta_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("key=value"));
        self._subscriptions.push(cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.add_meta(cx);
                }
            },
        ));
        self.edit.meta_input = Some(input);
    }

    /// Forget an edit, rollout or drain of another selection.
    pub(super) fn reset_edit(&mut self) {
        let input = self.edit.meta_input.take();
        self.edit = EditState {
            meta_input: input,
            ..Default::default()
        };
    }

    pub(super) fn has_rollout_tab(&self) -> bool {
        rollout_kind(&self.browser.kind)
    }

    fn selection(&self) -> Option<(KindInfo, String, String)> {
        let (ns, name) = self.browser.selected.clone()?;
        Some((self.browser.kind, ns, name))
    }

    fn editing_here(&self) -> bool {
        self.edit.editor.is_some() && self.edit.target == self.selection()
    }

    /// Ask before `change` (none on a read-only connection).
    pub(super) fn ask_change(&mut self, change: ChangeAction, cx: &mut Context<Self>) {
        self.ask_action(Action::Change(change), cx);
    }

    // ---- editing ----

    pub(super) fn start_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, ns, name)) = self.selection() else {
            return;
        };
        if self.read_only() {
            return;
        }
        self.edit.busy = true;
        self.edit.error = None;
        cx.notify();
        let client = self.cluster.client.clone();
        let (n, nm) = (ns.clone(), name.clone());
        cx.spawn_in(window, async move |weak, cx| {
            let text = crate::db::run_db(async move {
                let object = kind
                    .api(client, if kind.namespaced { &n } else { "*" })
                    .get(&nm)
                    .await
                    .map_err(|e| e.to_string())?;
                let object = serde_json::to_value(object).map_err(|e| e.to_string())?;
                Ok(change::for_editing(&object))
            })
            .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.edit.busy = false;
                match text {
                    Ok(text) => {
                        let editor = cx.new(|cx| {
                            EditorState::new(window, cx)
                                .language("yaml")
                                .line_number(true)
                                .soft_wrap(false)
                        });
                        editor.update(cx, |s, cx| {
                            s.set_value(text, window, cx);
                            s.focus(window, cx);
                        });
                        this.edit.editor = Some(editor);
                        this.edit.target = Some((kind, ns, name));
                        this.edit.preview = None;
                        this.browser.tab = super::browser::Tab::Yaml;
                    }
                    Err(e) => this.edit.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn review_edit(&mut self, cx: &mut Context<Self>) {
        let (Some((kind, ns, name)), Some(editor)) =
            (self.edit.target.clone(), self.edit.editor.clone())
        else {
            return;
        };
        let text = editor.read(cx).value().to_string();
        self.edit.busy = true;
        self.edit.error = None;
        cx.notify();
        let client = self.cluster.client.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let preview = crate::db::run_db(async move {
                change::preview_edit(client, kind, &ns, &name, &text).await
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                this.edit.busy = false;
                match preview {
                    Ok(p) if p.diff.is_empty() => {
                        this.edit.error = Some("Nothing would change.".into())
                    }
                    Ok(p) => this.edit.preview = Some(p),
                    Err(e) => this.edit.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let (Some((kind, namespace, name)), Some(preview)) =
            (self.edit.target.clone(), self.edit.preview.as_ref())
        else {
            return;
        };
        let object = preview.object.clone();
        let reviewed = preview.live.clone();
        self.ask_change(
            ChangeAction::SaveEdit {
                kind,
                namespace,
                name,
                object,
                reviewed,
            },
            cx,
        );
    }

    // ---- rollouts ----

    pub(super) fn load_rollout(&mut self, cx: &mut Context<Self>) {
        let Some((kind, ns, name)) = self.selection() else {
            return;
        };
        if !rollout_kind(&kind) {
            return;
        }
        let client = self.cluster.client.clone();
        let key = (kind, ns.clone(), name.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let r =
                crate::db::run_db(async move { change::rollout(client, kind, &ns, &name).await })
                    .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if this.selection() == Some(key) {
                    this.edit.rollout = Some(r);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---- nodes ----

    fn plan_drain(&mut self, cx: &mut Context<Self>) {
        let Some((_, _, node)) = self.selection() else {
            return;
        };
        self.edit.drain = Some(Drain {
            plan: None,
            log: Vec::new(),
            running: false,
        });
        cx.notify();
        let client = self.cluster.client.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let plan =
                crate::db::run_db(async move { change::drain_plan(client, &node).await }).await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if let Some(d) = this.edit.drain.as_mut() {
                    d.plan = Some(plan);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- labels and annotations ----

    fn add_meta(&mut self, cx: &mut Context<Self>) {
        let (Some(field), Some((kind, namespace, name))) = (self.edit.meta_add, self.selection())
        else {
            return;
        };
        let typed = self
            .edit
            .meta_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        match change::parse_pair(&typed) {
            Ok((key, value)) => {
                self.edit.meta_add = None;
                self.ask_change(
                    ChangeAction::Meta {
                        kind,
                        namespace,
                        name,
                        field,
                        key,
                        value: Some(value),
                    },
                    cx,
                );
            }
            Err(e) => {
                self.browser.note = Some((false, e));
                cx.notify();
            }
        }
    }

    fn remove_meta(&mut self, field: MetaField, key: String, cx: &mut Context<Self>) {
        let Some((kind, namespace, name)) = self.selection() else {
            return;
        };
        self.ask_change(
            ChangeAction::Meta {
                kind,
                namespace,
                name,
                field,
                key,
                value: None,
            },
            cx,
        );
    }

    // ---- running a confirmed change ----

    pub(super) fn run_change(&mut self, change: ChangeAction, cx: &mut Context<Self>) {
        let client = self.cluster.client.clone();
        if let ChangeAction::Drain { plan } = change {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            if let Some(d) = self.edit.drain.as_mut() {
                d.running = true;
                d.log.clear();
            }
            cx.notify();
            cx.spawn(async move |weak, cx: &mut AsyncApp| {
                while let Some(line) = rx.recv().await {
                    let alive = weak.update(cx, |this: &mut ClusterView, cx| {
                        if let Some(d) = this.edit.drain.as_mut() {
                            d.log.push(line);
                        }
                        cx.notify();
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            })
            .detach();
            cx.spawn(async move |weak, cx: &mut AsyncApp| {
                let done =
                    crate::db::run_db(async move { change::drain(client, plan, tx).await }).await;
                let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                    if let Some(d) = this.edit.drain.as_mut() {
                        d.running = false;
                    }
                    this.change_done(done, cx);
                });
            })
            .detach();
            return;
        }
        let saving = matches!(change, ChangeAction::SaveEdit { .. });
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = crate::db::run_db(async move {
                match change {
                    ChangeAction::SaveEdit {
                        kind,
                        namespace,
                        name,
                        object,
                        reviewed,
                    } => {
                        change::save_edit(client, kind, &namespace, &name, object, &reviewed).await
                    }
                    ChangeAction::Undo {
                        kind,
                        namespace,
                        name,
                        revision,
                    } => change::undo(client, kind, &namespace, &name, revision).await,
                    ChangeAction::Pause {
                        kind,
                        namespace,
                        name,
                        paused,
                    } => change::set_paused(client, kind, &namespace, &name, paused).await,
                    ChangeAction::Cordon { node, on } => change::cordon(client, &node, on).await,
                    ChangeAction::Meta {
                        kind,
                        namespace,
                        name,
                        field,
                        key,
                        value,
                    } => {
                        change::set_meta(client, kind, &namespace, &name, field, &key, value).await
                    }
                    ChangeAction::Delete {
                        kind,
                        namespace,
                        name,
                    } => change::delete(client, kind, &namespace, &name).await,
                    ChangeAction::Drain { .. } => unreachable!("run above"),
                }
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if saving && done.is_ok() {
                    this.edit.editor = None;
                    this.edit.preview = None;
                    this.edit.target = None;
                } else if saving && let Err(e) = &done {
                    this.edit.error = Some(e.clone());
                }
                this.change_done(done, cx);
            });
        })
        .detach();
    }

    fn change_done(&mut self, done: Result<String, String>, cx: &mut Context<Self>) {
        self.browser.note = Some(match done {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        });
        self.load_table(false, cx);
        self.load_details(false, cx);
        self.load_rollout(cx);
        cx.notify();
    }

    // ---- drawing ----

    /// The edit in progress for the selection: the editor, or the diff.
    pub(super) fn render_edit(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.editing_here() {
            return None;
        }
        let editor = self.edit.editor.clone()?;
        let t = cx.theme();
        let (fg, muted, red, green, border) =
            (t.foreground, t.muted_foreground, t.red, t.green, t.border);
        let busy = self.edit.busy;
        let mut bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(border)
            .text_sm();
        let body: AnyElement = match &self.edit.preview {
            None => {
                bar = bar
                    .child(div().text_color(muted).child("Editing"))
                    .child(div().flex_1())
                    .child(
                        Button::new("kube-edit-cancel")
                            .xsmall()
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit.editor = None;
                                this.edit.target = None;
                                this.edit.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("kube-edit-review")
                            .xsmall()
                            .primary()
                            .label("Review Changes")
                            .loading(busy)
                            .tooltip("The server checks the edit and shows what would change; nothing is saved yet")
                            .on_click(cx.listener(|this, _, _, cx| this.review_edit(cx))),
                    );
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&editor).bordered(false).h_full())
                    .into_any_element()
            }
            Some(preview) => {
                let (added, removed) = preview.diff.iter().fold((0, 0), |(a, r), l| match l {
                    DiffLine::Line(Change::Added, _) => (a + 1, r),
                    DiffLine::Line(Change::Removed, _) => (a, r + 1),
                    _ => (a, r),
                });
                bar = bar
                    .child(div().text_color(green).child(format!("+{added}")))
                    .child(div().text_color(red).child(format!("−{removed}")))
                    .child(div().text_color(muted).child("checked by the server"))
                    .child(div().flex_1())
                    .child(
                        Button::new("kube-edit-back")
                            .xsmall()
                            .ghost()
                            .label("Back to Editing")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.edit.preview = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("kube-edit-save")
                            .xsmall()
                            .danger()
                            .label("Save…")
                            .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx))),
                    );
                let mut lines = div()
                    .id("kube-edit-diff")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py_1()
                    .font_family(crate::settings::editor_font())
                    .text_caption();
                for line in &preview.diff {
                    lines = lines.child(match line {
                        DiffLine::Gap(n) => div()
                            .px_3()
                            .text_color(muted)
                            .child(format!("⋯ {n} unchanged lines")),
                        DiffLine::Line(change, text) => {
                            let (mark, color, bg) = match change {
                                Change::Added => ("+", green, green.opacity(0.12)),
                                Change::Removed => ("−", red, red.opacity(0.12)),
                                Change::Same => (" ", fg, gpui::transparent_black()),
                            };
                            div()
                                .px_3()
                                .flex()
                                .gap_2()
                                .whitespace_nowrap()
                                .bg(bg)
                                .child(div().w(px(10.)).flex_none().text_color(color).child(mark))
                                .child(
                                    div()
                                        .text_color(if *change == Change::Same {
                                            muted
                                        } else {
                                            fg
                                        })
                                        .child(if text.is_empty() {
                                            " ".to_string()
                                        } else {
                                            text.clone()
                                        }),
                                )
                        }
                    });
                }
                lines.into_any_element()
            }
        };
        Some(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(bar)
                .children(self.edit.error.clone().map(|e| {
                    div()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .text_sm()
                        .text_color(red)
                        .child(e)
                }))
                .child(body)
                .into_any_element(),
        )
    }

    /// The YAML tab's Edit button (and why it can't, when it can't).
    pub(super) fn render_edit_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.read_only() || !self.browser.kind.editable() {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("kube-yaml-edit")
                        .xsmall()
                        .icon(Icon::new(IconName::Pencil).size(px(12.)))
                        .label("Edit")
                        .loading(self.edit.busy)
                        .tooltip("Edit this resource; you see a diff before anything is saved")
                        .on_click(cx.listener(|this, _, window, cx| this.start_edit(window, cx))),
                )
                .children(
                    self.edit
                        .error
                        .clone()
                        .map(|e| div().text_caption().text_color(cx.theme().red).child(e)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_rollout(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, red, green, yellow, border) = (
            t.foreground,
            t.muted_foreground,
            t.red,
            t.green,
            t.yellow,
            t.border,
        );
        let Some((kind, ns, name)) = self.selection() else {
            return div().into_any_element();
        };
        let r = match &self.edit.rollout {
            None => return div().text_color(muted).child("Reading…").into_any_element(),
            Some(Err(e)) => return div().text_color(red).child(e.clone()).into_any_element(),
            Some(Ok(r)) => r.clone(),
        };
        let tone = match r.tone {
            Tone::Good => green,
            Tone::Warn => yellow,
            Tone::Bad => red,
            _ => fg,
        };
        let read_only = self.read_only();
        let mut out = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().text_color(tone).child(r.status.clone()))
                .when(kind.kind == "Deployment" && !read_only, |d| {
                    let (ns, name, paused) = (ns.clone(), name.clone(), r.paused);
                    d.child(
                        Button::new("kube-rollout-pause")
                            .xsmall()
                            .label(if paused { "Resume" } else { "Pause" })
                            .tooltip(if paused {
                                "Let the rollout carry on"
                            } else {
                                "Hold the rollout where it is (to batch several edits, or to stop a bad one spreading)"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ask_change(
                                    ChangeAction::Pause {
                                        kind,
                                        namespace: ns.clone(),
                                        name: name.clone(),
                                        paused: !paused,
                                    },
                                    cx,
                                )
                            })),
                    )
                }),
        );
        out = out.child(
            div()
                .pt_3()
                .pb_0p5()
                .text_caption()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child("HISTORY"),
        );
        if r.revisions.is_empty() {
            out = out.child(
                div()
                    .text_color(muted)
                    .child("No earlier versions are kept."),
            );
        }
        for rev in &r.revisions {
            let number = rev.number;
            let (ns, name) = (ns.clone(), name.clone());
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .py_1()
                    .border_b_1()
                    .border_color(border.opacity(0.5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(format!("Revision {number}")),
                            )
                            .when(rev.current, |d| {
                                d.child(div().text_caption().text_color(green).child("running now"))
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(muted)
                                    .child(format!("{} ago", rev.age)),
                            )
                            .when(!rev.current && !read_only, |d| {
                                d.child(
                                    Button::new(("kube-undo", number as usize))
                                        .xsmall()
                                        .label("Roll Back to This…")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.ask_change(
                                                ChangeAction::Undo {
                                                    kind,
                                                    namespace: ns.clone(),
                                                    name: name.clone(),
                                                    revision: number,
                                                },
                                                cx,
                                            )
                                        })),
                                )
                            }),
                    )
                    .children(rev.images.iter().map(|i| {
                        div()
                            .text_caption()
                            .text_color(muted)
                            .truncate()
                            .child(i.clone())
                    }))
                    .when(!rev.cause.is_empty(), |d| {
                        d.child(div().text_caption().text_color(fg).child(rev.cause.clone()))
                    }),
            );
        }
        out.into_any_element()
    }

    /// A node's buttons and its drain (Summary tab).
    pub(super) fn render_node_actions(
        &self,
        d: &Details,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.browser.kind.kind != "Node" || self.read_only() {
            return None;
        }
        let t = cx.theme();
        let (fg, muted, red, yellow, border) =
            (t.foreground, t.muted_foreground, t.red, t.yellow, t.border);
        let (_, _, node) = self.selection()?;
        let cordoned = d
            .facts
            .first()
            .is_some_and(|f| f.value.contains("cordoned"));
        let running = self.edit.drain.as_ref().is_some_and(|d| d.running);
        let n = node.clone();
        let mut out = div().flex().flex_col().gap_1().pb_2().child(
            div()
                .flex()
                .gap_1()
                .child(
                    Button::new("kube-cordon")
                        .xsmall()
                        .label(if cordoned { "Uncordon…" } else { "Cordon…" })
                        .tooltip(if cordoned {
                            "Let new pods be scheduled on this node again"
                        } else {
                            "Stop new pods being scheduled here (running pods stay)"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.ask_change(
                                ChangeAction::Cordon {
                                    node: n.clone(),
                                    on: !cordoned,
                                },
                                cx,
                            )
                        })),
                )
                .child(
                    Button::new("kube-drain")
                        .xsmall()
                        .label("Drain…")
                        .disabled(running)
                        .tooltip("See which pods would move, then move them off this node")
                        .on_click(cx.listener(|this, _, _, cx| this.plan_drain(cx))),
                ),
        );
        let Some(drain) = &self.edit.drain else {
            return Some(out.into_any_element());
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .rounded(crate::theme::RADIUS_SM)
            .border_1()
            .border_color(border)
            .text_sm();
        match &drain.plan {
            None => {
                panel = panel.child(
                    div()
                        .text_color(muted)
                        .child("Looking at the pods on this node…"),
                )
            }
            Some(Err(e)) => panel = panel.child(div().text_color(red).child(e.clone())),
            Some(Ok(plan)) => {
                let group = |title: String, pods: Vec<String>, color: Hsla| {
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color)
                                .child(title),
                        )
                        .children(pods.into_iter().map(|p| {
                            div()
                                .pl_3()
                                .text_caption()
                                .text_color(muted)
                                .truncate()
                                .child(p)
                        }))
                };
                let names = |pods: &[change::PodRef]| {
                    pods.iter()
                        .map(|p| {
                            if p.owner.is_empty() {
                                format!("{}/{}", p.namespace, p.name)
                            } else {
                                format!("{}/{} ({})", p.namespace, p.name, p.owner)
                            }
                        })
                        .collect::<Vec<_>>()
                };
                if !plan.moved.is_empty() {
                    panel = panel.child(group(
                        format!("{} pods move to other nodes", plan.moved.len()),
                        names(&plan.moved),
                        fg,
                    ));
                }
                if !plan.local_data.is_empty() {
                    panel = panel.child(group(
                        format!("{} move, losing their emptyDir data", plan.local_data.len()),
                        names(&plan.local_data),
                        yellow,
                    ));
                }
                if !plan.lost.is_empty() {
                    panel = panel.child(group(
                        format!("{} have no controller: deleted for good", plan.lost.len()),
                        names(&plan.lost),
                        red,
                    ));
                }
                if !plan.skipped.is_empty() {
                    panel = panel.child(group(
                        format!(
                            "{} stay (DaemonSets, static or finished pods)",
                            plan.skipped.len()
                        ),
                        plan.skipped
                            .iter()
                            .map(|(p, why)| format!("{}/{} — {why}", p.namespace, p.name))
                            .collect(),
                        muted,
                    ));
                }
                let plan = plan.clone();
                panel = panel.child(
                    div()
                        .flex()
                        .gap_1()
                        .pt_1()
                        .child(
                            Button::new("kube-drain-cancel")
                                .xsmall()
                                .ghost()
                                .label("Close")
                                .disabled(running)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit.drain = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("kube-drain-go")
                                .xsmall()
                                .danger()
                                .label(format!("Drain ({} pods)…", plan.evicted().count()))
                                .loading(running)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ask_change(ChangeAction::Drain { plan: plan.clone() }, cx)
                                })),
                        ),
                );
            }
        }
        for line in drain.log.iter().rev().take(12).rev() {
            panel = panel.child(div().text_caption().text_color(muted).child(line.clone()));
        }
        out = out.child(panel);
        Some(out.into_any_element())
    }

    /// Labels and annotations, with remove and add (Summary tab).
    pub(super) fn render_meta(&self, d: &Details, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let read_only = self.read_only();
        let mut out = div().flex().flex_col();
        for (field, title, pairs) in [
            (MetaField::Labels, "LABELS", &d.labels),
            (MetaField::Annotations, "ANNOTATIONS", &d.annotations),
        ] {
            out = out.child(
                div()
                    .pt_3()
                    .pb_0p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_caption()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(title),
                    )
                    .when(!read_only, |row| {
                        row.child(
                            Button::new(SharedString::from(format!("kube-add-{title}")))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Plus).size(px(11.)))
                                .tooltip(format!("Add a {}", field.singular()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit.meta_add = Some(field);
                                    if let Some(i) = &this.edit.meta_input {
                                        i.update(cx, |s, cx| {
                                            s.set_value(String::new(), window, cx);
                                            s.focus(window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
            if self.edit.meta_add == Some(field)
                && let Some(input) = &self.edit.meta_input
            {
                out = out.child(
                    div()
                        .flex()
                        .gap_1()
                        .pb_1()
                        .child(div().flex_1().child(Input::new(input).small()))
                        .child(
                            Button::new(SharedString::from(format!("kube-add-go-{title}")))
                                .xsmall()
                                .primary()
                                .label("Add…")
                                .on_click(cx.listener(|this, _, _, cx| this.add_meta(cx))),
                        )
                        .child(
                            Button::new(SharedString::from(format!("kube-add-no-{title}")))
                                .xsmall()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit.meta_add = None;
                                    cx.notify();
                                })),
                        ),
                );
            }
            if pairs.is_empty() {
                out = out.child(div().text_caption().text_color(muted).child("None"));
                continue;
            }
            let labels = field == MetaField::Labels;
            let mut wrap = div()
                .flex()
                .gap_1()
                .when(labels, |d| d.flex_wrap())
                .when(!labels, |d| d.flex_col());
            for (ix, (k, v)) in pairs.iter().enumerate() {
                let key = k.clone();
                let text = if v.is_empty() {
                    k.clone()
                } else {
                    format!("{k}={v}")
                };
                wrap = wrap.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .pl_1p5()
                        .rounded(crate::theme::RADIUS_SM)
                        .bg(border.opacity(0.5))
                        .text_caption()
                        .text_color(fg)
                        .when(!labels, |d| d.max_w_full())
                        .child(div().min_w_0().truncate().child(text))
                        .when(!read_only, |d| {
                            d.child(
                                Button::new(SharedString::from(format!("kube-rm-{title}-{ix}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::new(IconName::Close).size(px(9.)))
                                    .tooltip(format!("Remove this {}", field.singular()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_meta(field, key.clone(), cx)
                                    })),
                            )
                        }),
                );
            }
            out = out.child(wrap);
        }
        out.into_any_element()
    }
}
