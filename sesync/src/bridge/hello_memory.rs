//! The hellos that have named a device (`door`): `device-hellos`, their tags one after the other. Kept on disk, so that a
//! hello somebody recorded does not count again after a restart. A tag is no secret: it was sent in clear.

use super::write_owner_only;
use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};

const TAG: usize = 32;
/// How many are remembered: weeks of a phone that connects a hundred times a day. An older one counts once more.
pub const HELLOS: usize = 16 * 1024;

pub fn path(dir: &Path) -> PathBuf {
    dir.join("device-hellos")
}

/// The tags seen, oldest first.
#[derive(Default)]
pub struct Seen {
    tags: HashSet<[u8; TAG]>,
    order: VecDeque<[u8; TAG]>,
}

impl Seen {
    /// False when it has been here before, or is no tag.
    pub fn add(&mut self, tag: &[u8]) -> bool {
        let Ok(tag) = <[u8; TAG]>::try_from(tag) else { return false };
        if !self.tags.insert(tag) {
            return false;
        }
        self.order.push_back(tag);
        if self.order.len() > HELLOS {
            if let Some(oldest) = self.order.pop_front() {
                self.tags.remove(&oldest);
            }
        }
        true
    }

    /// All of them, as the file has them.
    pub fn bytes(&self) -> Vec<u8> {
        self.order.iter().flatten().copied().collect()
    }
}

/// The file behind it. It only grows, until it is written anew with what is still remembered.
pub struct Kept {
    file: PathBuf,
    /// Tags in the file; None when it may end in half a tag and has to be written anew.
    tags: Option<usize>,
}

impl Kept {
    /// What the last run remembered. One that cannot be read is said and starts empty: it protects from little, and must keep
    /// nobody out.
    pub fn open(dir: &Path) -> (Kept, Seen) {
        let file = path(dir);
        let mut seen = Seen::default();
        match std::fs::read(&file) {
            Ok(bytes) => bytes.as_chunks::<TAG>().0.iter().for_each(|tag| { seen.add(tag); }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("bridge: cannot read {}, so recorded hellos count once more: {e}", file.display()),
        }
        let mut kept = Kept { file, tags: None };
        kept.write(&seen.bytes());
        (kept, seen)
    }

    /// Write down a tag that `seen` has just taken. Blocks.
    pub fn add(&mut self, tag: &[u8], seen: impl FnOnce() -> Vec<u8>) {
        match self.tags {
            Some(tags) if tags < 2 * HELLOS => match self.append(tag) {
                Ok(()) => self.tags = Some(tags + 1),
                Err(e) => {
                    self.tags = None;
                    eprintln!("bridge: cannot write {}: {e}", self.file.display());
                }
            },
            _ => self.write(&seen()),
        }
    }

    fn append(&self, tag: &[u8]) -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new().append(true).open(&self.file).map_err(|e| e.to_string())?;
        file.write_all(tag).map_err(|e| e.to_string())
    }

    fn write(&mut self, bytes: &[u8]) {
        self.tags = match write_owner_only(&self.file, bytes) {
            Ok(()) => Some(bytes.len() / TAG),
            Err(e) => {
                eprintln!("bridge: {e}");
                None
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sesync-hellos-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn tag(n: usize) -> [u8; TAG] {
        let mut tag = [0; TAG];
        tag[..8].copy_from_slice(&n.to_be_bytes());
        tag
    }

    #[test]
    fn a_tag_counts_once_also_after_a_restart_and_a_half_written_one_harms_no_other() {
        let d = dir("restart");
        let (mut kept, mut seen) = Kept::open(&d);
        for n in 0..3 {
            assert!(seen.add(&tag(n)));
            kept.add(&tag(n), || unreachable!());
        }
        assert!(!seen.add(&tag(1)) && !seen.add(b"short"));
        // Stopped in the middle of a write.
        std::fs::OpenOptions::new().append(true).open(path(&d)).unwrap().write_all(&[9; 5]).unwrap();
        let (mut kept, mut seen) = Kept::open(&d);
        assert!((0..3).all(|n| !seen.add(&tag(n))));
        assert!(seen.add(&tag(3)));
        kept.add(&tag(3), || unreachable!());
        assert!(!Kept::open(&d).1.add(&tag(3)));
    }

    #[test]
    fn neither_the_memory_nor_the_file_grows_without_end() {
        let d = dir("bounded");
        let (mut kept, mut seen) = Kept::open(&d);
        for n in 0..2 * HELLOS + 50 {
            assert!(seen.add(&tag(n)));
            kept.add(&tag(n), || seen.bytes());
        }
        assert_eq!((seen.order.len(), seen.tags.len()), (HELLOS, HELLOS));
        assert!(std::fs::metadata(path(&d)).unwrap().len() as usize <= (HELLOS + 60) * TAG);
        assert!(!Kept::open(&d).1.add(&tag(2 * HELLOS + 49)));
    }

    #[test]
    fn a_disk_that_failed_is_written_anew_when_it_works_again() {
        let d = dir("failed");
        let (mut kept, mut seen) = Kept::open(&d);
        std::fs::remove_dir_all(&d).unwrap();
        seen.add(&tag(1));
        kept.add(&tag(1), || unreachable!());
        std::fs::create_dir_all(&d).unwrap();
        seen.add(&tag(2));
        kept.add(&tag(2), || seen.bytes());
        assert!([1, 2].iter().all(|n| !Kept::open(&d).1.add(&tag(*n))));
    }
}
