//! Where each record of a journal's active branch lies in the file, so that a long session (160 MB and more) is
//! searched and paged without being held in memory: one pass reads a line at a time and keeps only positions and
//! links, and the records are then read one by one.
//!
//! The branch is the record the engine resumes from (the rule of `harness::journal::active_leaf`: change both together) and
//! its parents, whole: it is not cut at the last compaction, which is the
//! reader's to do (`transcript::live_start`). A record's number counts the lines that hold a JSON object, as
//! `transcriptOffset` does.
//!
//! The chat view asks for the same journal again and again: a page, then an older one, and once a second while the agent
//! writes. So [`read`] keeps the maps of the last few journals and takes a grown file up where the last pass ended. A kept
//! map is a guess about a file that others write, and every record read through it is checked against it: the file was
//! written anew when they differ, and is then mapped again.

use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How many journals' maps are kept: the chats a phone and a desktop have open. One of 50 000 records takes 3 MB.
const KEPT: usize = 4;
/// How often a journal that is written anew under the reader is mapped again before the read is given up.
const TRIES: usize = 3;

/// A key's text: None when the record has no such key, `Some(None)` when it holds no text there.
type Given<'a> = Option<Option<&'a str>>;

fn given<'de: 'a, 'a, D: serde::Deserializer<'de>>(value: D) -> Result<Given<'a>, D::Error> {
    Option::<&'a str>::deserialize(value).map(Some)
}

/// What the pass needs of a record. Everything else is skipped without being built.
#[derive(Deserialize)]
struct Head<'a> {
    #[serde(default, borrow, deserialize_with = "given")]
    id: Given<'a>,
    #[serde(rename = "parentId", default, borrow, deserialize_with = "given")]
    parent_id: Given<'a>,
    #[serde(rename = "activeLeafId", default, borrow, deserialize_with = "given")]
    active_leaf: Given<'a>,
    #[serde(rename = "type")]
    kind: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Message,
    Compaction,
    CustomMessage,
    /// The file's first record, which is no entry of the session.
    Header,
    /// State and settings, which no reader shows.
    Other,
}

/// The links of a record, its ids as hashes (0 for none).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Links {
    id: u64,
    parent: u64,
    kind: Kind,
}

/// What a record says of the session's active leaf.
#[derive(Clone, Copy)]
struct Says {
    /// It is an entry: no header, and it has an id.
    entry: bool,
    has_parent: bool,
    /// Its `activeLeafId`, or its own id without one; 0 for none.
    leaf: u64,
}

/// What the pass has seen that the active leaf depends on, ids as hashes (0 for none).
#[derive(Clone, Default)]
struct Leaf {
    /// The last entry, with its id.
    last: Option<(u64, Says)>,
    /// The last message record.
    message: u64,
    /// The last entry that names itself as the leaf.
    own: u64,
}

#[derive(Clone, Copy)]
struct Place {
    at: u64,
    len: u32,
    links: Links,
}

/// A journal's records as they were at the last pass.
#[derive(Clone)]
struct Map {
    hasher: RandomState,
    places: Vec<Place>,
    by_id: HashMap<u64, u32>,
    leaf: Leaf,
    /// The numbers of the active branch's records, oldest first.
    branch: Vec<u32>,
    /// Where the next pass goes on: behind the last record, or behind a line that is none.
    end: u64,
    /// The last record has no line break yet: a longer file may have made it longer.
    open_end: bool,
    file: Option<(u64, u64)>,
    /// The hash of the last record's line.
    last_line: u64,
}

/// Why a record could not be read.
#[derive(Debug)]
pub enum Trouble {
    /// The file no longer holds what the map says: it was written anew.
    Moved,
    Failed(String),
}

pub struct JournalIndex {
    file: File,
    map: Arc<Map>,
    line: Vec<u8>,
}

fn failed(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// Which file this is, where the system says so. A file renamed into the journal's place is another one.
fn identity(file: &File) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        None
    }
}

impl Map {
    fn new(file: &File) -> Map {
        Map {
            hasher: RandomState::new(),
            places: Vec::new(),
            by_id: HashMap::new(),
            leaf: Leaf::default(),
            branch: Vec::new(),
            end: 0,
            open_end: false,
            file: identity(file),
            last_line: 0,
        }
    }

    fn hash(&self, id: Option<&str>) -> u64 {
        id.map_or(0, |id| self.hasher.hash_one(id).max(1))
    }

    fn links(&self, head: &Head) -> Links {
        let kind = match head.kind {
            Some("message") => Kind::Message,
            Some("compaction") => Kind::Compaction,
            Some("custom_message") => Kind::CustomMessage,
            Some("session") => Kind::Header,
            _ => Kind::Other,
        };
        Links { id: self.hash(head.id.flatten()), parent: self.hash(head.parent_id.flatten()), kind }
    }

    fn says(&self, head: &Head) -> Says {
        Says {
            entry: head.kind != Some("session") && head.id.is_some(),
            has_parent: head.parent_id.is_some(),
            leaf: self.hash(head.active_leaf.unwrap_or(head.id.flatten())),
        }
    }

    /// The id of the record the engine resumes from.
    fn active_leaf(&self) -> u64 {
        let Some((id, says)) = self.leaf.last.filter(|(_, says)| says.has_parent) else { return self.leaf.message };
        let there = |leaf| self.by_id.get(&leaf).is_some_and(|&n| self.places[n as usize].links.kind != Kind::Header);
        if says.leaf == 0 || says.leaf == id || there(says.leaf) { says.leaf } else { self.leaf.own }
    }

    /// The links of one line, or None for a line that holds no JSON object (one still being written, for one).
    fn links_of(&self, line: &[u8]) -> Option<(Links, Says)> {
        if line.trim_ascii_start().first() != Some(&b'{') {
            return None;
        }
        if let Ok(head) = serde_json::from_slice::<Head>(line) {
            return Some((self.links(&head), self.says(&head)));
        }
        // An object all the same, with its number: a key that comes twice, an id with an escape or that is no text.
        let record = serde_json::from_str::<Value>(&String::from_utf8_lossy(line)).ok()?;
        let head = head_of(&record);
        Some((self.links(&head), self.says(&head)))
    }

    /// Reads the file from `end` on. `stop` ends the pass early with an error, and the map is then of no use.
    fn extend(&mut self, path: &Path, file: &File, stop: &AtomicBool) -> Result<(), String> {
        let mut reader = BufReader::with_capacity(256 * 1024, file);
        reader.seek(SeekFrom::Start(self.end)).map_err(|e| failed(path, e))?;
        let mut line = Vec::new();
        // Whether a record took the id of an earlier one, so that links already followed lead elsewhere now.
        let mut relinked = false;
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line).map_err(|e| failed(path, e))?;
            if read == 0 {
                break;
            }
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".to_string());
            }
            let whole = line.last() == Some(&b'\n');
            let found = self.links_of(&line);
            if found.is_none() && !whole {
                break; // still being written: read again from its start
            }
            if let Some((links, says)) = found {
                let number = self.places.len() as u32;
                if links.id != 0 {
                    relinked |= self.by_id.insert(links.id, number).is_some();
                }
                if links.kind == Kind::Message {
                    self.leaf.message = links.id;
                }
                if says.entry {
                    self.leaf.last = Some((links.id, says));
                    if says.leaf == links.id {
                        self.leaf.own = links.id;
                    }
                }
                self.places.push(Place { at: self.end, len: read as u32, links });
                self.last_line = self.hasher.hash_one(&line);
                self.open_end = !whole;
            }
            self.end += read as u64;
        }
        self.follow(relinked);
        Ok(())
    }

    /// Brings the branch to the leaf. It is walked only down to the branch's last tip, unless links before that changed.
    fn follow(&mut self, relinked: bool) {
        let root_found = self.branch.first().is_some_and(|&n| self.by_id.contains_key(&self.places[n as usize].links.parent));
        let tip = self.branch.last().copied().filter(|_| !relinked && !root_found);
        let mut new = Vec::new();
        let mut seen = vec![false; self.places.len()];
        let mut next = self.by_id.get(&self.active_leaf()).copied();
        while let Some(number) = next {
            if Some(number) == tip {
                new.reverse();
                self.branch.append(&mut new);
                return;
            }
            if std::mem::replace(&mut seen[number as usize], true) {
                break;
            }
            new.push(number);
            next = self.by_id.get(&self.places[number as usize].links.parent).copied();
        }
        new.reverse();
        self.branch = new;
    }

    /// Whether `file` is the one this map was made from, only longer: the same file, and its last record where it was.
    fn still_fits(&self, file: &File) -> bool {
        let Some(last) = self.places.last() else { return false };
        let grown_well = |len: u64| len == self.end || (len > self.end && !self.open_end);
        if identity(file) != self.file || !file.metadata().is_ok_and(|m| grown_well(m.len())) {
            return false;
        }
        let mut line = Vec::new();
        read_at(file, last, &mut line).is_ok() && self.hasher.hash_one(&line) == self.last_line
    }
}

fn head_of(record: &Value) -> Head<'_> {
    let text = |key: &str| record.get(key).map(Value::as_str);
    Head { id: text("id"), parent_id: text("parentId"), active_leaf: text("activeLeafId"), kind: text("type").flatten() }
}

fn read_at(mut file: &File, place: &Place, line: &mut Vec<u8>) -> std::io::Result<()> {
    line.resize(place.len as usize, 0);
    file.seek(SeekFrom::Start(place.at))?;
    file.read_exact(line)
}

type Slot = Arc<Mutex<Option<Arc<Map>>>>;

/// The maps kept, the last used first. A slot is held while its journal is read, so two readers of one journal read it
/// once, and readers of others do not wait.
static MAPS: Mutex<Vec<(PathBuf, Slot)>> = Mutex::new(Vec::new());

fn slot(path: &Path) -> Slot {
    let mut maps = MAPS.lock();
    let entry = match maps.iter().position(|(p, _)| p == path) {
        Some(at) => maps.remove(at),
        None => (path.to_path_buf(), Slot::default()),
    };
    let slot = Arc::clone(&entry.1);
    maps.insert(0, entry);
    maps.truncate(KEPT);
    slot
}

/// Calls `reader` with the journal at `path` as it stands now. When the journal is written anew meanwhile, `reader` is
/// called again.
pub fn read<T>(path: &Path, reader: impl Fn(&mut JournalIndex) -> Result<T, Trouble>) -> Result<T, String> {
    for _ in 0..TRIES {
        match reader(&mut JournalIndex::kept(path)?) {
            Ok(done) => return Ok(done),
            Err(Trouble::Failed(message)) => return Err(message),
            Err(Trouble::Moved) => *slot(path).lock() = None,
        }
    }
    Err(format!("{}: the session is being rewritten; try again", path.display()))
}

impl JournalIndex {
    /// Reads the journal once, and keeps nothing for the next reader. `stop` ends the pass early with an error.
    pub fn open(path: &Path, stop: &AtomicBool) -> Result<JournalIndex, String> {
        let file = File::open(path).map_err(|e| failed(path, e))?;
        let mut map = Map::new(&file);
        map.extend(path, &file, stop)?;
        Ok(JournalIndex { file, map: Arc::new(map), line: Vec::new() })
    }

    /// The journal by its kept map: only what was added since the last pass is read.
    fn kept(path: &Path) -> Result<JournalIndex, String> {
        let slot = slot(path);
        let mut kept = slot.lock();
        let file = File::open(path).map_err(|e| failed(path, e))?;
        let mut map = match kept.take().filter(|map| map.still_fits(&file)) {
            Some(map) => map,
            None => Arc::new(Map::new(&file)),
        };
        if file.metadata().map_err(|e| failed(path, e))?.len() > map.end {
            Arc::make_mut(&mut map).extend(path, &file, &AtomicBool::new(false))?;
        }
        *kept = Some(Arc::clone(&map));
        Ok(JournalIndex { file, map, line: Vec::new() })
    }

    pub fn branch(&self) -> &[u32] {
        &self.map.branch
    }

    pub fn kind(&self, number: u32) -> Kind {
        self.map.places.get(number as usize).map_or(Kind::Other, |p| if p.links.kind == Kind::Header { Kind::Other } else { p.links.kind })
    }

    /// The number of the record that has the id `id` (the last one, when there are several).
    pub fn find(&self, id: &str) -> Option<u32> {
        self.map.by_id.get(&self.map.hash(Some(id))).copied()
    }

    /// The line of record `number`, as it stands in the file.
    pub fn line(&mut self, number: u32) -> Result<Cow<'_, str>, String> {
        let place = self.map.places.get(number as usize).ok_or("no such record")?;
        read_at(&self.file, place, &mut self.line).map_err(|e| format!("cannot read the journal: {e}"))?;
        Ok(String::from_utf8_lossy(&self.line))
    }

    /// Record `number`; None when its line is an object that cannot be read as a value (half a surrogate pair).
    pub fn record(&mut self, number: u32) -> Result<Option<Value>, Trouble> {
        self.load(number)?;
        match serde_json::from_str::<Value>(String::from_utf8_lossy(&self.line).trim()) {
            Ok(record) if self.map.links(&head_of(&record)) == self.map.places[number as usize].links => Ok(Some(record)),
            Ok(_) => Err(Trouble::Moved),
            Err(_) => self.is_linked(number).map(|()| None),
        }
    }

    /// Whether record `number` still is what the map says, for a reader that only passes over it.
    pub fn check(&mut self, number: u32) -> Result<(), Trouble> {
        self.load(number)?;
        self.is_linked(number)
    }

    fn is_linked(&self, number: u32) -> Result<(), Trouble> {
        let fits = self.map.links_of(&self.line).map(|(links, _)| links) == Some(self.map.places[number as usize].links);
        fits.then_some(()).ok_or(Trouble::Moved)
    }

    fn load(&mut self, number: u32) -> Result<(), Trouble> {
        let place = self.map.places.get(number as usize).ok_or(Trouble::Moved)?;
        read_at(&self.file, place, &mut self.line).map_err(|e| match e.kind() {
            ErrorKind::UnexpectedEof => Trouble::Moved,
            _ => Trouble::Failed(format!("cannot read the journal: {e}")),
        })
    }
}
