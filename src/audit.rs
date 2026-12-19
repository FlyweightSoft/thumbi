//! Audit columns (`created_at`, `updated_by`, …) kept at the end of a table.
//!
//! A column added later lands after them; this writes the script that puts
//! them last again, in a set order. The names and their order come from
//! Settings, or from a list kept for one database. The script is only
//! written — it opens in an editor to be read and run by hand.

use std::collections::BTreeMap;

use crate::db;

/// The list a new install starts with.
pub const DEFAULT: &str = "created_at, created_by, created_ip, updated_at, updated_by, updated_ip";

/// The names typed (`a, b` or `a b`), in the order typed, once each.
pub fn parse(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let name = part.trim().trim_matches(|c| c == '`' || c == '"');
        if !name.is_empty() && !out.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    out
}

// ---- the list of one database ---------------------------------------------

type ListFile = BTreeMap<String, String>;

fn path() -> std::path::PathBuf {
    db::connections_path().with_file_name("audit_columns.json")
}

fn read() -> ListFile {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The list kept for one `connection/database`, if it has its own.
pub fn own_list(scope: &str) -> Option<String> {
    read().remove(scope)
}

/// The audit columns of one `connection/database`: its own list, else the
/// one in Settings.
pub fn for_database(scope: &str) -> Vec<String> {
    match own_list(scope) {
        Some(text) => parse(&text),
        None => parse(&crate::settings::get().audit_columns),
    }
}

/// Keep a list for one database, or (None) go back to the one in Settings.
pub fn set_for_database(scope: &str, list: Option<&str>) {
    let mut all = read();
    match list {
        Some(text) => all.insert(scope.to_string(), parse(text).join(", ")),
        None => all.remove(scope),
    };
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = std::fs::write(path(), text);
    }
}

// ---- what has to move ------------------------------------------------------

/// A column to move, and the column it goes after (None: first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub column: String,
    pub after: Option<String>,
}

/// The moves that put a table's audit columns last, in the list's order:
/// every other column keeps its place. Empty when they already are.
/// Names match whatever their case; the table's spelling is used.
pub fn plan(current: &[String], audit: &[String]) -> Vec<Move> {
    let is_audit = |c: &String| audit.iter().any(|a| a.eq_ignore_ascii_case(c));
    let others: Vec<&String> = current.iter().filter(|c| !is_audit(c)).collect();
    let last: Vec<&String> = audit
        .iter()
        .filter_map(|a| current.iter().find(|c| c.eq_ignore_ascii_case(a)))
        .collect();
    let target: Vec<&String> = others.iter().chain(&last).copied().collect();
    let in_place = current
        .iter()
        .zip(&target)
        .take_while(|(a, b)| a == *b)
        .count();
    if in_place == current.len() {
        return Vec::new();
    }
    // Moving an audit column to the end disturbs none before it, so only
    // those past the part already in place move (all of them when another
    // column sits behind one).
    let from = in_place.max(others.len());
    (from..target.len())
        .map(|i| Move {
            column: target[i].clone(),
            after: i.checked_sub(1).map(|p| target[p].clone()),
        })
        .collect()
}

// ---- MySQL / MariaDB -------------------------------------------------------

/// The columns of a `SHOW CREATE TABLE` text: (name, the definition as
/// written — everything after the name, without the closing comma).
pub fn mysql_columns(create: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in create.lines().skip(1) {
        let line = line.trim();
        let Some(rest) = line.strip_prefix('`') else {
            continue; // a key, a constraint, or the closing line
        };
        // The name ends at the first backtick that is not doubled.
        let (mut name, mut end, mut chars) = (String::new(), None, rest.char_indices().peekable());
        while let Some((i, c)) = chars.next() {
            if c != '`' {
                name.push(c);
            } else if chars.peek().is_some_and(|(_, n)| *n == '`') {
                name.push('`');
                chars.next();
            } else {
                end = Some(i + 1);
                break;
            }
        }
        let Some(end) = end else { continue };
        let def = rest[end..].trim();
        out.push((
            name,
            def.strip_suffix(',').unwrap_or(def).trim().to_string(),
        ));
    }
    out
}

/// `ALTER TABLE … MODIFY COLUMN … AFTER …` moving the audit columns of the
/// table whose `SHOW CREATE TABLE` text is `create` to the end. Each column
/// keeps its definition exactly as the server wrote it. None: nothing moves.
pub fn mysql_script(target: &str, create: &str, audit: &[String]) -> Option<String> {
    let q = |s: &str| crate::engine::Dialect::MySql.quote(s);
    let columns = mysql_columns(create);
    let names: Vec<String> = columns.iter().map(|(n, _)| n.clone()).collect();
    let moves = plan(&names, audit);
    if moves.is_empty() {
        return None;
    }
    let clauses: Vec<String> = moves
        .iter()
        .filter_map(|m| {
            let def = &columns.iter().find(|(n, _)| *n == m.column)?.1;
            Some(format!(
                "  MODIFY COLUMN {} {def} {}",
                q(&m.column),
                match &m.after {
                    Some(a) => format!("AFTER {}", q(a)),
                    None => "FIRST".to_string(),
                }
            ))
        })
        .collect();
    Some(format!("ALTER TABLE {target}\n{};", clauses.join(",\n")))
}

// ---- PostgreSQL ------------------------------------------------------------

/// What Postgres knows of one column, as far as moving it needs.
#[derive(Debug, Clone, Default)]
pub struct PgColumn {
    pub name: String,
    /// `format_type`: `timestamp with time zone`, `character varying(64)`.
    pub sql_type: String,
    pub not_null: bool,
    pub default: Option<String>,
    pub comment: Option<String>,
    /// Why the column cannot be re-added (an identity, a view reading it…).
    pub blocked: Option<String>,
    /// `CREATE INDEX …` of the plain indexes that include it.
    pub indexes: Vec<String>,
    /// (name, `pg_get_constraintdef`) of the constraints that include it.
    pub constraints: Vec<(String, String)>,
}

/// Postgres has no column order to change: a column is last when it is the
/// newest. So each audit column is added again under a spare name, filled
/// from the old one, and takes its name — the table itself, and everything
/// that does not name these columns, stays as it is. None: nothing moves.
pub fn pg_script(target: &str, columns: &[PgColumn], audit: &[String]) -> Option<String> {
    let q = |s: &str| crate::engine::Dialect::Postgres.quote(s);
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let moves = plan(&names, audit);
    if moves.is_empty() {
        return None;
    }
    let mut out = vec![
        "-- Postgres cannot reorder columns, so each audit column is added again".to_string(),
        "-- at the end, filled from the old one, and takes its name. The table is".to_string(),
        "-- locked meanwhile and rewritten once per column: VACUUM it afterwards.".to_string(),
        "-- Triggers, policies and column grants that name these columns are not".to_string(),
        "-- carried over — check them before running.".to_string(),
        "BEGIN;".to_string(),
        format!("LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE;"),
    ];
    let (mut indexes, mut constraints): (Vec<String>, Vec<(String, String)>) = Default::default();
    let mut moved = 0;
    for m in &moves {
        let Some(c) = columns.iter().find(|c| c.name == m.column) else {
            continue;
        };
        if let Some(why) = &c.blocked {
            out.push(format!("-- {} is left where it is: {why}.", q(&c.name)));
            continue;
        }
        moved += 1;
        let (old, new) = (q(&c.name), q(&format!("{}__new", c.name)));
        out.push(String::new());
        out.push(format!(
            "ALTER TABLE {target} ADD COLUMN {new} {};",
            c.sql_type
        ));
        out.push(format!("UPDATE {target} SET {new} = {old};"));
        out.push(format!("ALTER TABLE {target} DROP COLUMN {old};"));
        out.push(format!(
            "ALTER TABLE {target} RENAME COLUMN {new} TO {old};"
        ));
        if let Some(d) = &c.default {
            out.push(format!(
                "ALTER TABLE {target} ALTER COLUMN {old} SET DEFAULT {d};"
            ));
        }
        if c.not_null {
            out.push(format!(
                "ALTER TABLE {target} ALTER COLUMN {old} SET NOT NULL;"
            ));
        }
        if let Some(text) = &c.comment {
            out.push(format!(
                "COMMENT ON COLUMN {target}.{old} IS {};",
                crate::engine::Dialect::Postgres.literal(text)
            ));
        }
        for ix in &c.indexes {
            if !indexes.contains(ix) {
                indexes.push(ix.clone());
            }
        }
        for con in &c.constraints {
            if !constraints.contains(con) {
                constraints.push(con.clone());
            }
        }
    }
    if moved == 0 {
        // Nothing can be moved: say why, as comments only.
        let why: Vec<&str> = out
            .iter()
            .filter(|l| l.contains("is left where it is"))
            .map(String::as_str)
            .collect();
        return Some(format!("-- {target}: nothing moved.\n{}", why.join("\n")));
    }
    if !indexes.is_empty() || !constraints.is_empty() {
        out.push(String::new());
        out.push("-- Dropped with the old columns:".to_string());
    }
    for ix in indexes {
        out.push(format!("{ix};"));
    }
    for (name, def) in constraints {
        out.push(format!(
            "ALTER TABLE {target} ADD CONSTRAINT {} {def};",
            q(&name)
        ));
    }
    out.push("COMMIT;".to_string());
    Some(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn typed_names_are_read_in_order_once() {
        assert_eq!(
            parse("created_at, `Created_By`;updated_at  created_at"),
            names(&["created_at", "Created_By", "updated_at"])
        );
        assert_eq!(parse(DEFAULT).len(), 6);
        assert!(parse(" , ").is_empty());
    }

    #[test]
    fn only_what_is_out_of_place_moves() {
        let audit = parse(DEFAULT);
        let mv = |cols: &[&str]| -> Vec<(String, Option<String>)> {
            plan(&names(cols), &audit)
                .into_iter()
                .map(|m| (m.column, m.after))
                .collect()
        };
        // Already last, in order.
        assert!(mv(&["id", "name", "created_at", "updated_at"]).is_empty());
        assert!(mv(&["id", "name"]).is_empty());
        // A business column added after them: both go behind it.
        assert_eq!(
            mv(&["id", "created_at", "updated_at", "price"]),
            vec![
                ("created_at".into(), Some("price".into())),
                ("updated_at".into(), Some("created_at".into())),
            ]
        );
        // Last, but in another order: only from the first wrong one on.
        assert_eq!(
            mv(&["id", "created_at", "updated_at", "created_by"]),
            vec![
                ("created_by".into(), Some("created_at".into())),
                ("updated_at".into(), Some("created_by".into())),
            ]
        );
        // The table's own spelling is kept.
        assert_eq!(
            mv(&["Created_At", "id"]),
            vec![("Created_At".into(), Some("id".into()))]
        );
        // A list of one's own sets the order.
        let own = parse("updated_at, created_at");
        assert_eq!(
            plan(&names(&["id", "created_at", "updated_at"]), &own)[0].column,
            "updated_at"
        );
    }

    const CREATE: &str = "CREATE TABLE `orders` (
  `id` bigint unsigned NOT NULL AUTO_INCREMENT,
  `created_at` timestamp NOT NULL DEFAULT CURRENT_TIMESTAMP,
  `updated_at` timestamp NULL DEFAULT NULL ON UPDATE CURRENT_TIMESTAMP COMMENT 'last change, by anyone',
  `created_by` varchar(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL,
  `total` decimal(12,2) NOT NULL DEFAULT '0.00',
  `tax``x` decimal(12,2) GENERATED ALWAYS AS ((`total` * 0.1)) VIRTUAL,
  PRIMARY KEY (`id`),
  KEY `ix_created` (`created_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4";

    #[test]
    fn mysql_columns_move_with_their_definitions_as_written() {
        let cols = mysql_columns(CREATE);
        assert_eq!(cols.len(), 6);
        assert_eq!(cols[5].0, "tax`x");
        assert_eq!(
            cols[5].1,
            "decimal(12,2) GENERATED ALWAYS AS ((`total` * 0.1)) VIRTUAL"
        );
        let sql = mysql_script("`shop`.`orders`", CREATE, &parse(DEFAULT)).unwrap();
        assert_eq!(
            sql,
            "ALTER TABLE `shop`.`orders`
  MODIFY COLUMN `created_at` timestamp NOT NULL DEFAULT CURRENT_TIMESTAMP AFTER `tax``x`,
  MODIFY COLUMN `created_by` varchar(64) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL AFTER `created_at`,
  MODIFY COLUMN `updated_at` timestamp NULL DEFAULT NULL ON UPDATE CURRENT_TIMESTAMP COMMENT 'last change, by anyone' AFTER `created_by`;"
        );
        // Nothing to do once they are last.
        assert!(
            mysql_script(
                "`t`",
                "CREATE TABLE `t` (\n  `id` int,\n  `created_at` date\n)",
                &parse(DEFAULT)
            )
            .is_none()
        );
    }

    #[test]
    fn postgres_columns_are_added_again_at_the_end() {
        let col = |name: &str| PgColumn {
            name: name.into(),
            sql_type: "timestamp with time zone".into(),
            ..Default::default()
        };
        let columns = vec![
            col("id"),
            PgColumn {
                not_null: true,
                default: Some("now()".into()),
                comment: Some("it's when".into()),
                indexes: vec!["CREATE INDEX ix_c ON public.t USING btree (created_at)".into()],
                constraints: vec![("ck".into(), "CHECK ((created_at IS NOT NULL))".into())],
                ..col("created_at")
            },
            PgColumn {
                blocked: Some("a view reads it".into()),
                ..col("updated_at")
            },
            col("price"),
        ];
        let sql = pg_script("\"public\".\"t\"", &columns, &parse(DEFAULT)).unwrap();
        for part in [
            "BEGIN;",
            "ADD COLUMN \"created_at__new\" timestamp with time zone;",
            "UPDATE \"public\".\"t\" SET \"created_at__new\" = \"created_at\";",
            "DROP COLUMN \"created_at\";",
            "RENAME COLUMN \"created_at__new\" TO \"created_at\";",
            "ALTER COLUMN \"created_at\" SET DEFAULT now();",
            "ALTER COLUMN \"created_at\" SET NOT NULL;",
            "IS 'it''s when';",
            "CREATE INDEX ix_c ON public.t USING btree (created_at);",
            "ADD CONSTRAINT \"ck\" CHECK ((created_at IS NOT NULL));",
            "-- \"updated_at\" is left where it is: a view reads it.",
            "COMMIT;",
        ] {
            assert!(sql.contains(part), "missing {part}\n{sql}");
        }
        assert!(!sql.contains("updated_at__new"));
        assert!(pg_script("t", &columns[..1], &parse(DEFAULT)).is_none());
        // Nothing movable: comments only, no transaction.
        let only = pg_script("t", &[columns[2].clone(), col("price")], &parse(DEFAULT)).unwrap();
        assert!(only.contains("nothing moved") && !only.contains("BEGIN"));
    }
}
