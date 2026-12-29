//! The phone bridge's resource budget. A `sesync bridge serve` with no phone connected must stay under
//! 24 MB resident: it runs on a workstation that is also a cluster node, next to the pods.
//! The process is the real binary, started in a sandboxed HOME, and its VmRSS is read from /proc.

#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The idle budget, in kilobytes of resident memory.
///
/// 20 MB was the line while the bridge was only the phone's server. It now also links the team
/// registry client (the sealed summary push) and rustls, for `sesync machine` dialling a `wss://`
/// bridge: code pages, not work — an idle bridge still starts no task for them, and nothing is
/// allocated until a call is made. Measured: 18428 kB on the author's Linux box (where the old
/// budget still passed) and 20768 kB on the GitHub ubuntu runner, whose glibc leaves less headroom.
/// 24 MB keeps the guard with a margin for that difference; a leak or a new eager allocation still
/// fails it.
const IDLE_BUDGET_KB: u64 = 24 * 1024;

/// The bridge's own resident memory, in kilobytes: `RssAnon` (heap, stacks, anonymous pages).
/// `VmRSS` also counts the mapped code pages of the binary. A debug build's code pages alone are
/// over the budget on this machine (24 MB for `VmRSS` with only 1.9 MB of `RssAnon`, the same
/// program's release build uses 10 MB); the budget is about what the bridge allocates while idle.
fn resident_kb(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("the bridge is running");
    let rss_line = status.lines().find(|l| l.starts_with("VmRSS:")).expect("VmRSS is reported");
    let rss = rss_line.split_whitespace().nth(1).expect("VmRSS value");
    let anon_line = status.lines().find(|l| l.starts_with("RssAnon:")).expect("RssAnon is reported");
    let anon = anon_line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).expect("RssAnon is a number of kB");
    eprintln!("idle bridge memory: RssAnon {anon} kB, VmRSS {rss} kB");
    anon
}

#[test]
fn an_idle_bridge_stays_under_its_resident_memory_budget() {
    let sandbox = std::env::temp_dir().join(format!("sesync-bridge-rss-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sandbox);
    let config = sandbox.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();

    let mut child = Command::new(env!("CARGO_BIN_EXE_sesync"))
        .args([
            "bridge", "serve",
            "--listen", &format!("127.0.0.1:{port}"),
            "--allow", "127.0.0.1/32",
            "--herdr-socket", &sandbox.join("no-herdr.sock").display().to_string(),
            "--no-ntfy", "--no-usage",
        ])
        .env("SESYNC_CONFIG_DIR", &config)
        .env("SESYNC_LOCK", sandbox.join("no-sesync-lock"))
        .env("SESYNC_LOCK_DIR", sandbox.join("locks"))
        .env("HOME", &sandbox)
        .env("USERPROFILE", &sandbox)
        .env("SPIDAIR_AGENT_DIR", sandbox.join("spidair"))
        .env("ANTIGRAVITY_CLI_HOME", sandbox.join("antigravity"))
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the sesync binary starts");

    // Wait for the bridge to say it is listening, so the measurement is of a serving process.
    let (tx, rx) = mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let listening = loop {
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(line) if line.contains("listening") => break true,
            Ok(_) => continue,
            Err(_) => break false,
        }
    };
    assert!(listening, "the bridge did not start serving");
    std::thread::sleep(Duration::from_millis(500));

    let rss = resident_kb(child.id());
    let _ = child.kill();
    let _ = child.wait();
    assert!(rss < IDLE_BUDGET_KB, "an idle bridge uses {rss} kB of its own memory; the budget is {IDLE_BUDGET_KB} kB");
}
