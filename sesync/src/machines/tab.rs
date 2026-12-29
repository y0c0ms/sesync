//! The Machines tab's data: every saved machine, the conversations its bridge listed (`worktree.ps`), the rows
//! the tab draws from them, and the command a herdr tab runs to attach to one. The network calls run on a worker
//! thread (`Worker`), so the TUI never waits on a machine (invariant 22). The rows and the command are plain
//! functions, tested without a terminal or a network.

use super::client;
use super::store::{self, Machine};
use crate::session_cols::display_safe;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// How long the tab waits between refreshes while it is shown. ctrl+r refreshes at once.
pub const EVERY: Duration = Duration::from_secs(5);
/// How long one machine may take to answer a refresh: connect, pair and list. A slow or absent machine shows as
/// unreachable; it never holds up the others.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// The longest tab label, in characters.
const LABEL_MAX: usize = 40;

/// One line of the tab: a machine's header, or one of its conversations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Machine { name: String, endpoint: String, status: Status },
    Conversation(Conversation),
}

/// Where a machine stands at its last refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// No refresh has answered yet.
    Loading,
    /// The last refresh failed, with the reason the client gave.
    Unreachable(String),
    /// The last refresh listed the machine's conversations.
    Listed,
    /// A machine the team registry knows, with the summary version it last pushed (`None`: not yet).
    Registered { reach: String, last_seen: u64, summary: Option<u64> },
}

/// A conversation on a machine, as its `worktree.ps` row describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub machine: String,
    pub worktree_id: String,
    pub title: String,
    /// The first open pane's state (`working`, `blocked`, `waiting` or `done`), or `closed` when no pane runs it.
    pub state: String,
    /// Whether a herdr pane on that machine runs the conversation.
    pub open: bool,
    pub harness: String,
    pub path: String,
}

/// The tab's rows: every saved machine in file order, each followed by the conversations its last answer listed. A
/// machine with no answer yet is `Loading`. One whose last refresh failed is `Unreachable` and lists nothing, so its
/// older conversations never pass for current ones.
pub fn rows(machines: &[Machine], answers: &BTreeMap<String, Result<Value, String>>) -> Vec<Row> {
    let mut out = Vec::new();
    for m in machines {
        let header = |status: Status| Row::Machine { name: m.name.clone(), endpoint: m.address().to_string(), status };
        match answers.get(&m.name) {
            None => out.push(header(Status::Loading)),
            Some(Err(why)) => out.push(header(Status::Unreachable(why.clone()))),
            Some(Ok(list)) => {
                out.push(header(Status::Listed));
                for row in list["worktrees"].as_array().into_iter().flatten() {
                    out.push(Row::Conversation(conversation(&m.name, row)));
                }
            }
        }
    }
    out
}

/// One `worktree.ps` row. Its state is the first open pane's; a conversation with no pane is `closed`.
fn conversation(machine: &str, row: &Value) -> Conversation {
    let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
    let (state, open) = match row["agents"].as_array().and_then(|agents| agents.first()) {
        Some(agent) => (agent["state"].as_str().unwrap_or("open").to_string(), true),
        None => ("closed".to_string(), false),
    };
    Conversation {
        machine: machine.to_string(),
        worktree_id: text("worktreeId"),
        title: text("displayName"),
        state,
        open,
        harness: text("conversationAgent"),
        path: text("path"),
    }
}

/// The machines the team registry knows that are not saved here, as headers. A registry row is the
/// only way an `outbound-only` machine appears: this machine never dialled it, so it has no saved
/// pairing. The summary version says whether it has pushed one; the tab never opens the sealed
/// record, so a missing summary is "no summary yet", not an error.
pub fn registry_rows(
    registry: &[sesync_protocol::registry::MachineRow],
    summaries: &BTreeMap<String, Option<u64>>,
    saved: &[Machine],
) -> Vec<Row> {
    let mut out = Vec::new();
    for row in registry {
        if saved.iter().any(|m| m.name == row.machine) {
            continue;
        }
        out.push(Row::Machine {
            name: row.machine.clone(),
            endpoint: row.direct_endpoint.clone(),
            status: Status::Registered {
                reach: row.reach.map(|r| r.to_string()).unwrap_or_else(|| "unknown".into()),
                last_seen: row.last_seen,
                summary: summaries.get(&row.machine).copied().flatten(),
            },
        });
    }
    out
}

/// The conversation rows in order: the rows the tab's cursor moves over.
pub fn conversations(rows: &[Row]) -> Vec<&Conversation> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Conversation(c) => Some(c),
            Row::Machine { .. } => None,
        })
        .collect()
}

/// The argument list of the command a herdr tab runs to show `worktree` on `machine`: this binary, `machine attach`,
/// and `--open` only for `o`, which may start a closed conversation there.
pub fn attach_argv(exe: &Path, machine: &str, worktree: &str, open: bool) -> Vec<String> {
    let mut argv = vec![exe.display().to_string(), "machine".into(), "attach".into(), machine.into(), worktree.into()];
    if open {
        argv.push("--open".into());
    }
    // The tab returns to the list when the attach ends, saying how, instead of leaving a shell.
    argv.push("--then-list".into());
    argv
}

/// The herdr tab a remote terminal opens in: `<machine> · <title>`, cut to [`LABEL_MAX`] characters.
pub fn tab_label(machine: &str, title: &str) -> String {
    let text: String = display_safe(&format!("{machine} · {title}")).chars().filter(|c| !c.is_control()).collect();
    if text.chars().count() <= LABEL_MAX {
        return text;
    }
    let cut: String = text.chars().take(LABEL_MAX - 1).collect();
    format!("{cut}…")
}

/// What the worker reports, in order: the saved machines it read, one answer per machine, the team
/// registry, one summary answer per registered machine, then `Done`.
pub enum Update {
    Saved(Result<Vec<Machine>, String>),
    Answer { name: String, result: Result<Value, String> },
    Registry(Result<Vec<sesync_protocol::registry::MachineRow>, String>),
    Summary { machine: String, version: Result<Option<u64>, String> },
    Done,
}

/// The thread that refreshes the tab. Each request reads the saved machines and asks all of them at once, each with
/// its own timeout, so one slow machine delays only its own answer.
pub struct Worker {
    asked: Sender<()>,
    answers: Receiver<Update>,
}

impl Worker {
    /// Start the thread. `machines_file` is `<config>/machines.json`; `config_dir`, when given, is
    /// where the team credential lives, so the registry and the summaries can be read too.
    pub fn start(machines_file: PathBuf, config_dir: Option<PathBuf>) -> Worker {
        let (asked, requests) = mpsc::channel::<()>();
        let (answer, answers) = mpsc::channel::<Update>();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            for () in requests {
                match (store::load(&machines_file), &runtime) {
                    (Ok(machines), Ok(runtime)) => {
                        let _ = answer.send(Update::Saved(Ok(machines.clone())));
                        runtime.block_on(futures_util::future::join_all(machines.iter().map(|m| {
                            let answer = answer.clone();
                            async move {
                                let result = fetch(m).await;
                                let _ = answer.send(Update::Answer { name: m.name.clone(), result });
                            }
                        })));
                    }
                    (Err(why), _) => {
                        let _ = answer.send(Update::Saved(Err(why)));
                    }
                    (Ok(_), Err(why)) => {
                        let _ = answer.send(Update::Saved(Err(format!("cannot start the network: {why}"))));
                    }
                }
                if let Some(dir) = &config_dir {
                    report_registry(dir, &answer);
                }
                let _ = answer.send(Update::Done);
            }
        });
        Worker { asked, answers }
    }

    /// Refresh every machine, on the worker's thread. Returns at once.
    pub fn request(&self) {
        let _ = self.asked.send(());
    }

    /// Everything the worker reported since the last call, without waiting.
    pub fn take(&self) -> Vec<Update> {
        self.answers.try_iter().collect()
    }
}

/// Read the team registry and each machine's summary version, on the worker's thread (the registry
/// client is blocking). No team configured is an empty registry, not an error: a machine that only
/// serves local clients has nothing there. The summary is only its version here; opening it needs
/// the team's trust root and this device's key and belongs to the client library, not the list.
fn report_registry(dir: &Path, answer: &Sender<Update>) {
    let settings = match crate::bridge::settings::load(&dir.join("bridge")) {
        Ok(s) => s,
        Err(e) => { let _ = answer.send(Update::Registry(Err(e))); return; }
    };
    let registry = match crate::machines::registry::TeamConfig::from_settings(dir, &settings) {
        Ok(Some(cfg)) => match crate::machines::registry::Registry::new(&cfg) {
            Ok(r) => r,
            Err(e) => { let _ = answer.send(Update::Registry(Err(e.describe()))); return; }
        },
        Ok(None) => { let _ = answer.send(Update::Registry(Ok(Vec::new()))); return; }
        Err(e) => { let _ = answer.send(Update::Registry(Err(e))); return; }
    };
    let rows = match registry.list() {
        Ok(rows) => rows,
        Err(e) => { let _ = answer.send(Update::Registry(Err(e.describe()))); return; }
    };
    let _ = answer.send(Update::Registry(Ok(rows.clone())));
    for row in rows {
        let version = registry.summary(&row.machine).map(|found| found.map(|(v, _)| v))
            .map_err(|e| e.describe());
        let _ = answer.send(Update::Summary { machine: row.machine, version });
    }
}

/// One machine's `worktree.ps` answer, or why it did not come within [`FETCH_TIMEOUT`].
async fn fetch(machine: &Machine) -> Result<Value, String> {
    let listing = async {
        let (mut writer, mut reader) = client::connect(machine).await?;
        client::call(&mut writer, &mut reader, "worktree.ps", json!({})).await
    };
    tokio::time::timeout(FETCH_TIMEOUT, listing)
        .await
        .map_err(|_| format!("{} did not answer within {}s", machine.name, FETCH_TIMEOUT.as_secs()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::herdr_open::{shell_line, PaneShell};

    fn machine(name: &str) -> Machine {
        Machine { name: name.into(), endpoint: format!("ws://{name}:6768"), device_token: "t".into(), public_key_b64: "k".into(), grant_device_id: None, local_endpoint: None, reach: None, saved_in: None }
    }

    #[test]
    fn a_conversation_shows_its_first_agents_state_and_one_with_no_pane_is_closed() {
        let list = json!({ "worktrees": [
            { "worktreeId": "omp::a", "displayName": "Main agent", "conversationAgent": "omp", "path": "/w/a",
              "agents": [{ "paneKey": "w1:p1", "state": "blocked" }, { "paneKey": "w1:p2", "state": "done" }] },
            { "worktreeId": "claude::b", "displayName": "Older", "conversationAgent": "claude", "path": "/w/b", "agents": [] },
        ]});
        let rows = rows(&[machine("local")], &BTreeMap::from([("local".to_string(), Ok(list))]));
        let conv = conversations(&rows);
        assert_eq!(conv.len(), 2, "every conversation has a row, open or closed");
        assert_eq!((conv[0].state.as_str(), conv[0].open), ("blocked", true), "the first pane's state wins");
        assert_eq!((conv[1].state.as_str(), conv[1].open), ("closed", false));
        assert_eq!((conv[0].worktree_id.as_str(), conv[0].harness.as_str()), ("omp::a", "omp"));
        assert_eq!((conv[1].title.as_str(), conv[1].path.as_str()), ("Older", "/w/b"));
    }

    #[test]
    fn a_machine_that_did_not_answer_lists_nothing_and_says_why_while_the_others_still_list() {
        let list = json!({ "worktrees": [{ "worktreeId": "omp::a", "displayName": "Main agent", "agents": [] }] });
        let answers = BTreeMap::from([
            ("work-pc".to_string(), Err("work-pc did not answer within 8s".to_string())),
            ("local".to_string(), Ok(list)),
        ]);
        let rows = rows(&[machine("work-pc"), machine("local"), machine("late")], &answers);
        assert_eq!(rows.len(), 4, "three headers and one conversation, in file order: {rows:?}");
        assert_eq!(
            rows[0],
            Row::Machine { name: "work-pc".into(), endpoint: "ws://work-pc:6768".into(), status: Status::Unreachable("work-pc did not answer within 8s".into()) }
        );
        assert!(matches!(&rows[1], Row::Machine { name, status: Status::Listed, .. } if name == "local"));
        assert!(matches!(&rows[2], Row::Conversation(c) if c.worktree_id == "omp::a"));
        assert!(matches!(rows[3], Row::Machine { ref name, status: Status::Loading, .. } if name == "late"));
    }

    #[test]
    fn tui_rows_come_from_the_registry_and_the_summary() {
        use sesync_protocol::registry::{MachineRow, Reach};
        let row = |machine: &str, reach: Reach| MachineRow {
            machine: machine.into(), name: machine.into(), reach: Some(reach), last_seen: 1_767_225_601,
            direct_endpoint: String::new(), ..Default::default()
        };
        let registry = vec![row("laptop-b", Reach::OutboundOnly), row("desktop-a", Reach::TwoWay)];
        let summaries = BTreeMap::from([("laptop-b".to_string(), Some(41u64))]);
        let saved: Vec<Machine> = Vec::new();
        let rows = registry_rows(&registry, &summaries, &saved);
        assert_eq!(rows.len(), 2, "both machines render: {rows:?}");
        match (&rows[0], &rows[1]) {
            (Row::Machine { name: a, status: Status::Registered { reach, summary, .. }, .. },
             Row::Machine { name: b, status: Status::Registered { summary: none, .. }, .. }) => {
                assert_eq!((a.as_str(), reach.as_str(), *summary), ("laptop-b", "outbound-only", Some(41)));
                assert_eq!((b.as_str(), *none), ("desktop-a", None), "the second says it has no summary yet");
            }
            other => panic!("two registry headers expected: {other:?}"),
        }
        // A machine saved here keeps its dialable row, not a second header.
        let saved = vec![machine("desktop-a")];
        let rows = registry_rows(&registry, &summaries, &saved);
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0], Row::Machine { name, .. } if name == "laptop-b"));
    }

    #[test]
    fn enter_and_o_run_the_same_attach_and_o_adds_open_quoted_for_the_pane_shell() {
        let exe = Path::new("/home/u/my tools/sesync");
        let enter = shell_line(&attach_argv(exe, "local", "omp::a b", false), PaneShell::Posix).unwrap();
        let open = shell_line(&attach_argv(exe, "local", "omp::a b", true), PaneShell::Posix).unwrap();
        assert_eq!(enter, "'/home/u/my tools/sesync' machine attach local 'omp::a b' --then-list");
        assert_eq!(open, "'/home/u/my tools/sesync' machine attach local 'omp::a b' --open --then-list");
        let ps = shell_line(&attach_argv(exe, "local", "omp::a b", false), PaneShell::PowerShell).unwrap();
        assert_eq!(ps, "& '/home/u/my tools/sesync' 'machine' 'attach' 'local' 'omp::a b' '--then-list'", "PowerShell calls the program with &, each argument quoted");
    }
}
