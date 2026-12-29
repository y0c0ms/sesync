//! The session summary route: one sealed, signed record per machine describing the sessions it
//! offers. The service stores and returns the bytes; it cannot open them.

/// `POST /v1/machines/summary/put`: the machine's newest sealed summary.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PutRequest {
    pub space: String,
    pub machine: String,
    /// Monotone per machine; a version at or below the stored one is refused.
    pub version: u64,
    /// An `SR2` signed record sealed for the team's listed devices.
    #[serde(with = "crate::b64")]
    pub sealed: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PutReply {
    #[serde(default)]
    pub stored: bool,
    #[serde(default)]
    pub version: u64,
}

/// `POST /v1/machines/summary/get`: read a machine's summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GetRequest {
    pub space: String,
    pub machine: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GetReply {
    #[serde(default)]
    pub version: u64,
    #[serde(default, with = "crate::b64")]
    pub sealed: Vec<u8>,
}
