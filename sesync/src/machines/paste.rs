//! A paste in `sesync machine attach` takes the clipboard of this machine, the one the user sits at. A program in the
//! pane that got Ctrl+V would read the clipboard of its own machine, so Ctrl+V is never sent on: this clipboard is read
//! here, text is typed as a bracketed paste, and an image is uploaded over the bridge (the phone's clipboard upload) and
//! its path put into the prompt. A clipboard that cannot be read is said, and nothing is pasted.

use super::client;
use super::store::Machine;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use std::process::Command;

pub const PASTE_START: &[u8] = b"\x1b[200~";
pub const PASTE_END: &[u8] = b"\x1b[201~";
/// What a terminal sends for Ctrl+V: the control character, or the key in the kitty or xterm long form.
pub const PASTE_KEYS: [&[u8]; 3] = [b"\x16", b"\x1b[118;5u", b"\x1b[27;5;118~"];
/// The largest piece of one `terminal.send`; the bridge takes messages of at most 1 MiB, encrypted and encoded.
pub const PIECE: usize = 32 * 1024;
/// The largest chunk of an image upload, in base64 characters.
const CHUNK: usize = 384 * 1024;
/// The bridge's limit on an image.
const MOST_IMAGE: usize = 20 * 1024 * 1024;
/// The image types the bridge takes, most wanted first.
const IMAGES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// What this machine's clipboard holds.
#[derive(Debug, PartialEq)]
pub enum Clip {
    Text(String),
    Image(Vec<u8>),
    Nothing,
}

/// How the clipboard of the machine the user sits at is read, from the environment `get`; an error says why not.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Source {
    Wayland,
    X11,
    MacOs,
    Windows,
}

pub fn source(get: impl Fn(&str) -> Option<String>, os: &str, has_wayland_socket: bool) -> Result<Source, String> {
    let set = |key: &str| get(key).is_some_and(|v| !v.is_empty());
    let ssh = set("SSH_CONNECTION") || set("SSH_TTY");
    match os {
        "linux" | "freebsd" if set("WAYLAND_DISPLAY") => Ok(Source::Wayland),
        "linux" | "freebsd" if set("DISPLAY") => Ok(Source::X11),
        _ if ssh => Err("attach runs over ssh: paste with your terminal (Ctrl+Shift+V)".into()),
        // wl-paste finds the default socket by itself.
        "linux" | "freebsd" if has_wayland_socket => Ok(Source::Wayland),
        "macos" => Ok(Source::MacOs),
        "windows" => Ok(Source::Windows),
        _ => Err("this terminal has no desktop clipboard".into()),
    }
}

/// Run `program`: its output, or what it said on failure.
fn run(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The clipboard read through `source`, with `run` running its programs.
pub fn read(source: Source, run: impl Fn(&str, &[&str]) -> Result<Vec<u8>, String>) -> Result<Clip, String> {
    let text = |bytes: Vec<u8>| {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.is_empty() { Clip::Nothing } else { Clip::Text(text) }
    };
    match source {
        Source::Wayland | Source::X11 => {
            let wayland = source == Source::Wayland;
            let listed = if wayland {
                run("wl-paste", &["--list-types"])
            } else {
                run("xclip", &["-selection", "clipboard", "-t", "TARGETS", "-o"])
            };
            let types = match listed {
                Ok(out) => String::from_utf8_lossy(&out).into_owned(),
                // Both say so when nothing was copied.
                Err(e) if e.contains("Nothing is copied") || e.contains("No selection") || e.contains("target TARGETS not available") => {
                    return Ok(Clip::Nothing)
                }
                Err(e) => return Err(e),
            };
            let has = |kind: &str| types.lines().any(|line| line == kind);
            if let Some(kind) = IMAGES.into_iter().find(|kind| has(kind)) {
                let image = if wayland {
                    run("wl-paste", &["--type", kind])
                } else {
                    run("xclip", &["-selection", "clipboard", "-t", kind, "-o"])
                }?;
                return Ok(if image.is_empty() { Clip::Nothing } else { Clip::Image(image) });
            }
            let textual = types.lines().any(|t| t.starts_with("text/plain") || matches!(t, "UTF8_STRING" | "STRING" | "TEXT"));
            if !textual {
                return Ok(Clip::Nothing);
            }
            let out = if wayland {
                run("wl-paste", &["--type", "text", "--no-newline"])
            } else {
                run("xclip", &["-selection", "clipboard", "-o"])
            };
            Ok(text(out?))
        }
        Source::MacOs => Ok(text(run("pbpaste", &[])?)),
        Source::Windows => {
            let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard -Raw";
            let mut out = run("powershell", &["-NoProfile", "-Command", script])?;
            while out.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
                out.pop();
            }
            Ok(text(out))
        }
    }
}

/// The clipboard of this machine.
pub fn read_here() -> Result<Clip, String> {
    let socket = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| std::path::Path::new(&dir).join("wayland-0").exists());
    let source = source(|key| std::env::var(key).ok(), std::env::consts::OS, socket)?;
    read(source, run)
}

/// `text` as a bracketed paste, in pieces one `terminal.send` each. Escape characters are left out, as terminals
/// leave them out of a paste: an end marker inside would turn the rest of it into typing.
pub fn bracketed(text: &str) -> Vec<String> {
    let clean = text.replace('\x1b', "").replace("\r\n", "\r").replace('\n', "\r");
    let mut whole = String::from_utf8_lossy(PASTE_START).into_owned();
    whole.push_str(&clean);
    whole.push_str(&String::from_utf8_lossy(PASTE_END));
    pieces(&whole)
}

/// `text` cut into pieces of at most [`PIECE`] bytes, each on a character boundary.
pub fn pieces(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(PIECE);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        out.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    out
}

/// What a paste sends to the pane (nothing when it failed or there was nothing) and what the status line says of it.
#[derive(Debug, PartialEq)]
pub struct Pasted {
    pub send: Vec<String>,
    pub said: String,
}

fn nothing(said: impl Into<String>) -> Pasted {
    Pasted { send: Vec::new(), said: said.into() }
}

/// Paste this machine's clipboard into the pane of conversation `worktree` on `machine`.
pub async fn paste(machine: Machine, worktree: String) -> Pasted {
    let clip = match tokio::time::timeout(std::time::Duration::from_secs(5), tokio::task::spawn_blocking(read_here)).await {
        Ok(Ok(clip)) => clip,
        _ => Err("it did not answer".into()),
    };
    match clip {
        Err(e) => nothing(format!("Nothing pasted: cannot read this machine's clipboard ({e})")),
        Ok(Clip::Nothing) => nothing("Nothing pasted: this machine's clipboard holds no text or image"),
        Ok(Clip::Text(text)) => Pasted {
            said: format!("Pasted {} characters from this machine", text.chars().count()),
            send: bracketed(&text),
        },
        Ok(Clip::Image(bytes)) if bytes.len() > MOST_IMAGE => nothing("Nothing pasted: the image is over 20 MB"),
        Ok(Clip::Image(bytes)) => match upload(&machine, &worktree, &bytes).await {
            Ok(path) => Pasted {
                said: format!("Pasted this machine's image ({} KB) as a file", bytes.len().div_ceil(1024)),
                send: bracketed(&format!("{path} ")),
            },
            Err(e) => nothing(format!("Nothing pasted: the image did not arrive ({e})")),
        },
    }
}

/// The image on `machine`, sent as the phone sends one (`clipboard.*ImageUpload`); its path there.
async fn upload(machine: &Machine, worktree: &str, bytes: &[u8]) -> Result<String, String> {
    // A connection of its own: the attach stream's frames are not mixed with these replies.
    let (mut writer, mut reader) = client::connect(machine).await?;
    let encoded = STANDARD.encode(bytes);
    let params = json!({ "worktree": format!("id:{worktree}"), "expectedBase64Length": encoded.len() });
    let started = client::call(&mut writer, &mut reader, "clipboard.startImageUpload", params).await?;
    let id = started["uploadId"].as_str().ok_or("the machine started no upload")?.to_string();
    let mut offset = 0;
    while offset < encoded.len() {
        let end = (offset + CHUNK).min(encoded.len());
        let params = json!({ "uploadId": id, "offset": offset, "contentBase64": &encoded[offset..end] });
        client::call(&mut writer, &mut reader, "clipboard.appendImageUploadChunk", params).await?;
        offset = end;
    }
    match client::call(&mut writer, &mut reader, "clipboard.commitImageUpload", json!({ "uploadId": id })).await? {
        Value::String(path) => Ok(path),
        _ => Err("the machine named no file".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn env<'a>(vars: &'a [&'a str]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| vars.contains(&key).then(|| "1".to_string())
    }

    #[test]
    fn the_clipboard_read_is_the_one_where_the_user_sits() {
        assert_eq!(source(env(&["WAYLAND_DISPLAY"]), "linux", false), Ok(Source::Wayland));
        assert_eq!(source(env(&["DISPLAY", "SSH_CONNECTION"]), "linux", true), Ok(Source::X11), "a forwarded display is the user's");
        assert_eq!(source(env(&[]), "linux", true), Ok(Source::Wayland));
        assert!(source(env(&["SSH_CONNECTION"]), "linux", true).unwrap_err().contains("ssh"), "never the remote desktop");
        assert!(source(env(&["SSH_TTY"]), "macos", false).is_err());
        assert!(source(env(&[]), "linux", false).is_err());
        assert_eq!(source(env(&[]), "windows", false), Ok(Source::Windows));
    }

    /// A clipboard with these types; `run` calls are recorded.
    fn clip(types: &str, calls: &RefCell<Vec<String>>) -> Result<Clip, String> {
        read(Source::Wayland, |program, args| {
            calls.borrow_mut().push(format!("{program} {}", args.join(" ")));
            match args {
                ["--list-types"] => Ok(types.as_bytes().to_vec()),
                ["--type", "text", "--no-newline"] => Ok(b"two\nlines".to_vec()),
                ["--type", _] => Ok(b"\x89PNG".to_vec()),
                _ => Err("unexpected".into()),
            }
        })
    }

    #[test]
    fn an_image_is_taken_before_its_text_and_other_things_are_nothing() {
        let calls = RefCell::new(Vec::new());
        assert_eq!(clip("text/html\nimage/png\n", &calls), Ok(Clip::Image(b"\x89PNG".to_vec())));
        assert_eq!(calls.borrow()[1], "wl-paste --type image/png");
        assert_eq!(clip("text/plain;charset=utf-8\nUTF8_STRING\n", &calls), Ok(Clip::Text("two\nlines".into())));
        assert_eq!(clip("application/x-kde-something\n", &calls), Ok(Clip::Nothing));
    }

    #[test]
    fn an_empty_clipboard_is_nothing_and_a_broken_one_is_an_error() {
        let empty = read(Source::Wayland, |_, _| Err("Nothing is copied".into()));
        assert_eq!(empty, Ok(Clip::Nothing));
        let broken = read(Source::Wayland, |_, _| Err("Failed to connect to a Wayland server".into()));
        assert!(broken.is_err());
    }

    #[test]
    fn a_paste_is_bracketed_with_no_escape_of_its_own_and_cut_in_pieces() {
        assert_eq!(bracketed("a\r\nb\nc\x1b[201~d"), vec!["\x1b[200~a\rb\rc[201~d\x1b[201~".to_string()]);
        let long = "é".repeat(PIECE);
        let out = bracketed(&long);
        assert!(out.len() > 1 && out.iter().all(|p| p.len() <= PIECE));
        assert_eq!(out.concat(), format!("\x1b[200~{long}\x1b[201~"));
    }
}
