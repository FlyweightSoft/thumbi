//! The colors of code, in the editors and in a chat: SQL, JSON and YAML.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use gpui::Hsla;

use super::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Keyword,
    Function,
    String,
    Number,
    /// true, false, null.
    Constant,
    Comment,
    /// A table.
    Type,
    /// What is in something: a column after its table, a key.
    Property,
    Operator,
    Bracket,
}

impl Kind {
    pub fn color(self, theme: &Theme) -> Hsla {
        match self {
            Kind::Keyword => theme.code_keyword,
            Kind::Function => theme.code_function,
            Kind::String => theme.code_string,
            Kind::Number => theme.code_number,
            Kind::Constant => theme.code_constant,
            Kind::Comment => theme.code_comment,
            Kind::Type => theme.code_type,
            Kind::Property => theme.code_property,
            Kind::Operator => theme.code_operator,
            Kind::Bracket => theme.code_bracket,
        }
    }
}

/// Words of SQL besides those the editor suggests.
const MORE: &str = "ALL ANALYZE ANY BEGIN CASCADE COLUMN COMMIT CONFLICT CONSTRAINT DATABASE DO \
    EXPLAIN FETCH FILTER FIRST FOLLOWING FOR FUNCTION GRANT IF ILIKE INTERVAL LANGUAGE LAST \
    LATERAL MATERIALIZED NATURAL NOTHING NULLS ONLY PRECEDING PROCEDURE RANGE RECURSIVE RENAME \
    REPLACE RETURNING RETURNS REVOKE ROLLBACK ROW ROWS SCHEMA TEMPORARY TO TRANSACTION TRIGGER \
    UNBOUNDED USING";

static KEYWORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    let known = crate::complete::SQL_KEYWORDS.iter().copied();
    known
        .chain([MORE])
        .flat_map(str::split_whitespace)
        .collect()
});

/// Whether code marked so, in a Markdown block, is SQL.
pub fn is_sql(lang: &str) -> bool {
    const NAMES: [&str; 8] = [
        "sql",
        "postgresql",
        "postgres",
        "pgsql",
        "psql",
        "plpgsql",
        "mysql",
        "sqlite",
    ];
    NAMES.iter().any(|name| lang.eq_ignore_ascii_case(name))
}

/// What to color, in order. Nothing in a language it does not know.
pub fn kinds(lang: &str, code: &str) -> Vec<(Range<usize>, Kind)> {
    let is = |names: &[&str]| names.iter().any(|name| lang.eq_ignore_ascii_case(name));
    if is(&["yaml", "yml"]) {
        return yaml(code);
    }
    let sql = is_sql(lang);
    if !sql && !is(&["json", "jsonc", "json5"]) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut at = 0;
    // After FROM and the like: the next name is a table.
    let mut table = false;
    while let Some(c) = code[at..].chars().next() {
        let rest = &code[at..];
        let (len, kind) = match c {
            '-' if sql && rest.starts_with("--") => (line(rest), Some(Kind::Comment)),
            '/' if rest.starts_with("//") && !sql => (line(rest), Some(Kind::Comment)),
            '/' if rest.starts_with("/*") => {
                let end = rest.find("*/").map_or(rest.len(), |end| end + 2);
                (end, Some(Kind::Comment))
            }
            '\'' if sql => (quoted(rest, '\'', false), Some(Kind::String)),
            '"' | '`' if sql => {
                let len = quoted(rest, c, false);
                (len, name(code, at..at + len, &mut table))
            }
            '"' => {
                let len = quoted(rest, '"', true);
                let key = rest[len..].trim_start().starts_with(':');
                let kind = if key { Kind::Property } else { Kind::String };
                (len, Some(kind))
            }
            '0'..='9' => {
                let part = |c: char| c.is_ascii_alphanumeric() || c == '.';
                (until(rest, part), Some(Kind::Number))
            }
            c if c.is_alphabetic() || c == '_' => {
                let len = until(rest, |c| c.is_alphanumeric() || c == '_' || c == '$');
                let word = rest[..len].to_ascii_uppercase();
                let inside = code[..at].ends_with('.');
                let kind = match word.as_str() {
                    "TRUE" | "FALSE" | "NULL" if !inside => Some(Kind::Constant),
                    _ if !sql => None,
                    word if KEYWORDS.contains(word) && !inside => {
                        table = match word {
                            "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" => true,
                            "ONLY" | "LATERAL" | "IF" | "NOT" | "EXISTS" => table,
                            _ => false,
                        };
                        Some(Kind::Keyword)
                    }
                    _ if rest[len..].starts_with('(') && !table => Some(Kind::Function),
                    _ => name(code, at..at + len, &mut table),
                };
                (len, kind)
            }
            '(' | ')' | '[' | ']' | '{' | '}' => {
                table = false;
                (1, Some(Kind::Bracket))
            }
            '=' | '<' | '>' | '!' | '+' | '-' | '*' | '/' | '%' | '|' | '&' | '^' | '~' if sql => {
                (1, Some(Kind::Operator))
            }
            c => (c.len_utf8(), None),
        };
        if let Some(kind) = kind {
            found.push((at..at + len, kind));
        }
        at += len;
    }
    found
}

/// What a name of SQL is: of `a.b`, `a` is only where to find `b`. `table`
/// says that a table's name comes next.
fn name(code: &str, at: Range<usize>, table: &mut bool) -> Option<Kind> {
    if code[at.end..].starts_with('.') {
        return None;
    }
    if std::mem::take(table) {
        return Some(Kind::Type);
    }
    (code[..at.start].ends_with('.')).then_some(Kind::Property)
}

/// YAML, as far as a manifest goes: keys, and what is plainly a value.
fn yaml(code: &str) -> Vec<(Range<usize>, Kind)> {
    let mut found = Vec::new();
    let mut start = 0;
    // Under `key: |`, all that is further in is text.
    let mut block: Option<usize> = None;
    for full in code.split_inclusive('\n') {
        let text = full.trim_end();
        let from = start;
        start += full.len();
        let mut at = text.len() - text.trim_start().len();
        if text[at..].is_empty() {
            continue;
        }
        if block.is_some_and(|indent| at > indent) {
            found.push((from + at..from + text.len(), Kind::String));
            continue;
        }
        block = None;
        let indent = at;
        let mut add =
            |range: Range<usize>, kind| found.push((from + range.start..from + range.end, kind));
        if text.starts_with("---") || text == "..." {
            add(0..3, Kind::Operator);
            continue;
        }
        while text[at..].starts_with("- ") || &text[at..] == "-" {
            add(at..at + 1, Kind::Operator);
            at += 1;
            at += until(&text[at..], |c| c == ' ');
        }
        // (Before the value: a `#` in a quoted one is not a comment.)
        let quote = text[at..]
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''));
        let key = match quote {
            Some(quote) => quoted(&text[at..], quote, quote == '"'),
            None => {
                let rest = &text[at..];
                let ends = rest.match_indices(':').map(|(ix, _)| ix);
                let mut ends =
                    ends.filter(|ix| matches!(rest.as_bytes().get(ix + 1), None | Some(b' ')));
                ends.next().unwrap_or(0)
            }
        };
        let is_key = key > 0 && text[at + key..].starts_with(':') && !text[at..].starts_with('#');
        if is_key {
            add(at..at + key, Kind::Property);
            at += key + 1;
            at += until(&text[at..], |c| c == ' ');
        }
        while let Some(c) = text[at..].chars().next() {
            let rest = &text[at..];
            let (len, kind) = match c {
                '#' if at == 0 || text[..at].ends_with(' ') => (rest.len(), Some(Kind::Comment)),
                '"' | '\'' => (quoted(rest, c, c == '"'), Some(Kind::String)),
                '[' | ']' | '{' | '}' => (1, Some(Kind::Bracket)),
                ',' | ' ' => (1, None),
                '|' | '>'
                    if until(rest, |c| matches!(c, '|' | '>' | '-' | '+' | '0'..='9'))
                        == rest.len() =>
                {
                    block = Some(indent);
                    (rest.len(), Some(Kind::Operator))
                }
                _ => {
                    let len = until(rest, |c| !matches!(c, ' ' | ',' | ']' | '}'));
                    let word = &rest[..len];
                    // (A word of a longer text is not a value of its own.)
                    let alone = rest[len..].trim_start().chars().next();
                    let alone = alone.is_none_or(|c| matches!(c, ',' | ']' | '}' | '#'));
                    let kind = match word {
                        "true" | "false" | "null" | "~" if alone => Some(Kind::Constant),
                        _ if alone && word.parse::<f64>().is_ok() => Some(Kind::Number),
                        _ => None,
                    };
                    match alone || kind.is_some() {
                        true => (len, kind),
                        // The rest of a text, up to a comment after it.
                        false => (rest.find(" #").unwrap_or(rest.len()), None),
                    }
                }
            };
            if let Some(kind) = kind {
                add(at..at + len, kind);
            }
            at += len;
        }
    }
    found
}

fn until(text: &str, part: impl Fn(char) -> bool) -> usize {
    text.find(|c| !part(c)).unwrap_or(text.len())
}

fn line(text: &str) -> usize {
    until(text, |c| c != '\n')
}

/// As long as what starts with a quote, to where it ends or to the end of
/// it all. Two quotes in a row are two such texts, which looks the same.
fn quoted(text: &str, quote: char, escapes: bool) -> usize {
    let mut escaped = false;
    for (ix, c) in text.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if c == '\\' && escapes {
            escaped = true;
        } else if c == quote {
            return ix + 1;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::{Kind, kinds};

    fn found<'a>(lang: &str, code: &'a str) -> Vec<(&'a str, Kind)> {
        let found = kinds(lang, code).into_iter();
        found.map(|(range, kind)| (&code[range], kind)).collect()
    }

    #[test]
    fn sql() {
        use Kind::*;
        let code = "-- çok\nselect count(id), 'it''s', \"from\", x1 from a /* b */ where c > 1.5 and d is null";
        assert_eq!(
            found("PostgreSQL", code),
            [
                ("-- çok", Comment),
                ("select", Keyword),
                ("count", Function),
                ("(", Bracket),
                (")", Bracket),
                ("'it'", String),
                ("'s'", String),
                ("from", Keyword),
                ("a", Type),
                ("/* b */", Comment),
                ("where", Keyword),
                (">", Operator),
                ("1.5", Number),
                ("and", Keyword),
                ("is", Keyword),
                ("null", Constant),
            ]
        );
        // Not finished yet.
        assert_eq!(found("sql", "'ab"), [("'ab", String)]);
        assert_eq!(found("sql", "/* é"), [("/* é", Comment)]);
    }

    #[test]
    fn tables_and_their_columns() {
        use Kind::*;
        assert_eq!(
            found("sql", "from \"main\".\"item\" i join if (i.name)"),
            [
                ("from", Keyword),
                ("\"item\"", Type),
                ("join", Keyword),
                ("if", Keyword),
                ("(", Bracket),
                ("name", Property),
                (")", Bracket),
            ]
        );
        // A column may be called like a keyword.
        assert_eq!(found("sql", "t.order"), [("order", Property)]);
    }

    #[test]
    fn yaml() {
        use Kind::*;
        let code = "---\n# ç\nkind: Pod # x\nitems:\n  - name: \"a#b\"\n    port: 80\n    on: [true, x]\n  - http://a:1\nrun: |\n  a: 1\n\n  b\nend: 1 of 2\n";
        assert_eq!(
            found("yaml", code),
            [
                ("---", Operator),
                ("# ç", Comment),
                ("kind", Property),
                ("# x", Comment),
                ("items", Property),
                ("-", Operator),
                ("name", Property),
                ("\"a#b\"", String),
                ("port", Property),
                ("80", Number),
                ("on", Property),
                ("[", Bracket),
                ("true", Constant),
                ("]", Bracket),
                ("-", Operator),
                ("run", Property),
                ("|", Operator),
                ("a: 1", String),
                ("b", String),
                ("end", Property),
            ]
        );
    }

    #[test]
    fn json() {
        use Kind::*;
        assert_eq!(
            found("json", r#"{"a": -1, "b": [true, "x\"y"]}"#),
            [
                ("{", Bracket),
                (r#""a""#, Property),
                ("1", Number),
                (r#""b""#, Property),
                ("[", Bracket),
                ("true", Constant),
                (r#""x\"y""#, String),
                ("]", Bracket),
                ("}", Bracket),
            ]
        );
        assert!(found("rust", "fn main() { 1 }").is_empty());
    }
}
