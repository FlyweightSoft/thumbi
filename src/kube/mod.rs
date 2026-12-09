//! Kubernetes clusters: a restricted, kubectl-like command language run
//! through the API (no `kubectl`), with a confirmation before anything that
//! changes the cluster.

pub mod browse;
pub mod change;
pub mod client;
pub mod dashboard;
pub mod error;
pub mod executor;
pub mod helm;
pub mod kubeconfig;
pub mod manifests;
pub mod parser;
pub mod record;
pub mod safety;
pub mod stream;
pub mod view;

use k8s_openapi::api::core::v1::Namespace;
use kube::Api;
use kube::api::ListParams;

use record::{Auth, ClusterRecord, Environment};

/// A cluster the app is signed in to.
pub struct Cluster {
    pub client: kube::Client,
    pub record: ClusterRecord,
    /// The server's version (`v1.31.2`).
    pub version: String,
    /// Namespaces the user may list (empty when listing them isn't allowed).
    pub namespaces: Vec<String>,
}

/// The cluster a saved profile describes; `secret` is its token, or its
/// client key when it signs in with a certificate (none is needed for a
/// sign-in tool, or a kubeconfig the profile reads from).
pub fn record_of(
    conn: &crate::db::SavedConnection,
    secret: String,
) -> Result<ClusterRecord, String> {
    let profile = conn
        .kube
        .clone()
        .ok_or("This profile has no cluster settings.")?;
    use crate::db::ConnTag;
    // The profile's tag says how careful to be.
    let environment = match conn.tag {
        Some(ConnTag::Production) => Environment::Prod,
        Some(ConnTag::Staging) => Environment::Staging,
        _ => Environment::Dev,
    };
    let namespace = profile.namespace.trim().to_string();
    if let Some(link) = &profile.kubeconfig {
        let mut record =
            kubeconfig::read_linked(&link.path, &link.context, &conn.name, environment)
                .map_err(|e| e.to_string())?;
        if !namespace.is_empty() {
            record.default_namespace = namespace;
        }
        record.read_only = profile.read_only;
        return Ok(record);
    }
    let auth = match (profile.exec, profile.cert_pem) {
        (Some(exec), _) => Auth::Exec(exec),
        _ if secret.trim().is_empty() => {
            return Err(
                if conn.kube.as_ref().is_some_and(|k| k.cert_pem.is_some()) {
                    "Enter the client key.".to_string()
                } else {
                    "Enter the access token.".to_string()
                },
            );
        }
        (None, Some(cert_pem)) => Auth::ClientCert {
            cert_pem,
            key_pem: secret,
        },
        (None, None) => Auth::BearerToken {
            token: secret.trim().to_string(),
        },
    };
    Ok(ClusterRecord {
        name: conn.name.clone(),
        environment,
        api_server: profile.server.trim().to_string(),
        ca_pem: profile.ca_pem,
        auth,
        default_namespace: if namespace.is_empty() {
            "default".to_string()
        } else {
            namespace
        },
        insecure_skip_tls_verify: profile.insecure,
        read_only: profile.read_only,
    })
}

/// Sign in: reach the API server, then list what namespaces there are.
/// Runs on the tokio runtime.
pub async fn connect(record: ClusterRecord) -> Result<Cluster, String> {
    let client = client::build_client(&record)
        .await
        .map_err(|e| e.to_string())?;
    let version = client
        .apiserver_version()
        .await
        .map_err(|e| error::AppError::from(e).to_string())?
        .git_version;
    // Not being allowed to list namespaces is fine: the default one is used.
    let namespaces = match Api::<Namespace>::all(client.clone())
        .list(&ListParams::default())
        .await
    {
        Ok(list) => list
            .items
            .into_iter()
            .filter_map(|n| n.metadata.name)
            .collect(),
        Err(_) => Vec::new(),
    };
    Ok(Cluster {
        client,
        record,
        version,
        namespaces,
    })
}
