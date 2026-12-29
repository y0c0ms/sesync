//! `sesync bridge pair` in a real pseudo-terminal: which entries its questions remove. POSIX only.
#![cfg(unix)]

use sesync::bridge::devices::{self, Kind};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const QUESTION: &str = "Enter keeps it: ";

struct Terminal {
    keys: File,
    screen: Receiver<Vec<u8>>,
    seen: String,
    child: Child,
}

impl Terminal {
    /// Run `bridge pair` with `typed` already in its terminal before it starts.
    fn pair(dir: &Path, typed: &str) -> Terminal {
        extern "C" {
            fn openpty(master: *mut i32, slave: *mut i32, name: *mut u8, t: *const u8, w: *const u8) -> i32;
        }
        let (mut master, mut slave) = (0, 0);
        assert_eq!(unsafe { openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) }, 0);
        let (mut keys, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        keys.write_all(typed.as_bytes()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_sesync"))
            .args(["bridge", "pair", "--endpoint", "ws://127.0.0.1:1"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env("HOME", dir)
            .env("SESYNC_CONFIG_DIR", dir)
            .env("SESYNC_LOCK_DIR", dir.join("locks"))
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .unwrap();
        let (tx, screen) = channel();
        let mut master = keys.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n) = master.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Terminal { keys, screen, seen: String::new(), child }
    }

    /// Read the screen until it has shown `what` this many times.
    fn shows(&mut self, what: &str, times: usize) {
        let until = Instant::now() + Duration::from_secs(20);
        while self.seen.matches(what).count() < times {
            let left = until.saturating_duration_since(Instant::now());
            let more = self.screen.recv_timeout(left).unwrap_or_else(|_| panic!("no {what:?} on:\n{}", self.seen));
            self.seen.push_str(&String::from_utf8_lossy(&more));
        }
    }
}

#[test]
fn only_an_answer_to_the_question_on_the_screen_revokes_a_device() {
    let dir = std::env::temp_dir().join(format!("sesync-pair-pty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bridge = dir.join("bridge");
    let ids: Vec<String> = (0..2).map(|_| devices::create(&bridge, "phone", Kind::Phone, 1).unwrap().0.id).collect();
    let left = || devices::list(&bridge).unwrap().into_iter().map(|d| d.id).collect::<Vec<_>>();

    // A whole answer for each question, and the beginning of one more.
    let mut terminal = Terminal::pair(&dir, "y\ny\ny");
    terminal.shows(QUESTION, 1);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(left(), ids, "what was typed before the question answers nothing");
    // The first is kept, and the second answer comes with it: too early, too.
    terminal.keys.write_all(b"\ny\n").unwrap();
    terminal.shows(QUESTION, 2);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(left(), ids, "an answer that came with the one before answers nothing");
    terminal.keys.write_all(b"y\n").unwrap();
    terminal.shows("agenthub://pair?code=", 1);
    assert!(terminal.child.wait().unwrap().success());
    let left = left();
    assert!(left.contains(&ids[0]) && !left.contains(&ids[1]) && left.len() == 2, "{left:?}, had {ids:?}");
}
