use super::*;
use crate::ui::testing::press;
use anyhow::Result;
use gpui::{MouseUpEvent, TestAppContext, VisualTestContext};
use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, TextEdit};

actions!(thumbi_editor_tests, [OuterUndo, OuterEscape]);

struct Page {
    editor: Entity<EditorState>,
    told: Vec<&'static str>,
    _sub: Subscription,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .key_context("Outer")
            .on_action(cx.listener(|p, _: &Undo, _, _| p.told.push("outer undo")))
            .on_action(cx.listener(|p, _: &OuterEscape, _, _| p.told.push("outer escape")))
            .child(
                div()
                    .w(px(400.))
                    .h(px(176.))
                    .child(Editor::new(&self.editor)),
            )
    }
}

/// A page with one editor of SQL, which has the focus.
fn page(cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.bind_keys([KeyBinding::new("escape", OuterEscape, Some("Outer"))]);
        input::bind_keys(cx);
        crate::ui::bind_keys(cx);
    });
    let (page, cx) = cx.add_window_view(|window, cx| {
        window.activate_window();
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
        let _sub = cx.subscribe(&editor, |p: &mut Page, _, ev: &EditorEvent, _| {
            p.told.push(match ev {
                EditorEvent::Change => "change",
                EditorEvent::Blur => "blur",
            });
        });
        Page {
            editor,
            told: Vec::new(),
            _sub,
        }
    });
    cx.run_until_parked();
    (page, cx)
}

fn with<R>(
    page: &Entity<Page>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>) -> R,
) -> R {
    let out = cx.update(|window, cx| {
        let editor = page.read(cx).editor.clone();
        editor.update(cx, |s, cx| f(s, window, cx))
    });
    cx.run_until_parked();
    out
}

fn set(page: &Entity<Page>, text: &str, select: Range<usize>, cx: &mut VisualTestContext) {
    with(page, cx, |s, window, cx| {
        s.set_value(text.to_string(), window, cx);
        s.focus(window, cx);
        s.set_selected_range(select, cx);
    });
    page.update(cx, |p, _| p.told.clear());
}

/// Keys; what begins with `'` is typed.
fn keys(keys: &[&str], cx: &mut VisualTestContext) {
    for key in keys {
        match key.strip_prefix('\'') {
            Some(text) => cx.simulate_input(text),
            None => press(key, cx),
        }
        cx.run_until_parked();
    }
}

fn now(page: &Entity<Page>, cx: &mut VisualTestContext) -> (String, Range<usize>) {
    with(page, cx, |s, _, _| {
        (s.text().to_string(), s.selected_range())
    })
}

fn told(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    page.update(cx, |p, _| std::mem::take(&mut p.told))
}

type Case<'a> = (&'a str, Range<usize>, &'a [&'a str], &'a str, Range<usize>);

fn check(cases: &[Case], cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    for (text, select, pressed, expected, selected) in cases {
        set(&page, text, select.clone(), cx);
        keys(pressed, cx);
        let (text_now, at) = now(&page, cx);
        assert_eq!(
            (text_now.as_str(), at),
            (*expected, selected.clone()),
            "{text:?} {select:?} {pressed:?}"
        );
    }
}

#[gpui::test]
fn brackets_and_quotes_come_in_pairs(cx: &mut TestAppContext) {
    check(
        &[
            ("", 0..0, &["'("], "()", 1..1),
            ("", 0..0, &["'(", "')"], "()", 2..2),
            ("", 0..0, &["'(", "backspace"], "", 0..0),
            ("", 0..0, &["'(", "secondary-z"], "", 0..0),
            ("", 0..0, &["''"], "''", 1..1),
            ("", 0..0, &["''", "''"], "''", 2..2),
            ("", 0..0, &["'\""], "\"\"", 1..1),
            (" x", 0..0, &["'{"], "{} x", 1..1),
            (")", 0..0, &["'["], "[])", 1..1),
            // Not before a word, nor in one; not in place of something.
            ("abc", 0..0, &["'("], "(abc", 1..1),
            ("don", 3..3, &["''"], "don'", 4..4),
            ("abc", 0..3, &["'("], "(", 1..1),
            // (As in SQL: a quote in a text.)
            (
                "",
                0..0,
                &["''", "'i", "''", "''", "'s", "''"],
                "'i''s'",
                6..6,
            ),
        ],
        cx,
    );
}

#[gpui::test]
fn a_new_line_is_as_far_in(cx: &mut TestAppContext) {
    check(
        &[
            ("  ab", 4..4, &["enter"], "  ab\n  ", 7..7),
            ("  (", 3..3, &["enter"], "  (\n      ", 10..10),
            ("  ()", 3..3, &["enter"], "  (\n      \n  )", 10..10),
            ("ab\ncd", 1..1, &["shift-enter"], "a\nb\ncd", 2..2),
        ],
        cx,
    );
}

#[gpui::test]
fn tab_moves_lines(cx: &mut TestAppContext) {
    check(
        &[
            ("ab", 1..1, &["tab"], "a    b", 5..5),
            ("ab", 0..2, &["tab"], "    ab", 4..6),
            ("a\nb\nc", 0..3, &["tab"], "    a\n    b\nc", 4..11),
            // To the start of a line: not that line.
            ("a\nb\nc", 0..4, &["tab"], "    a\n    b\nc", 4..12),
            ("    a\n  b", 0..9, &["shift-tab"], "a\nb", 0..3),
            ("    ab", 5..5, &["shift-tab"], "ab", 1..1),
            ("\tab", 2..2, &["shift-tab"], "ab", 1..1),
            ("a\nb\nc", 2..2, &["secondary-]"], "a\n    b\nc", 6..6),
            ("a\n\nb", 0..4, &["tab"], "    a\n\n    b", 4..12),
        ],
        cx,
    );
}

#[gpui::test]
fn moving_about(cx: &mut TestAppContext) {
    check(
        &[
            ("  ab", 4..4, &["home"], "  ab", 0..0),
            ("a\r\nb", 4..4, &["up"], "a\r\nb", 1..1),
            // Over a shorter line, back to where it was.
            (
                "abcd\nx\nabcd",
                3..3,
                &["down", "down"],
                "abcd\nx\nabcd",
                10..10,
            ),
            ("a\nb", 0..0, &["down", "down"], "a\nb", 3..3),
            ("a\nb\nc", 2..2, &["pageup"], "a\nb\nc", 0..0),
            ("a\nb\nc", 2..2, &["pagedown"], "a\nb\nc", 5..5),
            ("ab\ncd", 1..1, &["shift-down"], "ab\ncd", 1..4),
            ("ab\ncd", 1..1, &["secondary-a"], "ab\ncd", 0..5),
            (
                "a b",
                3..3,
                &["backspace", "backspace", "secondary-z"],
                "a b",
                3..3,
            ),
        ],
        cx,
    );
}

#[gpui::test]
fn what_is_only_read_stays(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, "select 1", 0..6, cx);
    with(&page, cx, |s, _, cx| s.set_readonly(true, cx));
    keys(
        &[
            "'x",
            "backspace",
            "enter",
            "tab",
            "secondary-x",
            "secondary-v",
        ],
        cx,
    );
    assert_eq!(now(&page, cx), ("select 1".into(), 0..6));
    // ⌘Z is the window's: nothing here can be undone.
    keys(&["secondary-z"], cx);
    assert_eq!(told(&page, cx), ["outer undo"]);
    keys(&["secondary-c"], cx);
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("select"));
}

#[gpui::test]
fn who_hears_of_a_change(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, "one two", 0..0, cx);
    assert!(told(&page, cx).is_empty());
    with(&page, cx, |s, window, cx| {
        s.set_selected_range(0..3, cx);
        s.replace("X", window, cx);
    });
    assert_eq!(now(&page, cx), ("X two".into(), 1..1));
    assert_eq!(told(&page, cx), ["change"]);
    keys(&["secondary-z"], cx);
    assert_eq!(now(&page, cx).0, "one two");
    assert_eq!(told(&page, cx), ["change"]);
    keys(&["escape"], cx);
    assert_eq!(told(&page, cx), ["outer escape"]);
}

fn rows(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<Range<usize>> {
    with(page, cx, |s, window, _| {
        s.lay_out(window);
        s.rows.iter().map(|r| r.range.clone()).collect()
    })
}

/// Where `at` is in the window.
fn spot(page: &Entity<Page>, at: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
    with(page, cx, |s, window, _| {
        s.lay_out(window);
        s.on_screen(at, window).unwrap() + point(px(1.), px(8.))
    })
}

fn click(at: Point<Pixels>, times: usize, cx: &mut VisualTestContext) {
    for click_count in 1..=times {
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Default::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Default::default(),
            click_count,
        });
    }
    cx.run_until_parked();
}

#[gpui::test]
fn the_mouse(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, "one two\n\tsix", 0..0, cx);
    let at = spot(&page, 5, cx);
    click(at, 1, cx);
    assert_eq!(now(&page, cx).1, 5..5);
    click(at, 2, cx);
    assert_eq!(now(&page, cx).1, 4..7);
    click(at, 3, cx);
    assert_eq!(now(&page, cx).1, 0..7);
    // After a tab, which is as wide as four.
    let at = spot(&page, 10, cx);
    click(at, 1, cx);
    assert_eq!(now(&page, cx).1, 10..10);
    // Dragged.
    let (from, to) = (spot(&page, 1, cx), spot(&page, 11, cx));
    cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
    assert_eq!(now(&page, cx).1, 1..11);
}

#[gpui::test]
fn folding(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    let text = "a (\n  b,\n  c\n) d";
    set(&page, text, 6..6, cx);
    assert_eq!(rows(&page, cx).len(), 4);
    let first = spot(&page, 0, cx);
    let mark = point(px(45.), first.y);
    click(mark, 1, cx);
    assert_eq!(rows(&page, cx), [0..3, 13..16]);
    assert_eq!(now(&page, cx).1, 3..3, "the caret is to be seen");
    // Down goes over what is folded away, and something typed leaves it so.
    keys(&["home", "'x", "down"], cx);
    assert_eq!(now(&page, cx), (format!("x{text}"), 15..15));
    assert_eq!(rows(&page, cx).len(), 2);
    // To go in there opens it.
    with(&page, cx, |s, _, cx| s.set_selected_range(8..8, cx));
    assert_eq!(rows(&page, cx).len(), 4);
}

#[gpui::test]
fn wrapped_lines(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    with(&page, cx, |s, _, cx| s.set_soft_wrap(true, cx));
    let text = "word ".repeat(30);
    set(&page, &text, 0..0, cx);
    let rows = rows(&page, cx);
    assert!(rows.len() > 2, "{rows:?}");
    assert_eq!(rows.last().unwrap().end, text.len());
    // End stays on its row, Down goes to the next.
    keys(&["end"], cx);
    assert_eq!(now(&page, cx).1.end, rows[0].end - 1);
    keys(&["home", "down"], cx);
    assert_eq!(now(&page, cx).1.end, rows[1].start);
}

#[gpui::test]
fn a_big_text_scrolls_to_its_caret(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, &"select 1;\n".repeat(5000), 0..0, cx);
    let (start, end) = match cfg!(target_os = "macos") {
        true => ("cmd-up", "cmd-down"),
        false => ("ctrl-home", "ctrl-end"),
    };
    keys(&[end], cx);
    let (at, most) = with(&page, cx, |s, _, _| (s.scroll.scrolled(), s.scroll.most()));
    assert!(most.y > px(50_000.));
    assert_eq!(at.y, most.y);
    keys(&[start], cx);
    assert_eq!(with(&page, cx, |s, _, _| s.scroll.scrolled()).y, px(0.));
    // Far to the right, and back.
    set(&page, &"x".repeat(500), 0..0, cx);
    keys(&["end"], cx);
    assert!(with(&page, cx, |s, _, _| s.scroll.scrolled()).x > px(1000.));
    keys(&["home"], cx);
    assert_eq!(with(&page, cx, |s, _, _| s.scroll.scrolled()).x, px(0.));
}

#[gpui::test]
fn find_and_replace(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, "one ONE two one", 0..0, cx);
    keys(&["secondary-f", "'one"], cx);
    assert_eq!(now(&page, cx).1, 0..3);
    keys(&["enter"], cx);
    assert_eq!(now(&page, cx).1, 4..7);
    keys(&["shift-enter", "shift-enter"], cx);
    assert_eq!(now(&page, cx).1, 12..15);
    // One, and the next is selected.
    with(&page, cx, |s, _, cx| {
        s.find.as_mut().unwrap().replacing = true;
        cx.notify();
    });
    with(&page, cx, |s, window, cx| {
        let (_, replace) = s.find_boxes().unwrap();
        replace.update(cx, |i, cx| {
            i.set_value("1", window, cx);
            i.focus(window, cx);
        });
    });
    keys(&["enter"], cx);
    assert_eq!(now(&page, cx), ("one ONE two 1".into(), 0..3));
    with(&page, cx, |s, _, cx| s.replace_all(cx));
    assert_eq!(now(&page, cx).0, "1 1 two 1");
    keys(&["secondary-f", "'two", "escape"], cx);
    assert_eq!(now(&page, cx).1, 4..4, "nothing is selected any more");
    // Escape is back in the text, where all of them are one change.
    keys(&["secondary-z"], cx);
    assert_eq!(now(&page, cx).0, "one ONE two 1");
    assert!(with(&page, cx, |s, _, _| s.find.is_none()));
}

#[gpui::test]
fn marks_stay_with_their_words(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    set(&page, "é\nselct 1", 0..0, cx);
    let wrong = Diagnostic {
        range: lsp_types::Range::new(
            lsp_types::Position::new(1, 0),
            lsp_types::Position::new(1, 5),
        ),
        message: "what?".into(),
        ..Default::default()
    };
    with(&page, cx, |s, _, cx| s.set_diagnostics(&[wrong], cx));
    let marks = |cx: &mut VisualTestContext| {
        with(&page, cx, |s, _, _| {
            s.marks.iter().map(|m| m.range.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(marks(cx), vec![3..8]);
    let at = spot(&page, 5, cx);
    cx.simulate_mouse_move(at, None, Default::default());
    cx.run_until_parked();
    assert_eq!(with(&page, cx, |s, _, _| s.hovered), Some(0));
    keys(&["'ab"], cx);
    assert_eq!(marks(cx), vec![5..10]);
    // Changed: nobody knows until it is checked again.
    with(&page, cx, |s, _, cx| s.set_selected_range(8..8, cx));
    keys(&["'e"], cx);
    assert!(marks(cx).is_empty());
}

/// Knows four words.
struct Words;

impl CompletionProvider for Words {
    fn completions(
        &self,
        text: &SharedString,
        at: usize,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<CompletionItem>>> {
        let start = suggest::word_start(text, at);
        let words = ["name", "note", "now", "nullif"];
        let found = words.iter().filter(|w| w.starts_with(&text[start..at]));
        let found = found.map(|w| CompletionItem {
            label: w.to_string(),
            kind: Some(CompletionItemKind::FIELD),
            insert_text_format: (*w == "nullif").then_some(lsp_types::InsertTextFormat::SNIPPET),
            insert_text: (*w == "nullif").then(|| "nullif(${1:a}, ${2:b})".to_string()),
            text_edit: (*w == "note").then(|| {
                let range = lsp_types::Range::new(position(text, start), position(text, at));
                CompletionTextEdit::Edit(TextEdit::new(range, "\"note\"".into()))
            }),
            ..Default::default()
        });
        Task::ready(Ok(found.collect()))
    }

    fn is_trigger(&self, c: char) -> bool {
        c.is_alphanumeric()
    }
}

fn offered(page: &Entity<Page>, cx: &mut VisualTestContext) -> usize {
    with(page, cx, |s, _, _| {
        s.suggest.as_ref().map_or(0, Suggest::many)
    })
}

#[gpui::test]
fn suggestions(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    with(&page, cx, |s, _, _| s.set_provider(Rc::new(Words)));
    set(&page, "é\nselect ", 10..10, cx);
    keys(&["'n"], cx);
    assert_eq!(offered(&page, cx), 4);
    keys(&["'o"], cx);
    assert_eq!(offered(&page, cx), 2);
    // Down picks, and does not move the caret; Return takes it.
    keys(&["enter"], cx);
    assert_eq!(now(&page, cx), ("é\nselect \"note\"".into(), 16..16));
    assert_eq!(offered(&page, cx), 0);
    // Escape only closes the list.
    keys(&["' ", "'n", "down"], cx);
    told(&page, cx);
    keys(&["escape"], cx);
    assert!(told(&page, cx).is_empty());
    assert_eq!(offered(&page, cx), 0);
    // A part of the word deleted asks again; all of it closes.
    keys(&["'o", "'w"], cx);
    assert_eq!(offered(&page, cx), 1);
    keys(&["backspace"], cx);
    assert_eq!(offered(&page, cx), 2);
    keys(&["backspace", "backspace"], cx);
    assert_eq!(offered(&page, cx), 0);
    // A snippet, with its first place to fill in selected.
    set(&page, "", 0..0, cx);
    keys(&["'nu", "tab"], cx);
    assert_eq!(now(&page, cx), ("nullif(a, b)".into(), 7..8));
    // With the mouse.
    set(&page, "", 0..0, cx);
    keys(&["'n"], cx);
    crate::ui::testing::click("suggestion-2", cx);
    assert_eq!(now(&page, cx).0, "now");
}

/// Snippet completions insert plain text with the caret on the first tab
/// stop (raw `${1:}` used to land in the editor).
#[test]
fn snippets_expand_to_plain_text() {
    use super::suggest::expand_snippet;
    let (t, r) = expand_snippet("pg_catalog.network_supeq(${1:}, ${2:})");
    assert_eq!(t, "pg_catalog.network_supeq(, )");
    assert_eq!(r, Some(25..25));
    let (t, r) = expand_snippet("coalesce(${1:value}, ${2:default})$0");
    assert_eq!(t, "coalesce(value, default)");
    assert_eq!(r, Some(9..14));
    let (t, r) = expand_snippet("now()$0");
    assert_eq!((t.as_str(), r), ("now()", Some(5..5)));
    assert_eq!(expand_snippet("a \\$1 ${1|x,y|}").0, "a $1 x");
    assert_eq!(expand_snippet("plain").1, None);
}

#[test]
fn what_changed() {
    assert_eq!(changed("abc", "abXc"), (2..2, 1));
    assert_eq!(changed("aaa", "aa"), (2..3, 0));
    assert_eq!(changed("one", "two"), (0..3, 3));
}

#[test]
fn places_as_a_server_counts() {
    let text = "a😀b\r\nç";
    let lines = rows::lines(text);
    for at in [0, 1, 5, 6, 8, 10] {
        let p = position(text, at);
        assert_eq!(offset(text, &lines, p), at, "{p:?}");
    }
    assert_eq!(position(text, 5).character, 3);
    assert_eq!(
        offset(text, &lines, lsp_types::Position::new(9, 0)),
        text.len()
    );
}
