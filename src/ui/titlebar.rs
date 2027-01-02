//! A window's top edge: what the window is moved by, with the app's own
//! content on it. macOS draws its three buttons over it; elsewhere the
//! bar draws the window's buttons itself.
//!
//! What can be pressed on it must `.occlude()`, so that pressing it is not
//! taking hold of the window ([`super::button::Button`]s go in a wrapper).

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Decorations, MouseButton, Pixels, Role, StyleRefinement, TitlebarOptions,
    Window, WindowControlArea, WindowDecorations, WindowOptions, div, point, px, white,
};

use super::icon::{Icon, IconName};
use super::theme::ActiveTheme as _;

const HEIGHT: Pixels = px(34.);
/// Where the content starts: after macOS's buttons, which are not there in
/// full screen.
const AFTER_BUTTONS: Pixels = px(80.);
const EDGE: Pixels = px(12.);

type OnClose = Rc<dyn Fn(&mut Window, &mut App)>;

/// The options of a window that has a [`TitleBar`].
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(9.), px(9.))),
        }),
        window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
        ..Default::default()
    }
}

#[derive(IntoElement)]
pub struct TitleBar {
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_close: Option<OnClose>,
}

impl TitleBar {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
            on_close: None,
        }
    }

    /// Instead of closing the window at once, where the bar draws the close
    /// button and the system does not ask the window first (Linux).
    pub fn on_close(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(f));
        self
    }
}

impl Styled for TitleBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for TitleBar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for TitleBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let (bg, border) = (t.title_bar, t.title_bar_border);
        let start = match cfg!(target_os = "macos") && !window.is_fullscreen() {
            true => AFTER_BUTTONS,
            false => EDGE,
        };
        let buttons = window_buttons(self.on_close, window, cx);
        let mut bar = div()
            .id("title-bar")
            .role(Role::TitleBar)
            .relative()
            .flex_none()
            .w_full()
            .h(HEIGHT)
            .flex()
            .items_center()
            .border_b_1()
            .border_color(border)
            .bg(bg)
            .child(handle(window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(start)
                    .flex()
                    .items_center()
                    .justify_between()
                    .children(self.children),
            )
            .children(buttons);
        bar.style().refine(&self.style);
        bar
    }
}

/// What the window is held by: all of the bar that nothing else covers.
fn handle(window: &mut Window, cx: &mut App) -> impl IntoElement {
    // Held, and not moved yet.
    let held = window.use_keyed_state("title-bar-held", cx, |_, _| false);
    let (down, up, out, moved) = (held.clone(), held.clone(), held.clone(), held);
    div()
        .id("title-bar-handle")
        .absolute()
        .inset_0()
        // (Windows does the rest by itself: moving, zooming, the menu.)
        .window_control_area(WindowControlArea::Drag)
        .when(!cfg!(windows), |d| {
            d.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                down.update(cx, |held, _| *held = ev.click_count == 1);
                if ev.click_count == 2 {
                    system::zoom(window);
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                up.update(cx, |held, _| *held = false)
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                out.update(cx, |held, _| *held = false)
            })
            .on_mouse_move(move |ev, window, cx| {
                let was_held = moved.update(cx, |held, _| std::mem::take(held));
                if was_held && ev.pressed_button == Some(MouseButton::Left) {
                    system::start_move(window);
                }
            })
        })
        .when(cfg!(target_os = "linux"), |d| {
            d.on_mouse_down(MouseButton::Right, |ev, window, _| {
                window.show_window_menu(ev.position)
            })
        })
}

/// What the system is asked for; written down instead in the tests, whose
/// windows have no system behind them.
#[cfg(not(test))]
mod system {
    use gpui::Window;

    pub fn start_move(window: &Window) {
        window.start_window_move();
    }

    /// (On macOS, what System Settings says a double click does.)
    pub fn zoom(window: &Window) {
        if cfg!(target_os = "macos") {
            window.titlebar_double_click();
        } else {
            window.zoom_window();
        }
    }
}

#[cfg(test)]
mod system {
    use gpui::Window;
    use std::cell::RefCell;

    thread_local! {
        pub static ASKED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    pub fn start_move(_: &Window) {
        ASKED.with_borrow_mut(|a| a.push("move"));
    }

    pub fn zoom(_: &Window) {
        ASKED.with_borrow_mut(|a| a.push("zoom"));
    }
}

/// Minimize, maximize and close, where the system leaves them to the app.
fn window_buttons(on_close: Option<OnClose>, window: &Window, cx: &App) -> Vec<AnyElement> {
    let drawn_here = match window.window_decorations() {
        Decorations::Client { .. } => cfg!(target_os = "linux"),
        Decorations::Server => cfg!(windows),
    };
    if !drawn_here || window.is_fullscreen() {
        return Vec::new();
    }
    let t = cx.theme();
    let (hover, danger, text) = (t.foreground.opacity(0.09), t.danger, t.foreground);
    let can = window.window_controls();
    let button = |id: &'static str, icon, name: &'static str, area| {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .occlude()
            .window_control_area(area)
            .flex_none()
            .w(HEIGHT)
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(text)
            .hover(move |d| match area {
                WindowControlArea::Close => d.bg(danger).text_color(white()),
                _ => d.bg(hover),
            })
            .child(Icon::new(icon).size(px(14.)))
    };
    // (Windows presses them itself, by their areas.)
    let ours = cfg!(target_os = "linux");
    let mut row = Vec::new();
    if can.minimize {
        row.push(
            button(
                "window-min",
                IconName::Minus,
                "Minimize",
                WindowControlArea::Min,
            )
            .when(ours, |d| {
                d.on_click(|_, window, _| window.minimize_window())
            })
            .into_any_element(),
        );
    }
    if can.maximize {
        let (icon, name) = match window.is_maximized() {
            true => (IconName::Copy, "Restore"),
            false => (IconName::Square, "Maximize"),
        };
        row.push(
            button("window-max", icon, name, WindowControlArea::Max)
                .when(ours, |d| d.on_click(|_, window, _| window.zoom_window()))
                .into_any_element(),
        );
    }
    row.push(
        button(
            "window-close",
            IconName::X,
            "Close",
            WindowControlArea::Close,
        )
        .when(ours, |d| {
            d.on_click(move |_, window, cx| match &on_close {
                Some(f) => f(window, cx),
                None => window.remove_window(),
            })
        })
        .into_any_element(),
    );
    row
}

#[cfg(test)]
mod tests {
    use super::{TitleBar, system::ASKED};
    use crate::ui::testing::click;
    use gpui::prelude::*;
    use gpui::{
        Context, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
        TestAppContext, VisualTestContext, Window, div, point, px,
    };

    struct Page(usize);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let part = |name: &'static str| {
                div()
                    .id(name)
                    .debug_selector(move || name.into())
                    .size(px(20.))
            };
            div().size_full().child(
                div().debug_selector(|| "bar".into()).child(
                    TitleBar::new().child(part("words")).child(
                        part("button")
                            .occlude()
                            .on_click(cx.listener(|this, _, _, _| this.0 += 1)),
                    ),
                ),
            )
        }
    }

    fn asked() -> Vec<&'static str> {
        ASKED.take()
    }

    fn drag(from: Point<Pixels>, cx: &mut VisualTestContext) {
        let to = from + point(px(30.), px(5.));
        cx.simulate_mouse_move(from, None, Modifiers::none());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for at in [to, to + point(px(9.), px(0.))] {
            cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    }

    fn double_click(at: Point<Pixels>, cx: &mut VisualTestContext) {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: at,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(MouseUpEvent {
                position: at,
                click_count,
                ..Default::default()
            });
        }
    }

    #[gpui::test]
    fn the_bar_moves_and_zooms_the_window_its_buttons_do_not(cx: &mut TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page(0));
        cx.run_until_parked();
        let middle = cx.debug_bounds("bar").unwrap().center();
        let words = cx.debug_bounds("words").unwrap();
        let button = cx.debug_bounds("button").unwrap();
        assert_eq!(cx.debug_bounds("bar").unwrap().size.height, px(34.));
        if cfg!(target_os = "macos") {
            assert_eq!(words.left(), px(80.));
        }
        if cfg!(windows) {
            return;
        }
        // Bare, or by the title; once, however far it goes.
        for at in [middle, words.center()] {
            drag(at, cx);
            assert_eq!(asked(), ["move"]);
            double_click(at, cx);
            assert_eq!(asked(), ["zoom"]);
        }
        // Let go, it is no longer held.
        cx.simulate_mouse_move(middle, None, Modifiers::none());
        drag(button.center(), cx);
        double_click(button.center(), cx);
        click("button", cx);
        assert!(asked().is_empty());
        page.read_with(cx, |p, _| assert!(p.0 >= 2));
    }
}
