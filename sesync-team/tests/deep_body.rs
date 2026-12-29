//! A crafted body must not end the process: serde_json before 1.0.157 follows its own raw-value key without counting the depth.
//! The body is read before the sender is checked, so a stranger on the network could send it. A stack overflow aborts this whole test program.

use sesync_team::server::{self, AppState, Clock};
use sesync_team::service::{MemoryStore, Service};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn nested(layers: usize) -> String {
    let mut s = String::from("1");
    for _ in 0..layers {
        let t = format!("{}{s}{}", "[".repeat(120), "]".repeat(120)).replace('\\', "\\u005c").replace('"', "\\u0022");
        s = format!(r#"{{"$serde_json::private::RawValue":"{t}"}}"#);
    }
    s
}

async fn post(addr: std::net::SocketAddr, path: &str, body: &str) -> String {
    let mut c = tokio::net::TcpStream::connect(addr).await.expect("the server accepts connections");
    c.write_all(format!("POST {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out).await;
    String::from_utf8_lossy(&out).lines().next().unwrap_or_default().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crafted_body_is_refused_and_the_server_goes_on() {
    let mut svc = Service::new(MemoryStore::default());
    svc.create_space("team-a", &["alice"]).unwrap();
    let clock: Clock = Arc::new(|| 1_000_021);
    let state = Arc::new(AppState { service: Mutex::new(svc), clock, metrics: Default::default(), admin_token: None });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, server::router(state)).await.unwrap() });
    for path in ["/enrol", "/renew", "/list", "/sessions", "/lease/acquire", "/record/read", "/admin/team", "/admin/list", "/admin/roster"] {
        for layers in [2, 10, 20, 30, 45] {
            let n = nested(layers);
            if n.len() > 15_000 { continue; }
            for body in [n.clone(), format!(r#"{{"space":{n}}}"#), format!(r#"{{"space":"a","member":"a","machine":"a","code":"1","x":{n}}}"#), format!(r#"{{"space":"a","entry":{n},"list":{n}}}"#)] {
                let answer = post(addr, path, &body).await;
                assert!(answer.starts_with("HTTP/1.1 4"), "{path}, {layers} layers: {answer:?}");
            }
        }
        let answer = post(addr, path, &"[".repeat(15_000)).await;
        assert!(answer.starts_with("HTTP/1.1 4"), "{path}, open brackets: {answer:?}");
    }
}
