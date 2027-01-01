//! A panel with anything in it that opens from a button. Unlike a menu it
//! holds things to fill in, so it stays open until Escape, its button, or a
//! press outside it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ElementId, FocusHandle, FontWeight, KeyBinding, MouseDownEvent,
    Pixels, Role, Window, actions, div, px,
};

use super::button::Button;
use super::look::{look, ui_font};
use super::place::{Placed, Side};

actions!(thumbi_popover, [PopoverClose]);

const CONTEXT: &str = "ThumbiPopover";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", PopoverClose, Some(CONTEXT)),
        // (A text box in it would keep Escape for itself.)
        KeyBinding::new("escape", PopoverClose, Some("ThumbiPopover > Input")),
    ]);
}

type Content = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;
type OnOpenChange = Rc<dyn Fn(bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    trigger: Button,
    side: Side,
    open: Option<bool>,
    on_open_change: Option<OnOpenChange>,
    content: Option<Content>,
}

struct State {
    open: bool,
    focus: FocusHandle,
    /// What had the focus before.
    back: Option<FocusHandle>,
    trigger: Rc<Cell<Bounds<Pixels>>>,
}

impl State {
    fn give_back(&mut self, window: &mut Window, cx: &mut App) {
        let back = self.back.take();
        let ours = self.focus.contains_focused(window, cx) || window.focused(cx).is_none();
        if let Some(back) = back.filter(|_| ours) {
            back.focus(window, cx);
        }
    }
}

impl Popover {
    pub fn new(id: impl Into<ElementId>, trigger: Button) -> Self {
        Self {
            id: id.into(),
            trigger,
            side: Side::Below { end: false },
            open: None,
            on_open_change: None,
            content: None,
        }
    }

    pub fn side(mut self, side: Side) -> Self {
        self.side = side;
        self
    }

    /// The caller says whether it is open, and is told when it should change.
    pub fn open(
        mut self,
        open: bool,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.open = Some(open);
        self.on_open_change = Some(Rc::new(on_change));
        self
    }

    /// Made only while it is open.
    pub fn content<E: IntoElement>(
        mut self,
        content: impl FnOnce(&mut Window, &mut App) -> E + 'static,
    ) -> Self {
        self.content = Some(Box::new(move |window, cx| {
            content(window, cx).into_any_element()
        }));
        self
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state((self.id, "popover"), cx, |_, cx| State {
            open: false,
            focus: cx.focus_handle(),
            back: None,
            trigger: Rc::default(),
        });
        let was = state.read(cx).open;
        let open = self.open.unwrap_or(was);
        if open != was {
            // The caller opened or closed it by itself.
            state.update(cx, |s, _| s.open = open);
            let state = state.clone();
            window.defer(cx, move |window, cx| {
                state.update(cx, |s, cx| match open {
                    true => s.back = s.back.take().or_else(|| window.focused(cx)),
                    false => s.give_back(window, cx),
                });
            });
        }

        let set: OnOpenChange = {
            let (state, on_change) = (state.clone(), self.on_open_change);
            Rc::new(move |open, window, cx| {
                state.update(cx, |s, cx| {
                    s.open = open;
                    if open {
                        s.back = window.focused(cx);
                        s.focus.focus(window, cx);
                    } else {
                        s.give_back(window, cx);
                    }
                    cx.notify();
                });
                // (Last: the caller may put the focus on a field of its own.)
                if let Some(f) = &on_change {
                    f(open, window, cx);
                }
            })
        };

        let panel = self.content.filter(|_| open).map(|content| {
            let c = look(cx);
            let s = state.read(cx);
            let (focus, trigger) = (s.focus.clone(), s.trigger.clone());
            let (close, press) = (set.clone(), set.clone());
            let on_trigger = trigger.clone();
            let panel = div()
                .id("popover")
                .role(Role::Dialog)
                .occlude()
                .track_focus(&focus)
                .key_context(CONTEXT)
                .on_action(move |_: &PopoverClose, window, cx| close(false, window, cx))
                .on_mouse_down_out(move |ev: &MouseDownEvent, window, cx| {
                    // (Else that press on its button opens it again.)
                    if on_trigger.get().contains(&ev.position) {
                        cx.stop_propagation();
                    }
                    press(false, window, cx);
                })
                .p(px(10.))
                .bg(c.raised)
                .text_color(c.raised_text)
                .border_1()
                .border_color(c.border)
                .rounded(c.radius)
                .shadow_lg()
                .font_family(ui_font(cx))
                .font_weight(FontWeight::NORMAL)
                .text_sm()
                .text_left()
                .child(content(window, cx));
            Placed::new(self.side, panel).parent_at(trigger)
        });
        self.trigger
            .selected(open)
            .panel(panel)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                set(!open, window, cx)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::{click, press};
    use gpui::{Context, Entity, TestAppContext, VisualTestContext};

    #[derive(Default)]
    struct Page {
        /// Whether the page itself keeps what is open, and that.
        controls: bool,
        open: bool,
        focus: Option<FocusHandle>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let page = cx.entity();
            div()
                .size_full()
                .track_focus(self.focus.as_ref().unwrap())
                .child(
                    div().absolute().debug_selector(|| "button".into()).child(
                        Popover::new("p", Button::new("b").label("Limit"))
                            .when(self.controls, |p| {
                                p.open(self.open, move |open, _, cx| {
                                    page.update(cx, |p, cx| {
                                        p.open = open;
                                        cx.notify();
                                    })
                                })
                            })
                            .content(|_, _| {
                                div().size(px(100.)).debug_selector(|| "inside".into())
                            }),
                    ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(400.))
                        .size(px(40.))
                        .debug_selector(|| "outside".into()),
                )
        }
    }

    fn page(controls: bool, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
        });
        cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            Page {
                controls,
                focus: Some(focus),
                ..Page::default()
            }
        })
    }

    fn shown(cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.debug_bounds("inside").is_some()
    }

    fn opens_and_closes(cx: &mut VisualTestContext) {
        assert!(!shown(cx));
        click("button", cx);
        assert!(shown(cx));
        click("inside", cx);
        assert!(shown(cx), "a press inside leaves it open");
        click("outside", cx);
        assert!(!shown(cx));
        click("button", cx);
        assert!(shown(cx));
        click("button", cx);
        assert!(!shown(cx), "its button closes it");
        click("button", cx);
        press("escape", cx);
        assert!(!shown(cx));
    }

    #[gpui::test]
    fn it_opens_and_closes(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        opens_and_closes(cx);
        let focus = page.read_with(cx, |p, _| p.focus.clone().unwrap());
        cx.update(|window, _| assert!(focus.is_focused(window), "the focus is back"));
    }

    #[gpui::test]
    fn the_caller_can_keep_it_open(cx: &mut TestAppContext) {
        let (page, cx) = page(true, cx);
        opens_and_closes(cx);
        // Closed by the caller, as after a choice in it: the focus goes back.
        click("button", cx);
        page.update(cx, |p, cx| {
            p.open = false;
            cx.notify();
        });
        assert!(!shown(cx));
        let focus = page.read_with(cx, |p, _| p.focus.clone().unwrap());
        cx.update(|window, _| assert!(focus.is_focused(window)));
    }
}
