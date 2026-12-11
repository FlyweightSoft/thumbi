//! `~/.ssh/config` as server profiles: every named host (not a pattern)
//! becomes one, with what `Host *`-style blocks add to it.

use crate::db::{SavedConnection, SshConfig, SslMode};
use crate::engine::Engine;

/// The group imported servers go into.
pub const GROUP: &str = "SSH Config";

/// One `Host` block: its patterns and its settings, in file order.
struct Block {
    patterns: Vec<String>,
    options: Vec<(String, String)>,
}

fn is_pattern(name: &str) -> bool {
    name.contains(['*', '?', '!'])
}

/// `*` and `?` matching, as ssh does for `Host` patterns.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

impl Block {
    /// A negated pattern (`!name`) that matches rules the block out.
    fn matches(&self, host: &str) -> bool {
        let mut any = false;
        for pattern in &self.patterns {
            match pattern.strip_prefix('!') {
                Some(not) if glob(not, host) => return false,
                Some(_) => {}
                None => any |= glob(pattern, host),
            }
        }
        any
    }
}

/// `Key value`, `Key=value`, with quotes and comments removed.
fn key_value(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let split = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let (key, rest) = line.split_at(split);
    let value = rest
        .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
        .trim()
        .trim_matches('"');
    (!value.is_empty()).then(|| (key.to_ascii_lowercase(), value.to_string()))
}

fn blocks(text: &str) -> Vec<Block> {
    // Settings before the first `Host` apply to every host.
    let mut blocks = vec![Block {
        patterns: vec!["*".to_string()],
        options: Vec::new(),
    }];
    for line in text.lines() {
        let Some((key, value)) = key_value(line) else {
            continue;
        };
        match key.as_str() {
            "host" => blocks.push(Block {
                patterns: value.split_whitespace().map(str::to_string).collect(),
                options: Vec::new(),
            }),
            // (`Match` blocks depend on things known only when connecting.)
            "match" => blocks.push(Block {
                patterns: Vec::new(),
                options: Vec::new(),
            }),
            _ => {
                if let Some(block) = blocks.last_mut() {
                    block.options.push((key, value));
                }
            }
        }
    }
    blocks
}

/// `[user@]host[:port]`, the first hop of a `ProxyJump`.
fn jump(value: &str, default_user: &str) -> Option<SshConfig> {
    let first = value.split(',').next()?.trim();
    if first.is_empty() || first.eq_ignore_ascii_case("none") {
        return None;
    }
    let (user, rest) = match first.split_once('@') {
        Some((user, rest)) => (user.to_string(), rest),
        None => (default_user.to_string(), first),
    };
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, port.parse().unwrap_or(22)),
        _ => (rest, 22),
    };
    Some(SshConfig {
        host: host.to_string(),
        port,
        user,
        key_path: Some(String::new()),
        server: None,
    })
}

/// The servers a config file names. `me`: the user when none is set.
pub fn servers(text: &str, me: &str) -> Vec<SavedConnection> {
    let blocks = blocks(text);
    let mut out: Vec<SavedConnection> = Vec::new();
    for block in &blocks {
        for name in block.patterns.iter().filter(|p| !is_pattern(p)) {
            if out.iter().any(|c| &c.name == name) {
                continue;
            }
            // ssh keeps the first value it finds for each setting.
            let option = |key: &str| {
                blocks
                    .iter()
                    .filter(|b| b.matches(name))
                    .flat_map(|b| b.options.iter())
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            };
            let user = option("user").unwrap_or_else(|| me.to_string());
            let host = option("hostname")
                .map(|h| h.replace("%h", name))
                .unwrap_or_else(|| name.clone());
            out.push(SavedConnection {
                engine: Engine::Ssh,
                id: crate::db::new_connection_id(),
                name: name.clone(),
                keychain_name: None,
                host,
                port: option("port").and_then(|p| p.parse().ok()).unwrap_or(22),
                database: String::new(),
                user: user.clone(),
                ssl: SslMode::Prefer,
                folder: Some(GROUP.to_string()),
                tag: None,
                last_used: None,
                // A jump host named in the same file is filled in below.
                ssh: option("proxyjump").and_then(|j| jump(&j, &user)),
                status_color: None,
                uri: None,
                // No key named: the default keys are tried.
                key_path: Some(option("identityfile").unwrap_or_default()),
                kube: None,
                s3: None,
                firestore: None,
                forwards: Vec::new(),
                projects: Vec::new(),
            });
        }
    }
    // `ProxyJump bastion`, where `bastion` is itself a host of the file.
    let known: Vec<(String, String, u16, String, Option<String>)> = out
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                c.host.clone(),
                c.port,
                c.user.clone(),
                c.key_path.clone(),
            )
        })
        .collect();
    for conn in &mut out {
        if let Some(via) = &mut conn.ssh
            && let Some((_, host, port, user, key)) = known.iter().find(|k| k.0 == via.host)
        {
            via.host = host.clone();
            via.port = *port;
            via.user = user.clone();
            via.key_path = key.clone();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{glob, servers};

    const CONFIG: &str = r#"
# work
Host bastion
    HostName bastion.example.com
    User ops
    Port 2222
    IdentityFile ~/.ssh/work

Host web db
    HostName %h.internal
    ProxyJump bastion

Host pi
    HostName=192.168.1.20
    ProxyJump none

Host *.internal !db.internal
    User nobody

Host *
    User deploy
    IdentityFile "~/.ssh/id_ed25519"
"#;

    #[test]
    fn patterns_match_like_ssh() {
        assert!(glob("*", "anything"));
        assert!(glob("*.example.com", "a.example.com"));
        assert!(!glob("*.example.com", "example.com"));
        assert!(glob("web-?", "web-1"));
        assert!(!glob("web-?", "web-12"));
        assert!(glob("a*b*c", "a--b--c"));
    }

    #[test]
    fn reads_hosts_defaults_and_jump_hosts() {
        let list = servers(CONFIG, "me");
        let names: Vec<_> = list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["bastion", "web", "db", "pi"]);

        let bastion = &list[0];
        assert_eq!(
            (bastion.host.as_str(), bastion.port, bastion.user.as_str()),
            ("bastion.example.com", 2222, "ops")
        );
        assert_eq!(bastion.key_path.as_deref(), Some("~/.ssh/work"));
        assert!(bastion.ssh.is_none());

        // `%h`, the defaults of `Host *`, and the jump host's own settings.
        let web = &list[1];
        assert_eq!(
            (web.host.as_str(), web.port, web.user.as_str()),
            ("web.internal", 22, "deploy")
        );
        assert_eq!(web.key_path.as_deref(), Some("~/.ssh/id_ed25519"));
        let via = web.ssh.as_ref().expect("a jump host");
        assert_eq!(
            (via.host.as_str(), via.port, via.user.as_str()),
            ("bastion.example.com", 2222, "ops")
        );
        assert_eq!(via.key_path.as_deref(), Some("~/.ssh/work"));

        // `ProxyJump none` is no jump host; `Key=value` is read.
        let pi = &list[3];
        assert_eq!(pi.host, "192.168.1.20");
        assert!(pi.ssh.is_none());
        assert!(list.iter().all(|c| c.is_valid()));
    }

    #[test]
    fn a_file_with_only_patterns_has_no_servers() {
        assert!(servers("Host *\n  User me\n", "me").is_empty());
        assert!(servers("", "me").is_empty());
    }
}
