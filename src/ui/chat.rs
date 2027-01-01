//! A conversation: it stays at the newest message while that grows, unless
//! you scrolled up to read. Then a button leads back down.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, FollowMode, HitboxBehavior, ListAlignment, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div, fill,
    list, point, px, size,
};

use super::button::Button;
use super::icon::{Icon, IconName};
use super::look::look;
use super::theme::ActiveTheme as _;

/// Drawn beyond the edges, so that scrolling has it ready.
const AHEAD: Pixels = px(400.);
const THUMB: Pixels = px(6.);

/// Which messages there are and where it is scrolled to.
#[derive(Clone)]
pub struct ChatState {
    list: ListState,
    /// While its scroll bar is dragged: where on the thumb.
    held: Rc<Cell<Option<Pixels>>>,
}

impl ChatState {
    pub fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Top, AHEAD);
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            held: Rc::default(),
        }
    }

    /// There are this many messages now, and those from `changed` on may
    /// have another height than they had.
    pub fn update(&self, count: usize, changed: usize) {
        let had = self.list.item_count();
        if count < had {
            // Another conversation.
            self.list.reset(count);
            return self.to_end();
        }
        if count > had {
            self.list.splice(had..had, count - had);
        }
        self.list.remeasure_items(changed.min(count)..count);
    }

    /// Go to the newest message and stay there.
    pub fn to_end(&self) {
        self.list.set_follow_mode(FollowMode::Tail);
    }
}

type Row = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement>;

#[derive(IntoElement)]
pub struct Chat {
    state: ChatState,
    row: Row,
}

impl Chat {
    pub fn new(
        state: &ChatState,
        row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            state: state.clone(),
            row: Box::new(row),
        }
    }
}

impl RenderOnce for Chat {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (state, mut row) = (self.state, self.row);
        // (A list leaves room only above and below.)
        let row = move |ix, window: &mut Window, cx: &mut App| {
            let message = row(ix, window, cx);
            div().w_full().px(px(12.)).child(message).into_any_element()
        };
        let away = !state.list.is_following_tail()
            && state.list.max_offset_for_scrollbar().y > px(0.)
            && state.list.is_scrolled_to_end() != Some(true);
        let down = state.clone();
        div()
            .relative()
            .size_full()
            .child(list(state.list.clone(), row).size_full().py(px(18.)))
            .child(scroll_bar(state))
            .when(away, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(10.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div().occlude().rounded_full().shadow_md().child(
                                Button::new("chat-end")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(IconName::ArrowDown).size(px(14.)))
                                    .tooltip("Newest Message")
                                    .on_click(move |_, window, _| {
                                        down.to_end();
                                        window.refresh();
                                    }),
                            ),
                        ),
                )
            })
    }
}

/// Where the thumb is in a bar this high.
fn thumb(bar: Bounds<Pixels>, scrolled: Pixels, most: Pixels) -> Option<Bounds<Pixels>> {
    let high = bar.size.height;
    if most <= px(0.) || high <= px(0.) {
        return None;
    }
    let length = (high * (high / (high + most))).max(px(28.)).min(high);
    let top = bar.top() + (high - length) * (scrolled / most).clamp(0., 1.);
    Some(Bounds {
        origin: point(bar.left(), top),
        size: size(THUMB, length),
    })
}

/// (After the list, which by then knows how long it is.)
fn scroll_bar(state: ChatState) -> impl IntoElement {
    let drawn = state.list.clone();
    canvas(
        move |bar, window, _| {
            let most = drawn.max_offset_for_scrollbar().y;
            let scrolled = -drawn.scroll_px_offset_for_scrollbar().y;
            let thumb = thumb(bar, scrolled, most)?;
            let hitbox = window.insert_hitbox(thumb, HitboxBehavior::BlockMouse);
            Some((thumb, hitbox))
        },
        move |bar, shown, window, cx| {
            let Some((thumb, hitbox)) = shown else {
                return;
            };
            let color = match state.held.get().is_some() || hitbox.is_hovered(window) {
                true => cx.theme().scrollbar_thumb,
                false => look(cx).muted.opacity(0.35),
            };
            window.paint_quad(fill(thumb, color).corner_radii(THUMB / 2.));
            let (taken, moving, done) = (state.clone(), state.clone(), state);
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase.bubble() && ev.button == MouseButton::Left && hitbox.is_hovered(window) {
                    taken.held.set(Some(ev.position.y - thumb.top()));
                    taken.list.scrollbar_drag_started();
                    cx.stop_propagation();
                    window.refresh();
                }
            });
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                let Some(held) = moving.held.get().filter(|_| phase.capture()) else {
                    return;
                };
                let room = bar.size.height - thumb.size.height;
                if room > px(0.) {
                    let part = (ev.position.y - held - bar.top()) / room;
                    // (What was never drawn has no height yet, so the two
                    // ends are not reached by counting.)
                    if part <= 0. {
                        moving.list.pause_following_tail();
                        moving.list.scroll_to(ListOffset::default());
                    } else if part >= 1. {
                        moving.to_end();
                    } else {
                        let most = moving.list.max_offset_for_scrollbar().y;
                        let to = point(px(0.), -most * part);
                        moving.list.set_offset_from_scrollbar(to);
                    }
                }
                cx.stop_propagation();
                window.refresh();
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                if phase.capture() && done.held.take().is_some() {
                    done.list.scrollbar_drag_ended();
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .top(px(2.))
    .bottom(px(2.))
    .right(px(2.))
    .w(THUMB)
}

#[cfg(test)]
mod tests {
    use super::{Chat, ChatState, thumb};
    use gpui::prelude::*;
    use gpui::{
        Bounds, Context, Entity, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent,
        TestAppContext, VisualTestContext, Window, div, point, px, size,
    };

    #[test]
    fn the_thumb_shows_how_much_there_is() {
        let bar = Bounds::new(point(px(0.), px(10.)), size(px(6.), px(200.)));
        assert!(thumb(bar, px(0.), px(0.)).is_none());
        let half = thumb(bar, px(200.), px(200.)).unwrap();
        assert_eq!((half.top(), half.bottom()), (px(110.), px(210.)));
        let long = thumb(bar, px(0.), px(90000.)).unwrap();
        assert_eq!((long.top(), long.size.height), (px(10.), px(28.)));
    }

    struct Page {
        state: ChatState,
        last: f32,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (count, last) = (self.state.list.item_count(), self.last);
            div()
                .size_full()
                .child(Chat::new(&self.state, move |ix, _, _| {
                    let newest = ix + 1 == count;
                    div()
                        .when(newest, |d| d.debug_selector(|| "newest".into()))
                        .h(px(if newest { last } else { 50. }))
                        .w_full()
                        .into_any_element()
                }))
        }
    }

    fn page(cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page {
            state: ChatState::new(),
            last: 50.,
        });
        cx.simulate_resize(size(px(300.), px(400.)));
        set(20, 50., &page, cx);
        (page, cx)
    }

    /// This many messages, the newest this high.
    fn set(count: usize, last: f32, page: &Entity<Page>, cx: &mut VisualTestContext) {
        page.update(cx, |p, cx| {
            p.last = last;
            p.state.update(count, count.saturating_sub(2));
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// How far the newest message's end is under the window's.
    fn under(cx: &mut VisualTestContext) -> Option<f32> {
        let newest = cx.debug_bounds("newest")?;
        Some(f32::from(newest.bottom()) - 382.)
    }

    fn wheel(by: f32, cx: &mut VisualTestContext) {
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(by))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn it_follows_the_newest_until_you_scroll_up(cx: &mut TestAppContext) {
        let (page, cx) = page(cx);
        assert_eq!(under(cx), Some(0.));
        let newest = cx.debug_bounds("newest").unwrap();
        assert_eq!((newest.left(), newest.right()), (px(12.), px(288.)));
        for (count, last) in [(21, 50.), (21, 130.), (22, 700.)] {
            set(count, last, &page, cx);
            assert_eq!(under(cx), Some(0.), "{count} {last}");
        }
        set(22, 50., &page, cx);
        wheel(30., cx);
        assert_eq!(under(cx), Some(30.));
        set(22, 90., &page, cx);
        assert_eq!(under(cx), Some(70.), "what you read stays");
        page.update(cx, |p, cx| {
            p.state.to_end();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(under(cx), Some(0.));
        // Scrolled up and back down by hand, it follows again.
        wheel(100., cx);
        wheel(-2000., cx);
        set(23, 50., &page, cx);
        assert_eq!(under(cx), Some(0.));
        // Another conversation starts at its end too.
        wheel(100., cx);
        set(12, 50., &page, cx);
        assert_eq!(under(cx), Some(0.));
    }

    #[gpui::test]
    fn its_scroll_bar_can_be_dragged(cx: &mut TestAppContext) {
        let (page, cx) = page(cx);
        let list = page.read_with(cx, |p, _| p.state.list.clone());
        let at = |y: f32| point(px(295.), px(y));
        cx.simulate_mouse_move(at(390.), None, Modifiers::none());
        cx.simulate_mouse_down(at(390.), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(5.), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(5.), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(list.scroll_px_offset_for_scrollbar().y, px(0.));
        set(21, 50., &page, cx);
        assert_eq!(list.scroll_px_offset_for_scrollbar().y, px(0.));
        // To the end, it follows again.
        cx.simulate_mouse_move(at(5.), None, Modifiers::none());
        cx.simulate_mouse_down(at(5.), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(420.), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(420.), MouseButton::Left, Modifiers::none());
        set(22, 50., &page, cx);
        assert_eq!(under(cx), Some(0.));
    }
}
