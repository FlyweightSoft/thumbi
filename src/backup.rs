//! Backup / Restore windows: pick a connection and a database, the client
//! tools' version, options as chips, then Start.
//!
//! PostgreSQL: `pg_dump` writes the backup (optionally gzipped);
//! `pg_restore` (archives) or `psql` (plain SQL) loads one. The password
//! travels in `PGPASSWORD`.
//!
//! MySQL / MariaDB: `mysqldump` (`mariadb-dump`) writes a plain SQL backup
//! (optionally gzipped); `mysql` (`mariadb`) loads one. The password goes in
//! a private option file (`--defaults-extra-file`), removed after the run.
//!
//! SSH profiles go through their tunnel; the password is never on the
//! command line.

use crate::theme::TextCaption as _;
use crate::ui::ButtonPresets as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::theme::ActiveTheme as _;
use gpui_kit::component::{Disableable as _, Icon, Root, Sizable as _, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::db::{self, SavedConnection, SslMode};
use crate::engine::Engine;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Backup,
    Restore,
}

/// Which client tools: the server family a toolset (or a server) is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    Postgres,
    MySql,
    MariaDb,
}

impl Flavor {
    /// The tools that back up `engine`'s servers; `None`: no backup.
    pub fn of(engine: Engine) -> Option<Flavor> {
        match engine {
            Engine::Postgres => Some(Flavor::Postgres),
            Engine::MySql => Some(Flavor::MySql),
            Engine::MariaDb => Some(Flavor::MariaDb),
            Engine::Redis
            | Engine::MongoDb
            | Engine::Firestore
            | Engine::Ssh
            | Engine::Kube
            | Engine::S3
            | Engine::Sqlite => None,
        }
    }

    /// MySQL and MariaDB tools work with either server; Postgres tools only
    /// with Postgres.
    pub fn compatible(self, other: Flavor) -> bool {
        (self == Flavor::Postgres) == (other == Flavor::Postgres)
    }

    fn name(self) -> &'static str {
        match self {
            Flavor::Postgres => "PostgreSQL",
            Flavor::MySql => "MySQL",
            Flavor::MariaDb => "MariaDB",
        }
    }

    /// The notice when no toolset for this flavor is installed.
    fn missing_tools(self) -> String {
        match self {
            Flavor::Postgres => "PostgreSQL client tools (pg_dump, psql) not found. \
                                 Install them or set THUMBI_PG_BIN."
                .into(),
            Flavor::MySql | Flavor::MariaDb => {
                "MySQL client tools (mysqldump, mysql) not found. Install them \
                 (Homebrew: brew install mysql-client) or set THUMBI_MYSQL_BIN."
                    .into()
            }
        }
    }
}

pub const BACKUP_OPTIONS: [&str; 6] = [
    "--data-only",
    "--clean",
    "--create",
    "--no-owner",
    "--schema-only",
    "--format=custom",
];
pub const RESTORE_OPTIONS: [&str; 7] = [
    "--data-only",
    "--clean",
    "--create",
    "--exit-on-error",
    "--no-owner",
    "--schema-only",
    "--single-transaction",
];
pub const MYSQL_BACKUP_OPTIONS: [&str; 12] = [
    "--single-transaction",
    "--routines",
    "--events",
    "--skip-triggers",
    "--no-tablespaces",
    "--no-data",
    "--no-create-info",
    "--databases",
    "--add-drop-database",
    "--complete-insert",
    "--skip-extended-insert",
    "--hex-blob",
];
pub const MYSQL_RESTORE_OPTIONS: [&str; 2] = ["--force", "--binary-mode"];

/// The options the window offers for `mode` with `flavor`'s tools.
fn option_list(mode: Mode, flavor: Flavor) -> &'static [&'static str] {
    match (mode, flavor) {
        (Mode::Backup, Flavor::Postgres) => &BACKUP_OPTIONS,
        (Mode::Restore, Flavor::Postgres) => &RESTORE_OPTIONS,
        (Mode::Backup, _) => &MYSQL_BACKUP_OPTIONS,
        (Mode::Restore, _) => &MYSQL_RESTORE_OPTIONS,
    }
}

/// The options picked when a connection of `flavor` is chosen. MySQL:
/// a consistent InnoDB snapshot without locking, stored routines, and no
/// tablespaces (dumping those needs the PROCESS privilege on MySQL 8).
fn default_options(mode: Mode, flavor: Flavor) -> Vec<String> {
    let picked: &[&str] = match (mode, flavor) {
        (Mode::Backup, Flavor::Postgres) => &["--format=custom"],
        (Mode::Restore, Flavor::Postgres) => &["--single-transaction"],
        (Mode::Backup, _) => &["--single-transaction", "--routines", "--no-tablespaces"],
        (Mode::Restore, _) => &[],
    };
    picked.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------------------
// client tools
// ---------------------------------------------------------------------------

/// Folders that may hold the PostgreSQL client tools: the copy bundled in
/// Workspace.app first (`Contents/Resources/pgtools/bin`, relocatable, no
/// Homebrew needed), then `$THUMBI_PG_BIN`, PATH and the usual install places
/// (GUI apps don't get the shell's PATH).
fn pg_tool_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(contents) = exe.parent().and_then(|p| p.parent())
    {
        dirs.push(contents.join("Resources/pgtools/bin"));
    }
    // Dev builds: the same bundle staged next to the binary.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.join("pgtools/bin"));
    }
    if let Some(d) = crate::env::var_os("PG_BIN") {
        dirs.push(PathBuf::from(d));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    for v in ["18", "17", "16", "15", "14", "13", "12"] {
        dirs.push(PathBuf::from(format!(
            "/opt/homebrew/opt/postgresql@{v}/bin"
        )));
        dirs.push(PathBuf::from(format!("/usr/local/opt/postgresql@{v}/bin")));
        dirs.push(PathBuf::from(format!(
            "/Applications/Postgres.app/Contents/Versions/{v}/bin"
        )));
    }
    // Windows: the EDB installer's `C:\Program Files\PostgreSQL\<v>\bin`.
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        for v in ["18", "17", "16", "15", "14", "13", "12"] {
            dirs.push(PathBuf::from(&pf).join("PostgreSQL").join(v).join("bin"));
        }
    }
    for d in [
        "/opt/homebrew/opt/libpq/bin",
        "/opt/homebrew/bin",
        "/usr/local/opt/libpq/bin",
        "/usr/local/bin",
        "/Applications/Postgres.app/Contents/Versions/latest/bin",
    ] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

/// Folders that may hold the MySQL / MariaDB client tools:
/// `$THUMBI_MYSQL_BIN`, PATH, every Homebrew `mysql*` / `mariadb*` keg
/// (keg-only ones like `mysql-client` aren't on PATH), the Oracle installer's
/// folder and, on Windows, `Program Files\MySQL\MySQL Server <v>` and
/// `Program Files\MariaDB <v>`.
fn mysql_tool_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = crate::env::var_os("MYSQL_BIN") {
        dirs.push(PathBuf::from(d));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    let subdirs = |parent: &Path, prefixes: &[&str]| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                prefixes.iter().any(|p| name.starts_with(p))
            })
            .map(|e| e.path().join("bin"))
            .collect();
        found.sort();
        found
    };
    for opt in ["/opt/homebrew/opt", "/usr/local/opt"] {
        dirs.extend(subdirs(Path::new(opt), &["mysql", "mariadb"]));
    }
    for d in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/local/mysql/bin",
        "/usr/bin",
    ] {
        dirs.push(PathBuf::from(d));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let pf = PathBuf::from(pf);
        dirs.extend(subdirs(&pf.join("MySQL"), &["mysql server"]));
        dirs.extend(subdirs(&pf, &["mariadb"]));
    }
    dirs
}

/// One installed set of client tools.
#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    pub flavor: Flavor,
    /// `PostgreSQL 17.4`, `MySQL 8.4.3`, `MariaDB 11.4.2`
    pub label: String,
    pub major: u32,
    pub dir: PathBuf,
    /// The dump program in `dir` (`pg_dump`, `mysqldump`, `mariadb-dump`).
    pub dump: &'static str,
    /// The SQL client in `dir` (`psql`, `mysql`, `mariadb`).
    pub client: &'static str,
}

/// `pg_dump (PostgreSQL) 17.4 (Homebrew)` → (`PostgreSQL 17.4`, 17).
pub fn parse_version(out: &str) -> Option<(String, u32)> {
    let v = out
        .split_whitespace()
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let major = v.split('.').next()?.parse().ok()?;
    Some((format!("PostgreSQL {v}"), major))
}

/// `mysqldump  Ver 8.4.3 for macos15.1 on arm64 (Homebrew)` → MySQL 8.4.3;
/// `mysqldump  Ver 10.19 Distrib 10.11.6-MariaDB, for osx10.19 (arm64)` and
/// `mariadb-dump from 11.4.2-MariaDB, client 10.19 …` → MariaDB.
pub fn parse_mysql_version(out: &str) -> Option<(Flavor, String, u32)> {
    let flavor = if out.contains("MariaDB") {
        Flavor::MariaDb
    } else {
        Flavor::MySql
    };
    let rest = ["Distrib ", " from ", "Ver "]
        .iter()
        .find_map(|k| out.split_once(k).map(|(_, r)| r.trim_start()))?;
    let v: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let v = v.trim_end_matches('.');
    let major = v.split('.').next()?.parse().ok()?;
    Some((flavor, format!("{} {v}", flavor.name()), major))
}

/// `SELECT VERSION()`: `8.0.36` → MySQL 8; `11.4.2-MariaDB-ubu2404` (or with
/// the old `5.5.5-` prefix) → MariaDB 11.
pub fn parse_server_version(v: &str) -> (Flavor, Option<u32>) {
    let flavor = if v.contains("MariaDB") {
        Flavor::MariaDb
    } else {
        Flavor::MySql
    };
    let v = v.trim();
    let v = v.strip_prefix("5.5.5-").unwrap_or(v);
    (flavor, v.split('.').next().and_then(|m| m.parse().ok()))
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// `<tool> --version`'s output, if `dir` has the tool.
fn version_output(dir: &Path, tool: &str) -> Option<String> {
    let path = exe(dir, tool);
    if !path.is_file() {
        return None;
    }
    let o = Command::new(&path).arg("--version").output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Every distinct toolset found (Postgres first), newest first.
pub fn installed_tools() -> Vec<Tools> {
    let mut out: Vec<Tools> = Vec::new();
    let mut add = |t: Tools| {
        if !out.iter().any(|o| o.label == t.label) {
            out.push(t);
        }
    };
    for dir in pg_tool_dirs() {
        if let Some(text) = version_output(&dir, "pg_dump")
            && let Some((label, major)) = parse_version(&text)
        {
            add(Tools {
                flavor: Flavor::Postgres,
                label,
                major,
                dir,
                dump: "pg_dump",
                client: "psql",
            });
        }
    }
    for dir in mysql_tool_dirs() {
        // MariaDB's own names first: its `mysqldump` / `mysql` are
        // deprecated aliases that warn on every run.
        let Some((dump, client)) = [("mariadb-dump", "mariadb"), ("mysqldump", "mysql")]
            .into_iter()
            .find(|(d, c)| exe(&dir, d).is_file() && exe(&dir, c).is_file())
        else {
            continue;
        };
        if let Some(text) = version_output(&dir, dump)
            && let Some((flavor, label, major)) = parse_mysql_version(&text)
        {
            add(Tools {
                flavor,
                label,
                major,
                dir,
                dump,
                client,
            });
        }
    }
    out.sort_by_key(|t| (t.flavor != Flavor::Postgres, std::cmp::Reverse(t.major)));
    out
}

/// The toolset for a `flavor` server: same flavor and major if installed,
/// else the oldest newer one of that flavor (a newer dump tool reads older
/// servers), else that flavor's newest, else any compatible one (MySQL
/// tools for MariaDB and the other way round).
pub fn pick_tools(tools: &[Tools], flavor: Flavor, server_major: Option<u32>) -> Option<usize> {
    let same = |t: &Tools| t.flavor == flavor;
    server_major
        .and_then(|m| {
            tools
                .iter()
                .position(|t| same(t) && t.major == m)
                .or_else(|| tools.iter().rposition(|t| same(t) && t.major >= m))
        })
        .or_else(|| tools.iter().position(same))
        .or_else(|| tools.iter().position(|t| t.flavor.compatible(flavor)))
}

/// Where a connection is reachable + how to log in.
#[derive(Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub ssl: SslMode,
}

/// A finished tool run: stderr is the log (and the error when it failed).
fn tool_result(tool: &str, out: std::process::Output) -> Result<String, String> {
    let log = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        Ok(log)
    } else if log.trim().is_empty() {
        Err(format!("{tool} exited with {}", out.status))
    } else {
        Err(log)
    }
}

fn run_tool(
    dir: &Path,
    tool: &str,
    ep: &Endpoint,
    db: &str,
    args: &[String],
) -> Result<String, String> {
    let path = exe(dir, tool);
    if !path.is_file() {
        return Err(format!("{tool} not found in {}", dir.display()));
    }
    let out = Command::new(&path)
        .arg("-h")
        .arg(&ep.host)
        .arg("-p")
        .arg(ep.port.to_string())
        .arg("-U")
        .arg(&ep.user)
        .arg("-d")
        .arg(db)
        .args(args)
        .env("PGPASSWORD", &ep.password)
        .env(
            "PGSSLMODE",
            match ep.ssl {
                SslMode::Disable => "disable",
                SslMode::Prefer => "prefer",
                SslMode::Require => "require",
            },
        )
        .output()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    tool_result(tool, out)
}

// ---------------------------------------------------------------------------
// MySQL / MariaDB tools
// ---------------------------------------------------------------------------

/// An option-file value: double-quoted, with the escapes MySQL and MariaDB
/// read back (`\\`, `\"`, `\n`, `\r`, `\t`), so any password survives.
fn option_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A `[client]` option file holding the password, readable only by this
/// user and removed when dropped. `--defaults-extra-file` keeps the password
/// off the command line and out of the environment (`MYSQL_PWD` is
/// deprecated).
struct OptionFile(PathBuf);

impl OptionFile {
    fn new(password: &str) -> Result<Self, String> {
        use std::io::Write as _;
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "thumbi-mysql-{}-{}-{nanos}.cnf",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut f = opts.open(&path).map_err(err)?;
        // Created: from here on it's removed on drop, even if writing fails.
        let file = OptionFile(path.clone());
        writeln!(f, "[client]\npassword={}", option_value(password)).map_err(err)?;
        Ok(file)
    }
}

impl Drop for OptionFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The connection flags (after the option file): TCP even for `localhost`
/// (the client would pick a Unix socket and ignore the port, which breaks
/// SSH tunnels), utf8mb4, and the SSL mode in the tools' own flags.
fn mysql_connect_args(tools: &Tools, ep: &Endpoint) -> Vec<String> {
    let mut a = vec![
        "--protocol=TCP".to_string(),
        format!("--host={}", ep.host),
        format!("--port={}", ep.port),
        "--default-character-set=utf8mb4".to_string(),
    ];
    if !ep.user.is_empty() {
        a.push(format!("--user={}", ep.user));
    }
    let ssl: &[&str] = match (tools.flavor, ep.ssl) {
        // MariaDB clients have no --ssl-mode, and 11.4+ verify the server
        // certificate by default, which the app's own connection doesn't.
        (Flavor::MariaDb, SslMode::Disable) => &["--skip-ssl"],
        (Flavor::MariaDb, SslMode::Prefer) => &["--skip-ssl-verify-server-cert"],
        (Flavor::MariaDb, SslMode::Require) => &["--ssl", "--skip-ssl-verify-server-cert"],
        (_, SslMode::Disable) => &["--ssl-mode=DISABLED"],
        (_, SslMode::Prefer) => &["--ssl-mode=PREFERRED"],
        (_, SslMode::Require) => &["--ssl-mode=REQUIRED"],
    };
    a.extend(ssl.iter().map(|s| s.to_string()));
    // caching_sha2_password without SSL needs the server's RSA key.
    if tools.flavor == Flavor::MySql && tools.major >= 8 {
        a.push("--get-server-public-key".into());
    }
    a
}

/// `program` (one of `tools`' programs) set up to log in to `ep`. The
/// option file comes back too: keep it alive until the program exits.
fn mysql_command(
    tools: &Tools,
    program: &str,
    ep: &Endpoint,
) -> Result<(Command, Option<OptionFile>), String> {
    let path = exe(&tools.dir, program);
    if !path.is_file() {
        return Err(format!("{program} not found in {}", tools.dir.display()));
    }
    // An empty password means none (MySQL rejects "using password: YES").
    let pw = if ep.password.is_empty() {
        None
    } else {
        Some(OptionFile::new(&ep.password)?)
    };
    let mut cmd = Command::new(&path);
    if let Some(f) = &pw {
        // Must be the first argument.
        cmd.arg(format!("--defaults-extra-file={}", f.0.display()));
    }
    cmd.args(mysql_connect_args(tools, ep));
    Ok((cmd, pw))
}

/// Run a MySQL / MariaDB program, its stdin read from `stdin`.
fn run_mysql(
    tools: &Tools,
    program: &str,
    ep: &Endpoint,
    args: &[String],
    stdin: Option<&Path>,
) -> Result<String, String> {
    let (mut cmd, _password_file) = mysql_command(tools, program, ep)?;
    cmd.args(args);
    if let Some(input) = stdin {
        let f = std::fs::File::open(input).map_err(|e| format!("{}: {e}", input.display()))?;
        cmd.stdin(f);
    }
    let out = cmd.output().map_err(|e| format!("{program}: {e}"))?;
    tool_result(program, out)
}

/// mysqldump's arguments after the connection flags: the picked options,
/// what this tools / server pair needs, the output file and the database.
fn mysql_dump_args(
    tools: &Tools,
    server: Option<(Flavor, Option<u32>)>,
    options: &[String],
    file: &Path,
    database: &str,
) -> Vec<String> {
    let mut a: Vec<String> = options.to_vec();
    if tools.flavor == Flavor::MySql {
        // `SET @@GLOBAL.GTID_PURGED` lines need SUPER to restore and fail on
        // a server with GTIDs of its own.
        a.push("--set-gtid-purged=OFF".into());
        // MySQL 8's mysqldump reads column statistics that only MySQL 8+
        // servers have (MariaDB and MySQL 5.7 fail without this).
        let mysql8_server = matches!(server, Some((Flavor::MySql, Some(m))) if m >= 8);
        if tools.major >= 8 && !mysql8_server {
            a.push("--column-statistics=0".into());
        }
    }
    a.push(format!("--result-file={}", file.display()));
    a.push(database.to_string());
    a
}

/// The mysql client's arguments for a restore: the picked options it knows,
/// then the database.
fn mysql_restore_args(options: &[String], database: &str) -> Vec<String> {
    options
        .iter()
        .filter(|o| MYSQL_RESTORE_OPTIONS.contains(&o.as_str()))
        .cloned()
        .chain(std::iter::once(database.to_string()))
        .collect()
}

/// Import ▸ From SQL Dump: run a plain SQL file. Postgres: psql (so the
/// `COPY … FROM stdin` blocks of a dump work), in one transaction, stopping
/// at the first error. MySQL / MariaDB: the mysql client (so `DELIMITER`
/// blocks work), stopping at the first error.
pub fn run_sql_file(
    engine: Engine,
    ep: &Endpoint,
    db: &str,
    file: &Path,
) -> Result<String, String> {
    let flavor =
        Flavor::of(engine).ok_or_else(|| format!("{} has no SQL dump import.", engine.label()))?;
    let tools = installed_tools();
    let t = pick_tools(&tools, flavor, None)
        .and_then(|i| tools.get(i))
        .ok_or_else(|| flavor.missing_tools())?;
    if t.flavor != Flavor::Postgres {
        return run_mysql(t, t.client, ep, &[db.to_string()], Some(file));
    }
    let args: Vec<String> = [
        "-X",
        "-q",
        "-v",
        "ON_ERROR_STOP=1",
        "--single-transaction",
        "-f",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(std::iter::once(file.display().to_string()))
    .collect();
    run_tool(&t.dir, "psql", ep, db, &args)
}

/// Backup file: `template` with `{connection}` / `{database}` / `{date}` /
/// `{time}` filled in, `.dump` for the custom format else `.sql`, `+.gz`.
pub fn backup_file_name(
    template: &str,
    conn: &str,
    database: &str,
    options: &[String],
    gzip: bool,
) -> String {
    let now = chrono::Local::now();
    let mut name = template
        .replace("{connection}", conn)
        .replace("{database}", database)
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H-%M-%S").to_string());
    if name.trim().is_empty() {
        name = database.to_string();
    }
    let custom = options.iter().any(|o| o == "--format=custom");
    name.push_str(if custom { ".dump" } else { ".sql" });
    if gzip {
        name.push_str(".gz");
    }
    name.replace('/', "-")
}

/// `gzip -f`: `path` → `path.gz`, the original removed.
fn gzip_file(path: &Path) -> Result<PathBuf, String> {
    let gz = PathBuf::from(format!("{}.gz", path.display()));
    let run = || -> std::io::Result<()> {
        let mut input = std::fs::File::open(path)?;
        let out = std::fs::File::create(&gz)?;
        let mut enc = flate2::write::GzEncoder::new(out, flate2::Compression::default());
        std::io::copy(&mut input, &mut enc)?;
        enc.finish()?;
        std::fs::remove_file(path)
    };
    run().map_err(|e| format!("gzip: {e}"))?;
    Ok(gz)
}

/// A `.gz` backup unpacked to a temp file, for restoring.
fn gunzip_to_temp(path: &Path) -> Result<PathBuf, String> {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "restore".into());
    // (One of its own: two windows may restore files of the same name.)
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out_path = std::env::temp_dir().join(format!("thumbi-{}-{n}-{stem}", std::process::id()));
    let run = || -> std::io::Result<()> {
        let mut dec = flate2::read::MultiGzDecoder::new(std::fs::File::open(path)?);
        let mut out = std::fs::File::create(&out_path)?;
        std::io::copy(&mut dec, &mut out).map(|_| ())
    };
    run().map_err(|e| format!("gzip: {e}"))?;
    Ok(out_path)
}

/// Plain SQL goes to psql, custom / tar archives to pg_restore.
fn is_plain_sql(path: &Path) -> bool {
    let Ok(head) = std::fs::read(path).map(|b| b.into_iter().take(512).collect::<Vec<u8>>()) else {
        return true;
    };
    let archive = head.starts_with(b"PGDMP") || head.windows(5).any(|w| w == b"ustar");
    !archive
}

/// psql understands only some of the restore options; the rest are dropped.
fn psql_args(options: &[String], file: &Path) -> Vec<String> {
    let mut a = vec!["-f".to_string(), file.display().to_string()];
    for o in options {
        match o.as_str() {
            "--single-transaction" => a.push(o.clone()),
            "--exit-on-error" => {
                a.push("-v".into());
                a.push("ON_ERROR_STOP=1".into());
            }
            _ => {}
        }
    }
    a
}

// ---------------------------------------------------------------------------
// window
// ---------------------------------------------------------------------------

/// The window among an app's ([`crate::windows::job`]).
const JOB: &str = "backup";

/// A file's size in the units Finder uses (1 MB = 1000 KB).
fn size_label(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// A folder as Finder's path bar would say it: `~/Downloads`.
fn folder_label(dir: &Path) -> String {
    match dirs::home_dir().and_then(|home| dir.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

/// What the confirmation says under its title before a restore runs.
fn restore_question(file: &Path, options: &[String]) -> String {
    let mut text = format!(
        "The backup “{}” will be run against this database. Tables in the backup replace tables of the same name. This cannot be undone.\n\n{}",
        file.file_name().unwrap_or_default().to_string_lossy(),
        file.display()
    );
    if !options.is_empty() {
        text.push_str(&format!("\nOptions: {}", options.join(" ")));
    }
    text
}

pub struct BackupWindow {
    focus: FocusHandle,
    mode: Mode,
    conns: Vec<SavedConnection>,
    conn_search: Entity<InputState>,
    db_search: Entity<InputState>,
    file_name: Entity<InputState>,
    selected: Option<usize>,
    databases: Vec<String>,
    selected_db: Option<String>,
    loading: bool,
    /// Open connection to the picked profile (keeps its SSH tunnel alive).
    connected: Option<db::Connected>,
    endpoint: Option<Endpoint>,
    /// The picked connection's tools family (its engine's).
    flavor: Option<Flavor>,
    /// What the server says it is (a MariaDB saved as MySQL is MariaDB)
    /// and its major version, once connected.
    server: Option<(Flavor, Option<u32>)>,
    /// Every toolset installed; the version menu shows those for `flavor`.
    tools: Vec<Tools>,
    tool_ix: Option<usize>,
    options: Vec<String>,
    gzip: bool,
    busy: bool,
    /// A save / open panel or a confirmation is up: Return must answer
    /// it, not start another run from the window's own Return binding.
    modal: bool,
    notice: Option<(bool, String)>,
    /// The last backup's file, for "Show in Finder" (see ExportWindow).
    saved: Option<PathBuf>,
    /// The backup file to restore, chosen in the window before starting.
    restore_file: Option<PathBuf>,
    /// Passwords typed this session, by connection name — the workspace's
    /// own and any entered below. In memory only.
    passwords: std::collections::HashMap<String, String>,
    /// The picked connection needs a password (none stored, or refused).
    needs_password: bool,
    password: Entity<InputState>,
    /// Keep an entered password in the credential store (off by default).
    store_password: bool,
    _subs: Vec<Subscription>,
}

/// The folder the last backup went to (the save panel opens there next).
static LAST_BACKUP_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

impl BackupWindow {
    /// `preselect`: open with this connection (and database) picked.
    /// `session`: the password the workspace connected with, for the
    /// preselected connection (it may not be in the credential store).
    pub fn open(
        app: EntityId,
        mode: Mode,
        preselect: Option<(String, String)>,
        session: Option<String>,
        cx: &mut App,
    ) {
        // (Each main window has one of its own.)
        crate::windows::close_job(JOB, app, cx);
        let bounds = Bounds::centered(None, size(px(760.), px(500.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(660.), px(380.))),
                focus: !crate::background(),
                kind: crate::theme::secondary_window_kind(),
                ..TitleBar::window_options()
            },
            move |window, cx| {
                let view = cx.new(|cx| Self::new(mode, preselect, session, window, cx));
                view.read(cx).focus.clone().focus(window, cx);
                cx.new(|cx| Root::new(view, window, cx))
            },
        );
        match result {
            Ok(h) => crate::windows::set_job(JOB, app, h.into(), cx),
            Err(e) => log::warn!("backup window failed to open: {e}"),
        }
    }

    fn new(
        mode: Mode,
        preselect: Option<(String, String)>,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = |p: &str, window: &mut Window, cx: &mut Context<Self>| {
            let p = p.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(p))
        };
        let conn_search = search("Search for connection…", window, cx);
        let db_search = search("Search for database…", window, cx);
        let file_name = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value("{database}_{date}".to_string(), window, cx);
            st
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Password")
        });
        let mut subs: Vec<Subscription> = [&conn_search, &db_search, &file_name]
            .into_iter()
            .map(|s| {
                cx.subscribe(s, |_, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                })
            })
            .collect();
        subs.push(cx.subscribe(&password, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.submit_password(cx);
            }
        }));
        // Typed passwords, by connection id.
        let mut passwords = std::collections::HashMap::new();
        if let (Some((id, _)), Some(pw)) = (&preselect, session) {
            passwords.insert(id.clone(), pw);
        }
        let tools = installed_tools();
        let mut this = BackupWindow {
            focus: cx.focus_handle(),
            mode,
            // Engines with dump / restore tools (Postgres, MySQL, MariaDB).
            conns: db::load_connections()
                .into_iter()
                .filter(|c| c.engine.caps().backup)
                .collect(),
            conn_search,
            db_search,
            file_name,
            selected: None,
            databases: Vec::new(),
            selected_db: None,
            loading: false,
            connected: None,
            endpoint: None,
            flavor: None,
            server: None,
            tool_ix: None,
            tools,
            // Filled in for the first connection picked (they depend on its engine).
            options: Vec::new(),
            gzip: false,
            busy: false,
            modal: false,
            notice: None,
            saved: None,
            restore_file: None,
            passwords,
            needs_password: false,
            password,
            store_password: false,
            _subs: subs,
        };
        if let Some((id, database)) = preselect
            && let Some(ix) = this.conns.iter().position(|c| c.id == id)
        {
            this.pick_connection(ix, Some(database), cx);
        }
        this
    }

    /// Connect to the profile (Keychain password, SSH tunnel) and list its
    /// databases; the server's major version picks the matching tools.
    fn pick_connection(&mut self, ix: usize, database: Option<String>, cx: &mut Context<Self>) {
        let Some(conn) = self.conns.get(ix).cloned() else {
            return;
        };
        let Some(flavor) = Flavor::of(conn.engine) else {
            return;
        };
        // pg_dump flags mean nothing to mysqldump: switching families resets them.
        if !self.flavor.is_some_and(|f| f.compatible(flavor)) {
            self.options = default_options(self.mode, flavor);
        }
        self.flavor = Some(flavor);
        self.server = None;
        self.tool_ix = pick_tools(&self.tools, flavor, None);
        self.selected = Some(ix);
        self.databases.clear();
        self.selected_db = None;
        self.connected = None;
        self.endpoint = None;
        self.loading = true;
        self.notice = None;
        self.saved = None;
        self.needs_password = false;
        cx.notify();
        let typed = self.passwords.get(&conn.id).cloned();
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let stored = match typed {
                Some(pw) => Some(pw),
                None => {
                    cx.background_executor()
                        .spawn({
                            let id = conn.id.clone();
                            async move { db::load_password(&id).ok() }
                        })
                        .await
                }
            };
            let missing = stored.as_deref().is_none_or(str::is_empty);
            let password = stored.unwrap_or_default();
            let result = async {
                let connected = db::connect(conn.clone(), password.clone(), None).await?;
                let dbs = db::fetch_databases(&connected.pool).await?;
                let sql = if flavor == Flavor::Postgres {
                    "SHOW server_version_num"
                } else {
                    "SELECT VERSION() AS version"
                };
                let text = db::run_query_rows(&connected.pool, sql, 1)
                    .await
                    .ok()
                    .and_then(|r| r.into_iter().next())
                    .and_then(|v| v.as_object().and_then(|o| o.values().next().cloned()))
                    .and_then(|v| v.as_str().map(str::to_string));
                let server = match (flavor, text) {
                    (Flavor::Postgres, t) => (
                        Flavor::Postgres,
                        t.and_then(|s| s.parse::<u32>().ok()).map(|n| n / 10000),
                    ),
                    (_, Some(t)) => parse_server_version(&t),
                    (f, None) => (f, None),
                };
                Ok::<_, String>((connected, dbs, server))
            }
            .await;
            let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                this.loading = false;
                match result {
                    Ok((connected, dbs, server)) => {
                        this.endpoint = Some(Endpoint {
                            host: connected.host.clone(),
                            port: connected.port,
                            user: conn.user.clone(),
                            password,
                            ssl: conn.ssl,
                        });
                        this.connected = Some(connected);
                        this.selected_db = database
                            .filter(|d| dbs.contains(d))
                            .or_else(|| dbs.iter().find(|d| **d == conn.database).cloned());
                        this.databases = dbs;
                        this.server = Some(server);
                        this.tool_ix = pick_tools(&this.tools, server.0, server.1);
                    }
                    Err(e) => {
                        // No password to try, or it was refused: ask here.
                        if missing || e.to_lowercase().contains("password") {
                            this.needs_password = true;
                        }
                        this.notice = Some((false, e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The password typed for the picked connection: try it (and store it
    /// only when asked to).
    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.selected else { return };
        let Some(id) = self.conns.get(ix).map(|c| c.id.clone()) else {
            return;
        };
        let pw = self.password.read(cx).value().to_string();
        if pw.is_empty() {
            return;
        }
        if self.store_password
            && let Err(e) = db::save_password(&id, &pw)
        {
            self.notice = Some((false, format!("{} error: {e}", db::CREDENTIAL_STORE)));
        }
        self.passwords.insert(id, pw);
        let database = self.selected_db.clone();
        self.pick_connection(ix, database, cx);
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.modal {
            return;
        }
        let (Some(ix), Some(database), Some(ep)) = (
            self.selected,
            self.selected_db.clone(),
            self.endpoint.clone(),
        ) else {
            self.notice = Some((false, "Pick a connection and a database first.".into()));
            cx.notify();
            return;
        };
        let Some(tools) = self.tool_ix.and_then(|i| self.tools.get(i)).cloned() else {
            let flavor = self.flavor.unwrap_or(Flavor::Postgres);
            self.notice = Some((false, flavor.missing_tools()));
            cx.notify();
            return;
        };
        let conn = self.conns[ix].name.clone();
        let options = self.options.clone();
        let server = self.server;
        match self.mode {
            Mode::Backup => {
                let name = backup_file_name(
                    &self.file_name.read(cx).value(),
                    &conn,
                    &database,
                    &options,
                    self.gzip,
                );
                let gzip = self.gzip;
                let dir = LAST_BACKUP_DIR
                    .lock()
                    .ok()
                    .and_then(|d| d.clone())
                    .filter(|d| d.is_dir())
                    .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Downloads"));
                let rx = cx.prompt_for_new_path(&dir, Some(&name));
                self.modal = true;
                cx.spawn(async move |weak, cx: &mut AsyncApp| {
                    let picked = rx.await;
                    let _ = weak.update(cx, |this: &mut BackupWindow, _| this.modal = false);
                    let Ok(Ok(Some(path))) = picked else { return };
                    if let (Some(parent), Ok(mut last)) = (path.parent(), LAST_BACKUP_DIR.lock()) {
                        *last = Some(parent.to_path_buf());
                    }
                    let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                        this.busy = true;
                        this.saved = None;
                        this.notice = Some((true, format!("Backing up {database}…")));
                        cx.notify();
                    });
                    // The dump tool writes the plain file; gzip compresses it after.
                    let raw = if gzip {
                        PathBuf::from(path.to_string_lossy().trim_end_matches(".gz").to_string())
                    } else {
                        path.clone()
                    };
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let dumped = if tools.flavor == Flavor::Postgres {
                                let mut args = options.clone();
                                args.push("-f".into());
                                args.push(raw.display().to_string());
                                run_tool(&tools.dir, tools.dump, &ep, &database, &args)
                            } else {
                                let args =
                                    mysql_dump_args(&tools, server, &options, &raw, &database);
                                run_mysql(&tools, tools.dump, &ep, &args, None)
                            };
                            if let Err(e) = dumped {
                                // Don't leave a half-written backup behind.
                                let _ = std::fs::remove_file(&raw);
                                return Err(e);
                            }
                            if gzip { gzip_file(&raw) } else { Ok(raw) }
                        })
                        .await;
                    let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                        this.busy = false;
                        this.notice = Some(match result {
                            Ok(file) => {
                                let msg = format!("Backup saved to {}", file.display());
                                this.saved = Some(file);
                                (true, msg)
                            }
                            Err(e) => (false, e),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
            Mode::Restore => {
                let Some(picked) = self.restore_file.clone() else {
                    self.notice = Some((false, "Choose a backup file first.".into()));
                    cx.notify();
                    return;
                };
                if !picked.is_file() {
                    self.notice = Some((
                        false,
                        format!(
                            "{} is no longer there. Choose the file again.",
                            picked.display()
                        ),
                    ));
                    self.restore_file = None;
                    cx.notify();
                    return;
                }
                let handle = window.window_handle();
                self.modal = true;
                cx.spawn(async move |weak, cx: &mut AsyncApp| {
                    let file = Some(picked);
                    let confirmed = match &file {
                        Some(file) => match handle.update(cx, |_, window, cx| {
                            window.prompt(
                                PromptLevel::Warning,
                                &format!("Restore into “{database}” on {conn}?"),
                                Some(&restore_question(file, &options)),
                                &["Restore", "Cancel"],
                                cx,
                            )
                        }) {
                            Ok(answer) => answer.await == Ok(0),
                            Err(_) => false,
                        },
                        None => false,
                    };
                    let _ = weak.update(cx, |this: &mut BackupWindow, _| this.modal = false);
                    let (true, Some(file)) = (confirmed, file) else {
                        return;
                    };
                    let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                        this.busy = true;
                        this.saved = None;
                        this.notice = Some((true, format!("Restoring into {database}…")));
                        cx.notify();
                    });
                    let db2 = database.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let gz = file.extension().is_some_and(|e| e == "gz");
                            let input = if gz {
                                gunzip_to_temp(&file)?
                            } else {
                                file.clone()
                            };
                            let r = if tools.flavor != Flavor::Postgres {
                                if is_plain_sql(&input) {
                                    run_mysql(
                                        &tools,
                                        tools.client,
                                        &ep,
                                        &mysql_restore_args(&options, &db2),
                                        Some(&input),
                                    )
                                } else {
                                    Err("This is a pg_dump archive or a tar file, not a SQL \
                                         dump: MySQL can't restore it."
                                        .into())
                                }
                            } else if is_plain_sql(&input) {
                                run_tool(
                                    &tools.dir,
                                    "psql",
                                    &ep,
                                    &db2,
                                    &psql_args(&options, &input),
                                )
                            } else {
                                let mut a = options.clone();
                                a.push(input.display().to_string());
                                run_tool(&tools.dir, "pg_restore", &ep, &db2, &a)
                            };
                            if gz {
                                let _ = std::fs::remove_file(&input);
                            }
                            r
                        })
                        .await;
                    let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                        this.busy = false;
                        this.notice = Some(match result {
                            Ok(_) => (true, format!("Restored into {database}")),
                            Err(e) => (false, e),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Restore ▸ "New database": create one on the picked server, select it.
    /// Ask for the backup file to restore; it is shown in the window, so
    /// the file and the database are both in view before anything runs.
    fn choose_restore_file(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.modal {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        self.modal = true;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let file = match rx.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                this.modal = false;
                if let Some(file) = file {
                    this.restore_file = Some(file);
                    this.notice = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn new_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pool) = self.connected.as_ref().map(|c| c.pool.clone()) else {
            return;
        };
        let Some(engine) = self
            .selected
            .and_then(|i| self.conns.get(i))
            .map(|c| c.engine)
        else {
            return;
        };
        if self.modal {
            return;
        }
        // The name typed in the database search, else restored, restored_2…
        let typed = self.db_search.read(cx).value().trim().to_string();
        let mut name = if typed.is_empty() || self.databases.contains(&typed) {
            "restored".to_string()
        } else {
            typed
        };
        let mut n = 2;
        while self.databases.contains(&name) {
            name = format!("restored_{n}");
            n += 1;
        }
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("Create database “{name}”?"),
            Some("To use another name, type it in the database search first."),
            &["Create", "Cancel"],
            cx,
        );
        self.modal = true;
        cx.spawn(async move |weak, cx: &mut AsyncApp| {
            let answer = answer.await;
            let _ = weak.update(cx, |this: &mut BackupWindow, _| this.modal = false);
            if answer != Ok(0) {
                return;
            }
            // This connection's quoting, not the workspace's (`db::quote_ident`).
            let sql = format!("CREATE DATABASE {}", engine.dialect().quote(&name));
            let result = db::run_exec(&pool, &sql).await;
            let _ = weak.update(cx, |this: &mut BackupWindow, cx| {
                match result {
                    Ok(_) => {
                        this.databases.push(name.clone());
                        this.databases.sort();
                        this.selected_db = Some(name);
                    }
                    Err(e) => this.notice = Some((false, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn connection_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let sel_bg = crate::theme::selection(t);
        let q = self.conn_search.read(cx).value().to_lowercase();
        let mut folders: Vec<Option<String>> = Vec::new();
        for c in &self.conns {
            if !folders.contains(&c.folder) {
                folders.push(c.folder.clone());
            }
        }
        folders.sort_by_key(|f| f.is_none());
        let mut list = div().flex().flex_col().gap_0p5().p_1();
        for folder in folders {
            let members: Vec<usize> = (0..self.conns.len())
                .filter(|&i| {
                    let c = &self.conns[i];
                    c.folder == folder
                        && (q.is_empty()
                            || c.name.to_lowercase().contains(&q)
                            || c.database.to_lowercase().contains(&q))
                })
                .collect();
            if members.is_empty() {
                continue;
            }
            if let Some(f) = &folder {
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .pt_1()
                        .h(px(24.))
                        .text_caption()
                        .text_color(muted)
                        .child(Icon::new(IconName::Folder).size(px(12.)))
                        .child(f.clone()),
                );
            }
            for ix in members {
                let c = &self.conns[ix];
                let active = self.selected == Some(ix);
                let tint = c.status_rgb().map_or(muted, |x| rgb(x).into());
                list = list.child(
                    div()
                        .id(("bk-conn", ix))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(26.))
                        .rounded(crate::theme::RADIUS_SM)
                        .when(folder.is_some(), |this| this.pl(px(22.)))
                        .when(active, |this| this.bg(sel_bg))
                        .when(!active, |this| {
                            this.hover(|this| this.bg(muted.opacity(0.08)))
                        })
                        .child(Icon::new(IconName::Database).size(px(12.)).text_color(tint))
                        .child(
                            div()
                                .flex_none()
                                .text_sm()
                                .text_color(fg)
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_caption()
                                .text_color(muted.opacity(0.6))
                                .child(format!("{} · {}", c.endpoint(), c.database)),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.pick_connection(ix, None, cx)),
                        ),
                );
            }
        }
        list.into_any_element()
    }

    fn database_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted) = (t.foreground, t.muted_foreground);
        let sel_bg = crate::theme::selection(t);
        if self.loading {
            return div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child("Connecting…")
                .into_any_element();
        }
        // Nothing picked yet: say what fills this pane.
        if self.selected.is_none() {
            return div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child("Pick a connection to see its databases.")
                .into_any_element();
        }
        if self.needs_password {
            let name = self
                .selected
                .and_then(|ix| self.conns.get(ix))
                .map(|c| c.name.clone())
                .unwrap_or_default();
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(fg)
                        .child(format!("Password for “{name}”")),
                )
                .child(Input::new(&self.password))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Checkbox::new("bk-store-pw")
                                .label(format!("Store in {}", db::CREDENTIAL_STORE))
                                .checked(self.store_password)
                                .on_click(cx.listener(|this, v: &bool, _, cx| {
                                    this.store_password = *v;
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("bk-pw-connect")
                                .label("Connect")
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.submit_password(cx))),
                        ),
                )
                .into_any_element();
        }
        let q = self.db_search.read(cx).value().to_lowercase();
        let mut list = div().flex().flex_col().gap_0p5().p_1();
        for d in self
            .databases
            .iter()
            .filter(|d| q.is_empty() || d.to_lowercase().contains(&q))
        {
            let active = self.selected_db.as_deref() == Some(d.as_str());
            let name = d.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("bk-db-{d}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(26.))
                    .rounded(crate::theme::RADIUS_SM)
                    .when(active, |this| this.bg(sel_bg))
                    .when(!active, |this| {
                        this.hover(|this| this.bg(muted.opacity(0.08)))
                    })
                    .child(
                        Icon::new(IconName::Database)
                            .size(px(12.))
                            .text_color(muted),
                    )
                    .child(div().text_sm().text_color(fg).child(d.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_db = Some(name.clone());
                        cx.notify();
                    })),
            );
        }
        list.into_any_element()
    }

    /// Version, "Add option…" and the option chips.
    fn options_column(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme();
        let (fg, muted, border, card, accent) = (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.group_box,
            t.accent,
        );
        let enabled = self.selected.is_some();
        // Only the toolsets that work with the picked connection.
        let flavor = self.flavor;
        let usable: Vec<(usize, Tools)> = self
            .tools
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, t)| flavor.is_some_and(|f| t.flavor.compatible(f)))
            .collect();
        let label = self
            .tool_ix
            .and_then(|i| self.tools.get(i))
            .map(|t| t.label.clone())
            .unwrap_or_else(|| {
                if enabled && usable.is_empty() {
                    "No client tools found".into()
                } else {
                    "Choose version".into()
                }
            });
        let disabled = !enabled || usable.is_empty();
        let (current, view) = (self.tool_ix, cx.entity());
        let version = Button::new("bk-version")
            .label(label)
            .small()
            .w_full()
            .disabled(disabled)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (i, t) in usable.iter() {
                    let i = *i;
                    let v = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.label.clone())
                            .checked(current == Some(i))
                            .on_click(move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    this.tool_ix = Some(i);
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        let all = option_list(self.mode, self.flavor.unwrap_or(Flavor::Postgres));
        let (picked, view) = (self.options.clone(), cx.entity());
        let add = Button::new("bk-add-option")
            .label("Add option…")
            .small()
            .w_full()
            .disabled(!enabled)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for &o in all {
                    let v = view.clone();
                    menu = menu.item(
                        // Literal flags: no `--` → `—` ligature.
                        PopupMenuItem::element(move |_, _| {
                            div().font_features(crate::theme::no_ligatures()).child(o)
                        })
                        .checked(picked.iter().any(|p| p == o))
                        .on_click(move |_, _, cx| {
                            v.update(cx, |this, cx| {
                                match this.options.iter().position(|x| x == o) {
                                    Some(p) => {
                                        this.options.remove(p);
                                    }
                                    None => this.options.push(o.to_string()),
                                }
                                cx.notify();
                            });
                        }),
                    );
                }
                menu
            });
        let mut chips = div().flex().flex_wrap().gap_1().p_2();
        if self.options.is_empty() {
            chips = chips.child(
                div()
                    .text_sm()
                    .text_color(muted.opacity(0.6))
                    .child("No extra options added"),
            );
        }
        for (i, o) in self.options.iter().enumerate() {
            chips = chips.child(
                div()
                    .id(("bk-chip", i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .h(px(20.))
                    .rounded(crate::theme::RADIUS_SM)
                    .bg(accent.opacity(0.22))
                    .text_caption()
                    .font_family(crate::settings::table_font())
                    .font_features(crate::theme::no_ligatures())
                    .text_color(fg)
                    .child(o.clone())
                    .child(Icon::new(IconName::X).size(px(10.)).text_color(muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if i < this.options.len() {
                            this.options.remove(i);
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(220.))
            .flex_none()
            .child(version)
            .child(add)
            .child(
                div()
                    .flex_1()
                    .min_h(px(120.))
                    .rounded(crate::theme::RADIUS_MD)
                    .border_1()
                    .border_color(border)
                    .bg(card)
                    .child(chips),
            )
            .into_any_element()
    }
}

impl BackupWindow {
    fn render_inner(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (bg, fg, border, card) = (t.background, t.foreground, t.border, t.group_box);
        let (ok_c, err_c) = (t.green, t.red);
        let backup = self.mode == Mode::Backup;
        let muted = t.muted_foreground;
        // A caption over each part, as in the connection and export windows.
        let caption = move |text: &'static str| crate::ui::caption_in(text, muted).px_3();
        let pane = |title: &'static str,
                    id: &'static str,
                    search: &Entity<InputState>,
                    body: AnyElement| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .child(caption(title))
                .child(crate::ui::search_input_in(search, muted))
                .child(
                    div()
                        .id(id)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .rounded(crate::theme::RADIUS_MD)
                        .border_1()
                        .border_color(border)
                        .bg(card)
                        .child(body),
                )
        };
        let conns = pane(
            if backup {
                "1 · CONNECTION"
            } else {
                "2 · CONNECTION"
            },
            "bk-conns",
            &self.conn_search.clone(),
            self.connection_list(cx),
        );
        let dbs = pane(
            if backup {
                "2 · DATABASE"
            } else {
                "3 · DATABASE"
            },
            "bk-dbs",
            &self.db_search.clone(),
            self.database_list(cx),
        );
        let options = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption(if backup {
                "3 · OPTIONS"
            } else {
                "4 · OPTIONS"
            }))
            .child(self.options_column(cx));
        let view = cx.entity();
        let file_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.file_name).font_family(crate::settings::table_font())),
            )
            .child(
                Button::new("bk-customize")
                    .label("Add Part")
                    .beside_field()
                    .dropdown_caret(true)
                    .tooltip("Add the connection, database, date or time to the name")
                    .dropdown_menu(move |mut menu, _, _| {
                        for (label, token) in [
                            ("Connection name", "{connection}"),
                            ("Database name", "{database}"),
                            ("Date (YYYY-MM-DD)", "{date}"),
                            ("Time (HH-MM-SS)", "{time}"),
                        ] {
                            let v = view.clone();
                            menu = menu.item(PopupMenuItem::new(label).on_click(
                                move |_, window, cx| {
                                    v.update(cx, |this, cx| {
                                        this.file_name.update(cx, |st, cx| {
                                            let cur = st.value().to_string();
                                            let sep = if cur.is_empty() || cur.ends_with('_') {
                                                ""
                                            } else {
                                                "_"
                                            };
                                            st.set_value(format!("{cur}{sep}{token}"), window, cx);
                                        });
                                    });
                                },
                            ));
                        }
                        menu
                    }),
            )
            .child(
                Checkbox::new("bk-gzip")
                    .label("Compress (.gz)")
                    .checked(self.gzip)
                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                        this.gzip = *v;
                        cx.notify();
                    })),
            );
        // The name as it will be written, so the {parts} are never a guess.
        let preview = backup_file_name(
            &self.file_name.read(cx).value(),
            self.selected
                .and_then(|ix| self.conns.get(ix))
                .map_or("connection", |c| c.name.as_str()),
            self.selected_db.as_deref().unwrap_or("database"),
            &self.options,
            self.gzip,
        );
        let preview_row = div()
            .px_1()
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(12.))
            .text_color(muted)
            .child("Saves as")
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(crate::settings::table_font())
                    .text_color(fg)
                    .child(preview),
            )
            .child("· you choose the folder when it starts");
        // Restore: the file is part of the window, not a panel that only
        // appears after Start.
        let picked = self.restore_file.clone();
        let restore_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(crate::theme::RADIUS_MD)
                    .border_1()
                    .border_color(border)
                    .bg(card)
                    .text_size(px(12.))
                    .map(|this| match &picked {
                        Some(file) => this
                            .child(
                                Icon::new(IconName::FileText)
                                    .size(px(13.))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(300.))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(
                                        file.file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .to_string(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(muted)
                                    .child(file.parent().map(folder_label).unwrap_or_default()),
                            )
                            .children(std::fs::metadata(file).ok().map(|m| {
                                div()
                                    .flex_none()
                                    .text_color(muted)
                                    .child(size_label(m.len()))
                            })),
                        None => this.child(
                            div()
                                .text_color(muted)
                                .child("No file chosen — a .sql, .sql.gz or .dump backup"),
                        ),
                    }),
            )
            .child(
                Button::new("bk-choose")
                    .label(if picked.is_some() {
                        "Change…"
                    } else {
                        "Choose File…"
                    })
                    .small()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.choose_restore_file(cx))),
            );
        // What is still missing before Start can be pressed.
        let waiting: Option<&'static str> = if self.busy || self.notice.is_some() {
            None
        } else if backup {
            match (self.selected.is_some(), self.selected_db.is_some()) {
                (false, _) => Some("Pick a connection to start."),
                (true, false) => Some("Pick the database to back up."),
                (true, true) => None,
            }
        } else {
            match (self.restore_file.is_some(), self.selected_db.is_some()) {
                (false, false) => Some("Choose a backup file and a database to start."),
                (false, true) => Some("Choose a backup file to start."),
                (true, false) => Some("Pick the database to restore into."),
                (true, true) => None,
            }
        };
        let footer = crate::ui::window_footer(cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(
                        waiting.map(|text| div().text_size(px(12.)).text_color(muted).child(text)),
                    )
                    .children(self.notice.clone().map(|(ok, msg)| {
                        div()
                            .id("bk-notice")
                            .max_h(px(60.))
                            .overflow_y_scroll()
                            .text_caption()
                            .text_color(if ok { ok_c } else { err_c })
                            .child(msg)
                    })),
            )
            .children(self.saved.clone().map(|path| {
                Button::new("bk-reveal")
                    .label(crate::theme::REVEAL_LABEL)
                    .footer()
                    .on_click(move |_, _, cx| cx.reveal_path(&path))
            }))
            .when(!backup, |this| {
                this.child(
                    Button::new("bk-newdb")
                        .label("New Database…")
                        .footer()
                        .disabled(self.connected.is_none() || self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.new_database(window, cx))),
                )
            })
            .child(
                Button::new("bk-close")
                    .label("Close")
                    .footer()
                    .outline()
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                Button::new("bk-start")
                    .label(if backup {
                        "Start Backup…"
                    } else {
                        "Start Restore…"
                    })
                    .footer()
                    .primary()
                    .disabled(
                        self.busy
                            || self.selected_db.is_none()
                            || (!backup && self.restore_file.is_none()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            );
        let columns = if backup {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap_3()
                .child(conns)
                .child(dbs)
                .child(options)
        } else {
            // The same order as a backup, so the numbered steps read
            // left to right in both.
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap_3()
                .child(conns)
                .child(dbs)
                .child(options)
        };
        // What this window does, at its top.
        let hero = crate::ui::hero(
            crate::ui::icon_tile(
                if backup {
                    IconName::HardDriveDownload
                } else {
                    IconName::HardDriveUpload
                },
                None,
                cx,
            ),
            if backup {
                "Back Up a Database"
            } else {
                "Restore a Database"
            },
            if backup {
                "Pick a connection and a database, name the file, then start."
            } else {
                "Choose the backup file, then the connection and the database to restore into."
            },
            cx,
        );
        div()
            .track_focus(&self.focus)
            .key_context(crate::dialog_keys::CONTEXT)
            .on_action(crate::dialog_keys::close)
            .on_action(
                cx.listener(|this, _: &crate::dialog_keys::DialogConfirm, window, cx| {
                    // Return does what the (enabled) Start button does.
                    let ready = this.mode == Mode::Backup || this.restore_file.is_some();
                    if this.selected_db.is_some() && ready {
                        this.start(window, cx);
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .font_family(crate::settings::ui_font())
            .child(crate::ui::window_title_bar(
                if backup {
                    "Back Up Database"
                } else {
                    "Restore Database"
                },
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px_5()
                    .pt_3()
                    .pb_4()
                    .child(hero)
                    .when(!backup, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .child(caption("1 · BACKUP FILE"))
                                .child(restore_row),
                        )
                    })
                    .child(columns)
                    // Backup: the file comes last, once it is known what
                    // goes into it.
                    .when(backup, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(caption("4 · FILE NAME"))
                                .child(file_row)
                                .child(preview_row),
                        )
                    }),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Endpoint, Flavor, Mode, OptionFile, Tools, backup_file_name, default_options,
        gunzip_to_temp, gzip_file, mysql_connect_args, mysql_dump_args, mysql_restore_args,
        option_list, option_value, parse_mysql_version, parse_server_version, parse_version,
        pick_tools, psql_args,
    };
    use crate::db::SslMode;
    use crate::engine::Engine;
    use std::path::{Path, PathBuf};

    #[test]
    fn sizes_read_as_in_finder() {
        assert_eq!(super::size_label(512), "512 bytes");
        assert_eq!(super::size_label(1_500), "1.5 KB");
        assert_eq!(super::size_label(48_200_000), "48 MB");
        assert_eq!(super::size_label(3_240_000_000), "3.2 GB");
    }

    #[test]
    fn restore_question_names_the_file_and_options() {
        let q = super::restore_question(Path::new("/tmp/shop.sql.gz"), &["--force".to_string()]);
        assert!(q.contains("“shop.sql.gz”"));
        assert!(q.contains("/tmp/shop.sql.gz"));
        assert!(q.ends_with("Options: --force"));
        assert!(!super::restore_question(Path::new("/tmp/a.sql"), &[]).contains("Options"));
    }

    fn tools(flavor: Flavor, major: u32) -> Tools {
        Tools {
            flavor,
            label: format!("{} {major}", flavor.name()),
            major,
            dir: PathBuf::new(),
            dump: "mysqldump",
            client: "mysql",
        }
    }

    #[test]
    fn gzip_round_trip() {
        let src = std::env::temp_dir().join(format!("thumbi-gz-test-{}.sql", std::process::id()));
        let body = "SELECT 1;\n".repeat(1000);
        std::fs::write(&src, &body).unwrap();
        let gz = gzip_file(&src).unwrap();
        assert!(!src.exists(), "gzip -f removes the original");
        let back = gunzip_to_temp(&gz).unwrap();
        assert_eq!(std::fs::read_to_string(&back).unwrap(), body);
        let _ = std::fs::remove_file(gz);
        let _ = std::fs::remove_file(back);
    }

    #[test]
    fn versions_names_and_args() {
        assert_eq!(
            parse_version("pg_dump (PostgreSQL) 17.4 (Homebrew)"),
            Some(("PostgreSQL 17.4".into(), 17))
        );
        let pg = vec![tools(Flavor::Postgres, 18), tools(Flavor::Postgres, 16)];
        assert_eq!(pick_tools(&pg, Flavor::Postgres, Some(16)), Some(1));
        assert_eq!(pick_tools(&pg, Flavor::Postgres, Some(17)), Some(0));
        assert_eq!(pick_tools(&pg, Flavor::Postgres, None), Some(0));
        assert_eq!(pick_tools(&[], Flavor::Postgres, Some(17)), None);
        let opts = vec!["--format=custom".to_string()];
        assert_eq!(
            backup_file_name("{connection}_{database}", "Local", "shop", &opts, true),
            "Local_shop.dump.gz"
        );
        assert_eq!(backup_file_name("", "c", "shop", &[], false), "shop.sql");
        // MySQL backups are always plain SQL.
        let my = default_options(Mode::Backup, Flavor::MySql);
        assert_eq!(
            backup_file_name("{database}", "c", "shop", &my, false),
            "shop.sql"
        );
        let a = psql_args(
            &[
                "--single-transaction".into(),
                "--exit-on-error".into(),
                "--clean".into(),
            ],
            Path::new("/x.sql"),
        );
        assert_eq!(
            a,
            [
                "-f",
                "/x.sql",
                "--single-transaction",
                "-v",
                "ON_ERROR_STOP=1"
            ]
        );
    }

    #[test]
    fn mysql_and_mariadb_versions() {
        assert_eq!(
            parse_mysql_version("mysqldump  Ver 8.4.3 for macos15.1 on arm64 (Homebrew)"),
            Some((Flavor::MySql, "MySQL 8.4.3".into(), 8))
        );
        assert_eq!(
            parse_mysql_version("mysqldump  Ver 10.13 Distrib 5.7.44, for osx10.19 (x86_64)"),
            Some((Flavor::MySql, "MySQL 5.7.44".into(), 5))
        );
        assert_eq!(
            parse_mysql_version(
                "mysqldump  Ver 10.19 Distrib 10.11.6-MariaDB, for osx10.19 (arm64)"
            ),
            Some((Flavor::MariaDb, "MariaDB 10.11.6".into(), 10))
        );
        assert_eq!(
            parse_mysql_version(
                "mariadb-dump from 11.4.2-MariaDB, client 10.19 for osx10.19 (arm64)"
            ),
            Some((Flavor::MariaDb, "MariaDB 11.4.2".into(), 11))
        );
        assert_eq!(parse_mysql_version("not a version"), None);
        assert_eq!(parse_server_version("8.0.36"), (Flavor::MySql, Some(8)));
        assert_eq!(
            parse_server_version("11.4.2-MariaDB-ubu2404"),
            (Flavor::MariaDb, Some(11))
        );
        assert_eq!(
            parse_server_version("5.5.5-10.11.6-MariaDB-log"),
            (Flavor::MariaDb, Some(10))
        );
    }

    #[test]
    fn picks_tools_by_flavor() {
        let all = vec![
            tools(Flavor::Postgres, 17),
            tools(Flavor::MariaDb, 11),
            tools(Flavor::MySql, 9),
            tools(Flavor::MySql, 8),
        ];
        assert_eq!(pick_tools(&all, Flavor::MySql, Some(8)), Some(3));
        // No 5.7 tools: the oldest newer MySQL ones.
        assert_eq!(pick_tools(&all, Flavor::MySql, Some(5)), Some(3));
        assert_eq!(pick_tools(&all, Flavor::MySql, None), Some(2));
        assert_eq!(pick_tools(&all, Flavor::MariaDb, Some(10)), Some(1));
        assert_eq!(pick_tools(&all, Flavor::Postgres, Some(16)), Some(0));
        // MySQL tools stand in for MariaDB; Postgres tools never for either.
        let some = vec![tools(Flavor::Postgres, 17), tools(Flavor::MySql, 9)];
        assert_eq!(pick_tools(&some, Flavor::MariaDb, Some(11)), Some(1));
        assert_eq!(pick_tools(&some[..1], Flavor::MySql, None), None);
        assert_eq!(pick_tools(&some[1..], Flavor::Postgres, None), None);
    }

    #[test]
    fn mysql_command_lines() {
        let ep = Endpoint {
            host: "127.0.0.1".into(),
            port: 3307,
            user: "root".into(),
            password: "x".into(),
            ssl: SslMode::Disable,
        };
        let my = tools(Flavor::MySql, 8);
        assert_eq!(
            mysql_connect_args(&my, &ep),
            [
                "--protocol=TCP",
                "--host=127.0.0.1",
                "--port=3307",
                "--default-character-set=utf8mb4",
                "--user=root",
                "--ssl-mode=DISABLED",
                "--get-server-public-key"
            ]
        );
        let maria = tools(Flavor::MariaDb, 11);
        let required = Endpoint {
            ssl: SslMode::Require,
            user: String::new(),
            ..ep.clone()
        };
        assert_eq!(
            mysql_connect_args(&maria, &required),
            [
                "--protocol=TCP",
                "--host=127.0.0.1",
                "--port=3307",
                "--default-character-set=utf8mb4",
                "--ssl",
                "--skip-ssl-verify-server-cert"
            ]
        );
        let opts = default_options(Mode::Backup, Flavor::MySql);
        let file = Path::new("/tmp/shop.sql");
        assert_eq!(
            mysql_dump_args(&my, Some((Flavor::MySql, Some(8))), &opts, file, "shop"),
            [
                "--single-transaction",
                "--routines",
                "--no-tablespaces",
                "--set-gtid-purged=OFF",
                "--result-file=/tmp/shop.sql",
                "shop"
            ]
        );
        // MySQL 8 tools on a MariaDB server: no column statistics there.
        assert!(
            mysql_dump_args(&my, Some((Flavor::MariaDb, Some(11))), &opts, file, "shop")
                .contains(&"--column-statistics=0".to_string())
        );
        // MariaDB's own dump knows neither switch.
        assert_eq!(
            mysql_dump_args(&maria, None, &[], file, "shop"),
            ["--result-file=/tmp/shop.sql", "shop"]
        );
        assert_eq!(
            mysql_restore_args(&["--force".into(), "--format=custom".into()], "shop"),
            ["--force", "shop"]
        );
    }

    #[test]
    fn option_file_escapes_and_cleans_up() {
        assert_eq!(option_value(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(option_value("p#ss word\n"), "\"p#ss word\\n\"");
        let f = OptionFile::new("s3cret").unwrap();
        let path = f.0.clone();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[client]\npassword=\"s3cret\"\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "only this user may read it");
        }
        drop(f);
        assert!(!path.exists(), "removed after the run");
    }

    #[test]
    fn options_follow_the_engine() {
        assert_eq!(
            default_options(Mode::Backup, Flavor::Postgres),
            ["--format=custom"]
        );
        assert!(default_options(Mode::Restore, Flavor::MariaDb).is_empty());
        assert!(option_list(Mode::Backup, Flavor::MySql).contains(&"--routines"));
        assert!(option_list(Mode::Restore, Flavor::MariaDb).contains(&"--force"));
        assert_eq!(Flavor::of(Engine::Redis), None);
        assert_eq!(Flavor::of(Engine::MariaDb), Some(Flavor::MariaDb));
        assert!(Flavor::MySql.compatible(Flavor::MariaDb));
        assert!(!Flavor::Postgres.compatible(Flavor::MySql));
        assert!(Engine::MySql.caps().backup && Engine::MariaDb.caps().backup);
        assert!(!Engine::MongoDb.caps().backup && !Engine::Redis.caps().backup);
    }
}

#[cfg(test)]
mod live_tests {
    use super::{
        Endpoint, Flavor, Mode, default_options, installed_tools, mysql_command, mysql_dump_args,
        mysql_restore_args, parse_server_version, pick_tools, run_mysql, run_tool,
    };

    /// Needs the dev Postgres (docker compose) and the staged tools
    /// (`scripts/bundle-pgtools.sh target/debug/pgtools`); skipped otherwise.
    #[test]
    fn dump_and_restore_round_trip() {
        let tools = installed_tools();
        let Some(t) = tools.iter().find(|t| t.flavor == Flavor::Postgres) else {
            return;
        };
        let ep = Endpoint {
            host: "127.0.0.1".into(),
            port: 55432,
            user: "database".into(),
            password: "database".into(),
            ssl: crate::db::SslMode::Disable,
        };
        let file = std::env::temp_dir().join(format!("thumbi-rt-{}.dump", std::process::id()));
        let f = file.display().to_string();
        let args: Vec<String> = [
            "--format=custom",
            "--no-owner",
            "-t",
            "public.products",
            "-f",
            &f,
        ]
        .map(String::from)
        .to_vec();
        if run_tool(&t.dir, "pg_dump", &ep, "database_dev", &args).is_err() {
            return; // no database running
        }
        assert!(
            std::fs::metadata(&file)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        );
        let _ = run_tool(
            &t.dir,
            "psql",
            &ep,
            "database_dev",
            &["-c".into(), "DROP DATABASE IF EXISTS database_rt".into()],
        );
        run_tool(
            &t.dir,
            "psql",
            &ep,
            "database_dev",
            &["-c".into(), "CREATE DATABASE database_rt".into()],
        )
        .unwrap();
        let r = run_tool(
            &t.dir,
            "pg_restore",
            &ep,
            "database_rt",
            &[
                "--no-owner".into(),
                "--single-transaction".into(),
                "--exit-on-error".into(),
                f.clone(),
            ],
        );
        let _ = run_tool(
            &t.dir,
            "psql",
            &ep,
            "database_dev",
            &["-c".into(), "DROP DATABASE IF EXISTS database_rt".into()],
        );
        let _ = std::fs::remove_file(&file);
        r.unwrap();
    }

    /// `sql` on the server through the mysql client; its tab-separated output.
    fn mysql_query(t: &super::Tools, ep: &Endpoint, sql: &str) -> String {
        let (mut cmd, _pw) = mysql_command(t, t.client, ep).unwrap();
        let out = cmd.args(["-N", "-B", "-e", sql]).output().unwrap();
        assert!(
            out.status.success(),
            "{sql}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// MySQL (33306) / MariaDB (33307) test containers, root password
    /// `database`: dump a database (table with UTF-8 and binary data, a
    /// stored procedure) as a user whose password needs escaping, restore it
    /// into a fresh database, compare. Skipped without a server or tools.
    #[test]
    fn mysql_dump_and_restore_round_trip() {
        let tools = installed_tools();
        for port in [33306u16, 33307] {
            if !crate::drivers::live::reachable(port) {
                continue;
            }
            let root = Endpoint {
                host: "127.0.0.1".into(),
                port,
                user: "root".into(),
                password: "database".into(),
                ssl: crate::db::SslMode::Disable,
            };
            let Some(any) = pick_tools(&tools, Flavor::MySql, None).map(|i| &tools[i]) else {
                return;
            };
            let server = parse_server_version(&mysql_query(any, &root, "SELECT VERSION()"));
            let t = &tools[pick_tools(&tools, server.0, server.1).unwrap()];
            let label = format!("{} via {}", port, t.label);
            mysql_query(
                t,
                &root,
                "DROP DATABASE IF EXISTS database_bk_src;
                 DROP DATABASE IF EXISTS database_bk_dst;
                 CREATE DATABASE database_bk_src;
                 CREATE DATABASE database_bk_dst;
                 CREATE TABLE database_bk_src.items (
                   id INT PRIMARY KEY, name VARCHAR(50), data BLOB);
                 INSERT INTO database_bk_src.items VALUES
                   (1, 'café ✓', 0x00FF), (2, NULL, NULL);
                 CREATE PROCEDURE database_bk_src.answer() SELECT 42;
                 DROP USER IF EXISTS 'database_bk'@'%';
                 CREATE USER 'database_bk'@'%' IDENTIFIED BY 'p\"a\\\\ss#1 x';
                 GRANT ALL ON *.* TO 'database_bk'@'%';",
            );
            // `p"a\ss#1 x`: quotes, a backslash, a comment sign and a space.
            let user = Endpoint {
                user: "database_bk".into(),
                password: "p\"a\\ss#1 x".into(),
                ..root.clone()
            };
            let file = std::env::temp_dir()
                .join(format!("thumbi-mysql-rt-{}-{port}.sql", std::process::id()));
            let opts = default_options(Mode::Backup, Flavor::MySql);
            let dumped = run_mysql(
                t,
                t.dump,
                &user,
                &mysql_dump_args(t, Some(server), &opts, &file, "database_bk_src"),
                None,
            );
            let restored = dumped.and_then(|_| {
                run_mysql(
                    t,
                    t.client,
                    &user,
                    &mysql_restore_args(&[], "database_bk_dst"),
                    Some(&file),
                )
            });
            let check = restored.as_ref().ok().map(|_| {
                (
                    mysql_query(
                        t,
                        &root,
                        "SELECT COUNT(*), MAX(name), HEX(MAX(data)) FROM database_bk_dst.items",
                    ),
                    mysql_query(
                        t,
                        &root,
                        "SELECT COUNT(*) FROM information_schema.ROUTINES
                          WHERE ROUTINE_SCHEMA = 'database_bk_dst'",
                    ),
                )
            });
            mysql_query(
                t,
                &root,
                "DROP DATABASE IF EXISTS database_bk_src;
                 DROP DATABASE IF EXISTS database_bk_dst;
                 DROP USER IF EXISTS 'database_bk'@'%';",
            );
            let _ = std::fs::remove_file(&file);
            restored.unwrap_or_else(|e| panic!("{label}: {e}"));
            let (rows, routines) = check.unwrap();
            assert_eq!(rows, "2\tcafé ✓\t00FF", "{label}");
            assert_eq!(routines, "1", "{label}");
        }
    }
}

impl Render for BackupWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.render_inner(window, cx))
            .children(gpui_kit::component::Root::render_notification_layer(
                window, cx,
            ))
    }
}
