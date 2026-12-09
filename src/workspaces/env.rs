//! A workspace's environments (dev, staging, prod…): the variables a
//! terminal starts with, and config folders of its own for the CLIs, so a
//! login made in one project's terminal is never seen by another's.
//!
//! The variables are kept as `.env` text in the Keychain, one entry per
//! environment; the workspaces file only has their names.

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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cli {
    Aws,
    Gcloud,
    Kubectl,
    Helm,
    Oci,
    Docker,
    Firebase,
}

impl Cli {
    pub const ALL: [Cli; 7] = [
        Cli::Aws,
        Cli::Gcloud,
        Cli::Kubectl,
        Cli::Helm,
        Cli::Oci,
        Cli::Docker,
        Cli::Firebase,
    ];

    /// The ones a new environment keeps private.
    pub const USUAL: [Cli; 5] = [Cli::Aws, Cli::Gcloud, Cli::Kubectl, Cli::Helm, Cli::Oci];

    /// The command's name, also its folder's.
    pub fn label(self) -> &'static str {
        match self {
            Cli::Aws => "aws",
            Cli::Gcloud => "gcloud",
            Cli::Kubectl => "kubectl",
            Cli::Helm => "helm",
            Cli::Oci => "oci",
            Cli::Docker => "docker",
            Cli::Firebase => "firebase",
        }
    }

    /// What ticking it costs, where that isn't obvious.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Cli::Firebase => Some(
                "Firebase keeps its login under ~/.config, so this gives every tool that \
                 reads ~/.config a fresh folder in this terminal.",
            ),
            Cli::Docker => Some("Docker Desktop's contexts and saved registry logins aren't seen."),
            _ => None,
        }
    }

    /// The variables that move its config into `dir`.
    fn variables(self, dir: &Path) -> Vec<(&'static str, PathBuf)> {
        match self {
            Cli::Aws => vec![
                ("AWS_CONFIG_FILE", dir.join("config")),
                ("AWS_SHARED_CREDENTIALS_FILE", dir.join("credentials")),
            ],
            Cli::Gcloud => vec![("CLOUDSDK_CONFIG", dir.to_path_buf())],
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
            Cli::Firebase => vec![("XDG_CONFIG_HOME", dir.to_path_buf())],
        }
    }

    /// The user's own config for it: where it is under their home folder,
    /// and where it goes in the private one.
    fn own_config(self) -> Vec<(&'static str, &'static str)> {
        match self {
            Cli::Aws => vec![
                (".aws/config", "config"),
                (".aws/credentials", "credentials"),
            ],
            Cli::Gcloud => vec![(".config/gcloud", "")],
            Cli::Kubectl => vec![(".kube/config", "config")],
            Cli::Helm => vec![],
            Cli::Oci => vec![(".oci/config", "config"), (".oci/oci_cli_rc", "oci_cli_rc")],
            Cli::Docker => vec![(".docker/config.json", "config.json")],
            Cli::Firebase => vec![(
                ".config/configstore/firebase-tools.json",
                "configstore/firebase-tools.json",
            )],
        }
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
        let named = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !named {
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
            private: Cli::USUAL.to_vec(),
            variables: Vec::new(),
        }
    }

    /// "4 variables · aws, kubectl private".
    pub fn summary(&self) -> String {
        let n = self.variables.len();
        let mut text = format!("{n} variable{}", if n == 1 { "" } else { "s" });
        if !self.private.is_empty() {
            let names: Vec<&str> = self.private.iter().map(|c| c.label()).collect();
            text.push_str(&format!(" · private {}", names.join(", ")));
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
    /// variables' text: the CLIs' config locations, then the user's own
    /// variables (which win), then where the terminal is.
    pub fn assemble(&self, workspace: &str, folder: &Path, text: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut set = |name: &str, value: String| {
            out.retain(|(n, _)| n != name);
            out.push((name.to_string(), value));
        };
        for cli in &self.private {
            for (name, path) in cli.variables(&folder.join(cli.label())) {
                set(name, path.to_string_lossy().to_string());
            }
        }
        for (name, value) in parse(text) {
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
        match self.entry(workspace)?.get_password() {
            Ok(text) => Ok(text),
            Err(keyring::Error::NoEntry) => Ok(String::new()),
            Err(e) => Err(format!("The Keychain didn't give the variables: {e}")),
        }
    }

    /// Keep new variables: the text in the Keychain, the names here.
    pub fn store(&mut self, workspace: &Workspace, text: &str) -> Result<(), String> {
        let entry = self.entry(workspace)?;
        if text.trim().is_empty() {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(e.to_string()),
            }
        } else {
            entry
                .set_password(text)
                .map_err(|e| format!("The Keychain didn't take the variables: {e}"))?;
        }
        self.variables = parse(text).into_iter().map(|(name, _)| name).collect();
        Ok(())
    }

    /// Everything a terminal for this environment starts with. Makes the
    /// private folders, readable by the user alone.
    pub fn build(&self, workspace: &Workspace) -> Result<Vec<(String, String)>, String> {
        let folder = self.folder(workspace);
        for cli in &self.private {
            let dir = folder.join(cli.label());
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        if folder.exists() {
            only_mine(&folder);
        }
        let text = self.text(workspace)?;
        Ok(self.assemble(&workspace.name, &folder, &text))
    }

    /// Copy the user's own config for a CLI into the private folder, so it
    /// starts signed in. How many files went over.
    pub fn copy_login(&self, workspace: &Workspace, cli: Cli) -> Result<usize, String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("No home folder.")?;
        let dir = self.folder(workspace).join(cli.label());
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
    use super::{Cli, Environment, copy_tree, new_id, parse};
    use std::path::Path;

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
        assert_eq!(env.private, Cli::USUAL);
        env.private = vec![Cli::Aws, Cli::Kubectl, Cli::Oci];
        let vars = env.assemble("Shop", Path::new("/data/e1"), "TOKEN=t\nKUBECONFIG=/mine\n");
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
        let text = serde_json::to_string(&env).unwrap();
        assert!(text.contains("TOKEN") && text.contains(r#""private":["aws""#));
        assert_eq!(
            env.summary(),
            "1 variable · private aws, gcloud, kubectl, helm, oci"
        );
        // An older file without the newer fields still loads.
        let old: Environment = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(old.private.is_empty() && !old.production);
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
