//! The picker commands of the phone's chat. A bare `/model` (or another command `spidair choices --list` names) opens a
//! picker in the pane, which then owns the keys, so the bridge never passes one to a pane: it answers with the choices
//! the engine lists for the pane's session, and the phone shows them natively (`session.commandChoices`, and the
//! refusal `terminal.send` gives a bare picker command). A hidden command (`/resume`, `/import`) is refused the same way,
//! with the engine's note that the machine page covers it.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The engine binary the choices come from: `spidair` on the PATH, as the panes run it.
pub const ENGINE: &str = "spidair";

/// How a picker command reaches a remote client, from `spidair choices --list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The engine lists its choices.
    Native,
    /// The engine says why there are no choices (the desktop has the picker).
    Reason,
    /// The command does not exist for a remote client: the machine page covers it.
    Hidden,
}

impl Kind {
    fn parse(text: &str) -> Option<Kind> {
        match text {
            "native" => Some(Kind::Native),
            "reason" => Some(Kind::Reason),
            "hidden" => Some(Kind::Hidden),
            _ => None,
        }
    }

    /// The kind's name, as the engine and the answers spell it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Native => "native",
            Kind::Reason => "reason",
            Kind::Hidden => "hidden",
        }
    }
}

/// One picker command, from `spidair choices --list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    /// The command with its slash (`/model`).
    pub command: String,
    /// How a remote client reaches it.
    pub kind: Kind,
}

/// The picker commands, from `spidair choices --list`.
pub fn inventory() -> Result<Vec<Picker>, String> {
    inventory_from_json(&run_engine(&["choices", "--list"])?)
}

/// The choices of `command` for the session in `session` (`spidair choices <command> --session <file>`), or for the
/// settings when there is no session. The engine's own failure text is the error.
pub fn choices(command: &str, session: Option<&Path>) -> Result<Value, String> {
    let session = session.map(|path| path.to_string_lossy().into_owned());
    let mut args = vec!["choices", command];
    if let Some(session) = &session {
        args.extend(["--session", session.as_str()]);
    }
    let out = run_engine(&args)?;
    serde_json::from_slice(&out).map_err(|e| format!("the engine's choices are not JSON: {e}"))
}

/// Runs the engine with `args` and returns its stdout. A failed run is an error with the engine's stderr.
fn run_engine(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(ENGINE)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {ENGINE}: {e}"))?;
    // Read on threads of their own, so an engine that writes much is not stopped by a full pipe.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut out);
            }
            out
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + ENGINE_LIMIT;
    let status = loop {
        match child.try_wait().map_err(|e| format!("cannot wait for {ENGINE}: {e}"))? {
            Some(status) => break status,
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            // Requests of one connection are answered in turn: a stuck engine would stop them all.
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{ENGINE} did not answer within {}s", ENGINE_LIMIT.as_secs()));
            }
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    if !status.success() {
        return Err(String::from_utf8_lossy(&stderr.join().unwrap_or_default()).trim().to_string());
    }
    Ok(stdout)
}

/// The longest the engine may take.
const ENGINE_LIMIT: Duration = Duration::from_secs(8);

/// The picker commands the engine's `choices --list` answer names, each with its kind.
pub fn inventory_from_json(text: &[u8]) -> Result<Vec<Picker>, String> {
    let list: Value = serde_json::from_slice(text)
        .map_err(|e| format!("the engine's picker list is not JSON: {e}"))?;
    let commands = list["commands"]
        .as_array()
        .ok_or_else(|| "the engine's picker list has no commands".to_string())?;
    commands
        .iter()
        .map(|c| {
            let command = c["command"]
                .as_str()
                .ok_or_else(|| "a picker command has no name".to_string())?;
            let kind = c["kind"]
                .as_str()
                .and_then(Kind::parse)
                .ok_or_else(|| format!("{command} has no known kind"))?;
            Ok(Picker {
                command: command.to_string(),
                kind,
            })
        })
        .collect()
}

/// The command a chat line sends when it is one bare command word (`/model`, nothing after it). `None` for any other
/// text, which is a prompt or a command with arguments.
pub fn bare_command(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let name = trimmed.strip_prefix('/')?;
    (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(trimmed)
}

/// The picker `command` names in `inventory`, if it is one.
pub fn find<'a>(command: &str, inventory: &'a [Picker]) -> Option<&'a Picker> {
    inventory.iter().find(|p| p.command == command)
}

/// The answer for a command that opens no picker: the phone sends it as text.
pub fn not_a_picker(command: &str) -> Value {
    json!({ "command": command, "picker": false, "title": "", "items": [], "reason": null })
}

/// The answer when there are no choices: the command, its kind, an empty list and the reason. `picker` is true: the
/// command opens a picker.
pub fn no_choices(command: &str, kind: Kind, reason: &str) -> Value {
    json!({ "command": command, "kind": kind.name(), "picker": true, "title": "", "items": [], "reason": reason })
}

/// The refusal of a bare picker command sent from the chat: nothing reached the pane, and the answer carries the
/// choices instead. `accepted` is false, so an app that only reads the send's result does not show it as sent.
pub fn refused_send(handle: &str, choices: Value) -> Value {
    json!({ "send": { "handle": handle, "accepted": false, "bytesWritten": 0, "choices": choices } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_command_word_is_a_command_and_anything_else_is_not() {
        assert_eq!(bare_command("/model"), Some("/model"));
        assert_eq!(bare_command("  /thinking \n"), Some("/thinking"));
        assert_eq!(
            bare_command("/model anthropic/claude-opus-5-5"),
            None,
            "a command with an argument"
        );
        assert_eq!(bare_command("/"), None);
        assert_eq!(bare_command("model"), None, "no slash");
        assert_eq!(
            bare_command("explain /model"),
            None,
            "a prompt that names one"
        );
    }

    #[test]
    fn the_inventory_is_the_commands_the_engine_names_with_their_kinds() {
        let json = br#"{"commands":[{"command":"/model","kind":"native","native":true,"reason":null},{"command":"/tree","kind":"reason","native":false,"reason":"only on the desktop"},{"command":"/resume","kind":"hidden","native":false,"reason":null}]}"#;
        let inventory = inventory_from_json(json).expect("parses");
        assert_eq!(
            inventory,
            vec![
                Picker {
                    command: "/model".into(),
                    kind: Kind::Native
                },
                Picker {
                    command: "/tree".into(),
                    kind: Kind::Reason
                },
                Picker {
                    command: "/resume".into(),
                    kind: Kind::Hidden
                },
            ]
        );
        assert_eq!(
            find("/tree", &inventory).map(|p| p.kind),
            Some(Kind::Reason)
        );
        assert_eq!(find("/quit", &inventory), None);
    }

    #[test]
    fn a_hidden_command_is_a_picker_the_bridge_refuses_not_a_plain_command() {
        let inventory = inventory_from_json(
            br#"{"commands":[{"command":"/import","kind":"hidden","native":false,"reason":null}]}"#,
        )
        .expect("parses");
        // Hidden is still a picker: a bare `/import` must not reach the pane's own picker.
        assert_eq!(
            find("/import", &inventory).map(|p| p.kind),
            Some(Kind::Hidden)
        );
        assert_eq!(Kind::Hidden.name(), "hidden");
    }

    #[test]
    fn a_malformed_inventory_is_an_error_not_an_empty_list() {
        assert!(inventory_from_json(b"not json").is_err());
        assert!(inventory_from_json(br#"{"other":1}"#).is_err());
        assert!(
            inventory_from_json(br#"{"commands":[{"command":"/x","kind":"maybe"}]}"#).is_err(),
            "an unknown kind is refused"
        );
    }

    #[test]
    fn a_command_that_opens_no_picker_is_answered_as_not_a_picker() {
        assert_eq!(
            not_a_picker("/quit"),
            json!({"command": "/quit", "picker": false, "title": "", "items": [], "reason": null})
        );
    }

    #[test]
    fn a_hidden_answer_says_the_machine_page_covers_it() {
        let answer = no_choices(
            "/resume",
            Kind::Hidden,
            "not available from the phone: use the machine page",
        );
        assert_eq!(answer["kind"], json!("hidden"));
        assert_eq!(answer["items"], json!([]));
    }

    #[test]
    fn a_refused_send_reaches_no_pane_and_carries_the_choices() {
        let choices = no_choices("/tree", Kind::Reason, "only on the desktop");
        assert_eq!(
            refused_send("term_a", choices.clone()),
            json!({"send": {"handle": "term_a", "accepted": false, "bytesWritten": 0, "choices": choices}})
        );
    }
}
