//! Words with a light passing over them, while something is being worked on.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, App, ElementId, HighlightStyle, Hsla, Role, SharedString,
    StyledText, Window, div,
};

/// How many letters the light is wide, to either side.
const REACH: f32 = 3.5;

#[derive(IntoElement)]
pub struct Shimmer {
    id: ElementId,
    text: SharedString,
    light: Hsla,
}

impl Shimmer {
    /// In the color of the text around it, and `light` where the light is.
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, light: Hsla) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            light,
        }
    }
}

/// How lit letter `ix` of `count` is, `turn` of the way through a pass. The
/// light comes from before the first letter and goes past the last.
fn lit(ix: usize, count: usize, turn: f32) -> f32 {
    let at = turn * (count as f32 - 1. + REACH * 2.) - REACH;
    let near = (1. - (ix as f32 - at).abs() / REACH).max(0.);
    near * near * (3. - 2. * near)
}

impl RenderOnce for Shimmer {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let (text, light) = (self.text, self.light);
        let base = window.text_style().color;
        div()
            .id(self.id)
            .role(Role::Status)
            .aria_label(text.clone())
            .with_animation(
                "shimmer",
                Animation::new(Duration::from_millis(1600))
                    .repeat_synced()
                    .with_max_fps(30.),
                move |d, turn| {
                    let count = text.chars().count();
                    let letters = text.char_indices().enumerate().map(|(ix, (at, c))| {
                        let color = base.blend(light.opacity(lit(ix, count, turn)));
                        (at..at + c.len_utf8(), HighlightStyle::color(color))
                    });
                    d.child(StyledText::new(text.clone()).with_highlights(letters))
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Shimmer, lit};
    use gpui::prelude::*;
    use gpui::{Context, TestAppContext, Window, div, red};

    #[test]
    fn the_light_passes_over_every_letter_and_is_gone_between() {
        for ix in 0..8 {
            assert_eq!(lit(ix, 8, 0.), 0.);
            assert_eq!(lit(ix, 8, 1.), 0.);
            let most = (0..=100).map(|t| lit(ix, 8, t as f32 / 100.));
            assert!(most.fold(0., f32::max) > 0.95);
        }
        assert!(lit(0, 8, 0.3) > lit(7, 8, 0.3));
    }

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .debug_selector(|| "words".into())
                .child(Shimmer::new("s", "Töne…", red()))
        }
    }

    #[gpui::test]
    fn any_letters_can_be_lit(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Page);
        cx.run_until_parked();
        assert!(cx.debug_bounds("words").unwrap().size.height > gpui::px(0.));
    }
}
