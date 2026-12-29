//! The mailbox, live (design §11, Phase 2 definition of done): `sesync machine prompt laptop-b "run the tests"` is
//! typed into the right pane within one check interval, exactly once, the turn claim is honoured, and the outcome
//! comes back in the next summary. Runs the real `team-server` binary against a throwaway Postgres schema, as the
//! other live team tests do. Skips without `TEAM_TEST_PG` and `TEAM_SERVER_BIN` (and fails when
//! `TEAM_REQUIRE_PG` is set). It needs the `sesync-lock` binary built (`cargo build` in `sesync-lock`).

use sesync::bridge::catalog::{Catalog, Conversation};
use sesync::bridge::herdr::Herdr;
use sesync::bridge::mailbox::{Applier, CredentialTrust, Checker, Ledger, PaneActivity, Ports, Timing};
use sesync::bridge::push::{Cancel, MachineSource, Pusher, TeamSealer, TeamSink};
use sesync::bridge::reach::ReachTracker;
use sesync::bridge::turns::{LockTools, Turns};
use sesync::app::{App, Ev, Mode, View};
use sesync::machines::queue::{self, QueueArgs};
use sesync::machines::store::Machine;
use sesync::machines::tab::Update;
use sesync::manage::Roots;
use sesync::state::State;
use sesync::machines::registry::{Registry, TeamConfig};
use sesync::sealed::Trust;
use sesync::team_cli::{self, Command};
use sesync::team_join;
use sesync_team::pg::PgStore;
use sesync_team::service::Service;
use sesync_team::totp::code_at;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Proc, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const MASTER: [u8; 32] = [5u8; 32];
const ADMIN_SECRET: &str = "mailbox-live-admin-token-0123456789";
const SPACE: &str = "personal";
const TARGET: &str = "laptop-b";
const VIEWER: &str = "laptop-a";
/// The live check interval: short, so the test proves the interval rather than waiting a minute.
const CHECK: Duration = Duration::from_secs(2);

/// A herdr that shows one pane running the conversation (its session id is in the foreground argv), records what
/// is typed into it, and reports the pane `working` once a prompt has been typed.
#[derive(Default)]
struct PaneHerdr {
    typed: Mutex<Vec<(Instant, String)>>,
    working: AtomicBool,
}

impl PaneHerdr {
    /// The one pane, as herdr reports it: working once a prompt has been typed, idle before.
    fn pane(&self) -> Value {
        let status = if self.working.load(Ordering::Relaxed) { "working" } else { "idle" };
        json!({
            "pane_id": "pane-1", "terminal_id": "term-1", "tab_id": "tab-1",
            "focused": true, "agent_status": status,
        })
    }
}

impl Herdr for PaneHerdr {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "pane.list" => Ok(json!({"panes": [self.pane()]})),
            "pane.get" => Ok(json!({"pane": self.pane()})),
            "tab.list" => Ok(json!({"tabs": []})),
            "agent.list" => Ok(json!({"agents": []})),
            "pane.process_info" => Ok(json!({"process_info": {"foreground_processes": [
                {"argv": ["omp", "--resume", "session"]}
            ]}})),
            "pane.send_text" => {
                let text = params["text"].as_str().unwrap_or_default().to_string();
                self.typed.lock().unwrap().push((Instant::now(), text));
                self.working.store(true, Ordering::Relaxed);
                Ok(json!({}))
            }
            "pane.send_keys" => Ok(json!({})),
            other => Err(format!("this fake pane does not model {other}")),
        }
    }
}

struct Conv(Vec<Conversation>);

impl Catalog for Conv {
    fn conversations(&self) -> Result<Vec<Conversation>, String> {
        Ok(self.0.clone())
    }
}

fn conversation() -> Conversation {
    Conversation {
        harness: "omp".into(), key: "/work/alpha/session.jsonl".into(), title: "Alpha work".into(),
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

/// The `sesync-lock` binary the turn claim runs: the sibling crate's build.
fn lock_tool() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sesync-lock/target/debug/sesync-lock");
    assert!(path.exists(), "build the lock tool first: cargo build in sesync-lock ({})", path.display());
    path
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sesync-mailbox-live-{name}-{}", std::process::id()));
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
    panic!("team-server did not answer");
}

/// Join and approve one machine of the team, in its own config directory.
fn enrol(scoped: &str, base: &str, admin_config: &Path, config: &Path, machine: &str) {
    let svc = Service::new(PgStore::connect(scoped, MASTER).unwrap());
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    let code = code_at(&svc.space_secret(SPACE).unwrap(), now);
    let joined = team_join::join(base, SPACE, "alice", machine, &code, config).expect("join");
    team_cli::run_detailed(&Command::Approve {
        name: SPACE.into(), member: "alice".into(), machine: machine.into(),
        fingerprint: Some(joined.fingerprint.clone()),
    }, base, ADMIN_SECRET, &admin_config.to_path_buf()).expect("approve");
    team_join::check_approval(None, &config.to_path_buf(), SPACE).expect("the approval is picked up");
}

/// The machine's signed team list, fetched as the daemon fetches it and kept only if it is newer.
fn refresh_trust(base: &str, config: &Path) {
    let credential = team_join::load(&team_join::credential_path(&config.to_path_buf(), SPACE)).unwrap();
    let body = serde_json::json!({"space": SPACE, "machine": credential.machine});
    let reply: Value = ureq::post(&format!("{base}/list"))
        .set("Authorization", &format!("Bearer {}", credential.token))
        .send_json(body).expect("the list is served").into_json().unwrap();
    let hex = reply["signed_list"].as_str().expect("a signed list");
    let list: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    let admin = credential.admin_public.clone().expect("the join pinned the admin key");
    team_join::ratchet_list(&config.to_path_buf(), SPACE, &Trust::new(admin, list)).expect("the list ratchets");
}

fn registry_for(base: &str, config: &Path) -> Registry {
    Registry::new(&TeamConfig { url: base.to_string(), credential: team_join::credential_path(&config.to_path_buf(), SPACE) })
        .unwrap()
}

fn ledger_for(dir: &Path) -> Arc<Ledger> {
    std::fs::create_dir_all(dir).unwrap();
    Arc::new(Ledger::load(dir).unwrap())
}

/// Each live test starts its own team, target and fake pane. They share one Postgres and one port, so they run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// A started target and its viewer: the target pushes its summary and runs its check loop against `herdr`; `config_a`
/// is the viewer's config and `registry_a` its registry.
struct Pair {
    _server: Server,
    config_a: PathBuf,
    registry_a: Registry,
    herdr: Arc<PaneHerdr>,
    ledger: Arc<Ledger>,
    cancel: Cancel,
    /// The target's lock tool and folder, as its bridge uses them.
    locks: LockTools,
}

fn running_pair(name: &str) -> Option<Pair> {
    let Some((pg, bin)) = live() else { return None };
    let lock = lock_tool();
    let schema = format!("t_{name}");
    let mut client = postgres::Client::connect(&pg, postgres::NoTls).unwrap();
    client.batch_execute(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};")).unwrap();
    let scoped = format!("{pg}?options=-c%20search_path%3D{schema}");
    PgStore::connect(&scoped, MASTER).unwrap().migrate().unwrap();

    let dir = sandbox(name);
    let port = 22000 + (std::process::id() % 500) as u16;
    let (server, base) = start_server(&bin, port, &scoped, &dir);
    let config_b = dir.join("config-b");
    let config_a = dir.join("config-a");
    let admin_config_dir = dir.join("config-admin");
    team_cli::run_detailed(&Command::Create { name: SPACE.into(), members: vec!["alice".into()] },
        &base, ADMIN_SECRET, &admin_config_dir).expect("create the team");
    let admin_config = admin_config_dir.clone();
    enrol(&scoped, &base, &admin_config, &config_b, TARGET);
    enrol(&scoped, &base, &admin_config, &config_a, VIEWER);
    // Both machines hold the team's newest list before either seals anything, as the daemon's team step keeps it.
    refresh_trust(&base, &config_b);
    refresh_trust(&base, &config_a);

    // The target registers with its mailbox key, signed by its device key.
    let bridge_b = config_b.join("bridge");
    let device_b = sesync::device_keys::load_or_create(&config_b).unwrap();
    let device_b_box = *device_b.box_secret();
    let device_b_seed = *device_b.kem_seed().expect("the device has a KEM seed after load_or_create");
    let (kem_pub_b, kem_sig_b) = device_b.kem_registration(SPACE, TARGET).unwrap();
    let registry_b = registry_for(&base, &config_b);
    registry_b.register(&sesync_protocol::registry::RegisterRequest {
        space: SPACE.into(), machine: TARGET.into(), name: TARGET.into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
        reach_source: sesync_protocol::registry::ReachSource::Default, platform: "linux".into(),
        capabilities: vec!["sesync.mailbox.v1".into()], direct_endpoint: String::new(),
        box_pub: device_b.public_box().to_vec(),
        kem_pub: kem_pub_b,
        kem_sig: kem_sig_b,
        inbound_at: 0,
    }).expect("the target registers with its mailbox key");
    let registry_a = registry_for(&base, &config_a);
    let device_a = sesync::device_keys::load_or_create(&config_a).unwrap();
    registry_a.register(&sesync_protocol::registry::RegisterRequest {
        space: SPACE.into(), machine: VIEWER.into(), name: VIEWER.into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
        reach_source: sesync_protocol::registry::ReachSource::Default, platform: "linux".into(),
        capabilities: vec![], direct_endpoint: String::new(), box_pub: device_a.public_box().to_vec(),
        kem_pub: vec![], kem_sig: vec![], inbound_at: 0,
    }).expect("the viewer registers");

    // The target's summary and its check loop run as `bridge serve` runs them, against the same fake pane.
    let herdr = Arc::new(PaneHerdr::default());
    let catalog: Arc<dyn Catalog> = Arc::new(Conv(vec![conversation()]));
    let ledger = ledger_for(&bridge_b);
    let trust_b = team_join::trust_of(&team_join::load(&team_join::credential_path(&config_b, SPACE)).unwrap()).unwrap();
    let cancel = Cancel::default();
    let device_b = Arc::new(device_b);
    let pusher = Pusher::new(
        Arc::new(MachineSource {
            catalog: catalog.clone(), herdr: herdr.clone(), machine: TARGET.into(),
            reach: sesync_protocol::registry::Reach::OutboundOnly, ledger: ledger.clone(),
        }),
        Arc::new(TeamSealer { device: device_b.clone(), trust: Arc::new(trust_b), space: SPACE.into(), machine: TARGET.into() }),
        Arc::new(TeamSink { registry: registry_b.clone(), device: device_b, machine: TARGET.into() }),
    ).with_spacing(Duration::from_millis(200)).with_check_every(Duration::from_millis(200));
    let push_cancel = cancel.clone();
    std::thread::spawn(move || pusher.run(push_cancel));

    let locks = LockTools { sesync_lock: lock.clone(), lock_dir: dir.join("locks") };
    let checker = Checker {
        link: Arc::new(registry_b.clone()),
        trust: Arc::new(CredentialTrust { credential: team_join::credential_path(&config_b, SPACE) }),
        applier: Applier {
            keys: sesync::bridge::v3seal::MachineKeys::from_device(crypto_box::SecretKey::from_bytes(device_b_box), &device_b_seed),
            space: SPACE.into(),
            machine: TARGET.into(),
            ledger: ledger.clone(),
            ports: Ports {
                catalog: catalog.clone(),
                herdr: herdr.clone(),
                turns: Turns::default(),
                locks: locks.clone(),
            },
        },
        activity: Arc::new(PaneActivity { catalog: catalog.clone(), herdr: herdr.clone() }),
        inbound: Arc::new(ReachTracker::default()),
        timing: Timing { check: CHECK, busy: None, fast: Duration::from_secs(1), fast_window: Duration::ZERO },
    };
    let check_cancel = cancel.clone();
    std::thread::spawn(move || checker.run(check_cancel));

    Some(Pair { _server: server, config_a, registry_a, herdr: herdr.clone(), ledger: ledger.clone(), cancel: cancel.clone(), locks })
}

#[test]
fn a_queued_prompt_is_typed_once_into_its_pane_and_its_outcome_comes_back_in_the_summary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Pair { _server, config_a, registry_a, herdr, ledger, cancel, locks }) = running_pair("queue") else { return };
    // The viewer waits until the target's first summary is stored, then queues the prompt and waits for its outcome.
    let deadline = Instant::now() + Duration::from_secs(60);
    while registry_a.summary(TARGET).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the target never pushed a summary");
        std::thread::sleep(Duration::from_millis(200));
    }
    let queued_at = Instant::now();
    let first = queue::queue(&config_a, TARGET, &QueueArgs {
        text: "run the tests".into(), conversation: None, wait: Some(Duration::from_secs(120)),
    }).expect("the prompt queues");
    assert!(first.contains("finished it: sent"), "{first}");

    let typed = herdr.typed.lock().unwrap().clone();
    assert_eq!(typed.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(), ["run the tests"],
        "typed exactly once, into the pane the conversation runs in");
    let latency = typed[0].0.duration_since(queued_at);
    assert!(latency < CHECK * 2 + Duration::from_secs(4), "typed within one check interval, took {latency:?}");

    // Exactly once: the envelope is acked and gone, so later checks type nothing more.
    std::thread::sleep(CHECK * 3);
    assert_eq!(herdr.typed.lock().unwrap().len(), 1, "no second typing after more checks");

    // The pane is working on that prompt, under this bridge's own claim: the next one is a follow-up of the same turn.
    let second = queue::queue(&config_a, TARGET, &QueueArgs {
        text: "a second prompt".into(), conversation: None, wait: Some(Duration::from_secs(120)),
    }).expect("the second prompt queues");
    assert!(second.contains("finished it: sent"), "{second}");
    assert_eq!(herdr.typed.lock().unwrap().len(), 2, "typed once, behind the first");

    // Another harness's turn: once the agent is done and the claim is free, Claude Code takes the conversation.
    herdr.working.store(false, Ordering::Relaxed);
    let conv = conversation().lock_id();
    let deadline = Instant::now() + Duration::from_secs(60);
    while sesync::lock::holder_of(&locks.sesync_lock, Some(&locks.lock_dir), &conv).is_some() {
        assert!(Instant::now() < deadline, "the bridge keeps the claim after the agent's turn");
        std::thread::sleep(Duration::from_millis(200));
    }
    let claimed = sesync::lock::claim(&locks.sesync_lock, Some(&locks.lock_dir), &conv, "claude", std::process::id(), "t");
    assert!(matches!(claimed, sesync::lock::ClaimOutcome::Ran(())), "the conversation is free");
    let third = queue::queue(&config_a, TARGET, &QueueArgs {
        text: "a third prompt".into(), conversation: None, wait: Some(Duration::from_secs(120)),
    }).expect("the third prompt queues");
    assert!(third.contains("finished it: locked"), "{third}");
    assert_eq!(herdr.typed.lock().unwrap().len(), 2, "a turn another harness holds is not typed over");

    // The outcomes are in the target's ledger and in its summary, which the viewer read.
    let (outcomes, _) = ledger.snapshot();
    assert_eq!(outcomes.iter().map(|o| o.outcome.as_str()).collect::<Vec<_>>(), ["sent", "sent", "locked"]);
    cancel.cancel();
}

/// A saved machine as the Machines tab reads it: the tab lists its conversations from the bridge's answer, so only
/// the name matters here.
fn saved_machine(name: &str) -> Machine {
    Machine {
        name: name.into(),
        endpoint: format!("ws://{name}:6768"),
        device_token: "t".into(),
        public_key_b64: "k".into(),
        grant_device_id: None,
        local_endpoint: None,
        reach: None,
        saved_in: None,
    }
}

/// The TUI end to end: the Machines tab's `p` on the target's conversation takes a prompt typed in the terminal, the
/// worker queues it through the team server, and the target types it once into the conversation's pane.
#[test]
fn a_prompt_typed_in_the_tui_is_queued_and_typed_once_into_its_pane() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Pair { _server, config_a, registry_a, herdr, cancel, .. }) = running_pair("tui") else { return };
    let deadline = Instant::now() + Duration::from_secs(60);
    while registry_a.summary(TARGET).unwrap().is_none() {
        assert!(Instant::now() < deadline, "the target never pushed a summary");
        std::thread::sleep(Duration::from_millis(200));
    }

    // The viewer's TUI. The Machines tab lists the target's conversation from its bridge's answer.
    let sb = sandbox("tui-app");
    let mut app = App::new(Roots::under(&sb, sb.join("no-sesync-conv")), State::default(),
        sb.join("locks"), sb.join("no-sesync_lock"));
    app.set_config_dir(config_a.clone());
    app.apply_machine_updates(vec![
        Update::Saved(Ok(vec![saved_machine(TARGET)])),
        Update::Answer { name: TARGET.into(), result: Ok(json!({ "worktrees": [{
            "worktreeId": conversation().worktree_id(), "displayName": "Alpha work",
            "agents": [{ "state": "waiting" }], "conversationAgent": "omp", "path": "/work/alpha/session.jsonl",
        }] })) },
    ]);
    let now = Instant::now();
    app.handle(Ev::Tab, now);
    app.handle(Ev::Tab, now);
    assert_eq!(app.view(), View::Machines);
    app.handle(Ev::Char('p'), now);
    assert_eq!(app.mode(), Mode::QueuePrompt, "p on a selected conversation opens the prompt line");
    for c in "run the tests".chars() {
        app.handle(Ev::Char(c), now);
    }
    app.handle(Ev::Enter, now);
    assert_eq!(app.mode(), Mode::Browse, "enter hands the prompt to the worker and returns to browsing");

    // The worker queues it; its answer is applied between frames.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        app.apply_queued_prompt();
        if app.status().starts_with("queued for") {
            break;
        }
        assert!(Instant::now() < deadline, "the prompt never queued: {}", app.status());
        std::thread::sleep(Duration::from_millis(50));
    }

    // The target types it once, into the pane the conversation runs in.
    let deadline = Instant::now() + Duration::from_secs(60);
    while herdr.typed.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the target never typed the prompt");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(CHECK * 3);
    let typed = herdr.typed.lock().unwrap().clone();
    assert_eq!(typed.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(), ["run the tests"],
        "typed exactly once, with the text typed in the TUI");
    cancel.cancel();
    let _ = std::fs::remove_dir_all(&sb);
}
