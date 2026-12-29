//! What the screen shows of a conversation: where it is scrolled to, the search, and the messages
//! held for drawing. No reading and no terminal here: the worker's answers are applied to it, the
//! drawing asks it for the visible lines, and `wanted` says what to ask the worker for next.
//!
//! The scroll position is a message (by its key) and a line within it, or "the end". A message
//! added below never moves a view anchored on a message above it.

use super::render::{self, Layout, RLine};
use super::worker::{Reply, Request};
use super::{Entry, Kind, Msg};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Messages asked for on each side of the screen.
const AHEAD: usize = 120;
/// Messages held before the far ones are dropped.
const HELD_MAX: usize = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Anchor {
    /// The newest lines, following what is added.
    #[default]
    End,
    /// The line at the top of the screen.
    At { key: u64, line: usize },
    /// A search match to bring into view, resolved once its message is held.
    Match { key: u64, nth: u32 },
}

/// The search over the whole conversation.
#[derive(Default)]
pub struct Search {
    pub query: String,
    /// Matches per message, oldest first.
    hits: Vec<(u64, u32)>,
    /// The match shown, counted from the oldest.
    current: Option<usize>,
    pub searching: bool,
}

impl Search {
    pub fn total(&self) -> usize {
        self.hits.iter().map(|h| h.1 as usize).sum()
    }
    /// The match shown, from 1.
    pub fn position(&self) -> Option<usize> {
        self.current.map(|c| c + 1)
    }
    fn nth(&self, mut i: usize) -> Option<(u64, u32)> {
        for &(key, n) in &self.hits {
            if i < n as usize {
                return Some((key, i as u32));
            }
            i -= n as usize;
        }
        None
    }
}

/// What a jump that needs the whole conversation is waiting to do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pending {
    Top,
    Question { older: bool },
    Up(usize),
}

/// One line of the screen.
pub struct Row {
    pub line: RLine,
    /// Part of the message the last jump went to.
    pub focused: bool,
    /// The match the search is on.
    pub current_hit: Option<u32>,
}

/// One conversation on screen.
#[derive(Default)]
pub struct ChatView {
    /// The conversation shown (its key); empty before the first selection.
    pub key: String,
    /// Grows with each selection, so an answer for an earlier one is dropped.
    pub seq: u64,
    entries: Vec<Entry>,
    /// `entries` is the whole conversation, not only its end.
    pub complete: bool,
    held: HashMap<u64, Msg>,
    asked: HashSet<u64>,
    /// Held, but to be read again: a message the conversation may have added to.
    stale: HashSet<u64>,
    index_asked: bool,
    anchor: Anchor,
    /// The message the last question or search jump went to.
    cursor: Option<u64>,
    pending: Option<Pending>,
    /// Messages added since the view left the end.
    pub new_below: usize,
    pub search: Search,
    /// The query the worker is to run.
    query_out: Option<String>,
    /// Why the conversation could not be read.
    pub error: Option<String>,
    /// Until the first answer.
    pub loading: bool,
    /// Said once for the status line: "no earlier question".
    pub note: Option<&'static str>,
    /// The size the last frame drew it at.
    size: Cell<(usize, usize)>,
    layouts: RefCell<HashMap<(u64, bool), Rc<Layout>>>,
    laid_at: Cell<usize>,
}

impl ChatView {
    /// Show this conversation from now on, at its end.
    pub fn open(&mut self, key: &str) {
        let size = self.size.get();
        *self = ChatView { key: key.to_string(), seq: self.seq + 1, loading: true, ..Default::default() };
        self.size.set(size);
    }

    pub fn set_size(&self, width: usize, height: usize) {
        self.size.set((width, height));
    }

    fn height(&self) -> usize {
        self.size.get().1.max(1)
    }

    /// Whether the view follows the newest message.
    pub fn at_end(&self) -> bool {
        self.anchor == Anchor::End
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many of the user's questions there are, and which one is at or above the top of the
    /// screen (from 1). Known once the whole conversation is indexed.
    pub fn question_position(&self) -> Option<(usize, usize)> {
        if !self.complete {
            return None;
        }
        let total = self.entries.iter().filter(|e| e.kind == Kind::Question).count();
        let upto = match self.cursor {
            Some(key) => self.position_of(key),
            None if self.anchor == Anchor::End => self.entries.len().saturating_sub(1),
            None => self.top().0,
        };
        let at = self.entries.iter().take(upto + 1).filter(|e| e.kind == Kind::Question).count();
        (total > 0).then_some((at, total))
    }

    fn position_of(&self, key: u64) -> usize {
        match self.entries.binary_search_by_key(&key, |e| e.key) {
            Ok(i) => i,
            Err(i) => i.min(self.entries.len().saturating_sub(1)),
        }
    }

    fn header_at(&self, pos: usize) -> bool {
        let e = self.entries[pos];
        e.kind == Kind::Question || (e.kind == Kind::Answer && (pos == 0 || self.entries[pos - 1].kind != Kind::Answer))
    }

    /// The lines of the message at `pos`, laid out at the current width.
    fn layout(&self, pos: usize) -> Rc<Layout> {
        let width = self.size.get().0;
        if self.laid_at.replace(width) != width {
            self.layouts.borrow_mut().clear();
        }
        let key = self.entries[pos].key;
        let header = self.header_at(pos);
        if let Some(l) = self.layouts.borrow().get(&(key, header)) {
            return l.clone();
        }
        let Some(msg) = self.held.get(&key) else {
            let line = RLine {
                pieces: vec![render::Piece { text: "…".into(), tag: render::Tag::Dim, hit: None }],
                ..Default::default()
            };
            return Rc::new(Layout { lines: vec![line], hits: Vec::new() });
        };
        let l = Rc::new(if msg.parts.is_empty() {
            Layout::default()
        } else {
            render::layout(msg, header, width, &self.search.query)
        });
        self.layouts.borrow_mut().insert((key, header), l.clone());
        l
    }

    /// The lines of the message at `pos`. The conversation's first line is never a blank one.
    fn lines(&self, pos: usize) -> usize {
        self.layout(pos).lines.len().saturating_sub(self.skip(pos))
    }

    fn skip(&self, pos: usize) -> usize {
        usize::from(pos == 0 && self.layout(0).lines.first().is_some_and(|l| l.pieces.is_empty()))
    }

    /// The top of the screen when the newest line is at its bottom.
    fn end_top(&self) -> (usize, usize) {
        let mut room = self.height();
        for pos in (0..self.entries.len()).rev() {
            let n = self.lines(pos);
            if n >= room {
                return (pos, n - room);
            }
            room -= n;
        }
        (0, 0)
    }

    /// The message and line at the top of the screen.
    fn top(&self) -> (usize, usize) {
        if self.entries.is_empty() {
            return (0, 0);
        }
        let end = self.end_top();
        let wanted = match self.anchor {
            Anchor::End => return end,
            Anchor::At { key, line } => {
                let pos = self.position_of(key);
                (pos, line.min(self.lines(pos).saturating_sub(1)))
            }
            Anchor::Match { key, nth } => {
                let pos = self.position_of(key);
                let layout = self.layout(pos);
                let line = layout.hits.get(nth as usize).copied().unwrap_or(0).saturating_sub(self.skip(pos));
                // A third of the screen above the match.
                self.walk(pos, line, -((self.height() / 3) as isize)).0
            }
        };
        wanted.min(end)
    }

    /// `delta` lines from a position, stopping at either end. Also how many lines up were left.
    fn walk(&self, mut pos: usize, mut line: usize, delta: isize) -> ((usize, usize), usize) {
        if delta < 0 {
            let mut up = delta.unsigned_abs();
            while up > line {
                if pos == 0 {
                    return ((0, 0), up - line);
                }
                up -= line;
                pos -= 1;
                line = self.lines(pos);
            }
            ((pos, line - up), 0)
        } else {
            let mut down = delta as usize;
            loop {
                let n = self.lines(pos);
                if line + down < n || pos + 1 >= self.entries.len() {
                    return ((pos, (line + down).min(n.saturating_sub(1))), 0);
                }
                down -= n - line;
                pos += 1;
                line = 0;
            }
        }
    }

    /// Anchor on this top line, or on the end when the rest fits the screen.
    fn settle(&mut self, (pos, line): (usize, usize)) {
        self.anchor = if (pos, line) >= self.end_top() {
            self.new_below = 0;
            Anchor::End
        } else {
            Anchor::At { key: self.entries[pos].key, line }
        };
    }

    /// Scroll by lines; negative goes to older ones.
    pub fn scroll(&mut self, delta: isize) {
        self.note = None;
        if self.entries.is_empty() {
            return;
        }
        let (pos, line) = self.top();
        let (to, left) = self.walk(pos, line, delta);
        // Already at the end, or at the top: nothing moves and the view keeps following.
        if to == (pos, line) && left == 0 {
            return;
        }
        self.cursor = None;
        self.pending = None;
        // Older messages than the held end are on their way: finish the scroll when they come.
        if left > 0 && !self.complete {
            self.pending = Some(Pending::Up(left));
        }
        self.settle(to);
        if left > 0 && !self.complete && self.anchor == Anchor::End {
            self.anchor = Anchor::At { key: self.entries[0].key, line: 0 };
        }
    }

    pub fn page(&mut self, older: bool) {
        let step = self.height().saturating_sub(2).max(1) as isize;
        self.scroll(if older { -step } else { step });
    }

    /// The first message of the conversation.
    pub fn home(&mut self) {
        self.note = None;
        self.cursor = None;
        if !self.complete {
            self.pending = Some(Pending::Top);
            return;
        }
        self.pending = None;
        if !self.entries.is_empty() {
            self.settle((0, 0));
        }
    }

    /// The newest message, following it from now on.
    pub fn end(&mut self) {
        self.note = None;
        self.cursor = None;
        self.pending = None;
        self.anchor = Anchor::End;
        self.new_below = 0;
    }

    /// The previous (`older`) or next of the user's questions, put at the top of the screen.
    pub fn question(&mut self, older: bool) {
        self.note = None;
        if !self.complete {
            self.pending = Some(Pending::Question { older });
            return;
        }
        self.pending = None;
        if self.entries.is_empty() {
            return;
        }
        let is_question = |i: &usize| self.entries[*i].kind == Kind::Question;
        // Where the user is: the question the last jump went to, else the top of the screen.
        let from = self.cursor.map(|k| self.position_of(k));
        let found = if older {
            let below = match from {
                Some(c) => c,
                None if self.anchor == Anchor::End => self.entries.len(),
                None => {
                    let (pos, line) = self.top();
                    pos + usize::from(line > self.entries_head(pos))
                }
            };
            (0..below).rev().find(is_question)
        } else {
            let after = match from {
                Some(c) => c + 1,
                None if self.anchor == Anchor::End => self.entries.len(),
                None => {
                    let (pos, line) = self.top();
                    pos + usize::from(line >= self.entries_head(pos))
                }
            };
            (after..self.entries.len()).find(is_question)
        };
        match found {
            Some(pos) => {
                let key = self.entries[pos].key;
                // Its blank line stays above the screen.
                let line = self.entries_head(pos);
                let to = (pos, line).min(self.end_top());
                self.settle(to);
                self.cursor = Some(key);
            }
            None if older => self.note = Some("no earlier question"),
            None => {
                self.end();
                self.note = Some("no later question");
            }
        }
    }

    /// The first line of a message that says something (past its blank one).
    fn entries_head(&self, pos: usize) -> usize {
        usize::from(self.skip(pos) == 0 && self.layout(pos).lines.first().is_some_and(|l| l.pieces.is_empty()))
    }

    // ----- search -------------------------------------------------------------------------------

    /// Search the whole conversation for `query`; an empty one clears the marks.
    pub fn find(&mut self, query: &str) {
        self.note = None;
        let query = query.trim().to_string();
        self.layouts.borrow_mut().clear();
        self.search = Search { searching: !query.is_empty(), query: query.clone(), ..Default::default() };
        self.query_out = Some(query);
    }

    pub fn clear_search(&mut self) {
        self.find("");
    }

    /// The next older (`older`) or newer match, around the ends.
    pub fn step(&mut self, older: bool) {
        self.note = None;
        let total = self.search.total();
        if total == 0 {
            if !self.search.query.is_empty() && !self.search.searching {
                self.note = Some("no match");
            }
            return;
        }
        let i = self.search.current.unwrap_or(0);
        let next = if older { (i + total - 1) % total } else { (i + 1) % total };
        if older && i == 0 {
            self.note = Some("from the newest again");
        } else if !older && i + 1 == total {
            self.note = Some("from the oldest again");
        }
        self.show_match(next);
    }

    fn show_match(&mut self, i: usize) {
        let Some((key, nth)) = self.search.nth(i) else { return };
        self.search.current = Some(i);
        self.anchor = Anchor::Match { key, nth };
        self.cursor = Some(key);
        self.pending = None;
    }

    /// The first match to show: the newest at or above the bottom of the screen.
    fn first_match(&mut self) {
        if self.search.hits.is_empty() {
            return;
        }
        let limit = match self.anchor {
            Anchor::End => u64::MAX,
            _ => {
                let (pos, line) = self.top();
                let (bottom, _) = self.walk(pos, line, self.height() as isize);
                self.entries.get(bottom.0).map_or(u64::MAX, |e| e.key)
            }
        };
        let upto: usize = self.search.hits.iter().filter(|h| h.0 <= limit).map(|h| h.1 as usize).sum();
        let i = if upto == 0 { self.search.total() - 1 } else { upto - 1 };
        self.show_match(i);
    }

    // ----- drawing ------------------------------------------------------------------------------

    /// The lines on screen, at the size last set.
    pub fn visible(&self) -> Vec<Row> {
        let height = self.size.get().1;
        let mut out = Vec::new();
        if self.entries.is_empty() {
            return out;
        }
        let (mut pos, mut line) = self.top();
        let current = self.search.current.and_then(|i| self.search.nth(i));
        while out.len() < height && pos < self.entries.len() {
            let key = self.entries[pos].key;
            let layout = self.layout(pos);
            let skip = self.skip(pos);
            for l in layout.lines.iter().skip(skip + line).take(height - out.len()) {
                out.push(Row {
                    line: l.clone(),
                    focused: self.cursor == Some(key),
                    current_hit: current.filter(|c| c.0 == key).map(|c| c.1),
                });
            }
            pos += 1;
            line = 0;
        }
        out
    }

    /// Where the screen is in the conversation, 0.0 at the start to 1.0 at the end, and the share
    /// of it on screen. None until the whole of it is indexed or when it all fits.
    pub fn scrollbar(&self) -> Option<(f64, f64)> {
        if !self.complete || self.entries.is_empty() || self.end_top() == (0, 0) {
            return None;
        }
        let n = self.entries.len() as f64;
        let shown = (n - self.end_top().0 as f64).max(1.0);
        let at = if self.anchor == Anchor::End {
            1.0
        } else {
            (self.top().0 as f64 / self.end_top().0.max(1) as f64).min(1.0)
        };
        Some((at, (shown / n).min(1.0)))
    }

    // ----- the worker ---------------------------------------------------------------------------

    /// What to ask the worker for now; each thing is asked once.
    pub fn wanted(&mut self) -> Vec<Request> {
        let mut out = Vec::new();
        if self.key.is_empty() {
            return out;
        }
        self.resolve_match();
        let seq = self.seq;
        if let Some(query) = self.query_out.take() {
            self.index_asked = true;
            out.push(Request::Search { seq, query });
        }
        if self.entries.is_empty() {
            // Nothing at the end that can be shown: the whole of it may still hold something.
            if !self.loading && !self.complete && !self.index_asked && self.error.is_none() {
                self.index_asked = true;
                out.push(Request::Index { seq });
            }
            return out;
        }
        // The whole conversation is indexed as soon as it is needed: the view left the end, or
        // the held end does not fill the screen.
        if !self.complete && !self.index_asked && (self.anchor != Anchor::End || self.pending.is_some() || self.end_top() == (0, 0)) {
            self.index_asked = true;
            out.push(Request::Index { seq });
        }
        let (top, _) = self.top();
        let from = top.saturating_sub(AHEAD);
        let to = (top + self.height() + AHEAD).min(self.entries.len());
        // A screenful of the held end may be many messages; the nearest are asked first.
        let keys: Vec<u64> = self.entries[from..to]
            .iter()
            .map(|e| e.key)
            .filter(|k| (!self.held.contains_key(k) || self.stale.contains(k)) && !self.asked.contains(k))
            .collect();
        if !keys.is_empty() {
            self.asked.extend(keys.iter().copied());
            out.push(Request::Load { seq, keys });
        }
        if self.held.len() > HELD_MAX {
            let keep: HashSet<u64> =
                self.entries[top.saturating_sub(HELD_MAX / 3)..(top + HELD_MAX / 3).min(self.entries.len())]
                    .iter()
                    .map(|e| e.key)
                    .collect();
            self.held.retain(|k, _| keep.contains(k));
            self.layouts.borrow_mut().retain(|k, _| keep.contains(&k.0));
        }
        out
    }

    /// A search match's place is kept as a line, like any scroll position, once it and the lines
    /// above it are held: what is added below no longer moves it.
    fn resolve_match(&mut self) {
        let Anchor::Match { key, .. } = self.anchor else { return };
        if self.entries.is_empty() {
            return;
        }
        let pos = self.position_of(key);
        let above = pos.saturating_sub(self.height() / 3 + 1);
        if self.entries[above..=pos].iter().all(|e| self.held.contains_key(&e.key)) {
            let to = self.top();
            self.settle(to);
        }
    }

    /// Whether an answer from the worker is still to come.
    pub fn waiting(&self) -> bool {
        if self.error.is_some() {
            return false;
        }
        self.loading || self.search.searching || !self.asked.is_empty() || (self.index_asked && !self.complete)
    }

    fn hold(&mut self, msgs: Vec<Msg>) {
        for m in msgs {
            self.asked.remove(&m.key);
            self.stale.remove(&m.key);
            self.layouts.borrow_mut().retain(|k, _| k.0 != m.key);
            self.held.insert(m.key, m);
        }
    }

    fn count_new(&mut self, old_last: Option<u64>) {
        if self.anchor == Anchor::End {
            self.new_below = 0;
        } else if let Some(last) = old_last {
            self.new_below += self.entries.iter().rev().take_while(|e| e.key > last).count();
        }
    }

    pub fn apply(&mut self, reply: Reply) {
        if reply.seq() != self.seq {
            return;
        }
        match reply {
            Reply::Tail { msgs, .. } => {
                self.loading = false;
                // The conversation can be read again: ask anew for what a failed read left.
                if self.error.take().is_some() {
                    self.index_asked = false;
                }
                if self.complete {
                    return;
                }
                // A scrolled view keeps what it shows until the whole conversation is indexed.
                if let Anchor::At { key, .. } | Anchor::Match { key, .. } = self.anchor {
                    if !msgs.iter().any(|m| m.key == key) {
                        return;
                    }
                }
                let old_last = self.entries.last().map(|e| e.key);
                self.entries = msgs.iter().map(Msg::entry).collect();
                self.held.clear();
                self.asked.clear();
                self.stale.clear();
                self.layouts.borrow_mut().clear();
                self.hold(msgs);
                self.count_new(old_last);
            }
            Reply::Index { entries, rewritten, .. } => {
                self.loading = false;
                if self.error.take().is_some() {
                    self.asked.clear();
                }
                let old_last = self.entries.last().map(|e| e.key);
                if rewritten && self.complete {
                    self.held.clear();
                    self.asked.clear();
                    self.stale.clear();
                    self.layouts.borrow_mut().clear();
                } else if self.complete {
                    // A late tool result changes how the last messages read: read them again,
                    // showing what is held until then.
                    let tail = self.entries.len().saturating_sub(8);
                    self.stale.extend(self.entries[tail..].iter().map(|e| e.key));
                }
                self.entries = entries;
                self.complete = true;
                // Matches in turns that are gone (a rewind, a rewrite) are not matches any more.
                // The number of the match shown is put in range when the new counts come.
                if rewritten {
                    self.search.hits.clear();
                } else {
                    let entries = &self.entries;
                    self.search.hits.retain(|h| entries.binary_search_by_key(&h.0, |e| e.key).is_ok());
                }
                self.count_new(old_last);
                match self.pending.take() {
                    Some(Pending::Top) => self.home(),
                    Some(Pending::Question { older }) => self.question(older),
                    Some(Pending::Up(n)) => self.scroll(-(n as isize)),
                    None => {}
                }
            }
            Reply::Msgs { keys, msgs, .. } => {
                self.error = None;
                let got: HashSet<u64> = msgs.iter().map(|m| m.key).collect();
                self.hold(msgs);
                // A position with nothing to show is held as empty, so it is not asked again.
                for key in keys {
                    if !got.contains(&key) && self.asked.remove(&key) {
                        self.stale.remove(&key);
                        self.held.insert(key, Msg { key, kind: Kind::Note, at: 0.0, parts: Vec::new() });
                    }
                }
            }
            Reply::Hits { query, from_key, hits, .. } => {
                if query != self.search.query {
                    return;
                }
                let first = self.search.searching;
                self.search.searching = false;
                self.search.hits.retain(|h| h.0 < from_key);
                self.search.hits.extend(hits);
                let total = self.search.total();
                self.search.current = self.search.current.filter(|_| total > 0).map(|c| c.min(total - 1));
                if first {
                    self.first_match();
                    if total == 0 {
                        self.note = Some("no match");
                    }
                }
            }
            Reply::Failed { error, .. } => {
                self.loading = false;
                self.search.searching = false;
                self.asked.clear();
                self.error = Some(error);
            }
        }
    }
}
