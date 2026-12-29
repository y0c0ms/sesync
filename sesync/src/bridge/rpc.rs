//! The RPC subset the phone uses. A sesync conversation is a worktree, its herdr panes are its terminals
//! and tabs, and the host is this machine (see docs/BRIDGE.md, "Mapping").
//!   * `status.get`: what this host is, for the app's compatibility gate;
//!   * `worktree.ps` and `worktree.set`: the home list, one row per conversation, and its pin;
//!   * `repo.list`: the conversations' project directories, for grouping;
//!   * `session.tabs.list` / `session.tabs.subscribe` / `session.tabs.unsubscribe`: the panes running a
//!     conversation;
//!   * `terminal.list`, `terminal.read`, `terminal.send`, `terminal.clearBuffer`, `terminal.subscribe`, `terminal.unsubscribe`;
//!   * `session.pane.close`, `session.resume`, `session.delete`, `session.mirror.get` and `session.mirror.setTargets`: the
//!     swipe menu's session actions (session_actions.rs); a machine device is refused them;
//!   * `session.commandChoices {terminal, command}`: the choices of a bare picker command (`/model`) for the session
//!     the pane runs, from the engine's `spidair choices`; `terminal.send` never passes such a command to the pane
//!     (choices.rs);
//!   * `agentSession.subscribeStatus`: the agent statuses of those panes;
//!   * `files.*` and `git.*`: read-only, confined to the project directory (files.rs, git.rs);
//!   * `notifications.testPush`: a synthetic in-app notification.
//!   * `speech.models.list` and `speech.dictation.*`: phone dictation, transcribed by a local whisper server (dictation.rs).
//!   * `speech.voice.*`: voice mode, speech in both directions while the user still speaks (voice.rs).
//!   * `machines.*` and `devices.revoke`: which machines see each other (grants.rs); a machine device is refused them.
//! Every other method answers `method_not_found`. The app reads that as "not available here" and skips
//! the read, so the rest of its screens degrade rather than fail.

use super::catalog::{self, Catalog, Conversation, Project};
use super::choices as picker;
use super::herdr::{self, Herdr};
use super::notify;
use super::session_actions;
use super::dictation::Dictation;
use super::{confine, copied, files, git, mouse_px, pins};
use super::devices::Kind;
use super::grants;
use super::search;
use super::start;
use super::stream::{self, Conn};
use super::terminals::{self, Place, Running};
use super::money_question;
use super::transcript;
use super::turns::{LockTools, Turns};
use super::uploads;
use super::transfer;
use super::typing_pane::{self, Untyped};
use super::usage;
use super::voice::{self, Voice};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

pub const RUNTIME_ID: &str = "sesync-bridge";
/// Orca's `MOBILE_PROTOCOL_VERSION` (mobile/src/transport/protocol-version.ts). The phone refuses a
/// host whose `minCompatibleMobileVersion` is above that, so this is the version whose subset is
/// served here.
pub const PROTOCOL_VERSION: u64 = 3;
/// The oldest phone protocol this host supports. The app enforces its own floor of 2 on hosts.
pub const MIN_COMPATIBLE_MOBILE_VERSION: u64 = 2;
/// The rows a `terminal.read` returns.
const READ_LINES: u32 = 200;

/// This host's identity, as `status.get` reports it.
#[derive(Debug, Clone)]
pub struct Host {
    pub machine_name: String,
    /// Orca's platform names: `linux`, `darwin`, `win32`.
    pub platform: &'static str,
}

/// Everything a request may use. Cheap to clone: every part is shared.
#[derive(Clone)]
pub struct Ctx {
    pub catalog: Arc<dyn Catalog>,
    pub herdr: Arc<dyn Herdr>,
    pub host: Host,
    pub locks: LockTools,
    pub turns: Turns,
    /// The bridge's state directory (`<sesync config>/bridge`). Owner-only bridge files live under it.
    pub dir: PathBuf,
    /// In-app notifications: the live stream, the recent history and the optional ntfy push.
    pub notify: notify::Hub,
    /// The latest plan usage per account, from `omp usage --json`, and its subscribers.
    pub usage: usage::Store,
    /// Image uploads in progress, by upload id.
    pub uploads: uploads::Store,
    /// File transfers in progress, both ways (`transfer.rs`).
    pub transfers: transfer::Store,
    /// Phone dictation: the one dictation in progress, and the whisper server it transcribes through.
    pub dictation: Dictation,
    /// Phone voice mode: the open sessions and the two speech servers.
    pub voice: Voice,
    /// How this host starts agent sessions (`preflight.detectAgents`, `agentSession.create`).
    pub launch: start::Launch,
    /// The machines this one may reach: `machines.json` in the sesync config directory, the file the `sesync machine`
    /// commands read. The `machines.*` RPCs keep it (`grants.rs`).
    pub machines: PathBuf,
}

/// A failed request: the error code the phone sees, and its message.
pub type Failure = (&'static str, String);

/// Answer one decrypted request frame, as a device of kind `caller`: the server passes the kind of the device the
/// frame was authenticated with (`server.rs`). The reply carries the request's `id`, as the app matches on it.
/// `None` means a stream took the request over: its first frame was already sent on `conn`.
pub fn dispatch(request: &Value, ctx: &Ctx, conn: &Conn, caller: Kind) -> Option<Value> {
    let started = Instant::now();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let target: String = request["params"]["worktree"]
        .as_str()
        .or_else(|| request["params"]["terminal"].as_str())
        .unwrap_or("-")
        .chars()
        .take(80)
        .collect();
    let reply = answer(request, ctx, conn, caller);
    log_call(&method, &target, reply.as_ref(), started);
    reply
}

/// The one info line a phone call leaves in the journal: its method, the worktree or terminal it names, its outcome
/// and its time. A stream that started is `ok`. No message or prompt text is logged, so a failing tap shows here.
fn log_call(method: &str, target: &str, reply: Option<&Value>, started: Instant) {
    // Five a second while the user speaks: only a refused one is worth a line.
    if method == "speech.voice.audio" && reply.is_some_and(|r| r["ok"] == true) {
        return;
    }
    let outcome = match reply.and_then(|r| r["error"]["code"].as_str()) {
        Some(code) => format!("error {code}"),
        None => "ok".to_string(),
    };
    // A viewport update that resized the pane names the size it set.
    let resize = match reply.map(|r| &r["result"]) {
        Some(result) if result["applied"].as_bool() == Some(true) => {
            format!(" resized {}x{}", result["cols"], result["rows"])
        }
        _ => String::new(),
    };
    eprintln!("sesync bridge: rpc {method} {target} {outcome}{resize} {}ms", started.elapsed().as_millis());
}

fn answer(request: &Value, ctx: &Ctx, conn: &Conn, caller: Kind) -> Option<Value> {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let outcome = match method {
        "session.tabs.subscribe" => return stream_or_error(&id, tabs_subscribe(&params, ctx, conn, &id)),
        "terminal.subscribe" => return stream_or_error(&id, terminal_subscribe(&params, ctx, conn, &id)),
        "agentSession.subscribeStatus" => return stream_or_error(&id, status_subscribe(ctx, conn, &id)),
        "nativeChat.subscribe" => return stream_or_error(&id, transcript::subscribe(&params, ctx, conn, &id)),
        "nativeChat.search" => return stream_or_error(&id, search::start(&params, ctx, conn, &id)),
        "notifications.subscribe" => return stream_or_error(&id, notify::subscribe(&params, ctx, conn, &id)),
        "accounts.subscribe" => return stream_or_error(&id, usage::accounts_subscribe(&params, ctx, conn, &id)),
        "speech.voice.open" => return stream_or_error(&id, ctx.voice.open(&params, conn, &id)),
        "status.get" => Ok(status(&ctx.host)),
        "worktree.ps" => worktree_ps(ctx),
        "worktree.show" => worktree_show(&params, ctx),
        "repo.list" => repo_list(ctx),
        "session.tabs.list" => tabs_list(&params, ctx),
        "session.commandChoices" => command_choices(&params, ctx),
        "session.answerQuestion" => answer_question(&params, ctx),
        "session.tabs.activate" => tabs_activate(&params, ctx),
        "session.tabs.unsubscribe" | "terminal.unsubscribe" | "nativeChat.unsubscribe"
        | "notifications.unsubscribe" | "accounts.unsubscribe" => Ok(unsubscribe(&params, conn)),
        "terminal.list" => terminal_list(&params, ctx),
        "terminal.read" => terminal_read(&params, ctx),
        "terminal.send" => {
            // Input from a viewer: it is in use, so its held size (if the desktop or another viewer took the pane)
            // comes back. A click or the wheel names a cell of the screen as the viewer saw it, so it goes in before the
            // pane is sized again; a prompt comes after.
            let handle = handle_param(&params).ok();
            let pointer = params["text"].as_str().is_some_and(|t| t.contains("\x1b[<"));
            let take_back = || handle.iter().for_each(|h| conn.reassert_held(h));
            // Keys do not wait for it either, nor does the key after them.
            let typing = is_typing(&params);
            if !pointer && !typing {
                take_back();
            }
            let sent = terminal_send(&params, ctx);
            if let (Ok(_), Some(handle)) = (&sent, &handle) {
                ctx.herdr.typed(handle);
            }
            if typing {
                handle.iter().for_each(|h| conn.reassert_soon(h));
            } else if pointer {
                take_back();
            }
            sent
        }
        "nativeChat.readSession" => transcript::read_session(&params, ctx),
        "nativeChat.readHistory" => transcript::read_history(&params, ctx),
        "clipboard.startImageUpload" => uploads::start(&params, ctx),
        "clipboard.appendImageUploadChunk" => uploads::append(&params, ctx),
        "clipboard.commitImageUpload" => uploads::commit(&params, ctx),
        "clipboard.abortImageUpload" => uploads::abort(&params, ctx),
        "clipboard.saveImageAsTempFile" => uploads::save_temp_file(&params, ctx),
        "transfer.inbox" => transfer::inbox(ctx),
        "transfer.startUpload" => transfer::start_upload(&params, ctx),
        "transfer.appendUploadChunk" => transfer::append_upload(&params, ctx),
        "transfer.commitUpload" => transfer::commit_upload(&params, ctx),
        "transfer.abortUpload" => transfer::abort_upload(&params, ctx),
        "transfer.startDownload" => transfer::start_download(&params, ctx),
        "transfer.readDownloadChunk" => transfer::read_download_chunk(&params, ctx),
        "transfer.endDownload" => transfer::end_download(&params, ctx),
        "preflight.detectAgents" => start::detect_agents(&params, ctx),
        "settings.get" => start::settings_get(&params, ctx),
        "session.tabs.createTerminal" => start::create_terminal_tab(&params, ctx),
        "session.resume" | "session.delete" | "session.mirror.get" | "session.mirror.setTargets"
            if caller == Kind::Machine =>
        {
            return Some(error(&id, "forbidden", "a machine cannot resume, delete or re-mirror a session; only a phone can"));
        }
        // Closing and naming are open to a paired computer too (`sesync view`): it may type into every pane already, so it
        // can end a program and rename a session without them. What it cannot do by typing stays the phone's.
        "session.pane.close" => session_actions::pane_close(&params, ctx),
        "session.rename" => session_actions::rename(&params, ctx),
        "session.resume" => session_actions::resume(&params, ctx),
        "session.delete" => session_actions::delete(&params, ctx),
        "session.mirror.get" => session_actions::mirror_get(&params, ctx),
        "session.mirror.setTargets" => session_actions::mirror_set_targets(&params, ctx),
        "notifications.getMissedSince" => notify::get_missed_since(&params, ctx),
        "notifications.registerPush" | "notifications.unregisterPush" => Ok(json!({})),
        // The phone reports each keystroke in a worker's terminal here. Nothing on this bridge tracks a user-driven
        // terminal, so the report is acknowledged and dropped (an answer the phone takes as accepted, with no retry).
        "orchestration.workerTerminalUserInput" => Ok(json!({})),
        // No GitHub remote is read here: `null` is the phone's "no GitHub remote", which hides the PR icon.
        "github.repoSlug" => Ok(Value::Null),
        // Linear is not served by this bridge, so it is not connected here.
        "linear.status" => Ok(json!({ "connected": false })),
        "accounts.list" => usage::accounts_list(&params, ctx),
        "worktree.set" => pins::set(&params, ctx),
        "terminal.clearBuffer" => terminal_clear(&params, ctx),
        "terminal.updateViewport" => update_viewport(&params, ctx, conn),
        "terminal.getAutoRestoreFit" => Ok(json!({ "ms": AUTO_RESTORE_FIT_MS })),
        "notifications.testPush" => notify::test_push(&params, ctx),
        "machines.grant" | "machines.accept" | "machines.list" | "machines.forget" | "devices.revoke" if caller == Kind::Machine => {
            return Some(error(&id, "forbidden", "a machine cannot change which machines see each other; only a phone can"));
        }
        "machines.grant" => grants::grant(&params, ctx),
        "machines.accept" => grants::accept(&params, ctx),
        "machines.list" => grants::list(ctx),
        "machines.forget" => grants::forget(&params, ctx),
        "devices.revoke" => grants::revoke_device(&params, ctx),
        "files.readDir" => files::read_dir(&params, ctx),
        "files.read" => files::read(&params, ctx),
        "files.readPreview" => files::read_preview(&params, ctx),
        "files.resolveTerminalPath" => files::resolve_terminal_path(&params, ctx),
        "files.searchPaths" => files::search_paths(&params, ctx),
        "git.status" => git::status(&params, ctx),
        "git.diff" => git::diff(&params, ctx),
        "git.history" => git::history(&params, ctx),
        "git.commitCompare" => git::commit_compare(&params, ctx),
        "git.branchCompare" => git::branch_compare(&params, ctx),
        "speech.models.list" => Ok(ctx.dictation.models()),
        "speech.dictation.start" => ctx.dictation.start(&params, conn.id()),
        "speech.dictation.chunk" => ctx.dictation.chunk(&params, conn.id()),
        "speech.dictation.finish" => ctx.dictation.finish(&params, conn.id()),
        "speech.dictation.cancel" => ctx.dictation.cancel(&params, conn.id()),
        "speech.voice.info" => Ok(ctx.voice.info()),
        "speech.voice.close" => ctx.voice.close(&params, conn),
        "speech.voice.audio" => ctx.voice.audio(&params, conn),
        "speech.voice.pause" => ctx.voice.pause(&params, conn),
        "speech.voice.resume" => ctx.voice.resume(&params, conn),
        "speech.voice.finish" => ctx.voice.finish(&params, conn),
        "speech.voice.cancel" => ctx.voice.cancel(&params, conn),
        "speech.voice.speak" => ctx.voice.speak(&params, conn),
        "speech.voice.phrases" => ctx.voice.phrases(&params, conn),
        "speech.voice.hush" => ctx.voice.hush(&params, conn),
        "speech.voice.follow" => ctx.voice.follow(&params, ctx, conn),
        other => return Some(error(&id, "method_not_found", &format!("Unknown method: {other}"))),
    };
    Some(match outcome {
        Ok(result) => success(&id, result),
        Err((code, message)) => {
            // A refusal the phone shows only as "Message not sent" is found here. The message is the bridge's own
            // wording (a holder, a herdr error), never the prompt text.
            eprintln!("bridge: {method} refused: {code}: {}", message.chars().take(200).collect::<String>());
            error(&id, code, &message)
        }
    })
}

fn stream_or_error(id: &Value, started: Result<(), Failure>) -> Option<Value> {
    match started {
        Ok(()) => None,
        Err((code, message)) => Some(error(id, code, &message)),
    }
}

pub fn success(id: &Value, result: Value) -> Value {
    json!({ "id": id, "ok": true, "result": result, "_meta": { "runtimeId": RUNTIME_ID } })
}

pub fn error(id: &Value, code: &str, message: &str) -> Value {
    json!({
        "id": id,
        "ok": false,
        "error": { "code": code, "message": message },
        "_meta": { "runtimeId": RUNTIME_ID },
    })
}

/// The capability string `status.get` lists when this bridge serves the `transfer.*` methods (docs/BRIDGE.md, "File
/// transfer"). The app's other features read `capabilities` with `includes(<their own string>)`, so an unfamiliar entry
/// changes nothing else. A client checks for it before offering to send a file, instead of calling and failing.
pub const FILE_TRANSFER_CAPABILITY: &str = "sesync.file-transfer.v1";

/// The capability string `status.get` lists when this bridge serves the swipe menu's session actions
/// (`session.pane.close`, `session.resume`, `session.delete`, `session.mirror.*`, session_actions.rs). The phone shows
/// those actions only when it is listed. The methods are additive, so `PROTOCOL_VERSION` does not change.
pub const SESSION_ACTIONS_CAPABILITY: &str = "sesync.session-actions.v1";

fn status(host: &Host) -> Value {
    json!({
        "runtimeId": RUNTIME_ID,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "protocolVersion": PROTOCOL_VERSION,
        "minCompatibleMobileVersion": MIN_COMPATIBLE_MOBILE_VERSION,
        "capabilities": [FILE_TRANSFER_CAPABILITY, SESSION_ACTIONS_CAPABILITY, voice::CAPABILITY, search::CAPABILITY],
        "floatingWorkspaceEnabled": false,
        "hostPlatform": host.platform,
        "machineName": host.machine_name,
    })
}

/// The worktree id a selector names: the app sends `id:<worktree id>`.
fn worktree_param(params: &Value) -> Result<String, Failure> {
    let selector = params["worktree"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(("bad_request", "missing worktree selector".to_string()))?;
    Ok(terminals::worktree_from_selector(selector).to_string())
}

fn handle_param(params: &Value) -> Result<String, Failure> {
    params["terminal"]
        .as_str()
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .ok_or(("bad_request", "missing terminal handle".to_string()))
}

/// The conversation a worktree id names, and the herdr panes now. Fails when the worktree is not listed (no
/// conversation, no pane-only worktree), or herdr cannot be read: an empty tab list would then claim nothing is open.
pub(super) fn resolve(ctx: &Ctx, worktree: &str) -> Result<(Place, Vec<Running>), Failure> {
    let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
    let not_found = || ("worktree_not_found", format!("no worktree {worktree}"));
    match terminals::running_panes(ctx.herdr.as_ref(), &conversations) {
        Ok(panes) => terminals::worktree_view(&conversations, &panes, worktree).ok_or_else(not_found),
        // Herdr cannot say which panes a worktree has. A conversation is still known to be listed, so its refusal says
        // herdr is down; an unknown worktree is not found whatever herdr says.
        Err(m) if conversations.iter().any(|c| c.worktree_id() == worktree) => Err(("herdr_unavailable", m)),
        Err(_) => Err(not_found()),
    }
}

/// The conversation a request's `worktree` selector names. Fails when it is not listed.
pub fn conversation_of_params(ctx: &Ctx, params: &Value) -> Result<Conversation, Failure> {
    let worktree = worktree_param(params)?;
    ctx.catalog
        .conversations()
        .map_err(|m| ("unavailable", m))?
        .into_iter()
        .find(|c| c.worktree_id() == worktree)
        .ok_or_else(|| ("worktree_not_found", format!("no conversation {worktree}")))
}

/// The project directory a request's `worktree` selector names, canonical. The file and git methods
/// resolve every path under it (confine.rs).
pub fn project_root(ctx: &Ctx, params: &Value) -> Result<PathBuf, Failure> {
    confine::root_of(&conversation_of_params(ctx, params)?.dir)
}

/// The pane a terminal handle names, from herdr's list now.
fn find_terminal(ctx: &Ctx, handle: &str) -> Result<herdr::Pane, Failure> {
    herdr::list_panes(ctx.herdr.as_ref())
        .map_err(|m| ("herdr_unavailable", m))?
        .into_iter()
        .find(|p| p.terminal_id == handle)
        .ok_or_else(|| ("terminal_not_found", format!("no terminal {handle}")))
}

fn worktree_ps(ctx: &Ctx) -> Result<Value, Failure> {
    let rows = worktree_rows(ctx)?;
    Ok(json!({ "worktrees": rows, "totalCount": rows.len(), "truncated": false }))
}

/// `worktree.show {worktree}`: the one `worktree.ps` row the selector names, a conversation's or a pane-only worktree's.
/// The phone reads its display name and repo from it, so it carries the same row.
fn worktree_show(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let selector = params["worktree"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| ("bad_request", "worktree is required".to_string()))?;
    let id = terminals::worktree_from_selector(selector);
    worktree_rows(ctx)?
        .into_iter()
        .find(|row| row["worktreeId"].as_str() == Some(id))
        .map(|worktree| json!({ "worktree": worktree }))
        .ok_or_else(|| ("worktree_not_found", format!("no worktree {id} on this machine")))
}

/// The `worktree.ps` rows: one per conversation, then one per pane-only worktree.
fn worktree_rows(ctx: &Ctx) -> Result<Vec<Value>, Failure> {
    let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
    // Live state is best-effort: without herdr every conversation shows as not open, and the list still loads.
    let panes = terminals::running_panes(ctx.herdr.as_ref(), &conversations).unwrap_or_default();
    let now = terminals::now_ms();
    let pinned = pins::load(&ctx.dir).unwrap_or_else(|m| {
        eprintln!("sesync bridge: {m}");
        Default::default()
    });
    let mut rows: Vec<Value> = conversations
        .iter()
        .map(|c| {
            let mut row = worktree_row(&terminals::place_of_conversation(c), &terminals::panes_of(&panes, c), now);
            row["isPinned"] = json!(pinned.contains(&c.worktree_id()));
            row
        })
        .collect();
    // The panes no conversation claims are worktrees of their own (`pane_worktrees`): the phone opens one and sees its panes.
    for (place, mine) in terminals::pane_worktrees(&panes, &conversations) {
        let mut row = worktree_row(&place, &mine, now);
        row["isPinned"] = json!(pinned.contains(&place.worktree_id));
        rows.push(row);
    }
    Ok(rows)
}

/// One `RuntimeWorktreePsSummary`: a worktree, its repo, its status, and one agent row per pane.
fn worktree_row(place: &terminals::Place, panes: &[&Running], now: f64) -> Value {
    let repo = catalog::repo_id(&place.dir);
    let name = catalog::project_name(&place.dir);
    let updated_ms = (place.updated * 1000.0).round();
    let live = panes.len();
    let preview = match (&place.session_id, live) {
        (None, _) => format!("{live} open in herdr"),
        (Some(_), 0) => format!("{} session", place.harness),
        (Some(_), _) => format!("{} session · {live} open in herdr", place.harness),
    };
    let agents: Vec<Value> = panes.iter().map(|r| terminals::agent_row(r, place, now)).collect();
    json!({
        "worktreeId": place.worktree_id,
        // The journal session id `nativeChat.readSession` reads by, also when no pane runs the conversation.
        "sessionId": place.session_id,
        "conversationId": place.conversation_id,
        "conversationAgent": place.session_id.as_ref().map(|_| place.harness.clone()),
        "repoId": repo,
        "repo": name,
        "path": place.dir,
        "branch": "",
        "workspaceKind": "folder-workspace",
        "isArchived": false,
        "isMainWorktree": false,
        "hasHostSidebarActivity": false,
        "parentWorktreeId": null,
        "childWorktreeIds": [],
        "displayName": place.title,
        "title": place.title,
        "workspaceStatus": "in-progress",
        "sortOrder": updated_ms,
        "lastActivityAt": updated_ms,
        "linkedIssue": null,
        "linkedPR": null,
        "linkedLinearIssue": null,
        "linkedGitLabMR": null,
        "linkedGitLabIssue": null,
        "comment": "",
        "isPinned": false,
        "isActive": live > 0,
        "unread": false,
        "liveTerminalCount": live,
        "hasAttachedPty": live > 0,
        "lastOutputAt": null,
        "preview": preview,
        "status": terminals::worktree_status(panes),
        "agents": agents,
    })
}

fn repo_list(ctx: &Ctx) -> Result<Value, Failure> {
    let projects = ctx.catalog.projects().map_err(|m| ("unavailable", m))?;
    let repos: Vec<Value> = projects.iter().map(repo_row).collect();
    Ok(json!({ "repos": repos }))
}

fn repo_row(p: &Project) -> Value {
    json!({
        "id": catalog::repo_id(&p.dir),
        "displayName": catalog::project_name(&p.dir),
        "path": p.dir,
        "badgeColor": "#64748b",
        "connectionId": null,
    })
}

fn tabs_list(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let worktree = worktree_param(params)?;
    let (place, panes) = resolve(ctx, &worktree)?;
    let mine: Vec<&Running> = panes.iter().collect();
    Ok(terminals::tabs_result(&worktree, &place, &mine, terminals::publication_epoch(), terminals::next_version()))
}

/// `session.tabs.activate {worktree, tabId}`: the phone's tap on a tab. The tab must be one of the worktree's panes
/// (`tab_not_found` otherwise, which the phone reads as proof the tab is gone). The bridge does not move the desktop's
/// focus: herdr's focused pane is the operator's, so the tap is answered without focusing the pane. `tab` is
/// herdr's terminal id, the same id `session.tabs.list` lists.
fn tabs_activate(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let worktree = worktree_param(params)?;
    let tab = params["tabId"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| ("bad_request", "tabId is required".to_string()))?;
    let (_place, panes) = resolve(ctx, &worktree)?;
    if !panes.iter().any(|r| r.pane.terminal_id == tab) {
        return Err(("tab_not_found", format!("no tab {tab} in worktree {worktree}")));
    }
    Ok(json!({ "tabId": tab, "focused": false }))
}

fn tabs_subscribe(params: &Value, ctx: &Ctx, conn: &Conn, id: &Value) -> Result<(), Failure> {
    let worktree = worktree_param(params)?;
    let (place, panes) = resolve(ctx, &worktree)?;
    let mine: Vec<&Running> = panes.iter().collect();
    let snapshot = terminals::tabs_result(&worktree, &place, &mine, terminals::publication_epoch(), terminals::next_version());
    let mut first = snapshot.clone();
    first["type"] = json!("snapshot");
    let stop = conn.register(format!("tabs:{worktree}"), id.clone());
    let _ = conn.sink.json(&stream::streamed(id, first));
    let tabs = stream::Tabs {
        herdr: Arc::clone(&ctx.herdr),
        catalog: Arc::clone(&ctx.catalog),
        sink: conn.sink.clone(),
        request_id: id.clone(),
        worktree,
        stop,
        last: snapshot,
    };
    thread::spawn(move || stream::run_tabs(tabs));
    Ok(())
}

fn terminal_list(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handles: Option<Vec<String>> = params["handles"]
        .as_array()
        .map(|list| list.iter().filter_map(|h| h.as_str().map(str::to_string)).collect());
    // Every herdr pane is listed: one a conversation runs under its worktree, the others under their own (`place_of`).
    let rows: Vec<Value> = match params["worktree"].as_str().filter(|s| !s.is_empty()) {
        Some(selector) => {
            let (place, panes) = resolve(ctx, terminals::worktree_from_selector(selector))?;
            panes.iter().map(|r| terminals::terminal_row(r, &place)).collect()
        }
        None => {
            let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
            let panes = terminals::running_panes(ctx.herdr.as_ref(), &conversations).map_err(|m| ("herdr_unavailable", m))?;
            panes.iter().map(|r| terminals::terminal_row(r, &terminals::place_of(r, &conversations))).collect()
        }
    };
    let rows: Vec<Value> = rows
        .into_iter()
        .filter(|row| {
            handles.as_ref().map_or(true, |list| list.iter().any(|h| row["handle"].as_str() == Some(h.as_str())))
        })
        .collect();
    Ok(json!({ "terminals": rows, "totalCount": rows.len(), "truncated": false }))
}

fn terminal_read(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    let pane = find_terminal(ctx, &handle)?;
    let text = herdr::read_recent_text(ctx.herdr.as_ref(), &pane.pane_id, READ_LINES)
        .map_err(|m| ("herdr_unavailable", m))?;
    let tail: Vec<&str> = text.lines().collect();
    Ok(json!({ "terminal": {
        "handle": handle,
        "status": "running",
        "tail": tail,
        "truncated": false,
        "nextCursor": null,
        "source": "screen",
    }}))
}

/// Whether a `terminal.send` only types its text: keys, a click, the wheel.
fn is_typing(params: &Value) -> bool {
    let set = |flag: &str| params[flag].as_bool() == Some(true);
    !set("enter") && !set("interrupt") && !set("copy") && params["text"].as_str().is_some_and(|t| !t.is_empty())
}

/// What is typed goes straight to the pane, without asking herdr for its list first (`typing_pane.rs`).
fn type_text(handle: &str, text: &str, ctx: &Ctx) -> Result<Value, Failure> {
    let h = ctx.herdr.as_ref();
    let pointer = text.contains("\x1b[<");
    typing_pane::with(h, handle, pointer, |pane| herdr::send_text(h, &pane.pane_id, &mouse_px::for_pane(h, pane, text))).map_err(|why| match why {
        Untyped::Gone => ("terminal_not_found", format!("no terminal {handle}")),
        Untyped::Unlisted(m) => ("herdr_unavailable", m),
        Untyped::Refused(m) => ("send_failed", m),
    })?;
    Ok(json!({ "send": { "handle": handle, "accepted": true, "bytesWritten": text.len() } }))
}

fn terminal_send(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    if is_typing(params) {
        return type_text(&handle, params["text"].as_str().unwrap_or(""), ctx);
    }
    let pane = find_terminal(ctx, &handle)?;
    let h = ctx.herdr.as_ref();
    let text = params["text"].as_str().unwrap_or("");
    let enter = params["enter"].as_bool() == Some(true);
    let interrupt = params["interrupt"].as_bool() == Some(true);
    let send = |r: Result<(), String>| r.map_err(|m| ("send_failed", m));
    let send_copy = |r: Result<Option<String>, String>| r.map_err(|m| ("send_failed", m));
    let mut copied = None;
    let mut written = 0;
    if interrupt {
        send(herdr::send_keys(h, &pane.pane_id, &["ctrl+c"]))?;
    } else if enter && !text.is_empty() {
        // A bare picker command would open the pane's picker, which owns the keys: it is answered with its choices.
        if let Some(command) = picker::bare_command(text) {
            match picker::inventory() {
                Ok(inventory) => {
                    if let Some(found) = picker::find(command, &inventory) {
                        let choices = pane_choices(ctx, &handle, command, found.kind)?;
                        return Ok(picker::refused_send(&handle, choices));
                    }
                }
                // Without the engine only its own panes cannot be served; another agent takes its command as typed.
                Err(m) if pane.agent.as_deref() == Some(picker::ENGINE) => return Err(("choices_unavailable", m)),
                Err(_) => {}
            }
        }
        submit(ctx, &pane, text)?;
        written = text.len();
    } else if !text.is_empty() {
        let type_it = || herdr::send_text(h, &pane.pane_id, &mouse_px::for_pane(h, &pane, text));
        // The end of a drag in a program that copies its selection: the client wants the text on its own machine.
        if params["copy"].as_bool() == Some(true) && !stream::pane_modes(h, &pane.pane_id, pane.agent.as_deref()).is_empty() {
            copied = send_copy(copied::during(type_it))?;
        } else {
            send(type_it())?;
        }
        written = text.len();
    } else if enter {
        send(herdr::send_keys(h, &pane.pane_id, &["enter"]))?;
    }
    let mut sent = json!({ "handle": handle, "accepted": true, "bytesWritten": written });
    if let Some(text) = copied {
        sent["copied"] = json!(text);
    }
    Ok(json!({ "send": sent }))
}

/// `session.answerQuestion {terminal, questionId, choice}`: answers the cost question the pane shows, by the index of the
/// card's choice. Nothing is typed unless the screen still shows that question.
fn answer_question(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    let id = params["questionId"].as_str().ok_or(("bad_request", "missing questionId".to_string()))?;
    let choice = params["choice"].as_u64().ok_or(("bad_request", "missing choice".to_string()))?;
    let pane = find_terminal(ctx, &handle)?;
    money_question::answer(ctx.herdr.as_ref(), &pane, id, choice as usize)?;
    Ok(json!({ "answered": true }))
}

/// `session.commandChoices {terminal, command}`: the choices of a picker command for the session the pane runs.
fn command_choices(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    let command = params["command"]
        .as_str()
        .filter(|c| !c.is_empty())
        .ok_or(("bad_request", "missing command".to_string()))?;
    let inventory = picker::inventory().map_err(|m| ("choices_unavailable", m))?;
    let Some(found) = picker::find(command, &inventory) else {
        return Ok(picker::not_a_picker(command));
    };
    let mut answer = pane_choices(ctx, &handle, command, found.kind)?;
    answer["picker"] = json!(true);
    Ok(answer)
}

/// The choices of picker `command` (of `kind`) for the conversation the pane `handle` runs. A hidden command has none
/// for any pane: the engine's note says the machine page covers it, and no pane is read. A pane that runs no spidair
/// session has none either: its picker is on the desktop, and the answer says so.
fn pane_choices(ctx: &Ctx, handle: &str, command: &str, kind: picker::Kind) -> Result<Value, Failure> {
    if kind == picker::Kind::Hidden {
        return picker::choices(command, None).map_err(|m| ("choices_unavailable", m));
    }
    let pane = find_terminal(ctx, handle)?;
    let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
    let panes = terminals::running_panes(ctx.herdr.as_ref(), &conversations).map_err(|m| ("herdr_unavailable", m))?;
    let conv = panes
        .iter()
        .find(|r| r.pane.terminal_id == pane.terminal_id)
        .and_then(|r| terminals::conversation_of(r, &conversations));
    let Some(conv) = conv else {
        return Ok(picker::no_choices(
            command,
            kind,
            "this pane runs no conversation: its picker is on the desktop",
        ));
    };
    if conv.harness != "spidair" {
        let reason = format!("this pane runs {}: its picker is on the desktop", conv.harness);
        return Ok(picker::no_choices(command, kind, &reason));
    }
    picker::choices(command, Some(std::path::Path::new(&conv.key))).map_err(|m| ("choices_unavailable", m))
}

/// `terminal.clearBuffer {terminal}`: Ctrl-L into the pane. A shell clears its screen and a full-screen
/// agent redraws. Like `interrupt`, it is not a prompt turn, so it claims no conversation.
fn terminal_clear(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    let pane = find_terminal(ctx, &handle)?;
    herdr::send_keys(ctx.herdr.as_ref(), &pane.pane_id, &["ctrl+l"]).map_err(|m| ("send_failed", m))?;
    Ok(json!({ "terminal": { "handle": handle, "cleared": true } }))
}

/// Submits through herdr's agent API. herdr refuses it for a pane whose agent it does not know as a built-in one (spidair
/// names itself, for one): the prompt is then typed into the pane, as a pane with no agent gets it. The fallback is
/// logged once per pane.
fn prompt_named_agent(h: &dyn Herdr, pane: &herdr::Pane, text: &str) -> Result<(), String> {
    match herdr::agent_prompt(h, &pane.pane_id, text) {
        Err(message) if herdr::is_not_active_named_agent(&message) => {
            if record_typed_fallback(&pane.pane_id) {
                eprintln!("bridge: herdr does not take pane {} as an agent; prompts are typed into it", pane.pane_id);
            }
            // Looked at once more before typing: herdr refuses a waiting agent only for the agents it knows.
            if herdr::pane_info(h, &pane.pane_id)?.agent_status == "blocked" {
                return Err("that pane is waiting on a prompt; answer it in the pane first".into());
            }
            type_prompt(h, &pane.pane_id, text)
        }
        sent => sent,
    }
}

/// The text, then Enter, typed into the pane.
fn type_prompt(h: &dyn Herdr, pane_id: &str, text: &str) -> Result<(), String> {
    herdr::send_text(h, pane_id, text).and_then(|()| herdr::send_keys(h, pane_id, &["enter"]))
}

/// The panes whose typed fallback was already logged (once per bridge process).
static TYPED_FALLBACK_PANES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Records that `pane_id` takes prompts typed in; true the first time only.
fn record_typed_fallback(pane_id: &str) -> bool {
    TYPED_FALLBACK_PANES.lock().insert(pane_id.to_string())
}

/// A prompt submission from the phone. See `submit_prompt`.
fn submit(ctx: &Ctx, pane: &herdr::Pane, text: &str) -> Result<(), Failure> {
    submit_prompt(ctx.catalog.as_ref(), &ctx.herdr, &ctx.turns, &ctx.locks, pane, text)
}

/// A prompt submission, shared by the phone (`terminal.send` with `enter`) and the mailbox applier, so one
/// turn rule covers both. When the pane runs a conversation, the conversation is claimed in sesync-lock
/// first and released when the agent's turn ends. A pane with a detected agent gets the prompt through
/// herdr's agent API, which orders the text before Enter; any other pane gets the text, then Enter.
/// A conversation's pane that no longer runs its agent (the agent quit, and the shell is left) takes no
/// prompt, and a pane waiting on a prompt is answered in the pane itself, never by a prompt the phone sends.
pub fn submit_prompt(catalog: &dyn Catalog, herdr: &Arc<dyn Herdr>, turns: &Turns, locks: &LockTools,
    pane: &herdr::Pane, text: &str) -> Result<(), Failure>
{
    let h = herdr.as_ref();
    let conversations = catalog.conversations().map_err(|m| ("unavailable", m))?;
    let panes = terminals::running_panes(h, &conversations).map_err(|m| ("herdr_unavailable", m))?;
    let listed = panes.iter().find(|r| r.pane.terminal_id == pane.terminal_id);
    let conv = listed.and_then(|r| terminals::conversation_of(r, &conversations)).cloned();
    if conv.is_none() && pane.agent.is_none() {
        let labels = herdr::tab_labels(h).map_err(|m| ("herdr_unavailable", m))?;
        if labels.get(&pane.tab_id).is_some_and(|label| terminals::is_session_tab(label)) {
            return Err(("not_running_agent", "that conversation's pane no longer runs its agent, so the message was not typed into its shell".into()));
        }
    }
    // The row just read, not the one the request started with: the agent may have stopped on a question since, and
    // Enter would answer it.
    let pane = panes.iter().find(|r| r.pane.terminal_id == pane.terminal_id).map_or(pane, |r| &r.pane);
    if listed.is_some_and(terminals::asks_money) {
        // Typed into the dialog, a message would filter its choices and Enter would take one.
        return Err(("agent_waiting_on_prompt", "that pane is asking about a cost; answer the question first".into()));
    }
    if pane.agent_status == "blocked" {
        return Err(("agent_waiting_on_prompt", "that pane is waiting on a prompt; answer it in the pane first".into()));
    }
    let turn = match &conv {
        Some(c) => Some(turns.begin(locks, &c.lock_id(), &pane.pane_id).map_err(|m| ("conversation_locked", m))?),
        None => None,
    };
    let sent = if pane.agent.is_some() {
        prompt_named_agent(h, pane, text)
    } else {
        type_prompt(h, &pane.pane_id, text)
    };
    match (sent, conv.zip(turn)) {
        (Ok(()), Some((c, turn))) => {
            turns.watch(locks.clone(), Arc::clone(herdr), c.lock_id(), pane.pane_id.clone(), turn);
            Ok(())
        }
        (Ok(()), None) => Ok(()),
        (Err(message), held) => {
            if let Some((c, turn)) = held {
                turns.end(locks, &c.lock_id(), turn);
            }
            Err(("send_failed", message))
        }
    }
}

fn terminal_subscribe(params: &Value, ctx: &Ctx, conn: &Conn, id: &Value) -> Result<(), Failure> {
    let handle = handle_param(params)?;
    let pane = find_terminal(ctx, &handle)?;
    let client = params["client"]["id"].as_str().unwrap_or("");
    let key = if client.is_empty() { handle.clone() } else { format!("{handle}:{client}") };
    let binary = params["capabilities"]["terminalBinaryStream"].as_u64() == Some(1);
    // The pane's size is the phone's viewport while the phone views it: herdr's size override holds the PTY at it
    // until this stream stops. Without the override (an older herdr) the pane's size is the one herdr lays it out at,
    // and only when herdr cannot give a size is the phone's viewport announced, in auto mode.
    let held = viewport_param(params).and_then(|(cols, rows)| {
        ctx.herdr.hold_pane_size(&pane.pane_id, cols, rows).ok().map(|lease| (lease, cols, rows))
    });
    let held_size = held.is_some();
    let (cols, rows, display_mode) = match held.as_ref().map(|(_, cols, rows)| (*cols, *rows)).or_else(|| herdr::pane_size(ctx.herdr.as_ref(), &pane.pane_id)) {
        Some((cols, rows)) => (cols, rows, stream::DESKTOP),
        None => {
            let cols = params["viewport"]["cols"].as_u64().unwrap_or(80).clamp(1, 1000) as u32;
            let rows = params["viewport"]["rows"].as_u64().or(pane.rows).unwrap_or(24).clamp(1, 500) as u32;
            (cols, rows, stream::AUTO)
        }
    };
    if held_size {
        eprintln!("sesync bridge: rpc terminal.subscribe {handle} held at {cols}x{rows}");
    }
    let shown = stream::screen_text(
        &herdr::read_visible(ctx.herdr.as_ref(), &pane.pane_id).map_err(|m| ("herdr_unavailable", m))?,
    );
    // The history above the screen, so the client can scroll back. Best effort, and only at the pane's real size.
    let modes = stream::pane_modes(ctx.herdr.as_ref(), &pane.pane_id, pane.agent.as_deref());
    // A full-screen agent's own history is not in herdr's scrollback (the screen above it is the normal buffer's, from
    // before the agent started), so none is sent: the phone scrolls it by sending wheel input instead.
    let history = if display_mode == stream::DESKTOP && modes.is_empty() {
        stream::read_history(ctx.herdr.as_ref(), &pane.pane_id, rows, stream::HISTORY_ROWS).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mark = stream::HistoryMark::after(&history);
    let stream_id = conn.next_stream_id();
    let stop = conn.register(key.clone(), id.clone());
    if let Some((lease, _, _)) = held {
        conn.hold_size(&key, lease);
    }
    let head = if binary {
        json!({ "type": "subscribed", "streamId": stream_id, "lines": [], "truncated": false,
                "cols": cols, "rows": rows, "displayMode": display_mode, "seq": 0 })
    } else {
        json!({ "type": "scrollback", "lines": [], "truncated": false, "serialized": format!("{modes}{shown}"),
                "cols": cols, "rows": rows, "displayMode": display_mode, "seq": 0 })
    };
    let _ = conn.sink.json(&stream::streamed(id, head));
    let term = stream::Terminal {
        herdr: Arc::clone(&ctx.herdr),
        sink: conn.sink.clone(),
        request_id: id.clone(),
        terminal_id: handle,
        pane_id: pane.pane_id,
        stream_id,
        binary,
        cols,
        rows,
        display_mode,
        held_size,
        stop,
        shown,
        modes,
        history,
        mark,
    };
    thread::spawn(move || stream::run_terminal(term));
    Ok(())
}

/// `terminal.updateViewport`: the phone's viewport becomes the pane's size for this connection's client. A size already
/// held under the client's key is resized; otherwise herdr is asked to hold one. A herdr without the size override
/// answers `updated: false`, which leaves the pane at its layout size.
fn update_viewport(params: &Value, ctx: &Ctx, conn: &Conn) -> Result<Value, Failure> {
    let handle = handle_param(params)?;
    let client = params["client"]["id"].as_str().unwrap_or("");
    let key = if client.is_empty() { handle.clone() } else { format!("{handle}:{client}") };
    let (cols, rows) = viewport_param(params).ok_or(("bad_request", "missing viewport cols and rows".to_string()))?;
    if let Some(resized) = conn.resize_held(&key, cols, rows) {
        resized.map_err(|m| ("herdr_unavailable", m))?;
        return Ok(json!({ "updated": true, "applied": true, "cols": cols, "rows": rows }));
    }
    let pane = find_terminal(ctx, &handle)?;
    match ctx.herdr.hold_pane_size(&pane.pane_id, cols, rows) {
        Ok(lease) => {
            conn.hold_size(&key, lease);
            Ok(json!({ "updated": true, "applied": true, "cols": cols, "rows": rows }))
        }
        Err(_) => Ok(json!({ "updated": false, "applied": false })),
    }
}

/// The viewport a phone sends with `terminal.subscribe` or `terminal.updateViewport`, clamped to what a terminal
/// shows (1..=1000 columns, 1..=500 rows). None when either size is missing.
fn viewport_param(params: &Value) -> Option<(u32, u32)> {
    let cols = params["viewport"]["cols"].as_u64()?.clamp(1, 1000) as u32;
    let rows = params["viewport"]["rows"].as_u64()?.clamp(1, 500) as u32;
    Some((cols, rows))
}

/// The auto-restore delay the desktop reports (its default). A held size is cleared when the phone unsubscribes or
/// disconnects, not after this delay, so the value only reports the setting.
pub const AUTO_RESTORE_FIT_MS: u64 = 300_000;

fn unsubscribe(params: &Value, conn: &Conn) -> Value {
    let key = params["subscriptionId"].as_str().map(str::to_string);
    let mut stopped = conn.stop(key.as_deref(), params.get("requestId"));
    if let Some(selector) = params["worktree"].as_str().filter(|s| !s.is_empty()) {
        let worktree = terminals::worktree_from_selector(selector);
        stopped |= conn.stop(Some(&format!("tabs:{worktree}")), None);
    }
    json!({ "unsubscribed": stopped })
}

fn status_subscribe(ctx: &Ctx, conn: &Conn, id: &Value) -> Result<(), Failure> {
    let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
    let panes = terminals::running_panes(ctx.herdr.as_ref(), &conversations).map_err(|m| ("herdr_unavailable", m))?;
    let sessions = stream::sessions(&panes, &conversations, terminals::now_ms());
    let last: HashMap<String, Value> = sessions
        .iter()
        .map(|s| (s["sessionId"].as_str().unwrap_or("").to_string(), s.clone()))
        .collect();
    let stop = conn.register("status".into(), id.clone());
    let _ = conn.sink.json(&stream::streamed(id, json!({ "type": "snapshot", "sessions": sessions })));
    let status = stream::Status {
        herdr: Arc::clone(&ctx.herdr),
        catalog: Arc::clone(&ctx.catalog),
        sink: conn.sink.clone(),
        request_id: id.clone(),
        stop,
        last,
    };
    thread::spawn(move || stream::run_status(status));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use parking_lot::Mutex;

    struct Fixed(Vec<Conversation>);

    impl Catalog for Fixed {
        fn conversations(&self) -> Result<Vec<Conversation>, String> {
            Ok(self.0.clone())
        }
    }

    struct Broken;

    impl Catalog for Broken {
        fn conversations(&self) -> Result<Vec<Conversation>, String> {
            Err("cannot read the sesync state".into())
        }
    }

    /// Canned herdr answers, keyed by method. Records each call's method and params.
    struct Canned {
        answers: HashMap<&'static str, Value>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl Herdr for Canned {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.calls.lock().push((method.to_string(), params));
            self.answers
                .get(method)
                .cloned()
                .ok_or_else(|| format!("no canned answer for {method}"))
        }
    }

    fn herdr_with(pane_list: Value, argvs: Value) -> Arc<Canned> {
        herdr_sized(pane_list, argvs, Some((57, 27)))
    }

    /// `herdr_with`, with `pane.layout` answering the pane at `size` (None: herdr has no layout for it).
    fn herdr_sized(pane_list: Value, argvs: Value, size: Option<(u64, u64)>) -> Arc<Canned> {
        let mut answers = HashMap::new();
        answers.insert("pane.list", pane_list);
        answers.insert("pane.process_info", argvs);
        answers.insert("pane.get", json!({"type":"pane_info","pane":{"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","agent_status":"working"}}));
        answers.insert("pane.read", json!({"type":"pane_read","read":{"text":"hello\r\n","pane_id":"w1:p1"}}));
        answers.insert("pane.send_text", json!({"type":"ok"}));
        answers.insert("pane.send_keys", json!({"type":"ok"}));
        answers.insert("agent.prompt", json!({"type":"agent_prompted"}));
        if let Some((width, height)) = size {
            let rect = json!({"x": 0, "y": 0, "width": width, "height": height});
            answers.insert("pane.layout", json!({"type":"pane_layout","layout":{"focused_pane_id":"w1:p1","panes":[{"pane_id":"w1:p1","focused":true,"rect":rect}],"splits":[]}}));
        }
        Arc::new(Canned { answers, calls: Mutex::new(Vec::new()) })
    }

    fn ctx(catalog: Arc<dyn Catalog>, herdr: Arc<dyn Herdr>) -> Ctx {
        Ctx {
            catalog,
            herdr,
            host: Host { machine_name: "box".into(), platform: "linux" },
            locks: LockTools { sesync_lock: "/nonexistent/sesync-lock".into(), lock_dir: "/nonexistent".into() },
            turns: Turns::default(),
            dir: std::env::temp_dir().join("sesync-rpc-unit"),
            machines: std::env::temp_dir().join("sesync-rpc-unit").join("machines.json"),
            notify: notify::Hub::new(None),
            usage: usage::Store::default(),
            uploads: uploads::Store::default(),
            transfers: transfer::Store::default(),
            dictation: crate::bridge::dictation::Dictation::new(crate::bridge::dictation::Whisper::from_env()),
            voice: Voice::new(crate::bridge::dictation::Whisper::from_env(), voice::Tts::configured(&Default::default())),
            launch: start::Launch::default(),
        }
    }

    fn conv(title: &str, ident: &str, dir: &str, updated: f64) -> Conversation {
        Conversation {
            harness: "omp".into(),
            key: format!("/s/{title}.jsonl"),
            title: title.into(),
            dir: dir.into(),
            updated,
            idents: vec![ident.into()],
        }
    }

    fn req(id: &str, method: &str, params: Value) -> Value {
        json!({ "id": id, "deviceToken": "t", "method": method, "params": params })
    }

    /// Answers as a paired phone. The machine cases call `super::dispatch` with `Kind::Machine`.
    fn dispatch(request: &Value, ctx: &Ctx, conn: &Conn) -> Option<Value> {
        super::dispatch(request, ctx, conn, Kind::Phone)
    }

    /// The connection a test dispatches on. Its frames go nowhere; the tests read the reply.
    fn conn() -> (Conn, tokio::sync::mpsc::UnboundedReceiver<tokio_tungstenite::tungstenite::Message>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let channel = Arc::new(crate::bridge::e2ee::Channel::new(
            &crypto_box::SecretKey::from_slice(&[1u8; 32]).unwrap().public_key(),
            &crypto_box::SecretKey::from_slice(&[2u8; 32]).unwrap(),
        ));
        (Conn::new(stream::Sink::new(tx, channel)), rx)
    }

    #[test]
    fn unknown_methods_answer_method_not_found_with_the_request_id() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let reply = dispatch(&req("rpc-7", "terminal.nope", json!({})), &c, &conn).unwrap();
        assert_eq!(reply["id"], "rpc-7");
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "method_not_found");
        assert_eq!(reply["error"]["message"], "Unknown method: terminal.nope");
        assert_eq!(reply["_meta"]["runtimeId"], RUNTIME_ID);
    }

    #[test]
    fn status_reports_the_protocol_the_app_gates_on() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let result = dispatch(&req("s", "status.get", json!({})), &c, &conn).unwrap()["result"].clone();
        assert_eq!(result["protocolVersion"], 3);
        assert_eq!(result["minCompatibleMobileVersion"], 2);
        assert_eq!(result["hostPlatform"], "linux");
        // The one capability this bridge advertises: the phone shows its Send file action only when it is listed.
        assert_eq!(result["capabilities"], json!([FILE_TRANSFER_CAPABILITY, SESSION_ACTIONS_CAPABILITY, voice::CAPABILITY, search::CAPABILITY]));
        assert_eq!(FILE_TRANSFER_CAPABILITY, "sesync.file-transfer.v1");
        assert_eq!(SESSION_ACTIONS_CAPABILITY, "sesync.session-actions.v1");
        assert!(result["appVersion"].is_string());
    }

    #[test]
    fn a_worktree_row_names_its_conversation_and_title_for_the_session_actions() {
        let a = conv("fix the login", "uuid-1", "/home/u/work/alpha", 200.0);
        let c = ctx(Arc::new(Fixed(vec![a.clone()])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let row = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"]["worktrees"][0].clone();
        assert_eq!(row["conversationId"], a.conversation_id().as_str());
        assert_eq!(row["title"], "fix the login");
        assert_eq!(row["displayName"], "fix the login");
    }

    #[test]
    fn a_machine_device_is_refused_the_session_actions() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        for method in ["session.resume", "session.delete", "session.mirror.get", "session.mirror.setTargets"] {
            let reply = super::dispatch(&req("m", method, json!({})), &c, &conn, Kind::Machine).unwrap();
            assert_eq!(reply["error"]["code"], "forbidden", "{method}");
        }
        // `sesync view` closes and renames. A machine can type into the pane, so neither is new power.
        for method in ["session.pane.close", "session.rename"] {
            let reply = super::dispatch(&req("m", method, json!({})), &c, &conn, Kind::Machine).unwrap();
            assert_eq!(reply["error"]["code"], "bad_request", "{method} asks for what it needs");
        }
    }

    #[test]
    fn worktree_show_answers_the_worktree_ps_row_of_its_selector() {
        let a = conv("fix the login", "uuid-1", "/home/u/work/alpha", 200.0);
        let panes = json!({"type":"pane_list","panes":[{
            "pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"working","agent":"omp"
        }]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let c = ctx(Arc::new(Fixed(vec![a.clone()])), herdr_with(panes, argvs));
        let (conn, _rx) = conn();
        let listed = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"]["worktrees"][0].clone();
        let shown = dispatch(&req("s", "worktree.show", json!({"worktree": format!("id:{}", a.worktree_id())})), &c, &conn).unwrap();
        // The same row worktree.ps lists; the agent rows carry the time they were read, so they are compared by pane.
        assert_eq!(shown["result"]["worktree"]["worktreeId"], listed["worktreeId"], "the same row worktree.ps lists");
        assert_eq!(shown["result"]["worktree"]["agents"][0]["paneKey"], listed["agents"][0]["paneKey"]);
        assert_eq!(shown["result"]["worktree"]["displayName"], "fix the login");
        assert_eq!(shown["result"]["worktree"]["sessionId"], a.idents[0].as_str(), "the session nativeChat reads by");
        let bare = dispatch(&req("s", "worktree.show", json!({"worktree": a.worktree_id()})), &c, &conn).unwrap();
        assert_eq!(bare["result"]["worktree"]["worktreeId"], a.worktree_id().as_str(), "a bare id names it too");
        let missing = dispatch(&req("s", "worktree.show", json!({"worktree": "id:sesync-x::conv-y"})), &c, &conn).unwrap();
        assert_eq!(missing["error"]["code"], "worktree_not_found");
        let empty = dispatch(&req("s", "worktree.show", json!({})), &c, &conn).unwrap();
        assert_eq!(empty["error"]["code"], "bad_request");
    }

    #[test]
    fn worktree_show_answers_a_pane_only_worktree_as_its_row() {
        let panes = json!({"type":"pane_list","panes":[{
            "pane_id":"w3:p1","terminal_id":"term_s","tab_id":"w3:t1","focused":false,"agent_status":"unknown","agent":null
        }]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["bash"]}]}});
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(panes, argvs));
        let (conn, _rx) = conn();
        let listed = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"]["worktrees"][0].clone();
        let id = listed["worktreeId"].as_str().unwrap().to_string();
        assert!(id.starts_with("pane-"), "a shell with no conversation: {id}");
        let shown = dispatch(&req("s", "worktree.show", json!({"worktree": format!("id:{id}")})), &c, &conn).unwrap();
        assert_eq!(shown["result"]["worktree"]["worktreeId"], listed["worktreeId"]);
        assert_eq!(shown["result"]["worktree"]["displayName"], listed["displayName"]);
        assert_eq!(shown["result"]["worktree"]["sessionId"], Value::Null, "no session to read");
    }

    #[test]
    fn session_tabs_activate_checks_the_tab_and_does_not_move_the_desktop_focus() {
        let a = conv("fix the login", "uuid-1", "/home/u/work/alpha", 200.0);
        let panes = json!({"type":"pane_list","panes":[{
            "pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"working","agent":"omp"
        }]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let herdr = herdr_with(panes, argvs);
        let c = ctx(Arc::new(Fixed(vec![a.clone()])), herdr.clone());
        let (conn, _rx) = conn();
        let worktree = format!("id:{}", a.worktree_id());
        let reply = dispatch(&req("t", "session.tabs.activate", json!({"worktree": worktree, "tabId": "term_a", "leafId": "term_a"})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["tabId"], "term_a", "{reply}");
        let unknown = dispatch(&req("t", "session.tabs.activate", json!({"worktree": worktree, "tabId": "term_zz"})), &c, &conn).unwrap();
        assert_eq!(unknown["error"]["code"], "tab_not_found");
        let gone = dispatch(&req("t", "session.tabs.activate", json!({"worktree": "id:sesync-x::conv-y", "tabId": "term_a"})), &c, &conn).unwrap();
        assert_eq!(gone["error"]["code"], "worktree_not_found");
        let no_tab = dispatch(&req("t", "session.tabs.activate", json!({"worktree": worktree})), &c, &conn).unwrap();
        assert_eq!(no_tab["error"]["code"], "bad_request");
        let calls: Vec<String> = herdr.calls.lock().iter().map(|(m, _)| m.clone()).collect();
        assert!(calls.iter().all(|m| !m.contains("focus")), "the desktop focus is the operator's: {calls:?}");
    }

    #[test]
    fn worktree_rows_are_conversations_with_their_live_panes_and_agents() {
        let a = conv("fix the login", "uuid-1", "/home/u/work/alpha", 200.0);
        let b = conv("older", "uuid-2", "/home/u/work/alpha", 100.0);
        let panes = json!({"type":"pane_list","panes":[{
            "pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"working","agent":"omp"
        }]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let c = ctx(Arc::new(Fixed(vec![a.clone(), b.clone()])), herdr_with(panes, argvs));
        let (conn, _rx) = conn();
        let result = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"].clone();
        assert_eq!(result["totalCount"], 2);
        let row = &result["worktrees"][0];
        assert_eq!(row["worktreeId"], a.worktree_id().as_str());
        assert_eq!(row["worktreeId"], a.worktree_id().as_str(), "stable id");
        assert_eq!(row["repoId"], catalog::repo_id("/home/u/work/alpha").as_str());
        assert_eq!(row["repo"], "alpha");
        assert_eq!(row["displayName"], "fix the login");
        assert_eq!(row["status"], "working");
        assert_eq!(row["liveTerminalCount"], 1);
        assert_eq!(row["hasAttachedPty"], true);
        assert_eq!(row["agents"][0]["paneKey"], "term_a");
        assert_eq!(row["agents"][0]["state"], "working");
        assert_eq!(result["worktrees"][1]["status"], "inactive", "no pane runs the older conversation");
        assert_eq!(result["worktrees"][1]["agents"], json!([]));
        for key in ["worktreeId", "repoId", "repo", "path", "branch", "displayName", "workspaceStatus", "sortOrder",
                    "linkedIssue", "linkedPR", "comment", "isPinned", "isActive", "unread", "liveTerminalCount",
                    "hasAttachedPty", "lastOutputAt", "preview", "status", "agents"] {
            assert!(row.get(key).is_some(), "row is missing {key}");
        }
    }

    #[test]
    fn worktree_list_still_loads_when_herdr_is_down() {
        let c = ctx(Arc::new(Fixed(vec![conv("t", "u", "/w", 1.0)])), Arc::new(Canned {
            answers: HashMap::new(),
            calls: Mutex::new(Vec::new()),
        }));
        let (conn, _rx) = conn();
        let result = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"].clone();
        assert_eq!(result["totalCount"], 1);
        assert_eq!(result["worktrees"][0]["status"], "inactive");
    }

    #[test]
    fn a_catalog_failure_is_an_error_reply_not_an_empty_list() {
        let c = ctx(Arc::new(Broken), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let reply = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "unavailable");
    }

    #[test]
    fn repo_list_groups_the_conversations_by_directory() {
        let c = ctx(
            Arc::new(Fixed(vec![conv("a", "u1", "/w/alpha", 2.0), conv("b", "u2", "/w/alpha", 1.0)])),
            herdr_with(json!({}), json!({})),
        );
        let (conn, _rx) = conn();
        let repos = dispatch(&req("r", "repo.list", json!({})), &c, &conn).unwrap()["result"]["repos"].clone();
        assert_eq!(repos.as_array().unwrap().len(), 1);
        assert_eq!(repos[0]["id"], catalog::repo_id("/w/alpha").as_str());
        assert_eq!(repos[0]["displayName"], "alpha");
    }

    #[test]
    fn tabs_are_the_panes_of_the_selected_conversation() {
        let c_ = conv("fix the login", "uuid-1", "/w/a", 1.0);
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":false,"agent_status":"idle"},
            {"pane_id":"w1:p2","terminal_id":"term_b","tab_id":"w1:t2","focused":true,"agent_status":"idle"}
        ]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let h = herdr_with(panes, argvs);
        let c = ctx(Arc::new(Fixed(vec![c_.clone()])), h);
        let (conn, _rx) = conn();
        let selector = format!("id:{}", c_.worktree_id());
        let result = dispatch(&req("t", "session.tabs.list", json!({"worktree": selector})), &c, &conn).unwrap()["result"].clone();
        assert_eq!(result["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(result["activeTabId"], "term_b");
        assert_eq!(result["worktree"], c_.worktree_id().as_str());
        assert!(result["snapshotVersion"].as_u64().unwrap() > 0);
    }

    #[test]
    fn a_picker_started_pane_is_the_tab_of_the_conversation_its_title_and_directory_name() {
        let main = conv("Main agent", "uuid-1", "/w/a", 1.0);
        let other = conv("Main agent", "uuid-2", "/w/b", 2.0);
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle",
             "agent":"omp","terminal_title":"π ⠴ Main agent","foreground_cwd":"/w/a"}
        ]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume"]}]}});
        let c = ctx(Arc::new(Fixed(vec![main.clone(), other.clone()])), herdr_with(panes, argvs));
        let (conn, _rx) = conn();
        let tabs_of = |wanted: &Conversation| {
            let request = req("t", "session.tabs.list", json!({"worktree": format!("id:{}", wanted.worktree_id())}));
            dispatch(&request, &c, &conn).unwrap()["result"]["tabs"].clone()
        };
        let tabs = tabs_of(&main);
        assert_eq!(tabs.as_array().unwrap().len(), 1, "{tabs}");
        assert_eq!(tabs[0]["terminal"], "term_a");
        assert!(tabs_of(&other).as_array().unwrap().is_empty(), "the other directory's conversation shows no tab");
    }

    #[test]
    fn an_unknown_worktree_is_refused_and_a_missing_selector_is_a_bad_request() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let missing = dispatch(&req("t", "session.tabs.list", json!({"worktree": "id:nope::conv-x"})), &c, &conn).unwrap();
        assert_eq!(missing["error"]["code"], "worktree_not_found");
        let empty = dispatch(&req("t", "session.tabs.list", json!({})), &c, &conn).unwrap();
        assert_eq!(empty["error"]["code"], "bad_request");
    }

    #[test]
    fn terminal_list_rows_are_the_panes_with_their_handles() {
        let c_ = conv("t", "uuid-1", "/w/a", 1.0);
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle","agent":"omp"}
        ]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let c = ctx(Arc::new(Fixed(vec![c_.clone()])), herdr_with(panes, argvs));
        let (conn, _rx) = conn();
        let all = dispatch(&req("l", "terminal.list", json!({})), &c, &conn).unwrap()["result"].clone();
        assert_eq!(all["terminals"][0]["handle"], "term_a");
        assert_eq!(all["terminals"][0]["worktreeId"], c_.worktree_id().as_str());
        let filtered = dispatch(&req("l", "terminal.list", json!({"handles": ["term_zzz"]})), &c, &conn).unwrap();
        assert_eq!(filtered["result"]["terminals"], json!([]));
    }

    #[test]
    fn terminal_list_names_every_herdr_pane_and_each_handle_reads() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let login = crate::bridge::testkit::conversation("login", "/work/a");
        let refactor = crate::bridge::testkit::conversation("refactor", "/work/a");
        let a = herdr.open_tab("w-main", "omp: login", "/work/a", &["omp", "--resume", "ident-login"]);
        let b = herdr.open_tab("w-main", "omp: refactor", "/work/a", &["omp", "--resume", "ident-refactor"]);
        let fresh = herdr.open_tab("w-main", "omp: new", "/work/new", &["omp"]);
        let other = herdr.open_tab("w-main", "claude: x", "/other/tree", &["claude"]);
        let shell = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let c = crate::bridge::testkit::ctx_on(
            vec![login.clone(), refactor.clone()],
            herdr.clone(),
            crate::bridge::start::Launch::default(),
            &crate::bridge::testkit::sandbox("terminal-list-all"),
        );
        let (conn, _rx) = conn();
        let listed = dispatch(&req("l", "terminal.list", json!({})), &c, &conn).unwrap()["result"]["terminals"].clone();
        let rows = listed.as_array().unwrap();
        assert_eq!(rows.len(), 5, "every herdr pane is listed: {listed}");
        let row = |terminal: &str| rows.iter().find(|r| r["handle"] == terminal).expect("listed").clone();
        assert_eq!(row(&a.terminal_id)["worktreeId"], login.worktree_id().as_str());
        assert_eq!(row(&b.terminal_id)["worktreeId"], refactor.worktree_id().as_str());
        assert_eq!(row(&fresh.terminal_id)["worktreeId"], crate::bridge::catalog::repo_id("/work/new").as_str());
        assert_eq!(row(&fresh.terminal_id)["agent"], "omp");
        assert_eq!(row(&other.terminal_id)["cwd"], "/other/tree");
        assert_eq!(row(&shell.terminal_id)["agent"], Value::Null);
        for pane in [&a, &b, &fresh, &other, &shell] {
            let read = dispatch(&req("r", "terminal.read", json!({"terminal": pane.terminal_id})), &c, &conn).unwrap();
            assert_eq!(read["ok"], true, "{} reads: {read}", pane.terminal_id);
        }
    }

    #[test]
    fn a_folder_started_pane_is_its_own_worktree_with_its_pane_as_the_tab() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "omp: new", "/work/new", &["omp"]);
        let repo = crate::bridge::catalog::repo_id("/work/new");
        crate::bridge::terminals::remember_pane(&*herdr, &pane.terminal_id, &repo);
        let c = crate::bridge::testkit::ctx_on(
            vec![],
            herdr.clone(),
            crate::bridge::start::Launch::default(),
            &crate::bridge::testkit::sandbox("folder-pane-worktree"),
        );
        let (conn, _rx) = conn();
        let worktrees = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap()["result"]["worktrees"].clone();
        let row = worktrees.as_array().unwrap().iter().find(|w| w["worktreeId"] == repo.as_str());
        let row = row.expect("the folder's pane is a worktree row");
        assert_eq!(row["liveTerminalCount"], 1);
        assert_eq!(row["sessionId"], Value::Null);
        let tabs = dispatch(&req("t", "session.tabs.list", json!({"worktree": format!("id:{repo}")})), &c, &conn).unwrap();
        assert_eq!(tabs["result"]["tabs"][0]["terminal"], pane.terminal_id.as_str());
        assert_eq!(tabs["result"]["tabs"].as_array().unwrap().len(), 1);
        let read = dispatch(&req("r", "terminal.read", json!({"terminal": pane.terminal_id})), &c, &conn).unwrap();
        assert_eq!(read["ok"], true);
    }

    #[test]
    fn a_text_send_reports_the_bytes_it_wrote() {
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle"}
        ]});
        let h = herdr_with(panes, json!({"process_info":{"foreground_processes":[]}}));
        let c = ctx(Arc::new(Fixed(vec![])), h.clone());
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": "term_a", "text": "ls"})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["send"]["accepted"], true);
        assert_eq!(reply["result"]["send"]["bytesWritten"], 2);
        let sent: Vec<String> = h.calls.lock().iter().map(|(m, _)| m.clone()).collect();
        assert!(sent.contains(&"pane.send_text".to_string()));
        assert!(!sent.contains(&"pane.send_keys".to_string()), "no Enter without enter:true");
    }

    /// herdr's refusal of `agent.prompt` for a pane whose agent it does not know as built-in: that call is recorded and
    /// answered with the refusal; every other call goes to `inner`.
    struct RefusesAgentPrompt {
        inner: Arc<Canned>,
    }

    impl Herdr for RefusesAgentPrompt {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            if method == "agent.prompt" {
                self.inner.calls.lock().push((method.to_string(), params));
                return Err("agent w1:p1 is not an active named agent".into());
            }
            self.inner.call(method, params)
        }
    }

    #[test]
    fn a_prompt_herdr_refuses_as_not_a_named_agent_is_typed_into_the_pane_then_entered() {
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle","agent":"spidair"}
        ]});
        let h = herdr_with(panes, json!({"process_info":{"foreground_processes":[]}}));
        let refusing: Arc<dyn Herdr> = Arc::new(RefusesAgentPrompt { inner: h.clone() });
        let c = ctx(Arc::new(Fixed(vec![])), refusing);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": "term_a", "text": "fix it", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["send"]["accepted"], true, "the prompt is delivered: {reply}");
        let prompt_path: Vec<String> = h
            .calls
            .lock()
            .iter()
            .map(|(m, _)| m.clone())
            .filter(|m| matches!(m.as_str(), "agent.prompt" | "pane.send_text" | "pane.send_keys"))
            .collect();
        assert_eq!(prompt_path, ["agent.prompt", "pane.send_text", "pane.send_keys"]);
        let calls = h.calls.lock();
        let (_, keys) = calls.iter().rev().find(|(m, _)| m == "pane.send_keys").unwrap();
        assert_eq!(keys["keys"], json!(["enter"]));
    }

    #[test]
    fn the_typed_fallback_is_logged_once_per_pane() {
        assert!(record_typed_fallback("w-once-test:p1"), "the first fallback of a pane is logged");
        assert!(!record_typed_fallback("w-once-test:p1"), "the next one of that pane is not");
        assert!(record_typed_fallback("w-once-test:p2"), "another pane is logged on its own");
    }

    #[test]
    fn a_submission_into_a_conversation_pane_is_refused_while_its_claim_is_held() {
        let c_ = conv("t", "uuid-1", "/w/a", 1.0);
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle","agent":"omp"}
        ]});
        let argvs = json!({"process_info":{"foreground_processes":[{"argv":["omp","--resume","uuid-1"]}]}});
        let h = herdr_with(panes, argvs);
        let dir = std::env::temp_dir().join(format!("sesync-rpc-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("sesync-lock");
        crate::fake_cli::stage(&tool, "#!/bin/sh\ncase \"$1\" in claim) echo 'claude 4242'; exit 2;; esac\nexit 1\n");
        let mut c = ctx(Arc::new(Fixed(vec![c_])), h.clone());
        c.locks = LockTools { sesync_lock: tool, lock_dir: dir.clone() };
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": "term_a", "text": "fix it", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "conversation_locked");
        assert!(reply["error"]["message"].as_str().unwrap().contains("claude 4242"));
        let sent: Vec<String> = h.calls.lock().iter().map(|(m, _)| m.clone()).collect();
        assert!(
            !sent.iter().any(|m| matches!(m.as_str(), "agent.prompt" | "pane.send_text" | "pane.send_keys")),
            "nothing is typed into a locked conversation: {sent:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_buffer_sends_ctrl_l_into_the_pane() {
        let panes = json!({"type":"pane_list","panes":[
            {"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle"}
        ]});
        let h = herdr_with(panes, json!({"process_info":{"foreground_processes":[]}}));
        let c = ctx(Arc::new(Fixed(vec![])), h.clone());
        let (conn, _rx) = conn();
        let reply = dispatch(&req("c", "terminal.clearBuffer", json!({"terminal": "term_a"})), &c, &conn).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["result"]["terminal"]["cleared"], true);
        let keys: Vec<Value> = h.calls.lock().iter().filter(|(m, _)| m == "pane.send_keys").map(|(_, p)| p["keys"].clone()).collect();
        assert_eq!(keys, vec![json!(["ctrl+l"])]);
    }

    #[test]
    fn clear_buffer_on_a_pane_that_is_gone_is_terminal_not_found() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({"type":"pane_list","panes":[]}), json!({})));
        let (conn, _rx) = conn();
        let reply = dispatch(&req("c", "terminal.clearBuffer", json!({"terminal": "term_a"})), &c, &conn).unwrap();
        assert_eq!(reply["error"]["code"], "terminal_not_found");
    }

    /// The first message a connection sent, opened: the stream's head, its JSON `result`.
    fn first_event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<tokio_tungstenite::tungstenite::Message>) -> Value {
        let tokio_tungstenite::tungstenite::Message::Text(text) = rx.try_recv().expect("the subscribe reply") else {
            panic!("the subscribe reply is a JSON frame");
        };
        let channel = crate::bridge::e2ee::Channel::new(
            &crypto_box::SecretKey::from_slice(&[1u8; 32]).unwrap().public_key(),
            &crypto_box::SecretKey::from_slice(&[2u8; 32]).unwrap(),
        );
        let plain = channel.open(text.as_str()).expect("a sealed frame");
        serde_json::from_str::<Value>(&plain).unwrap()["result"].clone()
    }

    fn one_pane() -> Value {
        json!({"type":"pane_list","panes":[{"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1","focused":true,"agent_status":"idle"}]})
    }

    /// A pane of a full-screen, mouse-aware agent: its first screen declares the alternate screen and SGR mouse, so the
    /// phone sends a finger drag as wheel input; a pane of any other agent gets no modes (they would read the wheel
    /// bytes as typed text).
    #[test]
    fn a_mouse_agents_pane_declares_its_mouse_modes_and_other_panes_do_not() {
        for (agent, declared) in [("spidair", true), ("claude", true), ("omp", false)] {
            let panes = json!({"type":"pane_list","panes":[{"pane_id":"w1:p1","terminal_id":"term_a","tab_id":"w1:t1",
                "focused":true,"agent_status":"idle","agent":agent}]});
            let c = ctx(Arc::new(Fixed(vec![])), herdr_with(panes, json!({"process_info":{"foreground_processes":[]}})));
            let (conn, mut rx) = conn();
            let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": "term_a", "client": {"id": "phone"}})), &c, &conn);
            let head = first_event(&mut rx);
            let serialized = head["serialized"].as_str().unwrap_or_default();
            assert_eq!(serialized.starts_with(stream::MOUSE_APP_MODES), declared, "{agent}: {head}");
            assert!(serialized.ends_with("hello\r\n"), "{agent}: {head}");
        }
    }

    #[test]
    fn a_subscribe_announces_the_pane_size_in_desktop_mode_not_the_phones_viewport() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(one_pane(), json!({"process_info":{"foreground_processes":[]}})));
        let (conn, mut rx) = conn();
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": "term_a", "client": {"id": "phone"}, "viewport": {"cols": 51, "rows": 30}})), &c, &conn);
        let head = first_event(&mut rx);
        assert_eq!(head["type"], "scrollback", "{head}");
        assert_eq!((head["cols"].as_u64(), head["rows"].as_u64()), (Some(57), Some(27)), "{head}");
        assert_eq!(head["displayMode"], "desktop", "{head}");
        assert_eq!(head["serialized"], "hello\r\n");
    }

    #[test]
    fn a_binary_subscribe_announces_the_pane_size_in_desktop_mode() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(one_pane(), json!({"process_info":{"foreground_processes":[]}})));
        let (conn, mut rx) = conn();
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": "term_a", "client": {"id": "phone"}, "viewport": {"cols": 51, "rows": 30}, "capabilities": {"terminalBinaryStream": 1}})), &c, &conn);
        let head = first_event(&mut rx);
        assert_eq!(head["type"], "subscribed", "{head}");
        assert_eq!((head["cols"].as_u64(), head["rows"].as_u64()), (Some(57), Some(27)), "{head}");
        assert_eq!(head["displayMode"], "desktop", "{head}");
    }

    #[test]
    fn without_a_layout_the_phones_viewport_is_announced_in_auto_mode() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_sized(one_pane(), json!({"process_info":{"foreground_processes":[]}}), None));
        let (conn, mut rx) = conn();
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": "term_a", "client": {"id": "phone"}, "viewport": {"cols": 51, "rows": 30}})), &c, &conn);
        let head = first_event(&mut rx);
        assert_eq!((head["cols"].as_u64(), head["rows"].as_u64()), (Some(51), Some(30)), "{head}");
        assert_eq!(head["displayMode"], "auto", "{head}");
    }

    #[test]
    fn a_pin_shows_on_the_worktree_row_until_it_is_removed() {
        let dir = crate::bridge::testkit::sandbox("rpc-pin");
        let project = conv("alpha", "uuid-pin", dir.join("project").to_str().unwrap(), 1.0);
        let worktree = format!("id:{}", project.worktree_id());
        let c = crate::bridge::testkit::ctx_with(vec![project], &dir.join("bridge"));
        let (conn, _rx) = conn();
        let pinned = |c: &Ctx| {
            let reply = dispatch(&req("p", "worktree.ps", json!({})), c, &conn).unwrap();
            reply["result"]["worktrees"][0]["isPinned"].clone()
        };
        assert_eq!(pinned(&c), json!(false));
        let set = dispatch(&req("s", "worktree.set", json!({"worktree": worktree, "isPinned": true})), &c, &conn).unwrap();
        assert_eq!(set["ok"], true);
        assert_eq!(pinned(&c), json!(true));
        dispatch(&req("u", "worktree.set", json!({"worktree": worktree, "isPinned": false})), &c, &conn).unwrap();
        assert_eq!(pinned(&c), json!(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_phones_reports_and_probes_it_shows_as_errors_get_empty_answers() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        let cases = [
            ("orchestration.workerTerminalUserInput", json!({"terminal": "t-1"}), json!({})),
            ("github.repoSlug", json!({"worktree": "w"}), Value::Null),
            ("linear.status", json!({}), json!({ "connected": false })),
        ];
        for (method, params, result) in cases {
            let reply = dispatch(&req("e", method, params), &c, &conn).unwrap();
            assert_eq!(reply["ok"], true, "{method}: {reply}");
            assert_eq!(reply["result"], result, "{method}");
        }
    }

    #[test]
    fn write_verbs_and_unserved_methods_stay_refused() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        for method in ["git.commit", "git.push", "git.stage", "files.createFile", "files.writeTerminalArtifact", "accounts.selectClaude", "worktree.create"] {
            let reply = dispatch(&req("w", method, json!({})), &c, &conn).unwrap();
            assert_eq!(reply["error"]["code"], "method_not_found", "{method}");
        }
    }

    #[test]
    fn every_read_method_is_routed_to_its_module() {
        let c = ctx(Arc::new(Fixed(vec![])), herdr_with(json!({}), json!({})));
        let (conn, _rx) = conn();
        for method in [
            "files.readDir", "files.read", "files.readPreview", "files.resolveTerminalPath", "files.searchPaths",
            "git.status", "git.diff", "git.history", "git.commitCompare", "git.branchCompare",
            "worktree.set", "terminal.clearBuffer", "notifications.testPush",
        ] {
            let reply = dispatch(&req("r", method, json!({})), &c, &conn).unwrap();
            assert_ne!(reply["error"]["code"], "method_not_found", "{method} is not routed");
        }
    }

    #[test]
    fn a_live_repository_is_read_through_dispatch_and_confined() {
        let dir = crate::bridge::testkit::sandbox("rpc-live-git");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .current_dir(&project)
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(project.join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::write(project.join("a.txt"), "two\n").unwrap();
        std::fs::write(project.join("new.txt"), "fresh\n").unwrap();
        let project_conv = conv("alpha", "uuid-live", project.to_str().unwrap(), 1.0);
        let worktree = format!("id:{}", project_conv.worktree_id());
        let c = crate::bridge::testkit::ctx_with(vec![project_conv], &dir.join("bridge"));
        let (conn, _rx) = conn();

        let status = dispatch(&req("g", "git.status", json!({"worktree": worktree})), &c, &conn).unwrap();
        let entries = status["result"]["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["path"] == "a.txt" && e["area"] == "unstaged" && e["status"] == "modified"));
        assert!(entries.iter().any(|e| e["path"] == "new.txt" && e["area"] == "untracked"));

        let tree = dispatch(&req("d", "files.readDir", json!({"worktree": worktree, "relativePath": ""})), &c, &conn).unwrap();
        let names: Vec<&str> = tree["result"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["a.txt", "new.txt"], "the .git directory is never listed");

        for escape in ["../secret", ".git/config", "/etc/passwd"] {
            let refused = dispatch(&req("e", "files.read", json!({"worktree": worktree, "relativePath": escape})), &c, &conn).unwrap();
            assert_eq!(refused["error"]["code"], "invalid_relative_path", "{escape}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A context whose conversations resume through the in-memory herdr `herdr`, and whose lock tool grants
    /// every claim, so a send into a conversation's pane is not refused for a held turn.
    fn resuming_ctx(conversations: Vec<Conversation>, herdr: &Arc<crate::bridge::testkit::FakeHerdr>) -> Ctx {
        // One directory per call: tests run in parallel, and two staging the same fake tool path race on its symlink.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sesync-rpc-send-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("sesync-lock");
        crate::fake_cli::stage(&tool, "#!/bin/sh\nexit 0\n");
        let launch = crate::bridge::testkit::resume_launch(herdr, crate::harness::Locations::default(), dir.join("home"), std::time::Duration::from_secs(1));
        let mut c = crate::bridge::testkit::ctx_on(conversations, herdr.clone(), launch, &dir);
        c.locks = LockTools { sesync_lock: tool, lock_dir: dir };
        c
    }

    /// The tab label `herdr_open` gives a conversation's tab: its harness, its title, and its session tag.
    fn session_label(conv: &Conversation) -> String {
        crate::herdr_open::tab_label(&conv.harness, &conv.title, &crate::herdr_open::session_tag(&conv.key))
    }

    #[test]
    fn a_viewport_subscribe_holds_the_pane_at_the_phones_size_until_unsubscribe() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let c = crate::bridge::testkit::ctx_on(vec![], herdr.clone(), crate::bridge::start::Launch::default(), &crate::bridge::testkit::sandbox("viewport-hold"));
        let (conn, mut rx) = conn();
        let key = format!("{}:phone", pane.terminal_id);
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": pane.terminal_id, "client": {"id": "phone"}, "viewport": {"cols": 51, "rows": 30}})), &c, &conn);
        let head = first_event(&mut rx);
        assert_eq!((head["cols"].as_u64(), head["rows"].as_u64()), (Some(51), Some(30)), "{head}");
        assert_eq!(herdr.size_override(&pane.pane_id), Some((51, 30)), "the pane is held at the phone's viewport");

        let update = dispatch(&req("u", "terminal.updateViewport", json!({"terminal": pane.terminal_id, "client": {"id": "phone", "type": "mobile"}, "viewport": {"cols": 40, "rows": 20}})), &c, &conn).unwrap();
        assert_eq!((update["result"]["updated"].clone(), update["result"]["applied"].clone()), (json!(true), json!(true)), "{update}");
        assert_eq!(herdr.size_override(&pane.pane_id), Some((40, 20)), "a viewport update resizes the held pane");

        let stopped = dispatch(&req("x", "terminal.unsubscribe", json!({"subscriptionId": key})), &c, &conn).unwrap();
        assert_eq!(stopped["result"]["unsubscribed"], true, "{stopped}");
        assert_eq!(herdr.size_override(&pane.pane_id), None, "unsubscribing gives the pane back to the desktop");
    }

    /// Somebody else took the pane's size. Whoever types into it has it again soon after, without the key waiting for that,
    /// and a click goes in at the place it was meant for: before the size changes.
    #[test]
    fn typing_into_a_pane_takes_its_size_back() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "shell", "/work", &[]);
        let c = resuming_ctx(vec![], &herdr);
        let (conn, _rx) = conn();
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": pane.terminal_id, "client": {"id": "phone"}, "viewport": {"cols": 51, "rows": 30}})), &c, &conn);
        for text in ["a", "\x1b[<0;3;4M"] {
            let _other = herdr.hold_pane_size(&pane.pane_id, 171, 48).unwrap();
            assert_eq!(herdr.size_override(&pane.pane_id), Some((171, 48)));
            let sent = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": text})), &c, &conn).unwrap();
            assert_eq!(sent["result"]["send"]["bytesWritten"], text.len(), "{sent}");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while herdr.size_override(&pane.pane_id) != Some((51, 30)) {
                assert!(std::time::Instant::now() < until, "after {text:?} the pane is at {:?}", herdr.size_override(&pane.pane_id));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert_eq!(herdr.sends().len(), 2);
    }

    #[test]
    fn a_viewport_update_on_a_herdr_without_the_size_override_is_not_an_error_and_resizes_nothing() {
        let herdr = crate::bridge::testkit::FakeHerdr::without_size_override();
        let pane = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let c = crate::bridge::testkit::ctx_on(vec![], herdr.clone(), crate::bridge::start::Launch::default(), &crate::bridge::testkit::sandbox("viewport-refused"));
        let (conn, _rx) = conn();
        let update = dispatch(&req("u", "terminal.updateViewport", json!({"terminal": pane.terminal_id, "client": {"id": "phone"}, "viewport": {"cols": 40, "rows": 20}})), &c, &conn).unwrap();
        assert!(update.get("error").is_none(), "{update}");
        assert_eq!((update["result"]["updated"].clone(), update["result"]["applied"].clone()), (json!(false), json!(false)), "{update}");
        assert_eq!(herdr.size_override(&pane.pane_id), None);
    }

    #[test]
    fn get_auto_restore_fit_reports_the_desktop_default() {
        let c = crate::bridge::testkit::ctx_with(vec![], &crate::bridge::testkit::sandbox("auto-restore-fit"));
        let (conn, _rx) = conn();
        let reply = dispatch(&req("g", "terminal.getAutoRestoreFit", json!({})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["ms"], json!(300_000), "{reply}");
    }

    #[test]
    fn a_viewport_update_for_a_missing_terminal_is_refused() {
        let c = crate::bridge::testkit::ctx_with(vec![], &crate::bridge::testkit::sandbox("viewport-missing"));
        let (conn, _rx) = conn();
        let reply = dispatch(&req("u", "terminal.updateViewport", json!({"terminal": "term_zzz", "client": {"id": "phone"}, "viewport": {"cols": 40, "rows": 20}})), &c, &conn).unwrap();
        assert!(reply["error"].is_object(), "{reply}");
    }

    #[test]
    fn a_prompt_to_a_running_conversation_reaches_its_agent_pane() {
        let c_ = conv("a", "/s/a.jsonl", "/work/a", 1.0);
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", &session_label(&c_), "/work/a", &["omp", "--resume", "/s/a.jsonl"]);
        let c = resuming_ctx(vec![c_], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "hello", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["send"]["accepted"], true, "{reply}");
        assert_eq!(herdr.sends(), vec![(pane.pane_id.clone(), "hello".to_string())], "the agent's pane got the prompt");
    }

    #[test]
    fn a_prompt_to_a_conversation_whose_agent_quit_is_refused_and_types_nothing() {
        let c_ = conv("a", "/s/a.jsonl", "/work/a", 1.0);
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", &session_label(&c_), "/work/a", &["omp", "--resume", "/s/a.jsonl"]);
        herdr.quit_agent(&pane.terminal_id);
        let c = resuming_ctx(vec![c_], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "hello", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["error"]["code"], "not_running_agent", "{reply}");
        assert!(herdr.sends().is_empty(), "nothing was typed into the bare shell: {:?}", herdr.calls());
    }

    #[test]
    fn a_prompt_to_a_pane_waiting_on_a_prompt_is_refused_so_it_does_not_answer_it() {
        let c_ = conv("a", "/s/a.jsonl", "/work/a", 1.0);
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", &session_label(&c_), "/work/a", &["omp", "--resume", "/s/a.jsonl"]);
        herdr.set_status(&pane.terminal_id, "blocked");
        let c = resuming_ctx(vec![c_], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "hello", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["error"]["code"], "agent_waiting_on_prompt", "{reply}");
        assert!(herdr.sends().is_empty(), "the prompt's answer was not typed");
    }

    #[test]
    fn a_prompt_to_a_plain_shell_tab_is_unchanged() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "terminal: proj", "/work/proj", &[]);
        let c = resuming_ctx(vec![], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "ls", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["result"]["send"]["accepted"], true, "{reply}");
        assert_eq!(herdr.sends(), vec![(pane.pane_id.clone(), "ls".to_string())]);
    }

    #[test]
    fn worktree_rows_name_the_harness_of_their_conversation() {
        let c_ = conv("a", "/s/a.jsonl", "/work/a", 1.0);
        let spidair = Conversation { harness: "spidair".into(), ..conv("b", "/s/b.jsonl", "/work/b", 2.0) };
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let c = resuming_ctx(vec![c_.clone(), spidair.clone()], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("w", "worktree.ps", json!({})), &c, &conn).unwrap();
        let row = |id: String| reply["result"]["worktrees"].as_array().unwrap().iter().find(|r| r["worktreeId"] == id.as_str()).unwrap().clone();
        assert_eq!(row(c_.worktree_id())["conversationAgent"], "omp", "{reply}");
        assert_eq!(row(spidair.worktree_id())["conversationAgent"], "spidair", "{reply}");
    }

    #[test]
    fn a_machine_device_is_refused_the_grant_methods_and_a_phone_is_not() {
        let dir = crate::bridge::testkit::sandbox("rpc-grant-kinds");
        let c = crate::bridge::testkit::ctx_with(vec![], &dir);
        let (conn, _rx) = conn();
        let key = "zo060cy2M+x7cMF4FKXHbs0CloUFDTRHRboFhw5YfVk=";
        let calls = [
            ("machines.grant", json!({ "label": "A" })),
            ("machines.accept", json!({ "name": "b", "endpoint": "ws://127.0.0.1:9", "deviceToken": "t", "publicKeyB64": key, "grantDeviceId": "g" })),
            ("machines.list", json!({})),
            ("machines.forget", json!({ "name": "b" })),
            ("devices.revoke", json!({ "deviceId": "x" })),
        ];
        for (method, params) in &calls {
            let reply = super::dispatch(&req("m", method, params.clone()), &c, &conn, Kind::Machine).unwrap();
            assert_eq!(reply["id"], "m");
            assert_eq!(reply["error"]["code"], "forbidden", "{method}: {reply}");
        }
        // The same requests from a phone are answered by their own outcomes.
        let granted = dispatch(&req("g", "machines.grant", json!({ "label": "A" })), &c, &conn).unwrap();
        assert_eq!(granted["ok"], true, "{granted}");
        let listed = dispatch(&req("l", "machines.list", json!({})), &c, &conn).unwrap();
        assert_eq!(listed["result"], json!({ "machines": [] }), "{listed}");
        let forgot = dispatch(&req("f", "machines.forget", json!({ "name": "b" })), &c, &conn).unwrap();
        assert_eq!(forgot["error"]["code"], "not_found", "{forgot}");
        let revoked = dispatch(&req("r", "devices.revoke", json!({ "deviceId": "x" })), &c, &conn).unwrap();
        assert_eq!(revoked["error"]["code"], "not_found", "{revoked}");
        let accepted = dispatch(&req("a", "machines.accept", json!({ "name": "b" })), &c, &conn).unwrap();
        assert_eq!(accepted["error"]["code"], "bad_request", "{accepted}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The fake herdr, with every `pane.list` after the first reporting `terminal` as waiting on a question.
    struct StopsOnAQuestion {
        inner: Arc<crate::bridge::testkit::FakeHerdr>,
        terminal: String,
        lists: std::sync::atomic::AtomicUsize,
    }

    impl Herdr for StopsOnAQuestion {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            if method == "pane.list" && self.lists.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                self.inner.set_status(&self.terminal, "blocked");
            }
            self.inner.call(method, params)
        }
    }

    #[test]
    fn a_question_asked_after_the_request_started_is_not_answered_by_the_prompt() {
        let c_ = conv("a", "/s/a.jsonl", "/work/a", 1.0);
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", &session_label(&c_), "/work/a", &["omp", "--resume", "/s/a.jsonl"]);
        let mut c = resuming_ctx(vec![c_], &herdr);
        c.herdr = Arc::new(StopsOnAQuestion { inner: herdr.clone(), terminal: pane.terminal_id.clone(), lists: Default::default() });
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "hello", "enter": true})), &c, &conn).unwrap();
        assert_eq!(reply["error"]["code"], "agent_waiting_on_prompt", "{reply}");
        assert!(herdr.sends().is_empty(), "{:?}", herdr.calls());
    }

    #[test]
    fn a_bare_command_reaches_another_agents_pane_without_the_engine() {
        // Without spidair on the PATH; where it is installed, this passes either way.
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "claude: a", "/work/a", &["claude"]);
        let c = resuming_ctx(vec![], &herdr);
        let (conn, _rx) = conn();
        let reply = dispatch(&req("s", "terminal.send", json!({"terminal": pane.terminal_id, "text": "/compact", "enter": true})), &c, &conn).unwrap();
        assert_ne!(reply["error"]["code"], "choices_unavailable", "{reply}");
    }

    /// The fake herdr, refusing every call while `down`.
    struct Unreachable {
        inner: Arc<crate::bridge::testkit::FakeHerdr>,
        down: std::sync::atomic::AtomicBool,
    }

    impl Herdr for Unreachable {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            if self.down.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("connection refused".into());
            }
            self.inner.call(method, params)
        }
    }

    #[test]
    fn a_herdr_that_cannot_be_asked_does_not_end_the_terminal_stream() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        let pane = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let flaky = Arc::new(Unreachable { inner: herdr.clone(), down: Default::default() });
        let mut c = crate::bridge::testkit::ctx_on(vec![], herdr.clone(), crate::bridge::start::Launch::default(), &crate::bridge::testkit::sandbox("stream-flaky"));
        c.herdr = flaky.clone();
        let (conn, mut rx) = conn();
        let _ = dispatch(&req("sub", "terminal.subscribe", json!({"terminal": pane.terminal_id, "client": {"id": "phone"}})), &c, &conn);
        std::thread::sleep(std::time::Duration::from_millis(500));
        flaky.down.store(true, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(900));
        flaky.down.store(false, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let channel = crate::bridge::e2ee::Channel::new(
            &crypto_box::SecretKey::from_slice(&[1u8; 32]).unwrap().public_key(),
            &crypto_box::SecretKey::from_slice(&[2u8; 32]).unwrap(),
        );
        while let Ok(tokio_tungstenite::tungstenite::Message::Text(text)) = rx.try_recv() {
            let frame: Value = serde_json::from_str(&channel.open(text.as_str()).unwrap()).unwrap();
            assert_ne!(frame["result"]["type"], "end", "{frame}");
        }
    }
}
