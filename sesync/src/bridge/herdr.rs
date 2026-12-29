//! The herdr socket client. herdr serves one JSON request per line on its API socket and answers each
//! with one line: `{"id","result":{"type":…}}` or `{"id","error":{"code","message"}}`. Every call
//! here opens its own connection, a few milliseconds locally, so a hung call stalls only itself.
//! The socket is a Unix socket; on Windows herdr serves a named pipe instead, named after the same
//! path (see `Conn`).
//!
//! The bridge codes against the [`Herdr`] trait, so tests answer with canned JSON and the real
//! socket is used only in production and in the sandboxed integration test. Pane and read
//! parsing lives here too, as pure functions over the `result` object.

use super::typing_pane::TypingPanes;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one herdr call may run. herdr answers in milliseconds; a call that hangs must not hold a
/// phone's request open.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// The socket herdr listens on when nothing overrides it: `$HERDR_SOCKET_PATH` (herdr sets it for its
/// own panes), else `herdr/herdr.sock` in herdr's configuration directory: `$HOME/.config`, and on
/// Windows `%XDG_CONFIG_HOME%` when set, else `%APPDATA%`, as herdr itself decides.
pub fn default_socket() -> PathBuf {
    if let Some(path) = std::env::var_os("HERDR_SOCKET_PATH").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|p| !p.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|p| !p.is_empty()));
        if let Some(base) = base {
            return PathBuf::from(base).join("herdr").join("herdr.sock");
        }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".config").join("herdr").join("herdr.sock")
}

/// How long herdr waits before it looks again for a request that was not there when it accepted the connection.
const LOOKS_AGAIN: Duration = Duration::from_millis(100);
/// A call that has no answer by now most likely came too late (`Conn`): herdr answers in one or two milliseconds.
const LATE: Duration = Duration::from_millis(10);
/// The calls that change nothing, so that asking twice does no harm.
const READS: [&str; 7] = ["pane.list", "pane.get", "pane.read", "pane.layout", "pane.process_info", "agent.list", "tab.list"];

/// One herdr API call. The bridge's only door to herdr; tests substitute canned answers.
pub trait Herdr: Send + Sync {
    /// Run `method` with `params` and return the reply's `result`, or herdr's error message.
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;

    /// Names the herdr server these calls reach. The bridge talks to one server, so the default is one name for
    /// all of its calls; a test double that stands for several servers names each of them.
    fn scope(&self) -> String {
        String::new()
    }

    /// What this server's panes were read as, kept between listings (`ProcessMemo`). None when nothing is kept, as
    /// for the canned answers of a test, so each listing reads herdr.
    fn process_memo(&self) -> Option<&ProcessMemo> {
        None
    }

    /// A stream of changes: each status change of a pane in `pane_ids`, and every change to the pane list
    /// (`Change::Panes`). Canned answers have none, so the default refuses.
    fn status_events(&self, _pane_ids: &[String]) -> Result<Box<dyn StatusSource>, String> {
        Err("herdr status events are not available here".into())
    }

    /// Holds `pane_id`'s PTY at `cols` x `rows` (herdr's pane size override) for as long as the lease lives. The
    /// canned answers and a herdr without the override refuse, so the pane keeps the size herdr lays it out at.
    fn hold_pane_size(&self, _pane_id: &str, _cols: u32, _rows: u32) -> Result<Box<dyn PaneSizeLease>, String> {
        Err("herdr cannot size a pane here".into())
    }

    /// The observer of terminal `terminal_id` at `cols` x `rows`, which gives its cursor (`cursor.rs`). None where
    /// panes cannot be observed, as for the canned answers.
    fn observe(&self, _terminal_id: &str, _cols: u32, _rows: u32) -> Option<std::sync::Arc<super::cursor::Observer>> {
        None
    }

    /// The panes typed into on this server, and the name of the server that runs now: another one after herdr was started
    /// again. None when it cannot be told: nothing is remembered then (`typing_pane.rs`).
    fn typing_panes(&self) -> Option<(&TypingPanes, String)> {
        None
    }

    /// Something was typed into the terminal `terminal_id`: whoever shows it looks for the answer now (`cursor::typed`).
    fn typed(&self, _terminal_id: &str) {}

    /// Where spidair writes its pane files and keeps its sessions on this host (see `spidair_pane_session`). None for
    /// the canned answers, so a test's panes never read the machine's files.
    fn spidair_dirs(&self) -> Option<SpidairDirs> {
        None
    }
}

/// The two spidair directories the bridge reads: the pane files spidair writes at start (`herdr-panes`), and the
/// sessions dir a pane file's session file must sit under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpidairDirs {
    pub pane_dir: PathBuf,
    pub sessions_dir: PathBuf,
}

/// The spidair directories of this user on this host: spidair's own rules (`$XDG_STATE_HOME/spidair/herdr-panes`, else
/// `$HOME/.local/state/spidair/herdr-panes`; the agent dir of `harness::spidair`, and its `sessions` dir).
pub fn spidair_dirs_here() -> Option<SpidairDirs> {
    use crate::harness::{spidair::Spidair, Harness};
    let home = crate::home::home_dir();
    let state = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(xdg) => PathBuf::from(xdg),
        None if !home.as_os_str().is_empty() => home.join(".local").join("state"),
        None => return None,
    };
    let spidair = Spidair;
    Some(SpidairDirs {
        pane_dir: state.join("spidair").join("herdr-panes"),
        sessions_dir: spidair.sessions_dir(&spidair.locate(&home)),
    })
}

/// The session a spidair pane file names for `pane_id`, when it can be trusted: the file of that pane's name is a plain
/// file the bridge's user owns, its record names the same pane, and its session file (`sessionFile`) is an existing file
/// under `sessions_dir`. Returns the session file as spidair wrote it, which is the identifier a conversation carries.
/// None for any other file, so a stale or foreign file places nothing.
pub fn spidair_pane_session(dirs: &SpidairDirs, pane_id: &str) -> Option<String> {
    let record = read_own_json(&dirs.pane_dir.join(pane_file_name(pane_id)))?;
    if record["pane"].as_str() != Some(pane_id) {
        return None;
    }
    let session = record["sessionFile"].as_str().filter(|s| !s.is_empty())?;
    let (file, root) = (std::fs::canonicalize(session).ok()?, std::fs::canonicalize(&dirs.sessions_dir).ok()?);
    (file.starts_with(&root) && file.extension().is_some_and(|e| e == "jsonl")).then(|| session.to_string())
}

/// The file spidair writes the spoken line of this pane's answers to. The newest spidair does; the file may not be there.
pub fn spoken_file(pane_id: &str) -> Option<PathBuf> {
    spidair_dirs_here().map(|dirs| dirs.pane_dir.with_file_name("herdr-spoken").join(pane_file_name(pane_id)))
}

/// A record another program of this user left for the bridge: a plain file the bridge's user owns.
pub(super) fn read_own_json(path: &Path) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || !owned_by_user(&meta) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The file name spidair writes a pane's record under: each character outside `[A-Za-z0-9._-]` becomes `_` per UTF-16
/// unit, as spidair's `pane_file_name` names it (herdr ids look like `w5:p1M`).
fn pane_file_name(pane_id: &str) -> String {
    let mut name = String::with_capacity(pane_id.len() + 5);
    for c in pane_id.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            name.push(c);
        } else {
            name.extend(std::iter::repeat('_').take(c.len_utf16()));
        }
    }
    name.push_str(".json");
    name
}

/// Whether the bridge's user owns `meta`: the effective uid on Unix. Windows keeps pane files in the user's profile.
#[cfg(unix)]
fn owned_by_user(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid takes no arguments and cannot fail.
    meta.uid() == unsafe { geteuid() }
}

#[cfg(not(unix))]
fn owned_by_user(_meta: &std::fs::Metadata) -> bool {
    true
}


/// A pane size held in herdr. herdr keeps the override while the connection that set it stays open and clears it
/// when that connection closes, so dropping the lease releases the pane.
pub trait PaneSizeLease: Send {
    /// Sets the held size to `cols` x `rows`.
    fn resize(&mut self, cols: u32, rows: u32) -> Result<(), String>;
    /// Sets the last held size again: herdr clears the override when the desktop types into or clicks the pane, and
    /// the phone takes the pane back with this when it is used again.
    fn reassert(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// A size held over a socket connection of its own, which stays open until the next size or the end of the lease.
///
/// Each size is set over a new connection, not over the one that is open: herdr looks at an open one only every 100 ms, and
/// the size is set again before each key a viewer types. The connection before it is closed after that; herdr then clears
/// only a size that no newer one has replaced, so the pane keeps the new one.
struct SocketPaneSize {
    path: PathBuf,
    conn: Conn,
    pane_id: String,
    /// The size last set, for [`PaneSizeLease::reassert`].
    size: (u32, u32),
}

/// The method that holds a pane's size.
const SET_SIZE: &str = "pane.size_override.set";

impl SocketPaneSize {
    fn open(path: &Path, pane_id: &str, cols: u32, rows: u32) -> Result<SocketPaneSize, String> {
        let conn = SocketPaneSize::hold(path, pane_id, cols, rows)?;
        Ok(SocketPaneSize { path: path.to_path_buf(), conn, pane_id: pane_id.to_string(), size: (cols, rows) })
    }

    /// The connection that holds `pane_id` at `cols` x `rows`, once herdr has said so.
    fn hold(path: &Path, pane_id: &str, cols: u32, rows: u32) -> Result<Conn, String> {
        let params = json!({ "pane_id": pane_id, "cols": cols, "rows": rows });
        let mut conn = Conn::open(path, SET_SIZE, &request_line("sesync-size", SET_SIZE, params))?;
        match conn.line(CALL_TIMEOUT) {
            Ok(Some(line)) => reply(SET_SIZE, &line).map(|_| conn),
            Ok(None) => Err(format!("herdr did not answer {SET_SIZE} within {} s", CALL_TIMEOUT.as_secs())),
            Err(e) => Err(format!("herdr did not answer {SET_SIZE} ({e})")),
        }
    }

    fn set(&mut self, cols: u32, rows: u32) -> Result<(), String> {
        self.conn = SocketPaneSize::hold(&self.path, &self.pane_id, cols, rows)?;
        self.size = (cols, rows);
        Ok(())
    }
}

impl PaneSizeLease for SocketPaneSize {
    fn resize(&mut self, cols: u32, rows: u32) -> Result<(), String> {
        self.set(cols, rows)
    }

    fn reassert(&mut self) -> Result<(), String> {
        self.set(self.size.0, self.size.1)
    }
}
/// One change on a status stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A listed pane's agent status, title or agent changed. The values are herdr's now.
    Status { pane_id: String, status: String, agent: Option<String>, title: Option<String> },
    /// A pane opened, closed or exited, or an agent was detected in or released from one: the pane list may differ.
    Panes,
}

/// A stream of changes, read with a timeout.
pub trait StatusSource: Send {
    /// The next change, or None when `wait` passes first. An error ends the stream.
    fn next(&mut self, wait: Duration) -> Result<Option<Change>, String>;
}

/// herdr over its API socket.
pub struct Socket {
    path: PathBuf,
    memo: ProcessMemo,
    typing: TypingPanes,
}

impl Socket {
    pub fn new(path: impl Into<PathBuf>) -> Socket {
        Socket { path: path.into(), memo: ProcessMemo::new(PROCESS_MAX_AGE), typing: TypingPanes::default() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// How long a pane's processes, and the agent sessions and tab labels a listing reads, are reused while the pane
/// list shows the same panes in the same state. A process change that shows in no listed field (a pane's title,
/// agent, status, directory or tab) is seen within this long.
pub const PROCESS_MAX_AGE: Duration = Duration::from_secs(5);

/// The reads of one herdr server's panes that a listing keeps for the next one: each pane's foreground processes,
/// and the sessions its agents report and the labels of its tabs. The phone polls the pane list, and each listing
/// used to read every pane's processes again: a call on its own connection each. A reading is reused only while the
/// pane is listed as it was and the reading is younger than `max_age`.
pub struct ProcessMemo {
    max_age: Duration,
    panes: Mutex<HashMap<String, Remembered>>,
    /// The sessions the agents report, and the tab labels, each with the agent panes they were read for.
    sessions: Mutex<Option<Shared>>,
    labels: Mutex<Option<Shared>>,
}

/// The listed fields a pane's processes are read by: which pane it is, the agent in it and the directory its
/// foreground runs in. A title or status change (a spinner's frame, a turn) does not change the processes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessKey {
    terminal_id: String,
    tab_id: String,
    agent: Option<String>,
    foreground_cwd: Option<String>,
}

impl ProcessKey {
    fn of(pane: &Pane) -> ProcessKey {
        ProcessKey {
            terminal_id: pane.terminal_id.clone(),
            tab_id: pane.tab_id.clone(),
            agent: pane.agent.clone(),
            foreground_cwd: pane.foreground_cwd.clone(),
        }
    }
}

struct Remembered {
    key: ProcessKey,
    argvs: Vec<Vec<String>>,
    at: Instant,
}

struct Shared {
    key: String,
    at: Instant,
    map: HashMap<String, String>,
}

impl ProcessMemo {
    pub fn new(max_age: Duration) -> ProcessMemo {
        ProcessMemo { max_age, panes: Mutex::new(HashMap::new()), sessions: Mutex::new(None), labels: Mutex::new(None) }
    }

    /// The argument lists of `pane`'s foreground processes: the kept reading when the pane's processes are listed as
    /// they were (`ProcessKey`) and the reading is fresh, else what `read` reads (and keeps).
    pub fn argvs(&self, pane: &Pane, read: impl FnOnce() -> Result<Vec<Vec<String>>, String>) -> Result<Vec<Vec<String>>, String> {
        let key = ProcessKey::of(pane);
        if let Some(kept) = self.panes.lock().get(&pane.pane_id) {
            if kept.key == key && kept.at.elapsed() < self.max_age {
                return Ok(kept.argvs.clone());
            }
        }
        let argvs = read()?;
        self.panes.lock().insert(pane.pane_id.clone(), Remembered { key, argvs: argvs.clone(), at: Instant::now() });
        Ok(argvs)
    }

    /// The sessions the agents report (`agent_sessions`), kept while `key` (the agent panes as listed) is the same.
    pub fn sessions(&self, key: &str, read: impl FnOnce() -> Result<HashMap<String, String>, String>) -> Result<HashMap<String, String>, String> {
        shared(&self.sessions, self.max_age, key, read)
    }

    /// The tab labels (`tab_labels`), kept while `key` (the agent panes as listed) is the same.
    pub fn labels(&self, key: &str, read: impl FnOnce() -> Result<HashMap<String, String>, String>) -> Result<HashMap<String, String>, String> {
        shared(&self.labels, self.max_age, key, read)
    }

    /// Forget the panes a listing no longer has, so the memo holds only what is open.
    pub fn retain(&self, pane_ids: &[String]) {
        self.panes.lock().retain(|id, _| pane_ids.contains(id));
    }
}

fn shared(
    slot: &Mutex<Option<Shared>>,
    max_age: Duration,
    key: &str,
    read: impl FnOnce() -> Result<HashMap<String, String>, String>,
) -> Result<HashMap<String, String>, String> {
    if let Some(kept) = slot.lock().as_ref() {
        if kept.key == key && kept.at.elapsed() < max_age {
            return Ok(kept.map.clone());
        }
    }
    let map = read()?;
    *slot.lock() = Some(Shared { key: key.to_string(), at: Instant::now(), map: map.clone() });
    Ok(map)
}

/// One connection to herdr's API. On Unix it is the socket file. On Windows herdr (through the
/// `interprocess` crate) serves a named pipe called `\\.\pipe\` followed by the socket path, and the
/// file at that path holds only a marker. A Windows pipe has no read timeout, so waiting for a line
/// polls `PeekNamedPipe`, as herdr's own client does.
///
/// herdr 0.9.5 looks for the request right after it accepts a connection. When nothing is there yet (0.05 to 0.1 ms after
/// the connect), it looks again only 100 ms later, on both platforms. So a connection opens with its first request: the
/// bytes and the timeout are ready before, and nothing comes between connecting and writing.
struct Conn {
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    pipe: std::fs::File,
    /// Bytes read past the last whole line.
    pending: Vec<u8>,
}

/// One request as herdr reads it: a line of JSON.
fn request_line(id: &str, method: &str, params: Value) -> Vec<u8> {
    format!("{}\n", json!({ "id": id, "method": method, "params": params })).into_bytes()
}

impl Conn {
    /// Connect and send `first`, the line of the call named `what`.
    fn open(path: &Path, what: &str, first: &[u8]) -> Result<Conn, String> {
        let unreachable = |e: std::io::Error| format!("herdr is not reachable at {} ({e})", path.display());
        #[cfg(unix)]
        let (address, socket) = unix_socket(path).map_err(unreachable)?;
        #[cfg(unix)]
        let connect = || -> std::io::Result<Conn> {
            rustix::io::retry_on_intr(|| rustix::net::connect(&socket, &address))?;
            Ok(Conn { stream: socket.into(), pending: Vec::new() })
        };
        #[cfg(windows)]
        let name = format!(r"\\.\pipe\{}", path.display());
        #[cfg(windows)]
        let connect = || -> std::io::Result<Conn> {
            let deadline = Instant::now() + CALL_TIMEOUT;
            loop {
                match std::fs::OpenOptions::new().read(true).write(true).open(&name) {
                    Ok(pipe) => return Ok(Conn { pipe, pending: Vec::new() }),
                    // ERROR_PIPE_BUSY: every instance is taken; herdr opens the next one as it accepts.
                    Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => return Err(e),
                }
            }
        };
        // Nothing may come between these two: see `Conn`.
        let mut conn = connect().map_err(unreachable)?;
        let sent = conn.send(first);
        sent.map_err(|e| format!("herdr did not take {what} ({e})"))?;
        Ok(conn)
    }

    fn send(&mut self, line: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        let out = &mut self.stream;
        #[cfg(windows)]
        let out = &mut self.pipe;
        out.write_all(line)
    }

    /// One whole line, or None when `wait` passes first; a partial line waits in `pending`. An
    /// `UnexpectedEof` error means herdr closed the connection.
    fn line(&mut self, wait: Duration) -> std::io::Result<Option<String>> {
        let deadline = Instant::now() + wait;
        let mut buf = [0u8; 16 * 1024];
        loop {
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.read_some(&mut buf, left)? {
                None => return Ok(None),
                Some(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                Some(n) => self.pending.extend_from_slice(&buf[..n]),
            }
        }
    }

    /// Read what arrives within `wait`: the byte count (0 when herdr closed the connection), or None.
    #[cfg(unix)]
    fn read_some(&mut self, buf: &mut [u8], wait: Duration) -> std::io::Result<Option<usize>> {
        use std::io::Read;
        // macOS (BSD) refuses SO_RCVTIMEO with EINVAL once the peer has shut the connection down, even while its
        // last reply is still buffered. The read then returns that data or 0 (closed) at once, so the timeout is
        // not needed: go on and read.
        if let Err(e) = self.stream.set_read_timeout(Some(wait)) {
            if e.raw_os_error() != Some(libc_einval()) {
                return Err(e);
            }
        }
        match self.stream.read(buf) {
            Ok(n) => Ok(Some(n)),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(windows)]
    fn read_some(&mut self, buf: &mut [u8], wait: Duration) -> std::io::Result<Option<usize>> {
        use std::io::Read;
        use std::os::windows::io::AsRawHandle;
        let deadline = Instant::now() + wait;
        // A reply comes within a millisecond or two; an events connection can wait 30 s for its next line. Polling starts
        // at half a millisecond and doubles to 100 ms while nothing arrives, so a long wait costs 10 wake-ups a second.
        let mut pause = Duration::from_micros(500);
        loop {
            let mut available: u32 = 0;
            let ok = unsafe {
                windows_sys::Win32::System::Pipes::PeekNamedPipe(
                    self.pipe.as_raw_handle() as _,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let e = std::io::Error::last_os_error();
                // ERROR_INVALID_HANDLE, ERROR_BROKEN_PIPE, ERROR_BAD_PIPE, ERROR_PIPE_NOT_CONNECTED.
                return match e.raw_os_error() {
                    Some(6 | 109 | 232 | 233) => Ok(Some(0)),
                    _ => Err(e),
                };
            }
            if available > 0 {
                // At most what is waiting, so the read never blocks.
                let n = buf.len().min(available as usize);
                return self.pipe.read(&mut buf[..n]).map(Some);
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
            pause = (pause * 2).min(Duration::from_millis(100));
        }
    }
}

/// A socket ready to connect to `path`: its write timeout is set, which also limits the connect.
#[cfg(unix)]
fn unix_socket(path: &Path) -> std::io::Result<(rustix::net::SocketAddrUnix, std::os::fd::OwnedFd)> {
    use rustix::net::{sockopt, AddressFamily, SocketAddrUnix, SocketType};
    let address = SocketAddrUnix::new(path)?;
    // No program the bridge starts may keep a copy: herdr would go on holding a pane's size for it.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let socket = rustix::net::socket_with(AddressFamily::UNIX, SocketType::STREAM, rustix::net::SocketFlags::CLOEXEC, None)?;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let socket = {
        let socket = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
        socket
    };
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Send, Some(CALL_TIMEOUT))?;
    Ok((address, socket))
}

/// A name for the herdr server that listens at `path`, which no server after it has: each one makes the socket anew, so
/// its inode and the time it was made tell them apart. On Windows herdr writes its process id and the time into the file.
fn server_name(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let made = std::fs::metadata(path).ok()?;
        Some(format!("{}:{}:{}.{}", made.dev(), made.ino(), made.ctime(), made.ctime_nsec()))
    }
    #[cfg(windows)]
    {
        std::fs::read_to_string(path).ok().filter(|marker| !marker.trim().is_empty())
    }
}

impl Herdr for Socket {
    fn process_memo(&self) -> Option<&ProcessMemo> {
        Some(&self.memo)
    }

    fn spidair_dirs(&self) -> Option<SpidairDirs> {
        spidair_dirs_here()
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let line = request_line("sesync", method, params);
        let mut conn = Conn::open(&self.path, method, &line)?;
        // A request that came too late all the same (this thread was stopped between the connect and the write) waits 100 ms.
        // One that only reads is asked a second time then. Never one that types: it would be typed twice.
        if READS.contains(&method) {
            if let Ok(Some(line)) = conn.line(LATE) {
                return reply(method, &line);
            }
            if let Ok(Some(line)) = Conn::open(&self.path, method, &line).map(|mut again| again.line(LOOKS_AGAIN)).unwrap_or(Ok(None)) {
                return reply(method, &line);
            }
        }
        match conn.line(CALL_TIMEOUT) {
            Ok(Some(line)) => reply(method, &line),
            Ok(None) => Err(format!("herdr did not answer {method} within {} s", CALL_TIMEOUT.as_secs())),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => reply(method, ""),
            Err(e) => Err(format!("herdr did not answer {method} ({e})")),
        }
    }

    fn status_events(&self, pane_ids: &[String]) -> Result<Box<dyn StatusSource>, String> {
        StatusEvents::open(&self.path, pane_ids).map(|events| Box::new(events) as Box<dyn StatusSource>)
    }

    fn hold_pane_size(&self, pane_id: &str, cols: u32, rows: u32) -> Result<Box<dyn PaneSizeLease>, String> {
        Ok(Box::new(SocketPaneSize::open(&self.path, pane_id, cols, rows)?))
    }

    fn observe(&self, terminal_id: &str, cols: u32, rows: u32) -> Option<std::sync::Arc<super::cursor::Observer>> {
        super::cursor::shared(&self.path, terminal_id, cols, rows)
    }

    fn typing_panes(&self) -> Option<(&TypingPanes, String)> {
        Some((&self.typing, server_name(&self.path)?))
    }

    fn typed(&self, terminal_id: &str) {
        super::cursor::typed(&self.path, terminal_id);
    }
}

impl StatusSource for StatusEvents {
    fn next(&mut self, wait: Duration) -> Result<Option<Change>, String> {
        StatusEvents::next(self, wait)
    }
}

/// The pane lifecycle events a status stream always carries: a pane list change for any pane in the workspace.
const PANE_LIST_EVENTS: [&str; 4] = ["pane.created", "pane.closed", "pane.exited", "pane.agent_detected"];

/// One subscription to herdr's events: the pane list changes (`PANE_LIST_EVENTS`) and the agent status of each
/// pane in a set. herdr pushes one event line per change, in order, so no status between two reads is lost.
/// Sampling cannot promise that: an agent turn can start and finish between two samples. The connection is kept
/// open; a change of pane set needs a new subscription.
pub struct StatusEvents {
    conn: Conn,
}

impl StatusEvents {
    /// Subscribe to the pane list changes and the status of each pane in `pane_ids` (herdr pane ids such as `w1:p1`).
    pub fn open(path: &Path, pane_ids: &[String]) -> Result<StatusEvents, String> {
        let subscriptions: Vec<Value> = PANE_LIST_EVENTS
            .iter()
            .map(|kind| json!({ "type": kind }))
            .chain(pane_ids.iter().map(|id| json!({ "type": "pane.agent_status_changed", "pane_id": id })))
            .collect();
        let request = request_line("sesync-events", "events.subscribe", json!({ "subscriptions": subscriptions }));
        let conn = Conn::open(path, "the event subscription", &request)?;
        let mut events = StatusEvents { conn };
        let ack = events.line(CALL_TIMEOUT)?.ok_or("herdr did not acknowledge the event subscription")?;
        let ack: Value = serde_json::from_str(ack.trim()).map_err(|e| format!("herdr's subscription reply: {e}"))?;
        if ack["result"]["type"] != "subscription_started" {
            return Err(format!("herdr refused the event subscription: {}", ack["error"]["message"]));
        }
        Ok(events)
    }

    /// The next change, or None when `wait` passes without one. Other events are skipped. An error means the
    /// connection ended and the subscription must be reopened.
    pub fn next(&mut self, wait: Duration) -> Result<Option<Change>, String> {
        loop {
            let Some(line) = self.line(wait)? else { return Ok(None) };
            let event: Value = match serde_json::from_str(line.trim()) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let kind = event["event"].as_str().unwrap_or("");
            if PANE_LIST_EVENTS.contains(&kind) {
                return Ok(Some(Change::Panes));
            }
            if kind != "pane.agent_status_changed" {
                continue;
            }
            let data = &event["data"];
            if let (Some(pane), Some(status)) = (data["pane_id"].as_str(), data["agent_status"].as_str()) {
                let agent = data["agent"].as_str().filter(|a| !a.is_empty()).map(str::to_string);
                let title = data["title"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string);
                return Ok(Some(Change::Status { pane_id: pane.to_string(), status: status.to_string(), agent, title }));
            }
        }
    }

    /// One whole line from the socket, or None when `wait` passes first.
    fn line(&mut self, wait: Duration) -> Result<Option<String>, String> {
        self.conn.line(wait).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => "herdr closed the event subscription".to_string(),
            _ => format!("herdr's event stream failed ({e})"),
        })
    }
}

/// Read one reply line: its `result`, or the error message herdr gave.
pub fn reply(method: &str, line: &str) -> Result<Value, String> {
    let text = line.trim();
    if text.is_empty() {
        return Err(format!("herdr closed the connection without answering {method}"));
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|_| format!("herdr answered {method} with something other than JSON"))?;
    if let Some(err) = value.get("error") {
        return Err(err["message"].as_str().unwrap_or("herdr refused the call").to_string());
    }
    value.get("result").cloned().ok_or_else(|| format!("herdr's reply to {method} has no result"))
}

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_string)
}

/// A pane as herdr lists it, with the fields the bridge maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    pub pane_id: String,
    /// Stable for the life of the terminal; the bridge's terminal handle.
    pub terminal_id: String,
    pub tab_id: String,
    pub focused: bool,
    /// herdr's status: `idle`, `working`, `blocked`, `done` or `unknown`.
    pub agent_status: String,
    /// The agent herdr detected in the pane, when it detected one.
    pub agent: Option<String>,
    pub title: Option<String>,
    /// The name the user gave the pane (`herdr pane rename`, `session.rename`).
    pub label: Option<String>,
    /// The directory the pane's foreground process runs in, when herdr reports it.
    pub foreground_cwd: Option<String>,
    /// The visible rows, when herdr reports the pane's scroll geometry.
    pub rows: Option<u64>,
}

/// One pane object of herdr's `pane_list` or `pane_info` results. None when an identifying field is
/// missing.
pub fn parse_pane(p: &Value) -> Option<Pane> {
    Some(Pane {
        pane_id: text(p, "pane_id")?,
        terminal_id: text(p, "terminal_id")?,
        tab_id: text(p, "tab_id")?,
        focused: p["focused"].as_bool().unwrap_or(false),
        agent_status: text(p, "agent_status").unwrap_or_else(|| "unknown".into()),
        agent: text(p, "agent").filter(|a| !a.is_empty()),
        title: text(p, "title").or_else(|| text(p, "terminal_title")).filter(|t| !t.trim().is_empty()),
        label: text(p, "label").filter(|l| !l.trim().is_empty()),
        foreground_cwd: text(p, "foreground_cwd").filter(|d| !d.trim().is_empty()),
        rows: p["scroll"]["viewport_rows"].as_u64(),
    })
}

/// The panes of a `pane_list` result. Entries without the identifying fields are skipped.
pub fn parse_panes(result: &Value) -> Result<Vec<Pane>, String> {
    let panes = result["panes"].as_array().ok_or("herdr's pane list has no panes")?;
    Ok(panes.iter().filter_map(parse_pane).collect())
}

/// The argument lists of the foreground processes in a `pane_process_info` result. Empty argument
/// lists are dropped. A session-file argument (`*.jsonl`) is replaced by the one top-level session file the process
/// has open when they differ (`open_session`, given the pid and herdr's argv): omp started with `--resume <file>`
/// moves to a new file when the session is open elsewhere, and keeps its argv. Matching by the stale argv attached the
/// pane to the abandoned copy and left the live conversation without a pane (2026-10-29).
fn parse_process_argvs_with(
    result: &Value,
    open_session: impl Fn(u64, &[String]) -> Option<String>,
) -> Result<Vec<Vec<String>>, String> {
    let procs = result["process_info"]["foreground_processes"]
        .as_array()
        .ok_or("herdr's process info has no foreground processes")?;
    Ok(procs
        .iter()
        .filter_map(|p| {
            let argv: Vec<String> = p["argv"].as_array()?.iter().filter_map(|a| a.as_str().map(str::to_string)).collect();
            if argv.is_empty() {
                return None;
            }
            let open = argv
                .iter()
                .any(|a| a.ends_with(".jsonl"))
                .then(|| p["pid"].as_u64().and_then(|pid| open_session(pid, &argv)))
                .flatten();
            Some(match open {
                Some(open) => argv.into_iter().map(|a| if a.ends_with(".jsonl") { open.clone() } else { a }).collect(),
                None => argv,
            })
        })
        .collect())
}

/// The session file local process `pid` runs when herdr shows it started with a session file in `argv`: omp, asked to
/// resume a session another omp already has, moves it to a new file whose header names the old session as
/// `parentSession`, and keeps its argv. So the process runs the earliest such copy created after the process started,
/// or the argv's file when there is none. The process must be the one herdr described (its command line equals
/// `argv`), so a pid from another machine's herdr never reads an unrelated local process. None when nothing moved.
#[cfg(target_os = "linux")]
fn open_session_file(pid: u64, argv: &[String]) -> Option<String> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let cmdline = std::fs::read(proc.join("cmdline")).ok()?;
    let local: Vec<&[u8]> = cmdline.split(|b| *b == 0).filter(|a| !a.is_empty()).collect();
    if local.len() != argv.len() || local.iter().zip(argv).any(|(l, a)| *l != a.as_bytes()) {
        return None;
    }
    let file = argv.iter().find(|a| a.ends_with(".jsonl"))?;
    let started = process_start(&proc)?;
    let until = started + MOVE_WINDOW_SECS;
    let copy = moved_copy(Path::new(file), started, until)?;
    // Another process that opened the same file later moved to a copy too: what was made from then on is its own.
    let next = local_argvs()
        .into_iter()
        .filter(|(other, args)| *other != pid && args.iter().any(|a| a == file))
        .filter_map(|(other, _)| process_start(&PathBuf::from(format!("/proc/{other}"))))
        .filter(|at| *at > started)
        .fold(f64::INFINITY, f64::min);
    // One second of slack: a process start is known to the second.
    if next - 1.0 < until { moved_copy(Path::new(file), started, next - 1.0) } else { Some(copy) }
}

#[cfg(not(target_os = "linux"))]
fn open_session_file(_pid: u64, _argv: &[String]) -> Option<String> {
    None
}

/// When the process at `proc` (a `/proc/<pid>` directory) started, in Unix seconds.
#[cfg(target_os = "linux")]
fn process_start(proc: &Path) -> Option<f64> {
    let stat = std::fs::read_to_string(proc.join("stat")).ok()?;
    // Field 22, counted after the parenthesised command name, which may itself hold spaces.
    let ticks: f64 = stat[stat.rfind(')')? + 2..].split_whitespace().nth(19)?.parse().ok()?;
    let btime: f64 = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    // USER_HZ is 100 on every Linux the bridge runs on.
    Some(btime + ticks / 100.0)
}

/// The session record of an omp session file: its id, `parentSession` and creation time. It follows an optional
/// title record, within the file's first few kilobytes.
fn session_header(path: &Path) -> Option<(String, Option<String>, f64)> {
    use std::io::Read;
    let mut head = vec![0u8; 16 * 1024];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head[..n]);
    text.lines().take(3).find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        (v["type"] == "session").then(|| {
            let ts = crate::prompts::parse_rfc3339(v["timestamp"].as_str().unwrap_or(""))?;
            Some((v["id"].as_str()?.to_string(), v["parentSession"].as_str().map(str::to_string), ts))
        })?
    })
}

/// How long after its start omp may move to a new file: the recorded moves took 42 s and 47 s.
const MOVE_WINDOW_SECS: f64 = 120.0;

/// The earliest session file next to `file` whose header names `file`'s session as its parent and was created between
/// `started` and `until` (Unix seconds; one second of slack for clock rounding). omp moves while it opens the session, so
/// a later copy is another omp's, made because this process has the file. Its path, or None. `file` itself may be
/// gone (an abandoned copy deleted while the agent that moved away from it still runs): its id then comes from the
/// file name, which omp writes as `<created>_<id>.jsonl`.
fn moved_copy(file: &Path, started: f64, until: f64) -> Option<String> {
    let id = match session_header(file) {
        Some((id, _, _)) => id,
        None => file.file_stem()?.to_str()?.rsplit_once('_')?.1.to_string(),
    };
    let mut best: Option<(f64, PathBuf)> = None;
    for entry in std::fs::read_dir(file.parent()?).ok()?.flatten() {
        let path = entry.path();
        if path == file || path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        // A copy made after the process started was written since then: skip reading every older file's header.
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        if modified.is_none_or(|m| m.as_secs_f64() + 1.0 < started) {
            continue;
        }
        let Some((_, Some(parent), created)) = session_header(&path) else { continue };
        let own_move = created + 1.0 >= started && created <= until;
        if parent == id && own_move && best.as_ref().is_none_or(|(t, _)| created < *t) {
            best = Some((created, path));
        }
    }
    best.and_then(|(_, p)| p.to_str().map(str::to_string))
}

/// A local process already running the session `ident` (a resume argument such as omp's session file), herdr pane or
/// not: its command line, with a stale session file replaced by the copy it moved to (`open_session_file`), carries
/// `ident` as a flag's value. Every start of an agent checks this first: a second agent on one session splits it, and
/// omp answers a second open by forking the session into another file (three copies of one conversation on
/// 2026-10-29). The pid, or None. Never this process; off Linux always None.
pub fn agent_running(ident: &str) -> Option<u64> {
    if ident.is_empty() {
        return None;
    }
    local_argvs().into_iter().find_map(|(pid, argv)| {
        let argv = match open_session_file(pid, &argv) {
            Some(open) => argv.into_iter().map(|a| if a.ends_with(".jsonl") { open.clone() } else { a }).collect(),
            None => argv,
        };
        crate::herdr_open::argv_carries(&[argv], ident).then_some(pid)
    })
}

/// Every other local process's command line that names a session: a `*.jsonl` file or a flag value equal to an
/// identifier is checked by the caller; processes without arguments are skipped.
#[cfg(target_os = "linux")]
fn local_argvs() -> Vec<(u64, Vec<String>)> {
    let me = std::process::id() as u64;
    let Ok(procs) = std::fs::read_dir("/proc") else { return Vec::new() };
    procs
        .flatten()
        .filter_map(|e| {
            let pid: u64 = e.file_name().to_str()?.parse().ok()?;
            if pid == me {
                return None;
            }
            let raw = std::fs::read(e.path().join("cmdline")).ok()?;
            let argv: Vec<String> =
                raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
            (argv.len() > 1).then_some((pid, argv))
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn local_argvs() -> Vec<(u64, Vec<String>)> {
    Vec::new()
}

/// The text of a `pane_read` result.
pub fn parse_read(result: &Value) -> Result<String, String> {
    result["read"]["text"].as_str().map(str::to_string).ok_or_else(|| "herdr's read has no text".to_string())
}

pub fn list_panes(h: &dyn Herdr) -> Result<Vec<Pane>, String> {
    parse_panes(&h.call("pane.list", json!({}))?)
}

/// Every tab's label by tab id. A tab sesync opened for a session carries the session's tag in its label.
pub fn tab_labels(h: &dyn Herdr) -> Result<HashMap<String, String>, String> {
    let result = h.call("tab.list", json!({}))?;
    let tabs = result["tabs"].as_array().ok_or("herdr's tab list has no tabs")?;
    Ok(tabs.iter().filter_map(|t| Some((text(t, "tab_id")?, text(t, "label").unwrap_or_default()))).collect())
}

pub fn pane_info(h: &dyn Herdr, pane_id: &str) -> Result<Pane, String> {
    let result = h.call("pane.get", json!({ "pane_id": pane_id }))?;
    parse_pane(&result["pane"]).ok_or_else(|| format!("herdr's info for pane {pane_id} is incomplete"))
}

/// The pane's size in cells: the width and height of its rect in `pane.layout`. None when herdr answers
/// with an error or its layout has no such pane.
pub fn pane_size(h: &dyn Herdr, pane_id: &str) -> Option<(u32, u32)> {
    parse_pane_size(&h.call("pane.layout", json!({ "pane_id": pane_id })).ok()?, pane_id)
}

/// The size of `pane_id` in a `pane.layout` result, clamped to what a terminal shows (1..=1000 columns,
/// 1..=500 rows). None when the layout has no such pane or its rect is empty.
pub fn parse_pane_size(result: &Value, pane_id: &str) -> Option<(u32, u32)> {
    let pane = result["layout"]["panes"].as_array()?.iter().find(|p| p["pane_id"].as_str() == Some(pane_id))?;
    let cols = pane["rect"]["width"].as_u64().filter(|w| *w > 0)?;
    let rows = pane["rect"]["height"].as_u64().filter(|h| *h > 0)?;
    Some((cols.min(1000) as u32, rows.min(500) as u32))
}

pub fn foreground_argvs(h: &dyn Herdr, pane_id: &str) -> Result<Vec<Vec<String>>, String> {
    live_process_argvs(&h.call("pane.process_info", json!({ "pane_id": pane_id }))?)
}

/// `parse_process_argvs` for a live local herdr: each stale session-file argument is replaced by the session file
/// the process has open. Used by the bridge and by "open in herdr", so both find the same pane for a conversation.
pub fn live_process_argvs(result: &Value) -> Result<Vec<Vec<String>>, String> {
    parse_process_argvs_with(result, open_session_file)
}

/// The session each agent pane reported to herdr through its integration, by pane id: the `value` of
/// `agent.list`'s `agent_session` (a session file path for omp and Pi, a session id for Claude and OpenCode).
pub fn agent_sessions(h: &dyn Herdr) -> Result<HashMap<String, String>, String> {
    Ok(parse_agent_sessions(&h.call("agent.list", json!({}))?))
}

/// The pane-to-session map of an `agent_list` result. Agents without a reported session are skipped.
pub fn parse_agent_sessions(result: &Value) -> HashMap<String, String> {
    result["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let pane = a["pane_id"].as_str()?;
            let session = a["agent_session"]["value"].as_str().filter(|s| !s.is_empty())?;
            Some((pane.to_string(), session.to_string()))
        })
        .collect()
}

/// `argvs` with each session-file argument replaced by the session file the pane's agent reported to herdr, when that
/// is another file in the same directory: the move `open_session_file` follows through `/proc` on Linux, found on
/// every platform. The argument keeps its own spelling of the directory (on Windows sesync's resume path mixes `/` and
/// `\`, herdr's does not), so it still equals the path a conversation resumes. Unchanged when nothing was reported, the
/// report is not a file in that directory, or it names the same file.
pub fn with_reported_session(argvs: Vec<Vec<String>>, reported: Option<&str>) -> Vec<Vec<String>> {
    let Some(reported) = reported.filter(|r| r.ends_with(".jsonl")) else { return argvs };
    let reported = Path::new(reported);
    let (Some(dir), Some(name)) = (reported.parent(), reported.file_name()) else { return argvs };
    argvs
        .into_iter()
        .map(|argv| {
            argv.into_iter()
                .map(|arg| {
                    let current = Path::new(&arg);
                    let moved = arg.ends_with(".jsonl")
                        && current.parent().is_some_and(|d| same_path(d, dir))
                        && current.file_name().is_some_and(|n| !same_path(Path::new(n), Path::new(name)));
                    if moved { current.with_file_name(name).to_string_lossy().into_owned() } else { arg }
                })
                .collect()
        })
        .collect()
}

/// Whether a session the agent reported to herdr (`agent_sessions`) is the conversation identifier `ident`: the same
/// file, compared as `same_path` does. Places a pane whose command line names no session, as `omp --resume` started from
/// omp's picker.
pub fn same_session(reported: &str, ident: &str) -> bool {
    !ident.is_empty() && same_path(Path::new(reported), Path::new(ident))
}

/// Two paths name the same file: equal as written, or, on Windows, equal once `/` and `\` are unified and case is ignored.
fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    cfg!(windows) && {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        norm(a) == norm(b)
    }
}

/// The pane's visible screen with its colour codes, every row as herdr rendered it.
pub fn read_visible(h: &dyn Herdr, pane_id: &str) -> Result<String, String> {
    let result = h.call(
        "pane.read",
        json!({ "pane_id": pane_id, "source": "visible", "format": "ansi", "strip_ansi": false }),
    )?;
    parse_read(&result)
}

/// The pane's last `lines` rows of text, colour codes removed.
pub fn read_recent_text(h: &dyn Herdr, pane_id: &str, lines: u32) -> Result<String, String> {
    let result = h.call(
        "pane.read",
        json!({ "pane_id": pane_id, "source": "recent", "lines": lines, "format": "text" }),
    )?;
    parse_read(&result)
}

/// The pane's last `lines` rows with their colour codes: its history above the screen, then the screen (herdr keeps
/// 1000 rows of a pane).
pub fn read_recent_ansi(h: &dyn Herdr, pane_id: &str, lines: u32) -> Result<String, String> {
    let result = h.call(
        "pane.read",
        json!({ "pane_id": pane_id, "source": "recent", "lines": lines, "format": "ansi", "strip_ansi": false }),
    )?;
    parse_read(&result)
}

/// Type `text` into the pane without pressing Enter.
pub fn send_text(h: &dyn Herdr, pane_id: &str, text: &str) -> Result<(), String> {
    h.call("pane.send_text", json!({ "pane_id": pane_id, "text": text })).map(|_| ())
}

/// Press the named keys in order (`enter`, `ctrl+c`, `esc`, …).
pub fn send_keys(h: &dyn Herdr, pane_id: &str, keys: &[&str]) -> Result<(), String> {
    h.call("pane.send_keys", json!({ "pane_id": pane_id, "keys": keys })).map(|_| ())
}

/// Submit `text` to the agent in `target` (a pane id or agent name): the text, then Enter, as one
/// ordered submission. Acknowledges the writes, not the start of a turn.
pub fn agent_prompt(h: &dyn Herdr, target: &str, text: &str) -> Result<(), String> {
    h.call("agent.prompt", json!({ "target": target, "text": text })).map(|_| ())
}

/// Whether herdr refused an `agent.prompt` because it does not know the pane's agent as a built-in one (its
/// `agent_not_ready` reply, whose message is this text). The prompt is then typed into the pane instead.
pub fn is_not_active_named_agent(message: &str) -> bool {
    message.contains("is not an active named agent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_herdrs_not_an_active_named_agent_refusal_takes_the_typed_fallback() {
        // The text herdr 0.9.5 answers `agent.prompt` with for a pane whose agent it does not know as built-in.
        assert!(is_not_active_named_agent("agent w5:p35 is not an active named agent"));
        assert!(!is_not_active_named_agent("agent target w5:p35 not found"));
        assert!(!is_not_active_named_agent("agent w5:p35 is blocked and requires interactive input"));
    }

    #[test]
    fn a_reply_yields_its_result_or_herdrs_message() {
        let ok = reply("pane.list", r#"{"id":"sesync","result":{"type":"pane_list","panes":[]}}"#).unwrap();
        assert_eq!(ok["type"], "pane_list");
        let err = reply("pane.get", r#"{"id":"sesync","error":{"code":"pane_not_found","message":"no such pane"}}"#);
        assert_eq!(err, Err("no such pane".to_string()));
        assert!(reply("pane.list", "").unwrap_err().contains("closed the connection"));
        assert!(reply("pane.list", "not json").unwrap_err().contains("something other than JSON"));
        assert!(reply("pane.list", r#"{"id":"x"}"#).unwrap_err().contains("has no result"));
    }

    #[test]
    fn pane_list_maps_the_fields_the_bridge_uses_and_skips_incomplete_entries() {
        let result = json!({
            "type": "pane_list",
            "panes": [
                {
                    "pane_id": "w1:p1", "terminal_id": "term_a", "tab_id": "w1:t1", "focused": true,
                    "agent_status": "working", "agent": "claude", "scroll": {"viewport_rows": 40}, "revision": 3
                },
                { "pane_id": "w1:p2", "terminal_id": "term_b", "tab_id": "w1:t2", "agent_status": "idle", "agent": "" },
                { "pane_id": "w1:p3" }
            ]
        });
        let panes = parse_panes(&result).unwrap();
        assert_eq!(panes.len(), 2, "the entry without a terminal id is skipped");
        assert_eq!(panes[0].terminal_id, "term_a");
        assert!(panes[0].focused);
        assert_eq!(panes[0].agent_status, "working");
        assert_eq!(panes[0].agent.as_deref(), Some("claude"));
        assert_eq!(panes[0].rows, Some(40));
        assert_eq!(panes[1].agent, None, "an empty agent name is no agent");
        assert_eq!(panes[1].agent_status, "idle");
        assert_eq!(panes[1].rows, None);
        assert!(parse_panes(&json!({})).is_err());
    }

    #[test]
    fn process_argvs_keep_only_non_empty_lists() {
        let result = json!({ "process_info": { "foreground_processes": [
            { "pid": 1, "name": "claude", "argv": ["claude", "--resume", "abc"] },
            { "pid": 2, "name": "x", "argv": [] },
            { "pid": 3, "name": "y" }
        ]}});
        let none = |_: u64, _: &[String]| None;
        assert_eq!(parse_process_argvs_with(&result, none).unwrap(), vec![vec!["claude", "--resume", "abc"]]);
        assert!(parse_process_argvs_with(&json!({"process_info": {}}), none).is_err());
    }

    #[test]
    fn agent_sessions_map_each_pane_to_the_session_its_agent_reported() {
        let result = json!({ "type": "agent_list", "agents": [
            { "pane_id": "w6:p3", "agent": "omp", "agent_session": { "source": "herdr:omp", "kind": "path", "value": "/s/-p/new.jsonl" } },
            { "pane_id": "w1:pD", "agent": "claude", "agent_session": { "kind": "id", "value": "uuid-1" } },
            { "pane_id": "w5:p7", "agent": "omp" },
            { "pane_id": "w3:p2", "agent": "omp", "agent_session": { "kind": "path", "value": "" } }
        ]});
        let sessions = parse_agent_sessions(&result);
        assert_eq!(sessions.len(), 2, "panes without a reported session are skipped: {sessions:?}");
        assert_eq!(sessions["w6:p3"], "/s/-p/new.jsonl");
        assert_eq!(sessions["w1:pD"], "uuid-1");
        assert!(parse_agent_sessions(&json!({})).is_empty());
    }

    #[test]
    fn a_session_file_the_agent_moved_to_replaces_the_stale_argument_in_its_spelling() {
        let argvs = || vec![vec!["omp".to_string(), "--resume".to_string(), "/s/-p/old.jsonl".to_string()]];
        assert_eq!(
            with_reported_session(argvs(), Some("/s/-p/new.jsonl")),
            vec![vec!["omp", "--resume", "/s/-p/new.jsonl"]],
            "the move omp makes: same directory, new file"
        );
        assert_eq!(with_reported_session(argvs(), Some("/s/-p/old.jsonl")), argvs(), "the same file stays");
        assert_eq!(with_reported_session(argvs(), Some("/s/-other/new.jsonl")), argvs(), "another directory is not a move");
        assert_eq!(with_reported_session(argvs(), Some("uuid-1")), argvs(), "an id is not a session file");
        assert_eq!(with_reported_session(argvs(), None), argvs());
        let claude = vec![vec!["claude".to_string(), "--resume".to_string(), "abc".to_string()]];
        assert_eq!(with_reported_session(claude.clone(), Some("/s/-p/new.jsonl")), claude, "only session-file arguments change");
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_the_moved_file_keeps_the_arguments_mixed_separators() {
        let argvs = vec![vec!["omp.exe".to_string(), "--resume".to_string(), r"C:\Users\u\.omp/agent\sessions\-P\old.jsonl".to_string()]];
        assert_eq!(
            with_reported_session(argvs.clone(), Some(r"c:\users\u\.omp\agent\sessions\-P\new.jsonl")),
            vec![vec!["omp.exe", "--resume", r"C:\Users\u\.omp/agent\sessions\-P\new.jsonl"]]
        );
        assert_eq!(with_reported_session(argvs.clone(), Some(r"C:\Users\u\.omp\agent\sessions\-P\OLD.jsonl")), argvs);
    }

    #[test]
    fn a_reported_session_is_the_identifier_naming_the_same_file() {
        assert!(same_session("/s/-p/a.jsonl", "/s/-p/a.jsonl"));
        assert!(same_session("uuid-1", "uuid-1"), "an id reported by Claude or OpenCode");
        assert!(!same_session("/s/-p/a.jsonl", "/s/-p/b.jsonl"));
        assert!(!same_session("", ""), "nothing matches an empty identifier");
        assert_eq!(same_session("/S/-p/a.jsonl", "/s/-p/a.jsonl"), cfg!(windows), "case counts off Windows");
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_herdrs_backslashed_report_is_the_mixed_resume_path() {
        // herdr's report and sesync's resume path for a session on a Windows machine, 2026-10-30.
        let reported = r"C:\Users\u\.omp\agent\sessions\-Projetos-admin\2026-10-27T16-57-49-910Z_01a17e4b.jsonl";
        assert!(same_session(reported, r"C:\Users\u\.omp/agent\sessions\-Projetos-admin\2026-10-27T16-57-49-910Z_01a17e4b.jsonl"));
        assert!(same_session(reported, r"c:/users/u/.omp/agent/sessions/-projetos-admin/2026-10-27t16-57-49-910z_01a17e4b.jsonl"));
    }

    #[test]
    fn a_stale_resume_file_is_replaced_by_the_session_file_the_process_has_open() {
        let result = json!({ "process_info": { "foreground_processes": [
            { "pid": 7, "name": "omp", "argv": ["omp", "--resume", "/s/-p/old.jsonl"] },
            { "pid": 8, "name": "claude", "argv": ["claude", "--resume", "abc"] }
        ]}});
        let open = |pid: u64, _: &[String]| (pid == 7).then(|| "/s/-p/new.jsonl".to_string());
        assert_eq!(
            parse_process_argvs_with(&result, open).unwrap(),
            vec![vec!["omp", "--resume", "/s/-p/new.jsonl"], vec!["claude", "--resume", "abc"]]
        );
        // Nothing open (or another machine's pid): herdr's argv stands.
        assert_eq!(parse_process_argvs_with(&result, |_, _| None).unwrap()[0], vec!["omp", "--resume", "/s/-p/old.jsonl"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_whose_command_line_differs_from_herdrs_is_not_read() {
        let me = std::process::id() as u64;
        assert_eq!(open_session_file(me, &["not".into(), "this".into(), "x.jsonl".into()]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_another_local_process_runs_is_reported_until_that_process_ends() {
        let ident = format!("/nowhere/sesync-guard-{}.jsonl", std::process::id());
        assert_eq!(agent_running(&ident), None);
        // A stand-in agent: its argv carries the session as a flag's value, as `omp --resume <file>` does.
        let mut agent = std::process::Command::new("sh")
            // `read` is the shell's own: a child would carry this command line for a moment and outlive the kill.
            .args(["-c", "read line", "sh", "--resume", &ident])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = agent.id() as u64;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while agent_running(&ident).is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(agent_running(&ident), Some(pid));
        agent.kill().unwrap();
        agent.wait().unwrap();
        assert_eq!(agent_running(&ident), None);
    }

    #[test]
    fn a_process_runs_the_copy_its_session_was_moved_to_after_it_started() {
        let dir = std::env::temp_dir().join(format!("sesync-moved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, id: &str, parent: Option<&str>, ts: &str| {
            let parent = parent.map_or(String::new(), |p| format!(",\"parentSession\":\"{p}\""));
            std::fs::write(
                dir.join(name),
                format!("{{\"type\":\"title\",\"title\":\"Main agent\"}}\n{{\"type\":\"session\",\"id\":\"{id}\",\"timestamp\":\"{ts}\"{parent}}}\n"),
            )
            .unwrap();
        };
        // The 2026-10-29 chain: root, moved at 10:52:33 by an omp started 10:51:51, moved again at 12:47:15 by an omp
        // started 12:46:28 with the first copy in its argv.
        write("root.jsonl", "root", None, "2026-07-17T21:39:39.522Z");
        write("one.jsonl", "one", Some("root"), "2026-10-29T10:52:33.075Z");
        write("two.jsonl", "two", Some("one"), "2026-10-29T12:47:15.385Z");
        let at = |s: &str| crate::prompts::parse_rfc3339(s).unwrap();
        let moved_copy = |file: &Path, started: f64| moved_copy(file, started, started + MOVE_WINDOW_SECS);
        let path = |n: &str| dir.join(n).to_str().unwrap().to_string();
        assert_eq!(moved_copy(&dir.join("root.jsonl"), at("2026-10-29T10:51:51Z")), Some(path("one.jsonl")));
        assert_eq!(moved_copy(&dir.join("one.jsonl"), at("2026-10-29T12:46:28Z")), Some(path("two.jsonl")));
        // A process started after the last move runs its argv's file.
        assert_eq!(moved_copy(&dir.join("two.jsonl"), at("2026-10-29T13:00:00Z")), None);
        // A copy made before the process started is someone else's: the process still runs its argv's file.
        assert_eq!(moved_copy(&dir.join("root.jsonl"), at("2026-10-29T12:00:00Z")), None);
        // The process has run root since 09:00; the copy of 10:52 was made by another omp asked to open root.
        assert_eq!(moved_copy(&dir.join("root.jsonl"), at("2026-10-29T09:00:00Z")), None);
        // The file in the argv was deleted after the move: its id comes from omp's `<created>_<id>.jsonl` name.
        write("2026-10-29T12-47-15-385Z_kid.jsonl", "kid", Some("gone"), "2026-10-29T12:47:15.385Z");
        assert_eq!(
            moved_copy(&dir.join("2026-10-29T10-52-33-075Z_gone.jsonl"), at("2026-10-29T12:46:28Z")),
            Some(path("2026-10-29T12-47-15-385Z_kid.jsonl"))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two agents were started on one session within two minutes. The second moved to a copy; the first still runs root.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_belongs_to_the_last_process_that_opened_the_session_before_it() {
        let dir = std::env::temp_dir().join(format!("sesync-two-openers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("root.jsonl").to_str().unwrap().to_string();
        std::fs::write(&root, "{\"type\":\"session\",\"id\":\"root\",\"timestamp\":\"2026-07-17T21:39:39.522Z\"}\n").unwrap();
        let agent = || std::process::Command::new("sh").args(["-c", "read line", "sh", "--resume", &root])
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut first = agent();
        std::thread::sleep(std::time::Duration::from_millis(2500));
        let mut second = agent();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let copy = dir.join("copy.jsonl").to_str().unwrap().to_string();
        let now = crate::harness::journal::now_iso_ms();
        std::fs::write(&copy, format!("{{\"type\":\"session\",\"id\":\"copy\",\"timestamp\":\"{now}\",\"parentSession\":\"root\"}}\n")).unwrap();
        let argv: Vec<String> = ["sh", "-c", "read line", "sh", "--resume", &root].iter().map(|a| a.to_string()).collect();
        let runs = [&first, &second].map(|p| open_session_file(p.id() as u64, &argv));
        let root_runs = agent_running(&root);
        for p in [&mut first, &mut second] {
            p.kill().unwrap();
            p.wait().unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(runs, [None, Some(copy)], "[the first runs root, the second its copy]");
        assert!(root_runs.is_some(), "so root is still in use");
    }

    #[test]
    fn a_read_result_yields_its_text() {
        assert_eq!(parse_read(&json!({"read": {"text": "hello\r\n"}})).unwrap(), "hello\r\n");
        assert!(parse_read(&json!({"read": {}})).is_err());
    }

    #[test]
    fn a_layout_gives_the_size_of_the_named_pane_only() {
        let layout = json!({"type": "pane_layout", "layout": {
            "focused_pane_id": "w1:p2",
            "panes": [
                {"pane_id": "w1:p1", "focused": false, "rect": {"x": 0, "y": 0, "width": 30, "height": 10}},
                {"pane_id": "w1:p2", "focused": true, "rect": {"x": 30, "y": 0, "width": 57, "height": 27}}
            ],
            "splits": []
        }});
        assert_eq!(parse_pane_size(&layout, "w1:p2"), Some((57, 27)));
        assert_eq!(parse_pane_size(&layout, "w9:p9"), None, "a pane outside the layout has no size");
        assert_eq!(parse_pane_size(&json!({"layout": {"panes": [{"pane_id": "w1:p1", "rect": {"width": 0, "height": 5}}]}}), "w1:p1"), None);
        assert_eq!(parse_pane_size(&json!({}), "w1:p1"), None);
        let huge = json!({"layout": {"panes": [{"pane_id": "w1:p1", "rect": {"width": 5000, "height": 900}}]}});
        assert_eq!(parse_pane_size(&huge, "w1:p1"), Some((1000, 500)), "clamped to a terminal's range");
    }

    #[test]
    fn a_pane_without_a_layout_has_no_size() {
        assert_eq!(pane_size(&crate::bridge::testkit::NoHerdr, "w1:p1"), None);
    }

    /// A fake herdr for one subscription. It answers `ack`, writes each chunk after a short pause, and
    /// holds the connection until the returned sender is dropped.
    #[cfg(unix)]
    fn fake_events_server(name: &str, ack: &'static str, chunks: Vec<&'static str>) -> (PathBuf, std::sync::mpsc::Sender<()>) {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!("sesync-herdr-events-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("herdr.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = String::new();
            BufReader::new(conn.try_clone().unwrap()).read_line(&mut request).unwrap();
            let request: Value = serde_json::from_str(request.trim()).unwrap();
            assert_eq!(request["method"], "events.subscribe");
            conn.write_all(ack.as_bytes()).unwrap();
            for chunk in chunks {
                std::thread::sleep(Duration::from_millis(100));
                conn.write_all(chunk.as_bytes()).unwrap();
            }
            let _ = held.recv();
        });
        (path, release)
    }

    #[cfg(unix)]
    #[test]
    fn status_events_follow_each_status_change_and_skip_other_events() {
        let (path, release) = fake_events_server(
            "changes",
            "{\"id\":\"sesync-events\",\"result\":{\"type\":\"subscription_started\"}}\n",
            vec![
                "{\"event\":\"pane.output_matched\",\"data\":{}}\n{\"event\":\"pane.agent_status_changed\",\"data\":{\"pane_id\":\"w1:p1\",\"agent_status\":\"working\"}}\n{\"event\":\"pane.agent_status_changed\",\"data\":{\"pane_id\":\"w1:p1\",\"agent_status\":\"idle\"",
                "}}\n{\"event\":\"pane.closed\",\"data\":{\"pane_id\":\"w1:p9\",\"workspace_id\":\"w1\"}}\n",
            ],
        );
        let mut events = StatusEvents::open(&path, &["w1:p1".to_string()]).unwrap();
        let wait = Duration::from_secs(2);
        let status = |pane: &str, status: &str| Change::Status { pane_id: pane.into(), status: status.into(), agent: None, title: None };
        assert_eq!(events.next(wait).unwrap(), Some(status("w1:p1", "working")));
        assert_eq!(
            events.next(wait).unwrap(),
            Some(status("w1:p1", "idle")),
            "a line split across writes is joined"
        );
        assert_eq!(events.next(wait).unwrap(), Some(Change::Panes), "a closed pane changes the pane list");
        assert_eq!(events.next(Duration::from_millis(100)).unwrap(), None, "no change within the wait");
        drop(release);
        assert!(events.next(wait).is_err(), "a closed stream is an error the watcher reopens on");
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_subscription_says_why() {
        let (path, release) = fake_events_server(
            "refused",
            "{\"id\":\"sesync-events\",\"error\":{\"code\":\"pane_not_found\",\"message\":\"no such pane\"}}\n",
            Vec::new(),
        );
        match StatusEvents::open(&path, &["w9:p9".to_string()]) {
            Ok(_) => panic!("a refused subscription must not open"),
            Err(e) => assert!(e.contains("no such pane"), "{e}"),
        }
        drop(release);
    }

    /// A herdr that reads as 0.9.5 does: it looks right after it accepted, and when nothing is there it looks again only
    /// after [`LOOKS_AGAIN`]. `look` gives what is there, None when that is nothing, or an error once closed.
    /// `pane.size_override.set` holds its connection and takes more of them on it; `events.subscribe` stays open.
    fn serve_as_herdr<S: std::io::Write>(mut stream: S, look: impl Fn(&mut S) -> std::io::Result<Option<Vec<u8>>>) {
        loop {
            let mut line = Vec::new();
            while line.last() != Some(&b'\n') {
                match look(&mut stream) {
                    Ok(Some(bytes)) => line.extend(bytes),
                    // A request still arriving is not "nothing there": herdr reads the line, it does not look again after 100 ms.
                    Ok(None) if !line.is_empty() => std::thread::sleep(Duration::from_millis(1)),
                    Ok(None) => std::thread::sleep(LOOKS_AGAIN),
                    Err(_) => return,
                }
            }
            let request: Value = serde_json::from_slice(&line).unwrap();
            let result = match request["method"].as_str().unwrap() {
                "events.subscribe" => json!({ "type": "subscription_started" }),
                _ => json!({ "type": "ok" }),
            };
            if stream.write_all(format!("{}\n", json!({ "id": request["id"], "result": result })).as_bytes()).is_err() {
                return;
            }
            if !matches!(request["method"].as_str(), Some("events.subscribe" | "pane.size_override.set")) {
                return;
            }
        }
    }

    #[cfg(unix)]
    fn herdr_that_looks_and_sleeps(name: &str) -> PathBuf {
        use std::io::Read;
        let dir = std::env::temp_dir().join(format!("sesync-herdr-looks-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("herdr.sock");
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    stream.set_nonblocking(true).unwrap();
                    serve_as_herdr(stream, |s| {
                        let mut bytes = vec![0u8; 64 * 1024];
                        match s.read(&mut bytes) {
                            Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()),
                            Ok(n) => Ok(Some(bytes[..n].to_vec())),
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                            Err(e) => Err(e),
                        }
                    });
                });
            }
        });
        path
    }

    /// The same on a named pipe, as herdr serves on Windows: `PeekNamedPipe` says whether there is something to read.
    #[cfg(windows)]
    fn herdr_that_looks_and_sleeps(name: &str) -> PathBuf {
        use std::io::Read;
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PeekNamedPipe, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES};
        let path = PathBuf::from(format!("sesync-herdr-looks-{}-{name}", std::process::id()));
        let wide: Vec<u16> = format!(r"\\.\pipe\{}", path.display()).encode_utf16().chain([0]).collect();
        let (ready, listening) = std::sync::mpsc::channel();
        std::thread::spawn(move || loop {
            // SAFETY: the name ends with a zero, and the handle is owned by the file made of it.
            let pipe = unsafe {
                let handle = CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, std::ptr::null());
                std::fs::File::from_raw_handle(handle as _)
            };
            let _ = ready.send(());
            // SAFETY: an open pipe handle; a client that came first is reported as an error, and is connected all the same.
            unsafe { ConnectNamedPipe(pipe.as_raw_handle() as _, std::ptr::null_mut()) };
            std::thread::spawn(move || {
                serve_as_herdr(pipe, |s| {
                    let mut there = 0u32;
                    // SAFETY: an open pipe handle, and a count to write to.
                    let ok = unsafe { PeekNamedPipe(s.as_raw_handle() as _, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut there, std::ptr::null_mut()) };
                    match (ok, there) {
                        (0, _) => Err(std::io::ErrorKind::BrokenPipe.into()),
                        (_, 0) => Ok(None),
                        _ => {
                            let mut bytes = vec![0u8; there as usize];
                            s.read_exact(&mut bytes).map(|()| Some(bytes))
                        }
                    }
                });
            });
        });
        listening.recv().unwrap();
        path
    }

    /// The middle of the times `call` takes, and all of them. A single one may be late: a busy machine can stop this thread
    /// between its connect and its write.
    fn times(mut call: impl FnMut()) -> (Duration, Vec<Duration>) {
        let mut took: Vec<Duration> = (0..21)
            .map(|_| {
                let at = Instant::now();
                call();
                at.elapsed()
            })
            .collect();
        took.sort();
        (took[took.len() / 2], took)
    }

    #[test]
    fn a_request_is_there_when_herdr_looks_for_it() {
        let path = herdr_that_looks_and_sleeps("requests");
        let herdr = Socket::new(&path);
        let ids: Vec<String> = (1..=400).map(|n| format!("w{n}:p1")).collect();
        let mut held = herdr.hold_pane_size("w1:p1", 80, 24).unwrap();
        let checks: Vec<(&str, Box<dyn FnMut() + '_>)> = vec![
            ("a call", Box::new(|| drop(herdr.call("pane.send_text", json!({ "pane_id": "w1:p1", "text": "x" })).unwrap()))),
            ("a long call", Box::new(|| drop(herdr.call("pane.send_text", json!({ "pane_id": "w1:p1", "text": "x".repeat(30_000) })).unwrap()))),
            ("the subscription", Box::new(|| drop(herdr.status_events(&ids).unwrap()))),
            ("a size", Box::new(|| drop(herdr.hold_pane_size("w1:p1", 80, 24).unwrap()))),
            ("a size held already, before each key", Box::new(move || held.reassert().unwrap())),
        ];
        for (what, call) in checks {
            let (middle, all) = times(call);
            assert!(middle < LOOKS_AGAIN / 2, "{what}: herdr found nothing and slept; the times were {all:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_herdr_started_again_has_another_name() {
        let path = herdr_that_looks_and_sleeps("names");
        let first = server_name(&path).unwrap();
        assert_eq!(server_name(&path), Some(first.clone()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(server_name(&path), None);
        std::thread::sleep(Duration::from_millis(20));
        let _again = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert_ne!(server_name(&path), Some(first));
    }

    /// herdr finds nothing on each first connection. A read is asked again; what types is sent once, however late.
    #[cfg(unix)]
    #[test]
    fn a_read_that_came_too_late_is_asked_again_and_a_key_never() {
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("sesync-herdr-late-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("herdr.sock");
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (tell, asked) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for (n, mut stream) in listener.incoming().flatten().enumerate() {
                let tell = tell.clone();
                std::thread::spawn(move || {
                    if n == 0 || n == 2 {
                        std::thread::sleep(LOOKS_AGAIN * 3);
                    }
                    let mut line = String::new();
                    BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
                    let _ = tell.send(line);
                    let _ = stream.write_all(b"{\"id\":\"sesync\",\"result\":{\"type\":\"ok\"}}\n");
                });
            }
        });
        let herdr = Socket::new(&path);
        let at = Instant::now();
        herdr.call("pane.read", json!({ "pane_id": "w1:p1" })).unwrap();
        assert!(at.elapsed() < LOOKS_AGAIN * 2, "{:?}", at.elapsed());
        herdr.call("pane.send_text", json!({ "pane_id": "w1:p1", "text": "x" })).unwrap();
        std::thread::sleep(LOOKS_AGAIN * 4);
        let typed = asked.try_iter().filter(|line| line.contains("pane.send_text")).count();
        assert_eq!(typed, 1);
    }

    #[test]
    fn a_size_set_again_is_held_by_the_newer_connection() {
        let path = herdr_that_looks_and_sleeps("sizes");
        let mut lease = SocketPaneSize::open(&path, "w1:p1", 80, 24).unwrap();
        lease.resize(100, 30).unwrap();
        assert_eq!(lease.size, (100, 30));
        lease.reassert().unwrap();
        assert_eq!(lease.size, (100, 30));
        lease.path = path.with_file_name("no-herdr-here");
        assert!(lease.resize(50, 20).is_err());
        assert_eq!(lease.size, (100, 30), "the size that is still held");
        lease.conn.send(&request_line("x", "ping", json!({}))).expect("its connection is still open");
    }

    fn listed(id: &str, title: &str) -> Pane {
        Pane {
            pane_id: id.into(),
            terminal_id: format!("term_{id}"),
            tab_id: "t1".into(),
            focused: false,
            agent_status: "idle".into(),
            agent: Some("omp".into()),
            title: Some(title.into()),
            label: None,
            foreground_cwd: None,
            rows: None,
        }
    }

    #[test]
    fn a_kept_reading_serves_a_pane_whose_processes_are_listed_as_they_were() {
        let memo = ProcessMemo::new(Duration::from_secs(60));
        let first = vec![vec!["omp".to_string(), "--resume".to_string()]];
        let pane = listed("w1:p1", "π > one");
        let mut reads = 0;
        let got = memo.argvs(&pane, || {
            reads += 1;
            Ok(first.clone())
        });
        assert_eq!(got.unwrap(), first);
        let again = memo.argvs(&pane, || panic!("a pane listed as it was is not read again"));
        assert_eq!(again.unwrap(), first);
        let retitled = listed("w1:p1", "π ! one");
        let same_processes = memo.argvs(&retitled, || panic!("a title change does not change the processes"));
        assert_eq!(same_processes.unwrap(), first);
        let mut moved = listed("w1:p1", "π ! one");
        moved.agent = Some("claude".into());
        let changed = memo.argvs(&moved, || Ok(vec![vec!["claude".to_string(), "--resume".to_string(), "x".to_string()]]));
        assert_eq!(changed.unwrap()[0].len(), 3, "a pane whose agent changed is read again");
        assert_eq!(reads, 1);

        let stale = ProcessMemo::new(Duration::ZERO);
        stale.argvs(&pane, || Ok(first.clone())).unwrap();
        let mut read_again = false;
        stale.argvs(&pane, || {
            read_again = true;
            Ok(first.clone())
        }).unwrap();
        assert!(read_again, "a reading older than the maximum age is read again");
    }

    #[test]
    fn a_failed_read_is_not_kept() {
        let memo = ProcessMemo::new(Duration::from_secs(60));
        let pane = listed("w1:p2", "π > two");
        assert!(memo.argvs(&pane, || Err("herdr refused".into())).is_err());
        assert_eq!(memo.argvs(&pane, || Ok(Vec::new())).unwrap(), Vec::<Vec<String>>::new());
    }

    /// The spidair directories of one test, under a fresh temp dir. Returns the dirs and the root to remove.
    fn spidair_test_dirs(name: &str) -> (SpidairDirs, PathBuf) {
        let root = std::env::temp_dir().join(format!("sesync-spidair-pane-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = SpidairDirs { pane_dir: root.join("herdr-panes"), sessions_dir: root.join("agent").join("sessions") };
        std::fs::create_dir_all(&dirs.pane_dir).unwrap();
        std::fs::create_dir_all(dirs.sessions_dir.join("--work-a--")).unwrap();
        (dirs, root)
    }

    #[test]
    fn a_spidair_pane_file_names_the_session_file_its_pane_runs() {
        let (dirs, root) = spidair_test_dirs("file");
        let session = dirs.sessions_dir.join("--work-a--").join("2026-12-06T09-26-10-101Z_abc.jsonl");
        std::fs::write(&session, "{}\n").unwrap();
        let record = |pane: &str, file: &str| json!({"pane": pane, "pid": 1, "sessionId": "abc", "sessionFile": file}).to_string();
        let session_text = session.to_str().unwrap();
        std::fs::write(dirs.pane_dir.join("w5_p3A.json"), record("w5:p3A", session_text)).unwrap();
        assert_eq!(spidair_pane_session(&dirs, "w5:p3A").as_deref(), Some(session_text), "the pane's own file");

        assert_eq!(spidair_pane_session(&dirs, "w5:p9"), None, "no file for another pane");
        std::fs::write(dirs.pane_dir.join("w7_p1.json"), record("w7:p2", session_text)).unwrap();
        assert_eq!(spidair_pane_session(&dirs, "w7:p1"), None, "a record naming another pane is not this pane's");
        let outside = root.join("elsewhere.jsonl");
        std::fs::write(&outside, "{}\n").unwrap();
        std::fs::write(dirs.pane_dir.join("w6_p1.json"), record("w6:p1", outside.to_str().unwrap())).unwrap();
        assert_eq!(spidair_pane_session(&dirs, "w6:p1"), None, "a session file outside the sessions dir places nothing");
        let escaping = format!("{}/../../elsewhere.jsonl", dirs.sessions_dir.join("--work-a--").display());
        std::fs::write(dirs.pane_dir.join("w8_p1.json"), record("w8:p1", &escaping)).unwrap();
        assert_eq!(spidair_pane_session(&dirs, "w8:p1"), None, "a path that climbs out of the sessions dir places nothing");
        std::fs::write(dirs.pane_dir.join("w9_p1.json"), "not json").unwrap();
        assert_eq!(spidair_pane_session(&dirs, "w9:p1"), None, "an unreadable file places nothing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_spidair_pane_file_is_named_as_spidair_names_it() {
        assert_eq!(pane_file_name("w5:p1M"), "w5_p1M.json");
        assert_eq!(pane_file_name("w5:p1-2.x"), "w5_p1-2.x.json");
    }
}

/// EINVAL: 22 on Linux, macOS and the BSDs.
#[cfg(unix)]
const fn libc_einval() -> i32 {
    22
}
