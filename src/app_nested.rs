//! Moving through documents inside one tab (child module of `app`), for
//! the engines whose tables can be places inside a document: Firestore
//! (`drivers::firestore`) and MongoDB (`crate::nested`).
//!
//! A double-click on a document id, an object or an array replaces the
//! tab's grid with the table behind it; the path bar above the grid leads
//! back out. Each engine only says where a cell leads and what the steps of
//! a name are; opening, Back and the bar are the same for both.

use crate::drivers::firestore as fs;
use crate::engine::Engine;

use super::*;

impl ThumbiApp {
    fn engine(&self) -> Option<Engine> {
        self.pool.as_ref().map(|p| p.engine())
    }

    /// Where a double-click on a cell leads (`None`: edit the cell).
    pub(super) fn drill_target(
        &self,
        state: &Entity<TableState<GridDelegate>>,
        row: usize,
        col: usize,
        cx: &App,
    ) -> Option<String> {
        let d = state.read(cx).delegate();
        if d.is_new_row(row) {
            return None;
        }
        let (columns, values) = (d.column_names(), d.row_values(row)?);
        match self.engine()? {
            Engine::Firestore => fs::drill(&d.table, &columns, &values, col),
            Engine::MongoDb => crate::nested::drill(&d.table, &columns, &values, col, &d.id_type()),
            _ => None,
        }
    }

    /// A table's name as a tab title.
    pub(super) fn tab_title(&self, table: &str) -> String {
        match self.engine() {
            Some(Engine::Firestore) => fs::tab_title(table),
            Some(Engine::MongoDb) => crate::nested::title(table),
            _ => table.to_string(),
        }
    }

    /// Does tab `ix` show a place inside a MongoDB document (or did it come
    /// from one: Back leads there again)?
    pub(super) fn in_mongo_document(&self, ix: usize) -> bool {
        self.engine() == Some(Engine::MongoDb)
            && self
                .grid_tab(ix)
                .is_some_and(|g| crate::nested::is_nested(&g.table.name))
    }

    /// Show `table` in the tab that holds grid `state`.
    pub(super) fn drill_open_from(
        &mut self,
        state: EntityId,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = self
            .tabs
            .iter()
            .position(|t| matches!(t, WorkspaceTab::Grid(g) if g.state.entity_id() == state));
        if let Some(ix) = ix {
            self.drill_open(ix, table, true, window, cx);
        }
    }

    /// Show `table` in the active tab (menus, the document panel).
    pub(crate) fn drill_open_active(
        &mut self,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.active_tab {
            self.drill_open(ix, table, true, window, cx);
        }
    }

    /// Replace tab `ix`'s grid with `table`'s (same database). `remember`:
    /// the table left behind goes on the tab's Back list.
    pub(super) fn drill_open(
        &mut self,
        ix: usize,
        table: String,
        remember: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(g) = self.grid_tab(ix) else { return };
        let (schema, from) = (g.table.schema.clone(), g.table.name.clone());
        if from == table {
            return;
        }
        if self.tab_pending(ix, cx) > 0 {
            self.toast(
                false,
                "Save or discard this table's changes before opening another.",
            );
            cx.notify();
            return;
        }
        let as_json = g.as_json;
        let mut trail = g.trail.clone();
        if remember {
            trail.push(from);
        }
        let mut tab = self.make_grid_tab(
            TableRef {
                schema,
                name: table,
                kind: TableKind::Table,
            },
            window,
            cx,
        );
        tab.trail = trail;
        tab.as_json = as_json;
        let state = tab.state.clone();
        self.tabs[ix] = WorkspaceTab::Grid(tab);
        self.row_panel.detail = None;
        cx.notify();
        grid::reload(&state, cx);
    }

    pub(super) fn drill_back(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = self.grid_tab(ix) else { return };
        let Some(prev) = g.trail.last().cloned() else {
            return;
        };
        if self.tab_pending(ix, cx) > 0 {
            return self.drill_open(ix, prev, false, window, cx);
        }
        if let Some(g) = self.grid_tab_mut(ix) {
            g.trail.pop();
        }
        self.drill_open(ix, prev, false, window, cx);
    }

    /// The path bar above a grid: Back, then the steps from the root, each
    /// one a link to the table it opens. Steps from `inside` on are joined
    /// by `›` (inside a document), the ones before by `/`.
    pub(super) fn path_bar(
        &self,
        ix: usize,
        crumbs: Vec<(String, Option<String>)>,
        inside: usize,
        can_back: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = cx.theme();
        let (fg, muted, border, accent) = (t.foreground, t.muted_foreground, t.border, t.accent);
        let mut bar = div()
            .id(("path-bar", ix))
            .flex_none()
            .h(px(crate::settings::bar_h()))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(border)
            .overflow_x_scroll()
            .text_size(px(crate::settings::ui_text()))
            .font_family(crate::settings::ui_font());
        bar = bar.child(
            div()
                .id(("path-back", ix))
                .flex_none()
                .w(px(22.))
                .h(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::RADIUS_SM)
                .text_color(if can_back { fg } else { muted.opacity(0.4) })
                .when(can_back, |d| {
                    d.hover(|d| d.bg(muted.opacity(0.12))).on_click(
                        cx.listener(move |this, _, window, cx| this.drill_back(ix, window, cx)),
                    )
                })
                .child(Icon::new(IconName::ChevronLeft).size(px(14.)))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Back").build(window, cx)
                }),
        );
        for (i, (label, opens)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                bar = bar.child(
                    div()
                        .flex_none()
                        .text_color(muted.opacity(0.6))
                        .child(if i >= inside { "›" } else { "/" }),
                );
            }
            let step = div()
                .id(("path-crumb", ix * 1000 + i))
                .flex_none()
                .px_1()
                .rounded(crate::theme::RADIUS_SM)
                .font_family(crate::settings::table_font())
                .child(label);
            bar = bar.child(match opens {
                Some(to) => step
                    .text_color(accent)
                    .hover(|d| d.bg(muted.opacity(0.12)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.drill_open(ix, to.clone(), true, window, cx)
                    })),
                None => step.text_color(fg),
            });
        }
        bar
    }

    /// The path bar of a MongoDB tab that is inside a document.
    pub(super) fn render_mongo_bar(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(g) = self.grid_tab(ix) else {
            return div().into_any_element();
        };
        let crumbs = crate::nested::crumbs(&g.table.name);
        // collection › document › field › …
        self.path_bar(ix, crumbs, 1, !g.trail.is_empty(), cx)
            .into_any_element()
    }
}
