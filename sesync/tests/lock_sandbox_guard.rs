//! Guards against lock leaks into a user's real lock directory. A test that runs the daemon must
//! sandbox its lock client, or the daemon's startup sweep and claims touch the real directory.
//! A test fixture ended up in a real lock directory this way.

use std::fs;
use std::path::Path;

#[test]
fn every_test_that_runs_the_daemon_sandboxes_the_lock_client() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some("lock_sandbox_guard.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        if text.contains("CARGO_BIN_EXE_sesync") && !text.contains("\"SESYNC_LOCK") {
            offenders.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    assert!(offenders.is_empty(), "these tests run the daemon without sandboxing its lock client: {offenders:?}");
}

/// Every place a test starts the sesync binary, with the text of that command up to where it is run.
fn daemon_commands(text: &str) -> Vec<(usize, String)> {
    let starts = ["Command::new(BIN)", "Command::new(env!(\"CARGO_BIN_EXE_sesync\"))", "Proc::new(env!(\"CARGO_BIN_EXE_sesync\"))"];
    // `env_for(Command::new(BIN), …)`: the file's own helper sets the environment.
    let helper = text.split_once("fn env_for(").map_or("", |(_, body)| body.split("\n}").next().unwrap_or(""));
    let mut out = Vec::new();
    for start in starts {
        for (at, _) in text.match_indices(start) {
            let rest = &text[at..];
            let end = [".output()", ".spawn()", ".status()", "\n}"].iter().filter_map(|e| rest.find(e)).min().unwrap_or(rest.len());
            let set = if text[..at].ends_with("env_for(") { helper } else { &rest[..end] };
            out.push((text[..at].lines().count(), set.to_string()));
        }
    }
    out
}

/// The daemon finds the team credentials and three harness stores through the home folder. A test that leaves one of
/// these to the environment runs with the developer's own: it renews real team tokens and lists real sessions.
#[test]
fn every_daemon_a_test_starts_has_a_home_of_its_own() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut offenders = Vec::new();
    let mut seen = 0;
    for file in [dir.clone(), dir.join("support")].iter().flat_map(|d| fs::read_dir(d).unwrap().flatten()) {
        let path = file.path();
        if path.extension().is_none_or(|e| e != "rs") || path.ends_with("lock_sandbox_guard.rs") {
            continue;
        }
        for (line, command) in daemon_commands(&fs::read_to_string(&path).unwrap()) {
            seen += 1;
            let missing: Vec<&str> = ["\"HOME\"", "\"USERPROFILE\"", "\"SPIDAIR_AGENT_DIR\"", "\"ANTIGRAVITY_CLI_HOME\""].into_iter()
                .filter(|name| !command.contains(name)).collect();
            if !missing.is_empty() && !command.contains(".env_clear()") {
                offenders.push(format!("{}:{line} leaves {}", path.file_name().unwrap().to_string_lossy(), missing.join(", ")));
            }
        }
    }
    assert!(seen > 5, "the commands were found: {seen}");
    assert!(offenders.is_empty(), "these run the daemon with the developer's own folders:\n{}", offenders.join("\n"));
}

#[test]
fn the_daemon_never_claims_without_naming_its_lock_directory() {
    let src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/sesync.rs")).unwrap();
    assert!(!src.contains(", None, &conv"), "every claim must name its lock directory");
}

#[test]
fn the_default_lock_dir_is_the_stored_one_not_the_state_dir() {
    use sesync::lock::lock_dir_for;
    let home = Path::new("/home/someone");
    assert_eq!(lock_dir_for(home, None), home.join(".local/share/harness-sync/locks"));
}

#[test]
fn an_explicit_lock_dir_wins_over_the_default() {
    use sesync::lock::lock_dir_for;
    assert_eq!(lock_dir_for(Path::new("/home/someone"), Some("/sandbox/locks".into())), Path::new("/sandbox/locks"));
}
