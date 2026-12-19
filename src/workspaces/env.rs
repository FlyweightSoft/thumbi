//! A workspace's environments (dev, staging, prod…): the variables a
//! terminal starts with, and config folders of its own for the CLIs, so a
//! login made in one project's terminal is never seen by another's.
//!
//! What applies to a profile comes from two places: this Mac (the user's
//! own logins, and [`Shared`] secrets every profile gets) and the profile,
//! which only changes what was chosen for it.
//!
//! The variables are kept as `.env` text in the Keychain, one entry per
//! environment and one for the shared ones; the files only have names.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Workspace;

const KEYCHAIN_SERVICE: &str = "workspace-env";

/// Variables to start from for Dokploy, which has no config folder to move.
pub const DOKPLOY_VARIABLES: &str = "DOKPLOY_URL=\nDOKPLOY_AUTH_TOKEN=\n";

/// A short id that hasn't been given before.
pub fn new_id() -> String {
    use sha2::Digest as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!(
        "{now}-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    hex::encode(&sha2::Sha256::digest(seed.as_bytes())[..6])
}

/// A command-line tool whose config can live in a folder of the
/// environment's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cli {
    Aws,
    Gcloud,
    Az,
    Kubectl,
    Helm,
    Oci,
    Docker,
    Firebase,
    Stripe,
    Gh,
    Npm,
    Claude,
    Codex,
}

/// Whether a profile's copy of a CLI is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// Not separate: the user's own, and whether there is any config.
    ThisMac {
        found: bool,
    },
    /// A variable signs it in, whatever its config says.
    Variable(String),
    /// The user's shell sets this one itself, after Thumbi's, so neither
    /// the profile's login nor its secret is what the CLI uses.
    Shell(String),
    SignedIn,
    SignedOut,
    /// It has settings but nothing to sign in to.
    SettingsOnly,
}

impl Cli {
    pub const ALL: [Cli; 13] = [
        Cli::Aws,
        Cli::Gcloud,
        Cli::Az,
        Cli::Kubectl,
        Cli::Helm,
        Cli::Oci,
        Cli::Docker,
        Cli::Firebase,
        Cli::Stripe,
        Cli::Gh,
        Cli::Npm,
        Cli::Claude,
        Cli::Codex,
    ];

    /// The ones Thumbi 0.4 and older can read in the workspaces file.
    /// They give up on the whole file at a name they don't know.
    const FIRST: [Cli; 7] = [
        Cli::Aws,
        Cli::Gcloud,
        Cli::Kubectl,
        Cli::Helm,
        Cli::Oci,
        Cli::Docker,
        Cli::Firebase,
    ];

    /// The command's name, also its folder's.
    pub fn label(self) -> &'static str {
        match self {
            Cli::Aws => "aws",
            Cli::Gcloud => "gcloud",
            Cli::Az => "az",
            Cli::Kubectl => "kubectl",
            Cli::Helm => "helm",
            Cli::Oci => "oci",
            Cli::Docker => "docker",
            Cli::Firebase => "firebase",
            Cli::Stripe => "stripe",
            Cli::Gh => "gh",
            Cli::Npm => "npm",
            Cli::Claude => "claude",
            Cli::Codex => "codex",
        }
    }

    fn named(name: &str) -> Option<Cli> {
        Cli::ALL.into_iter().find(|c| c.label() == name)
    }

    /// Those that only move with all of `~/.config`: they are separate
    /// together or not at all.
    fn moves_config_home(self) -> bool {
        matches!(self, Cli::Firebase | Cli::Stripe)
    }

    /// Its folder in the profile's.
    fn folder(self) -> &'static str {
        if self.moves_config_home() {
            Cli::Firebase.label()
        } else {
            self.label()
        }
    }

    /// What keeping it separate costs, where that isn't obvious.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Cli::Firebase | Cli::Stripe => Some(
                "firebase and stripe are separate together: every other tool that reads \
                 ~/.config gets a fresh folder in this terminal too. Stripe's live keys \
                 stay in this Mac's Keychain.",
            ),
            Cli::Docker => Some(
                "Docker usually keeps registry passwords in this Mac's Keychain, which every \
                 profile can read: only its settings and contexts are separate.",
            ),
            Cli::Aws => Some("SSO sessions are cached in ~/.aws, for every profile."),
            Cli::Gcloud => Some(
                "Until you sign in here For Your Code, programs that use Google's libraries \
                 can still find this Mac's default credentials.",
            ),
            Cli::Gh => Some(
                "Until you sign in here, gh and git can still use this Mac's login from the \
                 Keychain. Signed in, the token is a file only you can read.",
            ),
            _ => None,
        }
    }

    /// The commands that sign it in, each with what to call it. `{dir}`
    /// is its folder in the profile's.
    pub fn sign_in(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Cli::Aws => &[
                ("With SSO", "aws configure sso"),
                ("With Access Keys", "aws configure"),
            ],
            Cli::Gcloud => &[
                ("Your Account", "gcloud auth login"),
                ("For Your Code", "gcloud auth application-default login"),
            ],
            Cli::Az => &[("Sign In", "az login")],
            Cli::Oci => &[
                // They write to ~/.oci whatever the config's variable says:
                // the config has an option, the keys only follow HOME.
                (
                    "For an Hour (Session)",
                    "env HOME={dir} oci session authenticate --profile-name DEFAULT \
                     --config-location {dir}/config",
                ),
                (
                    "To Stay (API Key)",
                    "env HOME={dir} oci setup bootstrap --profile-name DEFAULT \
                     --config-location {dir}/config",
                ),
            ],
            Cli::Docker => &[("Sign In", "docker login")],
            Cli::Firebase => &[("Sign In", "firebase login")],
            Cli::Stripe => &[("Sign In", "stripe login")],
            Cli::Gh => &[("Sign In", "gh auth login --insecure-storage")],
            Cli::Npm => &[("Sign In", "npm login")],
            Cli::Claude => &[("Sign In", "claude auth login")],
            Cli::Codex => &[("Sign In", "codex login")],
            Cli::Kubectl | Cli::Helm => &[],
        }
    }

    /// Variables that sign it in over any login it has. The first that is
    /// set is the one shown.
    fn login_variables(self) -> &'static [&'static str] {
        match self {
            Cli::Aws => &["AWS_ACCESS_KEY_ID", "AWS_WEB_IDENTITY_TOKEN_FILE"],
            Cli::Gcloud => &[
                "CLOUDSDK_AUTH_ACCESS_TOKEN",
                "CLOUDSDK_AUTH_ACCESS_TOKEN_FILE",
            ],
            Cli::Kubectl => &["KUBECONFIG"],
            Cli::Docker => &["DOCKER_AUTH_CONFIG"],
            Cli::Firebase => &["FIREBASE_TOKEN"],
            Cli::Stripe => &["STRIPE_API_KEY"],
            Cli::Gh => &["GH_TOKEN", "GITHUB_TOKEN"],
            Cli::Claude => &[
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN",
            ],
            Cli::Codex => &["CODEX_API_KEY"],
            Cli::Az | Cli::Helm | Cli::Oci | Cli::Npm => &[],
        }
    }

    /// Variables that change whose login it uses without being one.
    fn account_variables(self) -> &'static [&'static str] {
        match self {
            Cli::Aws => &[
                "AWS_SECRET_ACCESS_KEY",
                "AWS_SESSION_TOKEN",
                "AWS_PROFILE",
                "AWS_DEFAULT_PROFILE",
                "AWS_ROLE_ARN",
            ],
            Cli::Gcloud => &[
                "GOOGLE_APPLICATION_CREDENTIALS",
                "CLOUDSDK_ACTIVE_CONFIG_NAME",
                "CLOUDSDK_CORE_ACCOUNT",
            ],
            Cli::Firebase => &["GOOGLE_APPLICATION_CREDENTIALS"],
            Cli::Gh => &["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"],
            Cli::Oci => &[
                "OCI_CLI_AUTH",
                "OCI_CLI_PROFILE",
                "OCI_CLI_USER",
                "OCI_CLI_TENANCY",
                "OCI_CLI_FINGERPRINT",
                "OCI_CLI_KEY_FILE",
                "OCI_CLI_KEY_CONTENT",
                "OCI_CLI_SECURITY_TOKEN_FILE",
            ],
            _ => &[],
        }
    }

    /// All of the variables that decide whose login it uses: those, and
    /// the ones that say where its config is.
    fn deciding(self) -> Vec<&'static str> {
        let mut out = self.login_variables().to_vec();
        out.extend(self.account_variables());
        out.extend(self.variables(Path::new("")).into_iter().map(|(n, _)| n));
        out
    }

    /// The variables that move its config into `dir`.
    fn variables(self, dir: &Path) -> Vec<(&'static str, PathBuf)> {
        match self {
            Cli::Aws => vec![
                ("AWS_CONFIG_FILE", dir.join("config")),
                ("AWS_SHARED_CREDENTIALS_FILE", dir.join("credentials")),
            ],
            Cli::Gcloud => vec![("CLOUDSDK_CONFIG", dir.to_path_buf())],
            Cli::Az => vec![("AZURE_CONFIG_DIR", dir.to_path_buf())],
            Cli::Kubectl => vec![("KUBECONFIG", dir.join("config"))],
            Cli::Helm => vec![
                ("HELM_CONFIG_HOME", dir.join("config")),
                ("HELM_DATA_HOME", dir.join("data")),
                ("HELM_CACHE_HOME", dir.join("cache")),
            ],
            Cli::Oci => vec![
                ("OCI_CLI_CONFIG_FILE", dir.join("config")),
                ("OCI_CLI_RC_FILE", dir.join("oci_cli_rc")),
            ],
            Cli::Docker => vec![("DOCKER_CONFIG", dir.to_path_buf())],
            Cli::Firebase | Cli::Stripe => vec![("XDG_CONFIG_HOME", dir.to_path_buf())],
            Cli::Gh => vec![("GH_CONFIG_DIR", dir.to_path_buf())],
            Cli::Npm => vec![("NPM_CONFIG_USERCONFIG", dir.join("npmrc"))],
            Cli::Claude => vec![("CLAUDE_CONFIG_DIR", dir.to_path_buf())],
            Cli::Codex => vec![("CODEX_HOME", dir.to_path_buf())],
        }
    }

    /// The user's own config for it that can be copied: where it is under
    /// their home folder, and where it goes in the private one. (Not gh's
    /// and Claude's: their logins are in the Keychain, not in the files.)
    fn own_config(self) -> Vec<(&'static str, &'static str)> {
        match self {
            Cli::Aws => vec![
                (".aws/config", "config"),
                (".aws/credentials", "credentials"),
            ],
            Cli::Gcloud => vec![(".config/gcloud", "")],
            Cli::Az => vec![(".azure", "")],
            Cli::Kubectl => vec![(".kube/config", "config")],
            Cli::Oci => vec![(".oci/config", "config"), (".oci/oci_cli_rc", "oci_cli_rc")],
            Cli::Docker => vec![(".docker/config.json", "config.json")],
            Cli::Firebase => vec![(
                ".config/configstore/firebase-tools.json",
                "configstore/firebase-tools.json",
            )],
            Cli::Stripe => vec![(".config/stripe/config.toml", "stripe/config.toml")],
            Cli::Npm => vec![(".npmrc", "npmrc")],
            Cli::Codex => vec![
                (".codex/auth.json", "auth.json"),
                (".codex/config.toml", "config.toml"),
            ],
            Cli::Helm | Cli::Gh | Cli::Claude => vec![],
        }
    }

    /// The user's own login can be copied into a profile.
    pub fn copies(self) -> bool {
        !self.own_config().is_empty()
    }

    /// The user has config of their own for it. (Only looked for.)
    fn on_this_mac(self, home: &Path) -> bool {
        match self {
            // (Nothing to sign in to, so nothing is missing.)
            Cli::Helm => true,
            Cli::Gh => home.join(".config/gh/hosts.yml").exists(),
            Cli::Claude => home.join(".claude.json").exists(),
            _ => self
                .own_config()
                .iter()
                .any(|(from, _)| home.join(from).exists()),
        }
    }

    /// Whether the config in a profile's own folder for it has a login.
    fn signed_in(self, dir: &Path) -> bool {
        let read = |file: &str| {
            let path = dir.join(file);
            // (Never a config this big; don't read whatever it is.)
            std::fs::metadata(&path)
                .is_ok_and(|m| m.len() < 4 << 20)
                .then(|| std::fs::read_to_string(&path).ok())
                .flatten()
                .unwrap_or_default()
        };
        let has = |file: &str, marks: &[&str]| {
            let text = read(file);
            marks.iter().any(|m| text.contains(m))
        };
        match self {
            Cli::Aws => {
                has("credentials", &["aws_access_key_id"]) || has("config", &["sso_start_url"])
            }
            Cli::Gcloud => {
                let active = read("active_config");
                let name = match active.trim() {
                    "" => "default",
                    name => name,
                };
                has(&format!("configurations/config_{name}"), &["account"])
            }
            Cli::Az => has("azureProfile.json", &["\"tenantId\""]),
            Cli::Kubectl => has("config", &["server:"]),
            Cli::Helm => false,
            Cli::Oci => has("config", &["key_file", "security_token_file"]),
            Cli::Docker => serde_json::from_str::<serde_json::Value>(&read("config.json"))
                .is_ok_and(|v| v["auths"].as_object().is_some_and(|a| !a.is_empty())),
            Cli::Firebase => has("configstore/firebase-tools.json", &["refresh_token"]),
            Cli::Stripe => has("stripe/config.toml", &["api_key"]),
            Cli::Gh => has("hosts.yml", &["oauth_token:", "user:"]),
            Cli::Npm => has("npmrc", &["_authToken", "_auth="]),
            Cli::Claude => has(
                ".claude.json",
                &["\"oauthAccount\": {", "\"oauthAccount\":{"],
            ),
            Cli::Codex => has("auth.json", &["token", "API_KEY"]),
        }
    }
}

/// A separate `gh` has its own github.com token in its folder. Only a
/// name there isn't enough: the token is then in the computer's Keychain,
/// where gh takes another account's once this one's is gone.
fn gh_token_kept(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join("hosts.yml"))
        .ok()
        .and_then(|text| serde_norway::from_str::<serde_norway::Value>(&text).ok())
        .is_some_and(|hosts| {
            hosts[crate::github::HOST]["oauth_token"]
                .as_str()
                .is_some_and(|token| !token.is_empty())
        })
}

/// Where a secret a terminal gets (or doesn't) comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    Profile,
    /// The profile's, in place of this Mac's.
    Replaces,
    ThisMac,
    /// This Mac's, held back: the CLI it signs in is separate here.
    HeldBack(Cli),
}

/// Every secret's name with where it comes from: the profile's own, then
/// this Mac's that it doesn't replace.
pub fn origins(private: &[Cli], own: &[String], shared: &[String]) -> Vec<(String, From)> {
    let mut out: Vec<(String, From)> = own
        .iter()
        .map(|name| {
            let from = if shared.contains(name) {
                From::Replaces
            } else {
                From::Profile
            };
            (name.clone(), from)
        })
        .collect();
    for name in shared.iter().filter(|n| !own.contains(n)) {
        let held = Cli::ALL
            .into_iter()
            .find(|cli| is_separate(private, *cli) && cli.deciding().contains(&name.as_str()));
        out.push((name.clone(), held.map_or(From::ThisMac, From::HeldBack)));
    }
    out
}

/// A CLI keeps config of its own with these chosen.
pub fn is_separate(private: &[Cli], cli: Cli) -> bool {
    private.contains(&cli)
        || (cli.moves_config_home() && private.iter().any(|c| c.moves_config_home()))
}

/// Make a CLI separate, or give it back this Mac's config (with those
/// that can only move together).
pub fn set_separate(private: &mut Vec<Cli>, cli: Cli, on: bool) {
    let group: Vec<Cli> = Cli::ALL
        .into_iter()
        .filter(|c| *c == cli || (cli.moves_config_home() && c.moves_config_home()))
        .collect();
    private.retain(|c| !group.contains(c));
    if on {
        private.extend(group);
    }
}

/// What finds out who each CLI is signed in as.
pub struct Look {
    pub private: Vec<Cli>,
    /// The secrets that are set (not empty, not held back).
    pub secrets: Vec<String>,
    /// What the user's shell sets itself ([`deciding_names`]).
    pub shell: Vec<String>,
    /// The profile's folder.
    pub folder: PathBuf,
    pub home: PathBuf,
}

/// Until 0.5.0 a separate firebase took gh's config with it: whether gh was
/// signed in there, and isn't separate in its own right since.
fn gh_beside_firebase(private: &[Cli], folder: &Path) -> bool {
    is_separate(private, Cli::Firebase)
        && !is_separate(private, Cli::Gh)
        && folder.join("firebase/gh/hosts.yml").exists()
}

/// Whether this profile in an oci config signs in with a session token. The
/// others in the file may use API keys.
fn oci_session(config: &str, profile: &str) -> bool {
    let mut here = false;
    for line in config.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.split(']').next()) {
            here = name.trim() == profile;
        } else if here
            && let Some((key, _)) = line.split_once(['=', ':'])
            && key.trim() == "security_token_file"
        {
            return true;
        }
    }
    false
}

/// Every variable worth asking the user's shell about.
pub fn deciding_names() -> Vec<&'static str> {
    let mut out: Vec<&str> = Cli::ALL.into_iter().flat_map(|c| c.deciding()).collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn login(cli: Cli, look: &Look) -> Login {
    let separate = is_separate(&look.private, cli);
    let secret = cli
        .login_variables()
        .iter()
        .find(|name| look.secrets.iter().any(|v| v == *name));
    if (separate || secret.is_some())
        && let Some(name) = cli
            .deciding()
            .into_iter()
            .find(|name| look.shell.iter().any(|v| v == name))
    {
        return Login::Shell(name.to_string());
    }
    if let Some(name) = secret {
        return Login::Variable(name.to_string());
    }
    if cli == Cli::Gh && gh_beside_firebase(&look.private, &look.folder) {
        return Login::SignedIn;
    }
    if !separate {
        return Login::ThisMac {
            found: cli.on_this_mac(&look.home),
        };
    }
    if cli == Cli::Helm {
        Login::SettingsOnly
    } else if cli.signed_in(&look.folder.join(cli.folder())) {
        Login::SignedIn
    } else {
        Login::SignedOut
    }
}

/// `.env` text with `name` set to `value`: its line replaced where it is,
/// or added at the end. Everything else stays as it was written.
pub fn set_line(text: &str, name: &str, value: &str) -> String {
    // Quotes keep what reading would take off.
    let bare = value.trim() == value && !value.starts_with(['"', '\'']);
    let line = if bare {
        format!("{name}={value}")
    } else {
        format!("{name}=\"{value}\"")
    };
    let mut out: Vec<String> = Vec::new();
    let mut placed = false;
    for old in text.lines() {
        if parse(old).first().is_some_and(|(n, _)| n == name) {
            if !placed {
                out.push(line.clone());
                placed = true;
            }
        } else {
            out.push(old.to_string());
        }
    }
    if !placed {
        out.push(line);
    }
    out.join("\n") + "\n"
}

/// `.env` text without `name`.
pub fn remove_line(text: &str, name: &str) -> String {
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| parse(line).first().is_none_or(|(n, _)| n != name))
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    kept.join("\n") + "\n"
}

/// A name a shell takes for a variable.
pub fn valid_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Keep `.env` text in a Keychain entry, or clear it when there is none.
fn keep(entry: &keyring::Entry, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    entry
        .set_password(text)
        .map_err(|e| format!("The Keychain didn't take the variables: {e}"))
}

fn kept(entry: &keyring::Entry) -> Result<String, String> {
    match entry.get_password() {
        Ok(text) => Ok(text),
        Err(keyring::Error::NoEntry) => Ok(String::new()),
        Err(e) => Err(format!("The Keychain didn't give the variables: {e}")),
    }
}

/// This Mac's secrets: every profile's terminals get them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shared {
    /// Names the Keychain entry, so another data folder has its own.
    id: String,
    pub names: Vec<String>,
}

impl Shared {
    fn path() -> PathBuf {
        crate::db::app_dir().join("shared-secrets.json")
    }

    pub fn load() -> Shared {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, &format!("this-mac/{}", self.id))
            .map_err(|e| e.to_string())
    }

    pub fn text(&self) -> Result<String, String> {
        // (By the id, not the names: text can be comments alone.)
        if self.id.is_empty() {
            return Ok(String::new());
        }
        kept(&self.entry()?)
    }

    pub fn store(&mut self, text: &str) -> Result<(), String> {
        if self.id.is_empty() {
            self.id = new_id();
        }
        keep(&self.entry()?, text)?;
        self.names = parse(text).into_iter().map(|(name, _)| name).collect();
        let file = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::db::write_atomic(&Self::path(), &file).map_err(|e| e.to_string())
    }
}

/// Lines of `.env` text as name / value pairs: blank lines, `#` comments
/// and a leading `export` are skipped, and quotes around a value come off.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if !valid_name(name) {
            continue;
        }
        let value = value.trim();
        let value = ['"', '\'']
            .iter()
            .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
            .unwrap_or(value);
        // The last line for a name wins, as in a shell.
        out.retain(|(n, _)| n != name);
        out.push((name.to_string(), value.to_string()));
    }
    out
}

/// A profile as the workspaces file has it.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    id: String,
    name: String,
    production: bool,
    /// Only those an older Thumbi knows ([`Cli::FIRST`]); the others are
    /// in [`Newer`].
    private: Vec<String>,
    variables: Vec<String>,
}

impl std::convert::From<Stored> for Environment {
    fn from(s: Stored) -> Environment {
        Environment {
            id: s.id,
            name: s.name,
            production: s.production,
            private: s
                .private
                .iter()
                .filter_map(|name| Cli::named(name))
                .collect(),
            variables: s.variables,
        }
    }
}

impl std::convert::From<Environment> for Stored {
    fn from(e: Environment) -> Stored {
        Stored {
            id: e.id,
            name: e.name,
            production: e.production,
            private: e
                .private
                .iter()
                .filter(|c| Cli::FIRST.contains(c))
                .map(|c| c.label().to_string())
                .collect(),
            variables: e.variables,
        }
    }
}

/// The separate CLIs Thumbi 0.4 doesn't know, by workspace and profile, in
/// a file of their own. In the workspaces file it would give up on all of
/// it, or drop them when it saves, and those CLIs would quietly be signed
/// in as the user again.
#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Newer(std::collections::BTreeMap<String, Vec<String>>);

impl Newer {
    pub fn of(all: &[Workspace]) -> Newer {
        let mut out = Newer::default();
        for w in all {
            for e in &w.environments {
                let names: Vec<String> = e
                    .private
                    .iter()
                    .filter(|c| !Cli::FIRST.contains(c))
                    .map(|c| c.label().to_string())
                    .collect();
                if !names.is_empty() {
                    out.0.insert(format!("{}/{}", w.id, e.id), names);
                }
            }
        }
        out
    }

    pub fn put_back(&self, all: &mut [Workspace]) {
        for w in all {
            for e in &mut w.environments {
                for name in self
                    .0
                    .get(&format!("{}/{}", w.id, e.id))
                    .into_iter()
                    .flatten()
                {
                    if let Some(cli) = Cli::named(name)
                        && !e.private.contains(&cli)
                    {
                        e.private.push(cli);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Stored", into = "Stored")]
pub struct Environment {
    pub id: String,
    pub name: String,
    /// Shown in red, so its terminals aren't mistaken for another's.
    pub production: bool,
    /// The CLIs that get a config folder of this environment's own.
    pub private: Vec<Cli>,
    /// The variables' names (their values are in the Keychain).
    pub variables: Vec<String>,
}

impl Environment {
    /// The environment this profile is for, read from its name ("dev",
    /// "staging", "prod"…) or its production mark. `None` when the name
    /// says nothing; such a profile shows under every filter.
    pub fn tag(&self) -> Option<crate::db::ConnTag> {
        use crate::db::ConnTag;
        let name = self.name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        if self.production || has(&["prod", "live"]) {
            Some(ConnTag::Production)
        } else if has(&["stag", "uat", "preprod"]) {
            Some(ConnTag::Staging)
        } else if has(&["test", "qa"]) {
            Some(ConnTag::Testing)
        } else if has(&["local"]) {
            Some(ConnTag::Local)
        } else if has(&["dev"]) {
            Some(ConnTag::Development)
        } else {
            None
        }
    }

    pub fn new(name: String) -> Environment {
        Environment {
            id: new_id(),
            production: ["prod", "production", "live"].contains(&name.to_lowercase().as_str()),
            name,
            // As on this Mac until something is made separate.
            private: Vec::new(),
            variables: Vec::new(),
        }
    }

    /// "4 secrets · separate aws, kubectl".
    pub fn summary(&self) -> String {
        let n = self.variables.len();
        let mut text = format!("{n} secret{}", if n == 1 { "" } else { "s" });
        if !self.private.is_empty() {
            let names: Vec<&str> = self.private.iter().map(|c| c.label()).collect();
            text.push_str(&format!(" · separate {}", names.join(", ")));
        }
        text
    }

    /// The folder its private CLI config lives in.
    pub fn folder(&self, workspace: &Workspace) -> PathBuf {
        crate::db::app_dir()
            .join("environments")
            .join(&workspace.id)
            .join(&self.id)
    }

    /// What a terminal starts with, given the private folder and the
    /// variables' text: the CLIs' config locations, this Mac's secrets,
    /// then the profile's own (which win), then where the terminal is.
    pub fn assemble(
        &self,
        workspace: &str,
        folder: &Path,
        shared: &str,
        text: &str,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut set = |name: &str, value: String| {
            out.retain(|(n, _)| n != name);
            out.push((name.to_string(), value));
        };
        for cli in Cli::ALL {
            if is_separate(&self.private, cli) {
                for (name, path) in cli.variables(&folder.join(cli.folder())) {
                    set(name, path.to_string_lossy().to_string());
                }
            }
        }
        // Google's libraries look in ~/.config/gcloud wherever gcloud's
        // own config is, and oci has to be told its login is a session.
        let adc = folder.join("gcloud/application_default_credentials.json");
        if is_separate(&self.private, Cli::Gcloud) && adc.exists() {
            set(
                "GOOGLE_APPLICATION_CREDENTIALS",
                adc.to_string_lossy().to_string(),
            );
        }
        let oci_profile = parse(text)
            .into_iter()
            .rfind(|(name, _)| name == "OCI_CLI_PROFILE")
            .map(|(_, value)| value)
            .or_else(|| std::env::var("OCI_CLI_PROFILE").ok())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "DEFAULT".to_string());
        if is_separate(&self.private, Cli::Oci)
            && std::fs::read_to_string(folder.join("oci/config"))
                .is_ok_and(|text| oci_session(&text, &oci_profile))
        {
            set("OCI_CLI_AUTH", "security_token".to_string());
        }
        // gh would follow the others out of ~/.config.
        if is_separate(&self.private, Cli::Firebase)
            && !is_separate(&self.private, Cli::Gh)
            && std::env::var_os("GH_CONFIG_DIR").is_none()
            && let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
        {
            // (Signed in there before gh could be separate: it stays so.)
            let gh = match gh_beside_firebase(&self.private, folder) {
                true => folder.join("firebase/gh"),
                false => config.join("gh"),
            };
            set("GH_CONFIG_DIR", gh.to_string_lossy().to_string());
        }
        let names = |pairs: &[(String, String)]| -> Vec<String> {
            pairs.iter().map(|(name, _)| name.clone()).collect()
        };
        let (shared, own) = (parse(shared), parse(text));
        let used = origins(&self.private, &names(&own), &names(&shared));
        for (name, value) in shared {
            if used.iter().any(|(n, f)| *n == name && *f == From::ThisMac) {
                set(&name, value);
            }
        }
        for (name, value) in own {
            set(&name, value);
        }
        set("WORKSPACE_NAME", workspace.to_string());
        set("WORKSPACE_ENV", self.name.clone());
        out
    }

    fn entry(&self, workspace: &Workspace) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, &format!("{}/{}", workspace.id, self.id))
            .map_err(|e| e.to_string())
    }

    /// The variables as `.env` text, from the Keychain.
    pub fn text(&self, workspace: &Workspace) -> Result<String, String> {
        kept(&self.entry(workspace)?)
    }

    /// Keep new variables: the text in the Keychain, the names here.
    pub fn store(&mut self, workspace: &Workspace, text: &str) -> Result<(), String> {
        keep(&self.entry(workspace)?, text)?;
        self.variables = parse(text).into_iter().map(|(name, _)| name).collect();
        Ok(())
    }

    /// Everything a terminal for this environment starts with. Makes the
    /// private folders, readable by the user alone.
    pub fn build(&self, workspace: &Workspace) -> Result<Vec<(String, String)>, String> {
        let folder = self.folder(workspace);
        for cli in &self.private {
            let dir = folder.join(cli.folder());
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        if folder.exists() {
            only_mine(&folder);
        }
        let text = self.text(workspace)?;
        let shared = Shared::load().text()?;
        Ok(self.assemble(&workspace.name, &folder, &shared, &text))
    }

    /// How `gh` is run outside a terminal so that it is signed in as this
    /// profile's terminals are. `None`: nobody is signed in. A separate
    /// `gh` with no login of its own would quietly use this computer's,
    /// which may be another client's.
    pub fn gh(&self, workspace: &Workspace) -> Result<Option<crate::github::Access>, String> {
        let set = self.build(workspace)?;
        Ok(self.gh_access(set, &self.folder(workspace)))
    }

    fn gh_access(
        &self,
        set: Vec<(String, String)>,
        folder: &Path,
    ) -> Option<crate::github::Access> {
        // Where gh will look: the profile's folder for it, unless a secret
        // sends it elsewhere (which makes it separate too).
        let elsewhere = set
            .iter()
            .find(|(name, value)| name == "GH_CONFIG_DIR" && !value.is_empty())
            .map(|(_, value)| PathBuf::from(value));
        let separate = is_separate(&self.private, Cli::Gh) || elsewhere.is_some();
        let kept = elsewhere.unwrap_or_else(|| folder.join(Cli::Gh.folder()));
        let token = Cli::Gh
            .login_variables()
            .iter()
            .find(|name| set.iter().any(|(n, value)| n == *name && !value.is_empty()))
            .map(|name| name.to_string());
        if separate && token.is_none() && !gh_token_kept(&kept) {
            return None;
        }
        // The app may have been started with someone's token around it.
        let unset = if separate || token.is_some() {
            [Cli::Gh.login_variables(), Cli::Gh.account_variables()].concat()
        } else {
            Vec::new()
        };
        Some(crate::github::Access { set, unset, token })
    }

    /// A sign-in command with the CLI's own folder in it.
    pub fn sign_in_line(&self, workspace: &Workspace, cli: Cli, command: &str) -> String {
        let dir = self.folder(workspace).join(cli.folder());
        let dir = dir.to_string_lossy().replace('\'', "'\\''");
        command
            .replace("{dir}/config", &format!("'{dir}/config'"))
            .replace("{dir}", &format!("'{dir}'"))
    }

    /// Copy the user's own config for a CLI into the private folder, so it
    /// starts signed in. How many files went over.
    pub fn copy_login(&self, workspace: &Workspace, cli: Cli) -> Result<usize, String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("No home folder.")?;
        let dir = self.folder(workspace).join(cli.folder());
        let mut copied = 0;
        for (from, to) in cli.own_config() {
            let from = home.join(from);
            if from.exists() {
                copied += copy_tree(&from, &dir.join(to)).map_err(|e| e.to_string())?;
            }
        }
        only_mine(&self.folder(workspace));
        Ok(copied)
    }

    /// The environment is deleted: its variables and folders go too.
    pub fn forget(&self, workspace: &Workspace) {
        if let Ok(entry) = self.entry(workspace) {
            let _ = entry.delete_credential();
        }
        let folder = self.folder(workspace);
        // (Only ever a folder this app made, under its own data folder.)
        if !self.id.is_empty() && !workspace.id.is_empty() && folder.exists() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Copy a file, or a folder and what is in it. How many files.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<usize> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        let mut copied = 0;
        for item in std::fs::read_dir(from)? {
            let item = item?;
            copied += copy_tree(&item.path(), &to.join(item.file_name()))?;
        }
        return Ok(copied);
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(from, to)?;
    Ok(1)
}

/// Close a folder to everyone but the user.
fn only_mine(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = folder;
}

#[cfg(test)]
mod tests {
    use super::{
        Cli, Environment, From, Login, Look, Newer, Workspace, copy_tree, is_separate, login,
        new_id, origins, parse, remove_line, set_line, set_separate,
    };
    use std::path::Path;

    /// The wrong account is worse than none.
    #[test]
    fn a_separate_gh_never_falls_back_to_this_computers_login() {
        let folder = std::env::temp_dir().join(format!("thumbi-gh-{}", super::new_id()));
        let mut env = Environment::new("dev".into());
        // As on this Mac: nothing held back, whoever is signed in here.
        let same = env.gh_access(Vec::new(), &folder).unwrap();
        assert!(same.unset.is_empty() && same.token.is_none());

        env.private = vec![Cli::Gh];
        assert_eq!(env.gh_access(Vec::new(), &folder), None);
        let empty = vec![("GH_TOKEN".to_string(), String::new())];
        assert_eq!(env.gh_access(empty, &folder), None);

        // A token of its own, with the app's own ones kept out.
        let own = vec![("GITHUB_TOKEN".to_string(), "t".to_string())];
        let own = env.gh_access(own, &folder).unwrap();
        assert_eq!(own.token.as_deref(), Some("GITHUB_TOKEN"));
        assert!(own.unset.contains(&"GH_TOKEN"));

        std::fs::create_dir_all(folder.join("gh")).unwrap();
        let hosts = |text: &str| std::fs::write(folder.join("gh/hosts.yml"), text).unwrap();
        // A name whose token is in the Keychain, another server's token,
        // and a file that isn't one.
        for text in [
            "github.com:\n  user: me\n",
            "ghe.example.com:\n  user: me\n  oauth_token: t\n",
            "[",
        ] {
            hosts(text);
            assert_eq!(env.gh_access(Vec::new(), &folder), None, "{text}");
        }
        hosts("github.com:\n  user: me\n  oauth_token: t\n");
        let signed_in = env.gh_access(Vec::new(), &folder).unwrap();
        assert!(signed_in.token.is_none() && signed_in.unset.contains(&"GH_TOKEN"));

        // Sent to another folder, it is that one's login that counts.
        let to = |dir: &str| {
            let dir = folder.join(dir).to_string_lossy().into_owned();
            vec![("GH_CONFIG_DIR".to_string(), dir)]
        };
        assert_eq!(env.gh_access(to("other"), &folder), None);
        assert!(env.gh_access(to("gh"), &folder).is_some());
        env.private.clear();
        assert_eq!(env.gh_access(to("other"), &folder), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn reads_env_text() {
        let text = "# keys\nexport TOKEN=\"a b\"\nEMPTY=\n  REGION = eu-west-1 \n\
                    bad name=1\n1X=2\nQ='it''s'\nTOKEN=last\nURL=https://x/?a=b\n";
        assert_eq!(
            parse(text),
            [
                ("EMPTY".to_string(), String::new()),
                ("REGION".to_string(), "eu-west-1".to_string()),
                ("Q".to_string(), "it''s".to_string()),
                ("TOKEN".to_string(), "last".to_string()),
                ("URL".to_string(), "https://x/?a=b".to_string()),
            ]
        );
    }

    #[test]
    fn ids_differ() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), 12);
        assert_ne!(a, b);
    }

    #[test]
    fn points_each_cli_at_the_private_folder() {
        let mut env = Environment::new("prod".into());
        assert!(env.production);
        assert_eq!(env.private, []);
        env.private = vec![Cli::Aws, Cli::Kubectl, Cli::Oci];
        let vars = env.assemble(
            "Shop",
            Path::new("/data/e1"),
            "",
            "TOKEN=t\nKUBECONFIG=/mine\n",
        );
        let get = |name: &str| {
            vars.iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("AWS_CONFIG_FILE"), Some("/data/e1/aws/config"));
        assert_eq!(
            get("AWS_SHARED_CREDENTIALS_FILE"),
            Some("/data/e1/aws/credentials")
        );
        assert_eq!(get("OCI_CLI_CONFIG_FILE"), Some("/data/e1/oci/config"));
        // A variable the user sets wins over the private location.
        assert_eq!(get("KUBECONFIG"), Some("/mine"));
        assert_eq!(get("TOKEN"), Some("t"));
        assert_eq!(get("WORKSPACE_NAME"), Some("Shop"));
        assert_eq!(get("WORKSPACE_ENV"), Some("prod"));
        assert_eq!(get("CLOUDSDK_CONFIG"), None);
    }

    #[test]
    fn the_file_has_names_but_no_values() {
        let mut env = Environment::new("dev".into());
        env.variables = vec!["TOKEN".into()];
        env.private = vec![Cli::Gh, Cli::Aws, Cli::Claude];
        let text = serde_json::to_string(&env).unwrap();
        // The CLIs an older Thumbi can't read are kept apart from those it
        // can: one it doesn't know would cost it the whole file.
        assert!(text.contains("TOKEN") && text.contains(r#""private":["aws"]"#));
        assert!(!text.contains("gh"));
        let mut all = vec![Workspace {
            id: "w".into(),
            environments: vec![env.clone()],
            ..Workspace::default()
        }];
        let newer = serde_json::to_string(&Newer::of(&all)).unwrap();
        assert!(newer.contains(r#"["gh","claude"]"#) && !newer.contains("aws"));
        all[0].environments = vec![serde_json::from_str(&text).unwrap()];
        let newer: Newer = serde_json::from_str(&newer).unwrap();
        newer.put_back(&mut all);
        newer.put_back(&mut all);
        assert_eq!(
            all[0].environments[0].private,
            [Cli::Aws, Cli::Gh, Cli::Claude]
        );
        assert_eq!(env.summary(), "1 secret · separate gh, aws, claude");
        // An older file without the newer fields still loads, and so does
        // a newer one with a CLI this version doesn't know.
        let old: Environment = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(old.private.is_empty() && !old.production);
        let newer: Environment =
            serde_json::from_str(r#"{"name":"x","private":["aws","what"]}"#).unwrap();
        assert_eq!(newer.private, [Cli::Aws]);
    }

    #[test]
    fn the_profile_wins_over_this_mac() {
        let mut env = Environment::new("dev".into());
        env.private = vec![Cli::Gh];
        let shared = "SENTRY=mac\nREGION=mac\nGH_TOKEN=mac\nAWS_ACCESS_KEY_ID=mac\n";
        let vars = env.assemble("Shop", Path::new("/p"), shared, "REGION=own\n");
        let get = |name: &str| {
            vars.iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("SENTRY"), Some("mac"));
        assert_eq!(get("REGION"), Some("own"));
        assert_eq!(get("AWS_ACCESS_KEY_ID"), Some("mac"));
        // gh is separate: this Mac's token would sign it in as the user.
        assert_eq!(get("GH_TOKEN"), None);
        assert_eq!(get("GH_CONFIG_DIR"), Some("/p/gh"));
        let names = |text: &str| parse(text).into_iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(
            origins(&env.private, &names("REGION=own\nX=1\n"), &names(shared)),
            [
                ("REGION".to_string(), From::Replaces),
                ("X".to_string(), From::Profile),
                ("SENTRY".to_string(), From::ThisMac),
                ("GH_TOKEN".to_string(), From::HeldBack(Cli::Gh)),
                ("AWS_ACCESS_KEY_ID".to_string(), From::ThisMac),
            ]
        );
    }

    #[test]
    fn this_macs_secrets_cant_move_a_separate_cli() {
        let mut env = Environment::new("dev".into());
        env.private = vec![Cli::Aws, Cli::Firebase];
        let shared = "AWS_SHARED_CREDENTIALS_FILE=/mac\nGOOGLE_APPLICATION_CREDENTIALS=/mac\n";
        let vars = env.assemble("Shop", Path::new("/p"), shared, "");
        assert!(!vars.iter().any(|(_, v)| v == "/mac"));
        assert!(vars.contains(&(
            "AWS_SHARED_CREDENTIALS_FILE".into(),
            "/p/aws/credentials".into()
        )));
    }

    #[test]
    fn firebase_and_stripe_move_together() {
        let mut private = vec![Cli::Aws];
        set_separate(&mut private, Cli::Stripe, true);
        assert!(is_separate(&private, Cli::Firebase) && is_separate(&private, Cli::Stripe));
        // Saved before stripe was known: they still share the folder.
        assert!(is_separate(&[Cli::Firebase], Cli::Stripe));
        let mut env = Environment::new("dev".into());
        env.private = private.clone();
        let vars = env.assemble("Shop", Path::new("/p"), "", "");
        assert!(vars.contains(&("XDG_CONFIG_HOME".into(), "/p/firebase".into())));
        // gh stays with this Mac's config.
        if std::env::var_os("GH_CONFIG_DIR").is_none() {
            let gh = vars.iter().find(|(n, _)| n == "GH_CONFIG_DIR").unwrap();
            assert!(gh.1.ends_with("gh") && !gh.1.starts_with("/p"));
        }
        set_separate(&mut private, Cli::Firebase, false);
        assert_eq!(private, [Cli::Aws]);
    }

    #[test]
    fn gh_signed_in_beside_firebase_stays_signed_in() {
        let folder = std::env::temp_dir().join(format!("workspace-gh-test-{}", new_id()));
        std::fs::create_dir_all(folder.join("firebase/gh")).unwrap();
        std::fs::write(folder.join("firebase/gh/hosts.yml"), "github.com:\n").unwrap();
        let mut env = Environment::new("dev".into());
        env.private = vec![Cli::Firebase];
        let gh = |env: &Environment| {
            let vars = env.assemble("Shop", &folder, "", "");
            let dir = vars.into_iter().find(|(n, _)| n == "GH_CONFIG_DIR");
            dir.map(|(_, dir)| std::path::PathBuf::from(dir))
        };
        if std::env::var_os("GH_CONFIG_DIR").is_none() {
            assert_eq!(gh(&env), Some(folder.join("firebase/gh")));
        }
        // Made separate since: its own folder.
        env.private.push(Cli::Gh);
        assert_eq!(gh(&env), Some(folder.join("gh")));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn only_the_oci_profile_in_use_decides_how_it_signs_in() {
        let config = "[DEFAULT]\nkey_file=/k\n# security_token_file=/no\n\n\
                      [SSO]\nkey_file=/k\nsecurity_token_file = /t\n";
        assert!(!super::oci_session(config, "DEFAULT"));
        assert!(super::oci_session(config, "SSO"));
        assert!(!super::oci_session(config, "Other"));
    }

    #[test]
    fn tells_who_is_signed_in() {
        let base = std::env::temp_dir().join(format!("workspace-login-test-{}", new_id()));
        let (folder, home) = (base.join("profile"), base.join("home"));
        std::fs::create_dir_all(folder.join("gh")).unwrap();
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::write(home.join(".aws/config"), "").unwrap();
        let of = |cli, private: &[Cli], names: &[&str]| {
            login(
                cli,
                &Look {
                    private: private.to_vec(),
                    secrets: names.iter().map(|n| n.to_string()).collect(),
                    shell: vec!["AWS_PROFILE".into()],
                    folder: folder.clone(),
                    home: home.clone(),
                },
            )
        };
        // The shell's own setting beats a separate login, so it is named.
        assert_eq!(
            of(Cli::Aws, &[Cli::Aws], &[]),
            Login::Shell("AWS_PROFILE".into())
        );
        // An empty list of registries is no login.
        std::fs::create_dir_all(folder.join("docker")).unwrap();
        let docker = |text: &str| {
            std::fs::write(folder.join("docker/config.json"), text).unwrap();
            of(Cli::Docker, &[Cli::Docker], &[])
        };
        assert_eq!(docker(r#"{"auths": {}}"#), Login::SignedOut);
        assert_eq!(docker(r#"{"auths": {"ghcr.io": {}}}"#), Login::SignedIn);
        assert_eq!(of(Cli::Aws, &[], &[]), Login::ThisMac { found: true });
        assert_eq!(of(Cli::Gh, &[], &[]), Login::ThisMac { found: false });
        assert_eq!(of(Cli::Gh, &[Cli::Gh], &[]), Login::SignedOut);
        std::fs::write(folder.join("gh/hosts.yml"), "github.com:\n  user: me\n").unwrap();
        assert_eq!(of(Cli::Gh, &[Cli::Gh], &[]), Login::SignedIn);
        assert_eq!(
            of(Cli::Gh, &[Cli::Gh], &["GITHUB_TOKEN"]),
            Login::Variable("GITHUB_TOKEN".into())
        );
        assert_eq!(of(Cli::Helm, &[Cli::Helm], &[]), Login::SettingsOnly);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn changes_one_line_and_leaves_the_rest() {
        let text = "# keys\nA=1\n\nexport B=2\nA=3\n";
        assert_eq!(set_line(text, "A", "9"), "# keys\nA=9\n\nexport B=2\n");
        assert_eq!(set_line("", "A", "x=y"), "A=x=y\n");
        assert_eq!(remove_line(text, "A"), "# keys\n\nexport B=2\n");
        assert_eq!(remove_line("A=1", "A"), "");
        // What is put in comes back as it was.
        for value in ["plain", " spaced ", "\"quoted\"", "it's", "'", "a#b", ""] {
            let line = set_line("", "V", value);
            assert_eq!(
                parse(&line),
                [("V".to_string(), value.to_string())],
                "{line}"
            );
        }
    }

    #[test]
    fn copies_a_folder_of_config() {
        let base = std::env::temp_dir().join(format!("workspace-env-test-{}", new_id()));
        std::fs::create_dir_all(base.join("from/sub")).unwrap();
        std::fs::write(base.join("from/a"), "1").unwrap();
        std::fs::write(base.join("from/sub/b"), "2").unwrap();
        assert_eq!(copy_tree(&base.join("from"), &base.join("to")).unwrap(), 2);
        assert_eq!(std::fs::read_to_string(base.join("to/sub/b")).unwrap(), "2");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_profile_name_says_its_environment() {
        use crate::db::ConnTag;
        let tag = |name: &str| Environment::new(name.into()).tag();
        assert_eq!(tag("dev"), Some(ConnTag::Development));
        assert_eq!(tag("Staging EU"), Some(ConnTag::Staging));
        assert_eq!(tag("prod"), Some(ConnTag::Production));
        assert_eq!(tag("local"), Some(ConnTag::Local));
        assert_eq!(tag("qa"), Some(ConnTag::Testing));
        assert_eq!(tag("client A"), None);
        let mut marked = Environment::new("client A".into());
        marked.production = true;
        assert_eq!(marked.tag(), Some(ConnTag::Production));
    }
}
