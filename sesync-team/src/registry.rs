//! The machine registry: the rules for what a row may say, and the row itself.
//!
//! A row is metadata only: names, how a viewer reaches the machine, its published box key and its
//! timestamps. Nothing here reads a summary or a session. The HTTP shapes are
//! `sesync_protocol::registry`; the design is `sesync-machines.md` §5 and §12.2.

use crate::service::ServiceError;
use ring::signature::{UnparsedPublicKey, ED25519};
use sesync_protocol::mailbox::KEM_PUBLIC_LEN;
use sesync_protocol::registry::{MachineRow, Reach, ReachSource};

/// The longest machine id. It is the registry's key, not a display name.
pub const MACHINE_ID_MAX: usize = 64;
/// The most capability names one machine may report.
pub const MAX_CAPABILITIES: usize = 8;
/// The longest one capability name.
pub const CAPABILITY_MAX: usize = 32;
/// The largest sealed summary the registry will store (and the route allows 2 MiB of base64).
pub const MAX_SUMMARY_BYTES: usize = 1024 * 1024;

/// One machine of a space, as the store keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineRecord {
    pub space: String,
    pub machine: String,
    pub name: String,
    pub reach: Reach,
    pub reach_source: ReachSource,
    pub platform: String,
    pub capabilities: Vec<String>,
    pub direct_endpoint: String,
    /// The device's X25519 public key: bytes 32..64 of its entry in `devices`.
    pub box_pub: Vec<u8>,
    /// The mailbox key (an ML-KEM-768 encapsulation key), empty until the machine publishes one.
    pub kem_pub: Vec<u8>,
    /// The device key's signature over `kem_pub` (`mailbox::key_message`).
    pub kem_sig: Vec<u8>,
    pub inbound_at: u64,
    pub last_seen: u64,
    pub revision: u64,
    pub created: u64,
    pub updated: u64,
}

/// One queued envelope, as the store keeps it. `machine` is the target; `sender` is the machine whose
/// token queued it. `delivered` is set once a check has handed it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailRecord {
    pub space: String,
    pub machine: String,
    pub seq: u64,
    pub client_id: String,
    pub sender: String,
    pub envelope: Vec<u8>,
    pub created: u64,
    pub expires: u64,
    pub delivered: bool,
}

/// The stored value of a `reach`, as the `machines.reach` column keeps it.
pub fn reach_stored(reach: Reach) -> &'static str { reach.as_str() }

/// The stored value of a `reach_source`.
pub fn reach_source_stored(source: ReachSource) -> &'static str { source.as_str() }

impl MachineRecord {
    /// The row as every route returns it.
    pub fn to_wire(&self) -> MachineRow {
        MachineRow {
            space: self.space.clone(),
            machine: self.machine.clone(),
            name: self.name.clone(),
            reach: Some(self.reach),
            reach_source: Some(self.reach_source),
            platform: self.platform.clone(),
            capabilities: self.capabilities.clone(),
            direct_endpoint: self.direct_endpoint.clone(),
            box_pub: self.box_pub.clone(),
            kem_pub: self.kem_pub.clone(),
            kem_sig: self.kem_sig.clone(),
            inbound_at: self.inbound_at,
            last_seen: self.last_seen,
            revision: self.revision,
            created: self.created,
            updated: self.updated,
        }
    }
}

/// A machine's registration, before the service decides what to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRegistration {
    pub space: String,
    pub machine: String,
    pub name: String,
    pub reach: Reach,
    pub reach_source: ReachSource,
    pub platform: String,
    pub capabilities: Vec<String>,
    pub direct_endpoint: String,
    pub box_pub: Vec<u8>,
    pub kem_pub: Vec<u8>,
    pub kem_sig: Vec<u8>,
    pub inbound_at: u64,
}

/// A machine id: 1 to 64 of `[A-Za-z0-9._-]`. It is a key and travels in a token's space, so it is
/// checked here rather than trusted from the caller, like every other name.
pub fn check_machine_id(id: &str) -> Result<(), ServiceError> {
    let ok = !id.is_empty()
        && id.len() <= MACHINE_ID_MAX
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err(ServiceError::Invalid(format!(
            "the machine id {} is 1 to {MACHINE_ID_MAX} letters, digits, '.', '_' or '-'",
            id.escape_debug())))
    }
}

/// `reach = two-way` names an address a viewer dials, so it needs one, and it must be a WebSocket
/// address. The check is a shape check, not a DNS or reachability check: the service never dials it.
pub fn check_reach(reach: Reach, direct_endpoint: &str) -> Result<(), ServiceError> {
    if reach == Reach::OutboundOnly {
        return Ok(());
    }
    if direct_endpoint.trim().is_empty() {
        return Err(ServiceError::BadReach("reach is two-way but no direct_endpoint is set".into()));
    }
    check_ws_endpoint(direct_endpoint)
}

/// A `ws://` or `wss://` address with a non-empty host.
pub fn check_ws_endpoint(value: &str) -> Result<(), ServiceError> {
    let value = value.trim();
    let Some(rest) = value.strip_prefix("wss://").or_else(|| value.strip_prefix("ws://")) else {
        return Err(ServiceError::BadReach(format!(
            "the direct_endpoint {value:?} is not a ws:// or wss:// address")));
    };
    // A host, not the scheme's leftovers: reject "ws://", "ws://:1" and a bare slash.
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.rsplit('@').next().unwrap_or(authority).split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err(ServiceError::BadReach(format!("the direct_endpoint {value:?} names no host")));
    }
    Ok(())
}

/// A comma-separated, bounded list of capability names. Unknown names are kept and ignored, so a
/// newer machine can report a feature an older service does not know.
pub fn normalize_capabilities(names: &[String]) -> Result<Vec<String>, ServiceError> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() || name.len() > CAPABILITY_MAX
            || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
        {
            return Err(ServiceError::Invalid(format!(
                "the capability {name:?} is at most {CAPABILITY_MAX} of a-z, 0-9 and '.'")));
        }
        if !out.iter().any(|kept| kept == name) {
            out.push(name.to_string());
        }
    }
    if out.len() > MAX_CAPABILITIES {
        return Err(ServiceError::Invalid(format!("at most {MAX_CAPABILITIES} capabilities")));
    }
    Ok(out)
}

/// A mailbox key is published only when the device key vouches for it: a service that swapped
/// `kem_pub` could not produce `kem_sig`. Empty means no mailbox key, which is allowed (the machine
/// then receives no mail). The key must be the ML-KEM-768 length.
pub fn check_mailbox_key(signing_public: &[u8], space: &str, machine: &str, kem_pub: &[u8], kem_sig: &[u8])
    -> Result<(), ServiceError>
{
    if kem_pub.is_empty() {
        return if kem_sig.is_empty() {
            Ok(())
        } else {
            Err(ServiceError::BadKey("a mailbox signature came without a mailbox key".into()))
        };
    }
    if kem_pub.len() != KEM_PUBLIC_LEN {
        return Err(ServiceError::BadKey("the mailbox key is not an ML-KEM-768 encapsulation key".into()));
    }
    let message = sesync_protocol::mailbox::key_message(space, machine, kem_pub);
    UnparsedPublicKey::new(&ED25519, signing_public)
        .verify(&message, kem_sig)
        .map_err(|_| ServiceError::BadKey("kem_sig does not verify under the device key".into()))
}

/// The capability names as the `machines.capabilities` column keeps them.
pub fn join_capabilities(names: &[String]) -> String { names.join(",") }

/// The inverse of [`join_capabilities`]; a blank column is an empty list.
pub fn split_capabilities(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_ids_are_short_and_plain() {
        assert!(check_machine_id("laptop-b_2.lan").is_ok());
        for bad in ["", "has space", "a/b", &"x".repeat(MACHINE_ID_MAX + 1)] {
            assert!(check_machine_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn two_way_needs_a_websocket_address() {
        assert!(check_reach(Reach::OutboundOnly, "").is_ok());
        assert!(check_reach(Reach::TwoWay, "").is_err());
        assert!(check_reach(Reach::TwoWay, "https://m:1").is_err());
        assert!(check_reach(Reach::TwoWay, "ws://").is_err());
        assert!(check_reach(Reach::TwoWay, "ws://:6768").is_err());
        assert!(check_reach(Reach::TwoWay, "ws://m.example:6768").is_ok());
        assert!(check_reach(Reach::TwoWay, "wss://m.example").is_ok());
    }

    #[test]
    fn capabilities_are_bounded_and_deduplicated() {
        let kept = normalize_capabilities(&["sesync.bridge.v1".into(), " future.v9 ".into(), "sesync.bridge.v1".into()]).unwrap();
        assert_eq!(kept, ["sesync.bridge.v1", "future.v9"]);
        assert!(normalize_capabilities(&["Upper.Case".into()]).is_err());
        let many: Vec<String> = (0..=MAX_CAPABILITIES).map(|i| format!("c{i}")).collect();
        assert!(normalize_capabilities(&many).is_err(), "the list is bounded");
        assert_eq!(split_capabilities("a.b,c"), ["a.b", "c"]);
        assert!(split_capabilities("").is_empty());
    }
}
