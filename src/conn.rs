//! Connection form state: InputState entities + draft SSL/tag/SSH + saved list.
//!
//! Secrets (database password, SSH password / key passphrase) live only in
//! masked InputStates and the Keychain — never in `SavedConnection` (which is
//! what gets serialized to JSON).

use gpui_kit::component::input::InputState;
use gpui_kit::*;

use crate::db::{self, ConnTag, SavedConnection, SshConfig, SslMode, load_password};

pub struct ConnectionForm {
    /// The engine picked for this connection.
    pub engine: crate::engine::Engine,
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub database: Entity<InputState>,
    pub user: Entity<InputState>,
    pub password: Entity<InputState>,
    pub folder: Entity<InputState>,
    pub ssl: SslMode,
    pub tag: Option<ConnTag>,
    pub status_color: Option<usize>,
    // ---- SSH tunnel ----
    pub ssh_enabled: bool,
    /// The saved server (its id) the tunnel goes through, in place of the
    /// fields.
    pub ssh_server: Option<String>,
    pub ssh_use_key: bool,
    pub ssh_host: Entity<InputState>,
    pub ssh_port: Entity<InputState>,
    pub ssh_user: Entity<InputState>,
    pub ssh_key: Entity<InputState>,
    /// SSH password, or the key's passphrase when `ssh_use_key`.
    pub ssh_secret: Entity<InputState>,
    /// SSH server: sign in with a key file instead of a password.
    pub key_use: bool,
    pub key: Entity<InputState>,
    /// Id of the saved connection being edited (None = new).
    pub editing: Option<String>,
    /// The id the profile is saved under: its own when editing, a fresh one
    /// for a new profile (kept while the form is open, so testing and then
    /// saving use the same Keychain item).
    pub id: String,
    /// Carried through from the profile (see `SavedConnection`).
    pub keychain_name: Option<String>,
    pub saved: Vec<SavedConnection>,
    pub selected: Option<usize>,
    pub busy: bool,
    /// Store the password in the Keychain on save (toggle in the dialog).
    pub save_password: bool,
    /// (success, message)
    pub notice: Option<(bool, String)>,
    /// MongoDB: connection string + Compass-style options.
    pub mongo: crate::conn_mongo::MongoForm,
    /// Kubernetes: API server, namespace and certificates.
    pub kube: crate::conn_kube::KubeForm,
    /// S3: region, endpoint (empty = Amazon) and address style. The access
    /// key is `user`, the secret `password`, the bucket `database`.
    pub s3_region: Entity<InputState>,
    pub s3_endpoint: Entity<InputState>,
    pub s3_path_style: bool,
    /// Firestore: how to sign in (the project id is `user`, the database
    /// id `database`, the emulator's address `host` / `port`).
    pub fs_auth: db::FirestoreAuth,
    /// Firestore: a service-account key chosen in this dialog (empty = the
    /// one in the Keychain).
    pub fs_key: String,
    /// Last connection's timestamp is kept when an existing profile is saved.
    last_used: Option<i64>,
    /// An SSH server's tunnels: not edited here, kept when it is saved.
    forwards: Vec<db::Forward>,
    /// …and the projects written down for it (see its Projects tab).
    projects: Vec<db::ServerProject>,
}

fn input(
    window: &mut Window,
    cx: &mut App,
    placeholder: &str,
    value: String,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    })
}

fn secret(window: &mut Window, cx: &mut App, placeholder: &str) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(true)
    })
}

impl ConnectionForm {
    /// The password is NOT read here: a Keychain read can raise the macOS
    /// access prompt, and at startup that blocked the first frame. It is
    /// fetched when connecting ([`Self::password_or_keychain`]).
    pub fn new(window: &mut Window, cx: &mut App, initial: &SavedConnection) -> Self {
        let ssh = initial.ssh.clone();
        let mut form = Self {
            engine: initial.engine,
            name: input(window, cx, "My database", initial.name.clone()),
            host: input(window, cx, "127.0.0.1", initial.host.clone()),
            port: input(window, cx, "5432", initial.port.to_string()),
            database: input(window, cx, "mydb", initial.database.clone()),
            user: input(window, cx, "postgres", initial.user.clone()),
            password: secret(
                window,
                cx,
                &format!("Password (stored in {})", db::CREDENTIAL_STORE),
            ),
            folder: input(
                window,
                cx,
                "No folder",
                initial.folder.clone().unwrap_or_default(),
            ),
            ssl: initial.ssl,
            tag: initial.tag,
            status_color: initial.status_color,
            ssh_enabled: ssh.is_some(),
            ssh_server: ssh.as_ref().and_then(|s| s.server.clone()),
            ssh_use_key: ssh.as_ref().is_some_and(|s| s.key_path.is_some()),
            ssh_host: input(
                window,
                cx,
                "bastion.example.com",
                ssh.as_ref().map(|s| s.host.clone()).unwrap_or_default(),
            ),
            ssh_port: input(
                window,
                cx,
                "22",
                ssh.as_ref()
                    .map_or("22".to_string(), |s| s.port.to_string()),
            ),
            ssh_user: input(
                window,
                cx,
                "ubuntu",
                ssh.as_ref().map(|s| s.user.clone()).unwrap_or_default(),
            ),
            ssh_key: input(
                window,
                cx,
                "~/.ssh/id_ed25519",
                ssh.as_ref()
                    .and_then(|s| s.key_path.clone())
                    .unwrap_or_default(),
            ),
            ssh_secret: secret(window, cx, &format!("Stored in {}", db::CREDENTIAL_STORE)),
            key_use: initial.key_path.is_some(),
            key: input(
                window,
                cx,
                "~/.ssh/id_ed25519",
                initial.key_path.clone().unwrap_or_default(),
            ),
            editing: None,
            id: if initial.id.is_empty() {
                db::new_connection_id()
            } else {
                initial.id.clone()
            },
            keychain_name: initial.keychain_name.clone(),
            saved: db::load_connections(),
            selected: None,
            busy: false,
            save_password: true,
            notice: None,
            mongo: crate::conn_mongo::MongoForm::new(window, cx),
            kube: crate::conn_kube::KubeForm::new(window, cx, initial),
            s3_region: input(
                window,
                cx,
                "us-east-1",
                initial
                    .s3
                    .as_ref()
                    .map(|s| s.region.clone())
                    .unwrap_or_default(),
            ),
            s3_endpoint: input(
                window,
                cx,
                "https://s3.example.com (empty for Amazon S3)",
                initial
                    .s3
                    .as_ref()
                    .map(|s| s.endpoint.clone())
                    .unwrap_or_default(),
            ),
            s3_path_style: initial.s3.as_ref().is_some_and(|s| s.path_style),
            fs_auth: initial
                .firestore
                .as_ref()
                .map(|f| f.auth)
                .unwrap_or_default(),
            fs_key: String::new(),
            last_used: initial.last_used,
            forwards: initial.forwards.clone(),
            projects: initial.projects.clone(),
        };
        if initial.engine == crate::engine::Engine::MongoDb {
            form.fill_mongo(&crate::conn_mongo::uri_of(initial), true, window, cx);
        }
        form.set_hints(window, cx);
        form
    }

    /// The examples in the empty boxes, for this form's engine: a cluster
    /// isn't "My database", a token isn't a password.
    pub fn set_hints(&self, window: &mut Window, cx: &mut App) {
        let engine = self.engine;
        let port = match engine.default_port() {
            0 => String::new(),
            port => port.to_string(),
        };
        let hints = [
            (&self.name, engine.name_hint().to_string()),
            (&self.host, engine.host_hint().to_string()),
            (&self.port, port),
            (&self.database, engine.database_hint().to_string()),
            (&self.user, engine.user_hint().to_string()),
            (
                &self.password,
                format!(
                    "{} (stored in {})",
                    engine.secret_noun(),
                    db::CREDENTIAL_STORE
                ),
            ),
        ];
        for (input, hint) in hints {
            input.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        }
    }

    /// MongoDB: fill the options (and the shared user / password / database
    /// inputs) from a connection string.
    pub fn fill_mongo(
        &mut self,
        uri: &crate::mongo_uri::MongoUri,
        with_uri: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.mongo.fill(
            uri,
            [&self.user, &self.password, &self.database],
            with_uri,
            window,
            cx,
        );
    }

    /// MongoDB: the connection string the form describes (no password).
    pub fn mongo_uri(&self, cx: &App) -> crate::mongo_uri::MongoUri {
        self.mongo.to_uri(
            &Self::text(&self.user, cx),
            &Self::text(&self.database, cx),
            cx,
        )
    }

    pub fn text(entity: &Entity<InputState>, cx: &App) -> String {
        entity.read(cx).value().to_string()
    }

    /// Current form contents as (SavedConnection, password).
    pub fn read_form(&self, cx: &App) -> (SavedConnection, String) {
        let port = Self::text(&self.port, cx)
            .trim()
            .parse::<u16>()
            .unwrap_or(0);
        let folder = Self::text(&self.folder, cx).trim().to_string();
        let ssh = self.ssh_enabled.then(|| {
            // Through a saved server: its id, and what it is now.
            if let Some(server) = self.tunnel_server() {
                return SshConfig {
                    host: server.host.clone(),
                    port: server.port,
                    user: server.user.clone(),
                    key_path: server.key_path.clone(),
                    server: Some(server.id.clone()),
                };
            }
            let key = Self::text(&self.ssh_key, cx).trim().to_string();
            SshConfig {
                host: Self::text(&self.ssh_host, cx).trim().to_string(),
                port: Self::text(&self.ssh_port, cx).trim().parse().unwrap_or(22),
                user: Self::text(&self.ssh_user, cx).trim().to_string(),
                // Empty key file = try the default keys (see ssh.rs).
                key_path: self.ssh_use_key.then_some(key),
                server: None,
            }
        });
        let mut conn = SavedConnection {
            engine: self.engine,
            id: self.id.clone(),
            name: Self::text(&self.name, cx).trim().to_string(),
            keychain_name: self.keychain_name.clone(),
            host: Self::text(&self.host, cx).trim().to_string(),
            port,
            database: Self::text(&self.database, cx).trim().to_string(),
            user: Self::text(&self.user, cx).trim().to_string(),
            ssl: self.ssl,
            folder: (!folder.is_empty()).then_some(folder),
            tag: self.tag,
            last_used: self.last_used,
            ssh,
            status_color: self.status_color,
            uri: None,
            key_path: (self.engine == crate::engine::Engine::Ssh && self.key_use)
                .then(|| Self::text(&self.key, cx).trim().to_string()),
            kube: None,
            s3: None,
            firestore: None,
            forwards: if self.engine == crate::engine::Engine::Ssh {
                self.forwards.clone()
            } else {
                Vec::new()
            },
            projects: if self.engine == crate::engine::Engine::Ssh {
                self.projects.clone()
            } else {
                Vec::new()
            },
        };
        // SQLite: a file and nothing else.
        if self.engine == crate::engine::Engine::Sqlite {
            conn.host = String::new();
            conn.port = 0;
            conn.user = String::new();
            conn.ssh = None;
            return (conn, String::new());
        }
        // Firestore: a project and a database id; the key is the secret.
        if self.engine == crate::engine::Engine::Firestore {
            conn.ssh = None;
            conn.firestore = Some(db::FirestoreProfile { auth: self.fs_auth });
            if self.fs_auth != db::FirestoreAuth::Emulator {
                conn.host = "firestore.googleapis.com".into();
                conn.port = 443;
            }
            let secret = if self.fs_auth == db::FirestoreAuth::Key {
                self.fs_key.clone()
            } else {
                String::new()
            };
            return (conn, secret);
        }
        // S3: host / port mirror the endpoint, the database the bucket.
        if self.engine == crate::engine::Engine::S3 {
            let region = Self::text(&self.s3_region, cx).trim().to_string();
            let endpoint = Self::text(&self.s3_endpoint, cx).trim().to_string();
            let (host, port) = if endpoint.is_empty() {
                (format!("s3.{region}.amazonaws.com"), 443)
            } else {
                crate::conn_kube::host_port(&endpoint)
            };
            conn.host = host;
            conn.port = port;
            conn.ssh = None;
            conn.s3 = Some(db::S3Profile {
                region,
                endpoint,
                bucket: conn.database.clone(),
                path_style: self.s3_path_style,
            });
            return (conn, Self::text(&self.password, cx));
        }
        // Kubernetes: the profile is the cluster; host / port mirror its
        // server and the database its namespace. The secret is the token,
        // or the client key.
        if self.engine == crate::engine::Engine::Kube {
            let profile = self.kube.profile(cx);
            let (host, port) = crate::conn_kube::host_port(&profile.server);
            conn.host = host;
            conn.port = port;
            conn.user = String::new();
            conn.ssh = None;
            conn.database = profile.namespace.clone();
            conn.kube = Some(profile);
            let secret = if self.kube.use_tool || self.kube.linked().is_some() {
                String::new()
            } else if self.kube.use_cert {
                self.kube.key_pem.clone()
            } else {
                Self::text(&self.password, cx)
            };
            return (conn, secret);
        }
        // MongoDB: the string is the profile; host / port / user / database
        // mirror its first host, user and default database.
        if self.engine == crate::engine::Engine::MongoDb {
            let uri = self.mongo_uri(cx);
            let (host, port) = uri.first_host();
            conn.host = host;
            conn.port = port;
            conn.user = uri.user.clone();
            conn.database = uri.database.clone();
            conn.uri = Some(uri.build());
        }
        (conn, Self::text(&self.password, cx))
    }

    /// Typed SSH password / passphrase (empty = use the Keychain's).
    /// The saved server the tunnel is set to go through, if it still is one.
    pub fn tunnel_server(&self) -> Option<&SavedConnection> {
        let id = self.ssh_server.as_ref()?;
        self.saved
            .iter()
            .find(|c| c.engine == crate::engine::Engine::Ssh && c.id == *id)
    }

    /// The saved servers a tunnel could go through, as (id, label) (never
    /// the one being edited: a server isn't its own jump host). Two servers
    /// with one name (in different workspaces) are told apart by address.
    pub fn tunnel_servers(&self) -> Vec<(String, String)> {
        let servers: Vec<&SavedConnection> = self
            .saved
            .iter()
            .filter(|c| c.engine == crate::engine::Engine::Ssh && c.id != self.id)
            .collect();
        servers
            .iter()
            .map(|c| {
                let twin = servers.iter().any(|o| o.id != c.id && o.name == c.name);
                let label = if twin {
                    format!("{} — {}@{}", c.name, c.user, c.host)
                } else {
                    c.name.clone()
                };
                (c.id.clone(), label)
            })
            .collect()
    }

    pub fn ssh_secret_text(&self, cx: &App) -> String {
        Self::text(&self.ssh_secret, cx)
    }

    /// The typed password, or the saved one from the Keychain.
    pub fn password_or_keychain(id: &str, typed: String) -> String {
        if typed.is_empty() {
            load_password(id).unwrap_or_default()
        } else {
            typed
        }
    }

    /// [`Self::password_or_keychain`] off the UI thread: a Keychain read can
    /// wait on a macOS access prompt, and the window must not freeze.
    pub async fn password_in_background(cx: &AsyncApp, id: &str, typed: String) -> String {
        if !typed.is_empty() {
            return typed;
        }
        let id = id.to_string();
        cx.background_executor()
            .spawn(async move { load_password(&id).unwrap_or_default() })
            .await
    }

    /// Load a saved connection into the form (single click / Edit).
    pub fn load(&mut self, conn: &SavedConnection, window: &mut Window, cx: &mut App) {
        let set = |e: &Entity<InputState>, v: String, window: &mut Window, cx: &mut App| {
            e.update(cx, |s, cx| s.set_value(v, window, cx));
        };
        set(&self.name, conn.name.clone(), window, cx);
        self.engine = conn.engine;
        set(&self.host, conn.host.clone(), window, cx);
        set(&self.port, conn.port.to_string(), window, cx);
        set(&self.database, conn.database.clone(), window, cx);
        set(&self.user, conn.user.clone(), window, cx);
        set(&self.password, String::new(), window, cx);
        set(
            &self.folder,
            conn.folder.clone().unwrap_or_default(),
            window,
            cx,
        );
        let ssh = conn.ssh.clone();
        set(
            &self.ssh_host,
            ssh.as_ref().map(|s| s.host.clone()).unwrap_or_default(),
            window,
            cx,
        );
        set(
            &self.ssh_port,
            ssh.as_ref()
                .map_or("22".to_string(), |s| s.port.to_string()),
            window,
            cx,
        );
        set(
            &self.ssh_user,
            ssh.as_ref().map(|s| s.user.clone()).unwrap_or_default(),
            window,
            cx,
        );
        set(
            &self.ssh_key,
            ssh.as_ref()
                .and_then(|s| s.key_path.clone())
                .unwrap_or_default(),
            window,
            cx,
        );
        set(&self.ssh_secret, String::new(), window, cx);
        self.ssh_enabled = ssh.is_some();
        self.ssh_server = ssh.as_ref().and_then(|s| s.server.clone());
        self.ssh_use_key = ssh.as_ref().is_some_and(|s| s.key_path.is_some());
        self.key_use = conn.key_path.is_some();
        set(
            &self.key,
            conn.key_path.clone().unwrap_or_default(),
            window,
            cx,
        );
        self.ssl = conn.ssl;
        self.tag = conn.tag;
        self.status_color = conn.status_color;
        self.last_used = conn.last_used;
        self.forwards = conn.forwards.clone();
        self.projects = conn.projects.clone();
        self.editing = Some(conn.id.clone());
        self.id = conn.id.clone();
        self.keychain_name = conn.keychain_name.clone();
        self.notice = None;
        if conn.engine == crate::engine::Engine::MongoDb {
            self.fill_mongo(&crate::conn_mongo::uri_of(conn), true, window, cx);
        }
        self.kube.load(conn, window, cx);
        let s3 = conn.s3.clone().unwrap_or_default();
        set(&self.s3_region, s3.region, window, cx);
        set(&self.s3_endpoint, s3.endpoint, window, cx);
        self.s3_path_style = s3.path_style;
        self.fs_auth = conn.firestore.as_ref().map(|f| f.auth).unwrap_or_default();
        self.fs_key.clear();
    }
}
