//! What a heading folds away: it is drawn up under the heading and let down
//! again, so that what is below moves rather than jumps.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, Pixels, Window, canvas, div, ease_out_quint};

const TIME: Duration = Duration::from_millis(200);

#[derive(IntoElement)]
pub struct Fold {
    id: ElementId,
    open: bool,
    content: AnyElement,
}

impl Fold {
    pub fn new(id: impl Into<ElementId>, open: bool, content: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            open,
            content: content.into_any_element(),
        }
    }
}

struct FoldState {
    open: bool,
    /// How much was out when it was last folded or unfolded, and when that
    /// was; none once it is done.
    moving: Option<(f32, Instant)>,
    /// The content's own height, as last drawn.
    height: Rc<Cell<Pixels>>,
}

impl FoldState {
    /// How much of it is out, from 0 to 1.
    fn out(&self, now: Instant) -> f32 {
        let to = if self.open { 1. } else { 0. };
        let Some((from, since)) = self.moving else {
            return to;
        };
        let time = now.duration_since(since).as_secs_f32() / TIME.as_secs_f32();
        from + (to - from) * ease_out_quint()(time.min(1.))
    }
}

impl RenderOnce for Fold {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = self.open;
        let now = cx.background_executor().now();
        let state = window.use_keyed_state(self.id, cx, |_, _| FoldState {
            open,
            moving: None,
            height: Rc::default(),
        });
        let (out, moving, height) = state.update(cx, |s, _| {
            if s.open != open {
                s.moving = Some((s.out(now), now));
                s.open = open;
            }
            if s.moving.is_some_and(|(_, since)| now - since >= TIME) {
                s.moving = None;
            }
            (s.out(now), s.moving.is_some(), s.height.clone())
        });
        if moving {
            window.request_animation_frame();
        }
        let shown = height.get() * out;
        div()
            .w_full()
            .flex_none()
            .when(moving, |d| d.h(shown).overflow_hidden())
            .when(moving || open, |d| {
                d.child(
                    div().relative().w_full().child(self.content).child(
                        canvas(move |b, _, _| height.set(b.size.height), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Fold, TIME};
    use gpui::prelude::*;
    use gpui::{Context, TestAppContext, VisualTestContext, Window, div, px};

    struct Page(bool);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .child(Fold::new("fold", self.0, div().h(px(100.))))
                .child(div().debug_selector(|| "below".into()).h(px(10.)))
        }
    }

    /// Where what is under it starts, this much later.
    fn below(later: u32, cx: &mut VisualTestContext) -> f32 {
        cx.executor().advance_clock(TIME * later / 4);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("below").unwrap().top().into()
    }

    #[gpui::test]
    fn what_is_below_moves_and_arrives(cx: &mut TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page(true));
        assert_eq!(below(0, cx), 100., "there at once the first time");
        for (open, end) in [(false, 0.), (true, 100.)] {
            page.update(cx, |p, cx| {
                p.0 = open;
                cx.notify();
            });
            assert_eq!(below(0, cx), 100. - end, "starts where it was");
            let on_the_way = below(1, cx);
            assert!(on_the_way > 0. && on_the_way < 100., "{on_the_way}");
            assert_eq!(below(4, cx), end);
        }
    }

    #[gpui::test]
    fn it_can_start_folded(cx: &mut TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page(false));
        assert_eq!(below(0, cx), 0.);
        page.update(cx, |p, cx| {
            p.0 = true;
            cx.notify();
        });
        below(0, cx);
        assert_eq!(below(5, cx), 100.);
    }
}
