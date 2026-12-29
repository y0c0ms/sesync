//! The viewer's small dialogs: a new session, a new name, closing, and starting a conversation again. Each is a list of
//! choices or a line to type; `Dialog::view` says what to draw, `Dialog::key` and `Dialog::click` what an input did.

use super::input::Key;
use super::model::{call, selector, Act, Id, Session, Tag};
use crate::session_cols::display_safe;
use serde_json::{json, Value};

/// What an input to a dialog did.
#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    /// The dialog stays.
    Not,
    /// The user left it.
    Left,
    /// It stays until the bridge has answered.
    Ask(Act),
    /// Only the tab goes.
    CloseTab(Id),
}

/// What a dialog shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub title: String,
    /// Words above the choices.
    pub says: String,
    /// The line being typed, with the caret's place in characters.
    pub field: Option<(String, usize)>,
    /// What the empty field asks for.
    pub asks: String,
    /// The choices, each with its quieter part.
    pub choices: Vec<(String, String)>,
    pub chosen: usize,
    /// How many choices there are without a search: the box keeps its height while one is typed.
    pub all: usize,
    pub error: Option<String>,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    kind: Kind,
    text: Vec<char>,
    caret: usize,
    chosen: usize,
    error: Option<String>,
    /// What is waited for; keys do nothing meanwhile but Esc.
    busy: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Machine { names: Vec<String>, near: Option<(String, String)> },
    Folder { machine: String, folders: Vec<Folder>, near: Option<String> },
    Program { machine: String, folder: Folder, programs: Vec<String> },
    Rename { id: Id },
    Close { id: Id, title: String, tab: bool, live: bool },
    Start { id: Id, title: String, harness: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Folder {
    /// The bridge's name for the project.
    id: String,
    name: String,
    path: String,
    /// A folder of it, typed by hand.
    cwd: Option<String>,
}

/// The choice that is no agent.
const SHELL: &str = "shell";

impl Dialog {
    fn of(kind: Kind) -> Dialog {
        Dialog { kind, text: Vec::new(), caret: 0, chosen: 0, error: None, busy: None }
    }

    /// A new session on one of `machines`; `near` is the machine and project of the open one.
    pub fn new_session(machines: Vec<String>, near: Option<(String, String)>) -> (Dialog, Vec<Act>) {
        if let [only] = machines.as_slice() {
            let project = near.map(|(_, project)| project);
            let (dialog, act) = Dialog::folders(only.clone(), project);
            return (dialog, vec![act]);
        }
        let chosen = near.as_ref().and_then(|(m, _)| machines.iter().position(|n| n == m)).unwrap_or(0);
        (Dialog { chosen, ..Dialog::of(Kind::Machine { names: machines, near }) }, Vec::new())
    }

    fn folders(machine: String, near: Option<String>) -> (Dialog, Act) {
        let act = call(&machine, Tag::Folders, "repo.list", json!({}));
        let busy = Some(format!("asking {machine} for its folders…"));
        (Dialog { busy, ..Dialog::of(Kind::Folder { machine, folders: Vec::new(), near }) }, act)
    }

    pub fn rename(s: &Session) -> Dialog {
        let text: Vec<char> = s.title.chars().collect();
        Dialog { caret: text.len(), text, ..Dialog::of(Kind::Rename { id: s.id.clone() }) }
    }

    pub fn close(s: &Session, tab: bool, live: bool) -> Dialog {
        Dialog::of(Kind::Close { id: s.id.clone(), title: s.title.clone(), tab, live })
    }

    pub fn start(s: &Session) -> Dialog {
        Dialog::of(Kind::Start { id: s.id.clone(), title: s.title.clone(), harness: s.harness.clone() })
    }

    /// The folders the typed text finds. A path is offered as it is.
    fn found(&self) -> Vec<Folder> {
        let Kind::Folder { folders, .. } = &self.kind else { return Vec::new() };
        let typed: String = self.text.iter().collect();
        let typed = typed.trim();
        if typed.starts_with('/') || typed.get(1..3) == Some(":\\") {
            return folders
                .first()
                .map(|f| Folder { name: typed.to_string(), path: String::new(), cwd: Some(typed.to_string()), ..f.clone() })
                .into_iter()
                .collect();
        }
        let words: Vec<String> = typed.to_lowercase().split_whitespace().map(str::to_string).collect();
        let fits = |f: &&Folder| {
            let text = format!("{} {}", f.name, f.path).to_lowercase();
            words.iter().all(|w| text.contains(w))
        };
        folders.iter().filter(fits).cloned().collect()
    }

    fn all_folders(&self) -> usize {
        match &self.kind {
            Kind::Folder { folders, .. } => folders.len(),
            _ => 0,
        }
    }

    fn close_choices(tab: bool, live: bool) -> Vec<(bool, &'static str, &'static str)> {
        let mut out = Vec::new();
        if tab {
            out.push((false, "Close the tab", "the session goes on"));
        }
        if live {
            out.push((true, "End the session", "its program is stopped"));
        }
        out
    }

    pub fn view(&self) -> Shown {
        let field = Some((self.text.iter().collect(), self.caret));
        let mut shown = match &self.kind {
            Kind::Machine { names, .. } => Shown {
                title: "New session".into(),
                says: "On which computer?".into(),
                choices: names.iter().map(|n| (n.clone(), String::new())).collect(),
                hint: "Enter next   Esc leaves".into(),
                ..Shown::default()
            },
            Kind::Folder { machine, .. } => Shown {
                title: format!("New session on {machine}"),
                says: "In which folder?".into(),
                field,
                asks: if self.all_folders() == 0 { String::new() } else { "type to search, or a path".into() },
                choices: self.found().into_iter().map(|f| (f.name, f.path)).collect(),
                hint: "Enter next   Esc leaves".into(),
                ..Shown::default()
            },
            Kind::Program { machine, folder, programs } => Shown {
                title: format!("New session on {machine}"),
                says: format!("In {}. With which program?", folder.name),
                choices: programs.iter().map(|p| (p.clone(), if p == SHELL { "a plain command line".into() } else { String::new() })).collect(),
                hint: "Enter starts it   Esc leaves".into(),
                ..Shown::default()
            },
            Kind::Rename { .. } => Shown {
                title: "Rename".into(),
                field,
                asks: "the new name".into(),
                hint: "Enter saves   Esc leaves it as it was".into(),
                ..Shown::default()
            },
            Kind::Close { title, tab, live, .. } => Shown {
                title: "Close".into(),
                says: title.clone(),
                choices: Dialog::close_choices(*tab, *live).into_iter().map(|(_, a, b)| (a.into(), b.into())).collect(),
                hint: "Enter does it   Esc keeps it".into(),
                ..Shown::default()
            },
            Kind::Start { id, title, harness } => Shown {
                title: "Not running".into(),
                says: title.clone(),
                choices: vec![(format!("Go on with it on {}", id.machine), format!("starts {harness} where it stopped"))],
                hint: "Enter starts it   Esc leaves".into(),
                ..Shown::default()
            },
        };
        shown.chosen = self.chosen;
        shown.error = self.error.clone();
        shown.all = match &self.kind {
            Kind::Folder { folders, .. } => folders.len(),
            _ => shown.choices.len(),
        };
        if let Some(busy) = &self.busy {
            shown.choices.clear();
            shown.hint = format!("{busy}   Esc leaves");
        } else if shown.choices.is_empty() && shown.error.is_none() {
            if let Kind::Folder { machine, folders, .. } = &self.kind {
                shown.error = Some(if folders.is_empty() { format!("{machine} knows no folder yet: start its first session there") } else { "nothing fits".into() });
            }
        }
        shown
    }

    pub fn insert(&mut self, c: char) {
        if self.busy.is_some() || !matches!(self.kind, Kind::Folder { .. } | Kind::Rename { .. }) {
            return;
        }
        self.text.insert(self.caret, c);
        self.caret += 1;
        self.edited();
    }

    fn edited(&mut self) {
        self.chosen = 0;
        self.error = None;
    }

    pub fn key(&mut self, key: Key) -> Done {
        if key == Key::Esc {
            return Done::Left;
        }
        if self.busy.is_some() {
            return Done::Not;
        }
        let last = self.view().choices.len().saturating_sub(1);
        match key {
            Key::Up => self.chosen = self.chosen.saturating_sub(1),
            Key::Down | Key::Tab => self.chosen = (self.chosen + 1).min(last),
            Key::PageUp => self.chosen = self.chosen.saturating_sub(8),
            Key::PageDown => self.chosen = (self.chosen + 8).min(last),
            Key::Left => self.caret = self.caret.saturating_sub(1),
            Key::Right => self.caret = (self.caret + 1).min(self.text.len()),
            Key::Home => self.caret = 0,
            Key::End => self.caret = self.text.len(),
            Key::Backspace if self.caret > 0 => {
                self.caret -= 1;
                self.text.remove(self.caret);
                self.edited();
            }
            Key::Ctrl('u') => {
                self.text.drain(..self.caret);
                self.caret = 0;
                self.edited();
            }
            Key::Char(c) => self.insert(c),
            Key::Enter => return self.enter(),
            _ => {}
        }
        Done::Not
    }

    /// A click on choice `n` takes it.
    pub fn click(&mut self, n: usize) -> Done {
        if self.busy.is_some() || n >= self.view().choices.len() {
            return Done::Not;
        }
        self.chosen = n;
        self.enter()
    }

    fn enter(&mut self) -> Done {
        self.error = None;
        match self.kind.clone() {
            Kind::Machine { names, near } => {
                let Some(machine) = names.get(self.chosen).cloned() else { return Done::Not };
                let project = near.filter(|(m, _)| *m == machine).map(|(_, project)| project);
                let (dialog, act) = Dialog::folders(machine, project);
                *self = dialog;
                Done::Ask(act)
            }
            Kind::Folder { machine, .. } => {
                let Some(folder) = self.found().get(self.chosen).cloned() else { return Done::Not };
                let act = call(&machine, Tag::Programs, "preflight.detectAgents", json!({}));
                let busy = Some(format!("asking {machine} for its programs…"));
                *self = Dialog { busy, ..Dialog::of(Kind::Program { machine, folder, programs: Vec::new() }) };
                Done::Ask(act)
            }
            Kind::Program { machine, folder, programs } => {
                let Some(program) = programs.get(self.chosen) else { return Done::Not };
                let mut params = json!({ "worktree": selector(&folder.id), "clientMutationId": once() });
                if program != SHELL {
                    params["agent"] = json!(program);
                }
                if let Some(cwd) = folder.cwd {
                    params["cwd"] = json!(cwd);
                }
                self.busy = Some(format!("starting {program}…"));
                Done::Ask(call(&machine, Tag::Opened { machine: machine.clone() }, "session.tabs.createTerminal", params))
            }
            Kind::Rename { id } => {
                let title = self.text.iter().collect::<String>().trim().to_string();
                if title.is_empty() {
                    self.error = Some("a name needs a letter".into());
                    return Done::Not;
                }
                self.busy = Some("saving…".into());
                let params = json!({ "worktree": selector(&id.worktree), "terminal": id.pane, "title": title });
                Done::Ask(call(&id.machine.clone(), Tag::Renamed { id, title }, "session.rename", params))
            }
            Kind::Close { id, tab, live, .. } => match Dialog::close_choices(tab, live).get(self.chosen) {
                Some((true, ..)) => {
                    self.busy = Some("closing…".into());
                    let params = json!({ "terminal": id.pane });
                    Done::Ask(call(&id.machine.clone(), Tag::Closed(id), "session.pane.close", params))
                }
                Some((false, ..)) => Done::CloseTab(id),
                None => Done::Not,
            },
            Kind::Start { id, harness, .. } => {
                self.busy = Some(format!("starting {harness}…"));
                let params = json!({ "worktree": selector(&id.worktree), "clientMutationId": once() });
                Done::Ask(call(&id.machine, Tag::Opened { machine: id.machine.clone() }, "session.tabs.createTerminal", params))
            }
        }
    }

    /// The bridge's folders or programs. An answer to a question no longer asked is dropped.
    pub fn answer(&mut self, tag: &Tag, answer: Result<Value, String>) {
        match (&mut self.kind, tag, answer) {
            (Kind::Folder { folders, near, .. }, Tag::Folders, Ok(answer)) => {
                let text = |v: &Value| display_safe(v.as_str().unwrap_or(""));
                *folders = answer["repos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| Folder { id: r["id"].as_str().unwrap_or("").to_string(), name: text(&r["displayName"]), path: text(&r["path"]), cwd: None })
                    .filter(|f| !f.id.is_empty() && !f.path.is_empty())
                    .collect();
                self.chosen = near.as_ref().and_then(|n| folders.iter().position(|f| f.name == *n)).unwrap_or(0);
                self.busy = None;
            }
            (Kind::Program { programs, .. }, Tag::Programs, Ok(answer)) => {
                *programs = answer.as_array().into_iter().flatten().filter_map(Value::as_str).map(display_safe).collect();
                programs.push(SHELL.into());
                self.busy = None;
            }
            (Kind::Folder { .. }, Tag::Folders, Err(why)) | (Kind::Program { .. }, Tag::Programs, Err(why)) => self.failed(why),
            _ => {}
        }
    }

    /// The bridge refused, or did not answer.
    pub fn failed(&mut self, why: String) {
        self.busy = None;
        self.error = Some(self.plain(&why));
    }

    fn plain(&self, why: &str) -> String {
        let machine = match &self.kind {
            Kind::Folder { machine, .. } | Kind::Program { machine, .. } => machine.as_str(),
            Kind::Rename { id } | Kind::Close { id, .. } | Kind::Start { id, .. } => id.machine.as_str(),
            Kind::Machine { .. } => "that computer",
        };
        // A bridge from before the viewer has no rename, and closes for the phone only.
        let old = why.starts_with("method_not_found") || (why.starts_with("forbidden") && matches!(self.kind, Kind::Close { .. }));
        if old {
            return format!("sesync on {machine} is too old for this; update it there");
        }
        // `code: message`: the message is the part for people.
        let text = why.split_once(": ").filter(|(code, _)| code.chars().all(|c| c.is_ascii_lowercase() || c == '_')).map_or(why, |(_, text)| text);
        display_safe(text)
    }
}

/// A name for one request to start something: a bridge asked twice starts it once.
fn once() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("view-{}-{at:x}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::super::model::State;
    use super::*;

    fn session() -> Session {
        let id = Id { machine: "pc".into(), worktree: "p::conv-1".into(), pane: "t1".into() };
        Session { id, title: "Fix the login".into(), harness: "omp".into(), project: "shop".into(), state: State::Idle, since: 0.0, conversation: true }
    }

    fn type_in(dialog: &mut Dialog, text: &str) {
        for c in text.chars() {
            assert_eq!(dialog.key(Key::Char(c)), Done::Not);
        }
    }

    fn asked(done: Done) -> (Tag, &'static str, Value) {
        match done {
            Done::Ask(Act::Call { tag, method, params, .. }) => (tag, method, params),
            other => panic!("{other:?}"),
        }
    }

    fn folders() -> Value {
        json!({ "repos": [
            { "id": "r-shop", "displayName": "shop", "path": "/home/a/shop" },
            { "id": "r-notes", "displayName": "notes", "path": "/home/a/notes" },
            { "id": "", "displayName": "none", "path": "" },
        ] })
    }

    #[test]
    fn a_new_session_asks_for_computer_folder_and_program() {
        let (mut dialog, acts) = Dialog::new_session(vec!["pc".into(), "lap".into()], Some(("lap".into(), "notes".into())));
        assert_eq!(acts, []);
        assert_eq!(dialog.view().chosen, 1, "the open session's computer first");
        assert_eq!(asked(dialog.key(Key::Enter)).1, "repo.list");
        assert!(dialog.view().hint.contains("asking lap") && dialog.view().choices.is_empty());
        assert_eq!(dialog.key(Key::Enter), Done::Not, "nothing to choose yet");
        dialog.answer(&Tag::Folders, Ok(folders()));
        assert_eq!(dialog.view().choices.len(), 2, "a project without a folder is none");
        assert_eq!(dialog.view().chosen, 1, "the open session's project first");
        type_in(&mut dialog, "SHOP");
        assert_eq!(dialog.view().choices, [("shop".to_string(), "/home/a/shop".to_string())]);
        assert_eq!(asked(dialog.key(Key::Enter)).1, "preflight.detectAgents");
        dialog.answer(&Tag::Programs, Ok(json!(["omp", "spidair"])));
        assert_eq!(dialog.view().choices.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["omp", "spidair", "shell"]);
        let mut shell = dialog.clone();
        let (tag, method, params) = asked(dialog.key(Key::Enter));
        assert_eq!((tag, method), (Tag::Opened { machine: "lap".into() }, "session.tabs.createTerminal"));
        assert_eq!((&params["worktree"], &params["agent"], &params["cwd"]), (&json!("id:r-shop"), &json!("omp"), &Value::Null));
        shell.key(Key::Down);
        shell.key(Key::Down);
        shell.key(Key::Down);
        assert_eq!(asked(shell.key(Key::Enter)).2["agent"], Value::Null, "a shell is no agent");
    }

    #[test]
    fn with_one_computer_the_folder_is_the_first_question_and_a_path_can_be_typed() {
        let (mut dialog, acts) = Dialog::new_session(vec!["pc".into()], None);
        assert_eq!(acts.len(), 1);
        dialog.answer(&Tag::Folders, Ok(folders()));
        type_in(&mut dialog, "/srv/new");
        assert_eq!(dialog.view().choices[0].0, "/srv/new");
        dialog.key(Key::Enter);
        dialog.answer(&Tag::Programs, Ok(json!([])));
        let params = asked(dialog.key(Key::Enter)).2;
        assert_eq!((&params["cwd"], &params["worktree"]), (&json!("/srv/new"), &json!("id:r-shop")));
    }

    #[test]
    fn a_computer_without_folders_says_so_and_so_does_a_search_without_a_find() {
        let (mut dialog, _) = Dialog::new_session(vec!["pc".into()], None);
        dialog.answer(&Tag::Folders, Ok(json!({ "repos": [] })));
        assert!(dialog.view().error.unwrap().contains("knows no folder yet"));
        dialog.answer(&Tag::Folders, Ok(folders()));
        type_in(&mut dialog, "zzz");
        assert_eq!(dialog.view().error.as_deref(), Some("nothing fits"));
        dialog.answer(&Tag::Programs, Ok(json!(["late"])));
        assert_eq!(dialog.view().error.as_deref(), Some("nothing fits"), "an answer to another question changes nothing");
    }

    #[test]
    fn a_name_is_edited_in_place_and_an_empty_one_is_not_sent() {
        let mut dialog = Dialog::rename(&session());
        dialog.key(Key::Home);
        type_in(&mut dialog, "é ");
        dialog.key(Key::End);
        dialog.key(Key::Backspace);
        assert_eq!(dialog.view().field, Some(("é Fix the logi".to_string(), 14)));
        let (tag, method, params) = asked(dialog.key(Key::Enter));
        assert_eq!((method, &params["title"], &params["terminal"], &params["worktree"]), ("session.rename", &json!("é Fix the logi"), &json!("t1"), &json!("id:p::conv-1")));
        assert!(matches!(tag, Tag::Renamed { .. }));
        dialog.failed("method_not_found: Unknown method: session.rename".into());
        assert_eq!(dialog.view().error.as_deref(), Some("sesync on pc is too old for this; update it there"));
        dialog.key(Key::Ctrl('u'));
        assert_eq!(dialog.view().field.unwrap().0, "", "all before the caret");
        assert_eq!(dialog.key(Key::Enter), Done::Not);
        assert!(dialog.view().error.is_some());
    }

    #[test]
    fn closing_takes_the_tab_first_and_the_session_only_when_chosen() {
        let mut dialog = Dialog::close(&session(), true, true);
        assert_eq!(dialog.view().choices.len(), 2);
        assert_eq!(dialog.clone().key(Key::Enter), Done::CloseTab(session().id));
        let (tag, method, params) = asked(dialog.click(1));
        assert_eq!((tag, method, &params["terminal"]), (Tag::Closed(session().id), "session.pane.close", &json!("t1")));
        dialog.failed("herdr_unavailable: herdr is away".into());
        assert_eq!(dialog.view().error.as_deref(), Some("herdr is away"), "the code is not for people");
        assert_eq!(dialog.key(Key::Esc), Done::Left);
        assert_eq!(Dialog::close(&session(), true, false).view().choices.len(), 1, "what does not answer cannot be ended");
        assert_eq!(dialog.click(7), Done::Not);
    }

    #[test]
    fn a_conversation_that_does_not_run_is_started_where_it_stopped() {
        let mut dialog = Dialog::start(&session());
        assert_eq!(dialog.view().choices[0], ("Go on with it on pc".to_string(), "starts omp where it stopped".to_string()));
        let (_, method, params) = asked(dialog.key(Key::Enter));
        assert_eq!((method, &params["worktree"], &params["agent"]), ("session.tabs.createTerminal", &json!("id:p::conv-1"), &Value::Null));
        let again = asked(Dialog::start(&session()).key(Key::Enter)).2;
        assert_ne!(params["clientMutationId"], again["clientMutationId"]);
    }
}
