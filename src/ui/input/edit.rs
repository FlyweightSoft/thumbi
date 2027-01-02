//! The text of a box and what the keys do to it: where the caret is, what is
//! selected, what Undo goes back to. Nothing here draws or knows a window.
//! Places are byte offsets, always between two characters as a reader sees
//! them (an emoji of several code points is one).

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::SharedString;
use unicode_segmentation::UnicodeSegmentation as _;

/// Typing with no longer a pause than this is undone in one go.
const ONE_GO: Duration = Duration::from_secs(1);
const MOST_UNDOS: usize = 200;
/// (Each keeps its whole text: of a big one, fewer.)
const MOST_BYTES: usize = 64 << 20;

/// What a change was, as only the same kind is undone together.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Type,
    Delete,
    Other,
}

#[derive(Clone)]
struct Before {
    text: SharedString,
    anchor: usize,
    head: usize,
}

#[derive(Default)]
pub struct Edit {
    text: SharedString,
    /// Where the selection was begun, and where the caret is.
    anchor: usize,
    head: usize,
    /// What an input method is still composing.
    marked: Option<Range<usize>>,
    undo: Vec<Before>,
    redo: Vec<Before>,
    last: Option<(Kind, Instant, usize)>,
}

impl Edit {
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    pub fn head(&self) -> usize {
        self.head
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_reversed(&self) -> bool {
        self.head < self.anchor
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// Another text altogether, with the caret at its end and nothing to undo.
    pub fn reset(&mut self, text: SharedString) {
        let end = text.len();
        *self = Self {
            text,
            anchor: end,
            head: end,
            ..Self::default()
        };
    }

    /// Put the caret at `to`. With `select`, what was selected reaches there.
    pub fn go(&mut self, to: usize, select: bool) {
        self.head = self.snap(to);
        if !select {
            self.anchor = self.head;
        }
        // (Typing after a move is a change of its own.)
        self.last = None;
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.go(range.start, false);
        self.go(range.end, true);
    }

    /// `text` in place of `range`, with the caret after it.
    pub fn replace(&mut self, range: Range<usize>, text: &str, kind: Kind, now: Instant) {
        let range = self.snap(range.start)..self.snap(range.end);
        if range.is_empty() && text.is_empty() {
            return;
        }
        let goes_on = self.marked.is_some()
            || self.last.is_some_and(|(was, when, at)| {
                was == kind
                    && kind != Kind::Other
                    && now.duration_since(when) < ONE_GO
                    && (at == range.start || at == range.end)
            });
        if !goes_on {
            self.undo.push(self.now());
            let most = (MOST_BYTES / self.text.len().max(1)).clamp(10, MOST_UNDOS);
            let over = self.undo.len().saturating_sub(most);
            self.undo.drain(..over);
        }
        self.redo.clear();
        self.marked = None;
        let mut new = String::with_capacity(self.text.len() + text.len());
        new.push_str(&self.text[..range.start]);
        new.push_str(text);
        new.push_str(&self.text[range.end..]);
        self.text = new.into();
        // (Not snapped: an accent typed on its own joins the letter before.)
        self.head = range.start + text.len();
        self.anchor = self.head;
        self.last = Some((kind, now, self.head));
    }

    /// As [`Self::replace`], by an input method that is not done with it.
    /// `select` is within `text`.
    pub fn compose(
        &mut self,
        range: Range<usize>,
        text: &str,
        select: Option<Range<usize>>,
        now: Instant,
    ) {
        let start = self.snap(range.start);
        self.replace(range, text, Kind::Type, now);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        if let Some(select) = select {
            self.anchor = floor(&self.text, start + select.start);
            self.head = floor(&self.text, start + select.end);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(before) = self.undo.pop() {
            self.redo.push(self.now());
            self.restore(before);
        }
    }

    pub fn redo(&mut self) {
        if let Some(after) = self.redo.pop() {
            self.undo.push(self.now());
            self.restore(after);
        }
    }

    fn now(&self) -> Before {
        Before {
            text: self.text.clone(),
            anchor: self.anchor,
            head: self.head,
        }
    }

    fn restore(&mut self, to: Before) {
        self.text = to.text;
        self.anchor = to.anchor;
        self.head = to.head;
        self.marked = None;
        self.last = None;
    }

    /// The nearest place at or before `at` that a caret can be.
    fn snap(&self, at: usize) -> usize {
        if at >= self.text.len() {
            return self.text.len();
        }
        let at = floor(&self.text, at);
        if at == 0 || self.ends_character(at) {
            return at;
        }
        self.before(at)
    }

    fn ends_character(&self, at: usize) -> bool {
        // (Only the line it is in matters, and lines are short.)
        let line = self.line(at);
        let mut ends = self.text[line.clone()].grapheme_indices(true);
        at == line.start || at == line.end || ends.any(|(ix, _)| line.start + ix == at)
    }

    /// One character back.
    pub fn before(&self, at: usize) -> usize {
        let text = &self.text[..at];
        text.grapheme_indices(true)
            .next_back()
            .map_or(0, |(ix, _)| ix)
    }

    /// One character on.
    pub fn after(&self, at: usize) -> usize {
        let text = &self.text[at..];
        at + text.graphemes(true).next().map_or(0, str::len)
    }

    /// The start of the word before `at`.
    pub fn word_before(&self, at: usize) -> usize {
        let words = self.text[..at].unicode_word_indices();
        words.map(|(ix, _)| ix).next_back().unwrap_or(0)
    }

    /// The end of the word after `at`.
    pub fn word_after(&self, at: usize) -> usize {
        let word = self.text[at..].unicode_word_indices().next();
        word.map_or(self.text.len(), |(ix, word)| at + ix + word.len())
    }

    /// The word, or the run of spaces or signs, that `at` is in.
    pub fn word(&self, at: usize) -> Range<usize> {
        let line = self.line(at);
        let parts = self.text[line.clone()].split_word_bound_indices();
        parts
            .map(|(ix, part)| line.start + ix..line.start + ix + part.len())
            .rfind(|part| part.start <= at)
            .unwrap_or(at..at)
    }

    /// The line `at` is in, without what ends it.
    pub fn line(&self, at: usize) -> Range<usize> {
        let start = self.text[..at].rfind('\n').map_or(0, |ix| ix + 1);
        let end = self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |ix| at + ix);
        // (A line end of Windows is two characters, and one to a reader.)
        let whole = self.text[start..end].ends_with('\r') && end < self.text.len();
        start..end - usize::from(whole)
    }

    /// Offsets as the system counts them, in UTF-16.
    pub fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let count = |to: usize| self.text[..to].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    pub fn of_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_offset(&self.text, range.start)..utf16_offset(&self.text, range.end)
    }
}

/// The byte offset of `at` in UTF-16, or the end of a shorter text.
pub fn utf16_offset(text: &str, at: usize) -> usize {
    let mut units = 0;
    for (ix, c) in text.char_indices() {
        if units >= at {
            return ix;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(text: &str) -> Edit {
        let mut e = Edit::default();
        e.reset(text.to_string().into());
        e
    }

    fn type_in(e: &mut Edit, text: &str, at: Instant) {
        e.replace(e.selection(), text, Kind::Type, at);
    }

    #[test]
    fn typing_in_one_go_is_undone_in_one_go() {
        let t = Instant::now();
        let mut e = with("");
        for (ix, c) in ["o", "n", "e"].iter().enumerate() {
            type_in(&mut e, c, t + Duration::from_millis(100 * ix as u64));
        }
        // After a pause it is another change.
        type_in(&mut e, "!", t + Duration::from_secs(5));
        e.undo();
        assert_eq!(e.text(), "one");
        e.undo();
        assert_eq!(e.text(), "");
        assert!(!e.can_undo());
        e.redo();
        e.redo();
        assert_eq!(e.text(), "one!");
        // Something new: what was undone before is gone.
        e.undo();
        type_in(&mut e, "?", t + Duration::from_secs(9));
        assert!(!e.can_redo());
    }

    #[test]
    fn a_move_splits_what_is_undone() {
        let t = Instant::now();
        let mut e = with("");
        type_in(&mut e, "b", t);
        e.go(0, false);
        type_in(&mut e, "a", t);
        e.undo();
        assert_eq!(e.text(), "b");
    }

    #[test]
    fn undo_brings_the_selection_back() {
        let mut e = with("one two");
        e.select(0..3);
        type_in(&mut e, "x", Instant::now());
        assert_eq!(e.text(), "x two");
        e.undo();
        assert_eq!((e.text().as_ref(), e.selected()), ("one two", "one"));
    }

    #[test]
    fn characters_are_what_a_reader_sees() {
        // A family, a flag, an e with its accent on its own.
        for one in ["👨‍👩‍👧", "🇹🇷", "e\u{301}"] {
            let text = format!("a{one}b");
            let e = with(&text);
            assert_eq!(e.after(1), 1 + one.len(), "{one}");
            assert_eq!(e.before(1 + one.len()), 1, "{one}");
            let mut e = with(&text);
            e.go(2, false);
            assert_eq!(e.head(), 1, "never inside {one}");
        }
    }

    #[test]
    fn words() {
        let e = with("foo  user_id, çay");
        assert_eq!(e.word_before(e.text().len()), 14);
        assert_eq!(e.word_before(14), 5);
        assert_eq!(e.word_after(3), 12);
        assert_eq!(&e.text()[e.word(7)], "user_id");
        assert_eq!(&e.text()[e.word(16)], "çay");
        assert_eq!(with("").word(0), 0..0);
    }

    #[test]
    fn lines() {
        let e = with("one\n\nthree");
        assert_eq!(e.line(2), 0..3);
        assert_eq!(e.line(3), 0..3);
        assert_eq!(e.line(4), 4..4);
        assert_eq!(e.line(10), 5..10);
        let mut e = with("a\r\nb");
        assert_eq!(e.line(0), 0..1);
        e.go(2, false);
        assert_eq!(e.head(), 1);
    }

    #[test]
    fn composing_is_one_change() {
        let t = Instant::now();
        let mut e = with("x");
        e.compose(1..1, "k", None, t);
        e.compose(e.marked().unwrap(), "か", None, t + Duration::from_secs(3));
        assert_eq!(e.marked(), Some(1..4));
        e.replace(e.marked().unwrap(), "蚊", Kind::Type, t);
        assert_eq!((e.text().as_ref(), e.marked()), ("x蚊", None));
        e.undo();
        assert_eq!(e.text(), "x");
    }

    #[test]
    fn utf16_both_ways() {
        let e = with("a😀ç");
        assert_eq!(e.to_utf16(&(1..5)), 1..3);
        assert_eq!(e.of_utf16(&(1..3)), 1..5);
        assert_eq!(e.of_utf16(&(3..99)), 5..7);
    }
}
