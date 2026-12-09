//! Audit columns last: the script that moves a table's audit columns (or
//! every table's) to the end, opened in an editor, and the sheet that keeps
//! a list of them for one database (see `crate::audit`).

use crate::ui::SheetIn as _;
use gpui_kit::component::input::{Input, InputEvent};

use super::*;

impl ThumbiApp {
    /// `connection/database`: what a list of audit columns is kept for.
    fn audit_scope(&self) -> String {
        let schema_is_database = self
            .pool
            .as_ref()
            .is_some_and(|p| p.dialect() == crate::engine::Dialect::MySql);
        let database = match self.current_database() {
            d if schema_is_database || d.is_empty() => self.current_schema.clone(),
            d => d,
        };
        format!("{}/{database}", self.active_name)
    }

    /// Is there an engine here whose columns a script can reorder?
    pub(super) fn reorders_columns(&self) -> bool {
        self.pool
            .as_ref()
            .is_some_and(|p| p.engine().reorders_columns())
    }

    /// Every table of the schema.
    pub(super) fn audit_last_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tables = self.objects.tables.clone();
        self.audit_last(tables, window, cx);
    }

    /// Write the script that puts these tables' audit columns last and open
    /// it in an editor. Nothing is run.
    pub(super) fn audit_last(
        &mut self,
        tables: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        if !pool.engine().reorders_columns() {
            self.toast_info(format!(
                "Reordering columns isn't available for {}.",
                pool.engine().label()
            ));
            cx.notify();
            return;
        }
        let audit = crate::audit::for_database(&self.audit_scope());
        if audit.is_empty() {
            self.toast_info("No audit columns are named in Settings ▸ Data Grid");
            cx.notify();
            return;
        }
        let schema = self.current_schema.clone();
        let handle = window.window_handle();
        let many = tables.len() > 1;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (mut parts, mut right, mut failed) = (Vec::new(), 0usize, Vec::new());
            for table in &tables {
                let script = pool
                    .driver()
                    .audit_last_script(schema.clone(), table.clone(), audit.clone())
                    .await;
                match script {
                    Ok(Some(sql)) if many => parts.push(format!("-- {table}\n{sql}")),
                    Ok(Some(sql)) => parts.push(sql),
                    Ok(None) => right += 1,
                    Err(e) => failed.push(format!("-- {table}: {e}")),
                }
            }
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                if parts.is_empty() && failed.is_empty() {
                    this.toast_info(if many {
                        "Audit columns are already last in every table."
                    } else {
                        "Audit columns are already last."
                    });
                    cx.notify();
                    return;
                }
                let mut text = format!(
                    "-- Audit columns last, in this order: {}\n\n{}",
                    audit.join(", "),
                    parts.join("\n\n")
                );
                if !failed.is_empty() {
                    text.push_str(&format!("\n\n-- Not read:\n{}", failed.join("\n")));
                }
                if many {
                    text.push_str(&format!(
                        "\n\n-- {} to change, {right} already right.",
                        match parts.len() {
                            1 => "1 table".to_string(),
                            n => format!("{n} tables"),
                        }
                    ));
                }
                text.push('\n');
                let view = cx.entity();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        view.update(cx, |app, cx| app.open_sql_tab_with(Some(text), window, cx));
                    });
                });
            });
        })
        .detach();
    }

    // ---- the list of this database ----

    /// Open the sheet that names this database's audit columns.
    pub(super) fn open_audit_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pool) = &self.pool else {
            return;
        };
        if !pool.engine().reorders_columns() {
            let msg = format!(
                "Reordering columns isn't available for {}.",
                pool.engine().label()
            );
            self.toast_info(msg);
            cx.notify();
            return;
        }
        let list = crate::audit::for_database(&self.audit_scope()).join(", ");
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder(crate::audit::DEFAULT);
            st.set_value(list, window, cx);
            st
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.save_audit_list(false, cx);
            }
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.audit_list = Some((input, sub));
        cx.notify();
    }

    /// Keep what is typed for this database, or (`global`) drop its own
    /// list so the one in Settings counts again.
    fn save_audit_list(&mut self, global: bool, cx: &mut Context<Self>) {
        let Some((input, _)) = self.audit_list.take() else {
            return;
        };
        let scope = self.audit_scope();
        if global {
            crate::audit::set_for_database(&scope, None);
            self.toast(true, "This database uses the audit columns in Settings");
        } else {
            let typed = input.read(cx).value().to_string();
            crate::audit::set_for_database(&scope, Some(&typed));
            self.toast(true, "Audit columns saved for this database");
        }
        cx.notify();
    }

    pub(super) fn render_audit_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((input, _)) = &self.audit_list else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let tint = self.tint();
        let scope = self.audit_scope();
        let own = crate::audit::own_list(&scope).is_some();
        crate::ui::sheet_backdrop(cx)
            .id("audit-backdrop")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.audit_list = None;
                    cx.notify();
                }),
            )
            .child(
                crate::ui::sheet_card(cx)
                    .id("audit-card")
                    .w(px(560.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        crate::ui::sheet_header(
                            crate::ui::icon_tile(IconName::Columns3, None, cx),
                            "Audit Columns",
                            format!("Kept at the end of each table of {scope}, in this order"),
                            tint,
                            cx,
                        )
                        .child(crate::ui::close_button("audit-close").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.audit_list = None;
                                cx.notify();
                            },
                        ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_4()
                            .child(crate::ui::caption("Columns, separated by commas", cx))
                            .child(Input::new(input))
                            .child(div().text_xs().text_color(muted).child(if own {
                                "This database has its own list."
                            } else {
                                "This is the list from Settings; saving keeps one for this database."
                            })),
                    )
                    .child(
                        crate::ui::footer("", cx)
                            .when(own, |d| {
                                d.child(
                                    Button::new("audit-global")
                                        .label("Use Global Default")
                                        .footer()
                                        .outline()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_audit_list(true, cx)
                                        })),
                                )
                            })
                            .child(
                                Button::new("audit-cancel")
                                    .label("Cancel")
                                    .footer()
                                    .outline()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.audit_list = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("audit-save")
                                    .label("Save")
                                    .footer()
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_audit_list(false, cx)
                                    })),
                            ),
                    ),
            )
            .sheet_in("audit-backdrop-in")
            .into_any_element()
    }
}
