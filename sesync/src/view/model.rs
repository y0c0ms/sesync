//! What the viewer knows and what a key or a click does to it. Nothing here reads a terminal or a network: input and the
//! bridges' answers go in, `Act`s for the loop (`mod.rs`) come out.

use super::dialog::{Dialog, Done};
use super::input::{self, Key, ViewerKey};
use super::pane::Pane;
use crate::machines::mouse::{self, View};
use crate::session_cols::display_safe;
use ratatui::layout::Rect;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// Below this width the list and the session do not fit side by side: they take turns.
pub const NARROW: u16 = 100;
/// A lost link this short is not shown: a bridge that restarts is back in about a second.
const BLINK_MS: f64 = 2_500.0;
/// A machine that did not answer for this long is called offline, no longer "connecting".
const OFFLINE_MS: f64 = 45_000.0;
/// How long a note stays.
const NOTE_MS: f64 = 4_000.0;
/// How long after a selection its last screen may come.
const LATE_MS: f64 = 400.0;
/// The rows one notch of the wheel scrolls.
const NOTCH: isize = 3;
/// Wheel reports closer together than this are one movement: a touchpad, or a terminal that sends a notch in several
/// (Ghostty sends three). The first scrolls a notch, each other one a row.
const ONE_TURN: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum State {
    Needs,
    Working,
    Done,
    Idle,
    /// Its machine does not answer.
    Offline,
    /// A conversation with no program running it: listed only when searched for.
    Closed,
}

/// Which session: the machine, the bridge's worktree id, and the pane's terminal id ("" when none runs it).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id {
    pub machine: String,
    pub worktree: String,
    pub pane: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: Id,
    pub title: String,
    pub harness: String,
    pub project: String,
    /// As its bridge says it; `App::state` is what is shown.
    pub state: State,
    /// Since when, in milliseconds since the epoch. 0 when not known.
    pub since: f64,
    /// Whether it is a conversation, which outlives its pane; a shell is not.
    pub conversation: bool,
}

/// The sessions in a `worktree.ps` answer: one for each open pane, and one for each conversation without a pane.
pub fn sessions_of(machine: &str, answer: &Value) -> Vec<Session> {
    let mut out = Vec::new();
    for row in answer["worktrees"].as_array().into_iter().flatten() {
        let text = |v: &Value| display_safe(v.as_str().unwrap_or(""));
        let raw = |v: &Value| v.as_str().unwrap_or("").to_string();
        let conversation = row["sessionId"].is_string();
        let active = row["lastActivityAt"].as_f64().unwrap_or(0.0);
        let session = |pane: String, title: String, harness: String, state, since| Session {
            id: Id { machine: machine.to_string(), worktree: raw(&row["worktreeId"]), pane },
            title: if title.is_empty() { text(&row["repo"]) } else { title },
            harness: if harness == "terminal" { "shell".into() } else { harness },
            project: text(&row["repo"]),
            state,
            since,
            conversation,
        };
        let panes: Vec<&Value> = row["agents"].as_array().into_iter().flatten().filter(|a| a["paneKey"].as_str().is_some_and(|p| !p.is_empty())).collect();
        if panes.is_empty() && conversation {
            out.push(session(String::new(), text(&row["displayName"]), raw(&row["conversationAgent"]), State::Closed, active));
        }
        for pane in panes {
            let state = match pane["state"].as_str() {
                Some("blocked") => State::Needs,
                Some("working") => State::Working,
                Some("done") => State::Done,
                _ => State::Idle,
            };
            let agent = raw(&pane["agentType"]);
            let title = if conversation { text(&row["displayName"]) } else { plain_title(&text(&pane["displayName"]), &agent) };
            // A turn that ended, ended when the conversation was last written. A bridge that does not say since when a
            // pane is in its state leaves that time for every state.
            let ended = matches!(state, State::Done | State::Idle) && conversation;
            let since = pane["stateSince"].as_f64().filter(|_| !ended).unwrap_or(if conversation { active } else { 0.0 });
            out.push(session(raw(&pane["paneKey"]), title, agent, state, since));
        }
    }
    out
}

/// The title of a pane that runs no conversation. The label sesync gives a tab names the program first (`omp: shop`), and a
/// shell's title the user and the computer (`ana@pc:~/shop`): the list says both elsewhere, so what differs is kept.
fn plain_title(title: &str, agent: &str) -> String {
    let title = [agent, "terminal"].iter().find_map(|p| title.strip_prefix(p)?.strip_prefix(": ")).unwrap_or(title);
    let folder = title.split_once(':').filter(|(who, folder)| {
        agent == "terminal" && who.contains('@') && !who.contains(' ') && folder.trim_start().starts_with(['~', '/'])
    });
    folder.map_or(title, |(_, folder)| folder.trim_start()).to_string()
}

/// How a machine is reached now.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Live,
    /// Not connected since `since` (the start of the viewer, or the loss of the link).
    Lost { since: f64, before: bool },
    /// It does not take this machine's pairing any more.
    Refused,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub name: String,
    pub link: Link,
    /// Its sessions have been listed once.
    pub listed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: Id,
    pub title: String,
    /// Lists in a row that did not have it: the second says it was closed (the first may be a bridge still starting).
    missing: u8,
}

/// The list: beside the session, folded to its rail, or away.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Side {
    #[default]
    Open,
    Folded,
    Hidden,
}

/// Who gets the keys.
#[derive(Clone, Debug, PartialEq)]
pub enum Focus {
    Session,
    List,
    Dialog(Box<Dialog>),
}

/// What a click hits; written by the last draw.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Session(Id),
    Tab(usize),
    CloseTab(usize),
    List,
    Fold,
    New,
    Bottom,
    /// A line of the open dialog.
    Choice(usize),
    /// The dialog itself: a click there is not one beside it.
    Dialog,
    /// The list or its rail, between their lines.
    Panel,
}

/// What a request to a bridge was for.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Folders,
    Programs,
    Opened { machine: String },
    Renamed { id: Id, title: String },
    Closed(Id),
}

/// What the loop is to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Type into a session's pane; with `copy`, the program copies its selection when it reads this.
    Send { id: Id, text: String, copy: bool },
    /// Paste this machine's clipboard into a session.
    Paste(Id),
    Call { machine: String, tag: Tag, method: &'static str, params: Value },
    /// Put a text on this machine's clipboard.
    Copy(String),
    /// Try the machines that do not answer now.
    Retry,
    Quit,
}

/// A drag in a program that uses the mouse, and what that program highlighted under it: on a computer without a desktop the
/// bridge cannot see what the program copies, so this is what is copied then.
struct Marked {
    id: Id,
    before: Vec<String>,
    /// The first and last row the pointer was on.
    rows: (usize, usize),
    text: Option<String>,
    /// The program copied nothing that the bridge saw: the text is taken when the last screen has had time to come.
    due: Option<f64>,
}

pub struct App {
    /// Milliseconds since the epoch, set by the loop.
    pub now: f64,
    pub key: ViewerKey,
    pub theme: String,
    /// The name of the computer the viewer runs on, when its own sessions are in the list: they need no "on …".
    pub here: Option<String>,
    /// The pane the viewer itself runs in, when that is one of herdr's: it is not in the list, or it would show itself.
    pub own_pane: Option<String>,
    pub machines: Vec<Machine>,
    pub sessions: Vec<Session>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub side: Side,
    pub focus: Focus,
    pub query: String,
    /// The session the list's highlight is on, while the list has the keys.
    pub cursor: Option<Id>,
    /// The user moved the highlight, so it stays on its session. Until then it is on the first one.
    steered: bool,
    /// Rows the list is scrolled down with the wheel.
    pub list_top: usize,
    /// Where the pointer rests.
    pub pointer: Option<(u16, u16)>,
    pub panes: HashMap<Id, Pane>,
    pub note: Option<(String, f64)>,
    pub hits: Vec<(Rect, Hit)>,
    /// Where the session was drawn last.
    pub body: Rect,
    pub width: u16,
    letters: BTreeMap<Id, (String, String)>,
    /// Finished sessions that were looked at here: they are idle now, whatever their desktop still marks.
    seen: BTreeSet<Id>,
    gesture: mouse::Input,
    /// The button is down on the session: what follows belongs to it, wherever the pointer goes.
    held: bool,
    /// When the last wheel report came.
    wheeled: Option<Instant>,
    marked: Option<Marked>,
}

impl App {
    pub fn new(key: ViewerKey, theme: String, machines: Vec<String>, now: f64) -> App {
        App {
            now,
            key,
            theme,
            here: None,
            own_pane: None,
            machines: machines.into_iter().map(|name| Machine { name, link: Link::Lost { since: now, before: false }, listed: false }).collect(),
            sessions: Vec::new(),
            tabs: Vec::new(),
            active: 0,
            side: Side::Open,
            focus: Focus::List,
            query: String::new(),
            cursor: None,
            steered: false,
            list_top: 0,
            pointer: None,
            panes: HashMap::new(),
            note: None,
            hits: Vec::new(),
            body: Rect::default(),
            width: 0,
            letters: BTreeMap::new(),
            seen: BTreeSet::new(),
            gesture: mouse::Input::default(),
            held: false,
            wheeled: None,
            marked: None,
        }
    }

    /// The tabs of the last run. Those whose session is gone go when their machine has listed its sessions.
    pub fn restore(&mut self, side: Side, tabs: Vec<(Id, String)>, active: usize) {
        self.side = side;
        self.tabs = tabs.into_iter().map(|(id, title)| Tab { id, title, missing: 1 }).collect();
        self.active = active.min(self.tabs.len().saturating_sub(1));
        if !self.tabs.is_empty() {
            self.focus = Focus::Session;
        }
    }

    // ------------------------------------------------------------ what is known

    pub fn machine(&self, name: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.name == name)
    }

    pub fn live(&self, machine: &str) -> bool {
        self.machine(machine).is_some_and(|m| m.link == Link::Live)
    }

    /// The machine does not answer, and long enough to say so.
    pub fn away(&self, machine: &str) -> bool {
        self.machine(machine).is_some_and(|m| match m.link {
            Link::Live => false,
            Link::Lost { since, before } => !before || self.now - since > BLINK_MS,
            Link::Refused => true,
        })
    }

    /// The machine did not answer for so long that it is taken for switched off.
    pub fn offline(&self, m: &Machine) -> bool {
        matches!(m.link, Link::Lost { since, .. } if self.now - since > OFFLINE_MS)
    }

    pub fn state(&self, s: &Session) -> State {
        if self.away(&s.id.machine) {
            State::Offline
        } else if s.state == State::Done && self.seen.contains(&s.id) {
            State::Idle
        } else {
            s.state
        }
    }

    pub fn session(&self, id: &Id) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == *id)
    }

    /// The open tab's session that shows `pane` of `machine`.
    pub fn tab_of(&self, machine: &str, pane: &str) -> Option<Id> {
        self.tabs.iter().find(|t| t.id.machine == machine && t.id.pane == pane).map(|t| t.id.clone())
    }

    /// A selection under way rests on the first or last row, so the text scrolls under it.
    pub fn selecting_at_edge(&self) -> bool {
        self.held && self.tab().and_then(|t| self.panes.get(&t.id)).is_some_and(|p| !p.mouse && self.gesture.edge_at(view_of(p, self.body), self.body.height).is_some())
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    /// The state a tab shows. A session not listed yet is not known.
    pub fn tab_state(&self, tab: &Tab) -> State {
        self.session(&tab.id).map_or(State::Offline, |s| self.state(s))
    }

    /// How many sessions wait for the user.
    pub fn needs(&self) -> usize {
        self.sessions.iter().filter(|s| self.state(s) == State::Needs).count()
    }

    /// The sessions that have a pane.
    pub fn running(&self) -> usize {
        self.sessions.iter().filter(|s| s.state != State::Closed).count()
    }

    /// The list's order: who needs the user first, then the working ones, the finished, the idle; the newest first in
    /// each. A conversation that does not run is there only when the search finds it.
    pub fn order(&self) -> Vec<&Session> {
        let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let mut out: Vec<&Session> = self
            .sessions
            .iter()
            .filter(|s| {
                let text = format!("{} {} {} {}", s.title, s.harness, s.project, s.id.machine).to_lowercase();
                (s.state != State::Closed || !words.is_empty()) && words.iter().all(|w| text.contains(w))
            })
            .collect();
        out.sort_by(|a, b| {
            let state = self.order_state(a).cmp(&self.order_state(b));
            state.then(b.since.total_cmp(&a.since)).then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// A conversation that does not run stays last when its machine is away.
    fn order_state(&self, s: &Session) -> State {
        if s.state == State::Closed {
            State::Closed
        } else {
            self.state(s)
        }
    }

    /// The two letters of a session on the rail.
    pub fn letters(&self, id: &Id) -> &str {
        self.letters.get(id).map_or("", |(_, letters)| letters)
    }

    /// The list is folded, and there is room for its rail.
    pub fn rail(&self) -> bool {
        self.side == Side::Folded && self.width >= NARROW
    }

    /// The sessions the arrows go through: the rail has only those that can be opened.
    fn reach(&self) -> Vec<Id> {
        let rail = self.rail() && self.query.is_empty();
        self.order().into_iter().filter(|s| !(rail && self.state(s) == State::Offline)).map(|s| s.id.clone()).collect()
    }

    /// The pane to be shown now: the open tab's, on a machine that answers.
    pub fn wanted(&self) -> Option<Id> {
        self.tab().filter(|t| !t.id.pane.is_empty() && self.live(&t.id.machine)).map(|t| t.id.clone())
    }

    /// How long ago `since` was, short: "now", "40s", "2m", "3h", "4d". Empty when not known.
    pub fn age(&self, since: f64) -> String {
        if since <= 0.0 {
            return String::new();
        }
        let secs = ((self.now - since) / 1000.0).max(0.0) as u64;
        match secs {
            0..=4 => "now".into(),
            5..=59 => format!("{secs}s"),
            60..=3599 => format!("{}m", secs / 60),
            3600..=86399 => format!("{}h", secs / 3600),
            _ => format!("{}d", secs / 86400),
        }
    }

    pub fn say(&mut self, note: impl Into<String>) {
        self.note = Some((note.into(), self.now + NOTE_MS));
    }

    /// Time went on. True when something on the screen may have changed by it alone.
    pub fn tick(&mut self, now: f64) -> bool {
        let second = (now / 1000.0) as u64 != (self.now / 1000.0) as u64;
        self.now = now;
        if self.note.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.note = None;
            return true;
        }
        second
    }

    // ------------------------------------------------------------ what the bridges say

    pub fn connected(&mut self, machine: &str) {
        self.set_link(machine, Link::Live);
    }

    /// The link is gone, or was not made. The time counts from when it was last good.
    pub fn lost(&mut self, machine: &str) {
        let now = self.now;
        if let Some(m) = self.machines.iter_mut().find(|m| m.name == machine) {
            if m.link == Link::Live {
                m.link = Link::Lost { since: now, before: true };
            }
        }
    }

    pub fn refused(&mut self, machine: &str) {
        self.set_link(machine, Link::Refused);
    }

    fn set_link(&mut self, machine: &str, link: Link) {
        if let Some(m) = self.machines.iter_mut().find(|m| m.name == machine) {
            m.link = link;
        }
    }

    /// A new list of a machine's sessions.
    pub fn listed(&mut self, machine: &str, answer: &Value) {
        self.sessions.retain(|s| s.id.machine != machine);
        let own = self.own_pane.clone();
        self.sessions.extend(sessions_of(machine, answer).into_iter().filter(|s| own.as_ref() != Some(&s.id.pane)));
        if let Some(m) = self.machines.iter_mut().find(|m| m.name == machine) {
            m.listed = true;
        }
        let done: BTreeSet<Id> = self.sessions.iter().filter(|s| s.state == State::Done).map(|s| s.id.clone()).collect();
        self.seen.retain(|id| id.machine != machine || done.contains(id));
        self.follow(machine);
        self.name();
        let known: BTreeSet<Id> = self.sessions.iter().map(|s| s.id.clone()).chain(self.tabs.iter().map(|t| t.id.clone())).collect();
        self.panes.retain(|id, _| known.contains(id));
        self.settle();
    }

    /// Keep the tabs with their sessions: a conversation opened again has another pane; one that is closed goes.
    fn follow(&mut self, machine: &str) {
        let front = self.tab().map(|t| t.id.clone());
        let mut closed = Vec::new();
        let mut moved = Vec::new();
        let sessions = &self.sessions;
        self.tabs.retain_mut(|tab| {
            if tab.id.machine != machine {
                return true;
            }
            let same = sessions.iter().find(|s| s.id == tab.id && !s.id.pane.is_empty());
            let again = || sessions.iter().find(|s| s.conversation && s.id.worktree == tab.id.worktree && !s.id.pane.is_empty());
            // A pane that was a shell and now runs a conversation is the same pane.
            let pane = || sessions.iter().find(|s| s.id.machine == machine && !s.id.pane.is_empty() && s.id.pane == tab.id.pane);
            match same.or_else(pane).or_else(again) {
                Some(s) => {
                    if tab.id != s.id {
                        moved.push((tab.id.clone(), s.id.clone()));
                        tab.id = s.id.clone();
                    }
                    tab.title = s.title.clone();
                    tab.missing = 0;
                    true
                }
                None => {
                    tab.missing += 1;
                    if tab.missing > 1 {
                        closed.push(tab.clone());
                    }
                    tab.missing <= 1
                }
            }
        });
        for (from, to) in moved {
            if from.pane == to.pane {
                if let Some(pane) = self.panes.remove(&from) {
                    self.panes.insert(to.clone(), pane);
                }
            }
            if self.cursor.as_ref() == Some(&from) {
                self.cursor = Some(to);
            }
        }
        if let Some(gone) = closed.iter().find(|t| Some(&t.id) == front.as_ref()) {
            // One that this viewer has shown. A tab of the last run just does not come back.
            if self.panes.contains_key(&gone.id) {
                self.say(format!("{} was closed", gone.title));
            }
        }
        if !closed.is_empty() {
            let at = front.and_then(|id| self.tabs.iter().position(|t| t.id == id));
            self.active = at.unwrap_or(self.active).min(self.tabs.len().saturating_sub(1));
        }
    }

    /// Give each session its letters: the first letters of its first two words that say something. A session with the
    /// same letters as another gets the next word's, so that no two look alike. They stay while the title stays.
    fn name(&mut self) {
        let mut old = std::mem::take(&mut self.letters);
        let mut used = BTreeSet::new();
        let mut open: Vec<&Session> = self.sessions.iter().filter(|s| !s.id.pane.is_empty()).collect();
        open.sort_by(|a, b| a.id.cmp(&b.id));
        let mut fresh = Vec::new();
        for s in open {
            match old.remove(&s.id) {
                Some((title, letters)) if title == s.title => {
                    used.insert(letters.clone());
                    self.letters.insert(s.id.clone(), (title, letters));
                }
                _ => fresh.push(s),
            }
        }
        for s in fresh {
            let letters = letters_for(&s.title, &used);
            used.insert(letters.clone());
            self.letters.insert(s.id.clone(), (s.title.clone(), letters));
        }
    }

    /// The keys go where they can do something: with no tab open, that is the list.
    fn settle(&mut self) {
        if self.tabs.is_empty() && self.focus == Focus::Session {
            self.focus = Focus::List;
        }
        if self.focus == Focus::List {
            let reach = self.reach();
            if !self.steered || !self.cursor.as_ref().is_some_and(|c| reach.contains(c)) {
                self.cursor = reach.into_iter().next();
            }
        }
    }

    /// One event of the stream of a session's pane.
    pub fn screen(&mut self, id: &Id, event: &Value) {
        let pane = self.panes.entry(id.clone()).or_default();
        pane.event(event);
        if let Some(m) = self.marked.as_mut().filter(|m| m.id == *id) {
            // A program may take the highlight away as soon as the button is up: the last one seen counts.
            m.text = pane.highlighted(&m.before, m.rows.0..=m.rows.1).or(m.text.take());
        }
    }

    /// What the program copied when it read the end of a selection, as its bridge saw it.
    pub fn copied(&mut self, text: Option<&str>) -> Vec<Act> {
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            self.marked = None;
            return self.copy(text.to_string());
        }
        if let Some(m) = &mut self.marked {
            m.due = Some(self.now + LATE_MS);
        }
        Vec::new()
    }

    /// A selection whose copy the bridge did not see, once its last screen has come.
    pub fn late_copy(&mut self) -> Vec<Act> {
        if !self.marked.as_ref().and_then(|m| m.due).is_some_and(|due| due <= self.now) {
            return Vec::new();
        }
        match self.marked.take().and_then(|m| m.text) {
            Some(text) => self.copy(text),
            None => {
                self.say("Nothing was copied");
                Vec::new()
            }
        }
    }

    fn copy(&mut self, text: String) -> Vec<Act> {
        let n = text.chars().count();
        self.say(format!("Copied {n} character{}", if n == 1 { "" } else { "s" }));
        vec![Act::Copy(text)]
    }

    /// The answer to a `Call`.
    pub fn reply(&mut self, tag: Tag, answer: Result<Value, String>) -> Vec<Act> {
        match (tag, answer) {
            (tag @ (Tag::Folders | Tag::Programs), answer) => {
                if let Focus::Dialog(dialog) = &mut self.focus {
                    dialog.answer(&tag, answer);
                }
            }
            (Tag::Opened { machine }, Ok(answer)) => {
                let pane = answer["tab"]["terminal"].as_str().unwrap_or("").to_string();
                let title = display_safe(answer["tab"]["title"].as_str().unwrap_or("new session"));
                let title = title.split_once(": ").map_or(title.as_str(), |(_, t)| t).to_string();
                self.focus = Focus::Session;
                self.open(Id { machine, worktree: String::new(), pane }, title);
            }
            (Tag::Renamed { id, title }, Ok(_)) => {
                self.focus = Focus::Session;
                for s in self.sessions.iter_mut().filter(|s| s.id == id) {
                    s.title = title.clone();
                }
                for t in self.tabs.iter_mut().filter(|t| t.id == id) {
                    t.title = title.clone();
                }
                self.name();
                self.say("Renamed");
            }
            (Tag::Closed(id), Ok(_)) => {
                self.focus = Focus::Session;
                let title = self.session(&id).map(|s| s.title.clone()).unwrap_or_default();
                self.sessions.retain(|s| s.id != id);
                if let Some(at) = self.tabs.iter().position(|t| t.id == id) {
                    self.close_tab(at);
                }
                self.say(format!("Closed {title}"));
            }
            (_, Err(why)) => match &mut self.focus {
                Focus::Dialog(dialog) => dialog.failed(why),
                _ => self.say(why),
            },
        }
        self.settle();
        Vec::new()
    }

    // ------------------------------------------------------------ opening and closing

    /// Show a session: in its tab, or in a new one.
    pub fn open(&mut self, id: Id, title: String) {
        self.look();
        match self.tabs.iter().position(|t| t.id.machine == id.machine && t.id.pane == id.pane) {
            Some(at) => self.active = at,
            None => {
                self.tabs.push(Tab { id, title, missing: 0 });
                self.active = self.tabs.len() - 1;
            }
        }
        self.focus = Focus::Session;
        self.query.clear();
        self.list_top = 0;
    }

    /// The open session is left: if it had finished, that was seen.
    fn look(&mut self) {
        let Some(id) = self.tab().map(|t| t.id.clone()) else { return };
        if self.session(&id).is_some_and(|s| s.state == State::Done) {
            self.seen.insert(id);
        }
    }

    fn switch(&mut self, tab: usize) {
        if tab != self.active && tab < self.tabs.len() {
            self.look();
            self.active = tab;
        }
        self.query.clear();
        self.focus = Focus::Session;
        self.settle();
    }

    /// Take a tab away. The session goes on.
    pub fn close_tab(&mut self, at: usize) {
        if at >= self.tabs.len() {
            return;
        }
        if at == self.active {
            self.look();
        }
        self.tabs.remove(at);
        if at < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.settle();
    }

    /// Open what the list's highlight is on.
    fn choose(&mut self, id: Id) -> Vec<Act> {
        let Some(s) = self.session(&id).cloned() else { return Vec::new() };
        if s.id.pane.is_empty() {
            self.focus = Focus::Dialog(Box::new(Dialog::start(&s)));
            return Vec::new();
        }
        let away = self.away(&s.id.machine);
        self.open(s.id, s.title);
        if away {
            vec![Act::Retry]
        } else {
            Vec::new()
        }
    }

    pub fn fold(&mut self) {
        self.side = if self.side == Side::Folded { Side::Open } else { Side::Folded };
        self.query.clear();
        self.leave_list();
    }

    fn leave_list(&mut self) {
        self.focus = Focus::Session;
        self.query.clear();
        self.settle();
    }

    fn enter_list(&mut self) {
        self.focus = Focus::List;
        self.query.clear();
        self.cursor = self.tab().map(|t| t.id.clone());
        self.steered = self.cursor.is_some();
        self.settle();
    }

    // ------------------------------------------------------------ keys

    /// The viewer's own key: the list gets the keys, or gives them back.
    pub fn viewer_key(&mut self) {
        match self.focus {
            Focus::Session => self.enter_list(),
            Focus::List => self.leave_list(),
            Focus::Dialog(_) => self.enter_list(),
        }
    }

    /// Keys that are not the viewer's.
    pub fn keys(&mut self, bytes: Vec<u8>) -> Vec<Act> {
        if self.focus == Focus::Session {
            return self.typed(bytes);
        }
        let mut out = Vec::new();
        for key in input::keys(&bytes) {
            // A key can close the list; the rest of what was typed at once was meant for it, not for the session.
            match self.focus {
                Focus::Session => break,
                Focus::List => out.extend(self.list_key(key)),
                Focus::Dialog(_) => out.extend(self.dialog_key(key)),
            }
        }
        out
    }

    /// Typing for the open session: sent now or not at all. Sent later, it would act blind.
    fn typed(&mut self, bytes: Vec<u8>) -> Vec<Act> {
        let Some(id) = self.tab().map(|t| t.id.clone()) else { return Vec::new() };
        if !self.live(&id.machine) || id.pane.is_empty() {
            // The bar at the bottom says it once it is there; until then a note does.
            if !self.away(&id.machine) {
                self.say(format!("Not sent: {} does not answer", id.machine));
            }
            return Vec::new();
        }
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.go_to_end();
            pane.unselect();
        }
        vec![Act::Send { id, text: String::from_utf8_lossy(&bytes).into_owned(), copy: false }]
    }

    /// A paste of the terminal, its markers included.
    pub fn pasted(&mut self, bytes: Vec<u8>) -> Vec<Act> {
        match &mut self.focus {
            Focus::Session => self.typed(bytes),
            Focus::List => {
                self.query.push_str(&line_of(&bytes));
                self.steered = false;
                self.settle();
                Vec::new()
            }
            Focus::Dialog(dialog) => {
                line_of(&bytes).chars().for_each(|c| dialog.insert(c));
                Vec::new()
            }
        }
    }

    /// Ctrl+V: this machine's clipboard, which may hold a picture.
    pub fn paste(&mut self) -> Vec<Act> {
        match self.tab().map(|t| t.id.clone()) {
            Some(id) if self.focus == Focus::Session && self.live(&id.machine) => {
                if let Some(pane) = self.panes.get_mut(&id) {
                    pane.go_to_end();
                }
                self.say("Pasting…");
                vec![Act::Paste(id)]
            }
            _ => Vec::new(),
        }
    }

    fn list_key(&mut self, key: Key) -> Vec<Act> {
        let reach = self.reach();
        let at = self.cursor.as_ref().and_then(|c| reach.iter().position(|id| id == c)).unwrap_or(0);
        let go = |to: usize| reach.get(to.min(reach.len().saturating_sub(1))).cloned();
        self.steered |= matches!(key, Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End);
        match key {
            Key::Up => self.cursor = go(at.saturating_sub(1)),
            Key::Down => self.cursor = go(at + 1),
            Key::PageUp => self.cursor = go(at.saturating_sub(10)),
            Key::PageDown => self.cursor = go(at + 10),
            Key::Home => self.cursor = go(0),
            Key::End => self.cursor = go(usize::MAX),
            Key::Enter => {
                if let Some(id) = self.cursor.clone() {
                    return self.choose(id);
                }
            }
            Key::Esc => self.leave_list(),
            Key::Tab if !self.tabs.is_empty() => self.switch((self.active + 1) % self.tabs.len()),
            Key::Backspace => {
                self.query.pop();
                self.steered = false;
                self.settle();
            }
            Key::Ctrl('b' | 'f') if self.width < NARROW => {}
            Key::Ctrl('b') => self.fold(),
            Key::Ctrl('f') => {
                self.side = if self.side == Side::Hidden { Side::Open } else { Side::Hidden };
                self.leave_list();
            }
            Key::Ctrl('n') => return self.start_new(),
            Key::Ctrl('r') => return self.start_rename(),
            Key::Ctrl('w') => return self.start_close(),
            Key::Ctrl('c') => self.say("Ctrl-D leaves sesync"),
            // Ctrl-Q as well, where the terminal does not keep it for itself.
            Key::Ctrl('d' | 'q') => return vec![Act::Quit],
            // A search does not begin with a space: this is the way to send the viewer's own key to a program (Emacs' mark).
            Key::Char(' ') if self.query.is_empty() => {
                self.leave_list();
                return if self.focus == Focus::Session { self.typed(self.key.bytes()) } else { Vec::new() };
            }
            Key::Char(c) => {
                self.query.push(c);
                self.steered = false;
                self.settle();
            }
            _ => {}
        }
        Vec::new()
    }

    /// The session a command of the list is about: the highlighted one.
    fn marked(&self) -> Option<Session> {
        self.cursor.as_ref().and_then(|id| self.session(id)).cloned()
    }

    pub fn start_new(&mut self) -> Vec<Act> {
        let reached: Vec<String> = self.machines.iter().filter(|m| m.link == Link::Live).map(|m| m.name.clone()).collect();
        if reached.is_empty() {
            self.say("No computer answers, so nothing can be started");
            return Vec::new();
        }
        let near = self.tab().and_then(|t| self.session(&t.id)).map(|s| (s.id.machine.clone(), s.project.clone()));
        let (dialog, acts) = Dialog::new_session(reached, near);
        self.focus = Focus::Dialog(Box::new(dialog));
        self.query.clear();
        acts
    }

    fn start_rename(&mut self) -> Vec<Act> {
        if let Some(s) = self.marked() {
            if self.live(&s.id.machine) {
                self.focus = Focus::Dialog(Box::new(Dialog::rename(&s)));
            } else {
                self.say(format!("{} does not answer", s.id.machine));
            }
        }
        Vec::new()
    }

    fn start_close(&mut self) -> Vec<Act> {
        if let Some(s) = self.marked() {
            let tab = self.tabs.iter().any(|t| t.id == s.id);
            let live = self.live(&s.id.machine) && !s.id.pane.is_empty();
            if tab || live {
                self.focus = Focus::Dialog(Box::new(Dialog::close(&s, tab, live)));
            } else {
                self.say("That session is not running");
            }
        }
        Vec::new()
    }

    fn dialog_key(&mut self, key: Key) -> Vec<Act> {
        let Focus::Dialog(dialog) = &mut self.focus else { return Vec::new() };
        let done = dialog.key(key);
        self.dialog_done(done)
    }

    fn dialog_done(&mut self, done: Done) -> Vec<Act> {
        match done {
            Done::Not => Vec::new(),
            Done::Left => {
                self.leave_list();
                Vec::new()
            }
            Done::Ask(act) => vec![act],
            Done::CloseTab(id) => {
                self.focus = Focus::Session;
                if let Some(at) = self.tabs.iter().position(|t| t.id == id) {
                    self.close_tab(at);
                }
                self.settle();
                Vec::new()
            }
        }
    }

    // ------------------------------------------------------------ the mouse

    /// One report of the terminal: SGR's button, the column and row from 0.
    pub fn mouse(&mut self, button: u32, x: u16, y: u16, down: bool, now: Instant) -> Vec<Act> {
        const NO_BUTTON: u32 = 35;
        if button == NO_BUTTON {
            self.pointer = Some((x, y));
            return Vec::new();
        }
        if self.held {
            if !down {
                self.held = false;
            }
            return self.on_session(button, x, y, down, now);
        }
        let hit = self.hits.iter().rev().find(|(r, _)| r.contains((x, y).into())).map(|(_, h)| h.clone());
        let wheel = match button {
            64 => Some(-1),
            65 => Some(1),
            _ => None,
        };
        if let Focus::Dialog(dialog) = &mut self.focus {
            if let Some(by) = wheel {
                dialog.key(if by < 0 { Key::Up } else { Key::Down });
                return Vec::new();
            }
            if button != 0 || !down {
                return Vec::new();
            }
            let done = match hit {
                Some(Hit::Choice(n)) => dialog.click(n),
                Some(Hit::Dialog) => Done::Not,
                _ => Done::Left,
            };
            return self.dialog_done(done);
        }
        let on_body = self.body.contains((x, y).into());
        // The list can lie over the session: what is drawn on top is what is hit.
        let on_list = !on_body || matches!(hit, Some(Hit::Session(_) | Hit::Panel | Hit::List | Hit::Fold));
        if let (Some(by), true) = (wheel, on_list) {
            let over_tabs = matches!(hit, None | Some(Hit::Tab(_) | Hit::CloseTab(_) | Hit::New));
            if self.focus == Focus::List {
                for _ in 0..NOTCH {
                    self.list_key(if by < 0 { Key::Up } else { Key::Down });
                }
            } else if !over_tabs {
                self.list_top = self.list_top.saturating_add_signed(by * NOTCH);
            }
            return Vec::new();
        }
        if button == 0 && down {
            self.pointer = None;
            match hit {
                Some(Hit::Session(id)) => return self.choose(id),
                Some(Hit::Tab(at)) => {
                    self.switch(at);
                    return Vec::new();
                }
                Some(Hit::CloseTab(at)) => {
                    self.close_tab(at);
                    return Vec::new();
                }
                Some(Hit::List) => {
                    self.viewer_key();
                    return Vec::new();
                }
                Some(Hit::Fold) => {
                    self.fold();
                    return Vec::new();
                }
                Some(Hit::New) => return self.start_new(),
                Some(Hit::Bottom) => {
                    if let Some(pane) = self.tab().map(|t| t.id.clone()).and_then(|id| self.panes.get_mut(&id)) {
                        pane.go_to_end();
                    }
                    return Vec::new();
                }
                Some(Hit::Panel | Hit::Dialog | Hit::Choice(_)) => return Vec::new(),
                None => {}
            }
        }
        if !on_body {
            return Vec::new();
        }
        if self.focus == Focus::List && down && wheel.is_none() {
            // The click gives the session the keys; the program sees the next one.
            self.leave_list();
            return Vec::new();
        }
        self.held = down && wheel.is_none();
        self.on_session(button, x, y, down, now)
    }

    /// A report that belongs to the open session.
    fn on_session(&mut self, button: u32, x: u16, y: u16, down: bool, now: Instant) -> Vec<Act> {
        let Some(id) = self.tab().map(|t| t.id.clone()) else { return Vec::new() };
        let live = self.live(&id.machine);
        let (body, wheel) = (self.body, button & 64 != 0);
        let Some(pane) = self.panes.get_mut(&id) else { return Vec::new() };
        // The session's own cell, from 1; a drag that leaves it stays on its edge.
        let x = u32::from(x.saturating_sub(body.x).min(body.width.saturating_sub(1))) + 1;
        let y = u32::from(y.saturating_sub(body.y).min(body.height.saturating_sub(1))) + 1;
        if !pane.mouse && wheel {
            if down {
                let on = self.wheeled.replace(now).is_some_and(|at| now.saturating_duration_since(at) < ONE_TURN);
                let rows = if on { 1 } else { NOTCH };
                pane.scroll(if button & 1 == 0 { rows } else { -rows });
            }
            return Vec::new();
        }
        let view = view_of(pane, body);
        if pane.mouse && !wheel {
            let row = view.pane_row(y).saturating_sub(1) as usize;
            if down && button & 32 == 0 {
                self.marked = Some(Marked { id: id.clone(), before: pane.screen(), rows: (row, row), text: None, due: None });
            } else if let Some(m) = &mut self.marked {
                m.rows = (m.rows.0.min(row), m.rows.1.max(row));
            }
        }
        let mut sent = Vec::new();
        let copies = self.gesture.mouse((button, x, y, down), view, now, &mut sent);
        if !down && !copies {
            // A click or a swipe.
            self.marked = None;
        }
        self.pointed(&id, live, sent, copies)
    }

    /// Reports for the session's program, or, for one that does not use the mouse, for the text shown here.
    fn pointed(&mut self, id: &Id, live: bool, sent: Vec<u8>, copies: bool) -> Vec<Act> {
        let Some(pane) = self.panes.get_mut(id) else { return Vec::new() };
        if sent.is_empty() {
            return Vec::new();
        }
        if pane.mouse {
            let text = String::from_utf8_lossy(&sent).into_owned();
            return if live { vec![Act::Send { id: id.clone(), text, copy: copies }] } else { Vec::new() };
        }
        let mut rest = sent.as_slice();
        while let mouse::Report::Whole { button, x, y, down, len } = mouse::report(rest) {
            let (x, y) = (x.saturating_sub(1) as usize, y.saturating_sub(1) as usize);
            match (button, down) {
                (0, true) => pane.press(x, y),
                (32, true) => pane.drag(x, y),
                (64, true) => pane.scroll(1),
                (65, true) => pane.scroll(-1),
                _ => {}
            }
            rest = &rest[len..];
        }
        match pane.selected_text().filter(|_| copies) {
            Some(text) => self.copy(text),
            None => Vec::new(),
        }
    }

    /// While a selection rests at the top or bottom edge, one step of scrolling there.
    pub fn edge(&mut self) -> Vec<Act> {
        let Some(id) = self.tab().filter(|_| self.held).map(|t| t.id.clone()) else { return Vec::new() };
        let Some(pane) = self.panes.get(&id) else { return Vec::new() };
        match self.gesture.edge_at(view_of(pane, self.body), self.body.height) {
            Some(sent) => {
                let live = self.live(&id.machine);
                self.pointed(&id, live, sent, false)
            }
            None => Vec::new(),
        }
    }
}

/// How the area `body` shows `pane` to the mouse: `View` keeps a last row for a status line, which is none of ours.
fn view_of(pane: &Pane, body: Rect) -> View {
    let lines = if pane.mouse { pane.screen_rows() } else { usize::from(body.height) };
    View { rows: body.height + 1, lines }
}

/// The text of a paste as one line, without its markers.
fn line_of(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).replace("\x1b[200~", "").replace("\x1b[201~", "");
    text.split(|c: char| c.is_control()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Two letters for `title` that none of `used` are.
fn letters_for(title: &str, used: &BTreeSet<String>) -> String {
    const EMPTY: [&str; 14] = ["the", "a", "an", "of", "in", "on", "for", "to", "and", "is", "with", "at", "by", "or"];
    let words: Vec<Vec<char>> = title
        .split(|c: char| !c.is_alphanumeric())
        // A number says little; letters are what is remembered.
        .filter(|w| w.starts_with(char::is_alphabetic) && !EMPTY.contains(&w.to_lowercase().as_str()))
        .map(|w| w.chars().collect())
        .collect();
    let up = |c: char| c.to_uppercase().next().unwrap_or(c);
    let first = words.first().map_or('?', |w| up(w[0]));
    let mut tries: Vec<String> = words.iter().skip(1).map(|w| format!("{first}{}", up(w[0]))).collect();
    tries.extend(words.first().into_iter().flat_map(|w| w[1..].iter().map(|c| format!("{first}{c}"))));
    tries.extend((2..10).map(|n| format!("{first}{n}")));
    tries.extend(('a'..='z').map(|c| format!("{first}{c}")));
    let fits = |t: &&String| t.width() == 2 && !used.contains(*t);
    // A wide first letter (Japanese, Chinese) fills both cells by itself.
    let alone = first.to_string();
    if alone.width() == 2 {
        return alone;
    }
    tries.iter().find(fits).cloned().unwrap_or_else(|| format!("{first} "))
}

/// A request to a machine's bridge.
pub fn call(machine: &str, tag: Tag, method: &'static str, params: Value) -> Act {
    Act::Call { machine: machine.to_string(), tag, method, params }
}

/// The selector a bridge names a worktree by.
pub fn selector(worktree: &str) -> Value {
    json!(format!("id:{worktree}"))
}
