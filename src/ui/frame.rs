//! What every window's page is in: it sets the font, the colors and the
//! size everything is measured by, and Tab goes from one control to the next.
//!
//! On Linux it is also the window's edge, as the app asks the system to draw
//! none: a line, a shadow, and what the window is resized by.

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Bounds, BoxShadow, Context, CursorStyle, Decorations, Div, Hsla,
    KeyBinding, MouseButton, Pixels, ResizeEdge, Size, Tiling, Window, actions, div, point, px,
    size,
};

use super::theme::ActiveTheme as _;

actions!(thumbi_window, [FocusNext, FocusPrevious]);

const CONTEXT: &str = "ThumbiWindow";
/// How wide the shadow is, and so what the window is resized by.
const SHADOW: Pixels = px(10.);
/// This near a corner, both of its sides are moved.
const CORNER: Pixels = px(20.);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, Some(CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevious, Some(CONTEXT)),
    ]);
}

pub struct Frame {
    page: AnyView,
}

impl Frame {
    pub fn new(page: impl Into<AnyView>) -> Self {
        Self { page: page.into() }
    }
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // (Sizes in rems follow the Interface Size setting.)
        window.set_rem_size(px(crate::settings::get().ui_font_size));
        let t = cx.theme();
        let page = div()
            .key_context(CONTEXT)
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .size_full()
            .font_family(t.font_family.clone())
            .text_color(t.foreground)
            .bg(t.background)
            .child(self.page.clone());
        match window.window_decorations() {
            Decorations::Server => page.into_any_element(),
            Decorations::Client { tiling } => {
                window.set_client_inset(SHADOW);
                let tiling = match window.is_fullscreen() {
                    true => Tiling::tiled(),
                    false => tiling,
                };
                edged(page, tiling, t.border, window)
            }
        }
    }
}

/// The page with the window's edge around it, but where the window is up
/// against something.
fn edged(page: Div, tiling: Tiling, line: Hsla, window: &Window) -> AnyElement {
    let all = window.viewport_size();
    let grips = match window.is_resizable() {
        true => grips(all, tiling),
        false => Vec::new(),
    };
    let shadow = BoxShadow::new(px(0.), px(0.), gpui::black().opacity(0.4));
    div()
        .relative()
        .size_full()
        .when(!tiling.top, |d| d.pt(SHADOW))
        .when(!tiling.bottom, |d| d.pb(SHADOW))
        .when(!tiling.left, |d| d.pl(SHADOW))
        .when(!tiling.right, |d| d.pr(SHADOW))
        .child(
            page.debug_selector(|| "window-page".into())
                .border_color(line)
                .when(!tiling.top, |d| d.border_t_1())
                .when(!tiling.bottom, |d| d.border_b_1())
                .when(!tiling.left, |d| d.border_l_1())
                .when(!tiling.right, |d| d.border_r_1())
                .when(!tiling.is_tiled(), |d| {
                    d.shadow(vec![shadow.blur_radius(SHADOW / 2.)])
                }),
        )
        .children(grips.into_iter().map(|(edge, at)| {
            div()
                .absolute()
                .left(at.origin.x)
                .top(at.origin.y)
                .w(at.size.width)
                .h(at.size.height)
                .cursor(cursor(edge))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                })
        }))
        .into_any_element()
}

/// Where the window is resized by, and which way: its shadow.
fn grips(all: Size<Pixels>, tiling: Tiling) -> Vec<(ResizeEdge, Bounds<Pixels>)> {
    use ResizeEdge::*;
    let (w, h) = (all.width, all.height);
    let mut found = Vec::new();
    let mut add = |on: bool, edge, x, y, w, h| {
        if on {
            found.push((edge, Bounds::new(point(x, y), size(w, h))));
        }
    };
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    let (far_x, far_y) = (w - SHADOW, h - SHADOW);
    // First all of each side, then its corners over it.
    add(top, Top, px(0.), px(0.), w, SHADOW);
    add(bottom, Bottom, px(0.), far_y, w, SHADOW);
    add(left, Left, px(0.), px(0.), SHADOW, h);
    add(right, Right, far_x, px(0.), SHADOW, h);
    for (edge, on, is_right, is_bottom) in [
        (TopLeft, top && left, false, false),
        (TopRight, top && right, true, false),
        (BottomLeft, bottom && left, false, true),
        (BottomRight, bottom && right, true, true),
    ] {
        let at = |end: bool, all: Pixels, long: Pixels| if end { all - long } else { px(0.) };
        let (x, y) = (at(is_right, w, CORNER), at(is_bottom, h, SHADOW));
        add(on, edge, x, y, CORNER, SHADOW);
        let (x, y) = (at(is_right, w, SHADOW), at(is_bottom, h, CORNER));
        add(on, edge, x, y, SHADOW, CORNER);
    }
    found
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    use ResizeEdge::*;
    match edge {
        Top | Bottom => CursorStyle::ResizeUpDown,
        Left | Right => CursorStyle::ResizeLeftRight,
        TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
        TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

#[cfg(test)]
mod tests {
    use super::{CORNER, Frame, edged, grips};
    use crate::ui::testing::press;
    use gpui::{
        AppContext as _, Bounds, Context, FocusHandle, InteractiveElement as _, IntoElement,
        ParentElement as _, Pixels, Point, Render, ResizeEdge, Styled as _, TestAppContext,
        TextStyle, Tiling, Window, div, point, px, rems, size,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Page {
        controls: [FocusHandle; 2],
        style: Rc<RefCell<Option<TextStyle>>>,
    }

    impl Render for Page {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            *self.style.borrow_mut() = Some(window.text_style());
            let all = div().size_full().debug_selector(|| "all".into());
            all.child(div().debug_selector(|| "rem".into()).w(rems(1.)).h(px(1.)))
                .children(self.controls.iter().map(|f| div().track_focus(f)))
        }
    }

    #[gpui::test]
    fn the_page_fills_it_and_tab_goes_round(cx: &mut TestAppContext) {
        cx.update(crate::ui::bind_keys);
        let style = Rc::new(RefCell::new(None));
        let seen = style.clone();
        let mut controls = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let handles = [0, 0].map(|ix| cx.focus_handle().tab_index(ix).tab_stop(true));
            window.focus(&handles[0], cx);
            controls = Some(handles.clone());
            Frame::new(cx.new(|_| Page {
                controls: handles,
                style: seen,
            }))
        });
        cx.run_until_parked();
        let whole = cx.update(|window, _| window.viewport_size());
        assert_eq!(cx.debug_bounds("all").unwrap().size, whole);
        let rem = cx.debug_bounds("rem").unwrap().size.width;
        assert_eq!(rem, px(crate::settings::get().ui_font_size));
        let style = style.borrow().clone().unwrap();
        let t = crate::ui::theme::Theme::of(crate::themes::find("Thumbi Dark").unwrap());
        assert_eq!(
            (style.font_family, style.color),
            (t.font_family, t.foreground)
        );

        let controls = controls.unwrap();
        for (key, now) in [("tab", 1), ("tab", 0), ("shift-tab", 1), ("shift-tab", 0)] {
            press(key, cx);
            cx.update(|window, _| assert!(controls[now].is_focused(window), "{key} {now}"));
        }
    }

    struct Count(Rc<RefCell<usize>>);

    impl Render for Count {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            *self.0.borrow_mut() += 1;
            div()
        }
    }

    #[gpui::test]
    fn a_page_that_changes_is_drawn_again(cx: &mut TestAppContext) {
        let drawn = Rc::new(RefCell::new(0));
        let (count, mut page) = (drawn.clone(), None);
        let (_, cx) = cx.add_window_view(|_, cx| {
            let view = cx.new(|_| Count(count));
            page = Some(view.clone());
            Frame::new(view)
        });
        cx.run_until_parked();
        let before = *drawn.borrow();
        page.unwrap().update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(*drawn.borrow(), before + 1);
    }

    /// What is under the pointer there: the last one drawn.
    fn edge(at: (f32, f32), tiling: Tiling) -> Option<ResizeEdge> {
        let at: Point<Pixels> = point(px(at.0), px(at.1));
        let all = grips(size(px(400.), px(300.)), tiling);
        let mut over = all
            .iter()
            .filter(|(_, b): &&(_, Bounds<Pixels>)| b.contains(&at));
        over.next_back().map(|(edge, _)| *edge)
    }

    #[test]
    fn resized_by_its_sides_and_corners() {
        use ResizeEdge::*;
        let free = Tiling::default();
        for (at, which) in [
            ((200., 5.), Some(Top)),
            ((200., 295.), Some(Bottom)),
            ((5., 150.), Some(Left)),
            ((395., 150.), Some(Right)),
            ((2., 2.), Some(TopLeft)),
            ((f32::from(CORNER) - 2., 5.), Some(TopLeft)),
            ((5., f32::from(CORNER) - 2.), Some(TopLeft)),
            ((398., 2.), Some(TopRight)),
            ((2., 298.), Some(BottomLeft)),
            ((398., 298.), Some(BottomRight)),
            // (The page.)
            ((12., 12.), None),
            ((200., 150.), None),
        ] {
            assert_eq!(edge(at, free), which, "{at:?}");
        }
        // Up against the left of the screen.
        let tiling = Tiling { left: true, ..free };
        assert_eq!(edge((5., 150.), tiling), None);
        assert_eq!(edge((2., 2.), tiling), Some(Top));
        assert!(grips(size(px(400.), px(300.)), Tiling::tiled()).is_empty());
    }

    struct Edged(Tiling);

    impl Render for Edged {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            edged(div().size_full(), self.0, gpui::black(), window)
        }
    }

    #[gpui::test]
    fn the_shadow_is_only_where_there_is_room(cx: &mut TestAppContext) {
        let top = Tiling {
            top: true,
            ..Default::default()
        };
        for (tiling, at, less) in [
            (Tiling::default(), (10., 10.), (20., 20.)),
            (top, (10., 0.), (20., 10.)),
            (Tiling::tiled(), (0., 0.), (0., 0.)),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Edged(tiling));
            cx.run_until_parked();
            let all = cx.update(|window, _| window.viewport_size());
            let page = cx.debug_bounds("window-page").unwrap();
            assert_eq!(page.origin, point(px(at.0), px(at.1)));
            assert_eq!(page.size, all - size(px(less.0), px(less.1)));
        }
    }
}
