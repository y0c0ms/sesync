//! The conversation in the TUI: the details pane's preview and the whole-screen view (`t`) show
//! all of a session, the newest at the bottom, read a part at a time. Each harness's records
//! become messages (tool calls on one line, thinking and tool output left out), the view scrolls,
//! jumps between the user's questions and searches, and a session that grows does not move a view
//! that is scrolled back. Sandboxes only.

use ratatui::{backend::TestBackend, Terminal};
use sesync::app::{App, Ev, Mode};
use sesync::chat::journal::{Dialect, JournalChat};
use sesync::chat::worker::{Reply, Request, Worker};
use sesync::chat::{ChatSource, Kind, Msg, Part};
use sesync::harness::{self, Location, Tools};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const SID: &str = "aaaaaaaa-1111-2222-3333-444444444444";

fn sandbox(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("sesync-preview-test-{}-{n}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn sesync_conv() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sesync-conv/target/release/sesync-conv")
}

/// The reader harness `id` gives for `key`, as the worker makes it.
fn source(id: &str, root: &Path, key: &str, scratch: &Path) -> Box<dyn ChatSource> {
    let conv = sesync_conv();
    let tools = Tools { home: root, sesync_conv: &conv };
    let loc = Location { root: root.to_path_buf(), cli: None };
    harness::get(id).unwrap().chat(&loc, &tools, key, scratch).unwrap()
}

/// A message as one string per part, to compare.
fn said(msgs: &[Msg]) -> Vec<(Kind, String)> {
    msgs.iter()
        .map(|m| {
            let parts: Vec<String> = m
                .parts
                .iter()
                .map(|p| match p {
                    Part::Text(t) => t.clone(),
                    Part::Tool { name, arg, failed } => format!("[{name} {arg}{}]", if *failed { " failed" } else { "" }),
                    Part::Note(n) => format!("({n})"),
                })
                .collect();
            (m.kind, parts.join(" "))
        })
        .collect()
}

fn texts(msgs: &[Msg]) -> Vec<String> {
    said(msgs).into_iter().map(|m| m.1).collect()
}

/// Every message of a source, by its index, the way the view and the search read it.
fn all(source: &mut dyn ChatSource) -> Vec<Msg> {
    let entries = source.index(&mut || false).unwrap().unwrap().entries;
    let keys: Vec<u64> = entries.iter().map(|e| e.key).collect();
    source.load(&keys).unwrap()
}

/// A journal record hanging from `parent` ("" for the first).
fn record(id: &str, parent: &str, role: &str, content: serde_json::Value) -> String {
    serde_json::json!({"type": "message", "id": id, "parentId": (!parent.is_empty()).then_some(parent),
                       "timestamp": "2026-10-01T10:00:00.000Z",
                       "message": {"role": role, "content": content}})
    .to_string()
}

/// Records without parent fields, as the oldest journals have them.
fn omp_message(id: &str, role: &str, content: serde_json::Value) -> String {
    serde_json::json!({"type": "message", "id": id, "timestamp": "2026-10-01T10:00:00.000Z",
                       "message": {"role": role, "content": content}})
    .to_string()
}

/// Turns `from..to`: a question and its answer, each naming its number.
fn turns(from: usize, to: usize) -> Vec<String> {
    let mut out = Vec::new();
    for i in from..to {
        let parent = if i == 0 { String::new() } else { format!("a{}", i - 1) };
        out.push(record(&format!("q{i}"), &parent, "user", format!("question number {i}").into()));
        out.push(record(&format!("a{i}"), &format!("q{i}"), "assistant",
            serde_json::json!([{"type": "text", "text": format!("answer number {i}")}])));
    }
    out
}

fn omp_journal(dir: &Path, lines: &[String]) -> PathBuf {
    let path = dir.join("omp").join("sessions").join("-p").join(format!("2026-10-01T10-00-00-000Z_{SID}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let header = format!(r#"{{"type":"session","version":3,"id":"{SID}","cwd":"/p","title":"Long talk"}}"#);
    fs::write(&path, format!("{header}\n{}\n", lines.join("\n"))).unwrap();
    path
}

/// An omp session where the TUI's own locations list it.
fn list_journal(sb: &Path, lines: &[String]) -> PathBuf {
    let dir = sesync::manage::Roots::under(sb, sb.join("no-sesync-conv")).locations.sessions_dir("omp").join("-p");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("2026-10-01T10-00-00-000Z_{SID}.jsonl"));
    let header = format!(r#"{{"type":"session","version":3,"id":"{SID}","cwd":"/p","title":"Long talk"}}"#);
    fs::write(&path, format!("{header}\n{}\n", lines.join("\n"))).unwrap();
    path
}

fn append(path: &Path, lines: &[String]) {
    let mut f = fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(format!("{}\n", lines.join("\n")).as_bytes()).unwrap();
}

#[test]
fn an_omp_journal_shows_every_turn_with_each_tool_on_one_line() {
    let sb = sandbox("omp");
    let path = omp_journal(&sb, &[
        omp_message("m1", "user", "first question".into()),
        omp_message("m2", "assistant", serde_json::json!([
            {"type": "thinking", "thinking": "private reasoning"},
            {"type": "text", "text": "looking"},
            {"type": "toolCall", "id": "call-1", "name": "bash", "arguments": {"command": "cargo test\n--release"}},
        ])),
        serde_json::json!({"type": "message", "id": "m3", "message": {"role": "toolResult", "toolCallId": "call-1",
            "isError": true, "content": [{"type": "text", "text": "tool output"}]}}).to_string(),
        omp_message("m4", "assistant", serde_json::json!([{"type": "text", "text": "the answer"}])),
        omp_message("m5", "user", "second question".into()),
    ]);
    let want = vec![
        (Kind::Question, "first question".to_string()),
        (Kind::Answer, "looking [bash cargo test --release failed]".to_string()),
        (Kind::Answer, "the answer".to_string()),
        (Kind::Question, "second question".to_string()),
    ];
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    let tail = s.tail(200).unwrap();
    assert_eq!(said(&tail), want, "thinking and tool output are not shown, a failed call is marked");
    assert_eq!(said(&all(s.as_mut())), want, "the whole read the same as the end");
    let last_two = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch")).tail(2).unwrap();
    assert_eq!(said(&last_two), want[2..].to_vec(), "the end holds the newest");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn a_turn_beyond_the_first_window_is_still_found_and_a_huge_one_says_what_it_cut() {
    let sb = sandbox("long");
    let mut lines: Vec<String> = (0..400).map(|i| omp_message(&format!("e{i}"), "user", format!("early {i}").into())).collect();
    lines.push(omp_message("q", "user", "before the long answer".into()));
    // 600 KB in one record: the first window from the end holds only part of it.
    lines.push(omp_message("a", "assistant", serde_json::json!([{"type": "text", "text": "x".repeat(600 * 1024)}])));
    lines.push(omp_message("z", "user", "after".into()));
    let path = omp_journal(&sb, &lines);
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    let got = texts(&s.tail(3).unwrap());
    assert_eq!(got.len(), 3);
    assert_eq!(got[0], "before the long answer");
    assert!(got[1].starts_with("xxx") && got[1].ends_with("more characters not shown]"), "{}", &got[1][got[1].len() - 80..]);
    assert_eq!(got[2], "after");
    let everything = all(s.as_mut());
    assert_eq!(everything.len(), 403, "every message is there, not the last twenty");
    assert_eq!(texts(&everything[..1]), ["early 0"]);
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn turns_left_behind_by_going_back_are_not_shown() {
    let sb = sandbox("branch");
    let text = |t: &str| serde_json::json!([{"type": "text", "text": t}]);
    let path = omp_journal(&sb, &[
        record("q1", "", "user", "one".into()),
        record("a1", "q1", "assistant", text("first")),
        record("q2", "a1", "user", "abandoned".into()),
        record("a2", "q2", "assistant", text("abandoned answer")),
        record("q3", "a1", "user", "two".into()),
        record("a3", "q3", "assistant", text("second")),
    ]);
    let want = ["one", "first", "two", "second"];
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    assert_eq!(texts(&s.tail(200).unwrap()), want);
    assert_eq!(texts(&all(s.as_mut())), want);
    // Going back again while the reader holds the index: the appended turn replaces the last one.
    append(&path, &[record("q4", "a1", "user", "three".into())]);
    let again = s.index(&mut || false).unwrap().unwrap();
    assert!(!again.rewritten, "an append is not a rewrite");
    assert_eq!(texts(&all(s.as_mut())), ["one", "first", "three"]);
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn an_append_is_read_incrementally_and_a_rewrite_is_noticed() {
    let sb = sandbox("incremental");
    let path = omp_journal(&sb, &turns(0, 3));
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    let first = s.index(&mut || false).unwrap().unwrap().entries;
    assert_eq!(first.len(), 6);
    // A record still being written is left for later.
    let half = record("q3", "a2", "user", "question number 3".into());
    let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(&half.as_bytes()[..20]).unwrap();
    assert_eq!(s.index(&mut || false).unwrap().unwrap().entries.len(), 6);
    f.write_all(format!("{}\n", &half[20..]).as_bytes()).unwrap();
    let grown = s.index(&mut || false).unwrap().unwrap();
    assert!(!grown.rewritten);
    assert_eq!(grown.entries.len(), 7);
    assert_eq!(grown.entries[..6], first[..], "what was there keeps its place");
    omp_journal(&sb, &[record("z", "", "user", "rewritten".into())]);
    let new = s.index(&mut || false).unwrap().unwrap();
    assert!(new.rewritten);
    assert_eq!(new.entries.len(), 1);
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn a_claude_transcript_shows_turns_without_meta_commands_or_subagent_work() {
    let sb = sandbox("claude");
    let path = sb.join("projects").join("-p").join(format!("{SID}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let rec = |kind: &str, extra: serde_json::Value, content: serde_json::Value| {
        let mut r = serde_json::json!({"type": kind, "sessionId": SID, "timestamp": "2026-10-01T10:00:00.000Z",
                                       "message": {"role": kind, "content": content}});
        r.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        r.to_string()
    };
    let none = serde_json::json!({});
    let lines = [
        rec("user", serde_json::json!({"isMeta": true}), "Caveat: meta".into()),
        rec("user", none.clone(), "<command-name>/clear</command-name>".into()),
        rec("user", none.clone(), "the real question".into()),
        rec("assistant", none.clone(), serde_json::json!([{"type": "text", "text": "part one"}])),
        rec("assistant", none.clone(), serde_json::json!([{"type": "tool_use", "id": "t", "name": "Read",
                                                          "input": {"file_path": "/p/a.rs"}}])),
        rec("user", none.clone(), serde_json::json!([{"type": "tool_result", "tool_use_id": "t", "content": "file text",
                                                     "is_error": true}])),
        rec("assistant", serde_json::json!({"isSidechain": true}), serde_json::json!([{"type": "text", "text": "subagent noise"}])),
        serde_json::json!({"type": "system", "subtype": "compact_boundary", "parentUuid": null}).to_string(),
        rec("user", serde_json::json!({"isCompactSummary": true}), "summary of it all".into()),
        rec("assistant", none.clone(), serde_json::json!([{"type": "thinking", "thinking": "hmm"}, {"type": "text", "text": "part two"}])),
    ];
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    let want = vec![
        (Kind::Question, "the real question".to_string()),
        (Kind::Answer, "part one".to_string()),
        (Kind::Answer, "[Read /p/a.rs failed]".to_string()),
        (Kind::Note, "(context compacted)".to_string()),
        (Kind::Answer, "part two".to_string()),
    ];
    let mut s = source("claude", &sb, path.to_str().unwrap(), &sb.join("scratch"));
    assert_eq!(said(&s.tail(200).unwrap()), want);
    assert_eq!(said(&all(s.as_mut())), want);
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn spidair_shows_injected_work_as_notes_and_folds_the_workspace_brief() {
    let sb = sandbox("spidair");
    let path = omp_journal(&sb, &[
        record("u1", "", "user", "fix it\n\n<workspace>\n--- AGENTS.md\nrules\n</workspace>".into()),
        serde_json::json!({"type": "custom_message", "id": "c1", "parentId": "u1", "customType": "job_result",
            "display": true, "content": "job done\nwith more output"}).to_string(),
        serde_json::json!({"type": "custom_message", "id": "c2", "parentId": "c1", "customType": "lazy_tools",
            "display": false, "content": "hidden"}).to_string(),
        serde_json::json!({"type": "compaction", "id": "k1", "parentId": "c2", "summary": "s"}).to_string(),
        serde_json::json!({"type": "session_info", "id": "n1", "parentId": "k1", "name": "Named"}).to_string(),
    ]);
    let mut s = source("spidair", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    assert_eq!(said(&all(s.as_mut())), vec![
        (Kind::Question, "fix it (workspace brief (2 lines))".to_string()),
        (Kind::Note, "([job_result] job done)".to_string()),
        (Kind::Note, "(context compacted)".to_string()),
    ], "only what was typed counts as a question");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn an_opencode_session_shows_its_text_and_tools_from_the_store() {
    let sb = sandbox("opencode");
    let db = sb.join("opencode.db");
    let con = rusqlite::Connection::open(&db).unwrap();
    con.execute_batch(
        "create table session (id text primary key, directory text, title text, time_created integer,
                               time_updated integer, time_archived integer, parent_id text);
         create table message (id text primary key, session_id text, time_created integer, time_updated integer, data text);
         create table part (id text primary key, message_id text, session_id text, time_created integer, time_updated integer, data text);
         insert into session values ('ses_p', '/p', 'Preview', 1, 1, null, null);",
    ).unwrap();
    let message = |id: &str, at: i64, role: &str, parts: &[serde_json::Value]| {
        con.execute("insert into message values (?1, 'ses_p', ?2, ?2, ?3)",
            rusqlite::params![id, at, serde_json::json!({"role": role}).to_string()]).unwrap();
        for (i, p) in parts.iter().enumerate() {
            con.execute("insert into part values (?1, ?2, 'ses_p', ?3, ?3, ?4)",
                rusqlite::params![format!("{id}-{i}"), id, at + i as i64, p.to_string()]).unwrap();
        }
    };
    message("m1", 1_000, "user", &[serde_json::json!({"type": "text", "text": "hello"})]);
    message("m2", 2_000, "assistant", &[
        serde_json::json!({"type": "reasoning", "text": "thinking it over"}),
        serde_json::json!({"type": "text", "text": "hi"}),
        serde_json::json!({"type": "tool", "tool": "read", "state": {"status": "completed", "input": {"filePath": "/p/x"}}}),
        serde_json::json!({"type": "text", "text": "reminder", "synthetic": true}),
    ]);
    message("m3", 3_000, "user", &[serde_json::json!({"type": "text", "text": "Earlier turns of this conversation were left out."})]);
    let mut s = source("opencode", &db, "ses_p", &sb.join("scratch"));
    let want = vec![
        (Kind::Question, "hello".to_string()),
        (Kind::Answer, "hi [read /p/x]".to_string()),
        (Kind::Note, "(Earlier turns of this conversation were left out.)".to_string()),
    ];
    assert_eq!(said(&s.tail(200).unwrap()), want);
    assert_eq!(said(&all(s.as_mut())), want);
    message("m4", 4_000, "user", &[serde_json::json!({"type": "text", "text": "more"})]);
    message("m5", 5_000, "user", &[serde_json::json!({"type": "text", "text": "reminder", "synthetic": true})]);
    let grown = s.index(&mut || false).unwrap().unwrap();
    assert!(!grown.rewritten);
    let kinds: Vec<Kind> = grown.entries.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Kind::Question, Kind::Answer, Kind::Note, Kind::Question],
        "only what was typed is a question to jump to");
    con.execute("delete from message where id in ('m4', 'm5')", []).unwrap();
    assert!(s.index(&mut || false).unwrap().unwrap().rewritten, "a revert is a rewrite");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn a_converted_session_is_read_through_the_converter() {
    let sb = sandbox("converted");
    let path = omp_journal(&sb, &turns(0, 2));
    // Any converted copy is a journal: it is read and then removed with its source.
    let copy = sb.join("copy.jsonl");
    fs::copy(&path, &copy).unwrap();
    let mut s = JournalChat::converted(copy.clone()).unwrap();
    assert!(!s.live());
    assert!(!copy.exists(), "no copy of the conversation stays on disk while it is read");
    assert_eq!(s.tail(10).unwrap().len(), 4);
    assert_eq!(all(&mut s).len(), 4, "read again from the start of the held file");
    assert_eq!(s.tail(10).unwrap().len(), 4);
    let mut live = JournalChat::new(path.clone(), Dialect::Journal);
    assert_eq!(live.tail(10).unwrap().len(), 4);
    drop(live);
    assert!(path.exists(), "a session's own file is never removed");
    let _ = fs::remove_dir_all(&sb);
}

/// What a worker answered until `done` says enough.
fn replies(worker: &Worker, mut done: impl FnMut(&[Reply]) -> bool) -> Vec<Reply> {
    let start = Instant::now();
    let mut got = Vec::new();
    while !done(&got) {
        assert!(start.elapsed() < Duration::from_secs(10), "the worker did not answer: {got:?}");
        got.extend(worker.take());
        std::thread::sleep(Duration::from_millis(10));
    }
    got
}

#[test]
fn the_worker_reads_a_selection_and_reads_it_again_when_it_grows() {
    let sb = sandbox("worker");
    let path = list_journal(&sb, &[omp_message("m1", "user", "hello".into())]);
    let locations = sesync::manage::Roots::under(&sb, sb.join("no-sesync-conv")).locations;
    let worker = Worker::start(locations, sb.clone(), sesync_conv());
    let key = path.display().to_string();
    worker.send(Request::Open { seq: 1, fmt: "omp".into(), key });
    let tail = |got: &[Reply]| got.iter().rev().find_map(|r| match r {
        Reply::Tail { msgs, .. } => Some(texts(msgs)),
        _ => None,
    });
    let first = replies(&worker, |got| tail(got).is_some());
    assert_eq!(tail(&first).unwrap(), ["hello"]);
    append(&path, &[omp_message("m2", "assistant", serde_json::json!([{"type": "text", "text": "hi there"}]))]);
    let grown = replies(&worker, |got| tail(got).is_some());
    assert_eq!(tail(&grown).unwrap(), ["hello", "hi there"], "a new message shows without asking again");
    // Once indexed, growth comes as a new index, and a search covers what was added.
    worker.send(Request::Search { seq: 1, query: "there".into() });
    let hits = |got: &[Reply]| got.iter().rev().find_map(|r| match r {
        Reply::Hits { hits, .. } => Some(hits.iter().map(|h| h.1).sum::<u32>()),
        _ => None,
    });
    assert_eq!(hits(&replies(&worker, |got| hits(got).is_some())), Some(1));
    append(&path, &[omp_message("m3", "user", "there again".into())]);
    let again = replies(&worker, |got| hits(got).is_some());
    assert_eq!(hits(&again), Some(2), "{again:?}");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn the_record_that_names_the_active_leaf_decides_what_is_shown() {
    let sb = sandbox("leaf");
    let text = |t: &str| serde_json::json!([{"type": "text", "text": t}]);
    // omp's usage record hangs from an old turn and names where the session really is.
    let usage = |id: &str, parent: &str, leaf: &str| {
        serde_json::json!({"type": "model_usage", "id": id, "parentId": parent, "activeLeafId": leaf}).to_string()
    };
    let path = omp_journal(&sb, &[
        record("m1", "", "user", "q1".into()),
        record("m2", "m1", "assistant", text("a1")),
        record("m3", "m2", "user", "q2".into()),
        record("m4", "m3", "assistant", text("a2")),
        usage("u1", "m2", "m4"),
    ]);
    let want = ["q1", "a1", "q2", "a2"];
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    assert_eq!(texts(&s.tail(200).unwrap()), want);
    assert_eq!(texts(&all(s.as_mut())), want);
    append(&path, &[usage("u2", "m1", "m4")]);
    assert_eq!(texts(&all(s.as_mut())), want, "one arriving live takes no turn away");
    append(&path, &[record("m5", "m4", "user", "q3".into()), usage("u3", "m2", "m5")]);
    assert_eq!(texts(&all(s.as_mut())), ["q1", "a1", "q2", "a2", "q3"]);
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn a_record_whose_parent_is_lost_does_not_empty_the_view() {
    let sb = sandbox("lost");
    let mut lines = turns(0, 3);
    lines.push(serde_json::json!({"type": "model_change", "id": "x", "parentId": "gone"}).to_string());
    let path = omp_journal(&sb, &lines);
    let mut s = source("omp", &sb.join("omp"), path.to_str().unwrap(), &sb.join("scratch"));
    assert_eq!(s.tail(200).unwrap().len(), 6);
    assert_eq!(all(s.as_mut()).len(), 6);
    let _ = fs::remove_dir_all(&sb);
}

/// Antigravity is read from a converted copy, and every conversion writes to one name: each
/// reader must keep its own, or opening a second conversation takes the file from under both.
#[test]
fn a_second_converted_conversation_does_not_take_the_firsts_copy() {
    let sb = sandbox("two-copies");
    let store = sb.join("agy");
    let mut dbs = Vec::new();
    for (name, range) in [("a", 0..1), ("b", 1..3)] {
        let journal = omp_journal(&sb.join(name), &turns(range.start, range.end));
        let id = format!("{name}aaaaaaa-1111-2222-3333-444444444444");
        let done = std::process::Command::new(sesync_conv())
            .arg("to-antigravity").arg(&journal).arg("--store").arg(&store).args(["--id", &id])
            .env("HOME", &sb)
            .output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        let found = sesync::harness::antigravity::store::antigravity_sessions(&store);
        dbs.push(found.into_iter().find(|p| p.to_string_lossy().contains(&id)).unwrap());
    }
    let scratch = sb.join("scratch");
    let open = |db: &Path| source("antigravity", &store, db.to_str().unwrap(), &scratch);
    // The worker makes the new reader while it still holds the old one, then drops the old.
    let first = open(&dbs[0]);
    let mut second = open(&dbs[1]);
    drop(first);
    assert_eq!(texts(&all(second.as_mut())),
        ["question number 1", "answer number 1", "question number 2", "answer number 2"]);
    drop(second);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0, "nothing is left behind");
    let _ = fs::remove_dir_all(&sb);
}

/// A rewind shortens what is shown: the matches in the turns left behind go with them.
#[test]
fn a_rewind_takes_the_matches_of_the_turns_it_leaves() {
    let (sb, path, mut s) = talk("rewind", 300, 90, 16);
    s.press(Ev::Char('t'));
    s.press(Ev::Char('/'));
    s.typed("number");
    let screen = s.press(Ev::Enter);
    assert!(screen.contains("of 600"), "{screen}");
    // Back to the tenth answer, and one new question there.
    append(&path, &[record("new", "a9", "user", "another number".into())]);
    let screen = s.until("of 21 ");
    assert!(screen.contains("match "), "{screen}");
    let screen = s.press(Ev::Char('n'));
    assert!(screen.contains("of 21 "), "{screen}");
    let _ = fs::remove_dir_all(&sb);
}

// ----- the screen ----------------------------------------------------------------------------

struct Screen {
    app: App,
    worker: Worker,
    width: u16,
    height: u16,
}

impl Screen {
    fn new(sb: &Path, width: u16, height: u16) -> Screen {
        let roots = sesync::manage::Roots::under(sb, sb.join("no-sesync-conv"));
        let worker = Worker::start(roots.locations.clone(), roots.home.clone(), sesync_conv());
        let app = App::new(roots, Default::default(), sb.join("locks"), sb.join("no-lock"));
        let mut s = Screen { app, worker, width, height };
        s.settle();
        s
    }

    fn draw(&self) -> String {
        let mut term = Terminal::new(TestBackend::new(self.width, self.height)).unwrap();
        term.draw(|f| sesync::ui::draw(f, &self.app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Run the loop the binary runs until the reader has nothing left to say, then draw.
    fn settle(&mut self) -> String {
        let start = Instant::now();
        let mut quiet = 0;
        while quiet < 3 {
            self.app.apply_chat(self.worker.take());
            let requests = self.app.chat_requests();
            let asked = !requests.is_empty();
            for r in requests {
                self.worker.send(r);
            }
            self.draw();
            quiet = if asked || self.app.chat().waiting() { 0 } else { quiet + 1 };
            assert!(start.elapsed() < Duration::from_secs(20), "the reader did not finish:\n{}", self.draw());
            std::thread::sleep(Duration::from_millis(5));
        }
        self.draw()
    }

    fn press(&mut self, ev: Ev) -> String {
        self.app.handle(ev, Instant::now());
        self.settle()
    }

    fn typed(&mut self, text: &str) -> String {
        for c in text.chars() {
            self.app.handle(Ev::Char(c), Instant::now());
        }
        self.settle()
    }

    /// Wait for the screen to show `want`, as a change on disk arrives in its own time.
    fn until(&mut self, want: &str) -> String {
        let start = Instant::now();
        loop {
            let screen = self.settle();
            if screen.contains(want) {
                return screen;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "'{want}' never showed:\n{screen}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The body of the whole-screen view: between the header and the two bottom rows.
fn body(screen: &str) -> Vec<String> {
    let lines: Vec<&str> = screen.lines().collect();
    lines[1..lines.len() - 2].iter().map(|l| l.trim_end_matches(['│', '┃', ' ']).to_string()).collect()
}

#[test]
fn the_details_pane_shows_the_newest_message_and_scrolls_back_through_all_of_them() {
    let sb = sandbox("pane");
    list_journal(&sb, &turns(0, 300));
    let mut s = Screen::new(&sb, 150, 40);
    let screen = s.draw();
    assert!(screen.contains("Conversation"), "{screen}");
    assert!(screen.contains("answer number 299"), "the newest answer is at the bottom:\n{screen}");
    assert!(!screen.contains("question number 250"), "{screen}");
    let screen = s.press(Ev::PreviewUp);
    assert!(!screen.contains("answer number 299"), "three lines back:\n{screen}");
    assert!(screen.contains("scrolled back"), "{screen}");
    // All the way back, past what was read first (the newest 200).
    for _ in 0..600 {
        s.app.handle(Ev::PreviewUp, Instant::now());
        s.app.chat_requests().into_iter().for_each(|r| s.worker.send(r));
        s.app.apply_chat(s.worker.take());
    }
    let mut screen = s.settle();
    for _ in 0..600 {
        if screen.contains("question number 0 ") {
            break;
        }
        screen = s.press(Ev::PreviewUp);
    }
    assert!(screen.contains("question number 0 "), "the first question is reachable:\n{screen}");
    let _ = fs::remove_dir_all(&sb);
}

fn talk(name: &str, n: usize, width: u16, height: u16) -> (PathBuf, PathBuf, Screen) {
    let sb = sandbox(name);
    let path = list_journal(&sb, &turns(0, n));
    let s = Screen::new(&sb, width, height);
    (sb, path, s)
}

/// Titles and headings carry the theme's colour: the terminal's own would vanish on a light one.
#[test]
fn no_text_is_left_in_the_terminals_colour() {
    let (sb, _, mut s) = talk("colours", 3, 150, 40);
    s.app.restore_prefs(Some("textual (light)".into()), None);
    for open in [false, true] {
        if open {
            s.press(Ev::Char('t'));
        }
        let mut term = Terminal::new(TestBackend::new(s.width, s.height)).unwrap();
        term.draw(|f| sesync::ui::draw(f, &s.app)).unwrap();
        for cell in term.backend().buffer().content.iter() {
            let on_the_page = cell.bg == sesync::theme::by("textual (light)").bg;
            assert!(!on_the_page || cell.symbol() == " " || cell.fg != ratatui::style::Color::Reset,
                "'{}' is drawn in the terminal's colour", cell.symbol());
        }
    }
    let _ = fs::remove_dir_all(&sb);
}

/// The list's footer says `t` reads a session, and is never cut in the middle of a hint.
#[test]
fn the_list_footer_names_t_and_fits_a_narrow_screen() {
    let (sb, _, mut s) = talk("footer", 2, 100, 14);
    let last = |screen: &str| screen.lines().last().unwrap().trim_end().to_string();
    let wide = last(&s.draw());
    assert!(wide.contains("t read") && wide.contains("ctrl+p cmds") && wide.ends_with("q quit"), "{wide}");
    // Nothing in the `?` box is cut at this width.
    s.width = 100;
    s.height = 30;
    let help = s.press(Ev::Char('?'));
    for (_, what) in s.app.help_lines() {
        assert!(help.contains(what), "cut in the help: {what}\n{help}");
    }
    s.press(Ev::Esc);
    s.height = 14;
    s.width = 60;
    assert_eq!(last(&s.draw()), "enter menu · t read · / filter · ? help · q quit");
    let screen = s.press(Ev::Char('f'));
    assert!(last(&screen).contains("f view:marked") && last(&screen).ends_with("q quit"), "{screen}");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn t_reads_the_whole_conversation_from_its_end_to_its_start() {
    let (sb, _, mut s) = talk("full", 500, 90, 20);
    let screen = s.press(Ev::Char('t'));
    assert_eq!(s.app.mode(), Mode::Transcript);
    assert!(screen.contains("Long talk · omp"), "whose conversation it is:\n{screen}");
    assert!(body(&screen).last().unwrap().contains("answer number 499"), "it opens at the end:\n{screen}");
    let screen = s.press(Ev::Home);
    assert!(body(&screen)[0].starts_with(" ▌ You  · "), "{screen}");
    assert!(body(&screen)[1].contains("question number 0"), "Home is the first message:\n{screen}");
    assert!(screen.contains("question 1 of 500"), "{screen}");
    let screen = s.press(Ev::PageDown);
    assert!(!screen.contains("question number 0 "), "{screen}");
    let screen = s.press(Ev::PageUp);
    assert!(screen.contains("question number 0"), "{screen}");
    let screen = s.press(Ev::End);
    assert!(body(&screen).last().unwrap().contains("answer number 499"), "{screen}");
    let screen = s.press(Ev::Up);
    assert!(!screen.contains("answer number 499"), "one line back:\n{screen}");
    let screen = s.press(Ev::Down);
    assert!(screen.contains("at the newest message"), "down to the end follows again:\n{screen}");
    s.press(Ev::Esc);
    assert_eq!(s.app.mode(), Mode::Browse, "esc goes back to the list");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn left_and_right_jump_between_the_users_questions() {
    let (sb, _, mut s) = talk("questions", 40, 90, 12);
    s.press(Ev::Char('t'));
    let top = |screen: &str| body(screen).iter().find(|l| l.contains("question number")).unwrap().clone();
    let screen = s.press(Ev::Left);
    assert!(screen.contains("question number 39"), "{screen}");
    let screen = s.press(Ev::Left);
    assert!(top(&screen).ends_with("question number 38"), "{screen}");
    assert!(screen.contains("question 39 of 40"), "{screen}");
    let screen = s.press(Ev::Left);
    assert!(top(&screen).ends_with("question number 37"), "{screen}");
    let screen = s.press(Ev::Right);
    assert!(top(&screen).ends_with("question number 38"), "{screen}");
    s.press(Ev::Home);
    let screen = s.press(Ev::Left);
    assert!(screen.contains("no earlier question"), "{screen}");
    s.press(Ev::End);
    let screen = s.press(Ev::Right);
    assert!(screen.contains("no later question"), "{screen}");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn search_walks_the_matches_of_the_whole_conversation() {
    let (sb, _, mut s) = talk("search", 400, 90, 16);
    s.press(Ev::Char('t'));
    s.press(Ev::Char('/'));
    assert_eq!(s.app.mode(), Mode::TranscriptSearch);
    let screen = s.typed("Number 3");
    assert!(screen.contains("Search: Number 3_"), "{screen}");
    // "number 3", "number 30".."39", "number 300".."399": each said twice.
    let screen = s.press(Ev::Enter);
    assert!(screen.contains("match 222 of 222"), "the newest match first:\n{screen}");
    assert!(screen.contains("answer number 399"), "{screen}");
    let screen = s.press(Ev::Char('n'));
    assert!(screen.contains("match 221 of 222"), "{screen}");
    let screen = s.press(Ev::Char('N'));
    assert!(screen.contains("match 222 of 222"), "{screen}");
    let screen = s.press(Ev::Char('N'));
    assert!(screen.contains("match 1 of 222") && screen.contains("from the oldest again"), "{screen}");
    assert!(screen.contains("question number 3 ") || screen.contains("question number 3│"), "far from what was held:\n{screen}");
    let screen = s.press(Ev::Esc);
    assert_eq!(s.app.mode(), Mode::Transcript, "the first esc clears the search");
    assert!(!screen.contains("match 1 of"), "{screen}");
    s.press(Ev::Char('/'));
    s.app.handle(Ev::Backspace, Instant::now());
    s.typed("nowhere to be found");
    let screen = s.press(Ev::Enter);
    assert!(screen.contains("no match for"), "{screen}");
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn a_session_that_grows_does_not_move_a_view_scrolled_back() {
    let (sb, path, mut s) = talk("growing", 60, 90, 16);
    s.press(Ev::Char('t'));
    let before = s.press(Ev::PageUp);
    append(&path, &turns(60, 62));
    let after = s.until("new message(s) below");
    assert_eq!(body(&before), body(&after), "the view stayed where it was");
    assert!(after.contains("4 new message(s) below"), "{after}");
    let screen = s.press(Ev::End);
    assert!(body(&screen).last().unwrap().contains("answer number 61"), "{screen}");
    append(&path, &turns(62, 63));
    let screen = s.until("answer number 62");
    assert!(body(&screen).last().unwrap().contains("answer number 62"), "at the end it follows:\n{screen}");
    let _ = fs::remove_dir_all(&sb);
}

/// 160 MB of records like a long agent session's: opening reads only its end.
/// `cargo test --release --test preview -- --ignored --nocapture` prints the times.
#[test]
#[ignore = "writes 160 MB; a timing, run by hand"]
fn a_160_mb_session_opens_at_once() {
    let sb = sandbox("huge");
    let path = sb.join("huge.jsonl");
    let mut f = std::io::BufWriter::new(fs::File::create(&path).unwrap());
    let output = "line of tool output\n".repeat(200);
    let mut parent = String::new();
    let mut written = 0usize;
    let mut i = 0;
    while written < 160 * 1024 * 1024 {
        let q = record(&format!("q{i}"), &parent, "user", format!("question {i}").into());
        let a = record(&format!("a{i}"), &format!("q{i}"), "assistant", serde_json::json!([
            {"type": "text", "text": "Let me look at that file."},
            {"type": "toolCall", "id": format!("c{i}"), "name": "bash", "arguments": {"command": "ls -la"}}]));
        let r = serde_json::json!({"type": "message", "id": format!("r{i}"), "parentId": format!("a{i}"),
            "message": {"role": "toolResult", "toolCallId": format!("c{i}"), "content": [{"type": "text", "text": output}]}}).to_string();
        parent = format!("r{i}");
        for line in [q, a, r] {
            written += line.len() + 1;
            writeln!(f, "{line}").unwrap();
        }
        i += 1;
    }
    drop(f);
    let mut s = JournalChat::new(path.clone(), Dialect::Journal);
    let t = Instant::now();
    let tail = s.tail(200).unwrap();
    let tail_time = t.elapsed();
    let t = Instant::now();
    let entries = s.index(&mut || false).unwrap().unwrap().entries;
    let index_time = t.elapsed();
    let t = Instant::now();
    let first = s.load(&entries[..200].iter().map(|e| e.key).collect::<Vec<_>>()).unwrap();
    let load_time = t.elapsed();
    println!("{} bytes, {} turns: tail {tail_time:?}, index {index_time:?} ({} messages), 200 loaded in {load_time:?}",
        written, i, entries.len());
    assert!(tail.len() >= 200);
    assert_eq!(entries.len(), 2 * i);
    assert_eq!(first.len(), 200);
    assert!(tail_time < Duration::from_millis(500), "opening waited {tail_time:?}");
    let _ = fs::remove_dir_all(&sb);
}
