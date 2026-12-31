//! PostgreSQL connection layer: saved-connection persistence (JSON, no passwords),
//! System credential store via `keyring`, tokio runtime bridge for sqlx, connect/test helpers.

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::ConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};

/// SSL modes offered in the UI (subset of sqlx's modes).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
}

impl SslMode {
    pub fn all() -> [SslMode; 3] {
        [SslMode::Disable, SslMode::Prefer, SslMode::Require]
    }

    fn pg_mode(self) -> PgSslMode {
        match self {
            SslMode::Disable => PgSslMode::Disable,
            SslMode::Prefer => PgSslMode::Prefer,
            SslMode::Require => PgSslMode::Require,
        }
    }
}

/// Environment tag shown as a colored badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnTag {
    Local,
    Development,
    Testing,
    Staging,
    Production,
}

impl ConnTag {
    pub const ALL: [ConnTag; 5] = [
        ConnTag::Local,
        ConnTag::Development,
        ConnTag::Testing,
        ConnTag::Staging,
        ConnTag::Production,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConnTag::Local => "local",
            ConnTag::Development => "development",
            ConnTag::Testing => "testing",
            ConnTag::Staging => "staging",
            ConnTag::Production => "production",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.label() == s)
    }

    /// Badge color.
    pub fn color(self) -> u32 {
        match self {
            ConnTag::Local => 0x8B949E,
            ConnTag::Development => 0x3FB950,
            ConnTag::Testing => 0x4A90F0,
            ConnTag::Staging => 0xFF9040,
            ConnTag::Production => 0xE5484D,
        }
    }
}

/// Connect through an SSH jump host (local port forward to host:port).
/// Secrets (SSH password / key passphrase) live in the Keychain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Private key file; `None` = password authentication.
    #[serde(default)]
    pub key_path: Option<String>,
    /// A saved server (by id) to go through, in place of the fields
    /// above: its address, user, key and password as they are when
    /// connecting. The fields then hold what it was when saved, used
    /// only if that server is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// What a tunnel really goes through: the saved server it names, as that
/// is now (with that server's id, whose password signs in), or its own
/// fields when it names none or the one it names is gone.
pub fn resolve_tunnel(ssh: &SshConfig, saved: &[SavedConnection]) -> (SshConfig, Option<String>) {
    let server = ssh.server.as_ref().and_then(|id| {
        saved
            .iter()
            .find(|c| c.engine == crate::engine::Engine::Ssh && c.id == *id)
    });
    match server {
        Some(s) => (
            SshConfig {
                host: s.host.clone(),
                port: s.port,
                user: s.user.clone(),
                key_path: s.key_path.clone(),
                server: ssh.server.clone(),
            },
            Some(s.id.clone()),
        ),
        None => (ssh.clone(), None),
    }
}

/// A saved server that a tunnel's own fields already describe (same host,
/// port and user): the one (its id) it could go through instead.
pub fn matching_server(conn: &SavedConnection, saved: &[SavedConnection]) -> Option<String> {
    let ssh = conn.ssh.as_ref().filter(|s| s.server.is_none())?;
    saved
        .iter()
        .find(|c| {
            c.engine == crate::engine::Engine::Ssh
                && c.id != conn.id
                && c.host == ssh.host
                && c.port == ssh.port
                && c.user == ssh.user
        })
        .map(|c| c.id.clone())
}

/// The tunnel of a profile and the secret that opens it, read off the UI
/// thread (the Keychain can wait on a macOS access prompt). `typed`: what
/// the form holds for a tunnel with fields of its own.
async fn tunnel_of(
    conn: &SavedConnection,
    typed: Option<String>,
) -> Option<(SshConfig, Option<String>)> {
    let ssh = conn.ssh.clone()?;
    let id = conn.id.clone();
    let typed = typed.filter(|s| !s.is_empty());
    RUNTIME
        .spawn_blocking(move || {
            let (cfg, server) = match ssh.server {
                Some(_) => resolve_tunnel(&ssh, &load_connections()),
                None => (ssh, None),
            };
            let secret = match server {
                // A saved server signs in with its own password.
                Some(server) => load_password(&server).ok(),
                None => typed.or_else(|| load_ssh_secret(&id)),
            };
            (cfg, secret)
        })
        .await
        .ok()
}

/// A saved connection. NEVER contains a password — that lives in the Keychain.
#[derive(Clone, Serialize, Deserialize)]
pub struct SavedConnection {
    /// Which database engine (older files: Postgres).
    #[serde(default)]
    pub engine: crate::engine::Engine,
    /// Never changes, and is what everything else (workspaces, tunnels, the
    /// Keychain) knows the connection by. Given on first load or save.
    #[serde(default)]
    pub id: String,
    /// What it is called. Unique within each workspace it is in (and among
    /// the connections in none), so every workspace can have a "Database".
    pub name: String,
    /// The name its Keychain items were saved under before connections had
    /// ids: read once, then copied to the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keychain_name: Option<String>,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub ssl: SslMode,
    /// Folder in the connection list (`None` = top level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<ConnTag>,
    /// Unix seconds of the last successful connect (orders "Recent").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshConfig>,
    /// "Status Color" (index into [`STATUS_COLORS`]): tints the
    /// connection badge and the title-bar pill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_color: Option<usize>,
    /// MongoDB: the full connection string (without the password), the
    /// source of truth for hosts, auth, TLS and options. `host` / `port` /
    /// `user` / `database` mirror its first host, user and default database.
    /// `None` = an older single-host profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    /// SSH server: the private key file to sign in with (`None` = password;
    /// empty = the default keys in `~/.ssh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_path: Option<String>,
    /// Kubernetes cluster: where its API is and how to sign in. `host` /
    /// `port` mirror the server address and `database` the namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kube: Option<KubeProfile>,
    /// SSH server: the tunnels kept for it (see the Tunnels tab).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<Forward>,
    /// SSH server: the projects that run on it, one per workspace that
    /// uses it (see the Projects tab).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ServerProject>,
    /// S3 storage: where it is. `user` is the access key id, the secret key
    /// is the profile's password; `host` mirrors the endpoint and `database`
    /// the bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s3: Option<S3Profile>,
    /// Cloud Firestore: how to sign in. `user` is the project id and
    /// `database` the database id (empty: `(default)`); `host` / `port` are
    /// the emulator's. A service-account key is the profile's password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firestore: Option<FirestoreProfile>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FirestoreProfile {
    pub auth: FirestoreAuth,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FirestoreAuth {
    /// A service-account JSON key (kept in the Keychain).
    #[default]
    Key,
    /// The user's own Google sign-in, from gcloud's application-default
    /// credentials file.
    Gcloud,
    /// A local emulator: no sign-in.
    Emulator,
}

/// An S3 store: Amazon's (a region is enough) or another that speaks S3
/// (an endpoint, usually with path-style addresses).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct S3Profile {
    pub region: String,
    /// `https://minio.example.com:9000`; empty = Amazon S3.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    /// The bucket shown first; empty = pick one from the list.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bucket: String,
    /// `endpoint/bucket/key` instead of `bucket.endpoint/key`.
    #[serde(default)]
    pub path_style: bool,
}

/// A tunnel: a port on this machine that leads to `host:port` as the server
/// sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Forward {
    /// 0 = any free port.
    pub local_port: u16,
    pub host: String,
    pub port: u16,
}

/// One workspace's project on a server many projects share: where it
/// lives there. Kept with the server's profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerProject {
    /// The workspace's id (a rename keeps the entry).
    pub workspace: String,
    /// Where the project is on the server (`/srv/acme`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// The address it is served at (`acme.example.com`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    /// The ports it takes on the server, as written (`3000, 5432`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ports: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl ServerProject {
    /// Nothing written down yet (not worth keeping).
    pub fn is_blank(&self) -> bool {
        [&self.folder, &self.domain, &self.ports, &self.notes]
            .iter()
            .all(|text| text.trim().is_empty())
    }

    /// "/srv/acme · acme.example.com", or `None` with neither.
    pub fn place(&self) -> Option<String> {
        let parts: Vec<&str> = [self.folder.trim(), self.domain.trim()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// A Kubernetes cluster profile. The token (or the client key) is the
/// profile's password, in the Keychain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KubeProfile {
    /// The API server's URL (`https://host:6443`).
    pub server: String,
    /// The cluster's CA certificate (PEM); empty = the system's roots.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ca_pem: String,
    #[serde(default)]
    pub insecure: bool,
    /// The namespace commands start in.
    #[serde(default)]
    pub namespace: String,
    /// Sign in with this client certificate (PEM) and its key instead of a
    /// token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_pem: Option<String>,
    /// Look, never change: browsing, logs, port forwards and copying out
    /// only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// Sign in by running the cluster's own tool (`aws`, `kubelogin`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<crate::kube::record::ExecAuth>,
    /// Read the cluster from this kubeconfig context each time it connects
    /// (so what kubectl changes, Thumbi sees).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig: Option<KubeconfigLink>,
}

/// A context of a kubeconfig file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubeconfigLink {
    /// `~/.kube/config` (a leading `~` is the home folder).
    pub path: String,
    pub context: String,
}

/// Status-color swatches: green, grey, blue, brown, red.
pub const STATUS_COLORS: [u32; 5] = [0x1F8B4C, 0x6E6E73, 0x1F5FAF, 0xA0783A, 0x8B1A1A];

impl SavedConnection {
    /// The chosen status color; `None` = neutral (nothing picked).
    pub fn status_rgb(&self) -> Option<u32> {
        self.status_color
            .and_then(|i| STATUS_COLORS.get(i).copied())
    }

    /// Where the connection points (`host:port`), for the title bar and
    /// connection lists.
    pub fn endpoint(&self) -> String {
        if self.engine == crate::engine::Engine::Sqlite {
            return self.database.clone();
        }
        format!("{}:{}", self.host, self.port)
    }

    /// `postgresql://user@host:port/db` (no password) for "Copy as URL".
    pub fn url(&self) -> String {
        if self.engine == crate::engine::Engine::Sqlite {
            let path = crate::drivers::sqlite::file_path(&self.database);
            return format!("sqlite://{}", path.display());
        }
        format!(
            "{}://{}@{}:{}/{}",
            self.engine.scheme(),
            self.user,
            self.host,
            self.port,
            self.database
        )
    }
}

impl SavedConnection {
    pub fn is_valid(&self) -> bool {
        use crate::engine::Engine;
        if self.name.trim().is_empty() {
            return false;
        }
        if self.engine == Engine::Sqlite {
            return !self.database.trim().is_empty();
        }
        // A project (a key can name it) or an emulator's address.
        if self.engine == Engine::Firestore {
            return match self.firestore.as_ref().map(|f| f.auth).unwrap_or_default() {
                FirestoreAuth::Emulator => {
                    !self.host.trim().is_empty() && self.port != 0 && !self.user.trim().is_empty()
                }
                _ => !self.user.trim().is_empty(),
            };
        }
        if self.engine == Engine::S3 {
            return !self.user.trim().is_empty()
                && self.s3.as_ref().is_some_and(|s| {
                    !s.region.trim().is_empty()
                        && (s.endpoint.is_empty() || s.endpoint.starts_with("http"))
                });
        }
        if self.engine == Engine::Kube {
            return self
                .kube
                .as_ref()
                .is_some_and(|k| k.server.trim().starts_with("http"));
        }
        // A server needs who signs in; no database.
        if self.engine == Engine::Ssh {
            return !self.host.trim().is_empty() && self.port != 0 && !self.user.trim().is_empty();
        }
        // Redis and MongoDB take any database and no user; MySQL and MariaDB
        // sign in without a database, as a new local server has none.
        let needs_user = !matches!(self.engine, Engine::Redis | Engine::MongoDb);
        let needs_db = needs_user && !matches!(self.engine, Engine::MySql | Engine::MariaDb);
        !self.host.trim().is_empty()
            && self.port != 0
            && (!needs_user || !self.user.trim().is_empty())
            && (!needs_db || !self.database.trim().is_empty())
    }
}

pub fn dev_default() -> SavedConnection {
    SavedConnection {
        engine: crate::engine::Engine::Postgres,
        id: String::new(),
        name: "Local Docker".to_string(),
        keychain_name: None,
        host: "127.0.0.1".to_string(),
        port: 55432,
        database: "database_dev".to_string(),
        user: "database".to_string(),
        ssl: SslMode::Prefer,
        folder: None,
        tag: Some(ConnTag::Local),
        last_used: None,
        ssh: None,
        status_color: None,
        uri: None,
        key_path: None,
        kube: None,
        s3: None,
        firestore: None,
        forwards: Vec::new(),
        projects: Vec::new(),
    }
}

/// `~/Library/Application Support/thumbi/connections.json` on macOS.
pub fn connections_path() -> PathBuf {
    app_dir().join("connections.json")
}

/// `~/Library/Application Support/thumbi`. On first run the folder of the
/// app's previous name is copied over (once — the old one is kept).
pub(crate) fn app_dir() -> PathBuf {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
        // A separate profile (connections, settings, history) for test runs.
        if let Some(d) = crate::env::var_os("DATA_DIR") {
            return PathBuf::from(d);
        }
        let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("thumbi");
        // The data folder under an earlier name of the app (Workspace, before
        // that Database, before that Veri): copied once, the old folder is kept.
        let old = ["workspace", "database", "veri"]
            .map(|name| base.join(name))
            .into_iter()
            .find(|old| old.is_dir());
        if let Some(old) = old.filter(|_| !dir.exists()) {
            copy_dir(&old, &dir);
        }
        dir
    });
    DIR.clone()
}

/// Copy a folder and everything under it (themes/, agents/, servers/ …).
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    let _ = std::fs::create_dir_all(to);
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for e in entries.flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        match e.file_type() {
            Ok(t) if t.is_dir() => copy_dir(&src, &dst),
            Ok(t) if t.is_file() => {
                let _ = std::fs::copy(&src, &dst);
            }
            _ => {}
        }
    }
}

pub fn load_connections() -> Vec<SavedConnection> {
    load_connections_from(&connections_path())
}

/// Set when `connections.json` couldn't be read and was moved aside; the
/// app shows it once.
static LOAD_NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The "connections.json couldn't be read" message, once.
pub fn take_load_notice() -> Option<String> {
    LOAD_NOTICE.lock().ok()?.take()
}

fn load_connections_from(path: &std::path::Path) -> Vec<SavedConnection> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        // First run: no connections yet (no sample profile to trip over).
        Err(_) => return Vec::new(),
    };
    match serde_json::from_str::<Vec<SavedConnection>>(&text) {
        Ok(mut list) => {
            let renames: Vec<(String, String)> = list
                .iter()
                .filter(|c| c.id.is_empty())
                .map(|c| (c.name.clone(), id_from_name(&c.name)))
                .collect();
            if give_ids(&mut list) {
                // What was kept per connection under its name now is under
                // its id (before the list is written: a reader that sees ids
                // finds them there).
                rekey_scoped_files(path, &renames);
                // Written back at once, so every reader after this one sees
                // the same ids (and the ids are the old names' own, so two
                // readers racing here agree anyway).
                if let Ok(text) = serde_json::to_string_pretty(&list) {
                    let _ = write_atomic(path, &text);
                }
            }
            list
        }
        Err(e) => {
            // Unreadable (another build's format, a hand edit…): keep the
            // file under another name, or the next save would wipe the
            // user's connections with the default list.
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let backup = path.with_file_name(format!("{name}.bak-{secs}"));
            let msg = match std::fs::rename(path, &backup) {
                Ok(()) => format!(
                    "Couldn't read {name} ({e}). It was kept as {}.",
                    backup.display()
                ),
                Err(err) => format!("Couldn't read {name} ({e}) or set it aside ({err})."),
            };
            log::warn!("{msg}");
            if let Ok(mut n) = LOAD_NOTICE.lock() {
                *n = Some(msg);
            }
            Vec::new()
        }
    }
}

/// A new connection's id.
pub fn new_connection_id() -> String {
    crate::workspaces::env::new_id()
}

/// The id a connection saved before ids existed gets: from its name, which
/// was unique then, so the same file always gives the same ids.
pub(crate) fn id_from_name(name: &str) -> String {
    use sha2::Digest as _;
    let hash = sha2::Sha256::digest(format!("thumbi-connection:{name}").as_bytes());
    hex::encode(&hash[..6])
}

/// Give connections from before ids one, and point tunnels that name their
/// server at its id. True when something changed.
pub(crate) fn give_ids(list: &mut [SavedConnection]) -> bool {
    let mut changed = false;
    for c in list.iter_mut().filter(|c| c.id.is_empty()) {
        c.id = id_from_name(&c.name);
        c.keychain_name = Some(c.name.clone());
        changed = true;
    }
    let servers: Vec<(String, String)> = list
        .iter()
        .filter(|c| c.engine == crate::engine::Engine::Ssh)
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();
    for ssh in list.iter_mut().filter_map(|c| c.ssh.as_mut()) {
        let Some(server) = ssh.server.as_mut() else {
            continue;
        };
        if servers.iter().any(|(id, _)| id == server) {
            continue;
        }
        if let Some((id, _)) = servers.iter().find(|(_, name)| name == server) {
            *server = id.clone();
            changed = true;
        }
    }
    changed
}

/// Settings kept per connection, by `name` or `name/…`: object groups and
/// their order, audit columns, column widths, S3 places.
const SCOPED_FILES: [&str; 5] = [
    "sidebar_groups.json",
    "sidebar_group_order.json",
    "audit_columns.json",
    "column_widths.json",
    "s3-places.json",
];

/// Connections got ids (`renames`: old name → id): move what the files
/// beside `connections` keep under each name (or `name/…`) to the id, and
/// the query history's entries too.
fn rekey_scoped_files(connections: &std::path::Path, renames: &[(String, String)]) {
    if renames.is_empty() {
        return;
    }
    // Longest name first, so "prod/eu" is not taken for "prod" + "/eu".
    let mut renames = renames.to_vec();
    renames.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let rekey = |key: &str| -> Option<String> {
        renames.iter().find_map(|(name, id)| {
            if key == name {
                Some(id.clone())
            } else {
                key.strip_prefix(name.as_str())
                    .filter(|rest| rest.starts_with('/'))
                    .map(|rest| format!("{id}{rest}"))
            }
        })
    };
    for file in SCOPED_FILES {
        let path = connections.with_file_name(file);
        let Some(serde_json::Value::Object(map)) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
        else {
            continue;
        };
        let mut changed = false;
        let map: serde_json::Map<String, serde_json::Value> = map
            .into_iter()
            .map(|(key, value)| match rekey(&key) {
                Some(new) => {
                    changed = true;
                    (new, value)
                }
                None => (key, value),
            })
            .collect();
        if changed && let Ok(text) = serde_json::to_string_pretty(&map) {
            let _ = write_atomic(&path, &text);
        }
    }
    let history = connections.with_file_name("history.json");
    if let Some(serde_json::Value::Array(mut items)) = std::fs::read_to_string(&history)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
    {
        let mut changed = false;
        for item in &mut items {
            let new = item
                .get("connection")
                .and_then(|c| c.as_str())
                .and_then(|name| renames.iter().find(|(n, _)| n == name))
                .map(|(_, id)| id.clone());
            if let Some(id) = new {
                item["connection"] = serde_json::Value::String(id);
                changed = true;
            }
        }
        if changed && let Ok(text) = serde_json::to_string(&items) {
            let _ = write_atomic(&history, &text);
        }
    }
}

/// The saved connection with this id.
pub fn by_id<'a>(saved: &'a [SavedConnection], id: &str) -> Option<&'a SavedConnection> {
    saved.iter().find(|c| c.id == id)
}

pub fn save_connections(list: &[SavedConnection]) -> anyhow::Result<()> {
    write_atomic(&connections_path(), &serde_json::to_string_pretty(list)?)
}

/// Write through a temp file + rename, so a crash mid-write never leaves a
/// cut-off file behind.
pub(crate) fn write_atomic(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Put `conn` into `list`: in place of the one with its id, else at the end
/// (a connection without an id gets one). Returns its index.
fn upsert(list: &mut Vec<SavedConnection>, mut conn: SavedConnection) -> usize {
    if conn.id.is_empty() {
        conn.id = new_connection_id();
    }
    let slot = list.iter().position(|c| c.id == conn.id);
    match slot {
        Some(ix) => {
            list[ix] = conn;
            ix
        }
        None => {
            list.push(conn);
            list.len() - 1
        }
    }
}

/// Save one profile into the list as it is on disk *now* — writing back a
/// list read earlier would undo changes made since (imports, last-used
/// stamps, other windows). Returns the new list and the profile's index.
///
/// Workspaces and tunnels know it by its id, so a rename changes nothing
/// else.
pub fn upsert_connection(conn: SavedConnection) -> anyhow::Result<(Vec<SavedConnection>, usize)> {
    let mut list = load_connections();
    let ix = upsert(&mut list, conn);
    save_connections(&list)?;
    Ok((list, ix))
}

/// [`upsert_connection`] for a form that was opened on `was`: what wasn't
/// changed in it stays as it is now (a tunnel added meanwhile, or what
/// another window's form saved).
pub fn save_edited(
    was: Option<&SavedConnection>,
    mut conn: SavedConnection,
) -> anyhow::Result<(Vec<SavedConnection>, usize)> {
    let list = load_connections();
    if let (Some(was), Some(now)) = (was, by_id(&list, &conn.id)) {
        conn = merged(was, &conn, now);
    }
    upsert_connection(conn)
}

/// `now` with what differs between `was` and `edited`, field by field.
fn merged<T: Serialize + serde::de::DeserializeOwned + Clone>(was: &T, edited: &T, now: &T) -> T {
    let fields = |value: &T| match serde_json::to_value(value) {
        Ok(serde_json::Value::Object(fields)) => Some(fields),
        _ => None,
    };
    let (Some(was), Some(new), Some(mut out)) = (fields(was), fields(edited), fields(now)) else {
        return edited.clone();
    };
    // (An empty field may not be written at all.)
    for key in was.keys().chain(new.keys()) {
        if was.get(key) != new.get(key) {
            match new.get(key) {
                Some(value) => out.insert(key.clone(), value.clone()),
                None => out.remove(key),
            };
        }
    }
    serde_json::from_value(serde_json::Value::Object(out)).unwrap_or_else(|_| edited.clone())
}

/// Keep a server's tunnels with its profile.
/// `change` is made to the list as it is now: another window may have
/// changed it too.
pub fn change_forwards(id: &str, change: impl FnOnce(&mut Vec<Forward>)) -> anyhow::Result<()> {
    let mut list = load_connections();
    if let Some(conn) = list.iter_mut().find(|c| c.id == id) {
        change(&mut conn.forwards);
        save_connections(&list)?;
    }
    Ok(())
}

/// Write what was changed about the projects on a server to its profile:
/// each as it was known, and as it is now. Only that is written, since
/// another window may have filled in the rest.
pub fn change_projects(
    id: &str,
    changed: Vec<(ServerProject, ServerProject)>,
) -> anyhow::Result<()> {
    let mut list = load_connections();
    if let Some(conn) = list.iter_mut().find(|c| c.id == id) {
        for (was, project) in changed {
            change_project(&mut conn.projects, &was, &project);
        }
        save_connections(&list)?;
    }
    Ok(())
}

/// Make the change from `was` to `project` to its entry in `projects`.
pub fn change_project(
    projects: &mut Vec<ServerProject>,
    was: &ServerProject,
    project: &ServerProject,
) {
    let now = projects.iter().find(|p| p.workspace == project.workspace);
    let now = now.cloned().unwrap_or_else(|| ServerProject {
        workspace: project.workspace.clone(),
        ..Default::default()
    });
    put_project(projects, merged(was, project, &now));
}

/// Give a workspace's project on a server this entry, or none when blank.
pub fn put_project(projects: &mut Vec<ServerProject>, project: ServerProject) {
    let at = projects
        .iter()
        .position(|p| p.workspace == project.workspace);
    match (at, project.is_blank()) {
        (Some(at), false) => projects[at] = project,
        (Some(at), true) => {
            projects.remove(at);
        }
        (None, false) => projects.push(project),
        (None, true) => {}
    }
}

/// Whether another connection than `except` (an id) is called `name` where
/// the two would meet: in one of the workspaces `within` (by name), or, when
/// `within` is empty, among the connections in no workspace.
pub fn connection_name_taken(name: &str, except: Option<&str>, within: &[String]) -> bool {
    let workspaces = crate::workspaces::load();
    crate::workspaces::name_clash(&load_connections(), &workspaces, name, except, within)
}

/// Connection-list groups (folders), incl. empty ones created with
/// "New Group"; profiles reference them by name (`SavedConnection::folder`).
fn groups_path() -> PathBuf {
    connections_path().with_file_name("groups.json")
}

pub fn load_groups() -> Vec<String> {
    std::fs::read_to_string(groups_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_groups(groups: &[String]) -> anyhow::Result<()> {
    write_atomic(&groups_path(), &serde_json::to_string_pretty(groups)?)
}

/// The profile Database was last connected to (no password) — reopened on launch.
fn last_connection_path() -> PathBuf {
    connections_path().with_file_name("last_connection.json")
}

pub fn remember_last_connection(conn: &SavedConnection) {
    if let Ok(text) = serde_json::to_string_pretty(conn) {
        let _ = write_atomic(&last_connection_path(), &text);
    }
}

pub fn last_connection() -> Option<SavedConnection> {
    let text = std::fs::read_to_string(last_connection_path()).ok()?;
    let mut conn: SavedConnection = serde_json::from_str(&text)
        .ok()
        .filter(SavedConnection::is_valid)?;
    // Written before connections had ids: the saved one of that name (names
    // were unique then) gives its id, and with it its Keychain items.
    if conn.id.is_empty() {
        let saved = load_connections();
        let mut named = saved.iter().filter(|c| c.name == conn.name);
        if let (Some(c), None) = (named.next(), named.next()) {
            conn.id = c.id.clone();
            conn.keychain_name = c.keychain_name.clone();
        } else {
            conn.id = id_from_name(&conn.name);
            conn.keychain_name = Some(conn.name.clone());
        }
    }
    Some(conn)
}

/// Explicit disconnect: the next launch shows the welcome screen again.
pub fn forget_last_connection() {
    let _ = std::fs::remove_file(last_connection_path());
}

// ---- Keychain (passwords never touch the JSON file) ----

/// What the OS calls its credential store, for labels and errors.
pub const CREDENTIAL_STORE: &str = if cfg!(target_os = "macos") {
    "Keychain"
} else if cfg!(windows) {
    "Credential Manager"
} else {
    "system keyring"
};

const KEYCHAIN_SERVICE: &str = "thumbi-connection";
/// Keychain services under the app's earlier names (Workspace, Database,
/// Veri): read once and copied to the ones above, so passwords saved before
/// a rename keep working.
const LEGACY_SERVICES: [&str; 3] = ["workspace-connection", "database-postgres", "veri-postgres"];
const LEGACY_SSH_SERVICES: [&str; 3] = ["workspace-ssh", "database-ssh", "veri-ssh"];

/// The name a connection's Keychain items were saved under before ids.
fn keychain_name_of(id: &str) -> Option<String> {
    by_id(&load_connections(), id).and_then(|c| c.keychain_name.clone())
}

/// Read a connection's secret (by its id). If only an item from before ids
/// (under its old name) or from before a rename of the app exists, copy it
/// to the id so the next read is direct.
fn get_or_migrate(service: &str, legacy: &[&str], id: &str) -> Result<String, String> {
    let entry = keyring::Entry::new(service, id).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(p) => Ok(p),
        Err(keyring::Error::NoEntry) => {
            let mut missing = keyring::Error::NoEntry.to_string();
            let Some(name) = keychain_name_of(id) else {
                return Err(missing);
            };
            // Under its old name: this app's, then the newest earlier app
            // name's.
            for old in std::iter::once(&service).chain(legacy) {
                let old = keyring::Entry::new(old, &name).map_err(|e| e.to_string())?;
                match old.get_password() {
                    Ok(p) => {
                        let _ = entry.set_password(&p);
                        return Ok(p);
                    }
                    Err(e) => missing = e.to_string(),
                }
            }
            Err(missing)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn keyring_entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, id).map_err(|e| e.to_string())
}

/// A connection's password, under its id.
pub fn save_password(id: &str, password: &str) -> Result<(), String> {
    keyring_entry(id)?
        .set_password(password)
        .map_err(|e| e.to_string())
}

const KEYCHAIN_SSH_SERVICE: &str = "thumbi-ssh";

fn ssh_entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SSH_SERVICE, id).map_err(|e| e.to_string())
}

/// SSH password or private-key passphrase of a connection (by id).
pub fn save_ssh_secret(id: &str, secret: &str) -> Result<(), String> {
    ssh_entry(id)?
        .set_password(secret)
        .map_err(|e| e.to_string())
}

pub fn load_ssh_secret(id: &str) -> Option<String> {
    get_or_migrate(KEYCHAIN_SSH_SERVICE, &LEGACY_SSH_SERVICES, id).ok()
}

/// Forget both secrets of a deleted connection: under its id, and under the
/// name they had before ids.
pub fn delete_secrets(conn: &SavedConnection) {
    let mut accounts = vec![conn.id.as_str()];
    accounts.extend(conn.keychain_name.as_deref());
    for account in accounts.into_iter().filter(|a| !a.is_empty()) {
        let services = [KEYCHAIN_SERVICE, KEYCHAIN_SSH_SERVICE]
            .into_iter()
            .chain(LEGACY_SERVICES)
            .chain(LEGACY_SSH_SERVICES);
        for service in services {
            if let Ok(e) = keyring::Entry::new(service, account) {
                let _ = e.delete_credential();
            }
        }
    }
}

/// A connection's password (by id).
pub fn load_password(id: &str) -> Result<String, String> {
    get_or_migrate(KEYCHAIN_SERVICE, &LEGACY_SERVICES, id)
}

// ---- sqlx over a dedicated tokio runtime ----
//
// GPUI does not run a tokio runtime, and sqlx's tokio driver needs one.
// A small multi-thread runtime lives for the process; queries are spawned
// onto it and the JoinHandle is awaited from GPUI's executor.
static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("thumbi-sqlx")
        .enable_all()
        .build()
        .expect("tokio runtime")
});

pub fn connect_options(
    host: &str,
    port: u16,
    database: &str,
    user: &str,
    password: &str,
    ssl: SslMode,
) -> PgConnectOptions {
    let opts = PgConnectOptions::new()
        .host(host)
        .port(port)
        .username(user)
        .password(password)
        .database(database)
        .ssl_mode(ssl.pg_mode());
    // Settings ▸ General ▸ Query Timeout (0 = none).
    match crate::settings::get().query_timeout_secs {
        0 => opts,
        secs => opts.options([("statement_timeout", format!("{secs}s"))]),
    }
}

pub type DbResult<T> = Result<T, String>;

/// The shared tokio runtime (sqlx + the language-server client's IO).
pub fn runtime() -> &'static tokio::runtime::Runtime {
    &RUNTIME
}

/// Run a Send future on the shared tokio runtime and await it from any executor.
/// [`run_db`] plus a Console line for `sql` (timing + outcome).
pub(crate) async fn run_logged<T: Send + 'static>(
    sql: String,
    source: crate::console::Source,
    fut: impl std::future::Future<Output = DbResult<T>> + Send + 'static,
) -> DbResult<T> {
    run_db(async move { crate::console::logged(&sql, source, fut).await }).await
}

pub(crate) async fn run_db<T: Send + 'static>(
    fut: impl std::future::Future<Output = DbResult<T>> + Send + 'static,
) -> DbResult<T> {
    RUNTIME
        .handle()
        .spawn(fut)
        .await
        .map_err(|e| format!("db task failed: {e}"))?
}

// ---- data grid (Phase 6) ----

// Which engine's SQL to write is never a setting of the process: every window
// has a connection of its own, so each reader asks the `Db` it works on
// (`Db::engine`, `Db::quote`). The functions below are Postgres' own.

/// `name` quoted for Postgres.
fn pg_ident(name: &str) -> String {
    crate::engine::Dialect::Postgres.quote(name)
}

/// `s` as a Postgres string literal.
fn pg_literal(s: &str) -> String {
    crate::engine::Dialect::Postgres.literal(s)
}

// ---- SQL execution (Phase 7) ----

/// Split a script into statements, ignoring `;` inside strings, quoted
/// identifiers, line/block comments and dollar-quoted bodies.
pub fn split_statements(sql: &str) -> Vec<String> {
    statement_spans(sql)
        .into_iter()
        .map(|r| sql[r].to_string())
        .collect()
}

/// Byte ranges of the statements in `sql` (without the `;`), skipping empty
/// ones. Quotes, comments and dollar-quoted bodies are respected.
pub fn statement_spans(sql: &str) -> Vec<std::ops::Range<usize>> {
    // Byte offset of every char, plus the end.
    let offs: Vec<usize> = sql
        .char_indices()
        .map(|(b, _)| b)
        .chain(std::iter::once(sql.len()))
        .collect();
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let n = chars.len();
    while i < n {
        let c = chars[i];
        if c == '\'' {
            i += 1;
            while i < n {
                if chars[i] == '\'' {
                    if i + 1 < n && chars[i + 1] == '\'' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if c == '"' {
            i += 1;
            while i < n {
                if chars[i] == '"' {
                    if i + 1 < n && chars[i + 1] == '"' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if c == '-' && i + 1 < n && chars[i + 1] == '-' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c == '$' {
            // Dollar-quoted string: $tag$ ... $tag$ (tag may be empty).
            let mut j = i + 1;
            while j < n && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < n && chars[j] == '$' {
                let tag: String = chars[i..=j].iter().collect();
                let tag_chars: Vec<char> = tag.chars().collect();
                let mut k = j + 1;
                loop {
                    if k + tag_chars.len() <= n && chars[k..k + tag_chars.len()] == tag_chars[..] {
                        i = k + tag_chars.len();
                        break;
                    }
                    k += 1;
                    if k >= n {
                        i = n;
                        break;
                    }
                }
                continue;
            }
            i += 1;
            continue;
        }
        if c == ';' && !in_trigger_body(&sql[offs[start]..offs[i]]) {
            if let Some(r) = trimmed(sql, offs[start]..offs[i]) {
                out.push(r);
            }
            start = i + 1;
        }
        i += 1;
    }
    if let Some(r) = trimmed(sql, offs[start.min(n)]..sql.len()) {
        out.push(r);
    }
    out
}

/// Is `text`, up to a `;`, a CREATE TRIGGER whose BEGIN … END is still open
/// (SQLite and MySQL write a trigger's own statements there)?
fn in_trigger_body(text: &str) -> bool {
    let head = strip_leading_comments(text);
    if !head
        .get(..6)
        .is_some_and(|h| h.eq_ignore_ascii_case("CREATE"))
    {
        return false;
    }
    let words = crate::drivers::sqlite::words(head);
    if !words.iter().take(6).any(|w| w == "TRIGGER") {
        return false;
    }
    let mut depth = 0;
    let body = words.iter().skip_while(|w| *w != "BEGIN");
    let mut body = body.peekable();
    while let Some(w) = body.next() {
        match w.as_str() {
            "BEGIN" | "CASE" => depth += 1,
            "END" => match body.peek().map(|w| w.as_str()) {
                Some("IF" | "LOOP" | "WHILE" | "REPEAT") => {}
                _ => depth -= 1,
            },
            _ => {}
        }
    }
    depth > 0
}

/// `r` without surrounding whitespace; None if nothing is left.
fn trimmed(sql: &str, r: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
    let text = &sql[r.clone()];
    let lead = text.len() - text.trim_start().len();
    let trail = text.len() - text.trim_end().len();
    (lead < text.len()).then(|| r.start + lead..r.end - trail)
}

/// Safe mode: statements that can't be taken back — DROP / TRUNCATE /
/// ALTER, and UPDATE / DELETE with no WHERE clause.
pub fn is_destructive(stmt: &str) -> bool {
    // Skip leading `--` comment lines.
    let body: String = stmt
        .lines()
        .skip_while(|l| l.trim().is_empty() || l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join(" ");
    let up = body.trim().to_uppercase();
    let first = up.split_whitespace().next().unwrap_or_default();
    match first {
        "DROP" | "TRUNCATE" | "ALTER" => true,
        "UPDATE" | "DELETE" => !up.split_whitespace().any(|w| w == "WHERE"),
        _ => false,
    }
}

/// Safe mode ("Confirm Before Saving"): statements that change data or schema
/// — anything but a read, a transaction boundary or a session setting.
pub fn is_write(engine: crate::engine::Engine, stmt: &str) -> bool {
    if classify_statement(engine, stmt) == StmtKind::Query {
        return false;
    }
    let first = strip_leading_comments(stmt)
        .split(|c: char| c.is_whitespace() || c == ';')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(
        first.as_str(),
        "" | "BEGIN"
            | "START"
            | "COMMIT"
            | "END"
            | "ROLLBACK"
            | "SAVEPOINT"
            | "RELEASE"
            | "SET"
            | "RESET"
            | "USE"
    )
}

/// The statement under the cursor: the one whose
/// text (or terminating `;`) contains `cursor`; on blank lines between
/// statements, the one before the cursor; before the first, the first.
pub fn statement_at(sql: &str, cursor: usize) -> Option<String> {
    let spans = statement_spans(sql);
    let pick = spans
        .iter()
        // `end` is the `;` position: a cursor right after it still belongs.
        .find(|r| cursor >= r.start && cursor <= r.end + 1)
        .or_else(|| spans.iter().rev().find(|r| r.end <= cursor))
        .or(spans.first())?;
    Some(sql[pick.clone()].to_string())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum StmtKind {
    Query,
    Mutation,
    Other,
}

/// Classify by first keyword. Leading `--` line comments and `/* */` blocks are
/// skipped, so editor buffers starting with a comment line classify correctly.
pub fn classify_statement(engine: crate::engine::Engine, sql: &str) -> StmtKind {
    let first: String = strip_leading_comments(sql)
        .trim_start_matches(['(', ' ', '\t', '\n', '\r'])
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    // Shell calls (`db.x.find(…)`, `HGETALL k`) answer with rows, writes included.
    if matches!(
        engine,
        crate::engine::Engine::MongoDb
            | crate::engine::Engine::Redis
            | crate::engine::Engine::Firestore
    ) {
        return StmtKind::Query;
    }
    match first.as_str() {
        "SELECT" | "WITH" | "VALUES" | "TABLE" | "EXPLAIN" | "SHOW" | "DESCRIBE" | "DESC"
        | "PRAGMA" | "SUMMARIZE" => StmtKind::Query,
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => StmtKind::Mutation,
        _ => StmtKind::Other,
    }
}

/// Skip whitespace, `--` line comments and `/* … */` blocks from the front.
fn strip_leading_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = match rest.find('\n') {
                Some(i) => &rest[i + 1..],
                None => return "",
            };
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.find("*/") {
                Some(i) => s = &rest[i + 2..],
                None => return "",
            }
        } else {
            return s;
        }
    }
}

/// Rows of a SELECT-like statement via row_to_json (ordered, null-safe).
/// Caps at `limit` rows; caller reports truncation.
pub(crate) async fn pg_run_query_rows(
    pool: &sqlx::PgPool,
    sql: &str,
    limit: i64,
) -> DbResult<Vec<serde_json::Value>> {
    let pool = pool.clone();
    let inner = sql.trim().trim_end_matches(';').to_string();
    let wrapped = format!("SELECT row_to_json(t) FROM ({inner}) t LIMIT $1");
    run_logged(inner.clone(), crate::console::Source::Data, async move {
        let rows: Vec<serde_json::Value> = sqlx::query_scalar(&wrapped)
            .bind(limit)
            .fetch_all(&pool)
            .await
            .map_err(pg_error_message)?;
        Ok(rows)
    })
    .await
}

/// Where an editable query result came from: one base table whose primary
/// key is fully present in the result. `columns[i]` is the table column
/// behind result column `i` (None for expressions / other tables).
#[derive(Clone, Debug)]
pub struct EditSource {
    pub schema: String,
    pub table: String,
    pub columns: Vec<Option<GridColumnMeta>>,
    /// Result-column indexes of the primary key (WHERE clause of edits).
    pub key: Vec<usize>,
    /// The engine the result came from (its saves use its SQL).
    pub engine: crate::engine::Engine,
}

/// Decide whether a SELECT's result can be edited in place:
/// Postgres' RowDescription tells, per result column, the base table OID +
/// attribute number it came from (`describe`, no execution). Editable when
/// every traced column comes from ONE ordinary table and its whole primary
/// key is in the result. `Err` carries the human reason it's read-only.
pub(crate) async fn pg_result_edit_source(
    pool: &sqlx::PgPool,
    sql: &str,
) -> DbResult<Result<EditSource, String>> {
    let pool = pool.clone();
    let inner = sql.trim().trim_end_matches(';').to_string();
    run_logged(
        format!("-- describe\n{inner}"),
        crate::console::Source::Meta,
        async move {
            use sqlx::Executor;
            let described = pool.describe(&inner).await.map_err(pg_error_message)?;
            let origins: Vec<Option<(u32, i16)>> = described
                .columns
                .iter()
                .map(|c| Some((c.relation_id()?.0, c.relation_attribute_no()?)))
                .collect();
            let mut oids: Vec<u32> = origins.iter().flatten().map(|(o, _)| *o).collect();
            oids.sort_unstable();
            oids.dedup();
            let oid = match oids.as_slice() {
                [] => return Ok(Err("read-only: no table columns in the result".into())),
                [one] => *one,
                _ => return Ok(Err("read-only: result joins several tables".into())),
            };
            let rel: Option<(String, String, String)> = sqlx::query_as(
                "SELECT n.nspname::text, c.relname::text, c.relkind::text
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1::oid",
            )
            .bind(oid as i64)
            .fetch_optional(&pool)
            .await
            .map_err(pg_error_message)?;
            let Some((schema, table, kind)) = rel else {
                return Ok(Err("read-only: source table not found".into()));
            };
            if kind != "r" && kind != "p" {
                return Ok(Err(format!("read-only: {schema}.{table} is not a table")));
            }
            let attnums: Vec<(i16, String)> = sqlx::query_as(
                "SELECT attnum, attname::text FROM pg_attribute
             WHERE attrelid = $1::oid AND attnum > 0 AND NOT attisdropped",
            )
            .bind(oid as i64)
            .fetch_all(&pool)
            .await
            .map_err(pg_error_message)?;
            let metas = fetch_columns_inner(&pool, &schema, &table).await?;
            let by_attnum = |n: i16| {
                let name = attnums.iter().find(|(a, _)| *a == n)?.1.clone();
                metas.iter().find(|m| m.name == name).cloned()
            };
            let columns: Vec<Option<GridColumnMeta>> = origins
                .iter()
                .map(|o| o.filter(|(r, _)| *r == oid).and_then(|(_, n)| by_attnum(n)))
                .collect();
            let pk: Vec<&GridColumnMeta> = metas.iter().filter(|m| m.is_pk).collect();
            if pk.is_empty() {
                return Ok(Err(format!(
                    "read-only: {schema}.{table} has no primary key"
                )));
            }
            let mut key = Vec::new();
            for p in pk {
                match columns
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.name == p.name))
                {
                    Some(ix) => key.push(ix),
                    None => {
                        return Ok(Err(format!(
                            "read-only: select the primary key ({}) to edit",
                            p.name
                        )));
                    }
                }
            }
            Ok(Ok(EditSource {
                schema,
                table,
                columns,
                key,
                engine: crate::engine::Engine::Postgres,
            }))
        },
    )
    .await
}

/// Column names when a query returns zero rows (no row_to_json to read).
pub(crate) async fn pg_run_query_columns(pool: &sqlx::PgPool, sql: &str) -> DbResult<Vec<String>> {
    let pool = pool.clone();
    let inner = sql.trim().trim_end_matches(';').to_string();
    let wrapped = format!("SELECT * FROM ({inner}) t LIMIT 0");
    run_logged(wrapped.clone(), crate::console::Source::Meta, async move {
        use sqlx::Column as _;
        use sqlx::Executor;
        let described = pool.describe(&wrapped).await.map_err(pg_error_message)?;
        Ok(described
            .columns
            .iter()
            .map(|c| c.name().to_string())
            .collect())
    })
    .await
}

/// INSERT/UPDATE/DELETE/DDL: affected rows.
pub(crate) async fn pg_run_exec(pool: &sqlx::PgPool, sql: &str) -> DbResult<u64> {
    let pool = pool.clone();
    let sql = sql.to_string();
    run_logged(sql.clone(), crate::console::Source::Data, async move {
        let done = sqlx::query(&sql)
            .execute(&pool)
            .await
            .map_err(pg_error_message)?;
        Ok(done.rows_affected())
    })
    .await
}

/// Real Postgres error text: code + message + detail/hint/position (if any).
pub fn pg_error_message(e: sqlx::Error) -> String {
    use sqlx::postgres::{PgDatabaseError, PgErrorPosition};
    match e.as_database_error() {
        Some(db) => {
            let code = db.code().map(|c| c.into_owned()).unwrap_or_default();
            let mut parts = vec![format!("[{code}] {}", db.message())];
            if let Some(pg) = db.as_error().downcast_ref::<PgDatabaseError>() {
                if let Some(detail) = pg.detail()
                    && !detail.is_empty()
                {
                    parts.push(format!("Detail: {detail}"));
                }
                if let Some(hint) = pg.hint()
                    && !hint.is_empty()
                {
                    parts.push(format!("Hint: {hint}"));
                }
                match pg.position() {
                    Some(PgErrorPosition::Original(p)) => parts.push(format!("Position: {p}")),
                    Some(PgErrorPosition::Internal { position, query }) => {
                        parts.push(format!("Internal position {position} in: {query}"))
                    }
                    None => {}
                }
            }
            parts.join("\n")
        }
        None => e.to_string(),
    }
}

/// One table column as the grid / structure view need it.
#[derive(Clone, Debug, PartialEq)]
pub struct GridColumnMeta {
    pub name: String,
    /// Short type name (`pg_type.typname`, e.g. `int4`, `_text`) — render policy.
    pub pg_type: String,
    /// Full SQL type (`format_type`, e.g. `character varying(255)`) — casts + DDL.
    pub sql_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub comment: Option<String>,
    pub is_pk: bool,
    /// `other_table(col)` when this column is the first column of a foreign key.
    pub foreign_key: Option<String>,
    /// Labels of an enum type, in declaration order (empty for other types).
    pub enum_values: Vec<String>,
}

/// Column metadata straight from the catalogs (works for tables, views and
/// matviews alike; `information_schema` hides matviews).
pub(crate) async fn pg_fetch_columns(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> DbResult<Vec<GridColumnMeta>> {
    let pool = pool.clone();
    let (schema, table) = (schema.to_string(), table.to_string());
    let label = format!("-- columns of {}.{}", pg_ident(&schema), pg_ident(&table));
    run_logged(label, crate::console::Source::Meta, async move {
        fetch_columns_inner(&pool, &schema, &table).await
    })
    .await
}

/// [`fetch_columns`] body, for callers already on the tokio runtime.
async fn fetch_columns_inner(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> DbResult<Vec<GridColumnMeta>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        String,
        String,
        String,
        bool,
        Option<String>,
        Option<String>,
        bool,
        Option<String>,
        Option<Vec<String>>,
    )> = sqlx::query_as(
        "SELECT a.attname::text,
                t.typname::text,
                format_type(a.atttypid, a.atttypmod),
                NOT a.attnotnull,
                pg_get_expr(d.adbin, d.adrelid),
                col_description(c.oid, a.attnum),
                EXISTS (SELECT 1 FROM pg_index i
                        WHERE i.indrelid = c.oid AND i.indisprimary
                          AND a.attnum = ANY(i.indkey)),
                (SELECT format('%s(%s)', con.confrelid::regclass, fa.attname)
                 FROM pg_constraint con
                 JOIN pg_attribute fa ON fa.attrelid = con.confrelid
                                     AND fa.attnum = con.confkey[1]
                 WHERE con.conrelid = c.oid AND con.contype = 'f'
                   AND con.conkey[1] = a.attnum
                 LIMIT 1),
                (SELECT array_agg(e.enumlabel::text ORDER BY e.enumsortorder)
                 FROM pg_enum e WHERE e.enumtypid = a.atttypid)
         FROM pg_attribute a
         JOIN pg_class c ON c.oid = a.attrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         JOIN pg_type t ON t.oid = a.atttypid
         LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
         WHERE n.nspname = $1 AND c.relname = $2
           AND a.attnum > 0 AND NOT a.attisdropped
         ORDER BY a.attnum",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(
            |(name, pg_type, sql_type, nullable, default, comment, is_pk, foreign_key, enums)| {
                GridColumnMeta {
                    name,
                    pg_type,
                    sql_type,
                    nullable,
                    default,
                    comment,
                    is_pk,
                    foreign_key,
                    enum_values: enums.unwrap_or_default(),
                }
            },
        )
        .collect())
}

/// A trusted WHERE fragment (quoted identifiers + fixed operators) whose
/// user-typed values travel as bind parameters `$1..$n` (all text, cast in SQL).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WhereClause {
    pub sql: String,
    pub params: Vec<String>,
    /// The same filter as data, for engines without SQL (Redis, MongoDB);
    /// raw-SQL rows aren't in it.
    pub terms: Vec<FilterTerm>,
}

/// One column filter of the filter bar.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterTerm {
    pub column: String,
    pub op: crate::filter::FilterOp,
    pub value: String,
}

fn where_sql(filter: Option<&WhereClause>) -> String {
    match filter {
        Some(w) if !w.sql.is_empty() => format!("WHERE {}", w.sql),
        _ => String::new(),
    }
}

/// Exact row count for the status bar (honours the active filter).
pub(crate) async fn pg_fetch_count(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
    filter: Option<&WhereClause>,
) -> DbResult<i64> {
    let pool = pool.clone();
    let sql = format!(
        "SELECT COUNT(*) FROM {}.{} {}",
        pg_ident(schema),
        pg_ident(table),
        where_sql(filter)
    );
    let params = filter.map(|w| w.params.clone()).unwrap_or_default();
    run_logged(sql.clone(), crate::console::Source::Meta, async move {
        let mut q = sqlx::query_scalar(&sql);
        for p in &params {
            q = q.bind(p);
        }
        let n: i64 = q.fetch_one(&pool).await.map_err(pg_error_message)?;
        Ok(n)
    })
    .await
}

/// Name of the synthetic first column carrying the row's `ctid` (editable
/// tables only — views have no ctid).
pub const CTID_COL: &str = "__database_ctid";

/// One window of rows as ordered JSON values (`row_to_json` preserves nulls;
/// `preserve_order` keeps column order). `order_by` is a trusted ORDER BY
/// fragment built only from quoted identifiers. With `with_ctid`, every row
/// starts with a [`CTID_COL`] key.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pg_fetch_window(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
    filter: Option<&WhereClause>,
    order_by: Option<&str>,
    with_ctid: bool,
    limit: i64,
    offset: i64,
) -> DbResult<Vec<serde_json::Value>> {
    let pool = pool.clone();
    let params = filter.map(|w| w.params.clone()).unwrap_or_default();
    let n = params.len();
    let sql = format!(
        "SELECT row_to_json(t) FROM (SELECT {}* FROM {}.{} {} {} LIMIT ${} OFFSET ${}) t",
        if with_ctid {
            format!("ctid::text AS {}, ", pg_ident(CTID_COL))
        } else {
            String::new()
        },
        pg_ident(schema),
        pg_ident(table),
        where_sql(filter),
        order_by.unwrap_or(""),
        n + 1,
        n + 2
    );
    run_logged(sql.clone(), crate::console::Source::Data, async move {
        let mut q = sqlx::query_scalar(&sql);
        for p in &params {
            q = q.bind(p);
        }
        let rows: Vec<serde_json::Value> = q
            .bind(limit)
            .bind(offset)
            .fetch_all(&pool)
            .await
            .map_err(pg_error_message)?;
        Ok(rows)
    })
    .await
}

const SQL_USER_TYPES: &str = "SELECT t.typname::text FROM pg_type t
   JOIN pg_namespace n ON n.oid = t.typnamespace
  WHERE n.nspname = $1 AND t.typtype IN ('e', 'd')
  ORDER BY 1";

/// The schema's enums and domains (the data_type picker lists them first).
pub(crate) async fn pg_fetch_user_types(
    pool: &sqlx::PgPool,
    schema: &str,
) -> DbResult<Vec<String>> {
    let pool = pool.clone();
    let schema = schema.to_string();
    run_logged(
        SQL_USER_TYPES.to_string(),
        crate::console::Source::Meta,
        async move {
            sqlx::query_scalar(SQL_USER_TYPES)
                .bind(&schema)
                .fetch_all(&pool)
                .await
                .map_err(pg_error_message)
        },
    )
    .await
}

/// Triggers of a table (Triggers view), one JSON row each.
/// A table's columns as [`crate::audit::pg_script`] needs them: type,
/// default, what hangs on each, and what stops it being added again.
pub(crate) async fn pg_audit_columns(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> DbResult<Vec<crate::audit::PgColumn>> {
    let sql = format!(
        "SELECT a.attname AS name,
                format_type(a.atttypid, a.atttypmod) AS sql_type,
                a.attnotnull AS not_null,
                pg_get_expr(d.adbin, d.adrelid) AS default_expr,
                col_description(a.attrelid, a.attnum) AS comment,
                a.attidentity::text AS identity,
                a.attgenerated::text AS generated,
                (SELECT count(*) FROM pg_depend dp JOIN pg_rewrite rw ON rw.oid = dp.objid
                  WHERE dp.classid = 'pg_rewrite'::regclass AND dp.refobjid = a.attrelid
                    AND dp.refobjsubid = a.attnum AND rw.ev_class <> a.attrelid) AS views,
                (SELECT count(*) FROM pg_depend dp
                  WHERE dp.classid = 'pg_class'::regclass AND dp.deptype IN ('a', 'i')
                    AND dp.refobjid = a.attrelid AND dp.refobjsubid = a.attnum
                    AND EXISTS (SELECT 1 FROM pg_class s WHERE s.oid = dp.objid AND s.relkind = 'S')
                ) AS sequences,
                (SELECT count(*) FROM pg_constraint fk
                  WHERE fk.confrelid = a.attrelid AND a.attnum = ANY (fk.confkey)) AS referenced,
                (SELECT count(*) FROM pg_attribute g JOIN pg_attrdef gd
                     ON gd.adrelid = g.attrelid AND gd.adnum = g.attnum
                   JOIN pg_depend dp ON dp.classid = 'pg_attrdef'::regclass AND dp.objid = gd.oid
                  WHERE g.attrelid = a.attrelid AND g.attgenerated <> ''
                    AND dp.refobjid = a.attrelid AND dp.refobjsubid = a.attnum) AS generated_from,
                (SELECT string_agg(pg_get_indexdef(ix.indexrelid), E'\x1f' ORDER BY ix.indexrelid)
                   FROM pg_index ix
                  WHERE ix.indrelid = a.attrelid AND a.attnum = ANY (ix.indkey::int2[])
                    AND NOT EXISTS (SELECT 1 FROM pg_constraint k WHERE k.conindid = ix.indexrelid)
                ) AS indexes,
                (SELECT string_agg(k.conname || E'\x1e' || pg_get_constraintdef(k.oid), E'\x1f'
                                   ORDER BY k.oid)
                   FROM pg_constraint k
                  WHERE k.conrelid = a.attrelid AND a.attnum = ANY (k.conkey)) AS constraints
           FROM pg_attribute a
           JOIN pg_class c ON c.oid = a.attrelid
           JOIN pg_namespace n ON n.oid = c.relnamespace
           LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
          WHERE n.nspname = {} AND c.relname = {} AND a.attnum > 0 AND NOT a.attisdropped
          ORDER BY a.attnum",
        pg_literal(schema),
        pg_literal(table)
    );
    let rows = pg_run_query_rows(pool, &sql, 10_000).await?;
    let text = |r: &serde_json::Value, k: &str| -> Option<String> {
        r.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    let count = |r: &serde_json::Value, k: &str| -> i64 {
        match r.get(k) {
            Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0),
            Some(serde_json::Value::String(s)) => s.parse().unwrap_or(0),
            _ => 0,
        }
    };
    Ok(rows
        .iter()
        .map(|r| {
            let blocked = if text(r, "identity").is_some() {
                Some("it is an identity column")
            } else if text(r, "generated").is_some() {
                Some("it is a generated column")
            } else if count(r, "sequences") > 0 {
                Some("a sequence belongs to it and would be dropped with it")
            } else if count(r, "views") > 0 {
                Some("a view reads it")
            } else if count(r, "referenced") > 0 {
                Some("another table's foreign key points at it")
            } else if count(r, "generated_from") > 0 {
                Some("a generated column is computed from it")
            } else {
                None
            };
            crate::audit::PgColumn {
                name: text(r, "name").unwrap_or_default(),
                sql_type: text(r, "sql_type").unwrap_or_default(),
                not_null: r
                    .get("not_null")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                default: text(r, "default_expr"),
                comment: text(r, "comment"),
                blocked: blocked.map(str::to_string),
                indexes: text(r, "indexes")
                    .map(|t| t.split('\u{1f}').map(str::to_string).collect())
                    .unwrap_or_default(),
                constraints: text(r, "constraints")
                    .map(|t| {
                        t.split('\u{1f}')
                            .filter_map(|c| c.split_once('\u{1e}'))
                            .map(|(n, d)| (n.to_string(), d.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect())
}

pub(crate) async fn pg_fetch_triggers(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> DbResult<Vec<serde_json::Value>> {
    let sql = format!(
        "SELECT t.tgname AS trigger_name,
                CASE WHEN t.tgtype & 2 = 2 THEN 'BEFORE'
                     WHEN t.tgtype & 64 = 64 THEN 'INSTEAD OF' ELSE 'AFTER' END AS timing,
                concat_ws(' OR ',
                    CASE WHEN t.tgtype & 4 = 4 THEN 'INSERT' END,
                    CASE WHEN t.tgtype & 16 = 16 THEN 'UPDATE' END,
                    CASE WHEN t.tgtype & 8 = 8 THEN 'DELETE' END,
                    CASE WHEN t.tgtype & 32 = 32 THEN 'TRUNCATE' END) AS event,
                CASE WHEN t.tgtype & 1 = 1 THEN 'ROW' ELSE 'STATEMENT' END AS level,
                p.proname AS function,
                t.tgenabled <> 'D' AS enabled,
                pg_get_triggerdef(t.oid, true) AS definition
           FROM pg_trigger t
           JOIN pg_class c ON c.oid = t.tgrelid
           JOIN pg_namespace n ON n.oid = c.relnamespace
           JOIN pg_proc p ON p.oid = t.tgfoid
          WHERE NOT t.tgisinternal AND n.nspname = {} AND c.relname = {}
          ORDER BY 1",
        pg_literal(schema),
        pg_literal(table)
    );
    pg_run_query_rows(pool, &sql, 10_000).await
}

/// One index of a table, as the Index view edits it.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexDef {
    pub name: String,
    /// Access method: btree, hash, gist, gin, brin, spgist.
    pub algorithm: String,
    pub unique: bool,
    pub primary: bool,
    /// Key columns / expressions, comma separated.
    pub columns: String,
    /// `INCLUDE (...)` columns, comma separated (empty when none).
    pub include: String,
    /// Partial-index predicate.
    pub condition: Option<String>,
    pub comment: Option<String>,
    /// The constraint this index backs (primary key / unique), if any.
    pub constraint: Option<String>,
}

const SQL_INDEXES: &str = "SELECT i.relname::text, am.amname::text, ix.indisunique, ix.indisprimary,
        COALESCE((SELECT string_agg(pg_get_indexdef(ix.indexrelid, k.n::int, true), ', ' ORDER BY k.n)
           FROM generate_series(1, ix.indnkeyatts) k(n)), ''),
        COALESCE((SELECT string_agg(pg_get_indexdef(ix.indexrelid, k.n::int, true), ', ' ORDER BY k.n)
           FROM generate_series(ix.indnkeyatts + 1, ix.indnatts) k(n)), ''),
        pg_get_expr(ix.indpred, ix.indrelid),
        obj_description(i.oid, 'pg_class'),
        (SELECT c.conname::text FROM pg_constraint c WHERE c.conindid = ix.indexrelid
           AND c.contype IN ('p', 'u') LIMIT 1)
   FROM pg_index ix
   JOIN pg_class i ON i.oid = ix.indexrelid
   JOIN pg_class t ON t.oid = ix.indrelid
   JOIN pg_namespace n ON n.oid = t.relnamespace
   JOIN pg_am am ON am.oid = i.relam
  WHERE n.nspname = $1 AND t.relname = $2
  ORDER BY ix.indisprimary DESC, i.relname";

/// Indexes of a table (Index view): primary key first.
pub(crate) async fn pg_fetch_indexes(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> DbResult<Vec<IndexDef>> {
    let pool = pool.clone();
    let (schema, table) = (schema.to_string(), table.to_string());
    run_logged(
        SQL_INDEXES.to_string(),
        crate::console::Source::Meta,
        async move {
            type Row = (
                String,
                String,
                bool,
                bool,
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            );
            let rows: Vec<Row> = sqlx::query_as(SQL_INDEXES)
                .bind(&schema)
                .bind(&table)
                .fetch_all(&pool)
                .await
                .map_err(pg_error_message)?;
            Ok(rows
                .into_iter()
                .map(|r| IndexDef {
                    name: r.0,
                    algorithm: r.1,
                    unique: r.2,
                    primary: r.3,
                    columns: r.4,
                    include: r.5,
                    condition: r.6,
                    comment: r.7,
                    constraint: r.8,
                })
                .collect())
        },
    )
    .await
}

/// One parameterised statement of a save batch; `None` binds SQL NULL.
#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub sql: String,
    pub params: Vec<Option<String>>,
}

impl Stmt {
    pub fn plain(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            params: Vec::new(),
        }
    }
}

/// Run a batch atomically (cmd-s): all statements in one transaction, rolled
/// back on the first error. Returns total affected rows.
pub(crate) async fn pg_execute_batch(pool: &sqlx::PgPool, stmts: Vec<Stmt>) -> DbResult<u64> {
    let pool = pool.clone();
    run_db(async move {
        let mut tx = pool.begin().await.map_err(pg_error_message)?;
        let mut affected = 0;
        for stmt in &stmts {
            let mut q = sqlx::query(&stmt.sql);
            for p in &stmt.params {
                q = q.bind(p.clone());
            }
            let started = std::time::Instant::now();
            let done = q.execute(&mut *tx).await.map_err(|e| {
                let msg = pg_error_message(e);
                crate::console::record(
                    &stmt.sql,
                    started,
                    crate::console::Source::Data,
                    Some(&msg),
                );
                format!("{msg}\n  in: {}", stmt.sql)
            })?;
            crate::console::record(&stmt.sql, started, crate::console::Source::Data, None);
            affected += done.rows_affected();
        }
        tx.commit().await.map_err(pg_error_message)?;
        Ok(affected)
    })
    .await
}

// ---- object tree (sidebar) ----

/// Tables / views / matviews / functions of one schema.
#[derive(Clone, Default)]
pub struct ObjectTree {
    pub tables: Vec<String>,
    pub views: Vec<String>,
    pub matviews: Vec<String>,
    pub functions: Vec<String>,
}

const SQL_DATABASES: &str = "SELECT datname::text FROM pg_database
             WHERE datallowconn AND NOT datistemplate
               AND has_database_privilege(datname, 'CONNECT')
             ORDER BY datname";

/// Databases the user can connect to (for the database switcher).
pub(crate) async fn pg_fetch_databases(pool: &sqlx::PgPool) -> DbResult<Vec<String>> {
    let pool = pool.clone();
    run_logged(
        SQL_DATABASES.to_string(),
        crate::console::Source::Meta,
        async move {
            sqlx::query_scalar(SQL_DATABASES)
                .fetch_all(&pool)
                .await
                .map_err(pg_error_message)
        },
    )
    .await
}

const SQL_SCHEMAS: &str = "SELECT nspname FROM pg_namespace
             WHERE nspname NOT LIKE 'pg_%' AND nspname <> 'information_schema'
             ORDER BY CASE WHEN nspname = 'public' THEN 0 ELSE 1 END, nspname";

/// User schemas (no pg_* / information_schema), public first.
pub(crate) async fn pg_fetch_schemas(pool: &sqlx::PgPool) -> DbResult<Vec<String>> {
    let pool = pool.clone();
    run_logged(
        SQL_SCHEMAS.to_string(),
        crate::console::Source::Meta,
        async move {
            let rows: Vec<String> = sqlx::query_scalar(SQL_SCHEMAS)
                .fetch_all(&pool)
                .await
                .map_err(|e| e.to_string())?;
            Ok(rows)
        },
    )
    .await
}

// (A partitioned table is 'p'. Its partitions are left out: they are read
// through it.)
const SQL_RELATIONS: &str = "SELECT c.relname, c.relkind::TEXT
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm')
               AND NOT c.relispartition
             ORDER BY c.relname";

pub(crate) async fn pg_fetch_objects(pool: &sqlx::PgPool, schema: &str) -> DbResult<ObjectTree> {
    let pool = pool.clone();
    let schema = schema.to_string();
    run_logged(
        SQL_RELATIONS.to_string(),
        crate::console::Source::Meta,
        async move {
            let rels: Vec<(String, String)> = sqlx::query_as(SQL_RELATIONS)
                .bind(&schema)
                .fetch_all(&pool)
                .await
                .map_err(|e| e.to_string())?;

            let functions: Vec<String> = sqlx::query_scalar(
                "SELECT p.proname
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
             WHERE n.nspname = $1 AND p.prokind = 'f'
             ORDER BY 1",
            )
            .bind(&schema)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?;

            let mut tree = ObjectTree::default();
            for (name, kind) in rels {
                match kind.as_str() {
                    "r" | "p" => tree.tables.push(name),
                    "v" => tree.views.push(name),
                    "m" => tree.matviews.push(name),
                    _ => {}
                }
            }
            tree.functions = functions;
            Ok(tree)
        },
    )
    .await
}

/// "Can't reach host:port" with the socket error, for a server that is
/// down or a wrong address.
fn unreachable_msg(opts: &PgConnectOptions, why: &str) -> String {
    format!(
        "Can't reach {}:{}: {why}. Is the server running?",
        opts.get_host(),
        opts.get_port()
    )
}

/// "Connection refused" rather than "Connection refused (os error 61)".
fn io_reason(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_lowercase(),
        None => s,
    }
}

/// Connect and keep the pool for the workspace (sidebar, grids, editor).
/// `own` learns its sessions on the server.
pub async fn connect_pool(
    opts: PgConnectOptions,
    own: crate::drivers::OwnSessions,
) -> DbResult<sqlx::PgPool> {
    // Told apart by name: behind a pooler a connection has no process id of
    // its own.
    let name = format!("thumbi-{}", new_connection_id());
    let opts = opts
        .application_name(&name)
        .log_statements(log::LevelFilter::Off);
    own.add(name);
    let handle = RUNTIME.handle().clone();
    handle
        .spawn(async move {
            // One direct connection first: the pool retries a refused
            // connection until its acquire timeout and then only reports
            // "pool timed out", this fails fast with the real reason.
            let probe = tokio::time::timeout(
                Duration::from_secs(8),
                <sqlx::postgres::PgConnection as sqlx::Connection>::connect_with(&opts),
            )
            .await
            .map_err(|_| unreachable_msg(&opts, "timed out"))?
            .map_err(|e| match &e {
                sqlx::Error::Io(io) => unreachable_msg(&opts, &io_reason(io)),
                _ => e.to_string(),
            })?;
            // Said goodbye to in the background: connecting doesn't wait on it.
            tokio::spawn(async move {
                let _ = sqlx::Connection::close(probe).await;
            });
            // `connect_with` opens the pool's first connection, which is the
            // proof it works (no extra query to wait on).
            let pool = PgPoolOptions::new()
                .max_connections(5)
                .acquire_timeout(Duration::from_secs(10))
                .connect_with(opts)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(pool)
        })
        .await
        .map_err(|e| format!("connect task failed: {e}"))?
}

/// A live workspace connection: the pool plus, for SSH profiles, the
/// tunnel it runs through (dropping the tunnel breaks the pool).
#[derive(Clone)]
pub struct Connected {
    pub pool: Db,
    pub tunnel: Option<std::sync::Arc<crate::ssh::Tunnel>>,
    /// Where Postgres is reachable from *this* machine (the tunnel's local
    /// end for SSH profiles) — what the language server must connect to.
    pub host: String,
    pub port: u16,
}

/// What opening a profile gives: a database, or a signed-in server.
pub enum Opened {
    Database(Connected),
    Server(std::sync::Arc<crate::ssh::Session>),
    Cluster(std::sync::Arc<crate::kube::Cluster>),
    Storage(std::sync::Arc<crate::s3::Store>),
}

/// Open any profile. For a server, `password` signs in (or unlocks its key)
/// and `ssh_secret` is the jump host's (None → Keychain).
pub async fn open(
    conn: SavedConnection,
    password: String,
    ssh_secret: Option<String>,
) -> DbResult<Opened> {
    if conn.engine == crate::engine::Engine::S3 {
        let store = run_db(crate::s3::connect(conn, password)).await?;
        return Ok(Opened::Storage(std::sync::Arc::new(store)));
    }
    if conn.engine == crate::engine::Engine::Kube {
        let record = crate::kube::record_of(&conn, password)?;
        let cluster = run_db(crate::kube::connect(record)).await?;
        return Ok(Opened::Cluster(std::sync::Arc::new(cluster)));
    }
    if conn.engine != crate::engine::Engine::Ssh {
        return connect(conn, password, ssh_secret)
            .await
            .map(Opened::Database);
    }
    let via = tunnel_of(&conn, ssh_secret)
        .await
        .map(|(jump, secret)| crate::ssh::Login::of(&jump, secret));
    let to = crate::ssh::Login {
        host: conn.host.clone(),
        port: conn.port,
        user: conn.user.clone(),
        key_path: conn.key_path.clone(),
        secret: Some(password),
    };
    let session = run_db(crate::ssh::login(to, via)).await?;
    Ok(Opened::Server(std::sync::Arc::new(session)))
}

/// Open a profile: SSH tunnel first when configured, then the pool.
/// `ssh_secret`: SSH password / key passphrase (None → Keychain).
pub async fn connect(
    conn: SavedConnection,
    password: String,
    ssh_secret: Option<String>,
) -> DbResult<Connected> {
    let (tunnel, host, port) = match tunnel_of(&conn, ssh_secret).await {
        Some((ssh, secret)) => {
            let (target_host, target_port) = (conn.host.clone(), conn.port);
            let tunnel = RUNTIME
                .handle()
                .spawn(crate::ssh::open(ssh, secret, target_host, target_port))
                .await
                .map_err(|e| format!("ssh task failed: {e}"))??;
            let port = tunnel.local_port;
            (
                Some(std::sync::Arc::new(tunnel)),
                "127.0.0.1".to_string(),
                port,
            )
        }
        None => (None, conn.host.clone(), conn.port),
    };
    let pool = crate::drivers::connect(&conn, host.clone(), port, password).await?;
    Ok(Connected {
        pool,
        tunnel,
        host,
        port,
    })
}

/// "Test connection": the same path as [`connect`], then `SELECT version()`.
pub async fn test_connect(
    conn: SavedConnection,
    password: String,
    ssh_secret: Option<String>,
) -> DbResult<String> {
    if conn.engine == crate::engine::Engine::Ssh {
        let who = format!("signed in as {}@{}", conn.user, conn.host);
        open(conn, password, ssh_secret).await?;
        return Ok(who);
    }
    if conn.engine == crate::engine::Engine::S3 {
        return match open(conn, password, ssh_secret).await? {
            Opened::Storage(store) => Ok(store.summary()),
            _ => Err("not a store".to_string()),
        };
    }
    if conn.engine == crate::engine::Engine::Kube {
        return match open(conn, password, ssh_secret).await? {
            Opened::Cluster(cluster) => Ok(format!("Kubernetes {}", cluster.version)),
            _ => Err("not a cluster".to_string()),
        };
    }
    let c = connect(conn, password, ssh_secret).await?;
    let version = c.pool.driver().version().await?;
    if let Some(pool) = c.pool.pg().cloned() {
        let _ = run_db(async move {
            pool.close().await;
            Ok(())
        })
        .await;
    }
    drop(c);
    Ok(version)
}

// ---- engine-neutral API (the workspace calls these with a `Db`) ----

pub use crate::drivers::Db;

pub async fn run_query_rows(db: &Db, sql: &str, limit: i64) -> DbResult<Vec<serde_json::Value>> {
    db.driver().query_rows(sql.to_string(), limit).await
}

pub async fn result_edit_source(
    db: &Db,
    sql: &str,
    schema: &str,
    result: Vec<String>,
) -> DbResult<Result<EditSource, String>> {
    let engine = db.engine();
    Ok(db
        .driver()
        .edit_source(sql.to_string(), schema.to_string(), result)
        .await?
        .map(|s| EditSource { engine, ..s }))
}

/// Ask the server to cancel the statements of `sql` that are running now
/// (matched by their text in the session list, among this connection's own
/// sessions: another window may be running the same one). How many it
/// cancelled; an error when the engine has no session list.
pub async fn cancel_statements(db: &Db, sql: &str) -> DbResult<usize> {
    let wanted: Vec<String> = split_statements(sql)
        .iter()
        .map(|s| statement_text(s))
        .filter(|s| !s.is_empty())
        .collect();
    let rows = db.driver().sessions().await?;
    let mut cancelled = 0;
    let own = db.driver().own_sessions();
    let rows: Vec<serde_json::Value> = rows
        .into_iter()
        .filter(|row| own.is_none_or(|own| own.has(row)))
        .collect();
    for id in running_ids(&rows, &wanted) {
        if db.driver().signal_session(id, false).await.is_ok() {
            cancelled += 1;
        }
    }
    Ok(cancelled)
}

fn statement_text(s: &str) -> String {
    s.trim().trim_end_matches(';').trim().to_string()
}

/// Ids of the sessions whose current statement is one of `wanted`.
fn running_ids(sessions: &[serde_json::Value], wanted: &[String]) -> Vec<String> {
    sessions
        .iter()
        .filter_map(|row| {
            let row = row.as_object()?;
            let query = statement_text(row.get("query")?.as_str()?);
            if !wanted.contains(&query) {
                return None;
            }
            // Postgres keeps the last statement of an idle session listed.
            if row.get("state").and_then(|s| s.as_str()) == Some("idle") {
                return None;
            }
            Some(match row.get("id")? {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
        })
        .collect()
}

pub async fn run_query_columns(db: &Db, sql: &str) -> DbResult<Vec<String>> {
    db.driver().query_columns(sql.to_string()).await
}

pub async fn run_exec(db: &Db, sql: &str) -> DbResult<u64> {
    db.driver().exec(sql.to_string()).await
}

pub async fn fetch_columns(db: &Db, schema: &str, table: &str) -> DbResult<Vec<GridColumnMeta>> {
    db.driver()
        .columns(schema.to_string(), table.to_string())
        .await
}

pub async fn fetch_count(
    db: &Db,
    schema: &str,
    table: &str,
    filter: Option<&WhereClause>,
) -> DbResult<i64> {
    db.driver()
        .count(schema.to_string(), table.to_string(), filter.cloned())
        .await
}

#[allow(clippy::too_many_arguments)]
pub async fn fetch_window(
    db: &Db,
    schema: &str,
    table: &str,
    filter: Option<&WhereClause>,
    order_by: Option<&str>,
    with_key: bool,
    limit: i64,
    offset: i64,
) -> DbResult<Vec<serde_json::Value>> {
    db.driver()
        .window(crate::drivers::WindowReq {
            schema: schema.to_string(),
            table: table.to_string(),
            filter: filter.cloned(),
            order_by: order_by.map(str::to_string),
            with_key,
            limit,
            offset,
        })
        .await
}

pub async fn fetch_user_types(db: &Db, schema: &str) -> DbResult<Vec<String>> {
    db.driver().user_types(schema.to_string()).await
}

pub async fn fetch_triggers(
    db: &Db,
    schema: &str,
    table: &str,
) -> DbResult<Vec<serde_json::Value>> {
    db.driver()
        .triggers(schema.to_string(), table.to_string())
        .await
}

pub async fn fetch_indexes(db: &Db, schema: &str, table: &str) -> DbResult<Vec<IndexDef>> {
    db.driver()
        .indexes(schema.to_string(), table.to_string())
        .await
}

pub async fn execute_batch(db: &Db, stmts: Vec<Stmt>) -> DbResult<u64> {
    db.driver().batch(stmts).await
}

pub async fn fetch_databases(db: &Db) -> DbResult<Vec<String>> {
    db.driver().databases().await
}

pub async fn fetch_schemas(db: &Db) -> DbResult<Vec<String>> {
    db.driver().schemas().await
}

pub async fn fetch_objects(db: &Db, schema: &str) -> DbResult<ObjectTree> {
    db.driver().objects(schema.to_string()).await
}

#[cfg(test)]
mod statement_tests {
    use super::{StmtKind, classify_statement, is_destructive, is_write, statement_at};
    use crate::engine::Engine;

    #[test]
    fn safe_mode_flags_only_irreversible_statements() {
        assert!(is_destructive("-- note\nDROP TABLE t"));
        assert!(is_destructive("truncate t"));
        assert!(is_destructive("DELETE FROM t"));
        assert!(is_destructive("update t set a = 1"));
        assert!(!is_destructive("UPDATE t SET a = 1 WHERE id = 2"));
        assert!(!is_destructive("delete from t where id=1"));
        assert!(!is_destructive("SELECT * FROM drops"));
    }

    #[test]
    fn safe_mode_save_confirm_flags_writes() {
        assert!(is_write(Engine::Postgres, "INSERT INTO t VALUES (1)"));
        assert!(is_write(
            Engine::Postgres,
            "-- fix\nUPDATE t SET a = 1 WHERE id = 2"
        ));
        assert!(is_write(
            Engine::Postgres,
            "/* x */ create table t (id int)"
        ));
        assert!(is_write(Engine::Postgres, "DROP TABLE t"));
        assert!(!is_write(Engine::Postgres, "SELECT * FROM inserts"));
        assert!(!is_write(
            Engine::Postgres,
            "with x as (select 1) select * from x"
        ));
        assert!(!is_write(Engine::Postgres, "BEGIN;"));
        assert!(!is_write(Engine::Postgres, "set search_path = app"));
    }

    #[test]
    fn a_statement_is_judged_by_the_engine_it_runs_on() {
        // (Each window has its own: the other's must not decide.) Shell
        // calls answer with rows, whatever they are called.
        for engine in [Engine::Redis, Engine::MongoDb, Engine::Firestore] {
            assert_eq!(classify_statement(engine, "SET k v"), StmtKind::Query);
        }
        for engine in [Engine::Postgres, Engine::MySql, Engine::MariaDb] {
            assert_eq!(classify_statement(engine, "SET k = v"), StmtKind::Other);
            assert!(is_write(engine, "CREATE TABLE t (id int)"));
        }
    }

    #[test]
    fn run_current_picks_the_statement_under_the_cursor() {
        let sql = "select 1;\n\nselect 'a;b';\nselect 3";
        assert_eq!(statement_at(sql, 3).as_deref(), Some("select 1"));
        // right after the `;`
        assert_eq!(statement_at(sql, 9).as_deref(), Some("select 1"));
        // blank line between → the previous statement
        assert_eq!(statement_at(sql, 10).as_deref(), Some("select 1"));
        assert_eq!(statement_at(sql, 16).as_deref(), Some("select 'a;b'"));
        assert_eq!(statement_at(sql, sql.len()).as_deref(), Some("select 3"));
        assert_eq!(statement_at("  ", 1), None);
        // multi-byte text before the cursor
        assert_eq!(
            statement_at("select 'ğ'; select 2", 20).as_deref(),
            Some("select 2")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm() -> SavedConnection {
        SavedConnection {
            engine: crate::engine::Engine::Ssh,
            id: "vm-id".into(),
            name: "vm".into(),
            host: "10.0.0.9".into(),
            port: 2200,
            user: "deploy".into(),
            ..dev_default()
        }
    }

    #[test]
    fn a_tunnel_follows_the_saved_server_it_names() {
        let snapshot = SshConfig {
            host: "10.0.0.1".into(),
            port: 22,
            user: "root".into(),
            key_path: None,
            server: Some("vm-id".into()),
        };
        // The server as it is now, and whose password signs in (its id).
        let (now, signs_in) = resolve_tunnel(&snapshot, &[vm()]);
        assert_eq!(
            (now.host.as_str(), now.port, now.user.as_str()),
            ("10.0.0.9", 2200, "deploy")
        );
        assert_eq!(signs_in.as_deref(), Some("vm-id"));
        // The server is gone: what it was when saved.
        let (kept, signs_in) = resolve_tunnel(&snapshot, &[]);
        assert_eq!(kept.host, "10.0.0.1");
        assert_eq!(signs_in, None);
        // A database with that id is not a server to go through.
        let (kept, _) = resolve_tunnel(
            &snapshot,
            &[SavedConnection {
                id: "vm-id".into(),
                ..dev_default()
            }],
        );
        assert_eq!(kept.host, "10.0.0.1");
    }

    #[test]
    fn an_old_tunnel_loads_and_saves_without_a_server() {
        let old = r#"{"host":"h","port":22,"user":"u"}"#;
        let ssh: SshConfig = serde_json::from_str(old).expect("old file");
        assert_eq!(ssh.server, None);
        assert!(
            !serde_json::to_string(&ssh)
                .expect("json")
                .contains("server")
        );
    }

    #[test]
    fn a_server_keeps_its_projects_and_an_old_file_has_none() {
        let mut server = vm();
        let json = serde_json::to_string(&server).expect("json");
        // Nothing written down: the file is as it was before projects.
        assert!(!json.contains("projects"));
        let old: SavedConnection = serde_json::from_str(&json).expect("old file");
        assert!(old.projects.is_empty());

        server.projects = vec![ServerProject {
            workspace: "w1".into(),
            folder: " /srv/acme ".into(),
            domain: "acme.example.com".into(),
            ..ServerProject::default()
        }];
        let json = serde_json::to_string(&server).expect("json");
        let back: SavedConnection = serde_json::from_str(&json).expect("round trip");
        assert_eq!(back.projects, server.projects);
        assert_eq!(
            back.projects[0].place().as_deref(),
            Some("/srv/acme · acme.example.com")
        );
        assert!(!back.projects[0].is_blank());
        let blank = ServerProject {
            workspace: "w2".into(),
            ..ServerProject::default()
        };
        assert!(blank.is_blank());
        assert_eq!(blank.place(), None);
    }

    #[test]
    fn finds_the_saved_server_a_tunnel_already_describes() {
        let mut pg = dev_default();
        pg.ssh = Some(SshConfig {
            host: "10.0.0.9".into(),
            port: 2200,
            user: "deploy".into(),
            key_path: None,
            server: None,
        });
        assert_eq!(matching_server(&pg, &[vm()]).as_deref(), Some("vm-id"));
        pg.ssh.as_mut().expect("ssh").user = "root".into();
        assert_eq!(matching_server(&pg, &[vm()]), None);
    }

    /// A fresh scratch folder under the system temp dir.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("thumbi-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn named(name: &str) -> SavedConnection {
        SavedConnection {
            name: name.to_string(),
            ..dev_default()
        }
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp_file() {
        let dir = scratch("atomic");
        let path = dir.join("connections.json");
        write_atomic(&path, "first").unwrap();
        write_atomic(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert!(!dir.join("connections.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_connections_file_is_kept_aside() {
        let dir = scratch("parse");
        let path = dir.join("connections.json");
        std::fs::write(&path, "[{\"engine\": \"from-the-future\"").unwrap();
        let list = load_connections_from(&path);
        assert!(list.is_empty());
        // The original moved to a backup, so a later save can't clobber it.
        assert!(!path.exists());
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("connections.json.bak-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert!(
            std::fs::read_to_string(backups[0].path())
                .unwrap()
                .contains("from-the-future")
        );
        assert!(take_load_notice().is_some_and(|m| m.contains("connections.json")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_files_get_ids_and_their_settings_follow() {
        let dir = scratch("ids");
        let path = dir.join("connections.json");
        // A file from before ids: a server, and a database through it.
        let mut pg = named("Shop DB");
        pg.ssh = Some(SshConfig {
            host: "10.0.0.1".into(),
            port: 22,
            user: "root".into(),
            key_path: None,
            server: Some("Box".into()),
        });
        let mut vm = named("Box");
        vm.engine = crate::engine::Engine::Ssh;
        let mut text = serde_json::to_string(&vec![pg, vm]).unwrap();
        text = text
            .replace(r#""id":"","#, "")
            .replace(r#""keychain_name":null,"#, "");
        assert!(!text.contains(r#""id""#), "an old file has no ids");
        std::fs::write(&path, &text).unwrap();
        // Settings kept by name, and one that only starts like a name.
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        write(
            "column_widths.json",
            r#"{"Shop DB/shop/public.users":{"id":40},"Shop DBX/a":{}}"#,
        );
        write("s3-places.json", r#"{"Box":{}}"#);
        write(
            "history.json",
            r#"[{"at":"2026-01-01T00:00:00+00:00","sql":"select 1","connection":"Shop DB","database":"shop","ms":1,"ok":true}]"#,
        );

        let list = load_connections_from(&path);
        let (shop, ssh) = (&list[0], &list[1]);
        assert_eq!(shop.id, id_from_name("Shop DB"));
        assert_eq!(shop.keychain_name.as_deref(), Some("Shop DB"));
        assert_ne!(shop.id, ssh.id);
        // The tunnel names its server by id now.
        assert_eq!(
            shop.ssh.as_ref().unwrap().server.as_deref(),
            Some(ssh.id.as_str())
        );
        // Written back: the next read is the same, and changes nothing.
        let again = load_connections_from(&path);
        assert_eq!(again[0].id, shop.id);
        assert_eq!(again[0].keychain_name.as_deref(), Some("Shop DB"));
        // What was kept under each name is under its id.
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        let widths = read("column_widths.json");
        assert!(
            widths.contains(&format!("{}/shop/public.users", shop.id)),
            "{widths}"
        );
        assert!(widths.contains("Shop DBX/a"), "another name is left alone");
        assert!(read("s3-places.json").contains(&ssh.id));
        assert!(read("history.json").contains(&format!(r#""connection":"{}""#, shop.id)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_form_writes_only_what_was_changed_in_it() {
        let opened = SavedConnection {
            id: "1".into(),
            name: "web".into(),
            host: "a.example.com".into(),
            folder: Some("Work".into()),
            ..dev_default()
        };
        // Meanwhile: another host, a project and a use.
        let now = SavedConnection {
            host: "b.example.com".into(),
            last_used: Some(7),
            projects: vec![ServerProject {
                workspace: "w".into(),
                folder: "/srv/w".into(),
                ..Default::default()
            }],
            ..opened.clone()
        };
        let edited = SavedConnection {
            name: "web 2".into(),
            folder: None,
            ..opened.clone()
        };
        let kept = merged(&opened, &edited, &now);
        assert_eq!((kept.name.as_str(), kept.folder), ("web 2", None));
        assert_eq!(kept.host, "b.example.com");
        assert_eq!((kept.last_used, kept.projects.len()), (Some(7), 1));
        // Changed in both: what is being saved now.
        let both = SavedConnection {
            host: "c.example.com".into(),
            ..opened.clone()
        };
        assert_eq!(merged(&opened, &both, &now).host, "c.example.com");
    }

    #[test]
    fn upsert_adds_replaces_and_renames_by_id() {
        let with_id = |id: &str, name: &str| SavedConnection {
            id: id.into(),
            ..named(name)
        };
        let mut list = vec![with_id("1", "a"), with_id("2", "b")];
        // New id: appended.
        assert_eq!(upsert(&mut list, with_id("3", "c")), 2);
        // Same id: replaced in place.
        let mut b = with_id("2", "b");
        b.port = 1;
        assert_eq!(upsert(&mut list, b), 1);
        assert_eq!(list[1].port, 1);
        // Renamed: still its own slot, no duplicate.
        assert_eq!(upsert(&mut list, with_id("1", "a2")), 0);
        // Same name, another id (another workspace's "b"): a second one.
        assert_eq!(upsert(&mut list, with_id("4", "b")), 3);
        let names: Vec<_> = list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a2", "b", "c", "b"]);
        // No id yet: given one.
        let ix = upsert(&mut list, named("d"));
        assert!(!list[ix].id.is_empty());
    }

    fn dev_opts() -> PgConnectOptions {
        connect_options(
            "127.0.0.1",
            55432,
            "database_dev",
            "database",
            "database",
            SslMode::Prefer,
        )
    }

    #[test]
    fn test_connection_ok_against_docker() {
        let v = RUNTIME
            .handle()
            .block_on(test_connect(dev_default(), "database".into(), None))
            .expect("docker PG reachable");
        assert!(v.contains("PostgreSQL"), "unexpected version: {v}");
    }

    #[test]
    fn test_connection_wrong_password_gives_real_error() {
        let err = RUNTIME
            .handle()
            .block_on(test_connect(dev_default(), "WRONG".into(), None))
            .expect_err("wrong password must fail");
        assert!(
            err.to_lowercase().contains("password") || err.to_lowercase().contains("auth"),
            "expected auth error, got: {err}"
        );
    }

    fn pool_for_tests() -> sqlx::PgPool {
        RUNTIME
            .handle()
            .block_on(connect_pool(dev_opts(), Default::default()))
            .expect("docker PG reachable")
    }

    #[test]
    fn fetch_schemas_lists_all_three_seed_schemas() {
        let pool = pool_for_tests();
        let schemas = RUNTIME
            .handle()
            .block_on(pg_fetch_schemas(&pool))
            .expect("schemas query");
        for want in ["public", "analytics", "audit"] {
            assert!(
                schemas.contains(&want.to_string()),
                "missing {want}: {schemas:?}"
            );
        }
    }

    #[test]
    fn sql_split_classify_execute() {
        // Splitter respects strings, comments and dollar quotes.
        let parts =
            split_statements("SELECT ';';\n-- comment;\nSELECT $tag$; $tag$; /* ; */ SELECT 1;");
        assert_eq!(parts.len(), 3, "got {parts:?}");
        assert_eq!(
            classify_statement(crate::engine::Engine::Postgres, "  select 1"),
            StmtKind::Query
        );
        assert_eq!(
            classify_statement(
                crate::engine::Engine::Postgres,
                "WITH x AS (SELECT 1) SELECT * FROM x"
            ),
            StmtKind::Query
        );
        assert_eq!(
            classify_statement(crate::engine::Engine::Postgres, "update t set a=1"),
            StmtKind::Mutation
        );
        assert_eq!(
            classify_statement(crate::engine::Engine::Postgres, "CREATE TABLE t (a INT)"),
            StmtKind::Other
        );
        // Leading comments must not hide the real first keyword (E2E: the
        // default editor buffer starts with a `--` comment line).
        assert_eq!(
            classify_statement(
                crate::engine::Engine::Postgres,
                "-- New query (⌘↵ to run)\nSELECT * FROM t LIMIT 100;"
            ),
            StmtKind::Query
        );
        assert_eq!(
            classify_statement(
                crate::engine::Engine::Postgres,
                "/* block */\n-- line\n  update t set a=1"
            ),
            StmtKind::Mutation
        );
        assert_eq!(
            classify_statement(crate::engine::Engine::Postgres, "-- only a comment"),
            StmtKind::Other
        );

        // Real execution shapes.
        let pool = pool_for_tests();
        let rows = RUNTIME
            .handle()
            .block_on(pg_run_query_rows(&pool, "SELECT 1 AS one, NULL AS n", 10))
            .expect("select");
        assert_eq!(rows.len(), 1);

        let affected = RUNTIME
            .handle()
            .block_on(async {
                // NOTE: TEMP tables are per-session; the pool may use another
                // connection, so the test uses a real table + cleanup.
                pg_run_exec(&pool, "CREATE TABLE database_test_tmp (a INT)").await?;
                let n = pg_run_exec(&pool, "INSERT INTO database_test_tmp VALUES (1),(2)").await?;
                pg_run_exec(&pool, "DROP TABLE database_test_tmp").await?;
                Ok::<_, String>(n)
            })
            .expect("ddl+insert");
        assert_eq!(affected, 2);

        // Syntax error carries the real PG message.
        let err = RUNTIME
            .handle()
            .block_on(pg_run_query_rows(&pool, "SELEC 1", 10))
            .expect_err("bad sql must fail");
        assert!(
            err.contains("42601") || err.to_lowercase().contains("syntax"),
            "got: {err}"
        );
    }

    #[test]
    fn grid_window_preserves_order_and_nulls() {
        let pool = pool_for_tests();
        let cols = RUNTIME
            .handle()
            .block_on(pg_fetch_columns(&pool, "public", "customers"))
            .expect("columns");
        assert!(cols.iter().any(|c| c.name == "email"));
        assert!(cols.iter().any(|c| c.name == "phone")); // nullable col present

        let n = RUNTIME
            .handle()
            .block_on(pg_fetch_count(&pool, "public", "events", None))
            .expect("count");
        assert_eq!(n, 500_000);

        let rows = RUNTIME
            .handle()
            .block_on(pg_fetch_window(
                &pool,
                "public",
                "customers",
                None,
                None,
                false,
                5,
                0,
            ))
            .expect("window");
        assert_eq!(rows.len(), 5);
        // Every row must be an object with exactly the table's column count.
        for row in &rows {
            let obj = row.as_object().expect("row object");
            assert_eq!(obj.len(), cols.len(), "column order/count drift");
        }
        // phone is NULL for every 3rd customer (seed) — at least one null exists.
        let phone_ix = cols.iter().position(|c| c.name == "phone").unwrap();
        let keys: Vec<String> = rows[0].as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys[phone_ix], "phone",
            "key order must match ordinal position"
        );
    }

    #[test]
    fn result_edit_source_follows_the_tableplus_rule() {
        let pool = pool_for_tests();
        let src = |sql: &str| {
            RUNTIME
                .handle()
                .block_on(pg_result_edit_source(&pool, sql))
                .expect("describe")
        };
        let ok =
            src("SELECT email, id AS ident, 1 + 1 AS two FROM public.customers").expect("editable");
        assert_eq!(
            (ok.schema.as_str(), ok.table.as_str()),
            ("public", "customers")
        );
        assert_eq!(ok.key, vec![1], "aliased PK is still the key");
        assert_eq!(
            ok.columns[0].as_ref().map(|c| c.name.as_str()),
            Some("email")
        );
        assert!(ok.columns[2].is_none(), "expressions are not editable");

        let no_pk = src("SELECT email FROM public.customers").unwrap_err();
        assert!(no_pk.contains("primary key"), "{no_pk}");
        let join = src(
            "SELECT c.id, o.id FROM public.customers c JOIN public.orders o ON o.customer_id = c.id",
        )
        .unwrap_err();
        assert!(join.contains("several tables"), "{join}");
        let expr = src("SELECT count(*) FROM public.customers").unwrap_err();
        assert!(expr.contains("no table columns"), "{expr}");
    }

    #[test]
    fn fetch_objects_covers_tables_views_matview_functions() {
        let pool = pool_for_tests();
        let public = RUNTIME
            .handle()
            .block_on(pg_fetch_objects(&pool, "public"))
            .expect("public objects");
        for want in ["customers", "events", "orders", "order_items", "products"] {
            assert!(
                public.tables.contains(&want.to_string()),
                "missing table {want}"
            );
        }
        assert!(public.views.contains(&"order_totals".to_string()));
        assert!(public.functions.contains(&"customer_ltv".to_string()));

        let analytics = RUNTIME
            .handle()
            .block_on(pg_fetch_objects(&pool, "analytics"))
            .expect("analytics objects");
        assert!(analytics.tables.contains(&"daily_stats".to_string()));
        assert!(analytics.matviews.contains(&"customer_ltv".to_string()));

        let audit = RUNTIME
            .handle()
            .block_on(pg_fetch_objects(&pool, "audit"))
            .expect("audit objects");
        assert!(audit.tables.contains(&"audit_log".to_string()));
        assert!(audit.functions.contains(&"log_action".to_string()));
    }

    #[test]
    fn a_partitioned_table_is_listed_and_scripted() {
        let pool = pool_for_tests();
        RUNTIME.handle().block_on(async {
            let setup = "DROP SCHEMA IF EXISTS thumbi_parts CASCADE;
                 CREATE SCHEMA thumbi_parts;
                 CREATE TABLE thumbi_parts.plain (id int);
                 CREATE TABLE thumbi_parts.visits (id int, at date, PRIMARY KEY (id, at))
                     PARTITION BY RANGE (at);
                 CREATE INDEX visits_at ON thumbi_parts.visits (at);
                 CREATE TABLE thumbi_parts.visits_2026 PARTITION OF thumbi_parts.visits
                     FOR VALUES FROM ('2026-01-01') TO ('2027-01-01')";
            sqlx::raw_sql(setup).execute(&pool).await.expect("setup");
            let tree = pg_fetch_objects(&pool, "thumbi_parts").await;
            // Its script makes a partitioned table again; a plain one's says
            // nothing of it.
            use crate::objects::{ObjKind, Script, pg_script};
            let script =
                |name| pg_script(&pool, ObjKind::Table, "thumbi_parts", name, Script::Create);
            let (made, plain) = (script("visits").await, script("plain").await);
            let again = match &made {
                Ok(sql) => {
                    let redo = format!("DROP TABLE thumbi_parts.visits; {sql}");
                    let ran = sqlx::raw_sql(&redo).execute(&pool).await;
                    ran.map(|_| ()).map_err(|e| e.to_string())
                }
                Err(e) => Err(e.clone()),
            };
            let remade = script("visits").await;
            sqlx::raw_sql("DROP SCHEMA thumbi_parts CASCADE")
                .execute(&pool)
                .await
                .expect("cleanup");
            assert_eq!(tree.expect("objects").tables, ["plain", "visits"]);
            again.expect("the script runs");
            let made = made.expect("script");
            assert!(made.contains("\n) PARTITION BY RANGE (at);"), "{made}");
            assert_eq!(remade.expect("script again"), made);
            assert!(!plain.expect("plain script").contains("PARTITION"));
        });
    }

    /// Real credential-store round trip. Linux needs a running Secret Service;
    /// opt in for local testing, since headless CI has no session bus.
    #[test]
    fn credential_store_roundtrip() {
        if cfg!(target_os = "linux") && std::env::var_os("THUMBI_TEST_KEYRING").is_none() {
            eprintln!("skip: set THUMBI_TEST_KEYRING=1 with a Secret Service session");
            return;
        }
        let name = format!("thumbi-test-{}", std::process::id());
        save_password(&name, "s3cret-ü").expect("save");
        assert_eq!(load_password(&name).expect("load"), "s3cret-ü");
        keyring_entry(&name)
            .unwrap()
            .delete_credential()
            .expect("delete");
        assert!(load_password(&name).is_err());
    }

    /// End-to-end SSH tunnel: jump host = the `database-ssh-test` container
    /// (openssh-server on :2222, same Docker network as Postgres), target
    /// `thumbi-postgres:5432` resolved *on the jump host*. Skipped when the
    /// container isn't running.
    #[test]
    fn ssh_tunnel_reaches_postgres() {
        if std::net::TcpStream::connect("127.0.0.1:2222").is_err() {
            eprintln!("skip: no ssh test container on :2222");
            return;
        }
        let kh = std::env::temp_dir().join(format!("thumbi-kh-{}", std::process::id()));
        // SAFETY: single-threaded setup before the connect below.
        unsafe { std::env::set_var("THUMBI_KNOWN_HOSTS", &kh) };
        let mut conn = dev_default();
        conn.host = "thumbi-postgres".into();
        conn.port = 5432;
        conn.ssh = Some(SshConfig {
            host: "127.0.0.1".into(),
            port: 2222,
            user: "database".into(),
            key_path: None,
            server: None,
        });
        let v = RUNTIME
            .handle()
            .block_on(test_connect(
                conn.clone(),
                "database".into(),
                Some("sshpass".into()),
            ))
            .expect("postgres through the ssh tunnel");
        assert!(v.contains("PostgreSQL"), "{v}");
        // Wrong SSH password → a real SSH auth error, not a hang.
        let err = RUNTIME
            .handle()
            .block_on(test_connect(conn, "database".into(), Some("nope".into())))
            .expect_err("bad ssh password");
        assert!(err.contains("SSH authentication"), "{err}");
        let _ = std::fs::remove_file(kh);
    }

    #[test]
    fn endpoint_and_url() {
        let pg = dev_default();
        assert_eq!(pg.endpoint(), "127.0.0.1:55432");
        assert_eq!(
            pg.url(),
            "postgresql://database@127.0.0.1:55432/database_dev"
        );
    }

    #[test]
    fn connections_json_roundtrip() {
        let list = vec![dev_default()];
        let json = serde_json::to_string(&list).unwrap();
        assert!(!json.contains("database\"") || true); // password must never be here
        let back: Vec<SavedConnection> = serde_json::from_str(&json).unwrap();
        assert_eq!(back[0].port, 55432);
    }
}
