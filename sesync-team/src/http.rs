//! HTTP surface for the team service. Each route is a thin call into `Service`, so every rule
//! is the one the service tests check. JSON in, JSON out. Errors map to status codes and
//! never include plaintext or key material.
//!
//! Every route except `POST /enrol` requires `Authorization: Bearer <token>`. The token must
//! have been issued to the same machine named in the request, and it must not be expired.

use crate::registry::{MachineRegistration};
use crate::service::{Admission, Service, ServiceError, Store};
use serde::Deserialize;
use serde_json::{json, Value};
use sesync_protocol::error::{ErrorBody, ErrorCode};
use sesync_protocol::mailbox::{AckRequest, CheckRequest, DropRequest, PutRequest as MailPutRequest};
use sesync_protocol::registry::{
    AdminMachineRequest, ListRequest, ReachRequest, RegisterRequest, ReachSource,
};
use sesync_protocol::summary::{GetReply, GetRequest, PutReply, PutRequest};
use sesync_protocol::{ProtocolInfo, FEATURES, PROTOCOL_VERSION};

#[derive(Deserialize)]
pub struct EnrolBody { pub space: String, pub member: String, pub machine: String, pub code: String,
    /// The device entry (signing and box keys) hex-encoded. Required once the team has a trust
    /// root: the machine's later authority comes from this key being in the signed list.
    #[serde(default)]
    pub device: Option<String>,
    /// The device's Ed25519 signature over `membership::enrol_message`, hex-encoded. Required
    /// once the team has a trust root: it proves the caller holds the entry's private key.
    #[serde(default)]
    pub proof: Option<String> }

#[derive(Deserialize)]
pub struct LeaseBody { pub space: String, pub conversation: String, pub machine: String }

/// The status code and JSON body for a service error. The message names the rule, not the
/// content.
pub fn error_response(e: &ServiceError) -> (u16, Value) {
    match e {
        ServiceError::Unavailable => (503, json!({"error": "service unavailable, retry later"})),
        ServiceError::Conflict(m) => (409, json!({"error": m})),
        ServiceError::NoSpace(_) => (404, json!({"error": "no such space"})),
        ServiceError::NotMember(_) => (403, json!({"error": "not a member"})),
        ServiceError::Auth(m) => (401, json!({"error": auth_message(m)})),
        ServiceError::Lease(m) if m.contains("Held") => (409, json!({"error": "conversation is in use"})),
        ServiceError::Lease(m) if m.contains("Stale") => (409, json!({"error": "stale write refused"})),
        ServiceError::Lease(_) => (409, json!({"error": "no live lease for this write"})),
        ServiceError::Crypto(_) => (400, json!({"error": "record refused"})),
        ServiceError::Policy(m) => (400, json!({"error": "invalid backup policy", "detail": m})),
        ServiceError::Invalid(m) => (400, json!({"error": m})),
        ServiceError::Removed => (403, json!({"error": "this device was removed from the team"})),
        ServiceError::Limit(m) => (429, json!({"error": m})),
        ServiceError::BadKey(m) => (400, json!({"error": m})),
        ServiceError::BadReach(m) => (400, json!({"error": m})),
        ServiceError::NoSuchMachine(_) => (404, json!({"error": "no such machine"})),
        ServiceError::NoSummary(_) => (404, json!({"error": "no summary for this machine yet"})),
        ServiceError::StaleSummary { have, got } =>
            (409, json!({"error": format!("summary version {got} is not newer than the stored {have}")})),
        ServiceError::TooLarge(m) => (413, json!({"error": m})),
        ServiceError::BadEnvelope(m) => (400, json!({"error": m})),
        ServiceError::MailboxFull(m) => (429, json!({"error": m})),
        ServiceError::RateLimited(m) => (429, json!({"error": m})),
        ServiceError::NoMailbox(m) => (403, json!({"error": m})),
        ServiceError::Sr2Closed(m) => (426, json!({"error": m})),
    }
}

/// What a refused join or renewal tells the user. A locked or already-used code is named, so the
/// user waits instead of retrying a code that is right; every other refusal stays generic.
fn auth_message(m: &str) -> &'static str {
    match m {
        "Wrong" => "wrong code",
        "AlreadyUsed" => "this code was already used on this machine; wait for the next code",
        _ if m.starts_with("Locked") => "too many wrong codes: joining is locked for 15 minutes",
        _ if m.starts_with("enrolment window passed") =>
            "the 7-day renewal window has passed; join again with the authenticator code",
        _ => "authentication refused",
    }
}

/// Check the bearer token for a request from `machine` in `space`. Returns the member on
/// success, or a 401 response.
pub fn require_token<S: Store>(svc: &Service<S>, space: &str, auth_header: Option<&str>,
                               machine: &str, now: u64) -> Result<String, (u16, Value)>
{
    let token = auth_header
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or((401, json!({"error": "missing bearer token"})))?;
    svc.authenticate(space, token, machine, now).map_err(|e| error_response(&e))
}

/// List the conversation ids in a space, and the sequence each stored signed record carries. The
/// caller must hold a token for its machine and must be a member of the space. `conversations` is
/// every id, as it always was; `sequences` maps an id to its record's sequence and leaves out any
/// conversation whose stored bytes carry none. Clients use `sequences` only to skip a fetch.
pub fn list_sessions<S: Store>(svc: &Service<S>, auth: Option<&str>, space: &str, machine: &str,
                               now: u64) -> (u16, Value)
{
    let member = match require_token(svc, space, auth, machine, now) {
        Ok(m) => m,
        Err(r) => return r,
    };
    match svc.list_with_sequences(space, &member) {
        Ok((ids, sequences)) => (200, json!({"space": space, "conversations": ids, "sequences": sequences})),
        Err(e) => error_response(&e),
    }
}

/// Fetch the current admin-signed member list. Any current member may read it: it names the
/// devices allowed in the team, and the fetching client re-verifies the admin signature
/// against the key pinned at join, so the server cannot lie about membership.
pub fn fetch_trust_list<S: Store>(svc: &Service<S>, auth: Option<&str>, space: &str, machine: &str,
                                  now: u64) -> (u16, Value)
{
    if let Err(r) = require_token(svc, space, auth, machine, now) {
        return r;
    }
    match svc.trust_list(space) {
        Some(bytes) => {
            let version = crate::membership::SignedList::from_bytes(&bytes)
                .map(|l| l.list.version)
                .unwrap_or(0);
            (200, json!({"space": space, "version": version, "signed_list": hex(&bytes)}))
        }
        None => (404, json!({"error": "no trust root for this space"})),
    }
}

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }

/// Health: 200 when the store answers, 503 when it does not. No auth, no data: it only says
/// whether the service can do its job, so a monitor can catch a wedge.
pub fn health<S: Store>(svc: &Service<S>) -> (u16, Value) {
    if svc.healthy() {
        (200, json!({"status": "ok"}))
    } else {
        (503, json!({"status": "database unreachable"}))
    }
}

/// Renew a member token. The old token is sent in the Authorization header; the new one is
/// returned. Refused once the 7-day enrolment window has passed.
pub fn renew<S: Store>(svc: &mut Service<S>, auth: Option<&str>, space: &str, machine: &str, now: u64) -> (u16, Value) {
    let token = match auth.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(t) => t,
        None => return (401, json!({"error": "missing bearer token"})),
    };
    match svc.renew(space, token, machine, now) {
        Ok(new) => (200, json!({"token": new, "expires_in": crate::service::TOKEN_LIFETIME_SECS})),
        Err(e) => error_response(&e),
    }
}

/// Enrol a machine. Confirms the authenticator code, then answers by what the code led to (see
/// `Service::enrol`): 200 with a token and the trust root (admin key and signed member list) for
/// a listed key, so the device pins the admin key and never accepts lists the admin did not sign;
/// 202 with status "pending", a token, the admin key and the device's fingerprint, and no list,
/// for a new key; 200 with a token alone for a team without a trust root.
pub fn enrol<S: Store>(svc: &mut Service<S>, body: &EnrolBody, now: u64) -> (u16, Value) {
    let device = match body.device.as_deref() {
        Some(d) => match from_hex(d) {
            Some(bytes) => Some(bytes),
            None => return (400, json!({"error": "the device entry is not hex"})),
        },
        None => None,
    };
    // Checked before the code, so a forged join neither spends the code nor counts as a wrong
    // attempt against the machine.
    if svc.admin_key(&body.space).is_some() {
        let Some(entry) = device.as_deref() else {
            return (400, json!({"error": "this team needs the device key; upgrade the client"}));
        };
        let Some(proof) = body.proof.as_deref().and_then(from_hex) else {
            return (400, json!({"error": "this team needs proof of the device key; upgrade the client"}));
        };
        let msg = crate::membership::enrol_message(&body.space, &body.member, &body.machine, &body.code, entry);
        if entry.len() < 32 || !crate::membership::Device::verify(&entry[..32], &msg, &proof) {
            return (403, json!({"error": "the device could not prove it holds its key"}));
        }
    }
    let admission = match svc.enrol(&body.space, &body.member, &body.machine, &body.code, device.as_deref(), now) {
        Ok(a) => a,
        Err(e) => return error_response(&e),
    };
    let expires_in = crate::service::TOKEN_LIFETIME_SECS;
    let admin_public = svc.admin_key(&body.space).map(|k| hex(&k));
    match admission {
        Admission::Legacy(token) => (200, json!({"token": token, "expires_in": expires_in})),
        Admission::Listed(token) => {
            let mut reply = json!({"status": "listed", "token": token, "expires_in": expires_in});
            if let (Some(list), Some(admin)) = (svc.trust_list(&body.space), admin_public) {
                let version = crate::membership::SignedList::from_bytes(&list)
                    .map(|l| l.list.version).unwrap_or(0);
                reply["admin_public"] = json!(admin);
                reply["signed_list"] = json!(hex(&list));
                reply["list_version"] = json!(version);
            }
            (200, reply)
        }
        Admission::Pending { token, fingerprint } => (202, json!({
            "status": "pending", "token": token, "expires_in": expires_in,
            "admin_public": admin_public, "fingerprint": fingerprint,
        })),
    }
}

/// The admin's roster: the current signed list and its version, the member and machine bound to
/// each listed key, and the open join requests with their entries. Every entry carries its
/// fingerprint; the admin's client recomputes it from the entry rather than trusting this one.
pub fn roster<S: Store>(svc: &mut Service<S>, space: &str, now: u64) -> (u16, Value) {
    let r = match svc.roster(space, now) {
        Ok(r) => r,
        Err(e) => return error_response(&e),
    };
    let listed: Vec<Value> = r.listed.iter().map(|d| json!({
        "member": d.member, "machine": d.machine,
        "fingerprint": crate::membership::fingerprint(&d.entry), "entry": hex(&d.entry),
    })).collect();
    let pending: Vec<Value> = r.pending.iter().map(|p| json!({
        "member": p.member, "machine": p.machine,
        "fingerprint": crate::membership::fingerprint(&p.entry), "entry": hex(&p.entry),
        "requested_at": p.requested_at, "age_secs": now.saturating_sub(p.requested_at),
    })).collect();
    let kem_pending: Vec<Value> = r.kem_pending.iter().map(|k| json!({
        "member": k.member, "machine": k.machine, "entry": hex(&k.entry),
        "kem_pub": hex(&k.kem_pub), "kem_sig": hex(&k.kem_sig),
    })).collect();
    (200, json!({"space": space, "version": r.version, "signed_list": hex(&r.signed_list),
                 "listed": listed, "pending": pending, "kem_pending": kem_pending}))
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Acquire a conversation lease. The caller must hold a token for its machine.
pub fn acquire<S: Store>(svc: &mut Service<S>, auth: Option<&str>, body: &LeaseBody, now: u64) -> (u16, Value) {
    if let Err(r) = require_token(svc, &body.space, auth, &body.machine, now) {
        return r;
    }
    match svc.acquire(&body.space, &body.conversation, &body.machine, now) {
        Ok(lease) => (200, json!({"version": lease.version})),
        Err(e) => error_response(&e),
    }
}

/// Release a conversation lease. The caller must hold a token for its machine.
pub fn release<S: Store>(svc: &mut Service<S>, auth: Option<&str>, body: &LeaseBody, now: u64) -> (u16, Value) {
    if let Err(r) = require_token(svc, &body.space, auth, &body.machine, now) {
        return r;
    }
    match svc.release(&body.space, &body.conversation, &body.machine) {
        Ok(()) => (200, json!({"released": true})),
        Err(e) => error_response(&e),
    }
}

/// Store a session under the caller's live lease. The caller must hold a token for its machine. Legacy teams only: a
/// team with a trust root takes sealed records alone, so no session reaches this server in the clear, and none replaces
/// a sealed record its readers can verify.
pub fn write_record<S: Store>(svc: &mut Service<S>, auth: Option<&str>, space: &str, conv: &str,
                              machine: &str, version: u64, plain: Vec<u8>, now: u64) -> (u16, Value)
{
    if let Err(r) = require_token(svc, space, auth, machine, now) {
        return r;
    }
    if svc.admin_key(space).is_some() {
        return (400, json!({"error": "this team takes sealed records only; upgrade the client"}));
    }
    match svc.put_record(space, conv, machine, version, plain, now) {
        Ok(()) => (200, json!({"stored": true})),
        Err(e) => error_response(&e),
    }
}

/// Read a session. Returns the plaintext on success, or (status, error body).
pub fn read_record<S: Store>(svc: &Service<S>, auth: Option<&str>, space: &str, conv: &str,
                             machine: &str, now: u64) -> (u16, Result<Vec<u8>, Value>)
{
    let member = match require_token(svc, space, auth, machine, now) {
        Ok(m) => m,
        Err((status, body)) => return (status, Err(body)),
    };
    match svc.get_record(space, conv, &member) {
        Ok(plain) => (200, Ok(plain)),
        Err(e) => {
            let (status, body) = error_response(&e);
            (status, Err(body))
        }
    }
}

// --- the machine protocol, v1 ---------------------------------------------------------------
// Every refusal carries a stable `code` beside the prose (§4.7 of the design). The unversioned
// routes above keep their older `{"error": …}` shape.

/// A `/v1` refusal body: prose and the code a client branches on. Public so the router can refuse a
/// request the service layer never sees (an admin token, a body that does not parse).
pub fn refusal(code: ErrorCode, status: u16, message: impl Into<String>) -> (u16, Value) {
    let body = ErrorBody { error: message.into(), code: Some(code) };
    (status, serde_json::to_value(body).unwrap_or_else(|_| json!({"error": "refused"})))
}

/// The status and body for a service refusal on a `/v1` route.
pub fn v1_error(e: &ServiceError) -> (u16, Value) {
    match e {
        ServiceError::Unavailable => refusal(ErrorCode::StoreUnavailable, 503, "service unavailable, retry later"),
        ServiceError::NoSpace(_) => refusal(ErrorCode::NoSuchSpace, 404, "no such space"),
        ServiceError::NotMember(m) => refusal(ErrorCode::NotMember, 403, format!("'{m}' is not a listed device")),
        ServiceError::Auth(_) => refusal(ErrorCode::Unauthenticated, 401, "authentication refused"),
        ServiceError::BadKey(m) => refusal(ErrorCode::BadKey, 400, m.clone()),
        ServiceError::BadReach(m) => refusal(ErrorCode::BadReach, 400, m.clone()),
        ServiceError::NoSuchMachine(m) => refusal(ErrorCode::NoSuchMachine, 404, format!("no machine '{m}' in this space")),
        ServiceError::NoSummary(m) => refusal(ErrorCode::NoSummary, 404, format!("machine '{m}' has pushed no summary yet")),
        ServiceError::StaleSummary { have, got } => refusal(ErrorCode::StaleSummary, 409,
            format!("summary version {got} is not newer than the stored {have}")),
        ServiceError::TooLarge(m) => refusal(ErrorCode::BodyTooLarge, 413, m.clone()),
        ServiceError::BadEnvelope(m) => refusal(ErrorCode::BadEnvelope, 400, m.clone()),
        ServiceError::MailboxFull(m) => refusal(ErrorCode::MailboxFull, 429, m.clone()),
        ServiceError::RateLimited(m) => refusal(ErrorCode::RateLimited, 429, m.clone()),
        ServiceError::NoMailbox(m) => refusal(ErrorCode::NotAMachine, 403, m.clone()),
        ServiceError::Removed => refusal(ErrorCode::NotMember, 403, "this device was removed from the team"),
        other => {
            let (status, body) = error_response(other);
            let message = body.get("error").and_then(Value::as_str).unwrap_or("request refused").to_string();
            refusal(ErrorCode::InvalidRequest, status, message)
        }
    }
}

/// `X-Sesync-Protocol` names the protocol version a client speaks. Absent is accepted as the path's
/// version; a different major is refused rather than half-served.
pub fn check_protocol(header: Option<&str>) -> Result<(), (u16, Value)> {
    match header {
        None => Ok(()),
        Some(text) => match text.trim().parse::<u16>() {
            Ok(v) if v == PROTOCOL_VERSION => Ok(()),
            _ => Err(refusal(ErrorCode::UnsupportedProtocol, 400,
                format!("this service speaks protocol {PROTOCOL_VERSION} under /v1"))),
        },
    }
}

/// `GET /v1/protocol`, answered without authentication.
pub fn protocol_info(server_version: &str) -> (u16, Value) {
    let info = ProtocolInfo {
        protocol: PROTOCOL_VERSION,
        min: PROTOCOL_VERSION,
        features: FEATURES.iter().map(|f| f.to_string()).collect(),
        server_version: server_version.to_string(),
    };
    (200, serde_json::to_value(info).unwrap_or_else(|_| json!({"protocol": PROTOCOL_VERSION})))
}

/// A bearer token bound to `machine` (`401` when the token is absent or not this machine's).
fn machine_token<S: Store>(svc: &Service<S>, space: &str, auth: Option<&str>, machine: &str, now: u64)
    -> Result<String, (u16, Value)>
{
    let Some(token) = auth.and_then(|h| h.strip_prefix("Bearer ")) else {
        return Err(refusal(ErrorCode::Unauthenticated, 401, "missing bearer token"));
    };
    svc.authenticate(space, token, machine, now).map_err(|e| match e {
        ServiceError::NotMember(m) => refusal(ErrorCode::NotAMachine, 403, format!("'{m}' is not a listed device")),
        other => v1_error(&other),
    })
}

/// A bearer token for any member machine of the space (the viewer's route).
#[allow(dead_code)]
fn member_token<S: Store>(svc: &Service<S>, space: &str, auth: Option<&str>, machine: &str, now: u64)
    -> Result<String, (u16, Value)>
{
    let Some(token) = auth.and_then(|h| h.strip_prefix("Bearer ")) else {
        return Err(refusal(ErrorCode::Unauthenticated, 401, "missing bearer token"));
    };
    svc.authenticate(space, token, machine, now).map_err(|e| v1_error(&e))
}

/// `POST /v1/machines/register`.
pub fn register_machine<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: RegisterRequest, now: u64)
    -> (u16, Value)
{
    if let Err(r) = machine_token(svc, &req.space, auth, &req.machine, now) {
        return r;
    }
    let registration = MachineRegistration {
        space: req.space,
        machine: req.machine,
        name: req.name,
        reach: req.reach,
        reach_source: req.reach_source,
        platform: req.platform,
        capabilities: req.capabilities,
        direct_endpoint: req.direct_endpoint,
        box_pub: req.box_pub,
        kem_pub: req.kem_pub,
        kem_sig: req.kem_sig,
        inbound_at: req.inbound_at,
    };
    match svc.register_machine(registration, now) {
        Ok((row, created)) => (200, json!({"machine": row.to_wire(), "created": created})),
        Err(ServiceError::NotMember(m)) =>
            refusal(ErrorCode::NotAMachine, 403, format!("'{m}' has no device entry in this team")),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/list`.
pub fn list_machines<S: Store>(svc: &Service<S>, auth: Option<&str>, req: ListRequest, now: u64) -> (u16, Value) {
    // The requesting machine's id is not part of the body of a list, so the token is authenticated
    // against itself: any member device of the space may read the registry.
    let Some(token) = auth.and_then(|h| h.strip_prefix("Bearer ")) else {
        return refusal(ErrorCode::Unauthenticated, 401, "missing bearer token");
    };
    let member = match svc.authenticate_any(req.space.as_str(), token, now) {
        Ok((member, _)) => member,
        Err(e) => return v1_error(&e),
    };
    match svc.machines(&req.space, &member) {
        Ok(rows) => (200, json!({"machines": rows.iter().map(|r| r.to_wire()).collect::<Vec<_>>() })),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/reach`.
pub fn set_reach<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: ReachRequest, now: u64) -> (u16, Value) {
    if let Err(r) = machine_token(svc, &req.space, auth, &req.machine, now) {
        return r;
    }
    let source = req.reach_source;
    match svc.set_reach(&req.space, &req.machine, req.reach, &req.direct_endpoint, source, now) {
        Ok(row) => (200, json!({"machine": row.to_wire()})),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/summary/put`.
pub fn put_summary<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: PutRequest, now: u64) -> (u16, Value) {
    if let Err(r) = machine_token(svc, &req.space, auth, &req.machine, now) {
        return r;
    }
    match svc.put_summary(&req.space, &req.machine, req.version, &req.sealed, now) {
        Ok(version) => (200, serde_json::to_value(PutReply { stored: true, version })
            .unwrap_or_else(|_| json!({"stored": true, "version": version}))),
        Err(ServiceError::NotMember(m)) =>
            refusal(ErrorCode::NotAMachine, 403, format!("'{m}' has not registered in this team")),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/summary/get`.
pub fn get_summary<S: Store>(svc: &Service<S>, auth: Option<&str>, req: GetRequest, now: u64) -> (u16, Value) {
    // The viewer's token names its own machine; the route reads another machine's summary, so the
    // token is authenticated against itself and the space is the authorisation.
    let Some(token) = auth.and_then(|h| h.strip_prefix("Bearer ")) else {
        return refusal(ErrorCode::Unauthenticated, 401, "missing bearer token");
    };
    let member = match svc.authenticate_any(&req.space, token, now) {
        Ok((member, _)) => member,
        Err(e) => return v1_error(&e),
    };
    match svc.summary(&req.space, &req.machine, &member) {
        Ok((version, sealed)) => (200, serde_json::to_value(GetReply { version, sealed })
            .unwrap_or_else(|_| json!({"version": version}))),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/admin/machines`. The admin token is checked by the route; Phase 1 implements `reach`.
pub fn admin_machine<S: Store>(svc: &mut Service<S>, req: AdminMachineRequest, now: u64) -> (u16, Value) {
    match req.action {
        sesync_protocol::registry::MachineAction::Reach => {
            let Some(reach) = req.reach else {
                return refusal(ErrorCode::InvalidRequest, 400, "action 'reach' needs a reach value");
            };
            match svc.set_reach(&req.space, &req.machine, reach, &req.direct_endpoint, ReachSource::Operator, now) {
                Ok(row) => (200, json!({"machine": row.to_wire()})),
                Err(e) => v1_error(&e),
            }
        }
        sesync_protocol::registry::MachineAction::Revoke =>
            refusal(ErrorCode::FeatureDisabled, 501, "revoking a machine is not part of this release"),
    }
}

/// The bearer token of a viewer or machine route that is not bound to one named machine.
fn any_token(auth: Option<&str>) -> Result<&str, (u16, Value)> {
    auth.and_then(|h| h.strip_prefix("Bearer "))
        .ok_or_else(|| refusal(ErrorCode::Unauthenticated, 401, "missing bearer token"))
}

/// `POST /v1/mail/put`: any listed machine queues one sealed envelope for another machine of its team.
pub fn put_mail<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: MailPutRequest, now: u64) -> (u16, Value) {
    let token = match any_token(auth) { Ok(t) => t, Err(r) => return r };
    let (_, sender) = match svc.authenticate_any(&req.space, token, now) {
        Ok(who) => who,
        Err(e) => return v1_error(&e),
    };
    match svc.queue_mail(&req.space, &sender, &req.machine, &req.client_id, &req.envelope, now) {
        Ok((seq, duplicate)) => (200, json!({"seq": seq, "duplicate": duplicate})),
        Err(ServiceError::NotMember(m)) =>
            refusal(ErrorCode::NotAMachine, 403, format!("'{m}' has no registry row in this team")),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/mail/drop`: the sending machine cancels an envelope it queued and the target has not received.
pub fn drop_mail<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: DropRequest, now: u64) -> (u16, Value) {
    let token = match any_token(auth) { Ok(t) => t, Err(r) => return r };
    let (_, sender) = match svc.authenticate_any(&req.space, token, now) {
        Ok(who) => who,
        Err(e) => return v1_error(&e),
    };
    match svc.drop_mail(&req.space, &sender, &req.machine, &req.client_id) {
        Ok(dropped) => (200, json!({"dropped": dropped})),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/check`: the machine's heartbeat, its acknowledgements and its next envelopes.
pub fn check<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: CheckRequest, now: u64) -> (u16, Value) {
    if let Err(r) = machine_token(svc, &req.space, auth, &req.machine, now) {
        return r;
    }
    match svc.check(&req.space, &req.machine, req.inbound_at, &req.ack, now) {
        Ok(reply) => (200, serde_json::to_value(reply).unwrap_or_else(|_| json!({"mail": []}))),
        Err(e) => v1_error(&e),
    }
}

/// `POST /v1/machines/ack`: the machine acknowledges envelopes outside a check.
pub fn ack<S: Store>(svc: &mut Service<S>, auth: Option<&str>, req: AckRequest, now: u64) -> (u16, Value) {
    if let Err(r) = machine_token(svc, &req.space, auth, &req.machine, now) {
        return r;
    }
    match svc.ack_mail(&req.space, &req.machine, &req.seqs) {
        Ok(acked) => (200, json!({"acked": acked})),
        Err(e) => v1_error(&e),
    }
}
