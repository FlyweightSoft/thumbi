//! The diagram tab in the workspace (child module of `app`): opening it,
//! and opening the tables picked in it.

use super::*;
use crate::erd_view::{ErdEvent, ErdView};

/// A diagram tab.
pub struct ErdTab {
    pub view: Entity<ErdView>,
    pub schema: String,
    _sub: Subscription,
}

impl ErdTab {
    pub fn title(&self) -> String {
        format!("{} diagram", self.schema)
    }
}

impl ThumbiApp {
    /// Does the open database have tables with keys to draw?
    pub(super) fn draws_diagrams(&self) -> bool {
        self.pool.as_ref().is_some_and(|p| p.caps().sql)
    }

    /// The diagram of the current schema, in a tab (the open one, when there
    /// is one).
    pub(super) fn open_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Workspace || !self.supports("The diagram", |c| c.sql, cx) {
            return;
        }
        let Some(pool) = self.pool.clone() else {
            return;
        };
        let schema = self.current_schema.clone();
        if schema.is_empty() {
            return;
        }
        let open = |t: &WorkspaceTab| matches!(t, WorkspaceTab::Erd(e) if e.schema == schema);
        if let Some(ix) = self.tabs.iter().position(open) {
            self.activate_tab(ix, cx);
            return;
        }
        let view = cx.new(|cx| ErdView::new(pool, schema.clone(), window, cx));
        let sub = cx.subscribe_here(&view, window, |this, _, ev: &ErdEvent, window, cx| {
            let ErdEvent::Open {
                schema,
                table,
                structure,
            } = ev;
            let table = TableRef {
                schema: schema.clone(),
                name: table.clone(),
                kind: TableKind::Table,
            };
            this.open_grid_tab(table, window, cx);
            if *structure {
                this.structure_when_loaded(window, cx);
            }
        });
        self.tabs.push(WorkspaceTab::Erd(ErdTab {
            view,
            schema,
            _sub: sub,
        }));
        self.activate_tab(self.tabs.len() - 1, cx);
    }

    /// The way into the diagram at the head of the sidebar's tables.
    pub(super) fn sidebar_diagram_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        (self.sidebar_panel == SidebarPanel::Tables && self.draws_diagrams()).then(|| {
            let muted = cx.theme().muted_foreground;
            Button::new("sidebar-diagram")
                .ghost()
                .xsmall()
                .child(
                    Icon::new(IconName::Workflow)
                        .size(px(13.))
                        .text_color(muted),
                )
                .tooltip("Diagram")
                .on_click(cx.listener(|this, _, window, cx| this.open_diagram(window, cx)))
                .into_any_element()
        })
    }
}
