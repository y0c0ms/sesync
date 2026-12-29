//! The session actions a phone's swipe menu on a machine's session rows sends (the wire shapes are in
//! `session-actions-protocol.md`; the capability is `SESSION_ACTIONS_CAPABILITY`, rpc.rs):
//!   * `session.pane.close {terminal | worktreeId}`: closes the herdr tab of a session that is open;
//!   * `session.resume {conversationId, harness, mode}`: opens the conversation in a herdr pane, through the terminal
//!     resume path (`session.tabs.createTerminal`, start.rs);
//!   * `session.delete {conversationId, confirmTitle, hard?}`: removes a closed session, archiving it first by default;
//!   * `session.mirror.get {conversationId}` and `session.mirror.setTargets {conversationId, targets}`: the harnesses a
//!     session is mirrored into, the same choice the TUI's "Mirror to harness" records (`State::choose_targets`).
//!
//!   * `session.rename {worktree, terminal?, title}`: another title for a conversation, or a name for a shell's pane.
//!
//! A paired computer may close and rename; rpc.rs refuses it the others, which only a phone may call.

use super::catalog::{Conversation, RemoveError};
use super::herdr;
use super::rpc::{self, Ctx, Failure};
use super::start;
use super::terminals;
use crate::harness;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::OsStr;

/// The views `session.resume` names. Both open the same pane; the mode tells the phone which view to show.
const RESUME_MODES: [&str; 2] = ["chat", "terminal"];

/// `session.pane.close {terminal}` or `{worktreeId}`: closes the herdr tab of the pane the handle names, or of each
/// pane the worktree's conversation runs. A process still running in the tab stops with it. `not_open` when no such
/// pane is open now.
pub fn pane_close(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let tabs: BTreeSet<String> = if let Some(handle) =
        params["terminal"].as_str().filter(|h| !h.is_empty())
    {
        let panes = herdr::list_panes(ctx.herdr.as_ref()).map_err(|m| ("herdr_unavailable", m))?;
        panes
            .into_iter()
            .filter(|p| p.terminal_id == handle)
            .map(|p| p.tab_id)
            .collect()
    } else {
        let selector = params["worktreeId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(("bad_request", "missing terminal or worktreeId".to_string()))?;
        let (_place, panes) = rpc::resolve(ctx, terminals::worktree_from_selector(selector))?;
        panes.into_iter().map(|r| r.pane.tab_id).collect()
    };
    if tabs.is_empty() {
        return Err(("not_open", "that session is not open in herdr".to_string()));
    }
    for tab in &tabs {
        ctx.herdr
            .call("tab.close", json!({ "tab_id": tab }))
            .map_err(|m| ("herdr_unavailable", m))?;
    }
    Ok(json!({ "closed": true, "tabIds": tabs.into_iter().collect::<Vec<_>>() }))
}

/// `session.rename {worktree, terminal?, title}`: a conversation gets the title in its own source, as the TUI's rename
/// gives it, and its herdr tab follows, if that has the label sesync gave it. A pane that runs no conversation (a shell)
/// gets the name as herdr's label for the pane. `note` says when a name shows only later.
pub fn rename(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let title = crate::manage::validate_title(params["title"].as_str().unwrap_or("")).map_err(|m| ("bad_request", m))?;
    let selector = params["worktree"].as_str().filter(|s| !s.is_empty()).ok_or(("bad_request", "missing worktree".to_string()))?;
    let worktree = terminals::worktree_from_selector(selector);
    let conversations = ctx.catalog.conversations().map_err(|m| ("unavailable", m))?;
    if let Some(conv) = conversations.iter().find(|c| c.worktree_id() == worktree) {
        // The title is written into the source, which a program at work is writing to.
        let panes = terminals::running_panes(ctx.herdr.as_ref(), &conversations).unwrap_or_default();
        if terminals::panes_of(&panes, conv).iter().any(|r| r.pane.agent_status == "working") {
            return Err(("busy", "it is working; rename it when it has finished".to_string()));
        }
        let (title, note) = ctx.catalog.rename_session(conv, &title, &ctx.locks).map_err(|m| ("rename_refused", m))?;
        relabel_tabs(ctx, &conversations, conv, &title);
        return Ok(json!({ "title": title, "note": note }));
    }
    let handle = params["terminal"].as_str().filter(|h| !h.is_empty()).ok_or(("worktree_not_found", format!("no worktree {worktree}")))?;
    let panes = herdr::list_panes(ctx.herdr.as_ref()).map_err(|m| ("herdr_unavailable", m))?;
    let pane = panes.iter().find(|p| p.terminal_id == handle).ok_or(("not_open", "that session is not open in herdr".to_string()))?;
    ctx.herdr
        .call("pane.rename", json!({ "pane_id": pane.pane_id, "label": title }))
        .map_err(|m| ("herdr_unavailable", m))?;
    Ok(json!({ "title": title, "note": Value::Null }))
}

/// Best effort: the tabs that carry the conversation's old label get the new one. One the user named keeps his name.
fn relabel_tabs(ctx: &Ctx, conversations: &[Conversation], conv: &Conversation, title: &str) {
    let h = ctx.herdr.as_ref();
    let (Ok(panes), Ok(labels)) = (terminals::running_panes(h, conversations), herdr::tab_labels(h)) else { return };
    let (old, new) = (terminals::label(conv), terminals::label(&Conversation { title: title.to_string(), ..conv.clone() }));
    let tabs: BTreeSet<&str> = terminals::panes_of(&panes, conv).iter().map(|r| r.pane.tab_id.as_str()).collect();
    for tab in tabs.into_iter().filter(|tab| labels.get(*tab) == Some(&old)) {
        let _ = h.call("tab.rename", json!({ "tab_id": tab, "label": new }));
    }
}

/// `session.resume {conversationId, harness, mode, clientMutationId?}`: opens the conversation in a herdr pane, or
/// focuses the pane that already runs it, as `session.tabs.createTerminal` does for a conversation. The reply names
/// the pane's terminal handle.
pub fn resume(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    resume_on(params, ctx, &start::path_var())
}

/// `resume`, with the agent programs looked up on `path` rather than this process's `PATH`.
fn resume_on(params: &Value, ctx: &Ctx, path: &OsStr) -> Result<Value, Failure> {
    let mode = params["mode"].as_str().unwrap_or("");
    if !RESUME_MODES.contains(&mode) {
        return Err(("bad_request", "mode must be chat or terminal".to_string()));
    }
    let conversations = ctx
        .catalog
        .conversations()
        .map_err(|m| ("unavailable", m))?;
    let conv = find_conversation(&conversations, params)?;
    let harness = params["harness"]
        .as_str()
        .filter(|h| !h.is_empty())
        .ok_or(("bad_request", "missing harness".to_string()))?;
    if harness != conv.harness {
        return Err((
            "bad_request",
            format!(
                "this conversation is a {} session, not {harness}",
                conv.harness
            ),
        ));
    }
    let mut create = json!({ "worktree": conv.worktree_id() });
    if let Some(key) = params["clientMutationId"]
        .as_str()
        .filter(|k| !k.is_empty())
    {
        create["clientMutationId"] = json!(key);
    }
    let reply = start::create_terminal_tab_on(&create, ctx, path)?;
    let handle = reply["tab"]["terminal"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    Ok(json!({ "worktreeId": conv.worktree_id(), "handle": handle, "mode": mode }))
}

/// `session.delete {conversationId, confirmTitle, hard?}`: removes a closed session's file. By default a verified copy
/// of it is archived first, under the state's archive folder, and nothing is removed if that copy fails; `hard: true`
/// removes it with no archive. Refused: a session open in a herdr pane or running in another local process (`conflict`;
/// processes are read on Linux only, elsewhere herdr's panes are all this machine can see), one another holder has
/// (`locked`), and one whose title is not `confirmTitle` (`confirm_mismatch`). The title is checked here, so a stray
/// call cannot delete.
pub fn delete(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let conversations = ctx
        .catalog
        .conversations()
        .map_err(|m| ("unavailable", m))?;
    let conv = find_conversation(&conversations, params)?;
    let confirm = params["confirmTitle"]
        .as_str()
        .ok_or(("bad_request", "missing confirmTitle".to_string()))?;
    if confirm != conv.title {
        return Err((
            "confirm_mismatch",
            "confirmTitle is not the session's title; nothing was deleted".to_string(),
        ));
    }
    if session_open(ctx, &conversations, conv)? {
        return Err((
            "conflict",
            "that session is open in herdr; close its pane first".to_string(),
        ));
    }
    // An idle agent holds no claim, so one started in a plain terminal, tmux or ssh is found by its command line.
    if let Some(pid) = conv.idents.iter().find_map(|ident| herdr::agent_running(ident)) {
        return Err((
            "conflict",
            format!("that session is running (pid {pid}) outside a herdr tab; quit it first"),
        ));
    }
    let hard = params["hard"].as_bool() == Some(true);
    let removal = ctx
        .catalog
        .remove_session(conv, !hard, &ctx.locks)
        .map_err(|e| match e {
            RemoveError::Locked(message) => ("locked", message),
            RemoveError::Refused(message) => ("delete_refused", message),
        })?;
    // The converted copies of its chat hold the whole conversation too.
    super::transcript::forget(&ctx.dir, conv);
    eprintln!(
        "bridge: session.delete {} {}",
        conv.conversation_id(),
        if hard { "hard" } else { "archived" }
    );
    Ok(json!({
        "deleted": true,
        "archivedTo": removal.archived_to.map(|dir| dir.display().to_string()),
        "removed": removal.removed,
    }))
}

/// `session.mirror.get {conversationId}`: `targets` are the harnesses this machine can mirror the session into (the
/// installed ones, its own harness left out), and `chosen` the ones its mirror choice names.
pub fn mirror_get(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let conversations = ctx
        .catalog
        .conversations()
        .map_err(|m| ("unavailable", m))?;
    let conv = find_conversation(&conversations, params)?;
    let targets = mirror_targets(ctx, conv);
    let chosen = ctx
        .catalog
        .chosen_targets(conv)
        .map_err(|m| ("unavailable", m))?;
    let chosen: Vec<&String> = targets.iter().filter(|t| chosen.contains(*t)).collect();
    Ok(json!({
        "conversationId": conv.conversation_id(),
        "harness": conv.harness,
        "targets": targets,
        "chosen": chosen,
    }))
}

/// `session.mirror.setTargets {conversationId, targets}`: records the harnesses the session is mirrored into. The
/// daemon writes and removes the copies on its next pass, as it does for a choice made in the TUI. An empty list
/// clears the choice. Refused: a harness this machine does not know (`bad_request`), the session's own harness
/// (`bad_request`), and a harness that is not installed here (`unsupported_target`).
pub fn mirror_set_targets(params: &Value, ctx: &Ctx) -> Result<Value, Failure> {
    let conversations = ctx
        .catalog
        .conversations()
        .map_err(|m| ("unavailable", m))?;
    let conv = find_conversation(&conversations, params)?;
    let requested = params["targets"].as_array().ok_or((
        "bad_request",
        "targets must be a list of harness ids".to_string(),
    ))?;
    let offered = mirror_targets(ctx, conv);
    let mut chosen = BTreeSet::new();
    for value in requested {
        let id = value.as_str().ok_or((
            "bad_request",
            "targets must be a list of harness ids".to_string(),
        ))?;
        if !harness::ALL.iter().any(|h| h.id() == id) {
            return Err(("bad_request", format!("no harness named '{id}'")));
        }
        if id == conv.harness {
            return Err((
                "bad_request",
                format!("a {} session is not mirrored into {id}", conv.harness),
            ));
        }
        if !offered.iter().any(|t| t == id) {
            return Err((
                "unsupported_target",
                format!("{id} is not installed on this machine"),
            ));
        }
        chosen.insert(id.to_string());
    }
    let chosen: Vec<String> = chosen.into_iter().collect();
    ctx.catalog
        .set_chosen_targets(conv, &chosen)
        .map_err(|m| ("unavailable", m))?;
    Ok(json!({ "conversationId": conv.conversation_id(), "chosen": chosen }))
}

/// The conversation a request's `conversationId` names, from the listing it was given.
fn find_conversation<'a>(
    conversations: &'a [Conversation],
    params: &Value,
) -> Result<&'a Conversation, Failure> {
    let id = params["conversationId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(("bad_request", "missing conversationId".to_string()))?;
    conversations
        .iter()
        .find(|c| c.conversation_id() == id)
        .ok_or_else(|| ("not_found", format!("no conversation {id} on this machine")))
}

/// Whether herdr lists a pane running `conv`. herdr unreachable is an error, not "closed": a session is not called
/// closed when herdr cannot say.
fn session_open(
    ctx: &Ctx,
    conversations: &[Conversation],
    conv: &Conversation,
) -> Result<bool, Failure> {
    let panes = terminals::running_panes(ctx.herdr.as_ref(), conversations)
        .map_err(|m| ("herdr_unavailable", m))?;
    Ok(!terminals::panes_of(&panes, conv).is_empty())
}

/// The harnesses a session can be mirrored into here: the installed ones, its own harness left out (the TUI's picker).
fn mirror_targets(ctx: &Ctx, conv: &Conversation) -> Vec<String> {
    ctx.catalog
        .installed_targets()
        .into_iter()
        .filter(|t| *t != conv.harness)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::catalog::{Catalog, SessionRemoval, StateCatalog};
    use crate::bridge::herdr::Herdr;
    use crate::bridge::start::Launch;
    use crate::bridge::testkit::{self, FakeHerdr};
    use crate::bridge::turns::LockTools;
    use crate::harness::Locations;
    use crate::manage::Roots;
    use crate::state::State;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    /// Lists the conversations it was given, and keeps every change in a real `StateCatalog`.
    struct Stored {
        listed: Vec<Conversation>,
        store: StateCatalog,
    }

    impl Catalog for Stored {
        fn conversations(&self) -> Result<Vec<Conversation>, String> {
            Ok(self.listed.clone())
        }

        fn installed_targets(&self) -> Vec<String> {
            self.store.installed_targets()
        }

        fn chosen_targets(&self, conv: &Conversation) -> Result<BTreeSet<String>, String> {
            self.store.chosen_targets(conv)
        }

        fn set_chosen_targets(
            &self,
            conv: &Conversation,
            targets: &[String],
        ) -> Result<(), String> {
            self.store.set_chosen_targets(conv, targets)
        }

        fn remove_session(
            &self,
            conv: &Conversation,
            archive: bool,
            locks: &LockTools,
        ) -> Result<SessionRemoval, RemoveError> {
            self.store.remove_session(conv, archive, locks)
        }

        fn rename_session(&self, conv: &Conversation, title: &str, locks: &LockTools) -> Result<(String, Option<String>), String> {
            self.store.rename_session(conv, title, locks)
        }
    }

    /// A scratch directory holding one omp session file (titled "fix login") and the state file beside it.
    struct Fixture {
        dir: PathBuf,
        proj: PathBuf,
        conv: Conversation,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let dir = testkit::sandbox(name);
            let proj = dir.join("proj");
            fs::create_dir_all(&proj).unwrap();
            let file = dir.join("omp").join("sessions").join("2024_login.jsonl");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(
                &file,
                format!(
                    "{}\n",
                    json!({ "type": "session", "cwd": proj.display().to_string() })
                ),
            )
            .unwrap();
            let conv = Conversation {
                harness: "omp".into(),
                key: file.display().to_string(),
                title: "fix login".into(),
                dir: proj.display().to_string(),
                updated: 1.0,
                idents: vec![file.display().to_string()],
            };
            Fixture { dir, proj, conv }
        }

        fn file(&self) -> PathBuf {
            PathBuf::from(&self.conv.key)
        }

        fn id(&self) -> Value {
            json!(self.conv.conversation_id())
        }

        /// A context that lists this fixture's conversation and keeps its changes under the fixture's directory.
        fn ctx(&self, herdr: Arc<dyn Herdr>, launch: Launch) -> Ctx {
            let mut ctx = testkit::ctx_on(vec![], herdr, launch, &self.dir);
            ctx.catalog = Arc::new(Stored {
                listed: vec![self.conv.clone()],
                store: StateCatalog::new(
                    Roots::under(&self.dir, self.dir.join("sesync-conv")),
                    self.dir.join("state.json"),
                ),
            });
            ctx
        }

        /// The session as herdr lists it while open: an omp pane running its file.
        fn open_in(&self, herdr: &FakeHerdr) -> crate::bridge::testkit::FakePane {
            herdr.open_tab(
                "w-main",
                "omp: fix login",
                &self.proj.display().to_string(),
                &["omp", "--resume", &self.conv.key],
            )
        }

        fn archive_dir(&self) -> PathBuf {
            self.dir.join("archive")
        }
    }

    fn code(reply: Result<Value, Failure>) -> &'static str {
        reply.expect_err("refused").0
    }

    #[test]
    fn closing_an_open_session_closes_its_tab_and_a_closed_one_is_not_open() {
        let f = Fixture::new("pane-close");
        let herdr = FakeHerdr::new();
        let pane = f.open_in(&herdr);
        let ctx = f.ctx(herdr.clone(), Launch::default());
        let closed = pane_close(&json!({ "worktreeId": f.conv.worktree_id() }), &ctx).unwrap();
        assert_eq!(closed["closed"], true);
        assert_eq!(closed["tabIds"], json!([pane.tab_id]));
        assert!(herdr.panes().is_empty(), "the tab is closed");
        assert!(herdr.calls().contains(&"tab.close".to_string()));
        assert_eq!(
            code(pane_close(
                &json!({ "worktreeId": f.conv.worktree_id() }),
                &ctx
            )),
            "not_open"
        );
    }

    #[test]
    fn a_shell_gets_its_name_in_herdr_and_a_conversation_at_work_keeps_its_own() {
        let f = Fixture::new("rename");
        let herdr = FakeHerdr::new();
        let session = f.open_in(&herdr);
        let shell = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let ctx = f.ctx(herdr.clone(), Launch::default());
        let named = rename(&json!({ "worktree": "id:elsewhere", "terminal": shell.terminal_id, "title": " Logs " }), &ctx).unwrap();
        assert_eq!(named["title"], "Logs");
        assert_eq!(herdr.pane_of(&shell.terminal_id).unwrap().name.as_deref(), Some("Logs"));
        herdr.set_status(&session.terminal_id, "working");
        let conversation = |title: &str| json!({ "worktree": format!("id:{}", f.conv.worktree_id()), "terminal": session.terminal_id, "title": title });
        assert_eq!(code(rename(&conversation("Other"), &ctx)), "busy", "its program is writing to the file");
        assert_eq!(code(rename(&conversation("  "), &ctx)), "bad_request");
        assert_eq!(code(rename(&json!({ "worktree": "id:elsewhere", "title": "x" }), &ctx)), "worktree_not_found");
        assert_eq!(code(rename(&json!({ "worktree": "id:elsewhere", "terminal": "gone", "title": "x" }), &ctx)), "not_open");
        assert_eq!(herdr.pane_of(&session.terminal_id).unwrap().label, "omp: fix login");
    }

    #[cfg(unix)]
    #[test]
    fn a_conversation_gets_its_title_in_its_file_and_its_tab_follows() {
        let f = Fixture::new("rename-conversation");
        let herdr = FakeHerdr::new();
        let session = f.open_in(&herdr);
        let mut ctx = f.ctx(herdr.clone(), Launch::default());
        // A lock tool that grants every claim.
        ctx.locks.sesync_lock = "/bin/true".into();
        let asked = json!({ "worktree": f.conv.worktree_id(), "title": "Fix the login page" });
        assert_eq!(rename(&asked, &ctx).unwrap()["title"], "Fix the login page");
        assert!(fs::read_to_string(&f.conv.key).unwrap().contains("Fix the login page"));
        assert_eq!(herdr.pane_of(&session.terminal_id).unwrap().label, "omp: Fix the login page");
    }

    #[test]
    fn closing_a_pane_by_its_handle_closes_that_tab_only() {
        let f = Fixture::new("pane-close-handle");
        let herdr = FakeHerdr::new();
        let session = f.open_in(&herdr);
        let shell = herdr.open_tab("w-main", "terminal: a", "/work/a", &[]);
        let ctx = f.ctx(herdr.clone(), Launch::default());
        let closed = pane_close(&json!({ "terminal": shell.terminal_id }), &ctx).unwrap();
        assert_eq!(closed["tabIds"], json!([shell.tab_id]));
        let left: Vec<String> = herdr.panes().into_iter().map(|p| p.terminal_id).collect();
        assert_eq!(left, [session.terminal_id], "the session's pane stays open");
        assert_eq!(
            code(pane_close(&json!({ "terminal": shell.terminal_id }), &ctx)),
            "not_open"
        );
        assert_eq!(code(pane_close(&json!({}), &ctx)), "bad_request");
    }

    #[test]
    fn resume_opens_a_chat_or_terminal_view_on_the_same_pane_and_returns_its_handle() {
        let f = Fixture::new("resume");
        let herdr = FakeHerdr::new();
        let launch = testkit::resume_launch(
            &herdr,
            Locations::default(),
            f.dir.join("home"),
            Duration::from_secs(1),
        );
        let ctx = f.ctx(herdr.clone(), launch);
        let path = testkit::path_with(&f.dir.join("bin"), &["omp"]);
        let request =
            |mode: &str| json!({ "conversationId": f.id(), "harness": "omp", "mode": mode });
        let chat = resume_on(&request("chat"), &ctx, &path).unwrap();
        assert_eq!(chat["mode"], "chat");
        assert_eq!(chat["worktreeId"], f.conv.worktree_id().as_str());
        let handle = chat["handle"].as_str().unwrap().to_string();
        assert_eq!(herdr.panes().len(), 1);
        assert_eq!(
            herdr.panes()[0].terminal_id,
            handle,
            "the handle is the pane the session runs in"
        );
        let terminal = resume_on(&request("terminal"), &ctx, &path).unwrap();
        assert_eq!(terminal["mode"], "terminal");
        assert_eq!(
            terminal["handle"],
            handle.as_str(),
            "an open session is focused, not opened again"
        );
        assert_eq!(herdr.panes().len(), 1);
    }

    #[test]
    fn resume_refuses_an_unknown_mode_a_wrong_harness_or_an_unlisted_conversation() {
        let f = Fixture::new("resume-refused");
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let path = testkit::path_with(&f.dir.join("bin"), &["omp"]);
        let bad_mode = json!({ "conversationId": f.id(), "harness": "omp", "mode": "split" });
        assert_eq!(code(resume_on(&bad_mode, &ctx, &path)), "bad_request");
        let wrong_harness =
            json!({ "conversationId": f.id(), "harness": "claude", "mode": "chat" });
        assert_eq!(code(resume_on(&wrong_harness, &ctx, &path)), "bad_request");
        let unknown = json!({ "conversationId": "conv-nope", "harness": "omp", "mode": "chat" });
        assert_eq!(code(resume_on(&unknown, &ctx, &path)), "not_found");
    }

    #[test]
    fn delete_is_refused_while_the_session_is_open_and_nothing_is_removed() {
        let f = Fixture::new("delete-open");
        let herdr = FakeHerdr::new();
        f.open_in(&herdr);
        let ctx = f.ctx(herdr, Launch::default());
        let request = json!({ "conversationId": f.id(), "confirmTitle": "fix login" });
        assert_eq!(code(delete(&request, &ctx)), "conflict");
        assert!(f.file().exists(), "the open session's file stays");
        assert!(!f.archive_dir().exists(), "nothing is archived either");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delete_is_refused_while_an_agent_runs_the_session_outside_herdr() {
        let f = Fixture::new("delete-outside");
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let ident = f.conv.idents[0].clone();
        // A stand-in agent in a plain terminal: idle, so it holds no claim. `read` waits without a child process.
        let mut agent = std::process::Command::new("sh")
            .args(["-c", "read line", "sh", "--resume", &ident])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while herdr::agent_running(&ident).is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let request = json!({ "conversationId": f.id(), "confirmTitle": "fix login", "hard": true });
        let refused = delete(&request, &ctx);
        let kept = f.file().exists();
        agent.kill().unwrap();
        agent.wait().unwrap();
        assert_eq!(code(refused), "conflict");
        assert!(kept, "the file is not taken from under a running agent");
        assert_eq!(delete(&request, &ctx).unwrap()["deleted"], true, "once it ends, the session can go");
    }

    #[test]
    fn delete_is_refused_on_a_wrong_or_missing_title_and_nothing_is_removed() {
        let f = Fixture::new("delete-title");
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let wrong = json!({ "conversationId": f.id(), "confirmTitle": "fix logn" });
        assert_eq!(code(delete(&wrong, &ctx)), "confirm_mismatch");
        let missing = json!({ "conversationId": f.id() });
        assert_eq!(code(delete(&missing, &ctx)), "bad_request");
        assert!(f.file().exists());
    }

    #[test]
    fn delete_archives_the_session_first_by_default_and_hard_skips_the_archive() {
        let f = Fixture::new("delete-archive");
        let original = fs::read(f.file()).unwrap();
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let reply = delete(
            &json!({ "conversationId": f.id(), "confirmTitle": "fix login" }),
            &ctx,
        )
        .unwrap();
        assert_eq!(reply["deleted"], true);
        assert!(!f.file().exists(), "the session is removed");
        let folder = PathBuf::from(reply["archivedTo"].as_str().expect("archived by default"));
        let copies: Vec<PathBuf> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(
            crate::archive_store::read_session(&copies[0]).unwrap(),
            original,
            "the archived copy is the session as it was"
        );

        let hard = Fixture::new("delete-hard");
        let ctx = hard.ctx(FakeHerdr::new(), Launch::default());
        let reply = delete(
            &json!({ "conversationId": hard.id(), "confirmTitle": "fix login", "hard": true }),
            &ctx,
        )
        .unwrap();
        assert_eq!(reply["deleted"], true);
        assert!(
            reply["archivedTo"].is_null(),
            "hard removes with no archive"
        );
        assert!(!hard.file().exists());
        assert!(!hard.archive_dir().exists());
    }

    #[test]
    fn mirror_targets_are_the_installed_harnesses_and_the_choice_is_the_tuis() {
        let f = Fixture::new("mirror");
        fs::create_dir_all(f.dir.join("claude")).unwrap();
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let got = mirror_get(&json!({ "conversationId": f.id() }), &ctx).unwrap();
        let targets = got["targets"].as_array().unwrap();
        assert!(
            targets.contains(&json!("claude")),
            "the installed harness is offered: {targets:?}"
        );
        assert!(
            !targets.contains(&json!("omp")),
            "the session's own harness is not"
        );
        assert_eq!(got["chosen"], json!([]));

        let set = mirror_set_targets(
            &json!({ "conversationId": f.id(), "targets": ["claude"] }),
            &ctx,
        )
        .unwrap();
        assert_eq!(set["chosen"], json!(["claude"]));
        let saved = State::load(&f.dir.join("state.json")).unwrap();
        assert_eq!(
            saved.sources[&f.conv.key].chosen_targets,
            BTreeSet::from(["claude".to_string()])
        );
        assert_eq!(
            mirror_get(&json!({ "conversationId": f.id() }), &ctx).unwrap()["chosen"],
            json!(["claude"])
        );

        // A choice the TUI saved (`State::choose_targets` then `save_user`) reads back the same way.
        let mut tui = State::load(&f.dir.join("state.json")).unwrap();
        tui.choose_targets(&f.conv.harness, &f.conv.key, &[]);
        tui.save_user(&f.dir.join("state.json")).unwrap();
        assert_eq!(
            mirror_get(&json!({ "conversationId": f.id() }), &ctx).unwrap()["chosen"],
            json!([])
        );

        let cleared =
            mirror_set_targets(&json!({ "conversationId": f.id(), "targets": [] }), &ctx).unwrap();
        assert_eq!(cleared["chosen"], json!([]));
    }

    #[test]
    fn mirror_targets_refuse_the_own_harness_an_unknown_one_and_one_not_installed() {
        let f = Fixture::new("mirror-refused");
        fs::create_dir_all(f.dir.join("claude")).unwrap();
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let id = f.id();
        assert_eq!(
            code(mirror_set_targets(
                &json!({ "conversationId": id, "targets": ["omp"] }),
                &ctx
            )),
            "bad_request"
        );
        assert_eq!(
            code(mirror_set_targets(
                &json!({ "conversationId": id, "targets": ["gemini"] }),
                &ctx
            )),
            "bad_request"
        );
        assert_eq!(
            code(mirror_set_targets(
                &json!({ "conversationId": id, "targets": ["pi"] }),
                &ctx
            )),
            "unsupported_target"
        );
        assert_eq!(
            code(mirror_set_targets(
                &json!({ "conversationId": id, "targets": "claude" }),
                &ctx
            )),
            "bad_request"
        );
        let saved = State::load(&f.dir.join("state.json")).unwrap();
        assert!(saved.sources.is_empty(), "a refused choice records nothing");
    }

    #[test]
    fn delete_removes_the_converted_copies_of_the_chat() {
        let f = Fixture::new("delete-copies");
        let ctx = f.ctx(FakeHerdr::new(), Launch::default());
        let transcripts = ctx.dir.join("transcripts");
        fs::create_dir_all(&transcripts).unwrap();
        let copy = transcripts.join(format!("{}-0011223344556677.jsonl", f.conv.conversation_id()));
        fs::write(&copy, "the whole chat").unwrap();
        delete(&json!({ "conversationId": f.id(), "confirmTitle": "fix login", "hard": true }), &ctx).unwrap();
        assert!(!copy.exists());
    }
}
