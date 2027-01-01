use super::*;
use crate::ui::testing::{click, press};
use gpui::{Modifiers, TestAppContext, VisualTestContext};

actions!(thumbi_input_tests, [OuterEnter, OuterEscape, OuterUp]);

struct Page {
    input: Entity<InputState>,
    bare: bool,
    disabled: bool,
    cleanable: bool,
    other: FocusHandle,
    told: Vec<String>,
    _sub: Subscription,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = Input::new(&self.input)
            .disabled(self.disabled)
            .cleanable(self.cleanable)
            .mask_toggle();
        div()
            .size_full()
            .key_context("Outer")
            .on_action(cx.listener(|p, _: &OuterEnter, _, _| p.told.push("outer enter".into())))
            .on_action(cx.listener(|p, _: &OuterEscape, _, _| p.told.push("outer escape".into())))
            .on_action(cx.listener(|p, _: &OuterUp, _, _| p.told.push("outer up".into())))
            .child(
                div()
                    .w(px(200.))
                    .debug_selector(|| "box".into())
                    .child(if self.bare { input.bare() } else { input }),
            )
            .child(div().track_focus(&self.other).size(px(20.)))
    }
}

type Made = fn(InputState) -> InputState;

/// A page with one box, which has the focus.
fn page(make: Made, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        cx.bind_keys([
            KeyBinding::new("enter", OuterEnter, Some("Outer")),
            KeyBinding::new("escape", OuterEscape, Some("Outer")),
            KeyBinding::new("up", OuterUp, Some("Outer")),
        ]);
        crate::ui::bind_keys(cx);
    });
    let (page, cx) = cx.add_window_view(move |window, cx| {
        window.activate_window();
        let input = cx.new(|cx| make(InputState::new(window, cx)));
        let _sub = cx.subscribe(&input, |p: &mut Page, _, ev: &InputEvent, _| {
            p.told.push(match ev {
                InputEvent::Change => "change".into(),
                InputEvent::PressEnter { shift } => format!("enter {shift}"),
                InputEvent::Focus => "focus".into(),
                InputEvent::Blur => "blur".into(),
            });
        });
        Page {
            input,
            bare: false,
            disabled: false,
            cleanable: false,
            other: cx.focus_handle(),
            told: Vec::new(),
            _sub,
        }
    });
    cx.run_until_parked();
    focus(&page, cx);
    told(&page, cx);
    (page, cx)
}

fn focus(page: &Entity<Page>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let input = page.read(cx).input.clone();
        input.update(cx, |s, cx| s.focus(window, cx));
    });
    cx.run_until_parked();
}

fn set(page: &Entity<Page>, text: &'static str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let input = page.read(cx).input.clone();
        input.update(cx, |s, cx| s.set_value(text, window, cx));
    });
    cx.run_until_parked();
}

fn value(page: &Entity<Page>, cx: &mut VisualTestContext) -> String {
    cx.run_until_parked();
    page.read_with(cx, |p, cx| p.input.read(cx).value().to_string())
}

fn selected(page: &Entity<Page>, cx: &mut VisualTestContext) -> String {
    cx.run_until_parked();
    page.read_with(cx, |p, cx| p.input.read(cx).edit.selected().to_string())
}

fn told(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.run_until_parked();
    page.update(cx, |p, _| std::mem::take(&mut p.told))
}

fn keys(keys: &[&str], cx: &mut VisualTestContext) {
    for key in keys {
        press(key, cx);
        cx.run_until_parked();
    }
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
}

fn put_on_clipboard(text: &str, cx: &mut VisualTestContext) {
    let item = ClipboardItem::new_string(text.into());
    cx.update(|_, cx| cx.write_to_clipboard(item));
}

/// Where the character at byte `at` begins, in the window.
fn spot(page: &Entity<Page>, at: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
    page.read_with(cx, |p, cx| {
        let s = p.input.read(cx);
        let place = s.drawn.place(s.to_shown(at));
        let middle = point(px(0.5), s.drawn.line_height / 2.);
        s.drawn.bounds.origin - s.scroll + place + middle
    })
}

fn press_at(at: Point<Pixels>, clicks: usize, modifiers: Modifiers, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count: clicks,
        first_mouse: false,
    });
    cx.run_until_parked();
}

fn let_go(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}

#[gpui::test]
fn it_tells_what_a_person_did(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "on", cx);
    assert!(told(&page, cx).is_empty(), "set_value is silent");
    cx.simulate_input("e");
    assert_eq!(value(&page, cx), "one");
    assert_eq!(told(&page, cx), ["change"]);
    // Return and Escape are also for the window it is in, Up for the list.
    keys(&["enter"], cx);
    assert_eq!(told(&page, cx), ["outer enter", "enter false"]);
    keys(&["shift-enter"], cx);
    assert_eq!(told(&page, cx), ["enter true"]);
    keys(&["escape", "up"], cx);
    assert_eq!(told(&page, cx), ["outer escape", "outer up"]);
    assert_eq!(value(&page, cx), "one");
}

#[gpui::test]
fn it_tells_when_it_is_left(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    cx.update(|window, cx| page.read(cx).other.clone().focus(window, cx));
    assert_eq!(told(&page, cx), ["blur"]);
    focus(&page, cx);
    assert_eq!(told(&page, cx), ["focus"]);
    cx.deactivate_window();
    assert_eq!(told(&page, cx), ["blur"]);
}

#[gpui::test]
fn its_own_menu_does_not_count_as_leaving(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "one", cx);
    crate::ui::testing::right_click("box", cx);
    assert!(told(&page, cx).is_empty());
    // Select All is the last of its items.
    keys(&["up", "enter"], cx);
    assert_eq!(selected(&page, cx), "one");
    assert!(told(&page, cx).is_empty());
}

#[gpui::test]
fn the_clipboard(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    put_on_clipboard("a\r\nb\n", cx);
    keys(&["secondary-v"], cx);
    assert_eq!(value(&page, cx), "ab", "one line has no line ends");
    keys(&["secondary-a", "secondary-c"], cx);
    assert_eq!(clipboard(cx).as_deref(), Some("ab"));
    keys(&["secondary-x"], cx);
    assert_eq!(value(&page, cx), "");
    keys(&["secondary-z"], cx);
    assert_eq!(value(&page, cx), "ab");
    keys(&["secondary-shift-z"], cx);
    assert_eq!(value(&page, cx), "");
}

#[gpui::test]
fn a_secret_stays_one(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s.masked(true), cx);
    put_on_clipboard("before", cx);
    cx.simulate_input("çok gizli");
    page.read_with(cx, |p, cx| {
        assert_eq!(p.input.read(cx).shown(), "•••••••••");
    });
    keys(&["secondary-a", "secondary-c", "secondary-x"], cx);
    assert_eq!(clipboard(cx).as_deref(), Some("before"));
    assert_eq!(value(&page, cx), "çok gizli");
    // The pointer finds the letter behind a dot.
    let at = spot(&page, 2, cx);
    press_at(at, 1, Modifiers::none(), cx);
    let_go(at, cx);
    cx.simulate_input("!");
    assert_eq!(value(&page, cx), "ç!ok gizli");
    // A word would say where the spaces are.
    press_at(at, 2, Modifiers::none(), cx);
    assert_eq!(selected(&page, cx), "ç!ok gizli");
}

#[gpui::test]
fn a_value_of_several_lines_keeps_them(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "a\r\nb", cx);
    cx.simulate_input("!");
    assert_eq!(value(&page, cx), "a\r\nb!");
}

#[gpui::test]
fn the_mouse_selects(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "one two three", cx);
    let (two, end) = (spot(&page, 4, cx), spot(&page, 13, cx));
    press_at(two, 1, Modifiers::none(), cx);
    let to = spot(&page, 7, cx);
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    assert_eq!(selected(&page, cx), "two");
    let_go(to, cx);
    cx.simulate_mouse_move(end, None, Modifiers::none());
    assert_eq!(selected(&page, cx), "two", "the button is up");
    // ⇧ reaches further.
    press_at(end, 1, Modifiers::shift(), cx);
    let_go(end, cx);
    assert_eq!(selected(&page, cx), "two three");
    // Twice is a word, and dragging then takes whole words, back too.
    press_at(two, 2, Modifiers::none(), cx);
    assert_eq!(selected(&page, cx), "two");
    let back = spot(&page, 1, cx);
    cx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
    assert_eq!(selected(&page, cx), "one two");
    let_go(back, cx);
    press_at(two, 3, Modifiers::none(), cx);
    assert_eq!(selected(&page, cx), "one two three");
}

#[gpui::test]
fn a_long_line_follows_the_caret(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    cx.simulate_input(&"word ".repeat(40));
    cx.run_until_parked();
    let seen = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, cx| {
            let s = p.input.read(cx);
            let x = s.drawn.place(s.edit.head()).x - s.scroll.x;
            (s.scroll.x, x >= px(0.) && x <= s.drawn.bounds.size.width)
        })
    };
    let (scroll, shows) = seen(cx);
    assert!(scroll > px(0.) && shows);
    keys(&["home"], cx);
    assert_eq!(seen(cx), (px(0.), true));
}

#[gpui::test]
fn several_lines(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s.auto_grow(2, 4), cx);
    let height = |cx: &mut VisualTestContext| cx.debug_bounds("box").unwrap().size.height;
    let two_rows = height(cx);
    cx.simulate_input("ab");
    told(&page, cx);
    keys(&["enter"], cx);
    assert_eq!(told(&page, cx), ["change", "enter false"]);
    cx.simulate_input("cdef");
    assert_eq!(
        (value(&page, cx).as_str(), height(cx)),
        ("ab\ncdef", two_rows)
    );
    // Up keeps to its column, over a shorter line too.
    keys(&["up", "down"], cx);
    cx.simulate_input("!");
    assert_eq!(value(&page, cx), "ab\ncdef!");
    keys(&["up"], cx);
    cx.simulate_input("?");
    assert_eq!(value(&page, cx), "ab?\ncdef!");
    // Up from the first row is its start. It is not for the list around it.
    told(&page, cx);
    keys(&["up"], cx);
    assert!(told(&page, cx).is_empty());
    cx.simulate_input(">");
    assert_eq!(value(&page, cx), ">ab?\ncdef!");
    // It grows, and no more than it may.
    set(&page, "1\n2\n3", cx);
    let three_rows = height(cx);
    set(&page, "1\n2\n3\n4\n5\n6\n7", cx);
    let most = height(cx);
    assert!(two_rows < three_rows && three_rows < most);
    assert_eq!(most - three_rows, three_rows - two_rows);
}

#[gpui::test]
fn a_wrapped_line_has_rows(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s.auto_grow(1, 9), cx);
    let text = "one two three four five six seven eight nine ten eleven twelve";
    set(&page, text, cx);
    let row = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, cx| {
            let s = p.input.read(cx);
            s.drawn.place(s.edit.head()).y / s.drawn.line_height
        })
    };
    keys(&["secondary-a", "left"], cx);
    assert_eq!(row(cx), 0.);
    // The end of the row, not of the line, and still on that row.
    keys(&["end"], cx);
    let first = page.read_with(cx, |p, cx| p.input.read(cx).edit.head());
    assert!(first > 0 && first < text.len());
    assert_eq!(row(cx), 0.);
    keys(&["down"], cx);
    assert_eq!(row(cx), 1.);
    keys(&["home"], cx);
    assert_eq!(row(cx), 1.);
}

#[gpui::test]
fn return_can_send_it(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s.auto_grow(2, 4).submit_on_enter(true), cx);
    cx.simulate_input("a");
    told(&page, cx);
    keys(&["enter"], cx);
    assert_eq!(told(&page, cx), ["outer enter", "enter false"]);
    keys(&["shift-enter"], cx);
    assert_eq!(told(&page, cx), ["change", "enter true"]);
    assert_eq!(value(&page, cx), "a\n");
}

#[gpui::test]
fn an_input_method_composes(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "a😀", cx);
    cx.update(|window, cx| {
        let input = page.read(cx).input.clone();
        input.update(cx, |s, cx| {
            s.replace_and_mark_text_in_range(None, "か", Some(1..1), window, cx);
            assert_eq!(s.marked_text_range(window, cx), Some(3..4));
            s.replace_and_mark_text_in_range(None, "かん", Some(2..2), window, cx);
            assert_eq!(s.edit.text(), "a😀かん");
            s.replace_text_in_range(None, "漢", window, cx);
            assert_eq!(s.edit.text(), "a😀漢");
            assert_eq!(s.marked_text_range(window, cx), None);
            s.step_back(false, cx);
            assert_eq!(s.edit.text(), "a😀");
        });
    });
}

#[gpui::test]
fn off_it_takes_nothing(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "one", cx);
    page.update(cx, |p, cx| {
        p.disabled = true;
        cx.notify();
    });
    cx.run_until_parked();
    click("box", cx);
    cx.simulate_input("x");
    keys(&["backspace"], cx);
    assert_eq!(value(&page, cx), "one");
}

#[gpui::test]
fn a_button_empties_it(cx: &mut TestAppContext) {
    let (page, cx) = page(|s| s, cx);
    set(&page, "one", cx);
    page.update(cx, |p, cx| {
        p.cleanable = true;
        cx.notify();
    });
    cx.run_until_parked();
    // At its right end, before the one that shows a secret.
    let end = cx.debug_bounds("box").unwrap().right_center();
    let at = end - point(px(1. + 10. + 14. + 6. + 7.), px(0.));
    cx.simulate_click(at, Modifiers::none());
    assert_eq!(value(&page, cx), "");
    assert_eq!(told(&page, cx), ["change"]);
    cx.simulate_input("two");
    assert_eq!(value(&page, cx), "two", "it still has the focus");
}
