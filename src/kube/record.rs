//! A cluster as the client needs it: where it is and how to sign in.
//!
//! The profile is saved with the app's connections and the token / key lives
//! in the system keychain.

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    #[default]
    Dev,
    Staging,
    Prod,
}

impl Environment {
    pub fn is_prod(self) -> bool {
        matches!(self, Environment::Prod)
    }

    pub fn label(self) -> &'static str {
        match self {
            Environment::Dev => "Development",
            Environment::Staging => "Staging",
            Environment::Prod => "Production",
        }
    }
}

/// Signing in by running the cluster's own tool (a kubeconfig's `exec`):
/// `aws eks get-token`, `gke-gcloud-auth-plugin`, `kubelogin`. It prints a
/// short-lived token; nothing secret is saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecAuth {
    pub api_version: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provide_cluster_info: bool,
}

impl ExecAuth {
    /// The tool's name (`aws`, `kubelogin`).
    pub fn tool(&self) -> &str {
        self.command
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&self.command)
    }

    /// `aws eks get-token --cluster-name prod`.
    pub fn describe(&self) -> String {
        std::iter::once(self.tool())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Where to get the tool, when it isn't installed.
    pub fn install_hint(&self) -> &'static str {
        match self.tool() {
            "aws" => {
                "Install the AWS CLI (brew install awscli) and sign in with `aws sso login` or `aws configure`."
            }
            "aws-iam-authenticator" => {
                "Install aws-iam-authenticator (brew install aws-iam-authenticator)."
            }
            "gke-gcloud-auth-plugin" | "gcloud" => {
                "Install the Google Cloud CLI and run `gcloud components install gke-gcloud-auth-plugin`, then `gcloud auth login`."
            }
            "kubelogin" => {
                "Install kubelogin (brew install Azure/kubelogin/kubelogin for AKS, or brew install int128/kubelogin/kubelogin for OIDC)."
            }
            "kubectl" => "Install kubectl (brew install kubectl) with the oidc-login plugin.",
            "doctl" => "Install doctl (brew install doctl) and run `doctl auth init`.",
            _ => "Install it, or check that it is on your PATH.",
        }
    }
}

/// Authentication material (never written to the connections file).
#[derive(Debug, Clone)]
pub enum Auth {
    BearerToken {
        token: String,
    },
    ClientCert {
        cert_pem: String,
        key_pem: String,
    },
    /// Run a tool for a token (see [`ExecAuth`]).
    Exec(ExecAuth),
}

#[derive(Debug, Clone)]
pub struct ClusterRecord {
    pub name: String,
    pub environment: Environment,
    pub api_server: String,
    /// PEM-encoded CA bundle. Empty string = no CA pinning (only valid when
    /// `insecure_skip_tls_verify` is true).
    pub ca_pem: String,
    pub auth: Auth,
    pub default_namespace: String,
    pub insecure_skip_tls_verify: bool,
    /// Never change anything on this cluster.
    pub read_only: bool,
}
