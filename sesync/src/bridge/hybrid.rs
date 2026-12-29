//! The hybrid handshake (protocol v3). Its clients are the phone app and `sesync machine`. An app from before it still
//! has Orca's legacy channel (`e2ee`), which has no post-quantum part.
//!
//! 1. Client → plaintext `{"type":"e2ee_hello","v":3,"publicKeyB64":X25519,"mlkemEncapsulationKeyB64":EK,"deviceTagB64":TAG}`:
//!    a fresh X25519 key and a fresh ML-KEM-768 encapsulation key. TAG is optional and only says who knocks
//!    (`hello_tag`); it is no login.
//! 2. Bridge → plaintext `{"type":"e2ee_ready","v":3,"mlkemCiphertextB64":CT}`: it encapsulates to EK.
//! 3. Both hold two secrets: X25519 between the client's key and the bridge's pinned key (the one the pairing
//!    offer carries), and the ML-KEM shared key. HKDF-SHA384 over both, salted with this protocol's label and
//!    bound to a SHA-384 of the transcript (both X25519 keys, EK, CT), gives one AES-256-GCM key per direction.
//!
//! A recorded session needs both secrets to read: the ML-KEM one is fresh per connection, so breaking X25519 later
//! is not enough. The bridge is still authenticated only by its X25519 key (pinned by the offer): a signature
//! with ML-DSA would be needed against an attacker who breaks X25519 while the connection is live (docs/BRIDGE.md). That
//! key is long-lived: whoever steals `server.key` leaves old recordings to the ML-KEM half alone.
//!
//! `tests/fixtures/hybrid/vectors.json` pins every byte of this. The app's TypeScript is tested against the same file.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crypto_box::{PublicKey, SecretKey};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ml_kem::kem::{Decapsulate, KeyExport, TryKeyInit};
use ml_kem::{DecapsulationKey, EncapsulationKey, MlKem768, Seed, B32};
use ring::digest::{self, SHA384};
use ring::{hkdf, hmac};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

/// The hello's `v` for this handshake.
pub const VERSION: u64 = 3;
/// The HKDF salt: names the protocol and its parts, so these keys can never equal another protocol's.
const LABEL: &[u8] = b"sesync bridge v3: X25519 + ML-KEM-768, HKDF-SHA384, AES-256-GCM";

/// The two traffic keys a handshake yields. Wiped when dropped, as every secret of a handshake is here; the copies inside
/// `ring` (the HKDF state, the AES keys of an open connection) are not ours to wipe.
pub struct Keys {
    pub client_to_bridge: [u8; 32],
    pub bridge_to_client: [u8; 32],
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.client_to_bridge.zeroize();
        self.bridge_to_client.zeroize();
    }
}

/// What the hello tag is a MAC of, before the hello's keys.
const TAG_LABEL: &[u8] = b"sesync bridge v3: who knocks";

/// A client's hello, parsed but not trusted.
pub struct Hello {
    pub client: PublicKey,
    pub encapsulation_key: Vec<u8>,
    pub device_tag: Option<Vec<u8>>,
}

impl Hello {
    /// The hello's fields. Whether the ML-KEM key is one is `accept`'s to say.
    pub fn parse(hello: &Value) -> Result<Hello, String> {
        let bytes = |field: &str| hello[field].as_str().and_then(|b64| STANDARD.decode(b64).ok());
        Ok(Hello {
            client: bytes("publicKeyB64").and_then(|raw| PublicKey::from_slice(&raw).ok()).ok_or("Invalid public key")?,
            encapsulation_key: bytes("mlkemEncapsulationKeyB64").ok_or("the ML-KEM key is not base64")?,
            device_tag: bytes("deviceTagB64"),
        })
    }
}

/// Which paired device sends this hello: HMAC-SHA256 over the hello's own fresh keys, under the SHA-256 of the device's
/// token, which is all the bridge stores of it. It lets a paired device in while its address is refused (`door`). The
/// login is the sealed token: a copied tag opens no channel, because the copier lacks the keys it was made for. Fresh
/// keys make every tag different, so it names nobody to a listener.
pub fn hello_tag(token_sha256: &[u8; 32], client: &PublicKey, encapsulation_key: &[u8]) -> [u8; 32] {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, token_sha256), &tagged(client, encapsulation_key));
    tag.as_ref().try_into().expect("a SHA-256 MAC has 32 bytes")
}

/// Whether `tag` is that device's for these keys, compared in constant time.
pub fn tag_matches(tag: &[u8], token_sha256: &[u8; 32], client: &PublicKey, encapsulation_key: &[u8]) -> bool {
    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, token_sha256), &tagged(client, encapsulation_key), tag).is_ok()
}

fn tagged(client: &PublicKey, encapsulation_key: &[u8]) -> Vec<u8> {
    [TAG_LABEL, client.as_bytes().as_slice(), encapsulation_key].concat()
}

/// The bridge's side: from the client's hello, the `e2ee_ready` reply and the keys.
pub fn accept(bridge: &SecretKey, hello: &Hello) -> Result<(Value, Keys), String> {
    let mut m = Zeroizing::new([0u8; 32]);
    SystemRandom::new().fill(&mut *m).map_err(|_| "no randomness for a key".to_string())?;
    accept_with(bridge, hello, &m)
}

/// `accept` with the encapsulation's randomness given: only the vectors fix it.
fn accept_with(bridge: &SecretKey, hello: &Hello, m: &[u8; 32]) -> Result<(Value, Keys), String> {
    let ek = EncapsulationKey::<MlKem768>::new_from_slice(&hello.encapsulation_key)
        .map_err(|_| "the ML-KEM key is not an ML-KEM-768 encapsulation key".to_string())?;
    let (ct, mut shared) = ek.encapsulate_deterministic(&B32::from(*m));
    let transcript =
        Transcript { client: &hello.client, bridge: &bridge.public_key(), ek: &hello.encapsulation_key, ct: ct.as_slice() };
    let keys = derive(bridge, &hello.client, &transcript, shared.as_slice());
    shared.as_mut_slice().zeroize();
    let keys = keys?;
    let ready = json!({ "type": "e2ee_ready", "v": VERSION, "mlkemCiphertextB64": STANDARD.encode(ct.as_slice()) });
    Ok((ready, keys))
}

/// The client's side between its hello and the bridge's reply.
pub struct Pending {
    secret: SecretKey,
    decapsulation: DecapsulationKey<MlKem768>,
    encapsulation_key: Vec<u8>,
}

/// Start a handshake as the device with this token: the hello to send and what `finish` needs.
pub fn begin(device_token: &str) -> Result<(Value, Pending), String> {
    let (mut secret, mut seed) = (Zeroizing::new([0u8; 32]), Zeroizing::new([0u8; 64]));
    for part in [&mut secret[..], &mut seed[..]] {
        SystemRandom::new().fill(part).map_err(|_| "no randomness for a key".to_string())?;
    }
    Ok(begin_with(device_token, &secret, &seed))
}

/// `begin` with the randomness given: only the vectors fix it.
fn begin_with(device_token: &str, secret: &[u8; 32], seed: &[u8; 64]) -> (Value, Pending) {
    let secret = SecretKey::from_bytes(*secret);
    let decapsulation = DecapsulationKey::<MlKem768>::from_seed(Seed::from(*seed));
    let encapsulation_key = decapsulation.encapsulation_key().to_bytes().to_vec();
    let tag = hello_tag(&super::devices::token_digest(device_token), &secret.public_key(), &encapsulation_key);
    let hello = json!({
        "type": "e2ee_hello",
        "v": VERSION,
        "publicKeyB64": STANDARD.encode(secret.public_key().as_bytes()),
        "mlkemEncapsulationKeyB64": STANDARD.encode(&encapsulation_key),
        "deviceTagB64": STANDARD.encode(tag),
    });
    (hello, Pending { secret, decapsulation, encapsulation_key })
}

/// Finish a handshake with the bridge's pinned key and its `e2ee_ready` reply. A reply without this handshake's
/// ciphertext (a bridge that only speaks the legacy channel) is refused: there is no fallback to it.
pub fn finish(pending: Pending, bridge: &PublicKey, ready: &Value) -> Result<Keys, String> {
    if ready["type"] != "e2ee_ready" || ready["v"] != VERSION {
        return Err("that bridge does not speak the hybrid (ML-KEM) handshake; update sesync there".into());
    }
    let ct = ready["mlkemCiphertextB64"]
        .as_str()
        .and_then(|b64| STANDARD.decode(b64).ok())
        .ok_or("the bridge's reply has no ML-KEM ciphertext")?;
    let mut shared = pending
        .decapsulation
        .decapsulate_slice(&ct)
        .map_err(|_| "the bridge's ML-KEM ciphertext has the wrong length".to_string())?;
    let client = pending.secret.public_key();
    let transcript = Transcript { client: &client, bridge, ek: &pending.encapsulation_key, ct: &ct };
    let keys = derive(&pending.secret, bridge, &transcript, shared.as_slice());
    shared.as_mut_slice().zeroize();
    keys
}

/// What both sides sent, in role order: it binds the keys to this exchange.
struct Transcript<'a> {
    client: &'a PublicKey,
    bridge: &'a PublicKey,
    ek: &'a [u8],
    ct: &'a [u8],
}

/// HKDF-SHA384 over the X25519 secret (this side's `secret` with the `peer`'s public key) and the ML-KEM one.
fn derive(secret: &SecretKey, peer: &PublicKey, transcript: &Transcript, ml_kem: &[u8]) -> Result<Keys, String> {
    let own = Zeroizing::new(secret.to_bytes());
    let x25519 = Zeroizing::new(MontgomeryPoint(*peer.as_bytes()).mul_clamped(*own).to_bytes());
    if *x25519 == [0u8; 32] {
        return Err("the peer's X25519 key is a low-order point".into());
    }
    let mut bound = Vec::with_capacity(64 + transcript.ek.len() + transcript.ct.len());
    for part in [transcript.client.as_bytes().as_slice(), transcript.bridge.as_bytes(), transcript.ek, transcript.ct] {
        bound.extend_from_slice(part);
    }
    let hash = digest::digest(&SHA384, &bound);
    // Never grown, so no copy of it stays behind.
    let mut ikm = Zeroizing::new(Vec::with_capacity(32 + ml_kem.len()));
    ikm.extend_from_slice(&*x25519);
    ikm.extend_from_slice(ml_kem);
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA384, LABEL).extract(&ikm);
    let expand = |direction: &[u8], key: &mut [u8; 32]| {
        prk.expand(&[direction, hash.as_ref()], Len32)
            .and_then(|okm| okm.fill(key))
            .map_err(|_| "key derivation failed".to_string())
    };
    let mut keys = Keys { client_to_bridge: [0; 32], bridge_to_client: [0; 32] };
    expand(b"client to bridge", &mut keys.client_to_bridge)?;
    expand(b"bridge to client", &mut keys.bridge_to_client)?;
    Ok(keys)
}

/// The keys of a sealed mailbox envelope (`bridge::v3seal`): the handshake's own derivation, with the ML-KEM
/// half from a static key the receiver holds. `client` is the sender's ephemeral X25519 public key and
/// `bridge` the receiver's pinned one; `secret` and `peer` are this side's key and the other side's public
/// half, whichever of the two pairs it holds.
pub(crate) fn envelope_keys(secret: &SecretKey, peer: &PublicKey, client: &PublicKey, bridge: &PublicKey,
                           encapsulation_key: &[u8], ciphertext: &[u8], ml_kem: &[u8]) -> Result<Keys, String>
{
    let transcript = Transcript { client, bridge, ek: encapsulation_key, ct: ciphertext };
    derive(secret, peer, &transcript, ml_kem)
}

struct Len32;

impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::e2ee::{Channel, Side};
    use std::path::Path;

    const TOKEN: &str = "example-device-token-for-the-vectors-only-0";

    fn bridge_key() -> SecretKey {
        SecretKey::from_bytes([2; 32])
    }

    /// A full handshake: the hello a client sends, the bridge's reply, and the keys each side ends with.
    fn handshake() -> (Keys, Keys, Value) {
        let bridge = bridge_key();
        let (hello, pending) = begin(TOKEN).unwrap();
        let (ready, bridge_keys) = accept(&bridge, &Hello::parse(&hello).unwrap()).unwrap();
        let client_keys = finish(pending, &bridge.public_key(), &ready).unwrap();
        (client_keys, bridge_keys, ready)
    }

    #[test]
    fn both_sides_derive_the_same_two_keys_and_each_connection_gets_new_ones() {
        let (client, bridge, _) = handshake();
        assert_eq!(client.client_to_bridge, bridge.client_to_bridge);
        assert_eq!(client.bridge_to_client, bridge.bridge_to_client);
        assert_ne!(client.client_to_bridge, client.bridge_to_client, "each direction has its own key");
        let (again, _, _) = handshake();
        assert_ne!(again.client_to_bridge, client.client_to_bridge, "fresh keys per connection");
        let (c, b) = (Channel::hybrid(&client, Side::Client), Channel::hybrid(&bridge, Side::Bridge));
        assert_eq!(b.open(&c.seal("status.get").unwrap()).as_deref(), Some("status.get"));
    }

    #[test]
    fn a_client_that_pinned_another_bridge_key_or_got_a_changed_ciphertext_shares_no_key() {
        let bridge = bridge_key();
        let (hello, pending) = begin(TOKEN).unwrap();
        let (ready, bridge_keys) = accept(&bridge, &Hello::parse(&hello).unwrap()).unwrap();
        let impostor = SecretKey::from_bytes([5; 32]).public_key();
        let pinned_other = finish(pending, &impostor, &ready).unwrap();
        assert_ne!(pinned_other.client_to_bridge, bridge_keys.client_to_bridge, "the X25519 half binds the pinned key");

        let (hello, pending) = begin(TOKEN).unwrap();
        let (mut ready, bridge_keys) = accept(&bridge, &Hello::parse(&hello).unwrap()).unwrap();
        let mut ct = STANDARD.decode(ready["mlkemCiphertextB64"].as_str().unwrap()).unwrap();
        ct[0] ^= 1;
        ready["mlkemCiphertextB64"] = json!(STANDARD.encode(&ct));
        let changed = finish(pending, &bridge.public_key(), &ready).unwrap();
        assert_ne!(changed.client_to_bridge, bridge_keys.client_to_bridge, "the ML-KEM half binds the ciphertext");
    }

    #[test]
    fn dropped_keys_leave_nothing_in_memory() {
        let mut keys = std::mem::ManuallyDrop::new(Keys { client_to_bridge: [7; 32], bridge_to_client: [9; 32] });
        let at: *const Keys = &*keys;
        // SAFETY: dropped once, here. The place stays allocated and is plain bytes, which is what is read.
        let left = unsafe {
            std::mem::ManuallyDrop::drop(&mut keys);
            std::ptr::read_volatile(at.cast::<[u8; 64]>())
        };
        assert_eq!(left, [0; 64]);
    }

    #[test]
    fn a_legacy_ready_or_a_broken_hello_is_refused_with_no_fallback() {
        let (_, pending) = begin(TOKEN).unwrap();
        let legacy = json!({ "type": "e2ee_ready" });
        let err = finish(pending, &bridge_key().public_key(), &legacy).err().unwrap();
        assert!(err.contains("hybrid"), "{err}");
        let (_, pending) = begin(TOKEN).unwrap();
        let short = json!({ "type": "e2ee_ready", "v": VERSION, "mlkemCiphertextB64": STANDARD.encode([0u8; 10]) });
        assert!(finish(pending, &bridge_key().public_key(), &short).is_err());

        let (hello, _) = begin(TOKEN).unwrap();
        let with = |field: &str, value: Value| {
            let mut hello = hello.clone();
            hello[field] = value;
            Hello::parse(&hello).and_then(|hello| accept(&bridge_key(), &hello))
        };
        assert!(with("deviceTagB64", Value::Null).is_ok(), "a sesync from before the tag");
        assert!(with("mlkemEncapsulationKeyB64", json!(STANDARD.encode([0u8; 100]))).is_err(), "not an ML-KEM-768 key");
        assert!(with("mlkemEncapsulationKeyB64", json!("!!")).is_err());
        assert!(with("publicKeyB64", json!(STANDARD.encode([4u8; 31]))).is_err());
        assert!(with("publicKeyB64", json!(STANDARD.encode([0u8; 32]))).is_err(), "a low-order point");
    }

    /// The handshake and first frames for fixed randomness: what both implementations must produce, byte for byte.
    fn vectors() -> Value {
        const SECRET: [u8; 32] = [0x11; 32];
        const BRIDGE: [u8; 32] = [0x22; 32];
        const SEED: [u8; 64] = [0x33; 64];
        const M: [u8; 32] = [0x44; 32];
        let bridge = SecretKey::from_bytes(BRIDGE);
        let (hello, pending) = begin_with(TOKEN, &SECRET, &SEED);
        let (ready, keys) = accept_with(&bridge, &Hello::parse(&hello).unwrap(), &M).unwrap();
        let client_keys = finish(pending, &bridge.public_key(), &ready).unwrap();
        assert_eq!(client_keys.client_to_bridge, keys.client_to_bridge);
        let (client, server) = (Channel::hybrid(&keys, Side::Client), Channel::hybrid(&keys, Side::Bridge));
        let sent: Vec<Value> = ["{\"type\":\"e2ee_auth\"}", "status.get é 你好"].iter()
            .map(|text| json!({ "text": text, "frameB64": client.seal(text).unwrap() })).collect();
        json!({
            "about": "Protocol v3 of the sesync bridge (docs/BRIDGE.md, Framing). The same file is in sesync and in the app; \
                      both test against it. All keys and the token are made up.",
            "deviceToken": TOKEN,
            "clientX25519SecretB64": STANDARD.encode(SECRET),
            "clientMlkemSeedB64": STANDARD.encode(SEED),
            "bridgeX25519SecretB64": STANDARD.encode(BRIDGE),
            "bridgeX25519PublicB64": STANDARD.encode(bridge.public_key().as_bytes()),
            "bridgeEncapsulationRandomnessB64": STANDARD.encode(M),
            "hello": hello,
            "ready": ready,
            "clientToBridgeKeyB64": STANDARD.encode(keys.client_to_bridge),
            "bridgeToClientKeyB64": STANDARD.encode(keys.bridge_to_client),
            "clientToBridge": sent,
            "bridgeToClient": [
                { "text": "{\"type\":\"e2ee_authenticated\"}", "frameB64": server.seal("{\"type\":\"e2ee_authenticated\"}").unwrap() },
                { "binaryB64": STANDARD.encode([0u8, 255, 7]), "frameB64": STANDARD.encode(server.seal_bytes(&[0, 255, 7]).unwrap()) },
                { "text": "", "frameB64": server.seal("").unwrap() },
            ],
        })
    }

    #[test]
    fn the_shared_vectors_are_what_this_code_produces() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/hybrid/vectors.json");
        let made = format!("{}\n", serde_json::to_string_pretty(&vectors()).unwrap());
        if std::env::var_os("SESYNC_WRITE_VECTORS").is_some() {
            std::fs::create_dir_all(Path::new(file).parent().unwrap()).unwrap();
            std::fs::write(file, &made).unwrap();
        }
        assert!(std::fs::read_to_string(file).unwrap() == made, "{file} differs: the protocol changed, and the app must too");
    }
}
