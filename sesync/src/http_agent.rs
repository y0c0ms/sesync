//! The TLS roots every `ureq` agent in sesync is given: the operating system's certificate store.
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
