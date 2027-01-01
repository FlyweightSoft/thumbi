//! Short messages over a window's corner, for results and errors: they
//! leave by themselves, unless the pointer is on them. A window shows its
//! own, where it puts its [`layer`].

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Global, Pixels, Role, SharedString, Task,
    Window, WindowId, deferred, div, px,
};

use super::button::Button;
use super::icon::{Icon, IconName};
use super::look::look;
use super::theme::ActiveTheme as _;

const STAY: Duration = Duration::from_secs(5);
/// More at one place, and the oldest go.
const MOST: usize = 5;
const WIDTH: Pixels = px(382.);
/// From the window's edge.
const EDGE: Pixels = px(12.);
/// Clear of the status bar, and of the title bar.
const BOTTOM: Pixels = px(40.);
const TOP: Pixels = px(42.);

pub type Close = Rc<dyn Fn(&mut Window, &mut App)>;
type Card = Rc<dyn Fn(Close, &mut Window, &mut App) -> AnyElement>;

#[derive(Clone)]
enum Body {
    Message {
        ok: Option<bool>,
        text: SharedString,
    },
    /// Anything else. It stays until it is closed.
    Card(Card),
}

struct Toast {
    id: usize,
    at_top: bool,
    body: Body,
    /// Takes it away when it is time; none while the pointer is on it.
    leaving: Option<Task<()>>,
}

#[derive(Default)]
struct Toasts {
    last_id: usize,
    windows: HashMap<WindowId, Vec<Toast>>,
}

impl Global for Toasts {}

/// Shown from the next frame on: callers are usually inside a render.
/// `ok`: Some(true) success, Some(false) error, None neutral.
pub fn push(window: &mut Window, cx: &mut App, ok: Option<bool>, msg: String) {
    let text = msg.into();
    add(window, cx, false, Body::Message { ok, text });
}

/// Small windows (dialogs) show them at the top, clear of their buttons.
pub fn push_top(window: &mut Window, cx: &mut App, ok: Option<bool>, msg: String) {
    let text = msg.into();
    add(window, cx, true, Body::Message { ok, text });
}

/// One with content of its own, which is handed what closes it.
pub fn push_card(
    window: &mut Window,
    cx: &mut App,
    card: impl Fn(Close, &mut Window, &mut App) -> AnyElement + 'static,
) {
    add(window, cx, false, Body::Card(Rc::new(card)));
}

fn add(window: &mut Window, cx: &mut App, at_top: bool, body: Body) {
    window.defer(cx, move |window, cx| {
        let this = window.window_handle().window_id();
        let open: Vec<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
        let toasts = cx.default_global::<Toasts>();
        toasts
            .windows
            .retain(|id, _| *id == this || open.contains(id));
        toasts.last_id += 1;
        let id = toasts.last_id;
        let list = toasts.windows.entry(this).or_default();
        list.push(Toast {
            id,
            at_top,
            body,
            leaving: None,
        });
        let passing = |t: &Toast| t.at_top == at_top && matches!(t.body, Body::Message { .. });
        if list.iter().filter(|t| passing(t)).count() > MOST
            && let Some(oldest) = list.iter().position(passing)
        {
            list.remove(oldest);
        }
        hold(id, false, window, cx);
        window.refresh();
    });
}

fn find<'a>(id: usize, window: &Window, cx: &'a mut App) -> Option<&'a mut Toast> {
    let this = window.window_handle().window_id();
    let list = cx.default_global::<Toasts>().windows.get_mut(&this)?;
    list.iter_mut().find(|t| t.id == id)
}

/// Keep a message while the pointer is on it; then its time starts again.
fn hold(id: usize, held: bool, window: &mut Window, cx: &mut App) {
    let leaving = (!held).then(|| {
        window.spawn(cx, async move |cx| {
            cx.background_executor().timer(STAY).await;
            cx.update(|window, cx| close(id, window, cx)).ok();
        })
    });
    if let Some(toast) = find(id, window, cx)
        && matches!(toast.body, Body::Message { .. })
    {
        toast.leaving = leaving;
    }
}

fn close(id: usize, window: &mut Window, cx: &mut App) {
    let this = window.window_handle().window_id();
    let windows = &mut cx.default_global::<Toasts>().windows;
    if let Some(list) = windows.get_mut(&this) {
        list.retain(|t| t.id != id);
        if list.is_empty() {
            windows.remove(&this);
        }
    }
    window.refresh();
}

/// The window's messages, over the rest of it. For a parent as big as the
/// window.
pub fn layer(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let this = window.window_handle().window_id();
    let list = cx.try_global::<Toasts>()?.windows.get(&this)?;
    let list: Vec<(usize, bool, Body)> = list
        .iter()
        .map(|t| (t.id, t.at_top, t.body.clone()))
        .collect();
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    for (id, at_top, body) in list {
        let toast = toast(id, body, window, cx);
        match at_top {
            true => top.push(toast),
            false => bottom.push(toast),
        }
    }
    let width = WIDTH.min(window.viewport_size().width - EDGE * 2.);
    let column =
        |toasts: Vec<AnyElement>| div().w(width).flex().flex_col().gap_2().children(toasts);
    Some(
        deferred(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .top(TOP)
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(column(top)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(BOTTOM)
                        .right(EDGE)
                        .child(column(bottom)),
                ),
        )
        // (Over the panels and dialogs drawn in the window.)
        .with_priority(5)
        .into_any_element(),
    )
}

fn toast(id: usize, body: Body, window: &mut Window, cx: &mut App) -> AnyElement {
    let c = look(cx);
    let t = cx.theme();
    let (green, red, blue) = (t.green, t.red, t.blue);
    let passing = matches!(body, Body::Message { .. });
    let on_close: Close = Rc::new(move |window, cx| close(id, window, cx));
    let base = div()
        .id(("toast", id))
        .group("toast")
        .occlude()
        .relative()
        .w_full()
        .px(px(14.))
        .py(px(12.))
        .bg(c.raised)
        .text_color(c.raised_text)
        .border_1()
        .border_color(c.border)
        .rounded(crate::theme::RADIUS_LG)
        .shadow_lg()
        .text_sm()
        .font_family(crate::settings::ui_font());
    let base = match body {
        Body::Message { ok, text } => {
            let (icon, color) = match ok {
                Some(true) => (IconName::CircleCheck, green),
                Some(false) => (IconName::CircleX, red),
                None => (IconName::Info, blue),
            };
            base.role(match ok {
                Some(false) => Role::Alert,
                _ => Role::Status,
            })
            .aria_label(text.clone())
            .on_hover(move |on, window, cx| hold(id, *on, window, cx))
            .flex()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .child(Icon::new(icon).size(px(16.)).text_color(color)),
            )
            .child(
                div()
                    .id("text")
                    .flex_1()
                    .min_w_0()
                    // A database can have a lot to say.
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .pr(px(12.))
                    .child(text),
            )
        }
        Body::Card(card) => base.child(card(on_close.clone(), window, cx)),
    };
    base.child(
        div()
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .when(passing, |d| {
                d.opacity(0.).group_hover("toast", |d| d.opacity(1.))
            })
            .child(
                Button::new("close")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X).size(px(12.)))
                    .tooltip("Close")
                    .on_click(move |_, window, cx| on_close(window, cx)),
            ),
    )
    .with_animation(
        ("toast-in", id),
        Animation::new(Duration::from_millis(160)),
        |d, done| d.opacity(done),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{STAY, Toasts, layer, push, push_card, push_top};
    use crate::ui::testing::click;
    use gpui::prelude::*;
    use gpui::{Context, Modifiers, TestAppContext, VisualTestContext, Window, div, point, px};
    use std::time::Duration;

    struct Page;

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(layer(window, cx))
        }
    }

    fn page(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.add_window_view(|_, _| Page).1
    }

    /// How many this window has.
    fn count(cx: &mut VisualTestContext) -> usize {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let this = window.window_handle().window_id();
            let all = cx.try_global::<Toasts>();
            all.and_then(|t| t.windows.get(&this)).map_or(0, Vec::len)
        })
    }

    fn say(text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| push(window, cx, Some(false), text.into()));
    }

    fn wait(time: Duration, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_message_leaves_unless_the_pointer_is_on_it(cx: &mut TestAppContext) {
        let cx = page(cx);
        let soon = Duration::from_millis(100);
        say("one", cx);
        assert_eq!(count(cx), 1);
        wait(STAY - soon, cx);
        assert_eq!(count(cx), 1);
        wait(soon * 2, cx);
        assert_eq!(count(cx), 0);

        say("two", cx);
        assert_eq!(count(cx), 1);
        let size = cx.update(|window, _| window.viewport_size());
        let on_it = point(size.width - px(100.), size.height - px(50.));
        cx.simulate_mouse_move(on_it, None, Modifiers::none());
        wait(STAY * 3, cx);
        assert_eq!(count(cx), 1);
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::none());
        wait(STAY + soon, cx);
        assert_eq!(count(cx), 0);
    }

    #[gpui::test]
    fn a_card_stays_until_it_is_closed(cx: &mut TestAppContext) {
        let cx = page(cx);
        cx.update(|window, cx| {
            push_card(window, cx, |close, _, _| {
                div()
                    .id("done")
                    .debug_selector(|| "done".into())
                    .size(px(20.))
                    .on_click(move |_, window, cx| close(window, cx))
                    .into_any_element()
            })
        });
        wait(STAY * 2, cx);
        // Messages come and go beside it.
        for _ in 0..9 {
            say("more", cx);
        }
        assert_eq!(count(cx), 6);
        wait(STAY * 2, cx);
        assert_eq!(count(cx), 1);
        click("done", cx);
        assert_eq!(count(cx), 0);
    }

    #[gpui::test]
    fn each_window_has_its_own(cx: &mut TestAppContext) {
        let other = cx.add_window(|_, _| Page);
        let cx = page(cx);
        cx.update(|window, cx| push_top(window, cx, None, "here".into()));
        assert_eq!(count(cx), 1);
        let there = other.window_id();
        cx.update(|_, cx| assert!(!cx.global::<Toasts>().windows.contains_key(&there)));
        other
            .update(cx, |_, window, cx| push(window, cx, None, "there".into()))
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert!(cx.global::<Toasts>().windows.contains_key(&there)));
        // What a closed window had is forgotten.
        other
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        say("again", cx);
        assert_eq!(count(cx), 2);
        cx.update(|_, cx| assert!(!cx.global::<Toasts>().windows.contains_key(&there)));
    }
}
