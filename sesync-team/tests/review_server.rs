//! What the server does with a request before its token holds, with a lock a stuck request keeps, and with text that
//! is not hex; and that the image build copies every crate it needs.

use sesync_team::server::{self, AppState, Clock};
use sesync_team::service::{MemoryStore, Service};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

const ADMIN: &str = "admin-token-for-tests-0123456789abcdef";

fn state() -> Arc<AppState<MemoryStore>> {
    let mut svc = Service::new(MemoryStore::default());
    svc.create_space("team-a", &["alice"]).unwrap();
    let clock: Clock = Arc::new(|| 1_000_021);
    Arc::new(AppState {
        service: Mutex::new(svc),
        clock,
        metrics: Default::default(),
        admin_token: Some(ADMIN.into()),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_without_a_token_is_refused_before_its_body_is_read() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = server::router(state());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for route in ["/record/sealed", "/record"] {
        let replied = tokio::task::spawn_blocking(move || {
            let mut socket = std::net::TcpStream::connect(addr).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let head = format!(
                "POST {route}?space=team-a&conversation=c&machine=m&version=1 HTTP/1.1\r\n\
                Host: x\r\nContent-Length: 60000000\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).unwrap();
            // None of the 60 MB is ever sent: only a server that waits for the body says nothing.
            let mut reply = [0u8; 64];
            let n = socket
                .read(&mut reply)
                .unwrap_or_else(|e| panic!("{route}: no answer without the body: {e}"));
            String::from_utf8_lossy(&reply[..n]).into_owned()
        })
        .await
        .unwrap();
        assert!(replied.starts_with("HTTP/1.1 401"), "{route}: {replied}");
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn healthz_answers_while_a_request_holds_the_service() {
    let state = state();
    let holder = Arc::clone(&state);
    let (held, is_held) = std::sync::mpsc::channel();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _service = holder.service.lock().unwrap();
        held.send(()).unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(40));
    });
    is_held.recv().unwrap();
    let request = axum::http::Request::get("/healthz")
        .body(axum::body::Body::empty())
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(15), server::router(state).oneshot(request)).await;
    let _ = done.send(());
    thread.join().unwrap();
    assert_eq!(
        reply.expect("healthz waits with the stuck request").unwrap().status(),
        503
    );
}

#[tokio::test]
async fn a_member_list_that_is_not_hex_is_refused_without_a_panic() {
    let body = serde_json::json!({"space": "team-b", "members": ["alice"], "admin_public": "aéa",
        "devices": ["aéa"], "signed_list": "aéa"});
    let request = axum::http::Request::post("/admin/team")
        .header("authorization", format!("Bearer {ADMIN}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let reply = server::router(state()).oneshot(request).await.unwrap();
    assert_eq!(reply.status(), 400);
}

#[test]
fn the_container_build_copies_every_crate_the_server_depends_on() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    let containerfile = std::fs::read_to_string(dir.join("Containerfile")).unwrap();
    for part in manifest.split("path = \"../").skip(1) {
        let name = part.split('"').next().unwrap();
        assert!(
            containerfile.contains(&format!("COPY {name}/ ")),
            "the build stage lacks {name}"
        );
    }
}
