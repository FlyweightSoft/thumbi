//! Two parts side by side with a line between them that can be dragged. One
//! of them has a width, which it keeps; the other takes what is left.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Entity, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, Window, canvas, div, px,
};

use super::look::look;
use super::theme::ActiveTheme as _;

/// How near the line the pointer takes hold of it, on either side.
const GRIP: Pixels = px(4.);

/// How wide the side was made. Whoever shows the split keeps it, so it is
/// still that wide after it was closed.
#[derive(Default)]
pub struct SplitState {
    /// None until it is first dragged.
    width: Option<Pixels>,
    /// While dragged: where the pointer is from the line.
    held: Option<Pixels>,
}

#[derive(IntoElement)]
pub struct Split {
    state: Entity<SplitState>,
    side: Option<AnyElement>,
    on_right: bool,
    width: Pixels,
    range: Range<Pixels>,
    main: AnyElement,
    main_min: Pixels,
}

impl Split {
    pub fn new(state: &Entity<SplitState>, main: impl IntoElement) -> Self {
        Self {
            state: state.clone(),
            side: None,
            on_right: false,
            width: px(0.),
            range: px(0.)..Pixels::MAX,
            main: main.into_any_element(),
            main_min: px(0.),
        }
    }

    /// A part on the left: its width until it is dragged, and how far that
    /// can go.
    pub fn left(mut self, width: Pixels, range: Range<Pixels>, side: impl IntoElement) -> Self {
        (self.width, self.range) = (width, range);
        self.side = Some(side.into_any_element());
        self
    }

    /// The same on the right.
    pub fn right(mut self, width: Pixels, range: Range<Pixels>, side: impl IntoElement) -> Self {
        self.on_right = true;
        self.left(width, range, side)
    }

    /// What dragging leaves of the other part, and a small window too.
    pub fn main_min(mut self, width: Pixels) -> Self {
        self.main_min = width;
        self
    }
}

impl RenderOnce for Split {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (border, lit) = (look(cx).border, cx.theme().drag_border);
        let base = div().relative().size_full().overflow_hidden().flex();
        let main = div()
            .relative()
            .flex_1()
            .min_w(self.main_min)
            .h_full()
            .child(self.main);
        let Some(side) = self.side else {
            return base.child(main);
        };
        let (state, on_right, range, main_min) =
            (self.state, self.on_right, self.range, self.main_min);
        let held = state.read(cx).held.is_some();
        let width = state.read(cx).width.unwrap_or(self.width);
        let side = div()
            .relative()
            .flex_shrink_1()
            .w(width)
            .min_w(range.start)
            .max_w(range.end)
            .h_full()
            .child(side);

        // Where the two are on the screen, as last drawn.
        let whole: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let (seen, take) = (whole.clone(), state.clone());
        let side_bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let grip_side = side_bounds.clone();
        let side = side.child(
            canvas(move |b, _, _| side_bounds.set(b), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        );
        let drag = canvas(
            move |b, _, _| seen.set(b),
            move |_, _, window, _| {
                if held {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                // (Whether it is held is asked when something happens: a
                // quick hand is done before the next frame.)
                let (moving, done) = (state.clone(), state);
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    let Some(held) = moving.read(cx).held.filter(|_| phase.capture()) else {
                        return;
                    };
                    // (Let go outside the window.)
                    if ev.pressed_button != Some(MouseButton::Left) {
                        moving.update(cx, |s, _| s.held = None);
                        return window.refresh();
                    }
                    let whole = whole.get();
                    moving.update(cx, |s, _| {
                        let line = ev.position.x - held;
                        let width = match on_right {
                            true => whole.right() - line,
                            false => line - whole.left(),
                        };
                        let most = range.end.min(whole.size.width - main_min);
                        s.width = Some(width.min(most).max(range.start));
                    });
                    cx.stop_propagation();
                    window.refresh();
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && done.read(cx).held.is_some() {
                        done.update(cx, |s, _| s.held = None);
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .inset_0();

        // On the second part, which is drawn over the first.
        let line = div()
            .id("split-line")
            .group("split-line")
            .absolute()
            .top_0()
            .bottom_0()
            .left(-GRIP)
            .w(GRIP * 2.)
            .occlude()
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                let side = grip_side.get();
                let line = if on_right { side.left() } else { side.right() };
                take.update(cx, |s, _| s.held = Some(ev.position.x - line));
                window.prevent_default();
                cx.stop_propagation();
                window.refresh();
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(GRIP)
                    .w(px(1.))
                    .bg(if held { lit } else { border })
                    .group_hover("split-line", |d| d.bg(lit)),
            );
        match on_right {
            true => base.child(main).child(side.child(line)),
            false => base.child(side).child(main.child(line)),
        }
        .child(drag)
    }
}

#[cfg(test)]
mod tests {
    use super::{Split, SplitState};
    use gpui::prelude::*;
    use gpui::{
        Context, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, Window, div,
        point, px, size,
    };

    struct Page {
        state: Entity<SplitState>,
        on_right: bool,
        open: bool,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let part = |name: &'static str| div().debug_selector(move || name.into()).size_full();
            let split = Split::new(&self.state, part("main")).main_min(px(300.));
            let (width, range) = (px(200.), px(150.)..px(600.));
            div().size_full().child(match (self.open, self.on_right) {
                (false, _) => split,
                (true, true) => split.right(width, range, part("side")),
                (true, false) => split.left(width, range, part("side")),
            })
        }
    }

    fn page(on_right: bool, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
        let (page, cx) = cx.add_window_view(|_, cx| Page {
            state: cx.new(|_| SplitState::default()),
            on_right,
            open: true,
        });
        cx.simulate_resize(size(px(800.), px(400.)));
        cx.run_until_parked();
        (page, cx)
    }

    fn width(cx: &mut VisualTestContext) -> f32 {
        cx.run_until_parked();
        let (side, main) = (cx.debug_bounds("side"), cx.debug_bounds("main"));
        let (side, main) = (side.unwrap().size.width, main.unwrap().size.width);
        let whole = cx.update(|window, _| window.viewport_size().width);
        assert_eq!(side + main, whole);
        side.into()
    }

    fn drag(from: f32, to: f32, cx: &mut VisualTestContext) {
        let at = |x: f32| point(px(x), px(100.));
        cx.simulate_mouse_move(at(from), None, Modifiers::none());
        cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(to), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
        // (Let go: this moves nothing.)
        cx.simulate_mouse_move(at(to + 50.), None, Modifiers::none());
    }

    #[gpui::test]
    fn the_line_moves_as_far_as_both_parts_allow(cx: &mut TestAppContext) {
        let (_, cx) = page(false, cx);
        assert_eq!(width(cx), 200.);
        // By where it was held, so it does not jump to the pointer.
        drag(202., 252., cx);
        assert_eq!(width(cx), 250.);
        drag(270., 400., cx);
        assert_eq!(width(cx), 250., "beside the line");
        drag(250., 10., cx);
        assert_eq!(width(cx), 150.);
        drag(150., 790., cx);
        assert_eq!(width(cx), 500.);
    }

    #[gpui::test]
    fn it_can_be_done_before_the_next_frame(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        let at = |x: f32| point(px(x), px(100.));
        let state = page.read_with(cx, |p, _| p.state.clone());
        cx.update(|window, cx| {
            let mut send = |ev: gpui::PlatformInput| {
                window.dispatch_event(ev, cx);
            };
            send(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                position: at(200.),
                click_count: 1,
                ..Default::default()
            }));
            send(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: at(260.),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }));
            send(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                position: at(260.),
                click_count: 1,
                ..Default::default()
            }));
            assert!(state.read(cx).held.is_none());
        });
        assert_eq!(width(cx), 260.);
    }

    #[gpui::test]
    fn the_side_keeps_its_width(cx: &mut TestAppContext) {
        let (page, cx) = page(true, cx);
        drag(600., 500., cx);
        assert_eq!(width(cx), 300.);
        // A small window takes from it, for as long as it is small.
        for (window, side) in [(1200., 300.), (500., 200.), (800., 300.)] {
            cx.simulate_resize(size(px(window), px(400.)));
            assert_eq!(width(cx), side, "{window}");
        }
        for open in [false, true] {
            page.update(cx, |p, cx| {
                p.open = open;
                cx.notify();
            });
            cx.run_until_parked();
        }
        assert_eq!(width(cx), 300.);
    }
}
