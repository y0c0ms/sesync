//! The mailbox: sealed prompts a viewer queues for an outbound-only machine, and the machine's check
//! that picks them up. The service stores and returns the envelope bytes; it cannot open them.
//!
//! The delivery contract (design §4.4) is at least once, in `seq` order, deduplicated end to end by
//! the sealed prompt's id. The numbers below are the defaults the service and the client share.

use crate::b64;

/// Envelopes queued for one machine at once.
pub const MAIL_MAX_ITEMS: usize = 64;
/// Bytes queued for one machine at once, summed over its envelopes.
pub const MAIL_MAX_BYTES: usize = 1024 * 1024;
/// One sealed envelope, before base64.
pub const MAIL_MAX_ENVELOPE: usize = 64 * 1024;
/// How long a queued envelope waits for its machine: seven days, the span of a join request.
pub const MAIL_TTL_SECS: u64 = 7 * 24 * 3600;
/// Envelopes one check hands out.
pub const CHECK_BATCH: usize = 8;
/// Raw envelope bytes one check hands out, so its base64 stays inside the 512 KiB reply.
pub const CHECK_BATCH_BYTES: usize = 384 * 1024;
/// Envelopes a viewer may queue per minute.
pub const PUBLISH_PER_VIEWER_PER_MIN: usize = 30;
/// Envelopes queued for one machine per minute, whichever viewer sent them.
pub const PUBLISH_PER_MACHINE_PER_MIN: usize = 120;
/// The shortest interval a service suggests: while mail queued in the last minute is waiting.
pub const FAST_CHECK_MS: u64 = 3_000;
/// Mail created this recently keeps the service suggesting fast checks.
pub const FAST_WINDOW_SECS: u64 = 60;

/// `POST /v1/mail/put`: queue one sealed envelope for `machine`. Idempotent on `client_id`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PutRequest {
    pub space: String,
    /// The target machine.
    pub machine: String,
    /// A UUID the sender chooses; a retry sends the same one.
    pub client_id: String,
    #[serde(with = "b64")]
    pub envelope: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PutReply {
    /// The machine's sequence number for this envelope.
    #[serde(default)]
    pub seq: u64,
    /// True when `client_id` was already queued: the reply carries the first one's `seq`.
    #[serde(default)]
    pub duplicate: bool,
}

/// `POST /v1/mail/drop`: cancel an envelope the sender queued and the machine has not received.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DropRequest {
    pub space: String,
    pub machine: String,
    pub client_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DropReply {
    /// False once the machine has received it, or when it was never queued by this sender.
    #[serde(default)]
    pub dropped: bool,
}

/// `POST /v1/machines/check`: the outbound-only heartbeat. The machine calls it on its own schedule.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckRequest {
    pub space: String,
    pub machine: String,
    /// The first non-loopback inbound connection the bridge accepted, or 0. A report only: the service
    /// records it and never changes `reach` from it.
    #[serde(default)]
    pub inbound_at: u64,
    /// Sequence numbers the machine finished with since its last check (applied, or refused as stale).
    #[serde(default)]
    pub ack: Vec<u64>,
}

/// One queued envelope as a check hands it out.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MailItem {
    pub seq: u64,
    pub client_id: String,
    #[serde(with = "b64")]
    pub envelope: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckReply {
    /// Up to `CHECK_BATCH` envelopes not yet acknowledged, in `seq` order.
    #[serde(default)]
    pub mail: Vec<MailItem>,
    /// Sequence numbers the TTL dropped since the last check; they will never be delivered.
    #[serde(default)]
    pub expired: Vec<u64>,
    /// A shorter interval than the machine's own, when mail is waiting. Absent otherwise: the service
    /// only shortens, it never lengthens a machine's own schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_ms: Option<u64>,
    /// The service's clock, seconds since the epoch.
    #[serde(default)]
    pub server_time: u64,
}

/// `POST /v1/machines/ack`: acknowledge envelopes the machine finished with, outside a check.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AckRequest {
    pub space: String,
    pub machine: String,
    pub seqs: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AckReply {
    /// How many of the named envelopes were still queued and are now removed.
    #[serde(default)]
    pub acked: u64,
}

/// The prefix of the message a machine signs with its device key to publish its mailbox key:
/// `"sesync mailbox key v1" ‖ space ‖ machine ‖ kem_pub`, each part length-prefixed.
pub const KEY_SIGNING_LABEL: &[u8] = b"sesync mailbox key v1";

/// The message `kem_sig` signs, for a machine's mailbox key.
pub fn key_message(space: &str, machine: &str, kem_pub: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(KEY_SIGNING_LABEL.len() + space.len() + machine.len() + kem_pub.len() + 12);
    out.extend_from_slice(KEY_SIGNING_LABEL);
    for part in [space.as_bytes(), machine.as_bytes(), kem_pub] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}

/// The ML-KEM-768 encapsulation key's length, which every `kem_pub` must have.
pub const KEM_PUBLIC_LEN: usize = 1184;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_message_separates_its_parts() {
        // Moving bytes from the machine into the key must change the message.
        assert_ne!(key_message("ab", "c", b"d"), key_message("a", "bc", b"d"));
        assert_ne!(key_message("s", "m", b"ab"), key_message("s", "m", b"a"));
    }

    #[test]
    fn a_check_reply_tolerates_absent_members_and_omits_an_absent_hint() {
        let reply: CheckReply = serde_json::from_str(r#"{"mail":[{"seq":3,"client_id":"x","envelope":"AAEC"}]}"#).unwrap();
        assert_eq!(reply.mail[0].envelope, vec![0, 1, 2]);
        assert!(reply.expired.is_empty());
        assert_eq!(reply.next_check_ms, None);
        let text = serde_json::to_string(&reply).unwrap();
        assert!(!text.contains("next_check_ms"), "an absent hint is not sent: {text}");
    }

    #[test]
    fn a_put_request_carries_its_envelope_as_base64() {
        let req = PutRequest { space: "t".into(), machine: "m".into(), client_id: "c".into(), envelope: vec![9, 8] };
        let text = serde_json::to_string(&req).unwrap();
        assert!(text.contains("\"envelope\":\"CQg=\""), "{text}");
        assert_eq!(serde_json::from_str::<PutRequest>(&text).unwrap(), req);
    }
}
