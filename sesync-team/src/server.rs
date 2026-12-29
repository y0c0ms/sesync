//! The HTTP server, generic over the store so tests run the real routes in-process.
//!
//! Every route except `/enrol` and `/healthz` needs `Authorization: Bearer <token>`, bound to
//! the requesting machine. Database work runs on a blocking thread, so the synchronous Postgres
//! client never runs inside the async runtime.

use crate::http::{self, EnrolBody, LeaseBody};
use crate::service::{Service, Store};
use axum::{body::{Body, Bytes}, extract::{DefaultBodyLimit, State}, http::{HeaderMap, StatusCode},
           response::{IntoResponse, Response}, routing::{get, post}, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sesync_protocol::error::ErrorCode;
use sesync_protocol::mailbox::{AckRequest, CheckRequest, DropRequest, PutRequest as MailPutRequest};
use sesync_protocol::registry::{AdminMachineRequest, ListRequest, ReachRequest, RegisterRequest};
use sesync_protocol::summary::{GetRequest, PutRequest};
use sesync_protocol::PROTOCOL_HEADER;
use std::sync::{Arc, Mutex};

/// Largest JSON control message (enrol, lease, list). These are a few hundred bytes.
pub const MAX_CONTROL_BODY: usize = 16 * 1024;

/// Largest body that carries a member list (`/admin/list`, `/admin/team`). A device entry with its ML-KEM-768 key is
/// 1248 bytes and travels as hex, so this is a team of about 400 devices. Both routes check the admin token first.
pub const MAX_LIST_BODY: usize = 1024 * 1024;

/// Largest session upload. A long coding session can be several megabytes; this bounds the
/// memory one request can take while still fitting real sessions.
pub const MAX_SESSION_BODY: usize = 64 * 1024 * 1024;

/// Largest `/v1/machines/summary/{put,get}` body: a 1 MiB sealed summary travels as base64.
pub const MAX_SUMMARY_ROUTE_BODY: usize = 2 * 1024 * 1024;
/// `/v1/mail/put`: one envelope of at most 64 KiB, as base64 with its JSON around it.
pub const MAX_MAIL_ROUTE_BODY: usize = 128 * 1024;
/// `/v1/machines/check` and `/v1/machines/ack`: a request is a short list of sequence numbers.
pub const MAX_CHECK_ROUTE_BODY: usize = 8 * 1024;

/// How long `/healthz` waits for the service before it answers "busy".
const HEALTH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The clock. Production passes the system time; tests pass a fixed or stepped time.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct AppState<S: Store + Send + 'static> {
    pub service: Mutex<Service<S>>,
    pub clock: Clock,
    pub metrics: crate::metrics::Metrics,
    /// The admin token, read from a file on the operator's machine. None disables the admin
    /// routes entirely. Member tokens are never accepted here.
    pub admin_token: Option<String>,
}

/// Compare two secrets without stopping at the first difference, so the time taken does not
/// reveal how much of the token matched. A length mismatch is refused immediately, which is
/// safe: the length of the admin token is not secret.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// True when the request carries the admin token as `Authorization: Bearer <admin token>`.
fn is_admin<S: Store + Send + 'static>(state: &AppState<S>, auth: Option<&str>) -> bool {
    match (&state.admin_token, auth.and_then(|a| a.strip_prefix("Bearer "))) {
        (Some(expected), Some(given)) => constant_time_eq(expected.as_bytes(), given.as_bytes()),
        _ => false,
    }
}

#[derive(Deserialize)]
struct RenewBody { space: String, machine: String }

/// Renew this machine's member token silently, while its enrolment is within the 7-day window.
async fn renew_token<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: RenewBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::renew(svc, auth.as_deref(), &body.space, &body.machine, now)).await;
    counted(&s, "renew", r)
}

#[derive(Deserialize)]
struct CreateBody {
    space: String,
    members: Vec<String>,
    /// Optional: the admin's Ed25519 public key (hex). When given, it is pinned and the signed
    /// member list in `devices` (hex entries) is stored as the trust root.
    #[serde(default)]
    admin_public: Option<String>,
    #[serde(default)]
    devices: Vec<String>,
    /// The admin-signed member list (hex of SignedList::to_bytes). Required with an admin key.
    #[serde(default)]
    signed_list: Option<String>,
}

use crate::membership::unhex as from_hex;

#[derive(Deserialize)]
struct InviteBody { space: String, member: String }

/// Create a team. Admin only. Returns the authenticator secret as an otpauth URI, once; the
/// server does not keep it anywhere it can be read back.
async fn admin_create<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: CreateBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, _| {
        // Check the whole trust root before anything is created: a refused request must leave
        // nothing behind, or the name would be taken by a team nobody holds the secret of.
        let root = match &body.admin_public {
            None => None,
            Some(admin_hex) => {
                let Some(admin) = from_hex(admin_hex) else {
                    return (400, json!({"error": "admin key is not hex"}));
                };
                // The first list is version 1 and is signed by the admin key; it is stored as
                // the trust root. The admin signs it on the admin machine, so the server holds
                // a list it cannot forge.
                let entries: Option<Vec<Vec<u8>>> = body.devices.iter().map(|h| from_hex(h)).collect();
                let Some(entries) = entries else {
                    return (400, json!({"error": "device entry is not hex"}));
                };
                let list = crate::membership::MemberList::new(1, entries).for_space(&body.space);
                let signed_bytes = match body.signed_list.as_deref().and_then(from_hex) {
                    Some(b) => b,
                    None => return (400, json!({"error": "signed list is required with an admin key"})),
                };
                let signed = match crate::membership::SignedList::from_bytes(&signed_bytes) {
                    Ok(s) => s,
                    Err(_) => return (400, json!({"error": "signed list is malformed"})),
                };
                if let Err(e) = crate::service::check_list_space(&signed.list, &body.space) {
                    return crate::http::error_response(&e);
                }
                if signed.list != list {
                    return (400, json!({"error": "signed list does not match the devices"}));
                }
                let mut v = crate::membership::Verifier::new(admin.clone());
                if v.accept(&signed).is_err() {
                    return (400, json!({"error": "signed list is not signed by the admin key"}));
                }
                Some((admin, signed_bytes))
            }
        };
        let members: Vec<&str> = body.members.iter().map(String::as_str).collect();
        if let Err(e) = svc.create_space(&body.space, &members) {
            return crate::http::error_response(&e);
        }
        if let Some((admin, signed_bytes)) = root {
            // `run` keeps the team, its admin key and its list together, or none of them.
            if let Err(e) = svc.pin_admin_key(&body.space, &admin)
                .and_then(|()| svc.store_trust_list(&body.space, &signed_bytes))
            {
                return crate::http::error_response(&e);
            }
        }
        let secret = svc.space_secret(&body.space).unwrap_or_default();
        let uri = crate::totp::otpauth_uri(&secret, &body.space);
        (200, json!({"space": body.space, "otpauth_uri": uri}))
    }).await;
    counted(&s, "admin", r)
}

/// Invite a member to an existing team. Admin only.
async fn admin_invite<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: InviteBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, _| match svc.invite(&body.space, &body.member) {
        Ok(()) => (200, json!({"invited": body.member})),
        Err(e) => crate::http::error_response(&e),
    }).await;
    counted(&s, "admin", r)
}

pub type Shared<S> = Arc<AppState<S>>;

pub fn system_clock() -> Clock {
    Arc::new(|| std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

/// Record the outcome of a route in the metrics, then return the response unchanged.
fn counted<S: Store + Send + 'static>(s: &AppState<S>, route: &'static str, r: Response) -> Response {
    s.metrics.record(route, r.status().as_u16());
    r
}

fn respond(pair: (u16, Value)) -> Response {
    let status = StatusCode::from_u16(pair.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(pair.1)).into_response()
}

fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|_| respond((400, json!({"error": "bad request"}))))
}

fn auth_header(h: &HeaderMap) -> Option<String> {
    h.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// Run a service call on a blocking thread, with the clock read first. The call's writes are kept together or not at
/// all, and a store that failed anywhere in it is answered 503, whatever the call made of it (`Service::transact`).
async fn run<S, F>(state: Shared<S>, f: F) -> Response
where
    S: Store + Send + 'static,
    F: FnOnce(&mut Service<S>, u64) -> (u16, Value) + Send + 'static,
{
    let now = (state.clock)();
    match tokio::task::spawn_blocking(move || {
        let mut svc = state.service.lock().unwrap_or_else(|p| p.into_inner());
        svc.transact(|svc| f(svc, now)).unwrap_or_else(|e| http::v1_error(&e))
    }).await {
        Ok(pair) => respond(pair),
        Err(_) => respond((500, json!({"error": "internal error"}))),
    }
}

async fn healthz<S: Store + Send + 'static>(State(s): State<Shared<S>>) -> Response {
    let state = s.clone();
    // A request stuck on the database holds the lock: the check answers for that instead of waiting with it.
    let check = tokio::task::spawn_blocking(move || {
        let waited = std::time::Instant::now();
        loop {
            match state.service.try_lock() {
                Ok(svc) => return http::health(&svc),
                Err(std::sync::TryLockError::Poisoned(p)) => return http::health(&p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) if waited.elapsed() < HEALTH_WAIT => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(std::sync::TryLockError::WouldBlock) => return (503, json!({"status": "busy"})),
            }
        }
    });
    let r = match check.await {
        Ok(pair) => respond(pair),
        Err(_) => respond((500, json!({"error": "internal error"}))),
    };
    counted(&s, "healthz", r)
}

/// Prometheus text. No auth: it carries counts only, never user data or identifiers.
async fn metrics_route<S: Store + Send + 'static>(State(s): State<Shared<S>>) -> Response {
    (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4")], s.metrics.render())
        .into_response()
}

async fn enrol<S: Store + Send + 'static>(State(s): State<Shared<S>>, body: Bytes) -> Response {
    let body: EnrolBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    run(s, move |svc, now| http::enrol(svc, &body, now)).await
}

async fn acquire<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: LeaseBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    run(s, move |svc, now| http::acquire(svc, auth.as_deref(), &body, now)).await
}

async fn release<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: LeaseBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    run(s, move |svc, now| http::release(svc, auth.as_deref(), &body, now)).await
}

#[derive(Deserialize)]
struct ListBody { space: String, machine: String }

async fn sessions<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: ListBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    run(s, move |svc, now| http::list_sessions(svc, auth.as_deref(), &body.space, &body.machine, now)).await
}

/// Fetch the current admin-signed member list. Members only; the client re-verifies the
/// admin signature against the key it pinned at join.
async fn list_trust<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: ListBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    run(s, move |svc, now| http::fetch_trust_list(svc, auth.as_deref(), &body.space, &body.machine, now)).await
}

/// Publish a newer admin-signed member list. Admin only. The server enforces a strictly
/// increasing version and an admin signature over the pinned key, so revocation cannot be
/// rolled back. The admin key itself never reaches the server. Storing the list applies it:
/// keys it drops are tombstoned and their machines unbound, keys it adds bind the machines that
/// asked for them, and `removed_members` leave the team's member set.
#[derive(Deserialize)]
struct AdminListBody {
    space: String,
    signed_list: String,
    #[serde(default)]
    removed_members: Vec<String>,
}

async fn admin_list<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: AdminListBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let Some(bytes) = from_hex(&body.signed_list) else {
        return counted(&s, "admin", respond((400, json!({"error": "signed list is not hex"}))));
    };
    let r = run(s.clone(), move |svc, now| match svc.publish_trust_list(&body.space, &bytes, &body.removed_members, now) {
        Ok(version) => (200, json!({"space": body.space, "version": version})),
        Err(e) => crate::http::error_response(&e),
    }).await;
    counted(&s, "admin", r)
}

#[derive(Deserialize)]
struct AdminSpaceBody { space: String }

/// The roster, for the admin to decide on join requests and build the next list: the current
/// signed list, who each listed key belongs to, and the open requests.
async fn admin_roster<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: AdminSpaceBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, now| http::roster(svc, &body.space, now)).await;
    counted(&s, "admin", r)
}

/// Decline a join request: its key is refused at every later join.
#[derive(Deserialize)]
struct AdminDeclineBody { space: String, member: String, machine: String }

/// Close a team's SR2 records: the team then accepts SR3 only (`Service::close_sr2`).
#[derive(Deserialize)]
struct AdminSr2CloseBody { space: String }

async fn admin_sr2_close<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: AdminSr2CloseBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, _now| match svc.close_sr2(&body.space) {
        Ok(()) => (200, json!({"space": body.space, "sr2_closed": true})),
        Err(e) => crate::http::error_response(&e),
    }).await;
    counted(&s, "admin", r)
}

async fn admin_decline<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        return counted(&s, "admin", respond((403, json!({"error": "admin only"}))));
    }
    let body: AdminDeclineBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, now| match svc.decline(&body.space, &body.member, &body.machine, now) {
        Ok(()) => (200, json!({"space": body.space, "member": body.member, "machine": body.machine, "declined": true})),
        Err(crate::service::ServiceError::NoSpace(_)) => (404, json!({"error":
            format!("no join request from '{}' for machine '{}' in team '{}'", body.member, body.machine, body.space)})),
        Err(e) => crate::http::error_response(&e),
    }).await;
    counted(&s, "admin", r)
}

/// Write one session. The caller must hold the live lease on the conversation, with the
/// version it was granted. The body is the session bytes, raw.
#[derive(Deserialize)]
struct WriteQuery { space: String, conversation: String, machine: String, version: u64 }

async fn write_record<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap,
                                                 axum::extract::Query(q): axum::extract::Query<WriteQuery>,
                                                 body: Body) -> Response {
    let auth = auth_header(&headers);
    let plain = match upload(&s, &q.space, auth.clone(), &q.machine, body).await {
        Ok(bytes) => bytes,
        Err(refused) => return refused,
    };
    run(s, move |svc, now| http::write_record(svc, auth.as_deref(), &q.space, &q.conversation,
                                              &q.machine, q.version, plain, now)).await
}

/// A session upload's body, read only once the token holds. An extractor would buffer up to 64 MiB for anyone who
/// can reach the server.
async fn upload<S: Store + Send + 'static>(s: &Shared<S>, space: &str, auth: Option<String>, machine: &str, body: Body)
    -> Result<Vec<u8>, Response>
{
    let (space, machine) = (space.to_string(), machine.to_string());
    let checked = run(s.clone(), move |svc, now| {
        match http::require_token(svc, &space, auth.as_deref(), &machine, now) {
            Ok(_) => (200, Value::Null),
            Err(refused) => refused,
        }
    }).await;
    if checked.status() != StatusCode::OK {
        return Err(checked);
    }
    match axum::body::to_bytes(body, MAX_SESSION_BODY).await {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(_) => Err(respond((413, json!({"error": "body too large"})))),
    }
}

#[derive(Deserialize)]
struct SealedQuery { space: String, conversation: String, machine: String, version: u64 }

/// Store a client-sealed, signed record. The body is the record exactly as the device made it.
/// The server verifies the author against the admin-pinned trust root and stores the bytes as
/// they are; it never decrypts them. Refused with 403 when the author is not listed.
async fn write_sealed<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap,
                                                 axum::extract::Query(q): axum::extract::Query<SealedQuery>,
                                                 body: Body) -> Response {
    let auth = auth_header(&headers);
    let record = match upload(&s, &q.space, auth.clone(), &q.machine, body).await {
        Ok(bytes) => bytes,
        Err(refused) => return counted(&s, "record_sealed", refused),
    };
    let r = run(s.clone(), move |svc, now| {
        // A caller needs a token for its machine, and the write must come from the lease holder.
        if let Err(r) = http::require_token(svc, &q.space, auth.as_deref(), &q.machine, now) {
            return r;
        }
        match svc.put_sealed_leased(&q.space, &q.conversation, &q.machine, q.version, record) {
            Ok(()) => (200, json!({"stored": true})),
            Err(crate::service::ServiceError::NotMember(_)) => (403, json!({"error": "record not accepted"})),
            Err(e) => crate::http::error_response(&e),
        }
    }).await;
    counted(&s, "record_sealed", r)
}

/// Read a client-sealed record. Members only, with a token for the requesting machine. The bytes
/// returned are the stored signed record; the server does not open them.
async fn read_sealed<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: ReadBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let state = s.clone();
    let result = tokio::task::spawn_blocking(move || {
        let now = (state.clock)();
        let mut svc = state.service.lock().unwrap_or_else(|p| p.into_inner());
        svc.transact(|svc| {
            let token = auth.as_deref().and_then(|h| h.strip_prefix("Bearer "));
            let Some(token) = token else {
                return (401, Err(json!({"error": "missing bearer token"})));
            };
            if let Err(e) = svc.authenticate(&body.space, token, &body.machine, now) {
                let (st, msg) = crate::http::error_response(&e);
                return (st, Err(msg));
            }
            match svc.raw_stored(&body.space, &body.conversation) {
                Some(bytes) => (200, Ok(bytes)),
                None => (404, Err(json!({"error": "no such record"}))),
            }
        }).unwrap_or_else(|e| {
            let (st, msg) = crate::http::error_response(&e);
            (st, Err(msg))
        })
    }).await;
    match result {
        Ok((200, Ok(bytes))) => (StatusCode::OK, [(axum::http::header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response(),
        Ok((st, Err(msg))) => respond((st, msg)),
        _ => respond((500, json!({"error": "internal error"}))),
    }
}

#[derive(Deserialize)]
struct ReadBody { space: String, conversation: String, machine: String }

/// Read one session. Members only; returns the plaintext to the member who asks.
async fn read_record<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    let body: ReadBody = match parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let (status, bytes) = {
        let now = (s.clock)();
        let state = s.clone();
        match tokio::task::spawn_blocking(move || {
            let mut svc = state.service.lock().unwrap_or_else(|p| p.into_inner());
            svc.transact(|svc| http::read_record(svc, auth.as_deref(), &body.space, &body.conversation, &body.machine, now))
                .unwrap_or_else(|e| {
                    let (st, msg) = http::error_response(&e);
                    (st, Err(msg))
                })
        }).await {
            Ok(pair) => pair,
            Err(_) => (500, Err(json!({"error": "internal error"}))),
        }
    };
    match bytes {
        Ok(plain) => (StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                      [(axum::http::header::CONTENT_TYPE, "application/octet-stream")], plain).into_response(),
        Err(err) => respond((status, err)),
    }
}

/// The router. Control routes take small JSON bodies; the write route takes a large raw body.
pub fn router<S: Store + Send + 'static>(state: Shared<S>) -> Router {
    Router::new()
        .route("/healthz", get(healthz::<S>))
        .route("/renew", post(renew_token::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/admin/team", post(admin_create::<S>).layer(DefaultBodyLimit::max(MAX_LIST_BODY)))
        .route("/admin/invite", post(admin_invite::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/metrics", get(metrics_route::<S>))
        .route("/enrol", post(enrol::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/lease/acquire", post(acquire::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/lease/release", post(release::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/sessions", post(sessions::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/list", post(list_trust::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/admin/list", post(admin_list::<S>).layer(DefaultBodyLimit::max(MAX_LIST_BODY)))
        .route("/admin/roster", post(admin_roster::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/admin/decline", post(admin_decline::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/admin/sr2-close", post(admin_sr2_close::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/record/read", post(read_record::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/record", post(write_record::<S>).layer(DefaultBodyLimit::max(MAX_SESSION_BODY)))
        .route("/record/sealed/read", post(read_sealed::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/record/sealed", post(write_sealed::<S>).layer(DefaultBodyLimit::max(MAX_SESSION_BODY)))
        // The machine protocol, v1: the registry and the sealed session summary. Nothing here types
        // a prompt or reads a terminal.
        .route("/v1/protocol", get(get_protocol::<S>))
        .route("/v1/machines/register", post(v1_register::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/v1/machines/list", post(v1_list::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/v1/machines/reach", post(v1_reach::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/v1/machines/summary/put", post(v1_summary_put::<S>).layer(DefaultBodyLimit::max(MAX_SUMMARY_ROUTE_BODY)))
        .route("/v1/machines/summary/get", post(v1_summary_get::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/v1/mail/put", post(v1_mail_put::<S>).layer(DefaultBodyLimit::max(MAX_MAIL_ROUTE_BODY)))
        .route("/v1/mail/drop", post(v1_mail_drop::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .route("/v1/machines/check", post(v1_check::<S>).layer(DefaultBodyLimit::max(MAX_CHECK_ROUTE_BODY)))
        .route("/v1/machines/ack", post(v1_ack::<S>).layer(DefaultBodyLimit::max(MAX_CHECK_ROUTE_BODY)))
        .route("/v1/admin/machines", post(v1_admin_machines::<S>).layer(DefaultBodyLimit::max(MAX_CONTROL_BODY)))
        .with_state(state)
}

// --- the machine protocol, v1 ---------------------------------------------------------------
// Thin handlers over `http::` and the service, like every route above. Each carries its own body
// limit, answers with the protocol header, and refuses a body it cannot parse with a stable code.

/// The protocol version this release speaks, for `GET /v1/protocol`.
fn server_version() -> &'static str { env!("CARGO_PKG_VERSION") }

/// A reply with the protocol header set, so a proxy log and a client both see the version.
fn v1_reply(pair: (u16, Value)) -> Response {
    let status = StatusCode::from_u16(pair.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, [(PROTOCOL_HEADER, "1")], Json(pair.1)).into_response()
}

/// Set the protocol header on a reply the service already produced, keeping its coded body.
fn with_protocol_header(mut r: Response) -> Response {
    // A 429 says when to try again: the publish rate and the queue caps both free up within a minute.
    if r.status() == StatusCode::TOO_MANY_REQUESTS {
        r.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from_static("60"));
    }
    r.headers_mut().insert(
        axum::http::header::HeaderName::from_static("x-sesync-protocol"),
        axum::http::HeaderValue::from_static("1"));
    r
}

/// The refusal for a body this route cannot parse. The body may carry a sealed record, so the
/// parser's message never reaches the reply.
fn v1_parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|_| {
        v1_reply(http::refusal(ErrorCode::InvalidRequest, 400, "the request body is not the JSON this route expects"))
    })
}

/// A request whose `X-Sesync-Protocol` names a major this service does not speak is refused before
/// anything else; absent is accepted as the path's version.
fn v1_protocol(headers: &HeaderMap) -> Result<(), Response> {
    let value = headers.get(PROTOCOL_HEADER).and_then(|v| v.to_str().ok());
    http::check_protocol(value).map_err(v1_reply)
}

async fn get_protocol<S: Store + Send + 'static>() -> Response {
    v1_reply(http::protocol_info(server_version()))
}

async fn v1_register<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: RegisterRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::register_machine(svc, auth.as_deref(), req, now)).await;
    let ok = r.status().is_success();
    if ok {
        s.metrics.machine_registrations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let r = counted(&s, "v1_machines_register", r);
    with_protocol_header(r)
}

async fn v1_list<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: ListRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::list_machines(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_machines_list", r);
    with_protocol_header(r)
}

async fn v1_reach<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: ReachRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::set_reach(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_machines_reach", r);
    with_protocol_header(r)
}

async fn v1_summary_put<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: PutRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::put_summary(svc, auth.as_deref(), req, now)).await;
    if r.status().is_success() {
        s.metrics.summary_puts_stored.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    } else {
        s.metrics.summary_puts_refused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let r = counted(&s, "v1_summary_put", r);
    with_protocol_header(r)
}

async fn v1_summary_get<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: GetRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::get_summary(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_summary_get", r);
    with_protocol_header(r)
}

async fn v1_admin_machines<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let auth = auth_header(&headers);
    if !is_admin(&s, auth.as_deref()) {
        let refusal = respond(http::refusal(ErrorCode::NotMember, 403, "admin only"));
        return counted(&s, "v1_admin", with_protocol_header(refusal));
    }
    let req: AdminMachineRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let r = run(s.clone(), move |svc, now| http::admin_machine(svc, req, now)).await;
    let r = counted(&s, "v1_admin", r);
    with_protocol_header(r)
}

async fn v1_mail_put<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: MailPutRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::put_mail(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_mail_put", r);
    with_protocol_header(r)
}

async fn v1_mail_drop<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: DropRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::drop_mail(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_mail_drop", r);
    with_protocol_header(r)
}

async fn v1_check<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: CheckRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::check(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_check", r);
    with_protocol_header(r)
}

async fn v1_ack<S: Store + Send + 'static>(State(s): State<Shared<S>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = v1_protocol(&headers) { return r; }
    let req: AckRequest = match v1_parse(&body) { Ok(b) => b, Err(r) => return r };
    let auth = auth_header(&headers);
    let r = run(s.clone(), move |svc, now| http::ack(svc, auth.as_deref(), req, now)).await;
    let r = counted(&s, "v1_ack", r);
    with_protocol_header(r)
}
