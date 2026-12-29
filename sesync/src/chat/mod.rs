//! A conversation as the TUI shows it: every message the user wrote, every answer, and each tool
//! call on one line, read a part at a time so a journal of hundreds of megabytes opens at once
//! and is never held whole in memory.
//!
//! - [`ChatSource`] reads one conversation: its newest messages from the end (`tail`), the
//!   position and kind of every message (`index`), and messages by position (`load`).
//! - [`worker::Worker`] runs a source on its own thread (the TUI never blocks on reading).
//! - [`view::ChatView`] is what the screen shows: where it is scrolled to, the search, the
//!   messages held for drawing.
//! - [`render`] turns one message into lines of a given width.

pub mod journal;
pub mod render;
pub mod view;
pub mod worker;

/// What a message is, for drawing and for jumping between the user's questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Something the user typed.
    Question,
    /// The agent's text and tool calls.
    Answer,
    /// Anything else worth one look: a compaction, a background result, a `!command`.
    Note,
}

/// A message's place in the conversation. `key` grows along the conversation and stays the same
/// while the conversation only grows, so a view anchored on it does not move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: u64,
    pub kind: Kind,
}

/// One piece of a message.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// Text as written, newlines included.
    Text(String),
    /// A tool call: its name and its main argument, drawn as one line.
    Tool { name: String, arg: String, failed: bool },
    /// A dim line that is not something anyone wrote.
    Note(String),
}

/// One message, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub key: u64,
    pub kind: Kind,
    /// Seconds since the epoch; 0 when the harness does not record it.
    pub at: f64,
    pub parts: Vec<Part>,
}

impl Msg {
    pub fn entry(&self) -> Entry {
        Entry { key: self.key, kind: self.kind }
    }
}

/// The longest text kept of one part, in bytes. A pasted log of tens of megabytes would cost more
/// to wrap than anyone reads; what is cut is said.
pub const PART_MAX: usize = 200 * 1024;

/// `text` cut to [`PART_MAX`] with a note of what was left out.
pub fn clip(text: &str) -> String {
    if text.len() <= PART_MAX {
        return text.to_string();
    }
    let mut end = PART_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[{} more characters not shown]", &text[..end], text[end..].chars().count())
}

/// The whole index, and whether the positions of the one before no longer mean anything (the
/// conversation was rewritten, not appended to).
#[derive(Debug)]
pub struct Indexed {
    pub entries: Vec<Entry>,
    pub rewritten: bool,
}

/// One conversation being read.
pub trait ChatSource: Send {
    /// About `want` of the newest messages, oldest first, without reading the whole conversation.
    fn tail(&mut self, want: usize) -> Result<Vec<Msg>, String>;
    /// Every message, in order; a second call reads only what was added since. None when `stop`
    /// answered true (the user moved on).
    fn index(&mut self, stop: &mut dyn FnMut() -> bool) -> Result<Option<Indexed>, String>;
    /// The messages at these keys, in any order. A key with nothing to show is left out.
    fn load(&mut self, keys: &[u64]) -> Result<Vec<Msg>, String>;
    /// Whether `index` and `tail` see what was added to the conversation since the source was
    /// made. A source read from a converted copy does not: it is made again.
    fn live(&self) -> bool {
        true
    }
}

/// The one line a tool call is drawn as: its most telling argument. `args` is the call's input
/// object, or a string holding one.
pub fn tool_arg(args: Option<&serde_json::Value>) -> String {
    use serde_json::Value;
    const KEYS: [&str; 14] = ["command", "cmd", "pattern", "query", "url", "file_path", "filePath", "path",
        "description", "task", "prompt", "name", "action", "title"];
    let parsed;
    let args = match args {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(v @ Value::Object(_)) => {
                parsed = v;
                Some(&parsed)
            }
            _ => return one_line(s),
        },
        other => other,
    };
    let Some(Value::Object(map)) = args else {
        return args.filter(|v| !v.is_null()).map(|v| one_line(&v.to_string())).unwrap_or_default();
    };
    let text = |v: &Value| v.as_str().filter(|s| !s.trim().is_empty()).map(one_line);
    let main = KEYS.iter().find_map(|k| map.get(*k).and_then(text));
    match (main, map.get("agent").and_then(text), map.get("path").and_then(text)) {
        // A delegated task names who got it; a search names where it looked.
        (Some(m), Some(agent), _) => format!("{agent}: {m}"),
        (Some(m), None, Some(path)) if map.contains_key("pattern") => format!("{m}  in {path}"),
        (Some(m), ..) => m,
        (None, Some(agent), _) => agent,
        (None, None, _) if map.is_empty() => String::new(),
        _ => one_line(&Value::Object(map.clone()).to_string()),
    }
}

/// Text as one line, newlines shown as `⏎`-free spaces, cut to 2000 characters.
fn one_line(s: &str) -> String {
    let mut out = String::new();
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > 2000 {
            break;
        }
    }
    out.chars().take(2000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_tool_line_is_its_most_telling_argument() {
        assert_eq!(tool_arg(Some(&json!({"command": "cargo test\n  --release", "timeout": 5}))), "cargo test --release");
        assert_eq!(tool_arg(Some(&json!({"pattern": "fn main", "path": "src"}))), "fn main  in src");
        assert_eq!(tool_arg(Some(&json!({"path": "a.rs", "edits": [1]}))), "a.rs");
        assert_eq!(tool_arg(Some(&json!({"agent": "scout", "task": "find it"}))), "scout: find it");
        assert_eq!(tool_arg(Some(&json!("{\"file_path\":\"/x/y\"}"))), "/x/y");
        assert_eq!(tool_arg(Some(&json!({}))), "");
        assert_eq!(tool_arg(None), "");
        assert_eq!(tool_arg(Some(&json!({"limit": 3}))), "{\"limit\":3}");
    }

    #[test]
    fn a_huge_part_is_cut_and_says_so() {
        let big = "é".repeat(PART_MAX);
        let cut = clip(&big);
        assert!(cut.len() < PART_MAX + 100);
        assert!(cut.ends_with("more characters not shown]"), "{}", &cut[cut.len() - 60..]);
        assert_eq!(clip("short"), "short");
    }
}
