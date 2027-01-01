//! Using a component the way a person does, in a headless window.

use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, VisualTestContext};

/// Click the middle of what has this `debug_selector`.
pub fn click(target: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(target).expect("drawn").center();
    cx.simulate_click(at, Modifiers::none());
}

pub fn right_click(target: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(target).expect("drawn").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
}

/// A key down and up again: GPUI clicks the focused element on the way up.
pub fn press(key: &str, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}
