//! Database engines Database connects to: what each one is called, which SQL
//! dialect it speaks and which workspace features it supports.
//!
//! Supported: PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Cloud Firestore.
//! All but SQLite (a file) and Firestore use the server connection form (host, port, user,
//! password, database, SSL, SSH); Firestore has a project and a key.

use serde::{Deserialize, Serialize};

/// Every engine the connection form offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Postgres,
    MySql,
    MariaDb,
    Redis,
    MongoDb,
    /// Cloud Firestore (Firebase): documents in collections.
    Firestore,
    /// Not a database: a server reached over SSH (terminal, files).
    Ssh,
    /// Not a database: a Kubernetes cluster.
    Kube,
    /// Not a database: an S3 bucket (or a store that speaks S3).
    S3,
    /// A database in one file on this computer.
    Sqlite,
}

/// SQL flavour: quoting, parameters, text casts, pagination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
    /// Key-value / document stores: no SQL of their own for the grid.
    NoSql,
}

/// What the workspace can offer for a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// More than one schema / namespace to switch between.
    pub schemas: bool,
    /// Views in the sidebar.
    pub views: bool,
    pub matviews: bool,
    pub functions: bool,
    /// Rows can be edited, inserted and deleted from the grid.
    pub edit_rows: bool,
    /// Structure view can alter columns (Postgres-style DDL).
    pub edit_structure: bool,
    pub indexes: bool,
    pub triggers: bool,
    /// Roles / users management.
    pub roles: bool,
    /// Running queries list (cancel / kill).
    pub processes: bool,
    /// Backup & restore with the client tools (pg_dump / psql, mysqldump / mysql).
    pub backup: bool,
    /// The bundled SQL language server (Postgres grammar).
    pub lsp: bool,
    /// Several statements can run in one transaction (save batch).
    pub transactions: bool,
    /// Queries typed in the editor are SQL (false: a command language).
    pub sql: bool,
}

const FULL: Caps = Caps {
    schemas: true,
    views: true,
    matviews: true,
    functions: true,
    edit_rows: true,
    edit_structure: true,
    indexes: true,
    triggers: true,
    roles: true,
    processes: true,
    backup: true,
    lsp: true,
    transactions: true,
    sql: true,
};

const SQL_BASIC: Caps = Caps {
    schemas: true,
    views: true,
    matviews: false,
    functions: false,
    edit_rows: true,
    edit_structure: false,
    indexes: true,
    triggers: false,
    roles: false,
    processes: false,
    backup: false,
    lsp: false,
    transactions: true,
    sql: true,
};

impl Engine {
    /// What the New Connection picker offers.
    pub const ALL: [Engine; 10] = [
        Engine::Postgres,
        Engine::MySql,
        Engine::MariaDb,
        Engine::Sqlite,
        Engine::MongoDb,
        Engine::Firestore,
        Engine::Redis,
        Engine::Ssh,
        Engine::Kube,
        Engine::S3,
    ];

    /// A database engine (not an SSH server or a Kubernetes cluster).
    pub fn is_database(self) -> bool {
        !matches!(self, Engine::Ssh | Engine::Kube | Engine::S3)
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::Postgres => "PostgreSQL",
            Engine::MySql => "MySQL",
            Engine::MariaDb => "MariaDB",
            Engine::Redis => "Redis",
            Engine::MongoDb => "MongoDB",
            Engine::Firestore => "Firestore",
            Engine::Ssh => "SSH / SFTP",
            Engine::Kube => "Kubernetes",
            Engine::S3 => "S3 Storage",
            Engine::Sqlite => "SQLite",
        }
    }

    /// Short badge text for the engine picker (two letters, like a logo).
    pub fn abbr(self) -> &'static str {
        match self {
            Engine::Postgres => "Pg",
            Engine::MySql => "My",
            Engine::MariaDb => "Ma",
            Engine::Redis => "Re",
            Engine::MongoDb => "Mg",
            Engine::Firestore => "Fs",
            Engine::Ssh => "Sh",
            Engine::Kube => "K8",
            Engine::S3 => "S3",
            Engine::Sqlite => "Sq",
        }
    }

    /// Brand-ish badge color for the picker and connection list.
    pub fn color(self) -> u32 {
        match self {
            Engine::Postgres => 0x336791,
            Engine::MySql => 0x00758F,
            Engine::MariaDb => 0xC0765A,
            Engine::Redis => 0xDC382D,
            Engine::MongoDb => 0x47A248,
            Engine::Firestore => 0xF57C00,
            Engine::Ssh => 0x3A3F4B,
            Engine::Kube => 0x326CE5,
            Engine::S3 => 0x569A31,
            Engine::Sqlite => 0x0F80CC,
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Engine::Postgres => 5432,
            Engine::MySql | Engine::MariaDb => 3306,
            Engine::Redis => 6379,
            Engine::MongoDb => 27017,
            // The emulator's; the real service is always 443.
            Engine::Firestore => 8080,
            Engine::Ssh => 22,
            Engine::Kube => 6443,
            Engine::S3 => 443,
            // (A file has none.)
            Engine::Sqlite => 0,
        }
    }

    pub fn default_user(self) -> &'static str {
        match self {
            Engine::Postgres => "postgres",
            Engine::MySql | Engine::MariaDb => "root",
            Engine::Redis
            | Engine::MongoDb
            | Engine::Firestore
            | Engine::Ssh
            | Engine::Kube
            | Engine::S3
            | Engine::Sqlite => "",
        }
    }

    /// What this engine calls its things, for labels and messages: a
    /// document store has collections of documents, not tables of rows.
    pub fn words(self) -> Words {
        match self {
            Engine::MongoDb | Engine::Firestore => Words {
                table: "collection",
                tables: "collections",
                table_cap: "Collection",
                tables_cap: "Collections",
                row: "document",
                rows: "documents",
                row_cap: "Document",
                query_tab: "Query",
                query_hint: if self == Engine::Firestore {
                    "db.collection(\"users\").where(\"age\", \">=\", 30).limit(100)"
                } else {
                    "db.getCollection(\"users\").find({}).limit(100)"
                },
            },
            Engine::Redis => Words {
                query_tab: "Query",
                query_hint: "Write a command…",
                ..Words::SQL
            },
            _ => Words::SQL,
        }
    }

    /// Placeholder for the database field (what it means per engine).
    pub fn database_hint(self) -> &'static str {
        match self {
            Engine::Redis => "Database index (0)",
            Engine::MongoDb => "Database (optional)",
            Engine::Firestore => "(default)",
            Engine::Postgres | Engine::MySql | Engine::MariaDb => "mydb",
            // (The same box holds the bucket.)
            Engine::S3 => "my-bucket (optional)",
            Engine::Sqlite => "~/projects/app/data.db",
            Engine::Ssh | Engine::Kube => "",
        }
    }

    /// The example shown in an empty Name box: what this kind of
    /// connection is, in the user's words.
    pub fn name_hint(self) -> &'static str {
        match self {
            Engine::Postgres
            | Engine::MySql
            | Engine::MariaDb
            | Engine::MongoDb
            | Engine::Sqlite => "My database",
            Engine::Redis => "My cache",
            Engine::Firestore => "My project",
            Engine::Ssh => "My server",
            Engine::Kube => "My cluster",
            Engine::S3 => "My storage",
        }
    }

    /// The example shown in an empty host box.
    pub fn host_hint(self) -> &'static str {
        match self {
            Engine::Ssh => "server.example.com",
            _ => "127.0.0.1",
        }
    }

    /// The example shown in the box that holds who signs in (an access
    /// key for S3, the project for Firestore).
    pub fn user_hint(self) -> &'static str {
        match self {
            Engine::Firestore => "my-project-id",
            Engine::S3 => "Access key ID",
            e if !e.default_user().is_empty() => e.default_user(),
            _ => "user",
        }
    }

    /// What the secret box holds, for its hint ("… (stored in Keychain)").
    pub fn secret_noun(self) -> &'static str {
        match self {
            Engine::Kube => "Bearer token",
            Engine::S3 => "Secret access key",
            _ => "Password",
        }
    }

    pub fn dialect(self) -> Dialect {
        match self {
            Engine::Postgres => Dialect::Postgres,
            Engine::MySql | Engine::MariaDb => Dialect::MySql,
            Engine::Sqlite => Dialect::Sqlite,
            Engine::Redis
            | Engine::MongoDb
            | Engine::Firestore
            | Engine::Ssh
            | Engine::Kube
            | Engine::S3 => Dialect::NoSql,
        }
    }

    /// A database *is* the schema level (MySQL databases, Redis indexes,
    /// Mongo databases): the title bar shows one picker.
    pub fn databases_are_schemas(self) -> bool {
        !matches!(self, Engine::Postgres)
    }

    /// Can a script put a table's columns in another order (crate::audit)?
    pub fn reorders_columns(self) -> bool {
        matches!(self, Engine::Postgres | Engine::MySql | Engine::MariaDb)
    }

    pub fn caps(self) -> Caps {
        let caps = match self {
            Engine::Postgres => FULL,
            Engine::MySql | Engine::MariaDb => Caps {
                functions: true,
                triggers: true,
                roles: true,
                backup: true,
                ..SQL_BASIC
            },
            Engine::Sqlite => Caps {
                triggers: true,
                ..SQL_BASIC
            },
            Engine::Redis => Caps {
                views: false,
                indexes: false,
                transactions: false,
                sql: false,
                ..SQL_BASIC
            },
            Engine::MongoDb => Caps {
                views: false,
                indexes: true,
                roles: true,
                transactions: false,
                sql: false,
                ..SQL_BASIC
            },
            // Database ids are the schemas; no indexes view (composite
            // indexes are managed in the Firebase console).
            Engine::Firestore => Caps {
                views: false,
                indexes: false,
                transactions: false,
                sql: false,
                ..SQL_BASIC
            },
            Engine::Ssh | Engine::Kube | Engine::S3 => Caps {
                schemas: false,
                views: false,
                edit_rows: false,
                indexes: false,
                transactions: false,
                sql: false,
                ..SQL_BASIC
            },
        };
        // Engines whose drivers list server sessions (drivers::sessions).
        let processes = crate::drivers::sessions::list_sql(self).is_some()
            || matches!(self, Engine::Redis | Engine::MongoDb);
        // Structure / index edits and New Table as each engine's DDL (crate::ddl).
        let edit_structure = !matches!(self, Engine::Redis | Engine::MongoDb | Engine::Firestore);
        Caps {
            processes,
            edit_structure,
            ..caps
        }
    }

    /// Type of New Table's starting `id` primary key: the engine's
    /// auto-numbering integer where a type alone gives one.
    pub fn new_table_id_type(self) -> &'static str {
        match self {
            Engine::Postgres => "serial",
            // (Only this very word numbers itself.)
            Engine::Sqlite => "INTEGER",
            _ => "int",
        }
    }

    /// URL scheme for "Copy as URL".
    pub fn scheme(self) -> &'static str {
        match self {
            Engine::Postgres => "postgresql",
            Engine::MySql => "mysql",
            Engine::MariaDb => "mariadb",
            Engine::Redis => "redis",
            Engine::MongoDb => "mongodb",
            Engine::Firestore => "firestore",
            Engine::Ssh => "ssh",
            Engine::Kube => "https",
            Engine::S3 => "s3",
            Engine::Sqlite => "sqlite",
        }
    }
}

impl Dialect {
    /// Quote an identifier.
    pub fn quote(self, name: &str) -> String {
        match self {
            Dialect::MySql => format!("`{}`", name.replace('`', "``")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// `schema.table` (engines without schemas: just the table).
    pub fn qualified(self, schema: &str, table: &str, has_schemas: bool) -> String {
        if !has_schemas || schema.is_empty() {
            self.quote(table)
        } else {
            format!("{}.{}", self.quote(schema), self.quote(table))
        }
    }

    /// The `n`-th (1-based) bind parameter, cast to `sql_type` when the
    /// dialect needs it (text parameters into typed columns).
    pub fn param(self, n: usize, sql_type: Option<&str>) -> String {
        match (self, sql_type) {
            (Dialect::Postgres, Some(t)) => format!("CAST(${n} AS {t})"),
            (Dialect::Postgres, None) => format!("${n}"),
            (Dialect::Sqlite, t) => sqlite_value(&format!("?{n}"), t.unwrap_or("text")),
            _ => "?".to_string(),
        }
    }

    /// An expression as text (for text filters on any column type).
    pub fn text(self, expr: &str) -> String {
        match self {
            Dialect::Postgres => format!("{expr}::text"),
            Dialect::MySql => format!("CAST({expr} AS CHAR)"),
            Dialect::Sqlite | Dialect::NoSql => format!("CAST({expr} AS TEXT)"),
        }
    }

    /// `a || b || c` in this dialect.
    pub fn concat(self, parts: &[&str]) -> String {
        match self {
            Dialect::MySql => format!("CONCAT({})", parts.join(", ")),
            _ => parts.join(" || "),
        }
    }

    /// Case-insensitive `expr LIKE pattern`.
    pub fn ilike(self, expr: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "NOT " } else { "" };
        match self {
            Dialect::Postgres => format!("{expr} {not}ILIKE {pattern}"),
            // MySQL compares case-insensitively by default collation for
            // LIKE; lower() makes it explicit everywhere.
            _ => format!("LOWER({expr}) {not}LIKE LOWER({pattern})"),
        }
    }

    /// `INSERT INTO t DEFAULT VALUES` (MySQL spells it differently).
    pub fn insert_defaults(self, target: &str) -> String {
        match self {
            Dialect::MySql => format!("INSERT INTO {target} () VALUES ()"),
            _ => format!("INSERT INTO {target} DEFAULT VALUES"),
        }
    }

    /// Single-quoted literal.
    pub fn literal(self, s: &str) -> String {
        match self {
            // MySQL treats backslash as an escape inside quotes.
            Dialect::MySql => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
            _ => format!("'{}'", s.replace('\'', "''")),
        }
    }

    /// Engine-specific key column of a table without a primary key
    /// (`ctid`) as a SELECT expression, and how a WHERE compares it with
    /// bind parameter `param`.
    pub fn row_key(self) -> Option<RowKey> {
        match self {
            Dialect::Postgres => Some(("ctid::text", |p| format!("ctid = CAST({p} AS tid)"))),
            Dialect::Sqlite => Some(("CAST(_rowid_ AS TEXT)", |p| {
                format!("_rowid_ = CAST({p} AS INTEGER)")
            })),
            _ => None,
        }
    }
}

/// Text `expr` as the value a SQLite column of `declared` type holds. SQLite
/// turns text into numbers by itself where the column says so; not into
/// bytes (`\x…`, as the grid shows them), not `true` and `false`, and
/// nothing at all in a column without a type.
pub fn sqlite_value(expr: &str, declared: &str) -> String {
    let t = declared.trim().to_lowercase();
    if t.contains("blob") {
        format!(
            "CASE WHEN {expr} LIKE '\\x%' THEN COALESCE(unhex(substr({expr}, 3)), {expr}) \
             ELSE {expr} END"
        )
    } else if t == "bool" || t == "boolean" {
        format!("CASE lower({expr}) WHEN 'true' THEN 1 WHEN 'false' THEN 0 ELSE {expr} END")
    } else if t.is_empty() {
        format!(
            "CASE WHEN CAST(CAST({expr} AS INTEGER) AS TEXT) = {expr} \
             THEN CAST({expr} AS INTEGER) ELSE {expr} END"
        )
    } else {
        expr.to_string()
    }
}

/// A row-key SELECT expression and how a WHERE compares it with a parameter.
pub type RowKey = (&'static str, fn(&str) -> String);

/// A connection URL, split into form fields.
#[derive(Debug, Default, PartialEq)]
pub struct ParsedUrl {
    pub engine: Engine,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
}

/// `scheme://user:pass@host:port/db` for any supported engine's scheme.
pub fn parse_url(url: &str) -> Option<ParsedUrl> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_lowercase();
    // (A file's whole path: `sqlite:///Users/me/app.db`.)
    if scheme == "sqlite" {
        return (!rest.is_empty()).then(|| ParsedUrl {
            engine: Engine::Sqlite,
            database: Some(rest.to_string()),
            ..Default::default()
        });
    }
    let engine = match scheme.as_str() {
        "postgres" | "postgresql" => Engine::Postgres,
        "mysql" => Engine::MySql,
        "mariadb" => Engine::MariaDb,
        "redis" | "rediss" => Engine::Redis,
        "mongodb" | "mongodb+srv" => Engine::MongoDb,
        _ => return None,
    };
    let mut out = ParsedUrl {
        engine,
        ..Default::default()
    };
    let decode = |s: &str| {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && let Some(Ok(v)) = s.get(i + 1..i + 3).map(|h| u8::from_str_radix(h, 16))
            {
                out.push(v);
                i += 3;
                continue;
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (auth, hostpath) = match rest.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, rest),
    };
    if let Some(a) = auth {
        let (u, p) = a.split_once(':').map_or((a, None), |(u, p)| (u, Some(p)));
        out.user = Some(decode(u)).filter(|u| !u.is_empty());
        out.password = p.map(decode);
    }
    let (hostport, db) = hostpath
        .split_once('/')
        .map_or((hostpath, None), |(h, d)| (h, Some(d)));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
            (h, p.parse().ok())
        }
        _ => (hostport, None),
    };
    out.host = Some(host.trim_matches(['[', ']']).to_string()).filter(|h| !h.is_empty());
    out.port = port;
    out.database = db.map(decode).filter(|d| !d.is_empty());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{Dialect, Engine};

    #[test]
    fn quoting_and_params() {
        assert_eq!(Dialect::Postgres.quote("a\"b"), "\"a\"\"b\"");
        assert_eq!(Dialect::MySql.quote("a`b"), "`a``b`");
        assert_eq!(
            Dialect::Postgres.param(2, Some("integer")),
            "CAST($2 AS integer)"
        );
        assert_eq!(Dialect::MySql.param(2, Some("int")), "?");
        assert_eq!(
            Dialect::MySql.concat(&["'%'", "?", "'%'"]),
            "CONCAT('%', ?, '%')"
        );
        assert_eq!(Dialect::MySql.literal("a\\'b"), "'a\\\\''b'");
    }

    #[test]
    fn parses_connection_urls() {
        let u = super::parse_url("mysql://root:p%40ss@db.local:3307/shop?ssl=true").unwrap(); // gitleaks:allow (test fixture)
        assert_eq!(u.engine, Engine::MySql);
        assert_eq!(u.host.as_deref(), Some("db.local"));
        assert_eq!(u.port, Some(3307));
        assert_eq!(u.user.as_deref(), Some("root"));
        assert_eq!(u.password.as_deref(), Some("p@ss"));
        assert_eq!(u.database.as_deref(), Some("shop"));
        let file = super::parse_url("sqlite:///tmp/my a.db").unwrap();
        assert_eq!(file.engine, Engine::Sqlite);
        assert_eq!(file.database.as_deref(), Some("/tmp/my a.db"));
        assert!(super::parse_url("nope").is_none());
        assert_eq!(super::parse_url("redis://localhost").unwrap().port, None);
        assert_eq!(
            super::parse_url("mongodb+srv://u@cluster0.example.net/app")
                .unwrap()
                .engine,
            Engine::MongoDb
        );
    }

    #[test]
    fn every_engine_has_metadata() {
        for e in Engine::ALL {
            assert!(!e.label().is_empty());
            assert_eq!(e.abbr().len(), 2);
        }
        assert_eq!(Engine::ALL.len(), 10);
    }
}

/// An engine's own names for tables, rows and queries (see [`Engine::words`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words {
    pub table: &'static str,
    pub tables: &'static str,
    pub table_cap: &'static str,
    pub tables_cap: &'static str,
    pub row: &'static str,
    pub rows: &'static str,
    pub row_cap: &'static str,
    /// Prefix of a new query tab's name.
    pub query_tab: &'static str,
    /// Placeholder of an empty query editor.
    pub query_hint: &'static str,
}

impl Words {
    pub const SQL: Words = Words {
        table: "table",
        tables: "tables",
        table_cap: "Table",
        tables_cap: "Tables",
        row: "row",
        rows: "rows",
        row_cap: "Row",
        query_tab: "SQL",
        query_hint: "Write SQL…",
    };
}
