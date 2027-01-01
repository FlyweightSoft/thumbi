//! The kit's own theme, kept in step with ours for the parts of the app that
//! are still the kit's (the editors, the grid, tabs, Settings). Goes with it.

use std::rc::Rc;

use gpui::{App, Hsla, px};
use gpui_kit::component::theme::{Theme as KitTheme, ThemeConfig, ThemeMode, ThemeToken};

use crate::themes::Pal;
use crate::ui::theme::{Theme, parse};

pub fn apply(pal: &Pal, ours: &Theme, cx: &mut App) {
    base(pal, cx);
    let prefs = crate::settings::get();
    let theme = KitTheme::global_mut(cx);
    // A theme may bring the editor's whole highlight theme.
    if let Some(raw) = pal.highlight {
        match serde_json::from_str::<gpui_kit::component::highlighter::HighlightTheme>(raw) {
            Ok(h) => theme.highlight_theme = std::sync::Arc::new(h),
            Err(e) => log::warn!("theme {}: highlight failed to parse: {e}", pal.name),
        }
    }
    theme.font_family = ours.font_family.clone();
    theme.font_size = px(prefs.ui_font_size);
    theme.mono_font_family = crate::settings::editor_font();
    theme.mono_font_size = px(prefs.editor_font_size);
    theme.radius = ours.radius;
    theme.radius_lg = crate::theme::RADIUS_LG;
    // Toasts bottom-right, clear of the status bar.
    theme.notification.placement = gpui::Anchor::BottomRight;
    theme.notification.margins.bottom = px(40.);
    theme.notification.margins.right = px(12.);

    let c = &mut theme.colors;
    c.input = ours.input;
    c.border = ours.border;
    // Sidebars (Settings) share the window background.
    c.sidebar = ours.background;
    c.accent = ours.accent;
    c.caret = ours.caret;
    c.ring = ours.ring;
    c.link = ours.link;
    c.scrollbar_thumb = ours.scrollbar_thumb;
    c.list_active_border = ours.list_active_border;
    c.table_active_border = ours.table_active_border;
    c.drag_border = ours.drag_border;
    c.drop_target = ours.drop_target;
    c.primary = ours.primary;
    c.primary_hover = ours.primary_hover;
    c.primary_active = ours.primary_active;
    c.primary_foreground = ours.primary_foreground;
    c.button_primary = ours.button_primary;
    c.button_primary_hover = ours.button_primary_hover;
    c.button_primary_active = ours.button_primary_active;
    c.button_primary_foreground = ours.button_primary_foreground;
    let t = &mut theme.tokens;
    t.sidebar = ours.background.into();
    t.background = ours.background.into();
    t.button_primary = ours.button_primary.into();
    t.button_primary_hover = ours.button_primary_hover.into();
    t.button_primary_active = ours.button_primary_active.into();
    t.table_active = ours.table_active.into();
    KitTheme::sync_base(cx);
}

/// The theme the kit makes of a palette by itself.
fn base(pal: &Pal, cx: &mut App) {
    let mode = match pal.light {
        true => ThemeMode::Light,
        false => ThemeMode::Dark,
    };
    if !cx.has_global::<KitTheme>() {
        KitTheme::change(ThemeMode::Dark, None, cx);
    }
    let stock = gpui_kit::component::theme::ThemeRegistry::global(cx)
        .default_dark_theme()
        .clone();
    let config = match pal.kit_base {
        true => stock,
        false => match serde_json::from_value::<ThemeConfig>(crate::themes::config_json(pal)) {
            Ok(config) => Rc::new(config),
            Err(e) => {
                log::warn!("theme {} failed to parse: {e}", pal.name);
                stock
            }
        },
    };
    let theme = KitTheme::global_mut(cx);
    match pal.light {
        true => theme.light_theme = config,
        false => theme.dark_theme = config,
    }
    KitTheme::change(mode, None, cx);
    set_colors(KitTheme::global_mut(cx), pal.extra);
}

/// Set theme colors by name (see `Pal::extra`): a kit color field, or
/// `tokens.<field>` for its token. A name or color that does not read is
/// skipped.
fn set_colors(theme: &mut KitTheme, colors: &[(&str, &str)]) {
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
        let Some(c): Option<Hsla> = parse(hex) else {
            continue;
        };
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

#[cfg(test)]
mod tests {
    use super::{KitTheme, Theme, base};
    use gpui::{Hsla, Rgba};

    /// What is ours and what is still the kit's sit side by side: no shade
    /// may differ between them, on any theme.
    #[gpui::test]
    fn our_shades_are_the_kits(cx: &mut gpui::TestAppContext) {
        let same = |a: Hsla, b: Hsla| {
            let (a, b) = (Rgba::from(a), Rgba::from(b));
            [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
                .iter()
                .all(|(a, b)| (a - b).abs() < 1.6 / 255.)
        };
        cx.update(|cx| {
            gpui_kit::init(cx);
            for p in crate::themes::PALETTES {
                base(p, cx);
                let kit = KitTheme::global(cx);
                let ours = Theme::of(p);
                macro_rules! check {
                    ($($name:ident)*) => {$(
                        assert!(
                            same(ours.$name, kit.colors.$name),
                            "{} {}: {:?} is {:?} in the kit",
                            p.name, stringify!($name), ours.$name, kit.colors.$name
                        );
                    )*};
                }
                check!(
                    accent background border button button_active button_foreground button_hover
                    button_danger button_danger_active button_danger_foreground
                    button_danger_hover button_primary button_primary_active
                    button_primary_foreground button_primary_hover group_box caret danger
                    danger_hover drag_border drop_target foreground input link list_active
                    list_active_border muted muted_foreground popover popover_foreground primary
                    primary_active primary_foreground primary_hover ring scrollbar_thumb
                    selection tab tab_bar table_active table_active_border title_bar
                    title_bar_border status_bar warning red green blue yellow magenta
                );
                assert!(same(ours.table, kit.tokens.table.color), "{} table", p.name);
                assert!(
                    same(ours.table_even, kit.tokens.table_even.color),
                    "{} stripe",
                    p.name
                );
            }
        });
    }
}
