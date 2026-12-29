//! When the database is down, a valid member must see "service unavailable" (503), never
//! "no such space" (404) or "not a member" (403). Those answers would make a client believe
//! its data is gone when only the database is unreachable.

#[path = "common/mod.rs"]
mod common;

use sesync_team::http::{self, EnrolBody, LeaseBody};
use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::service::{Service, ServiceError};
use sesync_team::totp::code_at;

use common::{Faults, TestStore};

const T0: u64 = 1_000_020;

fn setup() -> (Service<TestStore>, Faults, String) {
    let faults = Faults::default();
    let mut s = Service::new(TestStore::with_faults(faults.clone()));
    s.create_space("team-a", &["alice"]).unwrap();
    let code = code_at(&s.space_secret("team-a").unwrap(), T0);
    let token = s.enrol("team-a", "alice", "box-1", &code, None, T0).map(|a| a.token().to_string()).unwrap();
    (s, faults, format!("Bearer {token}"))
}

#[test]
fn a_listing_during_an_outage_is_503_not_404() {
    let (s, faults, auth) = setup();
    faults.database_down.set(true);
    let (status, json) = http::list_sessions(&s, Some(&auth), "team-a", "box-1", T0 + 1);
    assert_eq!(status, 503, "an outage must not look like a missing space: {json}");
}

#[test]
fn a_lease_during_an_outage_is_503_not_403_or_404() {
    let (_s, faults, auth) = setup();
    faults.database_down.set(true);
    let body = LeaseBody { space: "team-a".into(), conversation: "c1".into(), machine: "box-1".into() };
    let (status, _) = http::acquire(&mut Service::new(TestStore::with_faults(faults.clone())), Some(&auth), &body, T0);
    assert_eq!(status, 503);
}

#[test]
fn a_join_during_an_outage_is_503_not_a_wrong_code() {
    let (mut s, faults, _) = setup();
    faults.database_down.set(true);
    let body = EnrolBody { space: "team-a".into(), member: "alice".into(), machine: "box-2".into(), code: "000000".into(), device: None, proof: None };
    let (status, _) = http::enrol(&mut s, &body, T0);
    assert_eq!(status, 503, "a join during an outage is unavailable, not a refused code");
}

#[test]
fn health_reports_503_during_an_outage_and_recovers() {
    let (s, faults, _) = setup();
    assert_eq!(http::health(&s).0, 200);
    faults.database_down.set(true);
    assert_eq!(http::health(&s).0, 503);
    faults.database_down.set(false);
    assert_eq!(http::health(&s).0, 200, "it recovers when the database returns");
}

#[test]
fn a_write_that_fails_alone_is_unavailable_never_done() {
    let (mut s, faults, auth) = setup();
    let lease = s.acquire("team-a", "ses_1", "box-1", T0).unwrap();
    faults.writes_fail.set(true);
    let answer = s.transact(|s| http::write_record(s, Some(&auth), "team-a", "ses_1", "box-1", lease.version, b"turn".to_vec(), T0 + 1));
    assert_eq!(answer, Err(ServiceError::Unavailable), "a write the database refused must not read as stored");
    faults.writes_fail.set(false);
    let answer = s.transact(|s| http::write_record(s, Some(&auth), "team-a", "ses_1", "box-1", lease.version, b"turn".to_vec(), T0 + 1));
    assert_eq!(answer.expect("the database is back").0, 200);
}

#[test]
fn a_failed_read_of_the_member_list_does_not_open_the_team() {
    let (mut s, faults, auth) = setup();
    let token = auth.strip_prefix("Bearer ").unwrap().to_string();
    let admin = Device::generate();
    s.store_trust_list("team-a", &MemberList::new(1, vec![device_entry(&admin)]).sign(&admin).to_bytes()).unwrap();
    assert!(s.authenticate("team-a", &token, "box-1", T0 + 1).is_err(), "the list does not name this device");
    faults.list_read_fails.set(true);
    assert_eq!(s.authenticate("team-a", &token, "box-1", T0 + 1), Err(ServiceError::Unavailable),
        "a list that cannot be read is not a team without a list");
}

#[test]
fn a_failed_read_does_not_restart_a_conversations_versions() {
    let (mut s, faults, _) = setup();
    // As after a restart: the lease table is empty, and the stored record cannot be read.
    faults.reads_fail.set(true);
    faults.space_reads_work.set(true);
    assert_eq!(s.acquire("team-a", "ses_1", "box-1", T0), Err(ServiceError::Unavailable),
        "version 1 would be below what readers already accepted");
}

#[test]
fn listing_a_team_reads_no_record_in_full() {
    let (mut s, faults, auth) = setup();
    for i in 0..50 {
        let conv = format!("ses_{i}");
        let lease = s.acquire("team-a", &conv, "box-1", T0).unwrap();
        s.put_record("team-a", &conv, "box-1", lease.version, vec![b'x'; 4096], T0).unwrap();
    }
    faults.records_read.set(0);
    let (status, json) = http::list_sessions(&s, Some(&auth), "team-a", "box-1", T0 + 1);
    assert_eq!(status, 200);
    assert_eq!(json["conversations"].as_array().unwrap().len(), 50);
    assert_eq!(faults.records_read.get(), 0, "the listing needs a record's header, not the record");
}
