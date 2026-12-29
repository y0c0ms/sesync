//! What opening a long chat may cost the bridge. The real `sesync bridge serve` runs in a sandboxed HOME that holds one
//! made-up omp session of 200 MB, a client opens its chat as the phone does, pages back and receives a new message, and
//! the kernel's own counts for the process are held against a budget: peak resident memory, bytes read, processor time.
//!
//! Bytes and processor time, not the clock: they are the same on a busy machine.

#![cfg(target_os = "linux")]

use serde_json::{json, Value};
use sesync::bridge::{devices, keys};
use sesync::machines::{client, store::Machine};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const SESSION_BYTES: u64 = 200 * 1024 * 1024;
/// The phone's first window (`INITIAL_LIMIT`), and its page.
const WINDOW: usize = 40;

/// Peak resident memory of the whole visit. An idle bridge has 24 MB (`bridge_resources.rs`); the rest is the longest
/// line of the session twice (as bytes and as a record) and 64 bytes for each of its records.
const MEMORY_KB: u64 = 64 * 1024;
/// Processor time of the open, which reads the file once. A debug build takes about ten times what a release build does.
const OPEN_CPU_MS: u64 = if cfg!(debug_assertions) { 15_000 } else { 1_500 };
/// What everything after the open may read and compute: a page, or a message that arrives. Most of a message's is not the
/// chat's: the session list looks for a changed title in the last 3 MB of a file that moved.
const STEP_BYTES: u64 = SESSION_BYTES / 50;
const STEP_CPU_MS: u64 = 300;

/// The bridge of one test, killed and removed with its sandbox when the test ends either way.
struct Running {
    child: Child,
    sandbox: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.sandbox);
    }
}

/// What the kernel counted for a process.
#[derive(Debug, Clone, Copy)]
struct Cost {
    read: u64,
    cpu_ms: u64,
}

impl Running {
    fn proc(&self, file: &str) -> String {
        std::fs::read_to_string(format!("/proc/{}/{file}", self.child.id())).expect("the bridge is running")
    }

    fn field(&self, file: &str, name: &str) -> u64 {
        let text = self.proc(file);
        let line = text.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("{name} is reported"));
        line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).expect("a number")
    }

    fn peak_kb(&self) -> u64 {
        self.field("status", "VmHWM:")
    }

    /// Starts the peak over from what is resident now.
    fn forget_peak(&self) {
        std::fs::write(format!("/proc/{}/clear_refs", self.child.id()), "5").expect("the peak can be reset");
    }

    fn cost(&self) -> Cost {
        let stat = self.proc("stat");
        // The name may hold spaces; the numbers start after its bracket, at the third field.
        let numbers: Vec<&str> = stat[stat.rfind(')').unwrap() + 1..].split_whitespace().collect();
        let ticks: u64 = [numbers[11], numbers[12]].iter().map(|n| n.parse::<u64>().unwrap()).sum();
        Cost { read: self.field("io", "rchar:"), cpu_ms: ticks * 10 }
    }

    /// What was spent since `before`.
    fn since(&self, before: Cost) -> Cost {
        let now = self.cost();
        Cost { read: now.read - before.read, cpu_ms: now.cpu_ms - before.cpu_ms }
    }
}

fn filler(bytes: usize, seed: usize) -> String {
    let mut text = String::with_capacity(bytes + 32);
    let mut n = seed;
    while text.len() < bytes {
        n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        text.push_str(&format!("line {} of \"output\"\n", n >> 40));
    }
    text
}

fn record(n: usize, parent: Option<usize>, message: Value) -> Value {
    json!({
        "type": "message", "id": format!("{n:08x}"), "parentId": parent.map(|p| format!("{p:08x}")),
        "timestamp": "2026-12-01T10:00:00.000Z", "message": message,
    })
}

/// A session as a long day of agent work leaves it: prompts, answers with thinking, tool calls with results from 1 to
/// 12 KB, hidden state between them, a photo of 4 MB now and then, and an answer that was taken back (a branch nobody
/// sees). It was never compacted, so all of it is the live window. Returns the ids of its rows, oldest first.
fn made_up_session(path: &Path) -> Vec<String> {
    let mut out = BufWriter::new(File::create(path).unwrap());
    let mut written = 0u64;
    let mut line = |value: Value| {
        let text = format!("{value}\n");
        out.write_all(text.as_bytes()).unwrap();
        written += text.len() as u64;
        written
    };
    line(json!({ "type": "session", "version": 3, "id": "made-up", "timestamp": "2026-12-01T10:00:00.000Z", "cwd": "/work/made-up" }));
    let mut rows = Vec::new();
    let mut parent = None;
    let mut n = 0;
    loop {
        n += 1;
        let text = |t: String| json!({ "type": "text", "text": t });
        let message = match n % 8 {
            0 if n % 4_000 == 0 => json!({ "role": "user", "content": [text(format!("photo {n}")), { "type": "image", "mimeType": "image/png", "data": "iVBORw0K".repeat(512 * 1024) }] }),
            0 => json!({ "role": "user", "content": [text(format!("prompt {n}"))] }),
            2 | 4 | 6 => json!({ "role": "toolResult", "toolCallId": format!("call_{}", n - 1), "toolName": "bash", "content": [text(filler(1_000 + (n * 7_919) % 11_000, n))] }),
            7 => {
                line(json!({ "type": "custom", "id": format!("c{n:07x}"), "parentId": parent.map(|p: usize| format!("{p:08x}")), "customType": "state", "data": filler(400, n) }));
                json!({ "role": "assistant", "model": "m", "provider": "p", "stopReason": "stop", "content": [text(filler(1_500, n))], "usage": { "input": 9, "output": 4, "cacheRead": 2, "cacheWrite": 3 } })
            }
            _ => json!({ "role": "assistant", "model": "m", "provider": "p", "stopReason": "toolUse", "content": [
                { "type": "thinking", "thinking": filler(600, n) },
                { "type": "toolCall", "id": format!("call_{n}"), "name": "bash", "arguments": { "command": filler(200, n) } },
            ] }),
        };
        if n % 500 == 0 {
            line(record(n + 0x4000_0000, parent, json!({ "role": "assistant", "content": [text("taken back".into())] })));
        }
        rows.push(format!("{n:08x}"));
        let size = line(record(n, parent, message));
        parent = Some(n);
        if size >= SESSION_BYTES {
            break;
        }
    }
    out.flush().unwrap();
    rows
}

/// Starts the bridge over a sandboxed HOME, with one paired client.
fn serve(sandbox: PathBuf) -> (Running, Machine) {
    let config = sandbox.join("config");
    let bridge = config.join("bridge");
    std::fs::create_dir_all(&bridge).unwrap();
    let public_key_b64 = keys::load_or_create(&bridge.join("server.key")).unwrap().public_key_b64();
    let (_, token) = devices::create(&bridge, "phone", devices::Kind::Phone, 1_000).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_sesync"))
        .args(["bridge", "serve", "--listen", &format!("127.0.0.1:{port}"), "--allow", "127.0.0.1/32", "--no-ntfy", "--no-usage"])
        .arg("--herdr-socket")
        .arg(sandbox.join("no-herdr.sock"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &sandbox)
        .env("SESYNC_CONFIG_DIR", &config)
        .env("SESYNC_LOCK", sandbox.join("no-sesync-lock"))
        .env("SESYNC_LOCK_DIR", sandbox.join("locks"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the sesync binary starts");
    let stderr = child.stderr.take().unwrap();
    let running = Running { child, sandbox };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    while !rx.recv_timeout(Duration::from_secs(20)).expect("the bridge starts serving").contains("listening") {}
    let machine = Machine {
        name: "it".into(),
        endpoint: format!("ws://127.0.0.1:{port}"),
        device_token: token,
        public_key_b64,
        grant_device_id: None,
        local_endpoint: None,
        reach: None,
        saved_in: None,
    };
    (running, machine)
}

/// The next frame of the subscription.
async fn frame(reader: &mut client::Reader) -> Value {
    let next = tokio::time::timeout(Duration::from_secs(120), reader.next()).await.expect("a frame in time");
    let frame = next.unwrap().expect("the connection stays open");
    frame["result"].clone()
}

fn ids(frame: &Value) -> Vec<&str> {
    frame["messages"].as_array().unwrap_or_else(|| panic!("no messages: {frame}")).iter().map(|m| m["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_of_200_mb_opens_pages_and_follows_within_its_budget() {
    let sandbox = std::env::temp_dir().join(format!("sesync-chat-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sandbox);
    let project = sandbox.join(".omp/agent/sessions/-work-made-up");
    std::fs::create_dir_all(&project).unwrap();
    let journal = project.join("2026-12-01T10-00-00-000Z_aaaaaaaa-1111-2222-3333-444444444444.jsonl");
    let (bridge, machine) = serve(sandbox);
    let rows = made_up_session(&journal);
    let (mut writer, mut reader) = client::connect(&machine).await.unwrap();
    let list = client::call(&mut writer, &mut reader, "worktree.ps", json!({})).await.unwrap();
    let session = list["worktrees"][0]["sessionId"].as_str().unwrap_or_else(|| panic!("the session is listed: {list}")).to_string();
    bridge.forget_peak();

    // The open: the newest rows, for one read of the file.
    let before = bridge.cost();
    let chat = json!({ "agent": "omp", "sessionId": session, "limit": WINDOW });
    let mut subscribe = chat.clone();
    subscribe["subscriptionId"] = json!("chat-1");
    writer.request("nativeChat.subscribe", subscribe).await.unwrap();
    let first = frame(&mut reader).await;
    let open = bridge.since(before);
    let open_peak = bridge.peak_kb();
    eprintln!("open: {open:?}, peak {open_peak} kB");
    assert_eq!((&first["type"], &first["hasMore"]), (&json!("snapshot"), &json!(true)));
    assert_eq!(ids(&first), rows[rows.len() - WINDOW..]);

    // Back through the chat, a page at a time, as the phone scrolls.
    let before = bridge.cost();
    let mut cursor = first["beforeOffset"].clone();
    let mut end = rows.len() - WINDOW;
    const PAGES: usize = 10;
    for _ in 0..PAGES {
        let mut older = chat.clone();
        older["beforeOffset"] = cursor;
        let page = client::call(&mut writer, &mut reader, "nativeChat.readSession", older).await.unwrap();
        assert_eq!(ids(&page), rows[end - WINDOW..end]);
        cursor = page["beforeOffset"].clone();
        end -= WINDOW;
    }
    let pages = bridge.since(before);
    eprintln!("{PAGES} pages: {pages:?}, peak {} kB", bridge.peak_kb());

    // Messages arrive while the chat is open.
    let before = bridge.cost();
    const ARRIVALS: usize = 3;
    let mut parent = rows.len();
    for _ in 0..ARRIVALS {
        let said = record(parent + 1, Some(parent), json!({ "role": "user", "content": "one more" }));
        writeln!(std::fs::OpenOptions::new().append(true).open(&journal).unwrap(), "{said}").unwrap();
        parent += 1;
        let arrived = frame(&mut reader).await;
        assert_eq!(arrived["type"], "appended", "{arrived}");
        assert_eq!(ids(&arrived), [format!("{parent:08x}")]);
    }
    let arrivals = bridge.since(before);
    let peak = bridge.peak_kb();
    eprintln!("{ARRIVALS} arrivals: {arrivals:?}, peak {peak} kB");

    assert!(peak < MEMORY_KB, "the chat took {peak} kB at its peak (the open {open_peak} kB); the budget is {MEMORY_KB} kB");
    assert!(open.read < SESSION_BYTES * 11 / 10, "the open read {} bytes: more than the file once", open.read);
    assert!(open.cpu_ms < OPEN_CPU_MS, "the open took {} ms of processor time; the budget is {OPEN_CPU_MS} ms", open.cpu_ms);
    for (what, cost, steps) in [("a page", pages, PAGES as u64), ("a new message", arrivals, ARRIVALS as u64)] {
        assert!(cost.read < STEP_BYTES * steps, "{what} read {} bytes; the budget is {STEP_BYTES}", cost.read / steps);
        assert!(cost.cpu_ms < STEP_CPU_MS * steps, "{what} took {} ms of processor time; the budget is {STEP_CPU_MS} ms", cost.cpu_ms / steps);
    }
}
