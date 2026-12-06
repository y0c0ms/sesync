//! Team session records as SR3, and the SR2 records a transition still reads: the shared vectors, written once by
//! the ignored writer and opened back by the client and, for SR3 and SR2 alike, by the shared crate in
//! `sesync-team/tests/session_vectors.rs`. Regenerate with `SR3_WRITE_VECTORS=1 cargo test --test session_sr3 -- --ignored`.
use sesync::device_keys::{load_or_create, DeviceFile};
use sesync::sealed::{open_for_device, seal_for_devices, Trust};
use sesync_team::membership::{device_entry, Device, MemberList};
use sesync_team::session_keys::{seal_session_bound, session_aad, wrap_for, DataKey};
use sesync_team::signed_records::{seal_sr2_record, Binding, Format};

const SESSION: &str = "ses_shared";
const TEXT: &[u8] = b"{\"type\":\"message\",\"text\":\"the shared session text\"}";

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-session-sr3-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn team_device(d: &DeviceFile) -> Device {
    d.device().unwrap()
}

fn trust_of(admin: &Device, entries: Vec<Vec<u8>>) -> Trust {
    Trust::new(admin.public_key(), MemberList::new(1, entries).sign(admin).to_bytes())
}

fn expect(conv: &str) -> Binding {
    Binding { space: "personal".into(), conversation: conv.into(), min_sequence: 0 }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// The reader's device file, written as `load_or_create` lays it out, so the reader is the vector's device.
fn reader_from(field: &dyn Fn(&str) -> String, dir_name: &str) -> (DeviceFile, std::path::PathBuf) {
    let r = dir(dir_name);
    std::fs::create_dir_all(&r).unwrap();
    let key_path = r.join("device.key");
    std::fs::write(&key_path, format!("signing={}\nbox={}\nkem={}\n",
        field("signing_pkcs8"), field("box_secret"), field("kem_seed"))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    (load_or_create(&r).unwrap(), r)
}

/// The shared vectors: one SR3 session and one SR2 session, both sealed to the same reader, with the signed list
/// they were sealed under. Both crates open the same two files.
#[test]
#[ignore = "writes the shared vectors; run with SR3_WRITE_VECTORS=1"]
fn write_the_shared_session_vectors() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sesync-team/tests/fixtures");
    let w = dir("vec-w");
    let admin = Device::generate();
    let writer = load_or_create(&w).unwrap();
    let t = trust_of(&admin, vec![device_entry(&team_device(&writer))]);

    let sr3 = seal_for_devices(&writer, &t, "personal", SESSION, 4, TEXT).unwrap();
    let key = DataKey::random();
    let mut framed = vec![0x00u8];
    framed.extend_from_slice(TEXT);
    let body = seal_session_bound(&key, &session_aad("personal", SESSION, 4), &framed).unwrap();
    let wraps = wrap_for(&key, &t.verifier().unwrap().box_keys()).unwrap();
    let mut payload = (wraps.len() as u32).to_be_bytes().to_vec();
    for wr in &wraps {
        payload.extend_from_slice(&(wr.device.len() as u32).to_be_bytes());
        payload.extend_from_slice(&wr.device);
        payload.extend_from_slice(&(wr.sealed.len() as u32).to_be_bytes());
        payload.extend_from_slice(&wr.sealed);
    }
    payload.extend_from_slice(&body);
    let sr2 = seal_sr2_record(&team_device(&writer), t.version().unwrap(), 4, "personal", SESSION, &payload).unwrap();

    let keys = serde_json::json!({
        "space": "personal",
        "conversation": SESSION,
        "sequence": 4,
        "admin_public": hex(&admin.public_key()),
        "signed_list": hex(t.signed_list()),
        "signing_pkcs8": hex(writer.signing_pkcs8()),
        "box_secret": hex(writer.box_secret()),
        "kem_seed": hex(writer.kem_seed().unwrap()),
        "plaintext": String::from_utf8(TEXT.to_vec()).unwrap(),
    });
    let mut sr3_doc = keys.clone();
    sr3_doc["record"] = serde_json::json!(hex(&sr3));
    let mut sr2_doc = keys;
    sr2_doc["record"] = serde_json::json!(hex(&sr2));
    if std::env::var("SR3_WRITE_VECTORS").is_ok() {
        std::fs::create_dir_all(root.join("sr3")).unwrap();
        std::fs::create_dir_all(root.join("sr2")).unwrap();
        std::fs::write(root.join("sr3/sessions.json"), serde_json::to_string_pretty(&sr3_doc).unwrap() + "\n").unwrap();
        std::fs::write(root.join("sr2/legacy.json"), serde_json::to_string_pretty(&sr2_doc).unwrap() + "\n").unwrap();
    }
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn the_shared_session_vectors_open_back_through_the_client() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sesync-team/tests/fixtures");
    for (file, format) in [("sr3/sessions.json", Format::Sr3), ("sr2/legacy.json", Format::Sr2)] {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join(file)).unwrap()).unwrap();
        let field = |k: &str| v[k].as_str().unwrap().to_string();
        let (reader, r) = reader_from(&field, &format!("vec-{}", file.replace('/', "-")));
        let trust = Trust::new(unhex(&field("admin_public")), unhex(&field("signed_list")));
        let rec = unhex(&field("record"));
        let opened = open_for_device(&reader, &trust, &expect(&field("conversation")), &rec).unwrap();
        assert_eq!(opened.content, field("plaintext").as_bytes(), "{file} opens back to its plaintext");
        assert_eq!(opened.sequence, v["sequence"].as_u64().unwrap());
        assert_eq!(opened.format, format, "{file} is read in the container it was sealed in");
        let _ = std::fs::remove_dir_all(&r);
    }
}
