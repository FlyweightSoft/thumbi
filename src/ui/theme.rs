//! The colors and fonts everything is drawn with: `cx.theme()`. Made from a
//! palette (`themes.rs`); `crate::theme::apply` adds what the settings say.

use std::sync::LazyLock;

use gpui::{App, Global, Hsla, Pixels, SharedString, rgb, rgba};

use crate::themes::{DEFAULT_DARK, Pal, find};

macro_rules! theme {
    ($($color:ident)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Theme {
            pub light: bool,
            pub font_family: SharedString,
            pub radius: Pixels,
            $(pub $color: Hsla),*
        }

        impl Theme {
            /// The color of this name (see `Pal::extra`).
            fn named(&mut self, name: &str) -> Option<&mut Hsla> {
                // (`tokens.`: the kit has two of some.)
                match name.trim_start_matches("tokens.") {
                    $(stringify!($color) => Some(&mut self.$color),)*
                    _ => None,
                }
            }
        }
    };
}

theme! {
    accent
    background
    border
    button
    button_active
    button_foreground
    button_hover
    button_danger
    button_danger_active
    button_danger_foreground
    button_danger_hover
    button_primary
    button_primary_active
    button_primary_foreground
    button_primary_hover
    group_box
    caret
    danger
    danger_hover
    drag_border
    drop_target
    foreground
    input
    link
    list_active
    list_active_border
    muted
    muted_foreground
    popover
    popover_foreground
    primary
    primary_active
    primary_foreground
    primary_hover
    ring
    scrollbar_thumb
    selection
    tab
    tab_bar
    table
    table_active
    table_active_border
    table_even
    table_head
    table_hover
    table_row_border
    title_bar
    title_bar_border
    status_bar
    warning
    red
    green
    blue
    yellow
    magenta
    code_keyword
    code_function
    code_string
    code_number
    code_constant
    code_comment
    code_type
    code_property
    code_operator
    code_bracket
}

impl Global for Theme {}

impl Theme {
    /// A palette's theme: what it does not name is made from what it does.
    pub fn of(p: &Pal) -> Self {
        let c = |v: u32| Hsla::from(rgb(v));
        let (bg, surface, raised) = (c(p.bg), c(p.surface), c(p.elevated));
        let (fg, muted, input, border) = (c(p.fg), c(p.muted_fg), c(p.input), c(p.border));
        let (accent, on_accent, red) = (c(p.accent), c(p.accent_fg), c(p.red));
        // Under the pointer: a step toward the page. Pressed: darker.
        let hover = |v: u32| c(crate::themes::mix(v, p.bg, 0.1));
        let press = |v: Hsla| Hsla {
            l: v.l * if p.light { 0.9 } else { 0.8 },
            ..v
        };
        let mut theme = Self {
            light: p.light,
            font_family: crate::theme::font_family(crate::theme::UI_FONT),
            radius: crate::theme::RADIUS_MD,
            background: bg,
            foreground: fg,
            muted: raised,
            muted_foreground: muted,
            border,
            input,
            accent,
            primary: accent,
            primary_hover: hover(p.accent),
            primary_active: press(accent),
            primary_foreground: on_accent,
            button: if p.light { bg } else { input.opacity(0.3) },
            button_hover: input.opacity(0.5),
            button_active: input.opacity(0.7),
            button_foreground: fg,
            button_primary: accent,
            button_primary_hover: hover(p.accent),
            button_primary_active: press(accent),
            button_primary_foreground: on_accent,
            button_danger: red.opacity(0.2),
            button_danger_hover: red.opacity(0.3),
            button_danger_active: red.opacity(0.4),
            button_danger_foreground: red,
            danger: red,
            danger_hover: hover(p.red),
            popover: raised,
            popover_foreground: fg,
            group_box: surface,
            caret: accent,
            ring: accent,
            link: accent,
            selection: accent.opacity(0.3),
            scrollbar_thumb: accent.opacity(0.6),
            drag_border: accent.opacity(0.65),
            drop_target: accent.opacity(0.2),
            list_active: accent.opacity(0.2),
            list_active_border: accent,
            tab: surface,
            tab_bar: surface,
            table: bg,
            table_even: c(crate::themes::mix(
                p.bg,
                p.fg,
                if p.light { 0.035 } else { 0.03 },
            )),
            table_active: c(p.selection).opacity(0.2),
            table_active_border: accent,
            table_head: surface,
            table_hover: c(p.hover),
            table_row_border: rgba(crate::themes::grid_rule(p)).into(),
            title_bar: surface,
            title_bar_border: border,
            status_bar: surface,
            red,
            green: c(p.green),
            blue: c(p.blue),
            yellow: c(p.yellow),
            magenta: c(p.magenta),
            warning: c(p.yellow),
            code_keyword: c(p.keyword),
            code_function: c(p.function),
            code_string: c(p.string),
            code_number: c(p.number),
            code_constant: c(p.constant),
            code_comment: c(p.comment),
            code_type: c(p.type_),
            code_property: c(p.property),
            code_operator: c(p.operator),
            code_bracket: c(p.punct),
        };
        for (name, hex) in p.extra {
            if let Some((slot, color)) = theme.named(name).zip(parse(hex)) {
                *slot = color;
            }
        }
        theme
    }

    pub fn is_dark(&self) -> bool {
        !self.light
    }
}

/// `#rrggbb` or `#rrggbbaa`.
pub fn parse(hex: &str) -> Option<Hsla> {
    let digits = hex.trim().trim_start_matches('#');
    let v = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(rgb(v).into()),
        8 => Some(rgba(v).into()),
        _ => None,
    }
}

/// Until a theme is applied.
static FIRST: LazyLock<Theme> =
    LazyLock::new(|| Theme::of(find(DEFAULT_DARK).expect("the default theme is built in")));

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.try_global::<Theme>().unwrap_or(&FIRST)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{ActiveTheme as _, Theme};
    use gpui::{Context, Hsla, IntoElement, Render, TestAppContext, Window, div};

    /// Notes the page color it was last drawn with.
    struct Page(Rc<RefCell<Option<Hsla>>>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            *self.0.borrow_mut() = Some(cx.theme().background);
            div()
        }
    }

    #[gpui::test]
    fn another_theme_shows_in_an_open_window(cx: &mut TestAppContext) {
        let drawn = Rc::new(RefCell::new(None));
        let page = Page(drawn.clone());
        let (_, cx) = cx.add_window_view(|_, _| page);
        for name in ["Retro 82", "Thumbi Light"] {
            let theme = Theme::of(crate::themes::find(name).unwrap());
            let page = theme.background;
            // As `settings::update` does.
            cx.update(|_, cx| {
                cx.set_global(theme);
                cx.refresh_windows();
            });
            cx.run_until_parked();
            assert_eq!(*drawn.borrow(), Some(page), "{name}");
        }
    }
}
