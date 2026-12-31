//! SQLite: a database that is one file on this computer (sqlx's driver, with
//! SQLite built in). The connection's `database` is the file's path; its
//! only schema is `main`.
//!
//! The query editor has a connection of its own, so `BEGIN`, `ATTACH` and
//! temporary tables last from one statement to the next, and a long query
//! never holds up the grid.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use super::{Db, Driver, Fut, WindowReq};
use crate::db::{
    self, DbResult, GridColumnMeta, IndexDef, ObjectTree, SavedConnection, Stmt, WhereClause,
};
use crate::engine::{Dialect, Engine};
use crate::objects::{ObjKind, Script};

const MAIN: &str = "main";

pub struct Sqlite {
    /// The grid, the sidebar and saves.
    pool: sqlx::SqlitePool,
    /// The query editor: one connection, kept open.
    editor: sqlx::SqlitePool,
    running: Running,
}

/// A statement, and what tells it to stop.
type Statement = (String, Arc<AtomicBool>);

/// The editor's statements that run now, by a number of their own.
#[derive(Clone, Default)]
struct Running(Arc<Mutex<HashMap<u64, Statement>>>);

/// Takes a statement off [`Running`] when it ends, however it ends.
struct Entry {
    list: Running,
    id: u64,
    stop: Arc<AtomicBool>,
}

impl Running {
    fn add(&self, sql: &str) -> Entry {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let mut list = self.0.lock().unwrap_or_else(|e| e.into_inner());
        list.insert(id, (sql.to_string(), stop.clone()));
        Entry {
            list: self.clone(),
            id,
            stop,
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut list = self.list.0.lock().unwrap_or_else(|e| e.into_inner());
        list.remove(&self.id);
    }
}

/// A typed path, `~` being the home folder.
pub fn file_path(text: &str) -> PathBuf {
    let text = text.trim();
    match (text.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(text),
    }
}

/// Make an empty database file. One that is there already is left as it is.
pub fn create_file(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map(|_| ())
}

pub async fn connect(conn: &SavedConnection) -> DbResult<Db> {
    let path = file_path(&conn.database);
    match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(format!("{} is not a file.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("There is no file at {}.", path.display()));
        }
        Err(e) => return Err(format!("Could not open {}: {e}", path.display())),
    }
    let opts = SqliteConnectOptions::new()
        .filename(&path)
        // Kept statements would remember a table's columns as they were
        // before it was altered.
        .statement_cache_capacity(0);
    let (pool, editor) = db::run_db(async move {
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect_with(opts.clone())
            .await
            .map_err(err)?;
        // Opening reads nothing: this is what tells a database from any
        // other file.
        sqlx::raw_sql("SELECT count(*) FROM sqlite_master")
            .execute(&pool)
            .await
            .map_err(err)?;
        let editor = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_lazy_with(opts);
        Ok((pool, editor))
    })
    .await?;
    Ok(Db::new(Sqlite {
        pool,
        editor,
        running: Running::default(),
    }))
}

fn err(e: sqlx::Error) -> String {
    let Some(d) = e.as_database_error() else {
        return match e {
            sqlx::Error::PoolTimedOut => {
                "Another query is still running in this connection. Stop it, or wait for it to end."
                    .into()
            }
            e => e.to_string(),
        };
    };
    // The low byte is the kind of error, the rest says more about it.
    let kind = d
        .code()
        .and_then(|c| c.parse::<i32>().ok())
        .map_or(0, |c| c & 0xff);
    match kind {
        5 | 6 => format!(
            "{}: another program, or a transaction left open in a query, is writing to this file.",
            d.message()
        ),
        26 => "This file is not a SQLite database, or it is encrypted.".into(),
        _ => d.message().to_string(),
    }
}

fn q(s: &str) -> String {
    Dialect::Sqlite.quote(s)
}

fn lit(s: &str) -> String {
    Dialect::Sqlite.literal(s)
}

fn target(schema: &str, name: &str) -> String {
    format!("{}.{}", q(schema), q(name))
}

/// A value as JSON. Any column can hold any kind of value, so it is the
/// value's own kind that counts, not the column's.
fn value(row: &sqlx::sqlite::SqliteRow, i: usize) -> Value {
    use sqlx::{Column as _, Row as _, TypeInfo as _, ValueRef as _};
    let Ok(raw) = row.try_get_raw(i) else {
        return Value::Null;
    };
    if raw.is_null() {
        return Value::Null;
    }
    let kind = raw.type_info().name().to_string();
    match kind.as_str() {
        "INTEGER" => {
            let n: i64 = row.try_get_unchecked(i).unwrap_or_default();
            let flag = row.columns()[i].type_info().name() == "BOOLEAN";
            match n {
                0 | 1 if flag => Value::Bool(n == 1),
                n => Value::from(n),
            }
        }
        // (Infinity has no JSON number.)
        "REAL" => {
            let f: f64 = row.try_get_unchecked(i).unwrap_or_default();
            serde_json::Number::from_f64(f)
                .map_or_else(|| Value::String(f.to_string()), Value::Number)
        }
        "BLOB" => super::hex(row.try_get_unchecked::<&[u8], _>(i).unwrap_or_default()),
        _ => {
            let bytes: &[u8] = row.try_get_unchecked(i).unwrap_or_default();
            Value::String(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

async fn collect(
    conn: &mut sqlx::SqliteConnection,
    sql: &str,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    use futures::TryStreamExt as _;
    use sqlx::{Column as _, Row as _};
    let mut out = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut stream = sqlx::raw_sql(sql).fetch(conn);
    while let Some(row) = stream.try_next().await? {
        let cols = row.columns();
        if names.len() != cols.len() || names.iter().zip(cols).any(|(n, c)| n != c.name()) {
            names = cols.iter().map(|c| c.name().to_string()).collect();
        }
        let vals = (0..names.len()).map(|i| value(&row, i)).collect();
        out.extend(super::objects_from(&names, vec![vals]));
        if out.len() as i64 >= limit {
            break;
        }
    }
    Ok(out)
}

/// Rows for the grid and the sidebar.
async fn rows(pool: &sqlx::SqlitePool, sql: &str, limit: i64) -> DbResult<Vec<Value>> {
    let pool = pool.clone();
    let sql = super::trim_sql(sql);
    db::run_logged(sql.clone(), crate::console::Source::Data, async move {
        let mut conn = pool.acquire().await.map_err(err)?;
        collect(&mut conn, &sql, limit).await.map_err(err)
    })
    .await
}

/// The editor's connection, with `entry`'s flag able to stop what it runs:
/// SQLite asks every few thousand steps whether to go on.
async fn stoppable(
    editor: &sqlx::SqlitePool,
    entry: &Entry,
) -> Result<sqlx::pool::PoolConnection<sqlx::Sqlite>, sqlx::Error> {
    let mut conn = editor.acquire().await?;
    let stop = entry.stop.clone();
    conn.lock_handle()
        .await?
        .set_progress_handler(10_000, move || !stop.load(Ordering::Relaxed));
    Ok(conn)
}

fn where_sql(filter: &Option<WhereClause>) -> String {
    match filter {
        Some(w) if !w.sql.is_empty() => format!("WHERE {}", w.sql),
        _ => String::new(),
    }
}

/// SQLite reports the last change's count after any statement, also after
/// one that changes no rows (CREATE TABLE).
fn counts_rows(sql: &str) -> bool {
    matches!(
        words(sql).first().map(String::as_str),
        Some("INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH")
    )
}

/// `(start, end)` of each character of `sql` that is SQL itself: not in
/// quotes and not in a comment.
fn bare(sql: &str) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut chars = sql.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        match c {
            '\'' | '"' | '`' | '[' => {
                // (A doubled quote just opens the next part.)
                let close = if c == '[' { ']' } else { c };
                for (_, n) in chars.by_ref() {
                    if n == close {
                        break;
                    }
                }
            }
            '-' if next == Some('-') => {
                for (_, n) in chars.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
                out.push((i, ' '));
            }
            '/' if next == Some('*') => {
                chars.next();
                let mut last = ' ';
                for (_, n) in chars.by_ref() {
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
                out.push((i, ' '));
            }
            c => out.push((i, c)),
        }
    }
    out
}

/// The bare words of a statement, in capitals.
pub fn words(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut at = 0;
    for (i, c) in bare(sql) {
        // (Quoted text between two words parts them.)
        if (i != at || !(c.is_alphanumeric() || c == '_')) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() || c == '_' {
            word.extend(c.to_uppercase());
        }
        at = i + c.len_utf8();
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// What the first pair of parentheses holds, and what follows it.
fn parenthesised(sql: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    let mut start = None;
    for (i, c) in bare(sql) {
        match c {
            '(' => {
                start.get_or_insert(i);
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return Some((&sql[start? + 1..i], &sql[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// The statement that makes `copy` as `create` made its table.
pub fn create_like(create: &str, copy: &str) -> Option<String> {
    if words(create).get(1).map(String::as_str) != Some("TABLE") {
        return None;
    }
    let (columns, rest) = parenthesised(create)?;
    Some(format!("CREATE TABLE {copy} ({columns}){rest}"))
}

/// A trigger's timing and event, from its statement.
fn trigger_when(sql: &str) -> (String, String) {
    let words = words(sql);
    let events = ["DELETE", "INSERT", "UPDATE"];
    let at = words
        .iter()
        .position(|w| events.contains(&w.as_str()))
        .unwrap_or(0);
    let event = words.get(at).cloned().unwrap_or_default();
    let timing = match at.checked_sub(1).and_then(|i| words.get(i)) {
        Some(w) if w == "AFTER" => "AFTER",
        Some(w) if w == "OF" => "INSTEAD OF",
        // (What no word means.)
        _ => "BEFORE",
    };
    (timing.into(), event)
}

/// The grid's name for a declared type (`VARCHAR(20)`, `INTEGER`, nothing
/// at all): SQLite takes any word as one.
fn short_type(declared: &str) -> String {
    let t = declared.trim().to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|p| t.contains(p));
    if matches!(t.as_str(), "bool" | "boolean") {
        "bool".into()
    } else if has(&["int"]) {
        "int8".into()
    } else if has(&["char", "clob", "text"]) || t.is_empty() {
        "text".into()
    } else if has(&["blob"]) {
        "bytea".into()
    } else if has(&["real", "floa", "doub"]) {
        "float8".into()
    } else {
        super::short_type(&t)
    }
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_string()
}

/// A foreign key as the grid reads it: `users(id)`.
fn key_text(table: &str, column: &str) -> String {
    let plain = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c == '_');
    let name = |s: &str| if plain(s) { s.to_string() } else { q(s) };
    format!("{}({})", name(table), name(column))
}

impl Sqlite {
    /// Is `table` one without row numbers, and its primary key's columns?
    async fn keyed(
        pool: &sqlx::SqlitePool,
        schema: &str,
        table: &str,
    ) -> DbResult<Option<Vec<String>>> {
        let sql = format!(
            "SELECT c.name FROM pragma_table_list({t}) l JOIN pragma_table_info({t}, {s}) c
              WHERE l.schema = {s} AND l.wr = 1 AND c.pk > 0 ORDER BY c.pk",
            t = lit(table),
            s = lit(schema),
        );
        let keys: Vec<String> = rows(pool, &sql, 1_000)
            .await?
            .iter()
            .map(|r| text(r, "name"))
            .collect();
        Ok((!keys.is_empty()).then_some(keys))
    }
}

impl Driver for Sqlite {
    fn engine(&self) -> Engine {
        Engine::Sqlite
    }

    fn default_schema(&self) -> Option<String> {
        Some(MAIN.into())
    }

    fn version(&self) -> Fut<String> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let r = rows(&pool, "SELECT sqlite_version() AS v", 1).await?;
            Ok(format!(
                "SQLite {}",
                r.first().map(|r| text(r, "v")).unwrap_or_default()
            ))
        })
    }

    fn databases(&self) -> Fut<Vec<String>> {
        self.schemas()
    }

    fn schemas(&self) -> Fut<Vec<String>> {
        Box::pin(async { Ok(vec![MAIN.to_string()]) })
    }

    fn objects(&self, schema: String) -> Fut<ObjectTree> {
        let pool = self.pool.clone();
        Box::pin(async move {
            // (`shadow`: what a full-text index keeps its data in.)
            let r = rows(
                &pool,
                &format!(
                    "SELECT name, type FROM pragma_table_list
                      WHERE schema = {} AND type <> 'shadow' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
                      ORDER BY name COLLATE NOCASE",
                    lit(&schema)
                ),
                100_000,
            )
            .await?;
            let mut tree = ObjectTree::default();
            for r in &r {
                let list = if r["type"] == "view" {
                    &mut tree.views
                } else {
                    &mut tree.tables
                };
                list.push(text(r, "name"));
            }
            Ok(tree)
        })
    }

    fn columns(&self, schema: String, table: String) -> Fut<Vec<GridColumnMeta>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let (t, s) = (lit(&table), lit(&schema));
            // (hidden: 1 is a virtual table's own, 2 and 3 are generated.)
            let cols = rows(
                &pool,
                &format!(
                    "SELECT c.name, c.type, c.\"notnull\" AS required, c.dflt_value AS dflt, c.pk,
                            (SELECT l.wr FROM pragma_table_list({t}) l WHERE l.schema = {s}) AS wr
                       FROM pragma_table_xinfo({t}, {s}) c WHERE c.hidden <> 1 ORDER BY c.cid"
                ),
                10_000,
            )
            .await?;
            let keys = rows(
                &pool,
                &format!(
                    "SELECT f.\"from\" AS col, f.\"table\" AS tbl, COALESCE(f.\"to\",
                            (SELECT p.name FROM pragma_table_info(f.\"table\", {s}) p
                              WHERE p.pk = f.seq + 1)) AS ref_col
                       FROM pragma_foreign_key_list({t}, {s}) f ORDER BY f.id DESC, f.seq"
                ),
                10_000,
            )
            .await?;
            let on = |r: &Value, key: &str| r[key].as_i64().unwrap_or(0) > 0;
            let pks = cols.iter().filter(|r| on(r, "pk")).count();
            Ok(cols
                .iter()
                .map(|r| {
                    let (name, ty) = (text(r, "name"), text(r, "type"));
                    // The row's own number, which SQLite fills in.
                    let auto = pks == 1
                        && on(r, "pk")
                        && ty.eq_ignore_ascii_case("integer")
                        && !on(r, "wr");
                    let foreign_key = keys
                        .iter()
                        .find(|k| text(k, "col").eq_ignore_ascii_case(&name))
                        .filter(|k| k["ref_col"].is_string())
                        .map(|k| key_text(&text(k, "tbl"), &text(k, "ref_col")));
                    GridColumnMeta {
                        pg_type: short_type(&ty),
                        sql_type: ty,
                        nullable: !on(r, "required") && !auto,
                        default: r["dflt"]
                            .as_str()
                            .map(str::to_string)
                            .or_else(|| auto.then(|| "automatic".to_string())),
                        comment: None,
                        is_pk: on(r, "pk"),
                        foreign_key,
                        enum_values: Vec::new(),
                        name,
                    }
                })
                .collect())
        })
    }

    fn count(&self, schema: String, table: String, filter: Option<WhereClause>) -> Fut<i64> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let sql = format!(
                "SELECT COUNT(*) AS n FROM {} {}",
                target(&schema, &table),
                where_sql(&filter)
            );
            let r = rows(&pool, &sql, 1).await?;
            Ok(r.first().and_then(|r| r["n"].as_i64()).unwrap_or(0))
        })
    }

    fn window(&self, req: WindowReq) -> Fut<Vec<Value>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let key = if req.with_key {
                let key = match Self::keyed(&pool, &req.schema, &req.table).await? {
                    // Its primary key, written out, is what tells a row.
                    Some(cols) => cols
                        .iter()
                        .map(|c| format!("quote({})", q(c)))
                        .collect::<Vec<_>>()
                        .join(" || ',' || "),
                    None => "CAST(_rowid_ AS TEXT)".into(),
                };
                format!("{key} AS {}, ", q(db::CTID_COL))
            } else {
                String::new()
            };
            let sql = format!(
                "SELECT {key}* FROM {} {} {} LIMIT {} OFFSET {}",
                target(&req.schema, &req.table),
                where_sql(&req.filter),
                req.order_by.unwrap_or_default(),
                req.limit,
                req.offset
            );
            rows(&pool, &sql, req.limit).await
        })
    }

    fn query_rows(&self, sql: String, limit: i64) -> Fut<Vec<Value>> {
        let (editor, running) = (self.editor.clone(), self.running.clone());
        Box::pin(async move {
            let sql = super::trim_sql(&sql);
            db::run_logged(sql.clone(), crate::console::Source::Data, async move {
                let entry = running.add(&sql);
                let mut conn = stoppable(&editor, &entry).await.map_err(err)?;
                collect(&mut conn, &sql, limit).await.map_err(err)
            })
            .await
        })
    }

    fn query_columns(&self, sql: String) -> Fut<Vec<String>> {
        let editor = self.editor.clone();
        Box::pin(async move {
            use sqlx::{Column as _, Executor as _, Statement as _};
            let sql = super::trim_sql(&sql);
            db::run_db(async move {
                let mut conn = editor.acquire().await.map_err(err)?;
                let st = (&mut *conn).prepare(&sql).await.map_err(err)?;
                Ok(st.columns().iter().map(|c| c.name().to_string()).collect())
            })
            .await
        })
    }

    fn exec(&self, sql: String) -> Fut<u64> {
        let (editor, running) = (self.editor.clone(), self.running.clone());
        Box::pin(async move {
            db::run_logged(sql.clone(), crate::console::Source::Data, async move {
                let entry = running.add(&sql);
                let mut conn = stoppable(&editor, &entry).await.map_err(err)?;
                let done = run_stmt(&mut conn, &Stmt::plain(sql.as_str()))
                    .await
                    .map_err(err)?;
                Ok(if counts_rows(&sql) { done } else { 0 })
            })
            .await
        })
    }

    fn batch(&self, stmts: Vec<Stmt>) -> Fut<u64> {
        let pool = self.pool.clone();
        Box::pin(async move {
            db::run_db(async move {
                let mut tx = pool.begin().await.map_err(err)?;
                let mut affected = 0;
                for stmt in &stmts {
                    let started = std::time::Instant::now();
                    let source = crate::console::Source::Data;
                    match run_stmt(&mut tx, stmt).await {
                        Ok(n) => {
                            crate::console::record(&stmt.sql, started, source, None);
                            affected += if counts_rows(&stmt.sql) { n } else { 0 };
                        }
                        Err(e) => {
                            let msg = err(e);
                            crate::console::record(&stmt.sql, started, source, Some(&msg));
                            return Err(format!("{msg}\n  in: {}", stmt.sql));
                        }
                    }
                }
                tx.commit().await.map_err(err)?;
                Ok(affected)
            })
            .await
        })
    }

    fn script(&self, kind: ObjKind, schema: String, name: String, which: Script) -> Fut<String> {
        let pool = self.pool.clone();
        let cols = self.columns(schema.clone(), name.clone());
        Box::pin(async move {
            let target = target(&schema, &name);
            match (kind, which) {
                (_, Script::Create) => {
                    // The table itself, then its indexes and triggers.
                    let r = rows(
                        &pool,
                        &format!(
                            "SELECT sql FROM {}.sqlite_master
                              WHERE tbl_name = {} COLLATE NOCASE AND sql IS NOT NULL
                              ORDER BY type NOT IN ('table', 'view'), type, name",
                            q(&schema),
                            lit(&name)
                        ),
                        10_000,
                    )
                    .await?;
                    let all: Vec<String> =
                        r.iter().map(|r| format!("{};", text(r, "sql"))).collect();
                    Ok(all.join("\n"))
                }
                (ObjKind::View, Script::Drop) => Ok(format!("DROP VIEW {target};")),
                (_, w) => Ok(super::dml_script(Dialect::Sqlite, w, &target, &cols.await?)),
            }
        })
    }

    fn triggers(&self, schema: String, table: String) -> Fut<Vec<Value>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let r = rows(
                &pool,
                &format!(
                    "SELECT name, sql FROM {}.sqlite_master
                      WHERE type = 'trigger' AND tbl_name = {} COLLATE NOCASE ORDER BY name",
                    q(&schema),
                    lit(&table)
                ),
                10_000,
            )
            .await?;
            Ok(r.iter()
                .map(|r| {
                    let sql = text(r, "sql");
                    let (timing, event) = trigger_when(&sql);
                    json!({
                        "trigger_name": text(r, "name"),
                        "timing": timing,
                        "event": event,
                        "level": "ROW",
                        "definition": sql,
                    })
                })
                .collect())
        })
    }

    fn indexes(&self, schema: String, table: String) -> Fut<Vec<IndexDef>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let (t, s) = (lit(&table), lit(&schema));
            let r = rows(
                &pool,
                &format!(
                    "SELECT l.name, l.\"unique\" AS uniq, l.origin, m.sql,
                            (SELECT group_concat(x.name || CASE x.\"desc\" WHEN 1 THEN ' DESC' ELSE '' END, ', ')
                               FROM pragma_index_xinfo(l.name, {s}) x WHERE x.key = 1) AS cols
                       FROM pragma_index_list({t}, {s}) l
                       LEFT JOIN {}.sqlite_master m ON m.type = 'index' AND m.name = l.name
                      ORDER BY l.origin <> 'pk', l.name",
                    q(&schema)
                ),
                10_000,
            )
            .await?;
            Ok(r.iter()
                .map(|r| {
                    let sql = text(r, "sql");
                    // Its own statement has expressions and conditions too.
                    let written = parenthesised(&sql);
                    let condition = written.and_then(|(_, rest)| {
                        let rest = rest.trim();
                        let head = rest.get(..5)?;
                        head.eq_ignore_ascii_case("WHERE")
                            .then(|| rest[5..].trim().to_string())
                    });
                    IndexDef {
                        name: text(r, "name"),
                        algorithm: "btree".into(),
                        unique: r["uniq"] == 1,
                        primary: r["origin"] == "pk",
                        columns: written
                            .map_or_else(|| text(r, "cols"), |(cols, _)| cols.trim().to_string()),
                        include: String::new(),
                        condition,
                        comment: None,
                        constraint: None,
                    }
                })
                .collect())
        })
    }

    /// Not a process list: what [`db::cancel_statements`] looks through.
    fn sessions(&self) -> Fut<Vec<Value>> {
        let running = self.running.clone();
        Box::pin(async move {
            let list = running.0.lock().unwrap_or_else(|e| e.into_inner());
            Ok(list
                .iter()
                .map(|(id, (sql, _))| json!({"id": id, "query": sql}))
                .collect())
        })
    }

    fn signal_session(&self, id: String, _kill: bool) -> Fut<()> {
        let running = self.running.clone();
        Box::pin(async move {
            let list = running.0.lock().unwrap_or_else(|e| e.into_inner());
            let found = id.parse::<u64>().ok().and_then(|id| list.get(&id));
            let (_, stop) = found.ok_or("It has ended already.")?;
            stop.store(true, Ordering::Relaxed);
            Ok(())
        })
    }
}

async fn run_stmt(conn: &mut sqlx::SqliteConnection, stmt: &Stmt) -> Result<u64, sqlx::Error> {
    use sqlx::Executor as _;
    if stmt.params.is_empty() {
        let done = conn.execute(sqlx::raw_sql(&stmt.sql)).await?;
        return Ok(done.rows_affected());
    }
    let mut qy = sqlx::query(&stmt.sql);
    for p in &stmt.params {
        qy = qy.bind(p.clone());
    }
    Ok(conn.execute(qy).await?.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ddl;
    use crate::filter::{FilterOp, FilterSpec, build_where_for};

    /// A database of the test's own, removed with it.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let file = format!("thumbi-sqlite-{name}-{}.db", std::process::id());
            let path = std::env::temp_dir().join(file);
            let _ = std::fs::remove_file(&path);
            create_file(&path).unwrap();
            Self(path)
        }
        fn profile(&self) -> SavedConnection {
            let mut c = db::dev_default();
            c.engine = Engine::Sqlite;
            c.database = self.0.display().to_string();
            c
        }
        fn open(&self) -> Db {
            wait(connect(&self.profile())).unwrap()
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            for end in ["", "-wal", "-shm", "-journal"] {
                let _ = std::fs::remove_file(format!("{}{end}", self.0.display()));
            }
        }
    }

    fn wait<T>(f: impl std::future::Future<Output = T>) -> T {
        db::runtime().block_on(f)
    }

    fn exec(d: &Db, sql: &str) -> u64 {
        wait(d.driver().exec(sql.into())).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    fn query(d: &Db, sql: &str) -> Vec<Value> {
        wait(d.driver().query_rows(sql.into(), 1_000)).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    fn columns(d: &Db, table: &str) -> Vec<GridColumnMeta> {
        wait(d.driver().columns(MAIN.into(), table.into())).unwrap()
    }

    fn page(d: &Db, table: &str) -> Vec<Value> {
        wait(d.driver().window(WindowReq {
            schema: MAIN.into(),
            table: table.into(),
            filter: None,
            order_by: None,
            with_key: true,
            limit: 100,
            offset: 0,
        }))
        .unwrap()
    }

    #[test]
    fn does_what_the_workspace_does() {
        let s = Scratch::new("exercise");
        let d = s.open();
        exec(
            &d,
            "CREATE TABLE people (id INTEGER PRIMARY KEY, email TEXT NOT NULL)",
        );
        assert_eq!(
            exec(&d, "INSERT INTO people (email) VALUES ('a@b'), ('c')"),
            2
        );
        // (Not the insert's two again.)
        assert_eq!(exec(&d, "CREATE TABLE other (x)"), 0);
        crate::drivers::live::exercise(s.profile(), "", "people", "email");
    }

    #[test]
    fn opens_only_databases() {
        let s = Scratch::new("not-one");
        std::fs::write(&s.0, "x".repeat(2_000)).unwrap();
        let e = wait(connect(&s.profile())).err().unwrap();
        assert!(e.contains("not a SQLite database"), "{e}");
        // Making it again changes nothing in it.
        create_file(&s.0).unwrap();
        assert_eq!(std::fs::metadata(&s.0).unwrap().len(), 2_000);
        let mut gone = s.profile();
        gone.database.push_str(".gone");
        let e = wait(connect(&gone)).err().unwrap();
        assert!(e.contains("There is no file"), "{e}");
        assert!(!std::path::Path::new(&gone.database).exists());
    }

    #[test]
    fn values_keep_their_kind_when_saved() {
        let s = Scratch::new("values");
        let d = s.open();
        exec(
            &d,
            "CREATE TABLE v (b BLOB, f BOOLEAN, n INTEGER, r REAL, t TEXT, a)",
        );
        exec(&d, "INSERT INTO v VALUES (x'00ff', 1, 5, 1.5, '007', 9)");
        let row = page(&d, "v").remove(0);
        assert_eq!(
            row,
            json!({"__database_ctid": "1", "b": "\\x00ff", "f": true, "n": 5, "r": 1.5, "t": "007", "a": 9})
        );
        // Every value back the way the grid writes it, found by its row.
        let cols = columns(&d, "v");
        let dl = Dialect::Sqlite;
        let new = ["\\xdead", "false", "6", "2.5", "008", "10"];
        let sets: Vec<String> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| {
                format!(
                    "{} = {}",
                    dl.quote(&c.name),
                    dl.param(i + 1, Some(&c.sql_type))
                )
            })
            .collect();
        let (_, by) = dl.row_key().unwrap();
        let mut params: Vec<Option<String>> = new.iter().map(|v| Some(v.to_string())).collect();
        params.push(Some("1".into()));
        let n = wait(d.driver().batch(vec![Stmt {
            sql: format!(
                "UPDATE \"main\".\"v\" SET {} WHERE {}",
                sets.join(", "),
                by(&dl.param(7, None))
            ),
            params,
        }]))
        .unwrap();
        assert_eq!(n, 1);
        let r = query(
            &d,
            "SELECT typeof(b) b, typeof(f) f, typeof(n) n, typeof(r) r, typeof(t) t, typeof(a) a, hex(b) h, t AS v FROM v",
        );
        assert_eq!(
            r[0],
            json!({"b": "blob", "f": "integer", "n": "integer", "r": "real", "t": "text", "a": "integer", "h": "DEAD", "v": "008"})
        );
        // Filters see the same values.
        let hits = |name: &str, value: &str| {
            let spec = FilterSpec {
                enabled: true,
                column: cols.iter().position(|c| c.name == name),
                op: FilterOp::Eq,
                value: value.into(),
            };
            let w = build_where_for(&[spec], &cols, dl);
            wait(d.driver().count(MAIN.into(), "v".into(), w)).unwrap()
        };
        for (name, value) in [("b", "\\xdead"), ("f", "false"), ("n", "6"), ("a", "10")] {
            assert_eq!(hits(name, value), 1, "{name}");
        }
        assert_eq!(hits("f", "true"), 0);
    }

    #[test]
    fn reads_what_tables_are_made_of() {
        let s = Scratch::new("catalog");
        let d = s.open();
        for sql in [
            "CREATE TABLE \"my users\" (id INTEGER PRIMARY KEY, name TEXT DEFAULT 'x', up TEXT AS (upper(name)))",
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, uid INT REFERENCES \"my users\", note UNIQUE)",
            "CREATE TABLE pairs (a TEXT, b INT, v, PRIMARY KEY (a, b)) WITHOUT ROWID",
            "CREATE INDEX part ON orders (lower(note), uid DESC) WHERE uid > 1",
            "CREATE VIEW seen AS SELECT id FROM orders",
            "CREATE VIRTUAL TABLE words USING fts5(body)",
            "CREATE TRIGGER tr AFTER INSERT ON orders BEGIN DELETE FROM pairs; END",
            "INSERT INTO pairs VALUES ('x', 1, 'v')",
            "INSERT INTO words VALUES ('hello')",
        ] {
            exec(&d, sql);
        }
        let tree = wait(d.driver().objects(MAIN.into())).unwrap();
        assert_eq!(tree.tables, ["my users", "orders", "pairs", "words"]);
        assert_eq!(tree.views, ["seen"]);
        let users = columns(&d, "my users");
        assert!(users[0].is_pk && !users[0].nullable);
        assert_eq!(users[0].default.as_deref(), Some("automatic"));
        assert_eq!(users[1].default.as_deref(), Some("'x'"));
        assert_eq!(users.len(), 3);
        let orders = columns(&d, "orders");
        assert_eq!(orders[1].foreign_key.as_deref(), Some("\"my users\"(id)"));
        // A table without row numbers opens too; so does a full-text one.
        assert_eq!(page(&d, "pairs")[0]["__database_ctid"], "'x',1");
        assert_eq!(page(&d, "words")[0]["body"], "hello");
        let ix = wait(d.driver().indexes(MAIN.into(), "orders".into())).unwrap();
        let part = ix.iter().find(|i| i.name == "part").unwrap();
        assert_eq!(part.columns, "lower(note), uid DESC");
        assert_eq!(part.condition.as_deref(), Some("uid > 1"));
        assert!(ix.iter().any(|i| i.unique && i.columns == "note"));
        let tr = wait(d.driver().triggers(MAIN.into(), "orders".into())).unwrap();
        assert_eq!(
            (&tr[0]["timing"], &tr[0]["event"]),
            (&json!("AFTER"), &json!("INSERT"))
        );
        // The diagram's links, one of them to a key that isn't named.
        let (cols, keys) = crate::erd::catalog_sql(Dialect::Sqlite, MAIN).unwrap();
        let m = crate::erd::model(MAIN, &query(&d, &cols), &query(&d, &keys));
        let link = m.links.iter().find(|l| !l.guessed).unwrap();
        assert_eq!(m.tables[link.to].name, "my users");
        assert_eq!(link.to_cols, ["id"]);
        // A copy keeps the keys.
        let copy = wait(crate::objects::duplicate_table(&d, MAIN, "pairs", true)).unwrap();
        assert_eq!(columns(&d, &copy).iter().filter(|c| c.is_pk).count(), 2);
        assert_eq!(page(&d, &copy).len(), 1);
    }

    #[test]
    fn alters_what_sqlite_can() {
        let s = Scratch::new("ddl");
        let d = s.open();
        exec(
            &d,
            "CREATE TABLE t (id INTEGER PRIMARY KEY, a TEXT, b TEXT)",
        );
        let mut rows: Vec<crate::structure::StructRow> = columns(&d, "t")
            .into_iter()
            .map(|m| crate::structure::StructRow {
                name: m.name.clone(),
                sql_type: m.sql_type.clone(),
                nullable: m.nullable,
                default: m.default.clone(),
                comment: None,
                deleted: false,
                pk: m.is_pk,
                orig: Some(m),
            })
            .collect();
        rows[1].name = "a2".into();
        rows[2].deleted = true;
        let mut added = rows[1].clone();
        added.orig = None;
        added.name = "c".into();
        rows.push(added);
        let run = |stmts: Vec<String>| {
            wait(
                d.driver()
                    .batch(stmts.into_iter().map(Stmt::plain).collect()),
            )
            .unwrap();
        };
        run(ddl::alter_columns(Engine::Sqlite, MAIN, "t", &rows).unwrap());
        let names: Vec<String> = columns(&d, "t").into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["id", "a2", "c"]);
        rows.pop();
        rows[1].sql_type = "INTEGER".into();
        let e = ddl::alter_columns(Engine::Sqlite, MAIN, "t", &rows).unwrap_err();
        assert!(e.contains("SQLite"), "{e}");
        run(vec![
            ddl::rename_object(Engine::Sqlite, "TABLE", MAIN, "t", "t2").unwrap(),
        ]);
        assert_eq!(columns(&d, "t2").len(), 3);
        assert!(ddl::rename_object(Engine::Sqlite, "VIEW", MAIN, "v", "w").is_err());
    }

    #[test]
    fn the_editor_keeps_its_transaction() {
        let s = Scratch::new("tx");
        let d = s.open();
        exec(&d, "PRAGMA journal_mode = WAL");
        exec(&d, "CREATE TABLE t (a)");
        exec(&d, "BEGIN");
        exec(&d, "INSERT INTO t VALUES (1)");
        assert_eq!(query(&d, "SELECT * FROM t").len(), 1);
        // The grid still reads, and shows what is saved.
        assert_eq!(page(&d, "t").len(), 0);
        exec(&d, "ROLLBACK");
        assert_eq!(query(&d, "SELECT * FROM t").len(), 0);
        let names = wait(d.driver().query_columns("SELECT a, 1 AS b FROM t".into())).unwrap();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn a_long_query_stops() {
        let s = Scratch::new("stop");
        let d = s.open();
        let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";
        let run = db::runtime().spawn(d.driver().query_rows(sql.into(), 10));
        std::thread::sleep(std::time::Duration::from_millis(300));
        // The grid doesn't wait for it.
        assert_eq!(
            wait(d.driver().objects(MAIN.into())).unwrap().tables.len(),
            0
        );
        assert_eq!(wait(db::cancel_statements(&d, sql)).unwrap(), 1);
        let end =
            wait(async { tokio::time::timeout(std::time::Duration::from_secs(5), run).await });
        let e = end.expect("still running").unwrap().unwrap_err();
        assert!(e.contains("interrupted"), "{e}");
        // The next one isn't stopped with it.
        assert_eq!(query(&d, "SELECT 1 AS one")[0]["one"], 1);
    }

    #[test]
    fn a_trigger_is_one_statement() {
        let trigger = "CREATE TRIGGER t AFTER INSERT ON a BEGIN\n UPDATE a SET x = CASE WHEN 1 THEN 2 END;\n DELETE FROM b;\nEND";
        let script = format!("SELECT 1; {trigger}; CREATE TABLE c (begin_at); SELECT 2");
        let parts = db::split_statements(&script);
        assert_eq!(
            parts,
            ["SELECT 1", trigger, "CREATE TABLE c (begin_at)", "SELECT 2"]
        );
        let pg = "CREATE TRIGGER t BEFORE INSERT ON a EXECUTE FUNCTION f(); SELECT 1";
        assert_eq!(db::split_statements(pg).len(), 2);
    }

    #[test]
    fn statements_are_read_past_quotes_and_comments() {
        assert_eq!(
            create_like(
                "CREATE TABLE \"a(b\" (x TEXT DEFAULT ')', y) STRICT",
                "\"c\""
            )
            .unwrap(),
            "CREATE TABLE \"c\" (x TEXT DEFAULT ')', y) STRICT"
        );
        assert!(create_like("CREATE VIRTUAL TABLE f USING fts5(x)", "g").is_none());
        assert!(counts_rows("-- note\nupdate t set a = 1"));
        assert!(!counts_rows("/* insert */ DROP TABLE t"));
        assert_eq!(
            trigger_when(
                "CREATE TRIGGER \"insert\" INSTEAD OF UPDATE OF a ON v BEGIN SELECT 1; END"
            ),
            ("INSTEAD OF".into(), "UPDATE".into())
        );
        assert_eq!(
            trigger_when("create trigger t delete on v begin select 1; end"),
            ("BEFORE".into(), "DELETE".into())
        );
    }
}
