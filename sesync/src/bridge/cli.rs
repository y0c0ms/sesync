//! `sesync bridge …`: pair a phone, list or revoke paired phones, and serve. Exit codes follow
//! `sesync team`: 0 on success, 2 on a usage mistake, 1 on a failure.

use super::catalog::Catalog;
use super::herdr::{self, Herdr};
use super::legacy_hellos::LegacyHellos;
use super::rpc::{self, Ctx};
use super::turns::{LockTools, Turns};
use super::{channel_memory, dictation, devices, door, keys, mailbox, net, notify, ntfy, offer, pair_phone, program_folders, push, reach, server, start, transfer, uploads, usage, settings, voice, DEFAULT_ALLOW, DEFAULT_PORT};
use crate::machines::registry::{Registry, TeamConfig};
use std::collections::HashMap;
use std::net::SocketAddr;
use crate::harness::Locations;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;
use tokio::net::TcpListener;

/// The ntfy topic finished and needs-input events go to when a server is set but no topic.
const DEFAULT_NTFY_TOPIC: &str = "agents";
/// How often plan usage is refreshed with `omp usage --json`, unless `--usage-every` says otherwise.
const DEFAULT_USAGE_EVERY_SECS: u64 = 600;
/// How often the pane list is re-read to follow panes that open or close. Agent statuses arrive as herdr
/// events in between, so a turn is seen however short it is.
const NOTIFY_EVERY: Duration = Duration::from_secs(1);
/// The flags of `serve` that take no value.
const SERVE_FLAGS: &[&str] = &["no-ntfy", "no-usage"];
const USAGE: &str = "usage: sesync bridge pair [--endpoint ws://HOST:PORT] [--label NAME]
       sesync bridge devices
       sesync bridge revoke <device-id>
       sesync bridge reach <two-way|outbound-only> [--direct-endpoint ws://HOST:PORT]
       sesync bridge mailbox <status|seen>
       sesync bridge serve [--listen ADDR:PORT] [--allow CIDR,CIDR,...] [--herdr-socket PATH]
                           [--ntfy-url URL] [--ntfy-topic NAME] [--ntfy-token-command CMD] [--no-ntfy]
                           [--usage-every SECONDS] [--omp PATH] [--no-usage]";

/// A command's failure: a usage mistake (exit 2) or a failure (exit 1). Public so a test can call a
/// command function directly.
#[derive(Debug)]
pub enum Fail {
    Usage(String),
    Failed(String),
}

/// What `serve` reads sessions from: the catalog the phone lists, and the harness locations and home that resuming a
/// conversation reads (`herdr_open::plan`).
pub struct Sessions {
    pub catalog: Arc<dyn Catalog>,
    pub locations: Locations,
    pub home: PathBuf,
}

/// Run one `sesync bridge` command. `dir` is the bridge's state directory; `sessions` is called only by `serve`, so
/// the other commands never read a session store. `locks` says where sesync-lock is and where its claims live; `serve`
/// uses it for prompt turns. `machines` is `machines.json`, which the `machines.*` RPCs of `serve` keep.
pub fn run(args: &[String], dir: &Path, machines: &Path, locks: LockTools, sessions: impl FnOnce() -> Sessions) -> i32 {
    if crate::cli_help::asked(args) {
        println!("{USAGE}");
        return 0;
    }
    let result = match args.first().map(String::as_str) {
        Some("pair") => pair_phone::pair(&args[1..], dir),
        Some("devices") => list_devices(&args[1..], dir),
        Some("revoke") => revoke(&args[1..], dir),
        Some("reach") => reach(&args[1..], dir),
        Some("mailbox") => mailbox(&args[1..], dir),
        Some("serve") => serve(&args[1..], dir, machines, sessions(), locks),
        _ => Err(Fail::Usage("expected a command".into())),
    };
    match result {
        Ok(()) => 0,
        Err(Fail::Usage(message)) => {
            eprintln!("{}", crate::cli_help::mistake("sesync bridge", &message));
            2
        }
        Err(Fail::Failed(message)) => {
            eprintln!("sesync bridge: {message}");
            1
        }
    }
}

/// One line per device: id, kind, label and how long ago it was paired, in columns.
fn device_lines(list: &[devices::Device], now: u64) -> Vec<String> {
    let label = |d: &devices::Device| format!("{:?}", d.label);
    let width = list.iter().map(|d| label(d).chars().count()).max().unwrap_or(0);
    list.iter()
        .map(|d| {
            let kind = match d.kind {
                devices::Kind::Phone => "phone",
                devices::Kind::Machine => "machine",
            };
            let ago = crate::team_cli::age(now.saturating_sub(d.created));
            format!("{}  {kind:<7}  {:<width$}  paired {ago} ago", d.id, label(d))
        })
        .collect()
}

fn list_devices(args: &[String], dir: &Path) -> Result<(), Fail> {
    no_arguments(args)?;
    let list = devices::list(dir).map_err(Fail::Failed)?;
    if list.is_empty() {
        println!("no paired devices; pair one with `sesync bridge pair`");
    }
    let memory = channel_memory::read(dir);
    if let Err(e) = &memory {
        eprintln!("sesync bridge: {e}, so the older encryption is refused to every device. The next login of a current app or sesync starts it again");
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    for (line, d) in device_lines(&list, now).into_iter().zip(list.iter()) {
        let encryption = memory.as_ref().map_or("encryption not known", |memory| encryption_shown(&memory.of(&d.id)));
        println!("{line}  {encryption}");
    }
    Ok(())
}

/// A device's encryption in the list of devices.
fn encryption_shown(device: &channel_memory::Remembered) -> &'static str {
    match device.channel {
        None => "not connected yet",
        // Its channel is a guess: the strictest one.
        Some(_) if device.memory_lost => "encryption not known since the memory was lost; only quantum-safe is let in",
        Some(devices::Spoken::Hybrid) if device.token_renewed => "quantum-safe encryption (X25519 + ML-KEM-768), never less",
        Some(devices::Spoken::Hybrid) if device.used_no_token() => {
            "quantum-safe encryption (X25519 + ML-KEM-768), never less; it was given new tokens and used none, so somebody else may have its code: revoke it and pair it again"
        }
        Some(devices::Spoken::Hybrid) => {
            "quantum-safe encryption (X25519 + ML-KEM-768), never less; still with its first token: update the app or sesync on it"
        }
        Some(devices::Spoken::Legacy) => "older encryption (X25519 only): update the app or sesync on it",
    }
}

fn revoke(args: &[String], dir: &Path) -> Result<(), Fail> {
    let [id] = args else {
        return Err(Fail::Usage("revoke takes exactly one device id (see `sesync bridge devices`)".into()));
    };
    let device = devices::revoke(dir, id).map_err(Fail::Failed)?;
    println!("revoked device {} ({:?}); its token stops working on the next frame", device.id, device.label);
    Ok(())
}

/// Keep the bridge's large buffers out of the heap. A title read takes a buffer as large as a window of a long journal
/// (several megabytes). glibc raises its mmap threshold after the first such buffer is freed, so the later ones come
/// from the heap, and the heap keeps their peak resident: 25 MB with 107 conversations, 9 MB with the threshold fixed.
/// Fixing the threshold at 128 KiB returns each large buffer to the system when it is freed.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn fix_mmap_threshold() {
    extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    const M_MMAP_THRESHOLD: i32 = -3;
    // SAFETY: mallopt sets one allocator tunable and takes no pointers.
    unsafe {
        mallopt(M_MMAP_THRESHOLD, 128 * 1024);
    }
}

/// Other allocators return freed memory themselves.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn fix_mmap_threshold() {}

fn serve(args: &[String], dir: &Path, machines: &Path, sessions: Sessions, locks: LockTools) -> Result<(), Fail> {
    fix_mmap_threshold();
    let opts = options(
        args,
        &["listen", "allow", "herdr-socket", "ntfy-url", "ntfy-topic", "ntfy-token-command", "usage-every", "omp"],
        SERVE_FLAGS,
    )?;
    let listen_text = opts.get("listen").cloned().unwrap_or_else(|| format!("0.0.0.0:{DEFAULT_PORT}"));
    let listen: SocketAddr = listen_text.parse()
        .map_err(|_| Fail::Usage(format!("{listen_text}: not an address:port")))?;
    let saved = settings::load(dir).map_err(Fail::Failed)?;
    let allow_text = opts.get("allow").cloned().or_else(|| saved.allow.clone()).unwrap_or_else(|| DEFAULT_ALLOW.to_string());
    let allow = net::parse_list(&allow_text).map_err(Fail::Usage)?;
    let herdr_socket = opts.get("herdr-socket").map_or_else(herdr::default_socket, Into::into);

    let keys = keys::load_or_create(&dir.join("server.key")).map_err(Fail::Failed)?;
    let legacy_hellos = LegacyHellos::load(dir).map_err(Fail::Failed)?;
    let paired = devices::list(dir).map_err(Fail::Failed)?.len();
    let push = push_config(&opts, &saved);
    let Sessions { catalog, locations, home } = sessions;
    program_folders::widen(&home);
    let whisper = dictation::Whisper::configured(&saved);
    if whisper.url.is_empty() {
        eprintln!("bridge: phone dictation off (no SESYNC_WHISPER_URL or whisperUrl in {})", settings::path(dir).display());
    } else {
        eprintln!("bridge: phone dictation through {} ({})", whisper.url, whisper.model);
    }
    let tts = voice::Tts::configured(&saved);
    if tts.url.is_empty() {
        eprintln!("bridge: spoken answers off (no SESYNC_TTS_URL or ttsUrl in {})", settings::path(dir).display());
    } else {
        eprintln!("bridge: spoken answers through {} ({}, {})", tts.url, tts.voice, tts.voice_pt);
    }
    let ctx = Ctx {
        catalog,
        herdr: Arc::new(herdr::Socket::new(herdr_socket.clone())) as Arc<dyn Herdr>,
        host: rpc::Host { machine_name: settings::hostname(), platform: platform() },
        locks,
        turns: Turns::default(),
        dir: dir.to_path_buf(),
        machines: machines.to_path_buf(),
        notify: notify::Hub::new(push),
        usage: usage::Store::default(),
        uploads: uploads::Store::default(),
        transfers: transfer::Store::default(),
        voice: voice::Voice::new(whisper.clone(), tts),
        dictation: dictation::Dictation::new(whisper),
        launch: start::Launch::from_env(locations, home, &herdr_socket),
    };
    if !opts.contains_key("no-usage") {
        let every = usage_every(&opts)?;
        let omp = PathBuf::from(opts.get("omp").map_or("omp", String::as_str));
        eprintln!("bridge: plan usage from `{} usage --json` every {}s", omp.display(), every.as_secs());
        usage::spawn_poller(ctx.usage.clone(), omp, every);
    }
    notify::spawn_watcher(ctx.clone(), NOTIFY_EVERY);
    let reach_tracker = Arc::new(reach::ReachTracker::default());
    // A team that cannot be read or reached must not stop the bridge: local clients are the reason
    // the process runs. The reason is one line, and the machine still serves.
    let team_cancel = match spawn_team(&ctx, dir, &saved, Arc::clone(&reach_tracker)) {
        Ok(cancel) => cancel.unwrap_or_default(),
        Err(e) => {
            eprintln!("bridge: team off: {e}");
            push::Cancel::default()
        }
    };
    let door = Arc::new(door::Door::open(dir).map_err(Fail::Failed)?);
    let shared = Arc::new(server::Shared { dir: dir.to_path_buf(), keys, legacy_hellos, allow, ctx, reach: reach_tracker, door });

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()
        .map_err(|e| Fail::Failed(format!("cannot start the runtime: {e}")))?;
    let served = runtime.block_on(async move {
        let listener = TcpListener::bind(listen).await
            .map_err(|e| Fail::Failed(format!("cannot listen on {listen}: {e}")))?;
        let bound = listener.local_addr().map_err(|e| Fail::Failed(e.to_string()))?;
        eprintln!("bridge: listening on ws://{bound}; allowed networks {allow_text}");
        eprintln!("bridge: herdr socket {}", herdr_socket.display());
        if paired == 0 {
            eprintln!("bridge: no paired devices yet; run `sesync bridge pair`");
        }
        // A stop (systemd, Ctrl-C) closes every connection with "restarting" first, so a client waits for the bridge
        // to come back rather than report a broken link.
        let (stop, stopping) = tokio::sync::watch::channel(false);
        let serving = tokio::spawn(server::serve_until(listener, shared, stopping));
        stop_signal().await;
        let _ = stop.send(true);
        let _ = serving.await;
        team_cancel.cancel();
        eprintln!("bridge: stopped");
        Ok(())
    });
    // Dropping the runtime would wait for every request still running, with no limit: a second Ctrl-C does nothing.
    runtime.shutdown_timeout(std::time::Duration::from_secs(1));
    served
}

/// Ends on Ctrl-C, and on SIGTERM where there is one.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// `--name value` pairs for the names in `known`, and bare `--flag`s for the names in `flags` (stored as
/// "true"). Anything else is a usage error.
pub(super) fn options(args: &[String], known: &[&str], flags: &[&str]) -> Result<HashMap<String, String>, Fail> {
    let mut out = HashMap::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let name = arg.strip_prefix("--").ok_or_else(|| Fail::Usage(format!("unexpected argument {arg:?}")))?;
        if flags.contains(&name) {
            out.insert(name.to_string(), "true".to_string());
            continue;
        }
        if !known.contains(&name) {
            return Err(Fail::Usage(format!("unexpected argument {arg:?}")));
        }
        let value = rest.next().ok_or_else(|| Fail::Usage(format!("--{name} needs a value")))?;
        out.insert(name.to_string(), value.clone());
    }
    Ok(out)
}

/// The ntfy push this serve run makes, or none. The token command runs once, here at startup. When it
/// fails the push stays off and the reason is said, never the token.
fn push_config(opts: &HashMap<String, String>, saved: &settings::Settings) -> Option<ntfy::Config> {
    if opts.contains_key("no-ntfy") {
        return None;
    }
    let pick = |flag: &str, saved: &Option<String>| opts.get(flag).cloned().or_else(|| saved.clone());
    let Some(url) = pick("ntfy-url", &saved.ntfy_url) else {
        eprintln!("bridge: ntfy push off (no --ntfy-url or ntfyUrl setting)");
        return None;
    };
    let topic = pick("ntfy-topic", &saved.ntfy_topic).unwrap_or_else(|| DEFAULT_NTFY_TOPIC.to_string());
    let Some(command) = pick("ntfy-token-command", &saved.ntfy_token_command) else {
        eprintln!("bridge: ntfy push off: {url} is set but no --ntfy-token-command or ntfyTokenCommand setting prints its token");
        return None;
    };
    let (url, topic, command) = (url.as_str(), topic.as_str(), command.as_str());
    match ntfy::load(url, topic, command) {
        Ok(config) => {
            eprintln!("bridge: ntfy push to {url}, topic {topic}");
            Some(config)
        }
        Err(reason) => {
            eprintln!("bridge: ntfy push off: {reason}");
            None
        }
    }
}

/// The plan-usage refresh interval from `--usage-every`, in whole seconds above zero.
fn usage_every(opts: &HashMap<String, String>) -> Result<Duration, Fail> {
    match opts.get("usage-every") {
        None => Ok(Duration::from_secs(DEFAULT_USAGE_EVERY_SECS)),
        Some(text) => text
            .parse::<u64>()
            .ok()
            .filter(|secs| *secs > 0)
            .map(Duration::from_secs)
            .ok_or_else(|| Fail::Usage(format!("--usage-every {text}: not a number of seconds above 0"))),
    }
}

fn no_arguments(args: &[String]) -> Result<(), Fail> {
    match args.first() {
        Some(arg) => Err(Fail::Usage(format!("unexpected argument {arg:?}"))),
        None => Ok(()),
    }
}

/// Orca's platform name for this OS. Anything else is `unknown`, which the app ignores rather than
/// refusing the host over.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "win32",
        _ => "unknown",
    }
}

/// `sesync bridge reach <value> [--direct-endpoint URL]`: set this machine's reach in the settings
/// file and, when a team is configured, report it with `reach_source: "operator"`, so the machine's
/// own inbound reports no longer move it. The registry is the authority; this is the one action
/// that pins a value from this machine.
/// `sesync bridge mailbox status|seen`: what this machine's mailbox is doing, read from its files. Neither
/// command creates a key or contacts the service.
fn mailbox(args: &[String], dir: &Path) -> Result<(), Fail> {
    match args.first().map(String::as_str) {
        Some("status") => mailbox_status(dir),
        Some("seen") => mailbox_seen(dir),
        _ => Err(Fail::Usage("mailbox takes status or seen".into())),
    }
}

fn mailbox_status(dir: &Path) -> Result<(), Fail> {
    let settings = settings::load(dir).map_err(Fail::Failed)?;
    let timing = settings.mailbox_timing();
    println!("machine: {}", settings.machine_name());
    let team_dir = dir.parent().unwrap_or(dir);
    match crate::device_keys::DeviceFile::read(&team_dir.join("device.key")).ok().and_then(|d| d.kem_public()) {
        Some(kem_pub) => {
            let digest = <sha2::Sha256 as sha2::Digest>::digest(&kem_pub);
            println!("mailbox key: sha256 {}", digest[..8].iter().map(|b| format!("{b:02x}")).collect::<String>());
        }
        None => println!("mailbox key: none yet (the device's KEM key is made on the first start with a team device key)"),
    }
    let busy = timing.busy.map_or("off".to_string(), |b| format!("{}s", b.as_secs()));
    println!("check: every {}s when idle, {busy} while an agent works or waits, {}s for {}s after activity",
        timing.check.as_secs(), timing.fast.as_secs(), timing.fast_window.as_secs());
    println!("link: {}", if settings.link() { "on" } else { "off" });
    let ledger = mailbox::Ledger::load(dir).map_err(Fail::Failed)?;
    let (outcomes, checked_at) = ledger.snapshot();
    if checked_at == 0 {
        println!("last check: never");
    } else {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        println!("last check: {}s ago", now.saturating_sub(checked_at));
    }
    println!("prompts remembered: {}", outcomes.len());
    Ok(())
}

fn mailbox_seen(dir: &Path) -> Result<(), Fail> {
    let ledger = mailbox::Ledger::load(dir).map_err(Fail::Failed)?;
    let (outcomes, _) = ledger.snapshot();
    if outcomes.is_empty() {
        println!("no prompts yet");
    }
    for outcome in outcomes {
        println!("{} {} {}", outcome.at, outcome.outcome, outcome.id);
    }
    Ok(())
}

pub fn reach(args: &[String], dir: &Path) -> Result<(), Fail> {
    let Some(value) = args.first().filter(|a| !a.starts_with("--")) else {
        return Err(Fail::Usage("reach takes \"two-way\" or \"outbound-only\"".into()));
    };
    let reach = sesync_protocol::registry::Reach::parse(value)
        .ok_or_else(|| Fail::Usage(format!("{value:?} is not \"two-way\" or \"outbound-only\"")))?;
    let opts = options(&args[1..], &["direct-endpoint"], &[])?;
    // The file alone: what the environment overrides for this run does not belong in it.
    let mut settings = settings::load_file(dir).map_err(Fail::Failed)?;
    let machine = settings.machine.get_or_insert_with(settings::MachineSettings::default);
    machine.reach = Some(reach.to_string());
    let direct_endpoint = match opts.get("direct-endpoint") {
        Some(endpoint) => {
            offer::check_endpoint(endpoint).map_err(Fail::Usage)?;
            machine.direct_endpoint = Some(endpoint.clone());
            endpoint.clone()
        }
        None => machine.direct_endpoint.clone().unwrap_or_default(),
    };
    if reach == sesync_protocol::registry::Reach::TwoWay && direct_endpoint.trim().is_empty() {
        return Err(Fail::Usage(
            "reach two-way needs --direct-endpoint ws://HOST:PORT (the address a viewer dials)".into()));
    }
    settings::save(dir, &settings).map_err(Fail::Failed)?;

    let team_dir = dir.parent().unwrap_or(dir);
    let cfg = settings::load(dir).map_err(Fail::Failed)?;
    let target = match crate::machines::registry::TeamConfig::from_settings(team_dir, &cfg) {
        Ok(Some(target)) => target,
        Ok(None) => {
            println!("reach set to {reach} in {}; no team is configured, so nothing was reported",
                settings::path(dir).display());
            return Ok(());
        }
        Err(e) => return Err(Fail::Failed(e)),
    };
    let registry = crate::machines::registry::Registry::new(&target)
        .map_err(|e| Fail::Failed(e.describe()))?;
    let request = sesync_protocol::registry::ReachRequest {
        space: registry.space().to_string(),
        machine: registry.machine().to_string(),
        reach,
        direct_endpoint,
        reach_source: sesync_protocol::registry::ReachSource::Operator,
    };
    match registry.set_reach(&request) {
        Ok(row) => {
            println!("{0} reports reach {1} (source: operator)", row.machine, row.reach.map(|r| r.to_string()).unwrap_or_default());
            Ok(())
        }
        Err(e) => Err(Fail::Failed(e.describe())),
    }
}

/// Register this machine, waiting longer after each failure. False when the bridge stopped first.
fn register_when_reached(registry: &Registry, register: &sesync_protocol::registry::RegisterRequest,
                         cancel: &push::Cancel) -> bool {
    let mut wait = std::time::Duration::from_secs(5);
    while !cancel.cancelled() {
        match registry.register(register) {
            Ok(row) => {
                eprintln!(
                    "bridge: registered {} in team {} ({}; {} summary)",
                    register.machine,
                    registry.space(),
                    row.reach.map(|r| r.to_string()).unwrap_or_default(),
                    if row.last_seen > 0 { "pushing a" } else { "no" });
                return true;
            }
            Err(e) => eprintln!("bridge: cannot register {} in team {}: {}; trying again in {}s",
                register.machine, registry.space(), e.describe(), wait.as_secs()),
        }
        let until = std::time::Instant::now() + wait;
        while std::time::Instant::now() < until && !cancel.cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        wait = (wait * 2).min(std::time::Duration::from_secs(300));
    }
    false
}

/// The team tasks of `serve`: register this machine, push its summary when it changes, and report a
/// first inbound connection once. All of them are off when no team is configured, and a machine
/// with no team still serves its local clients. Returns the cancel the shutdown sets.
fn spawn_team(ctx: &Ctx, dir: &Path, settings: &settings::Settings, tracker: Arc<reach::ReachTracker>)
    -> Result<Option<push::Cancel>, String>
{
    let team_dir = dir.parent().unwrap_or(dir);
    let Some(target) = TeamConfig::from_settings(team_dir, settings)? else { return Ok(None) };
    let credential = crate::team_join::load(&target.credential)
        .map_err(|e| format!("cannot read {}: {e}", target.credential.display()))?;
    if crate::team_join::trust_of(&credential).is_none() {
        eprintln!("bridge: summary push off: this machine's join is waiting for the admin, so it has no trust root");
        return Ok(None);
    }
    // Read from the credential file each time: the daemon keeps newer lists there.
    let trust: Arc<dyn mailbox::TrustSource> = Arc::new(mailbox::CredentialTrust { credential: target.credential.clone() });
    let device = crate::device_keys::load_or_create(team_dir)
        .map_err(|e| format!("cannot read this machine's device key: {e}"))?;
    // The mailbox opens envelopes with the device's box key: the key the registry publishes as `box_pub`, which a
    // viewer seals to (design 6.2 names server.key; Phase 1 publishes the device box key, so that is the one).
    let box_secret = *device.box_secret();
    let registry = Registry::new(&target).map_err(|e| e.describe())?;
    // The token is bound to the name the machine joined under: the registry takes no other.
    let machine = registry.machine().to_string();
    let named = settings.machine.as_ref().and_then(|m| m.name.as_deref());
    if named.is_some_and(|n| crate::machines::registry::sanitize_machine_id(n) != machine) {
        return Err(format!(
            "machine.name is {:?}, and this machine joined the team as {machine:?}; make them the same",
            named.unwrap_or_default()));
    }
    let inbound_at = tracker.inbound_at();
    // `reach` is the operator's (§13.1 #2): an inbound connection is reported, never adopted here.
    let reach_now = settings.reach();
    let direct_endpoint = settings.direct_endpoint().unwrap_or("").to_string();
    let (kem_pub, kem_sig) = device.kem_registration(registry.space(), &machine)?;
    let kem_seed = *device.kem_seed().ok_or("this device has no KEM key yet")?;
    let register = sesync_protocol::registry::RegisterRequest {
        space: registry.space().to_string(),
        machine: machine.clone(),
        name: machine.clone(),
        reach: reach_now,
        reach_source: sesync_protocol::registry::ReachSource::Default,
        platform: platform().to_string(),
        capabilities: vec!["sesync.bridge.v1".into(), "sesync.summary.v1".into(), "sesync.mailbox.v1".into()],
        direct_endpoint: direct_endpoint.clone(),
        box_pub: device.public_box().to_vec(),
        kem_pub,
        kem_sig,
        inbound_at,
    };
    let cancel = push::Cancel::default();
    let ledger = Arc::new(mailbox::Ledger::load(dir)?);
    let source = Arc::new(push::MachineSource {
        catalog: ctx.catalog.clone(),
        herdr: ctx.herdr.clone(),
        machine: machine.clone(),
        reach: reach_now,
        ledger: ledger.clone(),
    });
    let device = Arc::new(device);
    let sealer = Arc::new(push::TeamSealer {
        device: device.clone(),
        trust: trust.clone(),
        space: registry.space().to_string(),
        machine: machine.clone(),
    });
    // The pusher reads what the service already holds before its first push, so a restart neither rewrites version 1
    // nor pushes an unchanged state.
    let sink = Arc::new(push::TeamSink { registry: registry.clone(), device, machine: machine.clone() });
    let pusher = Arc::new(push::Pusher::new(source, sealer, sink)
        .with_spacing(settings.push_spacing())
        .with_check_every(settings.catalog_refresh()));
    // On a thread of its own, tried again until it works: a service that is down, or a network not up yet at boot,
    // must neither hold back the listener nor turn the team off until a restart.
    let worker_cancel = cancel.clone();
    let registered = registry.clone();
    // Outbound-only machines take their prompts from the mailbox (design §3.5): the check loop runs for them.
    // A two-way machine is dialled directly and runs no loop.
    let checker = (reach_now == sesync_protocol::registry::Reach::OutboundOnly).then(|| mailbox::Checker {
            link: Arc::new(registry.clone()),
            trust,
            applier: mailbox::Applier {
                keys: super::v3seal::MachineKeys::from_device(crypto_box::SecretKey::from_bytes(box_secret), &kem_seed),
                space: registry.space().to_string(),
                machine: machine.clone(),
                ledger: ledger.clone(),
                ports: mailbox::Ports {
                    catalog: ctx.catalog.clone(),
                    herdr: ctx.herdr.clone(),
                    turns: ctx.turns.clone(),
                    locks: ctx.locks.clone(),
                },
            },
            activity: Arc::new(mailbox::PaneActivity { catalog: ctx.catalog.clone(), herdr: ctx.herdr.clone() }),
            inbound: tracker.clone(),
            timing: settings.mailbox_timing(),
        });
    std::thread::spawn(move || {
        if !register_when_reached(&registered, &register, &worker_cancel) {
            return;
        }
        if let Some(checker) = checker {
            let cancel = worker_cancel.clone();
            std::thread::spawn(move || checker.run(cancel));
        }
        pusher.run(worker_cancel)
    });


    // A connection from the network is a notice, never a change: the operator decides `two-way`.
    let notice_cancel = cancel.clone();
    std::thread::spawn(move || {
        let mut noticed = false;
        while !notice_cancel.cancelled() {
            if !noticed && tracker.inbound_at() != 0 {
                eprintln!("bridge: reach: a connection arrived from the network; reach stays {reach_now}. To accept \
                           direct connections, run `sesync bridge reach two-way --direct-endpoint ws://ADDRESS`");
                noticed = true;
            }
            walk_while(&notice_cancel, Duration::from_secs(2));
        }
    });
    Ok(Some(cancel))
}

/// Wait up to `total`, watching the cancel flag.
fn walk_while(cancel: &push::Cancel, total: Duration) {
    let mut waited = Duration::ZERO;
    while waited < total && !cancel.cancelled() {
        let step = Duration::from_millis(250).min(total - waited);
        std::thread::sleep(step);
        waited += step;
    }
}

#[cfg(test)]
mod device_line_tests {
    use super::*;

    #[test]
    fn devices_line_up_and_say_how_long_ago_they_were_paired() {
        let device = |id: &str, label: &str, kind, created| devices::Device {
            id: id.into(), label: label.into(), created, token_sha256: String::new(), kind, unused_tokens: Vec::new(),
        };
        let list = [
            device("3d4313be6ba48237", "phone", devices::Kind::Phone, 1_000_000),
            device("593188ba5268d721", "work laptop", devices::Kind::Machine, 1_000_000 - 3 * 86_400),
        ];
        assert_eq!(device_lines(&list, 1_000_000 + 600), [
            "3d4313be6ba48237  phone    \"phone\"        paired 10m ago",
            "593188ba5268d721  machine  \"work laptop\"  paired 3d ago",
        ]);
    }
}
