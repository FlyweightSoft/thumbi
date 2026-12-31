//! Triggers and DDL views of a table tab (bottom bar "Triggers" / "DDL").

use super::*;
use crate::objects::{ObjKind, Script};

impl ThumbiApp {
    /// DDL view: the table's full `CREATE` statement, read-only (selectable,
    /// copyable), re-read each time the view opens.
    pub(super) fn load_ddl(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(tab)) = (self.pool.clone(), self.grid_tab(ix)) else {
            return;
        };
        let (schema, name) = (tab.table.schema.clone(), tab.table.name.clone());
        let kind = match tab.table.kind {
            TableKind::View => ObjKind::View,
            TableKind::MaterializedView => ObjKind::MatView,
            _ => ObjKind::Table,
        };
        let editor = match tab.ddl.clone() {
            Some(e) => e,
            None => {
                let e = cx.new(|cx| {
                    let mut st = gpui_kit::component::input::EditorState::new(window, cx)
                        .language("sql")
                        .line_number(true)
                        .soft_wrap(false);
                    st.set_readonly(true, cx);
                    st
                });
                if let Some(t) = self.grid_tab_mut(ix) {
                    t.ddl = Some(e.clone());
                }
                e
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let text = crate::objects::script(&pool, kind, &schema, &name, Script::Create).await;
            let _ = this.update_main(cx, |this, window, cx| {
                match text {
                    Ok(sql) => editor.update(cx, |st, cx| {
                        st.set_readonly(false, cx);
                        st.set_value(sql, window, cx);
                        st.set_readonly(true, cx);
                    }),
                    Err(e) => this.toast(false, format!("DDL: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Triggers view: the table's triggers, re-read each time it opens.
    pub(super) fn load_triggers(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(pool), Some(tab)) = (self.pool.clone(), self.grid_tab(ix)) else {
            return;
        };
        let (schema, table) = (tab.table.schema.clone(), tab.table.name.clone());
        let st = match tab.triggers.clone() {
            Some(st) => st,
            None => {
                let st = crate::sql::new_result_state(window, cx);
                st.update(cx, |s, _| {
                    let d = s.delegate_mut();
                    d.empty_text = "No triggers yet".into();
                    d.empty_hint = Some((
                        IconName::Zap,
                        "A trigger runs by itself when rows are added, changed or deleted. “+ Trigger” below writes one to start from."
                            .into(),
                    ));
                });
                if let Some(t) = self.grid_tab_mut(ix) {
                    t.triggers = Some(st.clone());
                }
                st
            }
        };
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let rows = db::fetch_triggers(&pool, &schema, &table).await;
            let _ = weak.update(cx, |this: &mut ThumbiApp, cx| {
                match rows {
                    Ok(rows) => {
                        let n = rows.len();
                        // Headers in plain words, not the catalog's names.
                        let cols: Vec<crate::sql::QCol> = if rows.is_empty() {
                            ["Name", "When", "Event", "Runs For", "Definition"]
                                .iter()
                                .map(|c| crate::sql::QCol {
                                    name: c.to_string(),
                                    right: false,
                                })
                                .collect()
                        } else {
                            crate::sql::infer_columns(&rows)
                                .into_iter()
                                .map(|mut c| {
                                    c.name = trigger_heading(&c.name);
                                    c
                                })
                                .collect()
                        };
                        st.update(cx, |s, cx| {
                            s.delegate_mut().set_result(
                                pool.dialect(),
                                cols,
                                crate::sql::rows_to_vec(rows),
                                None,
                            );
                            s.refresh(cx);
                            cx.notify();
                        });
                        if let Some(t) = this.grid_tab_mut(ix) {
                            t.trigger_count = Some(n);
                        }
                    }
                    Err(e) => this.toast(false, format!("Triggers: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "+ Trigger": a function + trigger template in a query tab.
    pub(super) fn new_trigger_editor(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.grid_tab(ix) else { return };
        let dialect = tab.state.read(cx).delegate().pool.dialect();
        let q = |n: &str| dialect.quote(n);
        let (schema, table) = (tab.table.schema.clone(), tab.table.name.clone());
        // MySQL and MariaDB have no trigger functions: the body is in the
        // trigger itself.
        let mysql = self.pool.as_ref().is_some_and(|p| {
            matches!(
                p.engine(),
                crate::engine::Engine::MySql | crate::engine::Engine::MariaDb
            )
        });
        if mysql {
            let sql =
                mysql_trigger_template(&q(&format!("{table}_trigger")), &q(&schema), &q(&table));
            self.open_sql_tab_with(Some(sql), window, cx);
            return;
        }
        if dialect == crate::engine::Dialect::Sqlite {
            let sql = format!(
                "-- Runs for every row that is added (NEW is the row). Change AFTER / INSERT and\n-- the statement between BEGIN and END to what the trigger should do.\nCREATE TRIGGER {}.{}\nAFTER INSERT ON {}\nFOR EACH ROW\nBEGIN\n    SELECT NEW.rowid;\nEND;",
                q(&schema),
                q(&format!("{table}_trigger")),
                q(&table)
            );
            self.open_sql_tab_with(Some(sql), window, cx);
            return;
        }
        let func = format!("{}.{}", q(&schema), q(&format!("{table}_trigger_fn")));
        let sql = format!(
            "CREATE OR REPLACE FUNCTION {func}()\nRETURNS trigger\nLANGUAGE plpgsql\nAS $$\nBEGIN\n    RETURN NEW;\nEND;\n$$;\n\nCREATE TRIGGER {}\nBEFORE INSERT OR UPDATE ON {}.{}\nFOR EACH ROW EXECUTE FUNCTION {func}();",
            q(&format!("{table}_trigger")),
            q(&schema),
            q(&table),
        );
        self.open_sql_tab_with(Some(sql), window, cx);
    }
}

/// A catalog column of the trigger list, as its heading on screen.
fn trigger_heading(column: &str) -> String {
    match column {
        "trigger_name" => "Name",
        "timing" => "When",
        "event" => "Event",
        "level" => "Runs For",
        "function" => "Function",
        "enabled" => "Enabled",
        "definition" => "Definition",
        other => return other.to_string(),
    }
    .to_string()
}

/// "+ Trigger" on MySQL / MariaDB: one statement that runs as it is, with
/// the parts to change named in comments.
fn mysql_trigger_template(trigger: &str, schema: &str, table: &str) -> String {
    format!(
        "-- Runs for every row, before it is added. Change BEFORE / INSERT and the\n-- last line to what the trigger should do (NEW is the row being written).\nCREATE TRIGGER {schema}.{trigger}\nBEFORE INSERT ON {schema}.{table}\nFOR EACH ROW\nSET @last_written = NOW();"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn trigger_headings_are_plain_words() {
        assert_eq!(super::trigger_heading("trigger_name"), "Name");
        assert_eq!(super::trigger_heading("level"), "Runs For");
        assert_eq!(super::trigger_heading("something_new"), "something_new");
    }

    #[test]
    fn mysql_trigger_template_is_one_statement() {
        let sql = super::mysql_trigger_template("`t_trigger`", "`shop`", "`t`");
        assert!(sql.contains("CREATE TRIGGER `shop`.`t_trigger`"));
        assert!(sql.contains("ON `shop`.`t`"));
        assert_eq!(crate::db::split_statements(&sql).len(), 1);
    }
}
