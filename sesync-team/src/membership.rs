//! Device keys and the admin-signed member list.
//!
//! Each device has an Ed25519 key pair; the private key never leaves the device. The member list
//! names the devices allowed to read and write, is signed by the admin key, and carries a version.
//! A verifier accepts a list only if the admin signed it and its version is not older than the one
//! it already holds. A device signs its own records, so a reader knows who wrote them.

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};

/// A device's keys: an Ed25519 signing key (for records and lists) and an X25519 box key (for
/// receiving wrapped session keys). Both private keys stay on the device.
pub struct Device {
    pair: Ed25519KeyPair,
    pkcs8: Vec<u8>,
    box_secret: crypto_box::SecretKey,
    /// The device's ML-KEM-768 seed (summary records are wrapped to it). None for a device whose entry predates the
    /// KEM key: such a device has the 64-byte legacy entry, and a summary seal refuses it.
    kem_seed: Option<[u8; 64]>,
}

impl Device {
    pub fn generate() -> Device {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("system randomness is available");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("a fresh key parses");
        let box_secret = crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng);
        let mut kem_seed = [0u8; 64];
        ring::rand::SecureRandom::fill(&rng, &mut kem_seed).expect("system randomness is available");
        Device { pair, pkcs8: pkcs8.as_ref().to_vec(), box_secret, kem_seed: Some(kem_seed) }
    }

    /// The device's ML-KEM-768 public key (1184 bytes), if it has a KEM key.
    pub fn kem_public(&self) -> Option<Vec<u8>> {
        use ml_kem::KeyExport as _;
        self.kem_seed.map(|seed| kem_decapsulation(&seed).encapsulation_key().to_bytes().to_vec())
    }

    /// The ML-KEM-768 seed, for the device's own file.
    pub fn kem_seed_bytes(&self) -> Option<[u8; 64]> { self.kem_seed }

    /// The ML-KEM-768 decapsulation key, to open what was wrapped to this device; None for a legacy device.
    pub fn kem_decapsulation(&self) -> Option<ml_kem::DecapsulationKey<ml_kem::MlKem768>> {
        self.kem_seed.map(|seed| kem_decapsulation(&seed))
    }

    /// The X25519 public key others wrap session keys to.
    pub fn box_public(&self) -> Vec<u8> { self.box_secret.public_key().as_bytes().to_vec() }

    pub(crate) fn box_secret(&self) -> &crypto_box::SecretKey { &self.box_secret }

    /// The X25519 public key others wrap session keys to.

    /// The device's agreement private key, taken once to agree a wrapped key.
    pub(crate) fn agreement_private(&self) -> ring::agreement::EphemeralPrivateKey {
        // Re-derive from the stored seed is not possible for an ephemeral key, so the device keeps
        // its agreement private key in a form that can be used for each unwrap.
        unimplemented!("see agreement_key")
    }

    /// Rebuild a device from its stored signing key and box key, without a KEM key (a legacy device).
    pub fn from_keys(pkcs8: &[u8], box_secret: [u8; 32]) -> Result<Device, MembershipError> {
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| MembershipError::BadKey)?;
        Ok(Device { pair, pkcs8: pkcs8.to_vec(), box_secret: crypto_box::SecretKey::from(box_secret), kem_seed: None })
    }

    /// Rebuild a device with its KEM seed: the entry it publishes carries the KEM public key.
    pub fn from_keys_with_kem(pkcs8: &[u8], box_secret: [u8; 32], kem_seed: [u8; 64]) -> Result<Device, MembershipError> {
        let mut device = Device::from_keys(pkcs8, box_secret)?;
        device.kem_seed = Some(kem_seed);
        Ok(device)
    }

    pub fn box_secret_bytes(&self) -> [u8; 32] { self.box_secret.to_bytes() }

    pub fn private_pkcs8(&self) -> &[u8] { &self.pkcs8 }

    pub fn public_key(&self) -> Vec<u8> { self.pair.public_key().as_ref().to_vec() }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> { self.pair.sign(msg).as_ref().to_vec() }

    pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
        UnparsedPublicKey::new(&ED25519, public).verify(msg, sig).is_ok()
    }
}

/// The member list: a version and the public keys of the devices allowed in the space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberList {
    /// The team the list is for, inside the signed bytes. One admin key can sign several teams, so without it a server
    /// could answer one team's members with another team's list. None only for a list signed before lists carried it.
    pub space: Option<String>,
    pub version: u64,
    /// Each entry is a device's signing public key followed by its box public key, both
    /// covered by the admin's signature, so the list is the one source of who may read.
    pub devices: Vec<Vec<u8>>,
}

/// The ML-KEM-768 decapsulation key of a seed.
fn kem_decapsulation(seed: &[u8; 64]) -> ml_kem::DecapsulationKey<ml_kem::MlKem768> {
    ml_kem::DecapsulationKey::<ml_kem::MlKem768>::from_seed(ml_kem::Seed::from(*seed))
}

/// Bytes of an ML-KEM-768 public key, as a device entry carries it.
pub const KEM_PUBLIC_LEN: usize = 1184;
/// A legacy device entry: signing key and box key.
pub const ENTRY_LEGACY_LEN: usize = 64;
/// A device entry with its KEM key: signing key, box key, then the ML-KEM-768 public key.
pub const ENTRY_KEM_LEN: usize = ENTRY_LEGACY_LEN + KEM_PUBLIC_LEN;

/// One device entry: signing key, box key, and (when the device has one) its ML-KEM-768 public key. The admin's
/// signature covers all of it, so the KEM key is as much the admin's word as the signing key.
pub fn device_entry(d: &Device) -> Vec<u8> {
    let mut e = d.public_key();
    e.extend_from_slice(&d.box_public());
    if let Some(kem) = d.kem_public() {
        e.extend_from_slice(&kem);
    }
    e
}

/// The X25519 box key of an entry, which both entry layouts carry.
pub fn entry_box(entry: &[u8]) -> Option<&[u8]> {
    (entry.len() >= ENTRY_LEGACY_LEN).then(|| &entry[32..ENTRY_LEGACY_LEN])
}

/// The ML-KEM-768 public key of an entry: present only in the layout with a KEM key.
pub fn entry_kem(entry: &[u8]) -> Option<&[u8]> {
    (entry.len() == ENTRY_KEM_LEN).then(|| &entry[ENTRY_LEGACY_LEN..])
}

/// The part of an entry that names the device: its signing key and box key. An entry too short to hold both is its own
/// name.
pub fn device_id(entry: &[u8]) -> &[u8] {
    entry.get(..ENTRY_LEGACY_LEN).unwrap_or(entry)
}

/// Whether two entries are one device: the same signing key and box key. A device whose entry gains its KEM key
/// is the same device, so the admin's re-sign replaces the entry rather than removing and re-adding the device.
pub fn same_device(a: &[u8], b: &[u8]) -> bool {
    a.len() >= ENTRY_LEGACY_LEN && b.len() >= ENTRY_LEGACY_LEN && a[..ENTRY_LEGACY_LEN] == b[..ENTRY_LEGACY_LEN]
}

/// The bytes a hex string stands for; None for an odd length or anything that is not a hex digit. The text comes from
/// the network, so it is read as bytes: a `str` slice inside a non-ASCII character panics.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16);
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    bytes.chunks_exact(2).map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8)).collect()
}

/// The short form of a device entry that people compare out of band before the admin approves a
/// join: the first 8 bytes of SHA-256 over the entry, as hex in four groups of four
/// (`a1b2-c3d4-e5f6-a7b8`). The server, the CLI and the TUI all show this one form.
pub fn fingerprint(entry: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, entry);
    let hex: String = digest.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12], &hex[12..16])
}

/// What a joining device signs with its own key, proving it holds the private half of the entry
/// it joins with. Knowing a listed machine's name and public keys (every member sees them in the
/// signed list) is then not enough to get a token for that machine. The authenticator code is
/// inside, so a captured request is worthless once its code is spent, and no field can be
/// swapped: each is length-prefixed.
pub fn enrol_message(space: &str, member: &str, machine: &str, code: &str, entry: &[u8]) -> Vec<u8> {
    let mut m = b"sesync enrol v1".to_vec();
    for part in [space.as_bytes(), member.as_bytes(), machine.as_bytes(), code.as_bytes(), entry] {
        m.extend_from_slice(&(part.len() as u32).to_be_bytes());
        m.extend_from_slice(part);
    }
    m
}

/// The first bytes of a list that names its team. A list without it begins with its version, eight bytes that would have
/// to count past 5 * 10^18 to read the same.
const NAMED_LIST: &[u8; 4] = b"SML2";

impl MemberList {
    /// Build a list from device entries (see `device_entry`), in the old layout that names no team. Nothing publishes
    /// it any more; `for_space` makes the list a team accepts.
    pub fn new(version: u64, devices: Vec<Vec<u8>>) -> MemberList {
        let mut devices = devices;
        devices.sort();
        devices.dedup();
        MemberList { space: None, version, devices }
    }

    /// The same list, for the team `space`.
    pub fn for_space(mut self, space: &str) -> MemberList {
        self.space = Some(space.to_string());
        self
    }

    /// Whether the list is for `space`. A list that names no team is refused as `NoSpace`: the caller decides whether
    /// it may still use one it already holds, and never takes one as a new list.
    pub fn check_space(&self, space: &str) -> Result<(), MembershipError> {
        match self.space.as_deref() {
            Some(named) if named == space => Ok(()),
            Some(_) => Err(MembershipError::OtherSpace),
            None => Err(MembershipError::NoSpace),
        }
    }

    /// The exact bytes the admin signs: the team (`SML2`, then its name length-prefixed), the version, then each key
    /// length-prefixed in sorted order. Fixed encoding, so the signature covers precisely these bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(space) = &self.space {
            out.extend_from_slice(NAMED_LIST);
            out.extend_from_slice(&(space.len() as u32).to_be_bytes());
            out.extend_from_slice(space.as_bytes());
        }
        out.extend_from_slice(&self.version.to_be_bytes());
        out.extend_from_slice(&(self.devices.len() as u32).to_be_bytes());
        for d in &self.devices {
            out.extend_from_slice(&(d.len() as u32).to_be_bytes());
            out.extend_from_slice(d);
        }
        out
    }

    pub fn sign(self, admin: &Device) -> SignedList {
        let sig = admin.sign(&self.encode());
        SignedList { list: self, signature: sig }
    }
}

/// A member list with the admin's signature over its encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedList {
    pub list: MemberList,
    pub signature: Vec<u8>,
}

impl SignedList {
    /// Length-prefixed: the encoded list, then the signature.
    pub fn to_bytes(&self) -> Vec<u8> {
        let body = self.list.encode();
        let mut out = Vec::new();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&(self.signature.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn from_bytes(b: &[u8]) -> Result<SignedList, MembershipError> {
        let mut i = 0usize;
        let take = |i: &mut usize, n: usize| -> Result<Vec<u8>, MembershipError> {
            let end = i.checked_add(n).ok_or(MembershipError::Malformed)?;
            let s = b.get(*i..end).ok_or(MembershipError::Malformed)?.to_vec();
            *i = end;
            Ok(s)
        };
        let u32_at = |i: &mut usize| -> Result<u32, MembershipError> {
            let v = take(i, 4)?;
            Ok(u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
        };
        let body_len = u32_at(&mut i)? as usize;
        let body = take(&mut i, body_len)?;
        let sig_len = u32_at(&mut i)? as usize;
        let signature = take(&mut i, sig_len)?;
        if i != b.len() { return Err(MembershipError::Malformed); }
        let list = decode(&body)?;
        Ok(SignedList { list, signature })
    }
}

fn decode(b: &[u8]) -> Result<MemberList, MembershipError> {
    let mut i = 0usize;
    let take = |i: &mut usize, n: usize| -> Result<&[u8], MembershipError> {
        let end = i.checked_add(n).ok_or(MembershipError::Malformed)?;
        let s = b.get(*i..end).ok_or(MembershipError::Malformed)?;
        *i = end;
        Ok(s)
    };
    let space = if b.starts_with(NAMED_LIST) {
        take(&mut i, NAMED_LIST.len())?;
        let len = u32::from_be_bytes(take(&mut i, 4)?.try_into().map_err(|_| MembershipError::Malformed)?) as usize;
        let name = std::str::from_utf8(take(&mut i, len)?).map_err(|_| MembershipError::Malformed)?;
        Some(name.to_string())
    } else {
        None
    };
    let version = u64::from_be_bytes(take(&mut i, 8)?.try_into().map_err(|_| MembershipError::Malformed)?);
    let count = u32::from_be_bytes(take(&mut i, 4)?.try_into().map_err(|_| MembershipError::Malformed)?) as usize;
    let mut devices = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let len = u32::from_be_bytes(take(&mut i, 4)?.try_into().map_err(|_| MembershipError::Malformed)?) as usize;
        devices.push(take(&mut i, len)?.to_vec());
    }
    if i != b.len() { return Err(MembershipError::Malformed); }
    Ok(MemberList { space, version, devices })
}

#[derive(Debug, PartialEq, Eq)]
pub enum MembershipError {
    BadSignature,
    /// A listed device has no ML-KEM-768 key (a legacy entry); `fingerprint` names it as the roster shows it.
    NoKemKey { fingerprint: String },
    /// The list is older than one already held, so it is ignored.
    Stale { have: u64, got: u64 },
    Malformed,
    BadKey,
    /// The list names another team.
    OtherSpace,
    /// The list was signed before lists named their team.
    NoSpace,
}

/// Holds the admin's public key and the newest list accepted. Only lists the admin signed, and
/// never older than the held version, are taken in. Nothing else admits a device: the admin's
/// signed list is the whole roster.
pub struct Verifier {
    admin: Vec<u8>,
    current: Option<MemberList>,
}

impl Verifier {
    pub fn new(admin_public: Vec<u8>) -> Verifier {
        Verifier { admin: admin_public, current: None }
    }

    pub fn accept(&mut self, signed: &SignedList) -> Result<(), MembershipError> {
        if !Device::verify(&self.admin, &signed.list.encode(), &signed.signature) {
            return Err(MembershipError::BadSignature);
        }
        if let Some(cur) = &self.current {
            if signed.list.version < cur.version {
                return Err(MembershipError::Stale { have: cur.version, got: signed.list.version });
            }
        }
        self.current = Some(signed.list.clone());
        Ok(())
    }

    /// The version and member keys of the list currently held, if any.
    pub fn current_view(&self) -> Option<(u64, Vec<Vec<u8>>)> {
        self.current.as_ref().map(|l| (l.version, l.devices.clone()))
    }

    /// Every device entry of the current list, in list order.
    pub fn entries(&self) -> Vec<Vec<u8>> {
        self.current.as_ref().map_or(Vec::new(), |l| l.devices.clone())
    }

    /// The box public keys of the devices in the current list: who a new session is wrapped to.
    pub fn box_keys(&self) -> Vec<Vec<u8>> {
        self.current.as_ref().map_or(Vec::new(), |l| {
            l.devices.iter().filter_map(|e| entry_box(e).map(<[u8]>::to_vec)).collect()
        })
    }

    /// The ML-KEM-768 public keys of the devices in the current list, for a summary wrap. A device whose entry
    /// has no KEM key is an error naming it: nothing is skipped.
    pub fn kem_keys(&self) -> Result<Vec<Vec<u8>>, MembershipError> {
        let Some(list) = self.current.as_ref() else { return Ok(Vec::new()) };
        list.devices.iter().map(|e| {
            entry_kem(e).map(<[u8]>::to_vec).ok_or_else(|| MembershipError::NoKemKey { fingerprint: fingerprint(e) })
        }).collect()
    }

    /// Whether a device is listed, matched by its signing key (the first half of its entry).
    pub fn is_member(&self, device_public: &[u8]) -> bool {
        self.current.as_ref().map_or(false, |l| {
            l.devices.iter().any(|e| e.len() >= 32 && &e[..32] == device_public)
        })
    }
}

