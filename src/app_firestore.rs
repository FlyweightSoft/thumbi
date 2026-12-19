//! Cloud Firestore in the workspace (child module of `app`): moving through
//! the tree inside one tab, and the document view.
//!
//! A Firestore grid's table is a path (see `drivers::firestore`). A
//! double-click on a document id, a map or an array replaces the tab's
//! grid with the table behind it; the path bar above the grid leads back
//! out (both shared with MongoDB: see `app_nested`). The right-hand panel
//! shows the selected document with its types and the collections below it.

use serde_json::Value;

use crate::drivers::firestore as fs;

use super::*;

/// The document the path bar and the panel are showing.
#[derive(Default)]
pub(super) struct FsState {
    /// (database, document path, the grid load it was read after).
    key: Option<(String, String, u64)>,
    /// `{path, fields, createTime, updateTime, collections}`.
    doc: Option<Result<Value, String>>,
    /// The panel shows the edit form instead of the document.
    pub edit: bool,
}

/// Elements shown per array / fields per map before "… more".
const MAX_CHILDREN: usize = 60;
const MAX_DEPTH: usize = 8;

impl ThumbiApp {
    /// The connected engine's names for tables, rows and queries.
    pub(super) fn words(&self) -> crate::engine::Words {
        self.pool
            .as_ref()
            .map(|p| p.engine().words())
            .unwrap_or(crate::engine::Words::SQL)
    }

    /// The sidebar panel's heading: "Collections" on a document store.
    pub(super) fn sidebar_title(&self) -> &'static str {
        match self.sidebar_panel {
            super::SidebarPanel::Tables => self.words().tables_cap,
            other => other.title(),
        }
    }

    pub(super) fn is_firestore(&self) -> bool {
        self.pool
            .as_ref()
            .is_some_and(|p| p.engine() == crate::engine::Engine::Firestore)
    }

    /// The document in focus: the one a field table belongs to, or (with
    /// the panel open) the selected row's.
    fn fs_focus(&self, cx: &App) -> Option<(String, String, u64)> {
        if !self.is_firestore() {
            return None;
        }
        let g = self.grid_tab(self.active_tab?)?;
        if g.view != TabView::Data {
            return None;
        }
        let st = g.state.read(cx);
        let d = st.delegate();
        let doc = match fs::parse_target(&d.table).ok()? {
            fs::Target::Fields { doc, .. } => doc,
            fs::Target::Collection { .. } => {
                if !self.row_panel.open {
                    return None;
                }
                let row = st.selected_cell().map(|c| c.0).or(st.selected_row())?;
                if d.is_new_row(row) {
                    return None;
                }
                fs::row_document(&d.table, &d.column_names(), &d.row_values(row)?)?
            }
        };
        Some((d.schema.clone(), doc, d.loads))
    }

    /// Called every frame: read the document in focus when it changes.
    pub(super) fn sync_fs(&mut self, cx: &mut Context<Self>) {
        let focus = self.fs_focus(cx);
        if self.fs.key == focus {
            return;
        }
        // The same document after a reload keeps showing until the new
        // read lands (no flicker on every save).
        let same_doc =
            matches!((&self.fs.key, &focus), (Some(a), Some(b)) if a.0 == b.0 && a.1 == b.1);
        self.fs.key = focus.clone();
        if !same_doc {
            self.fs.doc = None;
        }
        let (Some((schema, doc, _)), Some(pool)) = (focus.clone(), self.pool.clone()) else {
            return;
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let r = pool.driver().document(schema, doc).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if this.fs.key == focus {
                    this.fs.doc = Some(r);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The loaded document, when it is `doc`.
    fn fs_doc(&self, doc: &str) -> Option<&Value> {
        match (&self.fs.key, &self.fs.doc) {
            (Some((_, d, _)), Some(Ok(v))) if d == doc => Some(v),
            _ => None,
        }
    }

    /// The path bar above a Firestore grid: Back, the steps from the root,
    /// and the collections below the document being shown.
    pub(super) fn render_fs_bar(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(g) = self.grid_tab(ix) else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let table = g.table.name.clone();
        let target = fs::parse_target(&table).ok();
        // Where the document's own steps end and its fields begin.
        let doc_steps = match &target {
            Some(fs::Target::Fields { doc, .. }) => doc.split('/').count(),
            _ => usize::MAX,
        };
        let mut bar = self.path_bar(ix, fs::crumbs(&table), doc_steps, !g.trail.is_empty(), cx);
        let chip = |id: usize, label: String, to: String, cx: &mut Context<Self>| {
            div()
                .id(("fs-chip", ix * 1000 + id))
                .flex_none()
                .px_2()
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(crate::theme::RADIUS_MD)
                .border_1()
                .border_color(border)
                .text_caption()
                .text_color(fg)
                .hover(|d| d.bg(muted.opacity(0.12)))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.drill_open(ix, to.clone(), true, window, cx)
                }))
        };
        bar = bar.child(div().flex_1().min_w(px(12.)));
        match &target {
            // A document: the collections below it.
            Some(fs::Target::Fields { doc, path }) if path.is_empty() => {
                let label = |text: &str| {
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(muted)
                        .child(text.to_string())
                };
                match self
                    .fs_doc(doc)
                    .and_then(|v| v.get("collections")?.as_array())
                {
                    Some(ids) if ids.is_empty() => bar = bar.child(label("No subcollections")),
                    Some(ids) => {
                        bar = bar.child(label("Subcollections"));
                        for (i, id) in ids.iter().filter_map(Value::as_str).enumerate() {
                            bar = bar.child(chip(
                                i,
                                id.to_string(),
                                fs::subcollection_table(doc, id),
                                cx,
                            ));
                        }
                    }
                    None => {}
                }
            }
            // A collection: every collection with the same id.
            Some(fs::Target::Collection {
                id, group: false, ..
            }) => {
                bar = bar.child(chip(
                    0,
                    format!("All “{id}” collections"),
                    format!("**/{id}"),
                    cx,
                ));
            }
            _ => {}
        }
        bar.into_any_element()
    }

    /// The panel's Document / Edit switch (Firestore tabs only).
    pub(super) fn render_fs_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let edit = self.fs.edit;
        let seg = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px_2()
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(crate::theme::RADIUS_SM)
                .text_caption()
                .text_color(if on == edit { fg } else { muted })
                .when(on == edit, |d| d.bg(muted.opacity(0.18)))
                .hover(|d| d.bg(muted.opacity(0.1)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fs.edit = on;
                    cx.notify();
                }))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_0p5()
            .child(seg("fs-view-doc", "Document", false, cx))
            .child(seg("fs-view-edit", "Edit", true, cx))
            .into_any_element()
    }

    /// The document in focus, as a tree: every field with its type, maps
    /// and arrays laid open, references and subcollections as links.
    pub(super) fn render_fs_document(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, accent, red) =
            (t.foreground, t.muted_foreground, t.border, t.accent, t.red);
        let note = |text: String, color: Hsla| {
            div()
                .p_4()
                .text_caption()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let Some((_, doc, _)) = self.fs.key.clone() else {
            return note(
                "Select a document in the grid to see it here.".to_string(),
                muted,
            );
        };
        let v = match &self.fs.doc {
            None => return note(format!("Reading {doc}…"), muted),
            Some(Err(e)) => return note(e.clone(), red),
            Some(Ok(v)) => v,
        };
        let section = |text: &str| {
            div()
                .px_3()
                .pt_3()
                .pb_1()
                .text_caption()
                .text_color(muted)
                .child(text.to_uppercase())
                .into_any_element()
        };
        let mut out: Vec<AnyElement> = Vec::new();
        // Where it is and when it changed.
        let time = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .map(crate::grid::pretty_timestamp)
        };
        let export = fs::fields_table(&doc, &[]);
        out.push(
            div()
                .px_3()
                .pt_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(crate::settings::table_font())
                        .text_size(px(crate::settings::table_text()))
                        .text_color(fg)
                        .child(doc.clone()),
                )
                // This document (and what is below it) to a file.
                .child(
                    div()
                        .id("fs-doc-export")
                        .flex_none()
                        .text_caption()
                        .text_color(accent)
                        .cursor_pointer()
                        .hover(|d| d.opacity(0.8))
                        .child("Export…")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.export_object(TableKind::Table, export.clone(), window, cx)
                        })),
                )
                .into_any_element(),
        );
        if let (Some(c), Some(u)) = (time("createTime"), time("updateTime")) {
            out.push(
                div()
                    .px_3()
                    .pt_1()
                    .text_caption()
                    .text_color(muted)
                    .child(format!("Created {c} · Updated {u}"))
                    .into_any_element(),
            );
        }
        // Collections below it.
        out.push(section("Subcollections"));
        let ids: Vec<&str> = v
            .get("collections")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids.is_empty() {
            out.push(
                div()
                    .px_3()
                    .text_caption()
                    .text_color(muted)
                    .child("None")
                    .into_any_element(),
            );
        } else {
            let mut row = div().px_3().flex().flex_wrap().gap_1();
            for (i, id) in ids.iter().enumerate() {
                let to = fs::subcollection_table(&doc, id);
                row = row.child(
                    div()
                        .id(("fs-doc-sub", i))
                        .px_2()
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(crate::theme::RADIUS_MD)
                        .border_1()
                        .border_color(border)
                        .text_caption()
                        .text_color(fg)
                        .hover(|d| d.bg(muted.opacity(0.12)))
                        .child(Icon::new(IconName::Table).size(px(11.)))
                        .child(id.to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.drill_open_active(to.clone(), window, cx)
                        })),
                );
            }
            out.push(row.into_any_element());
        }
        // Fields.
        let fields = v.get("fields").and_then(Value::as_object);
        out.push(section(&format!(
            "Fields ({})",
            fields.map_or(0, |f| f.len())
        )));
        let mut n = 0usize;
        let mut path = Vec::new();
        for (k, w) in fields.into_iter().flatten() {
            path.push(k.clone());
            self.fs_node(&doc, &mut path, k, w, 0, &mut out, &mut n, cx);
            path.pop();
        }
        if fields.is_none_or(|f| f.is_empty()) {
            out.push(
                div()
                    .px_3()
                    .text_caption()
                    .text_color(muted)
                    .child("This document has no fields.")
                    .into_any_element(),
            );
        }
        let _ = accent;
        div()
            .id("fs-document")
            .size_full()
            .overflow_y_scroll()
            .pb_4()
            .children(out)
            .into_any_element()
    }

    /// One field (and, for a map or an array, what is inside it).
    #[allow(clippy::too_many_arguments)]
    fn fs_node(
        &self,
        doc: &str,
        path: &mut Vec<String>,
        name: &str,
        w: &Value,
        depth: usize,
        out: &mut Vec<AnyElement>,
        n: &mut usize,
        cx: &mut Context<Self>,
    ) {
        let t = cx.theme();
        let (fg, muted, accent) = (t.foreground, t.muted_foreground, t.accent);
        let (green, blue, yellow) = (t.green, t.blue, t.yellow);
        let ty = fs::type_name(w);
        let shown = fs::display(w);
        *n += 1;
        let id = *n;
        let children: Vec<(String, &Value)> = match ty {
            "map" => w
                .pointer("/mapValue/fields")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v))
                .collect(),
            "array" => w
                .pointer("/arrayValue/values")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect(),
            _ => Vec::new(),
        };
        let type_label = match ty {
            "map" => format!("map · {}", children.len()),
            "array" => format!("array · {}", children.len()),
            other => other.to_string(),
        };
        // The value: a link for what can be opened, text otherwise.
        let value: AnyElement = match ty {
            "map" | "array" => {
                let to = fs::fields_table(doc, path);
                div()
                    .id(("fs-open", id))
                    .flex_none()
                    .text_caption()
                    .text_color(accent)
                    .hover(|d| d.underline())
                    .child("Open as table")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.drill_open_active(to.clone(), window, cx)
                    }))
                    .into_any_element()
            }
            "reference" => {
                let target = shown.as_str().unwrap_or("").to_string();
                let to = fs::fields_table(&target, &[]);
                div()
                    .id(("fs-ref", id))
                    .flex_1()
                    .min_w_0()
                    .text_color(accent)
                    .hover(|d| d.underline())
                    .child(target)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.drill_open_active(to.clone(), window, cx)
                    }))
                    .into_any_element()
            }
            _ => {
                let (text, color) = match ty {
                    "null" => ("null".to_string(), muted),
                    "string" => {
                        let s = shown.as_str().unwrap_or("");
                        let mut text: String = s.chars().take(600).collect();
                        if s.chars().count() > 600 {
                            text.push('…');
                        }
                        (if text.is_empty() { "\"\"".into() } else { text }, fg)
                    }
                    "timestamp" => (
                        crate::grid::pretty_timestamp(shown.as_str().unwrap_or("")),
                        yellow,
                    ),
                    "geopoint" => (
                        format!(
                            "{}, {}",
                            shown["latitude"].as_f64().unwrap_or(0.0),
                            shown["longitude"].as_f64().unwrap_or(0.0)
                        ),
                        green,
                    ),
                    "bytes" => {
                        let hex = shown.as_str().unwrap_or("");
                        let len = hex.len().saturating_sub(2) / 2;
                        let head: String = hex.chars().take(34).collect();
                        (format!("{len} bytes  {head}"), muted)
                    }
                    "boolean" => (shown.to_string(), blue),
                    _ => (
                        crate::grid::cell_text(crate::engine::Engine::Firestore.dialect(), &shown),
                        blue,
                    ),
                };
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            }
        };
        out.push(
            div()
                .flex()
                .items_start()
                .gap_2()
                .pl(px(12. + depth as f32 * 14.))
                .pr_3()
                .py(px(2.))
                .font_family(crate::settings::table_font())
                .text_size(px(crate::settings::table_text()))
                .child(div().flex_none().text_color(fg).child(name.to_string()))
                .child(
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(muted.opacity(0.8))
                        .child(type_label),
                )
                .child(value)
                .into_any_element(),
        );
        if depth >= MAX_DEPTH {
            return;
        }
        let total = children.len();
        for (k, child) in children.into_iter().take(MAX_CHILDREN) {
            path.push(k.clone());
            self.fs_node(doc, path, &k, child, depth + 1, out, n, cx);
            path.pop();
        }
        if total > MAX_CHILDREN {
            out.push(
                div()
                    .pl(px(12. + (depth + 1) as f32 * 14.))
                    .py(px(2.))
                    .text_caption()
                    .text_color(muted)
                    .child(format!(
                        "… {} more (open as a table to see all)",
                        total - MAX_CHILDREN
                    ))
                    .into_any_element(),
            );
        }
    }
}
