//! The mailbox, on the machine: the check loop that fetches sealed prompts from the service, the applier that
//! opens and types them, and the ledger that makes each prompt happen once.
//!
//! The loop is outbound-only: it asks the service on its own schedule (`checkSeconds`, 60 s by default; 10 s
//! while an agent here is working or waiting; 3 s for a minute after activity or while the service says mail
//! waits) and never holds a connection. Each envelope is opened with this machine's keys, its signer must be
//! a listed team device, and it is typed through the same turn rule as a phone prompt (`rpc::submit_prompt`):
//! a conversation another holder has is refused, and a prompt behind this bridge's own turn in that pane is queued by
//! the harness. The outcome is recorded in the ledger
//! (`mailbox-seen.json`, the last 512 prompt ids), carried in the next summary, and the envelope is acked only
//! after that. The ledger also notes a prompt just before it is typed, so a crash anywhere between that and the ack
//! redelivers the envelope and types nothing: a prompt cut off while it was typed is recorded as `failed`.
//!
//! The seams (`Link`, `TrustSource`, `Activity`) keep the loop testable without a service or a herdr.

use super::catalog::Catalog;
use super::herdr::Herdr;
use super::push::Cancel;
use super::reach::ReachTracker;
use super::rpc;
use super::terminals;
use super::turns::{LockTools, Turns};
use super::v3seal::{self, MachineKeys, Prompt, Target};
use crate::machines::registry::{Registry, TransportError};
use crate::sealed::Trust;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sesync_protocol::mailbox::{CheckReply, CheckRequest, MailItem};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The ledger's file, in the bridge directory.
pub const FILE: &str = "mailbox-seen.json";
/// Prompt ids the ledger remembers: the dedupe window, so a redelivered envelope is recognised.
pub const SEEN_RING: usize = 512;
/// Outcomes the summary carries, newest last.
pub const ACKS_IN_SUMMARY: usize = 32;

/// What became of one prompt, by its id. `outcome` is one of: `sent`, `not_open`, `not_running`, `waiting`,
/// `locked`, `expired`, `refused`, `failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub outcome: String,
    pub at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct LedgerFile {
    #[serde(default)]
    outcomes: VecDeque<Outcome>,
    /// The prompt being typed now. One found here at a start was cut off, and may or may not have reached its pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typing: Option<String>,
    /// When the check loop last reached the service, seconds since the epoch.
    #[serde(default)]
    checked_at: u64,
}

/// The applied prompts, persisted. Shared by the check loop (which records) and the summary (which reads).
pub struct Ledger {
    path: PathBuf,
    inner: Mutex<LedgerFile>,
}

impl Ledger {
    /// The ledger in `dir`, or an empty one when there is no file. A file that does not parse is an error:
    /// an ledger that forgot its ids could replay a prompt.
    pub fn load(dir: &Path) -> Result<Ledger, String> {
        let path = dir.join(FILE);
        let file = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| format!("{} is damaged; move it aside to start again", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => LedgerFile::default(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        Ok(Ledger { path, inner: Mutex::new(file) })
    }

    /// The outcome already recorded for `id`, if this machine has finished that prompt.
    pub fn seen(&self, id: &str) -> Option<Outcome> {
        self.inner.lock().outcomes.iter().find(|o| o.id == id).cloned()
    }

    /// Note that `id` is about to be typed. On an error nothing may be typed: a restart would not know of it.
    /// A prompt cut off earlier that never came back keeps its outcome, `failed`.
    pub fn begin(&self, id: &str, at: u64) -> Result<(), String> {
        let mut file = self.inner.lock();
        if let Some(cut_off) = file.typing.take() {
            file.outcomes.push_back(Outcome { id: cut_off, outcome: "failed".to_string(), at });
        }
        file.typing = Some(id.to_string());
        self.save(&file).inspect_err(|_| file.typing = None)
    }

    /// Whether `id` was being typed when this machine last stopped.
    pub fn was_cut_off(&self, id: &str) -> bool {
        self.inner.lock().typing.as_deref() == Some(id)
    }

    /// Record a finished prompt and persist the ledger before the caller acks the envelope.
    pub fn record(&self, id: &str, outcome: &str, at: u64) -> Result<(), String> {
        let mut file = self.inner.lock();
        file.typing = None;
        file.outcomes.push_back(Outcome { id: id.to_string(), outcome: outcome.to_string(), at });
        while file.outcomes.len() > SEEN_RING {
            file.outcomes.pop_front();
        }
        self.save(&file)
    }

    /// Note that the loop reached the service.
    pub fn note_check(&self, at: u64) {
        let mut file = self.inner.lock();
        file.checked_at = at;
        let _ = self.save(&file);
    }

    /// The newest outcomes, oldest first: what the summary carries.
    pub fn recent(&self) -> Vec<Outcome> {
        let file = self.inner.lock();
        let skip = file.outcomes.len().saturating_sub(ACKS_IN_SUMMARY);
        file.outcomes.iter().skip(skip).cloned().collect()
    }

    /// Every remembered outcome, oldest first, and the last check time: for `sesync bridge mailbox seen`.
    pub fn snapshot(&self) -> (Vec<Outcome>, u64) {
        let file = self.inner.lock();
        (file.outcomes.iter().cloned().collect(), file.checked_at)
    }

    fn save(&self, file: &LedgerFile) -> Result<(), String> {
        let text = serde_json::to_vec(file).map_err(|e| e.to_string())?;
        super::write_owner_only(&self.path, &text)
    }
}

/// The herdr and catalog a prompt is typed through: the same ones the phone's prompts use.
#[derive(Clone)]
pub struct Ports {
    pub catalog: Arc<dyn Catalog>,
    pub herdr: Arc<dyn Herdr>,
    pub turns: Turns,
    pub locks: LockTools,
}

/// Opens and applies one envelope at a time, in the order the loop hands them out.
pub struct Applier {
    pub keys: MachineKeys,
    pub space: String,
    pub machine: String,
    pub ledger: Arc<Ledger>,
    pub ports: Ports,
}

impl Applier {
    /// Handle one envelope: open, check it is ours and fresh and signed by a listed device, apply it once,
    /// and record the outcome. Returns the outcome recorded, or None for an envelope that carried no prompt
    /// id this machine can name (undecryptable, not for this machine): those are acked and forgotten.
    pub fn handle(&self, item: &MailItem, trust: &Trust, now: u64) -> Result<Option<Outcome>, String> {
        let prompt = match v3seal::open(&self.keys, &item.envelope) {
            Ok(prompt) => prompt,
            Err(reason) => {
                eprintln!("bridge: mailbox: refused envelope {}: {reason}", item.seq);
                return Ok(None);
            }
        };
        if let Some(done) = self.ledger.seen(&prompt.id) {
            return Ok(Some(done));
        }
        let outcome = if self.ledger.was_cut_off(&prompt.id) { "failed" } else { self.decide(&prompt, trust, now)? };
        self.ledger.record(&prompt.id, outcome, now)?;
        eprintln!("bridge: mailbox: prompt {} {outcome}", prompt.id);
        Ok(Some(Outcome { id: prompt.id, outcome: outcome.to_string(), at: now }))
    }

    /// The outcome for a prompt that opened: the checks in order, then the turn.
    fn decide(&self, prompt: &Prompt, trust: &Trust, now: u64) -> Result<&'static str, String> {
        let listed = trust.verifier().map(|v| v.is_member(&prompt.signer)).unwrap_or(false);
        if prompt.space != self.space || prompt.machine != self.machine || prompt.kind != "prompt"
            || !listed || prompt.text.trim().is_empty() || !prompt.enter
        {
            return Ok("refused");
        }
        if prompt.expires <= now {
            return Ok("expired");
        }
        self.ledger.begin(&prompt.id, now)?;
        Ok(self.apply(prompt))
    }

    /// Type the prompt into its pane, through the phone's turn rule.
    fn apply(&self, prompt: &Prompt) -> &'static str {
        let Ok(conversations) = self.ports.catalog.conversations() else { return "failed" };
        let Ok(panes) = terminals::running_panes(self.ports.herdr.as_ref(), &conversations) else { return "failed" };
        let found = panes.iter().find(|r| match &prompt.target {
            Target::Conversation(id) => terminals::conversation_of(r, &conversations)
                .is_some_and(|c| c.worktree_id() == *id),
            Target::Terminal(id) => r.pane.terminal_id == *id,
        });
        let Some(running) = found else { return "not_open" };
        match rpc::submit_prompt(self.ports.catalog.as_ref(), &self.ports.herdr, &self.ports.turns,
            &self.ports.locks, &running.pane, &prompt.text)
        {
            Ok(()) => "sent",
            Err((code, _)) => match code {
                "conversation_locked" => "locked",
                "agent_waiting_on_prompt" => "waiting",
                "not_running_agent" => "not_running",
                _ => "failed",
            },
        }
    }
}

/// The service, as the check loop uses it.
pub trait Link: Send + Sync {
    fn check(&self, req: &CheckRequest) -> Result<CheckReply, TransportError>;
    fn ack(&self, seqs: &[u64]) -> Result<(), TransportError>;
}

impl Link for Registry {
    fn check(&self, req: &CheckRequest) -> Result<CheckReply, TransportError> {
        Registry::check(self, req)
    }
    fn ack(&self, seqs: &[u64]) -> Result<(), TransportError> {
        Registry::ack(self, seqs)
    }
}

/// The team's trust root, read again on every check so a removed device is refused at once.
pub trait TrustSource: Send + Sync {
    fn trust(&self) -> Result<Trust, String>;
}

/// Whether an agent here is working or waiting: the busy heuristic's question.
pub trait Activity: Send + Sync {
    fn busy(&self) -> bool;
}

/// The loop's timing, from the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub check: Duration,
    /// The interval while an agent is working or waiting; None when the heuristic is off.
    pub busy: Option<Duration>,
    /// The interval for `fast_window` after activity.
    pub fast: Duration,
    pub fast_window: Duration,
}

/// The next interval, before jitter. The fast window wins over busy, busy over the idle check, and the
/// service's hint may only shorten the result.
pub fn next_interval(timing: &Timing, since_activity: Option<Duration>, busy: bool, hint: Option<Duration>)
    -> Duration
{
    let base = if since_activity.is_some_and(|s| s < timing.fast_window) {
        timing.fast
    } else if busy {
        timing.busy.map_or(timing.check, |b| b.min(timing.check))
    } else {
        timing.check
    };
    hint.map_or(base, |h| base.min(h))
}

/// `d` moved by up to ±10 %, for `unit` in [-1, 1]. Jitter keeps many machines from checking in step.
pub fn jittered(d: Duration, unit: f64) -> Duration {
    d.mul_f64(1.0 + 0.1 * unit.clamp(-1.0, 1.0))
}

/// A uniform value in [-1, 1].
fn jitter_unit() -> f64 {
    let mut bytes = [0u8; 8];
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).is_err() {
        return 0.0;
    }
    (u64::from_be_bytes(bytes) as f64 / u64::MAX as f64) * 2.0 - 1.0
}

/// Loop state that survives between checks.
#[derive(Default)]
pub struct State {
    /// Envelopes finished but not yet acked by their own call: they ride the next check.
    pending_acks: Vec<u64>,
    last_activity: Option<Instant>,
}

/// The check loop.
pub struct Checker {
    pub link: Arc<dyn Link>,
    pub trust: Arc<dyn TrustSource>,
    pub applier: Applier,
    pub activity: Arc<dyn Activity>,
    pub inbound: Arc<ReachTracker>,
    pub timing: Timing,
}

impl Checker {
    /// One round trip: send the heartbeat and pending acks, apply what came, ack each. Returns the service's
    /// interval hint.
    pub fn check_once(&self, state: &mut State, now: u64) -> Result<Option<Duration>, String> {
        let req = CheckRequest {
            space: self.applier.space.clone(),
            machine: self.applier.machine.clone(),
            inbound_at: self.inbound.inbound_at(),
            ack: state.pending_acks.clone(),
        };
        let reply = match self.link.check(&req) {
            Ok(reply) => reply,
            Err(e) => return Err(e.describe()),
        };
        state.pending_acks.clear();
        self.applier.ledger.note_check(now);
        if !reply.expired.is_empty() {
            eprintln!("bridge: mailbox: {} prompt(s) expired before they arrived", reply.expired.len());
        }
        if !reply.mail.is_empty() {
            state.last_activity = Some(Instant::now());
        }
        let trust = self.trust.trust()?;
        for item in &reply.mail {
            self.applier.handle(item, &trust, now)?;
            if let Err(e) = self.link.ack(&[item.seq]) {
                eprintln!("bridge: mailbox: ack of {} not sent yet: {}", item.seq, e.describe());
                state.pending_acks.push(item.seq);
            }
            state.last_activity = Some(Instant::now());
        }
        Ok(reply.next_check_ms.map(Duration::from_millis))
    }

    /// The loop: check, then wait the jittered interval. Returns when cancelled. A failed check keeps its
    /// acks for the next one and is logged once until it succeeds again.
    pub fn run(&self, cancel: Cancel) {
        let mut state = State::default();
        let mut last_error: Option<String> = None;
        while !cancel.cancelled() {
            let hint = match self.check_once(&mut state, now()) {
                Ok(hint) => {
                    last_error = None;
                    hint
                }
                Err(line) => {
                    if last_error.as_deref() != Some(line.as_str()) {
                        eprintln!("bridge: mailbox: check failed: {line}; will retry");
                        last_error = Some(line);
                    }
                    None
                }
            };
            let busy = self.timing.busy.is_some() && self.activity.busy();
            let since = state.last_activity.map(|at| at.elapsed());
            let wait = jittered(next_interval(&self.timing, since, busy, hint), jitter_unit());
            walk_to(&cancel, wait);
        }
    }
}

/// Sleep in small steps so a cancel is seen within 250 ms.
fn walk_to(cancel: &Cancel, total: Duration) {
    let step = Duration::from_millis(250);
    let mut waited = Duration::ZERO;
    while waited < total && !cancel.cancelled() {
        let this = step.min(total - waited);
        std::thread::sleep(this);
        waited += this;
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether any pane here runs an agent that is working or waiting on a prompt.
pub struct PaneActivity {
    pub catalog: Arc<dyn Catalog>,
    pub herdr: Arc<dyn Herdr>,
}

impl Activity for PaneActivity {
    fn busy(&self) -> bool {
        let Ok(conversations) = self.catalog.conversations() else { return false };
        terminals::running_panes(self.herdr.as_ref(), &conversations).is_ok_and(|panes| {
            panes.iter().any(|r| matches!(r.pane.agent_status.as_str(), "working" | "blocked"))
        })
    }
}

/// A trust root already at hand.
impl TrustSource for Trust {
    fn trust(&self) -> Result<Trust, String> { Ok(self.clone()) }
}

/// The team's trust root, from this machine's credential file.
pub struct CredentialTrust {
    pub credential: PathBuf,
}

impl TrustSource for CredentialTrust {
    fn trust(&self) -> Result<Trust, String> {
        let credential = crate::team_join::load(&self.credential)
            .map_err(|e| format!("cannot read {}: {e}", self.credential.display()))?;
        crate::team_join::trust_of(&credential)
            .ok_or_else(|| "this machine's join is waiting for the admin, so it has no trust root".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing() -> Timing {
        Timing {
            check: Duration::from_secs(60),
            busy: Some(Duration::from_secs(10)),
            fast: Duration::from_secs(3),
            fast_window: Duration::from_secs(60),
        }
    }

    #[test]
    fn the_interval_follows_activity_then_busy_then_the_idle_check() {
        let t = timing();
        let idle = next_interval(&t, None, false, None);
        assert_eq!(idle, Duration::from_secs(60), "idle: one minute");
        assert_eq!(next_interval(&t, None, true, None), Duration::from_secs(10), "an agent working: ten seconds");
        assert_eq!(next_interval(&t, Some(Duration::from_secs(5)), false, None), Duration::from_secs(3),
            "fast mode for a minute after activity");
        assert_eq!(next_interval(&t, Some(Duration::from_secs(61)), false, None), Duration::from_secs(60));
        assert_eq!(next_interval(&t, None, false, Some(Duration::from_secs(3))), Duration::from_secs(3),
            "the service may shorten the interval");
        assert_eq!(next_interval(&t, None, false, Some(Duration::from_secs(600))), Duration::from_secs(60),
            "and never lengthen it");
        let off = Timing { busy: None, ..t };
        assert_eq!(next_interval(&off, None, true, None), Duration::from_secs(60), "the busy heuristic can be off");
    }

    #[test]
    fn jitter_stays_within_ten_percent() {
        let base = Duration::from_secs(60);
        assert_eq!(jittered(base, 0.0), base);
        assert_eq!(jittered(base, 1.0), Duration::from_secs(66));
        assert_eq!(jittered(base, -1.0), Duration::from_secs(54));
        assert_eq!(jittered(base, 9.0), Duration::from_secs(66), "the unit is clamped");
    }

    #[test]
    fn the_ledger_remembers_ids_across_a_restart_and_keeps_its_window() {
        let dir = std::env::temp_dir().join(format!("sesync-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ledger = Ledger::load(&dir).unwrap();
        ledger.record("p-1", "sent", 10).unwrap();
        let reloaded = Ledger::load(&dir).unwrap();
        assert_eq!(reloaded.seen("p-1").map(|o| o.outcome), Some("sent".to_string()), "a restart keeps the id");
        for n in 0..SEEN_RING + 5 {
            reloaded.record(&format!("x-{n}"), "sent", 11).unwrap();
        }
        assert!(reloaded.seen("p-1").is_none(), "the window is bounded");
        assert_eq!(reloaded.recent().len(), ACKS_IN_SUMMARY);
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert!(Ledger::load(&dir).is_err(), "a damaged ledger is refused, never forgotten");
    }

    #[test]
    fn a_prompt_cut_off_while_typed_stays_known_and_one_never_begun_can_be_tried_again() {
        let dir = std::env::temp_dir().join(format!("sesync-ledger-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Ledger::load(&dir).unwrap().begin("p-1", 10).unwrap();
        let restarted = Ledger::load(&dir).unwrap();
        assert!(restarted.was_cut_off("p-1") && !restarted.was_cut_off("p-2"));
        assert!(restarted.recent().is_empty(), "it has no outcome until it is handled");
        restarted.begin("p-2", 20).unwrap();
        assert_eq!(restarted.seen("p-1").map(|o| o.outcome).as_deref(), Some("failed"), "a later prompt does not hide it");
        restarted.record("p-2", "sent", 21).unwrap();
        assert!(!restarted.was_cut_off("p-2"));

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "not a directory").unwrap();
        assert!(restarted.begin("p-3", 30).is_err(), "nothing is typed when the ledger cannot be written");
        assert!(!restarted.was_cut_off("p-3"), "so the prompt is tried again, not reported as cut off");
        let _ = std::fs::remove_file(&dir);
    }
}
