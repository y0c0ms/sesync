//! Push notifications to an ntfy topic (`https://ntfy.sh`-style server), for when the phone is not
//! connected. The token is read once at startup from a shell command (`sh -c`), so it never sits in
//! the config file or on a command line. It is sent only as an `Authorization: Bearer` header and is
//! never part of an error message or a log line.

use base64::Engine;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Longest a publish may take before it is abandoned. Publishes run on their own thread, so this
/// bounds that thread rather than anything the phone waits for.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Longest the token command may run at startup before it is killed.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(20);

/// A validated ntfy target: the server's base URL, the topic, and the bearer token.
#[derive(Clone)]
pub struct Config {
    base: String,
    topic: String,
    token: String,
}

/// Validate the target and run `token_command` once with `sh -c`. Its trimmed stdout is the token.
/// The error text never contains the token, and the command's stderr is discarded so it cannot leak
/// into the log either.
pub fn load(url: &str, topic: &str, token_command: &str) -> Result<Config, String> {
    let base = url.trim().trim_end_matches('/').to_string();
    let host = base.strip_prefix("https://").or_else(|| base.strip_prefix("http://"));
    match host {
        Some(h) if !h.is_empty() && !h.contains(char::is_whitespace) => {}
        _ => return Err("the ntfy URL must be http:// or https:// followed by a host".into()),
    }
    if topic.is_empty() || topic.chars().any(|c| c == '/' || c == '?' || c == '#' || c.is_whitespace() || c.is_control()) {
        return Err("the ntfy topic must be non-empty and contain no '/', '?', '#' or whitespace".into());
    }
    if token_command.trim().is_empty() {
        return Err("the ntfy token command is empty".into());
    }
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(token_command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not run the ntfy token command: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("could not read the ntfy token command's output")?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= TOKEN_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the ntfy token command timed out".into());
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("could not wait for the ntfy token command: {e}")),
        }
    };
    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("the ntfy token command failed (exit code {code})"),
            None => "the ntfy token command was killed by a signal".into(),
        });
    }
    let output = reader.join().unwrap_or_default();
    let token = String::from_utf8_lossy(&output).trim().to_string();
    if token.is_empty() {
        return Err("the ntfy token command printed nothing".into());
    }
    if token.chars().any(char::is_control) {
        return Err("the ntfy token must be a single line".into());
    }
    Ok(Config { base, topic: topic.to_string(), token })
}

/// The URL a publish posts to: the base URL, then the topic.
fn endpoint(config: &Config) -> String {
    format!("{}/{}", config.base, config.topic)
}

/// A header value ntfy reads as the title. ASCII passes through; anything else is RFC 2047
/// encoded (`=?UTF-8?B?...?=`), which keeps control characters and non-ASCII text out of the header.
fn header_text(text: &str) -> String {
    if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        text.to_string()
    } else {
        format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(text))
    }
}

/// POST `body` to the topic as one notification. `priority` is ntfy's 1 (min) to 5 (max); `tags` are
/// ntfy's emoji shortcodes. Blocking, with a 5 s timeout: call it off the request path.
pub fn publish(config: &Config, title: &str, body: &str, priority: u8, tags: &[&str]) -> Result<(), Refusal> {
    let agent = crate::http_agent::agent(TIMEOUT);
    // `Cache: no`: ntfy keeps a message for its cache window (12 h by default) and sends it to every subscriber that
    // joins, so an app installed or re-subscribed later would be shown each push it missed as a fresh notification.
    let mut request = agent
        .post(&endpoint(config))
        .set("Authorization", &format!("Bearer {}", config.token))
        .set("Title", &header_text(title))
        .set("Priority", &priority.to_string())
        .set("Cache", "no");
    if !tags.is_empty() {
        request = request.set("Tags", &tags.join(","));
    }
    match request.send_string(body) {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(code, response)) => Err(Refusal::Status {
            code,
            retry_after: response.header("Retry-After").and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs),
        }),
        Err(ureq::Error::Transport(t)) => Err(Refusal::Transport(t.to_string())),
    }
}

/// Why a publish failed: the server refused it, with the `Retry-After` it asked for in seconds when it sent one, or the
/// request did not complete.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    Status { code: u16, retry_after: Option<Duration> },
    Transport(String),
}

impl Refusal {
    fn retry_after(&self) -> Option<Duration> {
        match self {
            Refusal::Status { retry_after, .. } => *retry_after,
            Refusal::Transport(_) => None,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Status { code, .. } => write!(f, "ntfy refused the push: HTTP {code}"),
            Refusal::Transport(t) => write!(f, "ntfy push failed: {t}"),
        }
    }
}

/// A push is not sent again for the same key (an event kind and its pane) within this window. A pane whose status
/// flips between two states raises the same event again and again, and one notification says it.
pub const DEDUPE_WINDOW: Duration = Duration::from_secs(60);
/// The hold after the first refusal in a row; each further one doubles it, up to `MAX_HOLD`. A `Retry-After` the server
/// sends is used as it is.
const FIRST_HOLD: Duration = Duration::from_secs(1);
const MAX_HOLD: Duration = Duration::from_secs(900);

/// Admits pushes to one ntfy topic: each key once per `DEDUPE_WINDOW`, and nothing while a refusal holds the topic.
pub struct Pusher {
    config: Config,
    gate: Mutex<Gate>,
}

#[derive(Default)]
struct Gate {
    /// When each key last went out.
    sent: HashMap<String, Instant>,
    /// Refusals in a row; a push that goes through resets it.
    refusals: u32,
    /// Pushes are held until this instant.
    held_until: Option<Instant>,
}

#[derive(Debug, PartialEq)]
enum Admit {
    Send,
    Duplicate,
    Held,
}

impl Gate {
    fn admit(&mut self, key: &str, now: Instant) -> Admit {
        if self.held_until.is_some_and(|until| now < until) {
            return Admit::Held;
        }
        if self.sent.get(key).is_some_and(|at| now.duration_since(*at) < DEDUPE_WINDOW) {
            return Admit::Duplicate;
        }
        self.sent.retain(|_, at| now.duration_since(*at) < DEDUPE_WINDOW);
        self.sent.insert(key.to_string(), now);
        Admit::Send
    }

    /// A refusal at `now`. Returns the hold it starts, or None when a hold already covers `now`: one failure is then
    /// reported per hold, not per push that failed inside it.
    fn refused(&mut self, now: Instant, retry_after: Option<Duration>) -> Option<Duration> {
        if self.held_until.is_some_and(|until| now < until) {
            return None;
        }
        self.refusals += 1;
        let hold = retry_after.unwrap_or_else(|| FIRST_HOLD.saturating_mul(1 << (self.refusals - 1).min(10)).min(MAX_HOLD));
        self.held_until = Some(now + hold);
        Some(hold)
    }

    fn delivered(&mut self) {
        self.refusals = 0;
        self.held_until = None;
    }
}

impl Pusher {
    pub fn new(config: Config) -> Pusher {
        Pusher { config, gate: Mutex::new(Gate::default()) }
    }

    /// Publish one notification on its own thread, unless its key was sent within `DEDUPE_WINDOW` or a refusal holds
    /// the topic. A refusal logs one line for its hold.
    pub fn push(self: &Arc<Self>, key: &str, title: &str, body: &str, priority: u8, tags: &[&str]) {
        if self.gate.lock().admit(key, Instant::now()) != Admit::Send {
            return;
        }
        let pusher = Arc::clone(self);
        let (title, body) = (title.to_string(), body.to_string());
        let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
        thread::spawn(move || {
            let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
            match publish(&pusher.config, &title, &body, priority, &tags) {
                Ok(()) => pusher.gate.lock().delivered(),
                Err(refusal) => {
                    let hold = pusher.gate.lock().refused(Instant::now(), refusal.retry_after());
                    if let Some(hold) = hold {
                        eprintln!("sesync bridge: ntfy push failed: {refusal}; pushes held for {}s", hold.as_secs().max(1));
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    /// A one-shot HTTP server on 127.0.0.1 that answers `status` and sends back the raw request
    /// (request line, headers and body) it received. Returns its base URL and the request channel.
    fn fake_ntfy(status: &'static str) -> (String, mpsc::Receiver<String>) {
        fake_ntfy_with(status, "")
    }

    /// `fake_ntfy`, with `headers` (each a full `Name: value\r\n` line) sent after the status line.
    fn fake_ntfy_with(status: &'static str, headers: &'static str) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut raw: Vec<u8> = Vec::new();
            let mut buf = [0u8; 1024];
            let head_end = loop {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break raw.len();
                }
                raw.extend_from_slice(&buf[..n]);
            };
            let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
            let length = head
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            while raw.len() < head_end + length {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let _ = stream.write_all(format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
            let _ = tx.send(String::from_utf8_lossy(&raw).to_string());
        });
        (format!("http://{addr}"), rx)
    }

    fn config(base: String) -> Config {
        Config { base, topic: "agents".into(), token: "tok-test-123".into() }
    }

    #[test]
    fn a_publish_posts_to_the_topic_with_the_bearer_token_and_headers() {
        let (base, rx) = fake_ntfy("200 OK");
        publish(&config(base), "Agent finished", "fix the parser", 3, &["white_check_mark"]).unwrap();
        let request = rx.recv().unwrap();
        assert!(request.starts_with("POST /agents HTTP/1.1\r\n"), "request line: {request}");
        assert!(request.contains("Authorization: Bearer tok-test-123\r\n"));
        assert!(request.contains("Title: Agent finished\r\n"));
        assert!(request.contains("Priority: 3\r\n"));
        assert!(request.contains("Tags: white_check_mark\r\n"));
        assert!(request.contains("Cache: no\r\n"), "a push is not kept for a later subscriber: {request}");
        assert!(request.ends_with("\r\n\r\nfix the parser"), "body: {request}");
    }

    #[test]
    fn a_refused_publish_names_the_status_and_not_the_token() {
        let (base, rx) = fake_ntfy("403 Forbidden");
        let err = publish(&config(base), "t", "b", 4, &[]).unwrap_err().to_string();
        assert_eq!(err, "ntfy refused the push: HTTP 403");
        assert!(!err.contains("tok-test-123"));
        let request = rx.recv().unwrap();
        assert!(!request.contains("Tags:"), "an empty tag list sends no Tags header");
    }

    #[test]
    fn a_non_ascii_title_is_rfc2047_encoded() {
        assert_eq!(header_text("plain title"), "plain title");
        assert_eq!(header_text("a\nb"), "=?UTF-8?B?YQpi?=");
        assert_eq!(header_text("é"), "=?UTF-8?B?w6k=?=");
    }

    #[test]
    fn a_refusal_carries_the_retry_after_the_server_sent() {
        let (base, _rx) = fake_ntfy_with("429 Too Many Requests", "Retry-After: 30\r\n");
        let err = publish(&config(base), "t", "b", 4, &[]).unwrap_err();
        assert_eq!(err, Refusal::Status { code: 429, retry_after: Some(Duration::from_secs(30)) });
    }

    #[test]
    fn a_key_is_sent_once_per_dedupe_window() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        assert_eq!(gate.admit("finished:term_a", t0), Admit::Send);
        assert_eq!(gate.admit("finished:term_a", t0 + Duration::from_secs(5)), Admit::Duplicate);
        assert_eq!(gate.admit("needs-input:term_a", t0 + Duration::from_secs(5)), Admit::Send, "another kind is another event");
        assert_eq!(gate.admit("finished:term_a", t0 + DEDUPE_WINDOW), Admit::Send);
    }

    #[test]
    fn a_refusal_holds_every_push_and_is_reported_once_per_hold() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        assert_eq!(gate.refused(t0, None), Some(FIRST_HOLD));
        assert_eq!(gate.admit("k", t0 + Duration::from_millis(500)), Admit::Held);
        assert_eq!(gate.refused(t0 + Duration::from_millis(500), None), None, "a failure inside the hold is not reported again");
        assert_eq!(gate.refused(t0 + FIRST_HOLD, None), Some(FIRST_HOLD * 2), "each refusal in a row doubles the hold");
        assert_eq!(gate.admit("k", t0 + FIRST_HOLD + FIRST_HOLD * 2), Admit::Send, "the hold ends");
    }

    #[test]
    fn a_retry_after_sets_the_hold_and_a_delivery_clears_the_refusals() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        assert_eq!(gate.refused(t0, Some(Duration::from_secs(30))), Some(Duration::from_secs(30)));
        assert_eq!(gate.admit("k", t0 + Duration::from_secs(29)), Admit::Held);
        gate.delivered();
        assert_eq!(gate.refused(t0 + Duration::from_secs(40), None), Some(FIRST_HOLD), "a delivery starts the backoff over");
    }

    #[test]
    fn the_endpoint_is_the_base_then_the_topic() {
        let c = Config { base: "http://ntfy.local:8080".into(), topic: "agents".into(), token: "x".into() };
        assert_eq!(endpoint(&c), "http://ntfy.local:8080/agents");
    }

    #[test]
    fn load_rejects_a_bad_url_or_topic_before_running_anything() {
        assert!(load("ftp://host", "agents", "echo x").is_err());
        assert!(load("http://", "agents", "echo x").is_err());
        assert!(load("http://host", "", "echo x").is_err());
        assert!(load("http://host", "a/b", "echo x").is_err());
        assert!(load("http://host", "a b", "echo x").is_err());
    }

    #[test]
    fn load_trims_the_token_and_strips_the_trailing_slash() {
        let c = load("http://host:30181/", "agents", "printf '  tok-abc \\n'").unwrap();
        assert_eq!(c.base, "http://host:30181");
        assert_eq!(c.token, "tok-abc");
    }

    #[test]
    fn a_failing_token_command_reports_its_status_without_the_token() {
        let err = load("http://host", "agents", "printf 'SECRET-XYZ'; exit 3").err().expect("the command fails");
        assert!(err.contains("token command failed"), "error: {err}");
        assert!(!err.contains("SECRET-XYZ"));
    }

    #[test]
    fn an_empty_token_is_an_error() {
        let err = load("http://host", "agents", "printf '  \\n'").err().expect("an empty token is refused");
        assert_eq!(err, "the ntfy token command printed nothing");
        assert!(load("http://host", "agents", "   ").is_err());
    }
}
