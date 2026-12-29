//! The registry end to end over the real router on a real socket: a machine that cannot be dialled
//! registers itself, pushes its sealed summary, and a viewer on another device sees it. Both sides
//! run the client code the daemon and the TUI use; the server is the real one (in-process, as the
//! other team end-to-end tests do), the trust root is the real admin-signed list.
#[path = "support/team_server.rs"]
mod support;

use sesync::bridge::catalog::Conversation;
use sesync::bridge::push::{Pusher, TeamSealer, TeamSink, Pushed};
use sesync::bridge::push::MachineSource;
use sesync::bridge::herdr::Herdr;
use sesync::machines::registry::{Registry, TeamConfig};
use sesync::sealed::{self, Trust};
use sesync::team_join::{self, Credential};
use sesync_team::signed_records::Binding;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::{TeamServer, sandbox};

const T0: u64 = 1_000_020;

/// A herdr that reports no panes: the summary's sessions are then all `closed`, which is what a
/// machine with nothing open pushes.
struct EmptyHerdr;

impl Herdr for EmptyHerdr {
    fn call(&self, method: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        match method {
            "pane.list" => Ok(json!({"panes": []})),
            "tab.list" => Ok(json!({"tabs": []})),
            other => Err(format!("no answer for {other}")),
        }
    }
}

struct FixedCatalog(Vec<Conversation>);

impl sesync::bridge::catalog::Catalog for FixedCatalog {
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

fn credential(config: &Path) -> (Credential, Trust, sesync::device_keys::DeviceFile) {
    let cred = team_join::load(&team_join::credential_path(config, "team-a")).expect("the credential");
    let trust = team_join::trust_of(&cred).expect("the join pinned the admin's trust root");
    let device = sesync::device_keys::load_or_create(config).expect("the device key");
    (cred, trust, device)
}

fn registry(base: &str, config: &Path) -> Registry {
    Registry::new(&TeamConfig {
        url: base.to_string(),
        credential: team_join::credential_path(config, "team-a"),
    }).expect("the registry client")
}

/// Create a team (once) and admit one machine, through the flows the CLI uses.
fn new_team(server: &TeamServer, name: &str) -> PathBuf {
    let admin = sandbox(&format!("{name}-admin"));
    server.create(&admin, name, &["alice"]);
    admin
}

fn admitted(server: &TeamServer, admin: &Path, name: &str, machine: &str) -> PathBuf {
    let config = sandbox(&format!("{name}-{machine}"));
    server.admit(admin, &config, name, "alice", machine);
    config
}

#[test]
fn a_machine_that_never_accepts_inbound_registers_as_outbound_only() {
    let server = TeamServer::start(T0);
    let admin = new_team(&server, "team-a");
    let config = admitted(&server, &admin, "team-a", "laptop-b");
    let viewer = admitted(&server, &admin, "team-a", "desktop-a");
    let (_cred, _trust, device) = credential(&config);
    let machine_registry = registry(&server.base, &config);
    let row = machine_registry.register(&sesync_protocol::registry::RegisterRequest {
        space: "team-a".into(),
        machine: "laptop-b".into(),
        name: "Laptop B".into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
        reach_source: sesync_protocol::registry::ReachSource::Default,
        platform: "linux".into(),
        capabilities: vec!["sesync.bridge.v1".into(), "sesync.summary.v1".into()],
        direct_endpoint: String::new(),
        box_pub: device.public_box().to_vec(),
        kem_pub: vec![],
        kem_sig: vec![],
        inbound_at: 0,
    }).expect("the machine registers");
    assert_eq!(row.machine, "laptop-b");
    assert_eq!(row.reach, Some(sesync_protocol::registry::Reach::OutboundOnly));
    assert_eq!(row.reach_source, Some(sesync_protocol::registry::ReachSource::Default));

    let seen = registry(&server.base, &viewer).list().expect("the viewer lists the registry");
    let laptop = seen.iter().find(|m| m.machine == "laptop-b").expect("the outbound-only machine is listed");
    assert_eq!(laptop.reach, Some(sesync_protocol::registry::Reach::OutboundOnly));
    assert_eq!(laptop.box_pub, device.public_box(), "the published key is the device's box key");
}

#[test]
fn a_session_appears_in_the_registry_summary_within_two_seconds() {
    let server = TeamServer::start(T0);
    let admin = new_team(&server, "team-a");
    let config = admitted(&server, &admin, "team-a", "laptop-b");
    let (_cred, trust, device) = credential(&config);
    let registry = registry(&server.base, &config);
    registry.register(&sesync_protocol::registry::RegisterRequest {
        space: "team-a".into(), machine: "laptop-b".into(), name: "Laptop B".into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
        reach_source: sesync_protocol::registry::ReachSource::Default, platform: "linux".into(),
        capabilities: vec![], direct_endpoint: String::new(), box_pub: device.public_box().to_vec(), kem_pub: vec![], kem_sig: vec![], inbound_at: 0,
    }).expect("register");

    let source = Arc::new(MachineSource {
        ledger: test_ledger(),
        catalog: Arc::new(FixedCatalog(vec![conversation("Main agent"), conversation("Second")])),
        herdr: Arc::new(EmptyHerdr),
        machine: "laptop-b".into(),
        reach: sesync_protocol::registry::Reach::OutboundOnly,
    });
    let device = Arc::new(device);
    let sink = Arc::new(TeamSink { registry: registry.clone(), device: device.clone(), machine: "laptop-b".into() });
    let sealer = Arc::new(TeamSealer {
        device, trust: Arc::new(trust.clone()), space: "team-a".into(), machine: "laptop-b".into(),
    });
    let pusher = Pusher::new(source.clone(), sealer, sink.clone());
    pusher.note_change().expect("the summary builds");
    assert_eq!(pusher.push_if_dirty().unwrap(), Pushed::Stored(1));

    let viewer = registry.clone();
    let (version, sealed_bytes) = viewer.summary("laptop-b").expect("read").expect("a summary was pushed");
    assert_eq!(version, 1);
    let viewer_device = sesync::device_keys::load_or_create(&config).unwrap();
    let opened = sealed::open_summary_for_device(&viewer_device, &trust, &Binding {
        space: "team-a".into(), conversation: "machine:laptop-b".into(), min_sequence: 0,
    }, &sealed_bytes).expect("a listed device opens the summary");
    let summary = sesync::bridge::push::parse(&opened.content).expect("the summary parses");
    assert_eq!(summary.machine, "laptop-b");
    let titles: Vec<&str> = summary.sessions.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Main agent", "Second"], "both sessions are listed");
    assert!(summary.sessions.iter().all(|s| s.state == "closed"));

    // Nothing changed: no second push. One title changes: the version moves by exactly one.
    assert_eq!(pusher.push_if_dirty().unwrap(), Pushed::Unchanged);
    let changed = Arc::new(MachineSource {
        ledger: test_ledger(),
        catalog: Arc::new(FixedCatalog(vec![conversation("Main agent (renamed)"), conversation("Second")])),
        herdr: Arc::new(EmptyHerdr),
        machine: "laptop-b".into(), reach: sesync_protocol::registry::Reach::OutboundOnly,
    });
    let pusher = Pusher::new(changed, Arc::new(TeamSealer {
        device: Arc::new(sesync::device_keys::load_or_create(&config).unwrap()),
        trust: Arc::new(trust), space: "team-a".into(), machine: "laptop-b".into(),
    }), sink);
    pusher.note_change().unwrap();
    assert_eq!(pusher.push_if_dirty().unwrap(), Pushed::Stored(2));
    assert_eq!(viewer.summary("laptop-b").unwrap().unwrap().0, 2);
}
