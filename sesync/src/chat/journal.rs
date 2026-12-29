//! Reading a conversation kept one record per line: omp's, Pi's and spidair's journals, and Claude
//! Code's transcripts.
//!
//! omp and Pi journals are trees: each record names its parent, and going back in the session
//! (`/tree`, a rewind) leaves the abandoned turns in the file. What is shown is the path from the
//! newest record to the root, which is what the harness shows. A record with no parent field, or
//! one whose parent is not in the file, follows the record before it. Claude's transcript is read
//! in file order, its subagent work and meta records left out.
//!
//! Positions are byte offsets. `tail` reads backwards from the end; `index` reads the file once,
//! keeping 40 bytes or so per record, and later only what was appended.

use super::{clip, tool_arg, ChatSource, Indexed, Kind, Msg, Part};
use crate::prompts::{ATTACHMENT_NOTE_PREFIX, COMPACTION_NOTE_PREFIX};
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;

/// The record shapes a journal can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// omp, Pi, spidair, and every journal `sesync-conv` writes.
    Journal,
    /// Claude Code's transcripts.
    Claude,
}

/// The first window `tail` reads, and how far back it may grow before it settles for what it has.
const TAIL_WINDOW: u64 = 256 * 1024;
const TAIL_MAX: u64 = 32 * 1024 * 1024;

fn hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Where a record hangs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Parent {
    /// The first record of a tree: nothing before it is on this path.
    Root,
    Of(u64),
    /// The record says nothing: it follows the one before.
    Unsaid,
}

/// Where a record says the session is (omp's `activeLeafId`, the rule of
/// `harness::journal::active_leaf`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaf {
    /// It says nothing: this record is the leaf.
    Itself,
    At(u64),
    /// `null`, or not a string.
    Nowhere,
}

/// What one line is, read without keeping its contents.
struct Head {
    id: Option<u64>,
    parent: Parent,
    leaf: Leaf,
    /// None for a record that is not drawn.
    shown: Option<Kind>,
    /// Tool calls this record reports as failed.
    failed: Vec<u64>,
}

#[derive(Clone, Copy)]
struct Node {
    offset: u64,
    id: Option<u64>,
    parent: Parent,
    leaf: Leaf,
    shown: Option<Kind>,
}

impl Node {
    /// Whether the session is at this record after it was written.
    fn is_own_leaf(&self) -> bool {
        match self.leaf {
            Leaf::Itself => true,
            Leaf::At(leaf) => self.id == Some(leaf),
            Leaf::Nowhere => false,
        }
    }
}

/// The path to where the session is, oldest first, as indices into `nodes`, and whether it was
/// followed to its start. `whole` says `nodes` is all there is to read: a parent that is not
/// among them then stands for the record before, else the path stops there.
fn walk(nodes: &[Node], by_id: &HashMap<u64, usize>, whole: bool) -> (Vec<usize>, bool) {
    // The newest record with an id decides; records without one (a header, omp's title slot)
    // hang nowhere. A journal with no ids at all is read in order.
    let Some(last) = nodes.iter().rposition(|n| n.id.is_some()) else {
        return ((0..nodes.len()).collect(), whole);
    };
    let named = match nodes[last].leaf {
        _ if nodes[last].is_own_leaf() => Some(last),
        Leaf::At(leaf) => by_id.get(&leaf).copied(),
        _ => None,
    };
    let start = match named {
        Some(i) => Some(i),
        // The record it names may be further back.
        None if !whole => return (Vec::new(), false),
        None => nodes.iter().rposition(|n| n.id.is_some() && n.is_own_leaf()),
    };
    let Some(mut at) = start else { return ((0..nodes.len()).collect(), whole) };
    let mut path = Vec::new();
    let mut to_start = whole;
    loop {
        path.push(at);
        let next = match nodes[at].parent {
            Parent::Root => {
                to_start = true;
                None
            }
            Parent::Of(p) => match by_id.get(&p) {
                // A parent written after its child would make a loop.
                Some(&i) if i < at => Some(i),
                _ if whole => at.checked_sub(1),
                _ => None,
            },
            Parent::Unsaid => at.checked_sub(1),
        };
        match next {
            Some(i) => at = i,
            None => break,
        }
    }
    path.reverse();
    (path, to_start)
}

/// A journal or transcript being read.
pub struct JournalChat {
    path: PathBuf,
    dialect: Dialect,
    /// Every record, in file order.
    nodes: Vec<Node>,
    by_id: HashMap<u64, usize>,
    /// The records on the shown path, oldest first, as indices into `nodes`.
    path_nodes: Vec<usize>,
    /// How many bytes of whole lines have been read into `nodes`.
    read_to: u64,
    /// The last record read, to tell an append from a rewrite: its offset and a hash of its line.
    last_line: Option<(u64, u64)>,
    failed: HashSet<u64>,
    live: bool,
    /// A converted copy, open and already gone from disk: nothing of the conversation is left
    /// behind, however the process ends.
    held: Option<File>,
}

impl JournalChat {
    pub fn new(path: PathBuf, dialect: Dialect) -> JournalChat {
        JournalChat {
            path,
            dialect,
            nodes: Vec::new(),
            by_id: HashMap::new(),
            path_nodes: Vec::new(),
            read_to: 0,
            last_line: None,
            failed: HashSet::new(),
            live: true,
            held: None,
        }
    }

    /// A journal converted from another harness's session, in a scratch file this reader owns:
    /// it does not change by itself, and is removed at once.
    pub fn converted(path: PathBuf) -> Result<JournalChat, String> {
        let mut chat = JournalChat::new(path, Dialect::Journal);
        chat.live = false;
        chat.held = Some(chat.open()?);
        std::fs::remove_file(&chat.path).map_err(|e| format!("cannot remove the converted copy: {e}"))?;
        Ok(chat)
    }

    /// The file, at its start.
    fn open(&self) -> Result<File, String> {
        let file = match &self.held {
            Some(held) => held.try_clone().and_then(|mut f| f.rewind().map(|()| f)),
            None => File::open(&self.path),
        };
        file.map_err(|e| format!("cannot read {}: {e}", self.path.display()))
    }

    fn head(&self, line: &[u8]) -> Option<Head> {
        match self.dialect {
            Dialect::Journal => journal_head(line),
            Dialect::Claude => claude_head(line),
        }
    }

    fn message(&self, key: u64, line: &[u8]) -> Option<Msg> {
        let r: Value = serde_json::from_slice(line).ok()?;
        let mut msg = match self.dialect {
            Dialect::Journal => journal_message(&r),
            Dialect::Claude => claude_message(&r),
        }?;
        msg.key = key;
        for p in &mut msg.parts {
            if let Part::Tool { name, failed, .. } = p {
                // The call's id rides in front of its name until here.
                let (id, plain) = name.split_once('\u{0}').map_or(("", name.as_str()), |(a, b)| (a, b));
                *failed = *failed || (!id.is_empty() && self.failed.contains(&hash(id)));
                *name = plain.to_string();
            }
        }
        Some(msg)
    }

    /// The shown path through every record read. Claude: every record, in file order.
    fn path(&self) -> Vec<usize> {
        match self.dialect {
            Dialect::Claude => (0..self.nodes.len()).collect(),
            Dialect::Journal => walk(&self.nodes, &self.by_id, true).0,
        }
    }

    /// Whether what was read is still what the file starts with.
    fn appended_only(&self, f: &mut File, len: u64) -> bool {
        if len < self.read_to {
            return false;
        }
        let Some((offset, want)) = self.last_line else { return self.read_to == 0 };
        let mut line = Vec::new();
        if f.seek(SeekFrom::Start(offset)).is_err() || BufReader::new(f).read_until(b'\n', &mut line).is_err() {
            return false;
        }
        line_hash(&line) == want
    }
}

fn line_hash(line: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    line.strip_suffix(b"\n").unwrap_or(line).hash(&mut h);
    h.finish()
}

impl ChatSource for JournalChat {
    fn tail(&mut self, want: usize) -> Result<Vec<Msg>, String> {
        let mut f = self.open()?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let mut window = TAIL_WINDOW.min(len);
        loop {
            let start = len - window;
            let mut buf = Vec::with_capacity(window as usize);
            f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
            (&mut f).take(window).read_to_end(&mut buf).map_err(|e| e.to_string())?;
            // The lines with their offsets; a window that starts mid-file starts mid-line.
            let mut lines: Vec<(u64, &[u8])> = Vec::new();
            let mut offset = start;
            for line in buf.split_inclusive(|&b| b == b'\n') {
                lines.push((offset, line));
                offset += line.len() as u64;
            }
            if start > 0 && !lines.is_empty() {
                lines.remove(0);
            }
            // The records of the window, and the path through them.
            let mut nodes = Vec::new();
            let mut by_id = HashMap::new();
            let mut failed = HashSet::new();
            for &(offset, line) in &lines {
                let Some(head) = self.head(line) else { continue };
                if let Some(id) = head.id {
                    by_id.insert(id, nodes.len());
                }
                failed.extend(head.failed);
                nodes.push(Node { offset, id: head.id, parent: head.parent, leaf: head.leaf, shown: head.shown });
            }
            let last = start == 0 || window >= TAIL_MAX;
            let (path, to_start) = match self.dialect {
                Dialect::Claude => ((0..nodes.len()).collect(), start == 0),
                Dialect::Journal => walk(&nodes, &by_id, last),
            };
            let shown: Vec<u64> =
                path.iter().filter(|&&i| nodes[i].shown.is_some()).map(|&i| nodes[i].offset).collect();
            if shown.len() >= want || to_start || last {
                self.failed.extend(failed);
                let msgs = shown[shown.len().saturating_sub(want)..]
                    .iter()
                    .filter_map(|&o| {
                        let line = lines.binary_search_by_key(&o, |l| l.0).ok()?;
                        self.message(o, lines[line].1)
                    })
                    .collect();
                return Ok(msgs);
            }
            window = (window * 4).min(len).min(TAIL_MAX);
        }
    }

    fn index(&mut self, stop: &mut dyn FnMut() -> bool) -> Result<Option<Indexed>, String> {
        let mut f = self.open()?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let rewritten = !self.appended_only(&mut f, len);
        if rewritten {
            self.nodes.clear();
            self.by_id.clear();
            self.path_nodes.clear();
            self.failed.clear();
            self.read_to = 0;
            self.last_line = None;
        }
        f.seek(SeekFrom::Start(self.read_to)).map_err(|e| e.to_string())?;
        let mut reader = BufReader::with_capacity(1 << 20, f);
        let mut line = Vec::new();
        let first_new = self.nodes.len();
        let mut count = 0usize;
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            let head = self.head(&line);
            // A last line still being written is read when it is whole.
            if !line.ends_with(b"\n") && head.is_none() {
                break;
            }
            if let Some(head) = head {
                if let Some(id) = head.id {
                    self.by_id.insert(id, self.nodes.len());
                }
                self.failed.extend(head.failed.iter().copied());
                let node = Node {
                    offset: self.read_to,
                    id: head.id,
                    parent: head.parent,
                    leaf: head.leaf,
                    shown: head.shown,
                };
                self.nodes.push(node);
                self.last_line = Some((self.read_to, line_hash(&line)));
            }
            self.read_to += n as u64;
            count += 1;
            if count.is_multiple_of(256) && stop() {
                // What was read stays; the path is rebuilt from all of it next time.
                self.path_nodes.clear();
                return Ok(None);
            }
        }
        // New records that each hang from the one before are added to the path, and one that
        // only says the session is still there changes nothing; anything else (a branch, a
        // first read) is walked again.
        let mut leaf = self.path_nodes.last().copied();
        let mut added = Vec::new();
        let extends = leaf.is_some()
            && (first_new..self.nodes.len()).all(|i| {
                let n = self.nodes[i];
                if self.dialect == Dialect::Claude {
                    added.push(i);
                    return true;
                }
                if !n.is_own_leaf() {
                    return leaf.is_some_and(|l| self.nodes[l].id.map(Leaf::At) == Some(n.leaf));
                }
                let follows = match n.parent {
                    Parent::Unsaid => true,
                    Parent::Root => false,
                    Parent::Of(p) => leaf.is_some_and(|l| self.nodes[l].id == Some(p)),
                };
                if follows && n.id.is_some() {
                    added.push(i);
                    leaf = Some(i);
                    return true;
                }
                false
            });
        if extends {
            self.path_nodes.extend(added);
        } else {
            self.path_nodes = self.path();
        }
        let entries = self
            .path_nodes
            .iter()
            .filter_map(|&i| {
                let n = self.nodes[i];
                n.shown.map(|kind| super::Entry { key: n.offset, kind })
            })
            .collect();
        Ok(Some(Indexed { entries, rewritten }))
    }

    fn load(&mut self, keys: &[u64]) -> Result<Vec<Msg>, String> {
        let mut sorted = keys.to_vec();
        sorted.sort_unstable();
        let mut reader = BufReader::with_capacity(1 << 16, self.open()?);
        let mut at = 0u64;
        let mut line = Vec::new();
        let mut out = Vec::new();
        for key in sorted {
            // Messages next to each other are read without giving up the buffer.
            let jump = key as i64 - at as i64;
            reader.seek_relative(jump).map_err(|e| e.to_string())?;
            line.clear();
            let n = reader.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
            at = key + n as u64;
            if let Some(m) = self.message(key, &line) {
                out.push(m);
            }
        }
        Ok(out)
    }

    fn live(&self) -> bool {
        self.live
    }
}

// ----- reading a line's shape without its contents ---------------------------------------------

/// A content field: a string, or a list of blocks. Only what decides whether it is drawn is kept.
#[derive(Default)]
struct Content {
    /// Some text block, or a string, holds something.
    text: bool,
    /// The first text, when the caller needs to see how it starts.
    start: String,
    /// A tool call or an image.
    other: bool,
    failed: Vec<u64>,
}

#[derive(Deserialize, Default)]
struct Block {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: Option<Prefix>,
    #[serde(default)]
    tool_use_id: Option<String>,
    #[serde(default)]
    is_error: Option<bool>,
}

/// The first 600 bytes of a string (enough for any marker it starts with), and whether it holds
/// anything but spaces.
#[derive(Default)]
struct Prefix {
    start: String,
    blank: bool,
}

impl<'de> Deserialize<'de> for Prefix {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Prefix, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Prefix;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("text")
            }
            fn visit_str<E>(self, s: &str) -> Result<Prefix, E> {
                let trimmed = s.trim_start();
                let mut end = trimmed.len().min(600);
                while !trimmed.is_char_boundary(end) {
                    end -= 1;
                }
                Ok(Prefix { start: trimmed[..end].to_string(), blank: trimmed.is_empty() })
            }
            fn visit_unit<E>(self) -> Result<Prefix, E> {
                Ok(Prefix { start: String::new(), blank: true })
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Content, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Content;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("content")
            }
            fn visit_str<E>(self, s: &str) -> Result<Content, E> {
                let p = Prefix::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(s))
                    .unwrap_or_default();
                Ok(Content { text: !p.blank, start: p.start, ..Default::default() })
            }
            fn visit_unit<E>(self) -> Result<Content, E> {
                Ok(Content::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Content, A::Error> {
                let mut c = Content::default();
                while let Some(b) = seq.next_element::<Block>()? {
                    match b.kind.as_str() {
                        "text" => {
                            if let Some(t) = b.text.filter(|t| !t.blank) {
                                if !c.text {
                                    c.start = t.start;
                                }
                                c.text = true;
                            }
                        }
                        "toolCall" | "tool_use" | "image" | "document" => c.other = true,
                        "tool_result" if b.is_error == Some(true) => {
                            c.failed.extend(b.tool_use_id.as_deref().map(hash));
                        }
                        _ => {}
                    }
                }
                Ok(c)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Content, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Content::default())
            }
        }
        d.deserialize_any(V)
    }
}

fn present_value<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Present, even as `null`.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
struct MessageHead {
    #[serde(default)]
    role: String,
    #[serde(default)]
    content: Content,
    #[serde(rename = "toolCallId", default)]
    tool_call_id: Option<String>,
    #[serde(rename = "isError", default)]
    is_error: Option<bool>,
    #[serde(default)]
    display: Option<bool>,
    #[serde(rename = "errorMessage", default)]
    error_message: Option<String>,
}

#[derive(Deserialize)]
struct JournalLine {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "parentId", default, deserialize_with = "present")]
    parent: Option<Option<String>>,
    #[serde(rename = "activeLeafId", default, deserialize_with = "present_value")]
    active_leaf: Option<Value>,
    #[serde(default)]
    message: Option<MessageHead>,
    #[serde(default)]
    display: Option<bool>,
}

fn user_kind(start: &str) -> Kind {
    if start.starts_with(COMPACTION_NOTE_PREFIX) || start.starts_with(ATTACHMENT_NOTE_PREFIX) {
        Kind::Note
    } else {
        Kind::Question
    }
}

fn journal_head(line: &[u8]) -> Option<Head> {
    let l: JournalLine = serde_json::from_slice(line).ok()?;
    // The header and omp's title slot are not part of the tree.
    let tree = l.kind != "session" && l.kind != "title";
    let id = l.id.filter(|_| tree).map(|s| hash(&s));
    let parent = match l.parent {
        Some(Some(p)) => Parent::Of(hash(&p)),
        Some(None) => Parent::Root,
        None => Parent::Unsaid,
    };
    let mut failed = Vec::new();
    let shown = match l.kind.as_str() {
        "message" => l.message.and_then(|m| {
            let c = m.content;
            match m.role.as_str() {
                "user" => (c.text || c.other).then(|| user_kind(&c.start)),
                "assistant" => (c.text || c.other || m.error_message.is_some()).then_some(Kind::Answer),
                "toolResult" => {
                    if m.is_error == Some(true) {
                        failed.extend(m.tool_call_id.as_deref().map(hash));
                    }
                    None
                }
                "bashExecution" | "branchSummary" | "compactionSummary" => Some(Kind::Note),
                "custom" => (m.display == Some(true)).then_some(Kind::Note),
                _ => None,
            }
        }),
        "compaction" | "branch_summary" => Some(Kind::Note),
        "custom_message" => (l.display == Some(true)).then_some(Kind::Note),
        _ => None,
    };
    let leaf = match l.active_leaf {
        None => Leaf::Itself,
        Some(Value::String(s)) => Leaf::At(hash(&s)),
        Some(_) => Leaf::Nowhere,
    };
    Some(Head { id, parent, leaf, shown, failed })
}

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(rename = "isMeta", default)]
    is_meta: Option<bool>,
    #[serde(rename = "isSidechain", default)]
    is_sidechain: Option<bool>,
    #[serde(rename = "isCompactSummary", default)]
    is_compact_summary: Option<bool>,
    #[serde(default)]
    message: Option<MessageHead>,
}

fn claude_head(line: &[u8]) -> Option<Head> {
    let l: ClaudeLine = serde_json::from_slice(line).ok()?;
    let skip = l.is_meta == Some(true) || l.is_sidechain == Some(true) || l.is_compact_summary == Some(true);
    let mut failed = Vec::new();
    let shown = match (l.kind.as_str(), l.message) {
        _ if skip => None,
        ("user", Some(m)) => {
            failed = m.content.failed;
            if m.content.text && m.content.start.starts_with('<') {
                // Claude's own wrappers: only reading the whole record tells whether anything
                // someone typed is left.
                serde_json::from_slice::<Value>(line).ok().and_then(|r| claude_message(&r)).map(|m| m.kind)
            } else if m.content.text && m.content.start.starts_with("[Request interrupted") {
                Some(Kind::Note)
            } else {
                (m.content.text || m.content.other).then(|| user_kind(&m.content.start))
            }
        }
        ("assistant", Some(m)) => (m.content.text || m.content.other).then_some(Kind::Answer),
        ("system", _) => (l.subtype.as_deref() == Some("compact_boundary")).then_some(Kind::Note),
        _ => None,
    };
    Some(Head { id: None, parent: Parent::Unsaid, leaf: Leaf::Itself, shown, failed })
}

// ----- a record as a message --------------------------------------------------------------------

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The parts of a message's content: text as written, tool calls with their id kept in front of
/// the name (`id\0name`) until the failed ones are marked, images as a note. Thinking and tool
/// results are left out.
fn content_parts(content: Option<&Value>) -> Vec<Part> {
    match content {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![Part::Text(clip(s))],
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| match str_of(b, "type") {
                "text" => Some(str_of(b, "text")).filter(|t| !t.trim().is_empty()).map(|t| Part::Text(clip(t))),
                "toolCall" | "tool_use" => Some(Part::Tool {
                    name: format!("{}\u{0}{}", str_of(b, "id"), str_of(b, "name")),
                    arg: tool_arg(b.get("arguments").or_else(|| b.get("input"))),
                    failed: false,
                }),
                "image" => Some(Part::Note("[image]".into())),
                "document" => Some(Part::Note("[document]".into())),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The plain text of a content field.
fn content_string(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| str_of(b, "type") == "text")
            .map(|b| str_of(b, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What the user typed, with the blocks a harness adds around it folded to one line each.
fn user_parts(text_parts: Vec<Part>) -> Vec<Part> {
    let mut out = Vec::new();
    for p in text_parts {
        let Part::Text(t) = p else {
            out.push(p);
            continue;
        };
        let (typed, notes) = fold_blocks(&t);
        if !typed.trim().is_empty() {
            out.push(Part::Text(typed.trim_end().to_string()));
        }
        out.extend(notes.into_iter().map(Part::Note));
    }
    out
}

/// spidair appends a `<workspace>` brief to the first prompt and omp wraps a paste in
/// `<attachment>`: both harnesses show them folded, so does sesync.
fn fold_blocks(text: &str) -> (String, Vec<String>) {
    let mut rest = text.to_string();
    let mut notes = Vec::new();
    for (tag, label) in [("workspace", "workspace brief"), ("attachment", "pasted text")] {
        let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
        while let Some(from) = rest.find(&open) {
            // A tag on its own line, not one mentioned in a sentence.
            let starts_line = from == 0 || rest[..from].ends_with('\n');
            let opens = rest[from + open.len()..].starts_with(['>', ' ', '\n']);
            let Some(len) = rest[from..].find(&close).filter(|_| starts_line && opens) else { break };
            let lines = rest[from..from + len].lines().count().saturating_sub(1);
            notes.push(format!("{label} ({lines} line{})", if lines == 1 { "" } else { "s" }));
            rest.replace_range(from..from + len + close.len(), "");
        }
    }
    (rest, notes)
}

fn record_at(r: &Value) -> f64 {
    r.get("timestamp").and_then(Value::as_str).and_then(crate::prompts::parse_rfc3339).unwrap_or(0.0)
}

fn msg(kind: Kind, at: f64, parts: Vec<Part>) -> Option<Msg> {
    (!parts.is_empty()).then_some(Msg { key: 0, kind, at, parts })
}

fn first_line(s: &str) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(300).collect()
}

fn note(at: f64, text: impl Into<String>) -> Option<Msg> {
    msg(Kind::Note, at, vec![Part::Note(text.into())])
}

fn journal_message(r: &Value) -> Option<Msg> {
    let at = record_at(r);
    match str_of(r, "type") {
        "message" => {
            let m = r.get("message")?;
            match str_of(m, "role") {
                "user" => {
                    let parts = content_parts(m.get("content"));
                    let start = content_string(m.get("content"));
                    let kind = user_kind(start.trim_start());
                    match kind {
                        Kind::Note => note(at, first_line(&start)),
                        _ => msg(kind, at, user_parts(parts)),
                    }
                }
                "assistant" => {
                    let mut parts = content_parts(m.get("content"));
                    if let Some(e) = m.get("errorMessage").and_then(Value::as_str) {
                        parts.push(Part::Note(format!("error: {}", first_line(e))));
                    }
                    msg(Kind::Answer, at, parts)
                }
                "bashExecution" => msg(Kind::Note, at, vec![Part::Tool {
                    name: "!".into(),
                    arg: tool_arg(m.get("command")),
                    failed: m.get("exitCode").and_then(Value::as_i64).is_some_and(|c| c != 0),
                }]),
                "compactionSummary" => note(at, "context compacted"),
                "branchSummary" => note(at, format!("branch summary: {}", first_line(str_of(m, "summary")))),
                "custom" if m.get("display").and_then(Value::as_bool) == Some(true) => {
                    custom_note(at, m)
                }
                _ => None,
            }
        }
        "compaction" => note(at, "context compacted"),
        "branch_summary" => note(at, format!("branch summary: {}", first_line(str_of(r, "summary")))),
        "custom_message" if r.get("display").and_then(Value::as_bool) == Some(true) => custom_note(at, r),
        _ => None,
    }
}

/// An extension's message (a background result, a notice), as its kind and first line.
fn custom_note(at: f64, v: &Value) -> Option<Msg> {
    let text = content_string(v.get("content"));
    note(at, format!("[{}] {}", str_of(v, "customType"), first_line(&text)).trim_end().to_string())
}

fn claude_message(r: &Value) -> Option<Msg> {
    let flag = |k: &str| r.get(k).and_then(Value::as_bool) == Some(true);
    if flag("isMeta") || flag("isSidechain") || flag("isCompactSummary") {
        return None;
    }
    let at = record_at(r);
    let content = r.pointer("/message/content");
    match str_of(r, "type") {
        "user" => {
            let parts: Vec<Part> = content_parts(content)
                .into_iter()
                .filter_map(|p| match p {
                    Part::Text(t) => crate::prompts::without_claude_wrappers(&t)
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(|t| Part::Text(t.to_string())),
                    other => Some(other),
                })
                .collect();
            let start = parts.iter().find_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                _ => None,
            }).unwrap_or("");
            if start.starts_with("[Request interrupted") {
                return note(at, "interrupted");
            }
            let kind = user_kind(start);
            msg(kind, at, parts)
        }
        "assistant" => msg(Kind::Answer, at, content_parts(content)),
        "system" if str_of(r, "subtype") == "compact_boundary" => note(at, "context compacted"),
        _ => None,
    }
}
