//! `v3seal`: a prompt sealed to a machine that may be asleep (design §6.2). The bridge's pinned X25519 key
//! and the machine's mailbox ML-KEM-768 key are both static, so the sender needs no round trip. Each
//! envelope has a fresh X25519 key and a fresh ML-KEM-768 key on the sender's side; the keys come from the
//! handshake's own derivation (`hybrid::envelope_keys`, HKDF-SHA384 with the handshake's label), and the
//! payload is AES-256-GCM. The plaintext is a JSON prompt signed by the sender's team device key.
//!
//! Envelope layout, all lengths fixed except the last:
//! `"SV3" ‖ e_v (32, X25519) ‖ ek_v (1184, ML-KEM-768) ‖ ct (1088, ML-KEM-768) ‖ counter (8, BE, = 1) ‖ AES-256-GCM(JSON ‖ spaces)`.
//! The nonce is four zero bytes then the counter. The JSON is padded with spaces so the envelope is a
//! multiple of 1 KiB: its length says nothing about the prompt. A fresh `e_v` and `ek_v` per envelope make
//! the fixed counter safe.
//!
//! The shared test vectors (`tests/fixtures/v3seal/vectors.json`) pin every byte of this format; the app
//! reimplements it against them.

use crate::bridge::hybrid;
use crypto_box::{PublicKey, SecretKey};
use ml_kem::kem::{Decapsulate, KeyExport, TryKeyInit};
use ml_kem::{DecapsulationKey, EncapsulationKey, MlKem768, Seed, B32};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use ring::{aead, digest};
use serde::{Deserialize, Serialize};

/// The prompt format's version. A prompt whose `v` differs is refused.
pub const VERSION: u64 = 3;
const MAGIC: &[u8; 3] = b"SV3";
/// An ML-KEM-768 encapsulation key, in bytes.
pub const KEM_KEY_LEN: usize = 1184;
/// An ML-KEM-768 ciphertext, in bytes.
pub const KEM_CIPHERTEXT_LEN: usize = 1088;
const COUNTER_LEN: usize = 8;
const TAG_LEN: usize = 16;
/// Envelopes are padded to a multiple of this, so their size does not show the prompt's length.
pub const PAD_TO: usize = 1024;
const HEADER_LEN: usize = MAGIC.len() + 32 + KEM_KEY_LEN + KEM_CIPHERTEXT_LEN;
const FIXED_LEN: usize = HEADER_LEN + COUNTER_LEN + TAG_LEN;

/// Where a prompt is typed: the conversation (its running pane) or one terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Conversation(String),
    Terminal(String),
}

/// The plaintext of an envelope. `signer` is the sender's Ed25519 device public key and `sig` its signature
/// over the transcript (`transcript`): the header, the target, the text, and the envelope's own ephemeral
/// keys, so no part can be moved to another envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub v: u64,
    pub kind: String,
    pub id: String,
    pub space: String,
    pub machine: String,
    /// The sending machine's id, as its own bridge names it. Display only: the signature is what counts.
    pub viewer: String,
    #[serde(with = "b64")]
    pub signer: Vec<u8>,
    pub created: u64,
    pub expires: u64,
    pub target: Target,
    pub text: String,
    pub enter: bool,
    #[serde(with = "b64", default)]
    pub sig: Vec<u8>,
}

/// The machine's static keys: the pinned X25519 key and the device's ML-KEM-768 key.
pub struct MachineKeys {
    pub x25519: SecretKey,
    pub kem: DecapsulationKey<MlKem768>,
}

impl MachineKeys {
    /// The keys a device opens envelopes with: its box key and its KEM seed (`device.key`).
    pub fn from_device(x25519: SecretKey, kem_seed: &[u8; 64]) -> MachineKeys {
        MachineKeys { x25519, kem: DecapsulationKey::<MlKem768>::from_seed(Seed::from(*kem_seed)) }
    }
}

/// The machine's public half of a sealed envelope: what a sender seals to.
pub struct Recipient {
    pub x25519: PublicKey,
    /// The mailbox ML-KEM-768 encapsulation key, 1184 bytes.
    pub kem: Vec<u8>,
}

/// The sender's per-envelope randomness. Random in production; fixed in the shared vectors.
pub struct Ephemeral {
    pub x25519: [u8; 32],
    pub kem_seed: [u8; 64],
    pub kem_m: [u8; 32],
}

impl Ephemeral {
    pub fn random() -> Result<Ephemeral, String> {
        let rng = SystemRandom::new();
        let mut eph = Ephemeral { x25519: [0; 32], kem_seed: [0; 64], kem_m: [0; 32] };
        for part in [&mut eph.x25519[..], &mut eph.kem_seed[..], &mut eph.kem_m[..]] {
            rng.fill(part).map_err(|_| "no system randomness for an envelope".to_string())?;
        }
        Ok(eph)
    }
}

/// The bytes a signature covers: every field of the prompt but `sig`, then the envelope's own keys and
/// ciphertext. Each part is length-prefixed, so two different prompts never share a transcript.
fn transcript(p: &Prompt, e_v: &[u8], ek_v: &[u8], ct: &[u8]) -> Vec<u8> {
    let target = match &p.target {
        Target::Conversation(c) => format!("conversation:{c}"),
        Target::Terminal(t) => format!("terminal:{t}"),
    };
    let created = p.created.to_string();
    let expires = p.expires.to_string();
    let parts: [&[u8]; 14] = [
        p.kind.as_bytes(), p.id.as_bytes(), p.space.as_bytes(), p.machine.as_bytes(), p.viewer.as_bytes(),
        created.as_bytes(), expires.as_bytes(), target.as_bytes(), p.text.as_bytes(),
        if p.enter { b"1" } else { b"0" }, &p.signer, e_v, ek_v, ct,
    ];
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}

fn transcript_digest(p: &Prompt, e_v: &[u8], ek_v: &[u8], ct: &[u8]) -> digest::Digest {
    digest::digest(&digest::SHA384, &transcript(p, e_v, ek_v, ct))
}

/// Seal `prompt` to `to`, signed by `signer`, with the sender's randomness `eph`. The prompt's `v`, `signer`
/// and `sig` are set here. Refused when the envelope would exceed `max_len` bytes.
pub fn seal(to: &Recipient, signer: &Ed25519KeyPair, prompt: &Prompt, eph: &Ephemeral, max_len: usize)
    -> Result<Vec<u8>, String>
{
    let e_v = SecretKey::from_bytes(eph.x25519);
    let e_v_pub = e_v.public_key();
    let ek_v = DecapsulationKey::<MlKem768>::from_seed(Seed::from(eph.kem_seed))
        .encapsulation_key().to_bytes().to_vec();
    let mkem = EncapsulationKey::<MlKem768>::new_from_slice(&to.kem)
        .map_err(|_| "the machine's mailbox key is not an ML-KEM-768 encapsulation key".to_string())?;
    let (ct, shared) = mkem.encapsulate_deterministic(&B32::from(eph.kem_m));
    let ct = ct.as_slice().to_vec();
    let keys = hybrid::envelope_keys(&e_v, &to.x25519, &e_v_pub, &to.x25519, &ek_v, &ct, shared.as_slice())?;

    let mut p = prompt.clone();
    p.v = VERSION;
    p.signer = signer.public_key().as_ref().to_vec();
    let sig = signer.sign(transcript_digest(&p, e_v_pub.as_bytes(), &ek_v, &ct).as_ref());
    p.sig = sig.as_ref().to_vec();
    let mut plain = serde_json::to_vec(&p).map_err(|e| e.to_string())?;

    let unpadded = FIXED_LEN + plain.len();
    let padded = unpadded.div_ceil(PAD_TO) * PAD_TO;
    if padded > max_len {
        return Err(format!("the prompt is too long for one envelope ({padded} bytes, at most {max_len})"));
    }
    plain.resize(plain.len() + (padded - unpadded), b' ');

    let counter: u64 = 1;
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &keys.client_to_bridge)
            .map_err(|_| "key derivation failed".to_string())?);
    key.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::empty(), &mut plain)
        .map_err(|_| "sealing failed".to_string())?;

    let mut out = Vec::with_capacity(HEADER_LEN + COUNTER_LEN + plain.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(e_v_pub.as_bytes());
    out.extend_from_slice(&ek_v);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&counter.to_be_bytes());
    out.extend_from_slice(&plain);
    Ok(out)
}

/// Open an envelope with the machine's keys. Returns the prompt only when the envelope decrypts, the format
/// and version match, and the signature verifies under the `signer` the prompt names. Whether that signer is
/// a listed team device is the caller's check (the applier holds the trust root).
pub fn open(keys: &MachineKeys, envelope: &[u8]) -> Result<Prompt, String> {
    if envelope.len() < FIXED_LEN || envelope.len() % PAD_TO != 0 || &envelope[..MAGIC.len()] != MAGIC {
        return Err("not a sealed prompt".into());
    }
    let mut at = MAGIC.len();
    let e_v_bytes = &envelope[at..at + 32];
    at += 32;
    let ek_v = &envelope[at..at + KEM_KEY_LEN];
    at += KEM_KEY_LEN;
    let ct = &envelope[at..at + KEM_CIPHERTEXT_LEN];
    at += KEM_CIPHERTEXT_LEN;
    let counter = u64::from_be_bytes(envelope[at..at + COUNTER_LEN].try_into().map_err(|_| "a counter")?);
    at += COUNTER_LEN;
    if counter != 1 {
        return Err("the envelope's counter is not 1".into());
    }
    let e_v = PublicKey::from_slice(e_v_bytes).map_err(|_| "the envelope's X25519 key is malformed".to_string())?;
    let shared = keys.kem.decapsulate_slice(ct)
        .map_err(|_| "the envelope's ML-KEM ciphertext has the wrong length".to_string())?;
    let mx = keys.x25519.public_key();
    let derived = hybrid::envelope_keys(&keys.x25519, &e_v, &e_v, &mx, ek_v, ct, shared.as_slice())?;

    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &derived.client_to_bridge)
            .map_err(|_| "key derivation failed".to_string())?);
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    let mut buf = envelope[at..].to_vec();
    let plain = key.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::empty(), &mut buf)
        .map_err(|_| "the envelope does not open with this machine's keys".to_string())?;
    let prompt: Prompt = serde_json::from_slice(plain).map_err(|_| "the prompt is not readable".to_string())?;
    if prompt.v != VERSION {
        return Err(format!("the prompt is version {}; this build reads version {VERSION}", prompt.v));
    }
    if prompt.signer.len() != 32 {
        return Err("the prompt's signer is not an Ed25519 key".into());
    }
    let signed = transcript_digest(&prompt, e_v_bytes, ek_v, ct);
    UnparsedPublicKey::new(&ED25519, &prompt.signer)
        .verify(signed.as_ref(), &prompt.sig)
        .map_err(|_| "the prompt's signature does not verify".to_string())?;
    Ok(prompt)
}

/// Base64 for the byte members of the prompt, as the rest of the bridge's JSON carries bytes.
mod b64 {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ml_kem::kem::KeyExport as _;

    /// The fixed inputs of the shared vectors. Changing one changes `tests/fixtures/v3seal/vectors.json`.
    pub(crate) const MACHINE_X25519: [u8; 32] = [0x11; 32];
    pub(crate) const MACHINE_KEM_SEED: [u8; 64] = [0x22; 64];
    pub(crate) const EPH_X25519: [u8; 32] = [0x33; 32];
    pub(crate) const EPH_KEM_SEED: [u8; 64] = [0x44; 64];
    pub(crate) const EPH_KEM_M: [u8; 32] = [0x55; 32];

    pub(crate) fn machine_keys() -> MachineKeys {
        MachineKeys {
            x25519: SecretKey::from_bytes(MACHINE_X25519),
            kem: DecapsulationKey::<MlKem768>::from_seed(Seed::from(MACHINE_KEM_SEED)),
        }
    }

    pub(crate) fn recipient() -> Recipient {
        let keys = machine_keys();
        Recipient {
            x25519: keys.x25519.public_key(),
            kem: keys.kem.encapsulation_key().to_bytes().to_vec(),
        }
    }

    pub(crate) fn prompt(text: &str) -> Prompt {
        Prompt {
            v: VERSION,
            kind: "prompt".into(),
            id: "7d3c1a9e-2b4f-4c6d-8e1f-0a9b8c7d6e5f".into(),
            space: "team-a".into(),
            machine: "box-2".into(),
            viewer: "box-1".into(),
            signer: Vec::new(),
            created: 1_000,
            expires: 2_000,
            target: Target::Conversation("conv-1".into()),
            text: text.into(),
            enter: true,
            sig: Vec::new(),
        }
    }

    pub(crate) fn signer(pkcs8: &[u8]) -> Ed25519KeyPair {
        Ed25519KeyPair::from_pkcs8(pkcs8).unwrap()
    }

    fn fresh_signer() -> (Vec<u8>, Ed25519KeyPair) {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap().as_ref().to_vec();
        let pair = signer(&pkcs8);
        (pkcs8, pair)
    }

    fn eph() -> Ephemeral {
        Ephemeral { x25519: EPH_X25519, kem_seed: EPH_KEM_SEED, kem_m: EPH_KEM_M }
    }

    #[test]
    fn a_sealed_prompt_opens_with_the_machine_keys_and_keeps_its_fields() {
        let (_, pair) = fresh_signer();
        let sealed = seal(&recipient(), &pair, &prompt("run the tests"), &eph(), MAIL_MAX).unwrap();
        let opened = open(&machine_keys(), &sealed).unwrap();
        assert_eq!(opened.text, "run the tests");
        assert_eq!(opened.target, Target::Conversation("conv-1".into()));
        assert_eq!(opened.signer, pair.public_key().as_ref(), "the signer is the sender's device key");
        assert_eq!(opened.id, prompt("").id);
    }

    #[test]
    fn an_envelope_is_padded_to_a_kilobyte_so_its_size_hides_the_length() {
        let (_, pair) = fresh_signer();
        let short = seal(&recipient(), &pair, &prompt("a"), &eph(), MAIL_MAX).unwrap();
        let longer = seal(&recipient(), &pair, &prompt("a bit longer, still one bucket"), &eph(), MAIL_MAX).unwrap();
        assert_eq!(short.len() % PAD_TO, 0);
        assert_eq!(short.len(), longer.len(), "two prompts in one bucket are the same size");
    }

    #[test]
    fn a_flipped_byte_anywhere_refuses_the_envelope() {
        let (_, pair) = fresh_signer();
        let sealed = seal(&recipient(), &pair, &prompt("run the tests"), &eph(), MAIL_MAX).unwrap();
        for at in [0, 10, MAGIC.len() + 40, HEADER_LEN + 3, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[at] ^= 1;
            assert!(open(&machine_keys(), &bad).is_err(), "a change at {at} is refused");
        }
    }

    #[test]
    fn another_machines_keys_open_nothing() {
        let (_, pair) = fresh_signer();
        let sealed = seal(&recipient(), &pair, &prompt("run the tests"), &eph(), MAIL_MAX).unwrap();
        let other = MachineKeys {
            x25519: SecretKey::from_bytes([0x99; 32]),
            kem: DecapsulationKey::<MlKem768>::from_seed(Seed::from([0x98; 64])),
        };
        assert!(open(&other, &sealed).is_err());
    }

    #[test]
    fn a_prompt_too_long_for_one_envelope_is_refused_before_it_is_sent() {
        let (_, pair) = fresh_signer();
        let big = "x".repeat(MAIL_MAX);
        let err = seal(&recipient(), &pair, &prompt(&big), &eph(), MAIL_MAX).unwrap_err();
        assert!(err.contains("too long"), "{err}");
    }

    #[test]
    fn a_wrong_size_or_magic_is_not_a_sealed_prompt() {
        assert!(open(&machine_keys(), b"SV3").is_err());
        let mut bytes = vec![0u8; FIXED_LEN + PAD_TO];
        bytes[0] = b'X';
        assert!(open(&machine_keys(), &bytes).is_err());
    }

    /// Writes the shared vectors' envelope and its inputs as JSON. Run once, by hand, to refresh
    /// `tests/fixtures/v3seal/vectors.json`:
    /// `cargo test --lib v3seal::tests::print_vectors -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_vectors() {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = signer(pkcs8.as_ref());
        let sealed = seal(&recipient(), &pair, &prompt("run the tests"), &eph(), MAIL_MAX).unwrap();
        let rec = recipient();
        let json = serde_json::json!({
            "version": VERSION,
            "machine_x25519_secret": hex(&MACHINE_X25519),
            "machine_kem_seed": hex(&MACHINE_KEM_SEED),
            "machine_x25519_public": hex(rec.x25519.as_bytes()),
            "machine_kem_pub": hex(&rec.kem),
            "signer_pkcs8": hex(pkcs8.as_ref()),
            "signer_public": hex(pair.public_key().as_ref()),
            "ephemeral_x25519": hex(&EPH_X25519),
            "ephemeral_kem_seed": hex(&EPH_KEM_SEED),
            "ephemeral_kem_m": hex(&EPH_KEM_M),
            "prompt": prompt("run the tests"),
            "envelope": hex(&sealed),
        });
        println!("{}", serde_json::to_string_pretty(&json).unwrap());
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// The largest envelope the registry accepts, for the tests that do not care about the bound.
#[cfg(test)]
const MAIL_MAX: usize = sesync_protocol::mailbox::MAIL_MAX_ENVELOPE;
