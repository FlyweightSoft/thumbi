//! SSH tunnel for "Over SSH" connections, via `russh`.
//!
//! `open` connects + authenticates to the jump host, then listens on a
//! random `127.0.0.1` port; every TCP connection to it (sqlx pool
//! connections, the language server) is forwarded through an SSH
//! `direct-tcpip` channel to the database host:port *as seen from the jump
//! host*. Dropping the [`Tunnel`] closes the listener and the SSH session.
//!
//! The same sign-in also opens servers of their own ([`login`]): a shell
//! ([`shell`]) for the terminal, reached directly or through a jump host.
//!
//! Host keys follow OpenSSH semantics against `~/.ssh/known_hosts`: a known
//! matching key passes, an unknown host is trusted on first use and
//! recorded, a changed key is refused (possible MITM).

use std::path::PathBuf;
use std::sync::Arc;

use russh::client;
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use tokio::net::TcpListener;

use crate::db::SshConfig;

pub mod config;
pub mod exec;
pub mod scp;
pub mod sftp;
pub mod shell;

pub struct Client {
    host: String,
    port: u16,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Host certificates aren't pinned in known_hosts: accept like OpenSSH
        // does once the CA is trusted (not configurable here yet).
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key,
            PublicKeyOrCertificate::Certificate(_) => return Ok(true),
        };
        let file = known_hosts_file();
        match check_known_hosts_path(&self.host, self.port, key, &file) {
            Ok(true) => Ok(true),
            // Unknown host: trust on first use, like `ssh` with accept-new.
            Ok(false) => {
                let _ = learn_known_hosts_path(&self.host, self.port, key, &file);
                Ok(true)
            }
            // Recorded key differs: refuse.
            Err(_) => Ok(false),
        }
    }
}

/// A live tunnel; keep it for as long as the pool uses it.
pub struct Tunnel {
    pub local_port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `~/.ssh/known_hosts`, or `$THUMBI_KNOWN_HOSTS` (tests use a temp file).
fn known_hosts_file() -> PathBuf {
    crate::env::var_os("KNOWN_HOSTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| expand_home("~/.ssh/known_hosts"))
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// Who signs in where. `secret` is the password, or the key's passphrase
/// when `key_path` is set (an empty key path: the default keys in `~/.ssh`).
#[derive(Clone)]
pub struct Login {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_path: Option<String>,
    pub secret: Option<String>,
}

impl Login {
    pub fn of(cfg: &SshConfig, secret: Option<String>) -> Self {
        Self {
            host: cfg.host.clone(),
            port: cfg.port,
            user: cfg.user.clone(),
            key_path: cfg.key_path.clone(),
            secret,
        }
    }
}

type Handle = client::Handle<Client>;

/// A signed-in connection to a server (and the jump host it goes through,
/// kept alive with it).
pub struct Session {
    pub handle: Handle,
    _jump: Option<Box<Session>>,
}

fn client_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(std::time::Duration::from_secs(30)),
        nodelay: true,
        ..Default::default()
    })
}

/// The key files to try: the named one, or the usual defaults.
fn key_files(path: &str) -> Vec<PathBuf> {
    if !path.trim().is_empty() {
        return vec![expand_home(path.trim())];
    }
    ["~/.ssh/id_ed25519", "~/.ssh/id_rsa", "~/.ssh/id_ecdsa"]
        .iter()
        .map(|p| expand_home(p))
        .filter(|p| p.exists())
        .collect()
}

async fn authenticate(session: &mut Handle, login: &Login) -> Result<(), String> {
    let secret = login.secret.as_deref().filter(|s| !s.is_empty());
    let ok = match &login.key_path {
        Some(path) => {
            let files = key_files(path);
            if files.is_empty() {
                return Err("No SSH key found in ~/.ssh (id_ed25519, id_rsa, id_ecdsa).".into());
            }
            let mut ok = false;
            for file in files {
                let key = load_secret_key(&file, secret)
                    .map_err(|e| format!("SSH key {}: {e}", file.display()))?;
                let hash = session
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|e| e.to_string())?
                    .flatten();
                let auth = session
                    .authenticate_publickey(
                        &login.user,
                        PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                    )
                    .await
                    .map_err(|e| format!("SSH authentication error: {e}"))?;
                if auth.success() {
                    ok = true;
                    break;
                }
            }
            ok
        }
        None => session
            .authenticate_password(&login.user, secret.unwrap_or_default())
            .await
            .map_err(|e| format!("SSH authentication error: {e}"))?
            .success(),
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "SSH authentication failed for {}@{}",
            login.user, login.host
        ))
    }
}

/// Connect and sign in, directly or through `via` (a jump host).
pub async fn login(to: Login, via: Option<Login>) -> Result<Session, String> {
    let handler = Client {
        host: to.host.clone(),
        port: to.port,
    };
    let failed = |e: russh::Error| format!("SSH connect to {}:{} failed: {e}", to.host, to.port);
    let (mut handle, jump) = match via {
        Some(via) => {
            let jump = Box::pin(login(via, None)).await?;
            let stream = jump
                .handle
                .channel_open_direct_tcpip(to.host.clone(), u32::from(to.port), "127.0.0.1", 0)
                .await
                .map_err(|e| format!("The jump host can't reach {}:{}: {e}", to.host, to.port))?
                .into_stream();
            let handle = client::connect_stream(client_config(), stream, handler)
                .await
                .map_err(failed)?;
            (handle, Some(Box::new(jump)))
        }
        None => {
            let handle = client::connect(client_config(), (to.host.as_str(), to.port), handler)
                .await
                .map_err(failed)?;
            (handle, None)
        }
    };
    authenticate(&mut handle, &to).await?;
    Ok(Session {
        handle,
        _jump: jump,
    })
}

/// Connect to the jump host and start forwarding `127.0.0.1:<local_port>`
/// → `target_host:target_port`. `secret` is the SSH password, or the key
/// passphrase when `cfg.key_path` is set. Runs on the tokio runtime.
pub async fn open(
    cfg: SshConfig,
    secret: Option<String>,
    target_host: String,
    target_port: u16,
) -> Result<Tunnel, String> {
    let session = Arc::new(login(Login::of(&cfg, secret), None).await?);
    forward(session, 0, target_host, target_port).await
}

/// Listen on `127.0.0.1:local_port` (0 = any free port) and carry every
/// connection through `session` to `target_host:target_port`, as the server
/// sees that address. Dropping the [`Tunnel`] stops listening.
pub async fn forward(
    session: Arc<Session>,
    local_port: u16,
    target_host: String,
    target_port: u16,
) -> Result<Tunnel, String> {
    let listener = TcpListener::bind(("127.0.0.1", local_port))
        .await
        .map_err(|e| format!("local port {local_port}: {e}"))?;
    let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, peer)) = listener.accept().await else {
                break;
            };
            let session = session.clone();
            let target_host = target_host.clone();
            tokio::spawn(async move {
                let channel = session
                    .handle
                    .channel_open_direct_tcpip(
                        target_host,
                        u32::from(target_port),
                        peer.ip().to_string(),
                        u32::from(peer.port()),
                    )
                    .await;
                if let Ok(channel) = channel {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                }
            });
        }
    });
    Ok(Tunnel { local_port, task })
}

#[cfg(test)]
mod tests {
    use super::expand_home;

    #[test]
    fn tilde_expands_to_home() {
        let p = expand_home("~/.ssh/id_ed25519");
        assert!(p.ends_with(".ssh/id_ed25519") && !p.to_string_lossy().starts_with('~'));
        assert_eq!(expand_home("/etc/key").to_string_lossy(), "/etc/key");
    }

    /// Against a real server: set `THUMBI_TEST_SSH` to its port on
    /// 127.0.0.1 and `THUMBI_TEST_SSH_KEY` to a key it accepts for the
    /// current user (and `THUMBI_KNOWN_HOSTS` to a scratch file).
    #[test]
    fn signs_in_and_runs_a_shell_also_through_a_jump_host() {
        use super::shell::{In, Out};
        let (Ok(port), Ok(key)) = (
            std::env::var("THUMBI_TEST_SSH"),
            std::env::var("THUMBI_TEST_SSH_KEY"),
        ) else {
            return;
        };
        let login = super::Login {
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            user: std::env::var("USER").unwrap(),
            key_path: Some(key),
            secret: None,
        };
        crate::db::runtime().block_on(async {
            // A tunnel to the server's own SSH port answers with its banner.
            {
                use tokio::io::AsyncReadExt as _;
                let session = std::sync::Arc::new(super::login(login.clone(), None).await.unwrap());
                let tunnel = super::forward(session, 0, "127.0.0.1".into(), login.port)
                    .await
                    .unwrap();
                let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", tunnel.local_port))
                    .await
                    .unwrap();
                let mut banner = [0u8; 4];
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    socket.read_exact(&mut banner),
                )
                .await
                .expect("the tunnel answers in time")
                .unwrap();
                assert_eq!(&banner, b"SSH-");
            }
            for via in [None, Some(login.clone())] {
                let session = super::login(login.clone(), via).await.unwrap();
                let mut shell = super::shell::open(&session, 80, 24).await.unwrap();
                shell
                    .tx
                    .send(In::Data(b"echo marker-$((6*7))\n".to_vec()))
                    .unwrap();
                shell.tx.send(In::Resize(100, 30)).unwrap();
                let mut seen = String::new();
                while !seen.contains("marker-42") {
                    let out =
                        tokio::time::timeout(std::time::Duration::from_secs(10), shell.rx.recv())
                            .await
                            .expect("the shell answers in time");
                    match out {
                        Some(Out::Data(bytes)) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                        other => panic!("shell ended early: {}", other.is_some()),
                    }
                }
                shell.tx.send(In::Data(b"exit\n".to_vec())).unwrap();
                loop {
                    match shell.rx.recv().await {
                        Some(Out::Closed(why)) => {
                            assert!(why.starts_with("Session ended"), "{why}");
                            break;
                        }
                        Some(Out::Data(_)) => {}
                        None => panic!("closed without a reason"),
                    }
                }
            }
        });
    }
}
