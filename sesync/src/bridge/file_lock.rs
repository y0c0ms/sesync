//! A lock on a file that several programs of this user write: the bridge, `sesync bridge pair` beside it, `sesync machine`.
//! Whoever holds it is through in milliseconds, so one that is still held after [`WAIT`] belongs to a program that hangs.
//! Then the write is given up, never the bridge: the caller says what that means.

use super::{ensure_owner_dir, open_owner_only};
use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(2);
const TRY_AGAIN: Duration = Duration::from_millis(5);

/// The lock beside `file`, held until it is dropped. It blocks, so not for the bridge's own threads.
pub fn hold(file: &Path) -> Result<File, String> {
    if let Some(dir) = file.parent() {
        ensure_owner_dir(dir)?;
    }
    let path = file.with_extension("lock");
    let lock = open_owner_only(&path)?;
    let until = Instant::now() + WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(TRY_AGAIN),
            Err(TryLockError::WouldBlock) => return Err(format!("another program holds {}", path.display())),
            Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", path.display())),
        }
    }
}
