//! Sessions as the phone sees them. A conversation is one sesync session (its parent) with the
//! mirror copies sesync keeps of it in other harnesses. Conversations are built from the same listing
//! the TUI uses (`manage::list_groups`), read-only. Nothing is written, and the daemon's save-time
//! steps are not run, so a session the TUI hides only in memory may show here until the daemon next
//! saves the state.

use crate::archive_store;
use crate::harness::{self, Kind};
use crate::lock::ClaimOutcome;
use crate::manage::{self, Roots, StoreRows, TitleCache};
use crate::state::State;
use super::turns::LockTools;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One session, as a group in a project.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// The harness id: `omp`, `claude`, and so on.
    pub harness: String,
    pub title: String,
    /// Seconds since the epoch; 0 when unknown.
    pub updated: f64,
}

/// The sessions of one project directory, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    /// The project directory. Empty for sessions whose harness records no directory.
    pub dir: String,
    /// Newest first.
    pub sessions: Vec<Session>,
}

impl Project {
    pub fn newest(&self) -> f64 {
        self.sessions.first().map_or(0.0, |s| s.updated)
    }
}

/// One sesync conversation: the parent session and what the phone needs to open it.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    /// The parent session's harness id.
    pub harness: String,
    /// The parent session's key: its file path, or a store's session id. Stable across listings, so
    /// the worktree id derived from it is too.
    pub key: String,
    pub title: String,
    /// The project directory. Empty when the harness records none.
    pub dir: String,
    /// Seconds since the epoch; 0 when unknown.
    pub updated: f64,
    /// Every session identifier a herdr pane runs for this conversation: the parent's, then each
    /// mirror's. A pane runs the conversation when one of its foreground arguments carries one.
    pub idents: Vec<String>,
}

impl Conversation {
    /// The repo this conversation groups under: the same id `repo.list` reports for its directory.
    pub fn repo_id(&self) -> String {
        repo_id(&self.dir)
    }

    /// The id the phone names a session by in `session.resume`, `session.delete` and `session.mirror.*`: the
    /// conversation half of its worktree id.
    pub fn conversation_id(&self) -> String {
        conversation_id(&self.harness, &self.key)
    }

    /// The worktree id the phone uses: `<repo id>::<conversation id>`. Both halves are hashes, so the
    /// id never carries path characters a route or a URL would have to escape, and the conversation
    /// half is the same for as long as the parent session's key is.
    pub fn worktree_id(&self) -> String {
        format!("{}::{}", self.repo_id(), conversation_id(&self.harness, &self.key))
    }

    /// The id sesync-lock keys this conversation's claim by: the same id the TUI and the daemon
    /// claim under (`manage::conversation_id`), so a phone turn excludes them and they exclude it.
    pub fn lock_id(&self) -> String {
        crate::manage::conversation_id(&self.key)
    }
}

/// A stable id for a project directory. Hashed, so an id never carries path characters.
pub fn repo_id(dir: &str) -> String {
    format!("sesync-{}", hex16(dir.as_bytes()))
}

/// A stable id for a conversation, from its parent's harness and key.
pub fn conversation_id(harness: &str, key: &str) -> String {
    format!("conv-{}", hex16(format!("{harness}\0{key}").as_bytes()))
}

/// A stable id for a pane that no conversation claims and that has no known folder, from its herdr terminal id.
pub fn pane_id(terminal_id: &str) -> String {
    format!("pane-{}", hex16(terminal_id.as_bytes()))
}

fn hex16(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(bytes).iter().take(8).flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]).map(char::from).collect()
}

/// Anything that can list conversations. The server holds one behind an `Arc`, so a test can serve a
/// fixed list and the CLI can serve the real one.
pub trait Catalog: Send + Sync {
    /// Every conversation the phone can open, newest first.
    fn conversations(&self) -> Result<Vec<Conversation>, String>;

    /// The same conversations grouped by project directory, for `repo.list`.
    fn projects(&self) -> Result<Vec<Project>, String> {
        Ok(group_by_dir(self.conversations()?))
    }

    /// A stamp that changes whenever the conversation's stored content does, read without converting it: a
    /// file's size and change time, or a store's own counts for the session. None when the source cannot be read.
    fn source_stamp(&self, _conv: &Conversation) -> Option<String> {
        None
    }

    /// The conversation as a canonical journal, converted into `scratch` by its harness's converter. The file
    /// it returns is the caller's to keep or remove.
    fn canonical_journal(&self, conv: &Conversation, _scratch: &Path) -> Result<PathBuf, String> {
        Err(format!("cannot convert a '{}' session here", conv.harness))
    }

    /// The harnesses this machine can mirror a session into: the installed ones, in `harness::ALL` order.
    fn installed_targets(&self) -> Vec<String> {
        Vec::new()
    }

    /// The harnesses the conversation's mirror choice names.
    fn chosen_targets(&self, _conv: &Conversation) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }

    /// Record the conversation's mirror choice: the daemon writes its copies on its next pass.
    fn set_chosen_targets(&self, _conv: &Conversation, _targets: &[String]) -> Result<(), String> {
        Err("this catalog cannot record a mirror choice".into())
    }

    /// Give the conversation another title, in its own source, as the TUI's rename does. Returns the title saved, and a
    /// note for the user when it shows only later.
    fn rename_session(&self, _conv: &Conversation, _title: &str, _locks: &LockTools) -> Result<(String, Option<String>), String> {
        Err("this catalog cannot rename a session".into())
    }

    /// Delete the conversation's session file and its side files. With `archive`, a verified copy of each is kept
    /// first, under the state's archive; nothing is removed when that copy fails.
    fn remove_session(&self, _conv: &Conversation, _archive: bool, _locks: &LockTools) -> Result<SessionRemoval, RemoveError> {
        Err(RemoveError::Refused("this catalog cannot delete a session".into()))
    }
}

/// What `Catalog::remove_session` removed.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRemoval {
    /// What was removed, as `manage::delete_group` logs it.
    pub removed: Vec<String>,
    /// The folder the archived copies are in; None when the session was deleted without an archive.
    pub archived_to: Option<PathBuf>,
}

/// Why `Catalog::remove_session` changed nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoveError {
    /// Another holder has the conversation (a turn, another TUI's action): it is not touched.
    Locked(String),
    /// Refused or failed before the removal: the reason.
    Refused(String),
}

/// The real catalog: the saved sesync state plus the harness stores under `roots`. What a build reads that does not
/// change between builds is kept: the titles, by file size and change time (`manage::TitleCache`), and each store's
/// rows, while its files do not change (`manage::StoreRows`). So a build re-reads only what moved.
pub struct StateCatalog {
    pub roots: Roots,
    pub state_file: PathBuf,
    titles: Mutex<TitleCache>,
    stores: Mutex<StoreRows>,
    /// Each file conversation's project directory, read from its head, with the file's size and change time then.
    dirs: Mutex<HashMap<String, (u64, u128, String)>>,
}

impl StateCatalog {
    pub fn new(roots: Roots, state_file: PathBuf) -> StateCatalog {
        StateCatalog {
            roots,
            state_file,
            titles: Mutex::new(TitleCache::default()),
            stores: Mutex::new(StoreRows::default()),
            dirs: Mutex::new(HashMap::new()),
        }
    }
}

impl Catalog for StateCatalog {
    fn conversations(&self) -> Result<Vec<Conversation>, String> {
        let state = State::load(&self.state_file)
            .map_err(|e| format!("cannot read the sesync state: {e}"))?;
        let groups = {
            let (mut titles, mut stores) = (self.titles.lock(), self.stores.lock());
            manage::list_groups_kept(&self.roots, &state, &mut titles, &mut stores)
        };
        let store_dirs = self.store_directories(&mut self.stores.lock());
        let mut out = Vec::new();
        for g in groups.into_iter().filter(|g| !g.orphan) {
            let dir = match harness::get(&g.fmt) {
                Some(h) if h.kind() == Kind::Files => self.dir_of(h, &g.key),
                Some(_) => store_dirs.get(&(g.fmt.clone(), g.key.clone())).cloned().unwrap_or_default(),
                None => String::new(),
            };
            let mut idents = Vec::new();
            if let Some(ident) = self.ident(&g.fmt, &g.key) {
                idents.push(ident);
            }
            for (target, path) in &g.mirrors {
                if let Some(ident) = self.ident(target, path) {
                    idents.push(ident);
                }
            }
            out.push(Conversation { harness: g.fmt, key: g.key, title: g.title, dir, updated: g.updated, idents });
        }
        out.sort_by(|a, b| b.updated.total_cmp(&a.updated).then_with(|| a.key.cmp(&b.key)));
        let listed: std::collections::HashSet<&str> = out.iter().map(|c| c.key.as_str()).collect();
        self.dirs.lock().retain(|key, _| listed.contains(key.as_str()));
        Ok(out)
    }

    fn source_stamp(&self, conv: &Conversation) -> Option<String> {
        let h = harness::get(&conv.harness)?;
        match h.kind() {
            Kind::Files => harness::stat(Path::new(&conv.key)).map(|(len, nanos)| format!("{len}:{nanos}")),
            Kind::Store => h.fingerprint(self.roots.locations.of(&conv.harness), &conv.key),
        }
    }

    fn canonical_journal(&self, conv: &Conversation, scratch: &Path) -> Result<PathBuf, String> {
        let h = harness::get(&conv.harness).ok_or_else(|| format!("no converter for a '{}' session", conv.harness))?;
        let tools = harness::Tools { home: &self.roots.home, sesync_conv: &self.roots.sesync_conv };
        h.to_journal(self.roots.locations.of(&conv.harness), &tools, &conv.key, scratch)?
            .ok_or_else(|| format!("a '{}' session is already a canonical journal", conv.harness))
    }

    fn installed_targets(&self) -> Vec<String> {
        harness::ALL
            .iter()
            .filter(|h| h.present(self.roots.locations.of(h.id())))
            .map(|h| h.id().to_string())
            .collect()
    }

    fn chosen_targets(&self, conv: &Conversation) -> Result<BTreeSet<String>, String> {
        let state = State::load(&self.state_file).map_err(|e| format!("cannot read the sesync state: {e}"))?;
        Ok(state.sources.get(&conv.key).map(|s| s.chosen_targets.clone()).unwrap_or_default())
    }

    fn set_chosen_targets(&self, conv: &Conversation, targets: &[String]) -> Result<(), String> {
        let mut state = State::load(&self.state_file).map_err(|e| format!("cannot read the sesync state: {e}"))?;
        state.choose_targets(&conv.harness, &conv.key, targets);
        state.save_user(&self.state_file).map_err(|e| format!("cannot save the sesync state: {e}"))
    }

    fn rename_session(&self, conv: &Conversation, title: &str, locks: &LockTools) -> Result<(String, Option<String>), String> {
        let mut group = manage::Group::file(&conv.harness, conv.key.clone(), &conv.title);
        // A store's session has no file, and its rename asks for none.
        group.orphan = harness::get(&conv.harness).is_some_and(|h| h.kind() == Kind::Files) && !Path::new(&conv.key).is_file();
        manage::rename_group_noted(&self.roots, &group, title, &locks.lock_dir, &locks.sesync_lock)
    }

    fn remove_session(&self, conv: &Conversation, archive: bool, locks: &LockTools) -> Result<SessionRemoval, RemoveError> {
        let h = harness::get(&conv.harness).ok_or_else(|| RemoveError::Refused(format!("no harness named '{}'", conv.harness)))?;
        if h.kind() == Kind::Store {
            return Err(RemoveError::Refused(format!("a {} session lives in its harness's store; delete it there", conv.harness)));
        }
        let group = manage::Group::file(&conv.harness, conv.key.clone(), &conv.title);
        let archive_dir = self.archive_dir();
        let mut archived_to = None;
        let outcome = manage::delete_group_keeping(&self.roots, &group, &locks.lock_dir, &locks.sesync_lock, |src| {
            if archive {
                archived_to = Some(archive_session(&archive_dir, &conv.conversation_id(), &conv.harness, src)?);
            }
            Ok(())
        });
        match outcome {
            ClaimOutcome::Skipped(holder) => Err(RemoveError::Locked(format!("conversation is in use by {holder}; try again when its turn ends"))),
            ClaimOutcome::Failed(e) => Err(RemoveError::Refused(format!("lock tool failed, nothing was changed: {e}"))),
            ClaimOutcome::Ran(Err(e)) => Err(RemoveError::Refused(e)),
            ClaimOutcome::Ran(Ok(removed)) => {
                self.record_deleted(&conv.key);
                Ok(SessionRemoval { removed, archived_to })
            }
        }
    }
}

/// Keeps a verified copy of every file a session's removal takes (`mirror::copy_files` and the harness's side files)
/// under `archive/<parent>/`, before any is removed. Returns that folder. A file that is already gone is skipped; an
/// error keeps nothing removed.
fn archive_session(archive: &Path, parent: &str, fmt: &str, src: &Path) -> Result<PathBuf, String> {
    let mut files = crate::mirror::copy_files(fmt, src);
    if let Some(h) = harness::get(fmt) {
        files.extend(h.side_files(src));
    }
    let mut kept_any = false;
    for file in files {
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot read {} to archive it: {e}", file.display())),
        };
        let name = file.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("no file name to archive {}", file.display()))?;
        archive_store::keep_before_replace(archive, parent, name, &bytes)?;
        kept_any = true;
    }
    if !kept_any {
        return Err(format!("nothing to archive: {} is not on disk", src.display()));
    }
    Ok(archive.join(parent))
}

impl StateCatalog {
    /// The folder archived copies go in: the state's `archive` folder, as the TUI's and the daemon's are.
    fn archive_dir(&self) -> PathBuf {
        self.state_file.with_file_name("archive")
    }

    /// Records a deletion in the state file, as the TUI does, so the daemon releases the session's record on its
    /// next pass. A failure is logged: the file is already gone, and the daemon also finds it missing.
    fn record_deleted(&self, key: &str) {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let saved = State::load(&self.state_file).and_then(|mut st| {
            st.deleted.insert(key.to_string(), now);
            st.forget_deleted(now);
            st.save_user(&self.state_file)
        });
        if let Err(e) = saved {
            eprintln!("bridge: {key} was deleted, but its state record was not saved: {e}");
        }
    }

    /// The project directory a file conversation records. Read from the file's head only when the file changed since
    /// it was last read: its size or change time moved.
    fn dir_of(&self, h: &dyn harness::Harness, key: &str) -> String {
        let stamp = harness::stat(Path::new(key));
        let mut dirs = self.dirs.lock();
        if let Some((len, ns)) = stamp {
            if let Some((kept_len, kept_ns, dir)) = dirs.get(key) {
                if (*kept_len, *kept_ns) == (len, ns) {
                    return dir.clone();
                }
            }
        }
        let dir = h.cwd(Path::new(key)).unwrap_or_default();
        if let Some((len, ns)) = stamp {
            dirs.insert(key.to_string(), (len, ns, dir.clone()));
        }
        dir
    }

    /// Each store harness's session id to its project directory, from one read per store.
    fn store_directories(&self, stores: &mut StoreRows) -> HashMap<(String, String), String> {
        let mut dirs = HashMap::new();
        for h in harness::ALL.iter().filter(|h| h.kind() == Kind::Store) {
            for row in stores.rows(*h, self.roots.locations.of(h.id())) {
                dirs.insert((h.id().to_string(), row.id), row.directory);
            }
        }
        dirs
    }

    /// The identifier a herdr pane's resume command carries for this session: the last argument, as
    /// `herdr_open::plan` names it. None when the harness cannot resume the session.
    fn ident(&self, fmt: &str, key: &str) -> Option<String> {
        let argv = harness::get(fmt)?.resume_argv(self.roots.locations.of(fmt), key).ok()?;
        argv.last().filter(|ident| !ident.is_empty()).cloned()
    }
}

/// Group conversations by their directory, newest project first. Each project lists its sessions
/// newest first.
pub fn group_by_dir(conversations: Vec<Conversation>) -> Vec<Project> {
    let mut by_dir: BTreeMap<String, Vec<Session>> = BTreeMap::new();
    for c in conversations {
        by_dir.entry(c.dir).or_default().push(Session { harness: c.harness, title: c.title, updated: c.updated });
    }
    let mut projects: Vec<Project> = by_dir
        .into_iter()
        .map(|(dir, mut sessions)| {
            sessions.sort_by(|a, b| b.updated.total_cmp(&a.updated).then_with(|| a.title.cmp(&b.title)));
            Project { dir, sessions }
        })
        .collect();
    projects.sort_by(|a, b| b.newest().total_cmp(&a.newest()).then_with(|| a.dir.cmp(&b.dir)));
    projects
}

/// The name shown for a project: its last path component, or a plain label for sessions whose
/// harness records no directory.
pub fn project_name(dir: &str) -> String {
    if dir.is_empty() {
        return "no project directory".into();
    }
    Path::new(dir).file_name().map_or_else(|| dir.to_string(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(harness: &str, key: &str, dir: &str, updated: f64) -> Conversation {
        Conversation {
            harness: harness.into(),
            key: key.into(),
            title: key.rsplit('/').next().unwrap_or(key).into(),
            dir: dir.into(),
            updated,
            idents: vec![key.into()],
        }
    }

    #[test]
    fn conversations_group_by_directory_newest_first() {
        let projects = group_by_dir(vec![
            conv("omp", "/x/old", "/work/a", 10.0),
            conv("opencode", "ses_new", "/work/b", 30.0),
            conv("claude", "/x/mid", "/work/b", 20.0),
            conv("omp", "/x/none", "", 5.0),
        ]);
        assert_eq!(projects.len(), 3);
        assert_eq!(projects[0].dir, "/work/b");
        assert_eq!(projects[0].sessions[0].title, "ses_new");
        assert_eq!(projects[0].sessions[1].harness, "claude");
        assert_eq!(projects[1].dir, "/work/a");
        assert_eq!(projects[2].dir, "");
    }

    #[test]
    fn a_conversation_id_is_stable_and_keyed_by_the_parent_session() {
        let a = conv("omp", "/x/one.jsonl", "/work/a", 1.0);
        let moved_listing = Conversation { updated: 99.0, title: "renamed".into(), ..a.clone() };
        assert_eq!(a.worktree_id(), moved_listing.worktree_id(), "title and time do not change the id");
        let other = conv("omp", "/x/two.jsonl", "/work/a", 1.0);
        assert_ne!(a.worktree_id(), other.worktree_id());
        assert!(a.worktree_id().starts_with(&format!("{}::conv-", a.repo_id())));
        assert_eq!(a.repo_id(), repo_id("/work/a"), "the repo id matches what repo.list reports");
        assert!(!a.worktree_id().contains('/'), "no path characters in the id");
    }

    #[test]
    fn a_store_is_read_again_once_its_files_change() {
        let dir = std::env::temp_dir().join(format!("sesync-store-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("opencode.db");
        let con = rusqlite::Connection::open(&db).unwrap();
        con.execute_batch(
            "pragma journal_mode=wal;
             create table session (id text primary key, parent_id text, directory text not null, title text not null,
                 time_created integer not null, time_updated integer not null, time_archived integer);
             insert into session values ('ses_a', null, '/work/a', 'first', 1, 1000, null);",
        )
        .unwrap();
        let loc = harness::Location { root: db.clone(), cli: None };
        let opencode = harness::get("opencode").unwrap();
        let mut stores = StoreRows::default();
        assert_eq!(stores.rows(opencode, &loc).len(), 1);
        con.execute("insert into session values ('ses_b', null, '/work/b', 'second', 2, 2000, null)", []).unwrap();
        assert_eq!(stores.rows(opencode, &loc).len(), 2, "a write to the store shows at the next listing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_is_read_again_once_its_file_changes() {
        let dir = std::env::temp_dir().join(format!("sesync-catalog-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{\"type\":\"session\",\"cwd\":\"/work/a\"}\n").unwrap();
        let catalog = StateCatalog::new(manage::Roots::under(&dir, dir.join("sesync-conv")), dir.join("state.json"));
        let omp = harness::get("omp").unwrap();
        let key = file.display().to_string();
        assert_eq!(catalog.dir_of(omp, &key), "/work/a");
        std::fs::write(&file, "{\"type\":\"session\",\"cwd\":\"/work/moved\"}\n").unwrap();
        assert_eq!(catalog.dir_of(omp, &key), "/work/moved", "a rewritten file is read again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_less_project_has_a_plain_name() {
        assert_eq!(project_name(""), "no project directory");
        assert_eq!(project_name("/home/u/work/alpha"), "alpha");
    }

    /// A scratch directory with one omp session file under its `omp/sessions` folder, and the state file beside it.
    fn removable(name: &str) -> (PathBuf, StateCatalog, Conversation) {
        let dir = std::env::temp_dir().join(format!("sesync-catalog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("omp").join("sessions").join("2024_abc123.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{\"type\":\"session\",\"cwd\":\"/work/a\"}\n").unwrap();
        let catalog = StateCatalog::new(Roots::under(&dir, dir.join("sesync-conv")), dir.join("state.json"));
        let conv = Conversation {
            harness: "omp".into(),
            key: file.display().to_string(),
            title: "fix login".into(),
            dir: "/work/a".into(),
            updated: 1.0,
            idents: vec![],
        };
        (dir, catalog, conv)
    }

    /// Lock tools that find no lock tool installed, so the work runs with no claim.
    fn unclaimed(dir: &Path) -> LockTools {
        LockTools { sesync_lock: dir.join("no-sesync-lock"), lock_dir: dir.to_path_buf() }
    }

    #[test]
    fn a_removed_session_leaves_a_verified_copy_in_the_archive_first() {
        let (dir, catalog, conv) = removable("archive");
        let original = std::fs::read(&conv.key).unwrap();
        let removal = catalog.remove_session(&conv, true, &unclaimed(&dir)).unwrap();
        assert!(!Path::new(&conv.key).exists());
        let folder = removal.archived_to.expect("archived");
        assert_eq!(folder, dir.join("archive").join(conv.conversation_id()), "the archive is kept under the state's folder, by session");
        let copies: Vec<PathBuf> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(archive_store::read_session(&copies[0]).unwrap(), original);
        let state = State::load(&dir.join("state.json")).unwrap();
        assert!(state.deleted.contains_key(&conv.key), "the deletion is recorded for the daemon");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hard_removal_keeps_no_copy() {
        let (dir, catalog, conv) = removable("hard");
        let removal = catalog.remove_session(&conv, false, &unclaimed(&dir)).unwrap();
        assert!(!Path::new(&conv.key).exists());
        assert_eq!(removal.archived_to, None);
        assert!(!dir.join("archive").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_in_a_harness_store_is_refused_and_nothing_is_removed() {
        let (dir, catalog, _conv) = removable("store");
        let store = Conversation {
            harness: "opencode".into(),
            key: "ses_a".into(),
            title: "t".into(),
            dir: "/work/a".into(),
            updated: 1.0,
            idents: vec![],
        };
        let refused = catalog.remove_session(&store, true, &unclaimed(&dir)).unwrap_err();
        assert!(matches!(&refused, RemoveError::Refused(m) if m.contains("store")), "{refused:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_session_another_holder_has_is_not_removed_or_archived() {
        let (dir, catalog, conv) = removable("held");
        let tool = dir.join("sesync-lock");
        crate::fake_cli::stage(&tool, "#!/bin/sh\necho claude\nexit 2\n");
        let locks = LockTools { sesync_lock: tool, lock_dir: dir.clone() };
        let held = catalog.remove_session(&conv, true, &locks).unwrap_err();
        assert_eq!(held, RemoveError::Locked("conversation is in use by claude; try again when its turn ends".into()));
        assert!(Path::new(&conv.key).exists(), "the session stays");
        assert!(!dir.join("archive").exists(), "nothing is archived for a session that stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mirror_choice_is_written_to_the_state_file_the_tui_reads() {
        let (dir, catalog, conv) = removable("mirror-choice");
        assert!(catalog.chosen_targets(&conv).unwrap().is_empty());
        catalog.set_chosen_targets(&conv, &["claude".into(), "pi".into()]).unwrap();
        assert_eq!(catalog.chosen_targets(&conv).unwrap(), BTreeSet::from(["claude".to_string(), "pi".to_string()]));
        let state = State::load(&dir.join("state.json")).unwrap();
        assert_eq!(state.sources[&conv.key].chosen_targets, BTreeSet::from(["claude".to_string(), "pi".to_string()]));
        assert!(!state.sources[&conv.key].tui_created, "the entry is saved as the user's choice, not a daemon record");
        catalog.set_chosen_targets(&conv, &[]).unwrap();
        assert!(catalog.chosen_targets(&conv).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_harness_is_installed_when_its_folder_is_here() {
        let (dir, catalog, _conv) = removable("installed");
        std::fs::create_dir_all(dir.join("claude")).unwrap();
        assert!(catalog.installed_targets().contains(&"claude".to_string()));
        assert!(!catalog.installed_targets().contains(&"pi".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
