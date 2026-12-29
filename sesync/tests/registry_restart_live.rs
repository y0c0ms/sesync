//! A summary push survives a service restart: the machine's version and fingerprint continue from
//! what the service holds, a restart re-pushes nothing, and an old version is still refused. Runs
//! the real `team-server` binary against a throwaway Postgres schema, as the other live team tests
//! do; skips without `TEAM_TEST_PG` and `TEAM_SERVER_BIN` (and fails when `TEAM_REQUIRE_PG` is set).
use sesync::bridge::catalog::{Catalog, Conversation};
use sesync::bridge::herdr::Herdr;
use sesync::bridge::push::{MachineSource, Pusher, Pushed, TeamSealer, TeamSink};
use sesync::machines::registry::{Registry, TeamConfig, TransportError};
use sesync::team_cli::{self, Command};
use sesync::team_join;
use sesync_team::pg::PgStore;
use sesync_team::service::Service;
use sesync_team::totp::code_at;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Proc, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const MASTER: [u8; 32] = [3u8; 32];
const ADMIN_SECRET: &str = "registry-restart-admin-token-0123456789";

struct EmptyHerdr;

impl Herdr for EmptyHerdr {
    fn call(&self, method: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        match method {
            "pane.list" => Ok(serde_json::json!({"panes": []})),
            "tab.list" => Ok(serde_json::json!({"tabs": []})),
            other => Err(format!("no answer for {other}")),
        }
    }
}

struct FixedCatalog(Vec<Conversation>);

impl Catalog for FixedCatalog {
    fn conversations(&self) -> Result<Vec<Conversation>, String> { Ok(self.0.clone()) }
}


/// An empty mailbox ledger for a source that never applies a prompt.
fn test_ledger() -> Arc<sesync::bridge::mailbox::Ledger> {
    let dir = std::env::temp_dir().join(format!("sesync-test-ledger-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Arc::new(sesync::bridge::mailbox::Ledger::load(&dir).unwrap())
}

fn conversation(title: &str) -> Conversation {
    Conversation {
        harness: "omp".into(), key: "/work/alpha/session.jsonl".into(), title: title.into(),
        dir: "/work/alpha".into(), updated: 1_760_000_000.0, idents: vec!["session".into()],
    }
}

fn live() -> Option<(String, PathBuf)> {
    match (std::env::var("TEAM_TEST_PG"), std::env::var("TEAM_SERVER_BIN")) {
        (Ok(pg), Ok(bin)) => Some((pg, PathBuf::from(bin))),
        _ => {
            if std::env::var("TEAM_REQUIRE_PG").is_ok() {
                panic!("TEAM_REQUIRE_PG is set but TEAM_TEST_PG and TEAM_SERVER_BIN are not");
            }
            eprintln!("skipped: set TEAM_TEST_PG and TEAM_SERVER_BIN");
            None
        }
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sandbox(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sesync-registry-restart-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("master.key"), MASTER).unwrap();
    std::fs::write(dir.join("admin.token"), ADMIN_SECRET).unwrap();
    dir
}

fn start_server(bin: &Path, port: u16, scoped: &str, dir: &Path) -> (Server, String) {
    let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("server.log")).unwrap();
    let child = Proc::new(bin)
        .env("TEAM_SERVER_BIND", format!("127.0.0.1:{port}"))
        .env("TEAM_SERVER_DATABASE", scoped)
        .env("TEAM_MASTER_KEY_FILE", dir.join("master.key"))
        .env("TEAM_ADMIN_TOKEN_FILE", dir.join("admin.token"))
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
        .expect("start team-server");
    let base = format!("http://127.0.0.1:{port}");
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(2)).build();
    for _ in 0..300 {
        if agent.get(&format!("{base}/healthz")).call().is_ok() {
            return (Server(child), base);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("team-server did not answer on {base}");
}

fn pusher(config: &Path, title: &str, registry: &Registry) -> Pusher {
    let cred = team_join::load(&team_join::credential_path(config, "personal")).unwrap();
    let trust = team_join::trust_of(&cred).expect("listed join pinned the trust root");
    let device = Arc::new(sesync::device_keys::load_or_create(config).unwrap());
    let source = Arc::new(MachineSource {
        ledger: test_ledger(),
        catalog: Arc::new(FixedCatalog(vec![conversation(title)])),
        herdr: Arc::new(EmptyHerdr),
        machine: "laptop-b".into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
    });
    let sealer = Arc::new(TeamSealer {
        device: device.clone(), trust: Arc::new(trust), space: "personal".into(), machine: "laptop-b".into(),
    });
    // Exactly what `bridge serve` does: the pusher reads the held summary itself before its first push.
    Pusher::new(source, sealer, Arc::new(TeamSink { registry: registry.clone(), device, machine: "laptop-b".into() }))
}

#[test]
fn a_summary_push_survives_a_service_restart() {
    let Some((pg, bin)) = live() else { return };
    let schema = "t_registry_restart";
    let mut client = postgres::Client::connect(&pg, postgres::NoTls).unwrap();
    client.batch_execute(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};")).unwrap();
    let scoped = format!("{pg}?options=-c%20search_path%3D{schema}");
    PgStore::connect(&scoped, MASTER).unwrap().migrate().unwrap();

    let dir = sandbox("run");
    let port = 21000 + (std::process::id() % 500) as u16;
    let (server, base) = start_server(&bin, port, &scoped, &dir);
    let config = dir.join("config");
    team_cli::run_detailed(&Command::Create { name: "personal".into(), members: vec!["alice".into()] },
        &base, ADMIN_SECRET, &config).expect("create the team");
    let svc = Service::new(PgStore::connect(&scoped, MASTER).unwrap());
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    let code = code_at(&svc.space_secret("personal").unwrap(), now);
    let joined = team_join::join(&base, "personal", "alice", "laptop-b", &code, &config).expect("join");
    team_cli::run_detailed(&Command::Approve {
        name: "personal".into(), member: "alice".into(), machine: "laptop-b".into(),
        fingerprint: Some(joined.fingerprint.clone()),
    }, &base, ADMIN_SECRET, &config).expect("approve");
    team_join::check_approval(None, &config, "personal").expect("the approval is picked up");

    let target = TeamConfig { url: base.clone(), credential: team_join::credential_path(&config, "personal") };
    let registry = Registry::new(&target).unwrap();
    let device = sesync::device_keys::load_or_create(&config).unwrap();
    registry.register(&sesync_protocol::registry::RegisterRequest {
        space: "personal".into(), machine: "laptop-b".into(), name: "Laptop B".into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
        reach_source: sesync_protocol::registry::ReachSource::Default, platform: "linux".into(),
        capabilities: vec![], direct_endpoint: String::new(), box_pub: device.public_box().to_vec(), kem_pub: vec![], kem_sig: vec![], inbound_at: 0,
    }).expect("register");

    let first = pusher(&config, "Main agent", &registry);
    first.note_change().unwrap();
    assert_eq!(first.push_if_dirty().unwrap(), Pushed::Stored(1));

    // Kill the service; its state is in Postgres. A new process on a new port serves the same schema.
    drop(server);
    let port = port + 1;
    let (server, base) = start_server(&bin, port, &scoped, &dir);
    let registry = Registry::new(&TeamConfig {
        url: base.clone(), credential: team_join::credential_path(&config, "personal"),
    }).unwrap();
    // The machine restarts too: it resumes from the version the service holds.
    let (held, _) = registry.summary("laptop-b").expect("read").expect("the first push survived");
    assert_eq!(held, 1, "the service kept the summary across the restart");
    let stale = registry.put_summary(1, b"an old version");
    assert!(matches!(stale, Err(TransportError::Remote { status: 409, .. })), "{stale:?}");

    let second = pusher(&config, "Main agent (renamed)", &registry);
    second.note_change().unwrap();
    assert_eq!(second.push_if_dirty().unwrap(), Pushed::Stored(2));

    // And again: a restart re-pushes nothing when nothing changed.
    drop(server);
    let port = port + 1;
    let (server, _base) = start_server(&bin, port, &scoped, &dir);
    let registry = Registry::new(&TeamConfig {
        url: format!("http://127.0.0.1:{port}"), credential: team_join::credential_path(&config, "personal"),
    }).unwrap();
    let (held, _) = registry.summary("laptop-b").unwrap().unwrap();
    assert_eq!(held, 2);
    let quiet = pusher(&config, "Main agent (renamed)", &registry);
    quiet.note_change().unwrap();
    assert_eq!(quiet.push_if_dirty().unwrap(), Pushed::Unchanged, "an unchanged summary is not pushed again");
    drop(server);
}
