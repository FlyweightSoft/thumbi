//! MongoDB in the connection dialog, laid out like MongoDB Compass: the
//! connection string on top, and General / Authentication / TLS/SSL /
//! Advanced tabs below. Typing in the string fills the tabs; changing a tab
//! rewrites the string.

use crate::ui::ButtonPresets as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::TabBar;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;

use super::ConnDialog;
use crate::conn_mongo::{DEFAULT_URI, MongoAuth, MongoForm, TABS};
use crate::engine::Engine;
use crate::mongo_uri::{DEFAULT_PORT, MongoUri, PASSWORD_MECHANISMS, READ_PREFERENCES};
use crate::theme::TextCaption as _;

/// Label column of the MongoDB rows ("Read Preference" is the longest).
const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;
/// Height of the options area under the tabs (the tallest everyday tab).
const TAB_BODY_H: f32 = 256.;

/// Which file a "Select…" button fills.
#[derive(Clone, Copy)]
enum TlsFile {
    Ca,
    Cert,
}

impl ConnDialog {
    /// Change subscriptions for the MongoDB inputs: the string re-fills the
    /// tabs, every other field rewrites the string. Host inputs come and go,
    /// so they are watched separately ([`Self::sync_mongo_host_subs`]).
    pub(super) fn mongo_subscriptions(
        form: &crate::conn::ConnectionForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subs = vec![cx.subscribe_in(
            &form.mongo.uri,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.mongo_uri_edited(window, cx);
                }
            },
        )];
        let m = &form.mongo;
        for e in [
            &m.auth_source,
            &m.tls_ca,
            &m.tls_cert,
            &m.replica_set,
            &m.extra,
            &form.user,
            &form.database,
        ] {
            subs.push(Self::watch_mongo_field(e, window, cx));
        }
        subs
    }

    fn watch_mongo_field(
        e: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(e, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                this.mongo_fields_changed(window, cx);
            }
        })
    }

    /// Keep one subscription per host input, by position.
    pub(super) fn sync_mongo_host_subs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts = self.form.mongo.hosts.clone();
        self.mongo_host_subs.truncate(hosts.len());
        for h in hosts.iter().skip(self.mongo_host_subs.len()) {
            let sub = Self::watch_mongo_field(h, window, cx);
            self.mongo_host_subs.push(sub);
        }
    }

    /// A tab field changed: rebuild the string from the fields.
    pub(super) fn mongo_fields_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.engine != Engine::MongoDb {
            return;
        }
        let text = self.form.mongo_uri(cx).build();
        let uri = self.form.mongo.uri.clone();
        if uri.read(cx).value().as_ref() != text {
            uri.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.form.mongo.uri_error = None;
        cx.notify();
    }

    /// The string was edited: fill the tabs from it (a typed password moves
    /// into the password field), or say why it doesn't parse.
    fn mongo_uri_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.engine != Engine::MongoDb {
            return;
        }
        let text = self.form.mongo.uri.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.form.mongo.uri_error = None;
        } else {
            match MongoUri::parse(&text) {
                Ok(u) => {
                    self.form.fill_mongo(&u, false, window, cx);
                    self.sync_mongo_host_subs(window, cx);
                }
                Err(e) => self.form.mongo.uri_error = Some(e),
            }
        }
        cx.notify();
    }

    /// Fill the MongoDB form from a whole string (engine picked, URL import).
    pub(super) fn load_mongo_uri(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let u = MongoUri::parse(text)
            .or_else(|_| MongoUri::parse(DEFAULT_URI))
            .unwrap_or_default();
        self.form.fill_mongo(&u, true, window, cx);
        self.sync_mongo_host_subs(window, cx);
        cx.notify();
    }

    fn edit_mongo(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut MongoForm),
    ) {
        f(&mut self.form.mongo);
        self.mongo_fields_changed(window, cx);
    }

    /// mongodb ⇄ mongodb+srv: an SRV record is one host name without a
    /// port; a standard string wants the port back.
    fn set_mongo_srv(&mut self, srv: bool, window: &mut Window, cx: &mut Context<Self>) {
        let hosts = self.form.mongo.hosts.clone();
        for (i, h) in hosts.iter().enumerate() {
            let cur = h.read(cx).value().trim().to_string();
            let next = if srv {
                if i > 0 {
                    continue;
                }
                cur.rsplit_once(':')
                    .filter(|(_, p)| p.parse::<u16>().is_ok() && !cur.ends_with(']'))
                    .map_or(cur.clone(), |(name, _)| name.to_string())
            } else if !cur.is_empty() && !cur.ends_with(']') && !cur.contains(':') {
                format!("{cur}:{DEFAULT_PORT}")
            } else {
                continue;
            };
            h.update(cx, |s, cx| s.set_value(next, window, cx));
        }
        if srv {
            self.form.mongo.hosts.truncate(1);
            self.sync_mongo_host_subs(window, cx);
        }
        self.edit_mongo(window, cx, |m| m.srv = srv);
    }

    fn add_mongo_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let h = MongoForm::host_input(window, cx);
        h.read(cx).focus_handle(cx).focus(window, cx);
        self.form.mongo.hosts.push(h);
        self.sync_mongo_host_subs(window, cx);
        // More than one host isn't a direct connection.
        self.edit_mongo(window, cx, |m| m.direct = false);
    }

    fn remove_mongo_host(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.mongo.hosts.len() <= 1 || ix >= self.form.mongo.hosts.len() {
            return;
        }
        self.form.mongo.hosts.remove(ix);
        if ix < self.mongo_host_subs.len() {
            // Dropping the subscription stops watching the removed input.
            drop(self.mongo_host_subs.remove(ix));
        }
        self.mongo_fields_changed(window, cx);
    }

    /// "Select…": the chosen file goes into the CA / client certificate field.
    fn pick_tls_file(&mut self, which: TlsFile, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = path.display().to_string();
            let _ = this.update_in(cx, |this, window, cx| {
                let input = match which {
                    TlsFile::Ca => this.form.mongo.tls_ca.clone(),
                    TlsFile::Cert => this.form.mongo.tls_cert.clone(),
                };
                input.update(cx, |s, cx| s.set_value(path, window, cx));
                this.mongo_fields_changed(window, cx);
            });
        })
        .detach();
    }

    /// The MongoDB server section: string card, option tabs, the tab's card.
    pub(super) fn render_mongo(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, red, border, card_bg) = (
            t.foreground,
            t.muted_foreground,
            t.red,
            t.border,
            t.group_box,
        );
        let m = &self.form.mongo;

        let label = |text: &str| {
            div()
                .w(px(LABEL_W))
                .flex_none()
                .text_sm()
                .text_right()
                .text_color(fg)
                .child(text.to_string())
                .into_any_element()
        };
        let line = |children: Vec<AnyElement>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(36.))
                .children(children)
                .into_any_element()
        };
        let grow = |el: AnyElement| div().flex_1().min_w_0().child(el).into_any_element();
        let hint = |text: &str, color: Hsla| {
            div()
                .pl(px(LABEL_W + 8.))
                .pb_1()
                .text_caption()
                .text_color(color)
                .child(text.to_string())
                .into_any_element()
        };
        let card = |rows: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .px_3()
                .py_1p5()
                .rounded(crate::theme::RADIUS_LG)
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .children(rows)
                .into_any_element()
        };
        let segmented =
            |id: &'static str,
             labels: &[&'static str],
             selected: usize,
             cx: &mut Context<Self>,
             pick: fn(&mut ConnDialog, usize, &mut Window, &mut Context<ConnDialog>)| {
                let mut row = crate::ui::segmented(cx);
                for (i, text) in labels.iter().enumerate() {
                    row = row.child(
                        crate::ui::segment((id, i), *text, i == selected, cx).on_click(
                            cx.listener(move |this, _, window, cx| pick(this, i, window, cx)),
                        ),
                    );
                }
                row.into_any_element()
            };

        // ---- connection string ----
        let mut uri_rows = vec![line(vec![
            label("URI"),
            grow(Input::new(&m.uri).into_any_element()),
        ])];
        // One line, always: an error replaces the hint without moving the
        // form (the whole message on hover).
        let (note, note_color) = match &m.uri_error {
            Some(e) => (SharedString::from(e.clone()), red),
            None => (
                "Paste a connection string, or fill in the options below. They stay in sync."
                    .into(),
                muted,
            ),
        };
        let note_tip = note.clone();
        uri_rows.push(
            div()
                .id("mg-uri-note")
                .pl(px(LABEL_W + 8.))
                .h(px(20.))
                .text_caption()
                .line_height(px(16.))
                .truncate()
                .text_color(note_color)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(note_tip.clone()).build(window, cx)
                })
                .child(note)
                .into_any_element(),
        );

        // ---- tab contents ----
        let mut rows: Vec<AnyElement> = Vec::new();
        match m.tab {
            0 => {
                rows.push(line(vec![
                    label("Scheme"),
                    segmented(
                        "mg-scheme",
                        &["mongodb", "mongodb+srv"],
                        m.srv as usize,
                        cx,
                        |this, i, w, cx| this.set_mongo_srv(i == 1, w, cx),
                    ),
                ]));
                rows.push(hint(
                    if m.srv {
                        "DNS seed list: one host name, no port. TLS is on by default."
                    } else {
                        "Standard connection string: one or more host:port."
                    },
                    muted,
                ));
                let many = m.hosts.len() > 1;
                for (i, h) in m.hosts.iter().enumerate() {
                    rows.push(line(vec![
                        label(if i == 0 { "Host" } else { "" }),
                        grow(Input::new(h).into_any_element()),
                        crate::ui::icon_button(
                            ("mg-host-remove", i),
                            gpui_kit::assets::IconName::Minus,
                            "Remove This Host",
                        )
                        .with_size(gpui_kit::component::Size::Medium)
                        .disabled(!many)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_mongo_host(i, window, cx)
                        }))
                        .into_any_element(),
                    ]));
                }
                if !m.srv {
                    rows.push(line(vec![
                        label(""),
                        Button::new("mg-host-add")
                            .beside_field()
                            .label("+ Add Host")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_mongo_host(window, cx)),
                            )
                            .into_any_element(),
                        div().flex_1().into_any_element(),
                        Checkbox::new("mg-direct")
                            .label("Direct Connection")
                            .checked(m.direct)
                            .disabled(many)
                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                let on = *on;
                                this.edit_mongo(window, cx, |m| m.direct = on)
                            }))
                            .into_any_element(),
                    ]));
                }
            }
            1 => {
                let methods: Vec<&'static str> = MongoAuth::ALL.iter().map(|a| a.label()).collect();
                let current = MongoAuth::ALL
                    .iter()
                    .position(|a| *a == m.auth)
                    .unwrap_or(0);
                rows.push(line(vec![
                    label("Method"),
                    segmented("mg-auth", &methods, current, cx, |this, i, w, cx| {
                        this.edit_mongo(w, cx, |m| m.auth = MongoAuth::ALL[i])
                    }),
                ]));
                match m.auth {
                    MongoAuth::None => rows.push(hint("Connect without signing in.", muted)),
                    MongoAuth::X509 => rows.push(hint(
                        "Signs in with the client certificate set on the TLS/SSL tab.",
                        muted,
                    )),
                    MongoAuth::Password => {
                        rows.push(line(vec![
                            label("Username"),
                            grow(Input::new(&self.form.user).into_any_element()),
                        ]));
                        rows.push(line(vec![
                            label("Password"),
                            grow(Input::new(&self.form.password).into_any_element()),
                            div()
                                .w(px(150.))
                                .flex_none()
                                .child(
                                    Checkbox::new("mg-save-pw")
                                        .label(format!("Store in {}", crate::db::CREDENTIAL_STORE))
                                        .checked(self.form.save_password)
                                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                                            this.form.save_password = *on;
                                            cx.notify();
                                        })),
                                )
                                .into_any_element(),
                        ]));
                        rows.push(line(vec![
                            label("Auth Database"),
                            grow(Input::new(&m.auth_source).into_any_element()),
                        ]));
                        rows.push(hint(
                            "Where the user is defined. Empty: the default database, else admin.",
                            muted,
                        ));
                        let mechs: Vec<&'static str> =
                            PASSWORD_MECHANISMS.iter().map(|(l, _)| *l).collect();
                        rows.push(line(vec![
                            label("Mechanism"),
                            segmented("mg-mech", &mechs, m.mechanism, cx, |this, i, w, cx| {
                                this.edit_mongo(w, cx, |m| m.mechanism = i)
                            }),
                        ]));
                    }
                }
            }
            2 => {
                let current = match m.tls {
                    None => 0,
                    Some(true) => 1,
                    Some(false) => 2,
                };
                rows.push(line(vec![
                    label("SSL/TLS"),
                    segmented(
                        "mg-tls",
                        &["Default", "On", "Off"],
                        current,
                        cx,
                        |this, i, w, cx| {
                            this.edit_mongo(w, cx, |m| {
                                m.tls = [None, Some(true), Some(false)][i];
                            })
                        },
                    ),
                ]));
                if m.tls == Some(false) {
                    rows.push(hint("Unencrypted connection.", muted));
                } else {
                    let file_row = |text: &str,
                                    input: &Entity<InputState>,
                                    id: &'static str,
                                    which: TlsFile,
                                    cx: &mut Context<Self>| {
                        line(vec![
                            label(text),
                            grow(Input::new(input).into_any_element()),
                            Button::new(id)
                                .beside_field()
                                .label("Select…")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick_tls_file(which, window, cx)
                                }))
                                .into_any_element(),
                        ])
                    };
                    rows.push(file_row("CA File", &m.tls_ca, "mg-ca", TlsFile::Ca, cx));
                    rows.push(file_row(
                        "Client Cert",
                        &m.tls_cert,
                        "mg-cert",
                        TlsFile::Cert,
                        cx,
                    ));
                    rows.push(hint(
                        "The client certificate and its key in one .pem file.",
                        muted,
                    ));
                    let insecure = m.tls_insecure;
                    let check = |id: &'static str,
                                 text: &'static str,
                                 on: bool,
                                 disabled: bool,
                                 cx: &mut Context<Self>,
                                 set: fn(&mut MongoForm, bool)| {
                        line(vec![
                            label(""),
                            Checkbox::new(id)
                                .label(text)
                                .checked(on)
                                .disabled(disabled)
                                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                    let on = *on;
                                    this.edit_mongo(window, cx, |m| set(m, on))
                                }))
                                .into_any_element(),
                        ])
                    };
                    rows.push(check(
                        "mg-insecure",
                        "tlsInsecure (skip all certificate checks)",
                        insecure,
                        false,
                        cx,
                        |m, on| m.tls_insecure = on,
                    ));
                    rows.push(check(
                        "mg-hostnames",
                        "tlsAllowInvalidHostnames",
                        m.tls_invalid_hostnames || insecure,
                        insecure,
                        cx,
                        |m, on| m.tls_invalid_hostnames = on,
                    ));
                    rows.push(check(
                        "mg-certs",
                        "tlsAllowInvalidCertificates",
                        m.tls_invalid_certs || insecure,
                        insecure,
                        cx,
                        |m, on| m.tls_invalid_certs = on,
                    ));
                }
            }
            _ => {
                let pref_label = match READ_PREFERENCES[m.read_pref.min(READ_PREFERENCES.len() - 1)]
                {
                    "" => "Default (primary)",
                    p => p,
                };
                let this = cx.entity();
                let pref = Button::new("mg-readpref")
                    .beside_field()
                    .label(pref_label.to_string())
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu;
                        for (i, p) in READ_PREFERENCES.iter().enumerate() {
                            let this = this.clone();
                            let text = if p.is_empty() { "Default (primary)" } else { p };
                            menu = menu.item(PopupMenuItem::new(text).on_click(
                                move |_, window, cx| {
                                    this.update(cx, |d, cx| {
                                        d.edit_mongo(window, cx, |m| m.read_pref = i)
                                    });
                                },
                            ));
                        }
                        menu
                    });
                rows.push(line(vec![
                    label("Read Preference"),
                    pref.into_any_element(),
                ]));
                rows.push(line(vec![
                    label("Replica Set"),
                    grow(Input::new(&m.replica_set).into_any_element()),
                ]));
                rows.push(line(vec![
                    label("Default Database"),
                    grow(Input::new(&self.form.database).into_any_element()),
                ]));
                rows.push(line(vec![
                    label("URI Options"),
                    grow(Input::new(&m.extra).into_any_element()),
                ]));
                rows.push(hint(
                    "Other options as key=value joined with &, e.g. retryWrites=false&appName=reports.",
                    muted,
                ));
            }
        }

        let tabs = TabBar::new("mg-tabs")
            .underline()
            .small()
            .selected_index(m.tab)
            .children(TABS)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.form.mongo.tab = *ix;
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(card(uri_rows))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    // The same caption as GENERAL and DATABASE above.
                    .child(crate::ui::caption_in("Advanced Connection Options", muted).px_3())
                    .child(tabs)
                    // One height for every tab: switching tabs, adding a host
                    // or changing how to sign in never resizes the window.
                    // What doesn't fit scrolls.
                    .child(
                        div()
                            .id("mg-tab-body")
                            .h(px(TAB_BODY_H))
                            .overflow_y_scroll()
                            .rounded(crate::theme::RADIUS_LG)
                            .bg(card_bg)
                            .border_1()
                            .border_color(border)
                            .child(div().flex().flex_col().px_3().py_1p5().children(rows)),
                    ),
            )
            .into_any_element()
    }
}
