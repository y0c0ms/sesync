//! The summary pusher: build, seal, post, and do nothing when nothing changed.
//!
//! Three seams keep it testable without a network or a real store: [`SummarySource`] builds the
//! summary, [`SummarySealer`] turns it into the sealed record the service stores, and
//! [`SummarySink`] posts it. The real source reads the catalog and herdr, the real sealer uses the
//! team's trust root and this device's key, and the real sink is the registry client.
//!
//! One push per change at most, and at most one per `push_spacing`, so a busy machine cannot flood
//! the service. A failed push leaves the summary dirty: the next pass retries with the same version.

use super::summary::{self, Summary};
use crate::machines::registry::{Registry, TransportError};
use crate::sealed::{self, Trust};
use crate::device_keys::DeviceFile;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where a summary comes from.
pub trait SummarySource: Send + Sync {
    fn build(&self) -> Result<Summary, String>;
}

/// How a summary becomes the sealed record a service stores.
pub trait SummarySealer: Send + Sync {
    fn seal(&self, version: u64, summary: &Summary) -> Result<Vec<u8>, String>;
}

/// Where a sealed summary goes.
pub trait SummarySink: Send + Sync {
    fn put_summary(&self, version: u64, sealed: &[u8]) -> Result<(), TransportError>;
}

impl SummarySink for Registry {
    fn put_summary(&self, version: u64, sealed: &[u8]) -> Result<(), TransportError> {
        Registry::put_summary(self, version, sealed)
    }
}

/// The real source: the catalog the bridge serves, and herdr's panes for their state.
pub struct MachineSource {
    pub catalog: Arc<dyn super::catalog::Catalog>,
    pub herdr: Arc<dyn super::herdr::Herdr>,
    pub machine: String,
    pub reach: sesync_protocol::registry::Reach,
    /// The prompts the mailbox finished, carried in the summary so a viewer sees what became of them.
    pub ledger: Arc<super::mailbox::Ledger>,
}

impl SummarySource for MachineSource {
    fn build(&self) -> Result<Summary, String> {
        let conversations = self.catalog.conversations()?;
        let panes = super::terminals::running_panes(self.herdr.as_ref(), &conversations)?;
        let mut built = summary::build_from(&conversations, &panes, &self.machine, self.reach, now());
        built.acks = self.ledger.recent();
        Ok(built)
    }
}

/// The real sealer: an `SR3` record for `machine:<id>` at `version`, sealed to the team's listed
/// devices and signed by this device. The service enforces only that `version` moves forward.
pub struct TeamSealer {
    pub device: Arc<DeviceFile>,
    pub trust: Trust,
    pub space: String,
    pub machine: String,
}

impl SummarySealer for TeamSealer {
    fn seal(&self, version: u64, summary: &Summary) -> Result<Vec<u8>, String> {
        let plain = serde_json::to_vec(summary).map_err(|e| e.to_string())?;
        sealed::seal_summary_for_devices(&self.device, &self.trust, &self.space, &format!("machine:{}", self.machine),
            version, &plain)
            .map_err(|e| format!("cannot seal the summary: {e:?}"))
    }
}

/// A cancellation flag for a long-running task, shared with whoever stops it. No new dependency:
/// one atomic, checked between waits.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) { self.0.store(true, Ordering::Relaxed); }
    pub fn cancelled(&self) -> bool { self.0.load(Ordering::Relaxed) }
}

/// That the pusher pushed, for the caller's log line.
#[derive(Debug, PartialEq, Eq)]
pub enum Pushed {
    /// Nothing changed since the last successful push.
    Unchanged,
    /// The push spacing has not elapsed; the summary stays dirty.
    TooSoon,
    /// Stored at this version.
    Stored(u64),
}

/// The pusher. Cheap to share; its state is behind one mutex plus a dirty flag.
pub struct Pusher {
    source: Arc<dyn SummarySource>,
    sealer: Arc<dyn SummarySealer>,
    sink: Arc<dyn SummarySink>,
    spacing: Duration,
    check_every: Duration,
    dirty: AtomicBool,
    state: Mutex<PushedState>,
}

#[derive(Default)]
struct PushedState {
    /// The last version the service accepted.
    version: u64,
    /// The fingerprint of the last summary the service accepted.
    fingerprint: Option<u64>,
    /// When the last successful push happened.
    at: Option<Instant>,
}

impl Pusher {
    pub fn new(source: Arc<dyn SummarySource>, sealer: Arc<dyn SummarySealer>, sink: Arc<dyn SummarySink>) -> Pusher {
        Pusher {
            source, sealer, sink,
            spacing: Duration::from_secs(1),
            check_every: Duration::from_secs(1),
            dirty: AtomicBool::new(false),
            state: Mutex::new(PushedState::default()),
        }
    }

    /// The shortest gap between two pushes (settings `machine.pushSeconds`).
    pub fn with_spacing(mut self, spacing: Duration) -> Pusher { self.spacing = spacing; self }

    /// How often a run re-reads the state (`machine.catalogRefreshMs`).
    pub fn with_check_every(mut self, every: Duration) -> Pusher { self.check_every = every; self }

    /// Continue from what the service already holds: the version to write next is one above it, and
    /// an unchanged state pushes nothing on a restart. Without this a machine that restarts would
    /// try version 1 over its stored version and be refused `409 stale_summary`.
    pub fn resume_from(self, version: u64, fingerprint: Option<u64>) -> Pusher {
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.version = version;
            state.fingerprint = fingerprint;
        }
        self
    }

    /// Mark the summary dirty when its state moved since the last successful push. Building here
    /// (not on the network thread) keeps the "is there anything new" question in one place.
    pub fn note_change(&self) -> Result<bool, String> {
        let summary = self.source.build()?;
        let current = summary::fingerprint(&summary);
        let changed = self.state.lock().unwrap_or_else(|p| p.into_inner()).fingerprint != Some(current);
        if changed {
            self.dirty.store(true, Ordering::Relaxed);
        }
        Ok(changed)
    }

    /// Push if the summary is dirty and the spacing allows it. A failed push keeps it dirty, so the
    /// next pass retries the same state at the next version.
    pub fn push_if_dirty(&self) -> Result<Pushed, TransportError> {
        if !self.dirty.load(Ordering::Relaxed) {
            return Ok(Pushed::Unchanged);
        }
        {
            let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.at.is_some_and(|at| at.elapsed() < self.spacing) {
                return Ok(Pushed::TooSoon);
            }
        }
        let summary = self.source.build().map_err(TransportError::Config)?;
        let current = summary::fingerprint(&summary);
        let version = { self.state.lock().unwrap_or_else(|p| p.into_inner()).version + 1 };
        let sealed = self.sealer.seal(version, &summary).map_err(TransportError::Config)?;
        self.sink.put_summary(version, &sealed)?;
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.version = version;
        state.fingerprint = Some(current);
        state.at = Some(Instant::now());
        self.dirty.store(false, Ordering::Relaxed);
        Ok(Pushed::Stored(version))
    }

    /// The retry loop: re-read the state every `check_every`, and push when it moved. Returns when
    /// cancelled. A failed push is retried at the next pass; a storage refusal is logged once.
    pub fn run(&self, cancel: Cancel) {
        let mut last_error: Option<String> = None;
        while !cancel.cancelled() {
            if let Err(e) = self.note_change() {
                if last_error.as_deref() != Some(e.as_str()) {
                    eprintln!("bridge: summary: cannot read the sessions: {e}");
                    last_error = Some(e);
                }
            } else {
                match self.push_if_dirty() {
                    Ok(Pushed::Stored(version)) => {
                        last_error = None;
                        eprintln!("bridge: summary: pushed version {version}");
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let line = e.describe();
                        if last_error.as_deref() != Some(line.as_str()) {
                            eprintln!("bridge: summary: {line}; will retry");
                            last_error = Some(line);
                        }
                    }
                }
            }
            walk_to(&cancel, self.check_every.min(self.spacing));
        }
    }
}

/// Sleep in small steps so a cancel is seen within 250 ms, without a runtime.
fn walk_to(cancel: &Cancel, total: Duration) {
    let step = Duration::from_millis(250);
    let mut waited = Duration::ZERO;
    while waited < total {
        if cancel.cancelled() {
            return;
        }
        let left = total - waited;
        let this = step.min(left);
        std::thread::sleep(this);
        waited += this;
    }
}

/// What the service already holds for `machine`, as the pusher should continue: its version and,
/// when this machine can open its own last record, the fingerprint of that state. A restart uses
/// this so it neither writes version 1 over a stored version nor re-pushes an unchanged list.
pub fn held_state(registry: &Registry, device: &DeviceFile, space: &str, machine: &str)
    -> (u64, Option<u64>)
{
    match registry.summary(machine) {
        Ok(Some((version, sealed))) => {
            let binding = sesync_team::signed_records::Binding {
                space: space.to_string(),
                conversation: format!("machine:{machine}"),
                min_sequence: 0,
            };
            let fingerprint = crate::sealed::open_own_summary_for_device(device, &binding, &sealed).ok()
                .and_then(|plain| parse(&plain).ok())
                .map(|summary| summary::fingerprint(&summary));
            (version, fingerprint)
        }
        _ => (0, None),
    }
}

/// Seconds since the epoch.
fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The summary as the JSON a viewer parses after opening the sealed record. Kept here so a client
/// library has one reader.
pub fn parse(plain: &[u8]) -> Result<Summary, String> {
    serde_json::from_slice(plain).map_err(|e| format!("the summary is not readable: {e}"))
}

/// A summary's session count, for a log line that never carries a title.
pub fn session_count(value: &Value) -> u64 {
    value.get("sessions").and_then(Value::as_array).map_or(0, |s| s.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sesync_protocol::registry::Reach;
    use std::sync::atomic::AtomicU64;

    struct FixedSource(Mutex<Summary>);

    impl SummarySource for FixedSource {
        fn build(&self) -> Result<Summary, String> { Ok(self.0.lock().unwrap().clone()) }
    }

    struct FakeSealer;

    impl SummarySealer for FakeSealer {
        fn seal(&self, _version: u64, _summary: &Summary) -> Result<Vec<u8>, String> { Ok(b"sealed".to_vec()) }
    }

    #[derive(Default)]
    struct RecordingSink {
        calls: AtomicU64,
        fail_first: AtomicU64,
        last_version: AtomicU64,
    }

    impl SummarySink for RecordingSink {
        fn put_summary(&self, version: u64, _sealed: &[u8]) -> Result<(), TransportError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail_first.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err(TransportError::Unreachable);
            }
            self.last_version.store(version, Ordering::Relaxed);
            Ok(())
        }
    }

    fn summary(title: &str) -> Summary {
        Summary {
            machine: "box-1".into(), reach: Reach::OutboundOnly, at: 10,
            sessions: vec![summary::SessionRow {
                id: "conv-a".into(), title: title.into(), harness: "omp".into(),
                state: "closed".into(), open: false, updated: 1,
            }],
            acks: Vec::new(),
        }
    }

    fn pusher(source: Summary, sink: Arc<RecordingSink>) -> (Pusher, Arc<FixedSource>) {
        let source = Arc::new(FixedSource(Mutex::new(source)));
        let p = Pusher::new(source.clone(), Arc::new(FakeSealer), sink);
        (p, source)
    }

    #[test]
    fn pusher_debounces_to_one_push_per_second() {
        let sink = Arc::new(RecordingSink::default());
        sink.fail_first.store(1, Ordering::Relaxed); // the first call succeeds
        let (p, source) = pusher(summary("one"), sink.clone());
        let p = p.with_spacing(Duration::from_secs(1));
        p.note_change().unwrap();
        assert_eq!(p.push_if_dirty().unwrap(), Pushed::Stored(1));
        // Two more changes inside the second: no second POST.
        *source.0.lock().unwrap() = summary("two");
        assert!(p.note_change().unwrap());
        assert_eq!(p.push_if_dirty().unwrap(), Pushed::TooSoon);
        *source.0.lock().unwrap() = summary("three");
        p.note_change().unwrap();
        assert_eq!(p.push_if_dirty().unwrap(), Pushed::TooSoon);
        assert_eq!(sink.calls.load(Ordering::Relaxed), 1, "one POST for three notes in a second");
    }

    #[test]
    fn pusher_keeps_dirty_after_a_failed_push_and_succeeds_on_retry() {
        let sink = Arc::new(RecordingSink::default());
        sink.fail_first.store(0, Ordering::Relaxed); // the first call fails
        let (p, _source) = pusher(summary("one"), sink.clone());
        p.note_change().unwrap();
        assert_eq!(p.push_if_dirty(), Err(TransportError::Unreachable));
        assert!(p.dirty.load(Ordering::Relaxed), "a failed push stays dirty");
        // Spacing is measured from the last success, so a retry happens at once.
        assert_eq!(p.push_if_dirty().unwrap(), Pushed::Stored(1));
        assert!(!p.dirty.load(Ordering::Relaxed));
        assert_eq!(p.push_if_dirty().unwrap(), Pushed::Unchanged);
        assert_eq!(sink.calls.load(Ordering::Relaxed), 2);
        assert_eq!(sink.last_version.load(Ordering::Relaxed), 1, "a retry does not skip a version");
    }
}
