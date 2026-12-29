//! Compressed, verified copies of session files, kept under the session they belong to.
//!
//! Layout: <store>/<parent session id>/<file name>.hsar. The copy is written atomically
//! and read back through the archive's checksum, so a damaged copy is an error, never
//! silently returned. A parent id must be a plain name; it cannot climb out of the store.

use crate::archive::{pack, pack_file, unpack, ArchiveError};
use std::fs;
use std::path::{Path, PathBuf};

/// Compression level: fast enough for live sync, small enough for transcripts.
const LEVEL: i32 = 6;

/// Make `dir` and what is missing above it, owner-only, and hold `dir` to that.
fn private_dirs(dir: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|e| e.to_string())
}

/// Restrict an archive written before its files were made owner-only.
pub fn tighten(store: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = fs::symlink_metadata(store) else { return };
        if meta.is_symlink() {
            return;
        }
        let mode = if meta.is_dir() { 0o700 } else { 0o600 };
        if meta.permissions().mode() & 0o777 != mode {
            let _ = fs::set_permissions(store, fs::Permissions::from_mode(mode));
        }
        for entry in fs::read_dir(store).into_iter().flatten().flatten() {
            tighten(&entry.path());
        }
    }
}

fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !s.starts_with('.')
}

/// Store a copy of `src` under `store/<parent>/`. Returns the path of the stored copy.
pub fn store_session(store: &Path, parent: &str, src: &Path) -> Result<PathBuf, String> {
    if !plain_name(parent) {
        return Err(format!("refusing parent id that is not a plain name: {parent:?}"));
    }
    let name = src.file_name().and_then(|n| n.to_str()).ok_or("source has no file name")?;
    let dir = store.join(parent);
    private_dirs(&dir)?;
    // Streamed: the transcript is read in chunks and never held whole in memory.
    let dst = dir.join(format!("{name}.hsar"));
    pack_file(src, &dst, LEVEL).map_err(|e| format!("{}: {e}", src.display()))?;
    Ok(dst)
}

/// Keep bytes that are about to be replaced or deleted: `<store>/<parent>/<name>.<ms>.hsar`.
/// The millisecond stamp means a later copy of the same file never overwrites an earlier one.
/// The copy is read back and compared before this returns, so a caller that destroys the
/// original only after `Ok` can never lose it to a short write.
pub fn keep_before_replace(store: &Path, parent: &str, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if !plain_name(parent) {
        return Err(format!("refusing parent id that is not a plain name: {parent:?}"));
    }
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(format!("refusing archive name {name:?}"));
    }
    let dir = store.join(parent);
    private_dirs(&dir)?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut dst = dir.join(format!("{name}.{ms}.hsar"));
    let mut n = 1;
    while dst.exists() {
        dst = dir.join(format!("{name}.{ms}-{n}.hsar"));
        n += 1;
    }
    let tmp = dir.join(format!(".{name}.{ms}.hsar.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp)
        .and_then(|mut file| std::io::Write::write_all(&mut file, &pack(bytes, LEVEL)))
        .map_err(|e| e.to_string())?;
    fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
    match read_session(&dst) {
        Ok(back) if back == bytes => Ok(dst),
        Ok(_) => Err(format!("{}: the archived copy does not match", dst.display())),
        Err(e) => Err(format!("{}: {e:?}", dst.display())),
    }
}

/// Read a stored copy back. A damaged or foreign copy is an error.
pub fn read_session(copy: &Path) -> Result<Vec<u8>, ArchiveError> {
    let packed = fs::read(copy).map_err(|e| ArchiveError::Io(e.to_string()))?;
    unpack(&packed)
}
