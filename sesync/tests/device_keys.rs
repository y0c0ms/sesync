//! A device's keys live in its config directory: created once, owner-only, and reloaded on later
//! runs so the device keeps its identity. A loose key file is refused, and nothing prints a key.
use sesync::device_keys::{load_or_create, DeviceFile};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-devkeys-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_first_run_creates_keys_and_a_later_run_reloads_the_same_device() {
    let d = dir("reload");
    let first = load_or_create(&d).unwrap();
    let second = load_or_create(&d).unwrap();
    assert_eq!(first.public_signing(), second.public_signing(), "the same device on every run");
    assert_eq!(first.public_box(), second.public_box());
    let _ = std::fs::remove_dir_all(&d);
}

/// Unix only: device_keys has no Windows permission bits to set or check.
#[cfg(unix)]
#[test]
fn the_key_file_is_owner_only() {
    let d = dir("mode");
    let _ = load_or_create(&d).unwrap();
    let mode = std::fs::metadata(d.join("device.key")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn a_loose_key_file_is_refused() {
    let d = dir("loose");
    let _ = load_or_create(&d).unwrap();
    std::fs::set_permissions(d.join("device.key"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = load_or_create(&d).err().expect("refused");
    assert!(err.contains("readable by other users"), "{err}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_damaged_key_file_is_refused_without_echoing_it() {
    let d = dir("damaged");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("device.key"), "signing=not-hex-secretvalue\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(d.join("device.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let err = load_or_create(&d).err().expect("refused");
    assert!(!err.contains("secretvalue"), "the key is never echoed: {err}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_device_file_round_trips() {
    let d = dir("roundtrip");
    let made = load_or_create(&d).unwrap();
    let back = DeviceFile::read(&d.join("device.key")).unwrap();
    assert_eq!(back.public_signing(), made.public_signing());
    let _ = std::fs::remove_dir_all(&d);
}

/// A device written before the KEM key: two lines, no `kem` line. The first start after the upgrade adds the KEM
/// seed and keeps the signing and box keys, so the device keeps its identity and its listed entry's first 64 bytes.
#[test]
fn a_device_from_before_the_kem_key_gets_one_on_the_first_start_and_keeps_its_identity() {
    let d = dir("kem-upgrade");
    let full = load_or_create(&d).unwrap();
    let text = std::fs::read_to_string(d.join("device.key")).unwrap();
    let legacy: String = text.lines().filter(|l| !l.starts_with("kem=")).map(|l| format!("{l}\n")).collect();
    std::fs::write(d.join("device.key"), legacy).unwrap();
    assert!(DeviceFile::read(&d.join("device.key")).unwrap().kem_seed().is_none(), "the old file has no KEM key");

    let upgraded = load_or_create(&d).unwrap();
    assert!(upgraded.kem_seed().is_some(), "the first start after the upgrade makes the KEM key");
    assert_eq!(upgraded.public_signing(), full.public_signing());
    assert_eq!(upgraded.box_secret(), full.box_secret());
    let again = load_or_create(&d).unwrap();
    assert_eq!(again.kem_seed(), upgraded.kem_seed(), "a later start keeps the same KEM key");
    let entry = sesync_team::membership::device_entry(&upgraded.device().unwrap());
    assert_eq!(entry.len(), sesync_team::membership::ENTRY_KEM_LEN);
    assert_eq!(&entry[..64], &sesync_team::membership::device_entry(&full.device().unwrap())[..64],
        "the upgrade keeps the device's legacy entry prefix, so the admin's re-sign replaces it in place");
}
