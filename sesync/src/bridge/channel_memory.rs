//! What the bridge remembers about each device's encryption, by device id: `device-channels.json`. It is not in
//! `devices.json`, because a sesync from before it writes that file without the fields it does not know, and one
//! `sesync bridge pair` of such a copy would open the legacy channel again to every device.
//!
//! A file that cannot be read closes the legacy channel to everybody: whether a device has spoken the hybrid one is then
//! unknown. The hybrid channel stays open. One that is damaged, or gone though the bridge has run here (`begin`), is
//! started again at the next hybrid login, with the legacy channel closed to every device there is (`start_again`).

use super::devices::{Device, Spoken};
use super::hello_memory;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Remembered {
    /// The strongest channel this device has logged in over; None until its first login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Spoken>,
    /// Its hello has proved which device it is (`hybrid::hello_tag`), so it needs no benefit of the doubt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hello_tag: bool,
    /// SHA-256 of the tokens it was given over the hybrid channel, a different one at each login, none of them used yet. The
    /// first use of one ends the others and the token before them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_tokens: Vec<String>,
    /// The one token of a sesync from before each login got its own; read into `next_tokens`.
    #[serde(default, skip_serializing)]
    next_token: Option<String>,
    /// When each of `next_tokens` was given, in seconds since the epoch, by token. One that is not in here was given by a
    /// sesync from before this, or its time is lost.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub token_times: BTreeMap<String, u64>,
    /// Its last login, in seconds since the epoch. There may have been others in the minute after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_login: Option<u64>,
    /// Its token was made inside the hybrid channel and has never crossed another.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub token_renewed: bool,
    /// What was known of it was lost (`start_again`), and it has not logged in since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory_lost: bool,
    /// What a later sesync remembers here, kept as it is.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Memory {
    pub devices: BTreeMap<String, Remembered>,
}

impl Memory {
    /// What is known of the device with this id.
    pub fn of(&self, id: &str) -> Remembered {
        self.devices.get(id).cloned().unwrap_or_default()
    }

    /// As `of`; for a device it does not know, the tokens given come from the device list: the memory was lost.
    pub fn of_device(&self, device: &Device) -> Remembered {
        let lost = || Remembered { next_tokens: device.unused_tokens.clone(), ..Remembered::default() };
        self.devices.get(&device.id).cloned().unwrap_or_else(lost)
    }
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join("device-channels.json")
}

/// Why there is no memory to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// It is there and may be right: the next try can work.
    Unreadable(String),
    /// What was in it is lost.
    Lost(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Trouble::Unreadable(why) | Trouble::Lost(why)) = self;
        f.write_str(why)
    }
}

/// No file is an empty memory only where no bridge has run yet.
pub fn read(dir: &Path) -> Result<Memory, Trouble> {
    let file = path(dir);
    let text = match std::fs::read(&file) {
        Ok(text) => text,
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(Trouble::Unreadable(format!("cannot read {}: {e}", file.display())));
        }
        Err(_) if hello_memory::path(dir).exists() => return Err(Trouble::Lost(format!("{} is gone", file.display()))),
        Err(_) => return Ok(Memory::default()),
    };
    let mut memory: Memory =
        serde_json::from_slice(&text).map_err(|_| Trouble::Lost(format!("{} is damaged", file.display())))?;
    for device in memory.devices.values_mut() {
        device.next_tokens.extend(device.next_token.take().map(|token| super::devices::token_hash(&token)));
    }
    Ok(memory)
}

/// Where no bridge has run yet, begin with an empty memory, so that a missing one is known for lost from then on. Before
/// `hello_memory` makes its file, which says that a bridge has run.
pub fn begin(dir: &Path) -> Result<(), String> {
    if path(dir).exists() || hello_memory::path(dir).exists() {
        return Ok(());
    }
    write(dir, &Memory::default())
}

/// A new memory for one that is lost: every device there is counts as one that has spoken the hybrid channel, since any of
/// them may have. The tokens they were given and have not used come from the device list. The damaged file is kept beside it. Only while `devices.lock` is held; the caller writes it.
pub fn start_again<'a>(dir: &Path, devices: impl Iterator<Item = &'a Device>, why: &Trouble) -> Memory {
    let file = path(dir);
    let _ = std::fs::rename(&file, file.with_extension("damaged"));
    eprintln!("bridge: {why}: started again. A paired device whose app or sesync has only the older encryption is refused from now on: update it, or pair it again");
    let known = |device: &Device| {
        let next_tokens = device.unused_tokens.clone();
        (device.id.clone(), Remembered { channel: Some(Spoken::Hybrid), next_tokens, memory_lost: true, ..Remembered::default() })
    };
    Memory { devices: devices.map(known).collect() }
}

/// Only while `devices.lock` is held.
pub fn write(dir: &Path, memory: &Memory) -> Result<(), String> {
    let json = serde_json::to_string_pretty(memory).map_err(|e| e.to_string())?;
    super::write_owner_only(&path(dir), json.as_bytes())
}
