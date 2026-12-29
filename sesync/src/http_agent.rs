//! The one place an HTTP agent is made: every `ureq` agent in sesync gets the operating system's certificate store as its
//! TLS roots, and the environment's proxy (`agent_for`). `tests/http_agents.rs` fails when another module builds its own.
//!
//! `ureq`'s own `native-certs` feature reads that store through `rustls-native-certs 0.7`, which
//! depends on the unmaintained `rustls-pemfile` (RUSTSEC-2025-0134). The store is read here instead,
//! through `rustls-native-certs 0.8` — the crate the machine client already uses for `wss://`
//! machines — and handed to `ureq` as an explicit configuration. One configuration is built per
//! process, on the first request that needs it, so a process that makes no HTTPS call never reads
//! the store.
//!
//! Behind a TLS-inspecting proxy (Zscaler re-signs every connection with a corporate CA that only
//! the operating system's store holds) the bundled roots reject every server, which is why the
//! store matters at all. If it yields no certificate, every handshake fails: nothing is trusted
//! that the platform does not trust.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::{ClientConfig, RootCertStore};

/// The platform's roots, no client certificate, built once.
pub fn roots() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            let store = rustls_native_certs::load_native_certs();
            for cert in store.certs {
                // One unreadable certificate must not cost the others: the store is the platform's,
                // and a broken entry is the platform's business.
                let _ = roots.add(cert);
            }
            Arc::new(ClientConfig::builder().with_root_certificates(roots).with_no_client_auth())
        })
        .clone()
}

/// An agent that gives up after `timeout` for the whole call, on the platform's roots.
pub fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(timeout).tls_config(roots()).build()
}

/// An agent for the service at `base`: `agent`, through the environment's proxy when it names one for that host.
pub fn agent_for(base: &str, timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout(timeout).tls_config(roots());
    if let Some(proxy) = proxy_for(base).and_then(|p| ureq::Proxy::new(p).ok()) {
        builder = builder.proxy(proxy);
    }
    builder.build()
}

/// The proxy to use for `base`: `HTTPS_PROXY`, unless `NO_PROXY` names its host or the host is
/// loopback. Loopback is never proxied, so a local test service is reached directly.
fn proxy_for(base: &str) -> Option<String> {
    let proxy = std::env::var("HTTPS_PROXY").or_else(|_| std::env::var("https_proxy")).ok()?;
    if proxy.trim().is_empty() {
        return None;
    }
    let host = host_of(base)?;
    if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    if no_proxy_matches(host, &std::env::var("NO_PROXY").or_else(|_| std::env::var("no_proxy")).unwrap_or_default()) {
        return None;
    }
    Some(proxy)
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then_some(host)
}

/// Whether `NO_PROXY` names `host`: a comma-separated list of hosts, domains (`.example.com` or
/// `example.com`, both matching any subdomain) and `*`.
fn no_proxy_matches(host: &str, no_proxy: &str) -> bool {
    let host = host.to_ascii_lowercase();
    no_proxy.split(',').map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase()).any(|entry| {
        if entry.is_empty() {
            return false;
        }
        entry == "*" || host == entry || host.ends_with(&format!(".{entry}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_matches_domains_and_never_a_lookalike() {
        assert!(no_proxy_matches("team.example.com", "team.example.com"));
        assert!(no_proxy_matches("team.example.com", ".example.com"));
        assert!(no_proxy_matches("a.b.example.com", "example.com"));
        assert!(no_proxy_matches("anything", "*"));
        assert!(!no_proxy_matches("notexample.com", "example.com"));
        assert!(!no_proxy_matches("team.example.com", "other.example"));
    }
}
