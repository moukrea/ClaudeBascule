//! One HTTP agent for every request: Mozilla's roots plus the system's (machines behind a company
//! proxy add their own authority there), and the proxy given by the environment (`HTTPS_PROXY`...).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long a connection may take to open, all its addresses together (the first one of two has half
/// of it: an IPv6 that goes nowhere). A network that lets nothing through says nothing, and the
/// request's own limit only counts from there.
const CONNECT: Duration = Duration::from_secs(6);

/// Whether Anthropic answers now (whatever it says; no token is sent).
pub fn answers() -> bool {
    let r = agent()
        .head(&address("https://api.anthropic.com/api/hello"))
        .timeout(Duration::from_secs(5))
        .call();
    matches!(r, Ok(_) | Err(ureq::Error::Status(..)))
}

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

pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let mut builder = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .timeout_connect(CONNECT)
            .try_proxy_from_env(true);
        if let Some(tls) = tls_config() {
            builder = builder.tls_config(Arc::new(tls));
        }
        builder.build()
    })
}

fn tls_config() -> Option<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    let _ = roots.add_parsable_certificates(native.certs);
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
