//! Kubernetes in the connection dialog: the API server, a namespace, and a
//! token, a client certificate or a sign-in tool. A kubeconfig (a file,
//! `~/.kube/config` or the clipboard) fills all of it: pick one of its
//! contexts, add them all at once, or keep reading the file each time.

use crate::ui::ButtonPresets as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::*;

use std::path::PathBuf;

use super::ConnDialog;
use crate::db;
use crate::kube::kubeconfig;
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
    /// Read a kubeconfig (from `file`, or pasted): list its contexts and
    /// fill the form from the current one.
    fn fill_from_kubeconfig(
        &mut self,
        yaml: String,
        file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kubeconfig::contexts(&yaml) {
            Ok(contexts) => {
                let first = contexts
                    .iter()
                    .find(|c| c.usable)
                    .or(contexts.first())
                    .map(|c| c.name.clone());
                let k = &mut self.form.kube;
                // Reading kubectl's own file each time is what using it
                // directly means; a file picked elsewhere is read once.
                k.link = file
                    .as_ref()
                    .is_some_and(|f| *f == kubeconfig::default_path());
                k.contexts = contexts;
                k.source = Some((yaml, file));
                if let Some(first) = first {
                    self.pick_context(first, window, cx);
                }
            }
            Err(e) => {
                self.form.notice = Some((false, e.to_string()));
                cx.notify();
            }
        }
    }

    /// Fill the form from context `name` of the kubeconfig read.
    fn pick_context(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((yaml, file)) = self.form.kube.source.clone() else {
            return;
        };
        let title = self.form.name.read(cx).value().trim().to_string();
        let base = file.as_ref().and_then(|f| f.parent());
        self.form.kube.context = Some(name.clone());
        match kubeconfig::parse_context(&yaml, Some(&name), base, &title, Environment::Dev) {
            Ok(record) => {
                let token = self.form.kube.fill(record, window, cx);
                self.form
                    .password
                    .update(cx, |s, cx| s.set_value(token, window, cx));
                // A new profile is named after its context.
                if title.is_empty() || self.form.kube.contexts.iter().any(|c| c.name == title) {
                    self.form
                        .name
                        .update(cx, |s, cx| s.set_value(name.clone(), window, cx));
                }
                let n = self.form.kube.contexts.len();
                self.form.notice = Some((
                    true,
                    if n > 1 {
                        format!("Context “{name}” read ({n} in the kubeconfig).")
                    } else {
                        "Kubeconfig read.".to_string()
                    },
                ));
            }
            Err(e) => self.form.notice = Some((false, format!("Context “{name}”: {e}"))),
        }
        cx.notify();
    }

    /// Read kubectl's kubeconfig.
    fn use_kube_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = kubeconfig::default_path();
        match std::fs::read_to_string(&file) {
            Ok(text) => self.fill_from_kubeconfig(text, Some(file), window, cx),
            Err(e) => {
                self.form.notice = Some((
                    false,
                    format!("Could not read {}: {e}", kubeconfig::tilde(&file)),
                ));
                cx.notify();
            }
        }
    }

    /// Save a connection for every usable context not saved yet, then close.
    fn add_all_contexts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((yaml, file)) = self.form.kube.source.clone() else {
            return;
        };
        let (template, _) = self.form.read_form(cx);
        let link = self.form.kube.link && file.is_some();
        let read_only = self.form.kube.read_only;
        let contexts = self.form.kube.contexts.clone();
        self.form.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let done = cx
                .background_executor()
                .spawn(
                    async move { add_contexts(template, &yaml, file, link, read_only, &contexts) },
                )
                .await;
            let _ = weak.update_in(cx, |this: &mut ConnDialog, window, cx| {
                this.form.busy = false;
                let main = cx.global::<crate::app::ThumbiHandle>().0.clone();
                main.update(cx, |app, cx| app.reload_saved_connections(cx));
                match done {
                    Ok((added, skipped)) if skipped.is_empty() && !added.is_empty() => {
                        window.remove_window();
                        return;
                    }
                    Ok((added, skipped)) => {
                        let mut text = format!("Added {} connection(s).", added.len());
                        if !skipped.is_empty() {
                            text.push_str(&format!(" Skipped: {}.", skipped.join("; ")));
                        }
                        this.form.notice = Some((!added.is_empty(), text));
                    }
                    Err(e) => this.form.notice = Some((false, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn paste_kubeconfig(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|item| item.text()) {
            Some(text) if !text.trim().is_empty() => {
                self.fill_from_kubeconfig(text.to_string(), None, window, cx)
            }
            _ => {
                self.form.notice = Some((false, "The clipboard has no text.".to_string()));
                cx.notify();
            }
        }
    }

    /// Ask for one file and hand its text (and path) to `then`.
    fn read_text_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, String, PathBuf, &mut Window, &mut Context<Self>) + 'static,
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
            let file = path.clone();
            let text = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match text {
                Ok(text) => then(this, text, file, window, cx),
                Err(e) => {
                    this.form.notice = Some((false, format!("Could not read the file: {e}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_kubeconfig(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_text_file(window, cx, |this, text, file, window, cx| {
            this.fill_from_kubeconfig(text, Some(file), window, cx)
        });
    }

    fn pick_pem(&mut self, which: Pem, window: &mut Window, cx: &mut Context<Self>) {
        self.read_text_file(window, cx, move |this, text, _, _, cx| {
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

    /// The kubeconfig's contexts: pick one, add them all, keep reading it.
    fn render_contexts(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let k = &self.form.kube;
        let busy = self.form.busy;
        let mut row = div().h(px(34.)).flex().items_center().gap_2().child(
            div()
                .w(px(LABEL_W))
                .flex_none()
                .text_sm()
                .text_right()
                .text_color(fg)
                .child("Context"),
        );
        if k.contexts.is_empty() {
            return row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_caption()
                        .text_color(muted)
                        .child("Read a kubeconfig to pick one of its clusters"),
                )
                .into_any_element();
        }
        let this = cx.entity().downgrade();
        let contexts = k.contexts.clone();
        let current = k.context.clone().unwrap_or_default();
        let usable = contexts.iter().filter(|c| c.usable).count();
        row = row.child(
            Button::new("kube-context")
                .beside_field()
                .label(if current.is_empty() {
                    "Choose…".to_string()
                } else {
                    current.clone()
                })
                .dropdown_caret(true)
                .disabled(busy)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu.scrollable(true).max_h(px(380.));
                    for c in &contexts {
                        let this = this.clone();
                        let name = c.name.clone();
                        let label = format!("{}   ·   {}", c.name, c.sign_in);
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(c.name == current)
                                .disabled(!c.usable)
                                .on_click(move |_, window, cx| {
                                    let _ = this.update(cx, |d: &mut ConnDialog, cx| {
                                        d.pick_context(name.clone(), window, cx)
                                    });
                                }),
                        );
                    }
                    menu
                }),
        );
        if usable > 1 && self.form.editing.is_none() {
            row = row.child(
                Button::new("kube-add-all")
                    .beside_field()
                    .label(format!("Add All {usable}"))
                    .tooltip("Save a Connection for Every Context")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.add_all_contexts(window, cx))),
            );
        }
        if k.source_file().is_some() {
            row = row.child(
                Checkbox::new("kube-link")
                    .label("Read the file each time")
                    .checked(k.link)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.form.kube.link = *checked;
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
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
            for (i, text) in ["Token", "Client Certificate", "Sign-in Tool"]
                .into_iter()
                .enumerate()
            {
                let on = match i {
                    0 => !k.use_tool && !k.use_cert,
                    1 => !k.use_tool && k.use_cert,
                    _ => k.use_tool,
                };
                row = row.child(crate::ui::segment(("kube-auth", i), text, on, cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let k = &mut this.form.kube;
                        if i == 2 && k.exec.is_none() {
                            this.form.notice = Some((
                                false,
                                "A sign-in tool comes from a kubeconfig: read one whose user runs \
                                 aws, gke-gcloud-auth-plugin or kubelogin."
                                    .into(),
                            ));
                        } else {
                            k.use_tool = i == 2;
                            k.use_cert = i == 1;
                        }
                        cx.notify();
                    }),
                ));
            }
            row.into_any_element()
        };

        // One row either way, so the window keeps its height.
        let secret = if let Some(exec) = k.exec.as_ref().filter(|_| k.use_tool) {
            let found =
                crate::kube::client::find_tool(&exec.command, &crate::kube::client::tool_path())
                    .is_some();
            line(vec![
                label("Runs"),
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_family(crate::settings::editor_font())
                    .text_color(fg)
                    .child(exec.describe())
                    .into_any_element(),
                div()
                    .flex_none()
                    .text_caption()
                    .text_color(if found { muted } else { t.red })
                    .child(if found {
                        format!("{} found", exec.tool())
                    } else {
                        format!("{} isn't installed", exec.tool())
                    })
                    .into_any_element(),
            ])
        } else if k.use_cert {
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
            line(vec![
                div().w(px(LABEL_W)).flex_none().into_any_element(),
                Checkbox::new("kube-read-only")
                    .label("Read-only: browse, logs and port forwards; never change anything")
                    .checked(k.read_only)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.form.kube.read_only = *checked;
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
                Button::new("kube-own")
                    .beside_field()
                    .label(format!(
                        "Use {}",
                        kubeconfig::tilde(&kubeconfig::default_path())
                    ))
                    .tooltip("The kubeconfig kubectl uses")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.use_kube_config(window, cx)))
                    .into_any_element(),
            ]),
            self.render_contexts(cx),
            div()
                .pl(px(LABEL_W + 8.))
                .pb_1()
                .text_caption()
                .text_color(muted)
                .child(match k.linked() {
                    Some(link) => format!(
                        "Connects with context “{}” of {}, read again each time.",
                        link.context, link.path
                    ),
                    None => {
                        "Tag the cluster Production to confirm changes by typing its name.".into()
                    }
                })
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

/// A connection per usable context of `yaml` (named after it, kept apart
/// from saved names), like `template`; its token or key goes to the
/// Keychain. Returns what was added and what was skipped (and why).
fn add_contexts(
    template: db::SavedConnection,
    yaml: &str,
    file: Option<PathBuf>,
    link: bool,
    read_only: bool,
    contexts: &[kubeconfig::ContextInfo],
) -> Result<(Vec<String>, Vec<String>), String> {
    use crate::kube::record::Auth;
    let base = file.as_ref().and_then(|f| f.parent());
    let (mut added, mut skipped) = (Vec::new(), Vec::new());
    for c in contexts {
        if !c.usable {
            skipped.push(format!("{} ({})", c.name, c.sign_in));
            continue;
        }
        let record =
            match kubeconfig::parse_context(yaml, Some(&c.name), base, &c.name, Environment::Dev) {
                Ok(r) => r,
                Err(e) => {
                    skipped.push(format!("{} ({e})", c.name));
                    continue;
                }
            };
        // The same cluster saved before (by this name, outside workspaces)
        // is left as it is.
        if db::connection_name_taken(&c.name, None, &[]) {
            skipped.push(format!("{} (already saved)", c.name));
            continue;
        }
        let linked = file.as_ref().filter(|_| link).map(|f| db::KubeconfigLink {
            path: kubeconfig::tilde(f),
            context: c.name.clone(),
        });
        let (cert_pem, exec, secret) = match record.auth {
            Auth::BearerToken { token } => (None, None, token),
            Auth::ClientCert { cert_pem, key_pem } => (Some(cert_pem), None, key_pem),
            Auth::Exec(exec) => (None, Some(exec), String::new()),
        };
        let profile = db::KubeProfile {
            server: record.api_server.clone(),
            ca_pem: record.ca_pem,
            insecure: record.insecure_skip_tls_verify,
            namespace: c.namespace.clone(),
            cert_pem,
            read_only,
            exec,
            kubeconfig: linked.clone(),
        };
        let (host, port) = crate::conn_kube::host_port(&profile.server);
        let conn = db::SavedConnection {
            id: db::new_connection_id(),
            name: c.name.clone(),
            keychain_name: None,
            host,
            port,
            database: profile.namespace.clone(),
            kube: Some(profile),
            ..template.clone()
        };
        // A linked one reads its secret from the file each time.
        if linked.is_none() && !secret.is_empty() {
            db::save_password(&conn.id, &secret)
                .map_err(|e| format!("{}: {e}", db::CREDENTIAL_STORE))?;
        }
        db::upsert_connection(conn).map_err(|e| format!("Save failed: {e:#}"))?;
        added.push(c.name.clone());
    }
    Ok((added, skipped))
}
