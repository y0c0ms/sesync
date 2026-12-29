//! Paired devices. A device token is 256 random bits, printed once by `sesync bridge pair` (a phone) or handed
//! over by `machines.grant` (another machine). The store keeps only its SHA-256, so reading `devices.json` cannot
//! reveal a token that would work. SHA-256 rather than a slow hash is deliberate: the input carries 256 bits of
//! entropy, so there is nothing to brute-force.
//!
//! Every authenticated frame re-reads the store, so revoking a device takes effect on its next frame, and an open
//! connection is checked every few seconds besides (`server`). Any read failure denies access. Writers take turns
//! (`file_lock`): a grant, a revoke, a `sesync bridge pair` beside the running bridge and a login must not overwrite each
//! other.
//!
//! `channel_memory` keeps the strongest channel each device has spoken. Once that is the hybrid one, its token is refused
//! on the legacy channel, on every frame: a device never falls back.
//!
//! A token that has ever crossed the legacy channel can be read by whoever recorded it and breaks X25519 one day. So a
//! device that can take one is given a new token at each hybrid login, a different one each time, until it uses one. That
//! ends the old one and all the others. A lost answer costs nothing, and of two who hold the same old token (the owner, and
//! somebody who photographed the pairing code) only one is left: a thief who keeps silent is out, and one who is first is
//! noticed, because the owner is refused. A token that was just given is never taken back for another login: a device that has
//! too many of them is refused until the oldest is `YOUNG` no more.
//!
//! All of this reads files and waits for a lock: not for the bridge's own threads.

use super::channel_memory::{self, Memory, Remembered, Trouble};
use super::file_lock;
use super::hybrid::{self, Hello};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// What a paired device is. A `phone` is paired by `sesync bridge pair`, and so is every record written before the
/// field existed. A `machine` is granted by another machine's `machines.grant`: it authenticates and reads as a phone
/// does, but cannot change which machines see each other (`grants.rs`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Phone,
    Machine,
}

/// A channel of `e2ee`, as a device's record names it. Later is stronger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Spoken {
    /// Orca's box: X25519 only, no protection against a replay.
    Legacy,
    /// Protocol v3: X25519 + ML-KEM-768.
    Hybrid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub label: String,
    /// Seconds since the epoch.
    pub created: u64,
    /// Lower-case hex SHA-256 of the device token.
    pub token_sha256: String,
    /// `phone` or `machine`. A record without the field is a phone.
    #[serde(default)]
    pub kind: Kind,
    /// A second copy of `Remembered::next_tokens`, for when that file is lost. It goes in the same write that makes one of them
    /// `token_sha256`, so it never brings back a dead one. An older sesync drops it when it writes this file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unused_tokens: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    devices: Vec<Device>,
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join("devices.json")
}

/// Every paired device. A missing file is an empty list; an unreadable one is an error.
pub fn list(dir: &Path) -> Result<Vec<Device>, String> {
    Ok(read(dir)?.devices)
}

/// Pair a new device of `kind`. Returns the record and the token, which exists only in this return value.
pub fn create(dir: &Path, label: &str, kind: Kind, now: u64) -> Result<(Device, String), String> {
    let _writing = file_lock::hold(&path(dir))?;
    let mut store = read(dir)?;
    let token = new_token()?;
    let device = Device {
        id: random_hex(8)?,
        label: label.to_string(),
        created: now,
        token_sha256: token_hash(&token),
        kind,
        unused_tokens: Vec::new(),
    };
    store.devices.push(device.clone());
    write(dir, &store)?;
    Ok((device, token))
}

/// Remove the device with exactly this id, of any kind (`sesync bridge revoke`). Its token stops working on the
/// next frame.
pub fn revoke(dir: &Path, id: &str) -> Result<Device, String> {
    let _writing = file_lock::hold(&path(dir))?;
    let mut store = read(dir)?;
    let at = store.devices.iter().position(|d| d.id == id)
        .ok_or_else(|| format!("no paired device with id {id}"))?;
    let device = store.devices.remove(at);
    write(dir, &store)?;
    Ok(device)
}

/// Why `revoke_machine` refused a device.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No paired device has this id.
    Unknown,
    /// The device is a phone: only `sesync bridge revoke` removes one.
    Phone,
    /// The store could not be read or written.
    Failed(String),
}

/// Remove the `machine` device with exactly this id (the `devices.revoke` RPC). A phone is refused.
pub fn revoke_machine(dir: &Path, id: &str) -> Result<Device, Refusal> {
    let _writing = file_lock::hold(&path(dir)).map_err(Refusal::Failed)?;
    let mut store = read(dir).map_err(Refusal::Failed)?;
    let at = store.devices.iter().position(|d| d.id == id).ok_or(Refusal::Unknown)?;
    if store.devices[at].kind != Kind::Machine {
        return Err(Refusal::Phone);
    }
    let device = store.devices.remove(at);
    write(dir, &store).map_err(Refusal::Failed)?;
    Ok(device)
}

/// Why a token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// No paired device has it.
    Unknown,
    /// Its device has spoken the hybrid channel before and now came over the legacy one.
    Downgrade,
    /// The files that would say so cannot be read now.
    Unreadable,
}

/// The device a token belongs to.
struct Found {
    device: Device,
    remembered: Remembered,
    /// The token is one it was given and has not used before.
    is_next: bool,
}

/// How many tokens a device may have without using one. The next one pushes out the oldest, so that no login is ever left on
/// the first token, which somebody else may have; while the oldest is `YOUNG`, the login is refused instead. A device uses its
/// new token at once, so that many unused ones are no accident.
const GIVEN_AT_MOST: usize = 32;

/// An unused token younger than this many seconds is never pushed out: its device may be about to use it.
const YOUNG: u64 = 5 * 60;

/// The tokens a device may still begin to use. None once one of them is its token: the bridge then stopped before it had
/// cleared the list. None for a device whose token is renewed either: 0.0.79 renews a token and leaves a list it does not know.
fn open_tokens<'a>(device: &Device, remembered: &'a Remembered) -> &'a [String] {
    if remembered.token_renewed || remembered.next_tokens.contains(&device.token_sha256) { &[] } else { &remembered.next_tokens }
}

/// The device `token` belongs to, for a frame that came over the channel `over`. Changes nothing.
fn look_up(dir: &Path, token: &str, over: Spoken) -> Result<Found, Denied> {
    // The memory first: the first use of a token writes the two the other way round, so it is found in one of them at least.
    let memory = channel_memory::read(dir);
    let store = read(dir).map_err(|_| Denied::Unreadable)?;
    if memory.is_err() && over < Spoken::Hybrid {
        return Err(Denied::Unreadable);
    }
    let nothing = Memory::default();
    let presented = token_hash(token);
    let is = |hash: &str| constant_time_eq(presented.as_bytes(), hash.as_bytes());
    // Compare every entry, not until the first match, so timing does not reveal which device.
    let found = store.devices.into_iter().fold(None, |found, device| {
        let remembered = memory.as_ref().unwrap_or(&nothing).of_device(&device);
        let is_next = open_tokens(&device, &remembered).iter().fold(false, |found, next| found | is(next));
        if is(&device.token_sha256) {
            Some(Found { device, remembered, is_next: false })
        } else if is_next {
            Some(Found { device, remembered, is_next })
        } else {
            found
        }
    });
    match found {
        // It may be one that was given, and what was given cannot be read. "Unknown" would end the pairing in the app.
        None if memory.is_err() => Err(Denied::Unreadable),
        None => Err(Denied::Unknown),
        Some(f) if over < Spoken::Hybrid && (f.is_next || f.remembered.channel > Some(over)) => Err(Denied::Downgrade),
        Some(f) => Ok(f),
    }
}

/// The device `token` belongs to, for a frame that came over the channel `over`; its `token_sha256` is that of `token`. The
/// first use of a new token ends the one before it and the others that were given.
pub fn authenticate(dir: &Path, token: &str, over: Spoken) -> Result<Device, Denied> {
    let found = look_up(dir, token, over).inspect_err(|denied| {
        if *denied == Denied::Downgrade {
            note_crossed(dir, token);
        }
    })?;
    if found.is_next {
        // Both tokens stay good when this fails; the next frame tries again.
        match take_new_token(dir, &found.device.id, token, true) {
            Ok(Taken::Now) => eprintln!("bridge: device {} uses its new token; the one before it is dead", found.device.id),
            Ok(Taken::Before) => {}
            Ok(Taken::Gone) => {
                eprintln!("bridge: a new token of device {} ended in the moment of its first use: refused", found.device.id);
                return Err(Denied::Unknown);
            }
            Err(e) => eprintln!("bridge: device {} keeps its old token beside the new one for now: {e}", found.device.id),
        }
    }
    Ok(Device { token_sha256: token_hash(token), ..found.device })
}

/// Whether the device with this id may stay connected with one of `tokens`. Files that cannot be read now are no reason to
/// end a connection: its next frame is refused in any case.
pub fn may_stay(dir: &Path, id: &str, tokens: &[&str], over: Spoken) -> bool {
    // Asked first: a revoked device goes even while the memory is damaged.
    if read(dir).is_ok_and(|store| store.devices.iter().all(|d| d.id != id)) {
        return false;
    }
    tokens.iter().any(|token| match look_up(dir, token, over) {
        Ok(found) => found.device.id == id,
        Err(denied) => denied == Denied::Unreadable,
    })
}

/// What became of the first use of a new token.
#[derive(Debug, PartialEq, Eq)]
enum Taken {
    /// It is the device's only token from now on.
    Now,
    /// It was already: another program of the device was first with it.
    Before,
    /// It is not one of the device's tokens any more, or the device was revoked.
    Gone,
}

/// Make `token`, one that was given, the device's only one. `renewed`: it has never crossed the legacy channel.
fn take_new_token(dir: &Path, id: &str, token: &str, renewed: bool) -> Result<Taken, String> {
    let _writing = file_lock::hold(&path(dir))?;
    let mut store = read(dir)?;
    let mut memory = channel_memory::read(dir).map_err(|e| e.to_string())?;
    let Some(device) = store.devices.iter_mut().find(|d| d.id == id) else { return Ok(Taken::Gone) };
    let mut remembered = memory.of_device(device);
    let hash = token_hash(token);
    if device.token_sha256 == hash {
        return Ok(Taken::Before);
    }
    if !open_tokens(device, &remembered).contains(&hash) {
        return Ok(Taken::Gone);
    }
    device.token_sha256 = hash;
    device.unused_tokens.clear();
    // This order: after a stop between the two, `open_tokens` knows the list for used; and `look_up` reads them the other way
    // round, so that nobody who has the new token finds it in neither.
    write(dir, &store)?;
    remembered.forget_next_tokens();
    remembered.token_renewed = renewed;
    memory.devices.insert(id.to_string(), remembered);
    match channel_memory::write(dir, &memory) {
        // The first file has ended the others already. The next login writes the second one (`note_login`).
        Err(e) if renewed => eprintln!("bridge: device {id}: the first use of its new token is written down only in part: {e}"),
        done => done?,
    }
    Ok(Taken::Now)
}

/// `token` has just come over the legacy channel, where it was refused: whoever recorded that can read it one day. So its
/// device is given another at its next hybrid login. One that was given and not used counts as used.
fn note_crossed(dir: &Path, token: &str) {
    let noted = match look_up(dir, token, Spoken::Hybrid) {
        Ok(found) if found.is_next => take_new_token(dir, &found.device.id, token, false).map(|_| ()),
        Ok(found) if found.remembered.token_renewed => forget_renewal(dir, &found.device),
        _ => Ok(()),
    };
    if let Err(e) = noted {
        eprintln!("bridge: cannot write down that a token crossed the older channel: {e}");
    }
}

fn forget_renewal(dir: &Path, device: &Device) -> Result<(), String> {
    let _writing = file_lock::hold(&path(dir))?;
    let mut memory = channel_memory::read(dir).map_err(|e| e.to_string())?;
    if let Some(remembered) = memory.devices.get_mut(&device.id) {
        remembered.token_renewed = false;
        remembered.forget_next_tokens();
        channel_memory::write(dir, &memory)?;
        eprintln!("bridge: the token of device {} crossed the older channel; it gets another at its next login", device.id);
    }
    Ok(())
}

/// How a device logged in.
#[derive(Debug, Clone, Copy)]
pub struct Login {
    pub over: Spoken,
    /// Its hello proved who it is.
    pub named: bool,
    /// It can take a new token.
    pub renews: bool,
    /// Seconds since the epoch.
    pub at: u64,
}

/// Why a login was not noted.
#[derive(Debug, PartialEq, Eq)]
pub enum Unnoted {
    /// The device has as many unused tokens as it may have, all of them young. It must not get in now.
    TooManyTokens,
    /// It could not be written down. The device still gets in: only the memory of this login is lost.
    Failed(String),
}

impl From<String> for Unnoted {
    fn from(why: String) -> Unnoted {
        Unnoted::Failed(why)
    }
}

/// What is new after a login.
#[derive(Debug, Default, PartialEq)]
pub struct Noted {
    /// Its first login over that channel.
    pub first: bool,
    /// The token it shall use from now on.
    pub new_token: Option<String>,
}

/// The time of a login is written down when the one that is written is this many seconds old.
const LAST_LOGIN_EVERY: u64 = 60;

/// Remember how `device`, as `authenticate` returned it, logged in, and give it a new token if it needs one. The channel and
/// the proof never go back. Writes only what is new.
pub fn note_login(dir: &Path, device: &Device, login: Login) -> Result<Noted, Unnoted> {
    let hybrid = login.over == Spoken::Hybrid;
    let gets_token = |r: &Remembered| hybrid && login.renews && !r.token_renewed;
    let logged_in_just_before = |r: &Remembered| r.last_login.and_then(|last| login.at.checked_sub(last)).is_some_and(|ago| ago < LAST_LOGIN_EVERY);
    let settled = |r: &Remembered| {
        r.channel >= Some(login.over) && (r.hello_tag || !login.named) && !r.memory_lost && !gets_token(r) && logged_in_just_before(r)
    };
    // One that came with a new token has what it needs: its next frame ends the others.
    let one_too_many = |r: &Remembered| gets_token(r) && !r.next_tokens.contains(&device.token_sha256) && r.has_only_young_tokens(login.at);
    match channel_memory::read(dir) {
        Ok(memory) if settled(&memory.of(&device.id)) => return Ok(Noted::default()),
        // Before the lock, so that many of these keep nobody waiting: not a revoke, and not the first use of a token.
        Ok(memory) if one_too_many(&memory.of(&device.id)) => return Err(Unnoted::TooManyTokens),
        Err(Trouble::Unreadable(why)) => return Err(why.into()),
        _ => {}
    }
    let _writing = file_lock::hold(&path(dir))?;
    let mut store = read(dir)?;
    let mut memory = match channel_memory::read(dir) {
        Ok(memory) => memory,
        Err(lost @ Trouble::Lost(_)) if hybrid => channel_memory::start_again(dir, store.devices.iter(), &lost),
        Err(e) => return Err(e.to_string().into()),
    };
    // Revoked meanwhile: its next frame is refused.
    let used = &device.token_sha256;
    let Some(device) = store.devices.iter_mut().find(|d| d.id == device.id) else { return Ok(Noted::default()) };
    let before = memory.of_device(device);
    // Its token was replaced meanwhile. A new one would bring a dead one back to life.
    if device.token_sha256 != *used && !open_tokens(device, &before).contains(used) {
        return Ok(Noted::default());
    }
    let mut now = before.clone();
    now.channel = now.channel.max(Some(login.over));
    now.hello_tag |= login.named;
    now.memory_lost = false;
    if !now.next_tokens.is_empty() && open_tokens(device, &now).is_empty() {
        // One was taken, and the bridge stopped before it had written that down.
        now.forget_next_tokens();
        now.token_renewed = true;
    }
    now.date_next_tokens(login.at);
    let mut noted = Noted { first: before.channel < Some(login.over), new_token: None };
    let too_many = one_too_many(&now);
    if !too_many && !logged_in_just_before(&now) {
        now.last_login = Some(login.at);
    }
    if gets_token(&now) && !now.next_tokens.contains(used) && !too_many {
        let token = new_token()?;
        if now.next_tokens.len() >= GIVEN_AT_MOST {
            now.next_tokens.remove(0);
        }
        now.next_tokens.push(token_hash(&token));
        now.date_next_tokens(login.at);
        noted.new_token = Some(token);
        if now.used_no_token() && !before.used_no_token() {
            eprintln!("bridge: device {} was given {GIVEN_AT_MOST} new tokens and used none. Somebody else may have its pairing code: revoke it and pair it again", device.id);
        }
    }
    let id = device.id.clone();
    if device.unused_tokens != now.next_tokens {
        device.unused_tokens.clone_from(&now.next_tokens);
        write(dir, &store)?;
    }
    if now != before {
        memory.devices.insert(id, now);
        memory.devices.retain(|id, _| store.devices.iter().any(|d| d.id == *id));
        // Before the device hears of its new token: it may use it at once.
        channel_memory::write(dir, &memory)?;
    }
    if too_many { Err(Unnoted::TooManyTokens) } else { Ok(noted) }
}

impl Remembered {
    /// It was given as many tokens as it may have and used none.
    pub fn used_no_token(&self) -> bool {
        self.next_tokens.len() >= GIVEN_AT_MOST
    }

    /// It has as many unused tokens as it may have, and none may make room now.
    fn has_only_young_tokens(&self, now: u64) -> bool {
        let age = |token: &String| self.token_times.get(token).and_then(|at| now.checked_sub(*at));
        self.used_no_token() && self.next_tokens.first().and_then(age).is_some_and(|age| age < YOUNG)
    }

    /// Know for each of `next_tokens`, and for nothing else, when it was given: `now` where that is not known, or not over yet
    /// because the clock was set back.
    fn date_next_tokens(&mut self, now: u64) {
        let known = std::mem::take(&mut self.token_times);
        let given = |token: &String| known.get(token).map_or(now, |at| now.min(*at));
        self.token_times = self.next_tokens.iter().map(|token| (token.clone(), given(token))).collect();
    }

    fn forget_next_tokens(&mut self) {
        self.next_tokens.clear();
        self.token_times.clear();
    }
}

/// The paired device a hello proves to come from.
pub fn named_by(dir: &Path, hello: &Hello) -> Option<Device> {
    let tag = hello.device_tag.as_ref()?;
    let memory = channel_memory::read(dir).unwrap_or_default();
    let is = |key: [u8; 32]| hybrid::tag_matches(tag, &key, &hello.client, &hello.encapsulation_key);
    read(dir).ok()?.devices.into_iter().find(|d| {
        hash_bytes(&d.token_sha256).is_some_and(is) || open_tokens(d, &memory.of_device(d)).iter().filter_map(|next| hash_bytes(next)).any(is)
    })
}

/// Whether some paired device has never proved itself in a hello: an app or a sesync from before the tag. Such a
/// device cannot be told from a stranger until it shows its token.
pub fn some_come_unnamed(dir: &Path) -> bool {
    let memory: Memory = channel_memory::read(dir).unwrap_or_default();
    read(dir).is_ok_and(|store| store.devices.iter().any(|d| !memory.of(&d.id).hello_tag))
}

/// The bytes of a stored hash: the key of a device's hello tag.
fn hash_bytes(hex: &str) -> Option<[u8; 32]> {
    let digits: Option<Vec<u8>> = hex.bytes().map(|b| char::from(b).to_digit(16).map(|d| d as u8)).collect();
    let bytes: Vec<u8> = digits?.chunks(2).map(|pair| pair.iter().fold(0, |byte, digit| byte << 4 | digit)).collect();
    bytes.try_into().ok()
}

/// Equal bytes compare equal without an early exit on the first difference.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// SHA-256 of `token`: what the store keeps, and the key of the hello tag.
pub fn token_digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Lower-case hex SHA-256 of `token`.
pub fn token_hash(token: &str) -> String {
    token_digest(token).iter().map(|b| format!("{b:02x}")).collect()
}

/// 32 random bytes as unpadded base64url: 43 characters, the form Orca's pairing schema expects.
pub fn new_token() -> Result<String, String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes)
        .map_err(|_| "no system randomness for a device token".to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Seconds since the epoch, for a device's `created`; 0 when the clock is before the epoch.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn random_hex(len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; len];
    SystemRandom::new().fill(&mut bytes)
        .map_err(|_| "no system randomness for a device id".to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn read(dir: &Path) -> Result<Store, String> {
    let file = path(dir);
    if !file.exists() {
        return Ok(Store::default());
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    serde_json::from_str(&text).map_err(|_| format!("{} is not a device list", file.display()))
}

fn write(dir: &Path, store: &Store) -> Result<(), String> {
    let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    super::write_owner_only(&path(dir), json.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sesync-bridge-devices-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn kind_of(dir: &Path, token: &str) -> Option<Kind> {
        authenticate(dir, token, Spoken::Hybrid).ok().map(|d| d.kind)
    }

    fn login(over: Spoken, named: bool, renews: bool) -> Login {
        Login { over, named, renews, at: 1_000 }
    }

    #[test]
    fn a_device_that_spoke_the_hybrid_channel_is_refused_the_legacy_one_from_then_on() {
        let dir = sandbox("downgrade");
        let (device, token) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let (_, other) = create(&dir, "old phone", Kind::Phone, 2).unwrap();
        assert!(note_login(&dir, &device, login(Spoken::Legacy, false, true)).unwrap() == Noted { first: true, new_token: None });
        assert!(authenticate(&dir, &token, Spoken::Legacy).is_ok());

        assert!(note_login(&dir, &device, login(Spoken::Hybrid, true, false)).unwrap().first);
        assert_eq!(authenticate(&dir, &token, Spoken::Legacy), Err(Denied::Downgrade));
        assert!(authenticate(&dir, &token, Spoken::Hybrid).is_ok());
        assert!(authenticate(&dir, &other, Spoken::Legacy).is_ok(), "another device is not affected");

        // A login on a legacy connection that began before the change does not take it back.
        assert_eq!(note_login(&dir, &device, login(Spoken::Legacy, false, false)).unwrap(), Noted::default());
        assert_eq!(authenticate(&dir, &token, Spoken::Legacy), Err(Denied::Downgrade));
        assert!(channel_memory::read(&dir).unwrap().of(&device.id).hello_tag);
    }

    #[test]
    fn a_new_token_survives_a_stop_between_the_two_files_and_the_others_stay_dead() {
        let dir = sandbox("renew-stop");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let given = |device: &Device| note_login(&dir, device, login(Spoken::Hybrid, true, true)).unwrap().new_token;
        let (other, new) = (given(&device).unwrap(), given(&device).unwrap());
        assert_ne!(other, new);
        let before = std::fs::read(channel_memory::path(&dir)).unwrap();
        let device = authenticate(&dir, &new, Spoken::Hybrid).unwrap();
        std::fs::write(channel_memory::path(&dir), before).unwrap();
        for dead in [&first, &other] {
            assert_eq!(authenticate(&dir, dead, Spoken::Hybrid), Err(Denied::Unknown));
        }
        assert!(authenticate(&dir, &new, Spoken::Hybrid).is_ok());
        assert_eq!(given(&device), None);
        let memory = channel_memory::read(&dir).unwrap().of(&device.id);
        assert!(memory.token_renewed && memory.next_tokens.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_token_is_known_when_its_first_use_falls_between_the_two_reads() {
        let dir = sandbox("renew-between");
        let (device, _) = create(&dir, "laptop", Kind::Phone, 1).unwrap();
        let new = note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.unwrap();
        let memory = channel_memory::path(&dir);
        let before = std::fs::read(path(&dir)).unwrap();
        authenticate(&dir, &new, Spoken::Hybrid).unwrap();
        let after = (std::fs::read(path(&dir)).unwrap(), std::fs::read(&memory).unwrap());

        // A pipe in place of the memory: its reader waits there while the other program's first use is written.
        std::fs::write(path(&dir), before).unwrap();
        std::fs::remove_file(&memory).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&memory).status().unwrap().success());
        std::thread::scope(|threads| {
            let reader = threads.spawn(|| authenticate(&dir, &new, Spoken::Hybrid).map(|d| d.id));
            let mut pipe = std::fs::OpenOptions::new().write(true).open(&memory).unwrap();
            std::fs::write(path(&dir), after.0).unwrap();
            std::io::Write::write_all(&mut pipe, &after.1).unwrap();
            drop(pipe);
            assert_eq!(reader.join().unwrap(), Ok(device.id.clone()));
        });
    }

    /// The next login with `token`, by a device that can store a new one.
    fn next_token(dir: &Path, token: &str) -> Option<String> {
        next_token_at(dir, token, 1_000).unwrap()
    }

    fn next_token_at(dir: &Path, token: &str, at: u64) -> Result<Option<String>, Unnoted> {
        let device = authenticate(dir, token, Spoken::Hybrid).unwrap();
        note_login(dir, &device, Login { at, ..login(Spoken::Hybrid, true, true) }).map(|noted| noted.new_token)
    }

    #[test]
    fn no_login_is_left_on_the_first_token_however_many_were_given() {
        let dir = sandbox("renew-flood");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        // Spread over so much time that the oldest is not young any more when there are too many.
        let at = |n: usize| 1_000 + n as u64 * YOUNG / GIVEN_AT_MOST as u64;
        let logins = GIVEN_AT_MOST + 8;
        let thief: Vec<String> = (0..logins).map(|n| next_token_at(&dir, &first, at(n)).unwrap().unwrap()).collect();
        let known = channel_memory::read(&dir).unwrap().of(&device.id);
        assert!(known.used_no_token() && known.next_tokens.len() == GIVEN_AT_MOST);
        assert_eq!(list(&dir).unwrap()[0].unused_tokens, known.next_tokens);
        assert_eq!(authenticate(&dir, &thief[0], Spoken::Hybrid), Err(Denied::Unknown), "the oldest went");

        let owner = next_token_at(&dir, &first, at(logins)).unwrap().unwrap();
        authenticate(&dir, &owner, Spoken::Hybrid).unwrap();
        for dead in thief.iter().chain([&first]) {
            assert_eq!(authenticate(&dir, dead, Spoken::Hybrid), Err(Denied::Unknown));
        }
        assert!(authenticate(&dir, &owner, Spoken::Hybrid).is_ok());
        assert!(!channel_memory::read(&dir).unwrap().of(&device.id).used_no_token());
    }

    #[test]
    fn a_young_token_is_never_pushed_out_and_the_login_that_would_do_it_is_refused() {
        let dir = sandbox("young");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let owner = next_token_at(&dir, &first, 1_000).unwrap().unwrap();
        for n in 1..GIVEN_AT_MOST as u64 {
            next_token_at(&dir, &first, 1_000 + n).unwrap().unwrap();
        }
        let before = channel_memory::read(&dir).unwrap().of(&device.id);
        for at in [1_100, 1_000 + YOUNG - 1] {
            assert_eq!(next_token_at(&dir, &first, at), Err(Unnoted::TooManyTokens));
        }
        assert_eq!(channel_memory::read(&dir).unwrap().of(&device.id), before, "a refused login changes nothing");
        let held = file_lock::hold(&path(&dir)).unwrap();
        assert_eq!(next_token_at(&dir, &first, 1_100), Err(Unnoted::TooManyTokens), "it waits for no lock");
        drop(held);
        // Only the one that is old enough makes room, for one login.
        next_token_at(&dir, &first, 1_000 + YOUNG).unwrap().unwrap();
        assert_eq!(next_token_at(&dir, &first, 1_000 + YOUNG), Err(Unnoted::TooManyTokens));
        assert_eq!(authenticate(&dir, &owner, Spoken::Hybrid), Err(Denied::Unknown));

        // An owner who has stored his is not refused, whatever the thief does meanwhile.
        let (_, first) = create(&dir, "tablet", Kind::Phone, 1).unwrap();
        let owner = next_token_at(&dir, &first, 1_000).unwrap().unwrap();
        let thief = (0..200).filter(|_| next_token_at(&dir, &first, 1_000 + YOUNG - 1).is_ok()).count();
        assert_eq!(thief, GIVEN_AT_MOST - 1);
        assert_eq!(next_token_at(&dir, &owner, 1_000 + YOUNG - 1), Ok(None));
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unknown));
    }

    #[test]
    fn a_token_of_unknown_age_counts_as_young_from_the_next_login_on() {
        let many: Vec<String> = (0..GIVEN_AT_MOST).map(|n| token_hash(&n.to_string())).collect();
        let list = serde_json::to_string(&many).unwrap();
        let far: std::collections::BTreeMap<&String, u64> = many.iter().map(|token| (token, 9_000_000)).collect();
        let far = serde_json::to_string(&far).unwrap();
        for (name, known) in [
            ("sesync-0080", format!(r#""channel":"hybrid","next_tokens":{list}"#)),
            ("the clock was set back", format!(r#""channel":"hybrid","next_tokens":{list},"token_times":{far}"#)),
            ("the memory is lost", String::new()),
        ] {
            let dir = sandbox(&format!("age-{}", name.replace(' ', "-")));
            super::super::door::Door::open(&dir).unwrap();
            let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
            if known.is_empty() {
                let mut store = read(&dir).unwrap();
                store.devices[0].unused_tokens = many.clone();
                write(&dir, &store).unwrap();
                std::fs::write(channel_memory::path(&dir), "damaged").unwrap();
            } else {
                std::fs::write(channel_memory::path(&dir), format!(r#"{{"devices":{{"{}":{{{known}}}}}}}"#, device.id)).unwrap();
            }
            for at in [5_000, 5_000 + YOUNG - 1] {
                assert_eq!(next_token_at(&dir, &first, at), Err(Unnoted::TooManyTokens), "{name}, at {at}");
                assert_eq!(channel_memory::read(&dir).unwrap().of(&device.id).next_tokens, many, "{name}");
            }
            assert!(next_token_at(&dir, &first, 5_000 + YOUNG).unwrap().is_some(), "{name}: not refused for good");
        }
    }

    #[test]
    fn who_comes_with_an_unused_token_is_let_in_with_it_even_when_its_first_use_cannot_be_written_yet() {
        let dir = sandbox("young-locked");
        let (_, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let owner = next_token(&dir, &first).unwrap();
        (1..GIVEN_AT_MOST).for_each(|_| { next_token(&dir, &first).unwrap(); });
        let held = file_lock::hold(&path(&dir)).unwrap();
        let device = authenticate(&dir, &owner, Spoken::Hybrid).unwrap();
        drop(held);
        assert_eq!(note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token, None);
        assert!(authenticate(&dir, &owner, Spoken::Hybrid).is_ok());
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unknown));
    }

    #[test]
    fn the_first_use_of_a_token_says_what_became_of_it() {
        let dir = sandbox("taken");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let (new, other) = (next_token(&dir, &first).unwrap(), next_token(&dir, &first).unwrap());
        let take = |token: &str| take_new_token(&dir, &device.id, token, true).unwrap();
        assert_eq!([take(&new), take(&new), take(&other), take(&first)], [Taken::Now, Taken::Before, Taken::Gone, Taken::Gone]);
        revoke(&dir, &device.id).unwrap();
        assert_eq!(take(&new), Taken::Gone);
    }

    #[test]
    fn a_token_that_ends_in_the_moment_of_its_first_use_is_refused() {
        for revoked in [false, true] {
            let dir = sandbox(&format!("gone-{revoked}"));
            let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
            let (new, other) = (next_token(&dir, &first).unwrap(), next_token(&dir, &first).unwrap());
            let held = file_lock::hold(&path(&dir)).unwrap();
            std::thread::scope(|threads| {
                let using = threads.spawn(|| authenticate(&dir, &new, Spoken::Hybrid));
                // It has found the token, and waits for the lock to take it.
                std::thread::sleep(std::time::Duration::from_millis(300));
                let mut store = read(&dir).unwrap();
                if revoked {
                    store.devices.clear();
                } else {
                    store.devices[0].token_sha256 = token_hash(&other);
                    store.devices[0].unused_tokens.clear();
                }
                write(&dir, &store).unwrap();
                drop(held);
                assert_eq!(using.join().unwrap(), Err(Denied::Unknown), "revoked: {revoked}, device {}", device.id);
            });
        }
    }

    #[test]
    fn a_first_use_that_only_one_of_the_two_files_knows_is_still_one() {
        let dir = sandbox("taken-half");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let new = next_token(&dir, &first).unwrap();
        let in_the_way = channel_memory::path(&dir).with_extension("tmp");
        std::fs::create_dir_all(&in_the_way).unwrap();
        assert_eq!(take_new_token(&dir, &device.id, &new, true), Ok(Taken::Now), "the one before it is dead");
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unknown));
        std::fs::remove_dir(&in_the_way).unwrap();
        assert_eq!(next_token(&dir, &new), None);
        assert!(channel_memory::read(&dir).unwrap().of(&device.id).token_renewed);
    }

    #[test]
    fn the_last_login_is_remembered_to_the_minute_and_a_refused_one_is_none() {
        let dir = sandbox("last-login");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let last = || channel_memory::read(&dir).unwrap().of(&device.id).last_login;
        let new = next_token_at(&dir, &first, 1_000).unwrap().unwrap();
        assert_eq!(last(), Some(1_000));
        let mut saved = Vec::new();
        for at in [1_005, 1_059, 1_060, 1_119, 5_000, 400] {
            next_token_at(&dir, &new, at).unwrap();
            saved.push(last().unwrap());
        }
        assert_eq!(saved, [1_000, 1_000, 1_060, 1_060, 5_000, 400], "a clock that was set back counts as it is");

        let (device, first) = create(&dir, "tablet", Kind::Phone, 1).unwrap();
        (0..GIVEN_AT_MOST).for_each(|_| { next_token(&dir, &first).unwrap(); });
        assert_eq!(next_token_at(&dir, &first, 1_200), Err(Unnoted::TooManyTokens));
        assert_eq!(channel_memory::read(&dir).unwrap().of(&device.id).last_login, Some(1_000));
    }

    #[test]
    fn a_login_whose_token_died_under_way_gets_no_new_one() {
        let dir = sandbox("revive");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let owner = next_token(&dir, &first).unwrap();
        let under_way = authenticate(&dir, &first, Spoken::Hybrid).unwrap();
        // The owner's token crosses the older channel, so the device is to be given another.
        assert_eq!(authenticate(&dir, &owner, Spoken::Legacy), Err(Denied::Downgrade));
        assert_eq!(note_login(&dir, &under_way, login(Spoken::Hybrid, true, true)).unwrap(), Noted::default());
        assert!(channel_memory::read(&dir).unwrap().of(&device.id).next_tokens.is_empty());
        assert!(next_token(&dir, &owner).is_some());
    }

    #[test]
    fn a_token_that_is_stored_and_not_used_survives_the_loss_of_the_memory() {
        let dir = sandbox("lost-unused");
        super::super::door::Door::open(&dir).unwrap();
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let (used, used_first) = create(&dir, "tablet", Kind::Phone, 2).unwrap();
        let (never, _) = create(&dir, "never connected", Kind::Phone, 3).unwrap();
        let (stored, other) = (next_token(&dir, &first).unwrap(), next_token(&dir, &first).unwrap());
        let tablet = next_token(&dir, &used_first).unwrap();
        authenticate(&dir, &tablet, Spoken::Hybrid).unwrap();
        std::fs::remove_file(channel_memory::path(&dir)).unwrap();

        let hello = Hello::parse(&hybrid::begin(&stored).unwrap().0).unwrap();
        assert_eq!(named_by(&dir, &hello).unwrap().id, device.id);
        assert!(authenticate(&dir, &stored, Spoken::Hybrid).is_ok() && authenticate(&dir, &first, Spoken::Hybrid).is_ok());
        // Another device starts the memory again.
        note_login(&dir, &authenticate(&dir, &tablet, Spoken::Hybrid).unwrap(), login(Spoken::Hybrid, true, true)).unwrap();
        let lost = |id: &str| channel_memory::read(&dir).unwrap().of(id).memory_lost;
        assert!(lost(&device.id) && lost(&never.id) && !lost(&used.id));
        assert_eq!(authenticate(&dir, &used_first, Spoken::Hybrid), Err(Denied::Unknown), "a dead one stays dead");

        assert!(authenticate(&dir, &stored, Spoken::Hybrid).is_ok());
        for dead in [&first, &other] {
            assert_eq!(authenticate(&dir, dead, Spoken::Hybrid), Err(Denied::Unknown));
        }
        note_login(&dir, &authenticate(&dir, &stored, Spoken::Hybrid).unwrap(), login(Spoken::Hybrid, true, true)).unwrap();
        assert!(!lost(&device.id));
    }

    #[test]
    fn a_stored_token_survives_the_loss_of_all_that_was_remembered() {
        let dir = sandbox("lost-all");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let stored = next_token(&dir, &first).unwrap();
        std::fs::remove_file(channel_memory::path(&dir)).unwrap();
        // As a backup restored without the two files: the bridge starts from nothing.
        super::super::door::Door::open(&dir).unwrap();
        let another = next_token(&dir, &first).unwrap();
        assert_eq!(channel_memory::read(&dir).unwrap().of(&device.id).next_tokens.len(), 2);
        assert!(authenticate(&dir, &stored, Spoken::Hybrid).is_ok());
        for dead in [&first, &another] {
            assert_eq!(authenticate(&dir, dead, Spoken::Hybrid), Err(Denied::Unknown));
        }
        std::fs::remove_file(channel_memory::path(&dir)).unwrap();
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unreadable), "a dead one stays dead");
    }

    #[test]
    fn a_token_given_by_the_version_before_still_works() {
        let dir = sandbox("renew-0079");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let old = format!(r#"{{"devices":{{"{}":{{"channel":"hybrid","hello_tag":true,"next_token":"given"}}}}}}"#, device.id);
        std::fs::write(channel_memory::path(&dir), old).unwrap();
        note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.unwrap();
        assert!(!std::fs::read_to_string(channel_memory::path(&dir)).unwrap().contains("given"));
        assert!(authenticate(&dir, "given", Spoken::Hybrid).is_ok());
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unknown));

        // Back to that version, which renews the token and leaves the list, and forward again.
        let left = format!(
            r#"{{"devices":{{"{}":{{"channel":"hybrid","token_renewed":true,"next_tokens":["{}"]}}}}}}"#,
            device.id, token_hash("a thief's")
        );
        std::fs::write(channel_memory::path(&dir), left).unwrap();
        assert_eq!(authenticate(&dir, "a thief's", Spoken::Hybrid), Err(Denied::Unknown));
        assert!(authenticate(&dir, "given", Spoken::Hybrid).is_ok());
    }

    #[test]
    fn a_token_that_crosses_the_legacy_channel_is_replaced_at_the_next_login() {
        let dir = sandbox("crossed");
        let (_, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let second = next_token(&dir, &first).unwrap();
        authenticate(&dir, &second, Spoken::Hybrid).unwrap();
        assert_eq!(next_token(&dir, &second), None);
        assert_eq!(authenticate(&dir, &second, Spoken::Legacy), Err(Denied::Downgrade));
        let third = next_token(&dir, &second).expect("another one");
        // One that was given and goes over the legacy channel first: it is the device's now, and no better.
        assert_eq!(authenticate(&dir, &third, Spoken::Legacy), Err(Denied::Downgrade));
        for dead in [&first, &second] {
            assert_eq!(authenticate(&dir, dead, Spoken::Hybrid), Err(Denied::Unknown));
        }
        assert!(authenticate(&dir, &third, Spoken::Hybrid).is_ok());
        let fourth = next_token(&dir, &third).expect("another one");
        authenticate(&dir, &fourth, Spoken::Hybrid).unwrap();
        assert_eq!(next_token(&dir, &fourth), None);
    }

    #[test]
    fn a_lost_memory_refuses_nobody_for_good_and_is_started_again_with_the_legacy_channel_closed() {
        for (name, lose) in [
            ("damaged", (|file: &Path| std::fs::write(file, "{\"devi").unwrap()) as fn(&Path)),
            ("empty", |file| std::fs::write(file, "").unwrap()),
            ("gone", |file| std::fs::remove_file(file).unwrap()),
        ] {
            let dir = sandbox(&format!("lost-{name}"));
            super::super::door::Door::open(&dir).unwrap();
            let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
            let (_, old_app) = create(&dir, "old app", Kind::Phone, 2).unwrap();
            let given = note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.unwrap();
            assert!(authenticate(&dir, &old_app, Spoken::Legacy).is_ok());
            lose(&channel_memory::path(&dir));

            assert_eq!(authenticate(&dir, "given by 0.0.79", Spoken::Hybrid), Err(Denied::Unreadable), "{name}: not: your pairing is gone");
            assert!(authenticate(&dir, &given, Spoken::Hybrid).is_ok());
            assert_eq!(authenticate(&dir, &old_app, Spoken::Legacy), Err(Denied::Unreadable));
            assert!(authenticate(&dir, &first, Spoken::Hybrid).is_ok());
            assert!(may_stay(&dir, &device.id, &[&given], Spoken::Hybrid));
            assert!(!may_stay(&dir, "revoked", &[&given], Spoken::Hybrid), "{name}: a revoke counts all the same");
            assert!(note_login(&dir, &device, login(Spoken::Legacy, false, false)).is_err(), "only a hybrid login starts it again");

            assert!(note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.is_some());
            for token in [&first, &old_app] {
                assert_eq!(authenticate(&dir, token, Spoken::Legacy), Err(Denied::Downgrade), "{name}");
                assert!(authenticate(&dir, token, Spoken::Hybrid).is_ok());
            }
            assert_eq!(channel_memory::path(&dir).with_extension("damaged").exists(), name != "gone");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_memory_that_cannot_be_read_now_is_left_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let dir = sandbox("unreadable");
        let (device, _) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        note_login(&dir, &device, login(Spoken::Hybrid, true, false)).unwrap();
        let file = channel_memory::path(&dir);
        let mode = |mode| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0);
        if std::fs::read(&file).is_err() {
            assert!(note_login(&dir, &device, login(Spoken::Hybrid, true, true)).is_err());
        }
        mode(0o600);
        assert!(channel_memory::read(&dir).unwrap().of(&device.id).hello_tag);
    }

    #[test]
    fn a_new_token_that_cannot_be_written_down_leaves_both_good() {
        let dir = sandbox("renew-locked");
        let (device, first) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let new = note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.unwrap();
        let held = file_lock::hold(&path(&dir)).unwrap();
        assert!(authenticate(&dir, &new, Spoken::Hybrid).is_ok() && authenticate(&dir, &first, Spoken::Hybrid).is_ok());
        drop(held);
        assert!(authenticate(&dir, &new, Spoken::Hybrid).is_ok());
        assert_eq!(authenticate(&dir, &first, Spoken::Hybrid), Err(Denied::Unknown));
    }

    #[test]
    fn a_revoked_device_is_forgotten_with_its_new_token() {
        let dir = sandbox("renew-revoked");
        let (device, _) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let (other, _) = create(&dir, "other", Kind::Phone, 1).unwrap();
        let new = note_login(&dir, &device, login(Spoken::Hybrid, true, true)).unwrap().new_token.unwrap();
        revoke(&dir, &device.id).unwrap();
        assert_eq!(authenticate(&dir, &new, Spoken::Hybrid), Err(Denied::Unknown));
        note_login(&dir, &other, login(Spoken::Hybrid, true, false)).unwrap();
        assert!(!channel_memory::read(&dir).unwrap().devices.contains_key(&device.id));
    }

    #[test]
    fn a_hello_names_its_device_only_with_that_devices_token_and_its_own_keys() {
        let dir = sandbox("hello-tag");
        let (_, _) = create(&dir, "other", Kind::Phone, 1).unwrap();
        let (device, token) = create(&dir, "phone", Kind::Phone, 2).unwrap();
        let hello = |token: &str| Hello::parse(&hybrid::begin(token).unwrap().0).unwrap();
        assert_eq!(named_by(&dir, &hello(&token)).unwrap().id, device.id);
        assert!(named_by(&dir, &hello("not-a-token")).is_none());
        let mut mixed = hello(&token);
        mixed.client = hello(&token).client;
        assert!(named_by(&dir, &mixed).is_none(), "a tag belongs to the keys it was sent with");
        mixed.device_tag = None;
        assert!(named_by(&dir, &mixed).is_none());
    }

    #[test]
    fn two_writers_at_once_lose_nothing() {
        let dir = sandbox("two-writers");
        let threads: Vec<_> = (0..8).map(|n| {
            let dir = dir.clone();
            std::thread::spawn(move || create(&dir, &n.to_string(), Kind::Phone, n).unwrap())
        }).collect();
        threads.into_iter().for_each(|t| { t.join().unwrap(); });
        assert_eq!(list(&dir).unwrap().len(), 8);
    }

    #[test]
    fn a_created_token_authenticates_and_the_file_holds_only_its_hash() {
        let dir = sandbox("hash-only");
        let (device, token) = create(&dir, "phone", Kind::Phone, 1000).unwrap();
        assert_eq!(kind_of(&dir, &token), Some(Kind::Phone));
        assert_eq!(kind_of(&dir, "not-the-token"), None);
        let on_disk = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(!on_disk.contains(&token), "the token itself must never be stored");
        assert!(on_disk.contains(&device.token_sha256));
        assert_eq!(token.len(), 43);
    }

    #[test]
    fn revoking_stops_the_token_and_only_that_device() {
        let dir = sandbox("revoke");
        let (a, token_a) = create(&dir, "a", Kind::Phone, 1).unwrap();
        let (_, token_b) = create(&dir, "b", Kind::Phone, 2).unwrap();
        revoke(&dir, &a.id).unwrap();
        assert_eq!(kind_of(&dir, &token_a), None, "a revoked token is refused on the next check");
        assert_eq!(kind_of(&dir, &token_b), Some(Kind::Phone));
        assert!(revoke(&dir, &a.id).is_err(), "revoking twice is an error, not a silent no-op");
    }

    #[test]
    fn a_damaged_store_denies_every_token() {
        let dir = sandbox("damaged");
        let (_, token) = create(&dir, "p", Kind::Phone, 1).unwrap();
        std::fs::write(path(&dir), "{ not json").unwrap();
        assert_eq!(kind_of(&dir, &token), None);
        assert!(create(&dir, "q", Kind::Phone, 2).is_err(), "a write never overwrites a store it cannot read");
    }

    #[test]
    fn an_unknown_kind_is_a_damaged_store_and_denies_every_token() {
        let dir = sandbox("unknown-kind");
        let (_, token) = create(&dir, "p", Kind::Phone, 1).unwrap();
        let text = std::fs::read_to_string(path(&dir)).unwrap().replace("\"phone\"", "\"tablet\"");
        std::fs::write(path(&dir), text).unwrap();
        assert_eq!(kind_of(&dir, &token), None, "a kind this build does not know fails closed");
    }

    #[test]
    fn a_record_without_a_kind_is_a_phone_and_a_machine_grant_round_trips() {
        let dir = sandbox("kind");
        std::fs::create_dir_all(&dir).unwrap();
        let old_token = "an-old-phone-token";
        let old = format!(
            r#"{{"devices":[{{"id":"0a0b","label":"old phone","created":5,"token_sha256":"{}"}}]}}"#,
            token_hash(old_token)
        );
        std::fs::write(path(&dir), old).unwrap();
        assert_eq!(list(&dir).unwrap()[0].kind, Kind::Phone, "a record from before the field is a phone");
        assert_eq!(kind_of(&dir, old_token), Some(Kind::Phone));

        let (grant, grant_token) = create(&dir, "A", Kind::Machine, 9).unwrap();
        assert_eq!(kind_of(&dir, &grant_token), Some(Kind::Machine));
        let kinds: Vec<_> = list(&dir).unwrap().into_iter().map(|d| (d.id, d.kind)).collect();
        assert_eq!(kinds[0], ("0a0b".to_string(), Kind::Phone), "rewriting the store keeps the old phone a phone");
        assert_eq!(kinds[1], (grant.id.clone(), Kind::Machine));
        let on_disk = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(on_disk.contains("\"kind\": \"machine\""), "{on_disk}");
        assert!(on_disk.contains("\"kind\": \"phone\""), "{on_disk}");
    }

    #[test]
    fn a_machine_revoke_removes_only_a_machine_and_refuses_a_phone_or_an_unknown_id() {
        let dir = sandbox("machine-revoke");
        let (phone, phone_token) = create(&dir, "phone", Kind::Phone, 1).unwrap();
        let (grant, grant_token) = create(&dir, "A", Kind::Machine, 2).unwrap();
        assert_eq!(revoke_machine(&dir, &phone.id), Err(Refusal::Phone));
        assert_eq!(revoke_machine(&dir, "no-such-device"), Err(Refusal::Unknown));
        assert_eq!(kind_of(&dir, &phone_token), Some(Kind::Phone), "a refused revoke removes nothing");
        assert_eq!(revoke_machine(&dir, &grant.id).unwrap().id, grant.id);
        assert_eq!(kind_of(&dir, &grant_token), None);
        assert_eq!(kind_of(&dir, &phone_token), Some(Kind::Phone));
    }
}
