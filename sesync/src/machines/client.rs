//! A client of another machine's phone bridge: the hybrid hello (`bridge::hybrid`, X25519 + ML-KEM-768, AES-256-GCM
//! frames), the sealed auth with the paired device token, then sealed RPCs that each carry the token. The RPCs are
//! the phone's (docs/BRIDGE.md), so a machine sees what the phone sees. A bridge that answers with the phone's
//! legacy channel is refused: there is no fallback to classical-only keys.

use super::store::{self, Machine};
use crate::bridge::e2ee::{self, Channel, Side};
use crate::bridge::hybrid;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
/// The sending half of the socket, shared with the keep-alive task.
type Sink = Arc<tokio::sync::Mutex<SplitSink<Ws, Message>>>;

/// How long the connection and each handshake step may take.
const STEP: Duration = Duration::from_secs(10);
/// How long a plain request waits for its reply.
const REPLY: Duration = Duration::from_secs(20);
/// How often an open connection is pinged. A bridge published behind a CDN or reverse proxy (Cloudflare, for one) is cut
/// after 100 s without traffic, and `machine prompt --wait` or an idle attach can stay silent longer than that.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// The sending half: requests, sealed, each with the device token.
pub struct Writer {
    tx: Sink,
    channel: Arc<Channel>,
    token: String,
    next: u64,
}

/// The receiving half: every message the bridge sends, opened.
pub struct Reader {
    rx: SplitStream<Ws>,
    channel: Arc<Channel>,
    /// The reason of the close frame the bridge sent, if it sent one.
    closed: Option<String>,
    /// When anything last came from the bridge, a pong included.
    heard: std::time::Instant,
}

/// Pings the connection every [`KEEPALIVE`] while its [`Writer`] lives. The task holds only a weak reference, so
/// dropping the writer still closes the socket; a failed send (the connection is gone) ends it too.
fn keep_alive(tx: &Sink) {
    let weak = Arc::downgrade(tx);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(KEEPALIVE);
        tick.tick().await; // the first tick is immediate
        loop {
            tick.tick().await;
            let Some(tx) = weak.upgrade() else { return };
            if tx.lock().await.send(Message::Ping(Default::default())).await.is_err() {
                return;
            }
        }
    });
}

/// The close reason of a bridge that stops and is back in a moment (the bridge's `server::RESTARTING_REASON`).
const RESTARTING: &str = "restarting";
/// The words of a refused pairing, by which a caller tells it from a link that failed.
pub const REFUSED_PAIRING: &str = "refused this machine's pairing";

/// Connect to `machine` and authenticate.
pub async fn connect(machine: &Machine) -> Result<(Writer, Reader), String> {
    let token = store::current_token(machine);
    match log_in(machine, &token).await {
        // Another program of this machine began to use a new token between the reading and the login.
        Err(_) if store::current_token(machine) != token => log_in(machine, &store::current_token(machine)).await,
        done => done,
    }
}

/// Each key goes out at once. Otherwise TCP holds it back while the packet before it is unconfirmed, 40 ms or a round trip.
const NO_DELAY: bool = true;

async fn log_in(machine: &Machine, token: &str) -> Result<(Writer, Reader), String> {
    let server = e2ee::parse_client_key(&machine.public_key_b64)
        .ok_or_else(|| format!("{}: the saved public key is damaged; add the machine again", machine.name))?;
    let address = machine.address();
    let (ws, _) = tokio::time::timeout(STEP, tokio_tungstenite::connect_async_with_config(address, None, NO_DELAY))
        .await
        .map_err(|_| format!("{} did not answer at {address}", machine.name))?
        .map_err(|e| format!("cannot reach {} at {address}: {e}", machine.name))?;
    let (tx, mut rx) = ws.split();
    let tx: Sink = Arc::new(tokio::sync::Mutex::new(tx));

    let (hello, pending) = hybrid::begin(token)?;
    tx.lock().await.send(Message::Text(hello.to_string().into())).await.map_err(|e| e.to_string())?;
    let ready = next_text(&mut rx, Some(STEP))
        .await?
        .ok_or_else(|| format!("{} closed the connection during the hello", machine.name))?;
    let ready: Value = serde_json::from_str(&ready).map_err(|_| format!("{} answered the hello with {ready}", machine.name))?;
    if ready["type"] == "e2ee_error" {
        let reason = ready["message"].as_str().unwrap_or("no reason given");
        return Err(format!("{} refused the connection: {reason:?}", machine.name));
    }
    let keys = hybrid::finish(pending, &server, &ready).map_err(|e| format!("{}: {e}", machine.name))?;

    let channel = Arc::new(Channel::hybrid(&keys, Side::Client));
    let mut writer = Writer { tx, channel: Arc::clone(&channel), token: token.to_string(), next: 0 };
    let mut reader = Reader { rx, channel, closed: None, heard: std::time::Instant::now() };
    let renews = store::can_renew(machine);
    writer.sealed(&json!({ "type": "e2ee_auth", "deviceToken": writer.token, "renewsToken": renews })).await?;
    match tokio::time::timeout(STEP, reader.next()).await {
        Ok(Ok(Some(reply))) if reply["type"] == "e2ee_authenticated" => {
            match reply["newDeviceToken"].as_str().filter(|_| renews) {
                // One that cannot be stored is not used: the old token stays good, and a login some minutes later is given another.
                Some(new) => {
                    if let Ok(token) = store::renew_token(machine, token, new) {
                        writer.token = token;
                    }
                }
                // None is given when another program began to use its own during this login. That one is stored.
                None => writer.token = store::current_token(machine),
            }
            keep_alive(&writer.tx);
            Ok((writer, reader))
        }
        // The bridge cannot say now whether it knows this machine: a pairing is not lost by that.
        Ok(Ok(Some(reply))) if reply["error"]["code"] == "unavailable" => {
            Err(format!("{} cannot let anybody in now: {}", machine.name, reply["error"]["message"].as_str().unwrap_or("it gave no reason")))
        }
        Ok(Ok(Some(_))) => Err(format!("{} {REFUSED_PAIRING} (revoked there?); pair it again there with `sesync bridge pair`, or grant it from the phone", machine.name)),
        // Closed without an answer: a bridge that stops or starts, not a refusal.
        Ok(Ok(None)) => Err(format!("{} closed the connection during the sign-in", machine.name)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(format!("{} did not confirm the pairing in time", machine.name)),
    }
}

impl Writer {
    async fn sealed(&mut self, value: &Value) -> Result<(), String> {
        let frame = self.channel.seal(&value.to_string())?;
        self.tx.lock().await.send(Message::Text(frame.into())).await.map_err(|e| format!("the connection broke: {e}"))
    }

    /// Ping the bridge: its pong shows the link lives (see [`Reader::quiet_for`]).
    pub async fn ping(&mut self) -> Result<(), String> {
        self.tx.lock().await.send(Message::Ping(Default::default())).await.map_err(|e| format!("the connection broke: {e}"))
    }

    /// Send a request; returns its id, which its reply (or its stream's frames) carries.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<String, String> {
        self.next += 1;
        let id = format!("m{}", self.next);
        self.sealed(&json!({ "id": id, "deviceToken": self.token, "method": method, "params": params })).await?;
        Ok(id)
    }
}

impl Reader {
    /// The next message, opened and parsed. None when the bridge closed the connection. A frame that is not the next one
    /// of this connection ends it: somebody on the path changed, repeated or removed something.
    pub async fn next(&mut self) -> Result<Option<Value>, String> {
        let frame = loop {
            let message = match self.rx.next().await {
                None => return Ok(None),
                Some(Err(e)) => return Err(format!("the connection broke: {e}")),
                Some(Ok(message)) => message,
            };
            self.heard = std::time::Instant::now();
            match message {
                Message::Close(frame) => {
                    self.closed = frame.map(|f| f.reason.as_str().to_owned());
                    return Ok(None);
                }
                Message::Text(text) => break text.as_str().to_owned(),
                Message::Binary(bytes) => {
                    if let Ok(text) = String::from_utf8(bytes.to_vec()) {
                        break text;
                    }
                }
                _ => {}
            }
        };
        let plain = self.channel.open(&frame).ok_or("a message was changed, repeated or lost on the way; connect again")?;
        serde_json::from_str(&plain).map(Some).map_err(|e| format!("a reply is not JSON: {e}"))
    }

    /// True after the bridge closed the connection saying it restarts.
    pub fn restarting(&self) -> bool {
        self.closed.as_deref() == Some(RESTARTING)
    }

    /// How long nothing has come from the bridge.
    pub fn quiet_for(&self) -> Duration {
        self.heard.elapsed()
    }
}

/// Send one request and wait for its reply; the result on success, `code: message` on a refusal. Messages of
/// other requests that arrive meanwhile are dropped, so use this only while no stream is open.
pub async fn call(writer: &mut Writer, reader: &mut Reader, method: &str, params: Value) -> Result<Value, String> {
    let id = writer.request(method, params).await?;
    let wait = async {
        loop {
            let Some(reply) = reader.next().await? else { return Err("the machine closed the connection".to_string()) };
            if reply["id"] == id.as_str() {
                return outcome(&reply);
            }
        }
    };
    tokio::time::timeout(REPLY, wait).await.map_err(|_| format!("{method}: no reply in time"))?
}

/// A reply's result, or its error as `code: message`.
pub fn outcome(reply: &Value) -> Result<Value, String> {
    if reply["ok"] == true {
        return Ok(reply["result"].clone());
    }
    let code = reply["error"]["code"].as_str().unwrap_or("error");
    let message = reply["error"]["message"].as_str().unwrap_or("");
    Err(if message.is_empty() { code.to_string() } else { format!("{code}: {message}") })
}

async fn next_text(rx: &mut SplitStream<Ws>, limit: Option<Duration>) -> Result<Option<String>, String> {
    loop {
        let next = match limit {
            Some(d) => tokio::time::timeout(d, rx.next()).await.map_err(|_| "no answer in time".to_string())?,
            None => rx.next().await,
        };
        match next {
            None | Some(Ok(Message::Close(_))) => return Ok(None),
            Some(Err(e)) => return Err(format!("the connection broke: {e}")),
            Some(Ok(Message::Text(text))) => return Ok(Some(text.as_str().to_owned())),
            Some(Ok(Message::Binary(bytes))) => {
                if let Ok(text) = String::from_utf8(bytes.to_vec()) {
                    return Ok(Some(text));
                }
            }
            Some(Ok(_)) => {}
        }
    }
}
