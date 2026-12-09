//! Kubernetes in the connection form: where the cluster's API is and how to
//! sign in. Certificates are held as PEM text (chosen from a file or read
//! out of a kubeconfig); the token, or the client key, is the profile's
//! secret and goes to the Keychain.

use gpui_kit::component::input::InputState;
use gpui_kit::*;

use std::path::PathBuf;

use crate::db::{KubeProfile, KubeconfigLink, SavedConnection};
use crate::kube::kubeconfig::{self, ContextInfo};
use crate::kube::record::{Auth, ClusterRecord, ExecAuth};

pub struct KubeForm {
    pub server: Entity<InputState>,
    pub namespace: Entity<InputState>,
    /// Sign in with a client certificate instead of a token.
    pub use_cert: bool,
    pub ca_pem: String,
    pub cert_pem: String,
    /// A client key chosen in this dialog (empty = the one in the Keychain).
    pub key_pem: String,
    pub insecure: bool,
    pub read_only: bool,
    /// Sign in by running a tool (read from a kubeconfig).
    pub use_tool: bool,
    pub exec: Option<ExecAuth>,
    /// The kubeconfig last read: its text, and its file (None: pasted).
    pub source: Option<(String, Option<PathBuf>)>,
    pub contexts: Vec<ContextInfo>,
    pub context: Option<String>,
    /// Read the context from the file each time it connects.
    pub link: bool,
}

fn input(
    window: &mut Window,
    cx: &mut App,
    placeholder: &str,
    value: String,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(value)
    })
}

/// Host and port of an API server URL, for the connection list.
pub fn host_port(server: &str) -> (String, u16) {
    let rest = server
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let authority = rest.split('/').next().unwrap_or("");
    let default = if server.trim().starts_with("http://") {
        80
    } else {
        443
    };
    // `[::1]:6443` keeps its brackets; a bare host has no colon.
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => match port.parse() {
            Ok(port) => (host.to_string(), port),
            Err(_) => (authority.to_string(), default),
        },
        _ => (authority.to_string(), default),
    }
}

impl KubeForm {
    pub fn new(window: &mut Window, cx: &mut App, initial: &SavedConnection) -> Self {
        let k = initial.kube.clone().unwrap_or_default();
        let mut form = Self {
            server: input(window, cx, "https://cluster.example.com:6443", k.server),
            namespace: input(window, cx, "default", k.namespace),
            use_cert: k.cert_pem.is_some(),
            ca_pem: k.ca_pem,
            cert_pem: k.cert_pem.unwrap_or_default(),
            key_pem: String::new(),
            insecure: k.insecure,
            read_only: k.read_only,
            use_tool: k.exec.is_some(),
            exec: k.exec,
            source: None,
            contexts: Vec::new(),
            context: None,
            link: false,
        };
        form.set_link(k.kubeconfig);
        form
    }

    /// A profile that reads a kubeconfig: show that file's contexts.
    fn set_link(&mut self, link: Option<KubeconfigLink>) {
        self.source = None;
        self.contexts.clear();
        self.context = None;
        self.link = false;
        if let Some(link) = link {
            let file = kubeconfig::expand(&link.path);
            if let Ok(text) = std::fs::read_to_string(&file) {
                self.contexts = kubeconfig::contexts(&text).unwrap_or_default();
                self.source = Some((text, Some(file)));
            }
            self.context = Some(link.context);
            self.link = true;
        }
    }

    /// The file the shown contexts came from.
    pub fn source_file(&self) -> Option<&PathBuf> {
        self.source.as_ref().and_then(|(_, f)| f.as_ref())
    }

    /// Show a saved profile (Edit).
    pub fn load(&mut self, conn: &SavedConnection, window: &mut Window, cx: &mut App) {
        let k = conn.kube.clone().unwrap_or_default();
        self.server
            .update(cx, |s, cx| s.set_value(k.server, window, cx));
        self.namespace
            .update(cx, |s, cx| s.set_value(k.namespace, window, cx));
        self.use_cert = k.cert_pem.is_some();
        self.ca_pem = k.ca_pem;
        self.cert_pem = k.cert_pem.unwrap_or_default();
        self.key_pem = String::new();
        self.insecure = k.insecure;
        self.read_only = k.read_only;
        self.use_tool = k.exec.is_some();
        self.exec = k.exec;
        self.set_link(k.kubeconfig);
    }

    /// Fill the form from a kubeconfig's cluster. Returns the token, which
    /// belongs in the password field.
    pub fn fill(&mut self, record: ClusterRecord, window: &mut Window, cx: &mut App) -> String {
        self.server
            .update(cx, |s, cx| s.set_value(record.api_server, window, cx));
        self.namespace.update(cx, |s, cx| {
            s.set_value(record.default_namespace, window, cx)
        });
        self.ca_pem = record.ca_pem;
        self.insecure = record.insecure_skip_tls_verify;
        self.use_tool = false;
        match record.auth {
            Auth::Exec(exec) => {
                self.use_tool = true;
                self.use_cert = false;
                self.exec = Some(exec);
                self.cert_pem.clear();
                self.key_pem.clear();
                String::new()
            }
            Auth::BearerToken { token } => {
                self.use_cert = false;
                self.cert_pem.clear();
                self.key_pem.clear();
                token
            }
            Auth::ClientCert { cert_pem, key_pem } => {
                self.use_cert = true;
                self.cert_pem = cert_pem;
                self.key_pem = key_pem;
                String::new()
            }
        }
    }

    /// What is saved with the connection (no secrets).
    pub fn profile(&self, cx: &App) -> KubeProfile {
        KubeProfile {
            server: self.server.read(cx).value().trim().to_string(),
            ca_pem: self.ca_pem.clone(),
            insecure: self.insecure,
            namespace: self.namespace.read(cx).value().trim().to_string(),
            cert_pem: (self.use_cert && !self.use_tool).then(|| self.cert_pem.clone()),
            read_only: self.read_only,
            exec: if self.use_tool {
                self.exec.clone()
            } else {
                None
            },
            kubeconfig: self.linked(),
        }
    }

    /// The file and context it reads each time, when it does.
    pub fn linked(&self) -> Option<KubeconfigLink> {
        let file = self.source_file().filter(|_| self.link)?;
        Some(KubeconfigLink {
            path: kubeconfig::tilde(file),
            context: self.context.clone()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::host_port;

    #[test]
    fn reads_host_and_port_from_the_server_url() {
        assert_eq!(
            host_port("https://k8s.example.com:6443"),
            ("k8s.example.com".to_string(), 6443)
        );
        assert_eq!(
            host_port("https://k8s.example.com/path"),
            ("k8s.example.com".to_string(), 443)
        );
        assert_eq!(host_port("http://127.0.0.1"), ("127.0.0.1".to_string(), 80));
        assert_eq!(host_port("https://[::1]:6443"), ("[::1]".to_string(), 6443));
        assert_eq!(host_port("https://[::1]"), ("[::1]".to_string(), 443));
    }
}
