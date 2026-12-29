//! This machine's bridge settings: `<bridge dir>/settings.json` (by default `~/.config/sesync/bridge/settings.json`).
//! Every field is optional. A command-line flag wins over the `SESYNC_*` environment, which wins over the file, which
//! wins over the built-in defaults. With no file at all the bridge uses generic defaults: no pairing endpoint, loopback
//! and private networks allowed, no team, no ntfy push, no dictation, `outbound-only` until an inbound connection
//! proves otherwise.
//!
//! ```json
//! { "version": 1,
//!   "endpoint": "ws://10.0.0.5:6768", "allow": "10.0.0.0/24,127.0.0.0/8",
//!   "machine": { "name": "laptop-b", "reach": "outbound-only",
//!                "team": { "url": "https://team.example.com", "space": "team-a" } },
//!   "ntfyUrl": "https://ntfy.example", "ntfyTopic": "agents", "ntfyTokenCommand": "cat ~/.ntfy-token" }
//! ```
//!
//! The file is strict: an unknown member is an error that names it, and a `version` newer than this binary understands
//! is refused with both numbers, so an old binary never mis-reads a new file. Blank strings count as absent.

use crate::bridge::upgrade_check::Named;
use crate::bridge::write_owner_only;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The configuration version this binary understands. A file with a greater value is refused.
pub const CONFIG_VERSION: u64 = 2;

/// The keys version 2 added, with the version that introduced them. A file that names one while its own
/// `version` is lower is refused, and the error names the key and the version that knows it.
const KEYS_SINCE_V2: &[&str] = &[
    "checkSeconds", "busyCheckSeconds", "fastSeconds", "fastWindowSeconds", "link",
];

/// The idle check interval's bounds, in seconds (the design's 30 to 60).
const CHECK_SECONDS: (u64, u64) = (30, 60);
/// The busy heuristic's bounds, in seconds; 0 turns it off.
const BUSY_SECONDS: (u64, u64) = (5, 60);
/// The fast mode's interval bounds, in seconds.
const FAST_SECONDS: (u64, u64) = (1, 60);
/// The fast mode's window bounds, in seconds.
const FAST_WINDOW_SECONDS: (u64, u64) = (1, 600);

/// The idle catalog refresh when a team is configured: a summary push is only as fresh as the list
/// it builds.
pub const CATALOG_REFRESH_WITH_TEAM_MS: u64 = 1000;
/// The idle catalog refresh with no team: the phone's list is not on a push path.
pub const CATALOG_REFRESH_NO_TEAM_MS: u64 = 5000;

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// The configuration file's version. Absent is 1; a greater value is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// The address a pairing offer tells the phone to dial (`ws://HOST:PORT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The networks allowed to connect, comma-separated CIDRs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    /// Names a client may ask this machine for beside its own addresses and hostname (`upgrade_check`): a DNS name, or
    /// the name a reverse proxy passes on. `NAME`, or `NAME:PORT` for that port only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
    /// This machine's registry identity and the team it pushes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy_topic: Option<String>,
    /// A shell command that prints the ntfy topic's publish token. Run once at startup; the token is never logged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy_token_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whisper_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whisper_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whisper_language: Option<String>,
    /// The speech server asked when `whisperUrl` does not answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whisper_fallback_url: Option<String>,
    /// Names the speech server would otherwise mishear.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whisper_prompt: Option<String>,
    /// The server that reads answers aloud (`bridge::voice`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_voice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_voice_pt: Option<String>,
}

/// The machine's registry settings (`machine` in the file).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineSettings {
    /// This machine's registry id. Defaults to the hostname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `two-way` or `outbound-only`. Absent is `outbound-only` until an inbound connection proves otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<String>,
    /// What a viewer dials when `reach` is `two-way`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamSettings>,
    /// How often the watcher re-reads the conversation list, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_refresh_ms: Option<u64>,
    /// At most one summary push per this many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_seconds: Option<u64>,
    /// The idle mailbox check interval, in seconds: 30 to 60. Default 60. (Config version 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_seconds: Option<u64>,
    /// The check interval while an agent here is working or waiting, in seconds; 0 turns the heuristic off.
    /// Default 10. (Config version 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_check_seconds: Option<u64>,
    /// The interval for `fastWindowSeconds` after activity, in seconds. Default 3. (Config version 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_seconds: Option<u64>,
    /// How long fast mode lasts after activity, in seconds. Default 60. (Config version 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_window_seconds: Option<u64>,
    /// Keep a socket open permanently, for a two-way machine behind NAT. Default false, and the work machines
    /// stay outbound-only. Stored now; it takes effect with the socket. (Config version 2.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<bool>,
}

/// The team service a machine pushes its summary to (`machine.team` in the file).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TeamSettings {
    /// The service base URL, `https://…`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The team. Absent: the credential's own space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// The credential file. Absent: `<config>/teams/<space>.cred`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// A key a version-2 file may name only when the file's own `version` is 2 or more. Refused with the key's name
/// and the version that knows it, so an old file with a new key is an error rather than a silent default.
fn check_key_versions(text: &str, version: u64, file: &Path) -> Result<(), String> {
    if version >= 2 {
        return Ok(());
    }
    let raw: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("{}: {e}", file.display()))?;
    let Some(machine) = raw.get("machine").and_then(|m| m.as_object()) else { return Ok(()) };
    for key in KEYS_SINCE_V2 {
        if machine.contains_key(*key) {
            return Err(format!(
                "{}: machine.{key} needs config version 2 (this file says version {version}); set \"version\": 2 \
                 once the release notes say this build reads it", file.display()));
        }
    }
    Ok(())
}

/// The settings file of the bridge whose state lives in `dir`.
pub fn path(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

/// The settings in `dir`, or the defaults when there is no file. A file that does not parse is an error that
/// names it, so a typo never silently falls back to the defaults. A value that does not parse is an error
/// naming the key and the expected shape; nothing falls back silently.
pub fn load(dir: &Path) -> Result<Settings, String> {
    let mut settings = load_file(dir)?;
    settings.apply_env()?;
    Ok(settings)
}

/// The settings the file itself holds, without what the environment overrides: what an edit of the file starts from.
pub fn load_file(dir: &Path) -> Result<Settings, String> {
    let file = path(dir);
    let mut settings = match std::fs::read_to_string(&file) {
        Ok(text) => {
            let settings: Settings = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
            check_key_versions(&text, settings.version.unwrap_or(1), &file)?;
            settings
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    settings = settings.trimmed();
    if let Some(version) = settings.version {
        if version > CONFIG_VERSION {
            return Err(format!(
                "{} is version {version}; this binary understands version {CONFIG_VERSION} and refuses to guess at \
                 what a newer file means", file.display()));
        }
    }
    settings.validate(&file)?;
    Ok(settings)
}

impl Settings {
    /// Blank values count as absent.
    fn trimmed(self) -> Settings {
        let keep = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let mut machine = self.machine.map(|m| MachineSettings {
            name: keep(m.name),
            reach: keep(m.reach),
            direct_endpoint: keep(m.direct_endpoint),
            team: m.team.map(|t| TeamSettings {
                url: keep(t.url), space: keep(t.space), credential: keep(t.credential),
            }),
            catalog_refresh_ms: m.catalog_refresh_ms,
            push_seconds: m.push_seconds,
            check_seconds: m.check_seconds,
            busy_check_seconds: m.busy_check_seconds,
            fast_seconds: m.fast_seconds,
            fast_window_seconds: m.fast_window_seconds,
            link: m.link,
        });
        if let Some(m) = &machine {
            if m.name.is_none() && m.reach.is_none() && m.direct_endpoint.is_none() && m.team.is_none()
                && m.catalog_refresh_ms.is_none() && m.push_seconds.is_none() && m.check_seconds.is_none()
                && m.busy_check_seconds.is_none() && m.fast_seconds.is_none()
                && m.fast_window_seconds.is_none() && m.link.is_none()
            {
                machine = None;
            }
        }
        Settings {
            version: self.version,
            endpoint: keep(self.endpoint),
            allow: keep(self.allow),
            hosts: self.hosts.map(|all| all.iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect()),
            machine,
            ntfy_url: keep(self.ntfy_url),
            ntfy_topic: keep(self.ntfy_topic),
            ntfy_token_command: keep(self.ntfy_token_command),
            whisper_url: keep(self.whisper_url),
            whisper_model: keep(self.whisper_model),
            whisper_language: keep(self.whisper_language),
            whisper_fallback_url: keep(self.whisper_fallback_url),
            whisper_prompt: keep(self.whisper_prompt),
            tts_url: keep(self.tts_url),
            tts_model: keep(self.tts_model),
            tts_voice: keep(self.tts_voice),
            tts_voice_pt: keep(self.tts_voice_pt),
        }
    }

    /// Check the values whose meaning is not a string. The error names the key, never a line number.
    fn validate(&self, file: &Path) -> Result<(), String> {
        if let Some(bad) = self.hosts.iter().flatten().find(|host| Named::parse(host).is_none()) {
            return Err(format!("{}: hosts has {bad:?}; a host is a name such as \"sesync.example.net\", without ws://", file.display()));
        }
        if let Some(reach) = self.machine.as_ref().and_then(|m| m.reach.as_deref()) {
            if sesync_protocol::registry::Reach::parse(reach).is_none() {
                return Err(format!(
                    "{}: machine.reach is {reach:?}; it is \"two-way\" or \"outbound-only\"", file.display()));
            }
        }
        if self.machine.as_ref().is_some_and(|m| m.push_seconds == Some(0)) {
            return Err(format!("{}: machine.pushSeconds is 0; it is a positive number of seconds", file.display()));
        }
        let Some(m) = &self.machine else { return Ok(()) };
        let bounds = [
            ("checkSeconds", m.check_seconds, CHECK_SECONDS),
            ("fastSeconds", m.fast_seconds, FAST_SECONDS),
            ("fastWindowSeconds", m.fast_window_seconds, FAST_WINDOW_SECONDS),
        ];
        for (key, value, (lo, hi)) in bounds {
            if let Some(v) = value.filter(|v| *v < lo || *v > hi) {
                return Err(format!("{}: machine.{key} is {v}; it is {lo} to {hi} seconds", file.display()));
            }
        }
        if let Some(v) = m.busy_check_seconds.filter(|v| *v != 0 && (*v < BUSY_SECONDS.0 || *v > BUSY_SECONDS.1)) {
            return Err(format!("{}: machine.busyCheckSeconds is {v}; it is 0 (off) or {} to {} seconds",
                file.display(), BUSY_SECONDS.0, BUSY_SECONDS.1));
        }
        Ok(())
    }

    /// The `SESYNC_*` layer, between the file and a command-line flag. A value that does not parse is
    /// an error naming the variable; nothing is ignored.
    fn apply_env(&mut self) -> Result<(), String> {
        self.apply_env_from(|name| std::env::var(name).ok())
    }

    fn apply_env_from(&mut self, get: impl Fn(&str) -> Option<String>) -> Result<(), String> {
        for (name, key, (lo, hi)) in [
            ("SESYNC_CHECK_SECONDS", "checkSeconds", CHECK_SECONDS),
            ("SESYNC_FAST_SECONDS", "fastSeconds", FAST_SECONDS),
        ] {
            if let Some(v) = get(name).filter(|v| !v.trim().is_empty()) {
                let seconds: u64 = v.trim().parse().ok().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!(
                    "{name} is {v:?}; it is a whole number of seconds from {lo} to {hi} (machine.{key})"))?;
                let machine = self.machine.get_or_insert_with(MachineSettings::default);
                if key == "checkSeconds" {
                    machine.check_seconds = Some(seconds);
                } else {
                    machine.fast_seconds = Some(seconds);
                }
            }
        }
        let set_team = |settings: &mut Settings, key: &str, value: String| {
            let machine = settings.machine.get_or_insert_with(MachineSettings::default);
            let team = machine.team.get_or_insert_with(TeamSettings::default);
            match key {
                "url" => team.url = Some(value),
                "space" => team.space = Some(value),
                _ => {}
            }
        };
        if let Some(v) = get("SESYNC_TEAM_URL").filter(|v| !v.trim().is_empty()) {
            set_team(self, "url", v);
        }
        if let Some(v) = get("SESYNC_TEAM_SPACE").filter(|v| !v.trim().is_empty()) {
            set_team(self, "space", v);
        }
        if let Some(v) = get("SESYNC_MACHINE").filter(|v| !v.trim().is_empty()) {
            self.machine.get_or_insert_with(MachineSettings::default).name = Some(v);
        }
        if let Some(v) = get("SESYNC_CA_FILE").filter(|v| !v.trim().is_empty()) {
            // The TLS roots come from the operating system's certificate store (`http_agent`).
            // A private CA file would need a second TLS configuration, which this release does not
            // ship; refusing is honest, silently ignoring the variable would not be.
            return Err(format!(
                "SESYNC_CA_FILE is set to {v:?}, but this release trusts the operating system's certificate store \
                 only; install the CA there, or unset SESYNC_CA_FILE"));
        }
        Ok(())
    }

    /// This machine's registry id: `machine.name`, else the hostname, sanitised to what the service
    /// accepts (a hostname can carry a space or a slash on some systems).
    pub fn machine_name(&self) -> String {
        let raw = self.machine.as_ref().and_then(|m| m.name.clone()).unwrap_or_else(hostname);
        crate::machines::registry::sanitize_machine_id(&raw)
    }

    /// The configured reach, else `outbound-only`. The registry is the authority; this is only what
    /// the machine reports until the registry says otherwise.
    pub fn reach(&self) -> sesync_protocol::registry::Reach {
        self.machine.as_ref()
            .and_then(|m| m.reach.as_deref())
            .and_then(sesync_protocol::registry::Reach::parse)
            .unwrap_or_default()
    }

    /// What a viewer dials when `reach` is `two-way`.
    pub fn direct_endpoint(&self) -> Option<&str> {
        self.machine.as_ref().and_then(|m| m.direct_endpoint.as_deref())
    }

    /// The team service, if one is configured.
    pub fn team(&self) -> Option<&TeamSettings> {
        self.machine.as_ref().and_then(|m| m.team.as_ref())
    }

    /// How often the watcher re-reads the conversation list: faster when a summary push depends on it.
    pub fn catalog_refresh(&self) -> Duration {
        let default = if self.team().and_then(|t| t.url.as_deref()).is_some_and(|u| !u.is_empty()) {
            CATALOG_REFRESH_WITH_TEAM_MS
        } else {
            CATALOG_REFRESH_NO_TEAM_MS
        };
        Duration::from_millis(self.machine.as_ref().and_then(|m| m.catalog_refresh_ms).unwrap_or(default))
    }

    /// The mailbox's check timing, from `checkSeconds`, `busyCheckSeconds`, `fastSeconds` and `fastWindowSeconds`.
    pub fn mailbox_timing(&self) -> crate::bridge::mailbox::Timing {
        let m = self.machine.as_ref();
        let busy = m.and_then(|m| m.busy_check_seconds).unwrap_or(10);
        crate::bridge::mailbox::Timing {
            check: Duration::from_secs(m.and_then(|m| m.check_seconds).unwrap_or(60)),
            busy: (busy > 0).then(|| Duration::from_secs(busy)),
            fast: Duration::from_secs(m.and_then(|m| m.fast_seconds).unwrap_or(3)),
            fast_window: Duration::from_secs(m.and_then(|m| m.fast_window_seconds).unwrap_or(60)),
        }
    }

    /// Whether the permanent link is wanted (default off).
    pub fn link(&self) -> bool {
        self.machine.as_ref().and_then(|m| m.link).unwrap_or(false)
    }

    /// The shortest gap between two summary pushes.
    pub fn push_spacing(&self) -> Duration {
        Duration::from_secs(self.machine.as_ref().and_then(|m| m.push_seconds).unwrap_or(1).max(1))
    }
}

/// Write the settings file owner-only, atomically. Creates the directory.
pub fn save(dir: &Path, settings: &Settings) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    // Never a file `load` would then refuse: the bridge would not start.
    check_key_versions(&text, settings.version.unwrap_or(1), &path(dir))?;
    settings.validate(&path(dir))?;
    write_owner_only(&path(dir), format!("{text}\n").as_bytes())
}

/// Add a host to the `hosts` of the file and leave the rest of it as it is.
pub fn add_host(dir: &Path, host: &str) -> Result<(), String> {
    let file = path(dir);
    let mut raw: serde_json::Value = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let hosts = raw.as_object_mut().map(|all| all.entry("hosts").or_insert(serde_json::json!([])));
    let Some(serde_json::Value::Array(hosts)) = hosts else {
        return Err(format!("{}: hosts is not a list", file.display()));
    };
    hosts.push(host.into());
    let text = serde_json::to_string_pretty(&raw).map_err(|e| e.to_string())?;
    write_owner_only(&file, format!("{text}\n").as_bytes())
}

/// This machine's hostname; `this machine` when the kernel and the environment offer none.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "this machine".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sesync-bridge-settings-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn no_file_is_the_generic_defaults() {
        let s = load(&dir("none")).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.reach(), sesync_protocol::registry::Reach::OutboundOnly);
        assert_eq!(s.catalog_refresh(), Duration::from_millis(CATALOG_REFRESH_NO_TEAM_MS));
        assert_eq!(s.push_spacing(), Duration::from_secs(1));
        assert!(s.team().is_none());
    }

    #[test]
    fn a_hostname_with_spaces_still_names_a_valid_machine() {
        let s = Settings::default();
        let name = s.machine_name();
        assert!(!name.is_empty() && !name.contains(' '), "{name:?}");
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')), "{name:?}");
    }

    #[test]
    fn a_file_sets_each_field_and_blank_values_count_as_absent() {
        let d = dir("some");
        std::fs::write(path(&d), r#"{"endpoint":" ws://10.0.0.5:6768 ","allow":"","ntfyUrl":"https://n.example"}"#).unwrap();
        let s = load(&d).unwrap();
        assert_eq!(s.endpoint.as_deref(), Some("ws://10.0.0.5:6768"));
        assert_eq!(s.allow, None);
        assert_eq!(s.ntfy_url.as_deref(), Some("https://n.example"));
    }

    #[test]
    fn a_host_is_added_beside_what_the_file_already_says() {
        let d = dir("hosts");
        add_host(&d, "one.example.net").unwrap();
        std::fs::write(path(&d), r#"{"allow":"10.0.0.0/24","hosts":[" one.example.net ",""]}"#).unwrap();
        assert_eq!(load(&d).unwrap().hosts, Some(vec!["one.example.net".to_string()]));
        add_host(&d, "two.example.net:8443").unwrap();
        let s = load(&d).unwrap();
        assert_eq!(s.hosts.unwrap(), ["one.example.net", "two.example.net:8443"]);
        assert_eq!(s.allow.as_deref(), Some("10.0.0.0/24"));
        std::fs::write(path(&d), r#"{"hosts":["wss://one.example.net"]}"#).unwrap();
        assert!(load(&d).unwrap_err().contains("wss://one.example.net"));
    }

    #[test]
    fn a_misspelt_field_or_broken_file_is_an_error_naming_the_file() {
        let d = dir("bad");
        std::fs::write(path(&d), r#"{"endpiont":"ws://x:1"}"#).unwrap();
        let err = load(&d).unwrap_err();
        assert!(err.contains("settings.json") && err.contains("endpiont"), "{err}");
        std::fs::write(path(&d), "{").unwrap();
        assert!(load(&d).is_err());
        // A typo inside the machine object is refused too, not silently defaulted.
        std::fs::write(path(&d), r#"{"machine":{"rechh":"two-way"}}"#).unwrap();
        assert!(load(&d).unwrap_err().contains("rechh"));
    }

    #[test]
    fn the_phase_one_keys_apply_with_their_defaults() {
        let d = dir("machine");
        std::fs::write(path(&d), r#"{"version":1,
            "machine":{"name":"laptop-b","reach":"two-way","directEndpoint":"ws://laptop-b.example:6768",
                       "team":{"url":"https://team.example.com"},"catalogRefreshMs":1500,"pushSeconds":2}}"#).unwrap();
        let s = load(&d).unwrap();
        assert_eq!(s.machine_name(), "laptop-b");
        assert_eq!(s.reach(), sesync_protocol::registry::Reach::TwoWay);
        assert_eq!(s.direct_endpoint(), Some("ws://laptop-b.example:6768"));
        assert_eq!(s.team().unwrap().url.as_deref(), Some("https://team.example.com"));
        assert_eq!(s.catalog_refresh(), Duration::from_millis(1500));
        assert_eq!(s.push_spacing(), Duration::from_secs(2));
    }

    #[test]
    fn an_unknown_reach_or_a_zero_spacing_is_refused_by_name() {
        let d = dir("reach");
        std::fs::write(path(&d), r#"{"machine":{"reach":"sometimes"}}"#).unwrap();
        assert!(load(&d).unwrap_err().contains("machine.reach"));
        std::fs::write(path(&d), r#"{"machine":{"pushSeconds":0}}"#).unwrap();
        assert!(load(&d).unwrap_err().contains("machine.pushSeconds"));
    }

    #[test]
    fn a_file_from_a_newer_release_is_refused_with_both_versions() {
        let d = dir("newer");
        std::fs::write(path(&d), r#"{"version":7}"#).unwrap();
        let err = load(&d).unwrap_err();
        assert!(err.contains('7') && err.contains(&CONFIG_VERSION.to_string()), "{err}");
    }

    #[test]
    fn environment_values_override_the_file() {
        let mut s = Settings::default();
        let d = dir("env-file");
        std::fs::write(path(&d), r#"{"machine":{"name":"from-file","team":{"url":"https://file.example"}}}"#).unwrap();
        let env = |name: &str| match name {
            "SESYNC_MACHINE" => Some("from-env".to_string()),
            "SESYNC_TEAM_URL" => Some("https://env.example".to_string()),
            "SESYNC_TEAM_SPACE" => Some("team-a".to_string()),
            _ => None,
        };
        s.apply_env_from(env).unwrap();
        assert_eq!(s.machine_name(), "from-env");
        assert_eq!(s.team().unwrap().url.as_deref(), Some("https://env.example"));
        assert_eq!(s.team().unwrap().space.as_deref(), Some("team-a"));
    }

    #[test]
    fn a_bad_environment_value_is_refused_by_name() {
        let mut s = Settings::default();
        let err = s.apply_env_from(|name| (name == "SESYNC_CA_FILE").then(|| "/etc/ca.pem".to_string())).unwrap_err();
        assert!(err.contains("SESYNC_CA_FILE"), "{err}");
    }

    #[test]
    fn a_saved_file_loads_back_and_is_owner_only() {
        let d = dir("save");
        let mut s = load(&d).unwrap();
        s.machine = Some(MachineSettings { name: Some("laptop-b".into()), ..Default::default() });
        save(&d, &s).unwrap();
        assert_eq!(load(&d).unwrap().machine_name(), "laptop-b");
        assert!(!std::fs::read_to_string(path(&d)).unwrap().contains("\"endpoint\": null"),
            "absent fields are not written as null");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(path(&d)).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
