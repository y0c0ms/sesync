//! The SR2 migration on a real team server: records written before the upgrade are read, a close is refused while
//! one is left, `sesync team reseal` re-seals them as SR3 and reads back the same text, the close then succeeds,
//! and a classical SR2 write is refused by the server with 426. A real team-server runs in-process over a socket
//! (support/team_server.rs), and the calls go through the client code the CLI and the daemon use.
#[path = "support/team_server.rs"]
mod support;

use sesync::device_keys::load_or_create;
use sesync::sealed::Trust;
use sesync::team_cli::Command;
use sesync::team_join::{self, credential_path, trust_of};
use sesync::team_push::{HttpTeam, PushError, TeamRemote};
use sesync::team_reseal::run_for_team;
use sesync::team_watch::TeamWatch;
use sesync_team::session_keys::{seal_session_bound, session_aad, wrap_for, DataKey};
use sesync_team::signed_records::seal_sr2_record;
use std::collections::BTreeMap;
use std::path::Path;
use support::{sandbox, TeamServer, ADMIN_TOKEN};

const T0: u64 = 1_000_020;

/// A record in the classical SR2 container, as a machine wrote every session before the upgrade.
fn sr2_record(cfg: &Path, trust: &Trust, conv: &str, sequence: u64, text: &[u8]) -> Vec<u8> {
    let writer = load_or_create(cfg).unwrap();
    let key = DataKey::random();
    let mut framed = vec![0x00u8];
    framed.extend_from_slice(text);
    let body = seal_session_bound(&key, &session_aad("personal", conv, sequence), &framed).unwrap();
    let wraps = wrap_for(&key, &trust.verifier().unwrap().box_keys()).unwrap();
    let mut payload = (wraps.len() as u32).to_be_bytes().to_vec();
    for w in &wraps {
        payload.extend_from_slice(&(w.device.len() as u32).to_be_bytes());
        payload.extend_from_slice(&w.device);
        payload.extend_from_slice(&(w.sealed.len() as u32).to_be_bytes());
        payload.extend_from_slice(&w.sealed);
    }
    payload.extend_from_slice(&body);
    seal_sr2_record(&writer.device().unwrap(), trust.version().unwrap(), sequence, "personal", conv, &payload).unwrap()
}

/// Store `bytes` for `conv` under a lease, as a machine's push does, with the classical or the post-quantum
/// container chosen by the caller.
fn store(remote: &HttpTeam, conv: &str, bytes: impl Fn(u64) -> Vec<u8>) -> Result<(), PushError> {
    let version = remote.acquire("personal", conv)?;
    let result = remote.put("personal", conv, version, &bytes(version));
    remote.release("personal", conv)?;
    result
}

fn pulled_texts(srv: &TeamServer, cfg: &Path) -> BTreeMap<String, Vec<u8>> {
    let cred = team_join::load(&credential_path(cfg, "personal")).unwrap();
    let watch = TeamWatch {
        base: srv.base.clone(),
        token: cred.token.clone(),
        machine: cred.machine.clone(),
        space: "personal".to_string(),
        device: load_or_create(cfg).unwrap(),
        trust: trust_of(&cred),
    };
    watch.pull_all(&BTreeMap::new()).shown.into_iter().map(|r| (r.conversation, r.text)).collect()
}

#[test]
fn sr2_records_are_read_resealed_as_sr3_then_the_team_closes_on_the_real_server() {
    let srv = TeamServer::start(T0);
    let admin = sandbox("rs-admin");
    let cfg = sandbox("rs-member");
    srv.create(&admin, "personal", &["alice"]);
    srv.admit(&admin, &cfg, "personal", "alice", "laptop");
    let cred = team_join::load(&credential_path(&cfg, "personal")).unwrap();
    let trust = trust_of(&cred).unwrap();
    let remote = HttpTeam { base: srv.base.clone(), token: cred.token.clone(), machine: cred.machine.clone() };
    store(&remote, "ses_a", |v| sr2_record(&cfg, &trust, "ses_a", v, b"alpha text")).unwrap();
    store(&remote, "ses_b", |v| sr2_record(&cfg, &trust, "ses_b", v, b"beta text")).unwrap();

    // Before the migration the SR2 records still read: existing team data is not lost.
    let before = pulled_texts(&srv, &cfg);
    assert_eq!(before.get("ses_a").map(Vec::as_slice), Some(&b"alpha text"[..]));
    assert_eq!(before.get("ses_b").map(Vec::as_slice), Some(&b"beta text"[..]));

    // The close is refused while an SR2 record is left, and the refusal names it.
    let early = sesync::team_cli::run(&Command::CloseSr2 { name: "personal".into() }, &srv.base, ADMIN_TOKEN, &admin);
    assert!(matches!(&early, Err(e) if e.contains("ses_a") && e.contains("still SR2")), "{early:?}");

    // A dry run counts without writing.
    let dry = run_for_team(&cfg, Some(&srv.base), "personal", true).unwrap();
    assert!(dry.contains("2 would re-seal as SR3") && dry.contains("Dry run"), "{dry}");

    let report = run_for_team(&cfg, Some(&srv.base), "personal", false).unwrap();
    assert!(report.contains("2 re-sealed as SR3") && report.contains("Every record of this team is SR3"), "{report}");

    // The same text reads back, now from SR3 records.
    let after = pulled_texts(&srv, &cfg);
    assert_eq!(after, before, "the migration keeps every session's text");

    // A second run is a no-op.
    let again = run_for_team(&cfg, Some(&srv.base), "personal", false).unwrap();
    assert!(again.contains("2 already SR3") && again.contains("0 re-sealed as SR3"), "{again}");

    let closed = sesync::team_cli::run(&Command::CloseSr2 { name: "personal".into() }, &srv.base, ADMIN_TOKEN, &admin)
        .unwrap();
    assert!(closed.contains("closed SR2"), "{closed}");

    // After the close the server refuses a classical write, and says to upgrade.
    let refused = store(&remote, "ses_c", |v| sr2_record(&cfg, &trust, "ses_c", v, b"late classical text"));
    assert!(matches!(&refused, Err(PushError::Refused(m)) if m.contains("426")), "{refused:?}");
    assert!(!pulled_texts(&srv, &cfg).contains_key("ses_c"), "nothing classical was stored");
}
