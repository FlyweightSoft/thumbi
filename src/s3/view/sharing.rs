//! Sharing and working across places: links for any time and links to
//! upload, "Copy as…" snippets, bookmarks and recent folders, syncing a
//! folder on this Mac, and a second pane (on any S3 connection) to drag
//! between.

use super::*;
use crate::s3::places::{self, Place};
use crate::s3::share::{self, Snippet, SyncPlan, Target};

/// A comparison of a folder here with one in the store.
pub(super) struct SyncState {
    pub dir: PathBuf,
    pub bucket: String,
    pub prefix: String,
    /// None while comparing.
    pub plan: Option<Result<SyncPlan, String>>,
    /// A push or pull is running.
    pub busy: bool,
}

fn total(list: &[(String, u64)]) -> u64 {
    list.iter().map(|(_, s)| s).sum()
}

impl StoreView {
    // ---- links ----

    /// Copy a link that uploads one file to `key` here.
    pub(super) fn copy_upload_link(&mut self, key: String, seconds: u32, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let k = key.clone();
            let link =
                crate::db::run_db(async move { store.upload_link(&bucket, &k, seconds).await })
                    .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let state = match link {
                    Ok(link) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(link));
                        JobState::Done(format!(
                            "copied; for {}, with: curl -T FILE 'LINK'",
                            share::duration_text(seconds)
                        ))
                    }
                    Err(e) => JobState::Failed(e),
                };
                this.push_note(format!("Upload link for {}", name_of(&key)), state, cx);
            });
        })
        .detach();
    }

    /// A finished job of one step (a link, a copy) in the strip.
    pub(super) fn push_note(&mut self, label: String, state: JobState, cx: &mut Context<Self>) {
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            label,
            state,
            progress: None,
        });
        cx.notify();
    }

    // ---- copy as ----

    /// `entry`: a file or folder; None: the folder open.
    pub(super) fn copy_as(
        &mut self,
        entry: Option<Entry>,
        kind: Snippet,
        with_secret: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let key = entry.map(|e| e.key).unwrap_or_else(|| self.prefix.clone());
        let secret = with_secret
            .then(|| crate::db::load_password(&self.conn.id).ok())
            .flatten();
        let target = Target {
            endpoint: self.store.endpoint(),
            region: self.store.region_name(),
            access_key: self.store.access_key(),
            secret,
            path_style: self.store.path_style(),
            bucket,
            key,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(target.snippet(kind)));
        let name = share::SNIPPETS
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, n)| *n)
            .unwrap_or("Snippet");
        let note = if with_secret {
            "copied, secret key included"
        } else {
            "copied"
        };
        self.push_note(name.to_string(), JobState::Done(note.into()), cx);
    }

    /// The "Copy As" items, for `entry` (None: the folder open).
    pub(super) fn copy_as_menu(
        &self,
        menu: PopupMenu,
        entry: Option<Entry>,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        let mut menu = menu;
        for (kind, name) in share::SNIPPETS {
            let (this, entry) = (cx.entity(), entry.clone());
            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                this.update(cx, |view, cx| view.copy_as(entry.clone(), kind, false, cx))
            }));
        }
        let (this, entry) = (cx.entity(), entry.clone());
        menu.separator().item(
            PopupMenuItem::new(".env Settings with the Secret Key").on_click(move |_, _, cx| {
                this.update(cx, |view, cx| {
                    view.copy_as(entry.clone(), Snippet::Env, true, cx)
                })
            }),
        )
    }

    // ---- places ----

    fn here(&self) -> Option<Place> {
        Some(Place {
            bucket: self.bucket.clone()?,
            prefix: self.prefix.clone(),
        })
    }

    /// Opened a folder: remember it.
    pub(super) fn note_visit(&mut self) {
        if let Some(place) = self.here() {
            // (As they are now: another window may have the same store open.)
            self.places = places::load(&self.conn.id);
            self.places.visited(place);
            places::save(&self.conn.id, &self.places);
        }
    }

    pub(super) fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.here() {
            // What the button showed decides, on the places as they are now.
            let marked = self.places.is_bookmarked(&place);
            self.places = places::load(&self.conn.id);
            if self.places.is_bookmarked(&place) == marked {
                self.places.toggle(place);
            }
            places::save(&self.conn.id, &self.places);
            cx.notify();
        }
    }

    pub(super) fn go_place(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.bucket.as_deref() != Some(place.bucket.as_str()) {
            self.history
                .push((self.bucket.clone(), self.prefix.clone()));
            self.bucket = Some(place.bucket);
            self.open(place.prefix, cx);
        } else {
            self.go(place.prefix, cx);
        }
    }

    pub(super) fn render_places(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let marked = self.here().is_some_and(|p| self.places.is_bookmarked(&p));
        let this = cx.entity();
        let places = self.places.clone();
        let here = self.here();
        div()
            .flex()
            .items_center()
            .child(
                crate::ui::icon_button(
                    "s3-bookmark",
                    if marked {
                        IconName::BookmarkCheck
                    } else {
                        IconName::Bookmark
                    },
                    if marked {
                        "Remove the Bookmark"
                    } else {
                        "Bookmark This Folder"
                    },
                )
                .disabled(self.bucket.is_none())
                .selected(marked)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_bookmark(cx))),
            )
            .child(
                Button::new("s3-places")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Clock).size(px(13.)))
                    .dropdown_caret(true)
                    .tooltip("Bookmarks and Recent Folders")
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu.scrollable(true).max_h(px(460.)).label("Bookmarks");
                        let item = |place: &Place, menu: PopupMenu| {
                            let (this, place) = (this.clone(), place.clone());
                            menu.item(
                                PopupMenuItem::new(place.label())
                                    .checked(here.as_ref() == Some(&place))
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |view, cx| view.go_place(place.clone(), cx))
                                    }),
                            )
                        };
                        if places.bookmarks.is_empty() {
                            menu = menu.item(
                                PopupMenuItem::new("None yet: ☆ bookmarks a folder").disabled(true),
                            );
                        }
                        for place in &places.bookmarks {
                            menu = item(place, menu);
                        }
                        menu = menu.separator().label("Recent");
                        for place in places.recent.iter().skip(1).take(10) {
                            menu = item(place, menu);
                        }
                        menu
                    }),
            )
    }

    // ---- sync ----

    /// Choose a folder on this Mac, then compare it with the one open.
    pub(super) fn choose_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bucket.is_none() {
            return;
        }
        let dir = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Compare".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut dirs))) = dir.await
                && let Some(dir) = dirs.pop()
            {
                let _ = this.update(cx, |this, cx| this.start_sync(dir, cx));
            }
        })
        .detach();
    }

    pub(super) fn start_sync(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        let prefix = self.prefix.clone();
        self.sync = Some(SyncState {
            dir: dir.clone(),
            bucket: bucket.clone(),
            prefix: prefix.clone(),
            plan: None,
            busy: false,
        });
        self.viewer = false;
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let compared = crate::db::run_db(async move {
                let local = {
                    let dir = dir.clone();
                    tokio::task::spawn_blocking(move || share::local_files(&dir))
                        .await
                        .map_err(|e| e.to_string())??
                };
                let remote = store.remote_files(&bucket, &prefix).await?;
                Ok::<_, String>(share::plan_sync(&local, &remote))
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(s) = this.sync.as_mut() {
                    s.plan = Some(compared);
                    s.busy = false;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Copy one way: `push` up to the store, else down to this Mac.
    fn run_sync(&mut self, push: bool, cx: &mut Context<Self>) {
        let Some(s) = self.sync.as_mut() else {
            return;
        };
        let Some(Ok(plan)) = &s.plan else {
            return;
        };
        let list = if push {
            plan.push.clone()
        } else {
            plan.pull.clone()
        };
        if list.is_empty() {
            return;
        }
        s.busy = true;
        let (dir, bucket, prefix) = (s.dir.clone(), s.bucket.clone(), s.prefix.clone());
        let store = self.store.clone();
        let progress = Arc::new(Progress::default());
        let moved = progress.clone();
        let n = list.len();
        let label = if push {
            format!(
                "Upload {n} file{} to {}",
                if n == 1 { "" } else { "s" },
                self.where_(&prefix)
            )
        } else {
            format!(
                "Download {n} file{} to {}",
                if n == 1 { "" } else { "s" },
                dir.display()
            )
        };
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            label,
            state: JobState::Running,
            progress: Some(progress),
        });
        self.tick(cx);
        cx.notify();
        let again = dir.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let done = crate::db::run_db(async move {
                if push {
                    let paths: Vec<String> = list.into_iter().map(|(p, _)| p).collect();
                    store.push(&bucket, &prefix, &dir, &paths, &moved).await
                } else {
                    store.pull(&bucket, &prefix, &dir, &list, &moved).await
                }
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = match done {
                        Ok(n) => JobState::Done(format!("{n} done")),
                        Err(e) => JobState::Failed(e),
                    };
                }
                if push {
                    this.reload(cx);
                }
                // Compare again: what is left to do.
                if this.sync.is_some() {
                    this.start_sync(again, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_sync(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.sync.as_ref()?;
        let t = cx.theme();
        let (fg, muted, border, red) = (t.foreground, t.muted_foreground, t.border, t.red);
        let size = crate::server::files::size_text;
        let column = |id: &'static str,
                      title: String,
                      list: &[(String, u64)],
                      button: String,
                      push: bool,
                      cx: &mut Context<Self>| {
            let mut names = div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .text_caption();
            for (path, bytes) in list.iter().take(1000) {
                names = names.child(
                    div()
                        .flex()
                        .gap_2()
                        .px_3()
                        .py_0p5()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(fg)
                                .child(path.clone()),
                        )
                        .child(div().flex_none().text_color(muted).child(size(*bytes))),
                );
            }
            if list.len() > 1000 {
                names = names.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_color(muted)
                        .child(format!("and {} more", list.len() - 1000)),
                );
            }
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .border_1()
                .border_color(border)
                .rounded_md()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(title),
                        )
                        .child(
                            Button::new(if push { "s3-sync-push" } else { "s3-sync-pull" })
                                .small()
                                .primary()
                                .label(button)
                                .disabled(list.is_empty() || s.busy)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.run_sync(push, cx)),
                                ),
                        ),
                )
                .child(if list.is_empty() {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(muted)
                        .child("Nothing to copy.")
                        .into_any_element()
                } else {
                    names.into_any_element()
                })
        };
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(
                Icon::new(IconName::FolderSync)
                    .size(px(15.))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(fg)
                    .child(format!(
                        "{}  ⇄  s3://{}/{}",
                        s.dir.display(),
                        s.bucket,
                        s.prefix
                    )),
            )
            .child(
                Button::new("s3-sync-again")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                    .label("Compare Again")
                    .disabled(s.busy || s.plan.is_none())
                    .on_click(cx.listener({
                        let dir = s.dir.clone();
                        move |this, _, _, cx| this.start_sync(dir.clone(), cx)
                    })),
            )
            .child(
                Button::new("s3-sync-close")
                    .small()
                    .ghost()
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync = None;
                        cx.notify();
                    })),
            );
        let body: AnyElement = match &s.plan {
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child("Comparing the two folders…")
                .into_any_element(),
            Some(Err(e)) => div().flex_1().p_4().text_sm().text_color(red).child(e.clone()).into_any_element(),
            Some(Ok(plan)) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(muted)
                        .child(format!(
                            "{} the same on both sides. A file goes across when the other side has none, its size differs, or it changed later. Nothing is deleted.",
                            plan.same
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .gap_3()
                        .child(column(
                            "s3-sync-up",
                            format!("To the store: {} ({})", plan.push.len(), size(total(&plan.push))),
                            &plan.push,
                            format!("Upload {}", plan.push.len()),
                            true,
                            cx,
                        ))
                        .child(column(
                            "s3-sync-down",
                            format!("To this Mac: {} ({})", plan.pull.len(), size(total(&plan.pull))),
                            &plan.pull,
                            format!("Download {}", plan.pull.len()),
                            false,
                            cx,
                        )),
                )
                .into_any_element(),
        };
        Some(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(head)
                .child(body)
                .into_any_element(),
        )
    }

    // ---- a second pane ----

    /// Open a second pane beside this one: on this connection (`None`) or
    /// another saved S3 connection.
    pub(super) fn open_split(
        &mut self,
        other: Option<crate::db::SavedConnection>,
        cx: &mut Context<Self>,
    ) {
        let Some(conn) = other else {
            let (store, conn) = (self.store.clone(), self.conn.clone());
            self.attach_split(store, conn, cx);
            return;
        };
        let secret = crate::db::load_password(&conn.id).unwrap_or_default();
        let label = format!("Open {}", conn.name);
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.push(Job {
            id,
            label,
            state: JobState::Running,
            progress: None,
        });
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let c = conn.clone();
            let store = crate::db::run_db(async move { crate::s3::connect(c, secret).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(job) = this.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = match &store {
                        Ok(_) => JobState::Done("open".into()),
                        Err(e) => JobState::Failed(e.clone()),
                    };
                }
                if let Ok(store) = store {
                    this.attach_split(Arc::new(store), conn, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attach_split(
        &mut self,
        store: Arc<Store>,
        conn: crate::db::SavedConnection,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity().downgrade();
        let bucket = self.bucket.clone();
        let same = Arc::ptr_eq(&store, &self.store);
        let pane = cx.new(|cx| {
            let mut pane = StoreView::new(store, conn, cx);
            pane.secondary = true;
            pane.preview_open = false;
            pane.peer = Some(me);
            // The same connection opens where this one is.
            if same && let Some(bucket) = bucket {
                pane.bucket = Some(bucket);
                pane.reload(cx);
            }
            pane
        });
        self.preview_open = false;
        self.preview = None;
        self.peer = Some(pane.downgrade());
        self.split = Some(pane);
        cx.notify();
    }

    pub(super) fn close_split(&mut self, cx: &mut Context<Self>) {
        self.split = None;
        self.peer = None;
        cx.notify();
    }

    /// The "Second Pane" button: open (choosing where) or close.
    pub(super) fn render_split_button(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.secondary {
            return div().into_any_element();
        }
        if self.split.is_some() {
            return Button::new("s3-split")
                .small()
                .ghost()
                .icon(Icon::new(IconName::PanelRightClose).size(px(13.)))
                .label("Close Pane")
                .tooltip("Close the Second Pane")
                .on_click(cx.listener(|this, _, _, cx| this.close_split(cx)))
                .into_any_element();
        }
        let this = cx.entity();
        let own = self.conn.id.clone();
        Button::new("s3-split")
            .small()
            .ghost()
            .icon(Icon::new(IconName::Columns2).size(px(13.)))
            .label("Two Panes")
            .dropdown_caret(true)
            .tooltip("A Second Pane to Drag Between")
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.item(PopupMenuItem::new("This Connection").on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |view, cx| view.open_split(None, cx))
                }));
                let others: Vec<crate::db::SavedConnection> = crate::db::load_connections()
                    .into_iter()
                    .filter(|c| c.engine == crate::engine::Engine::S3 && c.id != own)
                    .collect();
                // (Named with their workspace: each may have a "File Storage".)
                let workspaces = crate::workspaces::load();
                if !others.is_empty() {
                    menu = menu.separator().label("Another S3 Connection");
                }
                for conn in others {
                    let this = this.clone();
                    let label = crate::workspaces::qualified_name(&workspaces, &conn);
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        this.update(cx, |view, cx| view.open_split(Some(conn.clone()), cx))
                    }));
                }
                menu
            })
            .into_any_element()
    }
}
