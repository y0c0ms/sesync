//! The error member every `/v1` refusal carries: a human sentence and a stable code.
//!
//! A client branches on `code`; `error` is prose that may change between releases. The existing
//! unversioned routes keep their `{"error": …}` shape without a code.

/// The stable refusal codes of the v1 routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedProtocol,
    BadReach,
    BadKey,
    Unauthenticated,
    NotMember,
    NotAMachine,
    NoSuchSpace,
    NoSuchMachine,
    NoSummary,
    StaleSummary,
    BodyTooLarge,
    FeatureDisabled,
    StoreUnavailable,
    BadEnvelope,
    MailboxFull,
    RateLimited,
    /// A code a newer service sends: the refusal still reads.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidRequest => "invalid_request",
            ErrorCode::UnsupportedProtocol => "unsupported_protocol",
            ErrorCode::BadReach => "bad_reach",
            ErrorCode::BadKey => "bad_key",
            ErrorCode::Unauthenticated => "unauthenticated",
            ErrorCode::NotMember => "not_member",
            ErrorCode::NotAMachine => "not_a_machine",
            ErrorCode::NoSuchSpace => "no_such_space",
            ErrorCode::NoSuchMachine => "no_such_machine",
            ErrorCode::NoSummary => "no_summary",
            ErrorCode::StaleSummary => "stale_summary",
            ErrorCode::BodyTooLarge => "body_too_large",
            ErrorCode::FeatureDisabled => "feature_disabled",
            ErrorCode::StoreUnavailable => "store_unavailable",
            ErrorCode::BadEnvelope => "bad_envelope",
            ErrorCode::MailboxFull => "mailbox_full",
            ErrorCode::RateLimited => "rate_limited",
            ErrorCode::Unknown => "unknown",
        }
    }
}

/// The body of a refused `/v1` request. `code` is absent only in the older shape.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ErrorBody {
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub code: Option<ErrorCode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailbox_codes_are_their_wire_names() {
        assert_eq!(ErrorCode::MailboxFull.as_str(), "mailbox_full");
        assert_eq!(ErrorCode::RateLimited.as_str(), "rate_limited");
        assert_eq!(ErrorCode::BadEnvelope.as_str(), "bad_envelope");
    }

    #[test]
    fn error_body_decodes_with_and_without_code() {
        let old: ErrorBody = serde_json::from_str(r#"{"error":"no such space"}"#).unwrap();
        assert_eq!(old.code, None);
        let new: ErrorBody = serde_json::from_str(r#"{"error":"stale","code":"stale_summary"}"#).unwrap();
        assert_eq!(new.code, Some(ErrorCode::StaleSummary));
        assert_eq!(ErrorCode::StaleSummary.as_str(), "stale_summary");
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains("\"code\":\"stale_summary\""), "{text}");
    }

    #[test]
    fn a_code_from_a_newer_service_keeps_the_message() {
        let body: ErrorBody = serde_json::from_str(r#"{"error":"x","code":"new_code"}"#).unwrap();
        assert_eq!(body.error, "x");
    }
}
