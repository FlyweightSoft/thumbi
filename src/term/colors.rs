//! Terminal colors: the 16 ANSI colors per appearance, the 256-color cube,
//! and the theme's own foreground / background.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui_kit::{Hsla, Rgba, rgb};

/// Normal then bright: black, red, green, yellow, blue, magenta, cyan, white.
const DARK: [u32; 16] = [
    0x1D1F21, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xC8CCD4, 0x5C6370,
    0xF07C85, 0xA8D389, 0xF0D08B, 0x71BFFF, 0xD688ED, 0x66C6D2, 0xFFFFFF,
];
const LIGHT: [u32; 16] = [
    0x1D1F21, 0xC4352B, 0x3E8E2F, 0xA67A00, 0x2260C8, 0xA02BB0, 0x1B8A99, 0xA0A4AB, 0x6B7078,
    0xD9453A, 0x4B9E3A, 0xB88A0A, 0x3070D8, 0xB03BC0, 0x2B9AA9, 0x30343A,
];

/// The 16 ANSI colors in a theme's own hues: its status colors, with
/// black, white and the bright half made from its text and background. A
/// color too close to the background to read falls back to the stock one.
pub fn ansi_of(p: &crate::themes::Pal) -> [u32; 16] {
    use crate::themes::mix;
    let stock = if p.light { LIGHT } else { DARK };
    let (black, white, bright_black, bright_white) = if p.light {
        (
            p.fg,
            mix(p.bg, p.fg, 0.4),
            mix(p.bg, p.fg, 0.55),
            mix(p.bg, p.fg, 0.85),
        )
    } else {
        (
            mix(p.bg, p.fg, 0.12),
            mix(p.fg, p.bg, 0.15),
            mix(p.bg, p.fg, 0.45),
            0xFFFFFF,
        )
    };
    let hues = [p.red, p.green, p.yellow, p.blue, p.magenta, p.cyan];
    let mut out = [0; 16];
    out[0] = black;
    out[7] = white;
    out[8] = bright_black;
    out[15] = bright_white;
    for (i, c) in hues.into_iter().enumerate() {
        out[1 + i] = c;
        out[9 + i] = mix(c, 0xFFFFFF, 0.15);
    }
    let lum = |c: u32| {
        let ch = |s: u32| ((c >> s) & 0xFF) as f32;
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    };
    for (i, c) in out.iter_mut().enumerate() {
        // Black on a dark page (white on a light one) is meant to recede.
        let recedes = i == 0 && !p.light;
        if !recedes && (lum(*c) - lum(p.bg)).abs() < 40. {
            *c = stock[i];
        }
    }
    out
}

/// What a cell's colors resolve against.
#[derive(Clone, Copy)]
pub struct Palette {
    /// The theme's ANSI colors (see [`ansi_of`]); the stock ones if none.
    pub ansi: Option<[u32; 16]>,
    pub dark: bool,
    pub foreground: Hsla,
    pub background: Hsla,
}

fn of_rgb(c: Rgb) -> Hsla {
    Rgba {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: 1.,
    }
    .into()
}

impl Palette {
    fn ansi(&self, i: usize) -> Hsla {
        let stock = if self.dark { DARK } else { LIGHT };
        rgb(self.ansi.unwrap_or(stock)[i]).into()
    }

    /// Color `i` of the 256: the 16 ANSI colors, a 6×6×6 cube, 24 greys.
    fn indexed(&self, i: u8) -> Hsla {
        match i {
            0..=15 => self.ansi(usize::from(i)),
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                of_rgb(Rgb {
                    r: level(i / 36),
                    g: level(i / 6 % 6),
                    b: level(i % 6),
                })
            }
            _ => {
                let v = 8 + 10 * (i - 232);
                of_rgb(Rgb { r: v, g: v, b: v })
            }
        }
    }

    /// A cell color; `set` holds the colors a program redefined (OSC 4 / 10 / 11).
    pub fn resolve(&self, color: Color, set: &Colors) -> Hsla {
        match color {
            Color::Spec(c) => of_rgb(c),
            Color::Indexed(i) => set[usize::from(i)]
                .map(of_rgb)
                .unwrap_or_else(|| self.indexed(i)),
            Color::Named(n) => {
                if let Some(c) = set[n] {
                    return of_rgb(c);
                }
                let i = n as usize;
                match n {
                    _ if i < 16 => self.ansi(i),
                    NamedColor::Background => self.background,
                    NamedColor::DimForeground => self.foreground.opacity(0.66),
                    NamedColor::DimBlack
                    | NamedColor::DimRed
                    | NamedColor::DimGreen
                    | NamedColor::DimYellow
                    | NamedColor::DimBlue
                    | NamedColor::DimMagenta
                    | NamedColor::DimCyan
                    | NamedColor::DimWhite => {
                        self.ansi(i - NamedColor::DimBlack as usize).opacity(0.66)
                    }
                    _ => self.foreground,
                }
            }
        }
    }

    /// The color a program asked about (OSC 10 / 11 / 4 queries), as bytes.
    pub fn report(&self, index: usize, set: &Colors) -> Rgb {
        let color = set[index].map(of_rgb).unwrap_or_else(|| match index {
            0..=255 => self.indexed(index as u8),
            i if i == NamedColor::Background as usize => self.background,
            _ => self.foreground,
        });
        let c: Rgba = color.into();
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        Rgb {
            r: byte(c.r),
            g: byte(c.g),
            b: byte(c.b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every theme's terminal colors read on its background (ANSI black
    /// on a dark page is the one meant to recede).
    #[test]
    fn theme_ansi_colors_read_on_the_background() {
        let lum = |c: u32| {
            let ch = |s: u32| ((c >> s) & 0xFF) as f32;
            0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
        };
        for p in crate::themes::PALETTES {
            let ansi = ansi_of(p);
            assert_eq!(ansi[1], p.red, "{}", p.name);
            for (i, c) in ansi.iter().enumerate().skip(if p.light { 0 } else { 1 }) {
                // A stock fallback may itself sit near an unusual page.
                let stock = if p.light { LIGHT[i] } else { DARK[i] };
                assert!(
                    (lum(*c) - lum(p.bg)).abs() >= 40. || *c == stock,
                    "{} color {i}",
                    p.name
                );
            }
        }
    }
}
