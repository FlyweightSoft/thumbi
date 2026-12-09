//! Bringing things into a folder: uploads, pasted images and files, and
//! objects copied, cut or dragged from elsewhere in the store. Anything
//! that would land on a name already taken is asked about first:
//! Replace, Keep Both (`name 2.png`) or Skip.
//!
//! Also: text files edited in place, new text files, Download to….

use super::*;

/// What is coming in.
#[derive(Clone)]
pub(super) enum Source {
    /// A file or folder on this Mac.
    Local(PathBuf),
    /// Bytes from the clipboard, with their type.
    Bytes(Arc<Vec<u8>>, &'static str),
    /// An object or folder of this store; `cut`: moved, not copied.
    Object {
        bucket: String,
        entry: Entry,
        cut: bool,
    },
    /// An object or folder of another store (a second pane's), copied.
    Foreign {
        store: Arc<Store>,
        bucket: String,
        entry: Entry,
    },
}

#[derive(Clone)]
pub(super) struct Incoming {
    pub source: Source,
    pub bucket: String,
    /// Where it lands; a folder's ends with `/`.
    pub key: String,
}

impl Incoming {
    fn verb(&self) -> &'static str {
        match &self.source {
            Source::Local(_) | Source::Bytes(..) => "Upload",
            Source::Foreign { .. } => "Copy",
            Source::Object { cut: true, .. } => "Move",
            Source::Object { cut: false, .. } => "Copy",
        }
    }
}

/// What ⌘C or ⌘X picked up.
pub(super) struct Clip {
    pub bucket: String,
    pub entries: Vec<Entry>,
    pub cut: bool,
    /// What went onto the system clipboard with it: a paste only uses the
    /// clip while that is still there.
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Replace,
    KeepBoth,
    Skip,
}

/// Rows being dragged (onto a folder or a breadcrumb, to move them there).
/// (Search hits carry their path below the search in `name`: keys say
/// where things go.)
#[derive(Clone)]
pub(super) struct DragRows {
    /// The pane's store: rows dropped on another store's pane are copied.
    pub store: Arc<Store>,
    pub bucket: String,
    pub entries: Vec<Entry>,
}

impl Render for DragRows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let label = match self.entries.as_slice() {
            [one] => one.name.clone(),
            many => format!("{} items", many.len()),
        };
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(t.popover)
            .border_1()
            .border_color(t.border)
            .shadow_md()
            .text_sm()
            .text_color(t.foreground)
            .child(
                Icon::new(if self.entries.len() == 1 && !self.entries[0].is_dir {
                    preview::kind_of(&self.entries[0].name).icon()
                } else {
                    IconName::Folder
                })
                .size(px(14.))
                .text_color(t.muted_foreground),
            )
            .child(label)
    }
}

/// `Pasted image 2026-12-09 at 18.30.05.png`.
fn pasted_name(ext: &str) -> String {
    let now = chrono::Local::now();
    format!("Pasted image {}.{ext}", now.format("%Y-%m-%d at %H.%M.%S"))
}

/// `true` when `to` is `folder` itself or inside it.
fn inside(folder: &str, to: &str) -> bool {
    folder.ends_with('/') && to.starts_with(folder)
}

impl StoreView {
    // ---- bringing in ----

    /// Upload files and folders from this Mac into this folder.
    pub(super) fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let items = paths
            .into_iter()
            .filter_map(|path| {
                let name = path.file_name()?.to_string_lossy().to_string();
                let slash = if path.is_dir() { "/" } else { "" };
                Some(Incoming {
                    key: format!("{}{name}{slash}", self.prefix),
                    source: Source::Local(path),
                    bucket: bucket.clone(),
                })
            })
            .collect();
        self.bring(items, cx);
    }

    /// Start bringing things in: what lands on a free name goes at once;
    /// the rest is asked about.
    pub(super) fn bring(&mut self, items: Vec<Incoming>, cx: &mut Context<Self>) {
        let mut check = Vec::new();
        for item in items {
            match &item.source {
                Source::Object { bucket, entry, cut }
                    if *bucket == item.bucket && entry.key == item.key =>
                {
                    // Onto itself: a move does nothing; a copy is a copy.
                    if !*cut {
                        self.run_incoming(item.clone(), true, cx);
                    }
                }
                Source::Object { bucket, entry, .. }
                    if *bucket == item.bucket && inside(&entry.key, &item.key) =>
                {
                    self.error = Some(format!("“{}” can't go inside itself.", entry.name));
                    cx.notify();
                }
                _ => check.push(item),
            }
        }
        if check.is_empty() {
            return;
        }
        let store = self.store.clone();
        let keys: Vec<(String, String)> = check
            .iter()
            .map(|i| (i.bucket.clone(), i.key.clone()))
            .collect();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let taken = crate::db::run_db(async move {
                let mut taken = Vec::new();
                for (bucket, key) in &keys {
                    taken.push(store.exists(bucket, key).await?);
                }
                Ok::<_, String>(taken)
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let taken = match taken {
                    Ok(taken) => taken,
                    Err(e) => {
                        this.error = Some(e);
                        cx.notify();
                        return;
                    }
                };
                let mut asked = Vec::new();
                for (item, taken) in check.into_iter().zip(taken) {
                    if taken {
                        asked.push(item);
                    } else {
                        this.run_incoming(item, false, cx);
                    }
                }
                if !asked.is_empty() {
                    // (Another question waiting joins this one.)
                    if let Some(Ask::Conflict(before)) = this.ask.take() {
                        asked.splice(0..0, before);
                    }
                    this.ask(Ask::Conflict(asked), cx);
                }
            });
        })
        .detach();
    }

    /// The answer to “already there”.
    pub(super) fn resolve(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(Ask::Conflict(items)) = self.ask.take() else {
            return;
        };
        if choice != Choice::Skip {
            for item in items {
                self.run_incoming(item, choice == Choice::KeepBoth, cx);
            }
        }
        cx.notify();
    }

    /// Bring one thing in, as a job; `keep_both`: under a free name.
    fn run_incoming(&mut self, item: Incoming, keep_both: bool, cx: &mut Context<Self>) {
        let label = format!("{} {}", item.verb(), name_of(&item.key));
        let store = self.store.clone();
        let progress = Arc::new(Progress::default());
        let moved = progress.clone();
        self.job(
            label,
            true,
            Some(progress),
            async move {
                let Incoming {
                    source,
                    bucket,
                    key,
                } = item;
                let key = if keep_both {
                    store.free_key(&bucket, &key).await?
                } else {
                    key
                };
                let renamed = || format!(" as {}", name_of(&key));
                let note = if keep_both { renamed() } else { String::new() };
                let count = match source {
                    Source::Local(path) => {
                        let name = name_of(&key).trim_end_matches('/').to_string();
                        store
                            .upload_as(&bucket, &path, &parent(&key), Some(&name), &moved)
                            .await?
                    }
                    Source::Bytes(bytes, content_type) => {
                        store.put_bytes(&bucket, &key, &bytes, content_type).await?;
                        1
                    }
                    Source::Foreign {
                        store: from,
                        bucket: from_bucket,
                        entry,
                    } => {
                        from.copy_to_store(
                            &from_bucket,
                            &entry.key,
                            entry.size,
                            &store,
                            &bucket,
                            &key,
                            &moved,
                        )
                        .await?
                    }
                    Source::Object {
                        bucket: from_bucket,
                        entry,
                        cut,
                    } => {
                        if cut {
                            store
                                .move_to(
                                    &from_bucket,
                                    &entry.key,
                                    entry.size,
                                    &bucket,
                                    &key,
                                    &moved,
                                )
                                .await?
                        } else {
                            store
                                .copy(&from_bucket, &entry.key, entry.size, &bucket, &key, &moved)
                                .await?
                        }
                    }
                };
                Ok(match count {
                    1 => format!("done{note}"),
                    n => format!("{n} objects{note}"),
                })
            },
            cx,
        );
    }

    // ---- clipboard ----

    /// ⌘C / ⌘X: remember the selection (and put its paths on the
    /// clipboard, for pasting elsewhere as text).
    pub(super) fn clip_selection(&mut self, cut: bool, cx: &mut Context<Self>) {
        let (Some(bucket), entries) = (self.bucket.clone(), self.picked()) else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let text = entries
            .iter()
            .map(|e| format!("s3://{bucket}/{}", e.key))
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.clip = Some(Clip {
            bucket,
            entries,
            cut,
            text,
        });
        cx.notify();
    }

    /// The row was cut and is waiting to be pasted (drawn faded).
    pub(super) fn is_cut(&self, key: &str) -> bool {
        self.clip.as_ref().is_some_and(|c| {
            c.cut
                && Some(&c.bucket) == self.bucket.as_ref()
                && c.entries.iter().any(|e| e.key == key)
        })
    }

    /// ⌘V: an image or files on the clipboard are uploaded here; what ⌘C
    /// or ⌘X picked up in the store is copied or moved here.
    pub(super) fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        if self.search.is_some() {
            self.error = Some("Open a folder to paste into it.".into());
            cx.notify();
            return;
        }
        let item = cx.read_from_clipboard();
        let mut text = None;
        for entry in item.iter().flat_map(|i| i.entries()) {
            match entry {
                ClipboardEntry::Image(image) => {
                    let (ext, content_type) = match image.format {
                        ImageFormat::Png => ("png", "image/png"),
                        ImageFormat::Jpeg => ("jpg", "image/jpeg"),
                        ImageFormat::Gif => ("gif", "image/gif"),
                        ImageFormat::Webp => ("webp", "image/webp"),
                        ImageFormat::Svg => ("svg", "image/svg+xml"),
                        ImageFormat::Bmp => ("bmp", "image/bmp"),
                        ImageFormat::Tiff => ("tiff", "image/tiff"),
                        _ => ("png", "image/png"),
                    };
                    let key = format!("{}{}", self.prefix, pasted_name(ext));
                    let bytes = Arc::new(image.bytes.clone());
                    self.bring(
                        vec![Incoming {
                            source: Source::Bytes(bytes, content_type),
                            bucket,
                            key,
                        }],
                        cx,
                    );
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.upload(paths.paths().to_vec(), cx);
                    return;
                }
                ClipboardEntry::String(s) => text = Some(s.text().clone()),
            }
        }
        let Some(clip) = self
            .clip
            .as_ref()
            .filter(|c| Some(&c.text) == text.as_ref())
        else {
            return;
        };
        let cut = clip.cut;
        let items = clip
            .entries
            .iter()
            .map(|entry| Incoming {
                key: format!(
                    "{}{}{}",
                    self.prefix,
                    name_of(&entry.key),
                    if entry.is_dir { "/" } else { "" }
                ),
                source: Source::Object {
                    bucket: clip.bucket.clone(),
                    entry: entry.clone(),
                    cut,
                },
                bucket: bucket.clone(),
            })
            .collect();
        if cut {
            // A cut is pasted once.
            self.clip = None;
        }
        self.bring(items, cx);
    }

    // ---- dragging ----

    /// What a drag that starts on row `ix` carries: the selection when
    /// the row is in it, else the row.
    pub(super) fn drag_rows(&self, ix: usize) -> Option<DragRows> {
        let bucket = self.bucket.clone()?;
        let entries = if self.selected.contains(&ix) {
            self.picked()
        } else {
            vec![self.rows.get(ix)?.clone()]
        };
        Some(DragRows {
            store: self.store.clone(),
            bucket,
            entries,
        })
    }

    /// Rows dropped on a folder (or a breadcrumb): moved into it.
    pub(super) fn drop_rows(&mut self, drag: &DragRows, folder: &str, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let same_store = Arc::ptr_eq(&drag.store, &self.store);
        let items = drag
            .entries
            .iter()
            // Dropped where it is already: nothing to do.
            .filter(|e| !(same_store && drag.bucket == bucket && parent(&e.key) == folder))
            .map(|entry| Incoming {
                key: format!(
                    "{folder}{}{}",
                    name_of(&entry.key),
                    if entry.is_dir { "/" } else { "" }
                ),
                source: if same_store {
                    Source::Object {
                        bucket: drag.bucket.clone(),
                        entry: entry.clone(),
                        cut: true,
                    }
                } else {
                    Source::Foreign {
                        store: drag.store.clone(),
                        bucket: drag.bucket.clone(),
                        entry: entry.clone(),
                    }
                },
                bucket: bucket.clone(),
            })
            .collect();
        self.bring(items, cx);
    }

    // ---- download to ----

    /// Download into a folder chosen first.
    pub(super) fn download_to(
        &mut self,
        entries: Vec<Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download Here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut dirs))) = dir.await
                && let Some(dir) = dirs.pop()
            {
                let _ = this.update(cx, |this, cx| this.download_into(entries, Some(dir), cx));
            }
        })
        .detach();
    }

    // ---- editing text ----

    /// The text preview can be edited: all of it was fetched.
    pub(super) fn can_edit(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| {
            p.text.is_some() && matches!(p.state, PreviewState::Ready(Shown::Text(_, false)))
        })
    }

    pub(super) fn editing(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.editing)
    }

    /// Editing, with changes not saved.
    pub(super) fn unsaved(&self, cx: &App) -> bool {
        self.preview.as_ref().is_some_and(|p| {
            p.editing
                && match (&p.state, &p.text) {
                    (PreviewState::Ready(Shown::Text(saved, _)), Some(editor)) => {
                        *editor.read(cx).text() != **saved
                    }
                    _ => false,
                }
        })
    }

    pub(super) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit() {
            return;
        }
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        let Some(editor) = p.text.clone() else {
            return;
        };
        p.editing = true;
        p.show_rich = false;
        self.viewer = self.viewer || !self.preview_open;
        editor.update(cx, |st, cx| st.set_readonly(false, cx));
        editor.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Back to what was saved, read-only again.
    pub(super) fn discard_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        p.editing = false;
        if let (PreviewState::Ready(Shown::Text(saved, _)), Some(editor)) = (&p.state, &p.text) {
            let saved = saved.clone();
            editor.update(cx, |st, cx| {
                st.set_value(saved, window, cx);
                st.set_readonly(true, cx);
            });
        }
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// ⌘S: upload the text; it stays open, read-only.
    pub(super) fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let Some(p) = self.preview.as_ref().filter(|p| p.editing) else {
            return;
        };
        let Some(editor) = p.text.clone() else {
            return;
        };
        let text = editor.read(cx).text().to_string();
        let key = p.entry.key.clone();
        let store = self.store.clone();
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            label: format!("Save {}", name_of(&key)),
            state: JobState::Running,
            progress: None,
        });
        self.focus.focus(window, cx);
        cx.notify();
        let body = text.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let saved = {
                let key = key.clone();
                crate::db::run_db(async move { store.put_text(&bucket, &key, &body).await }).await
            };
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let ok = saved.is_ok();
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = match saved {
                        Ok(()) => JobState::Done("saved".into()),
                        Err(e) => JobState::Failed(e),
                    };
                }
                if ok && let Some(p) = this.preview.as_mut().filter(|p| p.entry.key == key) {
                    p.editing = false;
                    p.entry.size = text.len() as u64;
                    p.state = PreviewState::Ready(Shown::Text(text.clone(), false));
                    if let Some(editor) = &p.text {
                        editor.update(cx, |st, cx| st.set_readonly(true, cx));
                    }
                    this.error = None;
                }
                if ok {
                    this.reload(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make an empty text file here, then open it for editing.
    pub(super) fn new_file(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let key = format!("{}{name}", self.prefix);
        let store = self.store.clone();
        self.select_next = Some(key.clone());
        self.edit_next = preview::kind_of(&name).viewable().then(|| key.clone());
        self.job(
            format!("New file {name}"),
            true,
            None,
            async move {
                if store.exists(&bucket, &key).await? {
                    return Err(format!("{} is there already.", name_of(&key)));
                }
                store.put_text(&bucket, &key, "").await?;
                Ok("created".into())
            },
            cx,
        );
    }

    /// Rename a file or a folder (with all in it) where it is.
    pub(super) fn rename_entry(&mut self, entry: Entry, name: String, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let slash = if entry.is_dir { "/" } else { "" };
        let to = format!("{}{name}{slash}", parent(&entry.key));
        if to == entry.key {
            return;
        }
        let store = self.store.clone();
        let from = entry.key.clone();
        let progress = entry.is_dir.then(|| Arc::new(Progress::default()));
        let moved = progress.clone().unwrap_or_default();
        self.select_next = Some(to.clone());
        self.job(
            format!("Rename {}", name_of(&from)),
            true,
            progress,
            async move {
                if store.exists(&bucket, &to).await? {
                    return Err(format!("{} is there already.", name_of(&to)));
                }
                let count = store
                    .move_to(&bucket, &from, entry.size, &bucket, &to, &moved)
                    .await?;
                Ok(match count {
                    0 | 1 => format!("now {}", name_of(&to)),
                    n => format!("now {} ({n} objects)", name_of(&to)),
                })
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_folder_cannot_go_inside_itself() {
        assert!(super::inside("a/", "a/b/"));
        assert!(super::inside("a/", "a/"));
        assert!(!super::inside("a/", "ab/"));
        assert!(!super::inside("a.txt", "a.txt/x"));
    }
}
