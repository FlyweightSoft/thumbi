//! Database-object actions behind the sidebar's right-click menu
//! : "Copy Script As ▸ …", Duplicate, Truncate, CSV import.
//! All SQL identifiers are quoted; generated scripts are text for the user.

use serde_json::Value;
use sqlx::Row;

use crate::db::{self, DbResult, GridColumnMeta};

/// What kind of object a script is for (mirrors `app::TableKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjKind {
    Table,
    View,
    MatView,
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Create,
    Select,
    Insert,
    Update,
    Delete,
    Drop,
    Truncate,
}

impl Script {
    pub fn label(self) -> &'static str {
        match self {
            Script::Create => "CREATE",
            Script::Select => "SELECT",
            Script::Insert => "INSERT",
            Script::Update => "UPDATE",
            Script::Delete => "DELETE",
            Script::Drop => "DROP",
            Script::Truncate => "TRUNCATE",
        }
    }

    /// Scripts offered for a kind, in menu order.
    pub fn for_kind(kind: ObjKind) -> &'static [Script] {
        match kind {
            ObjKind::Table => &[
                Script::Create,
                Script::Select,
                Script::Insert,
                Script::Update,
                Script::Delete,
                Script::Drop,
                Script::Truncate,
            ],
            ObjKind::View | ObjKind::MatView => &[Script::Create, Script::Select, Script::Drop],
            ObjKind::Function => &[Script::Create, Script::Select, Script::Drop],
        }
    }
}

/// `name` quoted for Postgres (the scripts and imports here that quote for
/// themselves are its own).
fn pg_ident(name: &str) -> String {
    crate::engine::Dialect::Postgres.quote(name)
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", pg_ident(schema), pg_ident(name))
}

/// Script text for an object, from the connection's own driver.
pub async fn script(
    db: &db::Db,
    kind: ObjKind,
    schema: &str,
    name: &str,
    which: Script,
) -> DbResult<String> {
    db.driver()
        .script(kind, schema.to_string(), name.to_string(), which)
        .await
}

/// Postgres: script text for an object (fetches the definition / columns it needs).
pub async fn pg_script(
    pool: &sqlx::PgPool,
    kind: ObjKind,
    schema: &str,
    name: &str,
    which: Script,
) -> DbResult<String> {
    let pool = pool.clone();
    let (schema, name) = (schema.to_string(), name.to_string());
    run(async move { script_inner(&pool, kind, &schema, &name, which).await }).await
}

async fn run<T: Send + 'static>(
    fut: impl std::future::Future<Output = DbResult<T>> + Send + 'static,
) -> DbResult<T> {
    db::runtime()
        .spawn(fut)
        .await
        .map_err(|e| format!("db task failed: {e}"))?
}

fn err(e: sqlx::Error) -> String {
    db::pg_error_message(e)
}

async fn script_inner(
    pool: &sqlx::PgPool,
    kind: ObjKind,
    schema: &str,
    name: &str,
    which: Script,
) -> DbResult<String> {
    let q = qualified(schema, name);
    if kind == ObjKind::Function {
        return match which {
            Script::Create => sqlx::query_scalar::<_, String>(
                "SELECT pg_get_functiondef(p.oid) FROM pg_proc p \
                 JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = $1 AND p.proname = $2 ORDER BY p.oid LIMIT 1",
            )
            .bind(schema)
            .bind(name)
            .fetch_one(pool)
            .await
            .map_err(err),
            Script::Drop => Ok(format!("DROP FUNCTION {q};")),
            _ => Ok(format!("SELECT * FROM {q}();")),
        };
    }
    match which {
        Script::Drop => Ok(format!(
            "DROP {} {q};",
            match kind {
                ObjKind::View => "VIEW",
                ObjKind::MatView => "MATERIALIZED VIEW",
                _ => "TABLE",
            }
        )),
        Script::Truncate => Ok(format!("TRUNCATE TABLE {q};")),
        Script::Create if kind != ObjKind::Table => {
            let def: String = sqlx::query_scalar("SELECT pg_get_viewdef($1::regclass, true)")
                .bind(&q)
                .fetch_one(pool)
                .await
                .map_err(err)?;
            let head = if kind == ObjKind::MatView {
                "CREATE MATERIALIZED VIEW"
            } else {
                "CREATE OR REPLACE VIEW"
            };
            Ok(format!("{head} {q} AS\n{}", def.trim_end()))
        }
        Script::Create => create_table(pool, schema, name).await,
        _ => {
            let cols = db::pg_fetch_columns(pool, schema, name).await?;
            Ok(dml_template(which, &q, &cols))
        }
    }
}

/// SELECT / INSERT / UPDATE / DELETE templates.
pub fn dml_template(which: Script, q: &str, cols: &[GridColumnMeta]) -> String {
    dml_template_with(crate::engine::Dialect::Postgres, which, q, cols)
}

/// [`dml_template`] in `d`'s quoting (and row limit syntax).
pub fn dml_template_with(
    d: crate::engine::Dialect,
    which: Script,
    q: &str,
    cols: &[GridColumnMeta],
) -> String {
    let quote_ident = |n: &str| d.quote(n);
    let names: Vec<String> = cols.iter().map(|c| quote_ident(&c.name)).collect();
    let pk: Vec<&GridColumnMeta> = cols.iter().filter(|c| c.is_pk).collect();
    let where_pk = if pk.is_empty() {
        "<condition>".to_string()
    } else {
        pk.iter()
            .map(|c| format!("{} = <{}>", quote_ident(&c.name), c.name))
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    match which {
        Script::Select => format!("SELECT {}\nFROM {q}\nLIMIT 300;", names.join(", ")),
        Script::Insert => format!(
            "INSERT INTO {q} ({})\nVALUES ({});",
            names.join(", "),
            cols.iter()
                .map(|c| format!("<{}>", c.name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Script::Update => format!(
            "UPDATE {q}\nSET {}\nWHERE {where_pk};",
            cols.iter()
                .filter(|c| !c.is_pk)
                .map(|c| format!("{} = <{}>", quote_ident(&c.name), c.name))
                .collect::<Vec<_>>()
                .join(",\n    ")
        ),
        Script::Delete => format!("DELETE FROM {q}\nWHERE {where_pk};"),
        _ => String::new(),
    }
}

/// `CREATE TABLE` from the catalog: columns (type, default, NOT NULL), the
/// table constraints (PK / FK / UNIQUE / CHECK), what it is partitioned by
/// and extra indexes.
async fn create_table(pool: &sqlx::PgPool, schema: &str, name: &str) -> DbResult<String> {
    let q = qualified(schema, name);
    let cols = db::pg_fetch_columns(pool, schema, name).await?;
    let mut lines: Vec<String> = cols
        .iter()
        .map(|c| {
            let mut l = format!("    {} {}", pg_ident(&c.name), c.sql_type);
            if let Some(d) = &c.default {
                l.push_str(&format!(" DEFAULT {d}"));
            }
            if !c.nullable {
                l.push_str(" NOT NULL");
            }
            l
        })
        .collect();
    let cons = sqlx::query(
        "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = $1::regclass ORDER BY contype = 'p' DESC, conname",
    )
    .bind(&q)
    .fetch_all(pool)
    .await
    .map_err(err)?;
    for r in &cons {
        let (n, def): (String, String) = (r.get(0), r.get(1));
        lines.push(format!("    CONSTRAINT {} {def}", pg_ident(&n)));
    }
    // (NULL when it isn't partitioned.)
    let parts: Option<String> = sqlx::query_scalar("SELECT pg_get_partkeydef($1::regclass)")
        .bind(&q)
        .fetch_one(pool)
        .await
        .map_err(err)?;
    let by = parts.map_or(String::new(), |p| format!(" PARTITION BY {p}"));
    let mut out = format!("CREATE TABLE {q} (\n{}\n){by};", lines.join(",\n"));
    let idx: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes i WHERE schemaname = $1 AND tablename = $2 \
         AND NOT EXISTS (SELECT 1 FROM pg_constraint c \
                         WHERE c.conrelid = $3::regclass AND c.conname = i.indexname) \
         ORDER BY indexname",
    )
    .bind(schema)
    .bind(name)
    .bind(&q)
    .fetch_all(pool)
    .await
    .map_err(err)?;
    for i in idx {
        out.push_str(&format!("\n{i};"));
    }
    Ok(out)
}

/// First free `<name>_copy`, `<name>_copy2`… in the schema.
pub async fn free_copy_name(db: &db::Db, schema: &str, name: &str) -> DbResult<String> {
    let tree = db::fetch_objects(db, schema).await?;
    let taken = |n: &str| {
        tree.tables
            .iter()
            .chain(&tree.views)
            .chain(&tree.matviews)
            .any(|t| t.eq_ignore_ascii_case(n))
    };
    let mut n = 1;
    loop {
        let candidate = if n == 1 {
            format!("{name}_copy")
        } else {
            format!("{name}_copy{n}")
        };
        if !taken(&candidate) {
            return Ok(candidate);
        }
        n += 1;
    }
}

/// "Duplicate": the table's structure (as close as the engine allows), plus
/// the rows when `with_data`. Returns the new table's name.
pub async fn duplicate_table(
    db: &db::Db,
    schema: &str,
    name: &str,
    with_data: bool,
) -> DbResult<String> {
    use crate::engine::Dialect;
    let copy = free_copy_name(db, schema, name).await?;
    let (src, dst) = (db.qualified(schema, name), db.qualified(schema, &copy));
    let mut stmts = match db.dialect() {
        Dialect::Postgres => vec![db::Stmt::plain(format!(
            "CREATE TABLE {dst} (LIKE {src} INCLUDING ALL)"
        ))],
        Dialect::MySql => vec![db::Stmt::plain(format!("CREATE TABLE {dst} LIKE {src}"))],
        Dialect::Sqlite => {
            let find = format!(
                "SELECT sql FROM {}.sqlite_master WHERE type = 'table' AND name = {} COLLATE NOCASE",
                db.quote(schema),
                db.dialect().literal(name)
            );
            let row = db::run_query_rows(db, &find, 1).await?;
            let create = row.first().and_then(|r| r["sql"].as_str()).unwrap_or("");
            let sql = crate::drivers::sqlite::create_like(create, &dst)
                .ok_or_else(|| format!("“{name}” is a virtual table and can't be copied."))?;
            vec![db::Stmt::plain(sql)]
        }
        _ => {
            let filter = if with_data { "" } else { " WHERE 1 = 0" };
            db::execute_batch(
                db,
                vec![db::Stmt::plain(format!(
                    "CREATE TABLE {dst} AS SELECT * FROM {src}{filter}"
                ))],
            )
            .await?;
            return Ok(copy);
        }
    };
    if with_data {
        // (Generated columns are worked out again, not copied.)
        let cols = match db.dialect() {
            Dialect::Sqlite => {
                let sql = format!(
                    "SELECT name FROM pragma_table_xinfo({}, {}) WHERE hidden = 0",
                    db.dialect().literal(name),
                    db.dialect().literal(schema)
                );
                let rows = db::run_query_rows(db, &sql, 10_000).await?;
                let names = rows.iter().filter_map(|r| r["name"].as_str());
                Some(names.map(|n| db.quote(n)).collect::<Vec<_>>().join(", "))
            }
            _ => None,
        };
        stmts.push(db::Stmt::plain(match cols {
            Some(c) => format!("INSERT INTO {dst} ({c}) SELECT {c} FROM {src}"),
            None => format!("INSERT INTO {dst} SELECT * FROM {src}"),
        }));
    }
    db::execute_batch(db, stmts).await?;
    Ok(copy)
}

/// A JSON value as a SQL literal in `d` (numbers / booleans bare, objects as JSON text).
fn json_literal(d: crate::engine::Dialect, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => {
            if *b {
                "TRUE".into()
            } else {
                "FALSE".into()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => d.literal(s),
        other => d.literal(&other.to_string()),
    }
}

/// INSERTs of `rows` (column names + literal SQL values), 200 rows each.
fn insert_batches(
    db: &db::Db,
    schema: &str,
    name: &str,
    cols: &[String],
    rows: Vec<Vec<String>>,
) -> Vec<db::Stmt> {
    let target = db.qualified(schema, name);
    let names = cols
        .iter()
        .map(|c| db.quote(c))
        .collect::<Vec<_>>()
        .join(", ");
    rows.chunks(200)
        .map(|chunk| {
            let values = chunk
                .iter()
                .map(|r| format!("({})", r.join(", ")))
                .collect::<Vec<_>>()
                .join(",\n");
            db::Stmt::plain(format!("INSERT INTO {target} ({names}) VALUES\n{values}"))
        })
        .collect()
}

/// Import ▸ From JSON: an array of objects, one row each; only the keys
/// the file uses are inserted (other columns get their defaults).
pub async fn import_json(db: &db::Db, schema: &str, name: &str, data: Vec<u8>) -> DbResult<u64> {
    let rows: Vec<serde_json::Map<String, serde_json::Value>> =
        serde_json::from_slice(&data).map_err(|e| format!("Not a JSON array of objects: {e}"))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut keys: Vec<String> = Vec::new();
    for r in &rows {
        for k in r.keys() {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
    }
    if let Some(pool) = db.pg().cloned() {
        let cols = keys
            .iter()
            .map(|k| pg_ident(k))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO {t} ({cols}) SELECT {cols} FROM json_populate_recordset(NULL::{t}, $1::json)",
            t = qualified(schema, name)
        );
        let body = serde_json::to_string(&rows).map_err(|e| e.to_string())?;
        return run(async move {
            let done = sqlx::query(&sql)
                .bind(body)
                .execute(&pool)
                .await
                .map_err(err)?;
            Ok(done.rows_affected())
        })
        .await;
    }
    let d = db.dialect();
    let values: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            keys.iter()
                .map(|k| json_literal(d, r.get(k).unwrap_or(&Value::Null)))
                .collect()
        })
        .collect();
    db::execute_batch(db, insert_batches(db, schema, name, &keys, values)).await
}

/// Split CSV text into records (quoted fields, doubled quotes, CRLF).
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (c, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// CSV import: the first line names the columns. Postgres streams it
/// through `COPY … FROM STDIN`; other engines get INSERT batches (empty
/// fields become NULL).
pub async fn import_csv(db: &db::Db, schema: &str, name: &str, data: Vec<u8>) -> DbResult<u64> {
    let header = String::from_utf8_lossy(data.split(|b| *b == b'\n').next().unwrap_or_default())
        .trim_end_matches('\r')
        .to_string();
    if header.trim().is_empty() {
        return Err("The CSV file has no header line.".into());
    }
    if let Some(pool) = db.pg().cloned() {
        let cols: Vec<String> = header
            .split(',')
            .map(|c| pg_ident(c.trim().trim_matches('"')))
            .collect();
        let stmt = format!(
            "COPY {} ({}) FROM STDIN WITH (FORMAT csv, HEADER true)",
            qualified(schema, name),
            cols.join(", ")
        );
        return run(async move {
            let mut conn = pool.acquire().await.map_err(err)?;
            let mut copy = conn.copy_in_raw(&stmt).await.map_err(err)?;
            if let Err(e) = copy.send(data).await {
                let _ = copy.abort("send failed").await;
                return Err(err(e));
            }
            copy.finish().await.map_err(err)
        })
        .await;
    }
    let text = String::from_utf8_lossy(&data).to_string();
    let mut records = parse_csv(&text).into_iter();
    let cols: Vec<String> = records
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.trim().to_string())
        .collect();
    let d = db.dialect();
    // SQLite keeps `true` or `\x00` as that text unless told otherwise.
    let types: Vec<Option<String>> = if d == crate::engine::Dialect::Sqlite {
        let metas = db::fetch_columns(db, schema, name).await?;
        let of = |c: &String| metas.iter().find(|m| m.name.eq_ignore_ascii_case(c));
        cols.iter()
            .map(|c| of(c).map(|m| m.sql_type.clone()))
            .collect()
    } else {
        vec![None; cols.len()]
    };
    let rows: Vec<Vec<String>> = records
        .filter(|r| r.iter().any(|f| !f.is_empty()))
        .map(|r| {
            (0..cols.len())
                .map(|i| match r.get(i) {
                    Some(f) if !f.is_empty() => match &types[i] {
                        Some(t) => crate::engine::sqlite_value(&d.literal(f), t),
                        None => d.literal(f),
                    },
                    _ => "NULL".to_string(),
                })
                .collect()
        })
        .collect();
    db::execute_batch(db, insert_batches(db, schema, name, &cols, rows)).await
}

/// Every row of a table (for Export), as JSON values in column order.
pub async fn fetch_all_rows(
    pool: &db::Db,
    schema: &str,
    name: &str,
    where_sql: Option<db::WhereClause>,
) -> DbResult<(Vec<String>, Vec<Vec<Value>>)> {
    let cols = db::fetch_columns(pool, schema, name).await?;
    let names: Vec<String> = cols.iter().map(|c| c.name.clone()).collect();
    // Primary-key order, like the grid, so exports don't come out in heap order.
    let order = crate::grid::pk_order(pool.dialect(), &cols);
    let rows = db::fetch_window(
        pool,
        schema,
        name,
        where_sql.as_ref(),
        order.as_deref(),
        false,
        i64::MAX,
        0,
    )
    .await?;
    Ok((names, crate::sql::rows_to_vec(rows)))
}

#[cfg(test)]
mod tests {
    use super::{Script, dml_template};
    use crate::db::GridColumnMeta;

    fn col(name: &str, pk: bool) -> GridColumnMeta {
        GridColumnMeta {
            name: name.into(),
            pg_type: "int4".into(),
            sql_type: "integer".into(),
            nullable: true,
            default: None,
            comment: None,
            is_pk: pk,
            foreign_key: None,
            enum_values: Vec::new(),
        }
    }

    #[test]
    fn dml_templates_key_on_the_primary_key() {
        let cols = [col("id", true), col("qty", false)];
        let q = "\"public\".\"t\"";
        assert_eq!(
            dml_template(Script::Select, q, &cols),
            "SELECT \"id\", \"qty\"\nFROM \"public\".\"t\"\nLIMIT 300;"
        );
        assert_eq!(
            dml_template(Script::Update, q, &cols),
            "UPDATE \"public\".\"t\"\nSET \"qty\" = <qty>\nWHERE \"id\" = <id>;"
        );
        assert_eq!(
            dml_template(Script::Delete, q, &cols),
            "DELETE FROM \"public\".\"t\"\nWHERE \"id\" = <id>;"
        );
    }
}

// ---- sidebar table groups ----

/// A user folder in the sidebar: object keys `kind:name` (e.g. `table:orders`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectGroup {
    pub name: String,
    pub members: Vec<String>,
}

type GroupFile = std::collections::BTreeMap<String, Vec<ObjectGroup>>;

fn groups_path() -> std::path::PathBuf {
    db::connections_path().with_file_name("sidebar_groups.json")
}

fn read_groups() -> GroupFile {
    std::fs::read_to_string(groups_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Groups of one `connection/database/schema`.
pub fn load_object_groups(scope: &str) -> Vec<ObjectGroup> {
    read_groups().remove(scope).unwrap_or_default()
}

pub fn save_object_groups(scope: &str, groups: &[ObjectGroup]) {
    let mut all = read_groups();
    if groups.is_empty() {
        all.remove(scope);
    } else {
        all.insert(scope.to_string(), groups.to_vec());
    }
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = std::fs::write(groups_path(), text);
    }
}

// ---- automatic groups by name prefix ----

/// The prefixes typed in Settings (`ai_, bill_` or `ai bill`), lowercased
/// and without the trailing underscore. Empty = every prefix groups.
pub fn parse_prefixes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let p = part.trim_end_matches('_').to_lowercase();
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The prefix `name` groups under, lowercased. With no configured prefixes
/// it is the text before the first `_` that follows a letter, so
/// `_prisma_migrations` has the prefix `_prisma`, underscore included;
/// otherwise the longest configured prefix the name starts with, followed
/// by `_` and something more.
pub(crate) fn prefix_key(name: &str, configured: &[String]) -> Option<String> {
    let lower = name.to_lowercase();
    if configured.is_empty() {
        let body = lower.trim_start_matches('_');
        let lead = lower.len() - body.len();
        let (head, rest) = body.split_once('_')?;
        return (!head.is_empty() && !rest.is_empty())
            .then(|| lower[..lead + head.len()].to_string());
    }
    configured
        .iter()
        .filter(|p| {
            lower
                .strip_prefix(p.as_str())
                .and_then(|rest| rest.strip_prefix('_'))
                .is_some_and(|rest| !rest.is_empty())
        })
        .max_by_key(|p| p.len())
        .cloned()
}

/// A prefix folder's entry in the folded set, apart from a hand-made
/// folder of the same name.
pub fn auto_group_key(prefix: &str) -> String {
    format!("prefix:{prefix}")
}

/// A hand-made folder's entry in the saved folder order.
pub fn manual_group_key(name: &str) -> String {
    format!("group:{name}")
}

/// The order folders show in: the ones the user has placed (`saved`, keys
/// as [`manual_group_key`] / [`auto_group_key`]) first, in that order, then
/// the rest as they come in `keys`. Returns indexes into `keys`; saved keys
/// of folders that are not there now are skipped.
pub fn order_groups(keys: &[String], saved: &[String]) -> Vec<usize> {
    let mut order: Vec<usize> = saved
        .iter()
        .filter_map(|k| keys.iter().position(|x| x == k))
        .collect();
    let mut seen = vec![false; keys.len()];
    order.retain(|&i| !std::mem::replace(&mut seen[i], true));
    order.extend((0..keys.len()).filter(|&i| !seen[i]));
    order
}

/// Drop folder `dragged` on folder `target`: it takes the target's place,
/// which moves the target down when dragging up and up when dragging down.
/// `shown` is every folder in its current order; the result is the order to
/// save, with the saved folders that are not shown now (another panel's, or
/// ones whose tables are gone for the moment) kept after it. None = nothing
/// to move.
pub fn move_group(
    shown: &[String],
    saved: &[String],
    dragged: &str,
    target: &str,
) -> Option<Vec<String>> {
    let from = shown.iter().position(|k| k == dragged)?;
    let to = shown.iter().position(|k| k == target)?;
    if from == to {
        return None;
    }
    let mut order = shown.to_vec();
    let moved = order.remove(from);
    order.insert(to, moved);
    let rest: Vec<String> = saved
        .iter()
        .filter(|k| !order.contains(k))
        .cloned()
        .collect();
    order.extend(rest);
    Some(order)
}

type OrderFile = std::collections::BTreeMap<String, Vec<String>>;

fn order_path() -> std::path::PathBuf {
    db::connections_path().with_file_name("sidebar_group_order.json")
}

fn read_order() -> OrderFile {
    std::fs::read_to_string(order_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The folder order of one `connection/database/schema`.
pub fn load_group_order(scope: &str) -> Vec<String> {
    read_order().remove(scope).unwrap_or_default()
}

pub fn save_group_order(scope: &str, order: &[String]) {
    let mut all = read_order();
    if order.is_empty() {
        all.remove(scope);
    } else {
        all.insert(scope.to_string(), order.to_vec());
    }
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = db::write_atomic(&order_path(), &text);
    }
}

/// Sort `names` into prefix groups: the group labels in order of first
/// appearance, and for each name the index of its group (None = top
/// level). A prefix only one name has makes no group.
pub fn prefix_groups<'a>(
    names: impl IntoIterator<Item = &'a str>,
    configured: &[String],
) -> (Vec<String>, Vec<Option<usize>>) {
    let keys: Vec<Option<String>> = names
        .into_iter()
        .map(|n| prefix_key(n, configured))
        .collect();
    let mut sizes: std::collections::HashMap<&str, usize> = Default::default();
    for k in keys.iter().flatten() {
        *sizes.entry(k.as_str()).or_default() += 1;
    }
    let mut labels: Vec<String> = Vec::new();
    let mut slot: std::collections::HashMap<&str, usize> = Default::default();
    let of = keys
        .iter()
        .map(|k| {
            let k = k.as_deref().filter(|k| sizes[k] > 1)?;
            Some(*slot.entry(k).or_insert_with(|| {
                labels.push(k.to_string());
                labels.len() - 1
            }))
        })
        .collect();
    (labels, of)
}

#[cfg(test)]
mod prefix_tests {
    use super::{move_group, order_groups, parse_prefixes, prefix_groups};

    fn groups(names: &[&str], configured: &str) -> Vec<(String, Vec<String>)> {
        let (labels, of) = prefix_groups(names.iter().copied(), &parse_prefixes(configured));
        labels
            .iter()
            .enumerate()
            .map(|(g, label)| {
                let members = names
                    .iter()
                    .zip(&of)
                    .filter(|(_, o)| **o == Some(g))
                    .map(|(n, _)| n.to_string())
                    .collect();
                (label.clone(), members)
            })
            .collect()
    }

    fn g(label: &str, members: &[&str]) -> (String, Vec<String>) {
        (
            label.to_string(),
            members.iter().map(|m| m.to_string()).collect(),
        )
    }

    #[test]
    fn every_shared_prefix_groups_all_of_its_tables() {
        let names = [
            "acc_clients",
            "ai_attachments",
            "ai_messages",
            "acc_client_deletions",
            "ai_settings",
            "orders",
        ];
        assert_eq!(
            groups(&names, ""),
            [
                g("acc", &["acc_clients", "acc_client_deletions"]),
                g("ai", &["ai_attachments", "ai_messages", "ai_settings"]),
            ]
        );
    }

    #[test]
    fn a_prefix_with_one_table_makes_no_group() {
        assert!(groups(&["bill_items", "ai_messages", "users"], "").is_empty());
        // The same holds for a prefix the user configured.
        assert!(groups(&["bill_items", "users"], "bill_").is_empty());
    }

    #[test]
    fn a_leading_underscore_belongs_to_the_prefix() {
        // Two tables share `_prisma`; `_audit` and a bare `tmp_` have no
        // second table, so they stay at the top level.
        let names = [
            "_prisma_migrations",
            "_audit_logs",
            "_prisma_locks",
            "tmp_",
            "_",
            "__",
        ];
        assert_eq!(
            groups(&names, ""),
            [g("_prisma", &["_prisma_migrations", "_prisma_locks"])]
        );
        // It is not the plain `prisma` prefix.
        let names = ["_prisma_migrations", "prisma_a", "prisma_b"];
        assert_eq!(groups(&names, ""), [g("prisma", &["prisma_a", "prisma_b"])]);
    }

    #[test]
    fn configured_prefixes_are_the_only_ones_grouped() {
        let names = [
            "acc_clients",
            "acc_regions",
            "ai_messages",
            "ai_settings",
            "bill_items",
            "bill_runs",
        ];
        assert_eq!(
            groups(&names, "ai_, bill"),
            [
                g("ai", &["ai_messages", "ai_settings"]),
                g("bill", &["bill_items", "bill_runs"]),
            ]
        );
    }

    #[test]
    fn the_longest_configured_prefix_wins_and_case_is_ignored() {
        let names = [
            "ai_mcp_flows",
            "AI_MCP_connections",
            "ai_messages",
            "ai_settings",
            "aircraft_types",
            "ai_",
        ];
        assert_eq!(
            groups(&names, "AI_ ai_mcp_"),
            [
                g("ai_mcp", &["ai_mcp_flows", "AI_MCP_connections"]),
                g("ai", &["ai_messages", "ai_settings"]),
            ]
        );
    }

    #[test]
    fn prefixes_parse_from_commas_spaces_and_underscores() {
        assert_eq!(
            parse_prefixes(" ai_, Bill ;acc__  ai"),
            ["ai", "bill", "acc"]
        );
        assert!(parse_prefixes(" , _ ").is_empty());
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn folders_follow_the_saved_order_and_new_ones_come_last() {
        let shown = keys(&["group:Core", "prefix:acc", "prefix:ai", "prefix:bill"]);
        // Nothing saved: the default order.
        assert_eq!(order_groups(&shown, &[]), [0, 1, 2, 3]);
        // `bill` and `ai` were placed; `gone` is not here now; a repeated
        // key counts once; the folders never placed keep their order after.
        let saved = keys(&["prefix:bill", "prefix:gone", "prefix:ai", "prefix:bill"]);
        assert_eq!(order_groups(&shown, &saved), [3, 2, 0, 1]);
    }

    #[test]
    fn a_dropped_folder_takes_the_targets_place() {
        let shown = keys(&["prefix:acc", "prefix:ai", "prefix:bill", "group:Core"]);
        // Down: lands after the target.
        assert_eq!(
            move_group(&shown, &[], "prefix:acc", "prefix:bill").unwrap(),
            keys(&["prefix:ai", "prefix:bill", "prefix:acc", "group:Core"])
        );
        // Up: lands before it.
        assert_eq!(
            move_group(&shown, &[], "group:Core", "prefix:acc").unwrap(),
            keys(&["group:Core", "prefix:acc", "prefix:ai", "prefix:bill"])
        );
        // On itself, or on something that is not a folder: no move.
        assert_eq!(move_group(&shown, &[], "prefix:ai", "prefix:ai"), None);
        assert_eq!(move_group(&shown, &[], "prefix:ai", "prefix:nope"), None);
    }

    #[test]
    fn a_move_keeps_the_saved_folders_that_are_not_shown() {
        // `v` is a folder of the Views panel, saved earlier.
        let shown = keys(&["prefix:acc", "prefix:ai"]);
        let saved = keys(&["prefix:v", "prefix:ai"]);
        let order = move_group(&shown, &saved, "prefix:ai", "prefix:acc").unwrap();
        assert_eq!(order, keys(&["prefix:ai", "prefix:acc", "prefix:v"]));
        // And the saved order then reads back as it was dropped.
        assert_eq!(order_groups(&shown, &order), [1, 0]);
    }
}
