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

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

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
/// Every theme is a palette in `themes.rs`: a kit `ThemeConfig` is built
/// from it (the kit derives the remaining shades), then the colors the
/// palette names itself are set (`Pal::extra`).
pub fn apply(cx: &mut App) {
    use gpui_kit::component::theme::{ThemeConfig, ThemeRegistry};
    use std::rc::Rc;

    let prefs = crate::settings::get();
    let light = crate::settings::is_light(cx);
    let name = crate::settings::active_theme(cx);
    // Light mode always has a palette (Database Light is the default one).
    let pal = crate::themes::find(&name)
        .or_else(|| {
            (name == crate::omarchy::NAME)
                .then(crate::omarchy::palette)
                .flatten()
        })
        .or_else(|| {
            light
                .then(|| crate::themes::find(crate::themes::DEFAULT_LIGHT))
                .flatten()
        });
    let made = pal
        .filter(|p| !p.kit_base)
        .map(|p| serde_json::from_value::<ThemeConfig>(crate::themes::config_json(p)));
    let config: Rc<ThemeConfig> = match made {
        Some(Ok(c)) => Rc::new(c),
        Some(Err(e)) => {
            log::warn!("theme {name} failed to parse: {e}");
            ThemeRegistry::global(cx).default_dark_theme().clone()
        }
        None => ThemeRegistry::global(cx).default_dark_theme().clone(),
    };
    *ANSI.write().unwrap() = pal.map(crate::term::colors::ansi_of);
    LIGHT.store(
        pal.is_some_and(|p| p.light),
        std::sync::atomic::Ordering::Relaxed,
    );
    let mode = if pal.is_some_and(|p| p.light) {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    if !cx.has_global::<Theme>() {
        Theme::change(ThemeMode::Dark, None, cx);
    }
    {
        let theme = Theme::global_mut(cx);
        if mode.is_dark() {
            theme.dark_theme = config;
        } else {
            theme.light_theme = config;
        }
    }
    Theme::change(mode, None, cx);
    {
        let theme = Theme::global_mut(cx);
        if let Some(p) = pal {
            set_colors(theme, p.extra);
        }
        if let Some(p) = pal.filter(|p| !p.kit_base) {
            // Edges that would vanish on the surfaces they sit on are
            // lifted toward the text (buttons keep the palette's own shade).
            theme.colors.input = rgb(crate::themes::visible_input(p)).into();
            theme.colors.border = rgb(crate::themes::visible_border(p)).into();
        }
        // A theme may bring the editor's whole highlight theme.
        if let Some(raw) = pal.and_then(|p| p.highlight) {
            match serde_json::from_str::<gpui_kit::component::highlighter::HighlightTheme>(raw) {
                Ok(h) => theme.highlight_theme = std::sync::Arc::new(h),
                Err(e) => log::warn!("theme {name}: highlight failed to parse: {e}"),
            }
        }
        theme.font_family = crate::settings::ui_font();
        theme.font_size = px(prefs.ui_font_size);
        theme.mono_font_family = crate::settings::editor_font();
        theme.mono_font_size = px(prefs.editor_font_size);
        theme.radius = RADIUS_MD;
        theme.radius_lg = RADIUS_LG;
        // Sidebars (Settings) share the window background.
        let bg = theme.colors.background;
        theme.colors.sidebar = bg;
        theme.tokens.sidebar = bg.into();
        theme.tokens.background = bg.into();
        // Toasts bottom-right, clear of the status bar.
        theme.notification.placement = gpui_kit::Anchor::BottomRight;
        theme.notification.margins.bottom = px(40.);
        theme.notification.margins.right = px(12.);
        // Settings ▸ Appearance ▸ Accent Color. Omarchy themes bring their
        // own accent, which matches the rest of the desktop.
        if let Some(&(_, dark_c, light_c)) = crate::settings::ACCENTS
            .iter()
            .find(|(n, _, _)| *n == prefs.accent && *n != "Theme")
            .filter(|_| name != crate::omarchy::NAME)
        {
            let c: Hsla = rgb(if light { light_c } else { dark_c }).into();
            let colors = &mut theme.colors;
            colors.accent = c;
            colors.primary = c;
            colors.primary_hover = c.opacity(0.9);
            colors.primary_active = c.opacity(0.8);
            colors.caret = c;
            colors.ring = c;
            colors.link = c;
            colors.scrollbar_thumb = c;
            colors.list_active_border = c;
            colors.table_active_border = c;
            colors.drag_border = c.opacity(0.65);
            colors.drop_target = c.opacity(0.2);
            // The main button wears the accent too, as a ticked checkbox
            // and the focus ring do: one colour says "this is the choice".
            // Its text is dark on a light accent, white on a deep one.
            let raw = if light { light_c } else { dark_c };
            let ch = |s: u32| ((raw >> s) & 0xFF) as f32;
            let lum = 0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0);
            let on: Hsla = rgb(if lum > 150. { 0x0B1220 } else { 0xFFFFFF }).into();
            colors.primary_foreground = on;
            colors.button_primary = c;
            colors.button_primary_hover = c.opacity(0.9);
            colors.button_primary_active = c.opacity(0.8);
            colors.button_primary_foreground = on;
            theme.tokens.button_primary = c.into();
            theme.tokens.button_primary_hover = c.opacity(0.9).into();
            theme.tokens.button_primary_active = c.opacity(0.8).into();
        }
        // Selected grid row: the accent, unless it reads like a pending
        // change color (edited / deleted / added) — then plain blue.
        let accent = theme.colors.accent;
        let sel = if crate::themes::clashes_with_changes(accent) {
            Hsla::from(rgb(if light { 0x2F6FE0 } else { 0x4A90F0 }))
        } else {
            accent
        };
        theme.tokens.table_active = sel.opacity(if light { 0.16 } else { 0.24 }).into();
        // The selected cell's frame.
        theme.colors.table_active_border = sel;
    }
    Theme::sync_base(cx);
}

/// Set theme colors by name (see `Pal::extra`): a kit color field, or
/// `tokens.<field>` for its token. A name or color that does not read is
/// skipped.
fn set_colors(theme: &mut Theme, colors: &[(&str, &str)]) {
    use gpui_kit::component::theme::ThemeToken;
    let parse = |hex: &str| -> Option<Hsla> {
        let digits = hex.trim().trim_start_matches('#');
        let v = u32::from_str_radix(digits, 16).ok()?;
        match digits.len() {
            6 => Some(rgb(v).into()),
            8 => Some(rgba(v).into()),
            _ => None,
        }
    };
    if colors.is_empty() {
        return;
    }
    let (Ok(mut plain), Ok(mut tokens)) = (
        serde_json::to_value(theme.colors),
        serde_json::to_value(theme.tokens),
    ) else {
        return;
    };
    for (name, hex) in colors {
        let Some(c) = parse(hex) else { continue };
        let (into, field, value) = match name.strip_prefix("tokens.") {
            Some(field) => (
                &mut tokens,
                field,
                serde_json::to_value(ThemeToken::from(c)),
            ),
            None => (&mut plain, *name, serde_json::to_value(c)),
        };
        if let (Some(slot), Ok(value)) = (into.get_mut(field), value) {
            *slot = value;
        }
    }
    if let Ok(c) = serde_json::from_value(plain) {
        theme.colors = c;
    }
    if let Ok(t) = serde_json::from_value(tokens) {
        theme.tokens = t;
    }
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
pub fn scrim(t: &gpui_kit::component::theme::Theme) -> Hsla {
    gpui_kit::black().opacity(if t.is_dark() { 0.45 } else { 0.2 })
}

/// A destructive context-menu item: red label, listed last.
pub fn danger_item(
    label: impl Into<gpui::SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui_kit::component::menu::PopupMenuItem {
    use gpui_kit::component::theme::ActiveTheme as _;
    let label: gpui::SharedString = label.into();
    gpui_kit::component::menu::PopupMenuItem::element(move |_, cx| {
        div().text_color(cx.theme().red).child(label.clone())
    })
    .on_click(on_click)
}

/// Background of the window chrome around the content: the sidebar shares
/// the tab bar's shade, so the grid and editor stand out as the page.
pub fn chrome(cx: &App) -> Hsla {
    use gpui_kit::component::theme::ActiveTheme as _;
    cx.theme().colors.tab_bar
}

/// The selected row of a list (sidebar objects, connections, pickers).
pub fn selection(t: &gpui_kit::component::theme::Theme) -> Hsla {
    t.accent.opacity(0.18)
}

/// A table's "nothing here" state: one muted line, centered. Every grid-like
/// view says what is missing ("No indexes", "No triggers"…) the same way.
pub fn empty_state(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    use gpui_kit::component::theme::ActiveTheme as _;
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
    icon: gpui_kit::assets::IconName,
    title: impl Into<SharedString>,
    hint: &str,
    cx: &App,
) -> AnyElement {
    use gpui_kit::component::theme::ActiveTheme as _;
    use gpui_kit::prelude::FluentBuilder as _;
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
pub fn secondary_window_kind() -> gpui_kit::WindowKind {
    if cfg!(target_os = "linux") {
        gpui_kit::WindowKind::Floating
    } else {
        gpui_kit::WindowKind::Normal
    }
}
