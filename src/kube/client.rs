//! Builds `kube::Client`s from in-memory `ClusterRecord`s (a connection
//! linked to a kubeconfig file was read into one first). A sign-in tool is
//! looked for where installers put it too: an app opened from the Finder
//! doesn't get the shell's PATH.

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use kube::{
    Client, Config,
    config::{
        AuthInfo, Cluster as KCluster, Context, KubeConfigOptions, Kubeconfig, NamedAuthInfo,
        NamedCluster, NamedContext,
    },
};

use crate::kube::error::{AppError, AppResult};
use std::path::{Path, PathBuf};

use kube::config::ExecConfig;

use crate::kube::record::{Auth, ClusterRecord, ExecAuth};

/// Construct a `Kubeconfig` purely from in-memory data and turn it into a `Client`.
pub async fn build_client(rec: &ClusterRecord) -> AppResult<Client> {
    let cluster_name = "thumbi-cluster".to_string();
    let user_name = "thumbi-user".to_string();
    let context_name = "thumbi-context".to_string();

    let cluster = KCluster {
        server: Some(rec.api_server.clone()),
        certificate_authority: None,
        certificate_authority_data: if rec.ca_pem.is_empty() {
            None
        } else {
            Some(B64.encode(rec.ca_pem.as_bytes()))
        },
        insecure_skip_tls_verify: Some(rec.insecure_skip_tls_verify),
        proxy_url: None,
        tls_server_name: None,
        extensions: None,
    };

    let auth_info = match &rec.auth {
        Auth::BearerToken { token } => AuthInfo {
            token: Some(token.clone().into()),
            ..Default::default()
        },
        Auth::ClientCert { cert_pem, key_pem } => AuthInfo {
            client_certificate_data: Some(B64.encode(cert_pem.as_bytes())),
            client_key_data: Some(B64.encode(key_pem.as_bytes()).into()),
            ..Default::default()
        },
        Auth::Exec(exec) => AuthInfo {
            exec: Some(exec_config(exec)?),
            ..Default::default()
        },
    };

    let kc = Kubeconfig {
        preferences: None,
        clusters: vec![NamedCluster {
            name: cluster_name.clone(),
            cluster: Some(cluster),
        }],
        auth_infos: vec![NamedAuthInfo {
            name: user_name.clone(),
            auth_info: Some(auth_info),
        }],
        contexts: vec![NamedContext {
            name: context_name.clone(),
            context: Some(Context {
                cluster: cluster_name,
                user: user_name,
                namespace: Some(rec.default_namespace.clone()),
                extensions: None,
            }),
        }],
        current_context: Some(context_name),
        extensions: None,
        kind: None,
        api_version: None,
    };

    let cfg = Config::from_custom_kubeconfig(kc, &KubeConfigOptions::default())
        .await
        .map_err(AppError::from)?;
    Client::try_from(cfg).map_err(AppError::from)
}

/// Where sign-in tools are looked for: the PATH, then where installers put
/// them.
pub fn tool_path() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> =
        std::env::split_paths(&crate::acp_registry::search_path()).collect();
    let mut extra: Vec<PathBuf> = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/homebrew/share/google-cloud-sdk/bin",
        "/usr/local/share/google-cloud-sdk/bin",
        "/usr/lib/google-cloud-sdk/bin",
        "/snap/bin",
        "/usr/bin",
        "/bin",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = dirs::home_dir() {
        for d in [
            "google-cloud-sdk/bin",
            ".krew/bin",
            "bin",
            ".azure-kubelogin",
            "go/bin",
        ] {
            extra.push(home.join(d));
        }
    }
    for d in extra {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// `command` as a path to run: as written when it has a folder, else the
/// first one found on [`tool_path`].
pub fn find_tool(command: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let given = Path::new(command);
    if given.components().count() > 1 {
        return given.is_file().then(|| given.to_path_buf());
    }
    std::env::split_paths(path).find_map(|dir| {
        [command.to_string(), format!("{command}.exe")]
            .into_iter()
            .map(|name| dir.join(name))
            .find(|p| p.is_file())
    })
}

/// kube's exec settings for a sign-in tool: found where it is installed,
/// and run with a PATH that has the tools it calls in turn (gcloud, az).
fn exec_config(exec: &ExecAuth) -> AppResult<ExecConfig> {
    let path = tool_path();
    let command = find_tool(&exec.command, &path).ok_or_else(|| {
        AppError::KubeconfigRejected(format!(
            "this cluster signs in with `{}`, which isn't installed (or isn't on the PATH). {}",
            exec.tool(),
            exec.install_hint()
        ))
    })?;
    let mut env: Vec<serde_json::Value> = exec
        .env
        .iter()
        .map(|(name, value)| serde_json::json!({"name": name, "value": value}))
        .collect();
    if !exec.env.iter().any(|(name, _)| name == "PATH") {
        env.push(serde_json::json!({"name": "PATH", "value": path.to_string_lossy()}));
    }
    serde_json::from_value(serde_json::json!({
        "apiVersion": exec.api_version,
        "command": command.to_string_lossy(),
        "args": exec.args,
        "env": env,
        "provideClusterInfo": exec.provide_cluster_info,
        // (No terminal to answer prompts in: the tool opens a browser.)
        "interactiveMode": "Never",
    }))
    .map_err(|e| AppError::KubeconfigRejected(format!("exec settings: {e}")))
}

#[cfg(test)]
mod tests {
    use super::find_tool;

    #[test]
    fn finds_tools_on_a_path() {
        let dir = std::env::temp_dir().join(format!("thumbi-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tool, exe) = (dir.join("plain"), dir.join("login.exe"));
        for file in [&tool, &exe] {
            std::fs::write(file, "").unwrap();
        }
        let path = std::env::join_paths([dir.join("nonexistent"), dir.clone()]).unwrap();
        assert_eq!(find_tool("plain", &path), Some(tool.clone()));
        assert_eq!(find_tool(tool.to_str().unwrap(), &path), Some(tool));
        // (As it is called on Windows.)
        assert_eq!(find_tool("login", &path), Some(exe));
        assert_eq!(find_tool("no-such-tool-here", &path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
