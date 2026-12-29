//! The phone connections this bridge has already served, so that a recorded one cannot be played back.
//!
//! In the legacy channel (`e2ee.rs`) only the phone brings something fresh: its key pair, new for each connection. The
//! bridge answers with its fixed key, so the same hello always gives the same shared key, and whoever recorded a
//! connection could send its frames again, without knowing any key, and have its prompts typed a second time. The
//! framing is the app's and has no room for a nonce from the bridge, so the bridge remembers instead: a shared secret
//! authenticates once. Not the client key: X25519 gives the same secret for other keys too (the top bit is ignored, and a
//! point of small order can be added), so a recording would open under a key that looks new. Sesync clients speak the hybrid handshake, where the bridge's ML-KEM ciphertext is fresh.
//!
//! `legacy-hellos` holds 16 bytes for each connection that authenticated: the start of a SHA-256 of the shared
//! secret. It only grows, because a recording stays valid for as long as its device is paired: 100 connections a day make
//! about 600 KB a year.

use crypto_box::{PublicKey, SecretKey};
use curve25519_dalek::MontgomeryPoint;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The file, in the bridge directory.
pub const FILE: &str = "legacy-hellos";
const ID_LEN: usize = 16;

type Id = [u8; ID_LEN];

/// The shared secrets that have authenticated a legacy connection, kept across restarts.
pub struct LegacyHellos {
    path: PathBuf,
    seen: Mutex<HashSet<Id>>,
}

impl LegacyHellos {
    /// Read the file in `dir`; none yet is an empty set. An unreadable one is an error: starting without it would
    /// accept every recording made so far.
    pub fn load(dir: &Path) -> Result<LegacyHellos, String> {
        let path = dir.join(FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let entries = bytes.chunks_exact(ID_LEN);
        if !entries.remainder().is_empty() {
            // A write cut short by a crash: drop the partial entry, so the next one starts on its boundary.
            let whole = (bytes.len() - entries.remainder().len()) as u64;
            std::fs::OpenOptions::new().write(true).open(&path).and_then(|f| f.set_len(whole))
                .map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
        }
        let seen = entries.filter_map(|entry| Id::try_from(entry).ok()).collect();
        Ok(LegacyHellos { path, seen: Mutex::new(seen) })
    }

    /// Whether a connection of `client` with the bridge's `own` key authenticates here for the first time. It is recorded, so
    /// the next answer is false, for every client key whose frames open the same way. When
    /// the file cannot be written the secret is still remembered until the bridge stops, and the failure is logged: a full
    /// disk does not lock the phone out.
    pub fn first_use(&self, client: &PublicKey, own: &SecretKey) -> bool {
        let id = id_of(client, own);
        let mut seen = self.seen.lock();
        if !seen.insert(id) {
            return false;
        }
        if let Err(e) = self.append(&id) {
            eprintln!("bridge: cannot record a phone connection in {}: {e}", self.path.display());
        }
        true
    }

    fn append(&self, id: &Id) -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&self.path)?.write_all(id)
    }
}

/// What is remembered of a connection. The clamped scalar is a multiple of 8, so a point of small order added to the client
/// key falls out, whichever bridge key it is.
fn id_of(client: &PublicKey, own: &SecretKey) -> Id {
    let own = Zeroizing::new(own.to_bytes());
    let secret = Zeroizing::new(MontgomeryPoint(*client.as_bytes()).mul_clamped(*own).to_bytes());
    let digest = Sha256::new().chain_update(b"sesync legacy hello").chain_update(secret.as_slice()).finalize();
    let mut id: Id = [0; ID_LEN];
    id.copy_from_slice(&digest[..ID_LEN]);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> PublicKey {
        SecretKey::from_bytes([byte; 32]).public_key()
    }

    #[test]
    fn a_key_is_new_once_also_after_a_restart_and_after_a_write_cut_short() {
        let dir = std::env::temp_dir().join(format!("sesync-legacy-hellos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let own = SecretKey::from_bytes([42; 32]);
        let hellos = LegacyHellos::load(&dir).unwrap();
        assert!(hellos.first_use(&key(1), &own));
        assert!(!hellos.first_use(&key(1), &own));
        assert!(hellos.first_use(&key(2), &own));

        let file = dir.join(FILE);
        let mut bytes = std::fs::read(&file).unwrap();
        assert_eq!(bytes.len(), 2 * ID_LEN);
        bytes.extend_from_slice(&[7; 5]);
        std::fs::write(&file, bytes).unwrap();
        let restarted = LegacyHellos::load(&dir).unwrap();
        assert!(!restarted.first_use(&key(1), &own) && !restarted.first_use(&key(2), &own));
        assert!(restarted.first_use(&key(3), &own));
        assert!(!LegacyHellos::load(&dir).unwrap().first_use(&key(3), &own), "an entry after a cut one is read back whole");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_spelling_of_a_client_key_is_the_same_connection_for_every_bridge_key() {
        let dir = std::env::temp_dir().join(format!("sesync-legacy-hellos-spelling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let client = key(9);
        let flipped = |key: &PublicKey| {
            let mut bytes = *key.as_bytes();
            bytes[31] ^= 0x80;
            PublicKey::from_bytes(bytes)
        };
        // 1/u: the client's point with the point of order two added.
        let inverse = crate::bridge::e2ee::parse_client_key("2teAbJkKe9XlaFsY8OsabW7GxADirMmnsKiXd/WxtCQ=").unwrap();
        for byte in 1..=40 {
            let own = SecretKey::from_bytes([byte; 32]);
            let hellos = LegacyHellos::load(&dir).unwrap();
            assert!(hellos.first_use(&client, &own));
            for same in [flipped(&client), inverse.clone(), flipped(&inverse)] {
                assert!(!hellos.first_use(&same, &own), "bridge key {byte}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
