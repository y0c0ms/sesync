//! What the daemon and its writers keep: owner-only copies, no turn lost to a write or a rename, one claim name per
//! conversation, and a backoff for a conversion that cannot succeed.

#![cfg(unix)]

#[path = "support/fake_cli.rs"]
mod fake_cli;
#[path = "support/sesync_cmd.rs"]
mod sesync_cmd;

use sesync::harness::{self, Location, Locations, Tools};
use sesync::mirror_write::{write_mirror, Stores};
use sesync::state::{Mirror, Source, State};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const ID: &str = "aaaaaaaa-1111-2222-3333-444444444444";

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-review-daemon-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn set_mode(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

fn message(id: &str, parent: &str, time: &str, text: &str) -> String {
    let parent = if parent.is_empty() {
        "null".to_string()
    } else {
        format!("\"{parent}\"")
    };
    format!("{{\"type\":\"message\",\"id\":\"{id}\",\"parentId\":{parent},\"timestamp\":\"{time}\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n")
}

fn journal(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let header = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{ID}\",\"timestamp\":\"2026-10-01T10:00:00.000Z\",\"cwd\":\"/tmp\"}}\n");
    fs::write(path, header + &message("m1", "", "2026-10-01T10:00:01.000Z", text)).unwrap();
}

/// A converter that writes a file for `--id` under `--out-dir`, as `to-pi` does.
fn fake_converter(dir: &Path, before: &str) -> PathBuf {
    let bin = dir.join("sesync-conv");
    fake_cli::stage(&bin, &format!(
        "{before}\nwhile [ $# -gt 0 ]; do case \"$1\" in --out-dir) out=$2;; --id) id=$2;; esac; shift; done\n\
         mkdir -p \"$out/--tmp--\"; echo '{{\"type\":\"session\"}}' > \"$out/--tmp--/2026_$id.jsonl\"; echo \"$out/--tmp--/2026_$id.jsonl\"\n"
    ));
    bin
}

#[test]
fn archived_conversations_are_owner_only_and_old_ones_are_tightened() {
    let store = sandbox("archive").join("archive");
    let kept = sesync::archive_store::keep_before_replace(&store, "conv", "s.jsonl", b"private").unwrap();
    let src = store.with_file_name("sub.jsonl");
    fs::write(&src, b"private").unwrap();
    set_mode(&src, 0o644);
    let copied = sesync::archive_store::store_session(&store, "conv2", &src).unwrap();
    for file in [&kept, &copied] {
        assert_eq!(mode(file), 0o600, "{}", file.display());
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }
}

#[test]
fn a_conversion_happens_in_a_folder_only_this_user_can_open() {
    let d = sandbox("scratch");
    let seen = d.join("mode");
    // The converter's --out-dir lies in the scratch folder.
    let conv = fake_converter(
        &d,
        &format!(
            "for a in \"$@\"; do case \"$p\" in --out-dir) {{ stat -c %a \"$(dirname \"$a\")\" 2>/dev/null || stat -f %Lp \"$(dirname \"$a\")\"; }} > '{}';; esac; p=$a; done",
            seen.display()
        ),
    );
    let src = d.join("s.jsonl");
    journal(&src, "hi");
    sesync::harness::journal::install(&conv, &src, "to-pi", "sessions", &d.join("store"), &[], ID, "t").unwrap();
    assert_eq!(fs::read_to_string(seen).unwrap().trim(), "700");
}

#[test]
fn a_rename_keeps_the_mode_and_a_line_appended_meanwhile() {
    let path = sandbox("rename").join("s.jsonl");
    journal(&path, "hi");
    set_mode(&path, 0o600);
    sesync::harness::journal::rewrite(&path, "New name", |text| {
        // The harness writes while the rename is made.
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"type\":\"late\"}\n").unwrap();
        format!("{text}{{\"type\":\"session_info\",\"name\":\"New name\"}}\n")
    })
    .unwrap();
    let after = fs::read_to_string(&path).unwrap();
    assert!(after.contains("\"late\"") && after.contains("New name"), "{after}");
    assert_eq!(mode(&path), 0o600);
    // An edit that cannot be an append replaces the file, with the same mode.
    sesync::harness::journal::rewrite(&path, "hi there", |text| format!("{{\"name\":\"hi there\"}}\n{text}")).unwrap();
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn a_title_with_a_quote_and_a_backslash_is_saved() {
    let path = sandbox("quote").join("s.jsonl");
    journal(&path, "hi");
    let title = r#"a "b" c\d"#;
    sesync::harness::journal::rewrite(&path, title, |text| {
        format!("{text}{}\n", serde_json::json!({"type": "session_info", "name": title}))
    })
    .unwrap();
}

#[test]
fn an_omp_rename_hangs_off_the_active_leaf() {
    let d = sandbox("omp-leaf");
    let path = d.join("s.jsonl");
    let mut slot = r#"{"type":"title","v":1,"title":"Old","pad":""#.to_string();
    slot.push_str(&" ".repeat(255 - slot.len() - 2));
    slot.push_str("\"}\n");
    let mut text = slot + "{\"type\":\"session\",\"id\":\"s\",\"title\":\"Old\"}\n";
    for (id, parent) in [("m1", ""), ("m2", "m1"), ("m3", "m2"), ("m4", "m3")] {
        text.push_str(&message(id, parent, "2026-10-01T10:00:01.000Z", id));
    }
    text.push_str("{\"type\":\"model_usage\",\"id\":\"mu\",\"parentId\":\"m2\",\"activeLeafId\":\"m4\"}\n");
    fs::write(&path, text).unwrap();
    let tools = Tools {
        home: &d,
        sesync_conv: &d,
    };
    harness::get("omp")
        .unwrap()
        .rename(&Location::default(), &tools, &path.display().to_string(), "New")
        .unwrap();
    let after = fs::read_to_string(&path).unwrap();
    let last: serde_json::Value = serde_json::from_str(after.lines().last().unwrap()).unwrap();
    assert_eq!(last["parentId"], "m4", "{after}");
}

/// An omp session with a pi copy sesync wrote, and a lock tool whose claim runs `on_claim` first.
fn copied(d: &Path, on_claim: &str) -> (State, String, PathBuf, PathBuf) {
    let (source, copy) = (
        d.join("omp/sessions/-tmp").join(format!("2026_{ID}.jsonl")),
        d.join("pi/sessions/--tmp--")
            .join("2026_bbbbbbbb-1111-2222-3333-444444444444.jsonl"),
    );
    journal(&source, "asked in omp");
    journal(&copy, "asked in omp");
    let lock = d.join("sesync-lock");
    fake_cli::stage(&lock, &format!("[ \"$1\" = claim ] && {{ {on_claim}\n}}\nexit 0\n"));
    let key = source.display().to_string();
    let mut src = Source::new("omp", &key);
    src.chosen_targets.insert("pi".into());
    src.mirrors.insert(
        "pi".into(),
        Mirror {
            target: "pi".into(),
            path: copy.display().to_string(),
            installed_hash: sesync::mirror::file_hash(&copy).unwrap(),
            ..Default::default()
        },
    );
    let mut state = State::default();
    state.sources.insert(key.clone(), src);
    (state, key, copy, lock)
}

fn locations(d: &Path) -> Locations {
    sesync::manage::Roots::under(d, PathBuf::new()).locations
}

#[test]
fn an_answer_that_ends_just_before_the_claim_is_not_written_over() {
    let d = sandbox("claim");
    let copy_path = d
        .join("pi/sessions/--tmp--")
        .join("2026_bbbbbbbb-1111-2222-3333-444444444444.jsonl");
    let turn = message("m2", "m1", "2026-10-01T11:00:00.000Z", "typed in pi");
    let (mut state, key, copy, lock) = copied(&d, &format!("printf '%s' '{turn}' >> '{}'", copy_path.display()));
    let conv = fake_converter(&d, "");
    let locs = locations(&d);
    let stores = Stores {
        locations: &locs,
        home: &d,
        sesync_conv: &conv,
        sesync_lock: &lock,
        archive: &d.join("archive"),
        lock_dir: &d.join("locks"),
    };
    let written = write_mirror(&stores, &mut state, &key, "conv", "t", "pi", Path::new(&key));
    assert!(written.as_ref().is_err_and(|e| e.contains("will retry")), "{written:?}");
    assert!(fs::read_to_string(&copy).unwrap().contains("typed in pi"));
}

#[test]
fn a_promoted_opencode_copy_is_claimed_under_the_conversations_name() {
    let d = sandbox("alias");
    let journal_path = d.join("converted.jsonl");
    journal(&journal_path, "hi");
    let mut state = State::default();
    let mut src = Source::new("opencode", "ses_ABCDEF");
    src.conv = "11111111-2222-3333-4444-555555555555".into();
    state.sources.insert("ses_ABCDEF".into(), src);
    let lock = d.join("sesync-lock");
    fake_cli::stage(&lock, "exit 0\n");
    let conv = fake_converter(&d, "");
    let locs = locations(&d);
    let stores = Stores {
        locations: &locs,
        home: &d,
        sesync_conv: &conv,
        sesync_lock: &lock,
        archive: &d.join("archive"),
        lock_dir: &d.join("locks"),
    };
    write_mirror(
        &stores,
        &mut state,
        "ses_ABCDEF",
        "11111111-2222-3333-4444-555555555555",
        "t",
        "pi",
        &journal_path,
    )
    .unwrap();
    // The phone and a rename claim `conversation_id(key)`.
    let claimed = sesync::manage::conversation_id("ses_ABCDEF");
    let name = fs::read_to_string(d.join("locks/map").join(claimed)).unwrap_or_default();
    assert_eq!(name, "11111111-2222-3333-4444-555555555555");
}

#[test]
fn an_opencode_delete_that_found_nothing_stops_the_import() {
    let d = sandbox("oc-delete");
    let db = d.join("opencode.db");
    let id = "ses_reviewdelete000000000000000";
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute_batch(&format!(
        "create table session (id text, directory text, title text, time_updated integer);
         create table message (id text, session_id text);
         create table part (session_id text, time_updated integer);
         insert into session values ('{id}', '/a/project/that/moved', 't', 1);"
    ))
    .unwrap();
    let cli = d.join("opencode");
    let log = d.join("oc.log");
    fake_cli::stage(
        &cli,
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = import ]; then echo 'Imported session'; exit 0; fi\n\
         echo 'Session not found' >&2; exit 1\n",
            log.display()
        ),
    );
    let conv = d.join("sesync-conv");
    fake_cli::stage(&conv, "printf '{\"info\":{\"directory\":\"/tmp\"}}' > \"$4\"\n");
    let src = d.join("s.jsonl");
    journal(&src, "hi");
    let loc = Location {
        root: db,
        cli: Some(cli),
    };
    let tools = Tools {
        home: &d,
        sesync_conv: &conv,
    };
    let r = harness::get("opencode").unwrap().install(&loc, &tools, &src, id, "t");
    assert!(r.is_err(), "{r:?}");
    let imports = fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("import"))
        .count();
    assert_eq!(imports, 1, "the check in a throwaway store only");
}

#[test]
fn an_opencode_rename_runs_the_configured_program() {
    let d = sandbox("oc-rename");
    let cli = d.join("opencode");
    let marker = d.join("started");
    fake_cli::stage(&cli, &format!("echo \"$1\" > '{}'\nexit 1\n", marker.display()));
    let loc = Location {
        root: d.join("no.db"),
        cli: Some(cli),
    };
    let tools = Tools {
        home: &d,
        sesync_conv: &d,
    };
    let started = std::time::Instant::now();
    assert!(harness::get("opencode")
        .unwrap()
        .rename(&loc, &tools, "ses_abc123", "New")
        .is_err());
    assert_eq!(fs::read_to_string(marker).unwrap_or_default().trim(), "serve");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "a server that ended is not waited for"
    );
}

#[test]
fn a_copy_that_cannot_be_refreshed_is_not_converted_at_every_pass() {
    let d = sandbox("backoff");
    let source = d.join("omp/sessions/-tmp").join(format!("2026-10-01T10-00-00-000Z_{ID}.jsonl"));
    journal(&source, &"long enough to be a session ".repeat(100));
    let old = SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old))
        .unwrap();
    let copy = d.join("pi/sessions/--tmp--/2026-10-01T10-00-00-000Z_bbbbbbbb-1111-2222-3333-444444444444.jsonl");
    journal(&copy, "what was written last time");
    let key = source.display().to_string();
    let mut src = Source::new("omp", &key);
    src.chosen_targets.insert("pi".into());
    src.mirrors.insert(
        "pi".into(),
        Mirror {
            target: "pi".into(),
            path: copy.display().to_string(),
            source_hash: "of an older source".into(),
            installed_hash: sesync::mirror::file_hash(&copy).unwrap(),
            ..Default::default()
        },
    );
    let mut state = State::default();
    state.mirror_keys.insert(copy.display().to_string());
    state.sources.insert(key, src);
    state.save(&d.join("state/state.json")).unwrap();
    let conv = d.join("sesync-conv");
    let runs = d.join("runs");
    fake_cli::stage(&conv, &format!("echo run >> '{}'\nexit 1\n", runs.display()));
    for _ in 0..3 {
        let out = sesync_cmd::sesync_cmd(&d, &d.join("config"))
            .arg("--once")
            .env("SESYNC_CONV", &conv)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    assert_eq!(fs::read_to_string(runs).unwrap_or_default().lines().count(), 1);
}
