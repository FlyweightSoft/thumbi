//! The resource browser: kinds in a sidebar (with how many there are), a
//! sortable, filterable table of the chosen kind that keeps itself up to
//! date, and a detail pane (summary, events, YAML) for the selected row.
//! Its actions (logs, scale, restart, delete) go through the same
//! confirmation as typed commands.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ResizableState, h_resizable, resizable_panel};

use super::changes::ChangeAction;
use super::*;
use crate::kube::browse::{self, Details, KINDS, KindInfo, Section, Table, Tone};

/// The sidebar's key for a kind's count.
fn count_key(kind: KindInfo) -> (&'static str, &'static str) {
    (kind.group, kind.plural)
}

/// How often the table (and the open details) are read again.
const REFRESH: Duration = Duration::from_secs(5);
const TABLE_ROW_H: f32 = 26.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Summary,
    Events,
    Yaml,
    Rollout,
}

pub(super) struct Browser {
    pub kind: KindInfo,
    pub table: Option<Result<Table, String>>,
    pub loading: bool,
    /// How many of each kind (by group and plural), for the sidebar.
    pub counts: HashMap<(&'static str, &'static str), usize>,
    /// The kinds the cluster's custom resource definitions add.
    pub custom: Vec<KindInfo>,
    /// The overview shows instead of a kind's table.
    pub show_overview: bool,
    pub overview: Option<Result<browse::Overview, String>>,
    /// Sort column (None: name) and direction.
    pub sort: (Option<usize>, bool),
    pub filter: Option<Entity<InputState>>,
    pub selector: Option<Entity<InputState>>,
    pub replicas: Option<Entity<InputState>>,
    /// The selected row: (namespace, name).
    pub selected: Option<(String, String)>,
    pub details: Option<Result<Details, String>>,
    pub tab: Tab,
    /// Secret keys whose values are shown.
    pub revealed: HashSet<String>,
    pub reveal_yaml: bool,
    /// Asking how many replicas: (namespace, name).
    pub scaling: Option<(String, String)>,
    /// What the last action did.
    pub note: Option<(bool, String)>,
    /// Bumped on each read, so a slow older answer is dropped.
    pub epoch: u64,
    pub split: Entity<ResizableState>,
    pub _refresh: Option<Task<()>>,
}

impl Browser {
    pub fn new(cx: &mut Context<ClusterView>) -> Self {
        Browser {
            kind: KINDS[0],
            table: None,
            loading: false,
            counts: HashMap::new(),
            custom: Vec::new(),
            show_overview: true,
            overview: None,
            sort: (None, true),
            filter: None,
            selector: None,
            replicas: None,
            selected: None,
            details: None,
            tab: Tab::Summary,
            revealed: HashSet::new(),
            reveal_yaml: false,
            scaling: None,
            note: None,
            epoch: 0,
            split: cx.new(|_| ResizableState::default()),
            _refresh: None,
        }
    }
}

impl ClusterView {
    pub(super) fn ensure_browser_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browser.filter.is_some() {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        self._subscriptions.push(cx.subscribe_in(
            &filter,
            window,
            |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            },
        ));
        let selector =
            cx.new(|cx| InputState::new(window, cx).placeholder("Labels: app=web,tier!=db"));
        self._subscriptions.push(cx.subscribe_in(
            &selector,
            window,
            |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.load_table(true, cx);
                }
            },
        ));
        let replicas = cx.new(|cx| InputState::new(window, cx).placeholder("Replicas"));
        self._subscriptions.push(cx.subscribe_in(
            &replicas,
            window,
            |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.scale_now(cx);
                }
            },
        ));
        self.browser.filter = Some(filter);
        self.browser.selector = Some(selector);
        self.browser.replicas = Some(replicas);
    }

    /// Start reading: the table now, the sidebar's counts, and again every
    /// few seconds while the browser shows.
    pub(super) fn start_browser(&mut self, cx: &mut Context<Self>) {
        self.load_table(true, cx);
        self.load_counts(cx);
        self.load_overview(cx);
        self.load_custom_kinds(cx);
        self.browser._refresh = Some(cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let alive = weak.update(cx, |this: &mut ClusterView, cx| {
                    if this.mode == Mode::Browse && this.browser.show_overview {
                        this.load_overview(cx);
                    } else if this.mode == Mode::Browse && !this.browser.loading {
                        this.load_table(false, cx);
                        this.load_details(false, cx);
                        if this.browser.tab == Tab::Rollout {
                            this.load_rollout(cx);
                        }
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
    }

    fn selector_text(&self, cx: &App) -> String {
        self.browser
            .selector
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Read the table of the chosen kind (`visible`: say it is loading).
    pub(super) fn load_table(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.browser.epoch += 1;
        let epoch = self.browser.epoch;
        self.browser.loading = true;
        if visible {
            cx.notify();
        }
        let client = self.cluster.client.clone();
        let kind = self.browser.kind;
        let namespace = self.namespace.clone();
        let selector = self.selector_text(cx);
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(async move {
                browse::list(client, kind, &namespace, &selector).await
            })
            .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if this.browser.epoch != epoch {
                    return;
                }
                this.browser.loading = false;
                if let Ok(table) = &result {
                    this.browser
                        .counts
                        .insert(count_key(kind), table.rows.len());
                }
                this.browser.table = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    /// How many of every kind there are (one after another, quietly).
    pub(super) fn load_counts(&mut self, cx: &mut Context<Self>) {
        let client = self.cluster.client.clone();
        let namespace = self.namespace.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            for kind in KINDS {
                let (c, ns) = (client.clone(), namespace.clone());
                let n = crate::db::run_db(async move { browse::count(c, kind, &ns).await }).await;
                let still = weak.update(cx, |this: &mut ClusterView, cx| {
                    if this.namespace != namespace {
                        return false;
                    }
                    match n {
                        Ok(n) => {
                            this.browser.counts.insert(count_key(kind), n);
                        }
                        Err(_) => {
                            this.browser.counts.remove(&count_key(kind));
                        }
                    }
                    cx.notify();
                    true
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// The namespace changed: everything is read again.
    pub(super) fn browser_namespace_changed(&mut self, cx: &mut Context<Self>) {
        self.browser.selected = None;
        self.browser.details = None;
        self.browser.counts.clear();
        self.browser.overview = None;
        self.load_table(true, cx);
        self.load_counts(cx);
        self.load_overview(cx);
    }

    pub(super) fn pick_kind(&mut self, kind: KindInfo, cx: &mut Context<Self>) {
        let was_overview = std::mem::take(&mut self.browser.show_overview);
        if self.browser.kind == kind {
            if was_overview {
                cx.notify();
            }
            return;
        }
        self.browser.kind = kind;
        self.browser.table = None;
        self.browser.sort = (None, true);
        self.browser.selected = None;
        self.browser.details = None;
        self.browser.scaling = None;
        if self.browser.tab == Tab::Rollout {
            self.browser.tab = Tab::Summary;
        }
        self.reset_edit();
        self.load_table(true, cx);
    }

    pub(super) fn select_row(&mut self, namespace: String, name: String, cx: &mut Context<Self>) {
        let same = self.browser.selected.as_ref() == Some(&(namespace.clone(), name.clone()));
        if same {
            return;
        }
        self.browser.selected = Some((namespace, name));
        self.browser.details = None;
        self.browser.revealed.clear();
        self.browser.reveal_yaml = false;
        self.reset_edit();
        self.load_details(true, cx);
        if self.browser.tab == Tab::Rollout {
            self.load_rollout(cx);
        }
    }

    pub(super) fn load_details(&mut self, visible: bool, cx: &mut Context<Self>) {
        let Some((namespace, name)) = self.browser.selected.clone() else {
            return;
        };
        if visible {
            cx.notify();
        }
        let client = self.cluster.client.clone();
        let kind = self.browser.kind;
        let key = (namespace.clone(), name.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result =
                crate::db::run_db(
                    async move { browse::read(client, kind, &namespace, &name).await },
                )
                .await;
            let _ = weak.update(cx, |this: &mut ClusterView, cx| {
                if this.browser.selected.as_ref() == Some(&key) && this.browser.kind == kind {
                    this.browser.details = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The rows shown: filtered and sorted.
    fn shown_rows(&self, cx: &App) -> Vec<browse::Row> {
        let Some(Ok(table)) = &self.browser.table else {
            return Vec::new();
        };
        let filter = self
            .browser
            .filter
            .as_ref()
            .map(|f| f.read(cx).value().to_string())
            .unwrap_or_default();
        let mut rows: Vec<browse::Row> = table
            .rows
            .iter()
            .filter(|r| browse::matches(r, &filter))
            .cloned()
            .collect();
        if self.browser.sort != (None, true) || self.browser.kind.kind != "Event" {
            browse::sort(&mut rows, self.browser.sort.0, self.browser.sort.1);
        }
        rows
    }

    fn toggle_sort(&mut self, col: Option<usize>, cx: &mut Context<Self>) {
        self.browser.sort = if self.browser.sort.0 == col {
            (col, !self.browser.sort.1)
        } else {
            (col, true)
        };
        cx.notify();
    }

    // ---- actions (asked about like typed commands) ----

    fn ask_in(&mut self, command: Command, namespace: String, cx: &mut Context<Self>) {
        let text = safety::summarize(&command, &namespace);
        self.ask(command, text, namespace, cx);
    }

    fn start_scale(
        &mut self,
        namespace: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browser.scaling = Some((namespace, name));
        if let Some(input) = &self.browser.replicas {
            input.update(cx, |s, cx| {
                s.set_value(String::new(), window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn scale_now(&mut self, cx: &mut Context<Self>) {
        let Some((namespace, name)) = self.browser.scaling.clone() else {
            return;
        };
        let typed = self
            .browser
            .replicas
            .as_ref()
            .map(|r| r.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let Ok(replicas) = typed.parse::<i32>() else {
            self.browser.note = Some((false, "Replicas is a whole number (0 or more).".into()));
            cx.notify();
            return;
        };
        if replicas < 0 {
            return;
        }
        self.browser.scaling = None;
        let Some(resource) = self.browser.kind.resource() else {
            return;
        };
        self.ask_in(
            Command::Scale {
                resource,
                name,
                replicas,
            },
            namespace,
            cx,
        );
    }

    fn row_menu(&self, row: &browse::Row, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let this = cx.entity();
        let kind = self.browser.kind;
        let (ns, name) = (row.namespace.clone(), row.name.clone());
        let mut menu = menu;
        // (A read-only connection is offered nothing that changes it.)
        let ro = self.read_only();
        let runs_pods =
            kind.kind == "Pod" || kind.scalable() || kind.restartable() || kind.kind == "Job";
        if runs_pods {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            let label = if kind.kind == "Pod" {
                "Logs"
            } else {
                "Logs (All Pods)"
            };
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                this.update(cx, |v, cx| {
                    v.open_logs(kind, ns.clone(), name.clone(), None, window, cx)
                })
            }));
        }
        if runs_pods && kind.kind != "Job" && !ro {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(PopupMenuItem::new("Shell").on_click(move |_, _, cx| {
                this.update(cx, |v, cx| {
                    v.open_shell(kind, ns.clone(), name.clone(), None, cx)
                })
            }));
        }
        if (runs_pods && kind.kind != "Job") || kind.kind == "Service" {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(
                PopupMenuItem::new("Port Forward…").on_click(move |_, window, cx| {
                    this.update(cx, |v, cx| {
                        v.ask_forward(kind, ns.clone(), name.clone(), window, cx)
                    })
                }),
            );
        }
        if kind.kind == "Pod" {
            let (this2, ns2, name2) = (this.clone(), ns.clone(), name.clone());
            let (this3, ns3, name3) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(PopupMenuItem::new("Copy From Container…").on_click(
                move |_, window, cx| {
                    this2.update(cx, |v, cx| {
                        v.ask_copy_out(ns2.clone(), name2.clone(), window, cx)
                    })
                },
            ));
            if !ro {
                menu = menu.item(PopupMenuItem::new("Copy Into Container…").on_click(
                    move |_, window, cx| {
                        this3.update(cx, |v, cx| {
                            v.ask_copy_in(ns3.clone(), name3.clone(), window, cx)
                        })
                    },
                ));
            }
        }
        if runs_pods || kind.kind == "Service" {
            menu = menu.separator();
        }
        if kind.editable() && !ro {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(
                PopupMenuItem::new("Edit YAML…").on_click(move |_, window, cx| {
                    this.update(cx, |v, cx| {
                        v.select_row(ns.clone(), name.clone(), cx);
                        v.start_edit(window, cx)
                    })
                }),
            );
        }
        if kind.scalable() && !ro {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(PopupMenuItem::new("Scale…").on_click(move |_, window, cx| {
                this.update(cx, |v, cx| {
                    v.start_scale(ns.clone(), name.clone(), window, cx)
                })
            }));
        }
        if kind.restartable() && !ro {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu.item(PopupMenuItem::new("Restart…").on_click(move |_, _, cx| {
                this.update(cx, |v, cx| {
                    if let Some(resource) = kind.resource() {
                        let command = Command::RolloutRestart {
                            resource,
                            name: name.clone(),
                        };
                        v.ask_in(command, ns.clone(), cx)
                    }
                })
            }));
        }
        menu = menu
            .separator()
            .item(PopupMenuItem::new("Copy Name").on_click({
                let name = name.clone();
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
            }));
        if kind.deletable() && !ro {
            let (this, ns, name) = (this.clone(), ns.clone(), name.clone());
            menu = menu
                .separator()
                .item(PopupMenuItem::new("Delete…").on_click(move |_, _, cx| {
                    this.update(cx, |v, cx| match kind.resource() {
                        Some(resource) => {
                            let command = Command::Delete {
                                resource,
                                name: name.clone(),
                            };
                            v.ask_in(command, ns.clone(), cx)
                        }
                        None => v.ask_change(
                            ChangeAction::Delete {
                                kind,
                                namespace: ns.clone(),
                                name: name.clone(),
                            },
                            cx,
                        ),
                    })
                }));
        }
        menu
    }

    // ---- drawing ----

    fn tone_color(tone: Tone, cx: &App) -> Hsla {
        let t = cx.theme();
        match tone {
            Tone::Plain => t.foreground,
            Tone::Muted => t.muted_foreground,
            Tone::Good => t.green,
            Tone::Warn => t.yellow,
            Tone::Bad => t.red,
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, selected_bg) =
            (t.foreground, t.muted_foreground, t.border, t.list_active);
        let mut side = div()
            .id("kube-kinds")
            .w(px(190.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .py_2()
            .border_r_1()
            .border_color(border)
            .flex()
            .flex_col();
        let overview_active = self.browser.show_overview;
        side = side.child(
            div()
                .id("kube-overview")
                .mx_1p5()
                .mb_1()
                .px_2()
                .h(px(26.))
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(crate::theme::RADIUS_SM)
                .text_sm()
                .text_color(fg)
                .when(overview_active, |d| {
                    d.bg(selected_bg).font_weight(FontWeight::MEDIUM)
                })
                .when(!overview_active, |d| {
                    d.hover(|d| d.bg(selected_bg.opacity(0.5)))
                })
                .child(Icon::new(IconName::LayoutDashboard).size(px(13.)))
                .child("Overview")
                .on_click(cx.listener(|this, _, _, cx| this.show_overview(cx))),
        );
        for section in Section::ALL {
            if section == Section::Custom && self.browser.custom.is_empty() {
                continue;
            }
            side = side.child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_0p5()
                    .text_caption()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(muted)
                    .child(section.label().to_uppercase()),
            );
            for (ix, kind) in KINDS
                .iter()
                .chain(&self.browser.custom)
                .enumerate()
                .filter(|(_, k)| k.section == section)
            {
                let kind = *kind;
                let active = self.browser.kind == kind && !self.browser.show_overview;
                let count = self.browser.counts.get(&count_key(kind)).copied();
                side =
                    side.child(
                        div()
                            .id(("kube-kind", ix))
                            .mx_1p5()
                            .px_2()
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .rounded(crate::theme::RADIUS_SM)
                            .text_sm()
                            .text_color(fg)
                            .when(active, |d| {
                                d.bg(selected_bg).font_weight(FontWeight::MEDIUM)
                            })
                            .when(!active, |d| d.hover(|d| d.bg(selected_bg.opacity(0.5))))
                            .child(div().flex_1().child(kind.label))
                            .children(count.map(|n| {
                                div().text_caption().text_color(muted).child(n.to_string())
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_kind(kind, cx))),
                    );
            }
        }
        side
    }

    /// Column widths for the shown rows (the name column takes the rest).
    fn column_widths(headers: &[&str], rows: &[browse::Row]) -> Vec<f32> {
        headers
            .iter()
            .enumerate()
            .map(|(c, h)| {
                let longest = rows
                    .iter()
                    .take(500)
                    .filter_map(|r| r.cells.get(c))
                    .map(|cell| cell.text.chars().count())
                    .max()
                    .unwrap_or(0)
                    .max(h.chars().count() + 2);
                let cap = if *h == "Message" { 520. } else { 260. };
                (longest as f32 * 7.2 + 20.).clamp(56., cap)
            })
            .collect()
    }

    fn render_table(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, selected_bg) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            t.list_active,
        );
        let headers: Vec<&'static str> = match &self.browser.table {
            Some(Ok(table)) => table.headers.clone(),
            _ => Vec::new(),
        };
        let rows = self.shown_rows(cx);
        let widths = Self::column_widths(&headers, &rows);
        let (sort_col, ascending) = self.browser.sort;
        let arrow = |col: Option<usize>| {
            if sort_col == col {
                if ascending { " ▲" } else { " ▼" }
            } else {
                ""
            }
        };
        let mut head = div()
            .flex_none()
            .h(px(26.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(border)
            .text_caption()
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .child(
                div()
                    .id("kube-col-name")
                    .flex_1()
                    .min_w(px(160.))
                    .cursor_pointer()
                    .child(format!("Name{}", arrow(None)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(None, cx))),
            );
        for (c, h) in headers.iter().enumerate() {
            head = head.child(
                div()
                    .id(("kube-col", c))
                    .w(px(widths[c]))
                    .flex_none()
                    .truncate()
                    .cursor_pointer()
                    .child(format!("{h}{}", arrow(Some(c))))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_sort(Some(c), cx))),
            );
        }
        let body: AnyElement = match &self.browser.table {
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("Reading…")
                .into_any_element(),
            Some(Err(e)) => div()
                .flex_1()
                .p_4()
                .text_sm()
                .text_color(red)
                .child(e.clone())
                .into_any_element(),
            Some(Ok(_)) if rows.is_empty() => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(format!(
                    "No {} here.",
                    self.browser.kind.label.to_lowercase()
                ))
                .into_any_element(),
            Some(Ok(_)) => {
                let selected = self.browser.selected.clone();
                let count = rows.len();
                uniform_list(
                    "kube-rows",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let rows = this.shown_rows(cx);
                        range
                            .filter_map(|ix| {
                                let row = rows.get(ix)?.clone();
                                let active = selected.as_ref()
                                    == Some(&(row.namespace.clone(), row.name.clone()));
                                let entity = cx.entity();
                                let menu_row = row.clone();
                                let (ns, name) = (row.namespace.clone(), row.name.clone());
                                let mut line = div()
                                    .id(("kube-row", ix))
                                    // Full width, as the header is: else each
                                    // row is as wide as its own name, and the
                                    // columns after it drift row by row.
                                    .w_full()
                                    .h(px(TABLE_ROW_H))
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_sm()
                                    .whitespace_nowrap()
                                    .border_b_1()
                                    .border_color(border.opacity(0.4))
                                    .when(active, |d| d.bg(selected_bg))
                                    .when(!active, |d| d.hover(|d| d.bg(selected_bg.opacity(0.4))))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_row(ns.clone(), name.clone(), cx)
                                    }))
                                    .context_menu(move |menu, _, cx| {
                                        entity.update(cx, |v, cx| v.row_menu(&menu_row, menu, cx))
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(160.))
                                            .truncate()
                                            .text_color(fg)
                                            .child(row.name.clone()),
                                    );
                                for (c, cell) in row.cells.iter().enumerate() {
                                    let w = widths.get(c).copied().unwrap_or(80.);
                                    line = line.child(
                                        div()
                                            .w(px(w))
                                            .flex_none()
                                            .truncate()
                                            .text_color(Self::tone_color(cell.tone, cx))
                                            .child(cell.text.clone()),
                                    );
                                }
                                Some(line.into_any_element())
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .into_any_element()
            }
        };
        let shown = rows.len();
        let total = match &self.browser.table {
            Some(Ok(t)) => t.rows.len(),
            _ => 0,
        };
        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(border)
            .children(self.browser.filter.as_ref().map(|f| {
                div()
                    .w(px(220.))
                    .child(crate::ui::search_input_dense(f, cx))
            }))
            .children(self.browser.selector.as_ref().map(|s| {
                div()
                    .w(px(240.))
                    .child(Input::new(s).small().cleanable(true))
            }))
            .child(div().flex_1())
            .children(self.browser.note.as_ref().map(|(ok, note)| {
                div()
                    .text_sm()
                    .truncate()
                    .text_color(if *ok { cx.theme().green } else { red })
                    .child(note.clone())
            }))
            .child(
                div()
                    .text_caption()
                    .text_color(muted)
                    .child(if shown == total {
                        format!("{total} {}", self.browser.kind.label.to_lowercase())
                    } else {
                        format!("{shown} of {total}")
                    }),
            )
            .child(
                Button::new("kube-refresh")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                    .tooltip("Read Again (Updates on Its Own Every 5 Seconds)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_table(true, cx);
                        this.load_counts(cx);
                    })),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(head)
            .child(body)
            .children(self.render_scale_bar(cx))
            .into_any_element()
    }

    fn render_scale_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, name) = self.browser.scaling.as_ref()?;
        let t = cx.theme();
        let (fg, border) = (t.foreground, t.border);
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(border)
                .text_sm()
                .child(div().text_color(fg).child(format!(
                    "Scale {} “{name}” to",
                    self.browser.kind.kind.to_lowercase()
                )))
                .children(
                    self.browser
                        .replicas
                        .as_ref()
                        .map(|r| div().w(px(90.)).child(Input::new(r).small())),
                )
                .child(div().text_color(fg).child("replicas"))
                .child(div().flex_1())
                .child(
                    Button::new("kube-scale-cancel")
                        .label("Cancel")
                        .cancel()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.browser.scaling = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("kube-scale-go")
                        .small()
                        .primary()
                        .label("Scale")
                        .on_click(cx.listener(|this, _, _, cx| this.scale_now(cx))),
                )
                .into_any_element(),
        )
    }

    fn render_details(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, name) = self.browser.selected.as_ref()?;
        let t = cx.theme();
        let (fg, muted, border, red, green, yellow) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.red,
            t.green,
            t.yellow,
        );
        let tab = |id: &'static str, label: String, which: Tab, cx: &mut Context<Self>| {
            Button::new(id)
                .xsmall()
                .ghost()
                .label(label)
                .selected(self.browser.tab == which)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.browser.tab = which;
                    if which == Tab::Rollout {
                        this.load_rollout(cx);
                    }
                    cx.notify();
                }))
        };
        let events = match &self.browser.details {
            Some(Ok(d)) if !d.events.is_empty() => format!("Events {}", d.events.len()),
            _ => "Events".to_string(),
        };
        let head = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .pt_2()
            .pb_1()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_caption()
                            .text_color(muted)
                            .child(self.browser.kind.kind),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(name.clone()),
                    )
                    .child(
                        Button::new("kube-detail-close")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Close).size(px(12.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.browser.selected = None;
                                this.browser.details = None;
                                this.reset_edit();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(tab("kube-tab-summary", "Summary".into(), Tab::Summary, cx))
                    .child(tab("kube-tab-events", events, Tab::Events, cx))
                    .child(tab(
                        "kube-tab-yaml",
                        if self.browser.kind.is_helm() {
                            "Values".into()
                        } else {
                            "YAML".into()
                        },
                        Tab::Yaml,
                        cx,
                    ))
                    .when(self.has_rollout_tab(), |d| {
                        d.child(tab("kube-tab-rollout", "Rollout".into(), Tab::Rollout, cx))
                    }),
            );
        let mut body = div()
            .id("kube-detail-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .text_sm();
        let tone = |tone: Tone| match tone {
            Tone::Good => green,
            Tone::Warn => yellow,
            Tone::Bad => red,
            Tone::Muted => muted,
            Tone::Plain => fg,
        };
        let caption = |text: &str| {
            div()
                .pt_3()
                .pb_0p5()
                .text_caption()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(text.to_uppercase())
        };
        match &self.browser.details {
            None => body = body.child(div().text_color(muted).child("Reading…")),
            Some(Err(e)) => body = body.child(div().text_color(red).child(e.clone())),
            Some(Ok(d)) => match self.browser.tab {
                Tab::Rollout => body = body.child(self.render_rollout(cx)),
                Tab::Summary => {
                    if let Some(node) = self.render_node_actions(d, cx) {
                        body = body.child(node);
                    }
                    for f in &d.facts {
                        body = body.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(110.))
                                        .flex_none()
                                        .text_color(muted)
                                        .child(f.label.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(tone(f.tone))
                                        .child(f.value.clone()),
                                ),
                        );
                    }
                    if !d.containers.is_empty() {
                        let kind = self.browser.kind;
                        let is_pod = kind.kind == "Pod";
                        let (pod_ns, pod_name) = self.browser.selected.clone().unwrap_or_default();
                        body = body.child(caption("Containers"));
                        for c in &d.containers {
                            let mut card = div()
                                .flex()
                                .flex_col()
                                .py_1()
                                .border_b_1()
                                .border_color(border.opacity(0.5))
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(fg)
                                                .child(c.name.clone()),
                                        )
                                        .child(div().flex_1())
                                        .when(!c.state.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .text_color(tone(c.tone))
                                                    .child(c.state.clone()),
                                            )
                                        })
                                        .when(is_pod, |d| {
                                            let (n1, n2) = (c.name.clone(), c.name.clone());
                                            let (pod1, pod2) = (pod_name.clone(), pod_name.clone());
                                            let (ns1, ns2) = (pod_ns.clone(), pod_ns.clone());
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "kube-c-logs-{n1}"
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .icon(Icon::new(IconName::FileText).size(px(12.)))
                                                .tooltip("Logs of This Container")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_logs(
                                                            kind,
                                                            ns1.clone(),
                                                            pod1.clone(),
                                                            Some(n1.clone()),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "kube-c-shell-{n2}"
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .icon(
                                                    Icon::new(IconName::SquareTerminal)
                                                        .size(px(12.)),
                                                )
                                                .tooltip("Shell in This Container")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_shell(
                                                        kind,
                                                        ns2.clone(),
                                                        pod2.clone(),
                                                        Some(n2.clone()),
                                                        cx,
                                                    )
                                                })),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(muted)
                                        .truncate()
                                        .child(c.image.clone()),
                                );
                            let mut extra = Vec::new();
                            if c.restarts > 0 {
                                extra.push(format!("{} restarts", c.restarts));
                            }
                            if !c.ports.is_empty() {
                                extra.push(format!("ports {}", c.ports));
                            }
                            if !extra.is_empty() {
                                card = card.child(
                                    div()
                                        .text_caption()
                                        .text_color(muted)
                                        .child(extra.join(" · ")),
                                );
                            }
                            body = body.child(card);
                        }
                    }
                    if !d.conditions.is_empty() {
                        body = body.child(caption("Conditions"));
                        for c in &d.conditions {
                            body = body.child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(16.))
                                            .text_color(if c.ok { green } else { yellow })
                                            .child(if c.ok { "✓" } else { "!" }),
                                    )
                                    .child(
                                        div()
                                            .w(px(140.))
                                            .flex_none()
                                            .text_color(fg)
                                            .child(c.kind.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_caption()
                                            .text_color(muted)
                                            .child(c.detail.clone()),
                                    ),
                            );
                        }
                    }
                    if !d.entries.is_empty() {
                        body = body.child(caption(if d.entries[0].secret {
                            "Values (hidden)"
                        } else if self.browser.kind.is_helm() {
                            "Notes"
                        } else {
                            "Data"
                        }));
                        for (ix, e) in d.entries.iter().enumerate() {
                            let shown = !e.secret || self.browser.revealed.contains(&e.key);
                            let key = e.key.clone();
                            body = body.child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap_2()
                                    .py_0p5()
                                    .child(
                                        div()
                                            .w(px(140.))
                                            .flex_none()
                                            .truncate()
                                            .text_color(fg)
                                            .child(e.key.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(crate::settings::editor_font())
                                            .text_color(if shown { fg } else { muted })
                                            .child(if shown {
                                                e.value.clone()
                                            } else {
                                                "••••••".into()
                                            }),
                                    )
                                    .when(e.secret, |d| {
                                        d.child(
                                            Button::new(("kube-reveal", ix))
                                                .xsmall()
                                                .ghost()
                                                .icon(
                                                    Icon::new(if shown {
                                                        IconName::EyeOff
                                                    } else {
                                                        IconName::Eye
                                                    })
                                                    .size(px(12.)),
                                                )
                                                .tooltip(if shown {
                                                    "Hide"
                                                } else {
                                                    "Show This Value"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !this.browser.revealed.remove(&key) {
                                                        this.browser.revealed.insert(key.clone());
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            );
                        }
                    }
                    if self.browser.kind.editable() {
                        body = body.child(self.render_meta(d, cx));
                    }
                }
                Tab::Events => {
                    if d.events.is_empty() {
                        body = body.child(div().text_color(muted).child("No recent events."));
                    }
                    for e in &d.events {
                        body = body.child(
                            div()
                                .flex()
                                .flex_col()
                                .py_1()
                                .border_b_1()
                                .border_color(border.opacity(0.5))
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if e.warning { yellow } else { fg })
                                                .child(e.reason.clone()),
                                        )
                                        .child(div().flex_1())
                                        .child(div().text_caption().text_color(muted).child(
                                            if e.count > 1 {
                                                format!("×{} · {} ago", e.count, e.age)
                                            } else {
                                                format!("{} ago", e.age)
                                            },
                                        )),
                                )
                                .child(div().text_color(fg).child(e.message.clone())),
                        );
                    }
                }
                Tab::Yaml => {
                    let yaml = match (&d.yaml_revealed, self.browser.reveal_yaml) {
                        (Some(full), true) => full.clone(),
                        _ => d.yaml.clone(),
                    };
                    if d.yaml_revealed.is_some() {
                        let on = self.browser.reveal_yaml;
                        body = body.child(
                            div().flex().pb_1().child(
                                Button::new("kube-yaml-reveal")
                                    .xsmall()
                                    .label(if on { "Hide Values" } else { "Show Values" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.browser.reveal_yaml = !this.browser.reveal_yaml;
                                        cx.notify();
                                    })),
                            ),
                        );
                    }
                    let copy = yaml.clone();
                    body = body
                        .children(self.render_edit_button(cx))
                        .child(
                            div().flex().pb_1().child(
                                Button::new("kube-yaml-copy")
                                    .xsmall()
                                    .ghost()
                                    .label("Copy YAML")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.clone(),
                                        ))
                                    }),
                            ),
                        )
                        .child(
                            div()
                                .font_family(crate::settings::editor_font())
                                .text_caption()
                                .text_color(fg)
                                .children(yaml.lines().map(|l| {
                                    div().whitespace_nowrap().child(if l.is_empty() {
                                        " ".to_string()
                                    } else {
                                        l.to_string()
                                    })
                                })),
                        );
                }
            },
        }
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(head)
                .child(match self.render_edit(cx) {
                    Some(editing) => editing,
                    None => body.into_any_element(),
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_browser(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.browser.show_overview {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.render_sidebar(cx))
                .child(self.render_overview(cx))
                .into_any_element();
        }
        let table = self.render_table(cx);
        let mut split = h_resizable("kube-detail-split")
            .with_state(&self.browser.split)
            .child(
                resizable_panel()
                    .size_range(px(360.)..Pixels::MAX)
                    .child(table),
            );
        if let Some(details) = self.render_details(cx) {
            split = split.child(
                resizable_panel()
                    .size(px(420.))
                    .size_range(px(300.)..px(1200.))
                    .flex_none()
                    .child(details),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.render_sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().child(split))
            .into_any_element()
    }
}
