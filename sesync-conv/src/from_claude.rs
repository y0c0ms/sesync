//! Claude Code session JSONL -> omp/Pi journal.
//!
//! Input is a Claude Code transcript (`~/.claude/projects/<cwd>/<uuid>.jsonl`).
//! Output is an omp journal that every other converter in this crate accepts.
//!
//! Mapping:
//!   uuid / parentUuid   -> id / parentId (the chain the reader walks)
//!   sessionId, cwd      -> session header
//!   user / assistant    -> message records (role from `message.role`)
//!   isCompactSummary user   -> compaction record {summary}; the live window starts there
//!   text blocks         -> text content blocks
//!   image blocks          -> image content when inline (base64); an image held by reference (URL,
//!                          Files API id) -> a note in its place, counted
//!   tool_use            -> toolCall block {id, name, arguments} in the assistant message
//!   tool_result         -> one toolResult message per result {toolCallId, toolName,
//!                          content, isError}, placed right after the record it came from
//!   thinking, attachment, file-history-snapshot, mode, permission-mode, system,
//!   last-prompt -> not converted; counted
//!   a line that is not a JSON object (a truncated write) -> skipped and counted;
//!   real transcripts carry these (killed processes), and Claude itself still
//!   resumes them, so one bad line must not lose the whole session
//!
//! Tool results are paired with calls by id, as Claude requires: a result whose call was
//! never seen (orphan) or a second result for the same call (duplicate) is dropped and
//! counted. Rules from session-migrate (xhluca, MIT); see docs/research/session-fidelity.md.
//!   isMeta user records and `<tag>` wrapper text -> not conversation turns
//!
//! Claude signs its reasoning blocks and cannot accept ours back, so thinking
//! is never carried into a Claude mirror; here it is dropped on the way in.

use crate::attach;
use serde_json::{json, Map, Value};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub messages: usize,
    pub text_blocks: usize,
    pub skipped_tool_blocks: usize,
    pub skipped_thinking_blocks: usize,
    pub thinking_kept: usize,
    pub images: usize,
    pub skipped_image_blocks: usize,
    pub skipped_records: usize,
    /// Lines that are not a JSON object at all: a truncated write, or a shape drift.
    pub skipped_bad_lines: usize,
    pub tool_calls: usize,
    pub tool_results: usize,
    pub orphan_tool_results: usize,
    pub duplicate_tool_results: usize,
    /// Claude compaction summaries converted to compaction records.
    pub compactions: usize,
}

/// Convert the whole transcript text. Returns the omp journal lines, header
/// first. Lines that are not a JSON object are skipped and counted; the rest of
/// the transcript still converts.
pub fn to_journal_lines(raw: &str) -> Result<(Vec<String>, Stats), String> {
    let mut stats = Stats::default();
    let mut session_id = String::new();
    let mut cwd = String::new();
    let mut first_ts = String::new();
    let mut out: Vec<Map<String, Value>> = Vec::new();
    // uuid -> its parent uuid, for EVERY record (kept or skipped). A skipped
    // record (tool-only turn, attachment) is still a link in the chain, so a
    // kept message's parent is found by walking up through skipped ones.
    let mut parent_of: std::collections::HashMap<String, Option<String>> = Default::default();
    let mut kept_parent: Vec<(String, Option<String>)> = Vec::new();
    // A source record that was split into several messages: its uuid -> the id of the last
    // one, so a later record whose parent is that uuid links to the end of the split.
    let mut alias: std::collections::HashMap<String, String> = Default::default();
    // A result split off a record with text links to the message before it in that record. Those
    // links are taken as they are: the alias would send the first result back to itself.
    let mut direct: std::collections::HashMap<String, String> = Default::default();
    // Tool call id -> tool name, for every call seen so far; results pair against it.
    let mut calls: std::collections::HashMap<String, String> = Default::default();
    let mut answered: std::collections::HashSet<String> = Default::default();
    // For `chain_parallel_results`: the assistant message (`message.id`) each call is in, the last record of each such
    // message, and the results in the order they were written.
    let mut message_of_call: std::collections::HashMap<String, String> = Default::default();
    let mut last_record: std::collections::HashMap<String, String> = Default::default();
    let mut result_groups: Vec<Results> = Vec::new();
    // Results split off a source record, as (id, message) pairs placed after it.
    let mut result_msgs: Vec<(String, Map<String, Value>)>;
    // The last name Claude wrote: a custom title (a rename) over the automatic one.
    let mut custom_title: Option<String> = None;
    let mut ai_title: Option<String> = None;

    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(t) else {
            stats.skipped_bad_lines += 1;
            continue;
        };
        let Value::Object(r) = rec else {
            stats.skipped_bad_lines += 1;
            continue;
        };
        if session_id.is_empty() {
            if let Some(s) = r.get("sessionId").and_then(Value::as_str) {
                session_id = s.to_string();
            }
        }
        if cwd.is_empty() {
            if let Some(c) = r.get("cwd").and_then(Value::as_str) {
                cwd = c.to_string();
            }
        }
        let uuid_here = r.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
        if !uuid_here.is_empty() {
            let parent_here = r.get("parentUuid").and_then(Value::as_str).map(str::to_string);
            parent_of.insert(uuid_here, parent_here);
        }
        let kind = r.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "custom-title" => {
                if let Some(t) = r.get("customTitle").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    custom_title = Some(t.to_string());
                }
            }
            "ai-title" => {
                if let Some(t) = r.get("aiTitle").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    ai_title = Some(t.to_string());
                }
            }
            _ => {}
        }
        if kind != "user" && kind != "assistant" {
            stats.skipped_records += 1;
            continue;
        }
        if r.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
            stats.skipped_records += 1;
            continue;
        }
        // Claude's compaction: the summary of the turns before it is a user record flagged
        // isCompactSummary, after a system compact_boundary record. It becomes a compaction record
        // that the live window starts at. The turns before it stay in the journal, for the copy
        // that keeps the whole file.
        if r.get("isCompactSummary").and_then(Value::as_bool).unwrap_or(false) {
            let id = r.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
            let summary = text_of(r.get("message").and_then(|m| m.get("content")));
            if !id.is_empty() && !summary.trim().is_empty() {
                let ts = r.get("timestamp").and_then(Value::as_str).unwrap_or("").to_string();
                if first_ts.is_empty() && !ts.is_empty() {
                    first_ts = ts.clone();
                }
                kept_parent.push((id.clone(), r.get("parentUuid").and_then(Value::as_str).map(str::to_string)));
                let mut m = Map::new();
                m.insert("type".into(), "compaction".into());
                m.insert("id".into(), id.into());
                m.insert("parentId".into(), Value::Null);
                m.insert("timestamp".into(), ts.into());
                m.insert("summary".into(), summary.into());
                out.push(m);
                stats.compactions += 1;
                continue;
            }
        }
        let Some(msg) = r.get("message").and_then(Value::as_object) else {
            stats.skipped_records += 1;
            continue;
        };
        let role = msg.get("role").and_then(Value::as_str).unwrap_or(kind);
        let message_id = msg.get("id").or_else(|| r.get("uuid")).and_then(Value::as_str).unwrap_or("").to_string();
        let mut content: Vec<Value> = Vec::new();
        result_msgs = Vec::new();
        match msg.get("content") {
            Some(Value::String(s)) => {
                if let Some(s) = turn_text(role, s) {
                    content.push(json!({"type": "text", "text": s}));
                    stats.text_blocks += 1;
                }
            }
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let s = b.get("text").and_then(Value::as_str).unwrap_or("");
                            if let Some(s) = turn_text(role, s) {
                                content.push(json!({"type": "text", "text": s}));
                                stats.text_blocks += 1;
                            }
                        }
                        Some("thinking") => {
                            let t = b.get("thinking").and_then(Value::as_str).unwrap_or("");
                            // The signature is never copied; the words are kept as marked text.
                            match crate::prior_reasoning::wrap(t, "claude", &model_of(&msg)) {
                                Some(w) => {
                                    content.push(json!({"type": "text", "text": w}));
                                    stats.thinking_kept += 1;
                                }
                                None => stats.skipped_thinking_blocks += 1,
                            }
                        }
                        Some("redacted_thinking") => stats.skipped_thinking_blocks += 1,
                        Some("image") => {
                            let src = b.get("source").and_then(Value::as_object);
                            let kind = src.and_then(|x| x.get("type")).and_then(Value::as_str).unwrap_or("");
                            let data = src.and_then(|x| x.get("data")).and_then(Value::as_str).unwrap_or("");
                            let media = src.and_then(|x| x.get("media_type")).and_then(Value::as_str);
                            if kind == "base64" && !data.is_empty() {
                                content.push(json!({"type": "image", "data": data, "mimeType": media.unwrap_or("image/png")}));
                                stats.images += 1;
                            } else {
                                stats.skipped_image_blocks += 1;
                                let url_why = "an image by URL, which is not fetched; kept in the source session";
                                let note = match kind {
                                    "url" => attach::note("image", media, None, url_why),
                                    "file" => attach::note("image", media, None, "an image by Files API id; kept in the source session"),
                                    _ => attach::image_note_parts(media, data, "an image without inline bytes; kept in the source session"),
                                };
                                content.push(json!({"type": "text", "text": note}));
                            }
                        }
                        Some("tool_use") if role == "assistant" => {
                            let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("unknown_tool").to_string();
                            let mut args = b.get("input").cloned().unwrap_or_else(|| json!({}));
                            if !args.is_object() {
                                args = json!({"input": args});
                            }
                            if id.is_empty() {
                                stats.skipped_tool_blocks += 1;
                                continue;
                            }
                            calls.insert(id.clone(), name.clone());
                            message_of_call.insert(id.clone(), message_id.clone());
                            content.push(json!({"type": "toolCall", "id": id, "name": name, "arguments": args}));
                            stats.tool_calls += 1;
                        }
                        Some("tool_result") => {
                            let cid = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("").to_string();
                            let Some(name) = calls.get(&cid).cloned() else {
                                stats.orphan_tool_results += 1;
                                continue;
                            };
                            if !answered.insert(cid.clone()) {
                                stats.duplicate_tool_results += 1;
                                continue;
                            }
                            let mut text_blocks: Vec<Value> = Vec::new();
                            match b.get("content") {
                                Some(Value::String(t)) => text_blocks.push(json!({"type": "text", "text": t})),
                                Some(Value::Array(items)) => {
                                    for it in items {
                                        match it.get("type").and_then(Value::as_str) {
                                            Some("text") => {
                                                let t = it.get("text").and_then(Value::as_str).unwrap_or("");
                                                text_blocks.push(json!({"type": "text", "text": t}));
                                            }
                                            Some("image") => {
                                                stats.skipped_image_blocks += 1;
                                                let src = it.get("source").and_then(Value::as_object);
                                                let media = src.and_then(|x| x.get("media_type")).and_then(Value::as_str);
                                                let data = src.and_then(|x| x.get("data")).and_then(Value::as_str).unwrap_or("");
                                                let why = "an image in a tool result, which this copy does not carry; kept in the source session";
                                                text_blocks.push(json!({"type": "text", "text": attach::image_note_parts(media, data, why)}));
                                            }
                                            _ => stats.skipped_tool_blocks += 1,
                                        }
                                    }
                                }
                                _ => {}
                            }
                            let is_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                            let rid = format!("{}-r{}", r.get("uuid").and_then(Value::as_str).unwrap_or(""), result_msgs.len());
                            let mut m = Map::new();
                            m.insert("role".into(), "toolResult".into());
                            m.insert("toolCallId".into(), cid.into());
                            m.insert("toolName".into(), name.into());
                            m.insert("content".into(), Value::Array(text_blocks));
                            m.insert("isError".into(), is_error.into());
                            result_msgs.push((rid, m));
                            stats.tool_results += 1;
                        }
                        Some(_) => stats.skipped_tool_blocks += 1,
                        None => {}
                    }
                }
            }
            _ => {}
        }
        if content.is_empty() && result_msgs.is_empty() {
            stats.skipped_records += 1;
            continue;
        }
        let id = r.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
        let parent = r.get("parentUuid").and_then(Value::as_str).map(str::to_string);
        let ts = r.get("timestamp").and_then(Value::as_str).unwrap_or("").to_string();
        if first_ts.is_empty() && !ts.is_empty() {
            first_ts = ts.clone();
        }
        // Claude sends a user's tool results before its own text in the same record, so the results
        // come first here too. The text is then a turn of its own, after the call it answers, and a
        // cut may start at it.
        let mut chain_parent = parent.clone();
        let mut last_id: Option<String> = None;
        let answers = result_msgs.first().and_then(|(rid, m)| {
            let call = m.get("toolCallId").and_then(Value::as_str)?;
            Some((rid.clone(), message_of_call.get(call)?.clone()))
        });
        // Each result is its own message, chained one after another. The first result
        // links to the source's parent (the record holding the call); later ones link to
        // the result before them. Results are resolved against the source parent below.
        for (rid, rm) in result_msgs.drain(..) {
            if let Some(prev) = last_id.clone() {
                direct.insert(rid.clone(), prev);
            }
            let p = last_id.clone().or_else(|| chain_parent.clone());
            kept_parent.push((rid.clone(), p.clone()));
            let mut m = Map::new();
            m.insert("type".into(), "message".into());
            m.insert("id".into(), rid.clone().into());
            m.insert("parentId".into(), p.map(Value::from).unwrap_or(Value::Null));
            m.insert("timestamp".into(), ts.clone().into());
            m.insert("message".into(), Value::Object(rm));
            out.push(m);
            stats.messages += 1;
            last_id = Some(rid);
            chain_parent = None;
        }
        if !content.is_empty() {
            kept_parent.push((id.clone(), parent.clone()));
            if let Some(prev) = last_id.clone() {
                direct.insert(id.clone(), prev);
            }
            let mut m = Map::new();
            m.insert("type".into(), "message".into());
            m.insert("id".into(), id.clone().into());
            m.insert("parentId".into(), parent.clone().map(Value::from).unwrap_or(Value::Null));
            m.insert("timestamp".into(), ts.clone().into());
            let mut message = json!({"role": role, "content": content});
            if role == "assistant" {
                message["model"] = model_of(&msg).into();
            }
            m.insert("message".into(), message);
            out.push(m);
            stats.messages += 1;
            last_id = Some(id.clone());
            if role == "assistant" {
                last_record.insert(message_id, id.clone());
            }
        }
        if let (Some((first, answers)), Some(last)) = (answers, last_id.clone()) {
            result_groups.push(Results { answers, first, last });
        }
        // Later records whose parent is this source uuid must link to its last message.
        if let Some(l) = &last_id {
            if *l != id {
                alias.insert(id.clone(), l.clone());
            }
        }
    }

    if stats.messages == 0 {
        return Err("transcript has no user or assistant text to convert".into());
    }
    // Map each kept message's parent to its nearest KEPT ancestor, walking up
    // through skipped records. This keeps the chain unbroken.
    let kept: std::collections::HashSet<String> = out.iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string)).collect();
    let resolve = |start: Option<String>| -> Option<String> {
        let mut cur = start;
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = cur.take() {
            if let Some(a) = alias.get(&id) {
                return Some(a.clone());
            }
            if kept.contains(&id) {
                return Some(id);
            }
            if !seen.insert(id.clone()) {
                return None; // cycle in the source; stop rather than loop
            }
            cur = parent_of.get(&id).cloned().flatten();
        }
        None
    };
    let resolved: std::collections::HashMap<String, Option<String>> = kept_parent.into_iter()
        .map(|(id, parent)| (id, resolve(parent)))
        .collect();
    for m in out.iter_mut() {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let p = match direct.get(&id) {
            Some(d) => Some(d.clone()),
            None => resolved.get(&id).cloned().flatten(),
        };
        m.insert("parentId".into(), p.map(Value::from).unwrap_or(Value::Null));
    }
    chain_parallel_results(&mut out, &last_record, &result_groups);
    let mut out = parents_first(out);
    if session_id.is_empty() {
        return Err("transcript has no sessionId".into());
    }
    // The conversation's name: Claude's `custom-title` (a /rename or `-n`) wins over its `ai-title`.
    // Pi shows the last `session_info` name. It hangs off the active leaf, so the leaf stays the
    // record the engine resumes from, and its id is one no record holds (as `to-pi` writes it).
    if let Some(name) = custom_title.or(ai_title) {
        let leaf = crate::journal::active_leaf(&out).map(str::to_string);
        let id = {
            let taken: std::collections::HashSet<&str> = out.iter().filter_map(|r| r.get("id").and_then(Value::as_str)).collect();
            let seed = out.len() as u32 ^ 0x5c1a_0e11;
            (0u32..).map(|n| format!("{:08x}", seed.wrapping_add(n))).find(|c| !taken.contains(c.as_str())).unwrap_or_default()
        };
        let ts = if first_ts.is_empty() { "1970-01-01T00:00:00.000Z".to_string() } else { first_ts.clone() };
        let mut info = Map::new();
        info.insert("type".into(), "session_info".into());
        info.insert("id".into(), id.into());
        info.insert("parentId".into(), leaf.map(Value::from).unwrap_or(Value::Null));
        info.insert("timestamp".into(), ts.into());
        info.insert("name".into(), name.into());
        out.push(info);
    }

    let mut header = Map::new();
    header.insert("type".into(), "session".into());
    header.insert("version".into(), 3.into());
    header.insert("id".into(), session_id.into());
    header.insert("timestamp".into(), if first_ts.is_empty() { "1970-01-01T00:00:00.000Z".into() } else { first_ts.into() });
    header.insert("cwd".into(), cwd.into());
    let mut lines = vec![serde_json::to_string(&header).map_err(|e| e.to_string())?];
    for m in &out {
        lines.push(serde_json::to_string(m).map_err(|e| e.to_string())?);
    }
    Ok((lines, stats))
}

/// The model that wrote a Claude assistant message, from its message.model field.
fn model_of(msg: &Map<String, Value>) -> String {
    msg.get("model").and_then(Value::as_str).unwrap_or("unknown").to_string()
}

/// The text of a Claude message content: a string as it is, or the text blocks of an array joined.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The words of a text that belong to the turn: all of what the assistant wrote, and of a user record what Claude did
/// not wrap itself. None when nothing is left.
fn turn_text<'a>(role: &str, s: &'a str) -> Option<&'a str> {
    if role == "user" { without_claude_wrappers(s) } else { Some(s).filter(|s| !s.trim().is_empty()) }
}

/// The tags Claude Code wraps its own records in (slash commands and their output, `!` commands, reminders, notices of
/// background work, what the editor sent). Read from its program; a tag that is not here is text someone wrote.
/// The same list lives in `sesync/src/prompts.rs`: change both together.
const CLAUDE_TAGS: [&str; 20] = [
    "command-name", "command-message", "command-args", "command-contents", "local-command-stdout", "local-command-stderr",
    "local-command-caveat", "bash-input", "bash-stdout", "bash-stderr", "system-reminder", "task-notification",
    "user-memory-input", "user-prompt-submit-hook", "teammate-message", "agent-message", "new-diagnostics",
    "ide_opened_file", "ide_selection", "ide_diagnostics",
];

/// The part of a Claude user text that someone typed: the text without the wrappers it opens with. None when nothing
/// else is there. A text that opens with any other `<` (pasted XML or HTML, omp's `<attachment>`) is all typed.
fn without_claude_wrappers(text: &str) -> Option<&str> {
    let mut rest = text;
    loop {
        let open = rest.trim_start();
        let tag = CLAUDE_TAGS.iter().find(|tag| {
            open.strip_prefix('<').and_then(|t| t.strip_prefix(**tag)).is_some_and(|t| t.starts_with(['>', ' ']))
        });
        let Some(tag) = tag else { break };
        // A wrapper that is never closed (cut short) is one to its end.
        let (_, after) = open.split_once(&format!("</{tag}>"))?;
        rest = after;
    }
    (!rest.trim().is_empty()).then_some(rest)
}

/// A record's tool results, as the messages written for it: the first and the last id, and the assistant message whose
/// calls they answer (Claude's `message.id`).
struct Results {
    answers: String,
    first: String,
    last: String,
}

/// Put every result of an assistant message on the chain behind its last call.
///
/// Claude writes parallel calls as one record each, with one `message.id`, and links each result to the record of its
/// own call. The next turn follows only the last result, so the results before it are on no path from the leaf, and
/// their calls read as unanswered. Claude repairs this when it loads a transcript; this is the same repair. Results
/// that are already on the chain stay where they are.
fn chain_parallel_results(out: &mut [Map<String, Value>], last_call: &std::collections::HashMap<String, String>, results: &[Results]) {
    use std::collections::{HashMap, HashSet};
    let mut parent: HashMap<String, String> = out.iter()
        .filter_map(|r| Some((r.get("id")?.as_str()?.to_string(), r.get("parentId")?.as_str()?.to_string())))
        .collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for (id, p) in &parent {
        children.entry(p.clone()).or_default().push(id.clone());
    }
    // Ancestry of the chain as read, numbered once: a repair only puts records above a whole later group, so it
    // does not change how that group's own records stand to each other. One walk per group instead of two walks to
    // the start of the conversation, which made a long transcript quadratic.
    let ids: HashSet<&str> = out.iter().filter_map(|r| r.get("id").and_then(Value::as_str)).collect();
    let mut span: HashMap<String, (usize, usize)> = HashMap::new();
    let mut clock = 0;
    for r in out.iter() {
        let Some(root) = r.get("id").and_then(Value::as_str) else { continue };
        if parent.get(root).is_some_and(|p| ids.contains(p.as_str())) {
            continue;
        }
        let mut stack = vec![(root.to_string(), false)];
        while let Some((id, done)) = stack.pop() {
            clock += 1;
            if done {
                if let Some(s) = span.get_mut(&id) {
                    s.1 = clock;
                }
                continue;
            }
            if span.contains_key(&id) {
                continue;
            }
            span.insert(id.clone(), (clock, clock));
            stack.push((id.clone(), true));
            stack.extend(children.get(&id).into_iter().flatten().map(|c| (c.clone(), false)));
        }
    }
    let is_on_path = |ancestor: &str, of: &str| match (span.get(ancestor), span.get(of)) {
        (Some(a), Some(d)) => a.0 <= d.0 && d.1 <= a.1,
        _ => ancestor == of,
    };
    let mut groups: Vec<&str> = Vec::new();
    let mut by_group: HashMap<&str, Vec<&Results>> = HashMap::new();
    for r in results {
        let group = by_group.entry(&r.answers).or_default();
        if group.is_empty() {
            groups.push(&r.answers);
        }
        group.push(r);
    }
    let mut changed = false;
    for group in groups {
        let Some(call) = last_call.get(group) else { continue };
        let mine: Vec<&Results> = by_group[group].iter().filter(|r| !is_on_path(&r.last, call)).copied().collect();
        let Some(end) = mine.last() else { continue };
        if mine.iter().all(|r| is_on_path(&r.last, &end.last)) && is_on_path(call, &end.last) {
            continue;
        }
        let firsts: HashSet<&str> = mine.iter().map(|r| r.first.as_str()).collect();
        let mut moved: Vec<String> = Vec::new();
        for r in &mine {
            let Some(under) = children.get_mut(&r.last) else { continue };
            if r.last == end.last {
                continue;
            }
            let (keep, go): (Vec<String>, Vec<String>) = under.drain(..).partition(|c| firsts.contains(c.as_str()));
            *under = keep;
            moved.extend(go);
        }
        for id in moved {
            parent.insert(id.clone(), end.last.clone());
            children.entry(end.last.clone()).or_default().push(id);
        }
        let mut at = call.clone();
        for r in mine {
            if let Some(old) = parent.insert(r.first.clone(), at.clone()) {
                if let Some(under) = children.get_mut(&old) {
                    if let Some(i) = under.iter().position(|c| *c == r.first) {
                        under.swap_remove(i);
                    }
                }
            }
            children.entry(at).or_default().push(r.first.clone());
            at = r.last.clone();
        }
        changed = true;
    }
    if !changed {
        return;
    }
    for r in out.iter_mut() {
        if let Some(p) = r.get("id").and_then(Value::as_str).and_then(|id| parent.get(id)).cloned() {
            r.insert("parentId".into(), p.into());
        }
    }
}

/// Order records so that each follows its parent, otherwise as they were.
fn parents_first(records: Vec<Map<String, Value>>) -> Vec<Map<String, Value>> {
    use std::collections::{HashMap, HashSet};
    let id = |r: &Map<String, Value>, key: &str| r.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let known: HashSet<String> = records.iter().map(|r| id(r, "id")).collect();
    let mut placed: HashSet<String> = HashSet::new();
    let mut waiting: HashMap<String, Vec<Map<String, Value>>> = HashMap::new();
    let mut out = Vec::with_capacity(records.len());
    for r in records {
        let mut ready = vec![r];
        while let Some(r) = ready.pop() {
            let parent = id(&r, "parentId");
            if !parent.is_empty() && known.contains(&parent) && !placed.contains(&parent) {
                waiting.entry(parent).or_default().push(r);
                continue;
            }
            let own = id(&r, "id");
            out.push(r);
            ready.extend(waiting.remove(&own).unwrap_or_default().into_iter().rev());
            placed.insert(own);
        }
    }
    // Only a cycle in the source leaves any: kept, in some order, rather than lost.
    out.extend(waiting.into_values().flatten());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = concat!(
        r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"sess-1","cwd":"/tmp/c","timestamp":"2026-10-01T10:00:00.000Z","message":{"role":"user","content":"hello claude"}}"#, "\n",
        r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"sess-1","cwd":"/tmp/c","timestamp":"2026-10-01T10:00:01.000Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":"hi there"}]}}"#, "\n",
        r#"{"type":"attachment","uuid":"x1","sessionId":"sess-1"}"#, "\n",
        r#"{"type":"user","uuid":"u2","parentUuid":"a1","sessionId":"sess-1","timestamp":"2026-10-01T10:00:02.000Z","message":{"role":"user","content":[{"type":"text","text":"second"}]}}"#, "\n",
    );

    #[test]
    fn keeps_turns_in_order_and_links_them() {
        let (lines, stats) = to_journal_lines(T).unwrap();
        assert_eq!(lines.len(), 4, "header + 3 messages");
        let a: Value = serde_json::from_str(&lines[2]).unwrap();
        assert_eq!(a["parentId"], "u1");
        // The thinking marker comes first, then the answer.
        assert!(a["message"]["content"][0]["text"].as_str().unwrap().starts_with("<prior_reasoning"));
        assert_eq!(a["message"]["content"][1]["text"], "hi there");
        assert_eq!(stats.messages, 3);
    }

    // A turn with a tool call and its result, as Claude Code writes them: the call is a
    // tool_use block in an assistant record; the result is a tool_result block in the
    // next user record, linked by tool_use_id.
    const TOOLS: &str = concat!(
        r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","cwd":"/tmp/c","timestamp":"2026-10-01T10:00:00.000Z","message":{"role":"user","content":"list files"}}"#, "\n",
        r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","timestamp":"2026-10-01T10:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Listing."},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}"#, "\n",
        r#"{"type":"user","uuid":"r1","parentUuid":"a1","sessionId":"s","timestamp":"2026-10-01T10:00:02.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"a.txt\nb.txt","is_error":false}]}}"#, "\n",
        r#"{"type":"assistant","uuid":"a2","parentUuid":"r1","sessionId":"s","timestamp":"2026-10-01T10:00:03.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Two files."}]}}"#, "\n",
    );

    fn records(lines: &[String]) -> Vec<Value> {
        lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn tool_use_becomes_a_tool_call_block() {
        let (lines, stats) = to_journal_lines(TOOLS).unwrap();
        let r = records(&lines);
        let a1 = r.iter().find(|m| m["id"] == "a1").expect("assistant turn kept");
        let call = &a1["message"]["content"][1];
        assert_eq!(call["type"], "toolCall");
        assert_eq!(call["id"], "toolu_1");
        assert_eq!(call["name"], "Bash");
        assert_eq!(call["arguments"]["command"], "ls");
        assert_eq!(stats.tool_calls, 1);
    }

    #[test]
    fn tool_result_becomes_a_tool_result_message_linked_to_its_call() {
        let (lines, stats) = to_journal_lines(TOOLS).unwrap();
        let r = records(&lines);
        let res = r.iter().find(|m| m["message"]["role"] == "toolResult").expect("result kept");
        assert_eq!(res["message"]["toolCallId"], "toolu_1");
        assert_eq!(res["message"]["toolName"], "Bash");
        assert_eq!(res["message"]["isError"], false);
        assert_eq!(res["message"]["content"][0]["text"], "a.txt\nb.txt");
        assert_eq!(res["parentId"], "a1", "the result follows the call that made it");
        assert_eq!(stats.tool_results, 1);
        assert_eq!(stats.skipped_tool_blocks, 0);
    }

    #[test]
    fn the_turn_after_a_tool_result_links_to_the_result() {
        let (lines, _) = to_journal_lines(TOOLS).unwrap();
        let r = records(&lines);
        let res_id = r.iter().find(|m| m["message"]["role"] == "toolResult").unwrap()["id"].clone();
        let a2 = r.iter().find(|m| m["id"] == "a2").unwrap();
        assert_eq!(a2["parentId"], res_id, "the chain must run through the tool result");
    }

    #[test]
    fn an_error_result_keeps_is_error_and_list_content_keeps_its_text() {
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"go"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t9","name":"Read","input":{"path":"x"}}]}}"#, "\n",
            r#"{"type":"user","uuid":"r1","parentUuid":"a1","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t9","is_error":true,"content":[{"type":"text","text":"no such file"}]}]}}"#, "\n",
        );
        let (lines, _) = to_journal_lines(raw).unwrap();
        let r = records(&lines);
        let res = r.iter().find(|m| m["message"]["role"] == "toolResult").unwrap();
        assert_eq!(res["message"]["isError"], true);
        assert_eq!(res["message"]["content"][0]["text"], "no such file");
    }

    #[test]
    fn a_result_with_no_matching_call_is_dropped_and_counted() {
        // Claude rejects a tool_result whose call is missing, so it must not be carried.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"go"}}"#, "\n",
            r#"{"type":"user","uuid":"r1","parentUuid":"u1","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"ghost","content":"x"}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        assert!(records(&lines).iter().all(|m| m["message"]["role"] != "toolResult"));
        assert_eq!(stats.orphan_tool_results, 1);
    }

    #[test]
    fn a_duplicate_result_for_the_same_call_is_dropped_and_counted() {
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"go"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{}}]}}"#, "\n",
            r#"{"type":"user","uuid":"r1","parentUuid":"a1","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"first"}]}}"#, "\n",
            r#"{"type":"user","uuid":"r2","parentUuid":"r1","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"again"}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        let n = records(&lines).iter().filter(|m| m["message"]["role"] == "toolResult").count();
        assert_eq!(n, 1, "only the first result for a call is kept");
        assert_eq!(stats.duplicate_tool_results, 1);
    }

    #[test]
    fn a_session_of_only_tool_turns_still_converts() {
        let raw = concat!(
            r#"{"type":"assistant","uuid":"a1","parentUuid":null,"sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{}}]}}"#, "\n",
            r#"{"type":"user","uuid":"r1","parentUuid":"a1","sessionId":"s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#, "\n",
        );
        assert!(to_journal_lines(raw).is_ok(), "tool calls are conversation content");
    }

    #[test]
    fn thinking_is_kept_as_a_marker_and_its_signature_is_never_copied() {
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"why"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","model":"claude-opus-4","content":[{"type":"thinking","thinking":"weigh the options","signature":"SIG-SECRET"},{"type":"text","text":"Because."}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        let all = lines.join("\n");
        assert!(all.contains("weigh the options"), "thinking words must be kept");
        // The journal is JSON, so the marker's quotes are escaped; check the decoded text.
        let r = records(&lines);
        let first = r[2]["message"]["content"][0]["text"].as_str().unwrap();
        assert!(first.starts_with("<prior_reasoning harness=\"claude\" model=\"claude-opus-4\">"), "{first}");
        assert!(!all.contains("SIG-SECRET"), "signature must never be copied");
        assert_eq!(stats.thinking_kept, 1);
    }

    #[test]
    fn a_base64_image_in_a_user_turn_is_kept_as_an_image_block() {
        // Claude stores a pasted image as a base64 source; it must reach the journal.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":[{"type":"text","text":"what is this"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"text","text":"A logo."}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        let r: Vec<Value> = lines.iter().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(r[0]["message"]["content"][1], json!({"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}));
        assert_eq!(stats.images, 1);
    }

    #[test]
    fn an_image_url_source_is_counted_not_invented() {
        // A URL reference cannot be carried without fetching it; it is counted and skipped.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":[{"type":"text","text":"see"},{"type":"image","source":{"type":"url","url":"https://example.com/x.png"}}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        assert!(!lines.join("\n").contains("example.com"));
        assert_eq!(stats.images, 0);
        assert_eq!(stats.skipped_image_blocks, 1);
    }

    #[test]
    fn redacted_thinking_has_no_text_and_stays_dropped() {
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"why"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"redacted_thinking","data":"ENC"},{"type":"text","text":"ok"}]}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        assert!(!lines.join("\n").contains("ENC"));
        assert_eq!(stats.skipped_thinking_blocks, 1);
    }

    #[test]
    fn header_carries_session_and_cwd() {
        let (lines, _) = to_journal_lines(T).unwrap();
        let h: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(h["id"], "sess-1");
        assert_eq!(h["cwd"], "/tmp/c");
    }

    #[test]
    fn meta_and_tag_wrappers_are_not_turns() {
        let raw = concat!(
            r#"{"type":"user","uuid":"m","sessionId":"s","isMeta":true,"message":{"role":"user","content":"meta"}}"#, "\n",
            r#"{"type":"user","uuid":"w","sessionId":"s","message":{"role":"user","content":"<command-name>/x</command-name>"}}"#, "\n",
            r#"{"type":"user","uuid":"r","sessionId":"s","message":{"role":"user","content":"real"}}"#, "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(stats.messages, 1);
    }

    #[test]
    fn a_user_paste_and_an_html_answer_survive_and_only_claudes_own_wrappers_go() {
        let user = |uuid: &str, text: &str| json!({"type": "user", "uuid": uuid, "sessionId": "s",
            "message": {"role": "user", "content": text}}).to_string();
        let answer = json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "sessionId": "s",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "<div>the fixed page</div>"}]}}).to_string();
        let raw = [
            user("u1", "<attachment path=\"a.txt\">\nx\n</attachment>\nfix this"),
            answer,
            user("w1", "<command-name>/x</command-name>\n<command-message>x</command-message>"),
            user("w2", "<local-command-stdout>"),
            user("u2", "<system-reminder>be brief</system-reminder>\nwhat is <b>this</b>?"),
            user("u3", "<commander> is a type I made up"),
        ].join("\n");
        let (lines, _) = to_journal_lines(&raw).unwrap();
        let texts: Vec<String> = records(&lines)[1..].iter()
            .map(|m| m["message"]["content"][0]["text"].as_str().unwrap().trim().to_string()).collect();
        assert_eq!(texts, [
            "<attachment path=\"a.txt\">\nx\n</attachment>\nfix this",
            "<div>the fixed page</div>",
            "what is <b>this</b>?",
            "<commander> is a type I made up",
        ]);
    }

    /// The messages on the way from the leaf, as `role:id` or `result:<call>`.
    fn active(raw: &str) -> Vec<String> {
        let (lines, _) = to_journal_lines(raw).unwrap();
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("hs-parallel-{}-{n}.jsonl", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let j = crate::journal::Journal::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        j.messages().iter().map(|m| match m.message.get("toolCallId").and_then(Value::as_str) {
            Some(call) => format!("result:{call}"),
            None => m.id.to_string(),
        }).collect()
    }

    fn call(uuid: &str, parent: &str, tool: &str) -> String {
        json!({"type": "assistant", "uuid": uuid, "parentUuid": parent, "sessionId": "s", "message": {"role": "assistant",
            "id": "msg_1", "content": [{"type": "tool_use", "id": tool, "name": "Bash", "input": {}}]}}).to_string()
    }

    fn result(uuid: &str, parent: &str, tool: &str) -> String {
        json!({"type": "user", "uuid": uuid, "parentUuid": parent, "sessionId": "s", "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": tool, "content": format!("out {tool}")}]}}).to_string()
    }

    #[test]
    fn parallel_calls_keep_every_result_on_the_active_branch() {
        let u1 = json!({"type": "user", "uuid": "u1", "parentUuid": null, "sessionId": "s", "message": {"role": "user", "content": "go"}}).to_string();
        let next = |parent: &str| json!({"type": "assistant", "uuid": "a9", "parentUuid": parent, "sessionId": "s",
            "message": {"role": "assistant", "id": "msg_2", "content": [{"type": "text", "text": "done"}]}}).to_string();
        let all = ["u1", "a1", "a2", "a3", "result:t1", "result:t2", "result:t3", "a9"];
        // Each result hangs off the record of its own call; the next turn follows the last one.
        let written = [u1.clone(), call("a1", "u1", "t1"), call("a2", "a1", "t2"), call("a3", "a2", "t3"),
            result("r1", "a1", "t1"), result("r2", "a2", "t2"), result("r3", "a3", "t3"), next("r3")];
        assert_eq!(active(&written.join("\n")), all);
        // A result that arrived while the later calls were still being written.
        let early = [u1.clone(), call("a1", "u1", "t1"), result("r1", "a1", "t1"), call("a2", "a1", "t2"), call("a3", "a2", "t3"),
            result("r2", "a2", "t2"), result("r3", "a3", "t3"), next("r3")];
        assert_eq!(active(&early.join("\n")), all);
        // Already one chain, calls and results in turn: left as it is.
        let chained = [u1, call("a1", "u1", "t1"), result("r1", "a1", "t1"), call("a2", "r1", "t2"), result("r2", "a2", "t2"), next("r2")];
        assert_eq!(active(&chained.join("\n")), ["u1", "a1", "result:t1", "a2", "result:t2", "a9"]);
    }

    #[test]
    fn skipped_tool_turn_does_not_break_the_chain() {
        // u1 -> a_tool (tool_use only, skipped) -> u2 must still link u2 to u1.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"first"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a_tool","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"Bash"}]}}"#, "\n",
            r#"{"type":"user","uuid":"u2","parentUuid":"a_tool","sessionId":"s","message":{"role":"user","content":"second"}}"#, "\n",
        );
        let (lines, _) = to_journal_lines(raw).unwrap();
        let u2: Value = serde_json::from_str(&lines[2]).unwrap();
        assert_eq!(u2["parentId"], "u1", "chain must skip the tool-only turn and link to u1");
    }

    #[test]
    fn active_path_is_reachable_through_the_reader() {
        // The converted journal must be walkable by the crate's own reader.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","message":{"role":"user","content":"one"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","message":{"role":"assistant","content":[{"type":"text","text":"two"}]}}"#, "\n",
            r#"{"type":"assistant","uuid":"a_tool","parentUuid":"a1","sessionId":"s","message":{"role":"assistant","content":[{"type":"tool_use","id":"t"}]}}"#, "\n",
            r#"{"type":"user","uuid":"u2","parentUuid":"a_tool","sessionId":"s","message":{"role":"user","content":"three"}}"#, "\n",
        );
        let (lines, _) = to_journal_lines(raw).unwrap();
        let path = std::env::temp_dir().join(format!("hs-fromclaude-{}.jsonl", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let j = crate::journal::Journal::read(&path).unwrap();
        let active = j.messages();
        let _ = std::fs::remove_file(&path);
        // The tool turn is now kept as a toolCall message, so all four turns are on the path,
        // in source order. (Before tool calls were carried, the tool turn was dropped.)
        let ids: Vec<&str> = active.iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["u1", "a1", "a_tool", "u2"], "every kept turn on the active path, in order");
    }

    #[test]
    fn unparseable_lines_are_skipped_and_counted() {
        // Real transcripts carry these: a line truncated by a killed process, or a shape we
        // do not know. The session must still convert; the bad lines are counted.
        let raw = concat!(
            r#"{"type":"user","uuid":"u1","sessionId":"s","timestamp":"2026-10-01T10:00:00.000Z","message":{"role":"user","content":"hello"}}"#, "\n",
            "{\"type\":\"assis", "\n",
            "[1,2,3]", "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"s","timestamp":"2026-10-01T10:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}"#, "\n",
            "{\"type\":\"user\",\"uuid\":\"u2\"", "\n",
        );
        let (lines, stats) = to_journal_lines(raw).unwrap();
        assert_eq!(lines.len(), 3, "header + two turns");
        assert_eq!(stats.messages, 2);
        assert_eq!(stats.skipped_bad_lines, 3, "truncated line, non-object, truncated tail");
        assert_eq!(stats.skipped_records, 0);
    }

    #[test]
    fn a_custom_title_names_the_session_over_an_ai_title_and_hangs_off_the_leaf() {
        let name_of = |raw: &str| {
            let (lines, _) = to_journal_lines(raw).unwrap();
            let last: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
            let name = last["name"].as_str().map(str::to_string);
            (last, name)
        };
        let ai = r#"{"type":"ai-title","aiTitle":"Auto name","sessionId":"s"}"#;
        let custom = r#"{"type":"custom-title","customTitle":"Mine","sessionId":"s"}"#;
        let blank = r#"{"type":"custom-title","customTitle":"  ","sessionId":"s"}"#;

        let (info, name) = name_of(&format!("{ai}\n{custom}\n{TOOLS}"));
        assert_eq!(name.as_deref(), Some("Mine"), "a rename wins whichever record comes first");
        assert_eq!(info["type"], "session_info");
        assert_eq!(info["parentId"], "a2", "the name hangs off the active leaf, the last message");
        assert_eq!(name_of(&format!("{TOOLS}\n{ai}\n{blank}")).1.as_deref(), Some("Auto name"), "a blank rename is no name");
        assert!(name_of(TOOLS).1.is_none(), "no title, no name record");
    }

    #[test]
    fn a_transcript_with_no_turns_is_still_an_error() {
        let raw = r#"{"type":"attachment","uuid":"x","sessionId":"s"}"#;
        assert!(to_journal_lines(raw).is_err());
    }

    #[test]
    fn ten_thousand_tool_calls_convert_in_time() {
        // Sequential calls (nothing to repair) and parallel ones (two results to chain), both at the size of the
        // largest transcripts: walking to the start for each took minutes.
        let line = |uuid: String, parent: String, kind: &str, message: String| {
            format!(
                r#"{{"type":"{kind}","sessionId":"s","cwd":"/w","uuid":"{uuid}","parentUuid":{parent},"timestamp":"2026-01-01T00:00:00.000Z","message":{message}}}"#
            )
        };
        let call = |id: String, message: String| {
            format!(r#"{{"role":"assistant","id":"{message}","content":[{{"type":"tool_use","id":"{id}","name":"x","input":{{}}}}]}}"#)
        };
        let result = |id: String| format!(r#"{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{id}","content":"ok"}}]}}"#);
        let quoted = |s: &str| format!("\"{s}\"");
        let mut raw = vec![line("u".into(), "null".into(), "user", r#"{"role":"user","content":"go"}"#.into())];
        let mut at = "u".to_string();
        for i in 0..5_000 {
            raw.push(line(format!("c{i}"), quoted(&at), "assistant", call(format!("t{i}"), format!("m{i}"))));
            raw.push(line(format!("r{i}"), quoted(&format!("c{i}")), "user", result(format!("t{i}"))));
            at = format!("r{i}");
        }
        for i in 0..2_500 {
            let m = format!("p{i}");
            raw.push(line(format!("a{i}"), quoted(&at), "assistant", call(format!("x{i}"), m.clone())));
            raw.push(line(format!("b{i}"), quoted(&format!("a{i}")), "assistant", call(format!("y{i}"), m)));
            raw.push(line(format!("ra{i}"), quoted(&format!("a{i}")), "user", result(format!("x{i}"))));
            raw.push(line(format!("rb{i}"), quoted(&format!("b{i}")), "user", result(format!("y{i}"))));
            at = format!("rb{i}");
        }
        let started = std::time::Instant::now();
        let (lines, stats) = to_journal_lines(&raw.join("\n")).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
        assert_eq!(stats.tool_calls, 10_000);
        assert!(lines.len() > 20_000, "{}", lines.len());
    }
}
