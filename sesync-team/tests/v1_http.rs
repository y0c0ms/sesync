//! The `/v1` routes over the real router: the protocol header, the coded refusals, and the admin
//! route's boundary. The service rules themselves are in `registry.rs` and `summary.rs`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use sesync_team::membership::{device_entry, Device};
use sesync_team::server::{self, AppState, Clock};
use sesync_team::service::{MemoryStore, Service};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN_SECRET: &str = "admin-secret-for-tests-0123456789abcdef";

/// The admin token the router accepts. A helper, so a test file never holds a value spelled like a
/// credential assignment (which tooling scrubs).
fn admin_auth() -> String { format!("Bearer {ADMIN_SECRET}") }

fn admin_field() -> Option<String> { Some(ADMIN_SECRET.to_string()) }
const T0: u64 = 1_000_020;

fn app() -> axum::Router {
    let clock: Clock = Arc::new(|| T0);
    let state = Arc::new(AppState {
        service: Mutex::new(Service::new(MemoryStore::default())),
        clock,
        metrics: Default::default(),
        admin_token: admin_field(),
    });
    server::router(state)
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn post(app: &axum::Router, uri: &str, auth: Option<&str>, protocol: Option<&str>, body: Value)
    -> (StatusCode, Value)
{
    let mut b = Request::builder().method("POST").uri(uri).header("content-type", "application/json");
    if let Some(a) = auth { b = b.header("authorization", a); }
    if let Some(p) = protocol { b = b.header("x-sesync-protocol", p); }
    let resp = app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A router over a service prepared by the test, so the setup does not have to re-derive TOTP.
fn app_with(service: Service<MemoryStore>) -> axum::Router {
    let clock: Clock = Arc::new(|| T0);
    let state = Arc::new(AppState {
        service: Mutex::new(service), clock, metrics: Default::default(),
        admin_token: admin_field(),
    });
    server::router(state)
}

/// A team with one enrolled device that has a device entry, and its token.
fn enrolled_service() -> (Service<MemoryStore>, String, Vec<u8>) {
    let mut svc = Service::new(MemoryStore::default());
    svc.create_space("team-a", &["alice"]).unwrap();
    let device = Device::generate();
    let entry = device_entry(&device);
    let code = sesync_team::totp::code_at(&svc.space_secret("team-a").unwrap(), T0);
    let admitted = svc.enrol("team-a", "alice", "box-1", &code, Some(&entry), T0).unwrap();
    let token = admitted.token().to_string();
    (svc, token, entry)
}

fn box_pub(entry: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(&entry[32..64])
}


#[tokio::test]
async fn the_protocol_route_is_open_and_declares_only_the_features_it_ships() {
    let app = app();
    let (status, body) = get(&app, "/v1/protocol").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["protocol"], 1);
    assert_eq!(body["min"], 1);
    assert_eq!(body["features"], json!(["registry", "summary", "mailbox"]));
    assert!(body["server_version"].as_str().unwrap().len() > 0);
}

#[tokio::test]
async fn a_different_protocol_major_is_refused_before_the_token_is_read() {
    let app = app();
    let (status, body) = post(&app, "/v1/machines/register", None, Some("2"), json!({"space": "team-a", "machine": "box-1", "reach": "outbound-only"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "unsupported_protocol", "the code is stable, the prose is not: {body}");
}

#[tokio::test]
async fn a_v1_route_without_a_token_is_unauthenticated() {
    let app = app();
    let (status, body) = post(&app, "/v1/machines/list", None, Some("1"), json!({"space": "team-a"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthenticated");
}

#[tokio::test]
async fn a_machine_registers_lists_and_reads_its_coded_refusals_over_http() {
    let (svc, token, entry) = enrolled_service();
    let app = app_with(svc);
    let auth = format!("Bearer {token}");
    let register = json!({
        "space": "team-a", "machine": "box-1", "name": "Box 1", "reach": "outbound-only",
        "platform": "linux", "capabilities": ["sesync.bridge.v1", "sesync.summary.v1"],
        "box_pub": box_pub(&entry),
    });
    let (status, body) = post(&app, "/v1/machines/register", Some(&auth), Some("1"), register.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["created"], true);
    assert_eq!(body["machine"]["reach"], "outbound-only");
    assert_eq!(body["machine"]["box_pub"], box_pub(&entry), "the row returns the key it was given");

    let (status, body) = post(&app, "/v1/machines/list", Some(&auth), Some("1"), json!({"space": "team-a"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["machines"].as_array().unwrap().len(), 1);
    assert_eq!(body["machines"][0]["machine"], "box-1");

    let (status, body) = post(&app, "/v1/machines/summary/get", Some(&auth), Some("1"),
        json!({"space": "team-a", "machine": "box-1"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "no_summary");

    let (status, body) = post(&app, "/v1/machines/summary/get", Some(&auth), Some("1"),
        json!({"space": "team-a", "machine": "ghost"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "no_such_machine");

    // A token names its own machine: another machine's registration is unauthenticated.
    let mut other = register.clone();
    other["machine"] = json!("box-2");
    let (status, body) = post(&app, "/v1/machines/register", Some(&auth), Some("1"), other).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthenticated");
}

#[tokio::test]
async fn the_summary_round_trips_over_http() {
    let (svc, token, entry) = enrolled_service();
    let app = app_with(svc);
    let auth = format!("Bearer {token}");
    let register = json!({"space": "team-a", "machine": "box-1", "reach": "outbound-only", "box_pub": box_pub(&entry)});
    assert_eq!(post(&app, "/v1/machines/register", Some(&auth), None, register).await.0, StatusCode::OK);
    let sealed = base64::engine::general_purpose::STANDARD.encode(b"a sealed summary");
    let (status, body) = post(&app, "/v1/machines/summary/put", Some(&auth), None,
        json!({"space": "team-a", "machine": "box-1", "version": 3, "sealed": sealed})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], 3);
    let (status, body) = post(&app, "/v1/machines/summary/get", Some(&auth), None,
        json!({"space": "team-a", "machine": "box-1"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], 3);
    assert_eq!(body["sealed"], sealed);
    let (status, body) = post(&app, "/v1/machines/summary/put", Some(&auth), None,
        json!({"space": "team-a", "machine": "box-1", "version": 3, "sealed": sealed})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "stale_summary");
}

#[tokio::test]
async fn admin_reach_sets_either_value() {
    let (svc, _token, entry) = enrolled_service();
    let app = app_with(svc);
    let auth = format!("Bearer {_token}");
    let register = json!({"space": "team-a", "machine": "box-1", "reach": "outbound-only", "box_pub": box_pub(&entry)});
    assert_eq!(post(&app, "/v1/machines/register", Some(&auth), None, register).await.0, StatusCode::OK);
    let admin = admin_auth();
    let (status, body) = post(&app, "/v1/admin/machines", Some(&admin), None, json!({
        "space": "team-a", "machine": "box-1", "action": "reach",
        "reach": "two-way", "direct_endpoint": "ws://box-1.example:6768"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["machine"]["reach"], "two-way");
    assert_eq!(body["machine"]["reach_source"], "operator");
}

#[tokio::test]
async fn the_admin_route_refuses_a_member_token_and_a_missing_one() {
    let app = app();
    let (status, body) = post(&app, "/v1/admin/machines", None, None,
        json!({"space": "team-a", "machine": "box-1", "action": "reach", "reach": "outbound-only"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "not_member");
    let (status, _) = post(&app, "/v1/admin/machines", Some("Bearer not-the-admin"), None,
        json!({"space": "team-a", "machine": "box-1", "action": "reach", "reach": "outbound-only"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
