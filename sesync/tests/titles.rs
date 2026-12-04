//! Title rules, ported from daemon/tests/test_titles.py. These are the spec.
//! A mirror name must never carry a date that is not the user's.

use sesync::harness::claude::claude_title_from_lines;
use sesync::harness::journal::omp_title_from_lines;
use sesync::harness::opencode::store::clean_title;

#[test]
fn default_timestamp_title_is_untitled() {
    assert_eq!(clean_title("New session - 2026-10-14T16:52:39.241Z"), "");
}

#[test]
fn default_title_with_other_precision_is_untitled() {
    assert_eq!(clean_title("New session - 2026-09-21T16:29:28.123Z"), "");
}

#[test]
fn real_title_is_kept() {
    assert_eq!(clean_title("Research harness stores"), "Research harness stores");
}

#[test]
fn title_that_mentions_a_date_is_kept() {
    // Only the exact O-penCode default pattern is stripped.
    assert_eq!(clean_title("Plan for 2026-10-14"), "Plan for 2026-10-14");
}

#[test]
fn missing_title_is_empty() {
    assert_eq!(clean_title(""), "");
    assert_eq!(clean_title("   "), "");
}

#[test]
fn claude_ai_title_beats_first_prompt() {
    let lines = [
        r#"{"type":"user","isMeta":false,"message":{"role":"user","content":"This session is being continued from a previous conversation"}}"#,
        r#"{"type":"ai-title","aiTitle":"Configure build pipeline servers"}"#,
        r#"{"type":"user","isMeta":false,"message":{"role":"user","content":"some first prompt"}}"#,
    ];
    let (title, has_user) = claude_title_from_lines(&lines);
    assert_eq!(title, "Configure build pipeline servers");
    assert!(has_user);
}

#[test]
fn claude_custom_title_beats_ai_title() {
    // /rename and -n write custom-title; Claude prefers it over ai-title.
    let lines = [
        r#"{"type":"ai-title","aiTitle":"Generated"}"#,
        r#"{"type":"custom-title","customTitle":"User chose this"}"#,
        r#"{"type":"user","isMeta":false,"message":{"role":"user","content":"prompt"}}"#,
    ];
    assert_eq!(claude_title_from_lines(&lines).0, "User chose this");
}

#[test]
fn claude_continuation_banner_is_never_the_title() {
    let lines = [
        r#"{"type":"user","isMeta":false,"message":{"role":"user","content":"This session is being continued from a previous conversation"}}"#,
        r#"{"type":"user","isMeta":false,"message":{"role":"user","content":"Real question here"}}"#,
    ];
    assert_eq!(claude_title_from_lines(&lines).0, "Real question here");
}

#[test]
fn omp_title_record_beats_header_title() {
    let lines = [
        r#"{"type":"session","version":3,"id":"x","cwd":"/tmp","title":"Old header"}"#,
        r#"{"type":"title","v":1,"title":"Renamed"}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "Renamed");
}

#[test]
fn omp_title_change_beats_the_initial_slot() {
    // A rename made inside omp appends `title_change`; omp overlays it over the
    // slot on read, and the slot can lag behind until omp saves the file again.
    let lines = [
        r#"{"type":"session","version":3,"id":"x","cwd":"/tmp","title":"Old header"}"#,
        r#"{"type":"title","v":1,"title":"Converted name"}"#,
        r#"{"type":"message","id":"m1","timestamp":"2026-10-01T10:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#,
        r#"{"type":"title_change","id":"t1","previousTitle":"Converted name","title":"Renamed inside omp"}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "Renamed inside omp");
}

// ---- a pasted block is never the title -------------------------------------------------------
//
// omp's large-paste menu offers "Attach as a wrapped block": the turn's text becomes
// `<attachment>`, the pasted text, `</attachment>` (omp's own input controller wraps it as
// `` `<attachment>\n${text}\n</attachment>` ``, and shows it collapsed to a marker). A title
// taken from the first line of that turn named every such session `<attachment>`, which is what
// a Windows run of the TUI showed. Typed text outside the block wins; a turn that is only the
// block names the session after the block's first line (its markdown heading marker dropped),
// and only an empty block leaves it "untitled".

/// A first turn shaped like omp's: the wrapped block, then what the operator typed under it.
const OMP_WRAPPED_PASTE: &[&str] = &[
    r#"{"type":"title","v":1,"title":"","source":"auto","updatedAt":"2026-10-10T08:49:29.000Z","pad":""}"#,
    r#"{"type":"session","version":3,"id":"01a12500-b917-7385-870d-761ab57512c0","timestamp":"2026-10-10T08:49:26.807Z","cwd":"C:\\Users\\u\\proj"}"#,
    r#"{"type":"message","id":"m1","parentId":"h1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":[{"type":"text","text":"<attachment>\nGate passed? NO - decisive fail on all three: median RTT 12.8 ms (gate 5)\n41.2 ms (gate 15)\n</attachment>\nWhy did the RTT gate fail?"}]}}"#,
];

#[test]
fn a_wrapped_paste_block_is_never_the_title() {
    assert_eq!(omp_title_from_lines(OMP_WRAPPED_PASTE).0, "Why did the RTT gate fail?");
}

#[test]
fn a_turn_that_is_only_a_wrapped_block_is_named_by_the_blocks_first_line() {
    // Seen on Windows: a handoff was pasted into omp's large-paste menu with nothing typed
    // outside it, so the only user message was the block. It sat in the list as "untitled".
    let lines = [
        r#"{"type":"session","version":3,"id":"s","timestamp":"2026-10-10T08:49:26.807Z","cwd":"/home/u/proj"}"#,
        r#"{"type":"message","id":"m1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":[{"type":"text","text":"<attachment>\n# Handoff: can this Windows gaming PC join the home box's local LLM as a remote \"RPC\" device?\n\nThe box is a desktop with a mid-range GPU.\n</attachment>"}]}}"#,
    ];
    assert_eq!(
        omp_title_from_lines(&lines).0,
        "Handoff: can this Windows gaming PC join the home box's local LLM as a remote \"RPC",
        "the heading's own text, without the marker, cut at 80 characters like every other title",
    );
}

#[test]
fn an_empty_wrapped_block_leaves_the_session_unnamed() {
    let lines = [
        r#"{"type":"message","id":"m1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":[{"type":"text","text":"<attachment>\n\n</attachment>"}]}}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "", "the list shows its own 'untitled', not a marker");
}

#[test]
fn the_block_line_is_used_only_when_nothing_was_typed_outside_it() {
    // Typed text outside the block wins, even when the block's heading is longer and looks like a
    // name: the operator's own words name the conversation.
    let lines = [
        r#"{"type":"message","id":"m1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":[{"type":"text","text":"<attachment>\n# Handoff: a pasted handoff\nthe pasted body\n</attachment>\nJoin the RPC device"}]}}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "Join the RPC device");
}

#[test]
fn the_title_falls_through_to_the_next_turn_that_holds_typed_text() {
    let lines = [
        r#"{"type":"message","id":"m1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":[{"type":"text","text":"<attachment>\nthe pasted log\n</attachment>"}]}}"#,
        r#"{"type":"message","id":"m2","timestamp":"2026-10-10T08:50:00.000Z","message":{"role":"user","content":[{"type":"image"},{"type":"text","text":"Now fix the RTT gate"}]}}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "Now fix the RTT gate");
}

#[test]
fn a_name_record_holding_markup_falls_through_to_the_first_typed_line() {
    // A name record can hold the marker itself (the first line of the pasted turn written down as
    // a name). It is no name, and the turn that follows is.
    let lines = [
        r#"{"type":"title","v":1,"title":"<attachment>","source":"auto","updatedAt":"2026-10-10T08:49:29.000Z"}"#,
        r#"{"type":"session","version":3,"id":"s","cwd":"/home/u/proj","title":"<attachment>"}"#,
        r#"{"type":"message","id":"m1","timestamp":"2026-10-10T08:49:30.000Z","message":{"role":"user","content":"Diagnose Sims 4 crashes"}}"#,
    ];
    assert_eq!(omp_title_from_lines(&lines).0, "Diagnose Sims 4 crashes");
}

// ---- the title reader must find a rename wherever it sits -----------------------------------
//
// A rename made inside the harness appends only a `title_change`; the 256-byte slot keeps the old
// name until the harness saves again. In a long journal that record can sit far from both ends, so
// reading one window at each end missed it, the caller fell back to the stale slot, and the TUI
// could then write that stale name back over the real one.

use std::io::Write;
use std::path::PathBuf;

fn long_journal(name: &str, slot: &str, before_kb: usize, rename: Option<&str>, after_kb: usize) -> PathBuf {
    let path = std::env::temp_dir().join(format!("sesync-titles-{}-{name}.jsonl", std::process::id()));
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, r#"{{"type":"title","v":1,"title":"{slot}","source":"user","updatedAt":"2026-08-18T13:59:45.153Z"}}"#).unwrap();
    writeln!(f, r#"{{"type":"session","version":3,"id":"s1","timestamp":"2026-07-27T10:00:00.000Z","cwd":"/tmp/p"}}"#).unwrap();
    let mut n = 0usize;
    let mut filler = |f: &mut std::fs::File, kb: usize, n: &mut usize| {
        for _ in 0..(kb * 1024 / 120) {
            *n += 1;
            writeln!(
                f,
                r#"{{"type":"message","id":"m{n}","timestamp":"2026-09-01T10:00:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"filler line padding out the journal to push records away from both ends of the file"}}]}}}}"#
            )
            .unwrap();
        }
    };
    filler(&mut f, before_kb, &mut n);
    if let Some(t) = rename {
        writeln!(f, r#"{{"type":"title_change","id":"tc1","timestamp":"2026-10-19T11:25:46.576Z","source":"user","title":"{t}"}}"#).unwrap();
    }
    filler(&mut f, after_kb, &mut n);
    path
}

#[test]
fn a_rename_far_from_both_ends_is_found() {
    // ~600 KB before and ~300 KB after: the record is deeper than one window from either end.
    let p = long_journal("far", "Old name", 600, Some("PC Config"), 300);
    let text = sesync::harness::journal::read_title_text(&p).expect("readable");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(sesync::harness::journal::omp_title_from_lines(&lines).0, "PC Config");
    let _ = std::fs::remove_file(&p);
}

#[test]
fn without_a_rename_the_slot_still_names_the_session() {
    let p = long_journal("slot-only", "Old name", 700, None, 0);
    let text = sesync::harness::journal::read_title_text(&p).expect("readable");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(sesync::harness::journal::omp_title_from_lines(&lines).0, "Old name");
    let _ = std::fs::remove_file(&p);
}

/// The slot is rewritten when omp saves, so it can be newer than the renames near the head. An
/// old rename read in the head window must not revive a name the user has replaced since: a 44 MB
/// session read as its July name, and the rename form offered that name back.
#[test]
fn an_old_rename_near_the_head_does_not_override_a_newer_slot() {
    let lines = [
        r#"{"type":"title","v":1,"title":"PC Config","source":"user","updatedAt":"2026-10-20T09:47:11.217Z"}"#,
        r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-07-27T10:35:21.365Z","title":"PC Config"}"#,
        r#"{"type":"title_change","id":"t1","timestamp":"2026-07-27T10:38:34.575Z","title":"waveterm configuration options","source":"auto"}"#,
    ];
    assert_eq!(sesync::harness::journal::omp_title_from_lines(&lines).0, "PC Config");
}
