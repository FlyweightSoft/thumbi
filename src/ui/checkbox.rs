//! A box to tick, with its label. The label is part of the target, and the
//! box works from the keyboard: Tab reaches it, Space or Enter ticks it.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, ElementId, MouseButton, Role, SharedString, Toggled, Window, div, px, svg};

use super::look::{check_icon, look};

type OnClick = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: Option<SharedString>,
    checked: bool,
    disabled: bool,
    on_click: Option<OnClick>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            checked: false,
            disabled: false,
            on_click: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called with the state the click asks for. The owner keeps the state:
    /// nothing is ticked until it renders the box `checked`.
    pub fn on_click(mut self, f: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        let (checked, enabled) = (self.checked, !self.disabled);
        let edge = if checked { c.accent } else { c.field_border };
        let square = div()
            .flex_none()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(edge)
            .bg(if checked { c.accent } else { c.surface })
            .when(enabled && !checked, |d| {
                d.group_hover("checkbox", |s| s.border_color(c.accent))
            })
            .when(checked, |d| {
                d.child(
                    svg()
                        .path(check_icon())
                        .size(px(12.))
                        .text_color(c.on_accent),
                )
            });
        div()
            .id(self.id)
            .group("checkbox")
            .role(Role::CheckBox)
            .aria_toggled(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .items_center()
            .gap_2()
            // (Always there, so the focus ring does not move the label.)
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(5.))
            .text_sm()
            .text_color(c.text)
            .child(square)
            .when_some(self.label, |d, label| {
                d.aria_label(label.clone())
                    .pr_1()
                    .child(div().min_w_0().child(label))
            })
            .when(!enabled, |d| d.opacity(0.5))
            .when(enabled, |d| {
                d.focusable()
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(c.accent))
                    // A click ticks the box and leaves the focus where it
                    // was, in the field being filled in.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .when_some(self.on_click, |d, f| {
                        d.on_click(move |_, window, cx| {
                            // (The row behind it is not clicked too.)
                            cx.stop_propagation();
                            f(&!checked, window, cx)
                        })
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::{click, press};
    use gpui::{Context, TestAppContext, VisualTestContext};

    struct Page {
        on: bool,
        disabled: bool,
        clicks: usize,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div().absolute().debug_selector(|| "target".into()).child(
                    Checkbox::new("c")
                        .label("Store it")
                        .checked(self.on)
                        .disabled(self.disabled)
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.on = *on;
                            this.clicks += 1;
                            cx.notify();
                        })),
                ),
            )
        }
    }

    fn page(
        disabled: bool,
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Page>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(|_, _| Page {
            on: false,
            disabled,
            clicks: 0,
        })
    }

    #[gpui::test]
    fn a_click_asks_for_the_other_state(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        click("target", cx);
        page.read_with(cx, |p, _| assert_eq!((p.on, p.clicks), (true, 1)));
        click("target", cx);
        page.read_with(cx, |p, _| assert_eq!((p.on, p.clicks), (false, 2)));
    }

    #[gpui::test]
    fn space_ticks_the_focused_box(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        press("space", cx);
        page.read_with(cx, |p, _| assert_eq!((p.on, p.clicks), (true, 1)));
    }

    #[gpui::test]
    fn a_disabled_box_ignores_mouse_and_keyboard(cx: &mut TestAppContext) {
        let (page, cx) = page(true, cx);
        click("target", cx);
        cx.update(|window, cx| window.focus_next(cx));
        press("space", cx);
        page.read_with(cx, |p, _| assert_eq!((p.on, p.clicks), (false, 0)));
    }
}
