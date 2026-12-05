//! The SR3 shared vectors, opened with the shared crate alone (no client code): the signed list, the record's container,
//! the KEM wrap, and the session body. The same file is opened by `sesync/tests/summary_sr3.rs` through the client.
use sesync_team::kem_wrap::{decode_payload, unwrap_for};
use sesync_team::membership::{Device, SignedList, Verifier};
use sesync_team::session_keys::{open_session_bound, session_aad};
use sesync_team::signed_records::{open_summary_record, Binding};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn the_shared_sr3_vectors_open_with_the_shared_crate() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sr3/vectors.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let field = |k: &str| v[k].as_str().unwrap().to_string();

    let admin_public = unhex(&field("admin_public"));
    let signed = SignedList::from_bytes(&unhex(&field("signed_list"))).unwrap();
    let mut verifier = Verifier::new(admin_public);
    verifier.accept(&signed).unwrap();

    let reader = Device::from_keys_with_kem(
        &unhex(&field("signing_pkcs8")),
        unhex(&field("box_secret")).try_into().unwrap(),
        unhex(&field("kem_seed")).try_into().unwrap(),
    ).unwrap();
    let space = field("space");
    let conversation = field("conversation");
    let sequence = v["sequence"].as_u64().unwrap();
    let expect = Binding { space: space.clone(), conversation: conversation.clone(), min_sequence: 0 };

    let opened = open_summary_record(&verifier, &expect, &unhex(&field("record"))).unwrap();
    assert_eq!(opened.sequence, sequence);
    let (wraps, body) = decode_payload(&opened.content).unwrap();
    let decapsulation = reader.kem_decapsulation().expect("the vector's reader has a KEM key");
    let key = unwrap_for(&decapsulation, &wraps).unwrap();
    let framed = open_session_bound(&key, &session_aad(&space, &conversation, sequence), body).unwrap();
    assert_eq!(framed[0], 0x00, "the vector's body is stored, not compressed");
    assert_eq!(&framed[1..], field("plaintext").as_bytes());
}
