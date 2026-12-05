//! The member-list entry layouts: a legacy device entry (signing key and box key, 64 bytes) still parses, a KEM entry
//! (the same, then the ML-KEM-768 key, 1248 bytes) carries the device's KEM key, and a summary wrap refuses a
//! legacy entry by naming it.

use sesync_team::membership::{
    device_entry, entry_box, entry_kem, fingerprint, same_device, Device, MemberList, MembershipError, Verifier,
    ENTRY_KEM_LEN, ENTRY_LEGACY_LEN,
};

fn legacy_entry(d: &Device) -> Vec<u8> {
    let mut e = d.public_key();
    e.extend_from_slice(&d.box_public());
    e
}

#[test]
fn a_legacy_entry_parses_for_its_box_key_and_has_no_kem_key() {
    let admin = Device::generate();
    let dev = Device::generate();
    let legacy = legacy_entry(&dev);
    assert_eq!(legacy.len(), ENTRY_LEGACY_LEN);
    assert_eq!(entry_box(&legacy), Some(&dev.box_public()[..]));
    assert_eq!(entry_kem(&legacy), None);

    let signed = MemberList::new(1, vec![legacy.clone()]).sign(&admin);
    let mut v = Verifier::new(admin.public_key());
    v.accept(&signed).unwrap();
    assert_eq!(v.box_keys(), vec![dev.box_public()], "a legacy device is still a box-key recipient");
    let refused = v.kem_keys().unwrap_err();
    assert_eq!(refused, MembershipError::NoKemKey { fingerprint: fingerprint(&legacy) },
        "a summary wrap names the device that has no KEM key");
}

#[test]
fn a_kem_entry_carries_the_device_kem_key_and_the_list_hands_it_out() {
    let admin = Device::generate();
    let dev = Device::generate();
    let entry = device_entry(&dev);
    assert_eq!(entry.len(), ENTRY_KEM_LEN);
    assert_eq!(entry_box(&entry), Some(&dev.box_public()[..]));
    let kem = dev.kem_public().expect("a generated device has a KEM key");
    assert_eq!(entry_kem(&entry), Some(&kem[..]));

    let signed = MemberList::new(1, vec![entry.clone()]).sign(&admin);
    let mut v = Verifier::new(admin.public_key());
    v.accept(&signed).unwrap();
    assert_eq!(v.kem_keys().unwrap(), vec![kem]);
    assert_eq!(v.box_keys(), vec![dev.box_public()]);
}

#[test]
fn a_legacy_entry_and_its_upgrade_are_the_same_device() {
    let dev = Device::generate();
    let legacy = legacy_entry(&dev);
    let upgraded = device_entry(&dev);
    assert!(same_device(&legacy, &upgraded));
    assert!(!same_device(&legacy, &device_entry(&Device::generate())));
}
