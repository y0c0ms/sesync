//! `sesync machine attach`: another machine's conversation pane, live in this terminal. The bridge streams the
//! pane's screen as full repaints (JSON `terminal.subscribe`); each is drawn cut to this window, bottom rows
//! kept, with autowrap off so a wider remote pane is cut at the right edge instead of wrapping. The pane's history
//! arrives as `history` events and is pushed into this terminal's own scrollback, so the terminal (or the herdr tab
//! attach runs in) scrolls back through it as through any output. Keys go to the pane as typing (`terminal.send`
//! text, as the phone's terminal keyboard sends them), so Enter there is typing, not a prompt turn; Ctrl+V pastes
//! this machine's clipboard (`paste.rs`), never the other one's. Ctrl-] detaches. This terminal's cursor is put where
//! the pane's is (`cursor` events), so text can be corrected in place.
//! Run inside a herdr tab, this is a remote terminal tab.
//!
//! The bridge holds the pane at this window's size while attached, as for the phone (`viewport`); a pane bigger than
//! the window (another viewer used it last, or herdr cannot hold it) is cut, and the status line says so.
//!
//! A program that uses the mouse (the bridge declares it at the head of each screen) keeps its own history, which
//! is not in this terminal's scrollback: for it, this terminal reports the mouse and clicks, the wheel, swipes and
//! selections go to the pane (`mouse.rs`). What a selection copies arrives on this machine's clipboard. F12 gives the
//! mouse back to this terminal; so does every way out.

use super::client::{self, Reader, Writer};
use super::mouse::{Input, Typed, View, MOUSE_OFF, MOUSE_ON};
use super::paste::{self, Pasted};
use super::store::Machine;
use crate::bridge::stream::{push_history, MOUSE_APP_MODES, REPAINT};
use crate::session_cols::display_safe;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The key that leaves an attached pane, as telnet's escape: Ctrl-].
pub const DETACH: u8 = 0x1d;
/// How often the window size is checked, so a resized window is drawn again.
const SIZE_EVERY: Duration = Duration::from_millis(400);

/// The conversation `query` names among `worktree.ps` rows: its worktree id; else its title, ignoring case;
/// else the one title that contains it. Two that fit equally is an error that lists their ids.
pub fn pick<'a>(rows: &'a [Value], query: &str) -> Result<&'a Value, String> {
    let title = |r: &Value| r["displayName"].as_str().unwrap_or("").to_lowercase();
    let wanted = query.to_lowercase();
    let exact: Vec<&Value> = rows.iter().filter(|r| r["worktreeId"] == query).collect();
    let named: Vec<&Value> = rows.iter().filter(|r| title(r) == wanted).collect();
    let partial: Vec<&Value> = rows.iter().filter(|r| title(r).contains(&wanted)).collect();
    for fits in [exact, named, partial] {
        match fits.as_slice() {
            [] => continue,
            [only] => return Ok(only),
            several => {
                let list: Vec<String> = several
                    .iter()
                    .map(|r| format!("  {}  {}  {}", r["displayName"].as_str().unwrap_or(""), r["path"].as_str().unwrap_or(""), r["worktreeId"].as_str().unwrap_or("")))
                    .collect();
                return Err(format!("{query:?} fits {} conversations; name one by its id:\n{}", several.len(), list.join("\n")));
            }
        }
    }
    Err(format!("no conversation named {query:?} (see `sesync machine list`)"))
}

/// How long the status line says that something was copied.
const NOTE: Duration = Duration::from_secs(3);
/// How often a selection resting at an edge scrolls one step.
const EDGE_EVERY: Duration = Duration::from_millis(100);
/// The status line's mouse part: none for a program without the mouse, else whether its events are taken here.
type Mouse = Option<bool>;

/// The status line for a window `cols` wide: the keys first, in the longest words that leave room for a name, then
/// the machine and title, cut with an ellipsis.
fn status_line(cols: u16, note: Option<&str>, mouse: Mouse, machine: &str, title: &str) -> String {
    let hints: &[&str] = match mouse {
        None => &["Ctrl-] detaches", "^] detach"],
        Some(true) => &[
            "Ctrl-] detaches · wheel or up/down swipe scrolls · drag sideways or hold first to copy · Ctrl+V pastes from here",
            "Ctrl-] detaches · swipe up/down scrolls · drag sideways or hold to copy",
            "^] detach · swipe scrolls · sideways drag copies",
            "^] detach · sideways drag copies",
            "^] detach · drag → copies",
        ],
        Some(false) => &[
            "Ctrl-] detaches · mouse off: drag is this terminal's · F12 back",
            "Ctrl-] detach · drag is this terminal's · F12 back",
            "^] detach · F12 back",
        ],
    };
    // A space each side of the line.
    let room = usize::from(cols).saturating_sub(2);
    let name = display_safe(&format!("{machine} · {title}"));
    let wanted = name.width().min(20) + 3;
    if let Some(note) = note {
        return cut(&format!("{note} · {name}"), room);
    }
    let hint = hints.iter().find(|h| h.width() + wanted <= room).or(hints.last()).copied().unwrap_or("");
    cut(&format!("{hint} · {name}"), room)
}

/// `text` in at most `width` cells, the rest an ellipsis.
fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > width {
            break;
        }
        out.push(c);
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// The cells `line` takes, its escape sequences aside.
fn width_of(line: &str) -> usize {
    let mut width = 0;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            width += c.width().unwrap_or(0);
            continue;
        }
        match chars.next() {
            // CSI: parameters up to its final byte. OSC: a string up to BEL or ST.
            Some('[') => {
                chars.find(|c| ('\x40'..='\x7e').contains(c));
            }
            Some(']') => {
                chars.find(|&c| c == '\x07' || c == '\\');
            }
            _ => {}
        }
    }
    width
}

/// What of the pane this window does not show, said first on the status line, with how to see it: typing sizes the pane
/// for this window again where the bridge holds it (`held`), else only smaller text shows it. None when all of it is
/// there. The columns are measured on the screen itself, so the word holds whoever sized the pane last. Rows above the
/// window count only for a full-screen program (`all_rows`): a shell's are in this terminal's scrollback.
fn cut_note(frame: &str, (cols, rows): (u16, u16), all_rows: bool, held: bool) -> Option<String> {
    let lines = lines_of(frame);
    let wide = lines.iter().map(|l| width_of(l)).max().unwrap_or(0).saturating_sub(usize::from(cols));
    let tall = if all_rows { lines.len().saturating_sub(usize::from(rows.max(2)) - 1) } else { 0 };
    let what = match (wide, tall) {
        (0, 0) => return None,
        (w, 0) => format!("{w} columns cut"),
        (0, t) => format!("{t} rows cut"),
        (w, t) => format!("{w} columns, {t} rows cut"),
    };
    let how = if held { "type to fit, or Ctrl - (smaller text)" } else { "Ctrl - (smaller text)" };
    Some(format!("{what}: {how}"))
}

/// The rows of the screen a `frame` (a repaint) draws.
fn lines_of(frame: &str) -> Vec<&str> {
    // The modes a phone's emulator is given (mouse, alternate screen) are not written to this terminal as they are:
    // attach turns on what it needs itself, and turns it off again.
    let frame = frame.strip_prefix(MOUSE_APP_MODES).unwrap_or(frame);
    let body = frame.strip_prefix(REPAINT).unwrap_or(frame);
    body.strip_suffix("\r\n").unwrap_or(body).split("\r\n").collect()
}

/// The pane's cursor, as the bridge sends it (`cursor` events): its row and column on the pane's screen from 1, whether
/// it is shown, and its shape (DECSCUSR's number).
#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    row: usize,
    col: usize,
    visible: bool,
    shape: u64,
}

impl Cursor {
    fn of(event: &Value) -> Cursor {
        let number = |key: &str| event[key].as_u64().unwrap_or(0);
        let visible = event["visible"].as_bool() == Some(true);
        Cursor { row: number("row") as usize, col: number("col") as usize, visible, shape: number("shape") }
    }
}

/// What puts this terminal's cursor where the pane's is on the screen drawn for `frame`, or hides it: hidden in the
/// pane, or on a row or column this window does not show.
fn place(cursor: Option<Cursor>, frame: &str, (cols, rows): (u16, u16)) -> String {
    let room = usize::from(rows.max(2)) - 1;
    let cut = lines_of(frame).len().saturating_sub(room);
    match cursor {
        Some(c) if c.visible && c.row > cut && c.row - cut <= room && (1..=usize::from(cols)).contains(&c.col) => {
            format!("\x1b[{};{}H\x1b[{} q\x1b[?25h", c.row - cut, c.col, c.shape)
        }
        _ => "\x1b[?25l".to_string(),
    }
}

/// What this terminal shows: the screen and the cursor last written.
#[derive(Default)]
struct Shown {
    screen: String,
    cursor: String,
}

impl Shown {
    /// The screen is drawn again at the next [`redraw`], same as before or not.
    fn clear(&mut self) {
        self.screen.clear();
        self.cursor.clear();
    }
}

/// Write the screen for `frame` and the cursor, what of them is not shown already. A screen is written as one update
/// (synchronized output) with the cursor hidden meanwhile, so it does not jump over it.
fn redraw(shown: &mut Shown, frame: &str, (cols, rows): (u16, u16), status: &str, cursor: Option<Cursor>, out: &impl Fn(&str)) {
    let screen = render(frame, rows, status);
    let cursor = place(cursor, frame, (cols, rows));
    if screen != shown.screen {
        out(&format!("\x1b[?2026h\x1b[?25l{screen}{cursor}\x1b[?2026l"));
    } else if cursor != shown.cursor {
        out(&cursor);
    }
    (shown.screen, shown.cursor) = (screen, cursor);
}

/// One screen to draw: the remote `frame` (a repaint) cut to `rows` lines of this window, the bottom ones kept,
/// with `status` on the last line. Drawn over the screen from the top: each row ends its colours and clears the
/// rest of its line, and what is left below is cleared. Never a whole-screen clear (ED 2): some terminals keep a
/// cleared screen in their scrollback, which would fill it with every repaint.
pub fn render(frame: &str, rows: u16, status: &str) -> String {
    let lines = lines_of(frame);
    let room = usize::from(rows.max(2)) - 1;
    let shown = &lines[lines.len().saturating_sub(room)..];
    let mut out = String::from("\x1b[H");
    for line in shown {
        // Cleared first: with autowrap off the cursor stays on the last column of a full row, and clearing after it
        // would blank that cell.
        out.push_str("\x1b[0m\x1b[K");
        out.push_str(line);
        out.push_str("\x1b[0m\r\n");
    }
    out.push_str("\x1b[J");
    out.push_str(&format!("\x1b[{rows};1H\x1b[0;7m {status} \x1b[0m"));
    out
}

/// Write to the terminal. A terminal that has gone (a hangup) is not an error here: attach is ending then.
pub(crate) fn write_out(text: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// The signals that end attach: the terminal closed, or somebody asked the process to stop. Raw mode turns Ctrl-C
/// into typing, so these come from outside.
#[cfg(unix)]
pub(crate) struct Signals([tokio::signal::unix::Signal; 4]);

#[cfg(unix)]
impl Signals {
    pub(crate) fn watch() -> Result<Signals, String> {
        use tokio::signal::unix::{signal, SignalKind};
        let one = |kind| signal(kind).map_err(|e| format!("cannot watch for signals: {e}"));
        Ok(Signals([one(SignalKind::terminate())?, one(SignalKind::hangup())?, one(SignalKind::interrupt())?, one(SignalKind::quit())?]))
    }

    pub(crate) async fn any(&mut self) {
        let [a, b, c, d] = &mut self.0;
        tokio::select! { _ = a.recv() => {}, _ = b.recv() => {}, _ = c.recv() => {}, _ = d.recv() => {} }
    }
}

#[cfg(not(unix))]
pub(crate) struct Signals;

#[cfg(not(unix))]
impl Signals {
    pub(crate) fn watch() -> Result<Signals, String> {
        Ok(Signals)
    }

    pub(crate) async fn any(&mut self) {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Restores the terminal however attach ends.
struct Screen;

impl Screen {
    fn enter() -> Result<Screen, String> {
        crossterm::terminal::enable_raw_mode().map_err(|e| format!("cannot take over the terminal: {e}"))?;
        enable_vt_input();
        // The main screen, whose scrollback takes the pane's history; no autowrap; no cursor until the pane says
        // where its own is.
        // Bracketed paste, so a paste from this terminal reaches the pane as one.
        write_out("\x1b[?2004h\x1b[?7l\x1b[?25l\x1b[H\x1b[J");
        Ok(Screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // The mouse goes back first; then a moment, still raw, so reports already on their way are read here and
        // not printed at the shell's prompt. The last screen stays above that prompt.
        write_out(MOUSE_OFF);
        std::thread::sleep(Duration::from_millis(60));
        write_out("\x1b[?2004l\x1b[0 q\x1b[?25h\x1b[?7h\r\n");
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Windows consoles hand keys to a program as escape sequences only in virtual-terminal input mode.
#[cfg(windows)]
pub(crate) fn enable_vt_input() {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_INPUT, STD_INPUT_HANDLE};
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(input, &mut mode) != 0 {
            SetConsoleMode(input, mode | ENABLE_VIRTUAL_TERMINAL_INPUT);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn enable_vt_input() {}

/// The waits between tries to reach the machine again, the last one repeating.
pub(crate) const BACKOFF: [u64; 5] = [1, 2, 4, 8, 15];
/// A link that lived this long starts the waits over when it breaks, as does a bridge that says it restarts.
pub(crate) const STEADY: Duration = Duration::from_secs(10);
/// How often an attach pings the bridge, and how long nothing may come from it before the link counts as dead (a
/// sleeping laptop or a network gone leaves no error).
pub(crate) const PING_EVERY: Duration = Duration::from_secs(5);
pub(crate) const QUIET: Duration = Duration::from_secs(20);
/// How long a send may wait on a link before it counts as dead.
pub(crate) const SEND: Duration = Duration::from_secs(10);

/// The conversation attached, as it is found again after a lost link.
struct Target {
    machine: Machine,
    query: String,
    open: bool,
    client: String,
    /// The conversation's worktree id and title, once found.
    worktree: Option<String>,
    title: String,
    /// Tries in a row that found no pane: the second says it was closed (the first may be the bridge still starting).
    missing: u32,
}

/// One connection with the pane's stream open.
struct Link {
    writer: Writer,
    reader: Reader,
    stream: String,
    terminal: String,
}

/// Why no link was made.
enum Refusal {
    /// Trying again would not help: the words for the user.
    Final(String),
    /// Trying again may: what went wrong, for the log.
    Again(String),
}

/// A link's error, told apart: a refused pairing is final.
fn refused(machine: &str, error: String) -> Refusal {
    if error.contains(client::REFUSED_PAIRING) {
        Refusal::Final(format!(
            "{machine} no longer accepts this machine's pairing. Pair it again there with `sesync bridge pair`, or grant it from the phone."
        ))
    } else {
        Refusal::Again(error)
    }
}

/// Connect to the machine, find the conversation's pane and subscribe to it at this window's size.
async fn link(target: &mut Target, size: (u16, u16)) -> Result<Link, Refusal> {
    let name = target.machine.name.clone();
    let (mut writer, mut reader) = client::connect(&target.machine).await.map_err(|e| refused(&name, e))?;
    let list = client::call(&mut writer, &mut reader, "worktree.ps", json!({})).await.map_err(|e| refused(&name, e))?;
    let rows = list["worktrees"].as_array().cloned().unwrap_or_default();
    let found = match &target.worktree {
        None => Some(pick(&rows, &target.query).map_err(Refusal::Final)?),
        Some(worktree) => rows.iter().find(|r| r["worktreeId"] == worktree.as_str()),
    };
    let pane = found.and_then(|row| row["agents"][0]["paneKey"].as_str()).map(str::to_string);
    let first = target.worktree.is_none();
    if let Some(row) = found {
        if first {
            target.title = row["displayName"].as_str().unwrap_or(&target.query).to_string();
            target.worktree = Some(row["worktreeId"].as_str().unwrap_or("").to_string());
        }
    }
    let title = target.title.clone();
    let terminal = match pane {
        Some(handle) => handle,
        None if first && !target.open => {
            return Err(Refusal::Final(format!(
                "{title} is not open on {name}; add --open to resume it in that machine's herdr (only if it is not running there)"
            )))
        }
        None if first => {
            let worktree = target.worktree.clone().unwrap_or_default();
            let opened = client::call(&mut writer, &mut reader, "session.tabs.createTerminal", json!({ "worktree": format!("id:{worktree}") }))
                .await
                .map_err(|e| Refusal::Final(format!("{title} is not open on {name} and could not be opened: {e}")))?;
            opened["tab"]["terminal"].as_str().ok_or_else(|| Refusal::Final("the machine opened no terminal".into()))?.to_string()
        }
        None => {
            target.missing += 1;
            return Err(if target.missing > 1 {
                Refusal::Final(format!("{title} was closed on {name}."))
            } else {
                Refusal::Again(format!("{title} has no pane on {name} yet"))
            });
        }
    };
    target.missing = 0;
    // The bridge holds the pane at this window's size while attached, as it does for the phone, and gives it back when
    // the connection ends.
    let params = json!({ "terminal": terminal, "client": { "id": target.client }, "viewport": viewport(size) });
    let stream = writer.request("terminal.subscribe", params).await.map_err(Refusal::Again)?;
    Ok(Link { writer, reader, stream, terminal })
}

/// What the window shows and what the keys did, kept across links.
struct Window {
    keys: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    signals: Signals,
    size: (u16, u16),
    /// The pane's screen last received.
    frame: String,
    shown: Shown,
    input: Input,
    /// Whether the user leaves the mouse to the remote program, and whether this terminal was told to report it.
    capture: bool,
    reporting: bool,
    note: Option<(String, tokio::time::Instant)>,
}

/// How a link ended.
enum Ended {
    /// The user left, or a signal ended attach.
    Left,
    /// The link is gone or the pane's stream ended: it is looked for again.
    Lost { why: String, restarting: bool },
}

/// Attach to the conversation `query` names on `machine` until Ctrl-], or until the pane is closed or the pairing
/// revoked: a lost link is made again. A conversation not open in the machine's herdr is opened there first only with
/// `open`, as the phone's Resume does: a bridge that misses an open pane (an older one, or a pane it cannot place)
/// would otherwise start a second agent on a running conversation.
pub async fn run(machine: &Machine, query: &str, open: bool) -> Result<String, String> {
    let host = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).unwrap_or_default();
    let mut target = Target {
        machine: machine.clone(),
        query: query.to_string(),
        open,
        client: format!("sesync-machine-{host}"),
        worktree: None,
        title: query.to_string(),
        missing: 0,
    };
    let size = crossterm::terminal::size().map_err(|e| e.to_string())?;
    // The first try is made before the screen is taken over, so a mistyped name is said at the prompt.
    let first = match link(&mut target, size).await {
        Ok(link) => Some(link),
        Err(Refusal::Final(said)) => return Err(said),
        Err(Refusal::Again(why)) => {
            log(&machine.name, &why);
            None
        }
    };
    let signals = Signals::watch()?;
    let screen = Screen::enter()?;
    let mut window = Window {
        keys: keyboard(),
        signals,
        size,
        frame: String::new(),
        shown: Shown::default(),
        input: Input::default(),
        capture: true,
        reporting: false,
        note: None,
    };
    let result = session(&mut window, &mut target, first).await;
    drop(screen);
    result
}

/// Mirror the pane, and make the link again whenever it breaks.
async fn session(window: &mut Window, target: &mut Target, mut next: Option<Link>) -> Result<String, String> {
    let mut tries = 0;
    let mut restarting = false;
    let mut typed_meanwhile = false;
    let mut again = false;
    loop {
        let link = match next.take() {
            Some(link) => link,
            None => match reconnect(window, target, &mut tries, restarting, &mut typed_meanwhile).await {
                Ok(Some(link)) => link,
                Ok(None) => return Ok(format!("Left {} on {}.", target.title, target.machine.name)),
                Err(said) => return Ok(said),
            },
        };
        if again {
            let said = if typed_meanwhile { "Connected again. What you typed meanwhile was not sent" } else { "Connected again" };
            window.note = Some((said.to_string(), tokio::time::Instant::now()));
        }
        let since = std::time::Instant::now();
        match mirror(window, target, link, again).await? {
            Ended::Left => return Ok(format!("Left {} on {}.", target.title, target.machine.name)),
            Ended::Lost { why, restarting: back } => {
                log(&target.machine.name, &why);
                restarting = back;
                if back || since.elapsed() > STEADY {
                    tries = 0;
                }
                typed_meanwhile = false;
                again = true;
            }
        }
    }
}

/// The status line while the machine is out of reach, for a window `cols` wide.
fn lost_line(cols: u16, machine: &str, restarting: bool, seconds: u64) -> String {
    let what = if restarting { format!("{machine} is restarting, back in a moment") } else { "Connection lost, trying again".to_string() };
    let long = if seconds < 3 { "…".to_string() } else { format!("… ({seconds} s)") };
    let room = usize::from(cols).saturating_sub(2);
    let full = format!("{what}{long} · Ctrl-] leaves");
    cut(&if full.width() <= room { full } else { format!("Lost{long} · ^] leaves") }, room)
}

/// Wait, then try to link again, until one works: Ok(None) when the user leaves meanwhile, an error with the words for
/// the user when trying again cannot help. Keys typed meanwhile are not kept: sent later, they would act blind.
async fn reconnect(
    window: &mut Window,
    target: &mut Target,
    tries: &mut usize,
    restarting: bool,
    typed: &mut bool,
) -> Result<Option<Link>, String> {
    if window.reporting {
        window.reporting = false;
        write_out(MOUSE_OFF);
    }
    window.input = Input::default();
    let lost = std::time::Instant::now();
    let mut tick = tokio::time::interval(SIZE_EVERY);
    let machine = target.machine.name.clone();
    loop {
        // A restart is over in a moment: its first try is soon.
        let wait = match (restarting, *tries) {
            (true, 0) => Duration::from_millis(700),
            _ => Duration::from_secs(BACKOFF[(*tries).min(BACKOFF.len() - 1)]),
        };
        *tries += 1;
        let size = window.size;
        let attempt = async {
            tokio::time::sleep(wait).await;
            link(target, window_size().unwrap_or(size)).await
        };
        tokio::pin!(attempt);
        let outcome = loop {
            tokio::select! {
                outcome = &mut attempt => break outcome,
                bytes = window.keys.recv() => {
                    let Some(bytes) = bytes else { return Ok(None) };
                    for action in window.input.feed(&bytes, None, std::time::Instant::now()) {
                        match action {
                            Typed::Detach => return Ok(None),
                            _ => *typed = true,
                        }
                    }
                }
                _ = tick.tick() => {
                    if let Some(size) = window_size() {
                        if size != window.size {
                            window.size = size;
                            window.shown.clear();
                        }
                    }
                    let status = lost_line(window.size.0, &machine, restarting, lost.elapsed().as_secs());
                    redraw(&mut window.shown, &window.frame, window.size, &status, None, &write_out);
                }
                () = window.signals.any() => return Ok(None),
            }
        };
        match outcome {
            Ok(link) => return Ok(Some(link)),
            Err(Refusal::Final(said)) => return Err(said),
            Err(Refusal::Again(why)) => log(&machine, &why),
        }
    }
}

/// This window's size, when the terminal can say it.
fn window_size() -> Option<(u16, u16)> {
    crossterm::terminal::size().ok()
}

/// Blocking reads of stdin, on a thread of their own; the thread ends with the process.
pub(crate) fn keyboard() -> tokio::sync::mpsc::UnboundedReceiver<Vec<u8>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        let mut stdin = std::io::stdin();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    rx
}

/// Note a technical error for whoever looks into it: never anything typed or shown.
pub(crate) fn log(machine: &str, what: &str) {
    let dir = std::env::var_os("SESYNC_DIR").map(std::path::PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share/sesync"))
    });
    let Some(dir) = dir else { return };
    let path = dir.join("attach.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let _ = std::fs::create_dir_all(&dir);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut file) = options.open(path) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(file, "{now} {machine}: {what}");
    }
}

/// The part of a window `size` the pane is drawn in: the last row is the status line.
fn viewport((cols, rows): (u16, u16)) -> Value {
    json!({ "cols": cols, "rows": rows.saturating_sub(1).max(1) })
}

/// One `terminal.send`, `terminal.updateViewport` or ping, given up on after a while.
macro_rules! send {
    ($what:expr) => {
        match tokio::time::timeout(SEND, $what).await {
            Ok(Ok(sent)) => sent,
            Ok(Err(why)) => return Ok(Ended::Lost { why, restarting: false }),
            Err(_) => return Ok(Ended::Lost { why: "a send did not go out".into(), restarting: false }),
        }
    };
}

async fn mirror(window: &mut Window, target: &Target, link: Link, again: bool) -> Result<Ended, String> {
    let Link { mut writer, mut reader, stream, terminal } = link;
    let (machine, title, client) = (target.machine.name.as_str(), target.title.as_str(), target.client.as_str());
    let worktree = target.worktree.clone().unwrap_or_default();
    let mut tick = tokio::time::interval(SIZE_EVERY);
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut cursor = None;
    // Whether the remote program uses the mouse.
    let mut mouse_program = false;
    // Whether the bridge holds the pane at this window's size: its first screen says the size it has.
    let mut held = None;
    // A link made again brings the history again, already in this terminal's scrollback: until its first screen, none.
    let mut fresh = !again;
    let mut edge = tokio::time::interval(EDGE_EVERY);
    // The request whose reply brings the copied text.
    let mut copying: Option<String> = None;
    let mut held_since = tokio::time::Instant::now();
    // A paste on its way, and what was typed meanwhile, which goes in after it.
    let mut pasting: Option<tokio::task::JoinHandle<Pasted>> = None;
    let mut queued: VecDeque<Typed> = VecDeque::new();
    if let Some(size) = window_size() {
        if size != window.size {
            window.size = size;
            let params = json!({ "terminal": terminal, "client": { "id": client }, "viewport": viewport(size) });
            send!(writer.request("terminal.updateViewport", params));
        }
    }
    window.shown.clear();
    loop {
        tokio::select! {
            message = reader.next() => {
                let message = match message {
                    Ok(Some(message)) => message,
                    Ok(None) => {
                        let restarting = reader.restarting();
                        return Ok(Ended::Lost { why: "the bridge closed the connection".into(), restarting });
                    }
                    Err(why) => return Ok(Ended::Lost { why, restarting: false }),
                };
                if message["id"] != stream.as_str() {
                    // Replies to typing, and the one that brings the text the last selection copied.
                    if copying.is_none() || message["id"].as_str() != copying.as_deref() {
                        continue;
                    }
                    copying = None;
                    window.note = Some((take_copy(&message), tokio::time::Instant::now()));
                } else {
                    if let Err(why) = client::outcome(&message) {
                        return Ok(Ended::Lost { why: format!("the pane's stream: {why}"), restarting: false });
                    }
                    let result = &message["result"];
                    match result["type"].as_str() {
                        Some("scrollback" | "resized") => {
                            fresh = true;
                            held = held.or_else(|| Some(result["cols"] == viewport(window.size)["cols"]));
                            window.frame = result["serialized"].as_str().unwrap_or("").to_string();
                            mouse_program = window.frame.starts_with(MOUSE_APP_MODES);
                        }
                        Some("data") => {
                            let chunk = result["chunk"].as_str().unwrap_or("");
                            if chunk.starts_with(REPAINT) {
                                window.frame.clear();
                            }
                            window.frame.push_str(chunk);
                        }
                        Some("history") if fresh => {
                            let lines: Vec<String> = result["lines"]
                                .as_array()
                                .map(|rows| rows.iter().filter_map(|r| r.as_str().map(str::to_string)).collect())
                                .unwrap_or_default();
                            write_out(&push_history(&lines, u32::from(window.size.1)));
                            // The push left the screen blank: it is drawn again even if it is the same.
                            window.shown.clear();
                        }
                        Some("cursor") => cursor = Some(Cursor::of(result)),
                        Some("end") => return Ok(Ended::Lost { why: "the pane's stream ended".into(), restarting: false }),
                        _ => continue,
                    }
                }
            }
            typed = window.keys.recv() => {
                let Some(bytes) = typed else { return Ok(Ended::Left) };
                let view = mouse_program.then(|| View { rows: window.size.1, lines: lines_of(&window.frame).len() });
                let actions = window.input.feed(&bytes, view, std::time::Instant::now());
                held_since = tokio::time::Instant::now();
                for action in actions {
                    if action == Typed::Detach {
                        return Ok(Ended::Left);
                    }
                    queued.push_back(action);
                }
            }
            pasted = async { pasting.as_mut().expect("a paste on its way").await }, if pasting.is_some() => {
                pasting = None;
                let pasted = pasted.map_err(|e| format!("the paste stopped: {e}"))?;
                for piece in &pasted.send {
                    send!(type_into(&mut writer, &terminal, piece.as_bytes()));
                }
                window.note = Some((pasted.said, tokio::time::Instant::now()));
            }
            _ = edge.tick(), if window.reporting => {
                if let Some(bytes) = window.input.edge(View { rows: window.size.1, lines: lines_of(&window.frame).len() }) {
                    send!(type_into(&mut writer, &terminal, &bytes));
                }
                continue;
            }
            () = tokio::time::sleep_until(held_since + window.input.waiting().unwrap_or_default()), if window.input.waiting().is_some() => {
                let bytes = window.input.flush();
                send!(type_into(&mut writer, &terminal, &bytes));
            }
            _ = ping.tick() => {
                if reader.quiet_for() > QUIET {
                    return Ok(Ended::Lost { why: "nothing came from the bridge".into(), restarting: false });
                }
                send!(writer.ping());
                continue;
            }
            _ = tick.tick() => {
                let noted = window.note.as_ref().is_some_and(|n| n.1.elapsed() > NOTE);
                if noted {
                    window.note = None;
                }
                match window_size() {
                    Some(size) if size != window.size => {
                        window.size = size;
                        window.shown.clear();
                        let params = json!({ "terminal": terminal, "client": { "id": client }, "viewport": viewport(size) });
                        send!(writer.request("terminal.updateViewport", params));
                    }
                    _ if !noted => continue,
                    _ => {}
                }
            }
            () = window.signals.any() => return Ok(Ended::Left),
        }
        while pasting.is_none() {
            let Some(action) = queued.pop_front() else { break };
            match action {
                Typed::Send(bytes) => send!(type_into(&mut writer, &terminal, &bytes)),
                Typed::Copy(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let params = json!({ "terminal": terminal, "text": text, "copy": true });
                    copying = Some(send!(writer.request("terminal.send", params)));
                }
                Typed::Paste => {
                    pasting = Some(tokio::spawn(paste::paste(target.machine.clone(), worktree.clone())));
                    window.note = Some(("Pasting from this machine…".to_string(), tokio::time::Instant::now()));
                }
                Typed::Toggle => window.capture = !window.capture,
                Typed::Detach => return Ok(Ended::Left),
            }
        }
        if window.reporting != (mouse_program && window.capture) {
            window.reporting = !window.reporting;
            write_out(if window.reporting { MOUSE_ON } else { MOUSE_OFF });
        }
        let said = window
            .note
            .as_ref()
            .map(|n| n.0.clone())
            .or_else(|| cut_note(&window.frame, window.size, mouse_program, held == Some(true)));
        let status = status_line(window.size.0, said.as_deref(), mouse_program.then_some(window.capture), machine, title);
        redraw(&mut window.shown, &window.frame, window.size, &status, cursor, &write_out);
    }
}

/// Put the text a reply to a copying `terminal.send` brings on this machine's clipboard; what the status line says.
fn take_copy(reply: &Value) -> String {
    match reply["result"]["send"]["copied"].as_str().filter(|t| !t.is_empty()) {
        Some(text) => {
            copy_here(text);
            format!("Copied {} characters to this machine", text.chars().count())
        }
        None => "Nothing was copied to this machine".to_string(),
    }
}

/// `text` on the clipboard of this machine: by OSC 52 through this terminal (and herdr), and by `wl-copy` under
/// Wayland, for a terminal that refuses the sequence.
pub(crate) fn copy_here(text: &str) {
    write_out(&crate::clipboard::osc52_payload(text));
    if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let child = std::process::Command::new("wl-copy")
            .args(["--type", "text/plain"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            let stdin = child.stdin.take();
            let bytes = text.as_bytes().to_vec();
            // wl-copy forks to serve the clipboard and exits at once; it is waited for on a thread of its own.
            std::thread::spawn(move || {
                if let Some(mut stdin) = stdin {
                    let _ = stdin.write_all(&bytes);
                }
                let _ = child.wait();
            });
        }
    }
}

/// Type `bytes` into the pane, a large paste in pieces the bridge takes.
async fn type_into(writer: &mut Writer, terminal: &str, bytes: &[u8]) -> Result<(), String> {
    for piece in paste::pieces(&String::from_utf8_lossy(bytes)) {
        writer.request("terminal.send", json!({ "terminal": terminal, "text": piece })).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str) -> Value {
        json!({ "worktreeId": id, "displayName": title, "path": "/p" })
    }

    #[test]
    fn a_conversation_is_named_by_id_then_title_then_a_unique_part_of_its_title() {
        let rows = vec![row("r::a", "OTmain"), row("r::b", "OTmain"), row("r::c", "Fix login flow"), row("r::d", "main agent")];
        assert_eq!(pick(&rows, "r::b").unwrap()["worktreeId"], "r::b", "an id wins over equal titles");
        assert_eq!(pick(&rows, "fix LOGIN flow").unwrap()["worktreeId"], "r::c", "case is ignored");
        assert_eq!(pick(&rows, "login").unwrap()["worktreeId"], "r::c");
        let twins = pick(&rows, "OTmain").unwrap_err();
        assert!(twins.contains("r::a") && twins.contains("r::b"), "two equal titles list their ids: {twins}");
        assert!(pick(&rows, "main").is_err(), "a part that fits several is not guessed");
        assert!(pick(&rows, "nothing like it").is_err());
    }

    #[test]
    fn a_row_wider_than_the_window_is_written_whole_with_no_width_handling() {
        // The pane lays rows out at its own width (131 cells here); render takes no window width, so a row longer
        // than the window reaches the terminal unchanged and the terminal cuts it at its edge.
        let row: String = "x".repeat(131);
        let out = render(&format!("{REPAINT}{row}"), 5, "s");
        assert!(out.contains(&row), "the whole 131-cell row is written: {out:?}");
        assert!(!out.contains(&"x".repeat(132)), "no more than the row is written");
    }

    #[test]
    fn a_refresh_that_draws_the_same_screen_writes_nothing() {
        let mut shown = Shown::default();
        let written = std::cell::RefCell::new(Vec::<String>::new());
        let out = |text: &str| written.borrow_mut().push(text.to_string());
        let frame = format!("{REPAINT}one\r\ntwo");
        redraw(&mut shown, &frame, (80, 5), "s", None, &out);
        redraw(&mut shown, &frame, (80, 5), "s", None, &out);
        assert_eq!(written.borrow().len(), 1, "an identical second refresh writes nothing");
    }

    #[test]
    fn a_refresh_with_new_content_is_drawn_and_a_moved_cursor_alone_moves_only_the_cursor() {
        let mut shown = Shown::default();
        let written = std::cell::RefCell::new(Vec::<String>::new());
        let out = |text: &str| written.borrow_mut().push(text.to_string());
        redraw(&mut shown, &format!("{REPAINT}one"), (80, 5), "s", None, &out);
        redraw(&mut shown, &format!("{REPAINT}one\r\ntwo"), (80, 5), "s", None, &out);
        assert_eq!(written.borrow().len(), 2, "a changed screen is written");
        assert!(written.borrow()[1].contains("two"), "the new line is in the write");
        let at = Cursor { row: 2, col: 4, visible: true, shape: 6 };
        redraw(&mut shown, &format!("{REPAINT}one\r\ntwo"), (80, 5), "s", Some(at), &out);
        assert_eq!(written.borrow()[2], "\x1b[2;4H\x1b[6 q\x1b[?25h", "only the cursor");
        redraw(&mut shown, &format!("{REPAINT}uno\r\ntwo"), (80, 5), "s", Some(at), &out);
        assert!(written.borrow()[3].ends_with("\x1b[2;4H\x1b[6 q\x1b[?25h\x1b[?2026l"), "drawn again, the cursor goes back");
    }

    #[test]
    fn the_cursor_follows_the_rows_the_window_shows_and_is_hidden_outside_them() {
        let frame = format!("{REPAINT}{}", (1..=10).map(|n| n.to_string()).collect::<Vec<_>>().join("\r\n"));
        let at = |row, col, visible| place(Some(Cursor { row, col, visible, shape: 0 }), &frame, (20, 5));
        // The window shows rows 7 to 10 above its status line.
        assert_eq!(at(10, 3, true), "\x1b[4;3H\x1b[0 q\x1b[?25h");
        assert_eq!(at(7, 20, true), "\x1b[1;20H\x1b[0 q\x1b[?25h");
        for hidden in [at(6, 3, true), at(10, 21, true), at(10, 3, false), place(None, &frame, (20, 5))] {
            assert_eq!(hidden, "\x1b[?25l");
        }
        // Blank rows at the bottom are left out of the screen; a cursor there is still shown.
        let short = format!("{REPAINT}$ ls\r\nfile");
        assert_eq!(place(Some(Cursor { row: 3, col: 1, visible: true, shape: 0 }), &short, (20, 5)), "\x1b[3;1H\x1b[0 q\x1b[?25h");
        assert_eq!(Cursor::of(&json!({ "type": "cursor", "row": 3, "col": 7, "visible": true, "shape": 5 })).col, 7);
    }

    #[test]
    fn a_frame_taller_than_the_window_keeps_its_bottom_rows_above_the_status_line() {
        let frame = format!("{REPAINT}one\r\n\x1b[31mtwo\r\nthree\r\nfour");
        let out = render(&frame, 3, "work-pc · OTmain");
        assert!(!out.contains("\x1b[2J"), "no whole-screen clear: {out:?}");
        assert!(!out.contains("one") && !out.contains("two"), "the top rows are cut: {out:?}");
        assert!(out.contains("\x1b[0m\x1b[Kthree\x1b[0m\r\n\x1b[0m\x1b[Kfour\x1b[0m"), "every shown line is cleared and ends its colours: {out:?}");
        assert!(out.ends_with("\x1b[3;1H\x1b[0;7m work-pc · OTmain \x1b[0m"), "status on the last row: {out:?}");
        let short = render(&format!("{REPAINT}only"), 10, "s");
        assert!(short.contains("\x1b[0m\x1b[Konly\x1b[0m\r\n\x1b[J"), "a short frame is drawn whole, the rest cleared: {short:?}");
    }

    #[test]
    fn a_full_row_keeps_its_last_column_and_the_phones_modes_stay_out() {
        let frame = format!("{}{REPAINT}{}", crate::bridge::stream::MOUSE_APP_MODES, "x".repeat(20));
        let out = render(&frame, 5, "s");
        assert!(!out.contains("?1049h") && !out.contains("?1000h"), "{out:?}");
        let after_row = &out[out.find(&"x".repeat(20)).unwrap() + 20..out.find("\x1b[J").unwrap()];
        assert!(!after_row.contains("\x1b[K"), "nothing erases at the cursor after the row: {after_row:?}");
    }

    #[test]
    fn the_status_line_fits_the_window_and_keeps_the_keys() {
        for cols in [200, 110, 80, 60, 40] {
            for mouse in [None, Some(true), Some(false)] {
                let line = status_line(cols, None, mouse, "work-pc", "A conversation with a rather long title to cut");
                assert!(line.width() <= usize::from(cols) - 2, "{cols} {mouse:?}: {line:?}");
                assert!(line.contains("detach"), "{cols} {mouse:?}: {line:?}");
                assert_eq!(line.contains("cop"), mouse == Some(true), "{cols} {mouse:?}: {line:?}");
                assert!(line.contains("work-pc"), "{cols} {mouse:?}: {line:?}");
            }
        }
        let wide = status_line(200, None, Some(true), "pc", "t");
        assert_eq!(status_line(80, Some("Copied 12 characters"), Some(true), "pc", "t"), "Copied 12 characters · pc · t");
        assert!(wide.contains("hold first to copy") && wide.contains("Ctrl+V") && wide.ends_with("pc · t"), "{wide:?}");
    }

    #[test]
    fn a_lost_link_is_said_and_the_way_out_stays() {
        let first = lost_line(140, "work-pc", false, 0);
        assert_eq!(first, "Connection lost, trying again… · Ctrl-] leaves");
        assert_eq!(lost_line(140, "work-pc", false, 42), "Connection lost, trying again… (42 s) · Ctrl-] leaves");
        assert!(lost_line(140, "work-pc", true, 1).starts_with("work-pc is restarting, back in a moment"));
        let narrow = lost_line(30, "work-pc", false, 75);
        assert!(narrow.width() <= 28 && narrow.contains("^] leaves") && narrow.contains("75 s"), "{narrow:?}");
    }

    #[test]
    fn a_refused_pairing_ends_the_attach_and_a_broken_link_does_not() {
        let revoked = format!("pc {} (revoked there?)", client::REFUSED_PAIRING);
        assert!(matches!(refused("pc", revoked), Refusal::Final(said) if said.starts_with("pc no longer accepts")));
        assert!(matches!(refused("pc", "the connection broke: reset".into()), Refusal::Again(_)));
    }

    #[test]
    fn what_the_window_does_not_show_is_said() {
        let wide = format!("{MOUSE_APP_MODES}\x1b[38;5;4m{}\x1b[0m\r\nshort", "é".repeat(171));
        assert_eq!(width_of(lines_of(&wide)[0]), 171, "colours take no cell");
        assert_eq!(cut_note(&wide, (140, 46), true, false).unwrap(), "31 columns cut: Ctrl - (smaller text)");
        assert_eq!(cut_note(&wide, (140, 46), true, true).unwrap(), "31 columns cut: type to fit, or Ctrl - (smaller text)");
        assert_eq!(cut_note(&wide, (171, 46), true, true), None);
        let tall = ["x"; 48].join("\r\n");
        assert_eq!(cut_note(&tall, (80, 40), true, false).unwrap(), "9 rows cut: Ctrl - (smaller text)");
        assert_eq!(cut_note(&tall, (80, 40), false, false), None, "a shell's rows above are in the scrollback");
        assert_eq!(width_of("\x1b]8;;file:///x\x07link\x1b]8;;\x1b\\"), 4, "a hyperlink is its text");
    }

    #[test]
    fn a_line_break_after_the_last_row_adds_no_row() {
        assert_eq!(lines_of(&format!("{MOUSE_APP_MODES}one\r\ntwo\r\n")), vec!["one", "two"]);
        assert_eq!(lines_of(&format!("{REPAINT}one\r\n\r\n")), vec!["one", ""]);
    }
}
