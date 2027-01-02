//! Find and replace, in a bar over the text.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{Context, Entity, SharedString, Subscription, Window, div, px};

use super::{EditorState, FindClose, FindNext, FindOpen, FindPrevious};
use crate::ui::button::Button;
use crate::ui::icon::{Icon, IconName};
use crate::ui::input::edit::Kind;
use crate::ui::input::{Input, InputEvent, InputState};
use crate::ui::look::look;

/// (A letter in a big file is there often enough.)
const MOST: usize = 10_000;

pub(super) struct Find {
    query: Entity<InputState>,
    with: Entity<InputState>,
    /// What `query` says.
    words: SharedString,
    case: bool,
    pub replacing: bool,
    pub hits: Vec<Range<usize>>,
    _subs: [Subscription; 2],
}

/// Where `words` is in `text`, whether or not in the same case.
fn hits(text: &str, words: &str, case: bool) -> Vec<Range<usize>> {
    if words.is_empty() {
        return Vec::new();
    }
    if case {
        let found = text.match_indices(words).take(MOST);
        return found.map(|(ix, hit)| ix..ix + hit.len()).collect();
    }
    let lower: Vec<char> = words.chars().flat_map(char::to_lowercase).collect();
    let mut found = Vec::new();
    let mut from = 0;
    for (ix, c) in text.char_indices() {
        if ix < from || !c.to_lowercase().eq([lower[0]]) && c.to_lowercase().count() == 1 {
            continue;
        }
        let (mut left, mut end) = (lower.iter(), ix);
        for c in text[ix..].chars() {
            if left.as_slice().is_empty() || !c.to_lowercase().all(|c| left.next() == Some(&c)) {
                break;
            }
            end += c.len_utf8();
            if left.as_slice().is_empty() {
                found.push(ix..end);
                from = end;
                break;
            }
        }
        if found.len() == MOST {
            break;
        }
    }
    found
}

impl Find {
    pub fn look(&mut self, text: &str) {
        self.hits = hits(text, &self.words, self.case);
    }
}

impl EditorState {
    /// Open it for what is selected; when open, go to its box.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(cx);
        let selected = self.edit.selected();
        let words =
            (!selected.is_empty() && !selected.contains('\n')).then(|| selected.to_string());
        if self.find.is_none() {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let with = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with"));
            let _subs = [
                cx.subscribe(&query, |this, _, ev: &InputEvent, cx| match ev {
                    InputEvent::Change => this.find_changed(cx),
                    InputEvent::PressEnter { shift } => {
                        this.find_step(if *shift { -1 } else { 1 }, cx);
                    }
                    _ => {}
                }),
                cx.subscribe(&with, |this, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.replace_hit(cx);
                    }
                }),
            ];
            self.find = Some(Find {
                query,
                with,
                words: SharedString::default(),
                case: false,
                replacing: false,
                hits: Vec::new(),
                _subs,
            });
        }
        let Some(find) = &mut self.find else {
            return;
        };
        let query = find.query.clone();
        if let Some(words) = words {
            find.words = words.clone().into();
            query.update(cx, |q, cx| q.set_value(words, window, cx));
            find.look(self.edit.text());
        }
        query.update(cx, |q, cx| {
            q.select_all(window, cx);
            q.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_hit = self.current_hit().is_some();
        if self.find.take().is_some() {
            // (Not still selected: ⌘↩ runs what is.)
            if on_hit {
                self.edit.go(self.edit.selection().start, false);
            }
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Other words, or as they are written: on to the first from here.
    fn find_changed(&mut self, cx: &mut Context<Self>) {
        let from = self.edit.selection().start;
        let Some(find) = &mut self.find else {
            return;
        };
        find.words = find.query.read(cx).value();
        find.look(self.edit.text());
        let next = find.hits.iter().find(|h| h.start >= from);
        if let Some(hit) = next.or(find.hits.first()).cloned() {
            self.edit.select(hit);
            self.touched(cx);
        }
        cx.notify();
    }

    /// The hit that is selected.
    pub(super) fn current_hit(&self) -> Option<usize> {
        let selection = self.edit.selection();
        let hits = &self.find.as_ref()?.hits;
        let ix = hits.partition_point(|h| h.start < selection.start);
        (hits.get(ix) == Some(&selection)).then_some(ix)
    }

    /// To the next one, or the one before; round and round.
    pub(super) fn find_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let current = self.current_hit();
        let Some(hits) = self.find.as_ref().map(|f| &f.hits) else {
            return;
        };
        if hits.is_empty() {
            return;
        }
        let after = hits.partition_point(|h| h.start < self.edit.selection().start) as isize;
        let to = match current {
            Some(ix) => ix as isize + by,
            None if by > 0 => after,
            None => after - 1,
        };
        let hit = hits[to.rem_euclid(hits.len() as isize) as usize].clone();
        self.edit.select(hit);
        self.touched(cx);
    }

    fn replace_hit(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref().filter(|_| !self.readonly) else {
            return;
        };
        let with = find.with.read(cx).value();
        if self.current_hit().is_some() {
            self.change(self.edit.selection(), &with, Kind::Other, cx);
        }
        self.find_step(1, cx);
    }

    /// All of them, as one change.
    pub(super) fn replace_all(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref().filter(|f| !f.hits.is_empty()) else {
            return;
        };
        let with = find.with.read(cx).value();
        let text = self.edit.text();
        let (from, to) = (find.hits[0].start, find.hits[find.hits.len() - 1].end);
        let (mut new, mut at) = (String::new(), from);
        for hit in &find.hits {
            new.push_str(&text[at..hit.start]);
            new.push_str(&with);
            at = hit.end;
        }
        self.change(from..to, &new, Kind::Other, cx);
    }

    pub(super) fn render_find(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let current = self.current_hit();
        let find = self.find.as_ref()?;
        let c = look(cx);
        let many = find.hits.len();
        let count = match current {
            _ if many == MOST => format!("{many}+"),
            Some(ix) => format!("{}/{many}", ix + 1),
            None => format!("0/{many}"),
        };
        type Does = fn(&mut EditorState, &mut Window, &mut Context<EditorState>);
        let button = |id: &'static str,
                      icon,
                      tip: &'static str,
                      on: bool,
                      does: Does,
                      cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).size(px(14.)))
                .tooltip(tip)
                .selected(on)
                .on_click(cx.listener(move |this, _, window, cx| does(this, window, cx)))
        };
        let some = many > 0;
        let bar = div().flex().items_center().gap(px(6.));
        let first = bar
            .child(Input::new(&find.query).small().flex_1())
            .child(button(
                "find-case",
                IconName::CaseSensitive,
                "Match Case",
                find.case,
                |this, _, cx| {
                    if let Some(find) = &mut this.find {
                        find.case = !find.case;
                    }
                    this.find_changed(cx);
                },
                cx,
            ))
            .when(!self.readonly, |d| {
                d.child(button(
                    "find-replace",
                    IconName::ArrowRightLeft,
                    "Replace",
                    find.replacing,
                    |this, _, cx| {
                        if let Some(find) = &mut this.find {
                            find.replacing = !find.replacing;
                        }
                        cx.notify();
                    },
                    cx,
                ))
            })
            .child(
                button(
                    "find-previous",
                    IconName::ChevronLeft,
                    "Previous (⇧↩)",
                    false,
                    |this, _, cx| this.find_step(-1, cx),
                    cx,
                )
                .disabled(!some),
            )
            .child(
                button(
                    "find-next",
                    IconName::ChevronRight,
                    "Next (↩)",
                    false,
                    |this, _, cx| this.find_step(1, cx),
                    cx,
                )
                .disabled(!some),
            )
            .child(
                div()
                    .min_w(px(52.))
                    .text_sm()
                    .text_color(c.muted)
                    .child(count),
            )
            .child(button(
                "find-close",
                IconName::Close,
                "Close (Esc)",
                false,
                |this, window, cx| this.close_find(window, cx),
                cx,
            ));
        let second = (find.replacing && !self.readonly).then(|| {
            let bar = div().flex().items_center().gap(px(6.));
            bar.child(Input::new(&find.with).small().flex_1())
                .child(
                    Button::new("replace")
                        .label("Replace")
                        .small()
                        .disabled(!some)
                        .on_click(cx.listener(|this, _, _, cx| this.replace_hit(cx))),
                )
                .child(
                    Button::new("replace-all")
                        .label("Replace All")
                        .small()
                        .disabled(!some)
                        .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                )
        });
        Some(
            div()
                .key_context("ThumbiFind")
                .on_action(cx.listener(|this, _: &FindOpen, window, cx| this.open_find(window, cx)))
                .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_step(1, cx)))
                .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.find_step(-1, cx)))
                .on_action(
                    cx.listener(|this, _: &FindClose, window, cx| this.close_find(window, cx)),
                )
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(5.))
                .border_b_1()
                .border_color(c.border)
                .font_family(crate::settings::ui_font())
                .child(first)
                .children(second),
        )
    }

    /// (For the tests.)
    #[cfg(test)]
    pub(super) fn find_boxes(&self) -> Option<(Entity<InputState>, Entity<InputState>)> {
        let find = self.find.as_ref()?;
        Some((find.query.clone(), find.with.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::hits;

    #[test]
    fn in_either_case() {
        assert_eq!(hits("Ab ab aB", "ab", false), [0..2, 3..5, 6..8]);
        assert_eq!(hits("Ab ab aB", "ab", true), vec![3..5]);
        assert_eq!(hits("aaa", "aa", false), vec![0..2]);
        assert_eq!(hits("ÇAY çay", "çay", false), [0..4, 5..9]);
        assert!(hits("abc", "", false).is_empty());
        assert!(hits("ab", "abc", false).is_empty());
    }
}
