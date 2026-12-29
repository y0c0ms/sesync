//! Session management: list, delete and rename. Ported from daemon/hs_manage.py.
//! Every file operation is limited to the session roots, every operation holds
//! the conversation lock, and deleting removes only the picked session.

use crate::harness::{self, Kind, Location, Locations, Tools};
use crate::lock::{with_claim, ClaimOutcome};
use crate::state::State;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const MAX_TITLE_CHARS: usize = 80;

/// Where the TUI finds and edits conversations: every harness's location, plus the user's home
/// and the converter (some harnesses rename through it).
pub struct Roots {
    pub locations: Locations,
    pub home: PathBuf,
    pub sesync_conv: PathBuf,
}

impl Roots {
    /// Every harness under `dir/<id>`: `dir/omp/sessions/...`, `dir/claude/projects/...`, a store
    /// harness's database at `dir/<id>/<id>.db`. The layout sandboxes and tests use; no
    /// environment variable is read.
    pub fn under(dir: &Path, sesync_conv: PathBuf) -> Roots {
        let mut locations = Locations::default();
        for h in harness::ALL {
            let root = match h.kind() {
                Kind::Files => dir.join(h.id()),
                Kind::Store => dir.join(h.id()).join(format!("{}.db", h.id())),
            };
            locations.set(h.id(), Location { root, cli: None });
        }
        Roots { locations, home: dir.to_path_buf(), sesync_conv }
    }

    /// True only when `path` resolves inside a file harness's conversation folder.
    pub fn contains(&self, path: &Path) -> bool {
        self.locations.owns(path)
    }

    fn tools(&self) -> Tools<'_> {
        Tools { home: &self.home, sesync_conv: &self.sesync_conv }
    }
}

#[derive(Debug, Clone)]
pub struct Group {
    pub fmt: String,
    pub key: String,
    pub title: String,
    pub mirrors: Vec<(String, String)>,
    /// Recorded in state but no longer on disk. Its mirrors can still be deleted.
    pub orphan: bool,
    /// Subagent transcripts of this session, read-only: shown, never synced or deleted.
    pub subagents: Vec<String>,
    /// Last activity, seconds since the epoch; the list is sorted newest first.
    pub updated: f64,
}

impl Group {
    pub fn file(fmt: &str, key: String, title: &str) -> Group {
        Group { fmt: fmt.into(), key, title: title.into(), mirrors: Vec::new(), orphan: false,
                subagents: Vec::new(), updated: 0.0 }
    }
    pub fn add_mirror(&mut self, target: &str, path: String) {
        self.mirrors.push((target.into(), path));
    }
}

/// Trim and check a new name: 1 to 80 characters, no control characters.
pub fn validate_title(title: &str) -> Result<String, String> {
    let t = title.trim();
    if t.is_empty() {
        return Err("title is empty".into());
    }
    if t.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err("title contains control characters".into());
    }
    if t.chars().count() > MAX_TITLE_CHARS {
        return Err(format!("title is longer than {MAX_TITLE_CHARS} characters"));
    }
    Ok(t.to_string())
}

/// Titles are read from file contents, and the TUI re-lists every few seconds. The cache
/// keeps an unchanged file (same size and mtime) from being read again; a changed one is
/// re-read, so a rename made in the harness shows up without a restart. The TUI saves it
/// (`save`, `load`) so the next start reads only the files that changed since.
#[derive(Default)]
pub struct TitleCache {
    entries: HashMap<String, (u64, u128, String)>,
    dirty: bool,
}

/// The title cache's format. A bump discards the previous run's names, which are read again (the
/// worker reads every changed or unknown row): a title read by an older rule must not stay on
/// screen for a file that has not changed since. Bumped to 2 when the journal title rule began
/// skipping markup, so a row named `<attachment>` by the older rule is read again; to 3 when a
/// turn that is only a pasted block began naming its session, so a row left "untitled" by the
/// older rule is read again.
const TITLE_CACHE_VERSION: u64 = 3;

/// One title read from a conversation, with the stamp the file had when it was read.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleRead {
    pub key: String,
    pub len: u64,
    pub ns: u128,
    pub title: String,
}

/// The stamp a title is cached under: everything the harness reads the title from.
fn title_stamp(path: &str, fmt: &str) -> Option<(u64, u128)> {
    let p = Path::new(path);
    harness::get(fmt).map_or_else(|| harness::stat(p), |h| h.title_stamp(p))
}

/// Read one conversation's title as the list shows it ("untitled" when the harness finds none).
/// None when the conversation is gone. This opens the file; the TUI calls it off its own thread.
pub fn read_title(path: &str, fmt: &str) -> Option<TitleRead> {
    let (len, ns) = title_stamp(path, fmt)?;
    let title = harness::get(fmt).map(|h| h.title(Path::new(path))).filter(|t| !t.is_empty())
        .unwrap_or_else(|| "untitled".into());
    Some(TitleRead { key: path.to_string(), len, ns, title })
}

impl TitleCache {
    fn title(&mut self, path: &str, fmt: &str) -> String {
        if let Some(title) = self.known(path, fmt) {
            return title;
        }
        match read_title(path, fmt) {
            Some(read) => {
                let title = read.title.clone();
                self.put(read);
                title
            }
            None => "untitled".into(),
        }
    }

    /// The cached title when the file has not changed since it was read. Looks at the file's
    /// size and change time only, never its contents.
    fn known(&self, path: &str, fmt: &str) -> Option<String> {
        let (len, ns, title) = self.entries.get(path)?;
        (title_stamp(path, fmt) == Some((*len, *ns))).then(|| title.clone())
    }

    /// The last title read for this file, current or not.
    fn last(&self, path: &str) -> Option<String> {
        self.entries.get(path).map(|(_, _, t)| t.clone())
    }

    /// Keep a title read elsewhere (the TUI's title worker).
    pub fn put(&mut self, read: TitleRead) {
        self.entries.insert(read.key, (read.len, read.ns, read.title));
        self.dirty = true;
    }

    /// Drop the files that are no longer listed, so the saved cache does not grow forever.
    fn retain(&mut self, listed: &std::collections::HashSet<String>) {
        let before = self.entries.len();
        self.entries.retain(|k, _| listed.contains(k));
        self.dirty |= self.entries.len() != before;
    }

    /// Whether there is something to save.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The cache a previous run saved. A missing or unreadable file is an empty cache: every
    /// title is read again, nothing is lost.
    pub fn load(path: &Path) -> TitleCache {
        let mut cache = TitleCache::default();
        let Ok(text) = std::fs::read_to_string(path) else { return cache };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return cache };
        if v.get("version").and_then(serde_json::Value::as_u64) != Some(TITLE_CACHE_VERSION) {
            return cache;
        }
        for (key, e) in v.get("titles").and_then(serde_json::Value::as_object).into_iter().flatten() {
            let len = e.get("len").and_then(serde_json::Value::as_u64);
            let ns = e.get("ns").and_then(serde_json::Value::as_str).and_then(|s| s.parse::<u128>().ok());
            let title = e.get("title").and_then(serde_json::Value::as_str);
            if let (Some(len), Some(ns), Some(title)) = (len, ns, title) {
                cache.entries.insert(key.clone(), (len, ns, title.to_string()));
            }
        }
        cache
    }

    /// Write the cache for the next run: a temporary file renamed into place, so a crash leaves
    /// the old cache or the new one, never half of one.
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        let titles: serde_json::Map<String, serde_json::Value> = self.entries.iter()
            .map(|(k, (len, ns, title))| (k.clone(), serde_json::json!({"len": len, "ns": ns.to_string(), "title": title})))
            .collect();
        let body = serde_json::json!({"version": TITLE_CACHE_VERSION, "titles": titles});
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&body)?)?;
        std::fs::rename(&tmp, path)?;
        self.dirty = false;
        Ok(())
    }
}

/// Each store harness's rows as the last listing read them, kept while the store's `Harness::rows_stamp` holds. A
/// store that has not changed is not opened again: opening a WAL database writes its shared-memory index. A caller
/// that lists often keeps one; a caller that lists once takes the default and reads every store.
#[derive(Default)]
pub struct StoreRows {
    kept: HashMap<&'static str, (String, Vec<harness::Row>)>,
}

impl StoreRows {
    pub fn rows(&mut self, h: &dyn harness::Harness, loc: &Location) -> Vec<harness::Row> {
        let Some(stamp) = h.rows_stamp(loc) else { return h.rows(loc) };
        if let Some((kept, rows)) = self.kept.get(h.id()) {
            if *kept == stamp {
                return rows.clone();
            }
        }
        let rows = h.rows(loc);
        self.kept.insert(h.id(), (stamp, rows.clone()));
        rows
    }
}

/// Every source on disk, with the mirrors recorded for it in state. Mirror files
/// are never listed as sources. A source only in state (no file on disk) is kept
/// as an orphan so it can still be cleaned up.
pub fn list_groups(roots: &Roots, state: &State) -> Vec<Group> {
    list_groups_cached(roots, state, &mut TitleCache::default())
}

/// The same list, reusing titles already read for unchanged files. Callers that list once can
/// use [`list_groups`]. Reads the title of every changed file before it returns.
pub fn list_groups_cached(roots: &Roots, state: &State, cache: &mut TitleCache) -> Vec<Group> {
    list_groups_with(roots, state, cache, None, &mut StoreRows::default())
}

/// The same list, reusing the titles in `cache` and the store rows in `stores` for stores that have not changed.
pub fn list_groups_kept(roots: &Roots, state: &State, cache: &mut TitleCache, stores: &mut StoreRows) -> Vec<Group> {
    list_groups_with(roots, state, cache, None, stores)
}

/// The same list without opening any conversation: a title comes from the cache when the file is
/// unchanged, else the last title read, else the one the daemon recorded, else "untitled". The
/// conversations whose title still has to be read come back as (key, harness), for a worker.
pub fn list_groups_deferred(roots: &Roots, state: &State, cache: &mut TitleCache) -> (Vec<Group>, Vec<(String, String)>) {
    let mut wanted = Vec::new();
    let groups = list_groups_with(roots, state, cache, Some(&mut wanted), &mut StoreRows::default());
    (groups, wanted)
}

fn list_groups_with(
    roots: &Roots,
    state: &State,
    cache: &mut TitleCache,
    mut wanted: Option<&mut Vec<(String, String)>>,
    stores: &mut StoreRows,
) -> Vec<Group> {
    let mut by_key: std::collections::BTreeMap<String, Group> = std::collections::BTreeMap::new();

    // Files on disk, every file harness's conversations.
    let mut on_disk: Vec<(String, &str)> = Vec::new();
    for h in harness::ALL.iter().filter(|h| h.kind() == Kind::Files) {
        for p in h.sessions(roots.locations.of(h.id())) {
            on_disk.push((p.display().to_string(), h.id()));
        }
    }
    // A copy sesync keeps is shown under its source, never as a session of its own: a row for it
    // would let the user pick targets for a mirror, which makes it a source of its own copies.
    let recorded = state.mirror_paths();
    let mut listed = std::collections::HashSet::new();
    for (key, fmt) in on_disk {
        if state.mirror_keys.contains(&key) || recorded.contains(&key) {
            continue;
        }
        let title = match wanted.as_deref_mut() {
            None => cache.title(&key, fmt),
            Some(wanted) => cache.known(&key, fmt).unwrap_or_else(|| {
                wanted.push((key.clone(), fmt.to_string()));
                cache.last(&key)
                    .or_else(|| state.sources.get(&key).map(|s| s.title.clone()).filter(|t| !t.is_empty()))
                    .unwrap_or_else(|| "untitled".into())
            }),
        };
        listed.insert(key.clone());
        let mut g = Group::file(fmt, key.clone(), &title);
        g.updated = crate::mirror::copy_mtime(fmt, Path::new(&key));
        by_key.insert(key.clone(), g);
    }
    cache.retain(&listed);

    // A store harness's sessions are rows in its database, not files: each store is read once,
    // and a recorded session there is missing only when the store no longer lists it. A store that
    // listed nothing was not read (absent or locked), so none of its sessions is called missing.
    let mut in_store: HashMap<&str, std::collections::HashSet<String>> = HashMap::new();
    for h in harness::ALL.iter().filter(|h| h.kind() == Kind::Store) {
        in_store.insert(h.id(), stores.rows(*h, roots.locations.of(h.id())).into_iter().map(|r| r.id).collect());
    }

    // Sources recorded in state, with their mirrors. Keep orphans too.
    for (key, src) in &state.sources {
        if state.mirror_keys.contains(key) || state.is_recorded_mirror(key) {
            continue;
        }
        let g = by_key.entry(key.clone()).or_insert_with(|| {
            // The name the daemon recorded, else "untitled": never a file name or a store id.
            let name = if src.title.is_empty() { "untitled".to_string() } else { src.title.clone() };
            let mut g = Group::file(&src.fmt, key.clone(), &name);
            // Not among the files on disk, nor in its store: keep it, flagged as an orphan.
            g.orphan = match in_store.get(src.fmt.as_str()) {
                Some(ids) => !ids.is_empty() && !ids.contains(key),
                None => true,
            };
            g
        });
        g.updated = g.updated.max(src.last_seen_change);
        for (t, m) in &src.mirrors {
            g.add_mirror(t, m.path.clone());
        }
    }
    // Attach each session's recorded subagent transcripts, read-only.
    for (key, g) in by_key.iter_mut() {
        if let Some(subs) = state.subagents.get(&session_id_of(key)) {
            g.subagents = subs.clone();
        }
    }
    let mut out: Vec<Group> = by_key.into_values().collect();
    out.sort_by(|a, b| b.updated.total_cmp(&a.updated).then_with(|| a.key.cmp(&b.key)));
    out
}

/// The session id a source file belongs to: the uuid in its name (omp/Pi or Claude), the stem
/// of an Antigravity `<id>.db`, or the file stem for anything else. Subagent lists are keyed by
/// this id. The session id a group is marked and pushed under. Shared so every part names a
/// session the same way.
pub fn session_id_of(key: &str) -> String {
    let name = file_name(key);
    let stem = strip_session_ext(&name);
    if let Some((_, id)) = stem.rsplit_once('_') {
        if id.len() == 36 {
            return id.to_string();
        }
    }
    stem.to_string()
}

/// A session file name without its extension: `.jsonl` journals and transcripts, `.db`
/// Antigravity conversations.
fn strip_session_ext(name: &str) -> &str {
    name.strip_suffix(".jsonl").or_else(|| name.strip_suffix(".db")).unwrap_or(name)
}

fn file_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.into())
}

/// Delete a source and its mirrors. Refused if the source or any mirror is outside
/// the roots. Returns a log of what was removed, mirrors first.
pub fn delete_group(roots: &Roots, g: &Group, lock_dir: &Path, sesync_lock: &Path) -> Result<Vec<String>, String> {
    // The claim is held during a turn only, so an agent that sits idle on this session is found by its command line.
    let running = [g.key.clone(), session_id_of(&g.key)].iter().find_map(|ident| crate::bridge::herdr::agent_running(ident));
    if let Some(pid) = running {
        return Err(format!("an agent is running this session (pid {pid}); quit it first"));
    }
    match delete_group_keeping(roots, g, lock_dir, sesync_lock, |_| Ok(())) {
        ClaimOutcome::Skipped(h) => Err(format!("conversation is in use by {h}; try again when its turn ends")),
        ClaimOutcome::Failed(e) => Err(format!("lock tool failed, nothing was changed: {e}")),
        ClaimOutcome::Ran(r) => r,
    }
}

/// `delete_group` with the claim's outcome kept apart from the removal's, so a caller can tell a conversation another
/// holder has (`Skipped`) from a removal that failed. `keep` runs under the claim on the source's path, before anything is
/// removed: an error from it removes nothing, so a copy kept there is complete before the original goes.
pub fn delete_group_keeping(
    roots: &Roots,
    g: &Group,
    lock_dir: &Path,
    sesync_lock: &Path,
    keep: impl FnOnce(&Path) -> Result<(), String>,
) -> ClaimOutcome<Result<Vec<String>, String>> {
    let src = PathBuf::from(&g.key);
    if !roots.contains(&src) {
        return ClaimOutcome::Ran(Err(format!("source outside session roots, not deleting: {}", src.display())));
    }
    // Only the picked session is removed. Mirror copies in other harnesses are never touched here;
    // `sesync mirrors` handles those, and only when that loses nothing.
    let conv = conversation_id(&g.key);
    with_claim(sesync_lock, Some(lock_dir), &conv, "tui", std::process::id(), &g.key, || {
        keep(&src)?;
        let mut log = Vec::new();
        // Every file of the session: an Antigravity conversation is its database and its WAL.
        crate::mirror::remove_copy(&g.fmt, &src).map_err(|e| e.to_string())?;
        log.push(format!("source {}", g.key));
        Ok::<Vec<String>, String>(log)
    })
}

/// Rename a source by rewriting only its title record. Refused outside the roots.
pub fn rename_group(roots: &Roots, g: &Group, title: &str, lock_dir: &Path, sesync_lock: &Path) -> Result<String, String> {
    rename_group_noted(roots, g, title, lock_dir, sesync_lock).map(|(saved, _)| saved)
}

/// As `rename_group`, plus a note for the user when the new name is saved but shows only later:
/// an Antigravity rename made while agy runs applies when agy restarts.
pub fn rename_group_noted(roots: &Roots, g: &Group, title: &str, lock_dir: &Path, sesync_lock: &Path) -> Result<(String, Option<String>), String> {
    let new = validate_title(title)?;
    let h = harness::get(&g.fmt).ok_or_else(|| format!("no harness named '{}'", g.fmt))?;
    // A store harness's conversation has no file: its name lives in the harness's own store and
    // is changed through it, so it is never "on disk" or under a folder.
    if h.kind() == Kind::Files {
        if g.orphan {
            return Err("source is not on disk; nothing to rename".into());
        }
        let path = PathBuf::from(&g.key);
        if !roots.contains(&path) {
            return Err(format!("source outside session roots, not renaming: {}", path.display()));
        }
    }
    let conv = conversation_id(&g.key);
    let outcome = with_claim(sesync_lock, Some(lock_dir), &conv, "tui", std::process::id(), &g.key, || {
        h.rename(roots.locations.of(&g.fmt), &roots.tools(), &g.key, &new)
    });
    match outcome {
        ClaimOutcome::Skipped(holder) => Err(format!("conversation is in use by {holder}")),
        ClaimOutcome::Failed(e) => Err(format!("lock tool failed, nothing was changed: {e}")),
        ClaimOutcome::Ran(r) => r.map(|note| (new, note)),
    }
}

pub fn conversation_id(key: &str) -> String {
    let name = file_name(key);
    let stem = strip_session_ext(&name);
    stem.rsplit('_').next().unwrap_or(stem).to_string()
}
