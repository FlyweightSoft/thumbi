//! Database theme: config birebir.
//!
//! Kaynak: `~/.config/zed/settings.json` + `~/.config/zed/themes/_default.json`
//! içindeki "Le Blackque orange" (dark, system modunda aktif tema).
//!
//! - UI font: Pravka 14, buffer/mono font: Pravka 13, weight 400
//!
//! - Arka plan #000000, border #222222, accent #4a90f0 (UI mavisi; tablo ikonuyla ayni)
//! - Syntax renkleri asagida birebir tema dosyasindan.
//!
//! Fontlar `assets/fonts/` altina gomulu (include_bytes ile yuklenir).

use gpui::*;

use crate::ui::theme::{ActiveTheme as _, Theme};

/// "Le Blackque orange" paleti — birebir hex degerler.
/// Referans palet: fazlasi Phase 6/7'de (syntax highlight) kullanilacak.
#[allow(dead_code)]
pub mod palette {
    pub const BACKGROUND: u32 = 0x000000;
    pub const TAB_BAR: u32 = 0x00000A;
    pub const TOOLBAR: u32 = 0x00000A;
    pub const ELEVATED: u32 = 0x111111;
    pub const BORDER: u32 = 0x222222;
    // Primary text brighter than secondary, so the hierarchy reads (the
    // terminal foreground #BFBFBF sat below the old #C8C8C8 hint).
    pub const FOREGROUND: u32 = 0xE0E0E0;
    pub const HINT: u32 = 0x8E8E93; // secondary text (macOS secondaryLabel)
    // UI accent: the table-icon blue (user choice 2026-09-23, was the old
    // orange #FF9040). Syntax `type` stays orange — it comes from the theme.
    pub const ACCENT: u32 = 0x4A90F0; // scrollbar thumb, caret, primary
    pub const ACCENT_DIM: u32 = 0x4A90F0; // alpha varyantlari temada islenir

    // Syntax (Le Blackque orange `syntax` tablosundan birebir)
    pub const SYNTAX_KEYWORD: u32 = 0x01B0FF;
    pub const SYNTAX_STRING: u32 = 0xABE682;
    pub const SYNTAX_NUMBER: u32 = 0xD77757;
    pub const SYNTAX_COMMENT: u32 = 0x637777;
    pub const SYNTAX_FUNCTION: u32 = 0x05DCDC;
    pub const SYNTAX_TYPE: u32 = 0xFF9040;
    pub const SYNTAX_BOOLEAN: u32 = 0xFF7878;
    pub const SYNTAX_OPERATOR: u32 = 0xFF7878;
    pub const SYNTAX_VARIABLE: u32 = 0xFFDC96;
    pub const SYNTAX_CONSTANT: u32 = 0x82AAFF;
    pub const SYNTAX_PUNCT_BRACKET: u32 = 0x169FFF;

    // Status / diagnostic
    pub const RED: u32 = 0xE50000; // bright red
    pub const GREEN: u32 = 0x00D900; // bright green
    pub const YELLOW: u32 = 0xE5E500; // bright yellow
    pub const BLUE: u32 = 0x0000FF; // bright blue

    // theme_overrides (settings.json) — search vurgusu
    pub const SEARCH_MATCH: u32 = 0xFF6A00;
    pub const SEARCH_ACTIVE_MATCH: u32 = 0xFFA500;
}

/// Pending-change hues on a dark theme: edited rows orange, rows / objects
/// marked for deletion red, newly added rows green. Unsaved until ⌘S.
/// Draw them with [`Change`], which has the light theme's shades too.
pub const EDITED: u32 = 0xFF9040;
pub const DELETED: u32 = 0xE5484D;
pub const ADDED: u32 = 0x3FB950;

/// Is the theme [`apply`] last made a light one? (For colors chosen
/// where there is no `cx`.)
static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The terminal's 16 colors under the theme [`apply`] last made.
static ANSI: std::sync::RwLock<Option<[u32; 16]>> = std::sync::RwLock::new(None);

/// The terminal's ANSI colors (normal then bright), in the theme's hues.
pub fn terminal_ansi() -> Option<[u32; 16]> {
    *ANSI.read().unwrap()
}

/// A color that names something (a connection's tag) as text on the
/// page: its hue kept, its lightness brought to where it reads on this
/// theme's background.
pub fn on_surface(color: u32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    if is_light() {
        c.l = c.l.min(0.40);
    } else {
        c.l = c.l.max(0.55);
    }
    c
}

pub fn is_light() -> bool {
    LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// A pending change, and the one place its colors come from: every grid,
/// the sidebar and the status bar tint the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Edited,
    Added,
    Deleted,
}

impl Change {
    /// The change's own color (text, icons): darker on a light theme, so
    /// it reads on white.
    pub fn color(self) -> Hsla {
        let (dark, light) = match self {
            Change::Edited => (EDITED, 0xC2570C),
            Change::Added => (ADDED, 0x1A7F37),
            Change::Deleted => (DELETED, 0xD1242F),
        };
        rgb(if is_light() { light } else { dark }).into()
    }

    /// A changed row's (or sidebar entry's) background; stronger when the
    /// row is also the selected one, so the change still shows.
    pub fn row(self, selected: bool) -> Hsla {
        let a = if self == Change::Deleted { 0.28 } else { 0.22 };
        self.color().opacity(if selected { a + 0.14 } else { a })
    }

    /// The changed cell itself, inside its tinted row.
    pub fn cell(self) -> Hsla {
        self.color().opacity(0.35)
    }
}

/// Default fonts. The live values come from
/// the user's settings: `settings::ui_font()` / `ui_text()` (sidebar rows,
/// tabs — one step below the UI size) and `settings::table_font()` /
/// `table_text()` (grid, structure, SQL editor). `text_xs` / `text_sm` are
/// rem-based, and the kit Root sets rem = the UI font size.
///
/// The interface and the data grid use the platform's own UI font (SF Pro
/// on macOS); the SQL editor and other code a monospace one.
pub const UI_FONT: &str = SYSTEM_FONT;
pub const TABLE_FONT: &str = SYSTEM_FONT;
pub const EDITOR_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else {
    EMBEDDED_FONT
};
/// The pickers' name for the platform UI font.
pub const SYSTEM_FONT: &str = "System";
/// The font shipped inside the app (the default before the system fonts).
pub const EMBEDDED_FONT: &str = "Pravka";

/// The family to draw a font setting with: "System" is GPUI's virtual
/// `.SystemUIFont`, anything else an installed (or embedded) family.
pub fn font_family(name: &str) -> SharedString {
    if name == SYSTEM_FONT {
        ".SystemUIFont".into()
    } else {
        name.to_string().into()
    }
}

/// Grid cells: digits of equal width, so numbers line up in a column.
pub fn tabular_numbers() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// Gomulu Pravka fontlarini text system'e yukler.
/// TTF'ler `assets/fonts/` altinda repoya gomulu.
pub fn load_embedded_fonts(cx: &mut App) -> anyhow::Result<()> {
    use std::borrow::Cow;
    let regular: Cow<'static, [u8]> =
        Cow::Borrowed(include_bytes!("../assets/fonts/Pravka-Regular.ttf").as_slice());
    let bold: Cow<'static, [u8]> =
        Cow::Borrowed(include_bytes!("../assets/fonts/Pravka-Bold.ttf").as_slice());
    let italic: Cow<'static, [u8]> =
        Cow::Borrowed(include_bytes!("../assets/fonts/Pravka-Italic.ttf").as_slice());
    let bold_italic: Cow<'static, [u8]> =
        Cow::Borrowed(include_bytes!("../assets/fonts/Pravka-BoldItalic.ttf").as_slice());
    let semibold: Cow<'static, [u8]> =
        Cow::Borrowed(include_bytes!("../assets/fonts/Pravka-Semibold.ttf").as_slice());
    cx.text_system()
        .add_fonts(vec![regular, bold, italic, bold_italic, semibold])?;
    Ok(())
}

/// Applies the theme + fonts from the user's settings (`settings.rs`).
/// Called at startup and whenever a setting changes.
///
/// Every theme is a palette in `themes.rs`; `ui::theme` makes the other
/// shades from it.
pub fn apply(cx: &mut App) {
    let prefs = crate::settings::get();
    let light = crate::settings::is_light(cx);
    let name = crate::settings::active_theme(cx);
    let pal = crate::themes::find(&name)
        .or_else(|| {
            (name == crate::omarchy::NAME)
                .then(crate::omarchy::palette)
                .flatten()
        })
        .or_else(|| {
            crate::themes::find(if light {
                crate::themes::DEFAULT_LIGHT
            } else {
                crate::themes::DEFAULT_DARK
            })
        })
        .expect("the default themes are built in");
    *ANSI.write().unwrap() = Some(crate::term::colors::ansi_of(pal));
    LIGHT.store(pal.light, std::sync::atomic::Ordering::Relaxed);

    let mut theme = Theme::of(pal);
    if !pal.kit_base {
        // Edges that would vanish on the surfaces they sit on are
        // lifted toward the text (buttons keep the palette's own shade).
        theme.input = rgb(crate::themes::visible_input(pal)).into();
        theme.border = rgb(crate::themes::visible_border(pal)).into();
    }
    theme.font_family = crate::settings::ui_font();
    theme.radius = RADIUS_MD;
    // Settings ▸ Appearance ▸ Accent Color. Omarchy themes bring their
    // own accent, which matches the rest of the desktop.
    if let Some(&(_, dark_c, light_c)) = crate::settings::ACCENTS
        .iter()
        .find(|(n, _, _)| *n == prefs.accent && *n != "Theme")
        .filter(|_| name != crate::omarchy::NAME)
    {
        set_accent(&mut theme, if light { light_c } else { dark_c });
    }
    // Selected grid row: the accent, unless it reads like a pending
    // change color (edited / deleted / added) — then plain blue.
    let sel = if crate::themes::clashes_with_changes(theme.accent) {
        Hsla::from(rgb(if light { 0x2F6FE0 } else { 0x4A90F0 }))
    } else {
        theme.accent
    };
    theme.table_active = sel.opacity(if light { 0.16 } else { 0.24 });
    // The selected cell's frame.
    theme.table_active_border = sel;

    crate::kit_theme::apply(pal, &theme, cx);
    cx.set_global(theme);
}

/// The accent the user chose, in place of the theme's.
fn set_accent(t: &mut Theme, raw: u32) {
    let c: Hsla = rgb(raw).into();
    // The main button wears the accent too, as a ticked checkbox
    // and the focus ring do: one colour says "this is the choice".
    // Its text is dark on a light accent, white on a deep one.
    let ch = |s: u32| ((raw >> s) & 0xFF) as f32;
    let lum = 0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0);
    let on: Hsla = rgb(if lum > 150. { 0x0B1220 } else { 0xFFFFFF }).into();
    t.accent = c;
    t.caret = c;
    t.ring = c;
    t.link = c;
    t.scrollbar_thumb = c;
    t.list_active_border = c;
    t.drag_border = c.opacity(0.65);
    t.drop_target = c.opacity(0.2);
    t.primary = c;
    t.primary_hover = c.opacity(0.9);
    t.primary_active = c.opacity(0.8);
    t.primary_foreground = on;
    t.button_primary = c;
    t.button_primary_hover = c.opacity(0.9);
    t.button_primary_active = c.opacity(0.8);
    t.button_primary_foreground = on;
}

/// Secondary text (captions, hints, metadata): 0.8125 rem — 11.4 px at the
/// default 14 px UI size. The kit's `text_xs` (0.75 rem, 10.5 px) reads too
/// small in the thin UI font.
pub trait TextCaption: Styled + Sized {
    fn text_caption(self) -> Self {
        self.text_size(rems(0.8125))
    }
}

impl<T: Styled> TextCaption for T {}

/// Corner radii: controls and chips, cards and rows, sheets and panels.
pub const RADIUS_SM: Pixels = px(4.);
pub const RADIUS_MD: Pixels = px(6.);
pub const RADIUS_LG: Pixels = px(10.);

/// The lighter dimming behind a sheet that leaves the page readable.
pub fn scrim(t: &crate::ui::theme::Theme) -> Hsla {
    gpui::black().opacity(if t.is_dark() { 0.45 } else { 0.2 })
}

/// A destructive context-menu item: red label, listed last.
pub fn danger_item(
    label: impl Into<gpui::SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> crate::ui::menu::PopupMenuItem {
    crate::ui::menu::PopupMenuItem::new(label)
        .danger()
        .on_click(on_click)
}

/// Background of the window chrome around the content: the sidebar shares
/// the tab bar's shade, so the grid and editor stand out as the page.
pub fn chrome(cx: &App) -> Hsla {
    cx.theme().tab_bar
}

/// The selected row of a list (sidebar objects, connections, pickers).
pub fn selection(t: &crate::ui::theme::Theme) -> Hsla {
    t.accent.opacity(0.18)
}

/// A table's "nothing here" state: one muted line, centered. Every grid-like
/// view says what is missing ("No indexes", "No triggers"…) the same way.
pub fn empty_state(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .text_sm()
                .font_family(crate::settings::table_font())
                .child(text.into()),
        )
        .into_any_element()
}

/// An empty area that explains itself: an icon, what is missing, and
/// (optionally) how to fill it. `hint` may carry `[cmd-i]` key caps.
pub fn empty_hero(
    icon: crate::ui::icon::IconName,
    title: impl Into<SharedString>,
    hint: &str,
    cx: &App,
) -> AnyElement {
    use gpui::prelude::FluentBuilder as _;
    let t = cx.theme();
    let (muted, fg) = (t.muted_foreground, t.foreground);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .font_family(crate::settings::ui_font())
        .child(crate::ui::icon_tile(icon, None, cx).mb_1())
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(title.into()),
        )
        .when(!hint.is_empty(), |this| {
            this.child(
                div()
                    .text_size(px(12.))
                    .text_color(muted)
                    .child(crate::kbd::rich_colored(hint, muted)),
            )
        })
        .into_any_element()
}

/// The button that reveals a written file in the platform's file manager.
pub const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Show in Explorer"
} else {
    "Show in Folder"
};

/// Font features for literal text such as CLI flags: the UI font's
/// ligatures would draw `--format` as `—format`.
pub fn no_ligatures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![
        ("calt".into(), 0),
        ("liga".into(), 0),
        ("dlig".into(), 0),
    ]))
}

/// Secondary windows (connection dialog, settings, export, backup, about).
/// On Linux they're parented to the main window, so tiling compositors
/// (Hyprland, Sway…) float them instead of tiling them beside it.
pub fn secondary_window_kind() -> gpui::WindowKind {
    if cfg!(target_os = "linux") {
        gpui::WindowKind::Floating
    } else {
        gpui::WindowKind::Normal
    }
}
