//! What the bridge learns about its own reach: the first inbound connection that could not have
//! come from this machine is the proof that a viewer somewhere can dial it.
//!
//! The tracker records a time and nothing else. The registry is the authority on `reach`; this is
//! the fact the machine reports, and a later report never clears it: demoting a machine is an
//! operator action (`sesync bridge reach`, or the admin route). Loopback never counts, so a bridge
//! listening on `127.0.0.1` for local debugging never relabels a machine nothing can dial.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};

/// The first accepted non-loopback inbound connection, if there has been one.
#[derive(Debug, Default)]
pub struct ReachTracker {
    /// Seconds since the epoch; 0 means none yet.
    first_inbound: AtomicU64,
}

impl ReachTracker {
    /// Record an accepted connection from `peer` at `now`. Only the first non-loopback peer counts;
    /// a loopback peer, a second peer and a later time change nothing.
    pub fn note_inbound(&self, peer: IpAddr, now: u64) {
        if peer.is_loopback() || now == 0 {
            return;
        }
        let _ = self.first_inbound.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// When the first non-loopback connection was accepted, or 0. This is the `inbound_at` the
    /// machine reports to the registry.
    pub fn inbound_at(&self) -> u64 {
        self.first_inbound.load(Ordering::Relaxed)
    }

    /// Whether an inbound connection has proved this machine is dialable.
    pub fn seen(&self) -> bool {
        self.inbound_at() != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn reach_records_only_the_first_non_loopback_inbound() {
        let tracker = ReachTracker::default();
        tracker.note_inbound(IpAddr::V4(Ipv4Addr::LOCALHOST), 10);
        assert_eq!(tracker.inbound_at(), 0, "loopback is not proof that anyone can dial this machine");
        tracker.note_inbound(IpAddr::V6(Ipv6Addr::LOCALHOST), 11);
        assert_eq!(tracker.inbound_at(), 0);
        tracker.note_inbound(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 5)), 20);
        assert_eq!(tracker.inbound_at(), 20);
        tracker.note_inbound(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 6)), 30);
        assert_eq!(tracker.inbound_at(), 20, "the first accepted connection is the one kept");
        assert!(tracker.seen());
    }
}
