//! The shared `v3seal` vectors (`tests/fixtures/v3seal/vectors.json`): every byte of a sealed prompt is pinned, so
//! the Rust sealer, the Rust opener and any other implementation (the app) agree on one format.

use crypto_box::SecretKey;
use ml_kem::kem::KeyExport;
use ml_kem::{DecapsulationKey, MlKem768, Seed};
use ring::signature::{Ed25519KeyPair, KeyPair};
use sesync::bridge::v3seal::{self, Ephemeral, MachineKeys, Recipient, Target};

const VECTORS: &str = include_str!("fixtures/v3seal/vectors.json");

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn field(v: &serde_json::Value, key: &str) -> Vec<u8> {
    unhex(v[key].as_str().unwrap_or_else(|| panic!("the vectors name {key}")))
}

#[test]
fn the_vectors_seal_to_the_same_bytes_and_open_back_to_the_same_prompt() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(v["version"], 3);

    let secret: [u8; 32] = field(&v, "machine_x25519_secret").try_into().unwrap();
    let x25519 = SecretKey::from_bytes(secret);
    assert_eq!(x25519.public_key().as_bytes().to_vec(), field(&v, "machine_x25519_public"),
        "the machine's X25519 public key derives from its secret");
    let kem_seed: [u8; 64] = field(&v, "machine_kem_seed").try_into().unwrap();
    let decaps = DecapsulationKey::<MlKem768>::from_seed(Seed::from(kem_seed));
    let kem_pub = decaps.encapsulation_key().to_bytes().to_vec();
    assert_eq!(kem_pub, field(&v, "machine_kem_pub"), "the ML-KEM public key derives from its seed");

    let pkcs8 = field(&v, "signer_pkcs8");
    let signer = Ed25519KeyPair::from_pkcs8(&pkcs8).unwrap();
    assert_eq!(signer.public_key().as_ref(), field(&v, "signer_public").as_slice());

    let recipient = Recipient { x25519: x25519.public_key(), kem: kem_pub };
    let eph = Ephemeral {
        x25519: field(&v, "ephemeral_x25519").try_into().unwrap(),
        kem_seed: field(&v, "ephemeral_kem_seed").try_into().unwrap(),
        kem_m: field(&v, "ephemeral_kem_m").try_into().unwrap(),
    };
    let prompt: v3seal::Prompt = serde_json::from_value(v["prompt"].clone()).unwrap();
    let sealed = v3seal::seal(&recipient, &signer, &prompt, &eph, sesync_protocol::mailbox::MAIL_MAX_ENVELOPE).unwrap();
    assert_eq!(sealed, field(&v, "envelope"), "the envelope bytes match the shared vector");

    let keys = MachineKeys { x25519, kem: decaps };
    let opened = v3seal::open(&keys, &sealed).unwrap();
    assert_eq!(opened.text, "run the tests");
    assert_eq!(opened.target, Target::Conversation("conv-1".into()));
    assert_eq!(opened.signer, signer.public_key().as_ref());
}

#[test]
fn the_vector_envelope_has_the_documented_layout() {
    let v: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
    let envelope = field(&v, "envelope");
    assert_eq!(&envelope[..3], b"SV3", "the magic");
    assert_eq!(envelope.len() % 1024, 0, "padded to a kilobyte");
    assert_eq!(&envelope[3 + 32 + 1184 + 1088..3 + 32 + 1184 + 1088 + 8], &1u64.to_be_bytes(), "the counter is 1");
}
