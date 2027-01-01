//! One shortcut drawn as a key cap: ⇧⌘O on a Mac, Ctrl+Shift+O elsewhere.

use gpui::prelude::*;
use gpui::{App, Hsla, Keystroke, Pixels, Window, div, px};

use super::look::look;

#[derive(IntoElement, Clone)]
pub struct KeyCap {
    keys: Keystroke,
    size: Pixels,
    color: Option<Hsla>,
}

impl KeyCap {
    pub fn new(keys: Keystroke) -> Self {
        Self {
            keys,
            size: px(11.),
            color: None,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// Label and edge in `color`, for a cap inside a sentence of that color.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

/// The shortcut as text, the way `mac` or the other platforms write it.
fn label(keys: &Keystroke, mac: bool) -> String {
    let m = &keys.modifiers;
    // Apple's order: control, option, shift, command.
    let held: Vec<&str> = [
        (m.function, "fn", "Fn"),
        (m.control, "⌃", "Ctrl"),
        (m.alt, "⌥", "Alt"),
        (m.shift, "⇧", "Shift"),
        (m.platform, "⌘", if cfg!(windows) { "Win" } else { "Super" }),
    ]
    .into_iter()
    .filter(|(on, ..)| *on)
    .map(|(_, on_mac, other)| if mac { on_mac } else { other })
    .collect();
    let (on_mac, other) = match keys.key.as_str() {
        "enter" => ("↩", "Enter"),
        "escape" => ("esc", "Esc"),
        "backspace" => ("⌫", "Backspace"),
        "delete" => ("⌦", "Del"),
        "tab" => ("⇥", "Tab"),
        "space" => ("Space", "Space"),
        "left" => ("←", "←"),
        "right" => ("→", "→"),
        "up" => ("↑", "↑"),
        "down" => ("↓", "↓"),
        "home" => ("↖", "Home"),
        "end" => ("↘", "End"),
        "pageup" => ("⇞", "PgUp"),
        "pagedown" => ("⇟", "PgDn"),
        _ => ("", ""),
    };
    let named = if mac { on_mac } else { other };
    let key = if named.is_empty() {
        keys.key.to_uppercase()
    } else {
        named.to_string()
    };
    if mac {
        held.concat() + &key
    } else {
        held.into_iter()
            .chain([key.as_str()])
            .collect::<Vec<_>>()
            .join("+")
    }
}

/// The shortcut as plain text, as a menu shows it.
pub(super) fn text(keys: &Keystroke) -> String {
    label(keys, cfg!(target_os = "macos"))
}

impl RenderOnce for KeyCap {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        div()
            .flex_none()
            .px(px(4.))
            .rounded(px(4.))
            .border_1()
            .border_color(self.color.map_or(c.border, |c| c.opacity(0.4)))
            .when(self.color.is_none(), |d| d.bg(c.surface))
            .text_color(self.color.unwrap_or(c.muted))
            // The system font has the modifier glyphs, whatever the UI font.
            .font_family(".SystemUIFont")
            .text_size(self.size)
            .line_height(self.size + px(5.))
            .whitespace_nowrap()
            .child(text(&self.keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_reads_its_own_way() {
        let keys = Keystroke::parse("ctrl-alt-shift-cmd-o").unwrap();
        assert_eq!(label(&keys, true), "⌃⌥⇧⌘O");
        let keys = Keystroke::parse("ctrl-shift-enter").unwrap();
        assert_eq!(label(&keys, true), "⌃⇧↩");
        assert_eq!(label(&keys, false), "Ctrl+Shift+Enter");
        let keys = Keystroke::parse("escape").unwrap();
        assert_eq!(label(&keys, true), "esc");
        assert_eq!(label(&keys, false), "Esc");
    }
}
