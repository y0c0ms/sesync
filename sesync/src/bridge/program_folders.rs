//! Where the bridge looks for programs. A service starts with a short PATH of its own, without the folders a shell adds
//! at login, so an agent the user runs every day looked "not installed" from the phone.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Folders under the home directory that installers of agents use, also when no login file names them: bun and npm are
/// often added only for interactive shells.
const USUAL: &[&str] = &[".local/bin", ".bun/bin", ".npm-global/bin", ".cargo/bin"];

/// Give this process the folders of the user's login shell and the usual ones, behind its own. Call it before the first
/// thread starts: it changes the environment.
pub fn widen(home: &Path) {
    let own = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var("PATH", joined(&own, &login_path().unwrap_or_default(), home));
}

fn joined(own: &OsStr, login: &OsStr, home: &Path) -> OsString {
    let mut folders: Vec<PathBuf> = Vec::new();
    let usual = USUAL.iter().map(|f| home.join(f));
    let roaming = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("npm"));
    for folder in std::env::split_paths(own).chain(std::env::split_paths(login)).chain(usual).chain(roaming) {
        // A relative or empty entry means the current folder, which is no place to look for a program.
        if folder.is_absolute() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| own.to_os_string())
}

/// The folders in `path`, for a message: the home directory as `~`.
pub fn named(path: &OsStr, home: &Path) -> String {
    let name = |folder: PathBuf| match folder.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => folder.display().to_string(),
    };
    std::env::split_paths(path).map(name).collect::<Vec<_>>().join(", ")
}

/// The PATH the user's login shell ends up with. None when it does not say in time.
#[cfg(unix)]
fn login_path() -> Option<OsString> {
    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    path_of_shell(&shell, std::time::Duration::from_secs(5))
}

#[cfg(unix)]
fn path_of_shell(shell: &OsStr, wait: std::time::Duration) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt;
    use std::process::{Command, Stdio};
    const MARK: &str = "sesync-path:";
    // `env` prints the same in every shell, also in fish, whose PATH variable is a list. Login files may print, too.
    let mut child = Command::new(shell)
        .args(["-lc", &format!("echo; echo {MARK}; env")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (done, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut text);
        let _ = done.send(text);
    });
    let said = said.recv_timeout(wait);
    let _ = child.kill();
    let _ = child.wait();
    let said = said.ok()?;
    let mut lines = said.split(|b| *b == b'\n').skip_while(|line| *line != MARK.as_bytes());
    lines.find_map(|line| line.strip_prefix(b"PATH=")).map(|path| OsStr::from_bytes(path).to_os_string())
}

/// Windows gives a program started at login the user's own PATH.
#[cfg(not(unix))]
fn login_path() -> Option<OsString> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_own_folders_come_first_then_the_login_shells_then_the_usual_ones_each_once() {
        let path = joined(OsStr::new("/usr/bin:/home/u/.local/bin:"), OsStr::new("/usr/bin:/opt/x:."), Path::new("/home/u"));
        let said = named(&path, Path::new("/home/u"));
        assert!(said.starts_with("/usr/bin, ~/.local/bin, /opt/x, ~/.bun/bin, ~/.npm-global/bin, ~/.cargo/bin"), "{said}");
    }

    #[test]
    fn a_login_shell_that_talks_is_understood_and_one_that_hangs_is_left() {
        let dir = std::env::temp_dir().join(format!("sesync-login-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = |name: &str, body: &str| {
            use std::os::unix::fs::PermissionsExt;
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file.into_os_string()
        };
        let talks = shell("talks", "echo Welcome; echo PATH=/wrong; PATH=/from/login:$PATH; export PATH; eval \"$2\"");
        let path = path_of_shell(&talks, Duration::from_secs(5)).unwrap();
        assert!(path.to_str().unwrap().starts_with("/from/login:"), "{path:?}");
        assert_eq!(path_of_shell(&shell("hangs", "exec sleep 20"), Duration::from_millis(200)), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
