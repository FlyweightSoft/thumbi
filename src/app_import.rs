//! File ▸ Import ▸ From CSV / From JSON: a window that shows the file,
//! the table it goes into, which of the file's columns fill which of the
//! table's, and the first rows as they will arrive, before anything is
//! written. The import itself is `objects::import_csv` / `import_json`,
//! given the file rewritten to the chosen columns.

use std::path::PathBuf;

use crate::ui::button::Button;
use crate::ui::icon::Icon;
use crate::ui::icon::IconName;
use crate::ui::menu::PopupMenuItem;
use gpui_kit::component::{Root, TitleBar};
use serde_json::{Map, Value};

use super::*;
use crate::db::GridColumnMeta;

/// What kind of file is being imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    Csv,
    Json,
}

impl FileKind {
    fn label(self) -> &'static str {
        match self {
            FileKind::Csv => "CSV",
            FileKind::Json => "JSON",
        }
    }
}

/// A file read for import: its columns (CSV header, or every key the JSON
/// objects use, in first-seen order) and its rows.
#[derive(Debug)]
pub(super) struct Parsed {
    kind: FileKind,
    columns: Vec<String>,
    csv: Vec<Vec<String>>,
    json: Vec<Map<String, Value>>,
}

impl Parsed {
    fn len(&self) -> usize {
        match self.kind {
            FileKind::Csv => self.csv.len(),
            FileKind::Json => self.json.len(),
        }
    }

    /// A cell as text, for the preview (`None`: it will be NULL).
    fn cell(&self, row: usize, col: usize) -> Option<String> {
        match self.kind {
            FileKind::Csv => self
                .csv
                .get(row)
                .and_then(|r| r.get(col))
                .filter(|f| !f.is_empty())
                .cloned(),
            FileKind::Json => {
                let key = self.columns.get(col)?;
                match self.json.get(row)?.get(key)? {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other => Some(other.to_string()),
                }
            }
        }
    }
}

/// Read a file's columns and rows.
pub(super) fn read_file(kind: FileKind, data: &[u8]) -> Result<Parsed, String> {
    match kind {
        FileKind::Csv => {
            let text = String::from_utf8_lossy(data);
            let text = text.trim_start_matches('\u{feff}');
            let mut records = crate::objects::parse_csv(text).into_iter();
            let columns: Vec<String> = records
                .next()
                .unwrap_or_default()
                .into_iter()
                .map(|c| c.trim().to_string())
                .collect();
            if columns.iter().all(|c| c.is_empty()) {
                return Err("The CSV file has no header line naming its columns.".into());
            }
            let csv = records
                .filter(|r| r.iter().any(|f| !f.is_empty()))
                .collect();
            Ok(Parsed {
                kind,
                columns,
                csv,
                json: Vec::new(),
            })
        }
        FileKind::Json => {
            let json: Vec<Map<String, Value>> = serde_json::from_slice(data).map_err(|e| {
                format!("This isn't a JSON array of objects, one object per row ({e}).")
            })?;
            let mut columns: Vec<String> = Vec::new();
            for row in &json {
                for key in row.keys() {
                    if !columns.contains(key) {
                        columns.push(key.clone());
                    }
                }
            }
            Ok(Parsed {
                kind,
                columns,
                csv: Vec::new(),
                json,
            })
        }
    }
}

/// Letters and digits only, lower case: `Created At` and `created_at` match.
fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// A first guess: each file column goes to the table column of the same
/// name (case, spaces and underscores aside); the rest aren't imported.
pub(super) fn auto_map(file: &[String], table: &[String]) -> Vec<Option<String>> {
    let mut taken: Vec<&String> = Vec::new();
    file.iter()
        .map(|column| {
            let wanted = plain(column);
            let hit = table
                .iter()
                .find(|t| !wanted.is_empty() && plain(t) == wanted && !taken.contains(t))?;
            taken.push(hit);
            Some(hit.clone())
        })
        .collect()
}

/// Why this choice of columns can't be imported, if it can't.
pub(super) fn problem(map: &[Option<String>]) -> Option<String> {
    let chosen: Vec<&String> = map.iter().flatten().collect();
    if chosen.is_empty() {
        return Some("Choose a table column for at least one of the file's columns.".into());
    }
    let twice = chosen
        .iter()
        .find(|c| chosen.iter().filter(|other| other == c).count() > 1)?;
    Some(format!(
        "Two of the file's columns go to “{twice}”. A table column can take only one."
    ))
}

/// Table columns that must have a value and get none from the file.
pub(super) fn unfilled(map: &[Option<String>], table: &[GridColumnMeta]) -> Vec<String> {
    table
        .iter()
        .filter(|c| !c.nullable && c.default.is_none() && !c.is_pk)
        .filter(|c| !map.iter().flatten().any(|m| *m == c.name))
        .map(|c| c.name.clone())
        .collect()
}

fn csv_field(field: &str) -> String {
    let quote =
        field.contains([',', '"', '\n', '\r']) || field.starts_with(' ') || field.ends_with(' ');
    if quote {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// The file with only the chosen columns, named as the table names them:
/// what `objects::import_csv` / `import_json` is given.
pub(super) fn mapped(parsed: &Parsed, map: &[Option<String>]) -> Vec<u8> {
    let chosen: Vec<(usize, &String)> = map
        .iter()
        .enumerate()
        .filter_map(|(ix, to)| to.as_ref().map(|to| (ix, to)))
        .collect();
    match parsed.kind {
        FileKind::Csv => {
            let mut out = chosen
                .iter()
                .map(|(_, to)| csv_field(to))
                .collect::<Vec<_>>()
                .join(",");
            out.push('\n');
            for row in &parsed.csv {
                let line = chosen
                    .iter()
                    .map(|(ix, _)| csv_field(row.get(*ix).map(String::as_str).unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(",");
                out.push_str(&line);
                out.push('\n');
            }
            out.into_bytes()
        }
        FileKind::Json => {
            let rows: Vec<Map<String, Value>> = parsed
                .json
                .iter()
                .map(|row| {
                    chosen
                        .iter()
                        .filter_map(|(ix, to)| {
                            let value = row.get(parsed.columns.get(*ix)?)?;
                            Some(((*to).clone(), value.clone()))
                        })
                        .collect()
                })
                .collect();
            serde_json::to_vec(&rows).unwrap_or_default()
        }
    }
}

fn rows_text(n: usize) -> String {
    format!(
        "{} {}",
        super::fmt_int(n as i64),
        if n == 1 { "row" } else { "rows" }
    )
}

/// The import window among an app's ([`windows::job`]).
const JOB: &str = "file-import";

impl ThumbiApp {
    /// Pick a CSV or JSON file, read it and the table's columns, and open
    /// the import window. Nothing is written until its Import button.
    pub(super) fn open_import(
        &mut self,
        table: String,
        kind: FileKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pool) = self.pool.clone() else {
            return;
        };
        let schema = self.current_schema.clone();
        let conn = self
            .active_conn
            .as_ref()
            .map(|(c, _)| c.name.clone())
            .unwrap_or_default();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            let read = file.clone();
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let data =
                        std::fs::read(&read).map_err(|e| format!("{}: {e}", read.display()))?;
                    read_file(kind, &data)
                })
                .await;
            let columns = crate::db::fetch_columns(&pool, &schema, &table).await;
            let _ = this.update_in(cx, |this, _, cx| match (parsed, columns) {
                (Ok(parsed), Ok(columns)) => {
                    let app = cx.entity();
                    ImportFileWindow::open(
                        app, pool, schema, table, conn, file, parsed, columns, cx,
                    )
                }
                (Err(e), _) | (_, Err(e)) => {
                    this.toast(false, format!("Can't import: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

pub struct ImportFileWindow {
    /// The app whose table it fills.
    app: WeakEntity<ThumbiApp>,
    focus: FocusHandle,
    db: crate::db::Db,
    schema: String,
    table: String,
    conn: String,
    file: PathBuf,
    parsed: Parsed,
    columns: Vec<GridColumnMeta>,
    /// For each of the file's columns: the table column it fills, if any.
    map: Vec<Option<String>>,
    busy: bool,
    notice: Option<(bool, String)>,
    /// The import ran: the button would add the rows a second time.
    done: bool,
}

impl ImportFileWindow {
    #[allow(clippy::too_many_arguments)]
    fn open(
        app: Entity<ThumbiApp>,
        db: crate::db::Db,
        schema: String,
        table: String,
        conn: String,
        file: PathBuf,
        parsed: Parsed,
        columns: Vec<GridColumnMeta>,
        cx: &mut App,
    ) {
        windows::close_job(JOB, app.entity_id(), cx);
        let id = app.entity_id();
        let app = app.downgrade();
        let owner = app.clone();
        let bounds = Bounds::centered(None, size(px(640.), px(640.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(520.), px(440.))),
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..TitleBar::window_options()
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
                    let map = auto_map(&parsed.columns, &names);
                    ImportFileWindow {
                        app,
                        focus: cx.focus_handle(),
                        db,
                        schema,
                        table,
                        conn,
                        file,
                        parsed,
                        columns,
                        map,
                        busy: false,
                        notice: None,
                        done: false,
                    }
                });
                let this = view.downgrade();
                let busy = move |cx: &App| this.upgrade().is_some_and(|v| v.read(cx).busy);
                windows::on_busy(window, busy, cx);
                view.read(cx).focus.clone().focus(window, cx);
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        match result {
            Ok(h) => {
                windows::set_job(JOB, id, h.into(), cx);
                // (It uses that window's connection: they close together.)
                if let Some(app) = owner.upgrade() {
                    windows::attach(h.into(), &app, cx);
                }
            }
            Err(e) => log::warn!("import window failed to open: {e}"),
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.done || self.parsed.len() == 0 {
            return;
        }
        if let Some(why) = problem(&self.map) {
            self.notice = Some((false, why));
            cx.notify();
            return;
        }
        let data = mapped(&self.parsed, &self.map);
        let app = self.app.clone();
        let (db, schema, table, kind) = (
            self.db.clone(),
            self.schema.clone(),
            self.table.clone(),
            self.parsed.kind,
        );
        self.busy = true;
        self.notice = Some((true, "Importing…".into()));
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = match kind {
                FileKind::Csv => crate::objects::import_csv(&db, &schema, &table, data).await,
                FileKind::Json => crate::objects::import_json(&db, &schema, &table, data).await,
            };
            let ok = result.is_ok();
            let _ = weak.update(cx, |this: &mut ImportFileWindow, cx| {
                this.busy = false;
                this.done = ok;
                this.notice = Some(match result {
                    Ok(n) => (
                        true,
                        format!("Imported {} into {}", rows_text(n as usize), this.table),
                    ),
                    Err(e) => (false, format!("Nothing was imported: {e}")),
                });
                cx.notify();
            });
            // The main window shows what arrived.
            let _ = app.update(cx, |app, cx| {
                app.reload_tabs_of(&schema, &table, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_inner(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (bg, fg, muted, border, card) = (
            t.background,
            t.foreground,
            t.muted_foreground,
            t.border,
            t.group_box,
        );
        let (ok_c, err_c, warn_c) = (t.green, t.red, t.yellow);
        let mono = crate::settings::table_font();
        let total = self.parsed.len();
        let file_name = self
            .file
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default();
        let chosen = self.map.iter().flatten().count();
        let skipped = self.map.len() - chosen;
        let trouble = problem(&self.map);
        let missing = unfilled(&self.map, &self.columns);

        let caption = move |text: String| crate::ui::caption_in(text, muted).px_3();
        let hero = crate::ui::hero(
            crate::ui::icon_tile(IconName::HardDriveUpload, None, cx),
            format!("Import into {}", self.table),
            format!("{file_name} · {} · on {}", rows_text(total), self.conn),
            cx,
        );

        // ---- which file column fills which table column ----
        let mut pairs = div().flex().flex_col();
        for (ix, column) in self.parsed.columns.iter().enumerate() {
            let to = self.map[ix].clone();
            let sample = (0..total.min(20)).find_map(|row| self.parsed.cell(row, ix));
            let view = cx.entity();
            let options: Vec<(String, String)> = self
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.sql_type.clone()))
                .collect();
            let current = to.clone();
            let picker = Button::new(("imp-to", ix))
                .small()
                .w_full()
                .label(match &to {
                    Some(name) => name.clone(),
                    None => "Don't Import".to_string(),
                })
                .dropdown_caret(true)
                .disabled(self.busy || self.done)
                .dropdown_menu(move |mut menu, _, _| {
                    for (name, sql_type) in &options {
                        let (v, pick) = (view.clone(), name.clone());
                        menu = menu.item(
                            PopupMenuItem::new(format!("{name}  ·  {sql_type}"))
                                .checked(current.as_deref() == Some(name.as_str()))
                                .on_click(move |_, _, cx| {
                                    v.update(cx, |this, cx| {
                                        this.map[ix] = Some(pick.clone());
                                        this.notice = None;
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    let v = view.clone();
                    menu.separator().item(
                        PopupMenuItem::new("Don't Import")
                            .checked(current.is_none())
                            .on_click(move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    this.map[ix] = None;
                                    this.notice = None;
                                    cx.notify();
                                });
                            }),
                    )
                });
            pairs = pairs.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py(px(5.))
                    .when(ix > 0, |d| d.border_t_1().border_color(border.opacity(0.5)))
                    .when(to.is_none(), |d| d.opacity(0.6))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_family(mono.clone())
                                    .text_color(fg)
                                    .child(if column.is_empty() {
                                        format!("(column {})", ix + 1)
                                    } else {
                                        column.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(crate::ui::zrem(11.))
                                    .text_color(muted)
                                    .child(match sample {
                                        Some(value) => format!("e.g. {value}"),
                                        None => "empty".to_string(),
                                    }),
                            ),
                    )
                    .child(
                        Icon::new(IconName::ArrowRight)
                            .size(px(13.))
                            .text_color(muted),
                    )
                    .child(div().w(px(220.)).flex_none().child(picker)),
            );
        }
        let pairs_card = div()
            .id("imp-pairs")
            .max_h(px(230.))
            .overflow_y_scroll()
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(border)
            .bg(card)
            .child(pairs);

        // ---- the first rows, as they will be imported ----
        let shown: Vec<(usize, String)> = self
            .map
            .iter()
            .enumerate()
            .filter_map(|(ix, to)| to.clone().map(|to| (ix, to)))
            .collect();
        let cell = |text: String, color: Hsla, strong: bool| {
            div()
                .w(px(140.))
                .flex_none()
                .px_2()
                .truncate()
                .text_size(px(12.))
                .font_family(mono.clone())
                .text_color(color)
                .when(strong, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(text)
        };
        let mut table = div().flex().flex_col().child(
            div()
                .flex()
                .h(px(26.))
                .items_center()
                .border_b_1()
                .border_color(border.opacity(0.6))
                .children(shown.iter().map(|(_, to)| cell(to.clone(), fg, true))),
        );
        for row in 0..total.min(5) {
            table = table.child(
                div()
                    .flex()
                    .h(px(24.))
                    .items_center()
                    .children(
                        shown
                            .iter()
                            .map(|(ix, _)| match self.parsed.cell(row, *ix) {
                                Some(value) => cell(value, fg, false),
                                None => cell("NULL".to_string(), muted, false),
                            }),
                    ),
            );
        }
        let preview_card = div()
            .id("imp-preview")
            .overflow_x_scroll()
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(border)
            .bg(card)
            .py_1()
            .child(if shown.is_empty() {
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(muted)
                    .child("No columns chosen yet.")
            } else {
                table
            });

        let summary = if total == 0 {
            "The file has no rows.".to_string()
        } else if self.done {
            format!("{} were added to {}.", rows_text(total), self.table)
        } else {
            let mut text = format!("{} will be added to {}.", rows_text(total), self.table);
            if skipped > 0 {
                text.push_str(&format!(
                    " {skipped} of the file's {} {} not imported.",
                    self.map.len(),
                    if skipped == 1 {
                        "columns is"
                    } else {
                        "columns are"
                    }
                ));
            }
            text
        };
        let warning = (!missing.is_empty() && !self.done).then(|| {
            format!(
                "{} {} a value and the file gives none: the database may refuse the rows.",
                missing.join(", "),
                if missing.len() == 1 { "needs" } else { "need" }
            )
        });

        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .on_action(
                cx.listener(|this, _: &crate::dialog_keys::DialogConfirm, _, cx| this.start(cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar(
                format!("Import from {}", self.parsed.kind.label()),
                cx,
            ))
            .child(
                div()
                    .id("imp-file-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_5()
                    .pt_3()
                    .pb_4()
                    .child(hero)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(caption(format!(
                                "COLUMNS · {chosen} OF {} IMPORTED",
                                self.map.len()
                            )))
                            .child(pairs_card),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(caption(format!(
                                "PREVIEW · FIRST {} AS THEY WILL ARRIVE",
                                rows_text(total.min(5)).to_uppercase()
                            )))
                            .child(preview_card),
                    )
                    .child(div().pt_1().text_sm().text_color(fg).child(summary))
                    .children(warning.map(|text| {
                        div()
                            .flex()
                            .items_start()
                            .gap_1p5()
                            .text_size(px(12.))
                            .text_color(warn_c)
                            .child(Icon::new(IconName::TriangleAlert).size(px(13.)))
                            .child(div().flex_1().min_w_0().child(text))
                    })),
            )
            .child(
                crate::ui::window_footer(cx)
                    .child(div().flex_1().min_w_0().children({
                        // A choice that can't be imported is said before the click.
                        let line = match (&self.notice, &trouble) {
                            (Some(notice), _) => Some(notice.clone()),
                            (None, Some(why)) if total > 0 => Some((false, why.clone())),
                            _ => None,
                        };
                        line.map(|(ok, msg)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(if ok { ok_c } else { err_c })
                                .child(
                                    Icon::new(if ok {
                                        IconName::Check
                                    } else {
                                        IconName::CircleAlert
                                    })
                                    .size(px(12.)),
                                )
                                .child(div().flex_1().min_w_0().child(msg))
                        })
                    }))
                    .child(
                        Button::new("imp-file-cancel")
                            .label(if self.done { "Done" } else { "Cancel" })
                            .footer()
                            // Done is then the only answer left: the main one.
                            .map(|b| if self.done { b.primary() } else { b.outline() })
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .when(!self.done, |d| {
                        d.child(
                            Button::new("imp-file-go")
                                .label(format!(
                                    "Import {} {}",
                                    super::fmt_int(total as i64),
                                    if total == 1 { "Row" } else { "Rows" }
                                ))
                                .footer()
                                .primary()
                                .disabled(total == 0 || self.busy || trouble.is_some())
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        )
                    }),
            )
    }
}

impl Render for ImportFileWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_inner(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{FileKind, auto_map, mapped, problem, read_file, unfilled};
    use crate::db::GridColumnMeta;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_a_csv_header_and_rows_and_guesses_the_columns() {
        let file = "\u{feff}Id,Full Name,note\r\n1,\"Ada, L\",hi\n\n2,Bo,\n";
        let parsed = read_file(FileKind::Csv, file.as_bytes()).unwrap();
        assert_eq!(parsed.columns, ["Id", "Full Name", "note"]);
        // (The blank line isn't a row.)
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed.cell(0, 1).as_deref(), Some("Ada, L"));
        // An empty field arrives as NULL.
        assert_eq!(parsed.cell(1, 2), None);

        let map = auto_map(&parsed.columns, &names(&["id", "full_name", "email"]));
        assert_eq!(map, [Some("id".into()), Some("full_name".into()), None]);
        assert_eq!(problem(&map), None);

        // Only the chosen columns, under the table's names, quoted as needed.
        let out = String::from_utf8(mapped(&parsed, &map)).unwrap();
        assert_eq!(out, "id,full_name\n1,\"Ada, L\"\n2,Bo\n");
    }

    #[test]
    fn reads_json_objects_and_renames_their_keys() {
        let file = br#"[{"a":1,"b":"x"},{"b":null,"c":true}]"#;
        let parsed = read_file(FileKind::Json, file).unwrap();
        assert_eq!(parsed.columns, ["a", "b", "c"]);
        assert_eq!(parsed.cell(0, 0).as_deref(), Some("1"));
        assert_eq!(parsed.cell(1, 1), None);
        let map = vec![Some("id".to_string()), None, Some("ok".to_string())];
        let out: serde_json::Value = serde_json::from_slice(&mapped(&parsed, &map)).unwrap();
        assert_eq!(out, serde_json::json!([{"id": 1}, {"ok": true}]));
        assert!(read_file(FileKind::Json, b"{}").is_err());
        assert!(read_file(FileKind::Csv, b"").is_err());
    }

    #[test]
    fn says_what_stops_an_import_and_what_is_left_empty() {
        assert!(problem(&[None, None]).unwrap().contains("at least one"));
        let twice = [Some("id".to_string()), Some("id".to_string())];
        assert!(problem(&twice).unwrap().contains("“id”"));
        // Each table column is offered once by the first guess.
        assert_eq!(
            auto_map(&names(&["id", "ID"]), &names(&["id"])),
            [Some("id".to_string()), None]
        );

        let col = |name: &str, nullable: bool, default: Option<&str>, is_pk: bool| GridColumnMeta {
            name: name.into(),
            pg_type: String::new(),
            sql_type: String::new(),
            nullable,
            default: default.map(String::from),
            comment: None,
            is_pk,
            foreign_key: None,
            enum_values: Vec::new(),
        };
        let table = [
            col("id", false, None, true),
            col("name", false, None, false),
            col("made", false, Some("now()"), false),
            col("note", true, None, false),
        ];
        assert_eq!(unfilled(&[Some("note".into())], &table), ["name"]);
        assert!(unfilled(&[Some("name".into())], &table).is_empty());
    }
}
