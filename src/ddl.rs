//! Structure edits as each engine's DDL: column changes of the Structure
//! view, `CREATE TABLE` for a designed table, index create / drop / rename
//! and object renames. PostgreSQL syntax is the default; MySQL / MariaDB
//! redefine a column with `CHANGE COLUMN`. Changes an engine can't make in
//! place are errors, shown before anything runs.

use crate::db::IndexDef;
use crate::engine::{Dialect, Engine};
use crate::indexes::IndexRow;
use crate::structure::StructRow;

fn q(e: Engine, name: &str) -> String {
    e.dialect().quote(name)
}

fn lit(e: Engine, s: &str) -> String {
    e.dialect().literal(s)
}

/// Built-in types the Structure view's data_type picker offers (the
/// schema's own types are added from the database).
pub fn type_names(e: Engine) -> &'static [&'static str] {
    match e {
        Engine::MySql | Engine::MariaDb => &[
            "bigint",
            "binary",
            "bit",
            "blob",
            "bool",
            "char",
            "date",
            "datetime",
            "decimal",
            "double",
            "enum",
            "float",
            "int",
            "json",
            "longblob",
            "longtext",
            "mediumint",
            "mediumtext",
            "set",
            "smallint",
            "text",
            "time",
            "timestamp",
            "tinyint",
            "tinytext",
            "varbinary",
            "varchar(255)",
            "year",
        ],
        Engine::Sqlite => &[
            "BLOB", "BOOLEAN", "DATE", "DATETIME", "INTEGER", "NUMERIC", "REAL", "TEXT",
        ],
        _ => &[
            "bigint",
            "bigserial",
            "bit",
            "bool",
            "boolean",
            "box",
            "bytea",
            "char",
            "cidr",
            "circle",
            "date",
            "decimal",
            "double precision",
            "float4",
            "float8",
            "inet",
            "int2",
            "int4",
            "int8",
            "integer",
            "interval",
            "json",
            "jsonb",
            "line",
            "lseg",
            "macaddr",
            "money",
            "numeric",
            "path",
            "point",
            "polygon",
            "real",
            "serial",
            "smallint",
            "smallserial",
            "text",
            "time",
            "timestamp",
            "timestamptz",
            "timetz",
            "tsquery",
            "tsvector",
            "uuid",
            "varchar",
            "xml",
        ],
    }
}

/// Index methods the Indexes view's algorithm picker offers.
pub fn index_algorithms(e: Engine) -> &'static [&'static str] {
    match e {
        Engine::MySql | Engine::MariaDb => &["BTREE", "HASH", "FULLTEXT", "SPATIAL"],
        Engine::Sqlite => &["BTREE"],
        _ => &["BTREE", "HASH", "GIST", "GIN", "BRIN", "SPGIST"],
    }
}

/// A new query tab's first statement: the first rows of `table` in the
/// engine's own language (or a trivial statement without a table).
pub fn starter_query(e: Engine, schema: &str, table: Option<&str>) -> String {
    let Some(t) = table else {
        return match e {
            Engine::MongoDb => "db.getCollectionNames()".into(),
            Engine::Firestore => "db.listCollections()".into(),
            Engine::Redis => "INFO server".into(),
            _ => "SELECT 1;".into(),
        };
    };
    let target = target(e, schema, t);
    match e {
        Engine::MongoDb if t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
            format!("db.{t}.find({{}}).limit(100)")
        }
        Engine::MongoDb => format!(
            "db.getCollection({}).find({{}}).limit(100)",
            serde_json::json!(t)
        ),
        Engine::Firestore => match t.strip_prefix("**/") {
            Some(id) => format!("db.collectionGroup({}).limit(100)", serde_json::json!(id)),
            None => format!("db.collection({}).limit(100)", serde_json::json!(t)),
        },
        Engine::Redis => "SCAN 0 MATCH * COUNT 100".into(),
        _ => format!("SELECT * FROM {target} LIMIT 100;"),
    }
}

/// `schema.table` (just the table on schema-less engines).
pub fn target(e: Engine, schema: &str, table: &str) -> String {
    e.dialect().qualified(schema, table, e.caps().schemas)
}

/// A default as the engine reads it back into DDL. MySQL reports string
/// defaults unquoted (`abc`, where MariaDB says `'abc'`).
fn default_sql(e: Engine, d: &str) -> String {
    let t = d.trim();
    if e != Engine::MySql || t.starts_with('\'') || t.starts_with('(') || t.parse::<f64>().is_ok() {
        return t.to_string();
    }
    let u = t.to_uppercase();
    if u == "NULL"
        || u.starts_with("CURRENT_")
        || u.starts_with("NOW(")
        || u.starts_with("B'")
        || u == "TRUE"
        || u == "FALSE"
    {
        return t.to_string();
    }
    lit(e, t)
}

/// A MySQL column definition (`CHANGE COLUMN` restates the whole column).
fn mysql_column(e: Engine, r: &StructRow) -> String {
    let mut s = format!("{} {}", q(e, &r.name), r.sql_type);
    s.push_str(if r.nullable { " NULL" } else { " NOT NULL" });
    match r.default.as_deref() {
        Some("auto_increment") => s.push_str(" AUTO_INCREMENT"),
        Some(d) => s.push_str(&format!(" DEFAULT {}", default_sql(e, d))),
        None => {}
    }
    if let Some(c) = &r.comment {
        s.push_str(&format!(" COMMENT {}", lit(e, c)));
    }
    s
}

/// `col type [DEFAULT d] [NOT NULL]` for ADD COLUMN / CREATE TABLE.
fn column_def(e: Engine, r: &StructRow) -> String {
    if e.dialect() == Dialect::MySql {
        return mysql_column(e, r);
    }
    let mut s = format!("{} {}", q(e, &r.name), r.sql_type);
    if let Some(d) = &r.default {
        s.push_str(&format!(" DEFAULT {d}"));
    }
    if !r.nullable {
        s.push_str(" NOT NULL");
    }
    s
}

/// `COMMENT ON COLUMN t.c IS '…'` (PostgreSQL; MySQL keeps comments in
/// the column definition).
fn comment_stmt(e: Engine, t: &str, col: &str, comment: &Option<String>) -> Result<String, String> {
    if e != Engine::Postgres {
        return Err(format!("{} columns have no comments", e.label()));
    }
    Ok(format!(
        "COMMENT ON COLUMN {t}.{} IS {}",
        q(e, col),
        comment
            .as_deref()
            .map(|c| lit(e, c))
            .unwrap_or_else(|| "NULL".into())
    ))
}

/// Pending Structure-view changes of an existing table as statements:
/// drops, then per-column changes (renames first), then additions.
pub fn alter_columns(
    e: Engine,
    schema: &str,
    table: &str,
    rows: &[StructRow],
) -> Result<Vec<String>, String> {
    let t = target(e, schema, table);
    let mysql = e.dialect() == Dialect::MySql;
    let mut out = Vec::new();
    for r in rows.iter().filter(|r| r.deleted) {
        let Some(o) = &r.orig else { continue };
        out.push(format!("ALTER TABLE {t} DROP COLUMN {}", q(e, &o.name)));
    }
    for r in rows.iter().filter(|r| !r.deleted) {
        let Some(o) = &r.orig else { continue };
        let renamed = o.name != r.name;
        // Type names are case-insensitive.
        let retyped = !o.sql_type.eq_ignore_ascii_case(&r.sql_type);
        let renulled = o.nullable != r.nullable;
        let (redefaulted, recommented) = (o.default != r.default, o.comment != r.comment);
        if !(renamed || retyped || renulled || redefaulted || recommented) {
            continue;
        }
        if e == Engine::Sqlite && (retyped || renulled || redefaulted || recommented) {
            return Err(format!(
                "SQLite can only rename or drop the column “{}”. To change its type, default or \
                 NOT NULL, make a new table and copy the rows into it.",
                o.name
            ));
        }
        if mysql {
            // One statement restates the column.
            out.push(format!(
                "ALTER TABLE {t} CHANGE COLUMN {} {}",
                q(e, &o.name),
                mysql_column(e, r)
            ));
            continue;
        }
        let col = q(e, &r.name);
        if renamed {
            out.push(format!(
                "ALTER TABLE {t} RENAME COLUMN {} TO {col}",
                q(e, &o.name)
            ));
        }
        let ty = &r.sql_type;
        if retyped {
            out.push(format!(
                "ALTER TABLE {t} ALTER COLUMN {col} TYPE {ty} USING {col}::{ty}"
            ));
        }
        if renulled {
            out.push(format!(
                "ALTER TABLE {t} ALTER COLUMN {col} {} NOT NULL",
                if r.nullable { "DROP" } else { "SET" }
            ));
        }
        if redefaulted {
            out.push(match &r.default {
                Some(d) => format!("ALTER TABLE {t} ALTER COLUMN {col} SET DEFAULT {d}"),
                None => format!("ALTER TABLE {t} ALTER COLUMN {col} DROP DEFAULT"),
            });
        }
        if recommented {
            out.push(comment_stmt(e, &t, &r.name, &r.comment)?);
        }
    }
    for r in rows.iter().filter(|r| !r.deleted && r.orig.is_none()) {
        out.push(format!("ALTER TABLE {t} ADD COLUMN {}", column_def(e, r)));
        if r.comment.is_some() && !mysql {
            out.push(comment_stmt(e, &t, &r.name, &r.comment)?);
        }
    }
    Ok(out)
}

/// `CREATE TABLE` for a designed table (+ comment statements).
pub fn create_table(
    e: Engine,
    schema: &str,
    table: &str,
    rows: &[StructRow],
) -> Result<Vec<String>, String> {
    let t = target(e, schema, table);
    let cols: Vec<&StructRow> = rows.iter().filter(|r| !r.deleted).collect();
    let pk: Vec<String> = cols
        .iter()
        .filter(|r| r.pk)
        .map(|r| q(e, &r.name))
        .collect();
    let mut defs: Vec<String> = cols.iter().map(|r| column_def(e, r)).collect();
    if !pk.is_empty() {
        defs.push(format!("PRIMARY KEY ({})", pk.join(", ")));
    }
    let mut out = vec![format!(
        "CREATE TABLE {t} (\n    {}\n)",
        defs.join(",\n    ")
    )];
    // MySQL keeps comments in the column definitions.
    if e.dialect() != Dialect::MySql {
        for r in cols.iter().filter(|r| r.comment.is_some()) {
            out.push(comment_stmt(e, &t, &r.name, &r.comment)?);
        }
    }
    Ok(out)
}

/// `a, lower(b)` → `"a", lower(b)`: plain column names are quoted,
/// expressions and `col DESC` pass through as typed.
pub fn quote_list(e: Engine, list: &str) -> String {
    list.split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| {
            let (name, dir) = match c.rsplit_once(' ') {
                Some((n, d)) if d.eq_ignore_ascii_case("ASC") || d.eq_ignore_ascii_case("DESC") => {
                    (n.trim(), format!(" {d}"))
                }
                _ => (c, String::new()),
            };
            if name.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                format!("{}{dir}", q(e, name))
            } else {
                c.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `CREATE INDEX` for index row `row` named `name`.
pub fn create_index(
    e: Engine,
    schema: &str,
    table: &str,
    row: &IndexRow,
    name: &str,
) -> Result<String, String> {
    let t = target(e, schema, table);
    let unique = if row.unique { "UNIQUE " } else { "" };
    let cols = quote_list(e, &row.columns);
    let algo = row.algorithm.to_lowercase();
    let mut sql = match e {
        Engine::Postgres => {
            let mut s = format!(
                "CREATE {unique}INDEX {} ON {t} USING {algo} ({cols})",
                q(e, name)
            );
            if !row.include.trim().is_empty() {
                s.push_str(&format!(" INCLUDE ({})", quote_list(e, &row.include)));
            }
            s
        }
        Engine::MySql | Engine::MariaDb => {
            let using = match algo.as_str() {
                "btree" | "hash" => format!(" USING {}", algo.to_uppercase()),
                _ => String::new(),
            };
            let kind = match algo.as_str() {
                "fulltext" => "FULLTEXT ",
                "spatial" => "SPATIAL ",
                _ => unique,
            };
            format!("CREATE {kind}INDEX {} ON {t} ({cols}){using}", q(e, name))
        }
        // The index is named with the schema, its table without.
        Engine::Sqlite => format!(
            "CREATE {unique}INDEX {} ON {} ({cols})",
            target(e, schema, name),
            q(e, table)
        ),
        _ => return Err(format!("{} has no indexes to create", e.label())),
    };
    if let Some(c) = &row.condition {
        match e {
            Engine::Postgres | Engine::Sqlite => sql.push_str(&format!(" WHERE {c}")),
            _ => return Err(format!("{} indexes can't be partial", e.label())),
        }
    }
    Ok(sql)
}

pub fn drop_index(e: Engine, schema: &str, table: &str, o: &IndexDef) -> String {
    let t = target(e, schema, table);
    let mysql = matches!(e, Engine::MySql | Engine::MariaDb);
    if mysql && o.primary {
        return format!("ALTER TABLE {t} DROP PRIMARY KEY");
    }
    if let Some(con) = &o.constraint {
        return format!("ALTER TABLE {t} DROP CONSTRAINT {}", q(e, con));
    }
    if mysql {
        format!("DROP INDEX {} ON {t}", q(e, &o.name))
    } else {
        format!("DROP INDEX {}", target(e, schema, &o.name))
    }
}

/// Rename an index; `None` when the engine can't (drop + create instead).
pub fn rename_index(e: Engine, schema: &str, table: &str, old: &str, new: &str) -> Option<String> {
    let t = target(e, schema, table);
    Some(match e {
        Engine::Postgres => format!(
            "ALTER INDEX {} RENAME TO {}",
            target(e, schema, old),
            q(e, new)
        ),
        Engine::MySql | Engine::MariaDb => format!(
            "ALTER TABLE {t} RENAME INDEX {} TO {}",
            q(e, old),
            q(e, new)
        ),
        _ => return None,
    })
}

/// `COMMENT ON INDEX`, where the engine has index comments.
pub fn comment_index(
    e: Engine,
    schema: &str,
    name: &str,
    comment: &Option<String>,
) -> Option<String> {
    (e == Engine::Postgres).then(|| {
        format!(
            "COMMENT ON INDEX {} IS {}",
            target(e, schema, name),
            comment
                .as_deref()
                .map(|c| lit(e, c))
                .unwrap_or_else(|| "NULL".into())
        )
    })
}

/// Rename a table / view (`keyword`: TABLE, VIEW, MATERIALIZED VIEW, …).
pub fn rename_object(
    e: Engine,
    keyword: &str,
    schema: &str,
    old: &str,
    new: &str,
) -> Result<String, String> {
    let from = target(e, schema, old);
    Ok(match e {
        Engine::MySql | Engine::MariaDb => {
            format!("RENAME TABLE {from} TO {}", target(e, schema, new))
        }
        Engine::Sqlite if keyword != "TABLE" => {
            return Err("SQLite can't rename a view. Drop it and create it again.".into());
        }
        _ => format!("ALTER {keyword} {from} RENAME TO {}", q(e, new)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::GridColumnMeta;

    fn meta(name: &str, ty: &str, nullable: bool, default: Option<&str>) -> GridColumnMeta {
        GridColumnMeta {
            name: name.into(),
            pg_type: String::new(),
            sql_type: ty.into(),
            nullable,
            default: default.map(str::to_string),
            comment: None,
            is_pk: false,
            foreign_key: None,
            enum_values: Vec::new(),
        }
    }

    fn row(m: GridColumnMeta) -> StructRow {
        StructRow {
            name: m.name.clone(),
            sql_type: m.sql_type.clone(),
            nullable: m.nullable,
            default: m.default.clone(),
            comment: m.comment.clone(),
            deleted: false,
            pk: m.is_pk,
            orig: Some(m),
        }
    }

    fn new_col(name: &str, ty: &str) -> StructRow {
        StructRow {
            orig: None,
            name: name.into(),
            sql_type: ty.into(),
            nullable: true,
            default: None,
            comment: None,
            deleted: false,
            pk: false,
        }
    }

    #[test]
    fn mysql_restates_columns() {
        let mut a = row(meta("a", "varchar(10)", true, Some("x")));
        a.name = "a2".into();
        a.nullable = false;
        let id = row(meta("id", "int", false, Some("auto_increment")));
        let mut idc = id.clone();
        idc.comment = Some("key".into());
        let out =
            alter_columns(Engine::MySql, "shop", "t", &[a, idc, new_col("n", "int")]).unwrap();
        assert_eq!(
            out,
            [
                "ALTER TABLE `shop`.`t` CHANGE COLUMN `a` `a2` varchar(10) NOT NULL DEFAULT 'x'",
                "ALTER TABLE `shop`.`t` CHANGE COLUMN `id` `id` int NOT NULL AUTO_INCREMENT COMMENT 'key'",
                "ALTER TABLE `shop`.`t` ADD COLUMN `n` int NULL",
            ]
        );
    }

    #[test]
    fn postgres_alters_and_creates() {
        let mut a = row(meta("a", "int", true, None));
        a.sql_type = "bigint".into();
        a.nullable = false;
        a.default = Some("0".into());
        assert_eq!(
            alter_columns(Engine::Postgres, "public", "t", std::slice::from_ref(&a)).unwrap(),
            [
                r#"ALTER TABLE "public"."t" ALTER COLUMN "a" TYPE bigint USING "a"::bigint"#,
                r#"ALTER TABLE "public"."t" ALTER COLUMN "a" SET NOT NULL"#,
                r#"ALTER TABLE "public"."t" ALTER COLUMN "a" SET DEFAULT 0"#,
            ]
        );
        let mut pk = new_col("id", "serial");
        pk.pk = true;
        pk.nullable = false;
        let mut v = new_col("v", "text");
        v.comment = Some("note".into());
        assert_eq!(
            create_table(Engine::Postgres, "public", "n", &[pk, v]).unwrap(),
            [
                "CREATE TABLE \"public\".\"n\" (\n    \"id\" serial NOT NULL,\n    \"v\" text,\n    PRIMARY KEY (\"id\")\n)",
                r#"COMMENT ON COLUMN "public"."n"."v" IS 'note'"#,
            ]
        );
        // MariaDB speaks the MySQL dialect.
        let mut rn = row(meta("a", "text", true, None));
        rn.name = "b".into();
        assert_eq!(
            alter_columns(Engine::MariaDb, "shop", "t", &[rn]).unwrap(),
            ["ALTER TABLE `shop`.`t` CHANGE COLUMN `a` `b` text NULL"]
        );
    }

    #[test]
    fn index_ddl() {
        let r = IndexRow {
            orig: None,
            name: String::new(),
            algorithm: "BTREE".into(),
            unique: true,
            columns: "email, created_at DESC".into(),
            condition: None,
            include: String::new(),
            comment: None,
            deleted: false,
        };
        assert_eq!(
            create_index(Engine::MySql, "shop", "t", &r, "t_idx").unwrap(),
            "CREATE UNIQUE INDEX `t_idx` ON `shop`.`t` (`email`, `created_at` DESC) USING BTREE"
        );
        assert_eq!(
            create_index(Engine::Postgres, "public", "t", &r, "t_idx").unwrap(),
            r#"CREATE UNIQUE INDEX "t_idx" ON "public"."t" USING btree ("email", "created_at" DESC)"#
        );
        assert_eq!(
            rename_index(Engine::MySql, "shop", "t", "a", "b").unwrap(),
            "ALTER TABLE `shop`.`t` RENAME INDEX `a` TO `b`"
        );
        assert!(rename_index(Engine::Redis, "0", "t", "a", "b").is_none());
        assert_eq!(
            rename_object(Engine::Postgres, "TABLE", "public", "a", "b").unwrap(),
            r#"ALTER TABLE "public"."a" RENAME TO "b""#
        );
        assert_eq!(
            rename_object(Engine::MySql, "TABLE", "shop", "a", "b").unwrap(),
            "RENAME TABLE `shop`.`a` TO `shop`.`b`"
        );
    }
}

/// Structure edits end to end on the local containers, on a scratch table
/// of the test's own (`database_ddl`, dropped at the end).
#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::db::{GridColumnMeta, Stmt};
    use crate::drivers::live;

    fn rows_of(cols: &[GridColumnMeta]) -> Vec<StructRow> {
        cols.iter()
            .map(|m| StructRow {
                orig: Some(m.clone()),
                name: m.name.clone(),
                sql_type: m.sql_type.clone(),
                nullable: m.nullable,
                default: m.default.clone(),
                comment: m.comment.clone(),
                deleted: false,
                pk: m.is_pk,
            })
            .collect()
    }

    fn new_row(name: &str, ty: &str, pk: bool) -> StructRow {
        StructRow {
            orig: None,
            name: name.into(),
            sql_type: ty.into(),
            nullable: !pk,
            default: None,
            comment: None,
            deleted: false,
            pk,
        }
    }

    fn run(db: &crate::drivers::Db, sqls: Vec<String>, what: &str) {
        let stmts: Vec<Stmt> = sqls.iter().cloned().map(Stmt::plain).collect();
        crate::db::runtime()
            .block_on(db.driver().batch(stmts))
            .unwrap_or_else(|e| panic!("{} {what}: {e}\n{sqls:#?}", db.engine().label()));
    }

    #[test]
    fn live_structure_edits() {
        let rt = crate::db::runtime();
        // (engine, port, user, database, password, schema, int, text, wider int)
        type Case = (
            Engine,
            u16,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        );
        let cases: Vec<Case> = vec![
            (
                Engine::MySql,
                33306,
                "root",
                "shop",
                "database",
                "shop",
                "int",
                "varchar(100)",
                "bigint",
            ),
            (
                Engine::MariaDb,
                33307,
                "root",
                "shop",
                "database",
                "shop",
                "int",
                "varchar(100)",
                "bigint",
            ),
            (
                Engine::Postgres,
                55432,
                "database",
                "database_dev",
                "database",
                "database_scratch",
                "int4",
                "text",
                "int8",
            ),
        ];
        for (e, port, user, database, pass, schema, int, text, wide) in cases {
            let c = live::conn(e, port, user, database);
            if !live::reachable(port) {
                continue;
            }
            let db = rt
                .block_on(crate::drivers::connect(
                    &c,
                    c.host.clone(),
                    c.port,
                    pass.into(),
                ))
                .unwrap();
            let d = db.driver();
            if e == Engine::Postgres {
                rt.block_on(d.exec("CREATE SCHEMA IF NOT EXISTS database_scratch".into()))
                    .unwrap();
            }
            for t in ["database_ddl", "database_ddl2"] {
                let _ = rt.block_on(d.exec(format!("DROP TABLE {}", target(e, schema, t))));
            }
            // Create.
            run(
                &db,
                create_table(
                    e,
                    schema,
                    "database_ddl",
                    &[new_row("id", int, true), new_row("name", text, false)],
                )
                .unwrap(),
                "create",
            );
            let cols = rt
                .block_on(d.columns(schema.into(), "database_ddl".into()))
                .unwrap();
            assert_eq!(
                cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                ["id", "name"],
                "{}",
                e.label()
            );
            assert!(cols[0].is_pk, "{}: id not pk", e.label());
            // Round 1: rename, comment, add.
            let mut rows = rows_of(&cols);
            rows[1].name = "full_name".into();
            rows[1].comment = Some("who's this".into());
            rows.push(new_row("age", int, false));
            run(
                &db,
                alter_columns(e, schema, "database_ddl", &rows).unwrap(),
                "alter 1",
            );
            let cols = rt
                .block_on(d.columns(schema.into(), "database_ddl".into()))
                .unwrap();
            let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
            assert!(
                names.contains(&"age") && !names.contains(&"name"),
                "{}: {names:?}",
                e.label()
            );
            let text_col = "full_name";
            let fc = cols.iter().find(|c| c.name == text_col).unwrap();
            assert_eq!(
                fc.comment.as_deref(),
                Some("who's this"),
                "{}: comment",
                e.label()
            );
            // Round 2: widen a type, NOT NULL, a default.
            {
                let mut rows = rows_of(&cols);
                let age = rows.iter_mut().find(|r| r.name == "age").unwrap();
                age.sql_type = wide.into();
                age.default = Some("0".into());
                let fname = rows.iter_mut().find(|r| r.name == text_col).unwrap();
                fname.nullable = false;
                run(
                    &db,
                    alter_columns(e, schema, "database_ddl", &rows).unwrap(),
                    "alter 2",
                );
                let cols = rt
                    .block_on(d.columns(schema.into(), "database_ddl".into()))
                    .unwrap();
                let age = cols.iter().find(|c| c.name == "age").unwrap();
                assert!(
                    age.sql_type
                        .to_lowercase()
                        .contains(&wide.to_lowercase()[..3]),
                    "{}: age type {}",
                    e.label(),
                    age.sql_type
                );
                assert!(
                    age.default.as_deref().is_some_and(|d| d.contains('0')),
                    "{}: age default {:?}",
                    e.label(),
                    age.default
                );
            }
            // Indexes (where the engine has them).
            if e.caps().indexes {
                let ix = IndexRow {
                    orig: None,
                    name: "database_ddl_age_idx".into(),
                    algorithm: index_algorithms(e)[0].into(),
                    unique: false,
                    columns: "age".into(),
                    condition: None,
                    include: String::new(),
                    comment: None,
                    deleted: false,
                };
                run(
                    &db,
                    vec![create_index(e, schema, "database_ddl", &ix, &ix.name).unwrap()],
                    "create index",
                );
                let defs = rt
                    .block_on(d.indexes(schema.into(), "database_ddl".into()))
                    .unwrap();
                let def = defs
                    .iter()
                    .find(|d| d.name.eq_ignore_ascii_case("database_ddl_age_idx"))
                    .unwrap_or_else(|| panic!("{}: {defs:?}", e.label()))
                    .clone();
                let mut last = def.name.clone();
                if let Some(sql) = rename_index(
                    e,
                    schema,
                    "database_ddl",
                    &def.name,
                    "database_ddl_age_idx2",
                ) {
                    run(&db, vec![sql], "rename index");
                    last = "database_ddl_age_idx2".into();
                }
                let defs = rt
                    .block_on(d.indexes(schema.into(), "database_ddl".into()))
                    .unwrap();
                let def = defs
                    .iter()
                    .find(|d| d.name.eq_ignore_ascii_case(&last))
                    .unwrap_or_else(|| panic!("{}: {defs:?}", e.label()))
                    .clone();
                run(
                    &db,
                    vec![drop_index(e, schema, "database_ddl", &def)],
                    "drop index",
                );
                let defs = rt
                    .block_on(d.indexes(schema.into(), "database_ddl".into()))
                    .unwrap();
                assert!(
                    !defs.iter().any(|d| d.name.eq_ignore_ascii_case(&last)),
                    "{}: index still there",
                    e.label()
                );
            }
            // Rename, then drop the table.
            let final_name =
                match rename_object(e, "TABLE", schema, "database_ddl", "database_ddl2") {
                    Ok(sql) => {
                        run(&db, vec![sql], "rename table");
                        "database_ddl2"
                    }
                    Err(_) => "database_ddl",
                };
            let tree = rt.block_on(d.objects(schema.into())).unwrap();
            assert!(
                tree.tables.iter().any(|t| t == final_name),
                "{}: {:?}",
                e.label(),
                tree.tables
            );
            run(
                &db,
                vec![format!("DROP TABLE {}", target(e, schema, final_name))],
                "drop",
            );
        }
    }
}
