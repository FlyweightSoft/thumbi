//! Menus: under a button ([`Button::dropdown_menu`]) or at the pointer
//! ([`ContextMenuExt::context_menu`]), with submenus.
//!
//! What a menu offers is asked when it opens, and dropped when it closes.
//! It works as the system's do: a press outside only closes it, the arrows
//! move through it, Return or Space picks, Escape closes, and the focus
//! then goes back to where it was.
//!
//! [`Button::dropdown_menu`]: super::button::Button::dropdown_menu

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, ElementId, Entity, FocusHandle,
    FontWeight, KeyBinding, MouseButton, MouseDownEvent, Pixels, Point, Role, ScrollHandle,
    SharedString, Subscription, Task, Toggled, WeakEntity, Window, actions, div, px, rems, svg,
};

use super::keycap;
use super::look::{check_icon, look, submenu_icon, ui_font};
use super::place::{MARGIN, Placed, Side};

actions!(
    thumbi_menu,
    [MenuUp, MenuDown, MenuEnter, MenuLeave, MenuPick, MenuClose]
);

const CONTEXT: &str = "ThumbiMenu";

/// The pointer may cross other items on its way to an open submenu: it
/// closes only when the pointer stays on one of them this long.
const SWITCH_AFTER: Duration = Duration::from_millis(150);

pub fn bind_keys(cx: &mut App) {
    let on = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", MenuUp, on),
        KeyBinding::new("down", MenuDown, on),
        KeyBinding::new("right", MenuEnter, on),
        KeyBinding::new("left", MenuLeave, on),
        KeyBinding::new("enter", MenuPick, on),
        KeyBinding::new("space", MenuPick, on),
        KeyBinding::new("escape", MenuClose, on),
    ]);
}

pub type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Fills a menu as it opens.
pub type Fill = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static>;

enum Kind {
    Action,
    Submenu(Entity<PopupMenu>),
    /// A heading over the items that follow.
    Label,
    Separator,
}

pub struct PopupMenuItem {
    kind: Kind,
    label: SharedString,
    icon: Option<Rc<dyn Fn() -> AnyElement>>,
    checked: Option<bool>,
    disabled: bool,
    danger: bool,
    action: Option<Box<dyn Action>>,
    on_click: Option<OnClick>,
}

impl PopupMenuItem {
    fn of(kind: Kind, label: SharedString) -> Self {
        Self {
            kind,
            label,
            icon: None,
            checked: None,
            disabled: false,
            danger: false,
            action: None,
            on_click: None,
        }
    }

    pub fn new(label: impl Into<SharedString>) -> Self {
        Self::of(Kind::Action, label.into())
    }

    pub fn submenu(label: impl Into<SharedString>, menu: Entity<PopupMenu>) -> Self {
        Self::of(Kind::Submenu(menu), label.into())
    }

    pub fn separator() -> Self {
        Self::of(Kind::Separator, SharedString::default())
    }

    /// Before the label.
    pub fn icon(mut self, icon: impl IntoElement + Clone + 'static) -> Self {
        self.icon = Some(Rc::new(move || icon.clone().into_any_element()));
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What cannot be undone: in red.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Shows the shortcut of `action`, which does the same as this item.
    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        self.action = Some(action);
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    fn can_pick(&self) -> bool {
        !self.disabled && matches!(self.kind, Kind::Action | Kind::Submenu(_))
    }

    fn sub(&self) -> Option<&Entity<PopupMenu>> {
        match &self.kind {
            Kind::Submenu(menu) if !self.disabled => Some(menu),
            _ => None,
        }
    }
}

pub struct PopupMenu {
    items: Vec<PopupMenuItem>,
    min_w: Option<Pixels>,
    max_h: Option<Pixels>,
    /// The highlighted item.
    at: Option<usize>,
    /// The item whose submenu is open.
    open: Option<usize>,
    /// The pointer or the keyboard is in that submenu.
    inside: bool,
    switch: Option<Task<()>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    drawn: Rc<Cell<Bounds<Pixels>>>,
    host: WeakEntity<Host>,
    /// The menu this is a submenu of.
    parent: Option<WeakEntity<PopupMenu>>,
    /// What had the focus: shortcuts are the ones that work there.
    asked_from: Option<FocusHandle>,
}

impl PopupMenu {
    pub fn build(
        window: &mut Window,
        cx: &mut App,
        fill: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let menu = Self {
                items: Vec::new(),
                min_w: None,
                max_h: None,
                at: None,
                open: None,
                inside: false,
                switch: None,
                focus: cx.focus_handle(),
                scroll: ScrollHandle::new(),
                drawn: Rc::default(),
                host: WeakEntity::new_invalid(),
                parent: None,
                asked_from: None,
            };
            fill(menu, window, cx)
        })
    }

    pub fn item(mut self, item: PopupMenuItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn separator(self) -> Self {
        self.item(PopupMenuItem::separator())
    }

    pub fn label(self, label: impl Into<SharedString>) -> Self {
        self.item(PopupMenuItem::of(Kind::Label, label.into()))
    }

    pub fn submenu(
        self,
        label: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
        fill: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) -> Self {
        let menu = Self::build(window, cx, fill);
        self.item(PopupMenuItem::submenu(label, menu))
    }

    pub fn min_w(mut self, width: Pixels) -> Self {
        self.min_w = Some(width);
        self
    }

    /// Taller than this (or than the window) it scrolls.
    pub fn max_h(mut self, height: Pixels) -> Self {
        self.max_h = Some(height);
        self
    }

    fn sub(&self, ix: Option<usize>) -> Option<&Entity<PopupMenu>> {
        self.items.get(ix?)?.sub()
    }

    fn covers(&self, at: Point<Pixels>, cx: &App) -> bool {
        self.drawn.get().contains(&at)
            || self
                .sub(self.open)
                .is_some_and(|sub| sub.read(cx).covers(at, cx))
    }

    /// The pointer moved onto an item.
    fn point_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.at == Some(ix) && !self.inside {
            return;
        }
        self.at = Some(ix);
        self.inside = false;
        self.switch = None;
        if self.open.is_none() {
            self.show_sub(cx);
        } else if self.open != self.at {
            self.switch = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SWITCH_AFTER).await;
                this.update(cx, |this, cx| this.show_sub(cx)).ok();
            }));
        }
        cx.notify();
    }

    /// The pointer is somewhere in this menu, so each one it opened from
    /// stays open.
    fn hold_parents(&self, cx: &mut App) {
        let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        parent.update(cx, |p, cx| {
            if !p.inside {
                p.inside = true;
                p.at = p.open;
                p.switch = None;
                cx.notify();
            }
            p.hold_parents(cx);
        });
    }

    /// Open the submenu of the highlighted item, closing another one.
    fn show_sub(&mut self, cx: &mut Context<Self>) {
        self.switch = None;
        let sub = self.sub(self.at).cloned();
        self.open = self.at.filter(|_| sub.is_some());
        if let Some(sub) = sub {
            let parent = cx.weak_entity();
            sub.update(cx, |sub, _| {
                sub.at = None;
                sub.open = None;
                sub.inside = false;
                sub.parent = Some(parent);
                sub.host = self.host.clone();
                sub.asked_from = self.asked_from.clone();
            });
        }
        cx.notify();
    }

    /// Into the submenu of the highlighted item, onto its first one.
    fn enter(&mut self, cx: &mut Context<Self>) {
        if self.sub(self.at).is_none() {
            return;
        }
        self.show_sub(cx);
        self.inside = true;
        if let Some(sub) = self.sub(self.open) {
            sub.clone().update(cx, |sub, cx| sub.step(true, cx));
        }
    }

    /// The next item that can be picked, around the end.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let n = self.items.len();
        let next = |i: usize| if down { (i + 1) % n } else { (i + n - 1) % n };
        let mut ix = match self.at {
            _ if n == 0 => return,
            Some(at) => next(at),
            None if down => 0,
            None => n - 1,
        };
        for _ in 0..n {
            if self.items[ix].can_pick() {
                self.at = Some(ix);
                self.open = None;
                self.switch = None;
                self.scroll.scroll_to_item(ix);
                cx.notify();
                return;
            }
            ix = next(ix);
        }
    }

    fn row(&self, ix: usize, lead: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.items[ix];
        let c = look(cx);
        if let Kind::Separator = item.kind {
            return div()
                .flex_none()
                .my(px(4.))
                .mx(px(6.))
                .h(px(1.))
                .bg(c.border)
                .into_any_element();
        }
        let row = div()
            .id(ix)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded((c.radius - px(2.)).max(px(0.)));
        if let Kind::Label = item.kind {
            return row
                .h(rems(1.5))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.muted)
                .child(div().min_w_0().truncate().child(item.label.clone()))
                .into_any_element();
        }

        let sub = item.sub().cloned();
        let text = if item.danger { c.danger_text } else { c.text };
        let mark = match item.checked {
            Some(true) => {
                let check = svg().path(check_icon()).size(px(14.));
                Some(check.text_color(text.opacity(0.8)).into_any_element())
            }
            _ => item.icon.as_ref().map(|icon| icon()),
        };
        let shortcut = item.action.as_deref().and_then(|action| {
            let binding = match &self.asked_from {
                Some(from) => window.highest_precedence_binding_for_action_in(action, from),
                None => None,
            }
            .or_else(|| window.highest_precedence_binding_for_action(action))?;
            let keys = binding.keystrokes().iter().map(|k| keycap::text(k.inner()));
            Some(keys.collect::<Vec<_>>().join(" "))
        });
        row.role(match item.checked {
            Some(_) => Role::MenuItemCheckBox,
            None => Role::MenuItem,
        })
        .aria_label(item.label.clone())
        .when_some(item.checked, |d, on| {
            d.aria_toggled(if on { Toggled::True } else { Toggled::False })
        })
        .when_some(shortcut.clone(), |d, keys| d.aria_keyshortcuts(keys))
        .when(sub.is_some(), |d| d.aria_expanded(self.open == Some(ix)))
        .h(rems(1.75))
        .text_color(text)
        .when(item.disabled, |d| d.opacity(0.45))
        // (Marks line up in a column, also beside items that have none.)
        .when(lead, |d| {
            d.child(div().flex_none().size(px(14.)).children(mark))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(item.label.clone()),
        )
        .children(shortcut.map(|keys| {
            div()
                .flex_none()
                .pl(px(16.))
                .text_xs()
                .text_color(c.muted)
                // The system font has the modifier glyphs.
                .font_family(".SystemUIFont")
                .child(keys)
        }))
        .when(matches!(item.kind, Kind::Submenu(_)), |d| {
            d.child(
                svg()
                    .path(submenu_icon())
                    .flex_none()
                    .ml(px(12.))
                    .size(px(12.))
                    .text_color(c.muted),
            )
        })
        .when(item.can_pick(), |d| {
            d.when(self.at == Some(ix), |d| d.bg(c.text.opacity(0.1)))
                .on_mouse_move(cx.listener(move |this, _, _, cx| this.point_at(ix, cx)))
        })
        .map(|d| match sub {
            Some(sub) => d
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.at = Some(ix);
                    this.show_sub(cx);
                }))
                .when(self.open == Some(ix), |d| {
                    let drawn = sub.read(cx).drawn.clone();
                    d.child(Placed::new(Side::Beside, sub).panel_at(drawn))
                }),
            None if item.can_pick() => {
                let (host, f) = (self.host.clone(), item.on_click.clone());
                d.on_click(move |ev, window, cx| pick(&host, f.as_ref(), ev, window, cx))
            }
            None => d,
        })
        .into_any_element()
    }
}

/// Close, give the focus back, and only then do it: the item may put the
/// focus somewhere itself.
fn pick(
    host: &WeakEntity<Host>,
    f: Option<&OnClick>,
    ev: &ClickEvent,
    window: &mut Window,
    cx: &mut App,
) {
    host.update(cx, |host, cx| host.close(window, cx)).ok();
    if let Some(f) = f {
        f(ev, window, cx);
    }
}

/// The innermost menu the keyboard is in.
fn innermost(menu: &Entity<PopupMenu>, cx: &App) -> Entity<PopupMenu> {
    let m = menu.read(cx);
    match m.sub(m.open).filter(|_| m.inside) {
        Some(sub) => innermost(sub, cx),
        None => menu.clone(),
    }
}

impl FluentBuilder for PopupMenu {}

impl Render for PopupMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = look(cx);
        let lead = self
            .items
            .iter()
            .any(|i| i.checked.is_some() || i.icon.is_some());
        let rows: Vec<_> = (0..self.items.len())
            .map(|ix| self.row(ix, lead, window, cx))
            .collect();
        let room = window.viewport_size().height - MARGIN * 2.;
        let menu = cx.entity();
        div()
            .id("menu")
            .role(Role::Menu)
            .occlude()
            .flex()
            .flex_col()
            .p(px(4.))
            .min_w(self.min_w.unwrap_or(px(160.)))
            .max_w(rems(36.))
            .max_h(self.max_h.map_or(room, |h| h.min(room)))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(c.raised)
            .border_1()
            .border_color(c.border)
            .rounded(c.radius)
            .shadow_lg()
            // (Not the text style of what it opened from: a grid's cell has
            // the table's font.)
            .font_family(ui_font(cx))
            .font_weight(FontWeight::NORMAL)
            .font_features(crate::theme::no_ligatures())
            .text_sm()
            .text_left()
            .whitespace_nowrap()
            .children(rows)
            .on_mouse_move(cx.listener(|this, _, _, cx| this.hold_parents(cx)))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over && this.open.is_none() && this.at.take().is_some() {
                    cx.notify();
                }
            }))
            // The first menu has the focus and the keys for its submenus too.
            .when(self.parent.is_none(), |d| {
                let on = |f: fn(&mut PopupMenu, &mut Context<PopupMenu>)| {
                    let menu = menu.clone();
                    move |cx: &mut App| innermost(&menu, cx).update(cx, f)
                };
                let up = on(|m, cx| m.step(false, cx));
                let down = on(|m, cx| m.step(true, cx));
                let enter = on(|m, cx| m.enter(cx));
                let leave = on(|m, cx| {
                    let parent = m.parent.as_ref().and_then(WeakEntity::upgrade);
                    if let Some(parent) = parent {
                        parent.update(cx, |p, cx| {
                            p.open = None;
                            p.inside = false;
                            cx.notify();
                        });
                    }
                });
                let (host, outside) = (self.host.clone(), menu.clone());
                let close = self.host.clone();
                d.track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_action(move |_: &MenuUp, _, cx| up(cx))
                    .on_action(move |_: &MenuDown, _, cx| down(cx))
                    .on_action(move |_: &MenuEnter, _, cx| enter(cx))
                    .on_action(move |_: &MenuLeave, _, cx| leave(cx))
                    .on_action(move |_: &MenuPick, window, cx| {
                        let last = innermost(&menu, cx);
                        let m = last.read(cx);
                        let Some(item) = m.at.and_then(|at| m.items.get(at)) else {
                            return;
                        };
                        if item.sub().is_some() {
                            last.update(cx, |m, cx| m.enter(cx));
                        } else {
                            let f = item.on_click.clone();
                            pick(&host, f.as_ref(), &ClickEvent::default(), window, cx);
                        }
                    })
                    .on_action({
                        let close = close.clone();
                        move |_: &MenuClose, window, cx| {
                            close.update(cx, |host, cx| host.close(window, cx)).ok();
                        }
                    })
                    .on_mouse_down_out(move |ev: &MouseDownEvent, window, cx| {
                        if outside.read(cx).covers(ev.position, cx) {
                            return;
                        }
                        // (A right press goes on, to open the next menu.)
                        if ev.button == MouseButton::Left {
                            cx.stop_propagation();
                        }
                        close.update(cx, |host, cx| host.close(window, cx)).ok();
                    })
            })
    }
}

/// What a menu opens from, and the menu while it is open. Kept for as long
/// as that element is drawn.
#[derive(Default)]
struct Host {
    shown: Option<Shown>,
}

struct Shown {
    menu: Entity<PopupMenu>,
    side: Side,
    focus: FocusHandle,
    back: Option<FocusHandle>,
    _left: Subscription,
}

impl Host {
    /// `first`: highlight the first item, for who came by keyboard.
    fn open(
        this: &Entity<Self>,
        side: Side,
        fill: &Fill,
        first: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let menu = PopupMenu::build(window, cx, |menu, window, cx| fill(menu, window, cx));
        if menu.read(cx).items.is_empty() {
            return;
        }
        let back = window.focused(cx);
        let focus = menu.update(cx, |menu, cx| {
            menu.host = this.downgrade();
            menu.asked_from = back.clone();
            if first {
                menu.step(true, cx);
            }
            menu.focus.clone()
        });
        focus.focus(window, cx);
        this.update(cx, |host, cx| {
            let left = cx.on_focus_out(&focus, window, |host, _, window, cx| {
                host.close(window, cx);
            });
            host.shown = Some(Shown {
                menu,
                side,
                focus,
                back,
                _left: left,
            });
            cx.notify();
        });
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.take() else {
            return;
        };
        if shown.focus.is_focused(window) {
            match shown.back {
                Some(back) => back.focus(window, cx),
                None => window.blur(cx),
            }
        }
        cx.notify();
    }

    /// The open menu, to be a child of what it opened from.
    fn panel(&self, cx: &App) -> Option<Placed> {
        let shown = self.shown.as_ref()?;
        let drawn = shown.menu.read(cx).drawn.clone();
        Some(Placed::new(shown.side, shown.menu.clone()).panel_at(drawn))
    }
}

/// For what opens a menu under itself: what a click on it does, and the menu
/// while it is open, to be its child. `id` is the element's.
pub fn opener(
    id: Option<ElementId>,
    fill: Fill,
    window: &mut Window,
    cx: &mut App,
) -> (OnClick, Option<Placed>) {
    let id = id.unwrap_or_else(|| "opener".into());
    let host = window.use_keyed_state((id, "menu"), cx, |_, _| Host::default());
    let panel = host.read(cx).panel(cx);
    let click: OnClick = Rc::new(move |ev, window, cx| {
        // (Not a click on the row it is in.)
        cx.stop_propagation();
        if host.read(cx).shown.is_some() {
            host.update(cx, |host, cx| host.close(window, cx));
        } else {
            let first = matches!(ev, ClickEvent::Keyboard(_));
            let under = Side::Below { end: false };
            Host::open(&host, under, &fill, first, window, cx);
        }
    });
    (click, panel)
}

/// An element with a menu on a right click.
#[derive(IntoElement)]
pub struct ContextMenu<E: StatefulInteractiveElement + ParentElement + IntoElement + 'static> {
    host: E,
    fill: Fill,
}

/// (Only elements with an id: the open menu is remembered by it.)
pub trait ContextMenuExt:
    StatefulInteractiveElement + ParentElement + IntoElement + 'static
{
    fn context_menu(
        self,
        fill: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> ContextMenu<Self> {
        ContextMenu {
            host: self,
            fill: Rc::new(fill),
        }
    }
}

impl<E: StatefulInteractiveElement + ParentElement + IntoElement + 'static> ContextMenuExt for E {}

impl<E: StatefulInteractiveElement + ParentElement + IntoElement + 'static> ParentElement
    for ContextMenu<E>
{
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.host.extend(elements);
    }
}

impl<E: StatefulInteractiveElement + ParentElement + IntoElement + 'static> RenderOnce
    for ContextMenu<E>
{
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.host.interactivity().element_id.clone();
        let id = id.unwrap_or_else(|| "context".into());
        let state = window.use_keyed_state((id, "context-menu"), cx, |_, _| Host::default());
        let panel = state.read(cx).panel(cx);
        let fill = self.fill;
        self.host
            .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                let (state, fill, at) = (state.clone(), fill.clone(), ev.position);
                // (After this press has done its own work: selecting the row,
                // moving the focus.)
                window.defer(cx, move |window, cx| {
                    Host::open(&state, Side::At(at), &fill, false, window, cx);
                });
            })
            .children(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::button::Button;
    use crate::ui::testing::{click, press, right_click};
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point, size};

    /// A button with a menu, and under it a row with the same on a right
    /// click. What was picked is written down.
    struct Page {
        picked: Rc<Cell<&'static str>>,
        presses: usize,
        focus: FocusHandle,
    }

    fn fill(picked: &Rc<Cell<&'static str>>) -> Fill {
        let picked = picked.clone();
        Rc::new(move |menu, window, cx| {
            let item = |label: &'static str| {
                let picked = picked.clone();
                PopupMenuItem::new(label).on_click(move |_, _, _| picked.set(label))
            };
            let (day, month) = (item("day"), item("month"));
            menu.label("File")
                .item(item("open"))
                .item(item("closed").disabled(true))
                .separator()
                .submenu("Sort", window, cx, move |sub, _, _| {
                    sub.item(day).item(month)
                })
                .item(item("delete").danger())
        })
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (a, b) = (fill(&self.picked), fill(&self.picked));
            div()
                .size_full()
                .track_focus(&self.focus)
                .child(
                    div().absolute().debug_selector(|| "button".into()).child(
                        Button::new("b")
                            .label("More")
                            .dropdown_menu(move |m, window, cx| a(m, window, cx)),
                    ),
                )
                .child(
                    div()
                        .id("row")
                        .debug_selector(|| "row".into())
                        .absolute()
                        .top(px(400.))
                        .size(px(40.))
                        .on_click(cx.listener(|this, _, _, _| this.presses += 1))
                        .context_menu(move |m, window, cx| b(m, window, cx)),
                )
        }
    }

    type Picked = Rc<Cell<&'static str>>;

    fn page(cx: &mut TestAppContext) -> (Entity<Page>, Picked, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
        });
        let picked = Picked::default();
        let seen = picked.clone();
        let (page, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            Page {
                picked: seen,
                presses: 0,
                focus,
            }
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        (page, picked, cx)
    }

    /// Whether a menu is open: it has the focus then.
    fn open(page: &Entity<Page>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| !page.read(cx).focus.is_focused(window))
    }

    #[gpui::test]
    fn the_keyboard_picks(cx: &mut TestAppContext) {
        let (page, picked, cx) = page(cx);
        click("button", cx);
        assert!(open(&page, cx));
        press("down", cx);
        press("enter", cx);
        assert_eq!(picked.get(), "open");
        assert!(!open(&page, cx), "the focus is back");
        // Up from the top goes to the bottom; what is disabled is passed by.
        click("button", cx);
        press("up", cx);
        press("space", cx);
        assert_eq!(picked.get(), "delete");
    }

    #[gpui::test]
    fn the_arrows_go_into_a_submenu_and_back(cx: &mut TestAppContext) {
        let (page, picked, cx) = page(cx);
        click("button", cx);
        for key in ["down", "down", "right", "down", "enter"] {
            press(key, cx);
        }
        assert_eq!(picked.get(), "month");
        assert!(!open(&page, cx));
        click("button", cx);
        for key in ["down", "down", "right", "left", "down", "enter"] {
            press(key, cx);
        }
        assert_eq!(picked.get(), "delete");
    }

    #[gpui::test]
    fn escape_closes_it(cx: &mut TestAppContext) {
        let (page, picked, cx) = page(cx);
        click("button", cx);
        press("escape", cx);
        assert!(!open(&page, cx));
        assert_eq!(picked.get(), "");
    }

    #[gpui::test]
    fn a_press_outside_only_closes_it(cx: &mut TestAppContext) {
        let (page, _, cx) = page(cx);
        click("button", cx);
        click("row", cx);
        assert!(!open(&page, cx));
        page.read_with(cx, |p, _| assert_eq!(p.presses, 0));
        // Its own button closes it too, rather than opening it again.
        click("button", cx);
        assert!(open(&page, cx));
        click("button", cx);
        assert!(!open(&page, cx));
    }

    #[gpui::test]
    fn a_right_click_opens_it_at_the_pointer(cx: &mut TestAppContext) {
        let (page, picked, cx) = page(cx);
        right_click("row", cx);
        assert!(open(&page, cx));
        // The heading is first, "open" under it.
        let at = cx.debug_bounds("row").unwrap().center();
        let at = at + point(px(30.), px(4. + 21. + 12.));
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(picked.get(), "open");
        assert!(!open(&page, cx));
    }

    #[gpui::test]
    fn a_right_click_elsewhere_opens_the_next_one(cx: &mut TestAppContext) {
        let (page, _, cx) = page(cx);
        click("button", cx);
        right_click("row", cx);
        assert!(open(&page, cx));
        press("escape", cx);
        assert!(!open(&page, cx), "only one was open");
    }

    #[gpui::test]
    fn the_pointer_works_a_submenu(cx: &mut TestAppContext) {
        let (page, picked, cx) = page(cx);
        right_click("row", cx);
        let row = cx.debug_bounds("row").unwrap().center();
        let none = Modifiers::none();
        // File 21, open 24.5, closed 24.5, line 9, then Sort.
        let sort = row + point(px(30.), px(4. + 21. + 49. + 9. + 12.));
        cx.simulate_mouse_move(sort, None, none);
        cx.run_until_parked();
        let day = sort + point(px(160.), px(0.));
        cx.simulate_mouse_move(day, None, none);
        cx.executor().advance_clock(SWITCH_AFTER * 2);
        cx.run_until_parked();
        cx.simulate_click(day, none);
        assert_eq!(picked.get(), "day");
        assert!(!open(&page, cx));
    }
}
