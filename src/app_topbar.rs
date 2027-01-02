//! The window's top bar, in the theme's own colours with a glass-like wash
//! of the connection's colour fading in from the left. The connection shows
//! as a coloured badge and name (like an editor's project widget), the
//! database and schema pickers sit beside it, and icon buttons on the right.

use std::rc::Rc;

use super::*;
use crate::ui::menu::{self, Fill, PopupMenu};

/// The bar's text colours: (foreground, muted).
pub(super) fn colors(cx: &App) -> (Hsla, Hsla) {
    let t = cx.theme();
    (t.foreground, t.muted_foreground)
}

fn hover_bg(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.09)
}

/// A widget of the bar: a rounded hit area that lights up under the pointer
/// and while its menu is open. Works as a dropdown trigger.
#[derive(IntoElement)]
pub(super) struct BarItem {
    base: Stateful<Div>,
    menu: Option<Fill>,
}

impl BarItem {
    pub(super) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id).occlude(),
            menu: None,
        }
    }

    pub(super) fn dropdown_menu(
        mut self,
        fill: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(fill));
        self
    }
}

impl Styled for BarItem {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for BarItem {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for BarItem {}

impl ParentElement for BarItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl RenderOnce for BarItem {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (fg, _) = colors(cx);
        let hover = hover_bg(cx);
        let id = self.base.interactivity().element_id.clone();
        let (click, panel) = self
            .menu
            .map(|fill| menu::opener(id, fill, window, cx))
            .unzip();
        let panel = panel.flatten();
        self.base
            .when_some(click, |d, f| {
                d.role(Role::Button)
                    .focusable()
                    .tab_index(0)
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |ev, window, cx| f(ev, window, cx))
            })
            .h(px(26.))
            .px_1p5()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .rounded(crate::theme::RADIUS_MD)
            .text_sm()
            .font_family(crate::settings::ui_font())
            .text_color(fg)
            .when(panel.is_some(), |this| this.bg(hover))
            .hover(|this| this.bg(hover))
            .children(panel)
    }
}

/// The small down arrow after a widget's name.
pub(super) fn chevron(cx: &App) -> Icon {
    Icon::new(IconName::ChevronDown)
        .size(px(11.))
        .text_color(colors(cx).1)
}

/// A square icon button on the right of the bar.
pub(super) fn icon_button(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    keys: &'static str,
    cx: &App,
) -> Stateful<Div> {
    let hover = hover_bg(cx);
    div()
        .id(id)
        .occlude()
        .size(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(crate::theme::RADIUS_MD)
        .text_color(colors(cx).0)
        .hover(|this| this.bg(hover))
        .child(Icon::new(icon).size(px(15.)))
        .tooltip(move |window, cx| {
            let tooltip = crate::ui::tooltip::Tooltip::new(tip);
            if keys.is_empty() {
                tooltip.build(window, cx)
            } else {
                tooltip.key_binding(crate::kbd::tip(keys)).build(window, cx)
            }
        })
}

/// A connection's badge: its initials on its own colour.
pub(super) fn badge(name: &str, color: Option<u32>) -> AnyElement {
    match color {
        Some(color) => div()
            .size(px(20.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(crate::theme::RADIUS_SM)
            .bg(rgb(color))
            .text_color(gpui::white())
            .text_size(px(9.5))
            .font_weight(FontWeight::BOLD)
            .child(crate::icons::workspace_initials(name))
            .into_any_element(),
        // No colour chosen for it: one from its name, as workspaces get.
        None => crate::icons::workspace_badge(name, 20.),
    }
}

/// The colour a connection is known by: the one chosen for it, else the
/// one its badge gets from its name.
pub(super) fn tint_of(name: &str, color: Option<u32>) -> u32 {
    color.unwrap_or_else(|| crate::icons::workspace_color(name))
}

/// The bar itself, for every screen: the theme's title bar colour, with a
/// soft wash of `tint` on the left that fades out towards the middle, as
/// if the badge's colour shone through glass.
pub(super) fn bar(tint: u32, cx: &App) -> TitleBar {
    let t = cx.theme();
    TitleBar::new()
        .bg(crate::ui::glass(t.title_bar, tint, 1., cx))
        .border_color(t.title_bar_border)
        .text_color(t.foreground)
}
