//! The few words that appear when the pointer rests on something, with the
//! shortcut that does the same.

use gpui::prelude::*;
use gpui::{AnyView, App, Context, SharedString, Window, div, px};

use super::{keycap::KeyCap, look::look};

pub struct Tooltip {
    text: SharedString,
    keys: Option<KeyCap>,
}

impl Tooltip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            keys: None,
        }
    }

    pub fn key_binding(mut self, keys: Option<KeyCap>) -> Self {
        self.keys = keys;
        self
    }

    /// The view GPUI's `.tooltip(..)` asks for.
    pub fn build(self, _: &mut Window, cx: &mut App) -> AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = look(cx);
        // The gap around it keeps the tip clear of the pointer.
        div().pt(px(8.)).pl(px(4.)).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .max_w(px(360.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(c.border)
                .bg(c.raised)
                .text_color(c.raised_text)
                .font_family(crate::settings::ui_font())
                .text_sm()
                .shadow_md()
                .child(div().min_w_0().child(self.text.clone()))
                .children(self.keys.clone()),
        )
    }
}
