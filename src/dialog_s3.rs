//! S3 storage in the connection dialog: an access key and its secret, a
//! region, and for stores other than Amazon's an endpoint.

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::*;

use super::ConnDialog;
use crate::db;
use crate::theme::TextCaption as _;

const LABEL_W: f32 = crate::ui::FIELD_LABEL_W;

impl ConnDialog {
    pub(super) fn render_s3(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, card_bg) =
            (t.foreground, t.muted_foreground, t.border, t.group_box);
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
        let hint = |text: &str| {
            div()
                .pl(px(LABEL_W + 8.))
                .pb_1()
                .text_caption()
                .text_color(muted)
                .child(text.to_string())
                .into_any_element()
        };
        let rows = vec![
            line(vec![
                label("Access Key"),
                grow(Input::new(&self.form.user).into_any_element()),
            ]),
            line(vec![
                label("Secret Key"),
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
            ]),
            line(vec![
                label("Region"),
                div()
                    .w(px(160.))
                    .flex_none()
                    .child(Input::new(&self.form.s3_region))
                    .into_any_element(),
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(fg)
                    .child("Bucket")
                    .into_any_element(),
                grow(Input::new(&self.form.database).into_any_element()),
            ]),
            hint("Leave the bucket empty to choose from the ones the key can list."),
            line(vec![
                label("Endpoint"),
                grow(Input::new(&self.form.s3_endpoint).into_any_element()),
            ]),
            line(vec![
                div().w(px(LABEL_W)).flex_none().into_any_element(),
                Checkbox::new("dlg-s3-path")
                    .label("Path-style addresses (MinIO and most self-hosted stores)")
                    .checked(self.form.s3_path_style)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.form.s3_path_style = *checked;
                        cx.notify();
                    }))
                    .into_any_element(),
            ]),
            hint(
                "Leave the endpoint empty for Amazon S3. For R2, MinIO, Spaces, Backblaze and others, enter their https:// address.",
            ),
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
