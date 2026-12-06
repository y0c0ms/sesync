//! `sesync team reseal`: the SR2 records of a team re-sealed as SR3, against a fake server that counts leases and
//! writes. Every record is opened by a listed member device, and written only under its lease.
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use sesync::device_keys::{load_or_create, DeviceFile};
use sesync::sealed::{open_for_device, Trust};
use sesync::team_push::{PushError, TeamRemote};
use sesync::team_reseal::{render, reseal_team};
use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::session_keys::{seal_session_bound, session_aad, wrap_for, DataKey};
use sesync_team::signed_records::{seal_sr2_record, Binding, Format};

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-reseal-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn team_device(d: &DeviceFile) -> Device {
    d.device().unwrap()
}

fn trust(admin: &Device, members: &[&DeviceFile]) -> Trust {
    let entries = members.iter().map(|d| device_entry(&team_device(d))).collect();
    Trust::new(admin.public_key(), MemberList::new(1, entries).sign(admin).to_bytes())
}

fn expect(conv: &str) -> Binding {
    Binding { space: "personal".into(), conversation: conv.into(), min_sequence: 0 }
}

/// A record in the classical SR2 container, as the team held them before this change: the data key wrapped to
/// each listed device's box key, then the session body.
fn sr2(writer: &DeviceFile, t: &Trust, conv: &str, text: &[u8]) -> Vec<u8> {
    let key = DataKey::random();
    let mut framed = vec![0x00u8];
    framed.extend_from_slice(text);
    let body = seal_session_bound(&key, &session_aad("personal", conv, 1), &framed).unwrap();
    let wraps = wrap_for(&key, &t.verifier().unwrap().box_keys()).unwrap();
    let mut payload = (wraps.len() as u32).to_be_bytes().to_vec();
    for w in &wraps {
        payload.extend_from_slice(&(w.device.len() as u32).to_be_bytes());
        payload.extend_from_slice(&w.device);
        payload.extend_from_slice(&(w.sealed.len() as u32).to_be_bytes());
        payload.extend_from_slice(&w.sealed);
    }
    payload.extend_from_slice(&body);
    seal_sr2_record(&team_device(writer), t.version().unwrap(), 1, "personal", conv, &payload).unwrap()
}

/// The fake team server: a record per conversation, a lease per conversation, and counts of what was asked.
#[derive(Default)]
struct Server {
    records: RefCell<BTreeMap<String, Vec<u8>>>,
    held: RefCell<Vec<String>>,
    refuse_put: RefCell<Vec<String>>,
    version: Cell<u64>,
    acquired: Cell<usize>,
    released: Cell<usize>,
    writes: Cell<usize>,
}

impl TeamRemote for Server {
    fn acquire(&self, _space: &str, conv: &str) -> Result<u64, PushError> {
        if self.held.borrow().iter().any(|c| c == conv) {
            return Err(PushError::Held);
        }
        self.acquired.set(self.acquired.get() + 1);
        self.version.set(self.version.get() + 1);
        Ok(self.version.get())
    }

    fn put(&self, _space: &str, conv: &str, _version: u64, bytes: &[u8]) -> Result<(), PushError> {
        if self.refuse_put.borrow().iter().any(|c| c == conv) {
            return Err(PushError::Refused("server refused (500)".into()));
        }
        self.writes.set(self.writes.get() + 1);
        self.records.borrow_mut().insert(conv.to_string(), bytes.to_vec());
        Ok(())
    }

    fn release(&self, _space: &str, _conv: &str) -> Result<(), PushError> {
        self.released.set(self.released.get() + 1);
        Ok(())
    }

    fn stored(&self, _space: &str, conv: &str) -> Result<Option<Vec<u8>>, PushError> {
        Ok(self.records.borrow().get(conv).cloned())
    }
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn every_sr2_record_is_resealed_as_sr3_and_opens_to_the_same_text() {
    let w = dir("a-w"); let r = dir("a-r");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let reader = load_or_create(&r).unwrap();
    let t = trust(&admin, &[&writer, &reader]);
    let server = Server::default();
    server.records.borrow_mut().insert("ses_a".into(), sr2(&writer, &t, "ses_a", b"alpha text"));
    server.records.borrow_mut().insert("ses_b".into(), sr2(&reader, &t, "ses_b", b"beta text"));

    let report = reseal_team(&server, "personal", &ids(&["ses_a", "ses_b"]), &writer, &t, false);
    assert_eq!(report.resealed, 2, "{report:?}");
    assert!(report.complete());
    assert_eq!(server.writes.get(), 2);
    assert_eq!(server.acquired.get(), server.released.get(), "every lease is given back");

    for (conv, text) in [("ses_a", &b"alpha text"[..]), ("ses_b", &b"beta text"[..])] {
        let stored = server.records.borrow()[conv].clone();
        assert_eq!(sesync_team::signed_records::format_of(&stored), Some(Format::Sr3), "{conv} is SR3 now");
        let opened = open_for_device(&reader, &t, &expect(conv), &stored).unwrap();
        assert_eq!(opened.content, text.to_vec(), "the session text is unchanged");
        assert_eq!(opened.format, Format::Sr3);
    }
    for d in [&w, &r] { let _ = std::fs::remove_dir_all(d); }
}

#[test]
fn a_second_run_finds_nothing_to_do_and_writes_nothing() {
    let w = dir("b-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust(&admin, &[&writer]);
    let server = Server::default();
    server.records.borrow_mut().insert("ses_a".into(), sr2(&writer, &t, "ses_a", b"alpha"));
    reseal_team(&server, "personal", &ids(&["ses_a"]), &writer, &t, false);
    let writes_before = server.writes.get();
    let leases_before = server.acquired.get();

    let again = reseal_team(&server, "personal", &ids(&["ses_a"]), &writer, &t, false);
    assert_eq!(again.already_sr3, 1);
    assert_eq!(again.resealed, 0);
    assert_eq!(server.writes.get(), writes_before, "an SR3 record is not written again");
    assert_eq!(server.acquired.get(), leases_before, "and takes no lease");
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn a_dry_run_reads_every_record_and_writes_nothing() {
    let w = dir("c-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust(&admin, &[&writer]);
    let server = Server::default();
    let before = sr2(&writer, &t, "ses_a", b"alpha");
    server.records.borrow_mut().insert("ses_a".into(), before.clone());

    let report = reseal_team(&server, "personal", &ids(&["ses_a"]), &writer, &t, true);
    assert!(report.dry_run);
    assert_eq!(report.resealed, 1, "the record that would be re-sealed is counted");
    assert_eq!(server.writes.get(), 0);
    assert_eq!(server.acquired.get(), 0, "a dry run takes no lease");
    assert_eq!(server.records.borrow()["ses_a"], before, "the record is untouched");
    assert!(render("personal", &report).contains("Dry run: nothing was written."));
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn a_conversation_another_machine_holds_is_busy_and_the_rest_still_run() {
    let w = dir("d-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust(&admin, &[&writer]);
    let server = Server::default();
    server.records.borrow_mut().insert("ses_held".into(), sr2(&writer, &t, "ses_held", b"h"));
    server.records.borrow_mut().insert("ses_free".into(), sr2(&writer, &t, "ses_free", b"f"));
    server.held.borrow_mut().push("ses_held".into());

    let report = reseal_team(&server, "personal", &ids(&["ses_held", "ses_free"]), &writer, &t, false);
    assert_eq!(report.busy, ids(&["ses_held"]));
    assert_eq!(report.resealed, 1);
    assert!(!report.complete(), "a busy record means the run is not finished");
    assert_eq!(sesync_team::signed_records::format_of(&server.records.borrow()["ses_held"]), Some(Format::Sr2));
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn a_record_this_machine_cannot_open_is_listed_and_left_as_it_is() {
    let w = dir("e-w"); let other = dir("e-o");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let stranger = load_or_create(&other).unwrap();
    // The record is wrapped to the stranger and the admin only; this machine is not listed in its list.
    let t_sealed = trust(&admin, &[&stranger]);
    let t = trust(&admin, &[&writer]);
    let server = Server::default();
    server.records.borrow_mut().insert("ses_x".into(), sr2(&stranger, &t_sealed, "ses_x", b"x"));
    let before = server.records.borrow()["ses_x"].clone();

    let report = reseal_team(&server, "personal", &ids(&["ses_x"]), &writer, &t, false);
    assert_eq!(report.unreadable.len(), 1, "{report:?}");
    assert_eq!(report.unreadable[0].0, "ses_x");
    assert_eq!(server.records.borrow()["ses_x"], before, "an unreadable record is not overwritten");
    assert!(!report.complete());
    for d in [&w, &other] { let _ = std::fs::remove_dir_all(d); }
}

#[test]
fn a_refused_write_is_reported_releases_its_lease_and_the_next_run_finishes() {
    let w = dir("f-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust(&admin, &[&writer]);
    let server = Server::default();
    server.records.borrow_mut().insert("ses_a".into(), sr2(&writer, &t, "ses_a", b"a"));
    server.records.borrow_mut().insert("ses_b".into(), sr2(&writer, &t, "ses_b", b"b"));
    server.refuse_put.borrow_mut().push("ses_a".into());

    let first = reseal_team(&server, "personal", &ids(&["ses_a", "ses_b"]), &writer, &t, false);
    assert_eq!(first.failed.len(), 1);
    assert_eq!(first.failed[0].0, "ses_a");
    assert_eq!(first.resealed, 1);
    assert_eq!(server.acquired.get(), server.released.get(), "a failed write still gives the lease back");

    server.refuse_put.borrow_mut().clear();
    let second = reseal_team(&server, "personal", &ids(&["ses_a", "ses_b"]), &writer, &t, false);
    assert_eq!(second.resealed, 1, "only the failed record is left to do");
    assert_eq!(second.already_sr3, 1);
    assert!(second.complete());
    let _ = std::fs::remove_dir_all(&w);
}
