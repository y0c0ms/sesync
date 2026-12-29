//! The `sesync` binary as a test may run it: never against the operator's install.

use std::path::Path;

/// The `sesync` binary with every store and setting pointed into `sandbox`, so nothing of the
/// operator's install is read or written and no real team server is contacted.
pub fn sesync_cmd(sandbox: &Path, config_dir: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_sesync"));
    for (k, _) in std::env::vars() {
        if k.starts_with("SESYNC_") {
            c.env_remove(k);
        }
    }
    c.env("HOME", sandbox.join("home"))
        .env("USERPROFILE", sandbox.join("home"))
        .env("SESYNC_DIR", sandbox.join("state"))
        .env("SESYNC_CONFIG_DIR", config_dir)
        .env("SESYNC_LOCK", sandbox.join("no-sesync_lock"))
        .env("SESYNC_LOCK_DIR", sandbox.join("locks"))
        .env("SESYNC_CONV", sandbox.join("no-sesync-conv"))
        .env("OMP_AGENT_DIR", sandbox.join("omp"))
        .env("PI_AGENT_DIR", sandbox.join("pi"))
        .env("SPIDAIR_AGENT_DIR", sandbox.join("spidair"))
        .env("CLAUDE_CONFIG_DIR", sandbox.join("claude"))
        .env("ANTIGRAVITY_CLI_HOME", sandbox.join("antigravity"))
        .env("OPENCODE_DB", sandbox.join("no-opencode").join("opencode.db"))
        .env("OPENCODE_BIN", sandbox.join("no-opencode-bin"))
        .stdin(std::process::Stdio::null());
    c
}
