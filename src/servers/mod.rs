//! Database servers run on this computer from inside the app: installed
//! with one click into the app's own folder, started and stopped from a
//! list, each listening on this machine only. One server per engine and
//! version; several versions of an engine run side by side on their own
//! ports. Mailpit (a mail catcher for development) and a local S3 store
//! (Versity S3 Gateway, keeping objects as plain files) run the same way.

pub mod catalog;
pub mod install;
pub mod run;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::engine::Engine;

/// The group the database servers' saved connections are put in (the
/// page itself is "Local Services": it runs Mailpit too).
pub const GROUP: &str = "Local Database Server";
/// What the group was called at first.
pub const OLD_GROUP: &str = "Local Servers";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Postgres,
    MySql,
    MariaDb,
    Mongo,
    Redis,
    /// Catches the mail a project sends (SMTP) and shows it in a web inbox.
    Mailpit,
    /// S3 storage on this computer (Versity S3 Gateway): each folder of
    /// its data is a bucket, each file an object.
    S3,
}

/// Mailpit's inbox is on the port this far above its SMTP one (1025, 8025).
const WEB_PORT_ABOVE: u16 = 7000;

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Postgres,
        Kind::MySql,
        Kind::MariaDb,
        Kind::Mongo,
        Kind::Redis,
        Kind::S3,
        Kind::Mailpit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Postgres => "PostgreSQL",
            Kind::MySql => "MySQL",
            Kind::MariaDb => "MariaDB",
            Kind::Mongo => "MongoDB",
            Kind::Redis => "Redis",
            Kind::Mailpit => "Mailpit",
            Kind::S3 => "S3 Storage",
        }
    }

    /// Its name in folder names.
    fn slug(self) -> &'static str {
        match self {
            Kind::Postgres => "postgres",
            Kind::MySql => "mysql",
            Kind::MariaDb => "mariadb",
            Kind::Mongo => "mongodb",
            Kind::Redis => "redis",
            Kind::Mailpit => "mailpit",
            Kind::S3 => "s3",
        }
    }

    /// What its saved connection opens as; none for Mailpit.
    pub fn engine(self) -> Option<Engine> {
        match self {
            Kind::Postgres => Some(Engine::Postgres),
            Kind::MySql => Some(Engine::MySql),
            Kind::MariaDb => Some(Engine::MariaDb),
            Kind::Mongo => Some(Engine::MongoDb),
            Kind::Redis => Some(Engine::Redis),
            Kind::S3 => Some(Engine::S3),
            Kind::Mailpit => None,
        }
    }

    /// The port the first server of this engine takes.
    pub fn usual_port(self) -> u16 {
        match self {
            Kind::Postgres => 5432,
            Kind::MySql | Kind::MariaDb => 3306,
            Kind::Mongo => 27017,
            Kind::Redis => 6379,
            Kind::Mailpit => 1025,
            Kind::S3 => 9000,
        }
    }

    /// The highest port it can be given (Mailpit's inbox sits above it).
    pub fn top_port(self) -> u16 {
        match self {
            Kind::Mailpit => u16::MAX - WEB_PORT_ABOVE,
            _ => u16::MAX,
        }
    }

    /// Who to sign in as, and the database to open (S3: the access key,
    /// and the bucket made at first start).
    fn login(self) -> (&'static str, &'static str) {
        match self {
            Kind::Postgres => ("postgres", "postgres"),
            Kind::MySql | Kind::MariaDb => ("root", ""),
            Kind::S3 => (S3_ACCESS_KEY, S3_BUCKET),
            Kind::Mongo | Kind::Redis | Kind::Mailpit => ("", ""),
        }
    }
}

/// The local S3 store's keys. It listens on this machine only, so they
/// keep nothing out; S3 just can't be spoken without a pair.
pub const S3_ACCESS_KEY: &str = "thumbi";
pub const S3_SECRET_KEY: &str = "thumbi-local";
pub const S3_REGION: &str = "us-east-1";
/// The bucket a new local S3 store starts with.
pub const S3_BUCKET: &str = "local";

/// An installed server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub kind: Kind,
    pub version: String,
    pub port: u16,
}

impl Server {
    /// `postgres-17.12.0`: its folders' name.
    pub fn id(&self) -> String {
        format!("{}-{}", self.kind.slug(), self.version)
    }

    /// "PostgreSQL 17.12" (a trailing `.0` says nothing).
    pub fn title(&self) -> String {
        let version = self.version.strip_suffix(".0").unwrap_or(&self.version);
        format!("{} {version}", self.kind.label())
    }

    /// The name of its saved connection.
    pub fn connection_name(&self) -> String {
        format!("Local {}", self.title())
    }

    /// The id of its saved connection: from its first name, as a connection
    /// from before ids gets, so either way it is the same one.
    pub fn connection_id(&self) -> String {
        crate::db::id_from_name(&self.connection_name())
    }

    /// The unpacked programs.
    pub fn programs(&self) -> PathBuf {
        root().join("programs").join(self.id())
    }

    /// Its data, log and pid file.
    pub fn folder(&self) -> PathBuf {
        root().join("data").join(self.id())
    }

    pub fn log(&self) -> PathBuf {
        self.folder().join("server.log")
    }

    /// The port of its web page: Mailpit's inbox.
    pub fn web_port(&self) -> Option<u16> {
        match self.kind {
            Kind::Mailpit => self.port.checked_add(WEB_PORT_ABOVE),
            _ => None,
        }
    }

    /// Its web page, to open in a browser.
    pub fn web_url(&self) -> Option<String> {
        self.web_port()
            .map(|port| format!("http://127.0.0.1:{port}"))
    }

    /// It listens on `port`.
    pub fn uses(&self, port: u16) -> bool {
        self.port == port || self.web_port() == Some(port)
    }

    /// The address other programs connect with.
    pub fn url(&self) -> String {
        if self.kind == Kind::S3 {
            return self.s3_endpoint();
        }
        let (user, database) = self.kind.login();
        let scheme = match self.kind {
            Kind::Postgres => "postgresql",
            // (What other programs expect for MariaDB too.)
            Kind::MySql | Kind::MariaDb => "mysql",
            Kind::Mongo => "mongodb",
            Kind::Redis => "redis",
            Kind::Mailpit => "smtp",
            Kind::S3 => "http",
        };
        let user = if user.is_empty() {
            String::new()
        } else {
            format!("{user}@")
        };
        let database = if database.is_empty() {
            String::new()
        } else {
            format!("/{database}")
        };
        format!("{scheme}://{user}127.0.0.1:{}{database}", self.port)
    }

    /// The local S3 store's endpoint.
    pub fn s3_endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// What to type into another program: "Host 127.0.0.1 · Port 5432 · …".
    pub fn connect_info(&self) -> String {
        if self.kind == Kind::S3 {
            return format!(
                "Endpoint {} · Access key {S3_ACCESS_KEY} · Secret key {S3_SECRET_KEY} · Region {S3_REGION} · Bucket {S3_BUCKET} · Path-style",
                self.s3_endpoint()
            );
        }
        let (user, database) = self.kind.login();
        let mut parts = vec!["Host 127.0.0.1".to_string(), format!("Port {}", self.port)];
        if !user.is_empty() {
            parts.push(format!("User {user}"));
        }
        parts.push("No password".to_string());
        if !database.is_empty() {
            parts.push(format!("Database {database}"));
        }
        if let Some(web) = self.web_url() {
            parts.push(format!("Inbox {web}"));
        }
        parts.join(" · ")
    }

    /// The secret its saved connection signs in with (S3 only; the
    /// databases take no password).
    pub fn secret(&self) -> Option<&'static str> {
        (self.kind == Kind::S3).then_some(S3_SECRET_KEY)
    }

    /// A saved connection that reaches it; none for Mailpit.
    pub fn connection(&self) -> Option<crate::db::SavedConnection> {
        let (user, database) = self.kind.login();
        let s3 = (self.kind == Kind::S3).then(|| crate::db::S3Profile {
            region: S3_REGION.to_string(),
            endpoint: self.s3_endpoint(),
            bucket: S3_BUCKET.to_string(),
            path_style: true,
        });
        Some(crate::db::SavedConnection {
            engine: self.kind.engine()?,
            id: self.connection_id(),
            name: self.connection_name(),
            keychain_name: None,
            host: "127.0.0.1".to_string(),
            port: self.port,
            database: database.to_string(),
            user: user.to_string(),
            ssl: crate::db::SslMode::Disable,
            folder: Some(GROUP.to_string()),
            tag: Some(crate::db::ConnTag::Local),
            last_used: None,
            ssh: None,
            status_color: None,
            uri: None,
            key_path: None,
            kube: None,
            s3,
            firestore: None,
            forwards: Vec::new(),
            projects: Vec::new(),
        })
    }
}

/// `<app data>/servers`.
pub fn root() -> PathBuf {
    crate::db::app_dir().join("servers")
}

fn list_path() -> PathBuf {
    root().join("servers.json")
}

pub fn load() -> Vec<Server> {
    std::fs::read_to_string(list_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(all: &[Server]) -> anyhow::Result<()> {
    std::fs::create_dir_all(root())?;
    crate::db::write_atomic(&list_path(), &serde_json::to_string_pretty(all)?)
}

/// With the last server gone, nothing of this feature stays on disk: the
/// list file and the (by then empty) folders go too.
pub fn tidy(all: &[Server]) {
    if !all.is_empty() {
        return;
    }
    let root = root();
    let _ = std::fs::remove_file(list_path());
    for folder in ["data", "programs", "downloads"] {
        let _ = std::fs::remove_dir(root.join(folder));
    }
    // (Fails, rightly, when anything else is still in it.)
    let _ = std::fs::remove_dir(root);
}

/// Something on this machine is listening on the port.
pub fn port_taken(port: u16) -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(150)).is_ok()
}

/// The port for a new server: the engine's usual one, or the next that no
/// installed server has and nothing is listening on.
pub fn free_port(kind: Kind, installed: &[Server], taken: impl Fn(u16) -> bool) -> u16 {
    let busy = |port: u16| installed.iter().any(|s| s.uses(port)) || taken(port);
    let mut port = kind.usual_port();
    loop {
        let new = Server {
            kind,
            version: String::new(),
            port,
        };
        if !busy(port) && !new.web_port().is_some_and(busy) {
            return port;
        }
        port += 1;
    }
}

/// Whether this engine and version is installed already (one each).
pub fn has(installed: &[Server], kind: Kind, version: &str) -> bool {
    installed
        .iter()
        .any(|s| s.kind == kind && s.version == version)
}

#[cfg(test)]
mod tests {
    #[test]
    fn gives_the_address_to_connect_with() {
        let server = |kind, port| super::Server {
            kind,
            version: "1.0.0".into(),
            port,
        };
        let pg = server(super::Kind::Postgres, 5433);
        assert_eq!(pg.url(), "postgresql://postgres@127.0.0.1:5433/postgres");
        assert_eq!(
            pg.connect_info(),
            "Host 127.0.0.1 · Port 5433 · User postgres · No password · Database postgres"
        );
        assert_eq!(
            server(super::Kind::MySql, 3306).url(),
            "mysql://root@127.0.0.1:3306"
        );
        assert_eq!(
            server(super::Kind::Mongo, 27017).url(),
            "mongodb://127.0.0.1:27017"
        );
        let redis = server(super::Kind::Redis, 6379);
        assert_eq!(redis.url(), "redis://127.0.0.1:6379");
        assert_eq!(
            redis.connect_info(),
            "Host 127.0.0.1 · Port 6379 · No password"
        );
    }

    use super::{Kind, Server, free_port, has};

    fn server(kind: Kind, version: &str, port: u16) -> Server {
        Server {
            kind,
            version: version.into(),
            port,
        }
    }

    #[test]
    fn gives_each_version_its_own_port() {
        let mut all = Vec::new();
        assert_eq!(free_port(Kind::Postgres, &all, |_| false), 5432);
        all.push(server(Kind::Postgres, "17.12.0", 5432));
        // Another version of the engine goes beside it.
        assert_eq!(free_port(Kind::Postgres, &all, |_| false), 5433);
        // A port something else already listens on is passed over.
        assert_eq!(
            free_port(Kind::MySql, &all, |p| p == 3306 || p == 3307),
            3308
        );
        assert_eq!(free_port(Kind::Redis, &all, |_| false), 6379);
        assert!(has(&all, Kind::Postgres, "17.12.0"));
        assert!(!has(&all, Kind::Postgres, "16.16.0"));
        assert!(!has(&all, Kind::MySql, "17.12.0"));
    }

    #[test]
    fn mariadb_goes_beside_mysql() {
        let mysql = server(Kind::MySql, "9.7.2", 3306);
        let port = free_port(Kind::MariaDb, &[mysql], |_| false);
        assert_eq!(port, 3307);
        let maria = server(Kind::MariaDb, "12.3.4", port);
        assert_eq!(maria.id(), "mariadb-12.3.4");
        assert_eq!(maria.url(), "mysql://root@127.0.0.1:3307");
        let c = maria.connection().unwrap();
        assert_eq!(c.engine, crate::engine::Engine::MariaDb);
        assert_eq!(c.name, "Local MariaDB 12.3.4");
    }

    #[test]
    fn every_services_connection_can_be_opened() {
        for kind in Kind::ALL {
            if let Some(c) = server(kind, "1.2.3", kind.usual_port()).connection() {
                assert!(c.is_valid(), "{}", c.name);
            }
        }
    }

    #[test]
    fn names_follow_the_engine_and_version() {
        let s = server(Kind::Postgres, "17.12.0", 5433);
        assert_eq!(s.id(), "postgres-17.12.0");
        assert_eq!(s.title(), "PostgreSQL 17.12");
        let c = s.connection().unwrap();
        assert_eq!(
            (c.name.as_str(), c.port, c.user.as_str()),
            ("Local PostgreSQL 17.12", 5433, "postgres")
        );
        assert_eq!(c.host, "127.0.0.1");
        assert_eq!(c.id, s.connection_id(), "found again by id");
        assert_eq!(server(Kind::Redis, "7.4.12", 6379).title(), "Redis 7.4.12");
    }

    #[test]
    fn local_s3_opens_as_storage_with_its_keys() {
        let all = Vec::new();
        assert_eq!(free_port(Kind::S3, &all, |_| false), 9000);
        let s3 = server(Kind::S3, "1.12.0", 9001);
        assert_eq!(s3.title(), "S3 Storage 1.12");
        assert_eq!(s3.url(), "http://127.0.0.1:9001");
        assert_eq!(s3.secret(), Some(super::S3_SECRET_KEY));
        assert!(s3.connect_info().contains("Access key thumbi"));
        let c = s3.connection().unwrap();
        assert_eq!(c.engine, crate::engine::Engine::S3);
        assert_eq!(c.name, "Local S3 Storage 1.12");
        assert_eq!(c.user, super::S3_ACCESS_KEY);
        let profile = c.s3.unwrap();
        assert_eq!(profile.endpoint, "http://127.0.0.1:9001");
        assert_eq!(profile.bucket, super::S3_BUCKET);
        assert!(profile.path_style);
        // The databases take no secret.
        assert_eq!(server(Kind::Postgres, "17.12.0", 5432).secret(), None);
    }

    #[test]
    fn mailpit_takes_a_mail_port_and_an_inbox_port() {
        let mut all = Vec::new();
        assert_eq!(free_port(Kind::Mailpit, &all, |_| false), 1025);
        // Its inbox's port must be free too.
        assert_eq!(free_port(Kind::Mailpit, &all, |p| p == 8025), 1026);
        let mail = server(Kind::Mailpit, "1.34.1", 1025);
        assert_eq!(mail.title(), "Mailpit 1.34.1");
        assert_eq!(mail.url(), "smtp://127.0.0.1:1025");
        assert_eq!(mail.web_url().as_deref(), Some("http://127.0.0.1:8025"));
        assert_eq!(
            mail.connect_info(),
            "Host 127.0.0.1 · Port 1025 · No password · Inbox http://127.0.0.1:8025"
        );
        // It is no database: nothing is saved to connect to.
        assert!(mail.connection().is_none());
        assert!(server(Kind::Postgres, "17.12.0", 5432).web_url().is_none());
        all.push(mail);
        assert_eq!(free_port(Kind::Mailpit, &all, |_| false), 1026);
    }
}
