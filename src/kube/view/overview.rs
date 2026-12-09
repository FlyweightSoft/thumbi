//! The cluster at a glance: its nodes (what they can give, and use, when
//! metrics-server is there), how the pods are doing, the pods that keep
//! restarting and the latest warnings. Clicking a pod or node opens it.

use super::*;
use crate::kube::browse::{self, KINDS, KindInfo, Overview};

impl ClusterView {
    pub(super) fn show_overview(&mut self, cx: &mut Context<Self>) {
        self.browser.show_overview = true;
        self.load_overview(cx);
        cx.notify();
    }

    pub(super) fn load_overview(&mut self, cx: &mut Context<Self>) {
        let client = self.cluster.client.clone();
        let namespace = self.namespace.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let ns = namespace.clone();
            let result =
                crate::db::run_db(async move { browse::overview(client, &ns).await }).await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if this.namespace == namespace {
                    this.browser.overview = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Find the custom resource kinds (quietly: without them the sidebar
    /// shows the built-in ones).
    pub(super) fn load_custom_kinds(&mut self, cx: &mut Context<Self>) {
        let client = self.cluster.client.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let found = crate::db::run_db(async move { browse::custom_kinds(client).await }).await;
            if let Ok(kinds) = found {
                let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                    this.browser.custom = kinds;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Open `name` (a pod or node) in its kind's table.
    fn open_from_overview(
        &mut self,
        kind: &str,
        namespace: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = KINDS.iter().copied().find(|k: &KindInfo| k.kind == kind) else {
            return;
        };
        self.pick_kind(kind, cx);
        self.select_row(namespace, name, cx);
        cx.notify();
    }

    pub(super) fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, green, yellow, hover) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            t.green,
            t.yellow,
            t.list_active,
        );
        let body = div()
            .id("kube-overview-body")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_5()
            .py_4()
            .flex()
            .flex_col()
            .gap_5()
            .text_sm();
        let o: &Overview = match &self.browser.overview {
            None => {
                return body
                    .child(div().text_color(muted).child("Reading the cluster…"))
                    .into_any_element();
            }
            Some(Err(e)) => {
                return body
                    .child(div().text_color(red).child(e.clone()))
                    .into_any_element();
            }
            Some(Ok(o)) => o,
        };
        let title = |text: String| {
            div()
                .text_caption()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(text)
        };
        // A bar: `used` of `total` (0..1), coloured by how full.
        let bar = |share: f32| {
            let color = if share >= 0.9 {
                red
            } else if share >= 0.75 {
                yellow
            } else {
                green
            };
            div().w(px(90.)).h(px(6.)).rounded(px(3.)).bg(border).child(
                div()
                    .h_full()
                    .rounded(px(3.))
                    .w(px(90. * share.clamp(0., 1.)))
                    .bg(color),
            )
        };
        let tile = |label: &'static str, n: usize, color: Hsla| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .px_4()
                .py_2()
                .min_w(px(110.))
                .rounded(crate::theme::RADIUS_SM)
                .border_1()
                .border_color(border)
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if n == 0 { muted } else { color })
                        .child(n.to_string()),
                )
                .child(div().text_caption().text_color(muted).child(label))
        };
        let scope = if self.namespace == ALL {
            "all namespaces".to_string()
        } else {
            format!("namespace '{}'", self.namespace)
        };

        // Pods.
        let pods = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title(format!("PODS IN {}", scope.to_uppercase())))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(tile("Running", o.running, green))
                    .child(tile("Pending", o.pending, yellow))
                    .child(tile("Failing", o.failing, red))
                    .child(tile("Completed", o.succeeded, muted)),
            );

        // Nodes.
        let mut nodes = div().flex().flex_col().gap_1().child(title(format!(
            "NODES ({}){}",
            o.nodes.len(),
            if o.metrics {
                ""
            } else {
                "  ·  CPU and memory in use need metrics-server"
            }
        )));
        if o.nodes.is_empty() {
            nodes = nodes.child(
                div()
                    .text_color(muted)
                    .child("This account can't list nodes."),
            );
        }
        for (ix, n) in o.nodes.iter().enumerate() {
            let state = if !n.ready {
                ("Not ready", red)
            } else if n.cordoned {
                ("Cordoned", yellow)
            } else {
                ("Ready", green)
            };
            let usage = |used: Option<f64>, of: f64, text: fn(f64) -> String| {
                let mut cell = div().w(px(210.)).flex().items_center().gap_2();
                match used {
                    Some(u) if of > 0. => {
                        cell = cell.child(bar((u / of) as f32)).child(
                            div().text_caption().text_color(muted).child(format!(
                                "{} of {}",
                                text(u),
                                text(of)
                            )),
                        );
                    }
                    _ => {
                        cell = cell.child(
                            div()
                                .text_caption()
                                .text_color(muted)
                                .child(format!("{} total", text(of))),
                        );
                    }
                }
                cell
            };
            let name = n.name.clone();
            nodes = nodes.child(
                div()
                    .id(("kube-ov-node", ix))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded(crate::theme::RADIUS_SM)
                    .hover(|d| d.bg(hover.opacity(0.5)))
                    .child(
                        div()
                            .w(px(220.))
                            .truncate()
                            .text_color(fg)
                            .child(n.name.clone()),
                    )
                    .child(div().w(px(80.)).text_color(state.1).child(state.0))
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .w(px(36.))
                            .child("CPU"),
                    )
                    .child(usage(n.used.map(|u| u.cpu), n.cpu, browse::cpu_text))
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .w(px(56.))
                            .child("Memory"),
                    )
                    .child(usage(
                        n.used.map(|u| u.memory),
                        n.memory,
                        browse::memory_text,
                    ))
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .child(if n.max_pods > 0 {
                                format!("{} of {} pods", n.pods, n.max_pods)
                            } else {
                                format!("{} pods", n.pods)
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_from_overview("Node", String::new(), name.clone(), cx)
                    })),
            );
        }

        // Restarting pods.
        let mut restarting = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(title("PODS THAT KEEP RESTARTING".into()));
        if o.restarting.is_empty() {
            restarting = restarting.child(div().text_color(muted).child("None."));
        }
        for (ix, r) in o.restarting.iter().enumerate() {
            let (ns, name) = (r.namespace.clone(), r.name.clone());
            restarting = restarting.child(
                div()
                    .id(("kube-ov-restart", ix))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_0p5()
                    .rounded(crate::theme::RADIUS_SM)
                    .hover(|d| d.bg(hover.opacity(0.5)))
                    .child(
                        div()
                            .w(px(60.))
                            .text_color(if r.restarts >= 10 { red } else { yellow })
                            .child(format!("{}×", r.restarts)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(fg)
                            .child(format!("{}/{}", r.namespace, r.name)),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .child(r.reason.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_from_overview("Pod", ns.clone(), name.clone(), cx)
                    })),
            );
        }

        // Warnings.
        let mut warnings = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(title("LATEST WARNINGS".into()));
        if o.warnings.is_empty() {
            warnings = warnings.child(div().text_color(muted).child("None."));
        }
        for w in &o.warnings {
            warnings = warnings.child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_2()
                    .py_0p5()
                    .child(
                        div()
                            .w(px(40.))
                            .flex_none()
                            .text_caption()
                            .text_color(muted)
                            .child(w.age.clone()),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .flex_none()
                            .truncate()
                            .text_color(yellow)
                            .child(if w.count > 1 {
                                format!("{} ×{}", w.reason, w.count)
                            } else {
                                w.reason.clone()
                            }),
                    )
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .truncate()
                            .text_color(fg)
                            .child(w.object.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_caption()
                            .text_color(muted)
                            .child(w.message.clone()),
                    ),
            );
        }

        body.child(pods)
            .child(nodes)
            .child(restarting)
            .child(warnings)
            .into_any_element()
    }
}
