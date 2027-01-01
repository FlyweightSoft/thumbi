//! The button. What it means picks its look: [`Button::primary`] for the
//! main action, [`Button::outline`] for the ones beside it, [`Button::ghost`]
//! in bars and rows, [`Button::danger`] for what cannot be undone.
//!
//! A click leaves the focus where it was, in the text being edited. Tab
//! reaches a button too, and Space or Enter then presses it.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, Interactivity, MouseButton, Rems,
    Role, SharedString, Stateful, StyleRefinement, Window, div, px, rems, svg, transparent_black,
};

use super::look::{Look, caret_icon, look};
use super::menu::{self, Fill, OnClick, PopupMenu};
use super::place::Placed;
use super::spinner::Spinner;
use super::tooltip::Tooltip;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Primary,
    Outline,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, PartialEq)]
enum Size {
    XSmall,
    Small,
    Medium,
}

impl Size {
    /// In rems, so it follows the Interface Size setting. Medium is the
    /// height of a text box.
    fn height(self) -> Rems {
        rems(match self {
            Size::XSmall => 1.25,
            Size::Small => 1.5,
            Size::Medium => 2.,
        })
    }

    fn padding(self) -> Rems {
        rems(match self {
            Size::XSmall => 0.375,
            Size::Small => 0.5,
            Size::Medium => 0.75,
        })
    }
}

/// A button's colors: at rest, under the pointer, pressed.
struct Paint {
    text: Hsla,
    edge: Hsla,
    rest: Hsla,
    hover: Hsla,
    press: Hsla,
}

fn paint(kind: Kind, selected: bool, c: &Look) -> Paint {
    let none = transparent_black();
    // (A wash of the text color reads on any surface, light or dark.)
    let wash = |a: f32| c.text.opacity(a);
    let mut p = match kind {
        Kind::Plain => Paint {
            text: c.button_text,
            edge: c.field_border,
            rest: c.button,
            hover: c.button_hover,
            press: c.button_press,
        },
        Kind::Outline => Paint {
            text: c.text,
            edge: c.field_border,
            rest: none,
            hover: wash(0.06),
            press: wash(0.12),
        },
        Kind::Ghost => Paint {
            text: c.text,
            edge: none,
            rest: none,
            hover: wash(0.08),
            press: wash(0.14),
        },
        Kind::Primary => Paint {
            text: c.on_main,
            edge: none,
            rest: c.main,
            hover: c.main_hover,
            press: c.main_press,
        },
        Kind::Danger => Paint {
            text: c.on_danger,
            edge: none,
            rest: c.danger,
            hover: c.danger_hover,
            press: c.danger_press,
        },
    };
    if selected {
        match kind {
            Kind::Primary | Kind::Danger => p.rest = p.press,
            _ => {
                p.rest = wash(0.12);
                p.hover = wash(0.16);
                p.press = wash(0.2);
            }
        }
    }
    p
}

#[derive(IntoElement)]
pub struct Button {
    base: Stateful<Div>,
    /// What the caller styles; it wins over the button's own style.
    style: StyleRefinement,
    kind: Kind,
    size: Size,
    icon: Option<AnyElement>,
    label: Option<SharedString>,
    children: Vec<AnyElement>,
    caret: bool,
    selected: bool,
    disabled: bool,
    loading: bool,
    tooltip: Option<SharedString>,
    on_click: Option<OnClick>,
    menu: Option<Fill>,
    /// What opened from it.
    panel: Option<Placed>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id),
            style: StyleRefinement::default(),
            kind: Kind::Plain,
            size: Size::Medium,
            icon: None,
            label: None,
            children: Vec::new(),
            caret: false,
            selected: false,
            disabled: false,
            loading: false,
            tooltip: None,
            on_click: None,
            menu: None,
            panel: None,
        }
    }

    pub fn primary(mut self) -> Self {
        self.kind = Kind::Primary;
        self
    }

    pub fn outline(mut self) -> Self {
        self.kind = Kind::Outline;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.kind = Kind::Ghost;
        self
    }

    pub fn danger(mut self) -> Self {
        self.kind = Kind::Danger;
        self
    }

    pub fn medium(mut self) -> Self {
        self.size = Size::Medium;
        self
    }

    pub fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.size = Size::XSmall;
        self
    }

    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The small arrow that says a list opens under it.
    pub fn dropdown_caret(mut self, caret: bool) -> Self {
        self.caret = caret;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What it started is still running: a spinner takes the icon's place
    /// and it cannot be pressed again.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Shown when the pointer rests on it, also when it is disabled: that
    /// is where it says why.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    /// A click opens a menu under it, filled by `fill` at that moment.
    pub fn dropdown_menu(
        mut self,
        fill: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(fill));
        self
    }

    pub(super) fn panel(mut self, panel: Option<Placed>) -> Self {
        self.panel = panel;
        self
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Button {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(fill) = self.menu.take() {
            let id = self.base.interactivity().element_id.clone();
            let (open, panel) = menu::opener(id, fill, window, cx);
            self.selected |= panel.is_some();
            self.panel = panel;
            self.on_click = Some(open);
        }
        let c = look(cx);
        let p = paint(self.kind, self.selected, &c);
        let enabled = !self.disabled && !self.loading;
        let height = self.size.height();
        // Only an icon: a square.
        let bare = self.label.is_none() && self.children.is_empty() && !self.caret;
        // What a screen reader says: an icon has only its tooltip.
        let name = self.label.clone().or_else(|| self.tooltip.clone());
        let icon = match self.loading {
            true => Some(Spinner::new().small().into_any_element()),
            false => self.icon,
        };
        let mut button = self
            .base
            .role(Role::Button)
            .when_some(name, |d, name| d.aria_label(name))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .h(height)
            .min_w(height)
            .when(!bare, |d| d.px(self.size.padding()))
            .rounded(c.radius)
            .border_1()
            .border_color(p.edge)
            .bg(p.rest)
            .text_color(p.text)
            .map(|d| match self.size {
                Size::XSmall => d.text_xs(),
                _ => d.text_sm(),
            })
            .whitespace_nowrap()
            .children(icon)
            .children(
                self.label
                    .map(|label| div().min_w_0().truncate().child(label)),
            )
            .children(self.children)
            .when(self.caret, |d| {
                d.child(
                    svg()
                        .path(caret_icon())
                        .flex_none()
                        .size(px(12.))
                        .text_color(p.text.opacity(0.6)),
                )
            })
            .when(self.disabled, |d| d.opacity(0.5))
            .when(enabled, |d| {
                d.hover(|s| s.bg(p.hover)).active(|s| s.bg(p.press))
            })
            .when_some(self.tooltip.filter(|_| self.panel.is_none()), |d, tip| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .when_some(self.on_click.filter(|_| enabled), |d, f| {
                d.focusable()
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(c.ring))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |ev, window, cx| f(ev, window, cx))
            })
            .children(self.panel);
        button.style().refine(&self.style);
        button
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::{click, press};
    use gpui::{TestAppContext, VisualTestContext};

    struct Page {
        make: fn(Button) -> Button,
        clicks: usize,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let button = (self.make)(Button::new("b").label("Save"));
            div().size_full().child(
                div()
                    .absolute()
                    .debug_selector(|| "target".into())
                    .child(button.on_click(cx.listener(|this, _, _, _| this.clicks += 1))),
            )
        }
    }

    fn page(
        make: fn(Button) -> Button,
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Page>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(move |_, _| Page { make, clicks: 0 })
    }

    #[gpui::test]
    fn mouse_space_and_enter_press_it(cx: &mut TestAppContext) {
        let (page, cx) = page(|b| b, cx);
        click("target", cx);
        page.read_with(cx, |p, _| assert_eq!(p.clicks, 1));
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        press("space", cx);
        press("enter", cx);
        page.read_with(cx, |p, _| assert_eq!(p.clicks, 3));
    }

    #[gpui::test]
    fn a_click_leaves_the_focus_alone(cx: &mut TestAppContext) {
        let (_, cx) = page(|b| b, cx);
        click("target", cx);
        cx.update(|window, cx| assert!(window.focused(cx).is_none()));
    }

    #[gpui::test]
    fn disabled_it_cannot_be_pressed(cx: &mut TestAppContext) {
        let (page, cx) = page(|b| b.disabled(true), cx);
        click("target", cx);
        cx.update(|window, cx| window.focus_next(cx));
        press("enter", cx);
        page.read_with(cx, |p, _| assert_eq!(p.clicks, 0));
    }

    #[gpui::test]
    fn loading_it_cannot_be_pressed_again(cx: &mut TestAppContext) {
        let (page, cx) = page(|b| b.loading(true), cx);
        click("target", cx);
        page.read_with(cx, |p, _| assert_eq!(p.clicks, 0));
    }

    #[gpui::test]
    fn the_callers_style_wins(cx: &mut TestAppContext) {
        let (_, cx) = page(|b| b.w(px(200.)).h(px(50.)), cx);
        let size = cx.debug_bounds("target").expect("drawn").size;
        assert_eq!(size, gpui::size(px(200.), px(50.)));
    }
}
