//! Reads kubeconfigs: every context, its cluster and its user. A user signs
//! in with a token, a client certificate and key, or by running the
//! cluster's own tool (`exec`: `aws`, `gke-gcloud-auth-plugin`,
//! `kubelogin`). Certificates and token files given as paths are read
//! relative to the kubeconfig's folder. The old `auth-provider` plugins are
//! refused, with what to use instead.

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;

use crate::kube::error::{AppError, AppResult};
use crate::kube::record::{Auth, ClusterRecord, Environment, ExecAuth};

#[derive(Debug, Default, Deserialize)]
struct KcRoot {
    #[serde(default)]
    clusters: Vec<KcNamedCluster>,
    #[serde(default)]
    users: Vec<KcNamedUser>,
    #[serde(default)]
    contexts: Vec<KcNamedContext>,
    #[serde(rename = "current-context")]
    current_context: Option<String>,
}

#[derive(Debug, Deserialize)]
struct KcNamedCluster {
    name: String,
    cluster: KcCluster,
}
#[derive(Debug, Deserialize)]
struct KcCluster {
    server: String,
    #[serde(rename = "certificate-authority-data")]
    certificate_authority_data: Option<String>,
    #[serde(rename = "certificate-authority")]
    certificate_authority: Option<String>,
    #[serde(rename = "insecure-skip-tls-verify")]
    insecure_skip_tls_verify: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct KcNamedUser {
    name: String,
    #[serde(default)]
    user: KcUser,
}
#[derive(Debug, Default, Deserialize)]
struct KcUser {
    token: Option<String>,
    #[serde(rename = "tokenFile")]
    token_file: Option<String>,
    #[serde(rename = "client-certificate-data")]
    client_certificate_data: Option<String>,
    #[serde(rename = "client-certificate")]
    client_certificate: Option<String>,
    #[serde(rename = "client-key-data")]
    client_key_data: Option<String>,
    #[serde(rename = "client-key")]
    client_key: Option<String>,
    exec: Option<KcExec>,
    #[serde(rename = "auth-provider")]
    auth_provider: Option<KcAuthProvider>,
    username: Option<String>,
}
#[derive(Debug, Deserialize)]
struct KcExec {
    #[serde(rename = "apiVersion")]
    api_version: Option<String>,
    command: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<Vec<KcEnv>>,
    #[serde(rename = "provideClusterInfo", default)]
    provide_cluster_info: bool,
}
#[derive(Debug, Deserialize)]
struct KcEnv {
    name: String,
    value: String,
}
#[derive(Debug, Deserialize)]
struct KcAuthProvider {
    name: String,
}
#[derive(Debug, Deserialize)]
struct KcNamedContext {
    name: String,
    context: KcContext,
}
#[derive(Debug, Deserialize)]
struct KcContext {
    cluster: String,
    user: String,
    namespace: Option<String>,
}

fn rejected(why: impl Into<String>) -> AppError {
    AppError::KubeconfigRejected(why.into())
}

/// One context, for choosing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextInfo {
    pub name: String,
    pub server: String,
    pub namespace: String,
    /// "Token", "Client certificate", "aws (sign-in tool)", or why it
    /// can't be used.
    pub sign_in: String,
    /// It can be connected to.
    pub usable: bool,
    pub current: bool,
}

/// The kubeconfig kubectl uses: the first file of `$KUBECONFIG`, else
/// `~/.kube/config`.
pub fn default_path() -> PathBuf {
    if let Some(first) = std::env::var_os("KUBECONFIG")
        .as_ref()
        .and_then(|v| std::env::split_paths(v).next())
        .filter(|p| !p.as_os_str().is_empty())
    {
        return first;
    }
    dirs::home_dir()
        .unwrap_or_default()
        .join(".kube")
        .join("config")
}

/// `path` with a leading `~` as the home folder.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// `path` with the home folder written `~` (to save it portably).
pub fn tilde(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn root(yaml: &str) -> AppResult<KcRoot> {
    serde_norway::from_str(yaml).map_err(|e| rejected(format!("invalid yaml: {e}")))
}

/// Every context of a kubeconfig, the current one first.
pub fn contexts(yaml: &str) -> AppResult<Vec<ContextInfo>> {
    let root = root(yaml)?;
    let mut out: Vec<ContextInfo> = root
        .contexts
        .iter()
        .map(|c| {
            let server = root
                .clusters
                .iter()
                .find(|x| x.name == c.context.cluster)
                .map(|x| x.cluster.server.clone())
                .unwrap_or_default();
            let user = root.users.iter().find(|u| u.name == c.context.user);
            let (sign_in, usable) = match user {
                None => (format!("user '{}' is missing", c.context.user), false),
                Some(u) => describe(&u.user),
            };
            ContextInfo {
                name: c.name.clone(),
                usable: usable && !server.is_empty(),
                server,
                namespace: c.context.namespace.clone().unwrap_or_default(),
                sign_in,
                current: root.current_context.as_deref() == Some(c.name.as_str()),
            }
        })
        .collect();
    if out.is_empty() {
        return Err(rejected("no contexts found"));
    }
    out.sort_by_key(|c| !c.current);
    Ok(out)
}

fn describe(u: &KcUser) -> (String, bool) {
    if let Some(e) = &u.exec {
        let tool = ExecAuth {
            command: e.command.clone(),
            ..Default::default()
        };
        return (format!("{} (sign-in tool)", tool.tool()), true);
    }
    if let Some(p) = &u.auth_provider {
        return (provider_problem(&p.name), false);
    }
    if u.token.is_some() || u.token_file.is_some() {
        return ("Token".into(), true);
    }
    if (u.client_certificate_data.is_some() || u.client_certificate.is_some())
        && (u.client_key_data.is_some() || u.client_key.is_some())
    {
        return ("Client certificate".into(), true);
    }
    if u.username.is_some() {
        return ("username and password (not supported)".into(), false);
    }
    ("no way to sign in".into(), false)
}

fn provider_problem(name: &str) -> String {
    match name {
        "gcp" => "the old gcp plugin: run `gcloud container clusters get-credentials` again to switch to gke-gcloud-auth-plugin".into(),
        "azure" => "the old azure plugin: run `kubelogin convert-kubeconfig` to switch to kubelogin".into(),
        "oidc" => "the old oidc plugin: use kubelogin (kubectl oidc-login) instead".into(),
        other => format!("the auth-provider plugin '{other}' is not supported"),
    }
}

/// The current (or first) context of a pasted kubeconfig.
#[cfg(test)]
pub fn parse(yaml: &str, name: &str, env: Environment) -> AppResult<ClusterRecord> {
    parse_context(yaml, None, None, name, env)
}

/// Context `context` (None: the current or first) of a kubeconfig, with
/// paths in it read relative to `base` (its folder; None: as written).
pub fn parse_context(
    yaml: &str,
    context: Option<&str>,
    base: Option<&Path>,
    name: &str,
    env: Environment,
) -> AppResult<ClusterRecord> {
    let root = root(yaml)?;
    let ctx_name = context
        .map(str::to_string)
        .or_else(|| root.current_context.clone())
        .or_else(|| root.contexts.first().map(|c| c.name.clone()))
        .ok_or_else(|| rejected("no contexts found"))?;
    let ctx = root
        .contexts
        .iter()
        .find(|c| c.name == ctx_name)
        .ok_or_else(|| rejected(format!("there is no context '{ctx_name}'")))?;
    let cluster = root
        .clusters
        .iter()
        .find(|c| c.name == ctx.context.cluster)
        .ok_or_else(|| rejected(format!("cluster '{}' not found", ctx.context.cluster)))?;
    let user = root
        .users
        .iter()
        .find(|u| u.name == ctx.context.user)
        .ok_or_else(|| rejected(format!("user '{}' not found", ctx.context.user)))?;
    let read = |path: &str, what: &str| -> AppResult<String> {
        let p = expand(path);
        let p = match base {
            Some(base) if p.is_relative() => base.join(p),
            _ => p,
        };
        std::fs::read_to_string(&p)
            .map_err(|e| rejected(format!("could not read the {what} {}: {e}", p.display())))
    };
    let decode = |b64: &str, what: &str| -> AppResult<String> {
        let bytes = B64
            .decode(b64.trim().as_bytes())
            .map_err(|_| rejected(format!("bad {what}")))?;
        String::from_utf8(bytes).map_err(|_| rejected(format!("{what} is not UTF-8 PEM")))
    };
    let u = &user.user;
    let auth = if let Some(e) = &u.exec {
        Auth::Exec(ExecAuth {
            api_version: e
                .api_version
                .clone()
                .unwrap_or_else(|| "client.authentication.k8s.io/v1beta1".into()),
            command: e.command.clone(),
            args: e.args.clone().unwrap_or_default(),
            env: e
                .env
                .iter()
                .flatten()
                .map(|v| (v.name.clone(), v.value.clone()))
                .collect(),
            provide_cluster_info: e.provide_cluster_info,
        })
    } else if let Some(p) = &u.auth_provider {
        return Err(rejected(provider_problem(&p.name)));
    } else if let Some(token) = &u.token {
        Auth::BearerToken {
            token: token.trim().to_string(),
        }
    } else if let Some(file) = &u.token_file {
        Auth::BearerToken {
            token: read(file, "token file")?.trim().to_string(),
        }
    } else {
        let cert = match (&u.client_certificate_data, &u.client_certificate) {
            (Some(d), _) => Some(decode(d, "client-certificate-data")?),
            (None, Some(p)) => Some(read(p, "client certificate")?),
            _ => None,
        };
        let key = match (&u.client_key_data, &u.client_key) {
            (Some(d), _) => Some(decode(d, "client-key-data")?),
            (None, Some(p)) => Some(read(p, "client key")?),
            _ => None,
        };
        match (cert, key) {
            (Some(cert_pem), Some(key_pem)) => Auth::ClientCert { cert_pem, key_pem },
            _ => {
                return Err(rejected(
                    "the user has no token, client certificate or sign-in tool",
                ));
            }
        }
    };
    let ca_pem = match (
        &cluster.cluster.certificate_authority_data,
        &cluster.cluster.certificate_authority,
    ) {
        (Some(d), _) => decode(d, "certificate-authority-data")?,
        (None, Some(p)) => read(p, "CA certificate")?,
        _ => String::new(),
    };
    Ok(ClusterRecord {
        name: name.to_string(),
        environment: env,
        api_server: cluster.cluster.server.clone(),
        ca_pem,
        auth,
        default_namespace: ctx
            .context
            .namespace
            .clone()
            .unwrap_or_else(|| "default".into()),
        insecure_skip_tls_verify: cluster.cluster.insecure_skip_tls_verify.unwrap_or(false),
        read_only: false,
    })
}

/// Read context `context` of the kubeconfig at `path` (as saved, `~` and
/// all), now.
pub fn read_linked(
    path: &str,
    context: &str,
    name: &str,
    env: Environment,
) -> AppResult<ClusterRecord> {
    let file = expand(path);
    let yaml = std::fs::read_to_string(&file)
        .map_err(|e| rejected(format!("could not read {}: {e}", file.display())))?;
    parse_context(&yaml, Some(context), file.parent(), name, env)
}

#[cfg(test)]
mod tests {
    use super::{contexts, parse, parse_context};
    use crate::kube::record::{Auth, Environment};

    const MANY: &str = r#"
apiVersion: v1
kind: Config
current-context: eks
clusters:
- name: kind
  cluster: {server: "https://127.0.0.1:6443", certificate-authority-data: "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tCg=="}
- name: eks
  cluster: {server: "https://ABC.gr7.eu-west-1.eks.amazonaws.com", certificate-authority: ca.crt}
- name: gke
  cluster: {server: "https://34.1.2.3"}
users:
- name: kind
  user: {token: "abc"}
- name: eks
  user:
    exec:
      apiVersion: client.authentication.k8s.io/v1beta1
      command: aws
      args: [eks, get-token, --cluster-name, prod, --output, json]
      env: [{name: AWS_PROFILE, value: work}]
- name: gke
  user:
    auth-provider: {name: gcp, config: {}}
- name: files
  user: {client-certificate: client.crt, client-key: client.key}
contexts:
- name: kind
  context: {cluster: kind, user: kind, namespace: apps}
- name: eks
  context: {cluster: eks, user: eks}
- name: gke
  context: {cluster: gke, user: gke}
- name: files
  context: {cluster: kind, user: files}
"#;

    #[test]
    fn lists_every_context() {
        let all = contexts(MANY).unwrap();
        let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["eks", "kind", "gke", "files"], "current first");
        assert!(all[0].current && all[0].usable);
        assert_eq!(all[0].sign_in, "aws (sign-in tool)");
        assert_eq!(
            (all[1].sign_in.as_str(), all[1].namespace.as_str()),
            ("Token", "apps")
        );
        assert!(!all[2].usable && all[2].sign_in.contains("gke-gcloud-auth-plugin"));
        assert_eq!(all[3].sign_in, "Client certificate");
    }

    #[test]
    fn reads_a_sign_in_tool_and_files() {
        let dir = std::env::temp_dir().join(format!("thumbi-kc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ca.crt"), "-----BEGIN CERTIFICATE-----\nCA\n").unwrap();
        std::fs::write(dir.join("client.crt"), "CERT").unwrap();
        std::fs::write(dir.join("client.key"), "KEY").unwrap();

        // The current context: aws.
        let r = parse_context(MANY, None, Some(&dir), "prod", Environment::Prod).unwrap();
        let Auth::Exec(e) = &r.auth else {
            panic!("{:?}", r.auth)
        };
        assert_eq!(
            e.describe(),
            "aws eks get-token --cluster-name prod --output json"
        );
        assert_eq!(e.env, [("AWS_PROFILE".to_string(), "work".to_string())]);
        assert!(r.ca_pem.starts_with("-----BEGIN"), "CA read from its file");

        let r = parse_context(MANY, Some("files"), Some(&dir), "f", Environment::Dev).unwrap();
        assert!(
            matches!(&r.auth, Auth::ClientCert { cert_pem, key_pem } if cert_pem == "CERT" && key_pem == "KEY")
        );
        let r = parse_context(MANY, Some("kind"), None, "k", Environment::Dev).unwrap();
        assert_eq!(r.default_namespace, "apps");
        assert!(matches!(&r.auth, Auth::BearerToken { token } if token == "abc"));

        let gke = parse_context(MANY, Some("gke"), None, "g", Environment::Dev).unwrap_err();
        assert!(gke.to_string().contains("gke-gcloud-auth-plugin"));
        assert!(parse_context(MANY, Some("nope"), None, "x", Environment::Dev).is_err());
        std::fs::remove_dir_all(&dir).unwrap();

        // A pasted one-context config still reads as before.
        assert!(
            parse(
                MANY.replace("current-context: eks", "current-context: kind")
                    .as_str(),
                "k",
                Environment::Dev
            )
            .is_ok()
        );
    }

    /// Against a real (throwaway) cluster: THUMBI_TEST_KUBE=<server>,
    /// THUMBI_TEST_KUBE_CA=<CA PEM file>, THUMBI_TEST_KUBE_TOKEN=<a token>.
    /// Signs in through a sign-in tool (a script printing the token), from
    /// a kubeconfig file a saved profile reads each time.
    // (The sign-in tool it makes is a shell script.)
    #[cfg(unix)]
    #[test]
    fn signs_in_with_a_tool_from_a_linked_file() {
        let (Ok(server), Ok(token)) = (
            std::env::var("THUMBI_TEST_KUBE"),
            std::env::var("THUMBI_TEST_KUBE_TOKEN"),
        ) else {
            return;
        };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join(format!("thumbi-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("fake-auth");
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\necho \"$1\" >> \"$(dirname \"$0\")/ran\"\nprintf '%s' '{{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"kind\":\"ExecCredential\",\"status\":{{\"token\":\"{token}\"}}}}'\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::copy(
            std::env::var("THUMBI_TEST_KUBE_CA").unwrap(),
            dir.join("ca.crt"),
        )
        .unwrap();
        let config = format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: other\nclusters:\n- name: c\n  cluster: {{server: \"{server}\", certificate-authority: ca.crt}}\nusers:\n- name: u\n  user:\n    exec: {{apiVersion: client.authentication.k8s.io/v1beta1, command: \"{}\", args: [hello]}}\ncontexts:\n- name: other\n  context: {{cluster: c, user: nobody}}\n- name: tool\n  context: {{cluster: c, user: u, namespace: kube-system}}\n",
            tool.display()
        );
        std::fs::write(dir.join("config"), &config).unwrap();
        let listed = contexts(&config).unwrap();
        assert!(!listed[0].usable && listed[1].usable, "{listed:?}");

        let conn = crate::db::SavedConnection {
            name: "linked".into(),
            engine: crate::engine::Engine::Kube,
            kube: Some(crate::db::KubeProfile {
                server: server.clone(),
                read_only: true,
                kubeconfig: Some(crate::db::KubeconfigLink {
                    path: dir.join("config").display().to_string(),
                    context: "tool".into(),
                }),
                ..Default::default()
            }),
            ..crate::db::dev_default()
        };
        let record = crate::kube::record_of(&conn, String::new()).unwrap();
        assert!(record.read_only && record.default_namespace == "kube-system");
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let cluster = crate::kube::connect(record).await.unwrap();
            println!(
                "signed in with the tool: {} · {} namespaces",
                cluster.version,
                cluster.namespaces.len()
            );
            // (The view role can't list namespaces, but can list pods.)
            let pods: kube::Api<k8s_openapi::api::core::v1::Pod> =
                kube::Api::namespaced(cluster.client.clone(), "kube-system");
            let n = pods.list(&Default::default()).await.unwrap().items.len();
            println!("pods in kube-system: {n}");
            assert!(n > 0);
        });
        assert!(
            std::fs::read_to_string(dir.join("ran"))
                .unwrap()
                .contains("hello"),
            "the tool ran"
        );

        // A tool that isn't installed says what to do.
        let mut missing = conn.clone();
        let k = missing.kube.as_mut().unwrap();
        k.kubeconfig = None;
        k.exec = Some(crate::kube::record::ExecAuth {
            api_version: "client.authentication.k8s.io/v1beta1".into(),
            command: "kubelogin-not-here".into(),
            ..Default::default()
        });
        let record = crate::kube::record_of(&missing, String::new()).unwrap();
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(crate::kube::connect(record))
            .err()
            .unwrap();
        assert!(err.contains("isn't installed"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
