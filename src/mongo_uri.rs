//! MongoDB connection strings (`mongodb://` / `mongodb+srv://`), the source of
//! truth of a MongoDB profile: the connection dialog parses one into its
//! General / Authentication / TLS / Advanced fields and builds it back from
//! them, as MongoDB Compass does. The saved string never holds the password
//! (that stays in the Keychain).

/// One connection string, split into the options the dialog edits. Options it
/// has no field for are kept, in order, in `extra`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MongoUri {
    /// `mongodb+srv://` (hosts looked up through DNS SRV records).
    pub srv: bool,
    /// `host` or `host:port`, in order.
    pub hosts: Vec<String>,
    pub user: String,
    /// Only when the parsed string carried one; [`MongoUri::build`] leaves it out.
    pub password: Option<String>,
    /// Default database (the path).
    pub database: String,
    pub auth_source: String,
    /// `authMechanism`; empty = the server's default (SCRAM).
    pub auth_mechanism: String,
    /// `tls` / `ssl`: unset = the driver's default (on for `+srv`).
    pub tls: Option<bool>,
    pub tls_ca_file: String,
    pub tls_cert_key_file: String,
    pub tls_insecure: bool,
    pub tls_allow_invalid_hostnames: bool,
    pub tls_allow_invalid_certificates: bool,
    pub direct_connection: bool,
    pub replica_set: String,
    pub read_preference: String,
    /// Every other option (`retryWrites`, `appName`, timeouts…).
    pub extra: Vec<(String, String)>,
}

/// Authentication mechanisms offered for username / password sign-in
/// (label, `authMechanism` value).
pub const PASSWORD_MECHANISMS: [(&str, &str); 3] = [
    ("Default", ""),
    ("SCRAM-SHA-256", "SCRAM-SHA-256"),
    ("SCRAM-SHA-1", "SCRAM-SHA-1"),
];

/// The X.509 client-certificate mechanism.
pub const X509: &str = "MONGODB-X509";

/// Read preferences; the empty one is the driver's default (primary).
pub const READ_PREFERENCES: [&str; 6] = [
    "",
    "primary",
    "primaryPreferred",
    "secondary",
    "secondaryPreferred",
    "nearest",
];

/// MongoDB's port when a host names none.
pub const DEFAULT_PORT: u16 = 27017;

impl MongoUri {
    /// Parse a connection string. Percent-escapes in the user, password,
    /// database and option values are decoded.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (srv, rest) = if let Some(r) = text.strip_prefix("mongodb+srv://") {
            (true, r)
        } else if let Some(r) = text.strip_prefix("mongodb://") {
            (false, r)
        } else {
            return Err(
                "A MongoDB connection string starts with mongodb:// or mongodb+srv://.".into(),
            );
        };
        let mut uri = MongoUri {
            srv,
            ..Default::default()
        };
        // The user info ends at the last `@` before the path; the host list
        // at the first `/` or `?` after it.
        let head_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let at = rest[..head_end].rfind('@');
        let (userinfo, after) = match at {
            Some(i) => (Some(&rest[..i]), &rest[i + 1..]),
            None => (None, rest),
        };
        if let Some(info) = userinfo {
            let (user, password) = match info.split_once(':') {
                Some((u, p)) => (u, Some(p)),
                None => (info, None),
            };
            uri.user = decode(user);
            uri.password = password.map(decode);
        }
        let hosts_end = after.find(['/', '?']).unwrap_or(after.len());
        uri.hosts = after[..hosts_end]
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_string)
            .collect();
        if uri.hosts.is_empty() {
            return Err("Add at least one host to the connection string.".into());
        }
        let tail = &after[hosts_end..];
        let (path, query) = match tail.split_once('?') {
            Some((p, q)) => (p, q),
            None => (tail, ""),
        };
        uri.database = decode(path.trim_start_matches('/'));
        for pair in query.split(['&', ';']).filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = decode(value);
            let on = value.eq_ignore_ascii_case("true");
            match key.to_ascii_lowercase().as_str() {
                "authsource" => uri.auth_source = value,
                "authmechanism" => uri.auth_mechanism = value,
                "tls" | "ssl" => uri.tls = Some(on),
                "tlscafile" => uri.tls_ca_file = value,
                "tlscertificatekeyfile" => uri.tls_cert_key_file = value,
                "tlsinsecure" => uri.tls_insecure = on,
                "tlsallowinvalidhostnames" => uri.tls_allow_invalid_hostnames = on,
                "tlsallowinvalidcertificates" => uri.tls_allow_invalid_certificates = on,
                "directconnection" => uri.direct_connection = on,
                "replicaset" => uri.replica_set = value,
                "readpreference" => uri.read_preference = value,
                _ => uri.extra.push((key.to_string(), value)),
            }
        }
        Ok(uri)
    }

    /// The connection string, without the password.
    pub fn build(&self) -> String {
        let mut out = String::from(if self.srv {
            "mongodb+srv://"
        } else {
            "mongodb://"
        });
        if !self.user.is_empty() {
            out.push_str(&encode(&self.user, false));
            out.push('@');
        }
        out.push_str(&self.hosts.join(","));
        out.push('/');
        out.push_str(&encode(&self.database, false));
        let mut opts: Vec<(&str, String)> = Vec::new();
        let mut put = |key: &'static str, value: &str| {
            if !value.is_empty() {
                opts.push((key, value.to_string()));
            }
        };
        put("authSource", &self.auth_source);
        put("authMechanism", &self.auth_mechanism);
        put("replicaSet", &self.replica_set);
        put("readPreference", &self.read_preference);
        put("directConnection", flag(self.direct_connection));
        put(
            "tls",
            self.tls.map_or("", |on| if on { "true" } else { "false" }),
        );
        put("tlsCAFile", &self.tls_ca_file);
        put("tlsCertificateKeyFile", &self.tls_cert_key_file);
        put("tlsInsecure", flag(self.tls_insecure));
        put(
            "tlsAllowInvalidHostnames",
            flag(self.tls_allow_invalid_hostnames),
        );
        put(
            "tlsAllowInvalidCertificates",
            flag(self.tls_allow_invalid_certificates),
        );
        let query: Vec<String> = opts
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v, true)))
            .chain(
                self.extra
                    .iter()
                    .map(|(k, v)| format!("{k}={}", encode(v, true))),
            )
            .collect();
        if !query.is_empty() {
            out.push('?');
            out.push_str(&query.join("&"));
        }
        out
    }

    /// The first host as (name, port), for the connection list, the title
    /// bar and the SSH tunnel's target.
    pub fn first_host(&self) -> (String, u16) {
        let Some(h) = self.hosts.first() else {
            return ("localhost".into(), DEFAULT_PORT);
        };
        // `[::1]:27017`, `host:27017`, or a bare host.
        if let Some(rest) = h.strip_prefix('[')
            && let Some((addr, tail)) = rest.split_once(']')
        {
            let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
            return (addr.to_string(), port.unwrap_or(DEFAULT_PORT));
        }
        match h.rsplit_once(':') {
            Some((name, port)) if port.parse::<u16>().is_ok() => {
                (name.to_string(), port.parse().unwrap_or(DEFAULT_PORT))
            }
            _ => (h.clone(), DEFAULT_PORT),
        }
    }

    /// The extra options as `key=value&key=value`, for the dialog's field.
    pub fn extra_text(&self) -> String {
        self.extra
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&")
    }

    /// Read the dialog's `key=value&key=value` field back.
    pub fn set_extra_text(&mut self, text: &str) {
        self.extra = text
            .split(['&', ';', '\n'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (k.trim().to_string(), v.trim().to_string())
            })
            .collect();
    }
}

fn flag(on: bool) -> &'static str {
    if on { "true" } else { "" }
}

/// Percent-encode everything but the unreserved characters. Option values
/// (`query`) also keep `/ : @ ! $ ' ( ) * ,` readable, so file paths and
/// tag sets don't turn into escapes.
fn encode(s: &str, query: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let c = b as char;
        let keep = c.is_ascii_alphanumeric()
            || matches!(c, '-' | '.' | '_' | '~')
            || (query
                && matches!(
                    c,
                    '/' | ':' | '@' | '!' | '$' | '\'' | '(' | ')' | '*' | ','
                ));
        if keep {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_string() {
        let u = MongoUri::parse(
            "mongodb://app%40corp:p%2Fss@db1.example.com:27017,db2.example.com:27018/shop\
             ?authSource=admin&replicaSet=rs0&readPreference=secondary&tls=true\
             &tlsCAFile=/etc/ca.pem&retryWrites=false&appName=reports",
        )
        .unwrap();
        assert!(!u.srv);
        assert_eq!(u.user, "app@corp");
        assert_eq!(u.password.as_deref(), Some("p/ss"));
        assert_eq!(u.hosts, ["db1.example.com:27017", "db2.example.com:27018"]);
        assert_eq!(u.database, "shop");
        assert_eq!(u.auth_source, "admin");
        assert_eq!(u.replica_set, "rs0");
        assert_eq!(u.read_preference, "secondary");
        assert_eq!(u.tls, Some(true));
        assert_eq!(u.tls_ca_file, "/etc/ca.pem");
        assert_eq!(
            u.extra,
            [
                ("retryWrites".to_string(), "false".to_string()),
                ("appName".to_string(), "reports".to_string())
            ]
        );
        assert_eq!(u.first_host(), ("db1.example.com".to_string(), 27017));
    }

    #[test]
    fn builds_without_the_password_and_parses_back() {
        let mut u = MongoUri::parse(
            "mongodb+srv://me:secret@cluster0.example.com/?retryWrites=true&w=majority",
        )
        .unwrap();
        assert!(u.srv);
        assert_eq!(u.password.as_deref(), Some("secret"));
        assert_eq!(
            u.build(),
            "mongodb+srv://me@cluster0.example.com/?retryWrites=true&w=majority"
        );
        u.user = "a b:c".into();
        u.database = "my db".into();
        u.auth_mechanism = "SCRAM-SHA-256".into();
        u.tls_cert_key_file = "/Users/me/client key.pem".into();
        u.password = None;
        let built = u.build();
        assert_eq!(
            built,
            "mongodb+srv://a%20b%3Ac@cluster0.example.com/my%20db?authMechanism=SCRAM-SHA-256\
             &tlsCertificateKeyFile=/Users/me/client%20key.pem&retryWrites=true&w=majority"
        );
        assert_eq!(MongoUri::parse(&built).unwrap(), u);
    }

    #[test]
    fn minimal_strings_and_hosts() {
        let u = MongoUri::parse("mongodb://localhost").unwrap();
        assert_eq!(u.build(), "mongodb://localhost/");
        assert_eq!(u.first_host(), ("localhost".to_string(), DEFAULT_PORT));
        let v6 = MongoUri::parse("mongodb://[::1]:37017/?directConnection=true").unwrap();
        assert!(v6.direct_connection);
        assert_eq!(v6.first_host(), ("::1".to_string(), 37017));
        // A query without the slash still parses.
        let q = MongoUri::parse("mongodb://h:1?replicaSet=x").unwrap();
        assert_eq!((q.hosts.len(), q.replica_set.as_str()), (1, "x"));
        assert!(MongoUri::parse("postgres://h").is_err());
        assert!(MongoUri::parse("mongodb:///db").is_err());
    }

    #[test]
    fn extra_options_round_trip_through_the_field() {
        let mut u = MongoUri::default();
        u.set_extra_text(" retryWrites=false & appName=x ;connectTimeoutMS=5000");
        assert_eq!(
            u.extra_text(),
            "retryWrites=false&appName=x&connectTimeoutMS=5000"
        );
    }
}
