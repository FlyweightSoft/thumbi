//! The workspace of an S3 store: a bucket's objects as folders and files.
//! Upload (a button, or files dropped on the list), download to the
//! Downloads folder, new folder, delete (asked first), and a link to share.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use std::sync::atomic::Ordering;

use super::{Entry, Progress, Store, as_prefix, name_of, parent};
use crate::theme::TextCaption as _;

/// How long a shared link works.
const LINK_SECONDS: u32 = 3600;

enum JobState {
    Running,
    Done(String),
    Failed(String),
}

/// An upload, download or delete, shown in the strip at the bottom.
struct Job {
    id: usize,
    label: String,
    state: JobState,
    /// Bytes moved, for uploads and downloads.
    progress: Option<Arc<Progress>>,
}

/// What the bar under the toolbar is asking.
enum Ask {
    NewFolder,
    /// Delete these keys.
    Delete(Vec<String>),
}

pub struct StoreView {
    store: Arc<Store>,
    bucket: Option<String>,
    prefix: String,
    entries: Vec<Entry>,
    /// Where the next page starts, when the folder has more.
    next: Option<String>,
    loading: bool,
    error: Option<String>,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    jobs: Vec<Job>,
    next_job: usize,
    /// A timer is redrawing the progress bars.
    ticking: bool,
    /// Counts listings, so a slow old answer is not shown over a newer one.
    epoch: usize,
    ask: Option<Ask>,
    /// Made on the first frame (inputs need the window).
    path_input: Option<Entity<InputState>>,
    name_input: Option<Entity<InputState>>,
    /// Put the folder's path into the path field next frame.
    sync_path: bool,
    focus_name: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for StoreView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A free path in the Downloads folder for `name` (`name`, `name 2`, …).
fn download_path(name: &str) -> PathBuf {
    let dir = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir);
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} {n}{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// `2026-01-31T10:00:00.000Z` as `2026-01-31 10:00`.
fn when(modified: &str) -> String {
    match modified.split_once('T') {
        Some((day, time)) => format!("{day} {}", time.get(..5).unwrap_or(time)),
        None => modified.to_string(),
    }
}

impl StoreView {
    pub fn new(store: Arc<Store>, cx: &mut Context<Self>) -> Self {
        let bucket = if store.default_bucket.is_empty() {
            // The only one there is needs no picking.
            (store.buckets.len() == 1).then(|| store.buckets[0].clone())
        } else {
            Some(store.default_bucket.clone())
        };
        let mut view = Self {
            store,
            bucket,
            prefix: String::new(),
            entries: Vec::new(),
            next: None,
            loading: false,
            error: None,
            selected: BTreeSet::new(),
            anchor: None,
            jobs: Vec::new(),
            next_job: 0,
            ticking: false,
            epoch: 0,
            ask: None,
            path_input: None,
            name_input: None,
            sync_path: true,
            focus_name: false,
            focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        view.reload(cx);
        view
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input.is_some() {
            return;
        }
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("folder/in/the/bucket"));
        self._subscriptions.push(cx.subscribe_in(
            &path,
            window,
            |this, input, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let typed = input.read(cx).value().to_string();
                    this.go(as_prefix(&typed), cx);
                }
            },
        ));
        self.path_input = Some(path);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Folder name"));
        self._subscriptions.push(cx.subscribe_in(
            &name,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.answer(window, cx);
                }
            },
        ));
        self.name_input = Some(name);
    }

    // ---- where ----

    fn go(&mut self, prefix: String, cx: &mut Context<Self>) {
        self.prefix = prefix;
        self.reload(cx);
    }

    fn pick_bucket(&mut self, bucket: String, cx: &mut Context<Self>) {
        self.bucket = Some(bucket);
        self.go(String::new(), cx);
    }

    /// List the folder again from its start.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.next = None;
        self.selected.clear();
        self.anchor = None;
        self.sync_path = true;
        self.load(None, cx);
    }

    fn load(&mut self, from: Option<String>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            cx.notify();
            return;
        };
        self.epoch += 1;
        let epoch = self.epoch;
        self.loading = true;
        self.error = None;
        cx.notify();
        let (store, prefix) = (self.store.clone(), self.prefix.clone());
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let page =
                crate::db::run_db(async move { store.list(&bucket, &prefix, from).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.loading = false;
                match page {
                    Ok(page) => {
                        this.entries.extend(page.entries);
                        this.next = page.next;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- selection ----

    fn picked(&self) -> Vec<Entry> {
        self.selected
            .iter()
            .filter_map(|&i| self.entries.get(i).cloned())
            .collect()
    }

    fn click_row(&mut self, ix: usize, ev: &ClickEvent, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(ix).cloned() else {
            return;
        };
        if ev.click_count() >= 2 {
            if entry.is_dir {
                self.go(entry.key, cx);
            } else {
                self.download(vec![entry], cx);
            }
            return;
        }
        let m = ev.modifiers();
        if m.shift {
            let from = self.anchor.unwrap_or(ix);
            self.selected = (from.min(ix)..=from.max(ix)).collect();
        } else if m.platform {
            if !self.selected.remove(&ix) {
                self.selected.insert(ix);
            }
            self.anchor = Some(ix);
        } else {
            self.selected = BTreeSet::from([ix]);
            self.anchor = Some(ix);
        }
        cx.notify();
    }

    // ---- work ----

    /// Run one piece of work on the tokio runtime, shown in the strip; the
    /// folder is listed again after anything that changes it.
    fn job<F>(
        &mut self,
        label: String,
        changes: bool,
        progress: Option<Arc<Progress>>,
        work: F,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        let id = self.next_job;
        self.next_job += 1;
        let moving = progress.is_some();
        self.jobs.push(Job {
            id,
            label,
            state: JobState::Running,
            progress,
        });
        if moving {
            self.tick(cx);
        }
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(work).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = match result {
                        Ok(done) => JobState::Done(done),
                        Err(e) => JobState::Failed(e),
                    };
                }
                if changes {
                    this.reload(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Redraw the progress bars while something is moving.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                let running = weak.update(cx, |this: &mut StoreView, cx| {
                    cx.notify();
                    let running = this
                        .jobs
                        .iter()
                        .any(|j| j.progress.is_some() && matches!(j.state, JobState::Running));
                    this.ticking = running;
                    running
                });
                if !running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let (store, bucket, prefix) = (self.store.clone(), bucket.clone(), self.prefix.clone());
            let progress = Arc::new(Progress::default());
            let moved = progress.clone();
            self.job(
                format!("Upload {name}"),
                true,
                Some(progress),
                async move {
                    let count = store.upload(&bucket, &path, &prefix, &moved).await?;
                    Ok(match count {
                        1 => "uploaded".to_string(),
                        n => format!("{n} files uploaded"),
                    })
                },
                cx,
            );
        }
    }

    fn choose_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| this.upload(paths, cx));
            }
        })
        .detach();
    }

    /// Into the Downloads folder, never over a file that is there.
    fn download(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        for entry in entries {
            let (store, bucket) = (self.store.clone(), bucket.clone());
            let label = format!("Download {}", entry.name);
            let progress = Arc::new(Progress::default());
            let moved = progress.clone();
            self.job(
                label,
                false,
                Some(progress),
                async move {
                    let to = download_path(&entry.name);
                    let count = store
                        .download(&bucket, &entry.key, entry.size, &to, &moved)
                        .await?;
                    Ok(match count {
                        1 => format!("saved to {}", to.display()),
                        n => format!("{n} files saved to {}", to.display()),
                    })
                },
                cx,
            );
        }
    }

    fn copy_link(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let key = entry.key.clone();
            let link =
                crate::db::run_db(async move { store.link(&bucket, &key, LINK_SECONDS).await })
                    .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let id = this.next_job;
                this.next_job += 1;
                let state = match link {
                    Ok(link) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(link));
                        JobState::Done("copied; it works for an hour".to_string())
                    }
                    Err(e) => JobState::Failed(e),
                };
                this.jobs.push(Job {
                    id,
                    label: format!("Link to {}", entry.name),
                    state,
                    progress: None,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.focus_name = matches!(ask, Ask::NewFolder);
        self.ask = Some(ask);
        cx.notify();
    }

    /// The bar's question was answered with yes.
    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(ask), Some(bucket)) = (self.ask.take(), self.bucket.clone()) else {
            return;
        };
        match ask {
            Ask::NewFolder => {
                let Some(input) = self.name_input.clone() else {
                    return;
                };
                let name = input.read(cx).value().trim().trim_matches('/').to_string();
                if name.is_empty() || name.contains('/') {
                    self.error = Some("A folder name has no slashes.".to_string());
                    self.ask = Some(Ask::NewFolder);
                    cx.notify();
                    return;
                }
                input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                let key = format!("{}{name}/", self.prefix);
                let store = self.store.clone();
                self.job(
                    format!("New folder {name}"),
                    true,
                    None,
                    async move {
                        store.make_folder(&bucket, &key).await?;
                        Ok("created".to_string())
                    },
                    cx,
                );
            }
            Ask::Delete(keys) => {
                for key in keys {
                    let (store, bucket) = (self.store.clone(), bucket.clone());
                    self.job(
                        format!("Delete {}", name_of(&key)),
                        true,
                        None,
                        async move {
                            let count = store.delete(&bucket, &key).await?;
                            Ok(match count {
                                1 => "deleted".to_string(),
                                n => format!("{n} objects deleted"),
                            })
                        },
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    // ---- drawing ----

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let chrome = crate::theme::chrome(cx);
        let this = cx.entity();
        let buckets = self.store.buckets.clone();
        let current = self.bucket.clone();
        let picked = self.picked();
        let none = picked.is_empty();
        let one_file = picked.len() == 1 && !picked[0].is_dir;
        let no_bucket = self.bucket.is_none();
        let bucket_button = Button::new("s3-bucket")
            .small()
            .label(
                self.bucket
                    .as_deref()
                    .unwrap_or("Choose a bucket")
                    .to_string(),
            )
            .dropdown_caret(true)
            .tooltip("Bucket")
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.scrollable(true).max_h(px(420.));
                for name in &buckets {
                    let (this, name) = (this.clone(), name.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(current.as_deref() == Some(name.as_str()))
                            .on_click(move |_, _, cx| {
                                this.update(cx, |view, cx| view.pick_bucket(name.clone(), cx));
                            }),
                    );
                }
                menu
            });
        let for_download = picked.clone();
        let for_delete: Vec<String> = picked.iter().map(|e| e.key.clone()).collect();
        let for_link = picked.first().cloned();
        div()
            .h(px(crate::settings::bar_h() + 8.))
            .flex_none()
            .flex()
            .items_center()
            .gap_1p5()
            .px_3()
            .bg(chrome)
            .border_b_1()
            .border_color(border)
            .child(bucket_button)
            .child(
                Button::new("s3-up")
                    .small()
                    .label("Up")
                    .disabled(self.prefix.is_empty())
                    .tooltip("Enclosing Folder")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let up = parent(&this.prefix);
                        this.go(up, cx);
                    })),
            )
            .child(div().flex_none().text_sm().text_color(muted).child("/"))
            .children(self.path_input.as_ref().map(|input| {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).small().disabled(no_bucket))
            }))
            .child(
                Button::new("s3-reload")
                    .small()
                    .label("Reload")
                    .disabled(no_bucket)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                Button::new("s3-new-folder")
                    .small()
                    .label("New Folder")
                    .disabled(no_bucket)
                    .on_click(cx.listener(|this, _, _, cx| this.ask(Ask::NewFolder, cx))),
            )
            .child(
                Button::new("s3-upload")
                    .small()
                    .label("Upload…")
                    .disabled(no_bucket)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_upload(window, cx))),
            )
            .child(
                Button::new("s3-download")
                    .small()
                    .label("Download")
                    .disabled(none)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.download(for_download.clone(), cx)),
                    ),
            )
            .child(
                Button::new("s3-link")
                    .small()
                    .label("Copy Link")
                    .disabled(!one_file)
                    .tooltip("A Link That Downloads the File for One Hour")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(entry) = for_link.clone() {
                            this.copy_link(entry, cx);
                        }
                    })),
            )
            .child(
                Button::new("s3-delete")
                    .small()
                    .label("Delete")
                    .disabled(none)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ask(Ask::Delete(for_delete.clone()), cx)
                    })),
            )
    }

    fn render_ask(&self, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, border, red) = (t.foreground, t.border, t.red);
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .text_color(fg);
        let cancel = Button::new("s3-ask-cancel")
            .label("Cancel")
            .cancel()
            .on_click(cx.listener(|this, _, _, cx| {
                this.ask = None;
                cx.notify();
            }));
        match ask {
            Ask::NewFolder => bar
                .child("New folder")
                .children(self.name_input.as_ref().map(|input| {
                    div()
                        .w(px(280.))
                        .flex_none()
                        .child(Input::new(input).small())
                }))
                .child(div().flex_1())
                .child(cancel)
                .child(
                    Button::new("s3-ask-ok")
                        .small()
                        .primary()
                        .label("Create")
                        .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
                )
                .into_any_element(),
            Ask::Delete(keys) => {
                let folders = keys.iter().filter(|k| k.ends_with('/')).count();
                let what = match (keys.len(), folders) {
                    (1, 0) => format!("Delete “{}”?", name_of(&keys[0])),
                    (1, _) => format!(
                        "Delete the folder “{}” and everything in it?",
                        name_of(&keys[0])
                    ),
                    (n, 0) => format!("Delete {n} files?"),
                    (n, _) => format!("Delete {n} items and everything in their folders?"),
                };
                bar.bg(red.opacity(0.1))
                    .child(div().flex_1().min_w_0().truncate().child(what))
                    .child("This cannot be undone.")
                    .child(cancel)
                    .child(
                        Button::new("s3-ask-ok")
                            .small()
                            .danger()
                            .label("Delete")
                            .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, active) = (t.foreground, t.muted_foreground, t.tokens.table_active);
        let Some(entry) = self.entries.get(ix) else {
            return div().h(px(crate::settings::row_h())).into_any_element();
        };
        let on = self.selected.contains(&ix);
        div()
            .id(("s3-row", ix))
            .h(px(crate::settings::row_h()))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .text_sm()
            .when(on, |d| d.bg(active))
            .when(!on, |d| d.hover(|d| d.bg(fg.opacity(0.04))))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| this.click_row(ix, ev, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(fg)
                    .when(entry.is_dir, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(if entry.is_dir {
                        format!("{}/", entry.name)
                    } else {
                        entry.name.clone()
                    }),
            )
            .child(
                div()
                    .w(px(90.))
                    .flex_none()
                    .text_right()
                    .text_color(muted)
                    .child(if entry.is_dir {
                        "—".to_string()
                    } else {
                        crate::server::files::size_text(entry.size)
                    }),
            )
            .child(
                div()
                    .w(px(140.))
                    .flex_none()
                    .text_color(muted)
                    .child(when(&entry.modified)),
            )
            .into_any_element()
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.jobs.is_empty() {
            return None;
        }
        let t = cx.theme();
        let (fg, muted, border, red, green) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.green);
        let running = self
            .jobs
            .iter()
            .any(|j| matches!(j.state, JobState::Running));
        let mut list = div()
            .id("s3-jobs")
            .flex_none()
            .max_h(px(120.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(border)
            .py_1();
        for job in self.jobs.iter().rev() {
            let id = job.id;
            let running = matches!(job.state, JobState::Running);
            let moved = job.progress.as_ref().map(|p| {
                (
                    p.done.load(Ordering::Relaxed),
                    p.total.load(Ordering::Relaxed),
                )
            });
            let (color, state) = match (&job.state, moved) {
                (JobState::Running, Some((done, total))) if total > 0 => (
                    muted,
                    format!(
                        "{} of {} · {:.0}%",
                        crate::server::files::size_text(done),
                        crate::server::files::size_text(total),
                        (done as f64 / total as f64 * 100.).min(100.)
                    ),
                ),
                (JobState::Running, _) => (muted, "working…".to_string()),
                (JobState::Done(done), _) => (green, done.clone()),
                (JobState::Failed(e), _) => (red, e.clone()),
            };
            let stop = job.progress.clone().filter(|_| running);
            list = list.child(
                div()
                    .h(px(20.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_caption()
                    .child(div().flex_none().text_color(fg).child(job.label.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .child(state),
                    )
                    .children(stop.map(|progress| {
                        crate::ui::icon_button_dense(
                            ("s3-job-stop", id),
                            gpui_kit::assets::IconName::CircleStop,
                            "Stop",
                        )
                        .on_click(move |_, _, _| {
                            progress.cancel.store(true, Ordering::Relaxed);
                        })
                    })),
            );
        }
        Some(
            div()
                .flex_none()
                .flex()
                .items_end()
                .child(div().flex_1().min_w_0().child(list))
                .when(!running, |d| {
                    d.child(
                        div().p_1().child(
                            Button::new("s3-jobs-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jobs.clear();
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .into_any_element(),
        )
    }
}

impl Render for StoreView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        if std::mem::take(&mut self.sync_path)
            && let Some(input) = &self.path_input
        {
            let prefix = self.prefix.clone();
            input.update(cx, |s, cx| s.set_value(prefix, window, cx));
        }
        if std::mem::take(&mut self.focus_name)
            && let Some(input) = &self.name_input
        {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        let t = cx.theme();
        let (muted, border, red, background) = (t.muted_foreground, t.border, t.red, t.background);
        let count = self.entries.len();
        let list = uniform_list(
            "s3-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0();
        let note = if self.bucket.is_none() {
            Some("Choose a bucket.")
        } else if count == 0 && self.loading {
            Some("Loading…")
        } else if count == 0 && self.error.is_none() {
            Some("This folder is empty. Drop files here to upload them.")
        } else {
            None
        };
        let ask = self.ask.as_ref().map(|ask| self.render_ask(ask, cx));
        let jobs = self.render_jobs(cx);
        let more = self.next.clone();
        let header = |text: &'static str| div().text_caption().text_color(muted).child(text);
        div()
            .id("store-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| {
                this.upload(dropped.paths().to_vec(), cx);
            }))
            .child(self.render_toolbar(cx))
            .children(ask)
            .children(self.error.clone().map(|e| {
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(red)
                    .child(e)
            }))
            .child(
                div()
                    .h(px(24.))
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex_1().child(header("Name")))
                    .child(
                        div()
                            .w(px(90.))
                            .flex_none()
                            .text_right()
                            .child(header("Size")),
                    )
                    .child(div().w(px(140.)).flex_none().child(header("Modified"))),
            )
            .child(match note {
                Some(note) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(muted)
                    .child(note)
                    .into_any_element(),
                None => list.into_any_element(),
            })
            .children(more.map(|from| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Button::new("s3-more")
                            .small()
                            .label(if self.loading {
                                "Loading…"
                            } else {
                                "Load More"
                            })
                            .disabled(self.loading)
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.load(Some(from.clone()), cx)
                                }),
                            ),
                    )
            }))
            .children(jobs)
    }
}

#[cfg(test)]
mod tests {
    use super::when;

    #[test]
    fn dates_drop_their_seconds() {
        assert_eq!(when("2026-01-31T10:00:59.000Z"), "2026-01-31 10:00");
        assert_eq!(when(""), "");
        assert_eq!(when("yesterday"), "yesterday");
    }
}
