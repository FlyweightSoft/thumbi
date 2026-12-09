//! Knowing what is there: the Info pane (an object's headers, storage
//! class and tags, changed in place), sizes of folders and buckets, the
//! filters menu, the thumbnail grid, and the richer previews (CSV as a
//! table, Markdown rendered, JSON as a tree, a ZIP's files).

use std::collections::HashSet;

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::text::TextView;

use super::*;
use crate::s3::filter::{self, Filters};
use crate::s3::info::{Headers, Info, Usage};
use crate::s3::preview::{JsonKind, Rich};

/// Thumbnails are made of images up to this size.
const THUMB_MAX: u64 = 10 * 1024 * 1024;
/// Thumbnails fetched for one folder, at most.
const THUMBS_MAX: usize = 300;
/// Table rows and tree lines drawn, at most.
const ROWS_MAX: usize = 2000;

pub(super) enum Thumb {
    Loading,
    Ready(Arc<Image>),
    Failed,
}

/// The Info pane's object.
pub(super) struct InfoState {
    pub key: String,
    pub info: Option<Result<Info, String>>,
    pub inputs: Option<InfoInputs>,
    pub saving: bool,
    /// A word after saving (or why it failed).
    pub note: Option<(bool, String)>,
}

pub(super) struct InfoInputs {
    content_type: Entity<InputState>,
    cache_control: Entity<InputState>,
    disposition: Entity<InputState>,
    tags: Entity<TextareaState>,
}

/// A size being worked out (or worked out).
pub(super) struct UsageState {
    pub bucket: String,
    pub prefix: String,
    pub result: Option<Result<Usage, String>>,
    pub cancel: Arc<AtomicBool>,
}

/// The richer forms of a text preview, made once.
#[derive(Default)]
pub(super) struct RichCache {
    pub table: Option<Vec<Vec<String>>>,
    pub markdown: Option<SharedString>,
    pub json: Option<Result<serde_json::Value, String>>,
    pub open: HashSet<String>,
}

/// `env=dev` lines as tags.
fn parse_tags(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut tags = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once('=').unwrap_or((line, ""));
        let k = k.trim();
        if k.is_empty() {
            return Err(format!("“{line}” has no name before the =."));
        }
        tags.push((k.to_string(), v.trim().to_string()));
    }
    if tags.len() > 10 {
        return Err("S3 keeps at most 10 tags on an object.".into());
    }
    Ok(tags)
}

fn size_text(bytes: u64) -> String {
    crate::server::files::size_text(bytes)
}

impl StoreView {
    // ---- the Info pane ----

    pub(super) fn set_info_pane(&mut self, on: bool, cx: &mut Context<Self>) {
        self.info_pane = on;
        self.preview_open = true;
        self.viewer = false;
        self.sync_preview(cx);
        self.sync_info(cx);
        cx.notify();
    }

    /// Read the details of the one selected file, when the pane shows.
    pub(super) fn sync_info(&mut self, cx: &mut Context<Self>) {
        if !self.info_pane || !self.preview_open {
            return;
        }
        let one = match self.picked().as_slice() {
            [e] if !e.is_dir => Some(e.key.clone()),
            _ => None,
        };
        let Some(key) = one else {
            self.info = None;
            return;
        };
        if self.info.as_ref().is_some_and(|i| i.key == key) {
            return;
        }
        self.load_info(key, None, cx);
    }

    fn load_info(&mut self, key: String, note: Option<(bool, String)>, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        self.info = Some(InfoState {
            key: key.clone(),
            info: None,
            inputs: None,
            saving: false,
            note,
        });
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let read = {
                let key = key.clone();
                crate::db::run_db(async move { store.info(&bucket, &key).await }).await
            };
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(i) = this.info.as_mut().filter(|i| i.key == key) {
                    i.info = Some(read);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The pane's inputs, made with the window once the details are in.
    pub(super) fn ensure_info_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.info.as_mut() else {
            return;
        };
        let Some(Ok(info)) = &state.info else {
            return;
        };
        if state.inputs.is_some() {
            return;
        }
        let field = |value: &str, hint: &str, window: &mut Window, cx: &mut Context<Self>| {
            let (value, hint) = (value.to_string(), hint.to_string());
            cx.new(|cx| {
                let mut st = InputState::new(window, cx).placeholder(hint);
                st.set_value(value, window, cx);
                st
            })
        };
        let tags_text = match &info.tags {
            Ok(tags) => tags
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\n"),
            Err(_) => String::new(),
        };
        let (ct, cc, cd) = (
            info.content_type.clone(),
            info.cache_control.clone(),
            info.content_disposition.clone(),
        );
        let inputs = InfoInputs {
            content_type: field(&ct, "application/octet-stream", window, cx),
            cache_control: field(&cc, "max-age=3600", window, cx),
            disposition: field(&cd, "attachment; filename=…", window, cx),
            tags: cx.new(|cx| {
                let mut st = TextareaState::new(window, cx)
                    .auto_grow(3, 8)
                    .placeholder("env=dev\nowner=me");
                st.set_value(tags_text, window, cx);
                st
            }),
        };
        if let Some(state) = self.info.as_mut() {
            state.inputs = Some(inputs);
        }
    }

    fn save_headers(&mut self, cx: &mut Context<Self>) {
        let (Some(bucket), Some(state)) = (self.bucket.clone(), self.info.as_mut()) else {
            return;
        };
        let (Some(inputs), Some(Ok(info))) = (&state.inputs, &state.info) else {
            return;
        };
        let read = |i: &Entity<InputState>| i.read(cx).value().trim().to_string();
        let headers = Headers {
            content_type: read(&inputs.content_type),
            cache_control: read(&inputs.cache_control),
            content_disposition: read(&inputs.disposition),
        };
        let metadata = info.metadata.clone();
        state.saving = true;
        self.info_job(
            "Saving the headers",
            "Headers saved.",
            bucket,
            move |store, bucket, key| async move {
                store.set_headers(&bucket, &key, &headers, &metadata).await
            },
            cx,
        );
    }

    fn save_tags(&mut self, cx: &mut Context<Self>) {
        let (Some(bucket), Some(state)) = (self.bucket.clone(), self.info.as_mut()) else {
            return;
        };
        let Some(inputs) = &state.inputs else {
            return;
        };
        let tags = match parse_tags(&inputs.tags.read(cx).value()) {
            Ok(tags) => tags,
            Err(e) => {
                state.note = Some((false, e));
                cx.notify();
                return;
            }
        };
        state.saving = true;
        self.info_job(
            "Saving the tags",
            "Tags saved.",
            bucket,
            move |store, bucket, key| async move { store.set_tags(&bucket, &key, &tags).await },
            cx,
        );
    }

    /// Change the Info pane's object, then read its details again.
    fn info_job<F, Fut>(
        &mut self,
        _what: &'static str,
        done: &'static str,
        bucket: String,
        work: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(Arc<Store>, String, String) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let Some(key) = self.info.as_ref().map(|i| i.key.clone()) else {
            return;
        };
        let store = self.store.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = {
                let key = key.clone();
                crate::db::run_db(async move { work(store, bucket, key).await }).await
            };
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if !this.info.as_ref().is_some_and(|i| i.key == key) {
                    return;
                }
                match result {
                    Ok(()) => this.load_info(key, Some((true, done.to_string())), cx),
                    Err(e) => {
                        if let Some(i) = this.info.as_mut() {
                            i.saving = false;
                            i.note = Some((false, e));
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    // ---- sizes ----

    /// Work out how much is under `prefix` ("" = the bucket).
    pub(super) fn start_usage(&mut self, prefix: String, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        if let Some(u) = self.usage.take() {
            u.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.usage = Some(UsageState {
            bucket: bucket.clone(),
            prefix: prefix.clone(),
            result: None,
            cancel: cancel.clone(),
        });
        self.info_pane = true;
        self.preview_open = true;
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let stop = cancel.clone();
            let counted =
                crate::db::run_db(async move { store.usage(&bucket, &prefix, stop).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(u) = this
                    .usage
                    .as_mut()
                    .filter(|u| Arc::ptr_eq(&u.cancel, &cancel))
                {
                    u.result = Some(counted);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn stop_usage(&mut self, cx: &mut Context<Self>) {
        if let Some(u) = &self.usage {
            u.cancel.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    // ---- filters ----

    pub(super) fn set_filters(&mut self, filters: Filters, cx: &mut Context<Self>) {
        self.filters = filters;
        if self.search.is_some() {
            self.start_search(cx);
        } else {
            self.refresh_rows(cx);
        }
    }

    pub(super) fn render_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let f = self.filters;
        let this = cx.entity();
        let label = match f.count() {
            0 => "Filters".to_string(),
            n => format!("Filters ({n})"),
        };
        Button::new("s3-filters")
            .small()
            .icon(Icon::new(IconName::ListFilter).size(px(13.)))
            .label(label)
            .selected(f.active())
            .dropdown_caret(true)
            .disabled(self.bucket.is_none())
            .tooltip(if f.active() {
                f.summary()
            } else {
                "Show Only Some Kinds, Sizes or Dates".into()
            })
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.label("Kind");
                let pick = |this: &Entity<StoreView>, next: Filters| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        this.update(cx, |view, cx| view.set_filters(next, cx));
                    }
                };
                for (kind, name) in filter::TYPES {
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(f.kind == kind)
                            .on_click(pick(&this, Filters { kind, ..f })),
                    );
                }
                menu = menu.separator().label("Size");
                for (size, name) in filter::SIZES {
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(f.size == size)
                            .on_click(pick(&this, Filters { size, ..f })),
                    );
                }
                menu = menu.separator().label("Modified");
                for (age, name) in filter::AGES {
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(f.age == age)
                            .on_click(pick(&this, Filters { age, ..f })),
                    );
                }
                menu.separator().item(
                    PopupMenuItem::new("Clear Filters")
                        .disabled(!f.active())
                        .on_click(pick(&this, Filters::default())),
                )
            })
    }

    // ---- thumbnails ----

    pub(super) fn toggle_grid(&mut self, cx: &mut Context<Self>) {
        self.grid = !self.grid;
        self.sync_thumbs(cx);
        cx.notify();
    }

    /// Fetch the thumbnails the grid needs and doesn't have, one by one.
    pub(super) fn sync_thumbs(&mut self, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone().filter(|_| self.grid) else {
            return;
        };
        let wanted: Vec<(String, Kind, u64)> = self
            .rows
            .iter()
            .filter(|e| !e.is_dir && e.size <= THUMB_MAX && !self.thumbs.contains_key(&e.key))
            .filter_map(|e| match preview::kind_of(&e.name) {
                kind @ Kind::Image(_) => Some((e.key.clone(), kind, e.size)),
                _ => None,
            })
            .take(THUMBS_MAX.saturating_sub(self.thumbs.len()))
            .collect();
        if wanted.is_empty() {
            return;
        }
        for (key, _, _) in &wanted {
            self.thumbs.insert(key.clone(), Thumb::Loading);
        }
        let store = self.store.clone();
        let epoch = self.thumb_epoch;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            for (key, kind, size) in wanted {
                let (store, bucket, k) = (store.clone(), bucket.clone(), key.clone());
                let bytes =
                    crate::db::run_db(async move { store.fetch(&bucket, &k, size).await }).await;
                let shown = match bytes {
                    Ok(bytes) => {
                        cx.background_executor()
                            .spawn(async move { preview::decode(kind, bytes, size) })
                            .await
                    }
                    Err(e) => Err(e),
                };
                let more = weak.update(cx, |this: &mut StoreView, cx| {
                    if this.thumb_epoch != epoch {
                        return false;
                    }
                    let thumb = match shown {
                        Ok(Shown::Image(image)) => Thumb::Ready(image),
                        _ => Thumb::Failed,
                    };
                    this.thumbs.insert(key, thumb);
                    cx.notify();
                    true
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// A new folder: the old thumbnails go.
    pub(super) fn forget_thumbs(&mut self) {
        self.thumb_epoch += 1;
        self.thumbs.clear();
    }

    pub(super) fn render_grid(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, active, accent, border) = (
            t.foreground,
            t.muted_foreground,
            t.tokens.table_active,
            t.accent,
            t.border,
        );
        let mut grid = div()
            .id("s3-grid")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_wrap()
            .content_start()
            .gap_3();
        for (ix, entry) in self.rows.iter().enumerate() {
            let on = self.selected.contains(&ix);
            let kind = preview::kind_of(&entry.name);
            let picture: AnyElement = match self.thumbs.get(&entry.key) {
                Some(Thumb::Ready(image)) => img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                _ => Icon::new(if entry.is_dir {
                    IconName::Folder
                } else {
                    kind.icon()
                })
                .size(px(36.))
                .text_color(if entry.is_dir { accent } else { muted })
                .into_any_element(),
            };
            let this = cx.entity();
            let tile =
                div()
                    .id(("s3-tile", ix))
                    .w(px(132.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_1p5()
                    .rounded_md()
                    .when(on, |d| d.bg(active))
                    .when(!on, |d| d.hover(|d| d.bg(fg.opacity(0.04))))
                    .when(self.is_cut(&entry.key), |d| d.opacity(0.45))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        this.click_row(ix, ev, window, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            this.focus.focus(window, cx);
                            if !this.selected.contains(&ix) {
                                this.select(ix, cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .h(px(100.))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .overflow_hidden()
                            .bg(fg.opacity(0.03))
                            .border_1()
                            .border_color(border.opacity(0.6))
                            .child(picture),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(fg)
                            .text_center()
                            .truncate()
                            .child(entry.name.clone()),
                    )
                    .child(div().text_xs().text_color(muted).text_center().child(
                        if entry.is_dir {
                            "Folder".to_string()
                        } else {
                            size_text(entry.size)
                        },
                    ));
            grid = grid.child(self.draggable(tile, ix, cx).context_menu(
                move |menu, window, cx| super::full_row_menu(&this, ix, menu, window, cx),
            ));
        }
        grid.into_any_element()
    }

    // ---- richer previews ----

    /// Parse what the rich form of a text preview needs (once).
    pub(super) fn ensure_rich(&mut self) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        let (Some(rich), true) = (p.rich, p.show_rich) else {
            return;
        };
        let PreviewState::Ready(Shown::Text(text, _)) = &p.state else {
            return;
        };
        match rich {
            Rich::Table(sep) if p.cache.table.is_none() => {
                p.cache.table = Some(preview::parse_table(text, sep, ROWS_MAX));
            }
            Rich::Markdown if p.cache.markdown.is_none() => {
                p.cache.markdown = Some(text.clone().into());
            }
            Rich::Json if p.cache.json.is_none() => {
                let parsed = serde_json::from_str::<serde_json::Value>(text)
                    .map_err(|e| format!("Not valid JSON: {e}"));
                if let Ok(v) = &parsed {
                    p.cache.open = preview::json_first_open(v);
                }
                p.cache.json = Some(parsed);
            }
            _ => {}
        }
    }

    pub(super) fn toggle_json(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(p) = self.preview.as_mut()
            && !p.cache.open.remove(&path)
        {
            p.cache.open.insert(path);
        }
        cx.notify();
    }

    /// The rich form, when the preview shows it.
    pub(super) fn render_rich(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.preview.as_ref()?;
        if !p.show_rich || p.editing {
            return None;
        }
        let t = cx.theme();
        let (fg, muted, border, red) = (t.foreground, t.muted_foreground, t.border, t.red);
        let mono = crate::settings::editor_font();
        match p.rich? {
            Rich::Markdown => {
                let text = p.cache.markdown.clone()?;
                Some(
                    div()
                        .id("s3-md")
                        .size_full()
                        .overflow_y_scroll()
                        .px_5()
                        .py_4()
                        .text_sm()
                        .child(TextView::markdown("s3-md-text", text))
                        .into_any_element(),
                )
            }
            Rich::Table(_) => {
                let rows = p.cache.table.as_ref()?;
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                let mut table = div().flex().flex_col().min_w_full();
                for (i, row) in rows.iter().enumerate() {
                    let mut line = div()
                        .flex()
                        .flex_none()
                        .border_b_1()
                        .border_color(border.opacity(0.6))
                        .when(i == 0, |d| {
                            d.bg(fg.opacity(0.05)).font_weight(FontWeight::MEDIUM)
                        })
                        .child(
                            div()
                                .w(px(44.))
                                .flex_none()
                                .px_1()
                                .text_right()
                                .text_color(muted)
                                .child(if i == 0 { String::new() } else { i.to_string() }),
                        );
                    for c in 0..width {
                        line = line.child(
                            div()
                                .w(px(160.))
                                .flex_none()
                                .px_2()
                                .py_0p5()
                                .border_l_1()
                                .border_color(border.opacity(0.6))
                                .truncate()
                                .text_color(fg)
                                .child(row.get(c).cloned().unwrap_or_default()),
                        );
                    }
                    table = table.child(line);
                }
                let cut = rows.len() >= ROWS_MAX;
                Some(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id("s3-table")
                                .flex_1()
                                .min_h_0()
                                .overflow_scroll()
                                .text_caption()
                                .child(table),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px_3()
                                .py_1()
                                .border_t_1()
                                .border_color(border)
                                .text_caption()
                                .text_color(muted)
                                .child(format!(
                                    "{} rows × {width} columns{}",
                                    rows.len().saturating_sub(1),
                                    if cut { " (the first ones)" } else { "" }
                                )),
                        )
                        .into_any_element(),
                )
            }
            Rich::Json => {
                let value = match p.cache.json.as_ref()? {
                    Ok(v) => v,
                    Err(e) => {
                        return Some(
                            div()
                                .size_full()
                                .p_4()
                                .text_sm()
                                .text_color(red)
                                .child(e.clone())
                                .into_any_element(),
                        );
                    }
                };
                let rows = preview::json_rows(value, &p.cache.open, ROWS_MAX);
                let (blue, green, orange) = (t.blue, t.green, t.warning);
                let mut list = div()
                    .id("s3-json")
                    .size_full()
                    .overflow_y_scroll()
                    .py_2()
                    .font_family(mono)
                    .text_caption();
                for (i, row) in rows.into_iter().enumerate() {
                    let container = matches!(row.kind, JsonKind::Object | JsonKind::Array);
                    let color = match row.kind {
                        JsonKind::String => green,
                        JsonKind::Number => blue,
                        JsonKind::Bool | JsonKind::Null => orange,
                        _ => muted,
                    };
                    let path = row.path.clone();
                    list = list.child(
                        div()
                            .id(("s3-json-row", i))
                            .flex()
                            .items_center()
                            .gap_1()
                            .pl(px(10. + row.depth as f32 * 16.))
                            .pr_2()
                            .h(px(20.))
                            .when(container, |d| {
                                d.cursor_pointer()
                                    .hover(|d| d.bg(fg.opacity(0.04)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_json(path.clone(), cx)
                                    }))
                            })
                            .child(div().w(px(12.)).flex_none().when(container, |d| {
                                d.child(
                                    Icon::new(if row.open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px(11.))
                                    .text_color(muted),
                                )
                            }))
                            .when(!row.key.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_color(fg)
                                        .child(format!("{}:", row.key)),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(color)
                                    .child(row.value),
                            ),
                    );
                }
                Some(list.into_any_element())
            }
        }
    }

    pub(super) fn render_zip(
        &self,
        entries: &[crate::s3::info::ZipEntry],
        cut: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border) = (t.foreground, t.muted_foreground, t.border);
        let total: u64 = entries.iter().map(|e| e.size).sum();
        let mut list = div()
            .id("s3-zip")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_caption();
        for (i, e) in entries.iter().take(ROWS_MAX).enumerate() {
            list = list.child(
                div()
                    .id(("s3-zip-row", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .h(px(22.))
                    .border_b_1()
                    .border_color(border.opacity(0.4))
                    .child(
                        Icon::new(preview::kind_of(&e.name).icon())
                            .size(px(12.))
                            .text_color(muted)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(fg)
                            .child(e.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .flex_none()
                            .text_right()
                            .text_color(muted)
                            .child(size_text(e.size)),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .text_color(muted)
                            .child(e.modified.clone()),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(list)
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .text_caption()
                    .text_color(muted)
                    .child(format!(
                        "{} files, {} unpacked{}",
                        entries.len(),
                        size_text(total),
                        if cut { " (the list stops here)" } else { "" }
                    )),
            )
            .into_any_element()
    }

    // ---- drawing the Info pane ----

    pub(super) fn render_info(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, red, green) = (t.foreground, t.muted_foreground, t.red, t.green);
        let picked = self.picked();
        let file = match picked.as_slice() {
            [e] if !e.is_dir => Some(e.clone()),
            _ => None,
        };
        let section = |title: &str| {
            div()
                .pt_3()
                .pb_1()
                .text_caption()
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(title.to_uppercase())
        };
        let line = |label: &str, value: String| {
            div()
                .flex()
                .gap_2()
                .py_0p5()
                .text_sm()
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .text_color(muted)
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(fg)
                        .child(if value.is_empty() {
                            "—".to_string()
                        } else {
                            value
                        }),
                )
        };
        let mut body = div()
            .id("s3-info")
            .size_full()
            .overflow_y_scroll()
            .px_4()
            .pb_4()
            .flex()
            .flex_col();
        if let Some(entry) = file {
            body = body
                .child(section("File"))
                .child(line("Name", entry.name.clone()))
                .child(line("Path", entry.key.clone()))
                .child(line(
                    "Size",
                    format!("{} ({} bytes)", size_text(entry.size), entry.size),
                ))
                .child(line("Modified", when(&entry.modified)));
            let Some(state) = self.info.as_ref().filter(|i| i.key == entry.key) else {
                return body.into_any_element();
            };
            match &state.info {
                None => {
                    body = body.child(div().pt_3().text_sm().text_color(muted).child("Reading…"))
                }
                Some(Err(e)) => {
                    body = body.child(div().pt_3().text_sm().text_color(red).child(e.clone()))
                }
                Some(Ok(info)) => {
                    body = body
                        .child(line("Storage class", info.storage_class.clone()))
                        .child(line("ETag", info.etag.clone()))
                        .when(!info.content_encoding.is_empty(), |d| {
                            d.child(line("Encoding", info.content_encoding.clone()))
                        })
                        .when(!info.encryption.is_empty(), |d| {
                            d.child(line("Encryption", info.encryption.clone()))
                        })
                        .when(!info.version_id.is_empty(), |d| {
                            d.child(line("Version", info.version_id.clone()))
                        });
                    if !info.metadata.is_empty() {
                        body = body.child(section("Metadata"));
                        for (k, v) in &info.metadata {
                            body = body.child(line(k, v.clone()));
                        }
                    }
                    if let Some(inputs) = &state.inputs {
                        let field = |label: &str, input: &Entity<InputState>| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .py_0p5()
                                .child(
                                    div()
                                        .w(px(110.))
                                        .flex_none()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(label.to_string()),
                                )
                                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                        };
                        body = body
                            .child(section("Headers"))
                            .child(field("Content type", &inputs.content_type))
                            .child(field("Cache control", &inputs.cache_control))
                            .child(field("Disposition", &inputs.disposition))
                            .child(
                                div().flex().justify_end().pt_1().child(
                                    Button::new("s3-save-headers")
                                        .small()
                                        .label("Save Headers")
                                        .disabled(state.saving)
                                        .tooltip("The file is copied onto itself with them")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save_headers(cx)),
                                        ),
                                ),
                            )
                            .child(section("Tags"));
                        body = match &info.tags {
                            Ok(_) => body.child(Textarea::new(&inputs.tags)).child(
                                div()
                                    .flex()
                                    .items_center()
                                    .pt_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_caption()
                                            .text_color(muted)
                                            .child("One name=value a line; up to 10."),
                                    )
                                    .child(
                                        Button::new("s3-save-tags")
                                            .small()
                                            .label("Save Tags")
                                            .disabled(state.saving)
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.save_tags(cx)),
                                            ),
                                    ),
                            ),
                            Err(e) => {
                                body.child(div().text_sm().text_color(muted).child(e.clone()))
                            }
                        };
                    }
                    if let Some((ok, note)) = &state.note {
                        body = body.child(
                            div()
                                .pt_2()
                                .text_sm()
                                .text_color(if *ok { green } else { red })
                                .child(note.clone()),
                        );
                    }
                    body = body.child(self.render_versions(&entry.key, cx));
                }
            }
            return body.into_any_element();
        }
        // No single file: sizes.
        let Some(bucket) = self.bucket.clone() else {
            return body
                .child(
                    div()
                        .pt_4()
                        .text_sm()
                        .text_color(muted)
                        .child("Choose a bucket."),
                )
                .into_any_element();
        };
        let folder = match picked.as_slice() {
            [e] if e.is_dir => e.key.clone(),
            _ => self.prefix.clone(),
        };
        let place = |prefix: &str| {
            if prefix.is_empty() {
                format!("the bucket “{bucket}”")
            } else {
                format!("“{}”", name_of(prefix))
            }
        };
        body = body.child(section("Size")).child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("s3-size-folder")
                        .small()
                        .icon(Icon::new(IconName::Calculator).size(px(13.)))
                        .label(if folder.is_empty() {
                            "Size of This Bucket".to_string()
                        } else {
                            format!("Size of {}", place(&folder))
                        })
                        .on_click(cx.listener({
                            let folder = folder.clone();
                            move |this, _, _, cx| this.start_usage(folder.clone(), cx)
                        })),
                )
                .when(!folder.is_empty(), |d| {
                    d.child(
                        Button::new("s3-size-bucket")
                            .small()
                            .label("Bucket Stats")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.start_usage(String::new(), cx)),
                            ),
                    )
                }),
        );
        if let Some(u) = self.usage.as_ref().filter(|u| u.bucket == bucket) {
            body = body.child(section(&format!("In {}", place(&u.prefix))));
            match &u.result {
                None => {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(muted)
                            .child("Counting every object…")
                            .child(
                                Button::new("s3-size-stop")
                                    .small()
                                    .ghost()
                                    .label("Stop")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_usage(cx))),
                            ),
                    );
                }
                Some(Err(e)) => body = body.child(div().text_sm().text_color(red).child(e.clone())),
                Some(Ok(usage)) => {
                    body =
                        body.child(line("Objects", usage.objects.to_string()))
                            .child(line(
                                "Total",
                                format!("{} ({} bytes)", size_text(usage.bytes), usage.bytes),
                            ))
                            .when(usage.cut, |d| {
                                d.child(
                                    div().text_caption().text_color(muted).child(
                                        "Stopped before the end: these are the ones counted.",
                                    ),
                                )
                            });
                    if !usage.by_class.is_empty() {
                        body = body.child(section("By storage class"));
                        for (class, (n, bytes)) in &usage.by_class {
                            let share = if usage.bytes > 0 {
                                *bytes as f32 / usage.bytes as f32
                            } else {
                                0.
                            };
                            body = body
                                .child(line(class, format!("{} · {n} objects", size_text(*bytes))))
                                .child(
                                    div()
                                        .h(px(4.))
                                        .mb_1()
                                        .w_full()
                                        .rounded_full()
                                        .bg(fg.opacity(0.08))
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .bg(t.primary)
                                                .w(relative(share)),
                                        ),
                                );
                        }
                    }
                }
            }
        } else {
            body = body.child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(muted)
                    .child("Select a file to see its details, or work out a folder's size."),
            );
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tags_are_name_value_lines() {
        assert_eq!(
            super::parse_tags("env = dev\n\nowner=me\nflag").unwrap(),
            [
                ("env".to_string(), "dev".to_string()),
                ("owner".to_string(), "me".to_string()),
                ("flag".to_string(), String::new())
            ]
        );
        assert!(super::parse_tags("=x").is_err());
        assert!(super::parse_tags(&"a=1\n".repeat(11)).is_err());
    }
}
