//! The colors of code that is only shown, such as in a chat: SQL and JSON.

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
    let sql = is_sql(lang);
    let json = ["json", "jsonc", "json5"];
    if !sql && !json.iter().any(|name| lang.eq_ignore_ascii_case(name)) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut at = 0;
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
            // (A name, in SQL.)
            '"' | '`' if sql => (quoted(rest, c, false), None),
            '"' => {
                let len = quoted(rest, '"', true);
                let key = rest[len..].trim_start().starts_with(':');
                (len, (!key).then_some(Kind::String))
            }
            '0'..='9' => {
                let part = |c: char| c.is_ascii_alphanumeric() || c == '.';
                (until(rest, part), Some(Kind::Number))
            }
            c if c.is_alphabetic() || c == '_' => {
                let len = until(rest, |c| c.is_alphanumeric() || c == '_' || c == '$');
                let word = rest[..len].to_ascii_uppercase();
                let kind = match word.as_str() {
                    "TRUE" | "FALSE" | "NULL" => Some(Kind::Constant),
                    _ if !sql => None,
                    word if KEYWORDS.contains(word) => Some(Kind::Keyword),
                    _ => rest[len..].starts_with('(').then_some(Kind::Function),
                };
                (len, kind)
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
                ("'it'", String),
                ("'s'", String),
                ("from", Keyword),
                ("/* b */", Comment),
                ("where", Keyword),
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
    fn json() {
        use Kind::*;
        assert_eq!(
            found("json", r#"{"a": -1, "b": [true, "x\"y"]}"#),
            [("1", Number), ("true", Constant), (r#""x\"y""#, String)]
        );
        assert!(found("rust", "fn main() { 1 }").is_empty());
    }
}
