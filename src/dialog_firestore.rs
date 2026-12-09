//! Cloud Firestore in the connection dialog: a project, a database id and
//! how to sign in: a service-account key file, the user's own Google
//! sign-in (gcloud), or a local emulator.

use crate::ui::ButtonPresets as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::*;

use super::ConnDialog;
use crate::db::{self, FirestoreAuth};
use crate::theme::TextCaption as _;

const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;

impl ConnDialog {
    /// Ask for the service-account key file; its project fills the form.
    fn pick_firestore_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            let _ = this.update_in(cx, |this, window, cx| {
                let text = match text {
                    Ok(t) => t,
                    Err(e) => {
                        this.form.notice = Some((false, format!("Could not read the file: {e}")));
                        cx.notify();
                        return;
                    }
                };
                let is_key = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .is_some_and(|v| {
                        v.get("type").and_then(|t| t.as_str()) == Some("service_account")
                            && v.get("private_key").is_some()
                    });
                if !is_key {
                    this.form.notice = Some((
                        false,
                        "That file is not a service-account key (a JSON file with a private_key)."
                            .to_string(),
                    ));
                    cx.notify();
                    return;
                }
                if let Some(project) = crate::drivers::firestore::key_project(&text) {
                    if this.form.user.read(cx).value().trim().is_empty() {
                        this.form
                            .user
                            .update(cx, |s, cx| s.set_value(project.clone(), window, cx));
                    }
                    if this.form.name.read(cx).value().trim().is_empty() {
                        this.form
                            .name
                            .update(cx, |s, cx| s.set_value(project, window, cx));
                    }
                }
                this.form.fs_key = text;
                this.form.notice = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_firestore(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, card_bg) =
            (t.foreground, t.muted_foreground, t.border, t.group_box);
        let busy = self.form.busy;
        let auth = self.form.fs_auth;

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
        let hint = |text: String| {
            div()
                .pl(px(LABEL_W + 8.))
                .pb_1()
                .text_caption()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };

        let sign_in = {
            let mut row = crate::ui::segmented(cx);
            for (i, (text, which)) in [
                ("Key File", FirestoreAuth::Key),
                ("Google Sign-In", FirestoreAuth::Gcloud),
                ("Emulator", FirestoreAuth::Emulator),
            ]
            .into_iter()
            .enumerate()
            {
                row = row.child(
                    crate::ui::segment(("fs-auth", i), text, which == auth, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.form.fs_auth = which;
                            this.form.notice = None;
                            cx.notify();
                        }),
                    ),
                );
            }
            row.into_any_element()
        };

        // One row and one hint whichever way, so the window keeps its height.
        let (how, note) = match auth {
            FirestoreAuth::Key => {
                let state = if !self.form.fs_key.is_empty() {
                    format!("Loaded ({:.1} KB)", self.form.fs_key.len() as f32 / 1024.)
                } else if self.form.editing.is_some() {
                    format!("In {}", db::CREDENTIAL_STORE)
                } else {
                    "None".to_string()
                };
                (
                    line(vec![
                        label("Key"),
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(muted)
                            .child(state)
                            .into_any_element(),
                        Button::new("fs-key")
                            .beside_field()
                            .label("Choose…")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_firestore_key(window, cx)
                            }))
                            .into_any_element(),
                    ]),
                    format!(
                        "A service-account JSON key. Its contents are kept in the {}, not the \
                         file's location.",
                        db::CREDENTIAL_STORE
                    ),
                )
            }
            FirestoreAuth::Gcloud => (
                line(vec![
                    label("Account"),
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(muted)
                        .child(
                            if crate::drivers::firestore::gcloud_file().exists() {
                                "Signed in with gcloud"
                            } else {
                                "Not signed in"
                            }
                            .to_string(),
                        )
                        .into_any_element(),
                ]),
                "Uses “gcloud auth application-default login” on this Mac; nothing is stored."
                    .to_string(),
            ),
            FirestoreAuth::Emulator => (
                line(vec![
                    label("Host"),
                    grow(Input::new(&self.form.host).into_any_element()),
                    div()
                        .flex_none()
                        .text_sm()
                        .text_color(fg)
                        .child("Port")
                        .into_any_element(),
                    div()
                        .w(px(90.))
                        .flex_none()
                        .child(Input::new(&self.form.port))
                        .into_any_element(),
                ]),
                "A local Firestore emulator: no sign-in. Any project id works.".to_string(),
            ),
        };

        let rows = vec![
            line(vec![
                label("Project ID"),
                grow(Input::new(&self.form.user).into_any_element()),
            ]),
            line(vec![
                label("Database"),
                grow(Input::new(&self.form.database).into_any_element()),
            ]),
            hint("Leave the database empty for the project's first one, “(default)”.".to_string()),
            line(vec![label("Sign In With"), sign_in]),
            how,
            hint(note),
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
