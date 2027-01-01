//! Choosing one of a list: a field that shows the choice and opens the list
//! under itself. A long list is [`SelectState::searchable`]: it has a box to
//! type in. Rows are drawn only when they show, so hundreds are fine.
//!
//! The arrows move through it, Return picks, Escape leaves it as it was.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyBinding, MouseButton,
    MouseDownEvent, Pixels, Role, ScrollStrategy, SharedString, StyleRefinement, Subscription,
    UniformListScrollHandle, Window, actions, div, px, rems, svg, uniform_list,
};

use super::input::{InputEvent, InputState};
use super::look::{caret_icon, check_icon, look, ui_font};
use super::place::{Placed, Side};

actions!(
    thumbi_select,
    [SelectUp, SelectDown, SelectPick, SelectClose]
);

const CONTEXT: &str = "ThumbiSelect";
/// Rows shown before it scrolls.
const SHOWN: usize = 10;
/// In rems, as a menu's.
const ROW: f32 = 1.75;

pub fn bind_keys(cx: &mut App) {
    // (Both: the box to type in would keep these keys for itself.)
    for on in [CONTEXT, "ThumbiSelect > Input"] {
        cx.bind_keys([
            KeyBinding::new("up", SelectUp, Some(on)),
            KeyBinding::new("down", SelectDown, Some(on)),
            KeyBinding::new("enter", SelectPick, Some(on)),
            KeyBinding::new("escape", SelectClose, Some(on)),
        ]);
    }
    cx.bind_keys([KeyBinding::new("space", SelectPick, Some(CONTEXT))]);
    // (A space typed in that box is a space.)
    cx.bind_keys([KeyBinding::new(
        "space",
        gpui::NoAction {},
        Some("ThumbiSelect > Input"),
    )]);
}

/// Told when a row is picked, also when it is the one it already was.
pub struct Chosen(pub SharedString);

pub struct SelectState {
    items: Vec<SharedString>,
    selected: Option<usize>,
    /// The items that fit what was typed.
    matches: Vec<usize>,
    /// The highlighted one of `matches`.
    at: usize,
    search: Option<Entity<InputState>>,
    open: bool,
    focus: FocusHandle,
    /// What had the focus before it opened.
    back: Option<FocusHandle>,
    scroll: UniformListScrollHandle,
    field: Rc<Cell<Bounds<Pixels>>>,
    left: Option<Subscription>,
    _typed: Option<Subscription>,
}

impl EventEmitter<Chosen> for SelectState {}

impl SelectState {
    pub fn new(items: Vec<SharedString>, selected: Option<usize>, cx: &mut Context<Self>) -> Self {
        Self {
            matches: (0..items.len()).collect(),
            items,
            selected,
            at: 0,
            search: None,
            open: false,
            focus: cx.focus_handle(),
            back: None,
            scroll: UniformListScrollHandle::new(),
            field: Rc::default(),
            left: None,
            _typed: None,
        }
    }

    pub fn searchable(mut self, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        self._typed = Some(cx.subscribe(&search, |this, _, ev, cx| {
            if let InputEvent::Change = ev {
                this.refilter(cx);
            }
        }));
        self.search = Some(search);
        self
    }

    pub fn value(&self) -> Option<&SharedString> {
        self.items.get(self.selected?)
    }

    /// Show `value` as the choice, without telling anyone.
    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        self.selected = self.items.iter().position(|i| i.as_ref() == value);
        cx.notify();
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        self.back = window.focused(cx);
        if let Some(search) = self.search.clone() {
            search.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        } else {
            self.focus.focus(window, cx);
        }
        self.refilter(cx);
        self.left = Some(cx.on_focus_out(&self.focus, window, |this, _, window, cx| {
            this.close(window, cx);
        }));
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.left = None;
        let back = self.back.take();
        if self.focus.contains_focused(window, cx) {
            match back {
                Some(back) => back.focus(window, cx),
                None => window.blur(cx),
            }
        }
        cx.notify();
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = match &self.search {
            Some(search) => search.read(cx).value().trim().to_lowercase(),
            None => String::new(),
        };
        // What starts with it before what only contains it.
        let (mut starts, mut contains) = (Vec::new(), Vec::new());
        for (ix, item) in self.items.iter().enumerate() {
            let item = item.to_lowercase();
            if item.starts_with(&query) {
                starts.push(ix);
            } else if item.contains(&query) {
                contains.push(ix);
            }
        }
        starts.append(&mut contains);
        self.matches = starts;
        self.at = match self.selected {
            Some(s) if query.is_empty() => s,
            _ => 0,
        };
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Center);
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.at = if down { self.at + 1 } else { self.at + n - 1 } % n;
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn pick(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&ix) = self.matches.get(row) else {
            return;
        };
        self.selected = Some(ix);
        // (First, as who is told may put the focus somewhere itself.)
        self.close(window, cx);
        cx.emit(Chosen(self.items[ix].clone()));
    }

    fn rows(
        this: &Entity<Self>,
        range: std::ops::Range<usize>,
        cx: &App,
    ) -> Vec<impl IntoElement + use<>> {
        let c = look(cx);
        let s = this.read(cx);
        range
            .filter_map(|row| Some((row, *s.matches.get(row)?)))
            .map(|(row, ix)| {
                let (over, pick) = (this.clone(), this.clone());
                let chosen = s.selected == Some(ix);
                div()
                    .id(row)
                    .role(Role::ListBoxOption)
                    .aria_label(s.items[ix].clone())
                    .aria_selected(chosen)
                    .w_full()
                    .h(rems(ROW))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded((c.radius - px(2.)).max(px(0.)))
                    .when(row == s.at, |d| d.bg(c.text.opacity(0.1)))
                    .child(div().flex_none().size(px(14.)).when(chosen, |d| {
                        let check = svg().path(check_icon()).size(px(14.));
                        d.child(check.text_color(c.text.opacity(0.8)))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(s.items[ix].clone()),
                    )
                    .on_mouse_move(move |_, _, cx| {
                        if over.read(cx).at != row {
                            over.update(cx, |s, cx| {
                                s.at = row;
                                cx.notify();
                            });
                        }
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        pick.update(cx, |s, cx| s.pick(row, window, cx));
                    })
            })
            .collect()
    }

    fn panel(
        this: &Entity<Self>,
        width: Option<Pixels>,
        window: &Window,
        cx: &mut App,
    ) -> Option<Placed> {
        let s = this.read(cx);
        if !s.open {
            return None;
        }
        let c = look(cx);
        let n = s.matches.len();
        let height = window.rem_size() * ROW * n.min(SHOWN) as f32;
        let (focus, scroll, field) = (s.focus.clone(), s.scroll.clone(), s.field.clone());
        let search = s.search.clone().map(|s| super::search_input_dense(&s, cx));
        let list = this.clone();
        let list = uniform_list("rows", n, move |range, _, cx| Self::rows(&list, range, cx))
            .track_scroll(&scroll)
            .w_full()
            .h(height);
        let on = |f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| this.update(cx, |s, cx| f(s, window, cx))
        };
        let up = on(|s, _, cx| s.step(false, cx));
        let down = on(|s, _, cx| s.step(true, cx));
        let pick = on(|s, window, cx| s.pick(s.at, window, cx));
        let close = on(|s, window, cx| s.close(window, cx));
        let (outside, on_field) = (close.clone(), field.clone());
        let panel = div()
            .id("select-list")
            .role(Role::ListBox)
            .occlude()
            .track_focus(&focus)
            .key_context(CONTEXT)
            .on_action(move |_: &SelectUp, window, cx| up(window, cx))
            .on_action(move |_: &SelectDown, window, cx| down(window, cx))
            .on_action(move |_: &SelectPick, window, cx| pick(window, cx))
            .on_action(move |_: &SelectClose, window, cx| close(window, cx))
            .on_mouse_down_out(move |ev: &MouseDownEvent, window, cx| {
                // (Else that press on its field opens it again.)
                if on_field.get().contains(&ev.position) {
                    cx.stop_propagation();
                }
                outside(window, cx);
            })
            .map(|d| match width {
                Some(width) => d.w(width),
                None => d.w_full().min_w(px(100.)),
            })
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(4.))
            .bg(c.raised)
            .text_color(c.raised_text)
            .border_1()
            .border_color(c.border)
            .rounded(c.radius)
            .shadow_lg()
            // (Not the style of its field: in a grid that is the table's.)
            .font_family(ui_font(cx))
            .font_weight(FontWeight::NORMAL)
            .text_sm()
            .text_left()
            .whitespace_nowrap()
            .children(search)
            .map(|d| match n {
                0 => d.child(div().p(px(8.)).text_color(c.muted).child("No match")),
                _ => d.child(list),
            });
        let under = Side::Below { end: false };
        Some(Placed::new(under, panel).parent_wide().parent_at(field))
    }
}

/// The field. As wide as what it is in, unless its caller says.
#[derive(IntoElement)]
pub struct Select {
    state: Entity<SelectState>,
    style: StyleRefinement,
    small: bool,
    bare: bool,
    list_width: Option<Pixels>,
}

impl Select {
    pub fn new(state: &Entity<SelectState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            small: false,
            bare: false,
            list_width: None,
        }
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// Without an edge of its own, in something that has one: a grid's cell.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Else the list is as wide as the field.
    pub fn list_width(mut self, width: Pixels) -> Self {
        self.list_width = Some(width);
        self
    }
}

impl Styled for Select {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = look(cx);
        let value = self.state.read(cx).value().cloned();
        let open = self.state.read(cx).open;
        let panel = SelectState::panel(&self.state, self.list_width, window, cx);
        let state = self.state;
        let mut field = div()
            .id(("select", state.entity_id()))
            .role(Role::ComboBox)
            .aria_expanded(open)
            .when_some(value.clone(), |d, value| d.aria_value(value))
            .flex()
            .items_center()
            .gap(px(4.))
            .w_full()
            .min_w_0()
            .h(rems(if self.small { 1.5 } else { 2. }))
            .text_sm()
            .when(!self.bare, |d| {
                d.px(px(8.))
                    .bg(c.surface)
                    .border_1()
                    .border_color(if open { c.ring } else { c.field_border })
                    .rounded(c.radius)
                    .hover(|s| s.bg(c.text.opacity(0.04)))
                    .focus_visible(|s| s.border_color(c.ring))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(value.is_none(), |d| d.text_color(c.muted))
                    .child(value.unwrap_or_else(|| "Choose…".into())),
            )
            .child(
                svg()
                    .path(caret_icon())
                    .flex_none()
                    .size(px(12.))
                    .text_color(c.muted),
            )
            .focusable()
            .tab_index(0)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                state.update(cx, |s, cx| match s.open {
                    true => s.close(window, cx),
                    false => s.open(window, cx),
                });
            })
            .children(panel);
        field.style().refine(&self.style);
        field
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::{click, press};
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    struct Page {
        select: Entity<SelectState>,
        chosen: Vec<SharedString>,
        focus: FocusHandle,
        _sub: Subscription,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.focus)
                .child(
                    div()
                        .absolute()
                        .w(px(200.))
                        .debug_selector(|| "field".into())
                        .child(Select::new(&self.select)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(500.))
                        .size(px(40.))
                        .debug_selector(|| "outside".into()),
                )
        }
    }

    fn page(searchable: bool, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::input::bind_keys(cx);
            bind_keys(cx);
        });
        cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            let items = ["Prefer", "Disable", "Require"].map(SharedString::from);
            let select = cx.new(|cx| {
                let s = SelectState::new(items.into(), Some(0), cx);
                if searchable {
                    s.searchable(window, cx)
                } else {
                    s
                }
            });
            let _sub = cx.subscribe(&select, |this: &mut Page, _, ev: &Chosen, _| {
                this.chosen.push(ev.0.clone());
            });
            Page {
                select,
                chosen: Vec::new(),
                focus,
                _sub,
            }
        })
    }

    fn open(page: &Entity<Page>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        page.read_with(cx, |p, cx| p.select.read(cx).open)
    }

    fn chosen(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<SharedString> {
        page.read_with(cx, |p, _| p.chosen.clone())
    }

    fn focus_is_back(page: &Entity<Page>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| page.read(cx).focus.is_focused(window))
    }

    #[gpui::test]
    fn the_keyboard_picks(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        click("field", cx);
        assert!(open(&page, cx));
        press("down", cx);
        press("enter", cx);
        assert_eq!(chosen(&page, cx), ["Disable"]);
        assert!(!open(&page, cx));
        assert!(focus_is_back(&page, cx));
        // It opens on the choice, and up from the top goes to the bottom.
        click("field", cx);
        press("up", cx);
        press("up", cx);
        press("space", cx);
        assert_eq!(chosen(&page, cx), ["Disable", "Require"]);
    }

    #[gpui::test]
    fn the_mouse_picks(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        click("field", cx);
        // The second row, under the field.
        let rem = cx.update(|window, _| window.rem_size());
        let below = cx.debug_bounds("field").unwrap().bottom_left();
        let row = below + point(px(60.), px(9.) + rem * ROW * 1.5);
        cx.simulate_click(row, Modifiers::none());
        assert_eq!(chosen(&page, cx), ["Disable"]);
        assert!(!open(&page, cx));
    }

    #[gpui::test]
    fn it_closes_without_a_choice(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        click("field", cx);
        press("escape", cx);
        assert!(!open(&page, cx));
        assert!(focus_is_back(&page, cx));
        for press_on in ["outside", "field"] {
            click("field", cx);
            assert!(open(&page, cx));
            click(press_on, cx);
            assert!(!open(&page, cx), "{press_on}");
        }
        assert!(chosen(&page, cx).is_empty());
    }

    #[gpui::test]
    fn typing_narrows_it(cx: &mut TestAppContext) {
        let (page, cx) = page(true, cx);
        click("field", cx);
        cx.simulate_input("RE");
        // "Require" starts with it, "Prefer" has it inside.
        page.read_with(cx, |p, cx| assert_eq!(p.select.read(cx).matches, [2, 0]));
        press("down", cx);
        press("up", cx);
        press("enter", cx);
        assert_eq!(chosen(&page, cx), ["Require"]);
        assert!(focus_is_back(&page, cx));
        // What was typed is gone the next time.
        click("field", cx);
        page.read_with(cx, |p, cx| assert_eq!(p.select.read(cx).matches.len(), 3));
        cx.simulate_input("z z");
        page.read_with(cx, |p, cx| {
            let search = p.select.read(cx).search.as_ref().unwrap();
            assert_eq!(search.read(cx).value(), "z z", "a space is typed");
        });
        press("enter", cx);
        assert!(open(&page, cx), "nothing to pick");
        press("escape", cx);
        assert!(!open(&page, cx));
    }

    #[gpui::test]
    fn set_value_tells_nobody(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        page.update(cx, |p, cx| {
            p.select.update(cx, |s, cx| s.set_value("Require", cx))
        });
        cx.run_until_parked();
        page.read_with(cx, |p, cx| {
            assert_eq!(p.select.read(cx).value().unwrap(), "Require")
        });
        assert!(chosen(&page, cx).is_empty());
    }
}
