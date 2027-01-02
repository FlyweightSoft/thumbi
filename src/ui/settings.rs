//! Pages of settings: the pages on the left with a search over all of them,
//! the one being read on the right. Each setting applies the moment it is
//! changed; a page that was changed has a button that puts it back.

use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, Role, ScrollHandle, SharedString, Stateful, Subscription,
    Window, div, point, px, transparent_black,
};

use super::button::Button;
use super::icon::{Icon, IconName};
use super::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use super::look::look;
use super::menu::PopupMenuItem;
use super::scrollbar::ScrollBar;
use super::split::{Split, SplitState};
use super::switch::Switch;
use super::theme::ActiveTheme as _;
use crate::theme::{RADIUS_MD, TextCaption as _};

/// Lists and text fields, and room for the longest theme name.
const FIELD: f32 = 200.;

type Get<T> = Rc<dyn Fn(&App) -> T>;
type Set<T> = Rc<dyn Fn(T, &mut App)>;
type Draw = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// What a setting is changed with, and the way back to its default.
pub struct Control {
    draw: Draw,
    changed: Get<bool>,
    reset: Rc<dyn Fn(&mut App)>,
}

impl Control {
    /// Anything, drawn by `draw`. Without a default until [`Self::on_reset`].
    pub fn drawn<E: IntoElement>(draw: impl Fn(&mut Window, &mut App) -> E + 'static) -> Self {
        Self {
            draw: Rc::new(move |window, cx| draw(window, cx).into_any_element()),
            changed: Rc::new(|_| false),
            reset: Rc::new(|_| {}),
        }
    }

    pub fn on_reset(
        mut self,
        changed: impl Fn(&App) -> bool + 'static,
        reset: impl Fn(&mut App) + 'static,
    ) -> Self {
        (self.changed, self.reset) = (Rc::new(changed), Rc::new(reset));
        self
    }

    fn with_default<T: Clone + PartialEq + 'static>(
        self,
        get: Get<T>,
        set: Set<T>,
        default: T,
    ) -> Self {
        let same = default.clone();
        self.on_reset(
            move |cx| get(cx) != same,
            move |cx| set(default.clone(), cx),
        )
    }

    /// Yes or no. `name`: what a screen reader calls it.
    pub fn switch(
        name: &'static str,
        get: impl Fn(&App) -> bool + 'static,
        set: impl Fn(bool, &mut App) + 'static,
        default: bool,
    ) -> Self {
        let (get, set): (Get<bool>, Set<bool>) = (Rc::new(get), Rc::new(set));
        let (now, flip) = (get.clone(), set.clone());
        Self::drawn(move |_, cx| {
            let flip = flip.clone();
            Switch::new(name, name, now(cx), move |on: &bool, _, cx| flip(*on, cx))
        })
        .with_default(get, set, default)
    }

    /// One of a few, each what is kept and what it is called.
    pub fn choice(
        name: &'static str,
        options: Vec<(SharedString, SharedString)>,
        get: impl Fn(&App) -> SharedString + 'static,
        set: impl Fn(SharedString, &mut App) + 'static,
        default: impl Into<SharedString>,
    ) -> Self {
        let (get, set): (Get<SharedString>, Set<SharedString>) = (Rc::new(get), Rc::new(set));
        let (now, choose) = (get.clone(), set.clone());
        Self::drawn(move |_, cx| {
            let chosen = now(cx);
            let (options, choose) = (options.clone(), choose.clone());
            // (One that is no longer offered is still what it is.)
            let label = (options.iter().find(|(value, _)| *value == chosen))
                .map_or(chosen.clone(), |(_, label)| label.clone());
            Button::new(name)
                .small()
                .outline()
                .w(px(FIELD))
                .justify_between()
                .label(label)
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let menu = menu.min_w(px(FIELD));
                    options.iter().fold(menu, |menu, (value, label)| {
                        let (pick, choose) = (value.clone(), choose.clone());
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(*value == chosen)
                                .on_click(move |_, _, cx| choose(pick.clone(), cx)),
                        )
                    })
                })
        })
        .with_default(get, set, default.into())
    }

    /// A number in `range`; the buttons beside it and the arrow keys go by
    /// `step`.
    pub fn number(
        name: &'static str,
        range: RangeInclusive<f64>,
        step: f64,
        get: impl Fn(&App) -> f64 + 'static,
        set: impl Fn(f64, &mut App) + 'static,
        default: f64,
    ) -> Self {
        let (get, set): (Get<f64>, Set<f64>) = (Rc::new(get), Rc::new(set));
        let (now, write) = (get.clone(), set.clone());
        let held = Held {
            get: Rc::new(move |cx| number_text(now(cx))),
            set: Rc::new(move |text, cx| {
                if let Ok(number) = text.trim().parse::<f64>() {
                    write(number, cx);
                }
            }),
            range: Some(range),
        };
        Self::drawn(move |_, _| Field {
            name,
            held: held.clone(),
            step,
        })
        .with_default(get, set, default)
    }

    /// Any words.
    pub fn text(
        name: &'static str,
        get: impl Fn(&App) -> SharedString + 'static,
        set: impl Fn(SharedString, &mut App) + 'static,
        default: impl Into<SharedString>,
    ) -> Self {
        let (get, set): (Get<SharedString>, Set<SharedString>) = (Rc::new(get), Rc::new(set));
        let held = Held {
            get: get.clone(),
            set: set.clone(),
            range: None,
        };
        Self::drawn(move |_, _| Field {
            name,
            held: held.clone(),
            step: 0.,
        })
        .with_default(get, set, default.into())
    }
}

/// (Two places are enough, and 13.1 as an f32 is not quite 13.1.)
fn number_text(number: f64) -> SharedString {
    ((number * 100.).round() / 100.).to_string().into()
}

/// The setting a field holds, as text.
#[derive(Clone)]
struct Held {
    get: Get<SharedString>,
    set: Set<SharedString>,
    /// Of a number.
    range: Option<RangeInclusive<f64>>,
}

/// A field for a setting, while it is on the screen.
struct Typed {
    input: Entity<InputState>,
    held: Held,
    /// The setting, as it was when this last wrote or showed it. What is
    /// being typed need not be it: the 1 of 14 is no size.
    seen: SharedString,
    _sub: Subscription,
}

impl Typed {
    fn new(held: Held, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let seen = (held.get)(cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(seen.clone()));
        let _sub = cx.subscribe_in(&input, window, |this, _, ev, window, cx| match ev {
            InputEvent::Change => this.typed(cx),
            InputEvent::Blur | InputEvent::PressEnter { .. } => this.step(0., window, cx),
            InputEvent::Focus => {}
        });
        Self {
            input,
            held,
            seen,
            _sub,
        }
    }

    fn number(&self, cx: &App) -> Option<f64> {
        let number: f64 = self.input.read(cx).value().trim().parse().ok()?;
        number.is_finite().then_some(number)
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        if let Some(range) = &self.held.range
            && !self.number(cx).is_some_and(|n| range.contains(&n))
        {
            return;
        }
        let text = self.input.read(cx).value();
        (self.held.set)(text, cx);
        self.seen = (self.held.get)(cx);
    }

    /// Settle on what was typed, a number the nearest it can be, and this
    /// much more.
    fn step(&mut self, by: f64, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(range), Some(number)) = (&self.held.range, self.number(cx)) {
            let to = (number + by).clamp(*range.start(), *range.end());
            (self.held.set)(number_text(to), cx);
        }
        self.show(window, cx);
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seen = (self.held.get)(cx);
        if self.input.read(cx).value() != self.seen {
            let seen = self.seen.clone();
            self.input
                .update(cx, |input, cx| input.set_value(seen, window, cx));
        }
    }
}

#[derive(IntoElement)]
struct Field {
    name: &'static str,
    held: Held,
    step: f64,
}

impl RenderOnce for Field {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (held, step) = (self.held, self.step);
        let typed = window.use_keyed_state(self.name, cx, |window, cx| {
            Typed::new(held.clone(), window, cx)
        });
        // Changed from elsewhere: put back to its default, say.
        if typed.read(cx).seen != (held.get)(cx) {
            typed.update(cx, |typed, cx| typed.show(window, cx));
        }
        let input = Input::new(&typed.read(cx).input).small();
        let Some(range) = held.range else {
            return div().w(px(FIELD)).child(input).into_any_element();
        };
        let (c, number) = (look(cx), typed.read(cx).number(cx));
        let button = |id, icon, tip, by: f64, stuck: bool| {
            let typed = typed.clone();
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).size(px(12.)))
                .tooltip(tip)
                .disabled(stuck)
                .on_click(move |_, window, cx| {
                    typed.update(cx, |typed, cx| typed.step(by, window, cx));
                })
        };
        let least = number.is_some_and(|n| n <= *range.start());
        let most = number.is_some_and(|n| n >= *range.end());
        let (up, down) = (typed.clone(), typed.clone());
        div()
            .id((self.name, 0usize))
            .role(Role::Group)
            .aria_label(self.name)
            .w(px(112.))
            .flex()
            .items_center()
            .rounded(c.radius)
            .border_1()
            .border_color(c.field_border)
            .bg(c.surface)
            .on_action(move |_: &MoveUp, window, cx| {
                up.update(cx, |typed, cx| typed.step(step, window, cx));
            })
            .on_action(move |_: &MoveDown, window, cx| {
                down.update(cx, |typed, cx| typed.step(-step, window, cx));
            })
            .child(button("less", IconName::Minus, "Less", -step, least))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || format!("field-{}", self.name))
                    .child(input.bare().h(px(20.)).text_center()),
            )
            .child(button("more", IconName::Plus, "More", step, most))
            .into_any_element()
    }
}

/// A setting: what it is, and what changes it.
pub struct Item {
    /// What it is found by, besides `about`.
    title: SharedString,
    about: SharedString,
    control: Control,
    /// The control is all there is to see.
    wide: bool,
}

impl Item {
    pub fn new(title: impl Into<SharedString>, control: Control) -> Self {
        Self {
            title: title.into(),
            about: SharedString::default(),
            control,
            wide: false,
        }
    }

    pub fn about(mut self, about: impl Into<SharedString>) -> Self {
        self.about = about.into();
        self
    }

    /// Nothing beside or above the control, which says itself what it is.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    fn draw(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let control = (self.control.draw)(window, cx);
        if self.wide {
            return control;
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_6()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(420.))
                    .flex()
                    .flex_col()
                    .child(div().text_sm().child(self.title.clone()))
                    .when(!self.about.is_empty(), |d| {
                        d.child(
                            div()
                                .text_caption()
                                .text_color(look(cx).muted)
                                .child(self.about.clone()),
                        )
                    }),
            )
            .child(div().flex_none().child(control))
            .into_any_element()
    }
}

/// Settings that belong together, in a card under their name.
pub struct Group {
    title: SharedString,
    items: Vec<Item>,
}

impl Group {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            items: Vec::new(),
        }
    }

    pub fn item(mut self, item: Item) -> Self {
        self.items.push(item);
        self
    }

    fn draw(&self, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
        let c = look(cx);
        let items: Vec<_> = (self.items.iter().enumerate())
            .map(|(ix, item)| {
                div()
                    .py(px(14.))
                    .when(ix > 0, |d| d.border_t_1().border_color(c.border))
                    .child(item.draw(window, cx))
            })
            .collect();
        let title = self.title.clone();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .pb(px(18.))
            .debug_selector(move || format!("group-{title}"))
            .child(super::caption(self.title.clone(), cx).mb(px(6.)))
            .child(
                div()
                    .px(px(14.))
                    .rounded(RADIUS_MD)
                    .border_1()
                    .border_color(c.border)
                    .children(items),
            )
    }
}

pub struct Page {
    title: SharedString,
    icon: IconName,
    about: SharedString,
    groups: Vec<Group>,
}

impl Page {
    pub fn new(
        title: impl Into<SharedString>,
        icon: IconName,
        about: impl Into<SharedString>,
    ) -> Self {
        Self {
            title: title.into(),
            icon,
            about: about.into(),
            groups: Vec::new(),
        }
    }

    pub fn group(mut self, group: Group) -> Self {
        self.groups.push(group);
        self
    }

    /// What of it is found by `words`: all of a page or group called that.
    fn found(mut self, words: &str) -> Option<Self> {
        let has = |text: &SharedString| text.to_lowercase().contains(words);
        if has(&self.title) {
            return Some(self);
        }
        for group in &mut self.groups {
            if !has(&group.title) {
                (group.items).retain(|item| has(&item.title) || has(&item.about));
            }
        }
        self.groups.retain(|group| !group.items.is_empty());
        (!self.groups.is_empty()).then_some(self)
    }

    fn items(&self) -> impl Iterator<Item = &Item> {
        self.groups.iter().flat_map(|group| &group.items)
    }
}

/// Which page is open. The window keeps it.
pub struct SettingsState {
    search: Entity<InputState>,
    page: SharedString,
    /// The group gone to, which is marked until you go elsewhere.
    group: Option<SharedString>,
    /// The pages that list their groups.
    unfolded: Vec<SharedString>,
    scroll: ScrollHandle,
    split: Entity<SplitState>,
    _sub: Subscription,
}

impl SettingsState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search…"));
        let _sub = cx.subscribe(&search, |this, _, ev, cx| {
            if *ev == InputEvent::Change {
                this.group = None;
                this.to_top();
                cx.notify();
            }
        });
        Self {
            search,
            page: SharedString::default(),
            group: None,
            unfolded: Vec::new(),
            scroll: ScrollHandle::new(),
            split: cx.new(|_| SplitState::default()),
            _sub,
        }
    }

    fn to_top(&self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Open a page, at one of its groups.
    fn go(
        &mut self,
        page: SharedString,
        group: Option<(usize, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        if self.page != page || group.is_none() {
            self.to_top();
        }
        self.page = page;
        if let Some((ix, _)) = &group {
            self.scroll.scroll_to_top_of_item(*ix);
        }
        self.group = group.map(|(_, title)| title);
        cx.notify();
    }

    /// Show a page, by its title.
    pub fn show(&mut self, page: &'static str, cx: &mut Context<Self>) {
        self.go(page.into(), None, cx);
    }

    fn fold(&mut self, page: &SharedString, cx: &mut Context<Self>) {
        match self.unfolded.iter().position(|title| title == page) {
            Some(ix) => drop(self.unfolded.remove(ix)),
            None => self.unfolded.push(page.clone()),
        }
        cx.notify();
    }
}

#[derive(IntoElement)]
pub struct Settings {
    state: Entity<SettingsState>,
    pages: Vec<Page>,
}

impl Settings {
    pub fn new(state: &Entity<SettingsState>, pages: Vec<Page>) -> Self {
        Self {
            state: state.clone(),
            pages,
        }
    }
}

/// A line of the list on the left.
fn row(
    id: SharedString,
    label: SharedString,
    on: bool,
    go: impl Fn(&mut App) + 'static,
    cx: &App,
) -> Stateful<gpui::Div> {
    let (c, accent) = (look(cx), cx.theme().list_active);
    let name = id.clone();
    div()
        .id(id)
        .debug_selector(move || name.to_string())
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(on)
        .flex_none()
        .h(px(25.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(RADIUS_MD)
        .border_1()
        .border_color(transparent_black())
        .text_sm()
        .when(on, |d| d.bg(accent))
        .when(!on, |d| d.hover(|s| s.bg(c.text.opacity(0.05))))
        .focusable()
        .tab_index(0)
        .focus_visible(|s| s.border_color(c.ring))
        .on_click(move |_, _, cx| go(cx))
}

impl Settings {
    fn side(&self, open: Option<&SharedString>, searching: bool, cx: &App) -> AnyElement {
        let (c, state) = (look(cx), self.state.read(cx));
        let mut rows = Vec::new();
        for page in &self.pages {
            let title = page.title.clone();
            let several = page.groups.len() > 1 && !searching;
            let unfolded = several && state.unfolded.contains(&title);
            let on = open == Some(&title);
            let (go, to) = (self.state.clone(), title.clone());
            let (fold, which) = (self.state.clone(), title.clone());
            let arrow = match unfolded {
                true => IconName::ChevronDown,
                false => IconName::ChevronRight,
            };
            rows.push(
                row(
                    format!("page-{title}").into(),
                    title.clone(),
                    on && (state.group.is_none() || !unfolded),
                    move |cx| go.update(cx, |s, cx| s.go(to.clone(), None, cx)),
                    cx,
                )
                .child(Icon::new(page.icon).size(px(13.)))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .when(several, |d| {
                    d.child(
                        Button::new(SharedString::from(format!("fold-{title}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(arrow).size(px(12.)))
                            .tooltip(if unfolded {
                                "Hide Groups"
                            } else {
                                "Show Groups"
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                fold.update(cx, |s, cx| s.fold(&which, cx));
                            }),
                    )
                })
                .into_any_element(),
            );
            if unfolded {
                let groups = page.groups.iter().enumerate().map(|(ix, group)| {
                    let (go, page, to) = (self.state.clone(), title.clone(), group.title.clone());
                    row(
                        format!("go-{to}").into(),
                        to.clone(),
                        on && state.group.as_ref() == Some(&to),
                        move |cx| {
                            let to = Some((ix, to.clone()));
                            go.update(cx, |s, cx| s.go(page.clone(), to, cx));
                        },
                        cx,
                    )
                    .child(div().min_w_0().truncate().child(group.title.clone()))
                });
                rows.push(
                    div()
                        .ml(px(12.))
                        .pl(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .border_l_1()
                        .border_color(c.border)
                        .children(groups)
                        .into_any_element(),
                );
            }
        }
        div()
            .size_full()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .child(super::search_input_dense(&state.search, cx)),
            )
            .child(
                div()
                    .id("pages")
                    .role(Role::TabList)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(rows),
            )
            .into_any_element()
    }
}

/// The page being read.
fn page(page: &Page, scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let back: Vec<_> = (page.items().map(|item| &item.control))
        .filter(|control| (control.changed)(cx))
        .map(|control| control.reset.clone())
        .collect();
    let groups: Vec<_> = (page.groups.iter())
        .map(|group| group.draw(window, cx))
        .collect();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            super::hero(
                super::icon_tile(page.icon, None, cx),
                page.title.clone(),
                page.about.clone(),
                cx,
            )
            .flex_none()
            .px(px(14.))
            .pt(px(16.))
            .pb(px(10.))
            .when(!back.is_empty(), |d| {
                d.child(
                    super::icon_button("reset-page", IconName::Undo2, "Reset Page to Defaults")
                        .debug_selector(|| "reset-page".into())
                        .on_click(move |_, _, cx| back.iter().for_each(|reset| reset(cx))),
                )
            }),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        // (Its own fields, also when another page has such.)
                        .id(page.title.clone())
                        .size_full()
                        .px(px(14.))
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .flex()
                        .flex_col()
                        .children(groups),
                )
                .child(ScrollBar::new("page-bar", scroll)),
        )
        .into_any_element()
}

impl RenderOnce for Settings {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let (scroll, split) = (state.scroll.clone(), state.split.clone());
        let words = state.search.read(cx).value().trim().to_lowercase();
        let searching = !words.is_empty();
        if searching {
            self.pages = (self.pages.into_iter())
                .filter_map(|page| page.found(&words))
                .collect();
        }
        // (The first, when the one that is open has nothing that was asked.)
        let open = (self.pages.iter())
            .find(|page| page.title == state.page)
            .or(self.pages.first());
        let main = match open {
            Some(open) => page(open, &scroll, window, cx),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(look(cx).muted)
                .child("No settings found")
                .into_any_element(),
        };
        let side = self.side(open.map(|page| &page.title), searching, cx);
        Split::new(&split, main)
            .left(px(250.), px(180.)..px(360.), side)
            .main_min(px(300.))
    }
}

#[cfg(test)]
mod tests;
