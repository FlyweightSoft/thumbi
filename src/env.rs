//! The app's own environment variables: `THUMBI_<NAME>`, falling back to
//! `WORKSPACE_<NAME>` (the app's earlier name) so existing setups keep working.

use std::ffi::OsString;

const PREFIX: &str = "THUMBI_";
const LEGACY_PREFIX: &str = "WORKSPACE_";

/// `THUMBI_<name>`, else `WORKSPACE_<name>`.
pub fn var_os(name: &str) -> Option<OsString> {
    std::env::var_os(format!("{PREFIX}{name}"))
        .or_else(|| std::env::var_os(format!("{LEGACY_PREFIX}{name}")))
}

/// `THUMBI_<name>`, else `WORKSPACE_<name>`, as UTF-8.
pub fn var(name: &str) -> Option<String> {
    var_os(name).and_then(|v| v.into_string().ok())
}
