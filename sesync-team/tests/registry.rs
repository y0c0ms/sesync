//! The machine registry's rules: registration, `reach`, listing, and the boundary between a
//! machine's own report and the operator's. The store is the in-memory one unless a test says
//! otherwise; a real Postgres repeats the same script when TEAM_TEST_PG names one.

use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::pg::PgStore;
use sesync_team::registry::{MachineRegistration, MAX_SUMMARY_BYTES};
use sesync_team::service::{MemoryStore, Service, ServiceError};
use sesync_team::totp::code_at;
use sesync_protocol::registry::{Reach, ReachSource};

const T0: u64 = 1_000_020;

fn setup() -> (Service<MemoryStore>, Device, String, Vec<u8>) {
    let mut s = Service::new(MemoryStore::default());
    s.create_space("team-a", &["alice"]).unwrap();
    let device = Device::generate();
    let entry = device_entry(&device);
    let code = code_at(&s.space_secret("team-a").unwrap(), T0);
    let token = s.enrol("team-a", "alice", "box-1", &code, Some(&entry), T0)
        .map(|a| a.token().to_string()).unwrap();
    (s, device, token, entry)
}

fn registration(machine: &str, entry: &[u8]) -> MachineRegistration {
    MachineRegistration {
        space: "team-a".into(),
        machine: machine.into(),
        name: format!("Machine {machine}"),
        reach: Reach::OutboundOnly,
        reach_source: ReachSource::Default,
        platform: "linux".into(),
        capabilities: vec!["sesync.bridge.v1".into(), "sesync.summary.v1".into()],
        direct_endpoint: String::new(),
        box_pub: entry[32..64].to_vec(),
        kem_pub: vec![],
        kem_sig: vec![],
        inbound_at: 0,
    }
}

#[test]
fn register_inserts_then_updates_one_row() {
    let (mut s, _device, _token, entry) = setup();
    let (first, created) = s.register_machine(registration("box-1", &entry), T0).unwrap();
    assert!(created);
    assert_eq!(first.revision, 1);
    assert_eq!(first.last_seen, T0);
    let mut again = registration("box-1", &entry);
    again.name = "Renamed".into();
    let (second, created) = s.register_machine(again, T0 + 5).unwrap();
    assert!(!created, "the second register updates the row");
    assert_eq!(second.revision, 2, "a register bumps the revision");
    assert_eq!(second.created, first.created, "creation time is kept");
    assert_eq!(second.name, "Renamed");
    assert_eq!(s.machines("team-a", "alice").unwrap().len(), 1, "one row per machine");
}

#[test]
fn register_requires_a_device_entry() {
    let (mut s, _device, _token, entry) = setup();
    // box-2 never enrolled, so it has no device entry.
    let err = s.register_machine(registration("box-2", &entry), T0).unwrap_err();
    assert!(matches!(&err, ServiceError::NotMember(m) if m == "box-2"), "{err:?}");
}

#[test]
fn register_refuses_box_pub_that_is_not_the_device_key() {
    let (mut s, _device, _token, entry) = setup();
    let mut reg = registration("box-1", &entry);
    reg.box_pub = vec![9u8; 32];
    assert!(matches!(s.register_machine(reg, T0).unwrap_err(), ServiceError::BadKey(_)));
    let mut short = registration("box-1", &entry);
    short.box_pub = entry[32..40].to_vec();
    assert!(matches!(s.register_machine(short, T0).unwrap_err(), ServiceError::BadKey(_)));
}

#[test]
fn register_refuses_two_way_without_an_endpoint() {
    let (mut s, _device, _token, entry) = setup();
    let mut reg = registration("box-1", &entry);
    reg.reach = Reach::TwoWay;
    assert!(matches!(s.register_machine(reg, T0).unwrap_err(), ServiceError::BadReach(_)));
    let mut reg = registration("box-1", &entry);
    reg.reach = Reach::TwoWay;
    reg.direct_endpoint = "https://box-1.example:6768".into();
    assert!(matches!(s.register_machine(reg, T0).unwrap_err(), ServiceError::BadReach(_)),
        "a two-way endpoint is a ws:// or wss:// address");
    let mut reg = registration("box-1", &entry);
    reg.reach = Reach::TwoWay;
    reg.direct_endpoint = "ws://box-1.example:6768".into();
    let (row, _) = s.register_machine(reg, T0).unwrap();
    assert_eq!(row.reach, Reach::TwoWay);
}

#[test]
fn an_inbound_connection_is_reported_and_never_flips_reach() {
    // §13.1 #2: `reach` becomes two-way only by an explicit operator action. An inbound report keeps the row.
    let (mut s, _device, _token, entry) = setup();
    let (row, _) = s.register_machine(registration("box-1", &entry), T0).unwrap();
    assert_eq!((row.reach, row.reach_source), (Reach::OutboundOnly, ReachSource::Default));
    let report = s.set_reach("team-a", "box-1", Reach::TwoWay, "ws://box-1.example:6768",
        ReachSource::Inbound, T0 + 1).unwrap();
    assert_eq!((report.reach, report.reach_source), (Reach::OutboundOnly, ReachSource::Default));
    assert_eq!(report.revision, 1, "a report changes nothing, so it bumps nothing");
    let op = s.set_reach("team-a", "box-1", Reach::TwoWay, "ws://box-1.example:6768",
        ReachSource::Operator, T0 + 2).unwrap();
    assert_eq!((op.reach, op.reach_source), (Reach::TwoWay, ReachSource::Operator));
}

#[test]
fn reach_does_not_flip_when_the_operator_pinned_it() {
    let (mut s, _device, _token, entry) = setup();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    let pinned = s.set_reach("team-a", "box-1", Reach::OutboundOnly, "", ReachSource::Operator, T0 + 1).unwrap();
    assert_eq!(pinned.reach_source, ReachSource::Operator);
    let after = s.set_reach("team-a", "box-1", Reach::TwoWay, "ws://box-1.example:6768",
        ReachSource::Inbound, T0 + 2).unwrap();
    assert_eq!((after.reach, after.reach_source), (Reach::OutboundOnly, ReachSource::Operator),
        "the operator's value survives the machine's report");
    assert_eq!(after.revision, pinned.revision, "an unchanged row is not rewritten");
    // The operator can still change it.
    let demoted = s.set_reach("team-a", "box-1", Reach::TwoWay, "ws://box-1.example:6768",
        ReachSource::Operator, T0 + 3).unwrap();
    assert_eq!((demoted.reach, demoted.reach_source), (Reach::TwoWay, ReachSource::Operator));
}

#[test]
fn a_pinned_reach_does_not_freeze_the_rest_of_the_row() {
    let (mut s, _device, _token, entry) = setup();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    s.set_reach("team-a", "box-1", Reach::TwoWay, "ws://box-1.example:6768", ReachSource::Operator, T0 + 1).unwrap();
    let mut again = registration("box-1", &entry);
    again.name = "Renamed".into();
    let (row, _) = s.register_machine(again, T0 + 5).unwrap();
    assert_eq!((row.name.as_str(), row.last_seen), ("Renamed", T0 + 5));
    assert_eq!((row.reach, row.reach_source, row.direct_endpoint.as_str()),
        (Reach::TwoWay, ReachSource::Operator, "ws://box-1.example:6768"), "what the operator pinned stays");
}

#[test]
fn list_is_sorted_and_space_scoped() {
    let mut s = Service::new(MemoryStore::default());
    s.create_space("team-a", &["alice"]).unwrap();
    // Each machine binds its own device key, as a real enrolment would.
    for (i, id) in ["box-9", "box-1", "box-5"].into_iter().enumerate() {
        let device = Device::generate();
        let entry = device_entry(&device);
        let code = code_at(&s.space_secret("team-a").unwrap(), T0 + i as u64 * 30);
        s.enrol("team-a", "alice", id, &code, Some(&entry), T0 + i as u64 * 30).unwrap();
        s.register_machine(registration(id, &entry), T0).unwrap();
    }
    assert_eq!(s.machines("team-a", "alice").unwrap().iter().map(|m| m.machine.clone()).collect::<Vec<_>>(),
        ["box-1", "box-5", "box-9"], "sorted, and only this space");
    s.create_space("team-b", &["bob"]).unwrap();
    assert!(s.machines("team-b", "bob").unwrap().is_empty(), "a second space sees none of them");
    assert!(matches!(s.machines("team-a", "mallory"), Err(ServiceError::NotMember(_))),
        "a non-member reads nothing");
}

#[test]
fn summary_put_refuses_a_version_that_did_not_move() {
    let (mut s, _device, _token, entry) = setup();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    assert_eq!(s.put_summary("team-a", "box-1", 2, b"second", T0 + 1).unwrap(), 2);
    for stale in [2, 1, 0] {
        match s.put_summary("team-a", "box-1", stale, b"stale", T0 + 2) {
            Err(ServiceError::StaleSummary { have, got }) => assert_eq!((have, got), (2, stale)),
            other => panic!("version {stale} must be refused: {other:?}"),
        }
    }
    let (version, sealed) = s.summary("team-a", "box-1", "alice").unwrap();
    assert_eq!((version, sealed.as_slice()), (2, b"second".as_slice()));
    assert_eq!(s.machine("team-a", "box-1").unwrap().last_seen, T0 + 1, "a put marks the machine seen");
}

#[test]
fn summary_get_before_the_first_push_is_404() {
    let (mut s, _device, _token, entry) = setup();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    assert!(matches!(s.summary("team-a", "box-1", "alice"), Err(ServiceError::NoSummary(_))));
    assert!(matches!(s.summary("team-a", "ghost", "alice"), Err(ServiceError::NoSuchMachine(_))));
}

#[test]
fn summary_is_at_most_one_mebibyte() {
    let (mut s, _device, _token, entry) = setup();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    let exact = vec![7u8; MAX_SUMMARY_BYTES];
    assert_eq!(s.put_summary("team-a", "box-1", 1, &exact, T0).unwrap(), 1);
    let over = vec![7u8; MAX_SUMMARY_BYTES + 1];
    assert!(matches!(s.put_summary("team-a", "box-1", 2, &over, T0),
        Err(ServiceError::TooLarge(_))), "one byte over the limit is refused");
    assert_eq!(s.summary("team-a", "box-1", "alice").unwrap().1.len(), MAX_SUMMARY_BYTES,
        "the refused summary did not replace the stored one");
}

#[test]
fn a_revoked_device_stops_registering() {
    let mut s = Service::new(MemoryStore::default());
    s.create_space("team-a", &["alice"]).unwrap();
    let admin = Device::generate();
    s.pin_admin_key("team-a", &admin.public_key()).unwrap();
    let member = Device::generate();
    let entry = device_entry(&member);
    let first = MemberList::new(1, vec![device_entry(&admin), entry.clone()]).sign(&admin);
    s.store_trust_list("team-a", &first.to_bytes()).unwrap();
    let code = code_at(&s.space_secret("team-a").unwrap(), T0);
    let token = s.enrol("team-a", "alice", "box-1", &code, Some(&entry), T0)
        .map(|a| a.token().to_string()).unwrap();
    s.register_machine(registration("box-1", &entry), T0).unwrap();
    // The admin signs a list without this device: it is tombstoned and unbound at once.
    let second = MemberList::new(2, vec![device_entry(&admin)]).for_space("team-a").sign(&admin);
    s.publish_trust_list("team-a", &second.to_bytes(), &[], T0 + 1).unwrap();
    assert!(s.authenticate("team-a", &token, "box-1", T0 + 2).is_err(), "the token stops at once");
    let err = s.register_machine(registration("box-1", &entry), T0 + 2).unwrap_err();
    assert!(matches!(err, ServiceError::NotMember(_)), "{err:?}");
}

#[test]
fn memory_and_pg_stores_agree() {
    let Some(url) = std::env::var("TEAM_TEST_PG").ok() else {
        if std::env::var("TEAM_REQUIRE_PG").is_ok() {
            panic!("TEAM_REQUIRE_PG is set but TEAM_TEST_PG is not");
        }
        eprintln!("skipped: set TEAM_TEST_PG to a throwaway Postgres URL");
        return;
    };
    let schema_url = |schema: &str| {
        let sep = if url.contains('?') { '&' } else { '?' };
        format!("{url}{sep}options=-c%20search_path%3D{schema}")
    };
    let mut c = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    c.batch_execute("DROP SCHEMA IF EXISTS t_machines_agree CASCADE; CREATE SCHEMA t_machines_agree;").unwrap();
    let pg = PgStore::connect(&schema_url("t_machines_agree"), [6u8; 32]).unwrap();
    pg.reset().unwrap();
    let mut pg = Service::new(pg);
    let mut mem = Service::new(MemoryStore::default());
    for svc in [&mut mem as &mut dyn Registered, &mut pg as &mut dyn Registered] {
        svc.script();
    }
    assert_eq!(mem.machines("team-a", "alice").unwrap().len(), 1);
}

/// One script, run against any store, so the two stores are compared by what the service stores.
trait Registered {
    fn script(&mut self);
}

impl<S: sesync_team::service::Store> Registered for Service<S> {
    fn script(&mut self) {
        self.create_space("team-a", &["alice"]).unwrap();
        let device = Device::generate();
        let entry = device_entry(&device);
        let code = code_at(&self.space_secret("team-a").unwrap(), T0);
        let _ = self.enrol("team-a", "alice", "box-1", &code, Some(&entry), T0).unwrap();
        self.register_machine(registration("box-1", &entry), T0).unwrap();
        self.put_summary("team-a", "box-1", 4, b"sealed", T0 + 1).unwrap();
        assert_eq!(self.summary("team-a", "box-1", "alice").unwrap(), (4, b"sealed".to_vec()));
    }
}
