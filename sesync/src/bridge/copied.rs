//! The text a program in a pane copies: spidair puts a selection on this machine's clipboard when the mouse button is let
//! go, but the user may sit at another machine (`sesync machine attach`). [`during`] returns what was put on the clipboard
//! by that one action. What was on it before is never returned.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// `wl-paste --watch` reports what the clipboard already holds first; this long is waited for it.
const START: Duration = Duration::from_secs(2);
/// Anything reported this soon after that first report is still from before the action.
const SETTLE: Duration = Duration::from_millis(50);
/// How long after the action a copy still counts as its own.
const COPY: Duration = Duration::from_millis(900);
/// More than any selection of a screen: a longer one is not sent.
const MOST: usize = 512 * 1024;

struct Watch(Child);

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run for every clipboard `wl-paste --watch` sees, the one it starts with included, so each makes one record: its text,
/// or nothing (an image, an empty clipboard, a password a manager marked as sensitive). Watched without `--type text`,
/// which would skip an image silently and leave the first record missing.
const RECORD: &str = r#"[ "$CLIPBOARD_STATE" = sensitive ] || [ "$CLIPBOARD_STATE" = nil ] || wl-paste --type text --no-newline 2>/dev/null; printf '\0'"#;

/// Runs `act` and returns the text put on the clipboard by it, if any. Without a clipboard to watch `act` still runs.
pub fn during(act: impl FnOnce() -> Result<(), String>) -> Result<Option<String>, String> {
    let watching = if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let mut wl_paste = Command::new("wl-paste");
        wl_paste.args(["--watch", "sh", "-c", RECORD]);
        watch(wl_paste)
    } else {
        None
    };
    after(watching, act)
}

/// [`during`] on the records of `watching`. What the clipboard held before `act` is never returned: it is the first
/// record, so until that one is in, however late (a loaded machine), nothing from this watch counts.
fn after(watching: Option<(Watch, Receiver<String>)>, act: impl FnOnce() -> Result<(), String>) -> Result<Option<String>, String> {
    let Some((_watch, texts)) = watching else {
        act()?;
        return Ok(None);
    };
    if texts.recv_timeout(START).is_err() {
        act()?;
        return Ok(None);
    }
    std::thread::sleep(SETTLE);
    while texts.try_recv().is_ok() {}
    act()?;
    match texts.recv_timeout(COPY) {
        Ok(text) => Ok(Some(text).filter(|t| !t.is_empty())),
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Ok(None),
    }
}

fn watch(mut command: Command) -> Option<(Watch, Receiver<String>)> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let out = child.stdout.take();
    let watch = Watch(child);
    let (tx, rx) = mpsc::channel();
    let mut out = out?;
    std::thread::spawn(move || {
        let (mut held, mut buf) = (Vec::new(), [0u8; 8192]);
        while let Ok(n @ 1..) = out.read(&mut buf) {
            held.extend_from_slice(&buf[..n]);
            for text in records(&mut held) {
                if tx.send(text).is_err() {
                    return;
                }
            }
            if held.len() > MOST {
                return;
            }
        }
    });
    Some((watch, rx))
}

/// The whole records (each ended by a NUL) at the start of `held`, taken out of it.
fn records(held: &mut Vec<u8>) -> Vec<String> {
    let Some(last) = held.iter().rposition(|b| *b == 0) else { return Vec::new() };
    let whole: Vec<u8> = held.drain(..=last).collect();
    whole[..last].split(|b| *b == 0).map(|r| String::from_utf8_lossy(r).into_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_split_at_their_ends_and_a_part_waits() {
        let mut held = b"one\0two\nlines\0par".to_vec();
        assert_eq!(records(&mut held), ["one", "two\nlines"]);
        assert_eq!(held, b"par");
        assert!(records(&mut held).is_empty());
        held.extend_from_slice(b"t\0");
        assert_eq!(records(&mut held), ["part"]);
    }

    /// A stand-in for the watch: `script` writes its records.
    fn fake(script: &str) -> Option<(Watch, Receiver<String>)> {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        watch(command)
    }

    #[cfg(unix)]
    #[test]
    fn what_the_clipboard_held_before_is_never_returned_however_late_it_is_reported() {
        // The first report comes half a second late and nothing new is copied.
        let late = fake("sleep 0.5; printf 'on the PC before\\0'; exec sleep 5");
        assert_eq!(after(late, || Ok(())), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn what_the_action_copies_is_returned() {
        let dir = std::env::temp_dir().join(format!("sesync-copied-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let go = dir.join("go");
        let _ = std::fs::remove_file(&go);
        let script = format!("printf 'before\\0'; while [ ! -e '{}' ]; do sleep 0.02; done; printf 'dragged\\0'; exec sleep 5", go.display());
        let got = after(fake(&script), || std::fs::write(&go, "").map_err(|e| e.to_string()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, Ok(Some("dragged".into())));
    }

    #[test]
    fn a_failed_action_is_an_error() {
        assert_eq!(during(|| Err("no pane".into())), Err("no pane".into()));
    }
}
