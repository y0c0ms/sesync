//! The registry client: what a machine pushes its summary to and what a viewer lists machines from.
//!
//! One `Registry` is built from the machine's team configuration (`machine.team` in the bridge
//! settings, the credential `sesync team join` wrote). It sends the bearer token of that
//! credential, on `https://` only unless the existing `team_url::check_scheme` allows plain HTTP,
//! with the protocol header on every request.
//!
//! The transport rules are one place: a refusal is final unless it is a 5xx or a 429, a transport
//! failure is retried with a growing wait, and a retry re-sends the same request ([`Retry`]).

use crate::bridge::settings::Settings;
use crate::team_join::{self, Credential};
use crate::team_url;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sesync_protocol::error::{ErrorBody, ErrorCode};
use sesync_protocol::mailbox::{AckReply, AckRequest, CheckReply, CheckRequest, DropReply, DropRequest, PutRequest as MailPutRequest, PutReply as MailPutReply};
use sesync_protocol::registry::{ListReply, ListRequest, MachineRow};
use sesync_protocol::summary::{GetReply, GetRequest, PutReply, PutRequest};
use sesync_protocol::{ProtocolInfo, PROTOCOL_HEADER, PROTOCOL_VERSION};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Waits between attempts, in milliseconds: four attempts in total, about 3.5 s. A 5xx and a
/// transport failure retry; every other refusal is final.
const RETRY_WAITS_MS: [u64; 4] = [200, 500, 1000, 1800];
/// One request's whole budget.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The team a machine pushes to and a viewer lists from: the service's base URL and the credential
/// file that holds the token, space and machine id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamConfig {
    /// The service base URL, without a trailing slash.
    pub url: String,
    /// The credential file (`<config>/teams/<space>.cred` by default).
    pub credential: PathBuf,
}

impl TeamConfig {
    /// From the bridge settings and the config directory. None when no team is configured, which
    /// is a machine that only serves local clients. A configured team with no credential is an
    /// error naming the file, never a silent no-op.
    pub fn from_settings(config_dir: &Path, settings: &Settings) -> Result<Option<TeamConfig>, String> {
        let team = settings.machine.as_ref().and_then(|m| m.team.as_ref());
        let Some(url) = team.and_then(|t| t.url.clone()).filter(|u| !u.trim().is_empty()) else {
            return Ok(None);
        };
        let url = url.trim().trim_end_matches('/').to_string();
        let credential = match team.and_then(|t| t.credential.as_deref()).filter(|c| !c.trim().is_empty()) {
            Some(path) => PathBuf::from(path),
            None => match team.and_then(|t| t.space.clone()).filter(|s| !s.trim().is_empty()) {
                Some(space) => crate::team_join::credential_path(config_dir, &space),
                // One team joined on this machine is the common case: use its credential, so a
                // viewer needs no second setting. Several teams must be named, never guessed.
                None => one_credential(config_dir)?,
            },
        };
        Ok(Some(TeamConfig { url, credential }))
    }
}

/// A machine id the registry accepts, from a hostname or a configured name: every character outside
/// `[A-Za-z0-9._-]` becomes `-`, the result is cut to 64, and a name with nothing left is
/// `this-machine`. The result always passes the service's machine-id rule.
pub fn sanitize_machine_id(raw: &str) -> String {
    let mapped: String = raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' })
        .take(64)
        .collect();
    let trimmed = mapped.trim_matches('-');
    if trimmed.is_empty() { "this-machine".to_string() } else { trimmed.to_string() }
}

/// The only credential file under `<config>/teams`, for a machine that belongs to one team. None
/// (an error naming the fix) when there is none or when there are several.
fn one_credential(config_dir: &Path) -> Result<PathBuf, String> {
    let dir = config_dir.join("teams");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "cred"))
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!(
            "a team service is configured but no credential was found in {}; run `sesync team join`",
            dir.display())),
        _ => Err(format!(
            "several team credentials are in {}; set machine.team.space (or machine.team.credential) to choose one",
            dir.display())),
    }
}

/// Whether a request may be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// The request will not succeed by repeating it.
    No,
    /// A transient failure: wait and try again.
    Backoff,
}

/// What the registry client can fail with. The classification, not the wording, is what callers use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The machine's own configuration or credential is wrong. Never retried.
    Config(String),
    /// The service could not be reached: DNS, TLS, connection, timeout.
    Unreachable,
    /// The service answered a refusal, with the stable code when it sent one.
    Remote { status: u16, code: Option<ErrorCode>, message: String },
    /// The two sides do not speak the same protocol. Never retried.
    Protocol(String),
    /// The token was refused. Never retried: renew or rejoin.
    Auth(String),
}

impl TransportError {
    /// Whether repeating the request can help. One place, tested.
    pub fn retry(&self) -> Retry {
        match self {
            TransportError::Unreachable => Retry::Backoff,
            TransportError::Remote { status, .. } if *status >= 500 || *status == 429 => Retry::Backoff,
            _ => Retry::No,
        }
    }

    /// The failure as a line a user can read. Never carries the token.
    pub fn describe(&self) -> String {
        match self {
            TransportError::Config(m) => format!("configuration: {m}"),
            TransportError::Unreachable => "the team service could not be reached".into(),
            TransportError::Remote { status, code, message } => match code {
                Some(code) => format!("the team service refused ({status} {}): {message}", code.as_str()),
                None => format!("the team service refused ({status}): {message}"),
            },
            TransportError::Protocol(m) => format!("the team service does not speak this protocol: {m}"),
            TransportError::Auth(m) => format!("the team service refused the credential: {m}"),
        }
    }
}

impl From<ureq::Error> for TransportError {
    fn from(e: ureq::Error) -> TransportError {
        match e {
            ureq::Error::Status(status, response) => {
                let body = response.into_json::<ErrorBody>().unwrap_or_default();
                match status {
                    401 | 403 if body.code != Some(ErrorCode::NotAMachine) =>
                        TransportError::Auth(body.error),
                    400 if body.code == Some(ErrorCode::UnsupportedProtocol) =>
                        TransportError::Protocol(body.error),
                    _ => TransportError::Remote { status, code: body.code, message: body.error },
                }
            }
            ureq::Error::Transport(t) => match t.kind() {
                ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns | ureq::ErrorKind::Io
                | ureq::ErrorKind::ProxyConnect | ureq::ErrorKind::ProxyUnauthorized => TransportError::Unreachable,
                _ => TransportError::Config(t.to_string()),
            },
        }
    }
}

impl std::fmt::Debug for Registry {
    /// The identity, never the token: a debug line may be printed or logged.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry").field("base", &self.base).field("space", &self.space)
            .field("machine", &self.machine).field("token", &"<held>").finish()
    }
}

/// A client of one team's registry, for one machine's credential. Cheap to clone: the branches
/// share one HTTP agent.
#[derive(Clone)]
pub struct Registry {
    base: String,
    space: String,
    machine: String,
    token: String,
    agent: ureq::Agent,
}

impl Registry {
    /// From the machine's configuration: the service URL and the credential file. Refuses a
    /// non-https URL unless the existing rule allows it, so a token never leaves over plain http by
    /// accident, and refuses a credential that belongs to another space or machine.
    pub fn new(cfg: &TeamConfig) -> Result<Registry, TransportError> {
        team_url::check_scheme(&cfg.url).map_err(TransportError::Config)?;
        let credential = team_join::load(&cfg.credential).map_err(TransportError::Config)?;
        Registry::from_credential(&cfg.url, &credential)
    }

    /// From a credential already loaded (the bridge's serve task holds one).
    pub fn from_credential(url: &str, credential: &Credential) -> Result<Registry, TransportError> {
        team_url::check_scheme(url).map_err(TransportError::Config)?;
        if credential.token.is_empty() {
            return Err(TransportError::Config("the team credential holds no token".into()));
        }
        let base = url.trim().trim_end_matches('/').to_string();
        let agent = agent_for(&base);
        Ok(Registry {
            base,
            space: credential.space.clone(),
            machine: credential.machine.clone(),
            token: credential.token.clone(),
            agent,
        })
    }

    pub fn space(&self) -> &str { &self.space }
    pub fn machine(&self) -> &str { &self.machine }
    /// The service this client talks to, for a log line.
    pub fn base(&self) -> &str { &self.base }

    /// `GET /v1/protocol`: what the service speaks. A client checks a feature here before relying
    /// on it, so a missing feature is an explanation, not a half-done request.
    pub fn protocol(&self) -> Result<ProtocolInfo, TransportError> {
        let url = format!("{}/v1/protocol", self.base);
        let response = self.attempt(|| self.agent.get(&url).set(PROTOCOL_HEADER, "1").call())?;
        let info: ProtocolInfo = response.into_json().map_err(|e| TransportError::Protocol(e.to_string()))?;
        if info.protocol < PROTOCOL_VERSION || info.min > PROTOCOL_VERSION {
            return Err(TransportError::Protocol(format!(
                "the service speaks protocol {}..{}", info.min, info.protocol)));
        }
        Ok(info)
    }

    /// `POST /v1/machines/register`.
    pub fn register(&self, req: &sesync_protocol::registry::RegisterRequest) -> Result<MachineRow, TransportError> {
        let reply: sesync_protocol::registry::RegisterReply = self.post("/v1/machines/register", req)?;
        Ok(reply.machine)
    }

    /// `POST /v1/machines/reach`.
    pub fn set_reach(&self, req: &sesync_protocol::registry::ReachRequest) -> Result<MachineRow, TransportError> {
        let reply: sesync_protocol::registry::MachineReply = self.post("/v1/machines/reach", req)?;
        Ok(reply.machine)
    }

    /// `POST /v1/machines/list`: every machine of the space, sorted by the service.
    pub fn list(&self) -> Result<Vec<MachineRow>, TransportError> {
        let reply: ListReply = self.post("/v1/machines/list", &ListRequest { space: self.space.clone() })?;
        Ok(reply.machines)
    }

    /// `POST /v1/machines/summary/put`.
    pub fn put_summary(&self, version: u64, sealed: &[u8]) -> Result<(), TransportError> {
        let req = PutRequest {
            space: self.space.clone(), machine: self.machine.clone(), version, sealed: sealed.to_vec(),
        };
        let _: PutReply = self.post("/v1/machines/summary/put", &req)?;
        Ok(())
    }

    /// `POST /v1/mail/put`: queue one sealed envelope for `machine`. Idempotent on `client_id`.
    pub fn put_mail(&self, machine: &str, client_id: &str, envelope: &[u8]) -> Result<MailPutReply, TransportError> {
        let req = MailPutRequest {
            space: self.space.clone(),
            machine: machine.to_string(),
            client_id: client_id.to_string(),
            envelope: envelope.to_vec(),
        };
        self.post("/v1/mail/put", &req)
    }

    /// `POST /v1/mail/drop`: cancel an envelope this machine queued, if it has not been delivered.
    pub fn drop_mail(&self, machine: &str, client_id: &str) -> Result<bool, TransportError> {
        let req = DropRequest { space: self.space.clone(), machine: machine.to_string(), client_id: client_id.to_string() };
        let reply: DropReply = self.post("/v1/mail/drop", &req)?;
        Ok(reply.dropped)
    }

    /// `POST /v1/machines/check`: the machine's heartbeat, its finished envelopes and its next mail.
    pub fn check(&self, req: &CheckRequest) -> Result<CheckReply, TransportError> {
        let req = CheckRequest { space: self.space.clone(), machine: self.machine.clone(), ..req.clone() };
        self.post("/v1/machines/check", &req)
    }

    /// `POST /v1/machines/ack`: acknowledge envelopes the machine finished, outside a check.
    pub fn ack(&self, seqs: &[u64]) -> Result<(), TransportError> {
        let req = AckRequest { space: self.space.clone(), machine: self.machine.clone(), seqs: seqs.to_vec() };
        let _: AckReply = self.post("/v1/machines/ack", &req)?;
        Ok(())
    }

    /// `POST /v1/machines/summary/get`. None when the machine has pushed none yet (`404 no_summary`).
    pub fn summary(&self, machine: &str) -> Result<Option<(u64, Vec<u8>)>, TransportError> {
        let req = GetRequest { space: self.space.clone(), machine: machine.to_string() };
        match self.post::<_, GetReply>("/v1/machines/summary/get", &req) {
            Ok(reply) => Ok(Some((reply.version, reply.sealed))),
            Err(TransportError::Remote { status: 404, code: Some(ErrorCode::NoSummary), .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn post<B: Serialize, R: DeserializeOwned>(&self, path: &str, body: &B) -> Result<R, TransportError> {
        let url = format!("{}{path}", self.base);
        let response = self.attempt(|| {
            self.agent.post(&url)
                .set(PROTOCOL_HEADER, "1")
                .set("Authorization", &format!("Bearer {}", self.token))
                .send_json(body)
        })?;
        response.into_json().map_err(|e| TransportError::Protocol(format!("the reply is not the expected JSON: {e}")))
    }

    /// Run one request, retrying only what [`TransportError::retry`] says may be repeated, with the
    /// repository's growing waits. The last failure is returned.
    fn attempt<F>(&self, mut call: F) -> Result<ureq::Response, TransportError>
    where
        F: FnMut() -> Result<ureq::Response, ureq::Error>,
    {
        let mut attempt = 0;
        loop {
            match call() {
                Ok(response) => return Ok(response),
                Err(e) => {
                    let error = TransportError::from(e);
                    if error.retry() == Retry::Backoff && attempt + 1 < RETRY_WAITS_MS.len() {
                        std::thread::sleep(Duration::from_millis(RETRY_WAITS_MS[attempt]));
                        attempt += 1;
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }
}

/// The HTTP agent for one service: the configured proxy (or the environment's), the platform's
/// certificate store (`http_agent`), and the request budget. A fresh connection is the default
/// here: the console machine's network is what the mailbox path is designed around.
fn agent_for(base: &str) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout(TIMEOUT).tls_config(crate::http_agent::roots());
    if let Some(proxy) = proxy_for(base) {
        if let Ok(proxy) = ureq::Proxy::new(&proxy) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

/// The proxy to use for `base`: `HTTPS_PROXY`, unless `NO_PROXY` names its host or the host is
/// loopback. Loopback is never proxied, so a local test service is reached directly.
fn proxy_for(base: &str) -> Option<String> {
    let proxy = std::env::var("HTTPS_PROXY").or_else(|_| std::env::var("https_proxy")).ok()?;
    if proxy.trim().is_empty() {
        return None;
    }
    let host = host_of(base)?;
    if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    if no_proxy_matches(host, &std::env::var("NO_PROXY").or_else(|_| std::env::var("no_proxy")).unwrap_or_default()) {
        return None;
    }
    Some(proxy)
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    (!host.is_empty()).then_some(host)
}

/// Whether `NO_PROXY` names `host`: a comma-separated list of hosts, domains (`.example.com` or
/// `example.com`, both matching any subdomain) and `*`.
fn no_proxy_matches(host: &str, no_proxy: &str) -> bool {
    let host = host.to_ascii_lowercase();
    no_proxy.split(',').map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase()).any(|entry| {
        if entry.is_empty() {
            return false;
        }
        entry == "*" || host == entry || host.ends_with(&format!(".{entry}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_classification_is_one_place() {
        assert_eq!(TransportError::Unreachable.retry(), Retry::Backoff);
        for status in [500u16, 503, 429] {
            assert_eq!(TransportError::Remote { status, code: None, message: String::new() }.retry(), Retry::Backoff,
                "{status} may be retried");
        }
        for status in [400u16, 401, 403, 404, 409, 413] {
            assert_eq!(TransportError::Remote { status, code: None, message: String::new() }.retry(), Retry::No,
                "{status} is final");
        }
        assert_eq!(TransportError::Auth(String::new()).retry(), Retry::No);
        assert_eq!(TransportError::Protocol(String::new()).retry(), Retry::No);
        assert_eq!(TransportError::Config(String::new()).retry(), Retry::No);
    }

    #[test]
    fn no_proxy_matches_domains_and_never_a_lookalike() {
        assert!(no_proxy_matches("team.example.com", "team.example.com"));
        assert!(no_proxy_matches("team.example.com", ".example.com"));
        assert!(no_proxy_matches("a.b.example.com", "example.com"));
        assert!(no_proxy_matches("anything", "*"));
        assert!(!no_proxy_matches("notexample.com", "example.com"));
        assert!(!no_proxy_matches("team.example.com", "other.example"));
    }

    #[test]
    fn a_hostname_becomes_a_machine_id_the_service_accepts() {
        assert_eq!(sanitize_machine_id("laptop-b"), "laptop-b");
        assert_eq!(sanitize_machine_id("My Laptop (work)"), "My-Laptop--work");
        assert_eq!(sanitize_machine_id("  "), "this-machine");
        assert_eq!(sanitize_machine_id("é"), "this-machine");
        assert!(sanitize_machine_id(&"x".repeat(100)).len() <= 64);
        assert!(!sanitize_machine_id("a/b c").contains('/'));
    }

    #[test]
    fn a_team_without_a_url_is_no_team() {
        let dir = std::env::temp_dir().join(format!("sesync-team-config-{}", std::process::id()));
        assert_eq!(TeamConfig::from_settings(&dir, &Settings::default()).unwrap(), None);
    }

    #[test]
    fn a_configured_team_without_a_credential_names_the_fix() {
        let dir = std::env::temp_dir().join(format!("sesync-team-config-missing-{}", std::process::id()));
        let mut s = Settings::default();
        s.machine = Some(crate::bridge::settings::MachineSettings {
            team: Some(crate::bridge::settings::TeamSettings {
                url: Some("https://team.example.com".into()), space: None, credential: None,
            }),
            ..Default::default()
        });
        let err = TeamConfig::from_settings(&dir, &s).unwrap_err();
        assert!(err.contains("team join"), "{err}");
    }
}
