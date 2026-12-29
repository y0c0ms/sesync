//! The phone bridge: a WebSocket server that speaks the part of Orca's mobile protocol the agent-hub
//! Android app needs to pair with this machine, list its sesync conversations, open their herdr panes
//! live and type prompts into them. The protocol subset, the mapping onto sesync and herdr, the
//! streams and the security notes are in docs/BRIDGE.md.
//!
//! Only `sesync bridge …` runs any of this. The daemon, the TUI and the team client never touch it.

pub mod confine;
pub mod file_lock;
pub mod files;
pub mod git;
pub mod grants;
pub mod pins;
pub mod push;
pub mod reach;
pub mod summary;
#[cfg(test)]
pub mod testkit;
pub mod approvals;
pub mod catalog;
pub mod channel_memory;
pub mod choices;
pub mod cli;
pub mod devices;
pub mod dictation;
pub mod door;
mod opus;
mod speech;
mod spoken;
mod spoken_lines;
pub mod voice;
pub mod e2ee;
pub mod hello_memory;
pub mod hybrid;
pub mod herdr;
mod journal_index;
mod copied;
pub mod cursor;
mod mouse_px;
pub mod keys;
mod login_budget;
pub mod legacy_hellos;
pub mod mailbox;
pub mod money_question;
pub mod net;
pub mod offer;
mod pair_phone;
pub(crate) mod phone_address;
mod program_folders;
pub mod rpc;
pub mod search;
pub mod session_actions;
pub mod server;
pub mod settings;
pub mod stream;
pub mod terminals;
pub mod turns;
mod typing_pane;
mod upgrade_check;
pub mod notify;
pub mod ntfy;
pub mod start;
pub mod transcript;
pub mod transfer;
pub mod uploads;
pub mod usage;
pub mod v3seal;

/// The port Orca's desktop listens on, and so the port the app dials.
pub const DEFAULT_PORT: u16 = 6768;
/// The networks allowed to connect unless `--allow` or the settings file say otherwise: loopback, the private
/// ranges (RFC 1918) and the shared address space VPNs such as Tailscale use (RFC 6598). A connection from
/// anywhere else is closed before any frame is read; a connection from inside still needs a paired device.
pub const DEFAULT_ALLOW: &str = "127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,100.64.0.0/10";
/// The WebSocket close code Orca reads as "unauthorized" (`rpc-client-socket-session.ts`). Also
/// the answer to a v2 hello, which this bridge does not speak: the app then falls back to legacy.
pub const UNAUTHORIZED_CLOSE: u16 = 4001;

/// The close code for an address that is refused for a while (`door`): "try again later" in the WebSocket registry.
pub const TRY_LATER_CLOSE: u16 = 1013;
/// The close code for a frame that is not the next one of the hybrid channel: "protocol error".
pub const BROKEN_STREAM_CLOSE: u16 = 1002;

/// Create `dir` (and its parents) readable only by its owner.
pub fn ensure_owner_dir(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    restrict(dir, 0o700)
}

/// Write `bytes` to `path` atomically, with mode 0600 from the moment the file exists. The rename
/// means a reader never sees a half-written key or device list.
pub fn write_owner_only(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        ensure_owner_dir(parent)?;
    }
    // A temporary file of its own for every writer.
    static WRITE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = WRITE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
    let mut file = open_owner_only(&tmp)?;
    file.write_all(bytes).and_then(|_| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
    keep_rename(path)
}

/// Try whether `bytes` could be written to a file at `path`. The caller deletes it.
pub fn write_probe(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    open_owner_only(path)?.write_all(bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A renamed file is only there after a power cut once its folder is written too. The other side may already count on it:
/// a new token (`devices`) must never be lost on one side alone.
#[cfg(unix)]
fn keep_rename(path: &std::path::Path) -> Result<(), String> {
    let Some(dir) = path.parent() else { return Ok(()) };
    std::fs::File::open(dir).and_then(|dir| dir.sync_all()).map_err(|e| format!("cannot write {}: {e}", dir.display()))
}

/// Windows has no such call for a folder.
#[cfg(not(unix))]
fn keep_rename(_: &std::path::Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn open_owner_only(path: &std::path::Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn open_owner_only(path: &std::path::Path) -> Result<std::fs::File, String> {
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Set `path` to `mode`. A no-op where the platform has no such permission bits.
#[cfg(unix)]
pub fn restrict(path: &std::path::Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("cannot restrict {}: {e}", path.display()))
}

#[cfg(not(unix))]
pub fn restrict(_path: &std::path::Path, _mode: u32) -> Result<(), String> {
    Ok(())
}
