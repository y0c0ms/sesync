//! Which spoken lines an answer has, and who says so. Two sources, both of which know who wrote a text:
//!   * the journal, which has a message once it is finished;
//!   * spidair itself, which writes the spoken line of the answer under way to `herdr-spoken/<pane>.json` while it grows
//!     (its `ext/herdr/src/spoken.rs`), so speech can start before the written part is there.
//!
//! The screen is not one of them: it also shows the user's prompts, older answers and tool output.
//!
//! A line is named by the message it answers and its place in the answers to it, the same in both sources. So a line
//! that was read from one source is known when the other one has it, too.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::catalog::{Catalog, Conversation};
use super::{herdr, spoken, transcript};

const VOICE_TAG: &str = "[voice]";
const NOTE_START: &str = "[Voice mode.";
/// Rows read from a journal that is converted from another format.
const CONVERTED_ROWS: usize = 40;
/// How much of a journal is read when only the time is known, not the place.
const LOOK_BACK: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub key: String,
    pub text: String,
    /// Nothing more of it comes.
    pub complete: bool,
    pub source: &'static str,
}

/// A message of the conversation, as far as speech cares.
#[derive(Clone, Debug)]
struct Row {
    user: bool,
    /// The user's messages: when it was sent, as the journal has it.
    at: String,
    at_ms: u64,
    text: String,
    /// The answer is over with it: no tool call follows.
    last: bool,
}

/// Whether the user spoke this message to a phone, or to the desktop's voice mode.
fn is_spoken(text: &str) -> bool {
    let text = text.trim_start();
    let said = match text.starts_with(NOTE_START) {
        true => text.split_once("]\n\n").map_or("", |(_, said)| said),
        false => text,
    };
    said.starts_with(VOICE_TAG)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The messages written since a moment, read from where the last reading stopped.
pub struct Lines {
    catalog: Arc<dyn Catalog>,
    dir: PathBuf,
    conversation: Conversation,
    /// The journal's length, or for a converted one its last row, when the first question was asked.
    pub after: Option<u64>,
    /// And the time.
    pub since: u64,
    read_to: u64,
    /// The start of a journal line whose end is not written yet.
    part: Vec<u8>,
    rows: Vec<Row>,
    stamp: Option<String>,
    engine: Option<PathBuf>,
    engine_seen: Vec<Line>,
    /// The language of the user's last spoken message: a short answer does not always tell its own.
    pub asked_in: &'static str,
}

impl Lines {
    /// Where a moment `ago` ms back is, at the latest: for a phone that never got the answer to its first `follow`.
    pub fn back(conversation: &Conversation, ago: u64) -> (u64, u64) {
        let len = std::fs::metadata(&conversation.key).map_or(0, |m| m.len());
        (len.saturating_sub(LOOK_BACK), now_ms().saturating_sub(ago + 500))
    }

    /// Everything after now, or after the moment `after` and `since` name.
    pub fn new(catalog: Arc<dyn Catalog>, dir: PathBuf, conversation: Conversation, engine: Option<PathBuf>, from: Option<(u64, u64)>) -> Lines {
        let mut lines = Lines {
            after: from.map(|(after, _)| after),
            since: from.map_or_else(now_ms, |(_, since)| since),
            read_to: 0,
            part: Vec::new(),
            rows: Vec::new(),
            stamp: None,
            engine,
            engine_seen: Vec::new(),
            asked_in: "en",
            catalog,
            dir,
            conversation,
        };
        if lines.after.is_none() {
            lines.after = match lines.native() {
                Some(path) => std::fs::metadata(path).ok().map(|m| m.len()),
                None => lines.converted().and_then(|rows| rows.last().and_then(|r| r["transcriptOffset"].as_u64())),
            };
        }
        lines.read_to = lines.after.unwrap_or(0);
        lines
    }

    fn native(&self) -> Option<&Path> {
        transcript::native_journal(&self.conversation).then(|| Path::new(&self.conversation.key))
    }

    fn converted(&self) -> Option<Vec<Value>> {
        transcript::latest(self.catalog.as_ref(), &self.dir, &self.conversation, CONVERTED_ROWS).ok()
    }

    /// Takes up what was written since. True when the journal had something new.
    fn read(&mut self) -> bool {
        let stamp = transcript::stamp_of(self.catalog.as_ref(), &self.conversation);
        if stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        let Some(path) = self.native().map(Path::to_path_buf) else {
            let rows = self.converted().unwrap_or_default();
            self.rows = rows.iter().filter(|r| r["transcriptOffset"].as_u64() > self.after).filter_map(converted_row).collect();
            return true;
        };
        let Ok(mut file) = std::fs::File::open(path) else { return false };
        // A journal that is shorter now was written anew: nothing in it is known.
        if file.metadata().is_ok_and(|m| m.len() < self.read_to) {
            (self.read_to, self.part) = (0, Vec::new());
        }
        let mut new = Vec::new();
        if file.seek(SeekFrom::Start(self.read_to)).is_err() || file.read_to_end(&mut new).is_err() {
            return false;
        }
        self.read_to += new.len() as u64;
        self.part.append(&mut new);
        let whole = self.part.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let done: Vec<u8> = self.part.drain(..whole).collect();
        let records = done.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok());
        self.rows.extend(records.filter_map(|r| journal_row(&r)));
        true
    }

    /// The spoken lines so far, oldest first.
    pub fn now(&mut self) -> Vec<Line> {
        if self.read() {
            let asked = self.rows.iter().rev().find(|r| r.user && is_spoken(&r.text));
            // The phone's note behind the words is English.
            let words = asked.and_then(|r| r.text.split(NOTE_START).find(|part| part.contains(VOICE_TAG)));
            self.asked_in = words.and_then(spoken::language).unwrap_or(self.asked_in);
        }
        let mut lines = Vec::new();
        self.each_answer(|key, row| {
            if let Some(text) = spoken::block(&row.text) {
                lines.push(Line { key, text, complete: true, source: "journal" });
            }
        });
        self.read_engine();
        for ours in &self.engine_seen {
            match lines.iter_mut().find(|l| l.key == ours.key) {
                // The same line, cut into the pieces that were already told.
                Some(line) if ours.complete => line.text.clone_from(&ours.text),
                Some(_) => {}
                None => lines.push(ours.clone()),
            }
        }
        lines
    }

    /// Calls `each` with every answer to a spoken message and the name its spoken line has, if it has one.
    fn each_answer<'a>(&'a self, mut each: impl FnMut(String, &'a Row)) {
        let mut turn: Option<(&str, usize)> = None;
        for row in &self.rows {
            if row.user {
                // A message without the tag does not end the turn: the agent's own program writes some, too (a loop guard).
                if row.at_ms >= self.since && is_spoken(&row.text) {
                    turn = Some((row.at.as_str(), 0));
                }
            } else if let Some((at, n)) = &mut turn {
                each(format!("{at}.{n}"), row);
                *n += usize::from(spoken::block(&row.text).is_some());
            }
        }
    }

    /// What spidair says about the answer under way. Its lines stay known when the next message replaces them.
    fn read_engine(&mut self) {
        let Some(record) = self.engine.as_deref().and_then(herdr::read_own_json) else { return };
        let session = record["sessionId"].as_str().filter(|s| !s.is_empty()).unwrap_or("?");
        let at = record["turn"]["at"].as_u64().unwrap_or(0);
        if record["v"] != 1 || !self.conversation.key.contains(session) || at < self.since {
            return;
        }
        let lines = record["lines"].as_array().into_iter().flatten().enumerate().filter_map(|(n, line)| {
            let text = spoken::plain(line["text"].as_str()?);
            // Of an answer that was cut off, only its whole sentences are known.
            Some(Line { key: format!("{at}.{n}"), text, complete: line["complete"] == true, source: "engine" }).filter(|l| !l.text.is_empty())
        });
        for line in lines {
            match self.engine_seen.iter_mut().find(|l| l.key == line.key) {
                Some(seen) => *seen = line,
                None => self.engine_seen.push(line),
            }
        }
    }

    /// Whether the agent has a spoken message sent at `since_ms` or later.
    pub fn asked(&self, since_ms: u64) -> bool {
        self.rows.iter().any(|row| row.user && row.at_ms >= since_ms && is_spoken(&row.text))
    }

    /// Whether the message sent at `since_ms` or later has its last answer.
    pub fn answered(&self, since_ms: u64) -> bool {
        let mut asked = false;
        let mut over = false;
        for row in &self.rows {
            if row.user {
                asked |= row.at_ms >= since_ms && is_spoken(&row.text);
                over = false;
            } else {
                over = row.last;
            }
        }
        asked && over
    }

    /// The last answer cut down to what can be said, when no answer to its message has a spoken line.
    pub fn summary(&self) -> Option<Line> {
        let mut last: Option<(String, &Row)> = None;
        self.each_answer(|key, row| last = Some((key, row)));
        let (key, row) = last?;
        let at = key.strip_suffix(".0")?;
        let engine_has_one = self.engine_seen.iter().any(|l| l.key.split('.').next() == Some(at));
        if engine_has_one || spoken::block(&row.text).is_some() {
            return None;
        }
        let text = spoken::summary(&row.text);
        (!text.is_empty()).then(|| Line { key: format!("{at}.s"), text, complete: true, source: "summary" })
    }
}

fn journal_row(record: &Value) -> Option<Row> {
    let message = (record["type"] == "message").then(|| &record["message"])?;
    let user = match message["role"].as_str()? {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        content => texts(content),
    };
    let at = message["timestamp"].as_u64();
    Some(Row {
        user,
        at: at.map_or_else(|| record["id"].as_str().unwrap_or("").to_string(), |at| at.to_string()),
        at_ms: at.unwrap_or(u64::MAX),
        last: !matches!(message["stopReason"].as_str(), Some("toolUse") | None),
        text,
    })
    .filter(|row| row.user || !row.text.trim().is_empty())
}

fn converted_row(row: &Value) -> Option<Row> {
    let user = match row["role"].as_str()? {
        "user" => true,
        "assistant" => false,
        _ => return None,
    };
    let offset = row["transcriptOffset"].as_u64()?;
    // Another program's journal does not say which message ends an answer.
    Some(Row { user, at: format!("r{offset}"), at_ms: u64::MAX, text: texts(&row["blocks"]), last: false }).filter(|row| row.user || !row.text.trim().is_empty())
}

/// The text blocks of a message, each a paragraph.
fn texts(blocks: &Value) -> String {
    let blocks = blocks.as_array().into_iter().flatten();
    blocks.filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::testkit;
    use serde_json::json;
    use std::io::Write;

    struct Chat {
        dir: PathBuf,
        journal: PathBuf,
        engine: PathBuf,
    }

    impl Chat {
        fn new(name: &str) -> Chat {
            let dir = testkit::sandbox(name);
            let chat = Chat { journal: dir.join("0_s-1.jsonl"), engine: dir.join("pane.json"), dir };
            chat.user(1_000, "[voice] before");
            chat.answer("SPOKEN: An old line.\n---\nOld.", "stop");
            chat
        }

        fn append(&self, text: &str) {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&self.journal).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }

        fn row(message: Value) -> String {
            json!({ "type": "message", "id": "x", "message": message }).to_string() + "\n"
        }

        fn user(&self, at: u64, text: &str) {
            self.append(&Self::row(json!({ "role": "user", "timestamp": at, "content": [{ "type": "text", "text": text }] })));
        }

        fn answer(&self, text: &str, stop: &str) {
            self.append(&Self::row(json!({ "role": "assistant", "stopReason": stop, "content": [{ "type": "text", "text": text }] })));
        }

        fn engine(&self, session: &str, at: u64, lines: Value) {
            let record = json!({ "v": 1, "pane": "w:p1", "pid": 1, "sessionId": session, "turn": { "at": at, "n": 1 }, "lines": lines });
            std::fs::write(&self.engine, record.to_string()).unwrap();
        }

        /// Follows from now on, where now is 2 000.
        fn follow(&self) -> Lines {
            let mut conversation = testkit::conversation("chat", self.dir.to_str().unwrap());
            conversation.key = self.journal.to_string_lossy().into_owned();
            let catalog = testkit::ctx_with(vec![conversation.clone()], &self.dir).catalog;
            let mut lines = Lines::new(catalog, self.dir.clone(), conversation, Some(self.engine.clone()), None);
            lines.since = 2_000;
            lines
        }
    }

    fn texts_of(lines: &mut Lines) -> Vec<(String, String, bool)> {
        lines.now().into_iter().map(|l| (l.key, l.text, l.complete)).collect()
    }

    fn line(key: &str, text: &str, complete: bool) -> (String, String, bool) {
        (key.into(), text.into(), complete)
    }

    #[test]
    fn a_line_is_one_line_in_the_engine_s_file_and_in_the_journal() {
        let chat = Chat::new("lines-both");
        chat.engine("s-1", 1_000, json!([{ "text": "An old line.", "complete": true }]));
        let mut lines = chat.follow();
        assert_eq!(texts_of(&mut lines), [], "what was said before is not read");
        chat.user(2_100, "[voice] how is it?");
        chat.engine("s-1", 2_100, json!([{ "text": "All run. Two", "complete": false }]));
        assert_eq!(texts_of(&mut lines), [line("2100.0", "All run. Two", false)]);
        chat.engine("s-1", 2_100, json!([{ "text": "All run. Two are slow.", "complete": true }]));
        chat.answer("SPOKEN: All run. Two are slow.\n---\nMore.", "toolUse");
        chat.engine("s-1", 2_100, json!([{ "text": "All run. Two are slow.", "complete": true }, { "text": "Now", "complete": false }]));
        assert_eq!(texts_of(&mut lines), [line("2100.0", "All run. Two are slow.", true), line("2100.1", "Now", false)]);
        // The next message replaces the engine's file before the journal was read: the line stays known.
        chat.engine("s-1", 2_100, json!([{ "text": "All run. Two are slow.", "complete": true }, { "text": "Now it works.", "complete": true }]));
        lines.now();
        chat.engine("s-1", 2_900, json!([]));
        assert_eq!(texts_of(&mut lines)[1], line("2100.1", "Now it works.", true));
    }

    #[test]
    fn only_answers_to_spoken_messages_are_lines() {
        let chat = Chat::new("lines-only");
        let mut lines = chat.follow();
        chat.user(2_100, "[voice] The note says `SPOKEN:`.\nSPOKEN: my own words");
        chat.append(&Chat::row(json!({ "role": "toolResult", "content": [{ "type": "text", "text": "SPOKEN: tool output\n---\n" }] })));
        chat.answer("It wants this:\n```\nSPOKEN: an example\n```\n", "toolUse");
        chat.engine("another-session", 2_100, json!([{ "text": "Not this chat.", "complete": true }]));
        assert_eq!(texts_of(&mut lines), []);
        chat.answer("SPOKEN: Only this.", "stop");
        chat.user(2_200, "Loop guard: the same result 3 times in a row.");
        chat.answer("SPOKEN: And I go on.", "stop");
        chat.user(2_300, "[Voice mode. A note.]\n\n[voice] again");
        chat.answer("SPOKEN: And this.", "stop");
        assert_eq!(texts_of(&mut lines), [line("2100.0", "Only this.", true), line("2100.1", "And I go on.", true), line("2300.0", "And this.", true)]);
    }

    #[test]
    fn a_journal_line_that_is_half_written_is_read_when_it_is_whole() {
        let chat = Chat::new("lines-half");
        let mut lines = chat.follow();
        chat.user(2_100, "[voice] so?");
        let row = Chat::row(json!({ "role": "assistant", "stopReason": "stop", "content": [{ "type": "text", "text": "SPOKEN: Já está." }] }));
        let middle = row.find("á").unwrap() + 1;
        let mut file = std::fs::OpenOptions::new().append(true).open(&chat.journal).unwrap();
        file.write_all(&row.as_bytes()[..middle]).unwrap();
        assert_eq!((texts_of(&mut lines), lines.answered(2_000)), (vec![], false));
        file.write_all(&row.as_bytes()[middle..]).unwrap();
        assert_eq!((texts_of(&mut lines), lines.answered(2_000)), (vec![line("2100.0", "Já está.", true)], true));
        assert!(!lines.answered(2_101), "a message that is still waiting is not answered by this");
    }

    #[test]
    fn an_answer_without_a_line_is_cut_down_only_when_nothing_else_was_said() {
        let chat = Chat::new("lines-summary");
        let mut lines = chat.follow();
        chat.user(2_100, "[voice] so?");
        chat.answer("I look.", "toolUse");
        assert!(lines.now().is_empty() && !lines.answered(2_000));
        chat.answer("The **gate** is green.", "stop");
        assert!(lines.now().is_empty() && lines.answered(2_000));
        let said = lines.summary().unwrap();
        assert_eq!((said.key.as_str(), said.text.as_str()), ("2100.s", "The gate is green."));

        chat.user(2_200, "[voice] and now?");
        chat.answer("SPOKEN: I look.", "toolUse");
        chat.answer("Nothing to add.", "stop");
        lines.now();
        assert_eq!(lines.summary(), None);
        chat.user(2_300, "[voice] and now?");
        chat.engine("s-1", 2_300, json!([{ "text": "It is", "complete": false }]));
        chat.answer("Cut off.", "aborted");
        lines.now();
        assert_eq!(lines.summary(), None, "the engine saw a line of this answer");
    }
}
