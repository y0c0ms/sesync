//! The sesync machine protocol, version 1: the wire contract shared by the service (`sesync-team`)
//! and every client (the `sesync` daemon, the TUI, a third-party viewer).
//!
//! Types only. No I/O, no runtime, no database driver: a client library can depend on this crate
//! without linking the service. The HTTP shapes, error codes and their meaning are documented in
//! `docs/PROTOCOL.md`; the design is `sesync-machines.md` §4 and §12.
//!
//! Every wire type tolerates unknown members and absent optional ones (`#[serde(default)]`, no
//! `deny_unknown_fields`): a newer peer may add a field without breaking an older reader. Strict
//! parsing belongs to configuration files, not to the wire.

pub mod error;
pub mod mailbox;
pub mod registry;
pub mod summary;

/// The protocol version of every `/v1/…` route.
pub const PROTOCOL_VERSION: u16 = 1;

/// The header every client sends on every `/v1` request. A cross-check for proxies and logs; the
/// path (`/v1/…`) is authoritative.
pub const PROTOCOL_HEADER: &str = "X-Sesync-Protocol";

/// The routes this build speaks, as `GET /v1/protocol` reports them.
pub const FEATURES: &[&str] = &["registry", "summary", "mailbox"];

/// `GET /v1/protocol`: what the service speaks, answered without authentication.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProtocolInfo {
    /// The protocol of the routes under `/v1`.
    #[serde(default)]
    pub protocol: u16,
    /// The oldest protocol this service still answers.
    #[serde(default)]
    pub min: u16,
    /// The feature names the service implements.
    #[serde(default)]
    pub features: Vec<String>,
    /// The service's release version, for a human reading the answer.
    #[serde(default)]
    pub server_version: String,
}

/// Base64 (standard alphabet, padded) for the byte members of the wire types. The JSON members are
/// strings because a sealed record and a public key must not travel as arrays of numbers.
mod b64 {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_is_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
        assert_eq!(PROTOCOL_HEADER, "X-Sesync-Protocol");
        assert_eq!(FEATURES, ["registry", "summary", "mailbox"], "a Phase 2 service declares only what it ships");
    }
}
