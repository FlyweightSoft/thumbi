use std::cell::RefCell;

use super::{Control, Group, Item, Page, Settings, SettingsState, number_text};
use crate::ui::icon::IconName;
use crate::ui::testing::{click, press};
use gpui::prelude::*;
use gpui::{Context, Entity, SharedString, TestAppContext, VisualTestContext, Window, div, px};

thread_local! {
    /// What the settings below change: a size, a word, a choice, a switch.
    static KEPT: RefCell<(f64, String, String, bool)> = RefCell::default();
}

fn kept() -> (f64, String, String, bool) {
    KEPT.with_borrow(Clone::clone)
}

fn pages() -> Vec<Page> {
    let size = Control::number(
        "Size",
        10. ..=24.,
        2.,
        |_| kept().0,
        |v, _| KEPT.with_borrow_mut(|k| k.0 = v),
        13.,
    );
    let word = Control::text(
        "Word",
        |_| kept().1.into(),
        // (As the preferences do: an empty one is not taken.)
        |v, _| {
            let v = if v.is_empty() { "NULL" } else { &v };
            KEPT.with_borrow_mut(|k| k.1 = v.to_string());
        },
        "NULL",
    );
    let choice = Control::choice(
        "Mode",
        vec![
            ("Light".into(), "Light".into()),
            ("Dark".into(), "Dark".into()),
        ],
        |_| kept().2.into(),
        |v, _| KEPT.with_borrow_mut(|k| k.2 = v.to_string()),
        "Light",
    );
    let tall = || Control::drawn(|_, _| div().h(px(500.)));
    vec![
        Page::new("General", IconName::Settings2, "First").group(
            Group::new("Start")
                .item(Item::new("Size", size).about("How big"))
                .item(Item::new("Word", word)),
        ),
        Page::new("Looks", IconName::Palette, "Second")
            .group(
                Group::new("Theme")
                    .item(Item::new("Mode", choice))
                    .item(Item::new("Cards", tall()).wide()),
            )
            .group(Group::new("Text").item(Item::new("Space", tall()).about("Of letters"))),
    ]
}

struct Shown(Entity<SettingsState>);

impl Render for Shown {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(800.))
            .h(px(400.))
            .child(Settings::new(&self.0, pages()))
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<SettingsState>, &mut VisualTestContext) {
    KEPT.set((13., "NULL".into(), "Light".into(), false));
    cx.update(|cx| {
        crate::ui::input::bind_keys(cx);
        crate::ui::bind_keys(cx);
    });
    let (page, cx) = cx.add_window_view(|window, cx| {
        window.activate_window();
        Shown(cx.new(|cx| SettingsState::new(window, cx)))
    });
    cx.run_until_parked();
    (page.read_with(cx, |p, _| p.0.clone()), cx)
}

fn find(words: &str, state: &Entity<SettingsState>, cx: &mut VisualTestContext) {
    let search = state.read_with(cx, |s, _| s.search.clone());
    cx.update(|window, cx| {
        search.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    });
    cx.run_until_parked();
    match words {
        "" => press("backspace", cx),
        words => cx.simulate_input(words),
    }
    cx.run_until_parked();
}

fn type_number(text: &str, cx: &mut VisualTestContext) {
    click("field-Size", cx);
    press("secondary-a", cx);
    cx.simulate_input(text);
    cx.run_until_parked();
}

#[test]
fn numbers_read_as_they_were_set() {
    assert_eq!(number_text(13.1_f32 as f64), "13.1");
    assert_eq!(number_text(300.), "300");
}

#[gpui::test]
fn a_number_applies_as_it_is_typed(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    type_number("1", cx);
    assert_eq!(kept().0, 13., "no size yet");
    cx.simulate_input("8");
    cx.run_until_parked();
    assert_eq!(kept().0, 18.);
    press("up", cx);
    assert_eq!(kept().0, 20.);
    press("down", cx);
    press("down", cx);
    assert_eq!(kept().0, 16.);
}

#[gpui::test]
fn a_number_stays_in_its_range(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    type_number("99", cx);
    assert_eq!(kept().0, 13.);
    press("enter", cx);
    assert_eq!(kept().0, 24.);
    press("up", cx);
    assert_eq!(kept().0, 24.);
    // Not a number: what it was stays, and is shown again.
    type_number("abc", cx);
    press("enter", cx);
    press("down", cx);
    assert_eq!(kept().0, 22.);
}

#[gpui::test]
fn a_page_goes_back_to_its_defaults(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    assert!(cx.debug_bounds("reset-page").is_none());
    type_number("18", cx);
    click("reset-page", cx);
    cx.run_until_parked();
    assert_eq!(kept().0, 13.);
    // The field shows it too, though the cursor is still in it.
    press("up", cx);
    assert_eq!(kept().0, 15.);
}

#[gpui::test]
fn the_button_to_go_back_shows_only_when_there_is_a_change(cx: &mut TestAppContext) {
    let (state, cx) = open(cx);
    type_number("18", cx);
    assert!(cx.debug_bounds("reset-page").is_some());
    state.update(cx, |s, cx| s.go("Looks".into(), None, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("reset-page").is_none(), "another page");
}

#[gpui::test]
fn a_group_is_gone_to(cx: &mut TestAppContext) {
    let (state, cx) = open(cx);
    assert!(cx.debug_bounds("group-Theme").is_none());
    state.update(cx, |s, cx| s.fold(&"Looks".into(), cx));
    cx.run_until_parked();
    // From another page, to the end of a long one.
    click("go-Text", cx);
    cx.run_until_parked();
    let first = cx.debug_bounds("group-Theme").unwrap();
    let text = cx.debug_bounds("group-Text").unwrap();
    assert!(first.top() < px(0.));
    assert!(text.top() > px(40.) && text.top() < px(120.), "{text:?}");
    // The page's own line leads back to its top.
    click("page-Looks", cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-Theme").unwrap().top() > px(40.));
}

#[gpui::test]
fn the_keyboard_opens_a_page(cx: &mut TestAppContext) {
    let (state, cx) = open(cx);
    // The search, General, Looks.
    for _ in 0..3 {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.run_until_parked();
    press("enter", cx);
    state.read_with(cx, |s, _| assert_eq!(s.page, "Looks"));
}

#[gpui::test]
fn search_leaves_what_it_finds(cx: &mut TestAppContext) {
    let (state, cx) = open(cx);
    let shown = |cx: &mut VisualTestContext| {
        ["group-Start", "group-Theme", "group-Text"]
            .into_iter()
            .filter(|group| cx.debug_bounds(group).is_some())
            .collect::<Vec<_>>()
    };
    // By what a setting says, on another page than the open one.
    find("LETTERS", &state, cx);
    assert_eq!(shown(cx), ["group-Text"]);
    find("how big", &state, cx);
    assert_eq!(shown(cx), ["group-Start"]);
    find("looks", &state, cx);
    assert_eq!(shown(cx), ["group-Theme", "group-Text"]);
    find("zzz", &state, cx);
    assert!(shown(cx).is_empty());
    find("", &state, cx);
    assert_eq!(shown(cx), ["group-Start"]);
}

#[test]
fn a_group_found_by_name_keeps_all_of_it() {
    let found = |words: &str| -> Vec<SharedString> {
        (pages().into_iter().filter_map(|p| p.found(words)))
            .flat_map(|p| p.items().map(|i| i.title.clone()).collect::<Vec<_>>())
            .collect()
    };
    assert_eq!(found("theme"), ["Mode", "Cards"]);
    assert_eq!(found("mode"), ["Mode"]);
}
