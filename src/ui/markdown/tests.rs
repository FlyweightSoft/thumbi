use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Context, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    Window, div, point, px, size,
};

use super::{Markdown, MarkdownText, word};

struct Page {
    text: Entity<Markdown>,
    scroll: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = MarkdownText::new(&self.text).fade();
        div().size_full().child(match self.scroll {
            true => text.scroll(px(0.), px(0.)),
            false => text,
        })
    }
}

fn page<'a>(
    source: &str,
    scroll: bool,
    cx: &'a mut TestAppContext,
) -> (Entity<Markdown>, &'a mut VisualTestContext) {
    cx.update(super::bind_keys);
    let (page, cx) = cx.add_window_view(|_, cx| Page {
        text: match scroll {
            true => cx.new(|cx| Markdown::open(source, cx)),
            false => cx.new(|cx| Markdown::new(source, cx)),
        },
        scroll,
    });
    cx.simulate_resize(size(px(400.), px(300.)));
    cx.run_until_parked();
    (page.read_with(cx, |p, _| p.text.clone()), cx)
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("nothing".into()));
    cx.simulate_keystrokes("secondary-c");
    cx.read_from_clipboard().and_then(|item| item.text())
}

const TOP: Point<Pixels> = Point {
    x: px(0.),
    y: px(2.),
};

#[gpui::test]
fn it_is_selected_and_copied(cx: &mut TestAppContext) {
    let source = "One **two**\n\n2. three\n3. four\n\n|a|b|\n|-|-|\n|c|d|";
    let (_, cx) = page(source, false, cx);
    drag(TOP, point(px(399.), px(299.)), cx);
    let all = "One two\n\n2. three\n3. four\n\na\tb\nc\td";
    assert_eq!(copied(cx).as_deref(), Some(all));
    // A click takes the selection away.
    drag(TOP, TOP, cx);
    assert_eq!(copied(cx).as_deref(), Some("nothing"));
    cx.simulate_keystrokes("secondary-a");
    assert_eq!(copied(cx).as_deref(), Some(all));
    // Backwards, from the second letter of the list on.
    drag(point(px(399.), px(2.)), TOP, cx);
    assert_eq!(copied(cx).as_deref(), Some("One two"));
}

#[gpui::test]
fn only_web_links_open(cx: &mut TestAppContext) {
    let source = "[file](file:///etc/passwd)\n\n[web](https://a.b)";
    let (text, cx) = page(source, false, cx);
    drag(point(px(4.), px(5.)), point(px(4.), px(5.)), cx);
    assert!(text.read_with(cx, |t, _| t.link((0, 1))).is_some());
    assert_eq!(cx.opened_url(), None);
    let second = point(px(4.), px(40.));
    drag(second, second, cx);
    assert_eq!(cx.opened_url().as_deref(), Some("https://a.b"));
}

#[gpui::test]
fn what_comes_last_fades_in(cx: &mut TestAppContext) {
    let (text, cx) = page("One ", false, cx);
    let fading = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        text.read_with(cx, |t, _| {
            t.fresh.iter().map(|(at, _)| *at).collect::<Vec<_>>()
        })
    };
    assert_eq!(fading(cx), [0]);
    cx.executor().advance_clock(Duration::from_millis(200));
    text.update(cx, |t, cx| t.push_str("two", cx));
    assert_eq!(fading(cx), [0, 3]);
    cx.executor().advance_clock(Duration::from_millis(200));
    assert_eq!(fading(cx), [3]);
    cx.executor().advance_clock(Duration::from_millis(200));
    assert!(fading(cx).is_empty());
    // A mark that is completed makes the text shorter.
    for more in [" **b", "**", " 🙂 <b", ">é"] {
        text.update(cx, |t, cx| t.push_str(more, cx));
        fading(cx);
    }
}

#[gpui::test]
fn a_long_file_scrolls(cx: &mut TestAppContext) {
    let source: String = (0..500).map(|n| format!("Part {n}\n\n")).collect();
    let (text, cx) = page(&source, true, cx);
    assert_eq!(text.read_with(cx, |t, _| t.list.item_count()), 500);
    drag(TOP, point(px(399.), px(4.)), cx);
    assert_eq!(copied(cx).as_deref(), Some("Part 0"));
    cx.simulate_keystrokes("secondary-a");
    assert_eq!(copied(cx).as_deref(), Some(source.trim_end()));
}

#[test]
fn words() {
    assert_eq!(word("one user_id", 6), 4..11);
    assert_eq!(word("", 0), 0..0);
}

#[gpui::test]
fn code_has_a_chip_on_every_line_it_is_on(cx: &mut TestAppContext) {
    let chips = |source: &str, cx: &mut TestAppContext| {
        let (_, cx) = page(source, false, cx);
        let quads = cx.update(|window, _| window.painted_quads());
        let round = quads.iter().filter(|q| q.corner_radii.top_left.0 > 0.);
        round.map(|q| q.bounds).collect::<Vec<_>>()
    };
    assert!(chips("a", cx).is_empty());
    assert_eq!(chips("`a` b `c`", cx).len(), 2);
    let long = chips(&format!("`{}`", "long code ".repeat(20)), cx);
    assert!(long.len() > 2);
    for lines in long.windows(2) {
        assert!(lines[0].bottom() < lines[1].top());
        assert!(lines[1].size.width.0 > 0.);
    }
}
