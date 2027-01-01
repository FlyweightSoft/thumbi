//! On or off, at once: for a setting that applies the moment it is
//! flipped. (A form that is saved later uses a checkbox.)

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnimationExt as _, App, ElementId, MouseButton, Role, SharedString, SpringAnimation,
    SpringConfig, Toggled, Window, div, px, transparent_black, white,
};

use super::look::look;

type OnClick = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// How far the knob travels.
const TRAVEL: f32 = 14.;

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    /// What a screen reader calls it; its label is drawn beside it.
    name: SharedString,
    on: bool,
    on_click: OnClick,
}

impl Switch {
    /// `on_click` gets the state asked for; the owner keeps the state.
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        on: bool,
        on_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            on,
            on_click: Rc::new(on_click),
        }
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        let (on, f) = (self.on, self.on_click);
        let knob = div()
            .absolute()
            .top(px(2.))
            .size(px(16.))
            .rounded_full()
            .bg(white())
            .shadow_sm()
            .with_spring(
                "knob",
                // (Critically damped: it arrives without bouncing.)
                SpringAnimation::new(SpringConfig::new(900., 60., 1.)).to(if on {
                    TRAVEL
                } else {
                    0.
                }),
                |knob, x| knob.left(px(2. + x)),
            );
        // The ring around the track, there but unseen until focused.
        div()
            .id(self.id)
            .role(Role::Switch)
            .aria_label(self.name)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex_none()
            .p(px(1.))
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            .focusable()
            .tab_index(0)
            .focus_visible(|s| s.border_color(c.ring))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, window, cx| f(&!on, window, cx))
            .child(
                div()
                    .relative()
                    .w(px(20. + TRAVEL))
                    .h(px(20.))
                    .rounded_full()
                    .bg(if on { c.accent } else { c.text.opacity(0.22) })
                    .child(knob),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::{click, press};
    use gpui::{Context, TestAppContext};

    struct Page(bool);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .debug_selector(|| "target".into())
                        .child(Switch::new(
                            "s",
                            "Reopen",
                            self.0,
                            cx.listener(|this, on: &bool, _, cx| {
                                this.0 = *on;
                                cx.notify();
                            }),
                        )),
                )
        }
    }

    #[gpui::test]
    fn mouse_and_keyboard_flip_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (page, cx) = cx.add_window_view(|_, _| Page(false));
        click("target", cx);
        page.read_with(cx, |p, _| assert!(p.0));
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        press("space", cx);
        page.read_with(cx, |p, _| assert!(!p.0));
    }
}
