//! The `sesync bridge` commands as processes: what Ctrl-C ends, what `reach` writes, and a team service that is down
//! when the bridge starts.

#![cfg(unix)]

#[path = "support/fake_cli.rs"]
mod fake_cli;
#[path = "support/sesync_cmd.rs"]
mod sesync_cmd;
#[path = "support/stub_http.rs"]
mod stub_http;

use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-review-bridge-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Killed when dropped, so a failed test leaves no bridge behind.
struct Serving(Child, Receiver<String>);

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Serving {
    fn start(dir: &Path, envs: &[(&str, String)]) -> Serving {
        let mut command = sesync_cmd::sesync_cmd(dir, &dir.join("config"));
        command
            .args([
                "bridge",
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--allow",
                "127.0.0.0/8",
                "--no-usage",
                "--herdr-socket",
            ])
            .arg(dir.join("no-herdr.sock"));
        for (name, value) in envs {
            command.env(name, value);
        }
        let mut child = command.stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (sent, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = sent.send(line);
            }
        });
        Serving(child, lines)
    }

    /// The first line holding `what`.
    fn line(&self, what: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        let mut seen = Vec::new();
        while let Ok(line) = self.1.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if line.contains(what) {
                return line;
            }
            seen.push(line);
        }
        panic!("no line with {what:?} within {within:?}: {seen:#?}");
    }
}

#[test]
fn ctrl_c_stops_the_bridge_while_a_request_is_running() {
    let dir = sandbox("ctrl-c");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let asked = dir.join("asked");
    fake_cli::stage(
        &bin.join("spidair"),
        &format!("touch '{}'\nexec sleep 30\n", asked.display()),
    );
    let mut bridge = Serving::start(&dir, &[("PATH", format!("{}:/usr/bin:/bin", bin.display()))]);
    let line = bridge.line("listening on ws://", Duration::from_secs(20));
    let address = line
        .split("ws://")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let bridge_dir = dir.join("config").join("bridge");
    let keys = sesync::bridge::keys::load_or_create(&bridge_dir.join("server.key")).unwrap();
    let (_, token) =
        sesync::bridge::devices::create(&bridge_dir, "test", sesync::bridge::devices::Kind::Machine, 1).unwrap();
    let machine = sesync::machines::store::Machine {
        name: "it".into(),
        endpoint: format!("ws://{address}"),
        device_token: token,
        public_key_b64: keys.public_key_b64(),
        grant_device_id: None,
        local_endpoint: None,
        reach: None,
        saved_in: None,
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let Ok((mut writer, mut reader)) = sesync::machines::client::connect(&machine).await else {
                return;
            };
            let params = json!({"terminal": "term_a", "command": "/model"});
            let _ = sesync::machines::client::call(&mut writer, &mut reader, "session.commandChoices", params).await;
        });
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !asked.exists() {
        assert!(Instant::now() < deadline, "the request never reached the engine");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = bridge.0.id().to_string();
    assert!(std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .unwrap()
        .success());
    let deadline = Instant::now() + Duration::from_secs(4);
    while bridge.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the bridge still runs after Ctrl-C");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn reach_changes_only_what_it_was_asked_to() {
    let dir = sandbox("reach");
    let bridge_dir = dir.join("config").join("bridge");
    std::fs::create_dir_all(&bridge_dir).unwrap();
    std::fs::write(bridge_dir.join("settings.json"), r#"{"endpoint":"ws://10.0.0.1:6768"}"#).unwrap();
    let out = sesync_cmd::sesync_cmd(&dir, &dir.join("config"))
        .args(["bridge", "reach", "outbound-only"])
        .env("SESYNC_CHECK_SECONDS", "30")
        .env("SESYNC_MACHINE", "tmp-name")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(bridge_dir.join("settings.json")).unwrap();
    assert!(!text.contains("tmp-name") && !text.contains("checkSeconds"), "{text}");
    assert!(text.contains("outbound-only"), "{text}");
}

#[test]
fn a_team_service_that_is_down_neither_holds_back_the_listener_nor_turns_the_team_off() {
    use sesync_team::membership::{device_entry, Device, MemberList};
    let dir = sandbox("register");
    let asked: Arc<Mutex<Vec<Value>>> = Default::default();
    let seen = Arc::clone(&asked);
    let base = stub_http::serve(move |path, body| {
        if path == "/v1/machines/register" {
            seen.lock().unwrap().push(body.clone());
        }
        (503, json!({"error": "down", "code": "store_unavailable"}))
    });
    let admin = Device::generate();
    let list = MemberList::new(1, vec![device_entry(&admin)])
        .for_space("t")
        .sign(&admin);
    let credential = sesync::team_join::Credential {
        space: "t".into(),
        member: "alice".into(),
        machine: "the-joined-name".into(),
        token: "t".into(),
        admin_public: Some(admin.public_key().to_vec()),
        signed_list: Some(list.to_bytes()),
        list_version: Some(1),
        server: Some(base.clone()),
    };
    let config = dir.join("config");
    sesync::team_join::save(&sesync::team_join::credential_path(&config, "t"), &credential).unwrap();
    let bridge = Serving::start(&dir, &[("SESYNC_TEAM_URL", base), ("SESYNC_TEAM_SPACE", "t".into())]);
    bridge.line("listening on ws://", Duration::from_secs(8));
    // One registration tries four times; a later try is a new one.
    let deadline = Instant::now() + Duration::from_secs(90);
    while asked.lock().unwrap().len() < 5 {
        assert!(
            Instant::now() < deadline,
            "tried {} times and gave up",
            asked.lock().unwrap().len()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(asked.lock().unwrap()[0]["machine"], "the-joined-name");
}
