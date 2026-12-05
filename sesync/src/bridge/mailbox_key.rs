//! `mailbox.key`: the machine's ML-KEM-768 key that viewers seal prompts to (`bridge::v3seal`). It lives beside
//! `server.key` in the bridge directory, as its 64-byte seed in base64, owner-only. Like `server.key` it is
//! never silently replaced: a new key strands every envelope sealed to the old one. Rotation is an
//! operator's re-register with the new public key (the design's documented path, §6.4).

use super::keys;
use super::v3seal::{MachineKeys, KEM_KEY_LEN};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crypto_box::SecretKey;
use ml_kem::kem::KeyExport;
use ml_kem::{DecapsulationKey, MlKem768, Seed};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::Ed25519KeyPair;
use std::path::Path;

/// The file's name, beside `server.key`.
pub const FILE: &str = "mailbox.key";

pub struct MailboxKey {
    seed: [u8; 64],
    public: Vec<u8>,
}

/// Load the key at `path`, creating it on first use. A file that is not a 64-byte seed is an error that
/// never includes the file's contents.
pub fn load_or_create(path: &Path) -> Result<MailboxKey, String> {
    let seed: [u8; 64] = if path.exists() {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let raw = STANDARD.decode(text.trim())
            .map_err(|_| format!("{} is not a base64 key", path.display()))?;
        let seed = <[u8; 64]>::try_from(raw.as_slice())
            .map_err(|_| format!("{} does not hold a 64-byte key", path.display()))?;
        super::restrict(path, 0o600)?;
        seed
    } else {
        let mut seed = [0u8; 64];
        SystemRandom::new().fill(&mut seed)
            .map_err(|_| "no system randomness for the mailbox key".to_string())?;
        super::write_owner_only(path, STANDARD.encode(seed).as_bytes())?;
        seed
    };
    let public = DecapsulationKey::<MlKem768>::from_seed(Seed::from(seed))
        .encapsulation_key().to_bytes().to_vec();
    debug_assert_eq!(public.len(), KEM_KEY_LEN);
    Ok(MailboxKey { seed, public })
}

impl MailboxKey {
    /// The public half, which the registry row publishes as `kem_pub`.
    pub fn kem_pub(&self) -> &[u8] {
        &self.public
    }

    /// The device key's signature over the public half (`mailbox::key_message`), which the registry row
    /// publishes as `kem_sig`. `pkcs8` is the device's Ed25519 signing key.
    pub fn kem_sig(&self, pkcs8: &[u8], space: &str, machine: &str) -> Result<Vec<u8>, String> {
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| "the device key is damaged".to_string())?;
        let message = sesync_protocol::mailbox::key_message(space, machine, &self.public);
        Ok(pair.sign(&message).as_ref().to_vec())
    }

    /// The machine's keys for opening envelopes: the pinned X25519 key and this ML-KEM key.
    pub fn machine_keys(&self, x25519: SecretKey) -> MachineKeys {
        MachineKeys {
            x25519,
            kem: DecapsulationKey::<MlKem768>::from_seed(Seed::from(self.seed)),
        }
    }
}

/// The bridge's X25519 key, for the envelope keys: the same file the phone pins.
pub fn x25519_key(bridge_dir: &Path) -> Result<SecretKey, String> {
    Ok(keys::load_or_create(&bridge_dir.join("server.key"))?.secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sesync-mailbox-key-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_key_is_created_once_and_never_replaced() {
        let dir = sandbox("once");
        let path = dir.join(FILE);
        let first = load_or_create(&path).unwrap();
        assert_eq!(first.kem_pub().len(), KEM_KEY_LEN);
        let again = load_or_create(&path).unwrap();
        assert_eq!(first.kem_pub(), again.kem_pub(), "reloading keeps the key");
        std::fs::write(&path, "bm90IGEga2V5").unwrap();
        assert!(load_or_create(&path).is_err(), "a damaged file is refused, not replaced");
    }

    #[test]
    fn the_key_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = sandbox("mode");
        let path = dir.join(FILE);
        load_or_create(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
