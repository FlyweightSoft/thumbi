//! Kubernetes in the connection dialog: the API server, a namespace, and a
//! token or a client certificate. A kubeconfig (file or clipboard) fills all
//! of it.

use crate::ui::ButtonPresets as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::*;

use super::ConnDialog;
use crate::db;
use crate::kube::record::Environment;
use crate::theme::TextCaption as _;

const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;

/// Which PEM file a "Choose…" button reads.
#[derive(Clone, Copy)]
enum Pem {
    Ca,
    Cert,
    Key,
}

/// "Loaded (1.2 KB)" / "None": a certificate is shown by its size, not its
/// text.
fn pem_state(pem: &str, none: &str) -> String {
    if pem.trim().is_empty() {
        none.to_string()
    } else {
        format!("Loaded ({:.1} KB)", pem.len() as f32 / 1024.)
    }
}

impl ConnDialog {
    /// Read a kubeconfig's current context into the form.
    fn fill_from_kubeconfig(&mut self, yaml: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.form.name.read(cx).value().trim().to_string();
        match crate::kube::kubeconfig::parse(yaml, &name, Environment::Dev) {
            Ok(record) => {
                let token = self.form.kube.fill(record, window, cx);
                self.form
                    .password
                    .update(cx, |s, cx| s.set_value(token, window, cx));
                self.form.notice = Some((true, "Kubeconfig read.".to_string()));
            }
            Err(e) => self.form.notice = Some((false, e.to_string())),
        }
        cx.notify();
    }

    fn paste_kubeconfig(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|item| item.text()) {
            Some(text) if !text.trim().is_empty() => self.fill_from_kubeconfig(&text, window, cx),
            _ => {
                self.form.notice = Some((false, "The clipboard has no text.".to_string()));
                cx.notify();
            }
        }
    }

    /// Ask for one file and hand its text to `then`.
    fn read_text_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) {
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
            let text = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match text {
                Ok(text) => then(this, text, window, cx),
                Err(e) => {
                    this.form.notice = Some((false, format!("Could not read the file: {e}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_kubeconfig(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_text_file(window, cx, |this, text, window, cx| {
            this.fill_from_kubeconfig(&text, window, cx)
        });
    }

    fn pick_pem(&mut self, which: Pem, window: &mut Window, cx: &mut Context<Self>) {
        self.read_text_file(window, cx, move |this, text, _, cx| {
            if !text.contains("-----BEGIN") {
                this.form.notice = Some((false, "That file is not a PEM file.".to_string()));
                cx.notify();
                return;
            }
            let k = &mut this.form.kube;
            match which {
                Pem::Ca => k.ca_pem = text,
                Pem::Cert => k.cert_pem = text,
                Pem::Key => k.key_pem = text,
            }
            this.form.notice = None;
            cx.notify();
        });
    }

    pub(super) fn render_kube(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, card_bg) =
            (t.foreground, t.muted_foreground, t.border, t.group_box);
        let k = &self.form.kube;
        let busy = self.form.busy;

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
                .h(px(34.))
                .flex()
                .items_center()
                .gap_2()
                .children(children)
                .into_any_element()
        };
        let grow = |el: AnyElement| div().flex_1().min_w_0().child(el).into_any_element();
        let state = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        let small_label = |text: &str| {
            div()
                .flex_none()
                .text_sm()
                .text_color(fg)
                .child(text.to_string())
                .into_any_element()
        };
        let choose = |id: &'static str, which: Pem, cx: &mut Context<Self>| {
            Button::new(id)
                .beside_field()
                .label("Choose…")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.pick_pem(which, window, cx)))
                .into_any_element()
        };

        let sign_in = {
            let mut row = crate::ui::segmented(cx);
            for (i, text) in ["Token", "Client Certificate"].into_iter().enumerate() {
                let cert = i == 1;
                row = row.child(
                    crate::ui::segment(("kube-auth", i), text, cert == k.use_cert, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.form.kube.use_cert = cert;
                            cx.notify();
                        }),
                    ),
                );
            }
            row.into_any_element()
        };

        // One row either way, so the window keeps its height.
        let secret = if k.use_cert {
            let key = if k.key_pem.trim().is_empty() && self.form.editing.is_some() {
                format!("In {}", db::CREDENTIAL_STORE)
            } else {
                pem_state(&k.key_pem, "None")
            };
            line(vec![
                label("Certificate"),
                state(pem_state(&k.cert_pem, "None")),
                choose("kube-cert", Pem::Cert, cx),
                small_label("Key"),
                state(key),
                choose("kube-key", Pem::Key, cx),
            ])
        } else {
            line(vec![
                label("Token"),
                grow(Input::new(&self.form.password).into_any_element()),
                div()
                    .w(px(150.))
                    .flex_none()
                    .child(
                        Checkbox::new("dlg-save-pw")
                            .label(format!("Store in {}", db::CREDENTIAL_STORE))
                            .checked(self.form.save_password)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.form.save_password = *checked;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ])
        };

        let rows = vec![
            line(vec![
                label("API Server"),
                grow(Input::new(&k.server).into_any_element()),
            ]),
            line(vec![
                label("Namespace"),
                grow(Input::new(&k.namespace).into_any_element()),
            ]),
            line(vec![label("Sign In With"), sign_in]),
            secret,
            line(vec![
                label("CA Certificate"),
                state(pem_state(&k.ca_pem, "The system's certificates")),
                choose("kube-ca", Pem::Ca, cx),
                Button::new("kube-ca-clear")
                    .beside_field()
                    .label("Clear")
                    .disabled(busy || k.ca_pem.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.form.kube.ca_pem.clear();
                        cx.notify();
                    }))
                    .into_any_element(),
            ]),
            line(vec![
                div().w(px(LABEL_W)).flex_none().into_any_element(),
                Checkbox::new("kube-insecure")
                    .label("Skip TLS verification (unsafe)")
                    .checked(k.insecure)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.form.kube.insecure = *checked;
                        cx.notify();
                    }))
                    .into_any_element(),
            ]),
            // A line of their own: beside the checkbox they ran past the
            // window's edge.
            line(vec![
                label("Kubeconfig"),
                Button::new("kube-paste")
                    .beside_field()
                    .label("Paste")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.paste_kubeconfig(window, cx)))
                    .into_any_element(),
                Button::new("kube-open")
                    .beside_field()
                    .label("Open File…")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_kubeconfig(window, cx)))
                    .into_any_element(),
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_caption()
                    .text_color(muted)
                    .child("Fills this form from a kubeconfig")
                    .into_any_element(),
            ]),
            div()
                .pl(px(LABEL_W + 8.))
                .pb_1()
                .text_caption()
                .text_color(muted)
                .child("Tag the cluster Production to confirm changes by typing its name.")
                .into_any_element(),
        ];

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
    }
}
