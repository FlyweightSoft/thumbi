//! The GitHub accounts signed in here, and which one each workspace uses:
//! the shared one, unless it has an account of its own. Their names are kept
//! in `github.json`, their tokens in the system's credential store.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Problem, text};
use crate::workspaces::Workspace;

/// Thumbi's OAuth app on GitHub (its "Client ID", which is public: signing
/// in with a code needs no secret). Without one, only a token can be pasted.
const CLIENT_ID: &str = match option_env!("THUMBI_GITHUB_CLIENT_ID") {
    Some(id) => id,
    None => "",
};
/// What Thumbi asks for: private repositories, the teams asked for a
/// review, and boards with their changes.
const SCOPES: &str = "repo read:org project";
/// Where a token with those scopes is made.
pub const NEW_TOKEN: &str =
    "https://github.com/settings/tokens/new?description=Thumbi&scopes=repo,read:org,project";
const KEYCHAIN_SERVICE: &str = "thumbi-github";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// GitHub's number for it, which a rename keeps.
    pub id: String,
    pub login: String,
    /// Its token was pasted, not given by GitHub to Thumbi.
    #[serde(default)]
    pub pasted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Accounts {
    /// The account (by id) of every workspace without one of its own.
    shared: Option<String>,
    accounts: Vec<Account>,
}

impl Accounts {
    fn find(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    fn put(&mut self, account: Account) {
        match self.accounts.iter_mut().find(|a| a.id == account.id) {
            Some(had) => *had = account,
            None => self.accounts.push(account),
        }
    }

    fn take_out(&mut self, id: &str) {
        self.accounts.retain(|a| a.id != id);
        if self.shared.as_deref() == Some(id) {
            self.shared = None;
        }
    }

    /// The account a workspace uses. One that lost its own never gets the
    /// shared one instead: that may be another client's.
    fn of(&self, workspace: &Workspace) -> Result<Account, Problem> {
        match &workspace.github.account {
            Some(id) => self.find(id).cloned().ok_or(Problem::Gone),
            None if had_own_login(workspace) => Err(Problem::Unchosen),
            None => (self.shared.as_deref())
                .and_then(|id| self.find(id))
                .cloned()
                .ok_or(Problem::SignedOut),
        }
    }
}

/// Until 0.15 GitHub was read with the `gh` of a profile. A workspace that
/// chose one isn't read with the shared account before the user says so.
fn had_own_login(w: &Workspace) -> bool {
    (w.github.profile.as_ref())
        .or(w.board.as_ref().map(|b| &b.profile))
        .is_some_and(|p| w.environments.iter().any(|e| e.id == *p))
}

static ACCOUNTS: LazyLock<Mutex<Accounts>> = LazyLock::new(|| {
    Mutex::new(
        std::fs::read_to_string(path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default(),
    )
});
/// Tokens already read: the credential store may ask the user each time.
static TOKENS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

fn path() -> std::path::PathBuf {
    crate::db::connections_path().with_file_name("github.json")
}

/// Change the accounts, here and in their file.
fn change(f: impl FnOnce(&mut Accounts)) -> Result<(), String> {
    let mut accounts = lock(&ACCOUNTS);
    let mut next = accounts.clone();
    f(&mut next);
    let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
    crate::db::write_atomic(&path(), &text)
        .map_err(|e| format!("The GitHub accounts couldn't be saved: {e}"))?;
    *accounts = next;
    Ok(())
}

pub fn all() -> Vec<Account> {
    lock(&ACCOUNTS).accounts.clone()
}

pub fn shared() -> Option<Account> {
    let accounts = lock(&ACCOUNTS);
    accounts.find(accounts.shared.as_deref()?).cloned()
}

/// The account a workspace uses, or why it has none.
pub fn of(workspace: &Workspace) -> Result<Account, Problem> {
    lock(&ACCOUNTS).of(workspace)
}

pub fn share(id: &str) -> Result<(), String> {
    change(|a| a.shared = Some(id.to_string()))
}

fn entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, id).map_err(|e| e.to_string())
}

/// Keep an account that signed in. (Writes the credential store, so not for
/// the main thread; the same goes for the two below.)
fn keep(account: &Account, token: &str, shared: bool) -> Result<(), String> {
    entry(&account.id)
        .and_then(|e| e.set_password(token).map_err(|e| e.to_string()))
        .map_err(|e| {
            format!(
                "The {} didn't keep the sign-in: {e}",
                crate::db::CREDENTIAL_STORE
            )
        })?;
    lock(&TOKENS).insert(account.id.clone(), token.to_string());
    change(|a| {
        a.put(account.clone());
        if shared {
            a.shared = Some(account.id.clone());
        }
    })
}

/// Sign an account out of this computer.
pub fn forget(id: &str) -> Result<(), String> {
    match entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => {}
        Err(e) => {
            return Err(format!(
                "The {} didn't let go of the sign-in: {e}",
                crate::db::CREDENTIAL_STORE
            ));
        }
    }
    lock(&TOKENS).remove(id);
    change(|a| a.take_out(id))
}

pub(super) fn token(id: &str) -> Result<String, Problem> {
    if let Some(token) = lock(&TOKENS).get(id) {
        return Ok(token.clone());
    }
    match entry(id).map(|e| e.get_password()) {
        Ok(Ok(token)) => {
            lock(&TOKENS).insert(id.to_string(), token.clone());
            Ok(token)
        }
        Ok(Err(keyring::Error::NoEntry)) => Err(Problem::Expired),
        Ok(Err(e)) => Err(unread(e.to_string())),
        Err(e) => Err(unread(e)),
    }
}

fn unread(why: String) -> Problem {
    Problem::Other(format!(
        "The {} didn't give the GitHub sign-in: {why}",
        crate::db::CREDENTIAL_STORE
    ))
}

// ---- signing in ----

/// Whether this build can sign in in the browser.
pub fn has_browser_sign_in() -> bool {
    client_id().is_some()
}

fn client_id() -> Option<&'static str> {
    Some(CLIENT_ID).filter(|id| !id.is_empty())
}

/// Where the user sees, and takes back, what Thumbi may do.
pub fn permissions_page(account: &Account) -> String {
    match client_id().filter(|_| !account.pasted) {
        Some(id) => format!("https://github.com/settings/connections/applications/{id}"),
        None => "https://github.com/settings/tokens".to_string(),
    }
}

/// A code the user types on GitHub to let Thumbi in.
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    /// What is typed ("ABCD-1234").
    pub shown: String,
    pub page: String,
    /// What GitHub knows this sign-in by.
    device: String,
    /// How long to wait between two looks.
    pub every: Duration,
    pub lasts: Duration,
}

/// What GitHub says about a code.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    /// Not typed yet. (It wants to be asked less often.)
    Waiting {
        slower: bool,
    },
    Token(String),
}

async fn ask_github(path: &str, fields: Value) -> Result<Value, String> {
    let (_, answer) = super::fetch(
        super::client()?
            .post(format!("https://{}/{path}", super::HOST))
            .header("Accept", "application/json")
            .json(&fields),
    )
    .await?;
    serde_json::from_str(&answer).map_err(|_| "GitHub's answer couldn't be read.".to_string())
}

/// Ask GitHub for a code.
pub async fn begin() -> Result<Code, String> {
    let id = client_id().ok_or("This build of Thumbi can't sign in in the browser.")?;
    let fields = serde_json::json!({ "client_id": id, "scope": SCOPES });
    read_code(&ask_github("login/device/code", fields).await?)
}

fn read_code(v: &Value) -> Result<Code, String> {
    let of = |name: &str| v[name].as_str().filter(|s| !s.is_empty());
    let (Some(device), Some(shown)) = (of("device_code"), of("user_code")) else {
        return Err(refusal(v));
    };
    // (Only ever a page of GitHub's own.)
    let page = of("verification_uri")
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or("https://github.com/login/device");
    Ok(Code {
        shown: super::printable(shown),
        page: page.to_string(),
        device: device.to_string(),
        every: Duration::from_secs(v["interval"].as_u64().unwrap_or(5).clamp(1, 60)),
        lasts: Duration::from_secs(v["expires_in"].as_u64().unwrap_or(900)),
    })
}

/// Whether the code was typed.
pub async fn look(code: &Code) -> Result<Look, String> {
    let fields = serde_json::json!({
        "client_id": client_id().unwrap_or_default(),
        "device_code": code.device,
        "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
    });
    read_look(&ask_github("login/oauth/access_token", fields).await?)
}

fn read_look(v: &Value) -> Result<Look, String> {
    if let Some(token) = v["access_token"].as_str().filter(|t| !t.is_empty()) {
        return Ok(Look::Token(token.to_string()));
    }
    match v["error"].as_str() {
        Some("authorization_pending") => Ok(Look::Waiting { slower: false }),
        Some("slow_down") => Ok(Look::Waiting { slower: true }),
        _ => Err(refusal(v)),
    }
}

fn refusal(v: &Value) -> String {
    match v["error"].as_str() {
        Some("expired_token") => "The code ran out before it was entered on GitHub.".into(),
        Some("access_denied") => "You said no on GitHub, so nothing was signed in.".into(),
        Some("device_flow_disabled") => {
            "Thumbi's app on GitHub doesn't allow signing in with a code (Device Flow is off)."
                .into()
        }
        _ => match text(&v["error_description"]) {
            said if said.is_empty() => "GitHub's answer couldn't be read.".into(),
            said => format!("GitHub says: {said}"),
        },
    }
}

/// See whose token this is, and keep it. `shared`: for every workspace
/// without an account of its own.
pub async fn sign_in(token: String, pasted: bool, shared: bool) -> Result<Account, String> {
    let token = token.trim().to_string();
    let (status, answer) = super::fetch(
        super::client()?
            .get(format!("{}/user", super::API))
            .bearer_auth(&token),
    )
    .await?;
    let who = super::read_page(status, &answer).map_err(|p| match p {
        Problem::Expired => "GitHub doesn't accept this token.".to_string(),
        other => other.explain(),
    })?;
    let account = read_account(&who, pasted).ok_or("GitHub didn't say whose sign-in this is.")?;
    let kept = account.clone();
    tokio::task::spawn_blocking(move || keep(&kept, &token, shared))
        .await
        .map_err(|e| e.to_string())??;
    Ok(account)
}

fn read_account(v: &Value, pasted: bool) -> Option<Account> {
    Some(Account {
        id: v["id"].as_u64()?.to_string(),
        login: Some(text(&v["login"])).filter(|l| !l.is_empty())?,
        pasted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{Board, Logins};
    use serde_json::json;

    fn account(id: &str) -> Account {
        Account {
            id: id.into(),
            login: format!("user{id}"),
            pasted: false,
        }
    }

    fn with_own(id: &str) -> Workspace {
        Workspace {
            github: Logins {
                account: Some(id.into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_workspace_uses_its_own_account_or_the_shared_one() {
        let mut all = Accounts::default();
        let plain = Workspace::default();
        assert_eq!(all.of(&plain), Err(Problem::SignedOut));
        all.put(account("1"));
        all.put(account("2"));
        // Signed in for one workspace isn't signed in for all.
        assert_eq!(all.of(&plain), Err(Problem::SignedOut));
        all.shared = Some("1".into());
        assert_eq!(all.of(&plain), Ok(account("1")));
        assert_eq!(all.of(&with_own("2")), Ok(account("2")));
        // Its own one is gone: never the shared one in its place.
        all.take_out("2");
        assert_eq!(all.of(&with_own("2")), Err(Problem::Gone));
        all.take_out("1");
        assert_eq!(all.of(&plain), Err(Problem::SignedOut));
        // Signed in again, renamed meanwhile: still the same account.
        all.put(account("2"));
        let renamed = Account {
            login: "new-name".into(),
            ..account("2")
        };
        all.put(renamed.clone());
        assert_eq!(all.accounts.len(), 1);
        assert_eq!(all.of(&with_own("2")), Ok(renamed));
    }

    #[test]
    fn a_workspace_that_used_a_profiles_login_is_asked_first() {
        let mut all = Accounts::default();
        all.put(account("1"));
        all.shared = Some("1".into());
        let env = crate::workspaces::env::Environment::new("client".into());
        let mut w = Workspace {
            board: Some(Board {
                profile: env.id.clone(),
                ..Default::default()
            }),
            environments: vec![env],
            ..Default::default()
        };
        assert_eq!(all.of(&w), Err(Problem::Unchosen));
        // This computer's login was chosen over the board's.
        w.github.profile = Some(String::new());
        assert_eq!(all.of(&w), Ok(account("1")));
        // The profile was deleted since.
        w.github.profile = None;
        w.environments.clear();
        assert_eq!(all.of(&w), Ok(account("1")));
    }

    #[test]
    fn reads_a_code_and_what_became_of_it() {
        let code = read_code(&json!({"device_code": "d", "user_code": "ABCD-1234",
            "verification_uri": "https://github.com/login/device",
            "expires_in": 899, "interval": 5}))
        .unwrap();
        assert_eq!(code.shown, "ABCD-1234");
        assert_eq!(code.every, Duration::from_secs(5));
        // No other site is opened, whatever the answer says.
        let code = read_code(&json!({"device_code": "d", "user_code": "A",
            "verification_uri": "https://github.com.evil.example/"}))
        .unwrap();
        assert_eq!(code.page, "https://github.com/login/device");
        assert!(
            read_code(&json!({"error": "device_flow_disabled"}))
                .unwrap_err()
                .contains("Device Flow")
        );

        let look = |v: Value| read_look(&v);
        assert_eq!(
            look(json!({"error": "authorization_pending"})),
            Ok(Look::Waiting { slower: false })
        );
        assert_eq!(
            look(json!({"error": "slow_down", "interval": 10})),
            Ok(Look::Waiting { slower: true })
        );
        assert_eq!(
            look(json!({"access_token": "t"})),
            Ok(Look::Token("t".into()))
        );
        assert!(look(json!({"error": "access_denied"})).is_err());
        assert!(look(json!({"error": "expired_token"})).is_err());
        assert!(look(json!({})).is_err());
    }

    #[test]
    fn an_account_is_known_by_its_number() {
        let who = json!({"id": 42, "login": "ann", "name": null});
        assert_eq!(
            read_account(&who, true),
            Some(Account {
                id: "42".into(),
                login: "ann".into(),
                pasted: true
            })
        );
        assert_eq!(read_account(&json!({"login": "ann"}), false), None);
    }
}
