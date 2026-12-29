//! `sesync bridge pair`: finds the address a phone dials, checks that the bridge answers there, and prints the code.
//! The code holds the phone's secret, so nothing is made before the checks are through, and it is printed only here.

use super::cli::{options, Fail};
use super::devices::Device;
use super::offer::{self, Offer};
use super::phone_address::{self, Address, Answer, Kind};
use super::upgrade_check::{self, Named};
use super::channel_memory::{self, Memory, Remembered};
use super::{devices, keys, settings, DEFAULT_PORT};
use crate::qr;
use qrcodegen::QrCode;
use std::io::{BufRead, IsTerminal, Write};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};

pub(super) fn pair(args: &[String], dir: &Path) -> Result<(), Fail> {
    let opts = options(args, &["endpoint", "label"], &[])?;
    let saved = settings::load(dir).map_err(Fail::Failed)?;
    let label = opts.get("label").cloned().unwrap_or_else(|| "phone".to_string());
    let endpoint = match opts.get("endpoint").cloned().or(saved.endpoint) {
        Some(endpoint) => {
            offer::check_endpoint(&endpoint).map_err(Fail::Usage)?;
            if let Some(doubt) = doubt(&endpoint) {
                eprintln!("Note: {doubt}\n");
            }
            answer_to(&endpoint, dir).map_err(Fail::Failed)?;
            endpoint
        }
        None => format!("ws://{}:{DEFAULT_PORT}", choose(&settings::path(dir))?.ip),
    };

    let keys = keys::load_or_create(&dir.join("server.key")).map_err(Fail::Failed)?;
    name_earlier(&label, dir)?;
    let (device, token) = devices::create(dir, &label, devices::Kind::Phone, devices::now_secs()).map_err(Fail::Failed)?;
    let offer = Offer { endpoint, device_token: token, public_key_b64: keys.public_key_b64() };

    println!("This code lets {label:?} use this computer at {}.", offer.endpoint);
    println!("Anyone who sees it can control this computer. It is shown only now.");
    println!("To take it back: sesync bridge revoke {}\n", device.id);
    println!("In Agent Hub on the phone: Add a computer, then scan the code, or paste this link:\n");
    println!("{}\n", offer.url());
    let code = QrCode::encode_text(&offer.url(), qr::ECC)
        .map_err(|_| Fail::Failed("the link is too long for a QR code; paste it instead".into()))?;
    // The code comes last, so that a window that just holds it shows all of it.
    let window = std::io::stdout().is_terminal().then(|| crossterm::terminal::size().ok()).flatten();
    match picture(&code, window) {
        Ok(rows) => rows.iter().for_each(|row| println!("{row}")),
        Err(needs) => println!("{needs}"),
    }
    Ok(())
}

/// Say who can already use this computer, before the code: a phone that is paired again may have been shut out by somebody who
/// used its code, and a new code alone leaves him in.
fn name_earlier(label: &str, dir: &Path) -> Result<(), Fail> {
    let paired = devices::list(dir).map_err(Fail::Failed)?;
    let (same, others): (Vec<_>, Vec<_>) = paired.into_iter().partition(|d| d.label == label);
    if !same.is_empty() {
        print!("{}", earlier(label, &same, channel_memory::read(dir).ok().as_ref(), devices::now_secs()));
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            offer_revoke(&same, dir)?;
        } else {
            println!("To revoke one: sesync bridge revoke ID\n");
        }
    }
    if !others.is_empty() {
        let devices = if others.len() == 1 { "1 device with another name is".into() } else { format!("{} devices with other names are", others.len()) };
        println!("{devices} paired too. To see them: sesync bridge devices\n");
    }
    Ok(())
}

/// The devices of this name, so that they can be told apart. `memory`: None when it cannot be read.
fn earlier(label: &str, same: &[Device], memory: Option<&Memory>, now: u64) -> String {
    let mut out = format!("Already paired with the name {label:?}:\n\n");
    for device in same {
        // A computer can be paired with a code, too, and then nothing tells it from a phone.
        let (kind, how) = match device.kind {
            devices::Kind::Phone => ("phone, tablet or other device", "with a code "),
            devices::Kind::Machine => ("computer, let in by the phone", ""),
        };
        let ago = |at: u64| ago(now.saturating_sub(at));
        let login = match memory.map(|memory| memory.of(&device.id)) {
            Some(Remembered { last_login: Some(at), .. }) => format!("last login {}", ago(at)),
            Some(Remembered { channel: None, memory_lost: false, .. }) => "never logged in".into(),
            // The last one was before this was written down, or what was written is lost.
            _ => "last login not known until its next one".into(),
        };
        out.push_str(&format!("  {}  {kind}\n{:20}paired {how}{}\n{:20}{login}\n", device.id, "", ago(device.created), ""));
    }
    out + "\nAre you pairing the same device again?\n\
        Then revoke its old entry. If somebody else used its\n\
        code, he stays in until you do. Keep the entries of\n\
        your other devices.\n\n\
        Not sure which is which? Close Agent Hub on a device\n\
        you keep, open it, and run this command again:\n\
        its last login is then a moment ago.\n\
        Still not sure? Revoke them all, and pair each again.\n\n"
}

/// How long ago, in the largest unit that fits.
fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

fn offer_revoke(same: &[Device], dir: &Path) -> Result<(), Fail> {
    println!("To stop here, without a new code: Ctrl-C.\n");
    for device in same {
        let line = ask(&format!("Revoke {}? Type y for yes, Enter keeps it: ", device.id))?
            .ok_or_else(|| Fail::Failed("no answer; no code was made".into()))?;
        if matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
            devices::revoke(dir, &device.id).map_err(Fail::Failed)?;
            println!("  Revoked. Whoever used it is cut off within seconds.");
        } else {
            println!("  Kept. To revoke it later:\n  sesync bridge revoke {}", device.id);
        }
    }
    println!();
    Ok(())
}

/// Ask in the terminal. None when the input ends. What was typed before the question is no answer to it.
fn ask(question: &str) -> Result<Option<String>, Fail> {
    forget_typed().map_err(|e| Fail::Failed(format!("cannot ask in this terminal: {e}; no code was made")))?;
    print!("{question}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line).unwrap_or(0);
    Ok((read > 0).then_some(line))
}

/// Drop what the terminal has taken in and nobody has read. A terminal gives one line at a time, so `stdin` holds none back.
#[cfg(unix)]
fn forget_typed() -> std::io::Result<()> {
    Ok(rustix::termios::tcflush(std::io::stdin(), rustix::termios::QueueSelector::IFlush)?)
}

#[cfg(windows)]
fn forget_typed() -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: the handle is this process's own and stays open.
    match unsafe { windows_sys::Win32::System::Console::FlushConsoleInputBuffer(std::io::stdin().as_raw_handle()) } {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// The QR code's rows, or why a window of this many columns and rows cannot show it. No window: a file or a pipe.
fn picture(code: &QrCode, window: Option<(u16, u16)>) -> Result<Vec<String>, String> {
    // Light modules are painted, so a dark terminal shows dark modules on a light field, the way
    // phone scanners read best (see qr::Ink).
    let drawn = |quiet| qr::rows_inked(code, quiet, qr::Ink::Light);
    let Some((columns, lines)) = window else { return Ok(drawn(qr::QUIET)) };
    let size = |quiet: i32| (code.size() + 2 * quiet, drawn(quiet).len() as i32 + 1);
    let fits = |quiet: &i32| size(*quiet).0 <= i32::from(columns) && size(*quiet).1 <= i32::from(lines);
    match [qr::QUIET, qr::QUIET_MIN].iter().find(|q| fits(q)) {
        Some(quiet) => Ok(drawn(*quiet)),
        None => {
            let (wide, high) = size(qr::QUIET_MIN);
            Err(format!(
                "The QR code does not fit this window: it needs {wide} columns and {high} lines, and there are {columns} and {lines}.\nPaste the link, or make the window larger and run the command again."
            ))
        }
    }
}

/// Let the bridge answer to the name the phone will ask for; it refuses names it does not know (`upgrade_check`).
fn answer_to(endpoint: &str, dir: &Path) -> Result<(), String> {
    let Some(named) = Named::of_url(endpoint) else { return Ok(()) };
    if !upgrade_check::is_ours(&named, dir, Ipv4Addr::LOCALHOST.into()) {
        settings::add_host(dir, &named.host)?;
        println!("The bridge now answers to the name {:?} (\"hosts\" in {}).\n", named.host, settings::path(dir).display());
    }
    Ok(())
}

/// What is wrong with an address the user named. Seen from here, so it is a hint and stops nothing.
fn doubt(endpoint: &str) -> Option<String> {
    let host = endpoint.strip_prefix("ws://")?.split('/').next()?;
    let at = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
    let Some(at) = at.to_socket_addrs().ok().and_then(|mut all| all.next()) else {
        return Some(format!("this computer does not know the name in {endpoint}. Does the phone?"));
    };
    match phone_address::knock(at) {
        Answer::Bridge => None,
        Answer::Nothing => Some(format!("nothing answers at {endpoint}. Start the bridge before you scan: {}", start_command())),
        Answer::Refused => Some(format!("the bridge at {endpoint} closes connections from {}. {}", at.ip(), allow_help(at, None))),
        Answer::SomethingElse => Some(format!("what answers at {endpoint} is not a sesync bridge.")),
    }
}

/// The address for the code: the only one that works, or the one the user picks.
fn choose(settings: &Path) -> Result<Address, Fail> {
    let port = DEFAULT_PORT;
    let found: Vec<(Address, Answer)> = phone_address::all()
        .into_iter()
        .map(|address| {
            let answer = phone_address::knock(SocketAddr::from((address.ip, port)));
            (address, answer)
        })
        .collect();
    let here_only = !found.iter().any(|(_, answer)| *answer == Answer::Bridge)
        && phone_address::knock(SocketAddr::from((Ipv4Addr::LOCALHOST, port))) == Answer::Bridge;
    let working = working(&found, here_only, settings).map_err(Fail::Failed)?;

    println!("This computer's addresses:\n");
    print!("{}", table(&found));
    println!();
    if !found.iter().any(|(address, _)| address.kind == Kind::Vpn) {
        println!("None of them works away from home. For that, put this computer and the phone in one VPN");
        println!("(WireGuard or Tailscale, for example) and run this again.\n");
    }
    if let Some((vpn, _)) = found.iter().find(|(a, answer)| a.kind == Kind::Vpn && *answer == Answer::Refused) {
        println!("To use the VPN address: {}\n", allow_help(SocketAddr::from((vpn.ip, port)), Some(settings)));
    }
    if let [only] = working[..] {
        return Ok(only.clone());
    }
    let commands = || working.iter().map(|a| format!("  sesync bridge pair --endpoint ws://{}:{port}", a.ip)).collect::<Vec<_>>().join("\n");
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(Fail::Failed(format!("which address? Name it:\n{}", commands())));
    }
    loop {
        let line = ask("Which one should the phone use? Enter takes 1: ")?
            .ok_or_else(|| Fail::Failed("no address picked; no code was made".into()))?;
        if let Some(picked) = pick(&line, &found) {
            println!();
            return Ok(picked.clone());
        }
        println!("Please type one of the numbers above.");
    }
}

/// The address a typed number names. Enter takes the first that works.
fn pick<'a>(line: &str, found: &'a [(Address, Answer)]) -> Option<&'a Address> {
    let mut working = found.iter().filter(|(_, answer)| *answer == Answer::Bridge).map(|(address, _)| address);
    match line.trim() {
        "" => working.next(),
        number => number.parse::<usize>().ok().and_then(|n| working.nth(n.checked_sub(1)?)),
    }
}

/// One line for each address; those that work are numbered.
fn table(found: &[(Address, Answer)]) -> String {
    let mut number = 0;
    let mut out = String::new();
    for (address, answer) in found {
        let mark = if *answer == Answer::Bridge {
            number += 1;
            number.to_string()
        } else {
            "-".to_string()
        };
        let not = match answer {
            Answer::Bridge => "",
            Answer::Refused => "\n                       (the bridge does not let this network in)",
            Answer::Nothing => "\n                       (the bridge does not listen here)",
            Answer::SomethingElse => "\n                       (something else answers here)",
        };
        out.push_str(&format!("  {mark:>2}  {:<15}  {}{not}\n", address.ip.to_string(), address.kind.says()));
    }
    out
}

/// The addresses the bridge answers at, or what to do when there are none.
fn working<'a>(found: &'a [(Address, Answer)], here_only: bool, settings: &Path) -> Result<Vec<&'a Address>, String> {
    let port = DEFAULT_PORT;
    let ready: Vec<&Address> = found.iter().filter(|(_, answer)| *answer == Answer::Bridge).map(|(address, _)| address).collect();
    if !ready.is_empty() {
        return Ok(ready);
    }
    let again = "Then run this again. No code was made.";
    if found.is_empty() {
        return Err(format!("this computer has no address a phone could reach.\nConnect it to your Wi-Fi or your VPN. {again}"));
    }
    if here_only {
        return Err(format!("the bridge runs, but only for this computer itself.\nStart it with --listen 0.0.0.0:{port}. {again}"));
    }
    if let Some((address, _)) = found.iter().find(|(_, answer)| *answer == Answer::Refused) {
        let at = SocketAddr::from((address.ip, port));
        return Err(format!("the bridge runs, but closes connections from {}.\n{} {again}", address.ip, allow_help(at, Some(settings))));
    }
    if found.iter().any(|(_, answer)| *answer == Answer::SomethingElse) {
        return Err(format!("another program uses port {port}, so the bridge cannot.\nStart the bridge on another port, and name it here:\n  sesync bridge serve --listen 0.0.0.0:6769\n  sesync bridge pair --endpoint ws://{}:6769", found[0].0.ip));
    }
    Err(format!(
        "the bridge is not running on this computer. Start it and leave it running:\n  {}\n{again}\n(It runs on another port than {port}? Then: sesync bridge pair --endpoint ws://{}:PORT)",
        start_command(),
        found[0].0.ip
    ))
}

fn allow_help(at: SocketAddr, settings: Option<&Path>) -> String {
    let network = match at.ip() {
        std::net::IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        std::net::IpAddr::V6(ip) => ip.to_string(),
    };
    let place = settings.map_or_else(|| "the bridge's settings".to_string(), |path| path.display().to_string());
    format!("Add {network} to its allowed networks (--allow, or \"allow\" in {place}) and start it again.")
}

/// The machine's own service when it has one, else the command.
fn start_command() -> String {
    let unit = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/systemd/user/sesync-bridge.service"));
    match unit.filter(|unit| unit.is_file()) {
        Some(_) => "systemctl --user start sesync-bridge".to_string(),
        None => "sesync bridge serve".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(answers: &[(&str, Kind, Answer)]) -> Vec<(Address, Answer)> {
        let address = |ip: &str, kind| Address { ip: ip.parse().unwrap(), interface: "x".into(), kind };
        answers.iter().map(|(ip, kind, answer)| (address(ip, *kind), *answer)).collect()
    }

    #[test]
    fn only_an_address_where_the_bridge_answers_is_offered_and_numbered() {
        let all = found(&[
            ("10.0.0.3", Kind::Vpn, Answer::Refused),
            ("10.9.0.3", Kind::Vpn, Answer::Bridge),
            ("192.0.2.5", Kind::Public, Answer::Bridge),
        ]);
        let table = table(&all);
        assert!(table.contains(" -  10.0.0.3 ") && table.contains(" 1  10.9.0.3 ") && table.contains(" 2  192.0.2.5 "), "{table}");
        assert_eq!(pick("\n", &all).unwrap().ip.to_string(), "10.9.0.3");
        assert_eq!(pick("2\n", &all).unwrap().ip.to_string(), "192.0.2.5");
        assert!(["0", "3", "x"].iter().all(|wrong| pick(wrong, &all).is_none()));
    }

    #[test]
    fn earlier_entries_of_the_same_name_can_be_told_apart() {
        let dir = std::env::temp_dir().join(format!("sesync-pair-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ids = Vec::new();
        for (kind, remembered) in [
            (devices::Kind::Phone, r#""channel":"hybrid","last_login":8000"#),
            (devices::Kind::Machine, r#""channel":"hybrid""#),
            (devices::Kind::Phone, ""),
            (devices::Kind::Phone, r#""memory_lost":true"#),
        ] {
            let (device, _) = devices::create(&dir, "phone", kind, 1_000).unwrap();
            ids.push((device.id, remembered));
        }
        let known: Vec<String> = ids.iter().map(|(id, remembered)| format!("\"{id}\":{{{remembered}}}")).collect();
        std::fs::write(channel_memory::path(&dir), format!("{{\"devices\":{{{}}}}}", known.join(","))).unwrap();
        let same = devices::list(&dir).unwrap();
        let says = earlier("phone", &same, channel_memory::read(&dir).ok().as_ref(), 1_000 + 7_300);
        for ((id, _), lines) in ids.iter().zip([
            ["phone, tablet or other device", "paired with a code 2 hours ago", "last login 5 minutes ago"],
            ["computer, let in by the phone", "paired 2 hours ago", "last login not known until its next one"],
            ["phone, tablet or other device", "paired with a code 2 hours ago", "never logged in"],
            ["phone, tablet or other device", "paired with a code 2 hours ago", "last login not known until its next one"],
        ]) {
            let entry = format!("  {id}  {}\n{:20}{}\n{:20}{}\n", lines[0], "", lines[1], "", lines[2]);
            assert!(says.contains(&entry), "{entry}\nnot in:\n{says}");
        }
        assert!(says.contains("revoke its old entry"), "{says}");
        assert!(says.lines().all(|line| line.chars().count() <= 60), "{says}");
        assert!(!earlier("phone", &same, None, 9_000).contains("never"), "nothing is known when the memory cannot be read");
        assert_eq!([0, 60, 90_000, 200_000].map(ago), ["just now", "1 minute ago", "1 day ago", "2 days ago"]);
    }

    #[test]
    fn without_a_working_address_the_way_out_is_named() {
        let settings = Path::new("/s/settings.json");
        let says = |all: &[(Address, Answer)], here| working(all, here, settings).unwrap_err();
        assert!(says(&[], false).contains("no address a phone could reach"));
        let nothing = found(&[("192.0.2.5", Kind::Public, Answer::Nothing)]);
        assert!(says(&nothing, false).contains("not running"));
        assert!(says(&nothing, true).contains("--listen 0.0.0.0:6768"));
        let refused = says(&found(&[("192.0.2.5", Kind::Public, Answer::Refused)]), false);
        assert!(refused.contains("192.0.2.0/24") && refused.contains("/s/settings.json"), "{refused}");
        assert!(says(&found(&[("192.0.2.5", Kind::Public, Answer::SomethingElse)]), false).contains("another program"));
    }

    #[test]
    fn pairing_with_a_name_makes_the_bridge_answer_to_it() {
        let dir = std::env::temp_dir().join(format!("sesync-pair-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for endpoint in ["wss://sesync.example.net", "wss://sesync.example.net", "ws://127.0.0.1:6768"] {
            answer_to(endpoint, &dir).unwrap();
        }
        assert_eq!(settings::load(&dir).unwrap().hosts.unwrap(), ["sesync.example.net"], "once, and no address of its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_code_that_a_window_would_cut_is_not_drawn() {
        let code = QrCode::encode_text(&"x".repeat(230), qr::ECC).unwrap();
        assert!(picture(&code, None).is_ok());
        assert!(picture(&code, Some((200, 60))).is_ok());
        let small = picture(&code, Some((80, 24))).unwrap_err();
        assert!(small.contains("there are 80 and 24"), "{small}");
        let (wide, high) = (code.size() + 2 * qr::QUIET_MIN, qr::rows_inked(&code, qr::QUIET_MIN, qr::Ink::Light).len() + 1);
        assert_eq!(picture(&code, Some((wide as u16, high as u16))).unwrap().len(), high - 1);
        assert!(picture(&code, Some((wide as u16 - 1, 60))).is_err());
    }
}
