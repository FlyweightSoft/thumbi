//! SQLite in the connection dialog: the file, chosen or made here.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::*;

use super::ConnDialog;
use crate::theme::TextCaption as _;
use crate::ui::ButtonPresets as _;

const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;

/// A connection's name from its file's: `~/app/shop.db` is "shop".
pub(super) fn name_of(path: &str) -> String {
    std::path::Path::new(path.trim())
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl ConnDialog {
    /// Ask for the file: one that is there, or (`new`) where to make one.
    fn pick_sqlite(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let home = dirs::home_dir().unwrap_or_default();
        let open = (!new).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Choose".into()),
            })
        });
        let make = new.then(|| cx.prompt_for_new_path(&home, Some("database.db")));
        cx.spawn_in(window, async move |this, cx| {
            let path = match (open, make) {
                (Some(rx), _) => match rx.await {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    _ => None,
                },
                (_, Some(rx)) => match rx.await {
                    Ok(Ok(path)) => path,
                    _ => None,
                },
                _ => None,
            };
            let Some(path) = path else { return };
            let made = if new {
                crate::drivers::sqlite::create_file(&path)
            } else {
                Ok(())
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = made {
                    this.form.notice = Some((false, format!("Could not make the file: {e}")));
                    cx.notify();
                    return;
                }
                let text = match path.strip_prefix(&home) {
                    Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
                    _ => path.display().to_string(),
                };
                if this.form.name.read(cx).value().trim().is_empty() {
                    let name = name_of(&text);
                    this.form
                        .name
                        .update(cx, |s, cx| s.set_value(name, window, cx));
                }
                this.form
                    .database
                    .update(cx, |s, cx| s.set_value(text, window, cx));
                this.form.notice = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_sqlite(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, card_bg) =
            (t.foreground, t.muted_foreground, t.border, t.group_box);
        let button = |id: &'static str, text: &'static str, new: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .beside_field()
                .label(text)
                .disabled(self.form.busy)
                .on_click(cx.listener(move |this, _, window, cx| this.pick_sqlite(new, window, cx)))
        };
        div()
            .flex()
            .flex_col()
            .px_3()
            .py_1p5()
            .rounded(crate::theme::RADIUS_LG)
            .border_1()
            .border_color(border)
            .bg(card_bg)
            .child(
                div()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(LABEL_W))
                            .flex_none()
                            .text_sm()
                            .text_right()
                            .text_color(fg)
                            .child("File"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.form.database)),
                    )
                    .child(button("sqlite-open", "Browse…", false, cx))
                    .child(button("sqlite-new", "New…", true, cx)),
            )
            .child(
                div()
                    .pl(px(LABEL_W + 8.))
                    .pb_1()
                    .text_caption()
                    .text_color(muted)
                    .child("A SQLite file on this computer. There is no server and no password."),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_names_its_connection() {
        assert_eq!(super::name_of("~/app/shop.db"), "shop");
        assert_eq!(super::name_of(""), "");
    }
}
