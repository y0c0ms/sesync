//! `nativeChat.search`: the phone's search over a conversation's whole journal, or over every conversation of this
//! machine. Neither the query nor a hit is logged.
//!
//! A search runs on its own thread and answers as a stream, so the connection goes on serving requests. A journal is
//! read record by record (`journal_index`), newest first, never as a whole. Words match in any order, without case or
//! accents. A hit is ranked 2 when the query stands in it as typed, 1 when each word does, 0 when only the folded
//! form matches.

use super::catalog::Conversation;
use super::journal_index::JournalIndex;
use super::rpc::{Ctx, Failure};
use super::stream::{self, Conn, Sink};
use super::terminals;
use super::transcript::{self, failure_text, journal_for, native_journal, row_of, session_id, stamp_of, tool_output};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Listed by `status.get` when this bridge serves `nativeChat.search` and reads around a record.
pub const CAPABILITY: &str = "sesync.chat-search.v1";

const MAX_QUERY_CHARS: usize = 200;
/// Hits of one rank sent for one chat.
const CHAT_CAP: usize = 200;
/// Hits sent for one chat when every chat is searched, and for all of them together.
const PER_CHAT: usize = 5;
const ALL_CAP: usize = 300;
const BATCH: usize = 25;
/// How long a found hit or a progress count waits for company.
const FLUSH: Duration = Duration::from_millis(150);
const SNIPPET_CHARS: usize = 180;
const SNIPPET_LEAD: usize = 50;

fn fold_into(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
    } else {
        out.extend(std::iter::once(c).nfd().filter(|d| !is_combining_mark(*d)).flat_map(char::to_lowercase));
    }
}

/// `text` without case and accents: "Sessão" is "sessao".
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    text.chars().for_each(|c| fold_into(c, &mut out));
    out
}

/// `fold`, with the byte of `text` that each byte of the result came from.
fn fold_mapped(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        fold_into(c, &mut out);
        from.resize(out.len(), at);
    }
    (out, from)
}

fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub struct Query {
    /// As typed, lower case, one space between words.
    phrase: String,
    typed: Vec<String>,
    folded: Vec<String>,
}

impl Query {
    pub fn parse(text: &str) -> Option<Query> {
        let phrase = collapse(&text.chars().take(MAX_QUERY_CHARS).collect::<String>().to_lowercase());
        let typed: Vec<String> = phrase.split(' ').filter(|w| !fold(w).is_empty()).map(str::to_string).collect();
        let folded: Vec<String> = typed.iter().map(|w| fold(w)).collect();
        (!folded.is_empty()).then_some(Query { phrase, typed, folded })
    }

    /// The rank of `text`, or None when a word is missing from it.
    pub fn rank(&self, text: &str) -> Option<u8> {
        let folded = fold(text);
        if !self.folded.iter().all(|w| folded.contains(w.as_str())) {
            return None;
        }
        let lower = collapse(&text.to_lowercase());
        Some(if lower.contains(&self.phrase) {
            2
        } else if self.typed.iter().all(|w| lower.contains(w.as_str())) {
            1
        } else {
            0
        })
    }

    /// Whether a raw journal line can hold a hit, so that most lines are never parsed. A word that JSON may write
    /// escaped, and a line with `\u` escapes, are left to the parser.
    fn may_match(&self, line: &str, scratch: &mut String) -> bool {
        if line.contains("\\u") {
            return true;
        }
        scratch.clear();
        line.chars().for_each(|c| fold_into(c, scratch));
        self.folded.iter().filter(|w| !w.contains(['"', '\\', '/'])).all(|w| scratch.contains(w.as_str()))
    }

    /// The part of `text` around the first match, on one line.
    pub fn snippet(&self, text: &str) -> String {
        let flat = collapse(text);
        let (folded, from) = fold_mapped(&flat);
        let found = folded
            .find(&fold(&self.phrase))
            .or_else(|| self.folded.iter().filter_map(|w| folded.find(w.as_str())).min())
            .and_then(|at| from.get(at).copied())
            .unwrap_or(0);
        let mut start = flat[..found].char_indices().rev().nth(SNIPPET_LEAD - 1).map_or(0, |(i, _)| i);
        // Begin at a word, when one begins before the match.
        if start > 0 {
            start += flat[start..found].find(' ').map_or(0, |space| space + 1);
        }
        let end = flat[start..].char_indices().nth(SNIPPET_CHARS).map_or(flat.len(), |(i, _)| start + i);
        let before = if start > 0 { "…" } else { "" };
        let after = if end < flat.len() { "…" } else { "" };
        format!("{before}{}{after}", &flat[start..end])
    }
}

/// Starts of messages that something other than the user types into an agent: wakes, bridge notices, away mode's
/// reminders, the engine's own notices and the guards.
const AUTOMATIC: &[&str] = &[
    "[wake] ",
    "[gh-bridge]",
    "[agent-bridge]",
    "Away mode: the user is still away",
    "Away mode off (away ",
    "The user is away (away mode)",
    "engine restarted: ",
    "Second stall: no progress",
    "Running background jobs (",
    "Loop guard: ",
    "The model provider is failing: ",
    "Your reasoning is repeating.",
];

fn is_automatic(text: &str) -> bool {
    let text = text.trim_start();
    AUTOMATIC.iter().any(|start| text.starts_with(start))
        || (text.starts_with("No progress for ") && text.contains(" min. Do not just acknowledge"))
        || (text.starts_with("Away mode: ") && text.contains("The engine is still running with this session"))
}

/// Turns a harness injects under the user's role. The phone does not show them, so they are not searched
/// (`src/shared/harness-injected-user-turns.ts`). Slash commands stay: the phone shows those.
fn is_harness_noise(text: &str) -> bool {
    const TAGS: &[&str] = &[
        "agent-message", "bash-input", "bash-stderr", "bash-stdout", "cross-session-message", "fork-boilerplate",
        "local-command-caveat", "local-command-stderr", "local-command-stdout", "mcp-polling-update",
        "mcp-resource-update", "system-reminder", "task-notification", "teammate-message", "user-memory-input",
        "user-prompt-submit-hook",
    ];
    const STARTS: &[&str] = &[
        "<channel source=",
        "[request interrupted",
        "a message arrived from ",
        "another claude session sent a message",
        "no response requested.",
        "caveat: the messages below were generated by the user while running local commands",
        "this session is being continued from a previous conversation",
    ];
    let head: String = text.trim_start().chars().take(128).collect::<String>().to_lowercase();
    let tag = head.strip_prefix('<').map(|rest| rest.split([' ', '>', '\n']).next().unwrap_or(""));
    tag.is_some_and(|t| TAGS.contains(&t)) || STARTS.iter().any(|s| head.starts_with(s))
}

/// The user's words without what was added around them: the note on attached images, and voice mode's note and tag.
fn typed_words(text: &str) -> &str {
    let mut text = text.trim();
    if let Some(rest) = text.strip_prefix("The user refers to attached images by number in this order.") {
        text = rest.trim_start();
    }
    let noted = text.starts_with("[Voice mode.");
    if noted {
        if let Some(at) = text.find("]\n\n") {
            text = text[at + 3..].trim_start();
        }
    }
    if let Some(said) = text.strip_prefix("[voice]") {
        text = said.find(" [Voice mode.").map_or(said, |at| &said[..at]).trim();
    }
    text
}

/// What one record says: who, its prose, and what belongs to tools.
struct Said {
    role: &'static str,
    mine: bool,
    prose: String,
    tools: String,
}

fn texts(content: Option<&Value>, kinds: &[&str]) -> String {
    match content {
        Some(Value::String(s)) if kinds.contains(&"text") => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                let kind = item.get("type")?.as_str()?;
                kinds.contains(&kind).then(|| item.get(kind).or_else(|| item.get("text"))?.as_str()).flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn strings(value: &Value, out: &mut String) {
    match value {
        Value::String(s) => {
            out.push(' ');
            out.push_str(s);
        }
        Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

fn said(record: &Value) -> Option<Said> {
    let plain = |role, prose| Some(Said { role, mine: false, prose, tools: String::new() });
    let displayed = |v: &Value| v.get("display").and_then(Value::as_bool) == Some(true);
    match record.get("type")?.as_str()? {
        "custom_message" if displayed(record) => return plain("system", texts(record.get("content"), &["text"])),
        "message" => {}
        _ => return None,
    }
    let m = record.get("message")?;
    let content = m.get("content");
    let field = |key: &str| m.get(key).and_then(Value::as_str).unwrap_or("");
    match m.get("role")?.as_str()? {
        "user" => {
            let text = texts(content, &["text"]);
            if is_harness_noise(&text) {
                return None;
            }
            let words = typed_words(&text);
            Some(Said { role: "user", mine: !is_automatic(words), prose: words.to_string(), tools: String::new() })
        }
        "assistant" => {
            let mut prose = texts(content, &["text", "thinking"]);
            if let Some(failure) = failure_text(m) {
                prose.push('\n');
                prose.push_str(&failure);
            }
            let mut tools = String::new();
            for call in content.and_then(Value::as_array).into_iter().flatten() {
                if call.get("type").and_then(Value::as_str) == Some("toolCall") {
                    tools.push('\n');
                    tools.push_str(call.get("name").and_then(Value::as_str).unwrap_or("tool"));
                    strings(call.get("arguments").unwrap_or(&Value::Null), &mut tools);
                }
            }
            Some(Said { role: "assistant", mine: false, prose, tools })
        }
        "toolResult" => Some(Said { role: "tool", mine: false, prose: String::new(), tools: tool_output(content) }),
        "bashExecution" => Some(Said { role: "tool", mine: false, prose: String::new(), tools: format!("{}\n{}", field("command"), field("output")) }),
        "pythonExecution" => Some(Said { role: "tool", mine: false, prose: String::new(), tools: format!("{}\n{}", field("code"), field("output")) }),
        "fileMention" => plain(
            "system",
            m.get("files")?.as_array()?.iter().filter_map(|f| f.get("path")?.as_str()).collect::<Vec<_>>().join("\n"),
        ),
        _ => plain("system", texts(content, &["text"])),
    }
}

struct Hit {
    rank: u8,
    offset: u32,
    body: Value,
}

/// Every hit of one journal, newest first. With `mine`, only what the user wrote.
fn search_journal(path: &Path, query: &Query, mine: bool, stop: &AtomicBool, mut found: impl FnMut(Hit)) -> Result<(), String> {
    let mut journal = JournalIndex::open(path, stop)?;
    let branch = journal.branch().to_vec();
    let mut scratch = String::new();
    for &number in branch.iter().rev() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let line = journal.line(number)?;
        if (mine && !line.contains("\"user\"")) || !query.may_match(&line, &mut scratch) {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line.trim()) else { continue };
        let Some(said) = said(&record) else { continue };
        if mine && !said.mine {
            continue;
        }
        let in_prose = query.rank(&said.prose);
        let (rank, text) = match in_prose {
            Some(rank) => (rank, said.prose),
            None if mine => continue,
            None => {
                let all = format!("{}\n{}", said.prose, said.tools);
                match query.rank(&all) {
                    Some(rank) => (rank, all),
                    None => continue,
                }
            }
        };
        // Only a record the chat shows: the phone jumps to it.
        let Some(row) = row_of(&record, u64::from(number)) else { continue };
        let body = json!({
            "id": row["id"],
            "offset": number,
            "role": said.role,
            "mine": said.mine,
            "tool": said.role == "tool" || in_prose.is_none(),
            "at": row["timestamp"],
            "rank": rank,
            "snippet": query.snippet(&text),
        });
        found(Hit { rank, offset: number, body });
    }
    Ok(())
}

struct Search {
    ctx: Ctx,
    sink: Sink,
    request_id: Value,
    stop: Arc<AtomicBool>,
    query: Query,
    mine: bool,
}

/// `nativeChat.search {subscriptionId, query, role?, scope?, sessionId?, transcriptPath?}`. `role` is `mine` (the
/// default) or `all`; `scope` is `chat` (the default, the conversation `sessionId` names) or `machine`.
pub fn start(params: &Value, ctx: &Ctx, conn: &Conn, id: &Value) -> Result<(), Failure> {
    let text = |key: &str| params[key].as_str().filter(|s| !s.is_empty());
    let key = text("subscriptionId").ok_or_else(|| ("bad_request", "subscriptionId is required".to_string()))?;
    let query = text("query").and_then(Query::parse).ok_or_else(|| ("bad_request", "query is required".to_string()))?;
    let machine = text("scope") == Some("machine");
    if !machine && text("sessionId").is_none() {
        return Err(("bad_request", "sessionId is required".to_string()));
    }
    let stop = conn.register_search(key.to_string(), id.clone());
    conn.sink.json(&stream::streamed(id, json!({ "type": "started" })));
    let search = Search {
        ctx: ctx.clone(),
        sink: conn.sink.clone(),
        request_id: id.clone(),
        stop,
        query,
        mine: text("role") != Some("all"),
    };
    let params = params.clone();
    thread::spawn(move || {
        let done = if machine { search.machine() } else { search.chat(&params) };
        if search.stop.load(Ordering::Relaxed) {
            return;
        }
        match done {
            Ok(done) => search.send(done),
            Err(message) => search.send(json!({ "type": "error", "message": message })),
        };
        search.sink.json(&stream::end(&search.request_id));
    });
    Ok(())
}

impl Search {
    /// Sends one frame. A connection that has gone stops the search.
    fn send(&self, frame: Value) -> bool {
        let sent = self.sink.json(&stream::streamed(&self.request_id, frame));
        if !sent {
            self.stop.store(true, Ordering::Relaxed);
        }
        sent
    }

    fn journal(&self, conv: &Conversation) -> Result<PathBuf, String> {
        let stamp = stamp_of(self.ctx.catalog.as_ref(), conv);
        journal_for(self.ctx.catalog.as_ref(), &self.ctx.dir, conv, stamp.as_deref())
    }

    /// One conversation: hits are sent as they are found.
    fn chat(&self, params: &Value) -> Result<Value, String> {
        let conversation = transcript::resolve(&self.ctx, params).map_err(|(_, message)| message)?;
        let path = self.journal(&conversation)?;
        let (mut total, mut sent) = (0usize, [0usize; 3]);
        let mut batch: Vec<Value> = Vec::new();
        let mut flushed: Option<Instant> = None;
        search_journal(&path, &self.query, self.mine, &self.stop, |hit| {
            total += 1;
            let rank = usize::from(hit.rank);
            if sent[rank] < CHAT_CAP {
                sent[rank] += 1;
                batch.push(hit.body);
            }
            if !batch.is_empty() && (batch.len() >= BATCH || flushed.is_none_or(|at| at.elapsed() >= FLUSH)) {
                self.send(json!({ "type": "hits", "hits": std::mem::take(&mut batch) }));
                flushed = Some(Instant::now());
            }
        })?;
        if !batch.is_empty() {
            self.send(json!({ "type": "hits", "hits": batch }));
        }
        Ok(json!({ "type": "done", "total": total, "sent": sent.iter().sum::<usize>() }))
    }

    /// Every conversation of this machine, newest first; those that must be converted first come last.
    fn machine(&self) -> Result<Value, String> {
        let mut conversations = self.ctx.catalog.conversations()?;
        let panes = terminals::running_panes(self.ctx.herdr.as_ref(), &conversations).unwrap_or_default();
        conversations.sort_by_key(|c| !native_journal(c));
        let (mut total, mut sent, mut chats, mut skipped) = (0usize, 0usize, 0usize, 0usize);
        let mut reported = Instant::now();
        for (searched, conv) in conversations.iter().enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            if reported.elapsed() >= FLUSH * 4 {
                self.send(json!({ "type": "progress", "searched": searched, "chats": conversations.len() }));
                reported = Instant::now();
            }
            // Newest first within a rank, so the first of each are kept.
            let mut best: [Vec<Hit>; 3] = Default::default();
            let mut here = 0usize;
            let outcome = self.journal(conv).and_then(|path| {
                search_journal(&path, &self.query, self.mine, &self.stop, |hit| {
                    here += 1;
                    let kept = &mut best[usize::from(hit.rank)];
                    if kept.len() < PER_CHAT {
                        kept.push(hit);
                    }
                })
            });
            if outcome.is_err() {
                skipped += 1;
                continue;
            }
            if here == 0 {
                continue;
            }
            total += here;
            chats += 1;
            let mut hits: Vec<Hit> = best.into_iter().rev().flatten().take(PER_CHAT.min(ALL_CAP - sent)).collect();
            if hits.is_empty() {
                continue;
            }
            hits.sort_by(|a, b| b.rank.cmp(&a.rank).then(b.offset.cmp(&a.offset)));
            sent += hits.len();
            let shown = hits.len();
            let mine = terminals::panes_of(&panes, conv);
            self.send(json!({
                "type": "hits",
                "chat": {
                    "sessionId": session_id(conv),
                    "transcriptPath": conv.key,
                    "worktreeId": conv.worktree_id(),
                    "title": conv.title,
                    "agent": conv.harness,
                    "updated": (conv.updated * 1000.0).round(),
                    "open": !mine.is_empty(),
                    "handle": mine.first().map(|r| r.pane.terminal_id.as_str()),
                },
                "hits": hits.into_iter().map(|h| h.body).collect::<Vec<_>>(),
                "more": here - shown,
            }));
        }
        Ok(json!({ "type": "done", "total": total, "sent": sent, "chats": chats, "skipped": skipped }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn query(text: &str) -> Query {
        Query::parse(text).unwrap()
    }

    #[test]
    fn words_match_without_case_or_accents_in_any_order() {
        assert_eq!(query("sessao").rank("A Sessão de ontem"), Some(0));
        assert_eq!(query("sessão").rank("A sessao de ontem"), Some(0));
        assert_eq!(query("ONTEM sessao").rank("a sessão de ontem"), Some(0));
        assert_eq!(query("coupon total").rank("the total of a coupon"), Some(1));
        assert_eq!(query("coupon total").rank("fix the Coupon\n total now"), Some(2));
        assert_eq!(query("coupon total").rank("only the coupon"), None);
        // Decomposed accents are the same letters.
        assert_eq!(query("sessao").rank("sessa\u{303}o"), Some(0));
        assert!(Query::parse("  \n ").is_none());
    }

    #[test]
    fn a_snippet_shows_the_match_and_cuts_on_characters() {
        let text = format!("{} a sessão que procuro {}", "ção ".repeat(60), "é ".repeat(200));
        let snippet = query("sessao").snippet(&text);
        assert!(snippet.starts_with('…') && snippet.ends_with('…'), "{snippet}");
        assert!(snippet.contains("a sessão que procuro"), "{snippet}");
        assert!(snippet.chars().count() <= SNIPPET_CHARS + 2);
        assert_eq!(query("abc").snippet("x\n\n abc  y"), "x abc y");
        let cut = query("needle").snippet(&format!("{}needle", "wordy ".repeat(20)));
        assert!(cut.starts_with("…wordy "), "{cut}");
    }

    #[test]
    fn what_an_agent_or_a_script_types_is_not_his() {
        for auto in [
            "[wake] check: the builds -- when handled: wake done check",
            "[gh-bridge] 1 new on GitHub",
            "[agent-bridge] 1 new from the work PC",
            "Away mode: the user is still away and 2 todo items are open:",
            "The user is away (away mode). Until they return:",
            "engine restarted: a -> b (preflight 1.2s).",
            "No progress for 45 min. Do not just acknowledge notices.",
            "Loop guard: `job` has returned the same result 3 times",
        ] {
            assert!(is_automatic(auto), "{auto}");
        }
        for his in ["No progress for two days, why?", "wake me at 7", "what does the loop guard do?"] {
            assert!(!is_automatic(his), "{his}");
        }
        assert_eq!(typed_words("[Voice mode. A note.]\n\nCan you hear me?"), "Can you hear me?");
        assert_eq!(typed_words("[voice] hello there [Voice mode. Messages tagged [voice]…]"), "hello there");
        assert_eq!(typed_words("The user refers to attached images by number in this order.\n\nlook"), "look");
        assert!(is_harness_noise("<system-reminder>be kind</system-reminder>"));
        assert!(!is_harness_noise("<div> is not centred"));
    }

    fn line(id: &str, parent: Option<&str>, message: Value) -> String {
        json!({ "type": "message", "id": id, "parentId": parent, "timestamp": "2026-12-03T14:20:00Z", "message": message }).to_string()
    }

    fn journal(name: &str, lines: &[String]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("sesync-search-{}-{name}.jsonl", std::process::id()));
        fs::write(&path, lines.join("\n") + "\n{\"half\":").unwrap();
        path
    }

    fn hits(path: &Path, text: &str, mine: bool) -> Vec<(String, u8, bool)> {
        let mut out = Vec::new();
        search_journal(path, &query(text), mine, &AtomicBool::new(false), |hit| {
            out.push((hit.body["id"].as_str().unwrap().to_string(), hit.rank, hit.body["tool"].as_bool().unwrap()));
        })
        .unwrap();
        out
    }

    #[test]
    fn the_whole_active_branch_is_searched_newest_first_and_tools_only_under_all() {
        let user = |text: &str| json!({ "role": "user", "content": [{ "type": "text", "text": text }] });
        let path = journal(
            "branch",
            &[
                json!({ "type": "session", "id": "s" }).to_string(),
                line("u1", None, user("the sessão total")),
                line("a1", Some("u1"), json!({ "role": "assistant", "content": [
                    { "type": "text", "text": "Looking." },
                    { "type": "toolCall", "id": "c", "name": "bash", "arguments": { "command": "grep sessao x" } },
                ] })),
                line("t1", Some("a1"), json!({ "role": "toolResult", "toolCallId": "c", "content": "sessao found" })),
                // An abandoned branch: its parent has another child later.
                line("gone", Some("t1"), user("sessao abandoned")),
                json!({ "type": "compaction", "id": "k", "parentId": "t1", "firstKeptEntryId": "w" }).to_string(),
                line("w", Some("k"), user("[wake] sessao: automatic")),
                line("u2", Some("w"), user("sessao again")),
            ],
        );
        // The message from before the compaction is found too.
        assert_eq!(hits(&path, "sessao", true), [("u2".to_string(), 2, false), ("u1".to_string(), 0, false)]);
        let all: Vec<String> = hits(&path, "sessao", false).into_iter().map(|h| h.0).collect();
        assert_eq!(all, ["u2", "w", "t1", "a1", "u1"]);
        assert!(hits(&path, "grep", false)[0].2, "a match in a tool call is marked as one");
        assert!(hits(&path, "grep", true).is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn escaped_text_is_still_found() {
        let path = journal(
            "escaped",
            &[line("u1", None, json!({ "role": "user", "content": "say \"hi\" in C:\\tmp" })), r#"{"type":"message","id":"u2","parentId":"u1","message":{"role":"user","content":"sess\u00e3o"}}"#.to_string()],
        );
        assert_eq!(hits(&path, "\"hi\" c:\\tmp", true).len(), 1);
        assert_eq!(hits(&path, "sessao", true).len(), 1);
        fs::remove_file(path).unwrap();
    }
}
