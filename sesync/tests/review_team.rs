//! The team client against a server that replays, replaces or withholds, and turn-taking over files that cannot be
//! read or that change while they are read.

#[path = "support/stub_http.rs"]
mod stub_http;
#[path = "support/team_server.rs"]
mod team_server;

use serde_json::json;
use sesync::harness::Locations;
use sesync::state::{Mirror, Source, State};
use sesync::team_cli::Command;
use sesync::team_join::{self, Credential};
use sesync::turn::promote_changed;
use sesync_team::membership::{device_entry, Device, MemberList};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use team_server::{sandbox, TeamServer, ADMIN_TOKEN};

const T0: u64 = 1_000_020;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn credential(server: &str, token: &str) -> Credential {
    Credential {
        space: "personal".into(),
        member: "alice".into(),
        machine: "box".into(),
        token: token.into(),
        admin_public: None,
        signed_list: None,
        list_version: None,
        server: Some(server.into()),
    }
}

#[test]
fn a_credential_with_text_that_is_not_hex_is_refused_without_a_panic() {
    let dir = sandbox("hex");
    let path = team_join::credential_path(&dir, "personal");
    team_join::save(&path, &credential("http://127.0.0.1:1", "a|b|c|d")).unwrap();
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("admin=aéa\n");
    fs::write(&path, text).unwrap();
    assert!(team_join::load(&path).unwrap_err().contains("damaged"));
}

#[test]
fn an_admin_command_on_a_machine_without_the_key_creates_none() {
    let dir = sandbox("no-admin");
    let e = sesync::team_cli::run(
        &Command::Roster { name: "t".into() },
        "http://127.0.0.1:1",
        ADMIN_TOKEN,
        &dir,
    )
    .unwrap_err();
    assert!(e.contains("no admin key"), "{e}");
    assert!(!sesync::team_cli::has_admin_key(&dir));
}

#[test]
fn a_replayed_member_list_is_never_signed_over() {
    let server = TeamServer::start(T0);
    let (admin, one, two) = (sandbox("floor-admin"), sandbox("floor-one"), sandbox("floor-two"));
    server.create(&admin, "t", &["alice"]);
    server.admit(&admin, &one, "t", "alice", "one");
    let with_one = server
        .state
        .service
        .lock()
        .unwrap()
        .load_trust_list_for_test("t")
        .unwrap();
    let revoke = Command::Revoke {
        name: "t".into(),
        member: "alice".into(),
        machine: "one".into(),
    };
    sesync::team_cli::run(&revoke, &server.base, ADMIN_TOKEN, &admin).unwrap();
    // The server goes back to the list that still names the revoked device.
    server
        .state
        .service
        .lock()
        .unwrap()
        .store_trust_list("t", &with_one)
        .unwrap();
    server.set_now(T0 + 90);
    team_join::join(&server.base, "t", "alice", "two", &server.code("t"), &two).unwrap();
    let approve = Command::Approve {
        name: "t".into(),
        member: "alice".into(),
        machine: "two".into(),
        fingerprint: None,
    };
    let e = sesync::team_cli::run(&approve, &server.base, ADMIN_TOKEN, &admin).unwrap_err();
    assert!(e.contains("Nothing was signed"), "{e}");
    assert_eq!(
        server
            .state
            .service
            .lock()
            .unwrap()
            .load_trust_list_for_test("t")
            .unwrap(),
        with_one
    );
}

#[test]
fn joining_again_keeps_the_pinned_admin_key() {
    let (first, second) = (TeamServer::start(T0), TeamServer::start(T0));
    let device = sandbox("pin-device");
    first.create(&sandbox("pin-admin-a"), "t", &["alice"]);
    second.create(&sandbox("pin-admin-b"), "t", &["alice"]);
    let path = first.join(&device, "t", "alice", "box");
    let held = fs::read(&path).unwrap();
    let e = team_join::join(&second.base, "t", "alice", "box", &second.code("t"), &device).unwrap_err();
    assert!(e.contains("another admin key"), "{e}");
    assert_eq!(fs::read(&path).unwrap(), held, "the credential is as it was");
}

#[test]
fn a_renewal_does_not_write_over_a_join_made_while_it_waited() {
    let dir = sandbox("renew-join");
    let path = team_join::credential_path(&dir, "personal");
    let rejoined = path.clone();
    let base = stub_http::serve(move |_, _| {
        let mut c = team_join::load(&rejoined).unwrap();
        c.token = "joined-again".into();
        team_join::save(&rejoined, &c).unwrap();
        (200, json!({"token": "renewed-old"}))
    });
    team_join::save(&path, &credential(&base, "old")).unwrap();
    team_join::renew(None, &dir, "personal").unwrap();
    assert_eq!(team_join::load(&path).unwrap().token, "joined-again");
}

#[test]
fn an_approval_does_not_bring_back_a_team_left_while_it_waited() {
    let dir = sandbox("approve-leave");
    let path = team_join::credential_path(&dir, "personal");
    let admin = Device::generate();
    let list = MemberList::new(2, vec![device_entry(&admin)])
        .for_space("personal")
        .sign(&admin);
    let (signed, leaving) = (hex(&list.to_bytes()), dir.clone());
    let base = stub_http::serve(move |_, _| {
        team_join::leave(&leaving, "personal").unwrap();
        (200, json!({"signed_list": signed}))
    });
    let mut waiting = credential(&base, "a|b|c|d");
    waiting.admin_public = Some(admin.public_key().to_vec());
    team_join::save(&path, &waiting).unwrap();
    team_join::check_approval(None, &dir, "personal").unwrap();
    assert!(!path.exists(), "the team that was left stays left");
}

#[test]
fn of_two_sources_with_one_conversation_id_the_one_turned_to_last_holds_it() {
    let mut state = State::default();
    // Sources adopted again from released copies carry the id by their file name.
    for i in 0..20 {
        let key = format!("/s/{i}/2026_abc.jsonl");
        state.sources.insert(key.clone(), Source::new("omp", &key));
    }
    let mut turned = Source::new("claude", "/c/other.jsonl");
    turned.conv = "abc".into();
    turned.turn_at = 100.0;
    state.sources.insert("/c/other.jsonl".into(), turned);
    assert_eq!(state.key_of_team_id("abc").as_deref(), Some("/c/other.jsonl"));
}

#[test]
fn a_forks_title_is_written_where_it_is_read() {
    let journal = concat!(
        r#"{"type":"session","id":"old","timestamp":"2026-01-01T00:00:00.000Z"}"#,
        "\n",
        r#"{"type":"message","id":"a1","parentId":null,"message":{"role":"user","content":"kept branch"}}"#,
        "\n",
        r#"{"type":"message","id":"a2","parentId":null,"message":{"role":"user","content":"left branch"}}"#,
        "\n",
        r#"{"type":"model_usage","id":"mu","parentId":"a2","activeLeafId":"a1"}"#,
        "\n",
    );
    let forked = sesync::team_import::fork_journal(journal.as_bytes(), "new", "Foo (mine, forked)").unwrap();
    let text = String::from_utf8(forked.clone()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        sesync::harness::journal::omp_title_from_lines(&lines).0,
        "Foo (mine, forked)"
    );
    let last: serde_json::Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert_eq!(last["parentId"], "a1", "the fork goes on where the original stood");
}

/// An omp source with one Claude copy whose bytes are not the ones sesync wrote.
fn answered(dir: &Path) -> (State, PathBuf, PathBuf) {
    let (source, copy) = (dir.join("2026_s.jsonl"), dir.join("copy.jsonl"));
    fs::write(&source, "{\"type\":\"message\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"q\"}}\n").unwrap();
    fs::write(&copy, "{\"type\":\"user\",\"timestamp\":\"2026-01-02T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"answer\"}}\n").unwrap();
    let mut src = Source::new("omp", &source.display().to_string());
    src.mirrors.insert(
        "claude".into(),
        Mirror {
            target: "claude".into(),
            path: copy.display().to_string(),
            installed_hash: "written".into(),
            ..Default::default()
        },
    );
    let mut state = State::default();
    state.sources.insert(source.display().to_string(), src);
    (state, source, copy)
}

fn real_prompts(fmt: &str, key: &str) -> Option<f64> {
    sesync::harness::get(fmt)?.newest_prompt(Locations::default().of(fmt), key)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_copy_that_cannot_be_read_is_looked_at_again() {
    let dir = sandbox("unread-copy");
    let (mut state, _, copy) = answered(&dir);
    set_mode(&copy, 0o000);
    assert!(promote_changed(&mut state, &Default::default(), &real_prompts).is_empty());
    set_mode(&copy, 0o600);
    assert_eq!(
        promote_changed(&mut state, &Default::default(), &real_prompts),
        [copy.display().to_string()]
    );
}

#[cfg(unix)]
#[test]
fn a_source_that_cannot_be_read_keeps_its_place() {
    let dir = sandbox("unread-source");
    let (mut state, source, copy) = answered(&dir);
    set_mode(&source, 0o000);
    assert!(promote_changed(&mut state, &Default::default(), &real_prompts).is_empty());
    set_mode(&source, 0o600);
    assert_eq!(
        promote_changed(&mut state, &Default::default(), &real_prompts),
        [copy.display().to_string()]
    );
}

#[test]
fn an_answer_typed_while_the_copy_is_checked_is_found_at_the_next_pass() {
    let dir = sandbox("typed-during");
    let (mut state, _, copy) = answered(&dir);
    let asked = Cell::new(0);
    let prompts = |fmt: &str, _: &str| {
        if fmt != "claude" {
            return Some(100.0);
        }
        asked.set(asked.get() + 1);
        if asked.get() == 1 {
            // Read before the answer landed; it lands right after.
            let mut text = fs::read_to_string(&copy).unwrap();
            text.push_str("typed now\n");
            fs::write(&copy, text).unwrap();
            return Some(100.0);
        }
        Some(200.0)
    };
    assert!(promote_changed(&mut state, &Default::default(), &prompts).is_empty());
    assert_eq!(
        promote_changed(&mut state, &Default::default(), &prompts),
        [copy.display().to_string()]
    );
}
