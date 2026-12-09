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

/// Authentication material (never written to the connections file).
#[derive(Debug, Clone)]
pub enum Auth {
    BearerToken { token: String },
    ClientCert { cert_pem: String, key_pem: String },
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
}
