//! A file's changes as GitHub hands them out (a unified diff without its
//! file header), as numbered lines to draw.

/// The most of one line that is drawn: minified files have lines of a
/// million characters. Copying takes all of it.
const LONGEST: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// Where the next lines are ("@@ … @@"), with what they are in.
    Place,
    Same,
    Added,
    Removed,
    /// "No newline at end of file".
    Note,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Line {
    pub kind: Kind,
    /// Its number before and after. (A [`Kind::Place`]'s are the ones of
    /// the line that comes next.)
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

impl Line {
    fn new(kind: Kind, old: Option<u32>, new: Option<u32>, text: &str) -> Line {
        Line {
            kind,
            old,
            new,
            text: text.to_string(),
        }
    }

    pub fn changed(&self) -> bool {
        matches!(self.kind, Kind::Added | Kind::Removed)
    }
}

/// Where it starts and how many lines.
type Span = (u32, u32);

/// "12,3" or "12".
fn span(text: &str) -> Option<Span> {
    match text.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

/// "@@ -1,2 +3,4 @@ fn main()" in its parts.
fn place(line: &str) -> Option<(Span, Span, &str)> {
    let (spans, within) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = spans.split_once(" +")?;
    Some((span(old)?, span(new)?, within.trim()))
}

/// The lines of a patch, and whether all it announced were there.
pub fn parse(patch: &str) -> (Vec<Line>, bool) {
    let mut out = Vec::new();
    // The next line's number on each side, and how many are still to come.
    let (mut old, mut new) = (0u32, 0u32);
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let mut whole = true;
    for line in patch.split('\n') {
        if (old_left, new_left) == (0, 0) {
            if let Some((was, is, within)) = place(line) {
                // (With no lines on a side, it names the one before.)
                old = was.0.saturating_add(u32::from(was.1 == 0));
                new = is.0.saturating_add(u32::from(is.1 == 0));
                (old_left, new_left) = (was.1, is.1);
                out.push(Line::new(Kind::Place, Some(old), Some(new), within));
                continue;
            }
            if !line.starts_with('\\') {
                // Nothing (the end), or what isn't a patch.
                whole &= line.is_empty();
                continue;
            }
        }
        let kind = match line.as_bytes().first() {
            Some(b'\\') => {
                out.push(Line::new(Kind::Note, None, None, line[1..].trim()));
                continue;
            }
            Some(b'+') => Kind::Added,
            Some(b'-') => Kind::Removed,
            // (Some tools drop the space of an empty line.)
            Some(b' ') | None => Kind::Same,
            _ => {
                whole = false;
                continue;
            }
        };
        let (on_old, on_new) = (kind != Kind::Added, kind != Kind::Removed);
        if (on_old && old_left == 0) || (on_new && new_left == 0) {
            whole = false;
            continue;
        }
        out.push(Line::new(
            kind,
            on_old.then_some(old),
            on_new.then_some(new),
            line.get(1..).unwrap_or_default(),
        ));
        if on_old {
            old = old.saturating_add(1);
            old_left -= 1;
        }
        if on_new {
            new = new.saturating_add(1);
            new_left -= 1;
        }
    }
    (out, whole && (old_left, new_left) == (0, 0))
}

/// A whole file as lines of one kind.
pub fn plain(text: &str, kind: Kind) -> Vec<Line> {
    let (on_old, on_new) = (kind != Kind::Added, kind != Kind::Removed);
    lines_of(text)
        .zip(1..)
        .map(|(line, n)| Line::new(kind, on_old.then_some(n), on_new.then_some(n), line))
        .collect()
}

fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    (!text.is_empty())
        .then(|| text.split('\n'))
        .into_iter()
        .flatten()
}

/// A line of a file is the one that `gh` gave. It writes control
/// characters, and in code their escapes too, as a terminal would:
/// `\u001b` as `\^[`.
fn same(file: &str, given: &str) -> bool {
    let (mut file, mut given) = (file, given);
    loop {
        let alike = file
            .bytes()
            .zip(given.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        // (Up to a whole character.)
        let alike = (0..=alike)
            .rev()
            .find(|&n| file.is_char_boundary(n) && given.is_char_boundary(n))
            .unwrap_or(0);
        (file, given) = (&file[alike..], &given[alike..]);
        if file.is_empty() && given.is_empty() {
            return true;
        }
        let (code, rest) = match file.strip_prefix('u') {
            // (The backslash before it was alike.)
            Some(escape) => match escape.get(..4).map(|hex| u32::from_str_radix(hex, 16)) {
                Some(Ok(code)) => (code, &escape[4..]),
                _ => return false,
            },
            None => match file.chars().next() {
                Some(c) => (c as u32, &file[c.len_utf8()..]),
                None => return false,
            },
        };
        let caret = match code {
            0..0x20 | 0x80..0xa0 => (code as u8 & 0x1f) + b'@',
            0x7f => b'?',
            _ => return false,
        };
        match given
            .strip_prefix('^')
            .and_then(|g| g.strip_prefix(caret as char))
        {
            Some(left) => (file, given) = (rest, left),
            None => return false,
        }
    }
}

/// `gh` may have written some of these lines otherwise than they are
/// (see [`same`]).
pub fn rewritten(lines: &[Line]) -> bool {
    lines.iter().any(|l| {
        l.text
            .match_indices("\\^")
            .any(|(at, _)| matches!(l.text.as_bytes().get(at + 2), Some(b'?'..=b'_')))
    })
}

/// About how many columns a line takes when drawn.
pub fn width(text: &str) -> usize {
    visible(text, true)
        .chars()
        .map(|c| match c as u32 {
            0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff => 2,
            0xfe30..=0xfe6f | 0xff00..=0xff60 | 0x1f300..=0x1faff | 0x20000..=0x3ffff => 2,
            _ => 1,
        })
        .sum()
}

/// The whole file as it is now (`text`), with the changes in their
/// places. `None` when they don't fit: it is another version of it.
pub fn within(changes: &[Line], text: &str) -> Option<Vec<Line>> {
    let now: Vec<&str> = lines_of(text).collect();
    let at = |new: u32| now.get(new.checked_sub(1)? as usize).copied();
    let mut out = Vec::with_capacity(now.len() + changes.len());
    let (mut old, mut new) = (1u32, 1u32);
    for line in changes {
        match line.kind {
            Kind::Place => {
                while Some(new) < line.new {
                    out.push(Line::new(Kind::Same, Some(old), Some(new), at(new)?));
                    (old, new) = (old + 1, new + 1);
                }
                if (Some(old), Some(new)) != (line.old, line.new) {
                    return None;
                }
            }
            Kind::Note => out.push(line.clone()),
            _ => {
                if line.new.is_some() {
                    // (As it is in the file, not as gh wrote it.)
                    if line.new != Some(new) || !same(at(new)?, &line.text) {
                        return None;
                    }
                    out.push(Line {
                        text: at(new)?.to_string(),
                        ..line.clone()
                    });
                    new += 1;
                } else {
                    out.push(line.clone());
                }
                if line.old.is_some() {
                    old += 1;
                }
            }
        }
    }
    while let Some(text) = at(new) {
        out.push(Line::new(Kind::Same, Some(old), Some(new), text));
        (old, new) = (old + 1, new + 1);
    }
    Some(out)
}

/// Where each run of changed lines starts.
pub fn stops(lines: &[Line]) -> Vec<usize> {
    (0..lines.len())
        .filter(|&ix| lines[ix].changed() && (ix == 0 || !lines[ix - 1].changed()))
        .collect()
}

/// Some lines end the Windows way and some don't, so the endings show:
/// else a change of only those would look like no change.
pub fn mixed_endings(lines: &[Line]) -> bool {
    let mut code = lines
        .iter()
        .filter(|l| !matches!(l.kind, Kind::Place | Kind::Note))
        .map(|l| l.text.ends_with('\r'));
    match code.next() {
        Some(first) => code.any(|other| other != first),
        None => false,
    }
}

/// A line as it is drawn. Tabs become spaces, and what would be unseen or
/// would change the order the line reads in (which can hide what code
/// does) is written out.
pub fn visible(text: &str, endings: bool) -> String {
    let (text, windows) = match text.strip_suffix('\r') {
        Some(text) => (text, true),
        None => (text, false),
    };
    let mut out = String::with_capacity(text.len().min(LONGEST * 4));
    let mut width = 0;
    let mut chars = text.chars();
    for c in chars.by_ref().take(LONGEST) {
        match c {
            '\t' => {
                let n = 4 - width % 4;
                out.extend(std::iter::repeat_n(' ', n));
                width += n;
            }
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}' | '\u{feff}') =>
            {
                let written = format!("<U+{:04X}>", c as u32);
                width += written.len();
                out.push_str(&written);
            }
            c => {
                out.push(c);
                width += 1;
            }
        }
    }
    match chars.count() {
        0 if windows && endings => out.push('␍'),
        0 => {}
        more => out.push_str(&format!(" … {more} more characters")),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "@@ -2,3 +2,4 @@ fn main() {\n b\n-c\n+C\n+C2\n d\n@@ -9 +9,0 @@\n-i";

    fn short(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                let n = |n: Option<u32>| n.map_or("-".into(), |n| n.to_string());
                format!("{:?} {} {} {}", l.kind, n(l.old), n(l.new), l.text)
            })
            .collect()
    }

    #[test]
    fn numbers_each_line_on_its_side() {
        let (lines, whole) = parse(PATCH);
        assert!(whole);
        assert_eq!(
            short(&lines),
            [
                "Place 2 2 fn main() {",
                "Same 2 2 b",
                "Removed 3 - c",
                "Added - 3 C",
                "Added - 4 C2",
                "Same 4 5 d",
                "Place 9 10 ",
                "Removed 9 - i",
            ]
        );
        assert_eq!(stops(&lines), [2, 7]);
    }

    #[test]
    fn new_and_deleted_files_and_a_missing_last_newline() {
        let (lines, whole) =
            parse("@@ -0,0 +1,2 @@\n+a\n+--- not a header\n\\ No newline at end of file");
        assert!(whole);
        assert_eq!(
            short(&lines),
            [
                "Place 1 1 ",
                "Added - 1 a",
                "Added - 2 --- not a header",
                "Note - - No newline at end of file",
            ]
        );
        let (lines, whole) = parse("@@ -1 +0,0 @@\n-a\n");
        assert!(whole);
        assert_eq!(lines[1].old, Some(1));
        // The note belongs to the old side here, and lines still follow.
        let (lines, whole) = parse("@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a");
        assert!(whole);
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn a_line_that_looks_like_a_place_is_still_a_line() {
        let (lines, whole) = parse("@@ -1,2 +1,2 @@\n @@ -5 +5 @@\n-x\n+y");
        assert!(whole);
        assert_eq!(lines[1].text, "@@ -5 +5 @@");
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn says_when_lines_are_missing_or_it_is_no_patch() {
        assert!(!parse("@@ -1,3 +1,3 @@\n a\n b").1);
        assert!(!parse("something else").1);
        assert!(!parse("@@ -1 +1 @@\n a\n+too many").1);
        assert_eq!(parse(""), (Vec::new(), true));
        // Numbers at the very end don't overflow.
        let _ = parse("@@ -4294967295,2 +4294967295,2 @@\n a\n b");
    }

    #[test]
    fn puts_the_changes_into_the_whole_file() {
        let (changes, _) = parse(PATCH);
        let text = "a\nb\nC\nC2\nd\ne\nf\ng\nh\nj\n";
        let all = within(&changes, text).unwrap();
        assert_eq!(
            short(&all),
            [
                "Same 1 1 a",
                "Same 2 2 b",
                "Removed 3 - c",
                "Added - 3 C",
                "Added - 4 C2",
                "Same 4 5 d",
                "Same 5 6 e",
                "Same 6 7 f",
                "Same 7 8 g",
                "Same 8 9 h",
                "Removed 9 - i",
                "Same 10 10 j",
            ]
        );
        // Another version of the file, or one cut short.
        assert_eq!(within(&changes, "a\nb\nX\nC2\nd\ne\nf\ng\nh\nj\n"), None);
        assert_eq!(within(&changes, "a\nb\n"), None);
        assert_eq!(
            short(&plain("x\n\n", Kind::Added)),
            ["Added - 1 x", "Added - 2 "]
        );
        assert_eq!(plain("", Kind::Added), []);
    }

    #[test]
    fn a_line_gh_wrote_otherwise_still_fits() {
        assert!(same(r#"a\u0000b\u001b[0m é"#, r#"a\^@b\^[[0m é"#));
        assert!(same("x\u{1b}[1m", "x^[[1m"));
        assert!(same(r"\^[a-z]", r"\^[a-z]"));
        assert!(!same(r"a\u0041", r"a\^A") && !same("é", "è") && !same("ab", "a"));
        let (changes, _) = parse("@@ -1 +1 @@\n-a\n+b\\^@");
        assert!(rewritten(&changes) && !rewritten(&parse(PATCH).0));
        let all = within(&changes, "b\\u0000\n").unwrap();
        assert_eq!(all[1].text, r"b\u0000");
    }

    #[test]
    fn nothing_in_a_line_stays_unseen() {
        assert_eq!(visible("\ta\tb", false), "    a   b");
        assert_eq!(
            visible("if x\u{202e} {\u{1b}[31m", false),
            "if x<U+202E> {<U+001B>[31m"
        );
        assert_eq!(visible("a\r", false), "a");
        assert_eq!(visible("a\r", true), "a␍");
        assert_eq!((width("a\tb"), width("漢字"), width("\u{202e}")), (5, 4, 8));
        let long = "é".repeat(LONGEST + 5);
        assert!(visible(&long, false).ends_with("é … 5 more characters"));
        let (lines, _) = parse("@@ -1 +1 @@\n-a\r\n+a");
        assert!(mixed_endings(&lines));
        let (lines, _) = parse("@@ -1 +1 @@\n-a\r\n+b\r");
        assert!(!mixed_endings(&lines));
    }
}
