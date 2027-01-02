//! The app's shared look: the pieces every screen is built from, so a
//! header, a card, a caption, a search box or a button is the same thing
//! wherever it appears.
//!
//! The rules, in one place:
//! - every header surface carries the glass wash ([`glass`]): the window's
//!   top bar, a window's title bar, a page's header, a sheet's header;
//! - a page's title is 20 (on a 16 base) semibold over a 12 muted line; a
//!   sheet's or window's is 16 over 12; both sit beside a 36px tile;
//! - a caption is 11 semibold, muted, uppercase;
//! - primary actions are `.small().primary()`, secondary ones
//!   [`ButtonPresets::toolbar`], Cancel and its kin `.small().outline()`,
//!   icon-only ones [`icon_button`];
//! - sizes are [`zrem`], so they follow the Interface Size setting.

pub mod button;
pub mod calendar;
pub mod chat;
pub mod checkbox;
pub mod code;
pub mod command;
pub mod editor;
pub mod fold;
pub mod frame;
pub mod icon;
pub mod input;
pub mod keycap;
mod look;
pub mod markdown;
pub mod menu;
pub mod place;
pub mod popover;
pub mod scrollbar;
pub mod select;
pub mod settings;
pub mod shimmer;
pub mod spinner;
pub mod split;
pub mod switch;
pub mod table;
pub mod tabs;
#[cfg(test)]
pub(crate) mod testing;
pub mod theme;
pub mod titlebar;
pub mod toast;
pub mod tooltip;

use self::input::{Input, InputState};
use self::titlebar::TitleBar;
use crate::ui::button::Button;
use crate::ui::icon::Icon;
use crate::ui::icon::IconName;
use crate::ui::theme::ActiveTheme as _;
use gpui::*;

use gpui::prelude::FluentBuilder as _;

use crate::theme::{RADIUS_LG, RADIUS_MD};

/// The keys of windows, menus, popovers, select lists, the palette, formatted text and
/// tables. After every other binding: of two that fit, GPUI takes the later one.
pub fn bind_keys(cx: &mut App) {
    frame::bind_keys(cx);
    menu::bind_keys(cx);
    popover::bind_keys(cx);
    select::bind_keys(cx);
    command::bind_keys(cx);
    editor::bind_keys(cx);
    markdown::bind_keys(cx);
    table::bind_keys(cx);
}

/// The app's own colour, washed over headers that belong to no connection.
pub const APP_TINT: u32 = 0x4F7CF7;

/// How strong the wash is below the window's top bar.
pub const SOFT: f32 = 0.5;

/// A size on a 16px base, scaled so the base is the interface font size.
pub fn zrem(px16: f32) -> Pixels {
    px(px16 / 16. * crate::settings::get().ui_font_size)
}

/// The glass wash: `base` with a soft tint of `tint` on the left that
/// fades out towards the middle, as if the colour shone through glass.
/// `scale` is 1 for the window's top bar and [`SOFT`] under it.
pub fn glass(base: Hsla, tint: u32, scale: f32, cx: &App) -> Background {
    let tint: Hsla = rgb(tint).into();
    // Stronger on a dark surface, where a faint tint would not show.
    let strength = if cx.theme().is_dark() { 0.42 } else { 0.30 } * scale;
    let (b, c) = (base.to_rgb(), tint.to_rgb());
    let washed = Hsla::from(Rgba {
        r: b.r + (c.r - b.r) * strength,
        g: b.g + (c.g - b.g) * strength,
        b: b.b + (c.b - b.b) * strength,
        a: 1.,
    });
    linear_gradient(
        90.,
        linear_color_stop(washed, 0.),
        linear_color_stop(base, 0.42),
    )
}

/// A secondary window's title bar: the glass bar with the window's name
/// centred in it.
pub fn window_title_bar(title: impl Into<SharedString>, cx: &App) -> TitleBar {
    let t = cx.theme();
    TitleBar::new()
        .bg(glass(t.title_bar, APP_TINT, 1., cx))
        .border_color(t.title_bar_border)
        .child(
            div()
                .flex_1()
                .flex()
                .justify_center()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        // (Balances the traffic lights, so that the title is centred.)
        .child(div().w(px(60.)))
}

/// The 36px tile an icon sits in at the head of a screen or an empty
/// state. `tint`: the tile's colour, when not the theme's accent.
pub fn icon_tile(icon: IconName, tint: Option<Hsla>, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .size(px(36.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(RADIUS_LG)
        .bg(tint.unwrap_or(t.accent).opacity(0.16))
        .child(Icon::new(icon).size(px(18.)).text_color(t.foreground))
}

fn titled(
    leading: impl IntoElement,
    title: impl Into<SharedString>,
    sub: impl IntoElement,
    size: f32,
    cx: &App,
) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_3()
        .font_family(crate::settings::ui_font())
        .child(leading)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(zrem(size))
                        .line_height(zrem(size + 6.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.foreground)
                        .child(title.into()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(zrem(12.))
                        .line_height(zrem(17.))
                        .text_color(t.muted_foreground)
                        .child(sub),
                ),
        )
}

/// The head of a sheet or a window: a tile (or badge), its title and one
/// line saying what it is for. Add the screen's actions as children.
pub fn hero(
    leading: impl IntoElement,
    title: impl Into<SharedString>,
    sub: impl IntoElement,
    cx: &App,
) -> Div {
    titled(leading, title, sub, 16., cx)
}

/// The head of a page in the main window: the same, a size up, on a band
/// of glass. Add the page's actions as children.
pub fn page_header(
    leading: impl IntoElement,
    title: impl Into<SharedString>,
    sub: impl IntoElement,
    tint: u32,
    cx: &App,
) -> Div {
    let t = cx.theme();
    titled(leading, title, sub, 20., cx)
        .flex_none()
        .px(px(20.))
        .py(px(14.))
        .border_b_1()
        .border_color(t.border.opacity(0.6))
        .bg(glass(t.background, tint, SOFT, cx))
}

/// The bar under a window's title: what it shows, in a few words, then its
/// actions as children.
pub fn window_toolbar(lead: impl IntoElement, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py(px(8.))
        .border_b_1()
        .border_color(t.border)
        .bg(glass(t.background, APP_TINT, SOFT, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zrem(12.))
                .text_color(t.muted_foreground)
                .child(lead),
        )
}

/// The bar across the top of a sheet: [`hero`] on glass. Add the close
/// button (and any action) as children.
pub fn sheet_header(
    leading: impl IntoElement,
    title: impl Into<SharedString>,
    sub: impl IntoElement,
    tint: u32,
    cx: &App,
) -> Div {
    let t = cx.theme();
    hero(leading, title, sub, cx)
        .flex_none()
        .h(px(56.))
        .pl_4()
        .pr_2()
        .border_b_1()
        .border_color(t.border)
        .bg(glass(t.popover, tint, SOFT, cx))
        // The header is the handle the sheet is dragged by.
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            sheet_drag::grab(window.window_handle().window_id(), ev.position)
        })
}

/// Dragging a sheet by its header: where the open sheet has been moved
/// to, from the place it opens at. One sheet shows at a time in a window,
/// so each window has one offset; each sheet opens back in its place.
mod sheet_drag {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use gpui::{Pixels, Point, Size, WindowId, point, px};

    #[derive(Default)]
    struct Drag {
        /// How far the sheet sits from where it opens.
        offset: (f32, f32),
        /// Held by its header: the pointer's place less the offset then.
        held: Option<(f32, f32)>,
    }

    thread_local! {
        static DRAGS: RefCell<HashMap<WindowId, Drag>> = RefCell::default();
        /// The window being drawn: what draws a sheet isn't told.
        static DRAWN: RefCell<Option<WindowId>> = const { RefCell::new(None) };
    }

    fn with<R>(window: Option<WindowId>, f: impl FnOnce(&mut Drag) -> R) -> R {
        match window {
            Some(id) => DRAGS.with_borrow_mut(|all| f(all.entry(id).or_default())),
            None => f(&mut Drag::default()),
        }
    }

    fn drawn() -> Option<WindowId> {
        DRAWN.with_borrow(|d| *d)
    }

    pub fn drawing(window: WindowId) {
        DRAWN.set(Some(window));
    }

    pub fn offset() -> Point<Pixels> {
        let (x, y) = with(drawn(), |d| d.offset);
        point(px(x), px(y))
    }

    /// A sheet opening: back where sheets open.
    pub fn reset() {
        with(drawn(), |d| *d = Drag::default());
    }

    pub fn grab(window: WindowId, at: Point<Pixels>) {
        with(Some(window), |d| {
            d.held = Some((f32::from(at.x) - d.offset.0, f32::from(at.y) - d.offset.1));
        });
    }

    pub fn release(window: WindowId) {
        with(Some(window), |d| d.held = None);
    }

    /// The pointer moved: the held sheet follows it, kept where its
    /// header can still be reached. True when the sheet moved.
    pub fn follow(id: WindowId, at: Point<Pixels>, window: Size<Pixels>) -> bool {
        with(Some(id), |d| {
            let Some((gx, gy)) = d.held else {
                return false;
            };
            let (w, h) = (f32::from(window.width), f32::from(window.height));
            let x = (f32::from(at.x) - gx).clamp(-(w / 2. - 60.), w / 2. - 60.);
            // (Sheets open 48 from the top; the header stays on screen.)
            let y = (f32::from(at.y) - gy).clamp(-40., (h - 120.).max(0.));
            let moved = (x, y) != d.offset;
            d.offset = (x, y);
            moved
        })
    }
}

/// A main window is about to be drawn: the sheets in it are that window's.
pub fn drawing(window: &gpui::Window) {
    sheet_drag::drawing(window.window_handle().window_id());
}

/// The bar across the bottom of a sheet or a window, for its actions:
/// a hint on the left (may be empty), then the buttons as children.
pub fn footer(hint: impl IntoElement, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex_none()
        .h(px(48.))
        .px_4()
        .flex()
        .items_center()
        .gap_2()
        .border_t_1()
        .border_color(t.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(zrem(12.))
                .text_color(t.muted_foreground)
                .child(hint),
        )
}

/// A sheet's dimmed surround. The sheet (see [`sheet_card`]) is its child;
/// give it an id and the mouse-down that closes the sheet.
pub fn sheet_backdrop(cx: &App) -> Div {
    div()
        .absolute()
        .inset_0()
        .bg(crate::theme::scrim(cx.theme()))
        .flex()
        .items_start()
        .justify_center()
        .pt(px(48.))
        .pb(px(20.))
        .px(px(20.))
        .occlude()
        // While the sheet is held by its header it follows the pointer,
        // wherever in the window that goes.
        .child(sheet_drag_tracker())
}

/// The unseen part of a sheet's surround that makes a held sheet follow
/// the pointer. ([`sheet_backdrop`] has it; a hand-made surround adds it.)
pub fn sheet_drag_tracker() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|ev: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Capture
                    && ev.dragging()
                    && sheet_drag::follow(
                        window.window_handle().window_id(),
                        ev.position,
                        window.viewport_size(),
                    )
                {
                    window.refresh();
                }
            });
            window.on_mouse_event(|_: &MouseUpEvent, phase, window, _| {
                if phase == DispatchPhase::Capture {
                    sheet_drag::release(window.window_handle().window_id());
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// Where the open sheet has been dragged to, from the place it opens at
/// ([`sheet_card`] applies it; a hand-made card does so itself).
pub fn sheet_offset() -> Point<Pixels> {
    sheet_drag::offset()
}

/// A slim grip across the top of a sheet that has no header to hold it
/// by (the command palette starts with its search box).
pub fn sheet_grip(cx: &App) -> Div {
    div()
        .flex_none()
        .w_full()
        .h(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_grab()
        .child(
            div()
                .w(px(36.))
                .h(px(4.))
                .rounded_full()
                .bg(cx.theme().muted_foreground.opacity(0.35)),
        )
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            sheet_drag::grab(window.window_handle().window_id(), ev.position)
        })
}

/// A sheet arriving: its dimmed surround fades in while the card settles
/// a few points into place, so it reads as laid over the page rather
/// than swapped for it. Short (it must never make the user wait), and a
/// system set to reduce motion shows the sheet at once.
pub trait SheetIn: Sized {
    /// Put this last on the sheet's backdrop; `id` names the animation.
    fn sheet_in(self, id: &'static str) -> gpui::AnimationElement<Self>;
}

impl SheetIn for gpui::Stateful<Div> {
    fn sheet_in(self, id: &'static str) -> gpui::AnimationElement<Self> {
        use gpui::AnimationExt as _;
        self.with_animation(
            id,
            gpui::Animation::new(std::time::Duration::from_millis(180))
                .with_easing(gpui::ease_out_quint()),
            // (48 is the backdrop's own top inset: the card ends there.)
            |sheet, t| {
                // A sheet that is just arriving opens in its own place,
                // not where the last one was dragged to.
                if t < 0.05 {
                    sheet_drag::reset();
                }
                sheet.opacity(t).pt(px(48. + 10. * (1. - t)))
            },
        )
    }
}

/// A sheet's card: give it an id, a size, and a mouse-down that stops the
/// click from reaching the backdrop.
pub fn sheet_card(cx: &App) -> Div {
    let t = cx.theme();
    let moved = sheet_drag::offset();
    div()
        // (Where it has been dragged to by its header.)
        .relative()
        .left(moved.x)
        .top(moved.y)
        .max_w_full()
        .max_h_full()
        .flex()
        .flex_col()
        .rounded(RADIUS_LG)
        .border_1()
        .border_color(t.border)
        .bg(t.popover)
        .shadow_lg()
        .overflow_hidden()
}

/// A small uppercase label over a field or a group.
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Div {
    caption_in(text, cx.theme().muted_foreground)
}

/// [`caption`] for a closure that cannot hold the context: `muted` is the
/// theme's muted text colour.
pub fn caption_in(text: impl Into<SharedString>, muted: Hsla) -> Div {
    let text: SharedString = text.into();
    div()
        .flex_none()
        .h(px(24.))
        .flex()
        .items_center()
        .text_size(zrem(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_family(crate::settings::ui_font())
        .text_color(muted)
        .child(SharedString::from(text.to_uppercase()))
}

/// The width of a form's label column (labels sit right-aligned in it).
pub const FIELD_LABEL_W: f32 = 100.;

/// A form row's label, right-aligned in the label column. `fg`: the
/// theme's foreground (closures in forms cannot hold the context).
pub fn field_label(text: impl Into<SharedString>, fg: Hsla) -> Div {
    div()
        .w(px(FIELD_LABEL_W))
        .flex_none()
        .text_sm()
        .text_right()
        .text_color(fg)
        .child(text.into())
}

/// A form row: the label column, then the field. Rows are one height
/// (36: a 28px control and the air between rows) whatever the control,
/// so a box, a select and a checkbox line up.
pub fn field_row(label: impl Into<SharedString>, fg: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(36.))
        .child(field_label(label, fg))
}

/// The empty label column, for a row whose field needs no label (a
/// checkbox that says what it does).
pub fn field_gap() -> Div {
    div().w(px(FIELD_LABEL_W)).flex_none()
}

/// A box for a number: a port, a limit, a count.
pub fn number_input(state: &Entity<InputState>) -> Div {
    div().w(px(90.)).flex_none().child(Input::new(state))
}

/// A name being edited where it is shown (a row being renamed): a size
/// down, the row's height, so the row does not jump.
pub fn rename_input(state: &Entity<InputState>) -> Input {
    Input::new(state)
        .xsmall()
        .h(px(crate::settings::row_h() - 2.))
        .text_size(px(crate::settings::ui_text()))
        .font_family(crate::settings::ui_font())
}

/// A choice of a few: the segments sit in one rounded track, the chosen
/// one raised. Add [`segment`]s as children.
pub fn segmented(cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_0p5()
        .h(px(28.))
        .p_0p5()
        .rounded(RADIUS_MD)
        .bg(cx.theme().foreground.opacity(0.06))
}

/// One choice in [`segmented`]; add its on_click.
pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = cx.theme();
    let (fg, muted) = (t.foreground, t.muted_foreground);
    div()
        .id(id)
        .h_full()
        .px_3()
        .flex()
        .items_center()
        .rounded(crate::theme::RADIUS_SM)
        .text_size(zrem(12.))
        .font_family(crate::settings::ui_font())
        .text_color(if active { fg } else { muted })
        .when(active, |d| d.bg(t.background).shadow_xs())
        .when(!active, |d| d.hover(|d| d.text_color(fg)))
        .child(label.into())
}

/// The bar across the bottom of a window, for its actions. Its first
/// child is the hint or notice (give it `flex_1`), then the buttons,
/// Cancel left of the main action.
pub fn window_footer(cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_5()
        .py_3()
        .border_t_1()
        .border_color(cx.theme().border)
}

/// A search box: the full 28px every text box has, clearable, the
/// magnifier in front.
pub fn search_input(state: &Entity<InputState>, cx: &App) -> Input {
    search_input_in(state, cx.theme().muted_foreground)
}

/// [`search_input`] for a closure that cannot hold the context: `muted`
/// is the theme's muted text colour.
pub fn search_input_in(state: &Entity<InputState>, muted: Hsla) -> Input {
    Input::new(state)
        .cleanable(true)
        .font_family(crate::settings::ui_font())
        .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(muted))
}

/// The search box of a narrow side panel (the sidebar's tree, History,
/// the assistant), where rows are compact and a full-height box would
/// crowd them.
pub fn search_input_dense(state: &Entity<InputState>, cx: &App) -> Input {
    Input::new(state)
        .small()
        .cleanable(true)
        .font_family(crate::settings::ui_font())
        .prefix(
            Icon::new(IconName::Search)
                .size(px(13.))
                .text_color(cx.theme().muted_foreground),
        )
}

/// The app's button shapes.
pub trait ButtonPresets: Sized {
    /// An answer in a window's or a sheet's footer (Cancel, Save,
    /// Connect): the full 28px a text box has, and never narrower than a
    /// short word, so "OK" and "Cancel" are both easy to hit. Put it last
    /// in the chain: it sets the size.
    fn footer(self) -> Self;
    /// A button on the same line as a text box ("Choose…", "Customize"):
    /// the box's own height, so the two sit level.
    fn beside_field(self) -> Self;
    /// A secondary action beside a title or in a card's heading.
    fn toolbar(self) -> Self;
    /// The same with its icon, at the one icon size.
    fn toolbar_icon(self, icon: IconName) -> Self;
    /// Cancel, Close, Discard, Reload, Revert: the answers that change
    /// nothing, outlined, left of the main action.
    fn cancel(self) -> Self;
    /// Stops something running (an export, an import, a transfer).
    fn stop(self) -> Self;
}

impl ButtonPresets for Button {
    fn footer(self) -> Self {
        self.medium().px_3().min_w(px(64.))
    }

    fn beside_field(self) -> Self {
        self.medium().px_3()
    }

    fn toolbar(self) -> Self {
        self.small().px_3().gap_2()
    }

    fn toolbar_icon(self, icon: IconName) -> Self {
        self.toolbar().icon(Icon::new(icon).size(px(14.)))
    }

    fn cancel(self) -> Self {
        self.small().outline()
    }

    fn stop(self) -> Self {
        self.small()
            .outline()
            .gap_2()
            .icon(Icon::new(IconName::CircleStop).size(px(14.)))
    }
}

/// A button that opens a list to choose from: it reads like a field
/// (outlined, the caret on the right) and fills its column.
pub fn select_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    // (The height of the text boxes it sits among.)
    Button::new(id)
        .medium()
        .outline()
        .w_full()
        .justify_between()
        .label(label.into())
        .dropdown_caret(true)
}

/// A button that is only an icon: always with a tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    tip: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon).size(px(14.)))
        .tooltip(tip.into())
}

/// The same inside a dense bar (the sidebar, a panel's tab row): a size
/// smaller, so it fits the bar's height.
pub fn icon_button_dense(
    id: impl Into<ElementId>,
    icon: IconName,
    tip: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(icon).size(px(12.)))
        .tooltip(tip.into())
}

/// A sheet's close button.
pub fn close_button(id: impl Into<ElementId>) -> Button {
    icon_button(id, IconName::Close, "Close (Esc)")
}

/// The bar over a page that was opened from another: the way back on the
/// left. Add a `flex_1` spacer, then the page's actions, as children.
pub fn back_bar(back: Button, cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(10.))
        .border_b_1()
        .border_color(cx.theme().border)
        .child(back.ghost().small())
}

/// The way back for [`back_bar`]: "‹ Workspaces".
pub fn back_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .icon(Icon::new(IconName::ChevronLeft).size(px(14.)))
        .label(label.into())
}
