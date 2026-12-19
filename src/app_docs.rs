//! The JSON view of a data tab (child module of `app`): the grid's page as
//! whole documents, for the document stores (MongoDB, Firestore).
//!
//! It is the Data view shown another way, not a view of its own: the same
//! filter, order and page as the grid, read again as documents whenever the
//! grid reloads, so the two always show the same rows.
//!
//! Where the driver can write documents back ([`Driver::edits_documents`],
//! MongoDB) the text is editable: the bottom bar says what the edit comes
//! to ([`edited`]) and saves it; until then the page is not read again.
//!
//! [`Driver::edits_documents`]: crate::drivers::Driver::edits_documents

use gpui_kit::component::input::{Editor, EditorState, InputEvent};

use crate::drivers::WindowReq;
use crate::engine::Engine;

use super::*;

/// What a JSON view shows: (schema, table, the grid load it was read
/// after, offset, limit).
pub(super) type DocsKey = (String, String, u64, i64, i64);

/// The page a JSON view was given: its documents and their text.
pub(super) struct Loaded {
    docs: Vec<serde_json::Value>,
    text: String,
    /// What the text comes to since it was edited away from `text` (see
    /// [`edited`]); worked out when the text changes, not when it is drawn.
    edit: Option<Result<std::sync::Arc<Edit>, String>>,
}

/// Documents a page of the JSON view holds unless the Limit was set by
/// hand: the whole page is one text, so it is kept well under the grid's.
const JSON_PAGE: i64 = 100;

impl ThumbiApp {
    /// Do this connection's tables hold documents?
    pub(super) fn has_json_view(&self) -> bool {
        self.pool
            .as_ref()
            .is_some_and(|p| matches!(p.engine(), Engine::MongoDb | Engine::Firestore))
    }

    /// The bottom bar's Table | JSON switch.
    pub(super) fn set_tab_json(&mut self, ix: usize, on: bool, cx: &mut Context<Self>) {
        let clean = self.tab_pending(ix, cx) == 0 && !self.docs_dirty(ix, cx);
        let Some(g) = self.grid_tab_mut(ix) else {
            return;
        };
        let was = std::mem::replace(&mut g.as_json, on);
        // Read again when it is shown again.
        g.json_key = None;
        // The default page is the view's own: the grid's is too much text
        // (a Limit set by hand stays; so does a page with unsaved changes).
        let state = g.state.clone();
        let (from, to) = if on {
            (grid::PAGE_LIMIT, JSON_PAGE)
        } else {
            (JSON_PAGE, grid::PAGE_LIMIT)
        };
        if was != on && clean && state.read(cx).delegate().page_limit == from {
            state.update(cx, |st, _| {
                let d = st.delegate_mut();
                d.page_limit = to;
                d.page_offset -= d.page_offset % to;
            });
            grid::reload(&state, cx);
        }
        cx.notify();
    }

    /// The JSON view's text changed: work out what the edit comes to.
    fn docs_changed(&mut self, state: EntityId, cx: &mut Context<Self>) {
        let Some(g) = self.tabs.iter_mut().find_map(|t| match t {
            WorkspaceTab::Grid(g) if g.state.entity_id() == state => Some(g),
            _ => None,
        }) else {
            return;
        };
        let (Some(editor), Some(base)) = (&g.json, &mut g.json_base) else {
            return;
        };
        let text = editor.read(cx).value();
        let inside = crate::nested::is_nested(&g.table.name);
        base.edit = (text.as_ref() != base.text)
            .then(|| edited(&base.docs, &text, inside).map(std::sync::Arc::new));
        cx.notify();
    }

    /// Called every frame: read a JSON view's documents again when its grid
    /// shows another page or was reloaded.
    pub(super) fn sync_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        for ix in 0..self.tabs.len() {
            let Some(g) = self.grid_tab(ix) else { continue };
            if !g.as_json {
                continue;
            }
            let d = g.state.read(cx).delegate();
            let key: DocsKey = (
                d.schema.clone(),
                d.table.clone(),
                d.loads,
                d.page_offset,
                d.page_limit,
            );
            if g.json_key.as_deref() == Some(&key) || self.docs_dirty(ix, cx) {
                continue;
            }
            let editable = d.editable && pool.driver().edits_documents();
            let req = WindowReq {
                schema: d.schema.clone(),
                table: d.table.clone(),
                filter: d.filter.clone(),
                order_by: d.order_by(),
                with_key: false,
                limit: d.page_limit,
                offset: d.page_offset,
            };
            let state = g.state.entity_id();
            let editor = g.json.clone().unwrap_or_else(|| {
                let editor = cx.new(|cx| {
                    let mut st = EditorState::new(window, cx)
                        .language("json")
                        .line_number(true)
                        .soft_wrap(false);
                    st.set_readonly(true, cx);
                    st
                });
                cx.subscribe(&editor, move |this, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        this.docs_changed(state, cx);
                    }
                })
                .detach();
                editor
            });
            if let Some(g) = self.grid_tab_mut(ix) {
                g.json = Some(editor.clone());
                g.json_key = Some(Box::new(key.clone()));
            }
            let driver = pool.clone();
            cx.spawn_in(window, async move |this, cx| {
                let docs = driver.driver().documents(req).await;
                let _ = this.update_main(cx, |this, window, cx| {
                    // The tab may have moved on to another page meanwhile.
                    let current = this.tabs.iter().any(|t| {
                        matches!(t, WorkspaceTab::Grid(g)
                            if g.state.entity_id() == state && g.json_key.as_deref() == Some(&key))
                    });
                    if !current {
                        return;
                    }
                    let (text, base) = match docs {
                        Ok(docs) => {
                            let text = documents_text(&docs);
                            let base = Loaded {
                                docs,
                                text: text.clone(),
                                edit: None,
                            };
                            (text, Some(Box::new(base)))
                        }
                        Err(e) => (e, None),
                    };
                    let readonly = !editable || base.is_none();
                    if let Some(g) = this.tabs.iter_mut().find_map(|t| match t {
                        WorkspaceTab::Grid(g) if g.state.entity_id() == state => Some(g),
                        _ => None,
                    }) {
                        g.json_base = base;
                    }
                    editor.update(cx, |st, cx| {
                        st.set_readonly(false, cx);
                        st.set_value(text, window, cx);
                        st.set_readonly(readonly, cx);
                    });
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Was the tab's JSON view edited since its page was read?
    pub(super) fn docs_dirty(&self, ix: usize, _cx: &App) -> bool {
        self.docs_edit(ix).is_some()
    }

    /// What the edit of the tab's JSON view comes to (see [`edited`]).
    fn docs_edit(&self, ix: usize) -> Option<Result<std::sync::Arc<Edit>, String>> {
        self.grid_tab(ix)?.json_base.as_ref()?.edit.clone()
    }

    /// Put the page back as it was read.
    pub(super) fn discard_docs(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(g) = self.grid_tab_mut(ix)
            && let (Some(editor), Some(base)) = (g.json.clone(), &mut g.json_base)
        {
            base.edit = None;
            let text = base.text.clone();
            editor.update(cx, |st, cx| st.set_value(text, window, cx));
        }
        cx.notify();
    }

    /// Write the edited page back, then read it (and the grid) again.
    /// Deleting documents is asked about first, as is every save in safe
    /// mode (`confirmed`: the answer was yes).
    pub(super) fn save_docs(
        &mut self,
        ix: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(pool), Some(edit)) = (self.pool.clone(), self.docs_edit(ix)) else {
            return;
        };
        let edit = match edit {
            Ok(edit) => edit,
            Err(e) => {
                self.toast(false, e);
                cx.notify();
                return;
            }
        };
        if self.saving {
            return;
        }
        if !confirmed && (edit.removed > 0 || crate::settings::get().confirm_save) {
            let answer = window.prompt(
                PromptLevel::Info,
                "Save the edited documents to the database?",
                Some(&edit.summary()),
                &["Save", "Cancel"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                if answer.await == Ok(0) {
                    let _ = this.update_main(cx, |this, window, cx| {
                        this.save_docs(ix, true, window, cx);
                    });
                }
            })
            .detach();
            return;
        }
        let Some(g) = self.grid_tab(ix) else { return };
        let (Some(editor), Some(base)) = (g.json.clone(), &g.json_base) else {
            return;
        };
        let (state, before) = (g.state.clone(), base.docs.clone());
        let (schema, table) = {
            let d = state.read(cx).delegate();
            (d.schema.clone(), d.table.clone())
        };
        let text = editor.read(cx).value().to_string();
        self.saving = true;
        self.status_line = "Saving documents…".into();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let t0 = std::time::Instant::now();
            let result = pool
                .driver()
                .save_documents(schema, table, before, edit.docs.clone())
                .await;
            let ms = t0.elapsed().as_millis();
            let _ = this.update_main(cx, |this, _, cx| {
                this.saving = false;
                this.status_line.clear();
                match result {
                    Ok(n) => {
                        // What was saved is the page now; the grid's reload
                        // has it read again.
                        if let Some(g) = this.tabs.iter_mut().find_map(|t| match t {
                            WorkspaceTab::Grid(g) if g.state.entity_id() == state.entity_id() => {
                                Some(g)
                            }
                            _ => None,
                        }) {
                            g.json_base = Some(Box::new(Loaded {
                                docs: edit.docs.clone(),
                                text,
                                edit: None,
                            }));
                            g.json_key = None;
                        }
                        grid::reload(&state, cx);
                        this.toast(
                            true,
                            format!(
                                "Saved — {n} document{} written · {ms} ms",
                                if n == 1 { "" } else { "s" }
                            ),
                        );
                    }
                    Err(e) => this.toast(false, format!("Save failed: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Beside the Table | JSON switch while the JSON view has unsaved
    /// edits: what they come to (or why the text cannot be saved), Discard
    /// and Save.
    pub(super) fn render_docs_pending(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let edit = self
            .grid_tab(ix)
            .filter(|g| g.as_json)
            .and_then(|_| self.docs_edit(ix))?;
        let t = cx.theme();
        let (muted, danger) = (t.muted_foreground, t.danger);
        let ok = edit.is_ok();
        let note = match &edit {
            Ok(edit) => edit.summary(),
            Err(e) => e.clone(),
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .text_color(if ok { muted } else { danger })
                        .child(note),
                )
                .child(
                    super::edit::pill("docs-discard", "Discard", false, cx).on_click(
                        cx.listener(move |this, _, window, cx| this.discard_docs(ix, window, cx)),
                    ),
                )
                .when(ok, |this| {
                    this.child(super::edit::pill("docs-save", "Save", true, cx).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.save_docs(ix, false, window, cx)
                        }),
                    ))
                })
                .into_any_element(),
        )
    }

    /// The JSON view of a tab, when that is what it shows.
    pub(super) fn render_docs(&self, g: &DataTab) -> Option<AnyElement> {
        let editor = g.json.as_ref().filter(|_| g.as_json)?;
        Some(
            Editor::new(editor)
                .bordered(false)
                .h_full()
                .into_any_element(),
        )
    }

    /// Table | JSON, beside the bottom bar's view switch.
    pub(super) fn render_json_switch(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (border, muted, fg) = (t.border, t.muted_foreground, t.foreground);
        let as_json = self.grid_tab(ix).is_some_and(|g| g.as_json);
        let seg = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            let active = as_json == on;
            div()
                .id(id)
                .px_3()
                .h_full()
                .flex()
                .items_center()
                .text_caption()
                .text_color(if active { fg } else { muted })
                .when(active, |this| this.bg(muted.opacity(0.18)))
                .hover(|this| this.bg(muted.opacity(0.08)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab_json(ix, on, cx)))
        };
        div()
            .flex()
            .flex_row()
            .h(px(crate::settings::row_h()))
            .rounded(crate::theme::RADIUS_MD)
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .child(seg("tab-data-table", "Table", false, cx))
            .child(div().w(px(1.)).h_full().bg(border))
            .child(seg("tab-data-json", "JSON", true, cx))
            .into_any_element()
    }
}

/// A page of documents as text: one JSON array, a document per item.
fn documents_text(docs: &[serde_json::Value]) -> String {
    serde_json::to_string_pretty(docs).unwrap_or_default()
}

/// An edited page: its documents, and how they differ from the page read.
#[derive(Debug, PartialEq)]
struct Edit {
    docs: Vec<serde_json::Value>,
    changed: usize,
    added: usize,
    removed: usize,
}

impl Edit {
    /// "2 changed · 1 new · 1 deleted"
    fn summary(&self) -> String {
        let parts: Vec<String> = [
            (self.changed, "changed"),
            (self.added, "new"),
            (self.removed, "deleted"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        if parts.is_empty() {
            "No changes".into()
        } else {
            parts.join(" · ")
        }
    }
}

/// Read an edited page against the one it was (`before`). Documents go by
/// their `_id`: one with another body is changed, one with a new `_id` (or
/// none) is new, and one no longer there is deleted. `inside` a document
/// the page is a single value (a list's items, or one object), so any
/// difference is one change. `Err`: why the text cannot be saved.
fn edited(before: &[serde_json::Value], text: &str, inside: bool) -> Result<Edit, String> {
    use serde_json::Value;
    let docs = match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(docs)) => docs,
        Ok(_) => return Err("The page is one list: [ {…}, {…} ]".into()),
        Err(e) => return Err(format!("Not valid JSON — {e}")),
    };
    let mut edit = Edit {
        docs,
        changed: 0,
        added: 0,
        removed: 0,
    };
    if inside {
        edit.changed = (edit.docs != before) as usize;
        return Ok(edit);
    }
    let id = |d: &Value| d.get("_id").filter(|v| !v.is_null()).map(Value::to_string);
    let mut seen = std::collections::HashSet::new();
    for doc in &edit.docs {
        if !doc.is_object() {
            return Err("Every item of the list has to be a document: {…}".into());
        }
        let was = id(doc).and_then(|key| {
            let was = before.iter().find(|b| id(b).as_ref() == Some(&key));
            seen.insert(key);
            was
        });
        match was {
            Some(was) if was == doc => {}
            Some(_) => edit.changed += 1,
            None => edit.added += 1,
        }
    }
    edit.removed = before
        .iter()
        .filter(|b| id(b).is_some_and(|key| !seen.contains(&key)))
        .count();
    Ok(edit)
}

#[cfg(test)]
mod tests {
    // (Not `super::*`: the app's prelude has a `test` macro of its own.)
    use super::{documents_text, edited};
    use serde_json::json;

    #[test]
    fn an_edited_page_is_read_against_the_page_it_was() {
        let before = vec![json!({"_id": 1, "n": "a"}), json!({"_id": 2, "n": "b"})];
        let read = |text: &str| edited(&before, text, false);
        // Changed, new (another _id, or none) and deleted go by `_id`.
        let e = read(r#"[{"_id": 1, "n": "A"}, {"_id": 3}, {"n": "c"}]"#).unwrap();
        assert_eq!((e.changed, e.added, e.removed), (1, 2, 1));
        assert_eq!(e.summary(), "1 changed · 2 new · 1 deleted");
        // Layout alone is no change.
        let e = read(r#"[{"_id":1,"n":"a"},{"_id":2,"n":"b"}]"#).unwrap();
        assert_eq!(e.summary(), "No changes");
        assert!(read("[{").unwrap_err().starts_with("Not valid JSON"));
        assert!(read("{}").is_err());
        assert!(read("[1]").is_err());
        // Inside a document the page is one value: any difference is one change.
        let e = edited(&[json!(1), json!(2)], "[1, 2, 3]", true).unwrap();
        assert_eq!((e.changed, e.added, e.removed), (1, 0, 0));
    }

    #[test]
    fn a_page_is_one_array_with_fields_in_document_order() {
        let text = documents_text(&[json!({"_id": 1, "name": {"first": "Asha"}})]);
        assert_eq!(
            text,
            "[\n  {\n    \"_id\": 1,\n    \"name\": {\n      \"first\": \"Asha\"\n    }\n  }\n]"
        );
        assert_eq!(documents_text(&[]), "[]");
    }
}
