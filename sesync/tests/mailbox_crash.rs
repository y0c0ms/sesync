//! A queued prompt is typed at most once, also when the bridge stops while it is typing. The envelope is then not acked,
//! so the service hands it out again to the restarted bridge, which must know from its ledger that the prompt was
//! already on its way into the pane. No service and no herdr: the applier runs over a fake pane.

use serde_json::{json, Value};
use sesync::bridge::catalog::{Catalog, Conversation};
use sesync::bridge::herdr::Herdr;
use sesync::bridge::mailbox::{Applier, Ledger, Ports, FILE};
use sesync::bridge::turns::{LockTools, Turns};
use sesync::bridge::v3seal::{self, Ephemeral, MachineKeys, Prompt, Recipient, Target};
use sesync::sealed::Trust;
use sesync_protocol::mailbox::MailItem;
use sesync_team::membership::{device_entry, Device, MemberList};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const NOW: u64 = 1_800_000_000;

struct OneConversation;

impl Catalog for OneConversation {
    fn conversations(&self) -> Result<Vec<Conversation>, String> {
        Ok(vec![Conversation {
            harness: "omp".into(), key: "/work/a/session.jsonl".into(), title: "work".into(), dir: "/work/a".into(),
            updated: 1.0, idents: vec!["session".into()],
        }])
    }
}

/// One pane running the conversation. While a prompt is typed it copies the ledger file aside: what a bridge killed
/// at that moment leaves on disk.
struct Pane {
    typed: Mutex<Vec<String>>,
    ledger: PathBuf,
    killed_state: PathBuf,
}

impl Herdr for Pane {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let pane = json!({ "pane_id": "p", "terminal_id": "t", "tab_id": "tab", "focused": true, "agent_status": "idle" });
        match method {
            "pane.list" => Ok(json!({ "panes": [pane] })),
            "pane.get" => Ok(json!({ "pane": pane })),
            "tab.list" => Ok(json!({ "tabs": [] })),
            "agent.list" => Ok(json!({ "agents": [] })),
            "pane.process_info" => Ok(json!({ "process_info": { "foreground_processes": [{ "argv": ["omp", "--resume", "session"] }] } })),
            "pane.send_text" => {
                self.typed.lock().unwrap().push(params["text"].as_str().unwrap_or_default().to_string());
                let _ = std::fs::copy(&self.ledger, &self.killed_state);
                Ok(json!({}))
            }
            "pane.send_keys" => Ok(json!({})),
            other => Err(format!("this fake pane does not model {other}")),
        }
    }
}

fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sesync-mailbox-crash-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn applier(machine: &Device, dir: &Path, pane: &Arc<Pane>) -> Applier {
    Applier {
        keys: MachineKeys::from_device(crypto_box::SecretKey::from_bytes(machine.box_secret_bytes()), &machine.kem_seed_bytes().unwrap()),
        space: "personal".into(),
        machine: "laptop".into(),
        ledger: Arc::new(Ledger::load(dir).unwrap()),
        ports: Ports {
            catalog: Arc::new(OneConversation),
            herdr: pane.clone(),
            turns: Turns::default(),
            locks: LockTools { sesync_lock: dir.join("no-sesync-lock"), lock_dir: dir.join("locks") },
        },
    }
}

#[test]
fn a_prompt_whose_typing_was_cut_off_by_a_crash_is_not_typed_again() {
    let (before, after) = (sandbox("before"), sandbox("after"));
    let (admin, machine, viewer) = (Device::generate(), Device::generate(), Device::generate());
    let list = MemberList::new(1, [&admin, &machine, &viewer].map(device_entry).to_vec()).sign(&admin);
    let trust = Trust::new(admin.public_key(), list.to_bytes());
    let pane = Arc::new(Pane { typed: Mutex::default(), ledger: before.join(FILE), killed_state: after.join(FILE) });

    let to = Recipient {
        x25519: crypto_box::PublicKey::from_slice(&machine.box_public()).unwrap(),
        kem: machine.kem_public().unwrap(),
    };
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(viewer.private_pkcs8()).unwrap();
    let conversation = OneConversation.conversations().unwrap()[0].worktree_id();
    let prompt = Prompt {
        v: 3, kind: "prompt".into(), id: "p-1".into(), space: "personal".into(), machine: "laptop".into(),
        viewer: "desk".into(), signer: vec![], created: NOW, expires: NOW + 3600,
        target: Target::Conversation(conversation), text: "deploy it".into(), enter: true, sig: vec![],
    };
    let envelope = v3seal::seal(&to, &signer, &prompt, &Ephemeral::random().unwrap(), 64 * 1024).unwrap();
    let item = MailItem { seq: 7, client_id: "p-1".into(), envelope };

    let outcome = applier(&machine, &before, &pane).handle(&item, &trust, NOW).unwrap().expect("an outcome");
    assert_eq!(outcome.outcome, "sent");
    assert_eq!(*pane.typed.lock().unwrap(), ["deploy it"]);

    // The bridge that was killed while typing starts again from what it had written by then, and gets the envelope again.
    let restarted = applier(&machine, &after, &pane);
    let outcome = restarted.handle(&item, &trust, NOW + 60).unwrap().expect("an outcome for the viewer");
    assert_eq!(pane.typed.lock().unwrap().len(), 1, "the prompt is not typed twice");
    assert_eq!(outcome.outcome, "failed", "the machine cannot know whether it arrived, and does not claim it did");
    assert_eq!(restarted.ledger.recent().last().map(|o| o.outcome.clone()).as_deref(), Some("failed"));
}
