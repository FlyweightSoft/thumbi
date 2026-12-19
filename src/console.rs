//! Query log: every statement Database sends (the Console panel, live) and the
//! ones the user ran from a SQL tab (History, kept on disk).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Who sent a statement: the user (SQL editor, grid saves) or Database itself
/// (sidebar lists, row counts, metadata).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Source {
    Data,
    Meta,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    /// Its place among all the lines ever logged ([`seq`] before it).
    pub n: u64,
    pub at: chrono::DateTime<chrono::Local>,
    pub sql: String,
    pub ms: u128,
    pub source: Source,
    /// None on success, else the error text.
    pub error: Option<String>,
}

const LOG_CAP: usize = 2000;

static LOG: Mutex<Vec<LogLine>> = Mutex::new(Vec::new());
/// Bumped on every append: the panel repaints when it changes.
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn seq() -> u64 {
    SEQ.load(Ordering::Relaxed)
}

pub fn record(sql: &str, started: Instant, source: Source, error: Option<&str>) {
    let mut line = LogLine {
        n: 0,
        at: chrono::Local::now(),
        sql: redact_secrets(sql.trim()),
        ms: started.elapsed().as_millis(),
        source,
        error: error.map(redact_secrets),
    };
    if let Ok(mut log) = LOG.lock() {
        line.n = SEQ.fetch_add(1, Ordering::Relaxed);
        log.push(line);
        let n = log.len();
        if n > LOG_CAP {
            log.drain(..n - LOG_CAP);
        }
    }
}

/// `sql` with password literals masked, for the log and for messages that
/// quote a statement: after `IDENTIFIED BY` / `PASSWORD` (`CREATE USER …
/// IDENTIFIED BY '***'`, `ALTER ROLE … PASSWORD '***'`) and MongoDB's
/// `pwd` key (`{"pwd": "***"}`, `{pwd: '***'}`). A literal is read with
/// both doubled-quote and backslash escapes, so it may mask too much,
/// never too little.
pub fn redact_secrets(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    let bytes = sql.as_bytes();
    let skip_ws = |mut j: usize| {
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        j
    };
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while let Some((at, len)) = ["IDENTIFIED BY", "PASSWORD", "PWD"]
        .iter()
        .filter_map(|k| upper[i..].find(k).map(|p| (i + p, k.len())))
        .min()
    {
        let mut j = at + len;
        // A quoted key's closing quote, then the `:` of `"pwd": "…"`.
        if matches!(bytes.get(j), Some(b'"' | b'\'')) && bytes.get(skip_ws(j + 1)) == Some(&b':') {
            j += 1;
        }
        j = skip_ws(j);
        if bytes.get(j) == Some(&b':') {
            j = skip_ws(j + 1);
        }
        out.push_str(&sql[i..j]);
        i = j;
        let Some(&quote) = bytes.get(j).filter(|c| matches!(c, b'\'' | b'"')) else {
            continue;
        };
        let mut k = j + 1;
        while k < bytes.len() {
            match bytes[k] {
                b'\\' => k += 2,
                c if c == quote && bytes.get(k + 1) == Some(&quote) => k += 2,
                c if c == quote => break,
                _ => k += 1,
            }
        }
        let q = quote as char;
        out.push_str(&format!("{q}***{q}"));
        i = (k + 1).min(sql.len());
    }
    out.push_str(&sql[i..]);
    out
}

/// Time `fut` and log `sql` with its outcome.
pub async fn logged<T>(
    sql: &str,
    source: Source,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let started = Instant::now();
    let r = fut.await;
    record(sql, started, source, r.as_ref().err().map(String::as_str));
    r
}

/// The lines logged since [`seq`] was `from`. One log serves every window:
/// each shows it from where its own Console was last cleared.
pub fn lines(from: u64) -> Vec<LogLine> {
    LOG.lock()
        .map(|log| log.iter().filter(|l| l.n >= from).cloned().collect())
        .unwrap_or_default()
}

// ---- History (user-run statements, persisted) ----

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryItem {
    pub at: chrono::DateTime<chrono::Local>,
    pub sql: String,
    pub connection: String,
    pub database: String,
    pub ms: u128,
    pub ok: bool,
}

const HISTORY_CAP: usize = 1000;

fn history_path() -> std::path::PathBuf {
    crate::db::app_dir().join("history.json")
}

static HISTORY: Mutex<Option<Vec<HistoryItem>>> = Mutex::new(None);

fn with_history<R>(f: impl FnOnce(&mut Vec<HistoryItem>) -> R) -> R {
    let mut guard = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let items = guard.get_or_insert_with(|| {
        std::fs::read(history_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    });
    f(items)
}

fn save_history(items: &[HistoryItem]) {
    let path = history_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(b) = serde_json::to_vec(items) {
        let _ = std::fs::write(path, b);
    }
}

pub fn add_history(item: HistoryItem) {
    with_history(|items| {
        // Re-running the same text moves it to the top instead of piling up.
        items.retain(|i| !(i.sql == item.sql && i.connection == item.connection));
        items.push(item);
        let n = items.len();
        if n > HISTORY_CAP {
            items.drain(..n - HISTORY_CAP);
        }
        save_history(items);
    });
    SEQ.fetch_add(1, Ordering::Relaxed);
}

/// Newest first, for one connection.
pub fn history(connection: &str) -> Vec<HistoryItem> {
    with_history(|items| {
        items
            .iter()
            .rev()
            .filter(|i| i.connection == connection)
            .cloned()
            .collect()
    })
}

pub fn remove_history(at: chrono::DateTime<chrono::Local>, sql: &str) {
    with_history(|items| {
        items.retain(|i| !(i.at == at && i.sql == sql));
        save_history(items);
    });
    SEQ.fetch_add(1, Ordering::Relaxed);
}

pub fn clear_history(connection: &str) {
    with_history(|items| {
        items.retain(|i| i.connection != connection);
        save_history(items);
    });
    SEQ.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod redact_tests {
    use super::redact_secrets;

    #[test]
    fn masks_password_literals() {
        assert_eq!(
            redact_secrets("CREATE USER `a`@`%` IDENTIFIED BY 'it''s\\x' ACCOUNT LOCK"),
            "CREATE USER `a`@`%` IDENTIFIED BY '***' ACCOUNT LOCK"
        );
        assert_eq!(
            redact_secrets("ALTER ROLE \"app\" LOGIN password 'pw'"),
            "ALTER ROLE \"app\" LOGIN password '***'"
        );
        // Not followed by a literal: left alone.
        let plain = "ALTER USER `a`@`%` PASSWORD EXPIRE; SELECT password_expired FROM mysql.user";
        assert_eq!(redact_secrets(plain), plain);
        assert_eq!(redact_secrets("SELECT 'café'"), "SELECT 'café'");
        // An unterminated literal is masked to the end.
        assert_eq!(redact_secrets("PASSWORD 'abc"), "PASSWORD '***'");
        // MongoDB: quoted or bare `pwd` keys, either quote.
        assert_eq!(
            redact_secrets(r#"db.runCommand({"createUser": "a", "pwd": "p\"w", "roles": []})"#),
            r#"db.runCommand({"createUser": "a", "pwd": "***", "roles": []})"#
        );
        assert_eq!(
            redact_secrets("db.createUser({user: 'a', pwd : 'x', roles: []})"),
            "db.createUser({user: 'a', pwd : '***', roles: []})"
        );
        let plain = "db.users.find({pwdHash: 1})";
        assert_eq!(redact_secrets(plain), plain);
    }
}
