//! MongoDB part of the connection form, laid out like MongoDB Compass: a
//! connection string on top, and General / Authentication / TLS/SSL /
//! Advanced options below that stay in sync with it. The user, password and
//! default database reuse the form's shared inputs.

use gpui_kit::component::input::InputState;
use gpui_kit::*;

use crate::db::SavedConnection;
use crate::mongo_uri::{self, MongoUri, PASSWORD_MECHANISMS, READ_PREFERENCES, X509};

/// How the connection signs in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MongoAuth {
    None,
    Password,
    X509,
}

impl MongoAuth {
    pub const ALL: [MongoAuth; 3] = [MongoAuth::None, MongoAuth::Password, MongoAuth::X509];

    pub fn label(self) -> &'static str {
        match self {
            MongoAuth::None => "None",
            MongoAuth::Password => "Username/Password",
            MongoAuth::X509 => "X.509",
        }
    }
}

/// The option tabs below the connection string.
pub const TABS: [&str; 4] = ["General", "Authentication", "TLS/SSL", "Advanced"];

/// A new connection's string.
pub const DEFAULT_URI: &str = "mongodb://localhost:27017/";

pub struct MongoForm {
    /// The connection string (shown without the password once a field is
    /// edited; a typed one moves into the password field).
    pub uri: Entity<InputState>,
    /// Why the typed string doesn't parse (shown under it).
    pub uri_error: Option<String>,
    pub tab: usize,
    // General
    pub srv: bool,
    pub hosts: Vec<Entity<InputState>>,
    pub direct: bool,
    // Authentication
    pub auth: MongoAuth,
    pub auth_source: Entity<InputState>,
    /// Index into [`PASSWORD_MECHANISMS`].
    pub mechanism: usize,
    // TLS/SSL
    pub tls: Option<bool>,
    pub tls_ca: Entity<InputState>,
    pub tls_cert: Entity<InputState>,
    pub tls_insecure: bool,
    pub tls_invalid_hostnames: bool,
    pub tls_invalid_certs: bool,
    // Advanced
    /// Index into [`READ_PREFERENCES`].
    pub read_pref: usize,
    pub replica_set: Entity<InputState>,
    /// Other options, `key=value&key=value`.
    pub extra: Entity<InputState>,
}

fn input(window: &mut Window, cx: &mut App, placeholder: &str) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

fn set(e: &Entity<InputState>, v: String, window: &mut Window, cx: &mut App) {
    if e.read(cx).value().as_ref() != v {
        e.update(cx, |s, cx| s.set_value(v, window, cx));
    }
}

fn text(e: &Entity<InputState>, cx: &App) -> String {
    e.read(cx).value().trim().to_string()
}

impl MongoForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            uri: input(window, cx, DEFAULT_URI),
            uri_error: None,
            tab: 0,
            srv: false,
            hosts: vec![Self::host_input(window, cx)],
            direct: false,
            auth: MongoAuth::None,
            auth_source: input(window, cx, "admin"),
            mechanism: 0,
            tls: None,
            tls_ca: input(window, cx, "/path/to/ca.pem"),
            tls_cert: input(window, cx, "/path/to/client.pem"),
            tls_insecure: false,
            tls_invalid_hostnames: false,
            tls_invalid_certs: false,
            read_pref: 0,
            replica_set: input(window, cx, "rs0"),
            extra: input(window, cx, "retryWrites=false&appName=reports"),
        }
    }

    pub fn host_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
        input(window, cx, "localhost:27017")
    }

    /// Fill every field from a parsed string. The user, password and
    /// database go to the form's shared inputs (`shared`); the password only
    /// when the string carried one. `with_uri` also rewrites the string
    /// field (not while the user is typing in it).
    pub fn fill(
        &mut self,
        u: &MongoUri,
        shared: [&Entity<InputState>; 3],
        with_uri: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let [user, password, database] = shared;
        let mut u = u.clone();
        self.srv = u.srv;
        // Reuse the host inputs in place (the dialog's change subscriptions
        // follow them by position), adding or dropping at the end.
        let hosts = if u.hosts.is_empty() {
            vec![String::new()]
        } else {
            u.hosts.clone()
        };
        self.hosts.truncate(hosts.len());
        while self.hosts.len() < hosts.len() {
            self.hosts.push(Self::host_input(window, cx));
        }
        for (e, h) in self.hosts.iter().zip(&hosts) {
            set(e, h.clone(), window, cx);
        }
        self.direct = u.direct_connection;
        // A mechanism or read preference without a button stays in the
        // other options, so it survives a round trip.
        let mech = u.auth_mechanism.clone();
        self.auth = if mech.eq_ignore_ascii_case(X509) {
            MongoAuth::X509
        } else if !u.user.is_empty() {
            MongoAuth::Password
        } else {
            MongoAuth::None
        };
        self.mechanism = 0;
        if self.auth != MongoAuth::X509 && !mech.is_empty() {
            match PASSWORD_MECHANISMS
                .iter()
                .position(|(_, v)| v.eq_ignore_ascii_case(&mech))
            {
                Some(i) => self.mechanism = i,
                None => u.extra.insert(0, ("authMechanism".into(), mech)),
            }
        }
        let pref = u.read_preference.clone();
        self.read_pref = 0;
        if !pref.is_empty() {
            match READ_PREFERENCES
                .iter()
                .position(|v| v.eq_ignore_ascii_case(&pref))
            {
                Some(i) => self.read_pref = i,
                None => u.extra.insert(0, ("readPreference".into(), pref)),
            }
        }
        set(user, u.user.clone(), window, cx);
        if let Some(p) = u.password.clone() {
            set(password, p, window, cx);
        }
        set(database, u.database.clone(), window, cx);
        set(&self.auth_source, u.auth_source.clone(), window, cx);
        self.tls = u.tls;
        set(&self.tls_ca, u.tls_ca_file.clone(), window, cx);
        set(&self.tls_cert, u.tls_cert_key_file.clone(), window, cx);
        self.tls_insecure = u.tls_insecure;
        self.tls_invalid_hostnames = u.tls_allow_invalid_hostnames;
        self.tls_invalid_certs = u.tls_allow_invalid_certificates;
        set(&self.replica_set, u.replica_set.clone(), window, cx);
        set(&self.extra, u.extra_text(), window, cx);
        self.uri_error = None;
        if with_uri {
            u.password = None;
            set(&self.uri, u.build(), window, cx);
        }
    }

    /// The connection string the fields describe (`user` and `database` from
    /// the form's shared inputs). No password.
    pub fn to_uri(&self, user: &str, database: &str, cx: &App) -> MongoUri {
        let mut u = MongoUri {
            srv: self.srv,
            hosts: self
                .hosts
                .iter()
                .map(|h| text(h, cx))
                .filter(|h| !h.is_empty())
                .collect(),
            database: database.trim().to_string(),
            // Direct connection is for one standard host.
            direct_connection: self.direct && !self.srv,
            replica_set: text(&self.replica_set, cx),
            read_preference: READ_PREFERENCES[self.read_pref.min(READ_PREFERENCES.len() - 1)]
                .to_string(),
            ..Default::default()
        };
        if self.srv {
            // One DNS name, no port.
            u.hosts.truncate(1);
        }
        match self.auth {
            MongoAuth::None => {}
            MongoAuth::Password => {
                u.user = user.trim().to_string();
                u.auth_source = text(&self.auth_source, cx);
                u.auth_mechanism = PASSWORD_MECHANISMS
                    [self.mechanism.min(PASSWORD_MECHANISMS.len() - 1)]
                .1
                .to_string();
            }
            MongoAuth::X509 => u.auth_mechanism = X509.to_string(),
        }
        u.tls = self.tls;
        if self.tls != Some(false) {
            u.tls_ca_file = text(&self.tls_ca, cx);
            u.tls_cert_key_file = text(&self.tls_cert, cx);
            // tlsInsecure already covers both; the driver rejects the mix.
            u.tls_insecure = self.tls_insecure;
            u.tls_allow_invalid_hostnames = self.tls_invalid_hostnames && !self.tls_insecure;
            u.tls_allow_invalid_certificates = self.tls_invalid_certs && !self.tls_insecure;
        }
        u.set_extra_text(&text(&self.extra, cx));
        u
    }
}

/// A saved profile as a connection string: its own, or (older single-host
/// profiles) one that keeps how they connected: direct, signed in against
/// `admin`.
pub fn uri_of(conn: &SavedConnection) -> MongoUri {
    if let Some(u) = conn.uri.as_deref().and_then(|u| MongoUri::parse(u).ok()) {
        return u;
    }
    let host = if conn.host.trim().is_empty() {
        "localhost".to_string()
    } else {
        conn.host.trim().to_string()
    };
    let port = if conn.port == 0 {
        mongo_uri::DEFAULT_PORT
    } else {
        conn.port
    };
    let host = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    MongoUri {
        hosts: vec![host],
        user: conn.user.clone(),
        database: conn.database.clone(),
        auth_source: if conn.user.is_empty() {
            String::new()
        } else {
            "admin".into()
        },
        direct_connection: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` attribute.
    use super::uri_of;

    #[test]
    fn older_profiles_keep_how_they_connected() {
        let mut c = crate::db::dev_default();
        c.engine = crate::engine::Engine::MongoDb;
        c.host = "10.0.0.5".into();
        c.port = 27018;
        c.user = "app".into();
        c.database = "shop".into();
        assert_eq!(
            uri_of(&c).build(),
            "mongodb://app@10.0.0.5:27018/shop?authSource=admin&directConnection=true"
        );
        c.uri = Some("mongodb+srv://x.example.net/".into());
        assert!(uri_of(&c).srv);
    }
}
