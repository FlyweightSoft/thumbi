//! Plain words for the commonest connection failures. The driver's own
//! text still follows: the hint says what to try, the text says what broke.

/// A one-line "what to try" for a connect error, when it is a known one.
pub fn connect_hint(error: &str) -> Option<&'static str> {
    let e = error.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    Some(
        if has(&[
            "access denied",
            "password authentication failed",
            "authentication failed",
            "auth failed",
            "wrongpass",
            "invalid username",
        ]) {
            "The server refused the user name or password."
        } else if has(&["connection refused", "actively refused"]) {
            "Nothing is listening there. Check the host and port, and that the server is running."
        } else if has(&[
            "failed to lookup address",
            "nodename nor servname",
            "name or service not known",
            "no such host",
            "dns error",
        ]) {
            "The host name could not be found. Check its spelling and your network."
        } else if has(&["timed out", "timeout"]) {
            "The server did not answer in time. Check the host, the port, and any VPN or firewall."
        } else if has(&["unknown database", "does not exist"]) && has(&["database"]) {
            "That database does not exist on the server."
        } else if has(&["ssl", "tls", "certificate"]) {
            "The secure connection failed. Try a different SSL mode for this connection."
        } else if has(&["too many connections"]) {
            "The server has no free connections. Close some sessions and try again."
        } else if has(&["permission denied", "not authorized", "unauthorized"]) {
            "This user is not allowed to do that."
        } else {
            return None;
        },
    )
}

/// `error` with its hint in front, for a notice or toast.
pub fn explain(error: &str) -> String {
    match connect_hint(error) {
        Some(hint) => format!("{hint}\n{error}"),
        None => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{connect_hint, explain};

    #[test]
    fn known_failures_get_a_next_step() {
        for (error, word) in [
            ("Access denied for user 'root'@'localhost'", "password"),
            ("password authentication failed for user \"x\"", "password"),
            ("Connection refused (os error 61)", "listening"),
            (
                "failed to lookup address information: nodename nor servname provided",
                "host name",
            ),
            (
                "pool timed out while waiting for an open connection",
                "in time",
            ),
            ("Unknown database 'shop'", "does not exist"),
            ("database \"shop\" does not exist", "does not exist"),
            ("error performing TLS handshake", "SSL mode"),
        ] {
            let hint = connect_hint(error).unwrap_or_else(|| panic!("no hint: {error}"));
            assert!(hint.contains(word), "{error} -> {hint}");
        }
        assert_eq!(connect_hint("syntax error at or near \"selct\""), None);
        assert_eq!(explain("odd failure"), "odd failure");
        assert!(explain("Connection refused").ends_with("\nConnection refused"));
    }
}
