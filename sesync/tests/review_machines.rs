//! `machines.json` is written by the bridge and by the CLI, in separate processes.

use sesync::machines::store::{self, Machine};
use std::time::Duration;

#[test]
fn a_write_waits_for_the_writer_that_holds_the_file() {
    let dir = std::env::temp_dir().join(format!("sesync-review-machines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("machines.json");
    // As the other process holds it, between its read and its write.
    let held = std::fs::File::create(path.with_extension("lock")).unwrap();
    held.lock().unwrap();
    let (sent, done) = std::sync::mpsc::channel();
    let writer_path = path.clone();
    std::thread::spawn(move || {
        sent.send(
            store::put(
                &writer_path,
                Machine {
                    name: "pc".into(),
                    endpoint: "ws://127.0.0.1:1".into(),
                    device_token: "t".into(),
                    public_key_b64: "k".into(),
                    grant_device_id: None,
                    local_endpoint: None,
                    reach: None,
                    saved_in: None,
                },
            )
            .is_ok(),
        )
    });
    assert!(
        done.recv_timeout(Duration::from_millis(500)).is_err(),
        "it wrote over the other writer's read"
    );
    drop(held);
    assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(true));
    assert_eq!(store::load(&path).unwrap().len(), 1);
}
