//! How much there is and where you are in it, in a thin thumb that can be
//! dragged. Nothing shows when all of it fits.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Along as _, App, Axis, Bounds, ElementId, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle, UniformListScrollHandle, Window,
    canvas, fill, px, size,
};

use super::look::look;
use super::theme::ActiveTheme as _;

const THICK: Pixels = px(6.);
const SHORTEST: Pixels = px(28.);

/// What a bar can move.
pub trait Scrolls: Clone + 'static {
    /// How far it is from its start.
    fn scrolled(&self) -> Point<Pixels>;
    /// How far that can be.
    fn most(&self) -> Point<Pixels>;
    /// Go to this part of the way: 0 is the start, 1 the end.
    fn go(&self, part: f32, axis: Axis);
    /// The thumb was taken, or let go.
    fn held(&self, _: bool) {}
}

impl Scrolls for ScrollHandle {
    fn scrolled(&self) -> Point<Pixels> {
        -self.offset()
    }

    fn most(&self) -> Point<Pixels> {
        self.max_offset()
    }

    fn go(&self, part: f32, axis: Axis) {
        let most = self.max_offset().along(axis);
        self.set_offset(self.offset().apply_along(axis, |_| -most * part));
    }
}

impl Scrolls for UniformListScrollHandle {
    fn scrolled(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.scrolled()
    }

    fn most(&self) -> Point<Pixels> {
        self.0.borrow().base_handle.most()
    }

    fn go(&self, part: f32, axis: Axis) {
        self.0.borrow().base_handle.go(part, axis);
    }
}

/// To be a child of what does not scroll itself, after what does (which by
/// then knows how long it is).
#[derive(IntoElement)]
pub struct ScrollBar<S: Scrolls> {
    id: ElementId,
    of: S,
    axis: Axis,
}

impl<S: Scrolls> ScrollBar<S> {
    pub fn new(id: impl Into<ElementId>, of: &S) -> Self {
        Self {
            id: id.into(),
            of: of.clone(),
            axis: Axis::Vertical,
        }
    }

    /// Along the bottom, for what is too wide.
    pub fn horizontal(mut self) -> Self {
        self.axis = Axis::Horizontal;
        self
    }
}

/// Where the thumb is in a bar like this.
fn thumb(
    bar: Bounds<Pixels>,
    axis: Axis,
    scrolled: Pixels,
    most: Pixels,
) -> Option<Bounds<Pixels>> {
    let long = bar.size.along(axis);
    if most <= px(0.) || long <= px(0.) {
        return None;
    }
    let length = (long * (long / (long + most))).max(SHORTEST).min(long);
    let at = (long - length) * (scrolled / most).clamp(0., 1.);
    Some(Bounds {
        origin: bar.origin.apply_along(axis, |start| start + at),
        size: size(THICK, THICK).apply_along(axis, |_| length),
    })
}

impl<S: Scrolls> RenderOnce for ScrollBar<S> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (axis, of) = (self.axis, self.of);
        // While dragged: where on the thumb.
        let held = window.use_keyed_state(self.id, cx, |_, _| Rc::new(Cell::new(None::<Pixels>)));
        let held = held.read(cx).clone();
        let drawn = of.clone();
        let bar = canvas(
            move |bar, window, _| {
                let (scrolled, most) = (drawn.scrolled(), drawn.most());
                let thumb = thumb(bar, axis, scrolled.along(axis), most.along(axis))?;
                let hitbox = window.insert_hitbox(thumb, HitboxBehavior::BlockMouse);
                Some((thumb, hitbox))
            },
            move |bar, shown, window, cx| {
                let Some((thumb, hitbox)) = shown else {
                    held.set(None);
                    return;
                };
                let color = match held.get().is_some() || hitbox.is_hovered(window) {
                    true => cx.theme().scrollbar_thumb,
                    false => look(cx).muted.opacity(0.35),
                };
                window.paint_quad(fill(thumb, color).corner_radii(THICK / 2.));
                let (taken, moving) = (held.clone(), held.clone());
                let (take, go, leave) = (of.clone(), of.clone(), of);
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                    if phase.bubble() && ev.button == MouseButton::Left && hitbox.is_hovered(window)
                    {
                        taken.set(Some((ev.position - thumb.origin).along(axis)));
                        take.held(true);
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    let Some(held) = moving.get().filter(|_| phase.capture()) else {
                        return;
                    };
                    let room = (bar.size - thumb.size).along(axis);
                    if room > px(0.) {
                        let at = (ev.position - bar.origin).along(axis) - held;
                        go.go((at / room).clamp(0., 1.), axis);
                    }
                    cx.stop_propagation();
                    window.refresh();
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                    if phase.capture() && held.take().is_some() {
                        leave.held(false);
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .right(px(2.))
        .bottom(px(2.));
        match axis {
            Axis::Vertical => bar.top(px(2.)).w(THICK),
            Axis::Horizontal => bar.left(px(2.)).h(THICK),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ScrollBar, thumb};
    use gpui::prelude::*;
    use gpui::{
        Axis, Bounds, Context, Modifiers, MouseButton, ScrollHandle, TestAppContext, Window, div,
        point, px, size,
    };

    #[test]
    fn the_thumb_shows_how_much_and_where() {
        let bar = Bounds::new(point(px(10.), px(20.)), size(px(6.), px(100.)));
        let at = |scrolled: f32, most: f32| {
            let thumb = thumb(bar, Axis::Vertical, px(scrolled), px(most))?;
            Some((f32::from(thumb.top()), f32::from(thumb.size.height)))
        };
        assert_eq!(at(0., 0.), None);
        assert_eq!(at(0., 100.), Some((20., 50.)));
        assert_eq!(at(100., 100.), Some((70., 50.)));
        assert_eq!(at(0., 1e6), Some((20., 28.)));
        assert_eq!(at(-50., 100.), Some((20., 50.)), "pulled past the start");
    }

    struct Page(ScrollHandle, f32);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size(px(200.))
                .child(
                    div()
                        .id("page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.0)
                        .child(div().h(px(self.1))),
                )
                .child(ScrollBar::new("bar", &self.0))
        }
    }

    #[gpui::test]
    fn it_can_be_dragged(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let of = scroll.clone();
        let (page, cx) = cx.add_window_view(move |_, _| Page(of, 800.));
        let at = |y: f32| point(px(195.), px(y));
        let left = MouseButton::Left;
        let mut drag = |from: f32, to: f32| {
            cx.simulate_mouse_move(at(from), None, Modifiers::none());
            cx.simulate_mouse_down(at(from), left, Modifiers::none());
            cx.simulate_mouse_move(at(to), left, Modifiers::none());
            cx.simulate_mouse_up(at(to), left, Modifiers::none());
            // (Let go, it stays.)
            cx.simulate_mouse_move(at(100.), None, Modifiers::none());
            -f32::from(scroll.offset().y)
        };
        assert_eq!(drag(10., 500.), 600.);
        assert_eq!(drag(190., -50.), 0.);
        assert!(drag(190., 50.) == 0., "beside the thumb nothing happens");
        page.update(cx, |p, cx| {
            p.1 = 100.;
            cx.notify();
        });
    }
}
