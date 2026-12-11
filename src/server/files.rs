//! A server's files: one remote folder as a sortable list, the usual file
//! operations, and uploads / downloads with their progress underneath.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::prelude::FluentBuilder as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::*;

use crate::ui::ButtonPresets as _;

use crate::ssh::Session;
use crate::ssh::sftp::{self, Entry, Progress, Sftp};
use crate::theme::TextCaption as _;

const SIZE_W: f32 = 90.;
const DATE_W: f32 = 140.;
const MODE_W: f32 = 96.;

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Name,
    Size,
    Modified,
}

/// What the one-line question under the toolbar is for.
enum AskKind {
    NewFolder,
    NewFile,
    Rename(String),
    Mode(String),
}

struct Ask {
    kind: AskKind,
    input: Entity<InputState>,
    _enter: Subscription,
}

enum TransferState {
    Running,
    Done,
    Failed(String),
}

struct Transfer {
    id: usize,
    name: String,
    upload: bool,
    progress: Arc<Progress>,
    state: TransferState,
    /// Where a download landed (to show it in the file manager).
    local: Option<PathBuf>,
}

pub struct FilesView {
    session: Arc<Session>,
    sftp: Option<Arc<Sftp>>,
    path: String,
    /// The folder's contents, then what is shown of it (sorted, filtered).
    all: Vec<Entry>,
    entries: Vec<Entry>,
    loading: bool,
    error: Option<String>,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    sort: (SortBy, bool),
    show_hidden: bool,
    path_input: Entity<InputState>,
    ask: Option<Ask>,
    transfers: Vec<Transfer>,
    next_transfer: usize,
    /// The progress redraw loop is running.
    ticking: bool,
    /// An upload into the folder shown just finished.
    reload_after_upload: bool,
    focus: FocusHandle,
    _path_enter: Subscription,
}

impl Focusable for FilesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// `1.4 MB`.
pub(crate) fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

fn date_text(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// `dir/name`, or `dir/name (2)` … when that exists.
fn free_local_path(dir: &std::path::Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Folders first, then by the chosen column.
fn sorted(mut list: Vec<Entry>, (by, ascending): (SortBy, bool), hidden: bool) -> Vec<Entry> {
    if !hidden {
        list.retain(|e| !e.name.starts_with('.'));
    }
    list.sort_by(|a, b| {
        let order = match by {
            SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Modified => a.modified.cmp(&b.modified),
        }
        .then_with(|| a.name.cmp(&b.name));
        let order = if ascending { order } else { order.reverse() };
        b.is_dir.cmp(&a.is_dir).then(order)
    });
    list
}

impl FilesView {
    pub fn new(session: Arc<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder("/path/on/server"));
        let path_enter = cx.subscribe_in(
            &path_input,
            window,
            |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let typed = input.read(cx).value().to_string();
                    this.go(typed, window, cx);
                }
            },
        );
        let mut view = Self {
            session,
            sftp: None,
            path: String::new(),
            all: Vec::new(),
            entries: Vec::new(),
            loading: true,
            error: None,
            selected: BTreeSet::new(),
            anchor: None,
            sort: (SortBy::Name, true),
            show_hidden: false,
            path_input,
            ask: None,
            transfers: Vec::new(),
            next_transfer: 0,
            ticking: false,
            reload_after_upload: false,
            focus: cx.focus_handle(),
            _path_enter: path_enter,
        };
        view.connect(window, cx);
        view
    }

    /// The folder shown, for the tab's title.
    pub fn title(&self) -> String {
        match self.path.trim_end_matches('/').rsplit('/').next() {
            Some(name) if !name.is_empty() => name.to_string(),
            _ if self.path.is_empty() => "Files".to_string(),
            _ => "/".to_string(),
        }
    }

    /// Start SFTP and show the home folder.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let session = self.session.clone();
        cx.spawn_in(window, async move |weak, cx| {
            let opened = crate::db::run_db(async move {
                let sftp = Sftp::open(&session).await?;
                let home = sftp.home().await?;
                Ok((Arc::new(sftp), home))
            })
            .await;
            let _ = weak.update_in(cx, |this: &mut FilesView, window, cx| match opened {
                Ok((sftp, home)) => {
                    this.sftp = Some(sftp);
                    this.go(home, window, cx);
                }
                Err(e) => {
                    this.loading = false;
                    this.error = Some(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Show another folder (what was typed, a double-clicked folder, Up).
    fn go(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp.clone() else {
            return;
        };
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let listed = crate::db::run_db(async move {
                let path = sftp.resolve(&path).await?;
                let entries = sftp.list(&path).await?;
                Ok((path, entries))
            })
            .await;
            let _ = weak.update_in(cx, |this: &mut FilesView, window, cx| {
                this.loading = false;
                match listed {
                    Ok((path, entries)) => {
                        if path != this.path {
                            this.selected.clear();
                            this.anchor = None;
                        }
                        this.path = path.clone();
                        this.all = entries;
                        this.error = None;
                        this.resort();
                        this.path_input
                            .update(cx, |s, cx| s.set_value(path, window, cx));
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go(self.path.clone(), window, cx);
    }

    fn resort(&mut self) {
        // Keep the selection on the same names.
        let picked: BTreeSet<String> = self
            .selected
            .iter()
            .filter_map(|&i| self.entries.get(i).map(|e| e.name.clone()))
            .collect();
        self.entries = sorted(self.all.clone(), self.sort, self.show_hidden);
        self.selected = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| picked.contains(&e.name))
            .map(|(i, _)| i)
            .collect();
    }

    fn sort_by(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == by {
            (by, !self.sort.1)
        } else {
            (by, true)
        };
        self.resort();
        cx.notify();
    }

    fn selected_entries(&self) -> Vec<Entry> {
        self.selected
            .iter()
            .filter_map(|&i| self.entries.get(i).cloned())
            .collect()
    }

    fn click_row(
        &mut self,
        ix: usize,
        ev: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entries.get(ix).cloned() else {
            return;
        };
        if ev.click_count() >= 2 {
            if entry.is_dir {
                self.go(sftp::join(&self.path, &entry.name), window, cx);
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

    // ---- one-line questions (new folder, rename, permissions) ----

    fn ask(&mut self, kind: AskKind, window: &mut Window, cx: &mut Context<Self>) {
        let (value, hint) = match &kind {
            AskKind::NewFolder => (String::new(), "Folder name"),
            AskKind::NewFile => (String::new(), "File name"),
            AskKind::Rename(name) => (name.clone(), "New name"),
            AskKind::Mode(name) => {
                let mode = self
                    .entries
                    .iter()
                    .find(|e| &e.name == name)
                    .and_then(|e| e.mode)
                    .unwrap_or(0o644);
                (format!("{mode:o}"), "Permissions, like 644")
            }
        };
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(hint);
            state.set_value(value, window, cx);
            state
        });
        let enter = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.answer(window, cx);
            }
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.ask = Some(Ask {
            kind,
            input,
            _enter: enter,
        });
        cx.notify();
    }

    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(ask), Some(sftp)) = (self.ask.take(), self.sftp.clone()) else {
            return;
        };
        let text = ask.input.read(cx).value().trim().to_string();
        cx.notify();
        if text.is_empty() {
            return;
        }
        let dir = self.path.clone();
        if !matches!(ask.kind, AskKind::Mode(_)) && text.contains('/') {
            self.error = Some("A name can't contain “/”.".to_string());
            return;
        }
        let mode = match &ask.kind {
            AskKind::Mode(_) => match u32::from_str_radix(&text, 8) {
                Ok(mode) if mode <= 0o7777 => mode,
                _ => {
                    self.error = Some("Permissions are octal digits, like 644 or 755.".to_string());
                    return;
                }
            },
            _ => 0,
        };
        let kind = ask.kind;
        self.run(window, cx, async move {
            match kind {
                AskKind::NewFolder => sftp.make_dir(&sftp::join(&dir, &text)).await,
                AskKind::NewFile => sftp.make_file(&sftp::join(&dir, &text)).await,
                AskKind::Rename(old) => {
                    sftp.rename(&sftp::join(&dir, &old), &sftp::join(&dir, &text))
                        .await
                }
                AskKind::Mode(name) => sftp.set_mode(&sftp::join(&dir, &name), mode).await,
            }
        });
    }

    /// Run a file operation, then show the folder again (or what went wrong).
    fn run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl Future<Output = Result<(), String>> + Send + 'static,
    ) {
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let result = crate::db::run_db(work).await;
            let _ = weak.update_in(cx, |this: &mut FilesView, window, cx| {
                this.refresh(window, cx);
                if let Err(e) = result {
                    this.error = Some(e);
                }
            });
        })
        .detach();
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (items, Some(sftp)) = (self.selected_entries(), self.sftp.clone()) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let what = match items.as_slice() {
            [one] => format!("“{}”", one.name),
            many => format!("{} items", many.len()),
        };
        let folders = items.iter().any(|e| e.is_dir);
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Critical,
            &format!("Delete {what} from the server?"),
            Some(if folders {
                "Folders are deleted with everything in them. This can't be undone."
            } else {
                "This can't be undone."
            }),
            "Delete",
            cx,
        );
        let dir = self.path.clone();
        cx.spawn_in(window, async move |weak, cx| {
            if !answer.await {
                return;
            }
            let _ = weak.update_in(cx, |this: &mut FilesView, window, cx| {
                this.selected.clear();
                this.run(window, cx, async move {
                    for item in items {
                        sftp.remove(&sftp::join(&dir, &item.name)).await?;
                    }
                    Ok(())
                });
            });
        })
        .detach();
    }

    // ---- transfers ----

    fn start_transfer(
        &mut self,
        name: String,
        upload: bool,
        local: Option<PathBuf>,
        cx: &mut Context<Self>,
        work: impl FnOnce(
            Arc<Progress>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send>>
        + 'static,
    ) {
        let id = self.next_transfer;
        self.next_transfer += 1;
        let progress = Arc::new(Progress::default());
        self.transfers.push(Transfer {
            id,
            name,
            upload,
            progress: progress.clone(),
            state: TransferState::Running,
            local,
        });
        let dir = self.path.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(work(progress)).await;
            let _ = weak.update(cx, |this: &mut FilesView, cx| {
                if let Some(t) = this.transfers.iter_mut().find(|t| t.id == id) {
                    t.state = match result {
                        Ok(()) => TransferState::Done,
                        Err(e) => TransferState::Failed(e),
                    };
                }
                // An upload into the folder still shown: list it again.
                this.reload_after_upload |= upload && this.path == dir;
                cx.notify();
            });
        })
        .detach();
        self.tick(cx);
        cx.notify();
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
                let running = weak.update(cx, |this: &mut FilesView, cx| {
                    cx.notify();
                    let running = this
                        .transfers
                        .iter()
                        .any(|t| matches!(t.state, TransferState::Running));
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

    /// Download into the Downloads folder (never over an existing file).
    fn download(&mut self, items: Vec<Entry>, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp.clone() else {
            return;
        };
        let into = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        for item in items {
            let remote = sftp::join(&self.path, &item.name);
            let local = free_local_path(&into, &item.name);
            let (sftp, to) = (sftp.clone(), local.clone());
            self.start_transfer(item.name, false, Some(local), cx, move |progress| {
                Box::pin(async move { sftp.download(&remote, &to, &progress).await })
            });
        }
    }

    fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp.clone() else {
            return;
        };
        for local in paths {
            let Some(name) = local.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            let remote = sftp::join(&self.path, &name);
            let sftp = sftp.clone();
            self.start_transfer(name, true, None, cx, move |progress| {
                Box::pin(async move { sftp.upload(local, &remote, &progress).await })
            });
        }
    }

    /// Upload after asking about names that exist in the folder shown.
    fn upload_asking(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let clash = paths
            .iter()
            .filter_map(|p| p.file_name())
            .filter(|n| {
                self.all
                    .iter()
                    .any(|e| e.name.as_str() == n.to_string_lossy())
            })
            .count();
        if clash == 0 {
            self.upload(paths, cx);
            return;
        }
        let answer = crate::dialog_keys::confirm(
            window,
            PromptLevel::Warning,
            &if clash == 1 {
                "Replace the item with the same name?".to_string()
            } else {
                format!("Replace {clash} items with the same names?")
            },
            Some("Files on the server with these names are overwritten."),
            "Replace",
            cx,
        );
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            if answer.await {
                let _ = weak.update(cx, |this: &mut FilesView, cx| this.upload(paths, cx));
            }
        })
        .detach();
    }

    fn pick_uploads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = weak.update_in(cx, |this: &mut FilesView, window, cx| {
                this.upload_asking(paths, window, cx);
            });
        })
        .detach();
    }

    // ---- drawing ----

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let ready = self.sftp.is_some();
        let any = !self.selected.is_empty();
        div()
            .h(px(crate::settings::bar_h() + 8.))
            .flex_none()
            .flex()
            .items_center()
            .gap_1p5()
            .px_3()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("files-up")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowUp)
                    .tooltip("Enclosing Folder")
                    .disabled(!ready || self.path == "/")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go(sftp::parent(&this.path), window, cx);
                    })),
            )
            .child(
                Button::new("files-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Reload")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.path_input).small()),
            )
            .child(
                Button::new("files-hidden")
                    .ghost()
                    .small()
                    .icon(if self.show_hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    })
                    .tooltip(if self.show_hidden {
                        "Hide Hidden Files"
                    } else {
                        "Show Hidden Files"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_hidden = !this.show_hidden;
                        this.resort();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("files-new-folder")
                    .ghost()
                    .small()
                    .icon(IconName::FolderPlus)
                    .tooltip("New Folder")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.ask(AskKind::NewFolder, window, cx);
                    })),
            )
            .child(
                Button::new("files-upload")
                    .small()
                    .icon(IconName::Upload)
                    .label("Upload")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_uploads(window, cx))),
            )
            .child(
                Button::new("files-download")
                    .small()
                    .icon(IconName::Download)
                    .label("Download")
                    .disabled(!any)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let items = this.selected_entries();
                        this.download(items, cx);
                    })),
            )
    }

    fn render_ask(&self, ask: &Ask, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let label = match &ask.kind {
            AskKind::NewFolder => "New folder".to_string(),
            AskKind::NewFile => "New file".to_string(),
            AskKind::Rename(name) => format!("Rename “{name}”"),
            AskKind::Mode(name) => format!("Permissions of “{name}”"),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(t.border)
            .bg(t.group_box)
            .text_sm()
            .child(div().flex_none().max_w(px(260.)).truncate().child(label))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&ask.input).small()),
            )
            .child(
                Button::new("files-ask-cancel")
                    .label("Cancel")
                    .cancel()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ask = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("files-ask-ok")
                    .small()
                    .primary()
                    .label("OK")
                    .on_click(cx.listener(|this, _, window, cx| this.answer(window, cx))),
            )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border) = (t.muted_foreground, t.border);
        let (by, ascending) = self.sort;
        let column = |id: &'static str, text: &'static str, which: SortBy| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1()
                .text_caption()
                .text_color(muted)
                .child(text)
                .when(by == which, |d| {
                    d.child(
                        Icon::new(if ascending {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(10.)),
                    )
                })
        };
        div()
            .flex_none()
            .h(px(24.))
            .flex()
            .items_center()
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(border)
            .bg(crate::theme::chrome(cx))
            .child(
                column("files-col-name", "Name", SortBy::Name)
                    .flex_1()
                    .min_w_0()
                    .on_click(cx.listener(|this, _, _, cx| this.sort_by(SortBy::Name, cx))),
            )
            .child(
                column("files-col-size", "Size", SortBy::Size)
                    .w(px(SIZE_W))
                    .justify_end()
                    .on_click(cx.listener(|this, _, _, cx| this.sort_by(SortBy::Size, cx))),
            )
            .child(
                column("files-col-date", "Modified", SortBy::Modified)
                    .w(px(DATE_W))
                    .on_click(cx.listener(|this, _, _, cx| this.sort_by(SortBy::Modified, cx))),
            )
            .child(
                div()
                    .w(px(MODE_W))
                    .text_caption()
                    .text_color(muted)
                    .child("Permissions"),
            )
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.entries.get(ix) else {
            return div().into_any_element();
        };
        let t = cx.theme();
        let (fg, muted, accent) = (t.foreground, t.muted_foreground, t.accent);
        let picked = self.selected.contains(&ix);
        let view = cx.weak_entity();
        let is_dir = entry.is_dir;
        div()
            .id(("file-row", ix))
            // Full width, as the header is: else each row is as wide as its
            // own name, and Size / Modified / Permissions drift row by row.
            .w_full()
            .h(px(crate::settings::row_h()))
            .flex()
            .items_center()
            .px_3()
            .gap_3()
            .text_sm()
            .text_color(fg)
            .when(picked, |d| d.bg(accent.opacity(0.18)))
            .when(!picked, |d| d.hover(|d| d.bg(fg.opacity(0.04))))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.click_row(ix, ev, window, cx);
            }))
            // A right-click acts on the row under it.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    if !this.selected.contains(&ix) {
                        this.selected = BTreeSet::from([ix]);
                        this.anchor = Some(ix);
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(if is_dir {
                            IconName::Folder
                        } else {
                            IconName::FileText
                        })
                        .size(px(14.))
                        .text_color(if is_dir { accent } else { muted }),
                    )
                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                    .when(entry.is_link, |d| {
                        d.child(div().text_caption().text_color(muted).child("link"))
                    }),
            )
            .child(
                div()
                    .w(px(SIZE_W))
                    .text_right()
                    .text_color(muted)
                    .font_features(crate::theme::tabular_numbers())
                    .child(if is_dir {
                        "—".to_string()
                    } else {
                        size_text(entry.size)
                    }),
            )
            .child(
                div()
                    .w(px(DATE_W))
                    .text_color(muted)
                    .font_features(crate::theme::tabular_numbers())
                    .child(entry.modified.map(date_text).unwrap_or_default()),
            )
            .child(
                div()
                    .w(px(MODE_W))
                    .text_color(muted)
                    .font_family(crate::settings::editor_font())
                    .text_caption()
                    .child(entry.mode.map(sftp::mode_text).unwrap_or_default()),
            )
            .context_menu(move |menu, _, _| {
                let call = |f: fn(&mut FilesView, &mut Window, &mut Context<FilesView>)| {
                    let view = view.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| f(this, window, cx));
                    }
                };
                menu.item(PopupMenuItem::new("Download").on_click(call(|this, _, cx| {
                    let items = this.selected_entries();
                    this.download(items, cx);
                })))
                .separator()
                .item(
                    PopupMenuItem::new("Rename…").on_click(call(|this, window, cx| {
                        if let Some(e) = this.selected_entries().into_iter().next() {
                            this.ask(AskKind::Rename(e.name), window, cx);
                        }
                    })),
                )
                .item(
                    PopupMenuItem::new("Permissions…").on_click(call(|this, window, cx| {
                        if let Some(e) = this.selected_entries().into_iter().next() {
                            this.ask(AskKind::Mode(e.name), window, cx);
                        }
                    })),
                )
                .item(
                    PopupMenuItem::new("Copy Path").on_click(call(|this, _, cx| {
                        let paths: Vec<String> = this
                            .selected_entries()
                            .iter()
                            .map(|e| sftp::join(&this.path, &e.name))
                            .collect();
                        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
                    })),
                )
                .separator()
                .item(
                    PopupMenuItem::new("New Folder…").on_click(call(|this, window, cx| {
                        this.ask(AskKind::NewFolder, window, cx);
                    })),
                )
                .item(
                    PopupMenuItem::new("New File…").on_click(call(|this, window, cx| {
                        this.ask(AskKind::NewFile, window, cx);
                    })),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Delete…").on_click(call(|this, window, cx| {
                        this.delete_selected(window, cx);
                    })),
                )
            })
            .into_any_element()
    }

    fn render_transfers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (fg, muted, border, accent, red, green) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.accent,
            t.red,
            t.green,
        );
        let finished = self
            .transfers
            .iter()
            .any(|t| !matches!(t.state, TransferState::Running));
        let rows = self.transfers.iter().rev().map(|transfer| {
            let id = transfer.id;
            let done = transfer.progress.done.load(Ordering::Relaxed);
            let total = transfer.progress.total.load(Ordering::Relaxed);
            let part = if total == 0 {
                0.
            } else {
                (done as f32 / total as f32).clamp(0., 1.)
            };
            let (status, color) = match &transfer.state {
                TransferState::Running => (
                    format!("{} of {}", size_text(done), size_text(total)),
                    muted,
                ),
                TransferState::Done => (size_text(done), green),
                TransferState::Failed(e) => (e.clone(), red),
            };
            let running = matches!(transfer.state, TransferState::Running);
            let shown = transfer
                .local
                .clone()
                .filter(|_| matches!(transfer.state, TransferState::Done));
            div()
                .h(px(26.))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .text_sm()
                .child(
                    Icon::new(if transfer.upload {
                        IconName::Upload
                    } else {
                        IconName::Download
                    })
                    .size(px(12.))
                    .text_color(muted),
                )
                .child(
                    div()
                        .w(px(220.))
                        .flex_none()
                        .truncate()
                        .text_color(fg)
                        .child(transfer.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(4.))
                        .rounded_full()
                        .bg(fg.opacity(0.08))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(match transfer.state {
                                    TransferState::Running => accent,
                                    TransferState::Done => green,
                                    TransferState::Failed(_) => red,
                                })
                                .w(relative(if running { part } else { 1. })),
                        ),
                )
                .child(
                    div()
                        .w(px(170.))
                        .flex_none()
                        .truncate()
                        .text_right()
                        .text_caption()
                        .text_color(color)
                        .font_features(crate::theme::tabular_numbers())
                        .child(status),
                )
                .when(running, |d| {
                    d.child(
                        crate::ui::icon_button_dense(
                            ("transfer-stop", id),
                            IconName::CircleStop,
                            "Stop",
                        )
                        .on_click(cx.listener(move |this, _, _, _| {
                            if let Some(t) = this.transfers.iter().find(|t| t.id == id) {
                                t.progress.cancel.store(true, Ordering::Relaxed);
                            }
                        })),
                    )
                })
                .when_some(shown, |d, path| {
                    d.child(
                        Button::new(("transfer-show", id))
                            .ghost()
                            .xsmall()
                            .icon(IconName::FolderOpen)
                            .tooltip("Show in Finder")
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                    )
                })
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(border)
            .bg(crate::theme::chrome(cx))
            .child(
                div()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .px_3()
                    .text_caption()
                    .text_color(muted)
                    .child("Transfers")
                    .child(div().flex_1())
                    .when(finished, |d| {
                        d.child(
                            Button::new("transfers-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear Finished")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.transfers
                                        .retain(|t| matches!(t.state, TransferState::Running));
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("transfers-list")
                    .max_h(px(130.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An upload finished into this folder: show what arrived.
        if std::mem::take(&mut self.reload_after_upload) && !self.loading {
            self.refresh(window, cx);
        }
        let t = cx.theme();
        let (muted, red, background) = (t.muted_foreground, t.red, t.background);
        let count = self.entries.len();
        let list = uniform_list(
            "file-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h_0();
        let note = if self.sftp.is_none() && self.loading {
            Some("Opening the server's files…")
        } else if count == 0 && self.loading {
            Some("Loading…")
        } else if count == 0 && self.sftp.is_some() {
            Some("This folder is empty.")
        } else {
            None
        };
        div()
            .id("files-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                this.upload_asking(dropped.paths().to_vec(), window, cx);
            }))
            .child(self.render_toolbar(cx))
            .children(self.sftp.as_ref().filter(|sftp| sftp.over_scp()).map(|_| {
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("This server has no SFTP. Files go over SCP and shell commands.")
            }))
            .children(self.ask.as_ref().map(|ask| self.render_ask(ask, cx)))
            .children(self.error.clone().map(|e| {
                div()
                    .id("files-error")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(red)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error = None;
                        cx.notify();
                    }))
                    .child(e)
            }))
            .child(self.render_header(cx))
            .child(match note {
                Some(note) => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(muted)
                    .child(note)
                    .into_any_element(),
                None => list.into_any_element(),
            })
            .when(!self.transfers.is_empty(), |d| {
                d.child(self.render_transfers(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{SortBy, size_text, sorted};
    use crate::ssh::sftp::Entry;

    fn entry(name: &str, is_dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            is_dir,
            is_link: false,
            size,
            modified: None,
            mode: None,
        }
    }

    #[test]
    fn folders_come_first_and_hidden_files_hide() {
        let list = vec![
            entry("b.txt", false, 5),
            entry(".env", false, 1),
            entry("Zed", true, 0),
            entry("a.txt", false, 9),
        ];
        let names = |list: Vec<Entry>| list.into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(
            names(sorted(list.clone(), (SortBy::Name, true), false)),
            ["Zed", "a.txt", "b.txt"]
        );
        assert_eq!(
            names(sorted(list, (SortBy::Size, false), true)),
            ["Zed", "a.txt", "b.txt", ".env"]
        );
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(52 * 1024 * 1024), "52 MB");
    }
}
