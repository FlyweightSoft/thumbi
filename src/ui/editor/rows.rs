//! How a text is laid out in rows, all as tall: a row is a line, or a part of
//! one that is wrapped (or too long to draw in one go). What is folded away
//! has none.

use std::ops::Range;

use gpui::{LineFragment, LineWrapper, Pixels};

use crate::ui::code::Kind;

/// A line longer than this is broken even when lines are not wrapped.
const LONGEST: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub range: Range<usize>,
    pub line: usize,
    /// The start of its line, not a later part.
    pub first: bool,
    /// A later part begins under the first: so many spaces in.
    pub indent: u32,
}

/// The lines of `text`, without what ends them.
pub fn lines(text: &str) -> Vec<Range<usize>> {
    let mut at = 0;
    text.split('\n')
        .map(|line| {
            let start = at;
            at += line.len() + 1;
            // (Not of the last one: nothing ends that.)
            let end = match at <= text.len() {
                true => line.strip_suffix('\r').unwrap_or(line).len(),
                false => line.len(),
            };
            start..start + end
        })
        .collect()
}

/// The line that `at` is in.
pub fn line_of(lines: &[Range<usize>], at: usize) -> usize {
    lines.partition_point(|l| l.start <= at).saturating_sub(1)
}

/// Lines that can be folded: those after `line`, to before `end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub line: usize,
    pub end: usize,
}

/// What can be folded, in order: what is between brackets, and in YAML what
/// is further in. At most one a line, the longest.
pub fn regions(
    lang: &str,
    text: &str,
    lines: &[Range<usize>],
    colors: &[(Range<usize>, Kind)],
) -> Vec<Region> {
    let mut found: Vec<Region> = Vec::new();
    if matches!(lang, "yaml" | "yml") {
        // (Those still open: how far in, and where.)
        let mut open: Vec<(usize, usize)> = Vec::new();
        let mut last = 0;
        let mut close = |from: usize, last: usize| {
            if last > from {
                found.push(Region {
                    line: from,
                    end: last + 1,
                });
            }
        };
        for (ix, line) in lines.iter().enumerate() {
            let line = &text[line.clone()];
            let indent = line.len() - line.trim_start().len();
            if indent == line.len() {
                continue;
            }
            while open.last().is_some_and(|(i, _)| *i >= indent) {
                close(open.pop().unwrap().1, last);
            }
            open.push((indent, ix));
            last = ix;
        }
        while let Some((_, from)) = open.pop() {
            close(from, last);
        }
    } else {
        let mut open = Vec::new();
        for (range, _) in colors.iter().filter(|(_, kind)| *kind == Kind::Bracket) {
            let c = text.as_bytes()[range.start];
            if matches!(c, b'(' | b'[' | b'{') {
                open.push((c, range.start));
                continue;
            }
            let of = match c {
                b')' => b'(',
                b']' => b'[',
                _ => b'{',
            };
            if open.last().is_none_or(|(c, _)| *c != of) {
                continue;
            }
            let (_, from) = open.pop().unwrap();
            let (from, to) = (line_of(lines, from), line_of(lines, range.start));
            if to > from + 1 {
                found.push(Region {
                    line: from,
                    end: to,
                });
            }
        }
    }
    found.sort_by_key(|r| (r.line, std::cmp::Reverse(r.end)));
    found.dedup_by_key(|r| r.line);
    found
}

/// What wraps lines: to what width, and how wide a space is.
pub struct Wrap<'a> {
    pub wrapper: &'a mut LineWrapper,
    pub width: Pixels,
    pub space: Pixels,
}

/// The rows of `lines`, without those in `hidden` (which is in order).
pub fn rows(
    text: &str,
    lines: &[Range<usize>],
    hidden: &[Region],
    mut wrap: Option<Wrap>,
    tab: usize,
) -> Vec<Row> {
    let mut out = Vec::with_capacity(lines.len());
    let mut hidden = hidden.iter().peekable();
    let mut shown_from = 0;
    for (ix, line) in lines.iter().enumerate() {
        if ix < shown_from {
            continue;
        }
        while let Some(region) = hidden.next_if(|r| r.line <= ix) {
            if region.line == ix {
                shown_from = region.end;
            }
        }
        let part = &text[line.clone()];
        let mut breaks: Vec<(usize, u32)> = match &mut wrap {
            Some(wrap) => {
                let pieces: Vec<LineFragment> = part
                    .split_inclusive('\t')
                    .flat_map(|piece| {
                        let text = piece.strip_suffix('\t').unwrap_or(piece);
                        let tab = (text.len() < piece.len()).then_some(LineFragment::Element {
                            width: wrap.space * tab as f32,
                            len_utf8: 1,
                        });
                        [Some(LineFragment::Text { text }), tab]
                    })
                    .flatten()
                    .collect();
                let found = wrap.wrapper.wrap_line(&pieces, wrap.width);
                found.map(|b| (b.ix, b.next_indent)).collect()
            }
            None => {
                let mut breaks = Vec::new();
                let mut at = LONGEST;
                while at < part.len() {
                    while !part.is_char_boundary(at) {
                        at -= 1;
                    }
                    breaks.push((at, 0));
                    at += LONGEST;
                }
                breaks
            }
        };
        breaks.push((part.len(), 0));
        let (mut from, mut indent) = (0, 0);
        for (to, next) in breaks {
            out.push(Row {
                range: line.start + from..line.start + to,
                line: ix,
                first: from == 0,
                indent,
            });
            (from, indent) = (to, next);
        }
    }
    out
}

/// A row's text as it is drawn: a tab is as many spaces as it takes to the
/// next stop. With each tab's place, and how many.
pub fn expand(text: &str, tab: usize) -> (String, Vec<(usize, usize)>) {
    let (mut out, mut tabs, mut column) = (String::with_capacity(text.len()), Vec::new(), 0);
    for (ix, c) in text.char_indices() {
        if c == '\t' {
            let wide = tab - column % tab;
            tabs.push((ix, wide));
            out.extend(std::iter::repeat_n(' ', wide));
            column += wide;
        } else {
            out.push(if c.is_ascii_control() { ' ' } else { c });
            column += 1;
        }
    }
    (out, tabs)
}

pub fn to_drawn(tabs: &[(usize, usize)], at: usize) -> usize {
    let before = tabs.iter().take_while(|(ix, _)| *ix < at);
    at + before.map(|(_, wide)| wide - 1).sum::<usize>()
}

pub fn of_drawn(tabs: &[(usize, usize)], at: usize) -> usize {
    let mut more = 0;
    for (ix, wide) in tabs {
        let start = ix + more;
        if at <= start {
            break;
        }
        if at < start + wide {
            // In a tab: its nearer side.
            return ix + usize::from((at - start) * 2 >= *wide);
        }
        more += wide - 1;
    }
    at - more
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::code::kinds;

    fn found(lang: &str, text: &str) -> Vec<(usize, usize)> {
        let all = regions(lang, text, &lines(text), &kinds(lang, text));
        all.into_iter().map(|r| (r.line, r.end)).collect()
    }

    #[test]
    fn lines_of_either_kind() {
        assert_eq!(lines(""), vec![0..0]);
        assert_eq!(lines("a\r\nbc\n"), vec![0..1, 3..5, 6..6]);
        // (A lone return at the very end is a character.)
        assert_eq!(lines("a\r"), vec![0..2]);
        assert_eq!(line_of(&lines("a\nb"), 1), 0);
        assert_eq!(line_of(&lines("a\nb"), 2), 1);
    }

    #[test]
    fn what_can_be_folded() {
        assert_eq!(
            found("json", "{\n \"a\": [\n  1\n ],\n \"b\": \"{\"\n}"),
            [(0, 5), (1, 3)]
        );
        assert_eq!(found("sql", "(\n-- )\n'('\n)"), [(0, 3)]);
        assert_eq!(found("sql", "(\n)"), []);
        assert_eq!(found("json", "[{\n1\n}\n]"), [(0, 3)]);
        // Brackets that do not match, and a text with none.
        assert_eq!(found("json", "]\n{\n\n)\n"), []);
        assert_eq!(
            found("yaml", "a:\n  b:\n    c: 1\n\nd: 2"),
            [(0, 3), (1, 3)]
        );
    }

    #[test]
    fn folded_lines_have_no_rows() {
        let text = "a\nb\nc\nd";
        let hidden = [Region { line: 0, end: 2 }, Region { line: 2, end: 4 }];
        let rows = rows(text, &lines(text), &hidden, None, 4);
        assert_eq!(rows.iter().map(|r| r.line).collect::<Vec<_>>(), [0, 2]);
    }

    #[test]
    fn a_very_long_line_is_broken() {
        let text = format!("{}é{}", "x".repeat(LONGEST - 1), "y".repeat(LONGEST));
        let rows = rows(&text, &lines(&text), &[], None, 4);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].range.start, LONGEST - 1, "before the é");
        assert_eq!(rows[2].range.end, text.len());
        assert!(rows.iter().all(|r| r.line == 0) && !rows[1].first);
    }

    #[test]
    fn tabs_reach_the_next_stop() {
        let (drawn, tabs) = expand("a\tb\t", 4);
        assert_eq!(drawn, "a   b   ");
        for (at, shown) in [(0, 0), (1, 1), (2, 4), (3, 5), (4, 8)] {
            assert_eq!(to_drawn(&tabs, at), shown);
            assert_eq!(of_drawn(&tabs, shown), at);
        }
        assert_eq!((of_drawn(&tabs, 2), of_drawn(&tabs, 3)), (1, 2));
    }
}
