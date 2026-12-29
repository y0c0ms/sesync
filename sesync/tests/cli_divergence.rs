//! End to end: a harness writes inside a mirror. The next pass, after the source
//! changes, keeps those bytes in the archive before it refreshes the mirror. Real sesync_conv, sandbox
//! stores only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_sesync");

fn sesync_conv() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sesync-conv/target/release/sesync-conv")
}

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hs-cliDiv-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn run(sb: &Path) -> Output {
    Command::new(BIN)
        .arg("--once")
        .env("SESYNC_DIR", sb.join("state"))
        .env("OMP_AGENT_DIR", sb.join("omp"))
        .env("PI_AGENT_DIR", sb.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
        .env("HOME", sb.join("home"))
        .env("USERPROFILE", sb.join("home"))
        .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
        .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
        .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
        .env("SESYNC_CONV", sesync_conv())
        .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
        .env("SESYNC_QUIET", "0")
        .output()
        .expect("run sesync")
}

fn session_file(sb: &Path, id: &str, body: &str) -> PathBuf {
    let dir = sb.join("omp").join("sessions").join("-tmp-proj");
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("2026-10-01T10-00-00-000Z_{id}.jsonl"));
    let header = format!(r#"{{"type":"session","version":3,"id":"{id}","timestamp":"2026-10-01T10:00:00.000Z","cwd":"/tmp/proj"}}"#);
    let msg = format!(r#"{{"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-01T10:00:01.000Z","message":{{"role":"user","content":"{body}"}}}}"#);
    fs::write(&p, format!("{header}\n{msg}\n")).unwrap();
    p
}

fn pi_mirror(sb: &Path) -> PathBuf {
    let mut found = Vec::new();
    if let Ok(rd) = fs::read_dir(sb.join("pi").join("sessions")) {
        for b in rd.flatten() {
            if let Ok(files) = fs::read_dir(b.path()) {
                found.extend(files.flatten().map(|f| f.path()));
            }
        }
    }
    assert_eq!(found.len(), 1, "exactly one pi mirror expected, got {found:?}");
    found.remove(0)
}

#[test]
fn a_copy_edited_in_its_harness_is_archived_before_it_is_replaced() {
    let sb = sandbox("freeze");
    fs::create_dir_all(sb.join("pi").join("sessions")).unwrap();
    fs::create_dir_all(sb.join("claude").join("projects")).unwrap();
    let id = "aaaaaaaa-1111-2222-3333-444444444444";
    let source = session_file(&sb, id, &"first ".repeat(120));
    let key = source.display().to_string();
    let mut src = sesync::state::Source::new("omp", &key);
    src.chosen_targets.insert("pi".into());
    let mut state = sesync::state::State::default();
    state.sources.insert(key, src);
    state.save(&sb.join("state").join("state.json")).unwrap();
    assert!(run(&sb).status.success());

    // Pi appends to the copy without a prompt, then the omp source changes.
    let copy = pi_mirror(&sb);
    let edited = fs::read_to_string(&copy).unwrap() + "{\"type\":\"label\",\"id\":\"zz\",\"label\":\"PI WROTE THIS\"}\n";
    fs::write(&copy, &edited).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    session_file(&sb, id, &"second ".repeat(120));
    assert!(run(&sb).status.success());

    assert!(fs::read_to_string(pi_mirror(&sb)).unwrap().contains("second"), "the copy was refreshed");
    let kept: Vec<Vec<u8>> = fs::read_dir(sb.join("state").join("archive").join(id)).unwrap().flatten()
        .map(|e| sesync::archive_store::read_session(&e.path()).unwrap())
        .collect();
    assert!(kept.iter().any(|b| b == edited.as_bytes()), "the edited bytes are in the archive");
}
