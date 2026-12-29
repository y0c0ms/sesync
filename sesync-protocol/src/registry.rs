//! The machine registry: what a machine is, how a viewer reaches it, and what the service returns.
//!
//! A machine row is metadata only. Session content never appears here; the summary it pushes is a
//! sealed record the service cannot open (`summary`).

/// How a viewer reaches a machine. The one field that selects a transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reach {
    /// A viewer dials the machine's bridge directly.
    TwoWay,
    /// The machine cannot accept inbound connections; it registers and pushes a summary instead.
    OutboundOnly,
}

/// A machine is outbound-only until an inbound connection or the operator says otherwise; the same
/// default a machine with no configuration has.
impl Default for Reach {
    fn default() -> Reach { Reach::OutboundOnly }
}

impl Reach {
    pub fn as_str(self) -> &'static str {
        match self {
            Reach::TwoWay => "two-way",
            Reach::OutboundOnly => "outbound-only",
        }
    }

    pub fn parse(text: &str) -> Option<Reach> {
        match text {
            "two-way" => Some(Reach::TwoWay),
            "outbound-only" => Some(Reach::OutboundOnly),
            _ => None,
        }
    }
}

impl std::fmt::Display for Reach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a row's `reach` came from. `operator` is sticky: the machine's own reports no longer move it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReachSource {
    /// The machine's configured value, or the outbound-only default.
    #[default]
    Default,
    /// The bridge accepted its first non-loopback inbound connection.
    Inbound,
    /// The operator set it (`sesync bridge reach`, or the admin route).
    Operator,
}

impl ReachSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ReachSource::Default => "default",
            ReachSource::Inbound => "inbound",
            ReachSource::Operator => "operator",
        }
    }

    pub fn parse(text: &str) -> Option<ReachSource> {
        match text {
            "default" => Some(ReachSource::Default),
            "inbound" => Some(ReachSource::Inbound),
            "operator" => Some(ReachSource::Operator),
            _ => None,
        }
    }
}

/// A value this build does not know reads as absent, so one row a newer service sends does not fail the whole list.
fn known_reach<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Reach>, D::Error> {
    let text: Option<String> = serde::Deserialize::deserialize(d)?;
    Ok(text.as_deref().and_then(Reach::parse))
}

fn known_reach_source<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ReachSource>, D::Error> {
    let text: Option<String> = serde::Deserialize::deserialize(d)?;
    Ok(text.as_deref().and_then(ReachSource::parse))
}

/// One machine, as every route returns it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineRow {
    #[serde(default)]
    pub space: String,
    #[serde(default)]
    pub machine: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "known_reach")]
    pub reach: Option<Reach>,
    #[serde(default, deserialize_with = "known_reach_source")]
    pub reach_source: Option<ReachSource>,
    #[serde(default)]
    pub platform: String,
    /// Feature names such as `sesync.bridge.v1`; display only.
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub direct_endpoint: String,
    /// The device's X25519 public key (bytes 32..64 of its device entry).
    #[serde(default, with = "crate::b64")]
    pub box_pub: Vec<u8>,
    /// The mailbox key: an ML-KEM-768 encapsulation key a viewer seals a prompt to. Feature `mailbox`.
    #[serde(default, with = "crate::b64", skip_serializing_if = "Vec::is_empty")]
    pub kem_pub: Vec<u8>,
    /// The device key's signature over the mailbox key (`mailbox::key_message`). Feature `mailbox`.
    #[serde(default, with = "crate::b64", skip_serializing_if = "Vec::is_empty")]
    pub kem_sig: Vec<u8>,
    /// The first accepted non-loopback inbound connection, or 0.
    #[serde(default)]
    pub inbound_at: u64,
    /// The last register or summary put.
    #[serde(default)]
    pub last_seen: u64,
    /// Bumped on every register and reach write.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub updated: u64,
}

/// `POST /v1/machines/register`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegisterRequest {
    pub space: String,
    pub machine: String,
    #[serde(default)]
    pub name: String,
    pub reach: Reach,
    #[serde(default)]
    pub reach_source: ReachSource,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub direct_endpoint: String,
    #[serde(default, with = "crate::b64")]
    pub box_pub: Vec<u8>,
    #[serde(default, with = "crate::b64", skip_serializing_if = "Vec::is_empty")]
    pub kem_pub: Vec<u8>,
    #[serde(default, with = "crate::b64", skip_serializing_if = "Vec::is_empty")]
    pub kem_sig: Vec<u8>,
    #[serde(default)]
    pub inbound_at: u64,
}

/// The reply to register: the stored row, and whether this call created it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegisterReply {
    pub machine: MachineRow,
    #[serde(default)]
    pub created: bool,
}

/// `POST /v1/machines/list`: every machine of a space.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ListRequest {
    pub space: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ListReply {
    #[serde(default)]
    pub machines: Vec<MachineRow>,
}

/// `POST /v1/machines/reach`: a machine reports its own reach, or the operator overrides it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReachRequest {
    pub space: String,
    pub machine: String,
    pub reach: Reach,
    #[serde(default)]
    pub direct_endpoint: String,
    #[serde(default)]
    pub reach_source: ReachSource,
}

/// The single machine a route returns.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MachineReply {
    pub machine: MachineRow,
}

/// What the admin route may do to a machine. Phase 1 implements `reach` only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MachineAction {
    Reach,
    Revoke,
}

/// `POST /v1/admin/machines`: the operator's override.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdminMachineRequest {
    pub space: String,
    pub machine: String,
    pub action: MachineAction,
    #[serde(default)]
    pub reach: Option<Reach>,
    #[serde(default)]
    pub direct_endpoint: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reach_round_trips_as_wire_strings() {
        for (reach, text) in [(Reach::TwoWay, "\"two-way\""), (Reach::OutboundOnly, "\"outbound-only\"")] {
            assert_eq!(serde_json::to_string(&reach).unwrap(), text);
            assert_eq!(serde_json::from_str::<Reach>(text).unwrap(), reach);
        }
        let unknown = serde_json::from_str::<Reach>("\"sometimes\"");
        assert!(unknown.is_err(), "an unknown reach is a decode error, never a default");
        assert_eq!(ReachSource::parse("operator"), Some(ReachSource::Operator));
        assert_eq!(ReachSource::parse("someday"), None);
    }

    #[test]
    fn row_tolerates_unknown_and_missing_members() {
        // A future member is unknown to this build; an absent optional one is absent from the JSON.
        let json = r#"{"space":"team-a","machine":"laptop-b","name":"Laptop B","reach":"outbound-only",
                       "reach_source":"operator","box_pub":"AAAA","future_member":true}"#;
        let row: MachineRow = serde_json::from_str(json).expect("unknown and absent members decode");
        assert_eq!(row.box_pub, vec![0, 0, 0]);
        assert_eq!(row.reach, Some(Reach::OutboundOnly));
        assert_eq!(row.reach_source, Some(ReachSource::Operator));
        assert_eq!(row.capabilities, Vec::<String>::new());
        assert_eq!(row.revision, 0);
    }

    #[test]
    fn a_register_request_reads_the_box_key_from_base64() {
        let json = r#"{"space":"s","machine":"m","reach":"two-way","direct_endpoint":"ws://m:1",
                       "box_pub":"AQIDBA=="}"#;
        let req: RegisterRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.box_pub, vec![1, 2, 3, 4]);
        assert_eq!(req.reach, Reach::TwoWay);
        assert_eq!(req.reach_source, ReachSource::Default);
    }

    #[test]
    fn a_row_with_a_newer_reach_still_reads() {
        let json = r#"[{"machine":"a","reach":"sometimes","reach_source":"someday"},{"machine":"b","reach":"two-way"}]"#;
        let rows: Vec<MachineRow> = serde_json::from_str(json).unwrap();
        assert_eq!((rows[0].reach, rows[0].reach_source), (None, None));
        assert_eq!(rows[1].reach, Some(Reach::TwoWay));
    }
}
