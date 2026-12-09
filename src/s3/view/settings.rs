//! A bucket's settings (versioning, lifecycle rules, CORS rules, uploads
//! left unfinished) in place of the list, and a file's versions in the
//! Info pane.

use s3::serde_types::LifecycleRule;

use super::*;
use crate::s3::manage::{self, CorsRule, RuleKind, Unfinished, Version, Versioning};

pub(super) struct SettingsState {
    pub bucket: String,
    pub versioning: Option<Result<Versioning, String>>,
    pub lifecycle: Option<Result<Vec<LifecycleRule>, String>>,
    pub cors: Option<Result<Vec<CorsRule>, String>>,
    pub uploads: Option<Result<Vec<Unfinished>, String>>,
    pub busy: bool,
    pub note: Option<(bool, String)>,
    pub rule_kind: RuleKind,
    pub inputs: Option<SettingsInputs>,
}

pub(super) struct SettingsInputs {
    days: Entity<InputState>,
    prefix: Entity<InputState>,
    origin: Entity<InputState>,
}

/// A file's versions, in the Info pane.
pub(super) struct VersionsState {
    pub key: String,
    pub list: Option<Result<Vec<Version>, String>>,
    /// Asked once: this version is deleted on the next click.
    pub confirm: Option<String>,
    pub note: Option<(bool, String)>,
}

/// One change to the bucket's settings.
enum Change {
    Versioning(bool),
    Lifecycle(Vec<LifecycleRule>),
    Cors(Vec<CorsRule>),
    Abort(Vec<Unfinished>),
}

impl StoreView {
    // ---- the settings view ----

    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        self.sync = None;
        self.viewer = false;
        let inputs = self.settings.as_mut().and_then(|s| s.inputs.take());
        self.settings = Some(SettingsState {
            bucket: bucket.clone(),
            versioning: None,
            lifecycle: None,
            cors: None,
            uploads: None,
            busy: false,
            note: None,
            rule_kind: RuleKind::DeleteAfter,
            inputs,
        });
        self.read_settings(cx);
    }

    /// Read all four, each as it comes.
    fn read_settings(&mut self, cx: &mut Context<Self>) {
        let Some(bucket) = self.settings.as_ref().map(|s| s.bucket.clone()) else {
            return;
        };
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (s, b) = (store.clone(), bucket.clone());
            let versioning = crate::db::run_db(async move { s.versioning(&b).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(st) = this.settings.as_mut() {
                    st.versioning = Some(versioning);
                }
                cx.notify();
            });
            let (s, b) = (store.clone(), bucket.clone());
            let uploads = crate::db::run_db(async move { s.unfinished(&b, "").await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(st) = this.settings.as_mut() {
                    st.uploads = Some(uploads);
                }
                cx.notify();
            });
            let (s, b) = (store.clone(), bucket.clone());
            let lifecycle = crate::db::run_db(async move { s.lifecycle(&b).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(st) = this.settings.as_mut() {
                    st.lifecycle = Some(lifecycle);
                }
                cx.notify();
            });
            let (s, b) = (store.clone(), bucket.clone());
            let cors = crate::db::run_db(async move { s.cors(&b).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(st) = this.settings.as_mut() {
                    st.cors = Some(cors);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn ensure_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefix = self.prefix.clone();
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        if st.inputs.is_some() {
            return;
        }
        let field = |value: String, hint: &str, window: &mut Window, cx: &mut Context<Self>| {
            let hint = hint.to_string();
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(hint);
                s.set_value(value, window, cx);
                s
            })
        };
        let inputs = SettingsInputs {
            days: field("30".into(), "Days", window, cx),
            prefix: field(prefix, "Folder (empty: everything)", window, cx),
            origin: field(String::new(), "https://app.example.com or *", window, cx),
        };
        if let Some(st) = self.settings.as_mut() {
            st.inputs = Some(inputs);
        }
    }

    /// Make a change, then read the settings again.
    fn change(&mut self, change: Change, done: &'static str, cx: &mut Context<Self>) {
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        st.busy = true;
        st.note = None;
        let bucket = st.bucket.clone();
        let store = self.store.clone();
        cx.notify();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let result = crate::db::run_db(async move {
                match change {
                    Change::Versioning(on) => store.set_versioning(&bucket, on).await,
                    Change::Lifecycle(rules) => store.set_lifecycle(&bucket, rules).await,
                    Change::Cors(rules) => store.set_cors(&bucket, &rules).await,
                    Change::Abort(list) => {
                        for u in &list {
                            store.abort(&bucket, u).await?;
                        }
                        Ok(())
                    }
                }
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(st) = this.settings.as_mut() {
                    st.busy = false;
                    st.note = Some(match result {
                        Ok(()) => (true, done.to_string()),
                        Err(e) => (false, e),
                    });
                }
                this.read_settings(cx);
            });
        })
        .detach();
    }

    fn add_rule(&mut self, cx: &mut Context<Self>) {
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        let Some(inputs) = &st.inputs else {
            return;
        };
        let days: u32 = match inputs.days.read(cx).value().trim().parse() {
            Ok(d) if d > 0 => d,
            _ => {
                st.note = Some((false, "Days is a whole number above 0.".into()));
                cx.notify();
                return;
            }
        };
        let prefix = super::super::as_prefix(&inputs.prefix.read(cx).value());
        let Some(Ok(mut rules)) = st.lifecycle.clone() else {
            return;
        };
        rules.push(manage::new_rule(st.rule_kind, days, &prefix));
        self.change(Change::Lifecycle(rules), "Rule added.", cx);
    }

    fn add_cors(&mut self, upload: bool, cx: &mut Context<Self>) {
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        let Some(inputs) = &st.inputs else {
            return;
        };
        let origin = inputs.origin.read(cx).value().trim().to_string();
        if origin.is_empty() {
            st.note = Some((false, "Type the web address allowed in (or *).".into()));
            cx.notify();
            return;
        }
        let Some(Ok(mut rules)) = st.cors.clone() else {
            return;
        };
        let methods: &[&str] = if upload {
            &["GET", "HEAD", "PUT", "POST", "DELETE"]
        } else {
            &["GET", "HEAD"]
        };
        rules.push(CorsRule {
            origins: vec![origin],
            methods: methods.iter().map(|m| m.to_string()).collect(),
            headers: vec!["*".into()],
            expose: vec!["ETag".into()],
            max_age: Some(3000),
        });
        self.change(Change::Cors(rules), "CORS rule added.", cx);
    }

    pub(super) fn render_settings(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let st = self.settings.as_ref()?;
        let t = cx.theme();
        let (fg, muted, border, red, green) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.green);
        let section = |title: &str, hint: &str| {
            div()
                .pt_5()
                .pb_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(muted)
                        .child(hint.to_string()),
                )
        };
        let pending = || div().py_1().text_sm().text_color(muted).child("Reading…");
        let failed = |e: &str| div().py_1().text_sm().text_color(red).child(e.to_string());
        let row = |id: (&'static str, usize), text: String, button: Button| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .border_b_1()
                .border_color(border.opacity(0.5))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(fg)
                        .child(text),
                )
                .child(button)
        };
        let busy = st.busy;
        let mut body = div()
            .id("s3-settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .pb_6()
            .flex()
            .flex_col();
        // Versioning.
        body = body.child(section(
            "Versioning",
            "Keeps every earlier version of a file when it is replaced or deleted.",
        ));
        body = match &st.versioning {
            None => body.child(pending()),
            Some(Err(e)) => body.child(failed(e)),
            Some(Ok(v)) => {
                let (text, on) = match v {
                    Versioning::Enabled => ("On: earlier versions are kept.", true),
                    Versioning::Suspended => ("Paused: versions kept so far stay.", false),
                    Versioning::Off => ("Off.", false),
                };
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_sm().text_color(fg).child(text))
                        .child(
                            Button::new("s3-versioning")
                                .small()
                                .label(if on { "Pause Versioning" } else { "Turn On" })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(
                                        Change::Versioning(!on),
                                        if on {
                                            "Versioning paused."
                                        } else {
                                            "Versioning on."
                                        },
                                        cx,
                                    )
                                })),
                        ),
                )
            }
        };
        // Unfinished uploads.
        body = body.child(section(
            "Unfinished uploads",
            "Uploads begun in parts and never finished. Their parts take space (and cost) until aborted.",
        ));
        body = match &st.uploads {
            None => body.child(pending()),
            Some(Err(e)) => body.child(failed(e)),
            Some(Ok(list)) if list.is_empty() => {
                body.child(div().py_1().text_sm().text_color(muted).child("None."))
            }
            Some(Ok(list)) => {
                let all = list.clone();
                body = body.child(
                    div().flex().justify_end().child(
                        Button::new("s3-abort-all")
                            .small()
                            .danger()
                            .label(format!("Abort All {}", list.len()))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(Change::Abort(all.clone()), "Aborted.", cx)
                            })),
                    ),
                );
                for (i, u) in list.iter().enumerate() {
                    let one = vec![u.clone()];
                    body = body.child(row(
                        ("s3-upload-row", i),
                        format!("{} · begun {}", u.key, when(&u.started)),
                        Button::new(("s3-abort", i))
                            .small()
                            .ghost()
                            .label("Abort")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(Change::Abort(one.clone()), "Aborted.", cx)
                            })),
                    ));
                }
                body
            }
        };
        // Lifecycle.
        body = body.child(section(
            "Lifecycle rules",
            "The store deletes or moves files on its own, by age. Changes can take a day to start.",
        ));
        let lifecycle_ok = matches!(st.lifecycle, Some(Ok(_)));
        body = match &st.lifecycle {
            None => body.child(pending()),
            Some(Err(e)) => body.child(failed(e)),
            Some(Ok(rules)) => {
                if rules.is_empty() {
                    body = body.child(div().py_1().text_sm().text_color(muted).child("None."));
                }
                for (i, rule) in rules.iter().enumerate() {
                    let rest: Vec<LifecycleRule> = rules
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .map(|(_, r)| r.clone())
                        .collect();
                    body = body.child(row(
                        ("s3-rule-row", i),
                        manage::rule_summary(rule),
                        Button::new(("s3-rule-remove", i))
                            .small()
                            .ghost()
                            .label("Remove")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(Change::Lifecycle(rest.clone()), "Rule removed.", cx)
                            })),
                    ));
                }
                body
            }
        };
        if lifecycle_ok && let Some(inputs) = &st.inputs {
            let this = cx.entity();
            let kind = st.rule_kind;
            let label = manage::RULE_KINDS
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, l)| *l)
                .unwrap_or("");
            body = body.child(
                div()
                    .pt_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("s3-rule-kind")
                            .small()
                            .label(label)
                            .dropdown_caret(true)
                            .dropdown_menu(move |mut menu, _, _| {
                                for (k, name) in manage::RULE_KINDS {
                                    let this = this.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(name).checked(k == kind).on_click(
                                            move |_, _, cx| {
                                                this.update(cx, |view, cx| {
                                                    if let Some(st) = view.settings.as_mut() {
                                                        st.rule_kind = k;
                                                    }
                                                    cx.notify();
                                                })
                                            },
                                        ),
                                    );
                                }
                                menu
                            }),
                    )
                    .child(div().w(px(70.)).child(Input::new(&inputs.days).small()))
                    .child(div().text_sm().text_color(muted).child("days, in"))
                    .child(div().w(px(200.)).child(Input::new(&inputs.prefix).small()))
                    .child(
                        Button::new("s3-rule-add")
                            .small()
                            .primary()
                            .label("Add Rule")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.add_rule(cx))),
                    ),
            );
        }
        // CORS.
        body = body.child(section(
            "CORS",
            "Which websites may use this bucket from a browser (for uploads or images on a web app).",
        ));
        let cors_ok = matches!(st.cors, Some(Ok(_)));
        body = match &st.cors {
            None => body.child(pending()),
            Some(Err(e)) => body.child(failed(e)),
            Some(Ok(rules)) => {
                if rules.is_empty() {
                    body = body.child(
                        div()
                            .py_1()
                            .text_sm()
                            .text_color(muted)
                            .child("None: no website may."),
                    );
                }
                for (i, rule) in rules.iter().enumerate() {
                    let rest: Vec<CorsRule> = rules
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .map(|(_, r)| r.clone())
                        .collect();
                    body = body.child(row(
                        ("s3-cors-row", i),
                        rule.summary(),
                        Button::new(("s3-cors-remove", i))
                            .small()
                            .ghost()
                            .label("Remove")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(Change::Cors(rest.clone()), "CORS rule removed.", cx)
                            })),
                    ));
                }
                body
            }
        };
        if cors_ok && let Some(inputs) = &st.inputs {
            body = body.child(
                div()
                    .pt_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(280.)).child(Input::new(&inputs.origin).small()))
                    .child(
                        Button::new("s3-cors-read")
                            .small()
                            .label("Allow Reading")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.add_cors(false, cx))),
                    )
                    .child(
                        Button::new("s3-cors-write")
                            .small()
                            .label("Allow Reading and Uploading")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.add_cors(true, cx))),
                    ),
            );
        }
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
                Icon::new(IconName::Settings)
                    .size(px(15.))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(format!("Settings of the bucket “{}”", st.bucket)),
            )
            .children(st.note.as_ref().map(|(ok, note)| {
                div()
                    .text_sm()
                    .text_color(if *ok { green } else { red })
                    .child(note.clone())
            }))
            .child(
                Button::new("s3-settings-reload")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.read_settings(cx))),
            )
            .child(
                Button::new("s3-settings-close")
                    .small()
                    .ghost()
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings = None;
                        cx.notify();
                    })),
            );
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

    // ---- a file's versions ----

    pub(super) fn load_versions(
        &mut self,
        key: String,
        note: Option<(bool, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.bucket.clone() else {
            return;
        };
        self.versions = Some(VersionsState {
            key: key.clone(),
            list: None,
            confirm: None,
            note,
        });
        let store = self.store.clone();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let k = key.clone();
            let list = crate::db::run_db(async move { store.versions(&bucket, &k).await }).await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                if let Some(v) = this.versions.as_mut().filter(|v| v.key == key) {
                    v.list = Some(list);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Download, restore or delete version `id` of the file shown.
    fn version_action(&mut self, id: String, action: u8, cx: &mut Context<Self>) {
        let (Some(bucket), Some(v)) = (self.bucket.clone(), self.versions.as_ref()) else {
            return;
        };
        let key = v.key.clone();
        let store = self.store.clone();
        let name = name_of(&key).to_string();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let (k, id2) = (key.clone(), id.clone());
            let result = crate::db::run_db(async move {
                match action {
                    0 => {
                        let link = store.version_link(&bucket, &k, &id2).await?;
                        let bytes = reqwest::get(link)
                            .await
                            .map_err(|e| e.to_string())?
                            .bytes()
                            .await
                            .map_err(|e| e.to_string())?;
                        let to = download_path(&name);
                        tokio::fs::write(&to, &bytes)
                            .await
                            .map_err(|e| format!("{}: {e}", to.display()))?;
                        Ok(format!("Saved to {}.", to.display()))
                    }
                    1 => store
                        .restore_version(&bucket, &k, &id2)
                        .await
                        .map(|_| "Restored: it is the current version now.".to_string()),
                    _ => store
                        .delete_version(&bucket, &k, &id2)
                        .await
                        .map(|_| "Version deleted.".to_string()),
                }
            })
            .await;
            let _ = weak.update(cx, |this: &mut StoreView, cx| {
                let note = Some(match &result {
                    Ok(done) => (true, done.clone()),
                    Err(e) => (false, e.clone()),
                });
                if action == 0 {
                    if let Some(v) = this.versions.as_mut() {
                        v.note = note;
                    }
                    cx.notify();
                } else {
                    this.load_versions(key, note, cx);
                    this.reload(cx);
                }
            });
        })
        .detach();
    }

    /// The Versions part of the Info pane, for `key`.
    pub(super) fn render_versions(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, red, green) =
            (t.foreground, t.muted_foreground, t.border, t.red, t.green);
        let mut out = div().flex().flex_col().pt_3().child(
            div()
                .flex()
                .items_center()
                .pb_1()
                .child(
                    div()
                        .flex_1()
                        .text_caption()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child("VERSIONS"),
                )
                .child(
                    Button::new("s3-versions-load")
                        .small()
                        .ghost()
                        .label("Show Versions")
                        .on_click(cx.listener({
                            let key = key.to_string();
                            move |this, _, _, cx| this.load_versions(key.clone(), None, cx)
                        })),
                ),
        );
        let Some(state) = self.versions.as_ref().filter(|v| v.key == key) else {
            return out.into_any_element();
        };
        out = match &state.list {
            None => out.child(div().text_sm().text_color(muted).child("Reading…")),
            Some(Err(e)) => out.child(div().text_sm().text_color(red).child(e.clone())),
            Some(Ok(list)) if list.len() <= 1 && list.first().is_none_or(|v| v.id == "null") => out.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("No earlier versions. Turn versioning on in the bucket's settings to keep them."),
            ),
            Some(Ok(list)) => {
                for (i, v) in list.iter().enumerate() {
                    let id = v.id.clone();
                    let marker = v.deleted;
                    let confirm = state.confirm.as_deref() == Some(v.id.as_str());
                    let what = if v.deleted {
                        "Deleted here".to_string()
                    } else {
                        crate::server::files::size_text(v.size)
                    };
                    out = out.child(
                        div()
                            .id(("s3-version", i))
                            .flex()
                            .items_center()
                            .gap_1()
                            .py_1()
                            .border_b_1()
                            .border_color(border.opacity(0.5))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(fg)
                                            .child(format!(
                                                "{}{}",
                                                when(&v.modified),
                                                if v.latest { " · current" } else { "" }
                                            )),
                                    )
                                    .child(div().text_caption().text_color(muted).truncate().child(what)),
                            )
                            .when(!v.deleted, |d| {
                                d.child(
                                    Button::new(("s3-v-get", i))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::Download).size(px(12.)))
                                        .tooltip("Download This Version")
                                        .on_click(cx.listener({
                                            let id = id.clone();
                                            move |this, _, _, cx| this.version_action(id.clone(), 0, cx)
                                        })),
                                )
                            })
                            .when(!v.latest && !v.deleted, |d| {
                                d.child(
                                    Button::new(("s3-v-restore", i))
                                        .xsmall()
                                        .ghost()
                                        .label("Restore")
                                        .on_click(cx.listener({
                                            let id = id.clone();
                                            move |this, _, _, cx| this.version_action(id.clone(), 1, cx)
                                        })),
                                )
                            })
                            .child(
                                Button::new(("s3-v-delete", i))
                                    .xsmall()
                                    .ghost()
                                    .when(confirm, |b| b.danger())
                                    .label(if confirm {
                                        "Delete for Good?"
                                    } else if v.deleted {
                                        "Undelete"
                                    } else {
                                        "Delete"
                                    })
                                    .tooltip(if v.deleted {
                                        "Remove the Delete Marker: the File Is Back"
                                    } else {
                                        "Delete This Version for Good"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        // (A delete marker goes at once: the file comes back.)
                                        let ask = !marker
                                            && this.versions.as_ref().is_some_and(|s| {
                                                s.confirm.as_deref() != Some(id.as_str())
                                            });
                                        if ask {
                                            if let Some(s) = this.versions.as_mut() {
                                                s.confirm = Some(id.clone());
                                            }
                                            cx.notify();
                                        } else {
                                            this.version_action(id.clone(), 2, cx);
                                        }
                                    })),
                            ),
                    );
                }
                out
            }
        };
        if let Some((ok, note)) = &state.note {
            out = out.child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(if *ok { green } else { red })
                    .child(note.clone()),
            );
        }
        out.into_any_element()
    }
}
