//! The phone connections this bridge has already served, so that a recorded one cannot be played back.
//!
//! In the legacy channel (`e2ee.rs`) only the phone brings something fresh: its key pair, new for each connection. The
//! bridge answers with its fixed key, so the same hello always gives the same shared key, and whoever recorded a
//! connection could send its frames again, without knowing any key, and have its prompts typed a second time. The
//! framing is the app's and has no room for a nonce from the bridge, so the bridge remembers instead: a client key
//! authenticates once. Sesync clients speak the hybrid handshake, where the bridge's ML-KEM ciphertext is fresh.
//!
//! `legacy-hellos` holds 16 bytes for each connection that authenticated: the start of the SHA-256 of the client's
//! key. It only grows, because a recording stays valid for as long as its device is paired: 100 connections a day make
//! about 600 KB a year.

use crypto_box::PublicKey;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The file, in the bridge directory.
pub const FILE: &str = "legacy-hellos";
const ID_LEN: usize = 16;

type Id = [u8; ID_LEN];

/// The client keys that have authenticated a legacy connection, kept across restarts.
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

    /// Whether `client`'s key authenticates here for the first time. It is recorded, so the next answer is false. When
    /// the file cannot be written the key is still remembered until the bridge stops, and the failure is logged: a full
    /// disk does not lock the phone out.
    pub fn first_use(&self, client: &PublicKey) -> bool {
        let digest = Sha256::digest(client.as_bytes());
        let mut id: Id = [0; ID_LEN];
        id.copy_from_slice(&digest[..ID_LEN]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crypto_box::SecretKey;

    fn key(byte: u8) -> PublicKey {
        SecretKey::from_bytes([byte; 32]).public_key()
    }

    #[test]
    fn a_key_is_new_once_also_after_a_restart_and_after_a_write_cut_short() {
        let dir = std::env::temp_dir().join(format!("sesync-legacy-hellos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hellos = LegacyHellos::load(&dir).unwrap();
        assert!(hellos.first_use(&key(1)));
        assert!(!hellos.first_use(&key(1)));
        assert!(hellos.first_use(&key(2)));

        let file = dir.join(FILE);
        let mut bytes = std::fs::read(&file).unwrap();
        assert_eq!(bytes.len(), 2 * ID_LEN);
        bytes.extend_from_slice(&[7; 5]);
        std::fs::write(&file, bytes).unwrap();
        let restarted = LegacyHellos::load(&dir).unwrap();
        assert!(!restarted.first_use(&key(1)) && !restarted.first_use(&key(2)));
        assert!(restarted.first_use(&key(3)));
        assert!(!LegacyHellos::load(&dir).unwrap().first_use(&key(3)), "an entry after a cut one is read back whole");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
