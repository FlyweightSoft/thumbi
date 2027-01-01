//! A row of names over the part of a page each one shows, the shown one
//! underlined. The owner keeps which that is.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, ElementId, KeyDownEvent, MouseButton, Role, SharedString, Window, div, px,
    transparent_black,
};

use super::look::look;

type OnPick = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Tabs {
    id: ElementId,
    names: Vec<SharedString>,
    shown: usize,
    on_pick: OnPick,
}

impl Tabs {
    pub fn new(
        id: impl Into<ElementId>,
        names: impl IntoIterator<Item = impl Into<SharedString>>,
        shown: usize,
        on_pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            names: names.into_iter().map(Into::into).collect(),
            shown,
            on_pick: Rc::new(on_pick),
        }
    }
}

impl RenderOnce for Tabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        let focus = window
            .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        // By the keyboard, the row is one stop; the arrows go along it.
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let (shown, count, pick) = (self.shown, self.names.len(), self.on_pick.clone());
        div()
            .id(self.id)
            .role(Role::TabList)
            .track_focus(&focus.tab_stop(true).tab_index(0))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.modifiers.modified() {
                    return;
                }
                let to = match ev.keystroke.key.as_str() {
                    "left" => shown.checked_sub(1),
                    "right" => Some(shown + 1).filter(|ix| *ix < count),
                    "home" => Some(0),
                    "end" => count.checked_sub(1),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(to) = to.filter(|to| *to != shown) {
                    pick(&to, window, cx);
                }
            })
            .flex_none()
            .w_full()
            .h(px(30.))
            .flex()
            .gap(px(12.))
            .border_b_1()
            .border_color(c.border)
            .text_sm()
            .children(self.names.into_iter().enumerate().map(|(ix, name)| {
                let on = ix == shown;
                let pick = self.on_pick.clone();
                div()
                    .id(ix)
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_selected(on)
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .border_b_2()
                    .border_color(if on { c.accent } else { transparent_black() })
                    .text_color(if on { c.text } else { c.muted })
                    .hover(|d| d.text_color(c.text))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |_, window, cx| {
                        if !on {
                            pick(&ix, window, cx)
                        }
                    })
                    .child(
                        div()
                            .rounded(px(3.))
                            .when(on && ring, |d| d.bg(c.ring.opacity(0.25)))
                            .child(name),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::press;
    use gpui::{Context, Modifiers, TestAppContext, VisualTestContext, point};

    struct Page {
        shown: usize,
        picks: usize,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(div().debug_selector(|| "tabs".into()).child(Tabs::new(
                    "t",
                    ["One", "Two", "Three"],
                    self.shown,
                    cx.listener(|this, ix: &usize, _, cx| {
                        this.shown = *ix;
                        this.picks += 1;
                        cx.notify();
                    }),
                )))
        }
    }

    #[gpui::test]
    fn mouse_and_arrows_go_from_one_to_another(cx: &mut TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page { shown: 0, picks: 0 });
        cx.run_until_parked();
        let now = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| (p.shown, p.picks));
        let row = cx.debug_bounds("tabs").unwrap();
        // The first one is shown already.
        let first = point(row.left() + px(5.), row.center().y);
        cx.simulate_click(first, Modifiers::none());
        assert_eq!(now(cx), (0, 0));
        cx.update(|window, cx| window.focus_next(cx));
        for (key, then) in [
            ("right", (1, 1)),
            ("end", (2, 2)),
            ("right", (2, 2)),
            ("left", (1, 3)),
        ] {
            press(key, cx);
            cx.run_until_parked();
            assert_eq!(now(cx), then, "{key}");
        }
        cx.simulate_click(first, Modifiers::none());
        assert_eq!(now(cx), (0, 4));
        press("left", cx);
        assert_eq!(now(cx), (0, 4));
    }
}
