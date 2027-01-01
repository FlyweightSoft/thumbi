//! What Thumbi's own components draw with. While the kit is being replaced
//! this is the only file of theirs that touches it: when the theme and the
//! icons are ours too, only the bodies here change.

use gpui::{App, Hsla, Pixels, SharedString};
use gpui_kit::assets::IconName;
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
    /// Behind selected text.
    pub selection: Hsla,
    pub caret: Hsla,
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
        selection: t.selection,
        caret: t.caret,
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

/// `hidden`: the button that shows it, else the one that hides it.
pub fn eye_icon(hidden: bool) -> SharedString {
    match hidden {
        true => IconName::Eye.path(),
        false => IconName::EyeOff.path(),
    }
}

pub fn clear_icon() -> SharedString {
    IconName::CircleX.path()
}

// What the Edit menu sends: the kit's while the SQL editor is, as that
// listens to them as well.
pub use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
