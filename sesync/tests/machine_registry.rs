//! The registry client against a local HTTP listener: the protocol header, the retry rule, the
//! protocol disagreement, and `sesync bridge reach`. The list's loopback address is allowed by the
//! existing scheme rule, so these tests never need TLS or a deployed service.

use sesync::machines::registry::{Registry, TeamConfig, TransportError};
use sesync::team_join::{self, Credential};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// One request the fake service saw.
#[derive(Clone, Debug, Default)]
struct Seen {
    line: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Seen {
    fn json(&self) -> serde_json::Value { serde_json::from_slice(&self.body).unwrap_or_default() }
}

/// A fake service that answers `n` requests with `responses` in order (the last one repeats).
struct Fake {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    fn start(n: usize, responses: Vec<(u16, String)>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for i in 0..n {
                let Ok((stream, _)) = listener.accept() else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut headers = BTreeMap::new();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 {
                        break;
                    }
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = header.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut body = vec![0u8; len];
                let _ = reader.read_exact(&mut body);
                log.lock().unwrap().push(Seen { line: line.trim().to_string(), headers, body });
                let (status, payload) = responses.get(i.min(responses.len().saturating_sub(1)))
                    .cloned().unwrap_or((200, "{}".into()));
                let mut stream = stream;
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len());
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        Fake { base, seen }
    }

    fn seen(&self) -> Vec<Seen> { self.seen.lock().unwrap().clone() }
}

/// A config directory with a credential for `team-a` on `laptop-b`, and the bridge settings path.
fn config_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sesync-registry-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bridge")).unwrap();
    team_join::save(&team_join::credential_path(&dir, "team-a"), &Credential {
        space: "team-a".into(),
        member: "alice".into(),
        machine: "laptop-b".into(),
        token: "test-token".into(),
        admin_public: None,
        signed_list: None,
        list_version: None,
        server: None,
    }).unwrap();
    dir
}

fn target(base: &str, dir: &Path) -> TeamConfig {
    TeamConfig { url: base.to_string(), credential: team_join::credential_path(dir, "team-a") }
}

#[test]
fn registry_refuses_plain_http_unless_allowed() {
    let dir = config_dir("scheme");
    let err = Registry::new(&target("http://192.0.2.10:8080", &dir)).unwrap_err();
    assert!(matches!(err, TransportError::Config(_)), "{err:?}");
    assert!(err.describe().contains("https"), "the refusal names the fix: {}", err.describe());
    // Loopback plain http is allowed, which is what every test here relies on.
    let fake = Fake::start(1, vec![(200, r#"{"machines":[]}"#.into())]);
    assert!(Registry::new(&target(&fake.base, &dir)).is_ok());
}

#[test]
fn registry_sends_the_protocol_header_on_every_request() {
    let dir = config_dir("header");
    let fake = Fake::start(1, vec![(200, r#"{"machines":[]}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    registry.list().unwrap();
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].line, "POST /v1/machines/list HTTP/1.1");
    assert_eq!(seen[0].headers.get("x-sesync-protocol").map(String::as_str), Some("1"),
        "every /v1 request carries the protocol header");
    assert_eq!(seen[0].headers.get("authorization").map(String::as_str), Some("Bearer test-token"));
    assert_eq!(seen[0].json()["space"], "team-a");
}

#[test]
fn registry_retries_a_5xx_and_never_a_401() {
    let dir = config_dir("retry");
    let fake = Fake::start(4, vec![(503, r#"{"error":"database unreachable","code":"store_unavailable"}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    let err = registry.list().unwrap_err();
    assert!(matches!(err, TransportError::Remote { status: 503, .. }), "{err:?}");
    assert_eq!(fake.seen().len(), 4, "a 5xx is retried, all four attempts");

    let fake = Fake::start(1, vec![(401, r#"{"error":"authentication refused","code":"unauthenticated"}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    let err = registry.list().unwrap_err();
    assert!(matches!(err, TransportError::Auth(_)), "a 401 is final: {err:?}");
    assert_eq!(fake.seen().len(), 1, "an authorisation refusal is never retried");
}

#[test]
fn registry_reports_an_unsupported_protocol_instead_of_failing_halfway() {
    let dir = config_dir("protocol");
    let fake = Fake::start(1, vec![(200, r#"{"protocol":2,"min":2,"features":["registry"],"server_version":"9.0.0"}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    let err = registry.protocol().unwrap_err();
    assert!(matches!(err, TransportError::Protocol(_)), "{err:?}");
    assert!(err.describe().contains("protocol"), "{}", err.describe());

    let fake = Fake::start(1, vec![(200, r#"{"protocol":1,"min":1,"features":["registry","summary"]}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    let info = registry.protocol().unwrap();
    assert_eq!(info.protocol, 1);
    assert!(info.features.iter().any(|f| f == "summary"));
}

#[test]
fn a_summary_that_was_never_pushed_reads_as_none() {
    let dir = config_dir("nosummary");
    let fake = Fake::start(1, vec![(404, r#"{"error":"machine 'laptop-b' has pushed no summary yet","code":"no_summary"}"#.into())]);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    assert_eq!(registry.summary("laptop-b").unwrap(), None);
}

#[test]
fn bridge_reach_writes_the_config_and_calls_the_service() {
    let dir = config_dir("reach");
    let fake = Fake::start(1, vec![(200, r#"{"machine":{"space":"team-a","machine":"laptop-b","reach":"two-way",
        "reach_source":"operator","direct_endpoint":"ws://laptop-b.example:6768","box_pub":"","last_seen":1,
        "revision":2,"created":1,"updated":1}}"#.into())]);
    std::fs::write(dir.join("bridge/settings.json"), format!(
        r#"{{"machine":{{"name":"laptop-b","team":{{"url":"{}"}}}}}}"#, fake.base)).unwrap();
    let args: Vec<String> = ["two-way", "--direct-endpoint", "ws://laptop-b.example:6768"]
        .iter().map(|s| s.to_string()).collect();
    sesync::bridge::cli::reach(&args, &dir.join("bridge")).expect("reach");
    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].line, "POST /v1/machines/reach HTTP/1.1");
    let body = seen[0].json();
    assert_eq!(body["reach_source"], "operator", "an operator override is reported as such");
    assert_eq!(body["reach"], "two-way");
    assert_eq!(body["direct_endpoint"], "ws://laptop-b.example:6768");
    // The file now says two-way, so the next start reports the same value.
    let saved = sesync::bridge::settings::load(&dir.join("bridge")).unwrap();
    assert_eq!(saved.reach(), sesync_protocol::registry::Reach::TwoWay);
    assert_eq!(saved.direct_endpoint(), Some("ws://laptop-b.example:6768"));
}

fn epoch() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() }

/// Write the credential with a token as the service makes them, expiring in `secs`.
fn give_token(dir: &Path, name: &str, secs: u64, server: &str) {
    let path = team_join::credential_path(dir, "team-a");
    let held = team_join::load(&path).unwrap();
    team_join::save(&path, &Credential {
        token: format!("alice|laptop-b|{}|{name}", epoch() + secs), server: Some(server.to_string()), ..held
    }).unwrap();
}

fn bearer(seen: &Seen) -> String { seen.headers.get("authorization").cloned().unwrap_or_default() }

/// `sesync bridge serve` runs for weeks and a token for a day: the daemon renews it in the credential file.
#[test]
fn a_client_that_keeps_running_uses_the_token_the_daemon_renewed() {
    let dir = config_dir("renewed");
    let fake = Fake::start(2, vec![(200, r#"{"machines":[]}"#.into())]);
    give_token(&dir, "first", 23 * 3600, &fake.base);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    registry.clone().list().unwrap();
    give_token(&dir, "second", 24 * 3600, &fake.base);
    registry.list().unwrap();
    let seen = fake.seen();
    assert!(bearer(&seen[0]).ends_with("|first"));
    assert!(bearer(&seen[1]).ends_with("|second"), "the first token stops working within a day");
}

#[test]
fn a_client_renews_a_token_nobody_else_renews_and_keeps_the_newest_member_list() {
    let dir = config_dir("renews");
    let renewed = format!("alice|laptop-b|{}|renewed", epoch() + 24 * 3600);
    let fake = Fake::start(3, vec![(200, format!(r#"{{"token":"{renewed}"}}"#)), (200, r#"{"machines":[]}"#.into())]);
    give_token(&dir, "old", 60, &fake.base);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    registry.list().unwrap();
    registry.list().unwrap();
    let seen = fake.seen();
    let lines: Vec<&str> = seen.iter().map(|s| s.line.as_str()).collect();
    assert_eq!(lines, ["POST /renew HTTP/1.1", "POST /v1/machines/list HTTP/1.1", "POST /v1/machines/list HTTP/1.1"], "renewed once");
    assert!(bearer(&seen[1]).ends_with("|renewed"));
    assert_eq!(team_join::load(&team_join::credential_path(&dir, "team-a")).unwrap().token, renewed, "kept for every other process");
}

#[test]
fn a_renewal_the_service_refuses_is_not_repeated_with_every_request() {
    let dir = config_dir("refused");
    let fake = Fake::start(3, vec![(401, r#"{"error":"authentication refused"}"#.into()), (200, r#"{"machines":[]}"#.into())]);
    give_token(&dir, "old", 60, &fake.base);
    let registry = Registry::new(&target(&fake.base, &dir)).unwrap();
    registry.list().unwrap();
    registry.list().unwrap();
    assert_eq!(fake.seen().iter().filter(|s| s.line.contains("/renew")).count(), 1);
}
