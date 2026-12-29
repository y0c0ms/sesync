//! The Machines tab: every saved machine and the conversations its bridge lists. The caller's worker refreshes them
//! while the tab is shown (`machines::tab::Worker`), and Enter or `o` opens one of them in a new herdr tab running
//! `sesync machine attach`.

use super::{App, View};
use crate::herdr_open::{self, PaneShell};
use crate::machines::queue::{self, QueueArgs};
use crate::machines::store::Machine;
use crate::machines::tab::{self, Conversation, Row, Update};
use crate::session_cols::display_safe;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

/// The Machines tab's state. Its rows come from `saved` and `answers`; the cursor counts conversation rows only.
#[derive(Default)]
pub struct MachinesTab {
    /// The saved machines, as the last refresh read them.
    saved: Vec<Machine>,
    /// Why the saved machines could not be read, when they could not.
    saved_error: Option<String>,
    /// Each machine's last answer: its `worktree.ps` result, or why it did not answer.
    answers: BTreeMap<String, Result<Value, String>>,
    /// The team registry's machines, as the last refresh read them (empty without a team).
    registry: Vec<sesync_protocol::registry::MachineRow>,
    /// Why the registry could not be read, when it could not.
    registry_error: Option<String>,
    /// Each registered machine's summary version, or why it could not be read.
    summaries: BTreeMap<String, Option<u64>>,
    /// The cursor over the conversation rows.
    index: usize,
    /// The config directory of this run. Attach tabs are given it as `SESYNC_CONFIG_DIR`, since herdr starts a tab
    /// with its own environment.
    config_dir: Option<PathBuf>,
    /// A refresh is in flight on the worker.
    busy: bool,
    /// When the last refresh was asked for.
    asked: Option<Instant>,
    /// ctrl+r asked for a refresh now.
    refresh_now: bool,
    /// An attach waiting for the caller to run it (see [`App::run_pending_attach`]).
    pending: Option<PendingAttach>,
    /// The prompt being typed for a machine (`Mode::QueuePrompt`).
    prompt: Option<PromptDraft>,
    /// The answer of a prompt being queued, which runs on its own thread; applied between frames.
    queued: Option<Receiver<Result<String, String>>>,
}

/// The prompt being typed: the machine it goes to, the conversation the row names, and the text so far.
struct PromptDraft {
    machine: String,
    /// The row's worktree id, which the machine's summary carries as the session id.
    conversation: String,
    title: String,
    text: String,
}

/// A herdr tab waiting to be opened: the argument list of `sesync machine attach` and the tab's label.
struct PendingAttach {
    argv: Vec<String>,
    label: String,
    /// The machine the attach is for: its tab goes in that machine's herdr workspace.
    machine: String,
}

impl App {
    /// The config directory of this run (`SESYNC_CONFIG_DIR`, or the default). Attach tabs read their machines from it.
    pub fn set_config_dir(&mut self, dir: PathBuf) {
        self.machines_tab.config_dir = Some(dir.clone());
        self.set_settings_config_dir(dir);
    }

    /// The Machines tab's rows, as the view draws them: the saved (dialable) machines and their
    /// conversations, then the machines only the team registry knows (an `outbound-only` machine is
    /// never saved here).
    pub fn machine_rows(&self) -> Vec<Row> {
        let mut rows = tab::rows(&self.machines_tab.saved, &self.machines_tab.answers);
        rows.extend(tab::registry_rows(&self.machines_tab.registry, &self.machines_tab.summaries, &self.machines_tab.saved));
        rows
    }

    /// Why the team registry could not be read, when it could not.
    pub fn registry_error(&self) -> Option<&str> {
        self.machines_tab.registry_error.as_deref()
    }

    /// How many machines are saved.
    pub fn machine_count(&self) -> usize {
        self.machines_tab.saved.len()
    }

    /// Why the saved machines could not be read, when they could not.
    pub fn machines_error(&self) -> Option<&str> {
        self.machines_tab.saved_error.as_deref()
    }

    /// The cursor over the conversation rows.
    pub fn machine_index(&self) -> usize {
        self.machines_tab.index
    }

    /// The conversation under the cursor.
    pub fn machine_selected(&self) -> Option<Conversation> {
        tab::conversations(&self.machine_rows()).into_iter().nth(self.machines_tab.index).cloned()
    }

    /// Move the cursor over the conversation rows, clamped to them.
    pub(super) fn move_machines(&mut self, delta: isize) {
        let last = tab::conversations(&self.machine_rows()).len().saturating_sub(1) as isize;
        let next = (self.machines_tab.index as isize).saturating_add(delta).clamp(0, last);
        self.machines_tab.index = next as usize;
    }

    /// Enter (`open` false) or `o` (`open` true) on the Machines tab: open the conversation under the cursor in a new
    /// herdr tab on its machine. A closed conversation is opened only by `o`, as the phone's Resume does. This only
    /// says what is about to happen; the caller then calls [`App::run_pending_attach`].
    pub(super) fn enter_machine(&mut self, open: bool) {
        let Some(c) = self.machine_selected() else {
            if self.machines_tab.saved.is_empty() {
                self.say("no machines saved; add one with `sesync machine add <name> <pairing link>`");
            } else {
                self.say("no conversation to open here");
            }
            return;
        };
        if !open && !c.open {
            self.say(format!("{} is not open on {}; press o to open it there", display_safe(&c.title), c.machine));
            return;
        }
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                self.fail(format!("cannot find this sesync binary to run in the tab: {e}"));
                return;
            }
        };
        let label = tab::tab_label(&c.machine, &c.title);
        self.say(format!("opening {label} in herdr…"));
        self.machines_tab.pending = Some(PendingAttach { argv: tab::attach_argv(&exe, &c.machine, &c.worktree_id, open), label, machine: c.machine.clone() });
    }

    /// Whether an attach waits for [`App::run_pending_attach`].
    pub fn has_pending_attach(&self) -> bool {
        self.machines_tab.pending.is_some()
    }

    /// Run the attach the last key asked for: a new herdr tab, labelled, that runs the attach command. Without a herdr
    /// that answers, the status line says so and no tab is opened.
    pub fn run_pending_attach(&mut self) {
        let Some(plan) = self.machines_tab.pending.take() else { return };
        let shell = PaneShell::current(&self.roots.home);
        let command = match herdr_open::attach_pane_line(&plan.argv, shell) {
            Ok(command) => command,
            Err(e) => {
                self.fail(e);
                return;
            }
        };
        let config = self.machines_tab.config_dir.as_ref().map(|dir| dir.display().to_string());
        let env: Vec<(&str, &str)> = config.iter().map(|dir| ("SESYNC_CONFIG_DIR", dir.as_str())).collect();
        // Bridge tabs go in the machine's own workspace, created on first use; a failed lookup means herdr is not answering.
        let workspace = match self.herdr.machine_workspace(&plan.machine, &self.roots.home) {
            Ok(id) => id,
            Err(e) => {
                self.fail(format!("no herdr answers from here ({e}), so {} was not opened", plan.label));
                return;
            }
        };
        let (tab, pane) = match self.herdr.create_tab_in_workspace(Some(&workspace), &self.roots.home, &plan.label, &env) {
            Ok(ids) => ids,
            Err(e) => {
                self.fail(format!("no herdr answers from here ({e}), so {} was not opened", plan.label));
                return;
            }
        };
        if let Err(e) = self.herdr.run_in_pane(&pane, &command) {
            let _ = self.herdr.close_tab(&tab);
            self.fail(format!("could not start the attach in herdr: {e}"));
            return;
        }
        match self.herdr.focus_tab(&tab) {
            Ok(()) => self.say(format!("opened {} in a new herdr tab", plan.label)),
            Err(e) => self.fail(format!("opened {} in a new herdr tab, but could not switch to it ({e})", plan.label)),
        }
        // The tab is open, so the popup has done its job: close it like the other herdr opens do.
        self.quit = true;
    }

    /// Whether the Machines tab should ask its worker for a refresh now: the tab is shown, no refresh is in flight,
    /// and either the interval has passed or ctrl+r asked.
    pub fn machines_due(&self, now: Instant) -> bool {
        let t = &self.machines_tab;
        self.view == View::Machines
            && !t.busy
            && (t.refresh_now || t.asked.map_or(true, |at| now.saturating_duration_since(at) >= tab::EVERY))
    }

    /// The caller asked the worker for a refresh at `now`. No other is asked until its answers end.
    pub fn machines_asked(&mut self, now: Instant) {
        let t = &mut self.machines_tab;
        t.busy = true;
        t.asked = Some(now);
        t.refresh_now = false;
    }

    /// Apply what the worker reported since the last call (see [`Update`]).
    pub fn apply_machine_updates(&mut self, updates: Vec<Update>) {
        let t = &mut self.machines_tab;
        for update in updates {
            match update {
                Update::Saved(Ok(saved)) => {
                    let names: Vec<String> = saved.iter().map(|m| m.name.clone()).collect();
                    t.answers.retain(|name, _| names.contains(name));
                    t.saved = saved;
                    t.saved_error = None;
                }
                Update::Saved(Err(why)) => {
                    t.saved.clear();
                    t.answers.clear();
                    t.saved_error = Some(why);
                }
                Update::Answer { name, result } => {
                    t.answers.insert(name, result);
                }
                Update::Registry(Ok(rows)) => {
                    t.registry = rows;
                    t.registry_error = None;
                }
                Update::Registry(Err(why)) => {
                    t.registry.clear();
                    t.registry_error = Some(why);
                }
                Update::Summary { machine, version } => {
                    match version {
                        Ok(version) => { t.summaries.insert(machine, version.map(|v| v)); }
                        Err(_) => { t.summaries.remove(&machine); }
                    }
                }
                Update::Done => t.busy = false,
            }
        }
    }

    /// ctrl+r on the Machines tab: refresh at the next frame, not at the next interval.
    pub(super) fn refresh_machines_now(&mut self) {
        self.machines_tab.refresh_now = true;
    }
}

impl App {
    /// `p` on the Machines tab: open the prompt line for the selected conversation's machine. The prompt is queued
    /// to that machine's bridge, which types it once when its turn rule allows.
    pub(super) fn open_queue_prompt(&mut self) {
        let Some(c) = self.machine_selected() else {
            self.say("select a conversation: a prompt goes to its machine");
            return;
        };
        if self.machines_tab.config_dir.is_none() {
            self.say("no config directory for this run: cannot queue a prompt");
            return;
        }
        let machine = c.machine.clone();
        self.say(format!("prompt for {} on {machine}: type it, enter queues it, esc cancels", display_safe(&c.title)));
        self.machines_tab.prompt = Some(PromptDraft {
            machine,
            conversation: c.worktree_id.clone(),
            title: c.title.clone(),
            text: String::new(),
        });
        self.mode = super::Mode::QueuePrompt;
    }

    /// Keys while the prompt line is open: type, backspace, enter queues, esc cancels.
    pub(super) fn handle_queue_prompt(&mut self, ev: super::Ev) {
        use super::Ev;
        match ev {
            Ev::Char(c) => {
                if let Some(draft) = self.machines_tab.prompt.as_mut() {
                    draft.text.push(c);
                }
                self.show_prompt_line();
            }
            Ev::Backspace => {
                if let Some(draft) = self.machines_tab.prompt.as_mut() {
                    draft.text.pop();
                }
                self.show_prompt_line();
            }
            Ev::Enter => self.submit_queue_prompt(),
            Ev::Esc => {
                self.machines_tab.prompt = None;
                self.mode = super::Mode::Browse;
                self.say("prompt cancelled");
            }
            _ => {}
        }
    }

    /// The prompt being typed, as its line shows it.
    pub fn prompt_line(&self) -> Option<String> {
        let draft = self.machines_tab.prompt.as_ref()?;
        Some(format!("prompt for {} on {}: {}", display_safe(&draft.title), draft.machine, draft.text))
    }

    fn show_prompt_line(&mut self) {
        let Some(line) = self.prompt_line() else { return };
        self.say(line);
    }

    /// Enter on the prompt line: hand the prompt to a worker thread (the TUI never waits on the network), and
    /// return to browsing. One prompt is in flight at a time.
    fn submit_queue_prompt(&mut self) {
        if self.machines_tab.queued.is_some() {
            self.say("a prompt is still being queued; wait for its answer");
            return;
        }
        let Some(draft) = self.machines_tab.prompt.take() else {
            self.mode = super::Mode::Browse;
            return;
        };
        if draft.text.trim().is_empty() {
            self.machines_tab.prompt = Some(draft);
            self.say("type the prompt first; esc cancels");
            return;
        }
        let Some(dir) = self.machines_tab.config_dir.clone() else {
            self.mode = super::Mode::Browse;
            self.say("no config directory for this run: cannot queue a prompt");
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let args = QueueArgs { text: draft.text.clone(), conversation: Some(draft.conversation.clone()), wait: None };
        let machine = draft.machine.clone();
        std::thread::spawn(move || {
            // The receiver is dropped only when the TUI exits, so a failed send has no one to tell.
            let _ = tx.send(queue::queue(&dir, &machine, &args));
        });
        self.machines_tab.queued = Some(rx);
        self.mode = super::Mode::Browse;
        self.say(format!("queueing the prompt for {}…", draft.machine));
    }

    /// Show the queued prompt's answer once its worker has finished. Called between frames.
    pub fn apply_queued_prompt(&mut self) {
        let Some(rx) = self.machines_tab.queued.as_ref() else { return };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the queue stopped without an answer".to_string()),
        };
        self.machines_tab.queued = None;
        match answer {
            Ok(line) => self.say(line),
            Err(e) => self.fail(e),
        }
    }
}
