//! The HTTP agents every request goes through: Mozilla's roots plus the system's (machines behind
//! a company proxy add their own authority there), and the proxy Claude Code uses (`proxy.rs`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a connection may take to open, all its addresses together (the first one of two has half
/// of it: an IPv6 that goes nowhere). A network that lets nothing through says nothing, and the
/// request's own limit only counts from there.
const CONNECT: Duration = Duration::from_secs(6);

/// The address to ask for `real`: itself, or, in the tests of the whole service, the same path on the
/// local server `BASCULE_TEST_SERVER` names (`http://127.0.0.1:<port>`). Nothing but this computer is
/// accepted there: a token never leaves because of it.
pub fn address(real: &str) -> String {
    let server = std::env::var("BASCULE_TEST_SERVER").unwrap_or_default();
    let local = server
        .strip_prefix("http://127.0.0.1:")
        .is_some_and(|port| port.parse::<u16>().is_ok());
    if local {
        format!("{server}/{}", real.trim_start_matches("https://"))
    } else {
        real.to_string()
    }
}

/// Whether Anthropic answers now (whatever it says; no token is sent).
pub fn answers() -> bool {
    let r = agent()
        .head(&address("https://api.anthropic.com/api/hello"))
        .timeout(Duration::from_secs(5))
        .call();
    matches!(r, Ok(_) | Err(ureq::Error::Status(..)))
}

/// For Anthropic.
pub fn agent() -> ureq::Agent {
    agent_for("api.anthropic.com", false)
}

/// For GitHub's answers.
pub fn github() -> ureq::Agent {
    agent_for("github.com", false)
}

/// For files, which take the time the network needs: a line silent for a minute is given up.
pub fn downloads() -> ureq::Agent {
    agent_for("github.com", true)
}

/// What tells one agent from another.
type Kind = (Option<String>, Vec<PathBuf>, bool);

fn agent_for(host: &str, files: bool) -> ureq::Agent {
    static KNOWN: Mutex<Vec<(Kind, ureq::Agent)>> = Mutex::new(vec![]);
    let proxy = crate::proxy::current();
    let kind: Kind = (proxy.to(host), proxy.authorities(), files);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, a)) = known.iter().find(|(k, _)| *k == kind) {
        return a.clone();
    }
    let mut builder = ureq::AgentBuilder::new().try_proxy_from_env(false);
    builder = if files {
        builder
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
    } else {
        builder
            .timeout(Duration::from_secs(20))
            .timeout_connect(CONNECT)
    };
    if let Some(p) = kind.0.as_ref().and_then(|p| ureq::Proxy::new(p).ok()) {
        builder = builder.proxy(p);
    }
    if let Some(tls) = tls_config(&kind.1) {
        builder = builder.tls_config(Arc::new(tls));
    }
    let a = builder.build();
    known.push((kind, a.clone()));
    a
}

fn tls_config(authorities: &[PathBuf]) -> Option<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    let _ = roots.add_parsable_certificates(native.certs);
    for file in authorities {
        let more = rustls_native_certs::load_certs_from_paths(Some(file), None);
        let _ = roots.add_parsable_certificates(more.certs);
    }
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()
        .map(|b| b.with_root_certificates(roots).with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_stands_in_for_a_server() {
        assert_eq!(address("https://api.x.io/a?b"), "https://api.x.io/a?b");
    }
}
