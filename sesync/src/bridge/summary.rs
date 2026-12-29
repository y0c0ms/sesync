//! The session summary a machine publishes: which sessions it offers, their titles, where they
//! are filed, and how their pane stands, as one short record. It is sealed and signed before it
//! leaves the machine (`sealed::seal_for_devices`), so the service stores bytes it cannot open.
//!
//! The fingerprint is what the pusher compares: the same catalog and pane state give the same
//! fingerprint, so an unchanged machine pushes nothing. The JSON inside the sealed record is
//! internal (the design's §3.7): a viewer reads it through the client library, not as a wire format.

use super::catalog::{Catalog, Conversation};
use super::terminals::{self, Running};
use sesync_protocol::registry::Reach;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// One summary, as the machine built it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// This machine's registry id.
    pub machine: String,
    /// What the machine reports its reach to be.
    pub reach: Reach,
    /// When the machine built it, seconds since the epoch.
    pub at: u64,
    /// Sorted by `id`, so two builds of one state are byte-equal.
    pub sessions: Vec<SessionRow>,
    /// The newest prompts this machine finished from the mailbox, oldest first: how a viewer learns what
    /// became of a queued prompt. Absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acks: Vec<super::mailbox::Outcome>,
}

/// One session in the summary: everything a viewer needs to draw a row and decide to attach.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    /// The conversation's worktree id, the same id the bridge's `worktree.ps` rows carry.
    pub id: String,
    pub title: String,
    pub harness: String,
    /// The first open pane's agent status (`working`, `blocked`, `waiting`, `done`), or `closed`.
    pub state: String,
    /// Whether a pane runs the conversation.
    pub open: bool,
    /// Seconds since the epoch; 0 when unknown.
    pub updated: u64,
}

/// Build the summary from a catalog and the panes the bridge can see.
pub fn build(catalog: &dyn Catalog, panes: &[Running], machine: &str, reach: Reach, now: u64)
    -> Result<Summary, String>
{
    let conversations = catalog.conversations()?;
    Ok(build_from(&conversations, panes, machine, reach, now))
}

/// Build from an already-read conversation list (the pusher reads it once per check).
pub fn build_from(conversations: &[Conversation], panes: &[Running], machine: &str, reach: Reach, now: u64)
    -> Summary
{
    // Placed once per pane, not once per conversation and pane: this runs every second.
    let mut first_pane: HashMap<(&str, &str), &Running> = HashMap::new();
    for pane in panes {
        if let Some(found) = terminals::conversation_of(pane, conversations) {
            first_pane.entry((&found.harness, &found.key)).or_insert(pane);
        }
    }
    let mut sessions: Vec<SessionRow> = conversations.iter().map(|c| {
        let running = first_pane.get(&(c.harness.as_str(), c.key.as_str()));
        let state = running.map_or("closed", |r| r.pane.agent_status.as_str()).to_string();
        SessionRow {
            id: c.worktree_id(),
            title: c.title.clone(),
            harness: c.harness.clone(),
            state,
            open: running.is_some(),
            updated: c.updated.max(0.0) as u64,
        }
    }).collect();
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    Summary { machine: machine.to_string(), reach, at: now, sessions, acks: Vec::new() }
}

/// What the watcher compares: the same state gives the same fingerprint, and a changed title, state,
/// binding or list gives a different one. A hash, so the comparison is one number, not a diff.
pub fn fingerprint(summary: &Summary) -> u64 {
    // The build clock is not part of what changed: the same state built a second later is the same
    // summary, and a machine with nothing new must push nothing.
    let mut state = summary.clone();
    state.at = 0;
    let bytes = serde_json::to_vec(&state).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    u64::from_be_bytes(digest[..8].try_into().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::herdr::Pane;
    use std::collections::BTreeMap;

    struct FakeCatalog(Vec<Conversation>);

    impl Catalog for FakeCatalog {
        fn conversations(&self) -> Result<Vec<Conversation>, String> { Ok(self.0.clone()) }
    }

    fn conv(title: &str) -> Conversation {
        Conversation {
            harness: "omp".into(),
            key: "/w/a.jsonl".into(),
            title: title.into(),
            dir: "/w".into(),
            updated: 100.0,
            idents: vec!["a".into()],
        }
    }

    fn pane(status: &str) -> Running {
        Running {
            pane: Pane {
                pane_id: "w1:p1".into(), terminal_id: "t1".into(), tab_id: "w1:t1".into(),
                focused: false, agent_status: status.into(), agent: Some("omp".into()),
                title: None, label: None, foreground_cwd: None, rows: None,
            },
            argvs: vec![vec!["omp".into(), "--resume".into(), "a".into()]],
            prompt: None, owner: None, fallback: None, reported: None,
        }
    }

    #[test]
    fn summary_build_is_stable_for_one_state() {
        let catalog = FakeCatalog(vec![conv("Main")]);
        let a = build(&catalog, &[pane("working")], "box-1", Reach::OutboundOnly, 10).unwrap();
        let b = build(&catalog, &[pane("working")], "box-1", Reach::OutboundOnly, 10).unwrap();
        assert_eq!(a, b);
        assert_eq!(fingerprint(&a), fingerprint(&b), "the same state is the same fingerprint");
        assert_eq!(a.sessions.len(), 1);
        assert_eq!((a.sessions[0].state.as_str(), a.sessions[0].open), ("working", true));
    }

    /// 1000 sessions and 10 panes took seconds when every pane was placed again for every session, once a second.
    #[test]
    fn a_large_store_is_summed_up_without_comparing_every_session_with_every_other() {
        let conversations: Vec<Conversation> = (0..1000).map(|n| Conversation {
            key: format!("/w/{n}.jsonl"), idents: vec![format!("ident-{n}")], ..conv(&format!("Session {n}"))
        }).collect();
        let panes: Vec<Running> = (0..10).map(|n| Running {
            argvs: vec![vec!["omp".into(), "--resume".into(), format!("ident-{}", n * 100)]], ..pane("working")
        }).collect();
        let started = std::time::Instant::now();
        let built = build_from(&conversations, &panes, "box-1", Reach::OutboundOnly, 10);
        let took = started.elapsed();
        assert_eq!(built.sessions.iter().filter(|s| s.open).count(), 10);
        // Debug build on a busy machine: linear is tens of milliseconds, the old way was over ten seconds.
        assert!(took < std::time::Duration::from_secs(2), "one summary took {took:?}");
    }

    #[test]
    fn summary_fingerprint_changes_when_a_title_or_state_changes() {
        let base = build(&FakeCatalog(vec![conv("Main")]), &[pane("working")], "box-1", Reach::OutboundOnly, 10).unwrap();
        let renamed = build(&FakeCatalog(vec![conv("Renamed")]), &[pane("working")], "box-1", Reach::OutboundOnly, 10).unwrap();
        let blocked = build(&FakeCatalog(vec![conv("Main")]), &[pane("blocked")], "box-1", Reach::OutboundOnly, 10).unwrap();
        let closed = build(&FakeCatalog(vec![conv("Main")]), &[], "box-1", Reach::OutboundOnly, 10).unwrap();
        let ids: Vec<u64> = [&base, &renamed, &blocked, &closed].iter().map(|s| fingerprint(s)).collect();
        assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), ids.len(), "each change moves it");
        assert_eq!(closed.sessions[0].state, "closed");
        assert!(!closed.sessions[0].open);
        // The summary's own clock is not part of what the pusher compares: only a change of state is.
        let later = build(&FakeCatalog(vec![conv("Main")]), &[pane("working")], "box-1", Reach::OutboundOnly, 99).unwrap();
        assert_eq!(fingerprint(&base), fingerprint(&later), "a later build of one state is not a change");
        let _ = BTreeMap::<String, String>::new();
    }
}
