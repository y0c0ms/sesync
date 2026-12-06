//! The per-team SR2 close: a team whose records are all SR3 can be closed, after which an SR2 record is refused on
//! every write route. Closing is refused while any stored record is still SR2.
use sesync_team::http::error_response;
use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::service::{MemoryStore, Service, ServiceError};
use sesync_team::session_keys::{seal_session_bound, session_aad, DataKey};
use sesync_team::signed_records::{seal_record, seal_sr2_record};

const T0: u64 = 1_000_020;

fn setup() -> (Service<MemoryStore>, Device, Device) {
    let admin = Device::generate();
    let writer = Device::generate();
    let mut svc = Service::new(MemoryStore::default());
    svc.create_space("personal", &["writer"]).unwrap();
    svc.pin_admin_key("personal", &admin.public_key()).unwrap();
    svc.store_trust_list("personal", &MemberList::new(1, vec![device_entry(&admin), device_entry(&writer)]).sign(&admin).to_bytes()).unwrap();
    (svc, admin, writer)
}

/// The body is framed for the AEAD only; the server checks the container and the signature, never the body.
fn body(conv: &str, sequence: u64) -> Vec<u8> {
    seal_session_bound(&DataKey::random(), &session_aad("personal", conv, sequence), b"x").unwrap()
}

fn sr3(writer: &Device, conv: &str, sequence: u64) -> Vec<u8> {
    seal_record(writer, 1, sequence, "personal", conv, &body(conv, sequence)).unwrap()
}

fn sr2(writer: &Device, conv: &str, sequence: u64) -> Vec<u8> {
    seal_sr2_record(writer, 1, sequence, "personal", conv, &body(conv, sequence)).unwrap()
}

#[test]
fn a_team_with_an_sr2_record_left_cannot_be_closed_and_the_record_is_named() {
    let (mut svc, _admin, writer) = setup();
    svc.put_client_sealed("personal", "ses_old", sr2(&writer, "ses_old", 1)).unwrap();
    let r = svc.close_sr2("personal");
    assert!(matches!(&r, Err(ServiceError::Conflict(m)) if m.contains("ses_old") && m.contains("1 record(s)")),
        "closing names the SR2 record: {r:?}");
    assert!(!svc.sr2_closed("personal"), "a refused close leaves the team open");
}

#[test]
fn once_every_record_is_sr3_the_team_closes_and_an_sr2_write_is_refused() {
    let (mut svc, _admin, writer) = setup();
    svc.put_client_sealed("personal", "ses_old", sr2(&writer, "ses_old", 1)).unwrap();
    // The re-seal: the lease grants version 2 above the stored sequence, and the SR3 record is sealed at it.
    let lease = svc.acquire("personal", "ses_old", "box-w", T0).unwrap();
    assert_eq!(lease.version, 2, "the lease continues above the stored SR2 sequence");
    svc.put_sealed_leased("personal", "ses_old", "box-w", lease.version, sr3(&writer, "ses_old", lease.version)).unwrap();
    svc.release("personal", "ses_old", "box-w").unwrap();

    svc.close_sr2("personal").unwrap();
    assert!(svc.sr2_closed("personal"));

    let plain = svc.put_client_sealed("personal", "ses_new", sr2(&writer, "ses_new", 1));
    assert!(matches!(&plain, Err(ServiceError::Sr2Closed(m)) if m.contains("SR3 records only")), "{plain:?}");
    let lease = svc.acquire("personal", "ses_new", "box-w", T0).unwrap();
    let leased = svc.put_sealed_leased("personal", "ses_new", "box-w", lease.version, sr2(&writer, "ses_new", lease.version));
    assert!(matches!(leased, Err(ServiceError::Sr2Closed(_))), "a leased SR2 write is refused too: {leased:?}");
    assert!(svc.raw_stored("personal", "ses_new").is_none(), "nothing was stored");

    svc.put_sealed_leased("personal", "ses_new", "box-w", lease.version, sr3(&writer, "ses_new", lease.version))
        .expect("SR3 is still accepted after the close");
}

#[test]
fn closing_an_already_closed_team_does_nothing_and_an_unknown_team_is_refused() {
    let (mut svc, _admin, _writer) = setup();
    svc.close_sr2("personal").unwrap();
    svc.close_sr2("personal").expect("a second close is a no-op");
    assert!(matches!(svc.close_sr2("nope"), Err(ServiceError::NoSpace(_))));
}

#[test]
fn the_sr2_refusal_is_426_with_its_message_on_the_wire() {
    let (code, body) = error_response(&ServiceError::Sr2Closed("team 'personal' accepts SR3 records only".into()));
    assert_eq!(code, 426, "an old client is told to upgrade, not that the request is malformed");
    assert!(body["error"].as_str().unwrap().contains("SR3 records only"));
}
