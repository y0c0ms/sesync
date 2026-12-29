//! The mailbox's rules, against the in-memory store: dedupe on `client_id`, the queue caps, the publish
//! rates, the check's batch and acks, expiry, a sender's drop, the revocation drop, and the inbound
//! report that must never move `reach`. The same script runs against Postgres in `mailbox_pg.rs`.

use sesync_protocol::mailbox::{KEM_PUBLIC_LEN, MAIL_MAX_ENVELOPE, MAIL_TTL_SECS, CHECK_BATCH};
use sesync_protocol::registry::{Reach, ReachSource};
use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::registry::MachineRegistration;
use sesync_team::service::{MemoryStore, Service, ServiceError};
use sesync_team::totp::code_at;

const SPACE: &str = "team-a";
const T0: u64 = 1_000_020;

/// A team with an admin key, two enrolled machines (`box-1` is the viewer, `box-2` the target), and
/// each machine's device so a test can sign for it.
struct Team {
    svc: Service<MemoryStore>,
    admin: Device,
    viewer: Device,
    target: Device,
    viewer_token: String,
    target_token: String,
}

fn team() -> Team {
    let admin = Device::generate();
    let viewer = Device::generate();
    let target = Device::generate();
    let mut svc = Service::new(MemoryStore::default());
    svc.create_space(SPACE, &["alice"]).unwrap();
    svc.pin_admin_key(SPACE, &admin.public_key()).unwrap();
    let list = MemberList::new(1, vec![device_entry(&admin), device_entry(&viewer), device_entry(&target)]);
    svc.store_trust_list(SPACE, &list.sign(&admin).to_bytes()).unwrap();
    let secret = svc.space_secret(SPACE).unwrap();
    let viewer_token = svc.enrol(SPACE, "alice", "box-1", &code_at(&secret, T0), Some(&device_entry(&viewer)), T0)
        .map(|a| a.token().to_string()).unwrap();
    let target_token = svc.enrol(SPACE, "alice", "box-2", &code_at(&secret, T0), Some(&device_entry(&target)), T0)
        .map(|a| a.token().to_string()).unwrap();
    Team { svc, admin, viewer, target, viewer_token, target_token }
}

/// A well-formed mailbox key for `machine`, signed by its device.
fn kem_for(device: &Device, machine: &str) -> (Vec<u8>, Vec<u8>) {
    let kem_pub = vec![7u8; KEM_PUBLIC_LEN];
    let sig = device.sign(&sesync_protocol::mailbox::key_message(SPACE, machine, &kem_pub));
    (kem_pub, sig)
}

fn registration(device: &Device, machine: &str, reach: Reach) -> MachineRegistration {
    let (kem_pub, kem_sig) = kem_for(device, machine);
    MachineRegistration {
        space: SPACE.into(),
        machine: machine.into(),
        name: machine.into(),
        reach,
        reach_source: ReachSource::Default,
        platform: "linux".into(),
        capabilities: vec!["sesync.bridge.v1".into()],
        direct_endpoint: String::new(),
        box_pub: device_entry(device)[32..64].to_vec(),
        kem_pub,
        kem_sig,
        inbound_at: 0,
    }
}

/// Register both machines; the target is the one that receives mail.
fn registered() -> Team {
    let mut t = team();
    t.svc.register_machine(registration(&t.viewer, "box-1", Reach::OutboundOnly), T0).unwrap();
    t.svc.register_machine(registration(&t.target, "box-2", Reach::OutboundOnly), T0).unwrap();
    t
}

/// A version 4 UUID, lower case, numbered so each call is distinct.
fn client(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn envelope(tag: u8) -> Vec<u8> {
    vec![tag; 300]
}

#[test]
fn a_registered_mailbox_key_must_be_signed_by_the_device_key() {
    let mut t = team();
    let good = registration(&t.target, "box-2", Reach::OutboundOnly);
    t.svc.register_machine(good.clone(), T0).unwrap();
    let row = t.svc.machine(SPACE, "box-2").unwrap();
    assert_eq!(row.kem_pub.len(), KEM_PUBLIC_LEN, "the key is stored");

    let mut forged = good.clone();
    forged.kem_pub = vec![8u8; KEM_PUBLIC_LEN];
    assert!(matches!(t.svc.register_machine(forged, T0).unwrap_err(), ServiceError::BadKey(_)),
        "a key the device did not sign is refused: the service cannot substitute it");

    let mut short = good.clone();
    short.kem_pub = vec![7u8; 100];
    assert!(matches!(t.svc.register_machine(short, T0).unwrap_err(), ServiceError::BadKey(_)));

    let mut orphan = good;
    orphan.kem_pub = vec![];
    assert!(matches!(t.svc.register_machine(orphan, T0).unwrap_err(), ServiceError::BadKey(_)),
        "a signature without a key is refused");
}

#[test]
fn a_put_is_idempotent_on_client_id_and_counts_once() {
    let mut t = registered();
    let (seq, dup) = t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap();
    assert_eq!((seq, dup), (1, false));
    let (again, dup) = t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0 + 5).unwrap();
    assert_eq!((again, dup), (1, true), "a retry returns the first seq and is not queued twice");
    let (next, dup) = t.svc.queue_mail(SPACE, "box-1", "box-2", &client(2), &envelope(2), T0 + 6).unwrap();
    assert_eq!((next, dup), (2, false), "a new id takes the next seq");
}

#[test]
fn a_put_needs_a_target_with_a_mailbox_key_and_a_well_formed_envelope() {
    let mut t = registered();
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-9", &client(1), &envelope(1), T0).unwrap_err(),
        ServiceError::NotMember(_)), "no registry row");
    let mut plain = registration(&t.target, "box-2", Reach::OutboundOnly);
    plain.kem_pub = vec![];
    plain.kem_sig = vec![];
    t.svc.register_machine(plain, T0 + 1).unwrap();
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap_err(),
        ServiceError::NoMailbox(_)), "a target with no mailbox key gets no mail");
    t.svc.register_machine(registration(&t.target, "box-2", Reach::OutboundOnly), T0 + 2).unwrap();
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", "not-a-uuid", &envelope(1), T0).unwrap_err(),
        ServiceError::Invalid(_)));
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &[], T0).unwrap_err(),
        ServiceError::BadEnvelope(_)));
    let big = vec![1u8; MAIL_MAX_ENVELOPE + 1];
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &big, T0).unwrap_err(),
        ServiceError::BadEnvelope(_)));
}

#[test]
fn the_queue_caps_items_and_bytes_and_a_dropped_envelope_frees_its_room() {
    let mut t = registered();
    // One viewer, spaced past its per-minute rate: the caps are what this test measures.
    let mut at = T0;
    for n in 0..64 {
        t.svc.queue_mail(SPACE, "box-1", "box-2", &client(n), &envelope(1), at).unwrap();
        at += 61;
    }
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(64), &envelope(1), at).unwrap_err(),
        ServiceError::MailboxFull(_)), "the 65th item is refused");
    assert!(t.svc.drop_mail(SPACE, "box-1", "box-2", &client(0)).unwrap());
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(64), &envelope(1), at).unwrap();

    // Bytes: 16 envelopes of 64 KiB fill the 1 MiB queue; the 17th is refused.
    let mut t = registered();
    let mut at = T0;
    for n in 0..16 {
        t.svc.queue_mail(SPACE, "box-1", "box-2", &client(n), &vec![2u8; MAIL_MAX_ENVELOPE], at).unwrap();
        at += 61;
    }
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(16), &envelope(1), at).unwrap_err(),
        ServiceError::MailboxFull(_)), "the byte cap holds");
}

#[test]
fn the_publish_rate_is_per_viewer_per_minute_and_recovers() {
    let mut t = registered();
    for n in 0..30 {
        t.svc.queue_mail(SPACE, "box-1", "box-2", &client(n), &envelope(1), T0).unwrap();
    }
    assert!(matches!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(30), &envelope(1), T0).unwrap_err(),
        ServiceError::RateLimited(_)), "the 31st in a minute is refused");
    // A retry of a queued id is not a new publish, so it never trips the rate.
    assert!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(0), &envelope(1), T0).unwrap().1);
    assert!(t.svc.queue_mail(SPACE, "box-1", "box-2", &client(30), &envelope(1), T0 + 60).is_ok(),
        "a minute later the window has moved on");
}

#[test]
fn a_check_hands_out_mail_in_order_and_keeps_it_until_acknowledged() {
    let mut t = registered();
    for n in 1..=3 {
        t.svc.queue_mail(SPACE, "box-1", "box-2", &client(n), &envelope(n as u8), T0).unwrap();
    }
    let reply = t.svc.check(SPACE, "box-2", 0, &[], T0 + 1).unwrap();
    assert_eq!(reply.mail.iter().map(|m| m.seq).collect::<Vec<_>>(), [1, 2, 3], "seq order");
    assert_eq!(reply.mail[0].envelope, envelope(1));
    assert_eq!(reply.next_check_ms, None, "nothing waits beyond this batch");

    let again = t.svc.check(SPACE, "box-2", 0, &[], T0 + 2).unwrap();
    assert_eq!(again.mail.len(), 3, "a delivered envelope redelivers until it is acked");

    let acked = t.svc.check(SPACE, "box-2", 0, &[1, 2], T0 + 3).unwrap();
    assert_eq!(acked.mail.iter().map(|m| m.seq).collect::<Vec<_>>(), [3], "acked ones are removed in the same round trip");
    assert_eq!(t.svc.ack_mail(SPACE, "box-2", &[3]).unwrap(), 1);
    assert_eq!(t.svc.ack_mail(SPACE, "box-2", &[3]).unwrap(), 0, "a second ack is a no-op");
}

#[test]
fn a_check_takes_one_batch_and_suggests_a_shorter_interval_while_more_waits() {
    let mut t = registered();
    let mut at = T0;
    for n in 1..=(CHECK_BATCH as u64 + 2) {
        t.svc.queue_mail(SPACE, "box-1", "box-2", &client(n), &envelope(1), at).unwrap();
        at += 2;
    }
    let first = t.svc.check(SPACE, "box-2", 0, &[], at).unwrap();
    assert_eq!(first.mail.len(), CHECK_BATCH);
    assert_eq!(first.next_check_ms, Some(sesync_protocol::mailbox::FAST_CHECK_MS));
    let acks: Vec<u64> = first.mail.iter().map(|m| m.seq).collect();
    let second = t.svc.check(SPACE, "box-2", 0, &acks, at + 1).unwrap();
    assert_eq!(second.mail.len(), 2, "the rest follows once the batch is acked");
    assert_eq!(second.next_check_ms, None);
}

#[test]
fn a_sender_may_drop_only_its_own_undelivered_envelope() {
    let mut t = registered();
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap();
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(2), &envelope(2), T0).unwrap();
    assert!(!t.svc.drop_mail(SPACE, "box-2", "box-2", &client(1)).unwrap(), "another machine cannot drop it");
    assert!(t.svc.drop_mail(SPACE, "box-1", "box-2", &client(1)).unwrap());
    assert!(!t.svc.drop_mail(SPACE, "box-1", "box-2", &client(1)).unwrap(), "idempotent: gone already");
    let reply = t.svc.check(SPACE, "box-2", 0, &[], T0 + 1).unwrap();
    assert_eq!(reply.mail.iter().map(|m| m.seq).collect::<Vec<_>>(), [2], "the dropped one is never handed out");
    assert!(!t.svc.drop_mail(SPACE, "box-1", "box-2", &client(2)).unwrap(), "delivered: too late to drop");
}

#[test]
fn an_expired_envelope_is_reported_once_and_never_delivered() {
    let mut t = registered();
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap();
    let late = T0 + MAIL_TTL_SECS;
    let reply = t.svc.check(SPACE, "box-2", 0, &[], late).unwrap();
    assert!(reply.mail.is_empty(), "an expired envelope is not delivered");
    assert_eq!(reply.expired, [1]);
    assert!(t.svc.check(SPACE, "box-2", 0, &[], late + 1).unwrap().expired.is_empty(), "reported once");
}

#[test]
fn the_inbound_report_is_recorded_and_never_moves_reach() {
    let mut t = registered();
    let row = t.svc.set_reach(SPACE, "box-2", Reach::TwoWay, "ws://10.0.0.5:6768", ReachSource::Inbound, T0 + 1)
        .unwrap();
    assert_eq!(row.reach, Reach::OutboundOnly, "an inbound connection does not flip reach");
    t.svc.check(SPACE, "box-2", T0 + 2, &[], T0 + 2).unwrap();
    let after = t.svc.machine(SPACE, "box-2").unwrap();
    assert_eq!(after.inbound_at, T0 + 2, "the time is recorded");
    assert_eq!(after.reach, Reach::OutboundOnly, "and reach is still the operator's");

    let mut inbound = registration(&t.target, "box-2", Reach::TwoWay);
    inbound.direct_endpoint = "ws://10.0.0.5:6768".into();
    inbound.reach_source = ReachSource::Inbound;
    let (row, _) = t.svc.register_machine(inbound, T0 + 3).unwrap();
    assert_eq!(row.reach, Reach::OutboundOnly, "a register that says inbound keeps reach too");

    let op = t.svc.set_reach(SPACE, "box-2", Reach::TwoWay, "ws://10.0.0.5:6768", ReachSource::Operator, T0 + 4)
        .unwrap();
    assert_eq!(op.reach, Reach::TwoWay, "only the operator's action makes a machine two-way");
}

#[test]
fn removing_a_device_from_the_team_drops_the_mail_it_sent_and_the_mail_for_it() {
    let mut t = registered();
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap();
    t.svc.queue_mail(SPACE, "box-2", "box-1", &client(2), &envelope(2), T0).unwrap();
    // The viewer's device leaves the list: its own sends and the mail queued for it are dropped.
    let without_viewer = MemberList::new(2, vec![device_entry(&t.admin), device_entry(&t.target)]).for_space(SPACE);
    t.svc.publish_trust_list(SPACE, &without_viewer.sign(&t.admin).to_bytes(), &[], T0 + 1).unwrap();
    let store = t.svc.into_store();
    use sesync_team::service::Store;
    assert!(store.mail_for(SPACE, "box-2").is_empty(), "the viewer's send is gone");
    assert!(store.mail_for(SPACE, "box-1").is_empty(), "the mail queued for the removed machine is gone");
    let _ = (&t.viewer_token, &t.target_token);
}

#[test]
fn an_ack_outside_a_check_names_only_what_is_still_queued() {
    let mut t = registered();
    t.svc.queue_mail(SPACE, "box-1", "box-2", &client(1), &envelope(1), T0).unwrap();
    assert_eq!(t.svc.ack_mail(SPACE, "box-2", &[1, 9]).unwrap(), 1);
    assert!(t.svc.check(SPACE, "box-2", 0, &[], T0 + 1).unwrap().mail.is_empty());
}
