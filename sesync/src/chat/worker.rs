//! The thread that reads conversations for the screen. It reads the newest messages of the one
//! shown at once, indexes the whole of it when asked, searches it, and reads it again when it
//! changes on disk, so a new message shows without a keystroke.

use super::{render, ChatSource, Entry, Indexed, Msg};
use crate::harness::{self, Kind as HarnessKind, Locations, Tools};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How many of the newest messages are read first.
pub const TAIL: usize = 200;
/// How often the shown conversation is checked for a change.
const RECHECK: Duration = Duration::from_secs(1);
/// How many messages a search reads at a time, between looks at whether the user moved on.
const BATCH: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Request {
    /// Show this conversation from now on; earlier ones are dropped.
    Open { seq: u64, fmt: String, key: String },
    Index { seq: u64 },
    Load { seq: u64, keys: Vec<u64> },
    Search { seq: u64, query: String },
}

#[derive(Debug)]
pub enum Reply {
    Tail { seq: u64, msgs: Vec<Msg> },
    Index { seq: u64, entries: Vec<Entry>, rewritten: bool },
    /// The messages asked for; `keys` are all that were asked.
    Msgs { seq: u64, keys: Vec<u64>, msgs: Vec<Msg> },
    /// Matches per message, for the messages from `from_key` on.
    Hits { seq: u64, query: String, from_key: u64, hits: Vec<(u64, u32)> },
    Failed { seq: u64, error: String },
}

impl Reply {
    pub fn seq(&self) -> u64 {
        match self {
            Reply::Tail { seq, .. }
            | Reply::Index { seq, .. }
            | Reply::Msgs { seq, .. }
            | Reply::Hits { seq, .. }
            | Reply::Failed { seq, .. } => *seq,
        }
    }
}

/// The reading thread. Dropping it stops the thread and waits for it, so its scratch folder is
/// gone before the process exits.
pub struct Worker {
    send: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
    replies: Receiver<Reply>,
    /// The newest selection, so work for an older one stops early.
    latest: Arc<AtomicU64>,
}

impl Worker {
    /// Start the thread. It reads with the same locations and converter the TUI uses.
    pub fn start(locations: Locations, home: PathBuf, sesync_conv: PathBuf) -> Worker {
        let (send, requests) = mpsc::channel::<Request>();
        let (answer, replies) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let newest = latest.clone();
        let thread = std::thread::spawn(move || {
            // With no private folder there is nothing to read converted sessions into.
            let Ok(scratch) = harness::private_scratch("sesync-chat") else { return };
            let ctx = Ctx { locations, home, sesync_conv, scratch: scratch.clone() };
            run(&ctx, &requests, &answer, &newest);
            let _ = std::fs::remove_dir_all(&scratch);
        });
        Worker { send: Some(send), thread: Some(thread), replies, latest }
    }

    /// Returns at once: the reading happens on the thread.
    pub fn send(&self, request: Request) {
        if let Request::Open { seq, .. } = request {
            self.latest.store(seq, Ordering::SeqCst);
        }
        if let Some(send) = &self.send {
            let _ = send.send(request);
        }
    }

    /// The answers that arrived since the last call, oldest first.
    pub fn take(&self) -> Vec<Reply> {
        self.replies.try_iter().collect()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // No conversation is this one: a long index or search stops at its next look.
        self.latest.store(u64::MAX, Ordering::SeqCst);
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Ctx {
    locations: Locations,
    home: PathBuf,
    sesync_conv: PathBuf,
    scratch: PathBuf,
}

/// The conversation being shown.
struct Open {
    seq: u64,
    fmt: String,
    key: String,
    source: Option<Box<dyn ChatSource>>,
    /// The stamp the source was last read at.
    stamp: Option<String>,
    /// The whole of it is indexed.
    entries: Option<Vec<Entry>>,
    query: String,
    /// Why the last read failed, so it is said once.
    failed: Option<String>,
}

impl Ctx {
    fn stamp(&self, fmt: &str, key: &str) -> Option<String> {
        let h = harness::get(fmt)?;
        if h.kind() == HarnessKind::Store {
            h.fingerprint(self.locations.of(fmt), key)
        } else {
            Some(crate::mirror::copy_stamp(fmt, Path::new(key)))
        }
    }

    fn source(&self, fmt: &str, key: &str) -> Result<Box<dyn ChatSource>, String> {
        let h = harness::get(fmt).ok_or_else(|| format!("unknown harness '{fmt}'"))?;
        let tools = Tools { home: &self.home, sesync_conv: &self.sesync_conv };
        h.chat(self.locations.of(fmt), &tools, key, &self.scratch)
    }
}

struct Out<'a> {
    answer: &'a Sender<Reply>,
    latest: &'a AtomicU64,
}

impl Out<'_> {
    fn moved_on(&self, open: &Open) -> bool {
        self.latest.load(Ordering::SeqCst) != open.seq
    }

    fn send(&self, reply: Reply) -> bool {
        self.answer.send(reply).is_ok()
    }

    /// Say a read failed, once for the same reason.
    fn failed(&self, open: &mut Open, error: String) {
        if open.failed.as_deref() != Some(&error) {
            open.failed = Some(error.clone());
            self.send(Reply::Failed { seq: open.seq, error });
        }
    }

    fn tail(&self, open: &mut Open) {
        let Some(source) = open.source.as_mut() else { return };
        match source.tail(TAIL) {
            Ok(msgs) => {
                open.failed = None;
                self.send(Reply::Tail { seq: open.seq, msgs });
            }
            Err(e) => self.failed(open, e),
        }
    }

    /// Index (or bring the index up to date) and send it. False when it could not.
    /// Some(whether the positions before mean nothing any more) when it was indexed.
    fn index(&self, open: &mut Open, remade: bool) -> Option<bool> {
        let source = open.source.as_mut()?;
        let (latest, seq) = (self.latest, open.seq);
        match source.index(&mut || latest.load(Ordering::SeqCst) != seq) {
            Ok(Some(Indexed { entries, rewritten })) => {
                open.failed = None;
                open.entries = Some(entries.clone());
                let rewritten = rewritten || remade;
                self.send(Reply::Index { seq, entries, rewritten });
                Some(rewritten)
            }
            Ok(None) => None,
            Err(e) => {
                self.failed(open, e);
                None
            }
        }
    }

    /// Count the matches in every message from `from` on.
    fn search(&self, open: &mut Open, from: usize) {
        if open.query.is_empty() {
            return;
        }
        let (Some(source), Some(entries)) = (open.source.as_mut(), open.entries.as_ref()) else { return };
        let from_key = entries.get(from).map_or(u64::MAX, |e| e.key);
        let mut hits = Vec::new();
        let mut failed = None;
        for batch in entries[from.min(entries.len())..].chunks(BATCH) {
            if self.latest.load(Ordering::SeqCst) != open.seq {
                return;
            }
            let keys: Vec<u64> = batch.iter().map(|e| e.key).collect();
            match source.load(&keys) {
                Ok(mut msgs) => {
                    msgs.sort_by_key(|m| m.key);
                    for m in &msgs {
                        let n = render::count(m, &open.query);
                        if n > 0 {
                            hits.push((m.key, n));
                        }
                    }
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        match failed {
            Some(e) => self.failed(open, e),
            None => {
                self.send(Reply::Hits { seq: open.seq, query: open.query.clone(), from_key, hits });
            }
        }
    }

    /// The conversation changed on disk: read what is new.
    fn changed(&self, ctx: &Ctx, open: &mut Open) {
        // A converted copy is made again from the changed session.
        let remake = open.source.as_ref().is_none_or(|s| !s.live());
        if remake {
            match ctx.source(&open.fmt, &open.key) {
                Ok(s) => open.source = Some(s),
                Err(e) => return self.failed(open, e),
            }
        }
        let Some(old) = open.entries.take() else { return self.tail(open) };
        let Some(rewritten) = self.index(open, remake) else {
            open.entries = Some(old);
            return;
        };
        // Search again from where the conversation changed: where the two part (a rewind), or
        // the last few messages, which late tool results can still change.
        let new = open.entries.as_deref().unwrap_or_default();
        let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let from = if rewritten { 0 } else { same.min(old.len().saturating_sub(8)) };
        self.search(open, from);
    }
}

fn run(ctx: &Ctx, requests: &Receiver<Request>, answer: &Sender<Reply>, latest: &AtomicU64) {
    let out = Out { answer, latest };
    let mut open: Option<Open> = None;
    let mut checked = Instant::now();
    loop {
        let mut queue = Vec::new();
        match requests.recv_timeout(RECHECK) {
            Ok(r) => queue.push(r),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        queue.extend(requests.try_iter());
        // Several selections in a row (the cursor held down): only the last one is read.
        if let Some(last) = queue.iter().rposition(|r| matches!(r, Request::Open { .. })) {
            queue.drain(..last);
        }
        for request in queue {
            match request {
                Request::Open { seq, fmt, key } => {
                    let stamp = ctx.stamp(&fmt, &key);
                    let mut o = Open { seq, fmt, key, source: None, stamp, entries: None, query: String::new(), failed: None };
                    match ctx.source(&o.fmt, &o.key) {
                        Ok(s) => {
                            o.source = Some(s);
                            out.tail(&mut o);
                        }
                        Err(e) => out.failed(&mut o, e),
                    }
                    open = Some(o);
                }
                Request::Index { seq } => {
                    if let Some(o) = open.as_mut().filter(|o| o.seq == seq) {
                        out.index(o, false);
                    }
                }
                Request::Load { seq, keys } => {
                    if let Some(o) = open.as_mut().filter(|o| o.seq == seq) {
                        if let Some(source) = o.source.as_mut() {
                            match source.load(&keys) {
                                Ok(msgs) => {
                                    o.failed = None;
                                    out.send(Reply::Msgs { seq, keys, msgs });
                                }
                                Err(e) => out.failed(o, e),
                            }
                        }
                    }
                }
                Request::Search { seq, query } => {
                    if let Some(o) = open.as_mut().filter(|o| o.seq == seq) {
                        o.query = query;
                        if o.entries.is_some() || out.index(o, false).is_some() {
                            out.search(o, 0);
                        }
                    }
                }
            }
        }
        // Scrolling sends many requests: the session is looked at by the clock, not with each.
        if checked.elapsed() < RECHECK {
            continue;
        }
        checked = Instant::now();
        let Some(o) = open.as_mut().filter(|o| !out.moved_on(o)) else { continue };
        let stamp = ctx.stamp(&o.fmt, &o.key);
        if stamp != o.stamp {
            o.stamp = stamp;
            out.changed(ctx, o);
        }
    }
}
