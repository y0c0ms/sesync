//! Who may stand at the door before the login: a bound on connections that have not logged in, and what happens to an
//! address that keeps failing.
//!
//! Tokens are 256 random bits, so nobody guesses one. This keeps a stranger from using up the bridge or its log, and it
//! must never keep the owner out. So:
//! - A bound never refuses the newcomer: it shows out whoever has waited longest at the busiest address. A paired
//!   device logs in within a second or two; one who only holds a place open is always older.
//! - A connection whose hello names a paired device moves to a place of that device's own, where strangers cannot push it
//!   out however many they are. Each hello does that once: a copy of it, sent again, is a stranger's.
//! - Only the answer to a failure is slowed down. A good login never waits.
//! - An address that is refused (`Door::refuses`) still gets a connection as far as its hello. A hello that names a paired
//!   device goes on (`server`), because behind a proxy the owner and a stranger have one address.
//! - A good login forgets the address's failures. Loopback is never refused.

use super::channel_memory;
use super::hello_memory::{Kept, Seen};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Connections that have not logged in and named no device: in all, and from one address. Behind a proxy everybody has one
/// address, and a phone needs one round trip until its hello is here. With 192 places that is almost a second under 200 new
/// connections a second. A place costs about 50 KB at most (`login_budget`) and a file handle of the usual 1024.
const WAITING: usize = 384;
const WAITING_PER_ADDRESS: usize = 192;
/// Connections of one paired device between its hello and its login. More than its programs open at once.
const NAMED_PER_DEVICE: usize = 16;
/// Failures that are answered at once. Each later one is answered twice as late as the one before.
const FREE_FAILURES: u32 = 3;
const FIRST_DELAY: Duration = Duration::from_millis(250);
/// Below the app's handshake limit (5 s), so a phone that was revoked is told so instead of seeing a timeout.
const LONGEST_DELAY: Duration = Duration::from_secs(4);
/// This many failures, none more than `MEMORY` after the one before, and the address is refused for `REFUSED_FOR`.
const FAILURES: u32 = 20;
const MEMORY: Duration = Duration::from_secs(600);
const REFUSED_FOR: Duration = Duration::from_secs(600);
/// Addresses whose failures are remembered; the one that failed longest ago is forgotten first.
const ADDRESSES: usize = 1024;

#[derive(Default)]
pub struct Door {
    inside: Mutex<Inside>,
    /// Where the hellos are written down; None for a door that forgets them.
    kept: Mutex<Option<Kept>>,
}

#[derive(Default)]
struct Inside {
    next: u64,
    waiting: Vec<Waiting>,
    /// Hellos that have named a device. Only somebody with a paired device's token makes one, so strangers cannot push old
    /// ones out.
    hellos: Seen,
    failures: HashMap<IpAddr, Failures>,
}

struct Waiting {
    id: u64,
    ip: IpAddr,
    /// The paired device its hello named: it has a place of that device's.
    device: Option<String>,
    leave: Arc<Notify>,
}

struct Failures {
    count: u32,
    last: Instant,
    refused_until: Option<Instant>,
    turned_away: u32,
}

/// One connection's place before its login. Dropping it gives the place back.
pub struct Visit {
    door: Arc<Door>,
    id: u64,
    ip: IpAddr,
    leave: Arc<Notify>,
}

impl Door {
    /// The door of the bridge whose files are in `dir`: it still knows the hellos of the last run.
    pub fn open(dir: &Path) -> Result<Door, String> {
        channel_memory::begin(dir)?;
        let (kept, hellos) = Kept::open(dir);
        Ok(Door { inside: Mutex::new(Inside { hellos, ..Inside::default() }), kept: Mutex::new(Some(kept)) })
    }

    /// Write down a hello that has just named a device. Blocks: not for the bridge's own threads.
    pub fn keep(&self, tag: &[u8]) {
        if let Some(kept) = self.kept.lock().as_mut() {
            kept.add(tag, || self.inside.lock().hellos.bytes());
        }
    }

    /// Take a place for a connection from `ip`. When there are too many, another one is asked to leave.
    pub fn enter(self: &Arc<Door>, ip: IpAddr) -> Visit {
        let ip = ip.to_canonical();
        let mut inside = self.inside.lock();
        let (here, all) = inside.strangers().fold((0, 0), |(here, all), w| (here + usize::from(w.ip == ip), all + 1));
        if here >= WAITING_PER_ADDRESS {
            inside.show_out(|w| w.device.is_none() && w.ip == ip);
        } else if all >= WAITING {
            let busiest = inside.busiest();
            inside.show_out(|w| w.device.is_none() && Some(w.ip) == busiest);
        }
        inside.next += 1;
        let (id, leave) = (inside.next, Arc::new(Notify::new()));
        inside.waiting.push(Waiting { id, ip, device: None, leave: Arc::clone(&leave) });
        Visit { door: Arc::clone(self), id, ip, leave }
    }
}

impl Inside {
    /// The failures of `ip` that still count, without those that are over.
    fn failures_of(&mut self, ip: IpAddr, now: Instant) -> Option<&mut Failures> {
        let over = self.failures.get(&ip).is_some_and(|f| match f.refused_until {
            Some(until) => now >= until,
            None => now.saturating_duration_since(f.last) > MEMORY,
        });
        if over {
            let turned_away = self.failures.remove(&ip).filter(|f| f.refused_until.is_some()).map(|f| f.turned_away);
            if let Some(n) = turned_away {
                eprintln!("bridge: {ip} may try again; {n} attempts were turned away");
            }
        }
        self.failures.get_mut(&ip)
    }

    /// Who waits without having named a device.
    fn strangers(&self) -> impl Iterator<Item = &Waiting> {
        self.waiting.iter().filter(|w| w.device.is_none())
    }

    /// The address with the most places; of several, the one that has waited longest.
    fn busiest(&self) -> Option<IpAddr> {
        let mut places: HashMap<IpAddr, (usize, std::cmp::Reverse<u64>)> = HashMap::new();
        self.strangers().for_each(|w| places.entry(w.ip).or_insert((0, std::cmp::Reverse(w.id))).0 += 1);
        places.into_iter().max_by_key(|(_, place)| *place).map(|(ip, _)| ip)
    }

    /// Ask the longest waiting of those to leave.
    fn show_out(&mut self, those: impl Fn(&Waiting) -> bool) {
        if let Some(at) = self.waiting.iter().position(those) {
            self.waiting.remove(at).leave.notify_one();
        }
    }
}

impl Visit {
    /// Ends when this connection has to make room.
    pub async fn asked_to_leave(&self) {
        self.leave.notified().await;
    }

    /// Its hello named this paired device with this tag: from now on it has a place of that device's. False for a hello that
    /// has been here before: it was copied, and names nobody.
    pub fn named(&self, device: &str, tag: &[u8]) -> bool {
        let mut inside = self.door.inside.lock();
        if !inside.hellos.add(tag) {
            return false;
        }
        let of_device = |w: &Waiting| w.device.as_deref() == Some(device);
        if inside.waiting.iter().filter(|w| of_device(w)).count() >= NAMED_PER_DEVICE {
            inside.show_out(of_device);
        }
        if let Some(w) = inside.waiting.iter_mut().find(|w| w.id == self.id) {
            w.device = Some(device.to_string());
        }
        true
    }

    /// Whether the address is refused now. Counts who was turned away, for the log.
    pub fn refused(&self, now: Instant) -> bool {
        let mut inside = self.door.inside.lock();
        let refused = inside.failures_of(self.ip, now).filter(|f| f.refused_until.is_some());
        refused.map(|f| f.turned_away += 1).is_some()
    }

    /// A failed attempt. Returns how long to wait before it is answered. Says so in the log until the address is refused.
    pub fn failed(&self, what: &str, now: Instant) -> Duration {
        let mut inside = self.door.inside.lock();
        if inside.failures_of(self.ip, now).is_none() && inside.failures.len() >= ADDRESSES {
            if let Some(oldest) = inside.failures.iter().min_by_key(|(_, f)| f.last).map(|(ip, _)| *ip) {
                inside.failures.remove(&oldest);
            }
        }
        let f = inside.failures.entry(self.ip)
            .or_insert(Failures { count: 0, last: now, refused_until: None, turned_away: 0 });
        f.count = f.count.saturating_add(1);
        f.last = now;
        if f.count <= FAILURES {
            eprintln!("bridge: {}: {what}", self.ip);
        }
        if f.count >= FAILURES && f.refused_until.is_none() && !self.ip.is_loopback() {
            f.refused_until = Some(now + REFUSED_FOR);
            eprintln!("bridge: {} failed {FAILURES} times and is refused for {} minutes; a paired device there still gets in",
                self.ip, REFUSED_FOR.as_secs() / 60);
        }
        match f.count.checked_sub(FREE_FAILURES + 1) {
            None => Duration::ZERO,
            Some(more) => FIRST_DELAY.saturating_mul(1 << more.min(16)).min(LONGEST_DELAY),
        }
    }

    /// A good login: the address's failures are forgotten.
    pub fn welcome(self) {
        if self.door.inside.lock().failures.remove(&self.ip).is_some_and(|f| f.refused_until.is_some()) {
            eprintln!("bridge: {} is no longer refused: a paired device logged in from there", self.ip);
        }
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.door.inside.lock().waiting.retain(|w| w.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRANGER: [u8; 4] = [198, 51, 100, 7];
    const OWNER: [u8; 4] = [192, 0, 2, 5];

    fn left(visit: &Visit) -> bool {
        use futures_util::FutureExt;
        visit.asked_to_leave().now_or_never().is_some()
    }

    #[test]
    fn a_failing_address_is_slowed_down_then_refused_and_forgotten_after_a_while() {
        let door = Arc::new(Door::default());
        let start = Instant::now();
        let visit = door.enter(STRANGER.into());
        let delays: Vec<u128> = (1..=9).map(|_| visit.failed("wrong token", start).as_millis()).collect();
        assert_eq!(delays, [0, 0, 0, 250, 500, 1000, 2000, 4000, 4000]);
        assert!(!visit.refused(start));
        (10..=FAILURES).for_each(|_| { visit.failed("wrong token", start); });
        assert!(visit.refused(start) && door.enter(STRANGER.into()).refused(start));
        assert!(!door.enter(OWNER.into()).refused(start), "only that address");
        assert!(visit.refused(start + REFUSED_FOR - Duration::from_secs(1)));
        assert!(!visit.refused(start + REFUSED_FOR));
        assert_eq!(visit.failed("wrong token", start + REFUSED_FOR), Duration::ZERO, "it starts from nothing");
    }

    #[test]
    fn failures_far_apart_never_add_up() {
        let door = Arc::new(Door::default());
        let start = Instant::now();
        for n in 0..100 {
            let at = start + (MEMORY + Duration::from_secs(1)) * n;
            assert_eq!(door.enter(STRANGER.into()).failed("wrong token", at), Duration::ZERO);
        }
    }

    #[test]
    fn a_good_login_ends_the_refusal_and_loopback_is_never_refused() {
        let door = Arc::new(Door::default());
        let now = Instant::now();
        let fail = |ip: IpAddr| (0..FAILURES * 2).for_each(|_| { door.enter(ip).failed("wrong token", now); });
        fail(STRANGER.into());
        assert!(door.enter(STRANGER.into()).refused(now));
        door.enter(STRANGER.into()).welcome();
        assert!(!door.enter(STRANGER.into()).refused(now));

        let loopback: IpAddr = [127, 0, 0, 1].into();
        fail(loopback);
        assert!(!door.enter(loopback).refused(now));
        assert!(!door.enter("::ffff:127.0.0.1".parse().unwrap()).refused(now), "loopback written as IPv6");
    }

    #[test]
    fn too_many_from_one_address_push_out_their_own_oldest_and_nobody_else() {
        let door = Arc::new(Door::default());
        let owner = door.enter(OWNER.into());
        let strangers: Vec<Visit> = (0..WAITING_PER_ADDRESS + 3).map(|_| door.enter(STRANGER.into())).collect();
        let gone: Vec<bool> = strangers.iter().map(left).collect();
        assert_eq!(gone.iter().filter(|gone| **gone).count(), 3);
        assert!(gone[..3].iter().all(|gone| *gone), "the oldest go");
        assert!(!left(&owner));
    }

    #[test]
    fn strangers_never_push_out_a_connection_that_named_a_paired_device() {
        let door = Arc::new(Door::default());
        let phone = door.enter(STRANGER.into());
        assert!(phone.named("phone", &[7; 32]));
        let strangers: Vec<Visit> = (0..WAITING * 2).map(|_| door.enter(STRANGER.into())).collect();
        assert!(!left(&phone));
        assert_eq!(strangers.iter().filter(|v| !left(v)).count(), WAITING_PER_ADDRESS, "it takes none of their places");
    }

    #[test]
    fn a_copied_hello_names_nobody_and_a_device_has_few_places() {
        let door = Arc::new(Door::default());
        let visits: Vec<Visit> = (0..NAMED_PER_DEVICE + 2).map(|_| door.enter(STRANGER.into())).collect();
        assert!(visits[0].named("phone", &[0; 32]));
        assert!(!visits[1].named("phone", &[0; 32]));
        for (n, visit) in visits.iter().enumerate().skip(1) {
            assert!(visit.named("phone", &[n as u8; 32]));
        }
        let gone: Vec<bool> = visits.iter().map(left).collect();
        assert!(gone[..2].iter().all(|gone| *gone) && gone[2..].iter().all(|gone| !gone), "its own oldest go: {gone:?}");
        let tablet = door.enter(STRANGER.into());
        assert!(tablet.named("tablet", &[99; 32]) && !left(&visits[2]), "each device has its own");
    }

    #[test]
    fn when_the_house_is_full_the_busiest_address_makes_room() {
        let door = Arc::new(Door::default());
        let owner = door.enter(OWNER.into());
        let crowd: Vec<Visit> = (0..3u8).flat_map(|n| (0..WAITING_PER_ADDRESS).map(move |_| n))
            .map(|n| door.enter([198, 51, 100, n].into())).collect();
        assert_eq!(door.inside.lock().waiting.len(), WAITING);
        assert!(!left(&owner) && !left(&door.enter(OWNER.into())));
        // As many addresses as places, one each: the one that has waited longest goes, and that is not a newcomer.
        drop(crowd);
        let crowd: Vec<Visit> = (0..WAITING as u32).map(|n| door.enter(IpAddr::from((0xC6120000 + n).to_be_bytes()))).collect();
        let newcomer = door.enter(OWNER.into());
        drop(owner);
        assert!(!left(&newcomer) && !left(&crowd[WAITING - 1]) && left(&crowd[0]));
        drop(newcomer);
        let owner = door.enter(OWNER.into());
        drop(crowd);
        assert!(!left(&owner));
        assert_eq!(door.inside.lock().waiting.len(), 1, "a connection that ends gives its place back");
    }

    #[test]
    fn the_memory_of_addresses_is_bounded() {
        let door = Arc::new(Door::default());
        let now = Instant::now();
        for n in 0..(ADDRESSES as u32 + 10) {
            door.enter(IpAddr::from(n.to_be_bytes())).failed("wrong token", now + Duration::from_millis(n.into()));
        }
        assert_eq!(door.inside.lock().failures.len(), ADDRESSES);
    }
}
