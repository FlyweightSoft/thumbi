//! What Thumbi's own components draw with. While the kit is being replaced
//! this is the only file of theirs that touches it: when the theme and the
//! icons are ours too, only the bodies here change.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, Hsla, IntoElement as _,
    Pixels, SharedString, Subscription, Window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::InputEvent;
use gpui_kit::component::theme::ActiveTheme as _;

/// The theme's colors a component needs, by what they are for.
#[derive(Clone, Copy)]
pub struct Look {
    pub text: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    /// The edge of something you can fill in: a little stronger than `border`.
    pub field_border: Hsla,
    pub surface: Hsla,
    /// What floats over the page: tooltips, menus.
    pub raised: Hsla,
    pub raised_text: Hsla,
    /// "This is the choice": a ticked box, a switch that is on.
    pub accent: Hsla,
    pub on_accent: Hsla,
    /// Around what the keyboard is on.
    pub ring: Hsla,
    pub radius: Pixels,

    pub button: Hsla,
    pub button_hover: Hsla,
    pub button_press: Hsla,
    pub button_text: Hsla,
    /// The main action.
    pub main: Hsla,
    pub main_hover: Hsla,
    pub main_press: Hsla,
    pub on_main: Hsla,
    pub danger: Hsla,
    pub danger_hover: Hsla,
    pub danger_press: Hsla,
    pub on_danger: Hsla,
    /// Words, not a surface: a menu's Delete.
    pub danger_text: Hsla,
}

pub fn look(cx: &App) -> Look {
    let t = cx.theme();
    Look {
        text: t.foreground,
        muted: t.muted_foreground,
        border: t.border,
        field_border: t.input,
        surface: t.background,
        raised: t.popover,
        raised_text: t.popover_foreground,
        accent: t.primary,
        on_accent: t.primary_foreground,
        ring: t.ring,
        radius: t.radius,
        button: t.button,
        button_hover: t.button_hover,
        button_press: t.button_active,
        button_text: t.button_foreground,
        main: t.button_primary,
        main_hover: t.button_primary_hover,
        main_press: t.button_primary_active,
        on_main: t.button_primary_foreground,
        danger: t.button_danger,
        danger_hover: t.button_danger_hover,
        danger_press: t.button_danger_active,
        on_danger: t.button_danger_foreground,
        danger_text: t.red,
    }
}

pub fn check_icon() -> SharedString {
    IconName::Check.path()
}

pub fn loader_icon() -> SharedString {
    IconName::LoaderCircle.path()
}

pub fn caret_icon() -> SharedString {
    IconName::ChevronDown.path()
}

pub fn submenu_icon() -> SharedString {
    IconName::ChevronRight.path()
}

pub fn ui_font(cx: &App) -> SharedString {
    cx.theme().font_family.clone()
}

// A box to type in: the kit's until ours exists.
pub use gpui_kit::component::input::InputState as TextState;

pub fn text_state(hint: &'static str, window: &mut Window, cx: &mut App) -> Entity<TextState> {
    cx.new(|cx| TextState::new(window, cx).placeholder(hint))
}

pub fn text_of(state: &Entity<TextState>, cx: &App) -> SharedString {
    state.read(cx).value()
}

pub fn set_text(state: &Entity<TextState>, text: &'static str, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| s.set_value(text, window, cx));
}

pub fn focus_text(state: &Entity<TextState>, window: &mut Window, cx: &mut App) {
    state.read(cx).focus_handle(cx).focus(window, cx);
}

/// `f` after each change to its text.
pub fn on_typed<T: 'static>(
    state: &Entity<TextState>,
    cx: &mut Context<T>,
    f: fn(&mut T, &mut Context<T>),
) -> Subscription {
    cx.subscribe(state, move |this, _, ev: &InputEvent, cx| {
        if let InputEvent::Change = ev {
            f(this, cx);
        }
    })
}

pub fn search_box(state: &Entity<TextState>, cx: &App) -> AnyElement {
    super::search_input_dense(state, cx).into_any_element()
}
