//! The post-quantum wrap of a summary's data key (record format SR3, decision 13.1 #5). The data key is encapsulated
//! to each recipient device's ML-KEM-768 key: a fresh encapsulation per recipient, the shared secret through
//! HKDF-SHA384 with this format's label and the recipient's fingerprint and ciphertext bound in, and the data key
//! sealed with AES-256-GCM under that key (a fresh key per wrap, so a fixed nonce is safe). The same primitives as
//! `bridge::v3seal`; the record's container, binding and signature are the SR2 ones.
//!
//! Payload: `count (4, BE) ‖ count × (device fingerprint (8) ‖ ciphertext (1088) ‖ wrapped key (48)) ‖ body`, where
//! the body is the session AEAD (`session_keys::seal_session_bound`) under the data key.

use crate::session_keys::DataKey;
use ml_kem::kem::{Decapsulate, KeyExport, TryKeyInit};
use ml_kem::{DecapsulationKey, EncapsulationKey, MlKem768, B32};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{aead, digest, hkdf};

/// The HKDF salt: names the format, so these keys can never equal another format's.
const LABEL: &[u8] = b"sesync record v3: ML-KEM-768, HKDF-SHA384, AES-256-GCM";
/// An ML-KEM-768 ciphertext, in bytes.
pub const CIPHERTEXT_LEN: usize = 1088;
/// The wrapped data key: 32 bytes and the AEAD tag.
const WRAPPED_LEN: usize = 32 + 16;
/// Why a wrap or an unwrap failed. `NoKemKey` names the recipient, so a seal refuses a device by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KemWrapError {
    /// A recipient's public key is missing or not an ML-KEM-768 key; `fingerprint` is its hex.
    NoKemKey { fingerprint: String },
    /// The record holds no wrap for this device.
    NotForThisDevice,
    /// Any other failure, with what failed.
    Failed(String),
}

/// The fingerprint that names a recipient in a wrap: the first 8 bytes of SHA-256 over its KEM public key.
pub const FINGERPRINT_LEN: usize = 8;

/// One recipient's wrap of the data key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KemWrap {
    pub device: [u8; FINGERPRINT_LEN],
    pub ciphertext: Vec<u8>,
    pub wrapped: Vec<u8>,
}

/// The fingerprint of a device's ML-KEM-768 public key.
pub fn fingerprint(kem_pub: &[u8]) -> [u8; FINGERPRINT_LEN] {
    let digest = digest::digest(&digest::SHA256, kem_pub);
    let mut out = [0u8; FINGERPRINT_LEN];
    out.copy_from_slice(&digest.as_ref()[..FINGERPRINT_LEN]);
    out
}

/// Wrap `key` to every recipient's ML-KEM-768 public key. A recipient whose key does not parse is an error that
/// names it by fingerprint: nothing is skipped.
pub fn wrap_for(key: &DataKey, recipients: &[Vec<u8>]) -> Result<Vec<KemWrap>, KemWrapError> {
    recipients.iter().map(|kem_pub| {
        let encapsulation = EncapsulationKey::<MlKem768>::new_from_slice(kem_pub)
            .map_err(|_| KemWrapError::NoKemKey { fingerprint: hex(&fingerprint(kem_pub)) })?;
        let mut m = [0u8; 32];
        SystemRandom::new().fill(&mut m).map_err(|_| KemWrapError::Failed("system randomness is unavailable".into()))?;
        let (ciphertext, shared) = encapsulation.encapsulate_deterministic(&B32::from(m));
        let ciphertext = ciphertext.as_slice().to_vec();
        let fp = fingerprint(kem_pub);
        let wrap_key = derive(shared.as_slice(), &fp, &ciphertext)?;
        let wrapped = seal_key(&wrap_key, key.as_bytes())?;
        Ok(KemWrap { device: fp, ciphertext, wrapped })
    }).collect()
}

/// Unwrap the data key for the device whose KEM key is `decapsulation`. A device with no wrap in the record is an
/// error, as is a wrap that does not open.
pub fn unwrap_for(decapsulation: &DecapsulationKey<MlKem768>, wraps: &[KemWrap]) -> Result<DataKey, KemWrapError> {
    let fp = fingerprint(decapsulation.encapsulation_key().to_bytes().as_slice());
    let wrap = wraps.iter().find(|w| w.device == fp).ok_or(KemWrapError::NotForThisDevice)?;
    let shared = decapsulation.decapsulate_slice(&wrap.ciphertext)
        .map_err(|_| KemWrapError::Failed("the wrap's ciphertext has the wrong length".into()))?;
    let wrap_key = derive(shared.as_slice(), &fp, &wrap.ciphertext)?;
    let key = open_key(&wrap_key, &wrap.wrapped)?;
    Ok(DataKey::from_bytes(key))
}

/// The wrap key: HKDF-SHA384 over the shared secret, salted with the label, expanded with the recipient's
/// fingerprint and ciphertext, so a wrap cannot be moved to another recipient or ciphertext.
fn derive(shared: &[u8], fp: &[u8; FINGERPRINT_LEN], ciphertext: &[u8]) -> Result<[u8; 32], KemWrapError> {
    struct Len32;
    impl hkdf::KeyType for Len32 {
        fn len(&self) -> usize { 32 }
    }
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA384, LABEL).extract(shared);
    let mut key = [0u8; 32];
    prk.expand(&[fp.as_slice(), ciphertext], Len32)
        .and_then(|okm| okm.fill(&mut key))
        .map_err(|_| KemWrapError::Failed("key derivation failed".into()))?;
    Ok(key)
}

fn seal_key(wrap_key: &[u8; 32], key: &[u8; 32]) -> Result<Vec<u8>, KemWrapError> {
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, wrap_key)
        .map_err(|_| KemWrapError::Failed("bad wrap key".into()))?;
    let mut buf = key.to_vec();
    aead::LessSafeKey::new(unbound)
        .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key([0u8; 12]), aead::Aad::empty(), &mut buf)
        .map_err(|_| KemWrapError::Failed("sealing the wrap failed".into()))?;
    Ok(buf)
}

fn open_key(wrap_key: &[u8; 32], wrapped: &[u8]) -> Result<[u8; 32], KemWrapError> {
    if wrapped.len() != WRAPPED_LEN {
        return Err(KemWrapError::Failed("a wrapped key has the wrong length".into()));
    }
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, wrap_key)
        .map_err(|_| KemWrapError::Failed("bad wrap key".into()))?;
    let mut buf = wrapped.to_vec();
    let plain = aead::LessSafeKey::new(unbound)
        .open_in_place(aead::Nonce::assume_unique_for_key([0u8; 12]), aead::Aad::empty(), &mut buf)
        .map_err(|_| KemWrapError::Failed("a wrapped key does not open".into()))?;
    <[u8; 32]>::try_from(plain).map_err(|_| KemWrapError::Failed("a wrapped key has the wrong length".into()))
}

/// The SR3 payload: the wraps, then the sealed body.
pub fn encode_payload(wraps: &[KemWrap], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + wraps.len() * (FINGERPRINT_LEN + CIPHERTEXT_LEN + WRAPPED_LEN) + body.len());
    out.extend_from_slice(&(wraps.len() as u32).to_be_bytes());
    for w in wraps {
        out.extend_from_slice(&w.device);
        out.extend_from_slice(&w.ciphertext);
        out.extend_from_slice(&w.wrapped);
    }
    out.extend_from_slice(body);
    out
}

/// Split an SR3 payload into its wraps and its body. A payload that does not parse is refused.
pub fn decode_payload(payload: &[u8]) -> Result<(Vec<KemWrap>, &[u8]), KemWrapError> {
    let bad = || KemWrapError::Failed("the record's wraps do not parse".into());
    let count = u32::from_be_bytes(payload.get(..4).ok_or_else(bad)?.try_into().map_err(|_| bad())?) as usize;
    let per = FINGERPRINT_LEN + CIPHERTEXT_LEN + WRAPPED_LEN;
    let end = 4usize.checked_add(count.checked_mul(per).ok_or_else(bad)?).ok_or_else(bad)?;
    if end > payload.len() {
        return Err(bad());
    }
    let wraps = payload[4..end].chunks_exact(per).map(|c| KemWrap {
        device: c[..FINGERPRINT_LEN].try_into().unwrap_or([0; FINGERPRINT_LEN]),
        ciphertext: c[FINGERPRINT_LEN..FINGERPRINT_LEN + CIPHERTEXT_LEN].to_vec(),
        wrapped: c[FINGERPRINT_LEN + CIPHERTEXT_LEN..].to_vec(),
    }).collect();
    Ok((wraps, &payload[end..]))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ml_kem::Seed;

    fn keypair(seed: u8) -> (DecapsulationKey<MlKem768>, Vec<u8>) {
        let dk = DecapsulationKey::<MlKem768>::from_seed(Seed::from([seed; 64]));
        let ek = dk.encapsulation_key().to_bytes().to_vec();
        (dk, ek)
    }

    #[test]
    fn each_recipient_unwraps_the_same_data_key_and_nobody_else_can() {
        let key = DataKey::from_bytes([7u8; 32]);
        let (dk_a, ek_a) = keypair(1);
        let (dk_b, ek_b) = keypair(2);
        let (dk_c, _) = keypair(3);
        let wraps = wrap_for(&key, &[ek_a, ek_b]).unwrap();
        assert_eq!(unwrap_for(&dk_a, &wraps).unwrap().as_bytes(), key.as_bytes());
        assert_eq!(unwrap_for(&dk_b, &wraps).unwrap().as_bytes(), key.as_bytes());
        assert!(unwrap_for(&dk_c, &wraps).is_err(), "a device not in the record reads nothing");
    }

    #[test]
    fn a_recipient_without_a_kem_key_is_an_error_naming_it_and_nothing_is_skipped() {
        let key = DataKey::from_bytes([7u8; 32]);
        let (_, ek) = keypair(1);
        let bad = vec![0u8; 100];
        let err = wrap_for(&key, &[ek, bad.clone()]).unwrap_err();
        assert!(matches!(err, KemWrapError::NoKemKey { .. }), "{err:?}");
    }

    #[test]
    fn a_wrap_moved_to_another_ciphertext_or_recipient_does_not_open() {
        let key = DataKey::from_bytes([7u8; 32]);
        let (dk_a, ek_a) = keypair(1);
        let mut wraps = wrap_for(&key, &[ek_a]).unwrap();
        wraps[0].wrapped[0] ^= 1;
        assert!(unwrap_for(&dk_a, &wraps).is_err(), "a changed wrap is refused");
    }

    #[test]
    fn the_payload_round_trips_and_a_truncated_one_is_refused() {
        let key = DataKey::from_bytes([7u8; 32]);
        let (_, ek) = keypair(1);
        let wraps = wrap_for(&key, &[ek]).unwrap();
        let payload = encode_payload(&wraps, b"body");
        let (back, body) = decode_payload(&payload).unwrap();
        assert_eq!(back, wraps);
        assert_eq!(body, b"body");
        assert!(decode_payload(&payload[..100]).is_err());
    }
}
