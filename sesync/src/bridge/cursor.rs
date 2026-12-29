//! Where a pane's cursor is, for every viewer of it. `pane.read` gives the screen without the cursor, so it comes from
//! `herdr terminal session observe`, which streams the pane as it changes; each frame ends with the cursor's place.
//! One observer per pane and size is shared by its viewers and ends with the last one. Its frames also wake a
//! viewer's stream, so a change on the pane is sent at once instead of at the next poll. A herdr without `observe`
//! says nothing: the screen is shown without a cursor, as before.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// A herdr that could not be observed is not asked again for this long.
const RETRY: Duration = Duration::from_secs(60);
/// The longest frame line read; a full frame of a large pane is some tens of kilobytes.
const LINE_MOST: u64 = 8 * 1024 * 1024;

/// A pane's cursor: its row and column on the screen (from 1), whether it is shown, and its shape (DECSCUSR's
/// number, 0 for the terminal's own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub row: u32,
    pub col: u32,
    pub visible: bool,
    pub shape: u32,
}

impl Default for Cursor {
    fn default() -> Cursor {
        Cursor { row: 1, col: 1, visible: false, shape: 0 }
    }
}

impl Cursor {
    /// The bytes that put a terminal's cursor there, `rows_above` rows further down.
    pub fn sequence(self, rows_above: u32) -> String {
        let show = if self.visible { 'h' } else { 'l' };
        format!("\x1b[{};{}H\x1b[{} q\x1b[?25{show}", self.row + rows_above, self.col, self.shape)
    }
}

/// The cursor after `frame` (terminal bytes), from what was known before it: the last position (CUP), visibility
/// (DECTCEM) and shape (DECSCUSR) the frame sets.
pub fn read_frame(mut known: Cursor, frame: &[u8]) -> Cursor {
    let mut i = 0;
    while i + 1 < frame.len() {
        if frame[i] != 0x1b {
            i += 1;
            continue;
        }
        match frame[i + 1] {
            b'[' => {
                let start = i + 2;
                let Some(len) = frame[start..].iter().position(|b| (0x40..=0x7e).contains(b)) else { break };
                let body = &frame[start..start + len];
                let number = |text: &[u8]| std::str::from_utf8(text).ok().and_then(|t| t.parse::<u32>().ok());
                match (frame[start + len], body) {
                    (b'H' | b'f', _) if body.iter().all(|b| b.is_ascii_digit() || *b == b';') => {
                        let mut parts = body.split(|&b| b == b';').map(|p| number(p).unwrap_or(1).max(1));
                        known.row = parts.next().unwrap_or(1);
                        known.col = parts.next().unwrap_or(1);
                    }
                    (b'h', b"?25") => known.visible = true,
                    (b'l', b"?25") => known.visible = false,
                    (b'q', [digits @ .., b' ']) => known.shape = number(digits).unwrap_or(0),
                    _ => {}
                }
                i = start + len + 1;
            }
            // An OSC string (a link) ends at BEL or ST and sets no cursor.
            b']' => {
                let rest = &frame[i + 2..];
                let end = rest.iter().position(|&b| b == 0x07 || b == 0x1b).unwrap_or(rest.len());
                i += 2 + end + 1;
            }
            _ => i += 2,
        }
    }
    known
}

/// The frames and inputs a viewer has taken note of.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub frames: u64,
    pub inputs: u64,
}

/// What ended a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woke {
    Input,
    Frame,
    Late,
}

#[derive(Default)]
struct State {
    /// Frames read so far.
    frames: u64,
    /// Inputs that were typed into the pane through this bridge.
    inputs: u64,
    cursor: Cursor,
    ended: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

/// A running `observe` of one pane at one size.
pub struct Observer {
    shared: Arc<Shared>,
    child: Option<Child>,
}

impl Drop for Observer {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Observer {
    /// Read the frames `command` writes, one JSON object a line. None when it cannot be started.
    pub fn start(mut command: Command) -> Option<Observer> {
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let out = child.stdout.take();
        let shared = Arc::new(Shared::default());
        let observer = Observer { shared: Arc::clone(&shared), child: Some(child) };
        let mut out = BufReader::new(out?);
        std::thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut out).take(LINE_MOST).read_until(b'\n', &mut line) {
                    Ok(n) if n > 0 && line.ends_with(b"\n") => {}
                    _ => break,
                }
                let Ok(frame) = serde_json::from_slice::<serde_json::Value>(&line) else { continue };
                let Some(bytes) = frame["bytes"].as_str().and_then(|b| STANDARD.decode(b).ok()) else { continue };
                let mut state = shared.state.lock();
                state.cursor = read_frame(state.cursor, &bytes);
                state.frames += 1;
                shared.changed.notify_all();
            }
            shared.state.lock().ended = true;
            shared.changed.notify_all();
        });
        Some(observer)
    }

    /// The cursor, once a frame has been read.
    pub fn cursor(&self) -> Option<Cursor> {
        let state = self.shared.state.lock();
        (state.frames > 0).then_some(state.cursor)
    }

    /// Wait until something `seen` does not count happens, or `timeout`; `seen` then counts it. A frame ends the wait only
    /// with `frames`; an input always does.
    pub fn wait(&self, seen: &mut Seen, frames: bool, timeout: Duration) -> Woke {
        let until = Instant::now() + timeout;
        let mut state = self.shared.state.lock();
        // Once it ended, no frame will come: the caller's poll goes on without it.
        while state.inputs == seen.inputs && (!frames || state.frames == seen.frames || state.ended) {
            if self.shared.changed.wait_until(&mut state, until).timed_out() {
                break;
            }
        }
        let woke = match (state.inputs != seen.inputs, frames && state.frames != seen.frames) {
            (true, _) => Woke::Input,
            (_, true) => Woke::Frame,
            _ => Woke::Late,
        };
        seen.inputs = state.inputs;
        if frames {
            seen.frames = state.frames;
        }
        woke
    }

    /// Something was typed into the pane: its viewers look for the answer now.
    pub fn typed(&self) {
        self.shared.state.lock().inputs += 1;
        self.shared.changed.notify_all();
    }

    /// What has happened so far.
    pub fn now(&self) -> Seen {
        let state = self.shared.state.lock();
        Seen { frames: 0, inputs: state.inputs }
    }

    /// It ended before its first frame: this herdr cannot be observed.
    fn failed(&self) -> bool {
        let state = self.shared.state.lock();
        state.ended && state.frames == 0
    }
}

type Key = (String, String, u32, u32);
static RUNNING: Mutex<Option<HashMap<Key, Weak<Observer>>>> = Mutex::new(None);
static REFUSED: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// Something was typed into the terminal `terminal_id` of the herdr at `socket`: see [`Observer::typed`].
pub fn typed(socket: &Path, terminal_id: &str) {
    let socket = socket.display().to_string();
    let watching: Vec<Arc<Observer>> = RUNNING
        .lock()
        .iter()
        .flatten()
        .filter(|((at, terminal, _, _), _)| *at == socket && terminal == terminal_id)
        .filter_map(|(_, observer)| observer.upgrade())
        .collect();
    watching.iter().for_each(|o| o.typed());
}

/// The observer of the terminal `terminal_id` at `cols` x `rows` on the herdr at `socket`, shared with every other
/// viewer of it. It does not resize the pane; its frames are cropped to the size, so the pane's own is given.
pub fn shared(socket: &Path, terminal_id: &str, cols: u32, rows: u32) -> Option<Arc<Observer>> {
    let socket_name = socket.display().to_string();
    if REFUSED.lock().as_ref().is_some_and(|(s, at)| *s == socket_name && at.elapsed() < RETRY) {
        return None;
    }
    let key = (socket_name.clone(), terminal_id.to_string(), cols, rows);
    let mut running = RUNNING.lock();
    let running = running.get_or_insert_with(HashMap::new);
    running.retain(|_, o| o.strong_count() > 0);
    if let Some(found) = running.get(&key).and_then(Weak::upgrade) {
        if found.failed() {
            *REFUSED.lock() = Some((socket_name, Instant::now()));
            running.remove(&key);
            return None;
        }
        return Some(found);
    }
    let bin = std::env::var("HERDR_BIN_PATH").ok().filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "herdr".into());
    let mut command = Command::new(bin);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("HERDR_") {
            command.env_remove(name);
        }
    }
    command
        .env("HERDR_SOCKET_PATH", socket)
        .args(["terminal", "session", "observe", terminal_id, "--cols", &cols.to_string(), "--rows", &rows.to_string()]);
    let observer = Arc::new(Observer::start(command)?);
    running.insert(key, Arc::downgrade(&observer));
    Some(observer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame as herdr 0.9.5 writes it: the screen, the cursor's place and visibility, then both again.
    const FRAME: &[u8] = b"\x1b[?2026h\x1b[?25l\x1b]8;;\x1b\\\x1b[39;4H\x1b[0;39;49ma\x1b[0m\x1b[39;5H\x1b[?25h\x1b[?2026l\x1b[39;5H\x1b[?25h";

    #[test]
    fn the_cursor_is_read_from_the_end_of_a_frame() {
        let c = read_frame(Cursor::default(), FRAME);
        assert_eq!(c, Cursor { row: 39, col: 5, visible: true, shape: 0 });
        let hidden = read_frame(c, b"\x1b[?25l\x1b[2;11H\x1b[5 q\x1b]8;;https://x/[9;9H\x1b\\link");
        assert_eq!(hidden, Cursor { row: 2, col: 11, visible: false, shape: 5 }, "a link's text sets nothing");
        assert_eq!(read_frame(hidden, b"text"), hidden, "a frame that moves nothing keeps what was known");
        assert_eq!(read_frame(Cursor::default(), b"\x1b[H\x1b[?25h"), Cursor { row: 1, col: 1, visible: true, shape: 0 });
        assert_eq!(read_frame(c, b"\x1b[3;"), c, "a cut sequence is left");
    }

    #[test]
    fn the_sequence_puts_a_cursor_there() {
        let c = Cursor { row: 3, col: 7, visible: true, shape: 6 };
        assert_eq!(c.sequence(0), "\x1b[3;7H\x1b[6 q\x1b[?25h");
        assert_eq!(read_frame(Cursor::default(), c.sequence(10).as_bytes()), Cursor { row: 13, ..c });
    }

    #[cfg(unix)]
    fn fake(script: &str) -> Observer {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        Observer::start(command).expect("sh runs")
    }

    #[cfg(unix)]
    #[test]
    fn frames_wake_the_viewer_and_give_the_cursor() {
        let line = format!(r#"{{"type":"terminal.frame","seq":1,"bytes":"{}"}}"#, STANDARD.encode(FRAME));
        let o = fake(&format!("sleep 0.2; printf '%s\\n' '{line}'; exec sleep 5"));
        assert_eq!(o.cursor(), None);
        let (mut seen, started) = (Seen::default(), Instant::now());
        assert_eq!(o.wait(&mut seen, true, Duration::from_secs(4)), Woke::Frame);
        assert!(started.elapsed() < Duration::from_secs(3), "the frame wakes the wait");
        assert_eq!((seen.frames, o.cursor().map(|c| (c.row, c.col))), (1, Some((39, 5))));
    }

    #[cfg(unix)]
    #[test]
    fn an_input_wakes_the_viewer_also_where_a_frame_does_not() {
        let line = format!(r#"{{"type":"terminal.frame","seq":1,"bytes":"{}"}}"#, STANDARD.encode(FRAME));
        let o = Arc::new(fake(&format!("printf '%s\\n' '{line}'; exec sleep 5")));
        while o.cursor().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut seen = o.now();
        assert_eq!(o.wait(&mut seen, false, Duration::from_millis(50)), Woke::Late, "the frame is not waited for");
        let typing = Arc::clone(&o);
        let typist = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            typing.typed();
        });
        let started = Instant::now();
        assert_eq!(o.wait(&mut seen, false, Duration::from_secs(4)), Woke::Input);
        assert!(started.elapsed() < Duration::from_secs(3));
        typist.join().unwrap();
        assert_eq!(o.wait(&mut seen, true, Duration::from_secs(4)), Woke::Frame, "the frame before it is still news");
    }

    #[cfg(unix)]
    #[test]
    fn a_herdr_without_observe_ends_quietly_and_the_wait_still_paces_the_poll() {
        let o = fake("echo 'error: unknown command' >&2; exit 2");
        let mut seen = Seen::default();
        o.wait(&mut seen, true, Duration::from_millis(200));
        o.wait(&mut seen, true, Duration::from_millis(100));
        assert!(o.failed() && o.cursor().is_none());
        let started = Instant::now();
        o.wait(&mut seen, true, Duration::from_millis(100));
        assert!(started.elapsed() >= Duration::from_millis(90), "it does not spin once ended");
    }
}
