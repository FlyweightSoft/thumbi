//! File ▸ Import ▸ From JSON on a Firestore connection: a typed export
//! (see `drivers::firestore::transfer`) back into this project or another.
//! The window says what the file holds and how many documents it will
//! write, asks what to do with documents that are already there, then
//! writes in batches with a count and a Stop button.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Root, TitleBar};

use super::*;
use crate::drivers::firestore::Firestore;
use crate::drivers::firestore::transfer::{Conflict, FileInfo, ImportStats, Progress};

/// The import window among an app's ([`windows::job`]).
const JOB: &str = "firestore-import";

impl ThumbiApp {
    /// Pick an export file, look at it, and open the import window.
    /// `into`: the collection to offer as the destination (else the file's).
    pub(super) fn import_firestore(
        &mut self,
        into: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fs) = self
            .pool
            .as_ref()
            .and_then(|p| p.driver().firestore().cloned())
        else {
            return;
        };
        let database = self.current_schema.clone();
        let conn = self
            .active_conn
            .as_ref()
            .map(|(c, _)| c.name.clone())
            .unwrap_or_default();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // Counting the documents reads the whole file once.
            let file = path.clone();
            let info = cx
                .background_executor()
                .spawn(async move { crate::drivers::firestore::transfer::inspect(&file) })
                .await;
            let _ = this.update_in(cx, |this, _, cx| match info {
                Ok(info) => {
                    ImportWindow::open(cx.entity(), fs, database, conn, path, info, into, cx)
                }
                Err(e) => {
                    this.toast(false, format!("Import failed: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Show what an import wrote: the collection list and the open grids.
    fn after_firestore_import(&mut self, cx: &mut Context<Self>) {
        let schema = self.current_schema.clone();
        self.fetch_objects_for(&schema, cx);
        for tab in &self.tabs {
            if let WorkspaceTab::Grid(g) = tab {
                grid::reload(&g.state, cx);
            }
        }
        cx.notify();
    }
}

pub struct ImportWindow {
    /// The app whose collections it fills.
    app: WeakEntity<ThumbiApp>,
    focus: FocusHandle,
    fs: Firestore,
    database: String,
    conn: String,
    file: PathBuf,
    info: FileInfo,
    /// The collection the file's documents go under.
    target: Entity<InputState>,
    conflict: Conflict,
    busy: bool,
    progress: Option<Arc<Progress>>,
    notice: Option<(bool, String)>,
    /// The last run, for the summary under the options.
    last: Option<ImportStats>,
}

fn count(n: u64) -> String {
    let word = if n == 1 { "document" } else { "documents" };
    format!("{} {word}", super::fmt_int(n as i64))
}

impl ImportWindow {
    #[allow(clippy::too_many_arguments)]
    fn open(
        app: Entity<ThumbiApp>,
        fs: Firestore,
        database: String,
        conn: String,
        file: PathBuf,
        info: FileInfo,
        into: Option<String>,
        cx: &mut App,
    ) {
        windows::close_job(JOB, app.entity_id(), cx);
        let id = app.entity_id();
        let app = app.downgrade();
        let owner = app.clone();
        let bounds = Bounds::centered(None, size(px(540.), px(620.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(480.), px(440.))),
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..TitleBar::window_options()
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    let start = into
                        .filter(|_| !info.header.root.is_empty())
                        .unwrap_or_else(|| info.header.root.clone());
                    let target = cx.new(|cx| {
                        let mut st = InputState::new(window, cx).placeholder("users");
                        st.set_value(start, window, cx);
                        st
                    });
                    ImportWindow {
                        app,
                        focus: cx.focus_handle(),
                        fs,
                        database,
                        conn,
                        file,
                        info,
                        target,
                        conflict: Conflict::Skip,
                        busy: false,
                        progress: None,
                        notice: None,
                        last: None,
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

    /// `project · database`, with "(emulator)" where that is what it is.
    fn destination(&self) -> String {
        format!(
            "{} · {}{}",
            self.fs.project(),
            self.database,
            if self.fs.is_emulator() {
                " (emulator)"
            } else {
                ""
            }
        )
    }

    /// Does the file come from another project or database than this one?
    fn moves(&self) -> bool {
        self.info.header.project != self.fs.project() || self.info.header.database != self.database
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.info.documents == 0 {
            return;
        }
        let rooted = !self.info.header.root.is_empty();
        let target = self
            .target
            .read(cx)
            .value()
            .trim()
            .trim_matches('/')
            .to_string();
        if rooted && (target.is_empty() || target.split('/').count().is_multiple_of(2)) {
            self.notice = Some((
                false,
                "Name the collection to import into, such as users or users/ada/orders.".into(),
            ));
            cx.notify();
            return;
        }
        // Safe mode asks before writes; a real project is asked about
        // whenever destructive statements are.
        let prefs = crate::settings::get();
        let live = !self.fs.is_emulator();
        let ask = prefs.confirm_save || (live && prefs.confirm_destructive);
        let n = self.info.documents;
        let answer = ask.then(|| {
            let (level, what) = match self.conflict {
                Conflict::Skip => (
                    PromptLevel::Info,
                    "Documents that already exist are left as they are.",
                ),
                Conflict::Merge => (
                    PromptLevel::Warning,
                    "Documents that already exist get the file's fields; their other fields \
                     stay. This can't be undone.",
                ),
                Conflict::Overwrite => (
                    PromptLevel::Warning,
                    "Documents that already exist are replaced by the file's. This can't be \
                     undone.",
                ),
            };
            crate::dialog_keys::confirm(
                window,
                if live { level } else { PromptLevel::Info },
                &format!("Write up to {} to {}?", count(n), self.destination()),
                Some(&format!("{what}\n\n(Safe mode — Settings ▸ Safe Mode)")),
                "Import",
                cx,
            )
        });
        let progress: Arc<Progress> = Arc::default();
        let app = self.app.clone();
        let (fs, database, file, conflict) = (
            self.fs.clone(),
            self.database.clone(),
            self.file.clone(),
            self.conflict,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if let Some(answer) = answer
                && !answer.await
            {
                return;
            }
            let _ = weak.update(cx, |this: &mut ImportWindow, cx| {
                this.busy = true;
                this.last = None;
                this.progress = Some(progress.clone());
                this.notice = Some((true, "Importing…".into()));
                cx.notify();
            });
            {
                let (weak, progress) = (weak.clone(), progress.clone());
                cx.spawn(async move |cx: &mut AsyncApp| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(200))
                            .await;
                        let done = progress.done.load(Ordering::Relaxed);
                        let going = weak
                            .update(cx, |this: &mut ImportWindow, cx| {
                                if this.busy {
                                    this.notice = Some((
                                        true,
                                        format!(
                                            "Importing… {} of {}",
                                            super::fmt_int(done as i64),
                                            super::fmt_int(n as i64)
                                        ),
                                    ));
                                    cx.notify();
                                }
                                this.busy
                            })
                            .unwrap_or(false);
                        if !going {
                            break;
                        }
                    }
                })
                .detach();
            }
            let run = progress.clone();
            let result = crate::db::run_db(async move {
                fs.import_typed(&database, file, rooted.then_some(target), conflict, run)
                    .await
            })
            .await;
            let _ = weak.update(cx, |this: &mut ImportWindow, cx| {
                this.busy = false;
                this.progress = None;
                this.notice = Some(match &result {
                    Ok(s) if s.cancelled => (
                        false,
                        format!(
                            "Stopped; {} written are kept.",
                            super::fmt_int(s.written as i64)
                        ),
                    ),
                    Ok(s) if s.failed > 0 => (
                        false,
                        format!(
                            "{} written, {} refused: {}",
                            count(s.written),
                            super::fmt_int(s.failed as i64),
                            s.first_error.clone().unwrap_or_default()
                        ),
                    ),
                    Ok(s) => (true, format!("Imported {}", count(s.written))),
                    Err(e) => (false, format!("Import failed: {e}")),
                });
                this.last = result.ok();
                cx.notify();
            });
            // The main window shows what arrived.
            let _ = app.update(cx, |app, cx| app.after_firestore_import(cx));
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
        let (ok_c, err_c) = (t.green, t.red);
        let h = &self.info.header;
        let n = self.info.documents;
        let rooted = !h.root.is_empty();

        let row = |name: &str, value: AnyElement| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(crate::ui::FIELD_LABEL_W))
                        .flex_none()
                        .pt(px(3.))
                        .text_right()
                        .text_sm()
                        .text_color(fg)
                        .child(name.to_string()),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let text = |s: String| {
            div()
                .pt(px(3.))
                .text_sm()
                .text_color(fg)
                .child(s)
                .into_any_element()
        };
        let note = |s: String| div().text_caption().text_color(muted).child(s);

        let what = match h.kind.as_str() {
            "group" => "every collection of one name".to_string(),
            "document" => format!("one document of {}", h.root),
            _ => format!("the collection {}", h.root),
        };
        let holds = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div().pt(px(3.)).text_sm().text_color(fg).truncate().child(
                    self.file
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_default(),
                ),
            )
            .child(note(format!(
                "{}: {what}{}, from {} · {}",
                count(n),
                if h.subcollections {
                    " with its subcollections"
                } else {
                    ""
                },
                h.project,
                h.database
            )))
            .into_any_element();

        let into = if rooted {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Input::new(&self.target).disabled(self.busy))
                .child(note(
                    "The collection the documents go under. Change it to import a copy \
                     beside the original."
                        .into(),
                ))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(text("Their original paths".into()))
                .child(note(
                    "This file holds documents from several collections, so each goes back \
                     where it was."
                        .into(),
                ))
                .into_any_element()
        };

        let mut modes = crate::ui::segmented(cx);
        for (label, mode) in [
            ("Skip", Conflict::Skip),
            ("Overwrite", Conflict::Overwrite),
            ("Merge", Conflict::Merge),
        ] {
            let active = self.conflict == mode;
            modes = modes.child(
                crate::ui::segment(
                    SharedString::from(format!("imp-mode-{label}")),
                    label,
                    active,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.busy {
                        this.conflict = mode;
                        cx.notify();
                    }
                })),
            );
        }
        let (explain, total) = match self.conflict {
            Conflict::Skip => (
                "A document that already exists is left exactly as it is.",
                format!(
                    "Up to {} will be written; existing ones are skipped.",
                    count(n)
                ),
            ),
            Conflict::Overwrite => (
                "A document that already exists is replaced by the file's: fields it has \
                 that the file doesn't are removed.",
                format!("{} will be written.", count(n)),
            ),
            Conflict::Merge => (
                "A document that already exists gets the file's fields; fields the file \
                 doesn't have stay.",
                format!("{} will be written.", count(n)),
            ),
        };
        let existing = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().flex().child(modes))
            .child(note(explain.into()))
            .into_any_element();

        let refs = if self.moves() {
            format!(
                "References to documents in {} · {} are pointed at the same paths in {}. \
                 References into any other project are left as they are.",
                h.project,
                h.database,
                self.destination()
            )
        } else {
            "The file comes from this database, so references are kept as they are.".to_string()
        };

        let summary = self.last.as_ref().map(|s| {
            let mut parts = vec![format!("{} written", super::fmt_int(s.written as i64))];
            if s.skipped > 0 {
                parts.push(format!(
                    "{} already there, skipped",
                    super::fmt_int(s.skipped as i64)
                ));
            }
            if s.failed > 0 {
                // The footer line is one line and cuts a long reason short;
                // this one wraps, so the reason is given in full here.
                parts.push(match &s.first_error {
                    Some(e) => format!("{} refused ({e})", super::fmt_int(s.failed as i64)),
                    None => format!("{} refused", super::fmt_int(s.failed as i64)),
                });
            }
            if s.refs_rewritten > 0 {
                parts.push(format!(
                    "{} {} pointed at this database",
                    super::fmt_int(s.refs_rewritten as i64),
                    if s.refs_rewritten == 1 {
                        "reference"
                    } else {
                        "references"
                    }
                ));
            }
            if s.refs_foreign > 0 {
                parts.push(format!(
                    "{} {} into other projects left as they were",
                    super::fmt_int(s.refs_foreign as i64),
                    if s.refs_foreign == 1 {
                        "reference"
                    } else {
                        "references"
                    }
                ));
            }
            note(format!("Last run: {}.", parts.join(", ")))
        });

        let card_of = |children: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_3()
                .rounded(crate::theme::RADIUS_LG)
                .border_1()
                .border_color(border)
                .bg(card)
                .children(children)
        };

        // What this window does, at its top, and a caption over each
        // card: the look of the export and backup windows.
        let hero = crate::ui::hero(
            crate::ui::icon_tile(IconName::HardDriveUpload, None, cx),
            format!("Import {}", count(n)),
            "Check where they go and what happens to documents already there",
            cx,
        );
        let part = |title: &'static str, body: Div| {
            div()
                .flex()
                .flex_col()
                .child(crate::ui::caption_in(title, muted).px_3())
                .child(body)
        };

        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .on_action(
                cx.listener(|this, _: &crate::dialog_keys::DialogConfirm, window, cx| {
                    this.start(window, cx)
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar(
                "Import Firestore Documents",
                cx,
            ))
            .child(
                div()
                    .id("imp-body")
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
                    .child(part(
                        "FILE AND DESTINATION",
                        card_of(vec![
                            row("File", holds).into_any_element(),
                            row(
                                "Into",
                                text(format!("{} — {}", self.conn, self.destination())),
                            )
                            .into_any_element(),
                            row("Collection", into).into_any_element(),
                        ]),
                    ))
                    .child(part(
                        "DOCUMENTS ALREADY THERE",
                        card_of(vec![
                            row("If it exists", existing).into_any_element(),
                            row("References", note(refs).pt(px(4.)).into_any_element())
                                .into_any_element(),
                        ]),
                    ))
                    .child(div().pt_1().text_sm().text_color(fg).child(total))
                    .children(summary),
            )
            .child(
                crate::ui::window_footer(cx)
                    .child(div().flex_1().min_w_0().children(self.notice.clone().map(
                        |(ok, msg)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_caption()
                                .text_color(if ok { ok_c } else { err_c })
                                .child(
                                    Icon::new(if ok {
                                        IconName::Check
                                    } else {
                                        IconName::CircleAlert
                                    })
                                    .size(px(12.)),
                                )
                                .child(msg)
                        },
                    )))
                    .child(match self.progress.clone() {
                        // What is already written stays; the rest isn't sent.
                        Some(p) => Button::new("imp-stop")
                            .label("Stop")
                            .stop()
                            .footer()
                            .on_click(move |_, _, _| p.cancel.store(true, Ordering::Relaxed)),
                        None => Button::new("imp-cancel")
                            .label("Cancel")
                            .footer()
                            .outline()
                            .on_click(|_, window, _| window.remove_window()),
                    })
                    .child(
                        Button::new("imp-go")
                            .label(format!("Import {}…", count(n)))
                            .footer()
                            .primary()
                            .disabled(n == 0 || self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }
}

impl Render for ImportWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.render_inner(cx))
            .children(Root::render_notification_layer(window, cx))
    }
}
