//! A picker engine that never answers. On its own, since it changes this process's PATH.

#![cfg(unix)]

#[path = "support/fake_cli.rs"]
mod fake_cli;

use std::time::{Duration, Instant};

#[test]
fn a_stuck_engine_is_given_up_on() {
    let dir = std::env::temp_dir().join(format!("sesync-review-engine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    fake_cli::stage(&dir.join("spidair"), "exec sleep 30\n");
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", dir.display()));
    let started = Instant::now();
    assert!(sesync::bridge::choices::inventory().is_err());
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}
