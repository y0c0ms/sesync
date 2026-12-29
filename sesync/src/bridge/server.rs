//! The WebSocket server. A connection is a fixed sequence:
//!   1. the upgrade, refused (403) for a web page or for a name that is not this machine's (`upgrade_check`);
//!   2. plaintext `e2ee_hello` → plaintext `e2ee_ready`: v3 is the hybrid handshake (`hybrid`), no version is the legacy
//!      one of an app from before it (`e2ee`), and v2 is closed with 4001, which such an app expects;
//!   3. encrypted `e2ee_auth` with a paired device token → encrypted `e2ee_authenticated`;
//!   4. encrypted RPC requests, each carrying the device token, answered in order. A request may open a
//!      stream (terminal, tabs, status); the stream's frames are sent on the same connection, through the
//!      one writer task, so frames from streams and replies never interleave mid-frame.
//!
//! A peer outside the allowlist is dropped before step 1. Until step 3 is through, a connection holds one of a bounded
//! number of places and may send little (`login_budget`), and failures are slowed down and then refused (`door`). A token is
//! checked on every frame, and every few seconds while a connection is open: a device that was revoked, or that has moved to
//! the hybrid channel meanwhile, loses its streams too, though it sends nothing. A machine device may use every method but
//! the grant ones (`grants.rs`).

use super::devices::{self, Denied, Device, Kind, Login, Noted, Spoken, Unnoted};
use super::door::{Door, Visit};
use super::e2ee::{self, Channel, Side};
use super::hybrid::{self, Hello};
use super::keys::ServerKeys;
use super::login_budget::{Budget, Metered};
use super::legacy_hellos::LegacyHellos;
use super::net::{self, Cidr};
use super::rpc::{self, Ctx};
use super::stream::{Conn, Sink};
use super::{upgrade_check, BROKEN_STREAM_CLOSE, TRY_LATER_CLOSE, UNAUTHORIZED_CLOSE};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use zeroize::Zeroizing;

/// How long a peer may take for its upgrade, then for its hello, then for its auth, before it is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an open connection is asked whether its device may still be here.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// How long a connection that was closed may take to read what was sent before. One that does not read is cut off.
const LAST_FRAMES: Duration = Duration::from_secs(5);
/// What is read from a socket at once. The default is 128 KiB for each connection, before it has said a word.
const READ_BUFFER_BYTES: usize = 16 * 1024;
/// The largest WebSocket message accepted. Orca's frames are far smaller.
const MAX_MESSAGE_BYTES: usize = 1 << 20;

/// The close code and reason a stopping bridge sends, so a client knows it is back in a moment (RFC 6455 1012,
/// "service restart").
pub const RESTARTING_CLOSE: u16 = 1012;
pub const RESTARTING_REASON: &str = "restarting";
/// How long a stopping bridge waits for its connections to take their close frame.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// What every connection needs. Immutable after startup, except the device store, which is read
/// from disk on each check.
pub struct Shared {
    /// The bridge's state directory; holds `devices.json`.
    pub dir: PathBuf,
    pub keys: ServerKeys,
    /// The phone connections served so far, so a recorded one is not served again.
    pub legacy_hellos: LegacyHellos,
    pub allow: Vec<Cidr>,
    pub ctx: Ctx,
    /// The first inbound connection that proves this machine is dialable (`reach`).
    pub reach: Arc<super::reach::ReachTracker>,
    /// Who waits for a login, and who has failed too often.
    pub door: Arc<Door>,
}

/// Accept connections until the listener fails repeatedly. Never returns on its own; the caller
/// stops it by dropping the task.
pub async fn serve(listener: TcpListener, shared: Arc<Shared>) {
    let (_never, stop) = watch::channel(false);
    serve_until(listener, shared, stop).await
}

/// [`serve`] until `stop` turns true: each connection is then closed with [`RESTARTING_REASON`], and this returns
/// once they have been.
pub async fn serve_until(listener: TcpListener, shared: Arc<Shared>, stop: watch::Receiver<bool>) {
    let mut connections = JoinSet::new();
    let mut stopping = stop.clone();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = stopped(&mut stopping) => break,
            Some(_) = connections.join_next() => continue,
        };
        match accepted {
            Ok((stream, peer)) => {
                if !net::allowed(&shared.allow, peer.ip()) {
                    // Dropping the stream closes it before any protocol bytes are exchanged.
                    eprintln!("bridge: refused {} (outside the allowed networks)", peer.ip());
                    continue;
                }
                // Each frame goes out at once: TCP would hold a screen back until the reply before it is confirmed, which
                // takes a round trip, or 40 ms where the other end waits before it confirms. Without it all still works.
                let _ = stream.set_nodelay(true);
                // Reached here, the peer passed the allowlist: a non-loopback one proves a viewer
                // somewhere can dial this machine. Recorded before any protocol byte, once.
                shared.reach.note_inbound(peer.ip(), now_secs());
                let shared = Arc::clone(&shared);
                let stop = stop.clone();
                connections.spawn(async move {
                    if let Err(e) = connection(stream, peer, shared, stop).await {
                        eprintln!("bridge: connection from {peer} ended: {e}");
                    }
                });
            }
            Err(e) => {
                eprintln!("bridge: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    let _ = tokio::time::timeout(STOP_WAIT, async { while connections.join_next().await.is_some() {} }).await;
}

/// Ends when `stop` turns true; never, once nobody can turn it.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|s| *s).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Seconds since the epoch, for the reach record.
fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

type Tx = SplitSink<WebSocketStream<Metered>, Message>;
type Rx = SplitStream<WebSocketStream<Metered>>;

/// A connection that has logged in.
struct Admitted {
    tx: Tx,
    rx: Rx,
    channel: Arc<Channel>,
    guest: Guest,
}

/// Who a connection belongs to.
struct Guest {
    device: Device,
    /// The token it used last.
    token: Zeroizing<String>,
}

/// Work with files and their locks, off the reactor: a disk or a lock that hangs then holds up this connection only.
async fn on_disk<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())
}

async fn connection(stream: TcpStream, peer: SocketAddr, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) -> Result<(), String> {
    let visit = shared.door.enter(peer.ip());
    let reached_at = stream.local_addr().map_err(|e| e.to_string())?.ip();
    let (stream, budget) = Metered::new(stream);
    let admitted = tokio::select! {
        // What a stranger does wrong before the login is worth a line only where the door counts it.
        admitted = admit(stream, peer, reached_at, &shared, &visit, &budget) => admitted.unwrap_or(None),
        // Too many wait for a login and this one has waited longest.
        () = visit.asked_to_leave() => None,
        () = stopped(&mut stop) => None,
    };
    let Some(Admitted { tx, mut rx, channel, guest }) = admitted else {
        if budget.is_spent() {
            visit.failed("sent more than a login needs", Instant::now());
        }
        return Ok(());
    };
    visit.welcome();

    // From here on every frame leaves through the writer, so replies and stream frames are ordered.
    let (out_tx, out_rx) = unbounded_channel::<Message>();
    let mut writer = tokio::spawn(write_frames(tx, out_rx));
    let sink = Sink::new(out_tx, Arc::clone(&channel));
    let conn = Arc::new(Conn::new(sink.clone()));
    let result = tokio::select! {
        result = serve_requests(&mut rx, &channel, &sink, &conn, &shared, peer, guest) => result,
        () = stopped(&mut stop) => {
            sink.close(RESTARTING_CLOSE, RESTARTING_REASON);
            Ok(())
        }
    };
    // The phone's dictation ends with its connection: its audio is dropped, never transcribed later.
    shared.ctx.dictation.cancel_connection(conn.id());
    shared.ctx.voice.cancel_connection(conn.id());
    // Dropping the connection stops its streams; each stream's sender goes with it, so the writer ends.
    drop(conn);
    drop(sink);
    if tokio::time::timeout(LAST_FRAMES, &mut writer).await.is_err() {
        writer.abort();
    }
    result
}

/// Within the time a step before the login has.
async fn step<T>(what: impl std::future::Future<Output = T>) -> Result<T, String> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, what).await.map_err(|_| "no login in time".to_string())
}

/// Steps 1 to 3. None when the peer left or was refused; what it was told is already sent.
// The upgrade check's error is tungstenite's own response type, which its callback wants by value.
#[allow(clippy::result_large_err)]
async fn admit(
    stream: Metered,
    peer: SocketAddr,
    reached_at: std::net::IpAddr,
    shared: &Arc<Shared>,
    visit: &Visit,
    budget: &Budget,
) -> Result<Option<Admitted>, String> {
    let failed = |what: &str| tokio::time::sleep(visit.failed(what, Instant::now()));

    // 1. The upgrade.
    let config = WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER_BYTES)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let mut refused = None;
    let upgrade = tokio_tungstenite::accept_hdr_async_with_config(stream, |request: &Request, response: Response| {
        upgrade_check::check(request, &shared.dir, reached_at).map(|()| response).inspect_err(|e| refused = e.body().clone())
    }, Some(config));
    let ws = match step(upgrade).await? {
        Ok(ws) => ws,
        Err(e) => {
            // Anything else that is no upgrade may be a health check of the proxy in front: that is no failure.
            let Some(reason) = refused else { return Err(e.to_string()) };
            visit.failed(&reason, Instant::now());
            return Ok(None);
        }
    };
    let (mut tx, mut rx) = ws.split();

    // 2. Plaintext hello and ready.
    let Some(hello) = step(next_text(&mut rx)).await?? else { return Ok(None) };
    let hello: Value = serde_json::from_str(&hello).unwrap_or(Value::Null);
    let version = hello.get("v");
    if hello.get("type") == Some(&json!("e2ee_hello")) && version == Some(&json!(2)) {
        // An app from before v3 dials v2 first. A 4001 before ready tells it this host is not v2, and it falls back
        // to the legacy framing. The app of today dials v3 first and gets here only with a bridge from before that.
        close(&mut tx, Some(UNAUTHORIZED_CLOSE), "v2 framing is not spoken here").await?;
        return Ok(None);
    }
    let parsed = if hello.get("type") != Some(&json!("e2ee_hello")) {
        Err("Expected e2ee_hello".to_string())
    } else {
        match version {
            Some(version) if *version == json!(hybrid::VERSION) => Hello::parse(&hello).map(Asked::Hybrid),
            // Never the legacy channel: a later version would fall to the weakest one.
            Some(_) => Err("This bridge does not speak that version".to_string()),
            None => hello.get("publicKeyB64").and_then(Value::as_str).and_then(e2ee::parse_client_key).map(Asked::Legacy)
                .ok_or("Invalid public key".to_string()),
        }
    };
    let dir = shared.dir.clone();
    let (parsed, named, some_come_unnamed) = on_disk(move || {
        let named = match &parsed {
            Ok(Asked::Hybrid(hello)) => devices::named_by(&dir, hello).zip(hello.device_tag.clone()),
            _ => None,
        };
        (parsed, named, devices::some_come_unnamed(&dir))
    }).await?;
    let named = named.filter(|(device, tag)| visit.named(&device.id, tag));
    let named = match named {
        // Before it is answered, so that it counts as used also when the bridge stops now.
        Some((device, tag)) => {
            let door = Arc::clone(&shared.door);
            on_disk(move || door.keep(&tag)).await?;
            Some(device.id)
        }
        None => None,
    };
    // A hello that names no device may still come from a paired one: one whose app or sesync is from before the tag. Once
    // every paired device has named itself, no stranger gets the benefit of the doubt.
    let may_be_an_old_device = parsed.is_ok() && some_come_unnamed;
    if named.is_none() && !may_be_an_old_device && visit.refused(Instant::now()) {
        send_text(&mut tx, json!({ "type": "e2ee_error", "message": "Too many failed attempts from this address" }).to_string()).await?;
        close(&mut tx, Some(TRY_LATER_CLOSE), "try again later").await?;
        return Ok(None);
    }
    // The legacy handshake has nothing fresh from the bridge: its shared secret may log in once.
    let once = match &parsed {
        Ok(Asked::Legacy(client)) => Some(client.clone()),
        _ => None,
    };
    let answered = parsed.and_then(|asked| match asked {
        Asked::Hybrid(hello) => hybrid::accept(&shared.keys.secret, &hello)
            .map(|(ready, keys)| (ready, Channel::hybrid(&keys, Side::Bridge))),
        Asked::Legacy(client) => Ok((json!({ "type": "e2ee_ready" }), Channel::new(&client, &shared.keys.secret))),
    });
    let (ready, channel) = match answered {
        Ok(answered) => answered,
        Err(message) => {
            failed("a hello that is none").await;
            send_text(&mut tx, json!({ "type": "e2ee_error", "message": message }).to_string()).await?;
            close(&mut tx, None, "").await?;
            return Ok(None);
        }
    };
    send_text(&mut tx, ready.to_string()).await?;

    // 3. The sealed login.
    let over = channel.spoken();
    let login = step(async {
        loop {
            let Some(frame) = next_text(&mut rx).await? else { return Ok::<_, String>(None) };
            match channel.open(&frame) {
                Some(plain) => return Ok(Some(serde_json::from_str::<Value>(&plain).unwrap_or(Value::Null))),
                // Not from who sent the hello. The legacy channel has always skipped such a frame.
                None if over == Spoken::Legacy => continue,
                None => return Ok(Some(Value::Null)),
            }
        }
    });
    let Some(login) = login.await?? else { return Ok(None) };
    let token = login.get("deviceToken").and_then(Value::as_str).filter(|_| login.get("type") == Some(&json!("e2ee_auth")));
    let token = Zeroizing::new(token.unwrap_or_default().to_string());
    // A client that would not store a new token does not say this, and keeps the one it has.
    let renews = login.get("renewsToken") == Some(&json!(true));
    let (shared, presented) = (Arc::clone(shared), token.clone());
    let admitted = on_disk(move || {
        let dir = &shared.dir;
        devices::authenticate(dir, &presented, over).and_then(|device| {
            if once.is_some_and(|key| !shared.legacy_hellos.first_use(&key, &shared.keys.secret)) {
                eprintln!("bridge: {peer} sent a hello that already logged in: a recorded connection, refused");
                return Err(Denied::Unknown);
            }
            let named = named.is_some_and(|id| id == device.id);
            let noted = match devices::note_login(dir, &device, Login { over, named, renews, at: devices::now_secs() }) {
                Ok(noted) => Some(noted),
                Err(Unnoted::TooManyTokens) => None,
                Err(Unnoted::Failed(e)) => {
                    eprintln!("bridge: cannot remember how device {} logged in: {e}", device.id);
                    Some(Noted::default())
                }
            };
            Ok((device, noted))
        })
    }).await?;
    let (error, code) = match admitted {
        Ok((device, None)) => {
            // Not "unauthorized": this may be the owner, and his pairing is good.
            failed(&format!("not let in: device {} was given many new tokens in the last minutes and used none. Somebody else may have its pairing code: revoke it and pair it again", device.id)).await;
            (json!({ "code": "unavailable", "message": TOO_MANY_TOKENS }), TRY_LATER_CLOSE)
        }
        Ok((device, Some(noted))) => {
            if noted.first {
                eprintln!("bridge: device {} now uses the {over:?} channel", device.id);
            }
            eprintln!("bridge: {peer} authenticated ({:?} device, {over:?} channel)", device.kind);
            let mut welcome = json!({ "type": "e2ee_authenticated" });
            if over == Spoken::Legacy {
                // Sealed, so nobody on the path can take it out: an app that got here because its v3 hello was tampered
                // with learns it now (docs/BRIDGE.md, "Changing over").
                welcome["speaks"] = json!([hybrid::VERSION]);
            }
            if let Some(token) = noted.new_token {
                welcome["newDeviceToken"] = json!(token);
            }
            budget.lift();
            send_text(&mut tx, channel.seal(&welcome.to_string())?).await?;
            return Ok(Some(Admitted { tx, rx, channel: Arc::new(channel), guest: Guest { device, token } }));
        }
        Err(Denied::Unknown) => {
            // The reason is not logged with the token; the peer learns only "unauthorized".
            failed("refused at auth").await;
            (json!({ "code": "unauthorized" }), UNAUTHORIZED_CLOSE)
        }
        Err(Denied::Downgrade) => {
            eprintln!("bridge: {peer}: a paired device that has used the hybrid channel came over the legacy one: refused");
            (json!({ "code": "hybrid_required", "message": "this device has used the post-quantum channel; the older one is closed to it" }), UNAUTHORIZED_CLOSE)
        }
        Err(Denied::Unreadable) => {
            // Not "unauthorized": the device would take its pairing for revoked.
            failed("not let in: the list of devices, or what is known of their encryption, cannot be read").await;
            (json!({ "code": "unavailable", "message": UNREADABLE }), TRY_LATER_CLOSE)
        }
    };
    send_text(&mut tx, channel.seal(&json!({ "type": "e2ee_error", "error": error }).to_string())?).await?;
    close(&mut tx, Some(code), if code == TRY_LATER_CLOSE { "try again later" } else { "unauthorized" }).await?;
    Ok(None)
}

const UNREADABLE: &str = "the bridge cannot read its list of devices; its log says more";
const TOO_MANY_TOKENS: &str = "too many logins with this pairing used none of the new tokens they were given; try again in a few minutes. If you did not make them, somebody else has the pairing code: revoke this device and pair it again";

/// The handshake a hello asks for.
enum Asked {
    Hybrid(Hello),
    Legacy(crypto_box::PublicKey),
}

/// Step 4: answer requests until the peer leaves.
async fn serve_requests(
    rx: &mut Rx,
    channel: &Arc<Channel>,
    sink: &Sink,
    conn: &Arc<Conn>,
    shared: &Arc<Shared>,
    peer: SocketAddr,
    mut guest: Guest,
) -> Result<(), String> {
    let over = channel.spoken();
    let mut check = tokio::time::interval_at(tokio::time::Instant::now() + CHECK_EVERY, CHECK_EVERY);
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Both wait for nothing that would be lost when the other one comes first.
        let frame = tokio::select! {
            frame = next_text(rx) => frame?,
            _ = check.tick() => {
                if may_stay(shared, &guest, &guest.token, over).await? {
                    continue;
                }
                return end_visit(sink, peer, &guest);
            }
        };
        let Some(frame) = frame else { return Ok(()) };
        let Some(plain) = channel.open(&frame) else {
            // An undecryptable legacy frame is dropped, not answered: it proves nothing about the peer.
            if over == Spoken::Legacy {
                continue;
            }
            eprintln!("bridge: {peer}: a frame was changed, repeated or lost on the way; closed");
            sink.close(BROKEN_STREAM_CLOSE, "a frame is not the next one");
            return Ok(());
        };
        let msg: Value = match serde_json::from_str(&plain) {
            Ok(value) => value,
            Err(_) => {
                if !sink.json(&rpc::error(&Value::Null, "bad_request", "Invalid JSON")) {
                    return Ok(());
                }
                continue;
            }
        };

        // The token is checked on every frame: a revoked device is refused on its next frame. The check, the catalog and
        // herdr reads touch the disk and the socket; keep them off the reactor.
        let presented = Zeroizing::new(msg.get("deviceToken").and_then(Value::as_str).unwrap_or_default().to_string());
        let (ctx, conn, dir, authed, own) = (shared.ctx.clone(), Arc::clone(conn), shared.dir.clone(), guest.device.kind, guest.device.id.clone());
        let used = presented.clone();
        let work = on_disk(move || {
            let id = || msg.get("id").cloned().unwrap_or(Value::Null);
            let sender = devices::authenticate(&dir, &used, over).map_err(|denied| (denied, id()))?;
            // A machine on the connection or on the frame makes the request a machine's: a machine cannot use another
            // device's token to mint access (grants.rs).
            let caller = if authed == Kind::Machine || sender.kind == Kind::Machine { Kind::Machine } else { Kind::Phone };
            Ok((sender.id == own, rpc::dispatch(&msg, &ctx, &conn, caller)))
        });
        tokio::pin!(work);
        // A request can take a minute, and its device be revoked meanwhile. Its work goes on to its end; nobody hears of it.
        let answered = loop {
            tokio::select! {
                answered = &mut work => break answered?,
                _ = check.tick() => {
                    // Either token: the request may be the first use of a new one, which ends the one used before.
                    if !may_stay(shared, &guest, &presented, over).await? {
                        return end_visit(sink, peer, &guest);
                    }
                }
            }
        };
        let reply = match answered {
            Ok((is_own, reply)) => {
                if is_own {
                    guest.token = presented;
                }
                reply
            }
            Err((Denied::Unreadable, id)) => {
                eprintln!("bridge: {peer}: cannot read the list of devices; closed");
                sink.json(&rpc::error(&id, "unavailable", UNREADABLE));
                sink.close(TRY_LATER_CLOSE, "try again later");
                return Ok(());
            }
            Err((denied, id)) => {
                sink.json(&rpc::error(&id, "unauthorized", "this device is not paired"));
                match denied {
                    Denied::Downgrade => eprintln!("bridge: {peer} uses a device that has moved to the hybrid channel; closed"),
                    _ => eprintln!("bridge: {peer} is no longer paired; closed"),
                }
                sink.close(UNAUTHORIZED_CLOSE, "unauthorized");
                return Ok(());
            }
        };
        if let Some(reply) = reply {
            if !sink.json(&reply) {
                return Ok(());
            }
        }
    }
}

/// Whether the connection's device may still be here, with the token it used last or the one it is just using.
async fn may_stay(shared: &Shared, guest: &Guest, using: &Zeroizing<String>, over: Spoken) -> Result<bool, String> {
    let (dir, id, tokens) = (shared.dir.clone(), guest.device.id.clone(), [guest.token.clone(), using.clone()]);
    on_disk(move || devices::may_stay(&dir, &id, &[&tokens[0], &tokens[1]], over)).await
}

fn end_visit(sink: &Sink, peer: SocketAddr, guest: &Guest) -> Result<(), String> {
    eprintln!("bridge: {peer}: device {} was revoked, or its token or channel was replaced; closed", guest.device.id);
    sink.close(UNAUTHORIZED_CLOSE, "unauthorized");
    Ok(())
}

/// The only writer to the socket once the handshake is done. Ends when every sender is gone or after
/// a close frame.
async fn write_frames(mut tx: Tx, mut out: UnboundedReceiver<Message>) {
    while let Some(msg) = out.recv().await {
        let closing = matches!(msg, Message::Close(_));
        if tx.send(msg).await.is_err() || closing {
            break;
        }
    }
    let _ = SinkExt::close(&mut tx).await;
}

/// The next text (or UTF-8 binary) message. None when the peer closed the socket. A protocol error is an `Err`, which
/// ends the connection.
async fn next_text(rx: &mut Rx) -> Result<Option<String>, String> {
    loop {
        match rx.next().await {
            None | Some(Ok(Message::Close(_))) => return Ok(None),
            Some(Err(e)) => return Err(e.to_string()),
            Some(Ok(Message::Text(text))) => return Ok(Some(text.as_str().to_owned())),
            // Orca's mock reads binary frames as UTF-8 text; do the same.
            Some(Ok(Message::Binary(bytes))) => match String::from_utf8(bytes.to_vec()) {
                Ok(text) => return Ok(Some(text)),
                Err(_) => continue,
            },
            // Pings, pongs and raw frames carry no protocol content.
            Some(Ok(_)) => continue,
        }
    }
}

async fn send_text(tx: &mut Tx, text: String) -> Result<(), String> {
    tx.send(Message::Text(text.into())).await.map_err(|e| e.to_string())
}

/// Close the socket before the login, with `code` when given. An empty reason is sent as none.
async fn close(tx: &mut Tx, code: Option<u16>, reason: &str) -> Result<(), String> {
    let frame = code.map(|code| CloseFrame { code: CloseCode::from(code), reason: reason.into() });
    tx.send(Message::Close(frame)).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    /// RUSTSEC-2026-0650: these keys got `serde_json` before 1.0.157 past its depth limit, and 38 KB of them ended the whole
    /// bridge. The budget before the login stops a message of that size too, so this asks the parser itself.
    fn message_that_overflowed_the_stack(layers: usize) -> String {
        (0..layers).fold("1".to_string(), |inner, _| {
            let nested = format!("{}{inner}{}", "[".repeat(120), "]".repeat(120));
            let escaped = nested.replace('\\', "\\u005c").replace('"', "\\u0022");
            format!(r#"{{"$serde_json::private::RawValue":"{escaped}"}}"#)
        })
    }

    #[test]
    fn no_message_overflows_the_stack_of_a_thread() {
        // A thread of the bridge has 2 MiB. An overflow ends the test run, not only this test.
        let parse = || {
            for layers in [2, 50, 250] {
                let _ = serde_json::from_str::<Value>(&message_that_overflowed_the_stack(layers));
            }
            assert!(serde_json::from_str::<Value>(&"[".repeat(500_000)).is_err());
        };
        std::thread::Builder::new().stack_size(2 << 20).spawn(parse).unwrap().join().unwrap();
    }
}
