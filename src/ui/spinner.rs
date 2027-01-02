//! Something is being waited for. Every spinner turns in step, and stands
//! still when the system asks for less motion.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, App, Hsla, Pixels, Transformation, Window, percentage, px, svg,
};

use super::look::loader_icon;

#[derive(IntoElement)]
pub struct Spinner {
    size: Pixels,
    color: Option<Hsla>,
}

impl Spinner {
    pub fn new() -> Self {
        Self {
            size: px(16.),
            color: None,
        }
    }

    pub fn small(mut self) -> Self {
        self.size = px(14.);
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.size = px(12.);
        self
    }

    /// Its color, when not that of the text around it.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let color = self.color.unwrap_or_else(|| window.text_style().color);
        svg()
            .path(loader_icon())
            .flex_none()
            .size(self.size)
            .text_color(color)
            .with_animation(
                "spinner",
                // (30 a second is smooth at this size, for half the drawing.)
                Animation::new(Duration::from_millis(900))
                    .repeat_synced()
                    .with_max_fps(30.),
                |icon, turn| icon.with_transformation(Transformation::rotate(percentage(turn))),
            )
    }
}
