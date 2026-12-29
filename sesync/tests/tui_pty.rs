//! The --tui entry point checked in a real pseudo-terminal. The binary must draw the
//! session list, quit on 'q', and leave the terminal usable. POSIX only.
#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_sesync");

fn sesync_conv() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sesync-conv/target/release/sesync-conv")
}

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hs-tuipty-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Save the title cache a previous TUI run would have left in `state`, so the list shows the
/// session's title in its first frame. Tests about other screens use this: a title the worker
/// fills in later is redrawn only in the cells that changed, so the stripped text can split it.
fn seed_titles(sb: &PathBuf, session: &PathBuf) {
    let mut cache = sesync::manage::TitleCache::default();
    cache.put(sesync::manage::read_title(&session.display().to_string(), "omp").unwrap());
    cache.save(&sb.join("state").join("titles.json")).unwrap();
}

/// Draws the session and quits on q, and on a lone Esc: the TUI runs as a herdr popup
/// (ctrl+alt+s) and must close the way every other popup does.
#[test]
fn tui_draws_the_session_and_quits_on_q_or_esc() {
    for (name, quit_key) in [("draw-q", &b"q"[..]), ("draw-esc", &b"\x1b"[..])] {
        let sb = sandbox(name);
        let sid = "aaaaaaaa-1111-2222-3333-444444444444";
        let dir = sb.join("omp").join("sessions").join("-tmp");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(sb.join("pi").join("sessions")).unwrap();
        fs::create_dir_all(sb.join("claude").join("projects")).unwrap();
        // Not seeded: the title arrives from the worker after a first frame showing "untitled".
        // Redrawn cell by cell, so this title shares no letter position with "untitled".
        fs::write(dir.join(format!("2026-10-01T10-00-00-000Z_{sid}.jsonl")),
            format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{sid}\",\"cwd\":\"/tmp\",\"title\":\"PtyVisibleTitle\"}}\n")).unwrap();

        let (master, slave) = {
            let m: libc_fd::Pair = libc_fd::open_pty();
            (m.master, m.slave)
        };
        set_nonblocking(master);
        // A pty starts at 0x0, which gives the TUI an empty frame. Size it before the TUI starts,
        // as a terminal or a herdr popup is, so its first (loading) frame is drawn too.
        set_winsize(master, 24, 100);
        let mut child = std::process::Command::new(BIN)
            .arg("--tui")
            .env("SESYNC_DIR", sb.join("state"))
            .env_remove("SESYNC_TEAM_URL")
            .env_remove("SESYNC_TEAM_TOKEN")
            .env_remove("SESYNC_TEAM_MACHINE")
            .env_remove("SESYNC_TEAM_SPACE")
            .env("SESYNC_CONFIG_DIR", sb.join("config"))
            .env("OMP_AGENT_DIR", sb.join("omp"))
            .env("PI_AGENT_DIR", sb.join("pi"))
            .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
            .env("HOME", sb.join("home"))
            .env("USERPROFILE", sb.join("home"))
            .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
            .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
            // Point O-penCode at an empty sandbox path so the TUI never lists the real store.
            .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
            .env("OPENCODE_BIN", sb.join("no-opencode-bin"))
            .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
            .env("SESYNC_CONV", sesync_conv())
            .env("SESYNC_TRACE", sb.join("tui-trace.log"))
            .env("TERM", "xterm-256color")
            .stdin(unsafe_stdio(slave))
            .stdout(unsafe_stdio(slave))
            .stderr(unsafe_stdio(slave))
            .spawn()
            .expect("spawn --tui");

        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline {
            if let Ok(n) = read_nonblocking(master, &mut buf) {
                seen.extend_from_slice(&buf[..n]);
            }
            if strip_ansi(&seen).contains("PtyVisibleTitle") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let text = strip_ansi(&seen);
        assert!(text.contains("PtyVisibleTitle"), "the TUI must draw the session title, got:\n{text}");
        // Something is on screen before the sessions are read, so a herdr popup is never blank.
        // (The renderer moves the cursor over blank cells, so stripped text loses the space.)
        let loading = text.find("Reading")
            .unwrap_or_else(|| panic!("a loading line must be drawn first ({name}), got:\n{text:?}"));
        assert!(loading < text.find("PtyVisibleTitle").unwrap(), "the loading line must come before the list");

        write_master(master, quit_key, &mut seen, Duration::from_secs(5));
        let status = wait_with_timeout_reading(&mut child, master, &mut seen, Duration::from_secs(10));
        let trace = fs::read_to_string(sb.join("tui-trace.log")).unwrap_or_default();
        assert!(status.is_some(),
            "the TUI must exit on {name}; the last frames were:\n{}\nthe child's own trace:\n{}",
            strip_ansi(&seen), trace);
        assert!(status.unwrap().success(), "a clean quit must exit 0 ({name})");
    }
}

/// Enter and ctrl+p open the command list; tab shows the Team pane; ctrl+c still quits.
/// This checks the raw-mode key map end to end, not just the app model.
#[test]
fn tui_opens_the_command_list_and_the_team_tab() {
    let sb = sandbox("palette");
    let sid = "aaaaaaaa-1111-2222-3333-444444444444";
    let dir = sb.join("omp").join("sessions").join("-tmp");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(sb.join("pi").join("sessions")).unwrap();
    fs::create_dir_all(sb.join("claude").join("projects")).unwrap();
    let session = dir.join(format!("2026-10-01T10-00-00-000Z_{sid}.jsonl"));
    fs::write(&session,
        format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{sid}\",\"cwd\":\"/tmp\",\"title\":\"PtyPaletteTitle\"}}\n")).unwrap();
    seed_titles(&sb, &session);

    let (master, slave) = {
        let m: libc_fd::Pair = libc_fd::open_pty();
        (m.master, m.slave)
    };
    set_nonblocking(master);
    let mut child = std::process::Command::new(BIN)
        .arg("--tui")
        .env("SESYNC_DIR", sb.join("state"))
        .env_remove("SESYNC_TEAM_URL")
        .env_remove("SESYNC_TEAM_TOKEN")
        .env_remove("SESYNC_TEAM_MACHINE")
        .env_remove("SESYNC_TEAM_SPACE")
        .env("SESYNC_CONFIG_DIR", sb.join("config"))
        .env("OMP_AGENT_DIR", sb.join("omp"))
        .env("PI_AGENT_DIR", sb.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
        .env("HOME", sb.join("home"))
        .env("USERPROFILE", sb.join("home"))
        .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
        .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
        .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
        .env("OPENCODE_BIN", sb.join("no-opencode-bin"))
        .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
        .env("SESYNC_CONV", sesync_conv())
        .env("SESYNC_TRACE", sb.join("tui-trace.log"))
        .env("TERM", "xterm-256color")
        .stdin(unsafe_stdio(slave))
        .stdout(unsafe_stdio(slave))
        .stderr(unsafe_stdio(slave))
        .spawn()
        .expect("spawn --tui");
    set_winsize(master, 30, 110);

    let wait_for = |needle: &str, master: i32, seen: &mut Vec<u8>| -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline {
            if let Ok(n) = read_nonblocking(master, &mut buf) {
                seen.extend_from_slice(&buf[..n]);
            }
            let text = strip_ansi(seen);
            if text.contains(needle) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        strip_ansi(seen)
    };

    let text = wait_for("PtyPaletteTitle", master, &mut Vec::new());
    assert!(text.contains("PtyPaletteTitle"), "the list must be drawn:\n{text}");

    let checked: &mut Vec<u8> = &mut Vec::new();
    write_master(master, b"\x10", checked, Duration::from_secs(5)); // ctrl+p opens the command list (Enter opens the session menu)
    let text = wait_for("Rename session", master, checked);
    assert!(text.contains("command:"), "the command list must show its input line:\n{text}");
    write_master(master, b"\x10", checked, Duration::from_secs(5)); // ctrl+p closes it again
    let _ = wait_for("PtyPaletteTitle", master, checked);

    write_master(master, b"\t", checked, Duration::from_secs(5)); // tab moves to the Team pane
    let text = wait_for("Not in a team yet", master, checked);
    assert!(text.contains("Join a team"), "the Team pane must say how to join a team:\n{text}");

    write_master(master, b"\x03", checked, Duration::from_secs(5)); // ctrl+c copies the path and reminds that q quits
    let text = wait_for("press q to quit", master, checked);
    assert!(text.contains("copied"), "ctrl+c must say what was copied:\n{text}");
    write_master(master, b"q", checked, Duration::from_secs(5));
    let status = wait_with_timeout_reading(&mut child, master, checked, Duration::from_secs(10));
    assert!(status.is_some(), "the TUI must exit on q after a copy");
    assert!(status.unwrap().success(), "a clean quit must exit 0");
}

/// Enter on a session opens its menu; the mirror row opens the picker; unticking a harness and
/// confirming shows the chosen set and returns to the list. This is the new per-session flow end
/// to end, not just the app model.
#[test]
fn tui_session_menu_opens_the_mirror_picker_and_confirms() {
    let sb = sandbox("menu");
    let sid = "aaaaaaaa-1111-2222-3333-444444444444";
    let dir = sb.join("omp").join("sessions").join("-tmp");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(sb.join("pi").join("sessions")).unwrap();
    fs::create_dir_all(sb.join("claude").join("projects")).unwrap();
    let text = "hello from the tui mirror test ".repeat(30);
    let session = dir.join(format!("2026-10-01T10-00-00-000Z_{sid}.jsonl"));
    fs::write(&session,
        format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{sid}\",\"cwd\":\"/tmp\",\"title\":\"PtyMenuTitle\"}}\n\
{{\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"2026-10-01T10:00:01.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n")).unwrap();
    seed_titles(&sb, &session);

    let (master, slave) = {
        let m: libc_fd::Pair = libc_fd::open_pty();
        (m.master, m.slave)
    };
    set_nonblocking(master);
    let mut child = std::process::Command::new(BIN)
        .arg("--tui")
        .env("SESYNC_DIR", sb.join("state"))
        .env_remove("SESYNC_TEAM_URL")
        .env_remove("SESYNC_TEAM_TOKEN")
        .env_remove("SESYNC_TEAM_MACHINE")
        .env_remove("SESYNC_TEAM_SPACE")
        .env("SESYNC_CONFIG_DIR", sb.join("config"))
        .env("OMP_AGENT_DIR", sb.join("omp"))
        .env("PI_AGENT_DIR", sb.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
        .env("HOME", sb.join("home"))
        .env("USERPROFILE", sb.join("home"))
        .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
        .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
        .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
        .env("OPENCODE_BIN", sb.join("no-opencode-bin"))
        .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
        .env("SESYNC_CONV", sesync_conv())
        .env("SESYNC_TRACE", sb.join("tui-trace.log"))
        .env("TERM", "xterm-256color")
        .stdin(unsafe_stdio(slave))
        .stdout(unsafe_stdio(slave))
        .stderr(unsafe_stdio(slave))
        .spawn()
        .expect("spawn --tui");
    set_winsize(master, 30, 110);

    let wait_for = |needle: &str, master: i32, seen: &mut Vec<u8>| -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline {
            if let Ok(n) = read_nonblocking(master, &mut buf) {
                seen.extend_from_slice(&buf[..n]);
            }
            let text = strip_ansi(seen);
            if text.contains(needle) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        strip_ansi(seen)
    };

    let seen = &mut Vec::new();
    let text = wait_for("PtyMenuTitle", master, seen);
    assert!(text.contains("PtyMenuTitle"), "the list must be drawn:\n{text}");

    write_master(master, b"\r", seen, Duration::from_secs(5)); // Enter opens the selected session's menu
    let text = wait_for("up/down move", master, seen);
    assert!(text.contains("Mark / unmark for team"), "the session menu must be drawn:\n{text}");

    write_master(master, b"jjj\r", seen, Duration::from_secs(5)); // down three rows, past Open in herdr, Rename and Mark, to Mirror to harness, then run it
    let text = wait_for("space tick", master, seen);
    assert!(text.contains("[ ] π pi") && text.contains("[ ] ⋆ claude"),
        "a fresh picker starts with nothing ticked, each harness behind its icon:\n{text}");

    write_master(master, b"j \r", seen, Duration::from_secs(5)); // tick claude only, confirm
    let text = wait_for("sync with: claude", master, seen);
    assert!(text.contains("sync with: claude"),
        "confirming must name the chosen harnesses:\n{text}");

    write_master(master, b"q", seen, Duration::from_secs(5));
    let status = wait_with_timeout_reading(&mut child, master, seen, Duration::from_secs(10));
    let trace = fs::read_to_string(sb.join("tui-trace.log")).unwrap_or_default();
    assert!(status.is_some(),
        "the TUI must exit on q; the last frames were:\n{}\nthe child's own trace:\n{}",
        strip_ansi(&seen), trace);
    assert!(status.unwrap().success(), "a clean quit must exit 0");

    // The choice must have been saved, and the next pass must write only the chosen harness.
    let once_out = sb.join("once.out");
    let once_err = sb.join("once.err");
    let mut pass = std::process::Command::new(BIN)
        .arg("--once")
        .env("SESYNC_DIR", sb.join("state"))
        .env_remove("SESYNC_TEAM_URL")
        .env_remove("SESYNC_TEAM_TOKEN")
        .env_remove("SESYNC_TEAM_MACHINE")
        .env_remove("SESYNC_TEAM_SPACE")
        .env("SESYNC_CONFIG_DIR", sb.join("config"))
        .env("OMP_AGENT_DIR", sb.join("omp"))
        .env("PI_AGENT_DIR", sb.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
        .env("HOME", sb.join("home"))
        .env("USERPROFILE", sb.join("home"))
        .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
        .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
        .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
        .env("OPENCODE_BIN", sb.join("no-opencode-bin"))
        .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
        .env("SESYNC_CONV", sesync_conv())
        .env("SESYNC_QUIET", "0")
        .stdout(std::process::Stdio::from(fs::File::create(&once_out).unwrap()))
        .stderr(std::process::Stdio::from(fs::File::create(&once_err).unwrap()))
        .spawn()
        .expect("run --once after the TUI");
    let status = wait_with_timeout(&mut pass, Duration::from_secs(30))
        .unwrap_or_else(|| panic!("--once did not finish within 30 s"));
    assert!(status.success(), "{}", fs::read_to_string(&once_err).unwrap_or_default());

    fn jsonl(root: &std::path::Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = fs::read_dir(root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() { out.extend(jsonl(&p)); }
                else if p.extension().map_or(false, |x| x == "jsonl") { out.push(p); }
            }
        }
        out
    }
    let claude = jsonl(&sb.join("claude").join("projects"));
    assert_eq!(claude.len(), 1, "the chosen claude mirror must be written");
    let body = fs::read_to_string(&claude[0]).unwrap();
    assert!(body.contains("hello from the tui mirror test"), "the conversation must be carried");
    assert!(jsonl(&sb.join("pi").join("sessions")).is_empty(), "the unticked pi target must not be written");
}

// Minimal pty helpers over libc, kept local so no extra crate is needed for tests.
mod libc_fd {
    extern "C" {
        fn openpty(master: *mut i32, slave: *mut i32, name: *mut u8, t: *const u8, w: *const u8) -> i32;
    }
    pub struct Pair { pub master: i32, pub slave: i32 }
    pub fn open_pty() -> Pair {
        let mut m = 0;
        let mut s = 0;
        let r = unsafe { openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
        assert_eq!(r, 0, "openpty failed");
        Pair { master: m, slave: s }
    }
}

fn unsafe_stdio(fd: i32) -> std::process::Stdio {
    use std::os::unix::io::FromRawFd;
    unsafe { std::process::Stdio::from_raw_fd(libc_dup(fd)) }
}

fn libc_dup(fd: i32) -> i32 {
    extern "C" { fn dup(fd: i32) -> i32; }
    let d = unsafe { dup(fd) };
    assert!(d >= 0);
    d
}

/// Read until `needle` is on screen or the deadline passes.
fn wait_for_text(fd: i32, needle: &str, seen: &mut Vec<u8>, d: Duration) {
    let deadline = Instant::now() + d;
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline && !strip_ansi(seen).contains(needle) {
        if let Ok(n) = read_nonblocking(fd, &mut buf) {
            seen.extend_from_slice(&buf[..n]);
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(strip_ansi(seen).contains(needle), "never showed {needle:?}:\n{}", strip_ansi(seen));
}

/// Make the master non-blocking so no read or write can wait forever on the pty's buffer.
fn set_nonblocking(fd: i32) {
    extern "C" { fn fcntl(fd: i32, cmd: i32, ...) -> i32; }
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    // Linux's O_NONBLOCK is 0o4000; Darwin and the BSDs use 0x4. On macOS the old 0o4000 was a
    // different flag, so reads and writes stayed blocking and could hang the test.
    #[cfg(target_os = "linux")]
    const O_NONBLOCK: i32 = 0o4000;
    #[cfg(not(target_os = "linux"))]
    const O_NONBLOCK: i32 = 0x4;
    unsafe {
        let flags = fcntl(fd, F_GETFL);
        assert!(flags >= 0, "fcntl(F_GETFL) failed: {}", std::io::Error::last_os_error());
        let r = fcntl(fd, F_SETFL, flags | O_NONBLOCK);
        assert!(r >= 0, "fcntl(F_SETFL) failed: {}", std::io::Error::last_os_error());
    }
}

/// Read whatever is ready without blocking, so the deadline in the caller is honoured.
fn read_nonblocking(fd: i32, buf: &mut [u8]) -> std::io::Result<usize> {
    extern "C" { fn read(fd: i32, b: *mut std::ffi::c_void, n: usize) -> isize; }
    let n = unsafe { read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n as usize) }
}

fn write_nonblocking(fd: i32, buf: &[u8]) -> std::io::Result<usize> {
    extern "C" { fn write(fd: i32, b: *const std::ffi::c_void, n: usize) -> isize; }
    let n = unsafe { write(fd, buf.as_ptr().cast(), buf.len()) };
    if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n as usize) }
}

/// Drain the screen the TUI writes, so it never blocks on its own output while we feed keys.
fn drain_master(fd: i32, seen: &mut Vec<u8>) {
    let mut buf = [0u8; 4096];
    for _ in 0..32 {
        match read_nonblocking(fd, &mut buf) {
            Ok(0) => break,
            Ok(n) => seen.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => break,
            Err(_) => break,
        }
    }
}

/// Write to the pty master with an end, draining the screen while the pty's input queue is full.
fn write_master(fd: i32, bytes: &[u8], seen: &mut Vec<u8>, d: Duration) {
    let end = Instant::now() + d;
    let mut off = 0;
    while off < bytes.len() {
        drain_master(fd, seen);
        match write_nonblocking(fd, &bytes[off..]) {
            Ok(0) => panic!("pty master stopped accepting input"),
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => panic!("writing to the pty master failed: {e}"),
        }
        if off == bytes.len() {
            break;
        }
        if Instant::now() >= end {
            panic!("the TUI did not read {} bytes of input within {d:?}", bytes.len() - off);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drain_master(fd, seen);
}

/// A swipe arrives as hundreds of wheel events at once. Every one is read, and what follows them
/// too: crossterm's default reader left all but the first 1 KiB unread until more input came, so
/// a fast scroll stopped part way.
#[test]
fn a_burst_of_wheel_events_is_read_to_its_end() {
    let sb = sandbox("burst");
    let sid = "aaaaaaaa-1111-2222-3333-444444444444";
    let dir = sb.join("omp").join("sessions").join("-tmp");
    fs::create_dir_all(&dir).unwrap();
    let session = dir.join(format!("2026-10-01T10-00-00-000Z_{sid}.jsonl"));
    let mut text = format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{sid}\",\"cwd\":\"/tmp\",\"title\":\"PtyBurstTitle\"}}\n");
    for i in 0..200 {
        text.push_str(&format!("{{\"type\":\"message\",\"id\":\"m{i}\",\"message\":{{\"role\":\"user\",\"content\":\"turn {i}\"}}}}\n"));
    }
    fs::write(&session, text).unwrap();
    seed_titles(&sb, &session);
    let tmp = sb.join("tmp");
    fs::create_dir_all(&tmp).unwrap();

    let (master, slave) = {
        let pair = libc_fd::open_pty();
        (pair.master, pair.slave)
    };
    set_nonblocking(master);
    set_winsize(master, 30, 100);
    let mut child = std::process::Command::new(BIN)
        .arg("--tui")
        .env("SESYNC_DIR", sb.join("state"))
        .env_remove("SESYNC_TEAM_URL")
        .env_remove("SESYNC_TEAM_TOKEN")
        .env_remove("SESYNC_TEAM_MACHINE")
        .env_remove("SESYNC_TEAM_SPACE")
        .env("SESYNC_CONFIG_DIR", sb.join("config"))
        .env("OMP_AGENT_DIR", sb.join("omp"))
        .env("PI_AGENT_DIR", sb.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sb.join("spidair"))
        .env("HOME", sb.join("home"))
        .env("USERPROFILE", sb.join("home"))
        .env("ANTIGRAVITY_CLI_HOME", sb.join("antigravity"))
        .env("CLAUDE_CONFIG_DIR", sb.join("claude"))
        .env("OPENCODE_DB", sb.join("no-opencode").join("opencode.db"))
        .env("OPENCODE_BIN", sb.join("no-opencode-bin"))
        .env("SESYNC_LOCK", sb.join("no-sesync_lock"))
        .env("SESYNC_CONV", sesync_conv())
        .env("TERM", "xterm-256color")
        .env("TMPDIR", &tmp)
        .stdin(unsafe_stdio(slave))
        .stdout(unsafe_stdio(slave))
        .stderr(unsafe_stdio(slave))
        .spawn()
        .expect("spawn --tui");

    let mut seen = Vec::new();
    wait_for_text(master, "PtyBurstTitle", &mut seen, Duration::from_secs(15));
    write_master(master, b"t", &mut seen, Duration::from_secs(5));
    wait_for_text(master, "newest", &mut seen, Duration::from_secs(15));

    // About 2.8 KB of wheel-ups, then q (back to the list) and q (quit), in one write. The pty's
    // input queue is small (about 1 KB on macOS), so keep draining the screen meanwhile.
    let mut burst = b"\x1b[<64;10;10M".repeat(230);
    burst.extend_from_slice(b"qq");
    write_master(master, &burst, &mut seen, Duration::from_secs(10));
    let status = wait_with_timeout_reading(&mut child, master, &mut seen, Duration::from_secs(10));
    assert!(status.is_some_and(|s| s.success()), "the keys after the burst were never read");
    // The reader's scratch folder, where converted conversations go, does not outlive the TUI.
    let left: Vec<String> = fs::read_dir(&tmp).unwrap().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("sesync-chat-"))
        .collect();
    assert!(left.is_empty(), "left in the temp folder after quitting: {left:?}");
    let _ = fs::remove_dir_all(&sb);
}

fn wait_with_timeout(child: &mut std::process::Child, d: Duration) -> Option<std::process::ExitStatus> {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let reap = Instant::now() + Duration::from_secs(2);
    while Instant::now() < reap {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// The same wait, but the master keeps being drained: the TUI paints the theme background on
/// every cell, so one frame is tens of kilobytes; a test that stops reading leaves most of it
/// in the pty buffer, and the child's next write then blocks forever — it would never poll
/// again and never see the `q`. macOS's pty buffer is much smaller than Linux's, where this
/// used to fit.
fn wait_with_timeout_reading(
    child: &mut std::process::Child, fd: i32, seen: &mut Vec<u8>, d: Duration,
) -> Option<std::process::ExitStatus> {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if let Ok(Some(s)) = child.try_wait() {
            return Some(s);
        }
        drain_master(fd, seen);
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let reap = Instant::now() + Duration::from_secs(2);
    while Instant::now() < reap {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Drop CSI and OSC escape sequences so the check reads the text the screen shows.
fn strip_ansi(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&n) { break; }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' { break; }
                    }
                }
                _ => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Give the pty a real window size. Without it ratatui sees a 0x0 frame and draws nothing.
fn set_winsize(fd: i32, rows: u16, cols: u16) {
    #[repr(C)]
    struct Winsize { row: u16, col: u16, xpixel: u16, ypixel: u16 }
    extern "C" { fn ioctl(fd: i32, req: u64, ...) -> i32; }
    // The request number differs by platform: Linux 0x5414, macOS/BSD 0x80087467.
    #[cfg(target_os = "linux")]
    const TIOCSWINSZ: u64 = 0x5414;
    #[cfg(not(target_os = "linux"))]
    const TIOCSWINSZ: u64 = 0x8008_7467;
    let ws = Winsize { row: rows, col: cols, xpixel: 0, ypixel: 0 };
    let r = unsafe { ioctl(fd, TIOCSWINSZ, &ws as *const Winsize) };
    assert_eq!(r, 0, "TIOCSWINSZ failed");
}
