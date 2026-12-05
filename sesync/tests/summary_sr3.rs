//! Machine summaries as SR3: the data key wrapped to each listed device's ML-KEM-768 key, the same container as SR2.
//! A seal to a device with no KEM key is refused by name; an SR2 summary is refused as the classical wrap; and the
//! shared vectors in `sesync-team/tests/fixtures/sr3/vectors.json` open back exactly as they were sealed.
use sesync::device_keys::{load_or_create, DeviceFile};
use sesync::sealed::{
    open_own_summary_for_device, open_stored_for_writer, open_summary_for_device, seal_for_devices,
    seal_summary_for_devices, SealError, Trust,
};
use sesync_team::membership::{device_entry, fingerprint, Device, MemberList};
use sesync_team::signed_records::Binding;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-sr3-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn team_device(d: &DeviceFile) -> Device {
    d.device().unwrap()
}

/// The trust root a join would have pinned: the admin's key and an admin-signed list of `entries`.
fn trust_of(admin: &Device, entries: Vec<Vec<u8>>) -> Trust {
    Trust::new(admin.public_key(), MemberList::new(1, entries).sign(admin).to_bytes())
}

fn expect(space: &str, conv: &str) -> Binding {
    Binding { space: space.into(), conversation: conv.into(), min_sequence: 0 }
}

const SUMMARY: &str = "machine:laptop-a";

#[test]
fn a_summary_seals_as_sr3_and_every_listed_device_opens_it() {
    let w = dir("w");
    let r = dir("r");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let reader = load_or_create(&r).unwrap();
    let t = trust_of(&admin, vec![device_entry(&team_device(&writer)), device_entry(&team_device(&reader))]);

    let rec = seal_summary_for_devices(&writer, &t, "personal", SUMMARY, 3, b"{\"machine\":\"laptop-a\"}").unwrap();
    assert_eq!(&rec[..3], b"SR3", "a summary is sealed as SR3");
    let opened = open_summary_for_device(&reader, &t, &expect("personal", SUMMARY), &rec).unwrap();
    assert_eq!(opened.content, b"{\"machine\":\"laptop-a\"}");
    assert_eq!(opened.sequence, 3);
    assert_eq!(open_own_summary_for_device(&writer, &expect("personal", SUMMARY), &rec).unwrap(), opened.content);
    let _ = std::fs::remove_dir_all(&w);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_seal_to_a_device_without_a_kem_key_is_refused_naming_it() {
    let w = dir("legacy-w");
    let old = dir("legacy-old");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let old_device = load_or_create(&old).unwrap();
    // The old device's entry is the 64-byte layout: its signing key and box key only.
    let mut legacy = old_device.public_signing().to_vec();
    legacy.extend_from_slice(old_device.public_box());
    let t = trust_of(&admin, vec![device_entry(&team_device(&writer)), legacy.clone()]);

    let err = seal_summary_for_devices(&writer, &t, "personal", SUMMARY, 1, b"x").unwrap_err();
    assert_eq!(err, SealError::NoKemKey { device: fingerprint(&legacy) }, "the error names the device");
    let _ = std::fs::remove_dir_all(&w);
    let _ = std::fs::remove_dir_all(&old);
}

#[test]
fn an_sr2_summary_is_refused_as_the_classical_wrap() {
    let w = dir("sr2-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust_of(&admin, vec![device_entry(&team_device(&writer))]);
    let sr2 = seal_for_devices(&writer, &t, "personal", SUMMARY, 1, b"old summary").unwrap();

    assert_eq!(open_summary_for_device(&writer, &t, &expect("personal", SUMMARY), &sr2).unwrap_err(),
        SealError::ClassicalSummary, "an SR2 summary is refused by name, not read");
    assert_eq!(open_stored_for_writer(&writer, &t, &expect("personal", SUMMARY), &sr2).unwrap(), b"old summary",
        "the session path still reads SR2");
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn a_summary_from_an_unlisted_writer_or_for_another_machine_is_not_opened() {
    let w = dir("unl-w");
    let r = dir("unl-r");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let reader = load_or_create(&r).unwrap();
    let reader_only = trust_of(&admin, vec![device_entry(&team_device(&reader))]);
    let rec = seal_summary_for_devices(&writer, &reader_only, "personal", SUMMARY, 1, b"x").unwrap();
    assert_eq!(open_summary_for_device(&reader, &reader_only, &expect("personal", SUMMARY), &rec).unwrap_err(),
        SealError::UnknownAuthor, "a writer the list does not name is not opened");

    let both = trust_of(&admin, vec![device_entry(&team_device(&writer)), device_entry(&team_device(&reader))]);
    let rec = seal_summary_for_devices(&writer, &both, "personal", SUMMARY, 1, b"x").unwrap();
    assert!(open_summary_for_device(&reader, &both, &expect("personal", "machine:other"), &rec).is_err(),
        "a summary for one machine is not opened as another's");
    let _ = std::fs::remove_dir_all(&w);
    let _ = std::fs::remove_dir_all(&r);
}

/// The shared vectors: a summary sealed once, with the reader's keys and the signed list it was sealed under. Both
/// crates open the same file. Regenerate with `SR3_WRITE_VECTORS=1 cargo test --test summary_sr3 -- --ignored`.
#[test]
#[ignore = "writes the shared vectors; run with SR3_WRITE_VECTORS=1"]
fn write_the_shared_vectors() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sesync-team/tests/fixtures/sr3/vectors.json");
    let w = dir("vec-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust_of(&admin, vec![device_entry(&team_device(&writer))]);
    let rec = seal_summary_for_devices(&writer, &t, "personal", SUMMARY, 7, b"{\"machine\":\"laptop-a\",\"sessions\":[]}")
        .unwrap();
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let kem_seed = writer.kem_seed().unwrap();
    let doc = serde_json::json!({
        "space": "personal",
        "conversation": SUMMARY,
        "sequence": 7,
        "admin_public": hex(&admin.public_key()),
        "signed_list": hex(t.signed_list()),
        "signing_pkcs8": hex(writer.signing_pkcs8()),
        "box_secret": hex(writer.box_secret()),
        "kem_seed": hex(kem_seed),
        "record": hex(&rec),
        "plaintext": String::from_utf8(b"{\"machine\":\"laptop-a\",\"sessions\":[]}".to_vec()).unwrap(),
    });
    if std::env::var("SR3_WRITE_VECTORS").is_ok() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap() + "\n").unwrap();
    }
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn the_shared_vectors_open_back_to_their_plaintext() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sesync-team/tests/fixtures/sr3/vectors.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let field = |k: &str| v[k].as_str().unwrap().to_string();
    let unhex = |s: &str| -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    };
    // The reader's device file, written as `load_or_create` lays it out, so the reader is the vector's device.
    let r = dir("vec-r");
    std::fs::create_dir_all(&r).unwrap();
    let file = format!("signing={}\nbox={}\nkem={}\n", field("signing_pkcs8"), field("box_secret"), field("kem_seed"));
    let key_path = r.join("device.key");
    std::fs::write(&key_path, file).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let reader = load_or_create(&r).unwrap();
    let trust = Trust::new(unhex(&field("admin_public")), unhex(&field("signed_list")));
    let rec = unhex(&field("record"));
    let opened = open_summary_for_device(&reader, &trust, &expect("personal", &field("conversation")), &rec).unwrap();
    assert_eq!(opened.content, field("plaintext").as_bytes());
    assert_eq!(opened.sequence, v["sequence"].as_u64().unwrap());
    let _ = std::fs::remove_dir_all(&r);
}
