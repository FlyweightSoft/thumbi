//! Key presses as the bytes a terminal sends.

use alacritty_terminal::term::TermMode;
use gpui_kit::Keystroke;

/// The bytes for `ks`, or `None` when the key isn't the shell's (⌘ shortcuts,
/// bare modifiers).
pub fn bytes(ks: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = ks.modifiers;
    if m.platform {
        return None;
    }
    let esc = |s: &str| Some(format!("\x1b{s}").into_bytes());
    // xterm's modifier number: 1 + shift 1 + alt 2 + ctrl 4.
    let modifier = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // Arrows, Home and End: `ESC [ A`, `ESC O A` in application mode,
    // `ESC [ 1 ; m A` with modifiers.
    let cursor = |letter: char| {
        if modifier > 1 {
            esc(&format!("[1;{modifier}{letter}"))
        } else if app_cursor {
            esc(&format!("O{letter}"))
        } else {
            esc(&format!("[{letter}"))
        }
    };
    // `ESC [ n ~`, `ESC [ n ; m ~` with modifiers.
    let tilde = |n: u8| {
        if modifier > 1 {
            esc(&format!("[{n};{modifier}~"))
        } else {
            esc(&format!("[{n}~"))
        }
    };
    let key = ks.key.as_str();
    match key {
        "enter" => {
            return Some(if m.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            });
        }
        "tab" => {
            return if m.shift {
                esc("[Z")
            } else {
                Some(b"\t".to_vec())
            };
        }
        "escape" => return Some(b"\x1b".to_vec()),
        "backspace" => {
            return Some(if m.alt {
                b"\x1b\x7f".to_vec()
            } else if m.control {
                b"\x08".to_vec()
            } else {
                b"\x7f".to_vec()
            });
        }
        // ⌥← / ⌥→ move by word, as macOS terminals do.
        "left" if m.alt && !m.control && !m.shift => return esc("b"),
        "right" if m.alt && !m.control && !m.shift => return esc("f"),
        "up" => return cursor('A'),
        "down" => return cursor('B'),
        "right" => return cursor('C'),
        "left" => return cursor('D'),
        "home" => return cursor('H'),
        "end" => return cursor('F'),
        "insert" => return tilde(2),
        "delete" => return tilde(3),
        "pageup" => return tilde(5),
        "pagedown" => return tilde(6),
        "f1" => return esc("OP"),
        "f2" => return esc("OQ"),
        "f3" => return esc("OR"),
        "f4" => return esc("OS"),
        "f5" => return tilde(15),
        "f6" => return tilde(17),
        "f7" => return tilde(18),
        "f8" => return tilde(19),
        "f9" => return tilde(20),
        "f10" => return tilde(21),
        "f11" => return tilde(23),
        "f12" => return tilde(24),
        _ => {}
    }
    if m.control {
        let byte = match key {
            "space" | "@" | "2" => 0x00,
            "[" | "3" => 0x1b,
            "\\" | "4" => 0x1c,
            "]" | "5" => 0x1d,
            "^" | "6" => 0x1e,
            "_" | "-" | "7" | "/" => 0x1f,
            "?" | "8" => 0x7f,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => {
                k.as_bytes()[0].to_ascii_lowercase() & 0x1f
            }
            _ => return None,
        };
        return Some(if m.alt { vec![0x1b, byte] } else { vec![byte] });
    }
    if key == "space" {
        return Some(b" ".to_vec());
    }
    // What the key types (⌥ and dead keys included).
    if let Some(typed) = ks.key_char.as_deref().filter(|t| !t.is_empty()) {
        return Some(typed.as_bytes().to_vec());
    }
    // A plain character key without typed text.
    (key.chars().count() == 1).then(|| key.as_bytes().to_vec())
}

/// Whether the key types text that the window's text input should deliver
/// (`replace_text_in_range`) instead of `bytes`. The platform turns such a
/// key into text itself: through the input method on macOS (dead keys,
/// IMEs, and text another program types, whose key code is no real key),
/// as a character message on Windows (always sent, so handling the key here
/// too would type it twice), and from the key's text on Linux. The rules
/// follow what each platform hands to the text input.
pub fn types_text(ks: &Keystroke, prefer_character_input: bool) -> bool {
    let m = ks.modifiers;
    let printable = ks
        .key_char
        .as_deref()
        .is_some_and(|t| !t.is_empty() && !t.chars().any(char::is_control));
    if !printable || m.platform || m.function {
        return false;
    }
    if !m.control && !m.alt {
        return true;
    }
    // ⌥ types a character on macOS (å, or the start of é).
    if cfg!(target_os = "macos") && m.alt && !m.control {
        return true;
    }
    // AltGr (reported as Ctrl+Alt) and dead keys on Windows.
    cfg!(windows) && prefer_character_input
}

/// Pasted text as the shell expects it.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // The end marker inside the text would end the paste early.
        let text = text.replace("\x1b[201~", "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{bytes, paste, types_text};
    use alacritty_terminal::term::TermMode;
    use gpui_kit::Keystroke;

    fn press(s: &str) -> Option<Vec<u8>> {
        bytes(&Keystroke::parse(s).unwrap(), TermMode::NONE)
    }

    #[test]
    fn keys_become_terminal_bytes() {
        assert_eq!(press("enter").unwrap(), b"\r");
        assert_eq!(press("ctrl-c").unwrap(), [0x03]);
        assert_eq!(press("ctrl-[").unwrap(), [0x1b]);
        assert_eq!(press("backspace").unwrap(), [0x7f]);
        assert_eq!(press("shift-tab").unwrap(), b"\x1b[Z");
        assert_eq!(press("up").unwrap(), b"\x1b[A");
        assert_eq!(press("ctrl-right").unwrap(), b"\x1b[1;5C");
        assert_eq!(press("alt-left").unwrap(), b"\x1bb");
        assert_eq!(press("pageup").unwrap(), b"\x1b[5~");
        assert_eq!(press("f5").unwrap(), b"\x1b[15~");
        assert_eq!(press("a").unwrap(), b"a");
        // ⌘ shortcuts are the app's.
        assert_eq!(press("cmd-c"), None);
    }

    #[test]
    fn printable_keys_are_left_to_the_text_input() {
        // A key as the platform reports it: what it is and what it types.
        let ks = |s: &str, typed: Option<&str>| {
            let mut ks = Keystroke::parse(s).unwrap();
            ks.key_char = typed.map(str::to_string);
            ks
        };
        assert!(types_text(&ks("a", Some("a")), false));
        assert!(types_text(&ks("shift-a", Some("A")), false));
        assert!(types_text(&ks("space", Some(" ")), false));
        assert!(types_text(&ks("u", Some("ு")), false));
        // Control keys and shortcuts stay the terminal's.
        assert!(!types_text(&ks("ctrl-c", None), false));
        assert!(!types_text(&ks("ctrl-c", Some("c")), false));
        assert!(!types_text(&ks("cmd-v", Some("v")), false));
        assert!(!types_text(&ks("enter", Some("\n")), false));
        assert!(!types_text(&ks("tab", Some("\t")), false));
        assert!(!types_text(&ks("backspace", None), false));
        assert!(!types_text(&ks("up", None), false));
    }

    #[test]
    fn arrows_follow_application_cursor_mode() {
        let up = Keystroke::parse("up").unwrap();
        assert_eq!(bytes(&up, TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
    }

    #[test]
    fn paste_is_bracketed_when_the_shell_asks() {
        assert_eq!(paste("a\nb", TermMode::NONE), b"a\rb");
        assert_eq!(
            paste("a\nb", TermMode::BRACKETED_PASTE),
            b"\x1b[200~a\nb\x1b[201~"
        );
    }
}
