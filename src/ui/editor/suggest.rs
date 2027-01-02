//! What could be typed next, in a list under the word.

use std::rc::Rc;

use anyhow::Result;
use gpui::prelude::*;
use gpui::{
    Anchor, App, Context, FontWeight, MouseButton, ScrollStrategy, SharedString, Task,
    UniformListScrollHandle, Window, anchored, deferred, div, point, px, uniform_list,
};
use lsp_types::{
    CompletionItem, CompletionItemKind as K, CompletionTextEdit, Documentation, InsertTextFormat,
};

use super::{EditorState, offset};
use crate::ui::input::edit::Kind;
use crate::ui::look::look;
use crate::ui::theme::ActiveTheme as _;

const ROW: f32 = 18.;
/// So many and a half: there is more.
const ROWS: f32 = 13.5;
const WIDTH: f32 = 460.;

/// Who knows what could come next.
pub trait CompletionProvider {
    /// For `text` with the caret at `at`, the best first. What an item's
    /// `filter_text` is, its label is shown to begin with.
    fn completions(
        &self,
        text: &SharedString,
        at: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CompletionItem>>>;

    /// Whether to ask once `c` was typed.
    fn is_trigger(&self, c: char) -> bool;
}

pub(super) struct Suggest {
    items: Rc<Vec<CompletionItem>>,
    picked: usize,
    scroll: UniformListScrollHandle,
}

impl Suggest {
    #[cfg(test)]
    pub fn many(&self) -> usize {
        self.items.len()
    }

    pub fn step(&mut self, by: isize) {
        let many = self.items.len() as isize;
        self.picked = (self.picked as isize + by).rem_euclid(many) as usize;
        (self.scroll).scroll_to_item(self.picked, ScrollStrategy::Nearest);
    }
}

/// Where the word before `at` begins.
pub(super) fn word_start(text: &str, at: usize) -> usize {
    let part = |c: char| !(c.is_alphanumeric() || c == '_');
    let before = text[..at].char_indices().rev().find(|(_, c)| part(*c));
    before.map_or(0, |(ix, c)| ix + c.len_utf8())
}

impl EditorState {
    /// Close the list of suggestions, and wait for none.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self._asked = None;
        if self.suggest.take().is_some() {
            cx.notify();
        }
    }

    /// Show what could be typed here.
    pub fn suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone().filter(|_| !self.readonly) else {
            return;
        };
        let (text, at) = (self.edit.text().clone(), self.edit.head());
        let asked = provider.completions(&text, at, window, cx);
        self._asked = Some(cx.spawn(async move |this, cx| {
            let found = asked.await;
            let _ = this.update(cx, |this, cx| {
                // (By now it may be about something else.)
                if this.edit.head() != at || *this.edit.text() != text {
                    return;
                }
                let items = found.unwrap_or_else(|e| {
                    log::debug!("no suggestions: {e:#}");
                    Vec::new()
                });
                this.suggest = (!items.is_empty()).then(|| Suggest {
                    items: Rc::new(items),
                    picked: 0,
                    scroll: UniformListScrollHandle::new(),
                });
                cx.notify();
            });
        }));
    }

    /// (From a change, which knows no window: ask right after it.)
    fn ask_soon(&mut self, cx: &mut Context<Self>) {
        self._asked = None;
        let (this, window) = (cx.weak_entity(), self.window);
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if this.focus.is_focused(window) {
                        this.suggest(window, cx);
                    }
                })
            });
        });
    }

    /// `typed` was: does something come next?
    pub(super) fn ask_after(&mut self, typed: &str, cx: &mut Context<Self>) {
        let last = typed.chars().next_back();
        let asks = self.provider.as_ref().zip(last);
        match asks.is_some_and(|(provider, c)| provider.is_trigger(c)) {
            true => self.ask_soon(cx),
            false => self.dismiss(cx),
        }
    }

    /// A part of the word was deleted while the list was open.
    pub(super) fn ask_again(&mut self, cx: &mut Context<Self>) {
        let at = self.edit.head();
        match word_start(self.edit.text(), at) < at {
            true => self.ask_soon(cx),
            false => self.dismiss(cx),
        }
    }

    /// Take the picked one. `false` when there is no list.
    pub(super) fn accept(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(suggest) = self.suggest.take() else {
            return false;
        };
        let item = suggest.items[suggest.picked].clone();
        let at = self.edit.head();
        let (text, from) = match item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => (edit.new_text, Some(edit.range.start)),
            Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                (edit.new_text, Some(edit.insert.start))
            }
            None => (item.insert_text.unwrap_or(item.label), None),
        };
        // (From where the server said, when that is before the caret still.)
        let from = from.map(|p| offset(self.text(), &self.lines, p));
        let line = self.edit.line(at).start;
        let from = from.filter(|from| (line..=at).contains(from));
        let from = from.unwrap_or_else(|| word_start(self.text(), at));
        let snippet = match item.insert_text_format {
            Some(format) => format == InsertTextFormat::SNIPPET,
            // (Some servers don't say.)
            None => text.contains("${"),
        };
        let (text, caret) = match snippet {
            true => expand_snippet(&text),
            false => (text, None),
        };
        self.change(from..at, &text, Kind::Other, cx);
        if let Some(caret) = caret {
            self.edit.select(from + caret.start..from + caret.end);
        }
        self.dismiss(cx);
        true
    }

    pub(super) fn render_suggest(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        self.suggest.as_ref()?;
        self.lay_out(window);
        let start = word_start(self.edit.text(), self.edit.head());
        let at = self.on_screen(start, window)?;
        let m = self.metrics.as_ref()?;
        let (font, size, down) = (m.font.family.clone(), m.size, m.line_height + px(2.));
        let suggest = self.suggest.as_ref()?;
        let (items, picked) = (suggest.items.clone(), suggest.picked);
        let words = match &items[picked].documentation {
            Some(Documentation::String(s)) => Some(s.clone()),
            Some(Documentation::MarkupContent(m)) => Some(m.value.clone()),
            None => None,
        };
        let words = words.filter(|w| !w.trim().is_empty());
        let high = px(ROW * (items.len() as f32).min(ROWS));
        let (c, t) = (look(cx), cx.theme());
        let (keyword, function, hover) = (t.code_keyword, t.code_function, t.list_active);
        let this = cx.weak_entity();
        let list = uniform_list("suggestions", items.len(), move |range, _, _| {
            let rows = range.map(|ix| {
                let item = &items[ix];
                let (sign, color) = match item.kind {
                    Some(K::KEYWORD) => ("k", keyword),
                    Some(K::FUNCTION | K::METHOD | K::CONSTRUCTOR) => ("ƒ", function),
                    Some(K::FIELD | K::PROPERTY | K::VARIABLE | K::VALUE) => ("c", c.raised_text),
                    Some(K::CLASS | K::STRUCT) => ("t", c.raised_text),
                    Some(K::INTERFACE) => ("v", c.raised_text),
                    Some(K::MODULE) => ("s", c.raised_text),
                    Some(K::OPERATOR) => ("o", c.raised_text),
                    _ => ("·", c.raised_text),
                };
                // (So many characters of it: it may be in other case.)
                let typed = item.filter_text.as_deref().unwrap_or("").chars().count();
                let typed = item.label.char_indices().nth(typed);
                let typed = typed.map_or(item.label.len(), |(ix, _)| ix);
                let (bold, rest) = item.label.split_at(typed);
                let this = this.clone();
                div()
                    .id(ix)
                    .debug_selector(move || format!("suggestion-{ix}"))
                    .h(px(ROW))
                    .w_full()
                    .px(px(6.))
                    .rounded(px(3.))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .when(ix == picked, |d| d.bg(hover))
                    .hover(|d| d.bg(hover.opacity(hover.a * 0.5)))
                    .child(div().w(px(19.)).flex_none().text_color(c.muted).child(sign))
                    .child(
                        div()
                            .flex()
                            .text_color(color)
                            .child(div().font_weight(FontWeight::BOLD).child(bold.to_string()))
                            .child(rest.to_string()),
                    )
                    .children(item.detail.clone().map(|detail| {
                        div()
                            .ml(px(8.))
                            .min_w_0()
                            .truncate()
                            .text_color(c.muted)
                            .child(detail)
                    }))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        // (The editor keeps the keyboard.)
                        window.prevent_default();
                        cx.stop_propagation();
                        let _ = this.update(cx, |this, cx| {
                            if let Some(suggest) = &mut this.suggest {
                                suggest.picked = ix;
                            }
                            this.accept(cx);
                        });
                    })
            });
            rows.collect::<Vec<_>>()
        });
        let menu = div()
            .occlude()
            .w(px(WIDTH))
            .p(px(3.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.border)
            .bg(c.raised)
            .shadow_md()
            .font_family(font)
            .text_size(size)
            .line_height(px(ROW))
            .child(list.track_scroll(&suggest.scroll).w_full().h(high))
            .children(words.map(|words| {
                div()
                    .mt(px(3.))
                    .pt(px(3.))
                    .px(px(6.))
                    .border_t_1()
                    .border_color(c.border)
                    .text_color(c.muted)
                    .max_h(px(ROW * 5.))
                    .overflow_hidden()
                    .child(words)
            }));
        // Under the word; over it where there is no room.
        let room = window.viewport_size().height - at.y - down;
        let over = room < high + px(16.) && at.y > room;
        let shown = match over {
            true => (anchored().anchor(Anchor::BottomLeft)).position(at - point(px(25.), px(2.))),
            false => anchored().position(at + point(px(-25.), down)),
        };
        Some(
            deferred(shown.snap_to_window_with_margin(px(8.)).child(menu))
                .with_priority(super::ABOVE),
        )
    }
}

/// A snippet as plain text, and its first place to fill in: that is selected.
pub(super) fn expand_snippet(snippet: &str) -> (String, Option<std::ops::Range<usize>>) {
    let mut out = String::new();
    let mut stops: Vec<(u32, std::ops::Range<usize>)> = Vec::new();
    // (Where each that is open began: `${1:a ${2:b}}`.)
    let mut open: Vec<(u32, usize)> = Vec::new();
    let mut chars = snippet.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|c| "\\$}".contains(*c)) => {
                out.extend(chars.next());
            }
            '$' => {
                let braces = chars.next_if_eq(&'{').is_some();
                let mut number = String::new();
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    number.push(digit);
                }
                let Ok(number) = number.parse() else {
                    // Not a place at all.
                    out.push_str(if braces { "${" } else { "$" });
                    continue;
                };
                if !braces {
                    stops.push((number, out.len()..out.len()));
                    continue;
                }
                match chars.next() {
                    Some(':') => open.push((number, out.len())),
                    // Of a few choices, the first.
                    Some('|') => {
                        let start = out.len();
                        let rest: String = chars.by_ref().take_while(|c| *c != '}').collect();
                        let rest = rest.trim_end_matches('|');
                        out.push_str(rest.split(',').next().unwrap_or(""));
                        stops.push((number, start..out.len()));
                    }
                    _ => stops.push((number, out.len()..out.len())),
                }
            }
            '}' if !open.is_empty() => {
                let (number, start) = open.pop().unwrap();
                stops.push((number, start..out.len()));
            }
            c => out.push(c),
        }
    }
    // (`$0` is the last, where it ends.)
    let first = stops.into_iter().min_by_key(|(n, _)| n.wrapping_sub(1));
    (out, first.map(|(_, range)| range))
}
