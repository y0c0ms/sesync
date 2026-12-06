//! The shared session vectors, opened with the shared crate alone (no client code): the SR3 session
//! (ML-KEM wrap) and the SR2 session a transition still reads (classical wrap). The same files are opened
//! through the client by `sesync/tests/session_sr3.rs`.
use sesync_team::kem_wrap::{decode_payload, unwrap_for as kem_unwrap};
use sesync_team::membership::{Device, SignedList, Verifier};
use sesync_team::session_keys::{open_session_bound, session_aad, unwrap_for, Wrap};
use sesync_team::signed_records::{open_record, Binding, Format};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn load(file: &str) -> serde_json::Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(file);
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn reader(v: &serde_json::Value) -> Device {
    let field = |k: &str| v[k].as_str().unwrap();
    Device::from_keys_with_kem(
        &unhex(field("signing_pkcs8")),
        unhex(field("box_secret")).try_into().unwrap(),
        unhex(field("kem_seed")).try_into().unwrap(),
    ).unwrap()
}

fn verifier(v: &serde_json::Value) -> Verifier {
    let signed = SignedList::from_bytes(&unhex(v["signed_list"].as_str().unwrap())).unwrap();
    let mut verifier = Verifier::new(unhex(v["admin_public"].as_str().unwrap()));
    verifier.accept(&signed).unwrap();
    verifier
}

#[test]
fn the_shared_sr3_session_opens_with_the_shared_crate() {
    let v = load("sr3/sessions.json");
    let space = v["space"].as_str().unwrap();
    let conversation = v["conversation"].as_str().unwrap();
    let sequence = v["sequence"].as_u64().unwrap();
    let expect = Binding { space: space.into(), conversation: conversation.into(), min_sequence: 0 };
    let opened = open_record(&verifier(&v), &expect, &unhex(v["record"].as_str().unwrap())).unwrap();
    assert_eq!(opened.format, Format::Sr3);
    assert_eq!(opened.sequence, sequence);
    let (wraps, body) = decode_payload(&opened.content).unwrap();
    let key = kem_unwrap(&reader(&v).kem_decapsulation().expect("the reader has a KEM key"), &wraps).unwrap();
    let framed = open_session_bound(&key, &session_aad(space, conversation, sequence), body).unwrap();
    assert_eq!(&framed[1..], v["plaintext"].as_str().unwrap().as_bytes());
}

/// The classical SR2 payload: `count (4) ‖ count × (device (4 + n) ‖ sealed (4 + n)) ‖ body`, as `sesync` frames it.
fn classical_payload(b: &[u8]) -> (Vec<Wrap>, Vec<u8>) {
    let mut i = 0usize;
    let u32_at = |i: &mut usize| {
        let n = u32::from_be_bytes(b[*i..*i + 4].try_into().unwrap()) as usize;
        *i += 4;
        n
    };
    let count = u32_at(&mut i);
    let mut wraps = Vec::new();
    for _ in 0..count {
        let dl = u32_at(&mut i);
        let device = b[i..i + dl].to_vec();
        i += dl;
        let sl = u32_at(&mut i);
        let sealed = b[i..i + sl].to_vec();
        i += sl;
        wraps.push(Wrap { device, sealed });
    }
    (wraps, b[i..].to_vec())
}

#[test]
fn the_shared_sr2_session_still_opens_with_the_shared_crate() {
    let v = load("sr2/legacy.json");
    let space = v["space"].as_str().unwrap();
    let conversation = v["conversation"].as_str().unwrap();
    let sequence = v["sequence"].as_u64().unwrap();
    let expect = Binding { space: space.into(), conversation: conversation.into(), min_sequence: 0 };
    let opened = open_record(&verifier(&v), &expect, &unhex(v["record"].as_str().unwrap())).unwrap();
    assert_eq!(opened.format, Format::Sr2, "the SR2 vector is read in its own container");
    let (wraps, body) = classical_payload(&opened.content);
    let key = unwrap_for(&reader(&v), &wraps).unwrap();
    let framed = open_session_bound(&key, &session_aad(space, conversation, sequence), &body).unwrap();
    assert_eq!(&framed[1..], v["plaintext"].as_str().unwrap().as_bytes());
}
