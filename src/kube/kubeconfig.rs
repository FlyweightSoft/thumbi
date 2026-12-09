//! Reads a pasted kubeconfig: the current (or first) context's cluster and
//! user. Only static credentials are taken (a token, or a client certificate
//! and key); `exec` and auth-provider plugins are refused.

use serde::Deserialize;

use crate::kube::error::{AppError, AppResult};
use crate::kube::record::{Auth, ClusterRecord, Environment};

#[derive(Debug, Deserialize)]
struct KcRoot {
    clusters: Vec<KcNamedCluster>,
    users: Vec<KcNamedUser>,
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
    #[serde(rename = "insecure-skip-tls-verify")]
    insecure_skip_tls_verify: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct KcNamedUser {
    name: String,
    user: serde_norway::Value,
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

pub fn parse(yaml: &str, name: &str, env: Environment) -> AppResult<ClusterRecord> {
    let root: KcRoot = serde_norway::from_str(yaml)
        .map_err(|e| AppError::KubeconfigRejected(format!("invalid yaml: {}", e)))?;

    let ctx_name = root
        .current_context
        .clone()
        .or_else(|| root.contexts.first().map(|c| c.name.clone()))
        .ok_or_else(|| AppError::KubeconfigRejected("no contexts found".into()))?;

    let ctx = root
        .contexts
        .iter()
        .find(|c| c.name == ctx_name)
        .ok_or_else(|| AppError::KubeconfigRejected("current-context not in contexts".into()))?;

    let cluster = root
        .clusters
        .iter()
        .find(|c| c.name == ctx.context.cluster)
        .ok_or_else(|| AppError::KubeconfigRejected("cluster ref not found".into()))?;

    let user = root
        .users
        .iter()
        .find(|u| u.name == ctx.context.user)
        .ok_or_else(|| AppError::KubeconfigRejected("user ref not found".into()))?;

    // Reject auth plugins outright.
    let user_map = user
        .user
        .as_mapping()
        .ok_or_else(|| AppError::KubeconfigRejected("user entry malformed".into()))?;

    if user_map.contains_key(serde_norway::Value::String("exec".into())) {
        return Err(AppError::KubeconfigRejected(
            "exec auth plugins are not supported".into(),
        ));
    }
    if user_map.contains_key(serde_norway::Value::String("auth-provider".into())) {
        return Err(AppError::KubeconfigRejected(
            "auth-provider plugins are not supported".into(),
        ));
    }

    let auth = if let Some(token) = user_map.get(serde_norway::Value::String("token".into())) {
        Auth::BearerToken {
            token: token
                .as_str()
                .ok_or_else(|| AppError::KubeconfigRejected("token must be a string".into()))?
                .to_string(),
        }
    } else if let (Some(cd), Some(kd)) = (
        user_map.get(serde_norway::Value::String(
            "client-certificate-data".into(),
        )),
        user_map.get(serde_norway::Value::String("client-key-data".into())),
    ) {
        use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
        let cert = B64
            .decode(cd.as_str().unwrap_or("").as_bytes())
            .map_err(|_| AppError::KubeconfigRejected("bad client-certificate-data".into()))?;
        let key = B64
            .decode(kd.as_str().unwrap_or("").as_bytes())
            .map_err(|_| AppError::KubeconfigRejected("bad client-key-data".into()))?;
        Auth::ClientCert {
            cert_pem: String::from_utf8(cert)
                .map_err(|_| AppError::KubeconfigRejected("cert not UTF-8 PEM".into()))?,
            key_pem: String::from_utf8(key)
                .map_err(|_| AppError::KubeconfigRejected("key not UTF-8 PEM".into()))?,
        }
    } else {
        return Err(AppError::KubeconfigRejected(
            "user must have a static token or client-certificate-data + client-key-data".into(),
        ));
    };

    let ca_pem = if let Some(b64) = &cluster.cluster.certificate_authority_data {
        use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
        let bytes = B64
            .decode(b64.as_bytes())
            .map_err(|_| AppError::KubeconfigRejected("bad certificate-authority-data".into()))?;
        String::from_utf8(bytes)
            .map_err(|_| AppError::KubeconfigRejected("CA not UTF-8 PEM".into()))?
    } else {
        String::new()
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
    })
}
