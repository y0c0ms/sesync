//! TUI application state. Ported from daemon/hs_tui.py ManageApp. Key events go
//! in, state and file operations come out. No terminal code here, so it is tested
//! with real files; the ratatui front end only draws and forwards keys.

use crate::lock::ClaimOutcome;
use crate::manage::{self, Group, Roots};
use crate::palette::{self};
use crate::herdr_open;
use crate::state::State;
use crate::tui::{Key, Model};
use std::path::PathBuf;
use std::time::Instant;
use crate::members::{Act, Members, Step};
use crate::team_actions::{AdminDone, AdminJob, SetupDone};
use crate::team_cli::Command;
use crate::team_compare::Compared;
use crate::team_watch::TeamCopy;

mod team_tab;
mod machines_tab;
mod settings_tab;
pub use team_tab::{Choice, PendingReplace, Resolve, RowState, Side, TeamRow};

/// How long an informational status message stays before the view fades it. Failures stay.
pub const STATUS_TTL: std::time::Duration = std::time::Duration::from_secs(25);

/// TUI preferences that survive runs: the colour scheme and the last tab. They live in their
/// own small file under the configuration directory, never in the daemon's state file: the
/// daemon and the app both write that one, and a taste must not cost a merge.
pub mod prefs {
    use super::{View};
    use serde_json::json;
    use std::path::Path;

    /// What was remembered: the theme name used last (validated on load) and the last tab.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct Prefs {
        pub theme: Option<String>,
        pub view: Option<View>,
    }

    pub fn load(config_dir: &Path) -> Prefs {
        let file = config_dir.join("tui.json");
        let Ok(text) = std::fs::read_to_string(&file) else { return Prefs::default() };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Prefs::default() };
        Prefs {
            theme: v.get("theme").and_then(|t| t.as_str()).map(String::from),
            view: match v.get("view").and_then(|t| t.as_str()) {
                Some("team") => Some(View::Team),
                Some("sessions") => Some(View::Sessions),
                Some("machines") => Some(View::Machines),
                _ => None,
            },
        }
    }

    pub fn save(config_dir: &Path, theme_name: &str, view: View) -> std::io::Result<()> {
        let file = config_dir.join("tui.json");
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let v = json!({
            "theme": theme_name,
            "view": match view { View::Sessions => "sessions", View::Team => "team", View::Machines => "machines" },
        });
        std::fs::write(&file, serde_json::to_vec_pretty(&v)?)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Browse,
    Rename,
    /// Typing the folder files arrive in, on the Settings tab. Enter saves it, Esc cancels.
    Settings,
    /// Waiting for y/n before importing the selected team session.
    Confirm,
    /// Typing into the command list. Enter runs the highlighted command.
    Palette,
    /// Options for the selected local session (Enter on a session). Enter runs the highlighted
    /// option through the same event its normal key sends.
    SessionMenu,
    /// Choosing which harnesses to mirror the selected session into (multi-select).
    MirrorPick,
    /// Browsing the colour schemes; previewing, Enter applies, Esc reverts.
    Theme,
    /// Filling the join/create team dialog.
    Form,
    /// Showing the one-time authenticator QR after a team was created.
    Qr,
    /// Typing a session-list filter at the status line. Enter keeps it, Esc clears it.
    Filter,
    /// Typing the prompt to queue to a machine (Machines tab, `p`). Enter queues it, Esc cancels.
    QueuePrompt,
    /// The `?` overlay naming the keys for the current tab.
    Help,
    /// Reading a session's conversation on the whole screen (`crate::chat`).
    Transcript,
    /// Typing what to search that conversation for.
    TranscriptSearch,
    /// The delete confirmation: names what goes and what stays, confirmed by ctrl+d/enter/y.
    DeleteConfirm,
    /// The share picker: one row per team this machine belongs to, space ticks.
    SharePick,
    /// The leave picker: one row per team record on this machine; Enter twice leaves it.
    LeavePick,
    /// The team members dialog: the roster and the approve, refuse, revoke and remove keys.
    Members,
    /// The divergence dialog: both copies' new turns after their common history, and the five choices.
    Resolve,
}

/// Which dialog the form serves: joining a team or starting one (admin side).
pub use crate::form::Kind;

/// A completed team dialog handed to the caller (the bin), which owns the network step.
#[derive(Debug, Clone)]
pub struct SetupRequest {
    pub kind: Kind,
    pub values: Vec<(String, String)>,
}

impl SetupRequest {
    pub fn value_of(&self, name: &str) -> String {
        self.values.iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
}

/// What the caller removes on this machine when the user leaves a team (`App::take_leave_request`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveRequest {
    pub team: String,
    /// Remove the member credential: this machine stops syncing and pulling the team.
    pub membership: bool,
    /// Forget the administered-team record: the members and invite dialogs stop offering it.
    pub admin: bool,
}

/// What the form dialog shows to the drawing code.
#[derive(Debug, Clone)]
pub struct FormView {
    pub kind: Kind,
    /// Index of the current field in `fields`.
    pub cursor: usize,
    /// One entry per field: (label, value).
    pub fields: Vec<(String, String)>,
    /// One entry per field: the example drawn, dimmed, while the field is empty. Never a value.
    pub examples: Vec<&'static str>,
    /// What the field under the cursor is for.
    pub help: &'static str,
}

impl FormView {
    pub fn cursor_here(&self, name: &str) -> bool {
        self.fields.get(self.cursor).map_or(false, |(n, _)| n == name)
    }
}

/// Which list the main pane shows. Each tab keeps its own cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Sessions,
    Team,
    Machines,
}

/// The `f` cycle on the Sessions tab: which subset of sessions is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterScope {
    All,
    Marked,
    Mirrored,
    Failing,
}

impl FilterScope {
    fn next(self) -> FilterScope {
        match self {
            FilterScope::All => FilterScope::Marked,
            FilterScope::Marked => FilterScope::Mirrored,
            FilterScope::Mirrored => FilterScope::Failing,
            FilterScope::Failing => FilterScope::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FilterScope::All => "all",
            FilterScope::Marked => "marked",
            FilterScope::Mirrored => "mirrored",
            FilterScope::Failing => "failing",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    CtrlD,
    /// Refresh the selected space's sessions from the team server.
    CtrlR,
    /// Quit, from any mode. Raw mode makes Ctrl+C an ordinary key, so quitting is keyed on q
    /// only; copied paths go to the clipboard on Ctrl+C.
    CtrlC,
    /// Open (or close) the command list, in any mode.
    CtrlP,
    Char(char),
    Backspace,
    Enter,
    /// Switch between the Sessions and the Team list.
    Tab,
    /// Open the colour scheme picker (ctrl+t).
    Theme,
    /// Open the join-a-team dialog (from the command list).
    OpenEnroll,
    /// The files folder, from the command palette: the same edit the settings tab used to host.
    OpenFolder,
    /// Open the start-a-team dialog (from the command list).
    OpenRegister,
    /// Open the invite dialog (from the command list, admin only).
    OpenInvite,
    /// Open the team members dialog (from the command list, admin only).
    OpenMembers,
    Esc,
    /// Move the selection in the session list.
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// The previous and next of the user's questions in the conversation view.
    Left,
    Right,
    /// Scroll the conversation by a few lines (shift+up/down, the wheel).
    PreviewUp,
    PreviewDown,
    /// Open the leave-a-team picker (from the command list).
    OpenLeave,
    /// Open the divergence dialog for the selected Team row (from the command list).
    OpenResolve,
}

/// One row of the command list as the view draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteRow {
    pub title: &'static str,
    pub key: &'static str,
    /// Why the command cannot run right now; empty when it can.
    pub why: String,
    pub ok: bool,
    pub highlighted: bool,
}

pub struct App {
    roots: Roots,
    state: State,
    lock_dir: PathBuf,
    sesync_lock: PathBuf,
    groups: Vec<Group>,
    /// Titles already read, keyed by file size and mtime, so a re-list does not read
    /// unchanged files again. See [`crate::manage::TitleCache`].
    titles: crate::manage::TitleCache,
    /// The TUI reads titles on a worker (`title_worker`): listing never opens a conversation, and
    /// the conversations still needing a title wait here until the caller takes them.
    defer_titles: bool,
    title_wanted: Vec<(String, String)>,
    /// Asked for and not answered yet, so a re-list does not ask twice.
    title_asked: std::collections::HashSet<String>,
    /// An "Open in herdr" asked for and not run yet (see [`App::run_pending_open`]).
    pending_open: Option<herdr_open::Plan>,
    /// Set when a key changed a field the app owns (a mark or a mirror choice); the
    /// caller saves state only then, not on every keypress.
    user_dirty: bool,
    /// Every verified copy the last pull returned, by team. The Team list is built from these: one
    /// row per conversation, from the newest copy of each. Leaving a team removes only its copies.
    team_copies: Vec<crate::team_watch::TeamCopy>,
    /// Cursor into the Team list (`team_rows`), kept separate from the session cursor.
    team_index: usize,
    /// The newest comparison of each conversation's local and team copies (`team_compare`).
    compared: std::collections::BTreeMap<String, Compared>,
    /// What each conversation's comparison was last asked for: a new listing or team sequence asks again.
    compare_asked: std::collections::BTreeMap<String, team_tab::Asked>,
    /// Device fingerprint to member@machine, from the last roster the admin read (LATEST BY).
    roster_names: std::collections::BTreeMap<String, String>,
    /// The open divergence dialog, if any.
    resolve: Option<Resolve>,
    /// A confirmed "take theirs" waiting for the bin to save the state and replace the local copy.
    pending_replace: Option<PendingReplace>,
    /// Where replaced copies are archived (the daemon's `archive`), set by the caller.
    archive_dir: Option<PathBuf>,
    /// Ids imported in this run, in order. Recorded so the result can be shown.
    imported: Vec<String>,
    /// The space currently shown, if any, and the sessions last fetched for it.
    space: Option<String>,
    remote: Vec<crate::remote::SpaceSession>,
    /// Session ids already seen in an earlier refresh, so only new ones are reported.
    seen: std::collections::HashSet<String>,
    new_ids: Vec<String>,
    model: Model,
    mode: Mode,
    view: View,
    input: String,
    /// The message at the status line, its severity, and when it was set. All writes go through
    /// `say`/`fail`, so the view can fade old news and keep failures visible.
    status_msg: String,
    status_error: bool,
    status_at: Instant,
    quit: bool,
    /// The team session shown when `i` was pressed. Only this one can be imported by `y`, so a
    /// pull that changes the list between the question and the answer cannot change the target.
    pending_import: Option<(String, Vec<u8>)>,
    /// The teams this machine belongs to, as space names, set by the caller at start-up.
    /// Empty means no team is configured. One team toggles directly; several open the picker.
    teams: Vec<String>,
    /// Each joined team with where this machine stands, for the Team tab. Read from the
    /// credentials by the caller, never from the network.
    team_cards: Vec<crate::team_join::TeamCard>,
    /// Cursor and ticks of the share picker (one row per configured team).
    share_cursor: usize,
    pick_shares: std::collections::BTreeSet<String>,
    /// Set by ctrl+r in browse mode. The caller performs the refresh and clears the request.
    refresh_requested: bool,
    /// Whether the caller found team-server configuration, so "Refresh team" can be offered.
    team_configured: bool,
    /// Filter text typed into the command list.
    palette_query: String,
    palette_cursor: usize,
    /// The last team pull this run: when it finished, how many rows it verified and refused.
    last_pull: Option<(Instant, usize, usize)>,
    /// Cursor and picks for the per-session menu and the mirror-target picker.
    menu_cursor: usize,
    /// The herdr client "Open in herdr" talks through. Read from the environment at start-up.
    herdr: herdr_open::Herdr,
    installed_targets: Vec<String>,
    /// When the state file was last read from disk, in seconds since the epoch. Drawn in the tab bar.
    state_written: Option<f64>,
    pick_cursor: usize,
    pick_chosen: std::collections::BTreeSet<String>,
    /// The colour scheme name in use. Previewing while browsing is done by writing here.
    theme_name: String,
    /// The scheme to fall back to when the picker is escaped.
    theme_original: Option<String>,
    theme_cursor: usize,
    /// The open team dialog, if any, with its kind and fields.
    form: Option<crate::form::Form>,
    /// A completed dialog waiting for the caller to perform the network step.
    setup: Option<SetupRequest>,
    /// The authenticator URI to draw as a QR, with the team it belongs to.
    qr: Option<(String, String)>,
    /// Indices into `groups` passing the filter (scope and typed text), in list order.
    /// Everything the list pane shows goes through this.
    visible: Vec<usize>,
    /// The typed filter text from `/`, matched the way the command list matches.
    filter_text: String,
    /// The `f` cycle: which subset of sessions is listed.
    filter_scope: FilterScope,
    /// Only the selected session's file is ever opened, and it is read alone.
    /// Set when the taste changed (theme, tab) so the caller can persist `prefs`.
    prefs_dirty: bool,
    /// Whether a team pull is running in the background. Only one at a time.
    pulling: bool,
    /// The session key behind the open delete confirmation.
    armed_delete: Option<String>,
    /// The session a dialog (its menu, rename, share, mirror) was opened for. The list can change under an open dialog,
    /// so the dialog acts on this key, never on the row that is highlighted when it is confirmed.
    dialog_for: Option<String>,
    /// Server address and admin token file the team dialogs and admin jobs use by default.
    team_server: String,
    admin_token_file: String,
    /// The teams this machine administers, each with its server and admin token file (set by
    /// the caller from `team_cli::administered`).
    admin_teams: Vec<crate::team_cli::AdminTeam>,
    /// The terminal draws without colours (see `set_monochrome`).
    monochrome: bool,
    /// Whether this machine holds the team admin key (set by the caller).
    admin: bool,
    /// The open members dialog, if any.
    members: Option<Members>,
    /// True while an admin job runs on the caller's worker; the dialog refuses changes meanwhile.
    admin_busy: bool,
    /// Admin work waiting for the caller to run it, once.
    admin_request: Option<AdminJob>,
    /// The highlighted session's conversation, read by the caller's reader thread.
    chat: crate::chat::view::ChatView,
    /// The harness of the session in `chat`.
    chat_fmt: String,
    /// The `chat.seq` the reader was last told to open.
    chat_opened: u64,
    /// The search being typed.
    chat_input: String,
    /// Why the last pull of a team failed (the server refused this device, or could not be
    /// reached), by team. Shown on the team's card until a pull of it succeeds.
    team_problems: std::collections::BTreeMap<String, String>,
    /// A team dialog's network step is running.
    setup_running: bool,
    /// The leave picker: its cursor, the row a first Enter armed, and the choice for the caller.
    leave_cursor: usize,
    leave_armed: Option<usize>,
    leave_request: Option<LeaveRequest>,
    /// The Machines tab: the saved machines, their last answers, the cursor and an attach waiting to run.
    machines_tab: machines_tab::MachinesTab,
    /// The Settings tab: where files other machines and the phone send arrive.
    settings_tab: settings_tab::SettingsTab,
}

/// How long a team pull stays current for the Team tab: opening the tab after that pulls again.
pub const TEAM_LIST_FRESH: std::time::Duration = std::time::Duration::from_secs(30);

impl App {
    /// Lists the sessions and reads every title before it returns. The CLI and tests use this;
    /// the TUI uses [`App::new_deferred`].
    pub fn new(roots: Roots, state: State, lock_dir: PathBuf, sesync_lock: PathBuf) -> App {
        Self::build(roots, state, lock_dir, sesync_lock, crate::manage::TitleCache::default(), false)
    }

    /// Lists the sessions without opening any: titles come from `titles` (the cache a previous run
    /// saved) or the daemon's records, and `take_title_requests` names the ones still to read.
    pub fn new_deferred(roots: Roots, state: State, lock_dir: PathBuf, sesync_lock: PathBuf,
                        titles: crate::manage::TitleCache) -> App {
        Self::build(roots, state, lock_dir, sesync_lock, titles, true)
    }

    fn build(roots: Roots, state: State, lock_dir: PathBuf, sesync_lock: PathBuf,
             mut titles: crate::manage::TitleCache, defer_titles: bool) -> App {
        let mut state = state;
        // A session deleted in an earlier run whose record no daemon has dropped yet.
        state.forget_deleted(unix_now());
        let (groups, title_wanted) = if defer_titles {
            manage::list_groups_deferred(&roots, &state, &mut titles)
        } else {
            (manage::list_groups_cached(&roots, &state, &mut titles), Vec::new())
        };
        let visible: Vec<usize> = (0..groups.len()).collect();
        let model = Model::new(groups.iter().map(|g| g.title.clone()).collect());
        App {
            model,
            roots, state, lock_dir, sesync_lock, groups, titles, user_dirty: false,
            defer_titles, title_wanted, title_asked: Default::default(), pending_open: None,
            team_copies: Vec::new(),
            team_index: 0,
            compared: Default::default(),
            compare_asked: Default::default(),
            roster_names: Default::default(),
            resolve: None,
            pending_replace: None,
            archive_dir: None,
            imported: Vec::new(),
            space: None,
            remote: Vec::new(),
            seen: std::collections::HashSet::new(),
            new_ids: Vec::new(),
            mode: Mode::Browse,
            view: View::Sessions,
            input: String::new(),
            status_msg: String::new(),
            status_error: false,
            status_at: Instant::now(),
            quit: false,
            pending_import: None,
            teams: Vec::new(),
            team_cards: Vec::new(),
            share_cursor: 0,
            pick_shares: Default::default(),
            refresh_requested: false,
            team_configured: false,
            palette_query: String::new(),
            palette_cursor: 0,
            menu_cursor: 0,
            herdr: herdr_open::Herdr::from_env(Box::new(herdr_open::Process)),
            installed_targets: Vec::new(),
            state_written: None,
            pick_cursor: 0,
            pick_chosen: Default::default(),
            theme_name: crate::theme::DEFAULT.to_string(),
            theme_original: None,
            theme_cursor: 0,
            form: None,
            setup: None,
            qr: None,
            last_pull: None,
            visible,
            filter_text: String::new(),
            filter_scope: FilterScope::All,
            prefs_dirty: false,
            pulling: false,
            armed_delete: None,
            dialog_for: None,
            admin: false,
            team_server: String::new(),
            admin_token_file: String::new(),
            admin_teams: Vec::new(),
            monochrome: false,
            members: None,
            admin_busy: false,
            admin_request: None,
            chat: Default::default(),
            chat_fmt: String::new(),
            chat_opened: 0,
            chat_input: String::new(),
            team_problems: Default::default(),
            setup_running: false,
            leave_cursor: 0,
            leave_armed: None,
            leave_request: None,
            machines_tab: Default::default(),
            settings_tab: Default::default(),
        }
    }

    /// Whether ctrl+r asked for a team refresh since the last call. The caller performs it.
    pub fn take_refresh_request(&mut self) -> bool {
        std::mem::take(&mut self.refresh_requested)
    }

    /// The conversations whose title is still to be read, rows on screen first, each named once
    /// until its answer is applied. Empty unless the app was made with [`App::new_deferred`].
    pub fn take_title_requests(&mut self) -> Vec<(String, String)> {
        let mut wanted = std::mem::take(&mut self.title_wanted);
        wanted.retain(|(key, _)| self.title_asked.insert(key.clone()));
        let position: std::collections::HashMap<&str, usize> = self.visible.iter().enumerate()
            .map(|(pos, &i)| (self.groups[i].key.as_str(), pos)).collect();
        wanted.sort_by_key(|(key, _)| position.get(key.as_str()).copied().unwrap_or(usize::MAX));
        wanted
    }

    /// Show titles the worker read and keep them for the next run.
    pub fn apply_titles(&mut self, reads: Vec<crate::manage::TitleRead>) {
        if reads.is_empty() {
            return;
        }
        for read in reads {
            self.title_asked.remove(&read.key);
            if let Some(g) = self.groups.iter_mut().find(|g| g.key == read.key) {
                g.title = read.title.clone();
            }
            self.titles.put(read);
        }
        let keep = self.selected().map(|g| g.key.clone());
        self.recompute_visible();
        self.rebuild_model_keep(keep);
    }

    /// The titles read so far, for the caller to save.
    pub fn title_cache(&mut self) -> &mut crate::manage::TitleCache {
        &mut self.titles
    }

    /// List the sessions: deferred titles in the TUI, read on the spot otherwise.
    fn list(&mut self) -> Vec<Group> {
        if self.defer_titles {
            let (groups, wanted) = manage::list_groups_deferred(&self.roots, &self.state, &mut self.titles);
            for w in wanted {
                if !self.title_wanted.contains(&w) {
                    self.title_wanted.push(w);
                }
            }
            groups
        } else {
            manage::list_groups_cached(&self.roots, &self.state, &mut self.titles)
        }
    }

    /// Read-only view of the state the app is working from (for tests and status).
    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Which list the main pane shows.
    /// Start on the Machines tab, saying `notice`: how an attach that opened this list ended.
    pub fn start_on_machines(&mut self, notice: Option<String>) {
        self.view = View::Machines;
        if let Some(notice) = notice.filter(|n| !n.is_empty()) {
            self.say(crate::session_cols::display_safe(&notice));
        }
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn status(&self) -> &str {
        &self.status_msg
    }

    /// Whether the current status is a failure (drawn in the error colour, never faded).
    pub fn status_is_error(&self) -> bool {
        self.status_error
    }

    /// Say something informational at the status line.
    fn say(&mut self, msg: impl Into<String>) {
        self.status_msg = msg.into();
        self.status_error = false;
        self.status_at = Instant::now();
    }

    /// Report a failure at the status line; the view draws it in the error colour and it stays
    /// until it is replaced, where an informational message fades on its own.
    fn fail(&mut self, msg: impl Into<String>) {
        self.status_msg = msg.into();
        self.status_error = true;
        self.status_at = Instant::now();
    }

    /// The status line as the view should draw it: `(text, is_error)`, or None when there is
    /// nothing to say. Informational messages fade after `STATUS_TTL`; failures do not.
    pub fn status_line(&self, now: Instant) -> Option<(&str, bool)> {
        if self.status_msg.is_empty() {
            return None;
        }
        if !self.status_error && now.saturating_duration_since(self.status_at) > STATUS_TTL {
            return None;
        }
        Some((&self.status_msg, self.status_error))
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    pub fn rows(&self) -> &[Group] {
        &self.groups
    }

    /// Show these team sessions, with no team behind them (a caller that has rows only). Display
    /// only; nothing is written by this, and leaving a team does not remove these rows.
    pub fn set_team_sessions(&mut self, sessions: Vec<(String, Vec<u8>)>) {
        self.team_copies = sessions.into_iter().map(|(conversation, text)| TeamCopy {
            space: String::new(), conversation, seq: 1, text, mine: false, by: String::new(),
        }).collect();
        self.clamp_team_index();
    }

    /// Mark that a pull started. False (and no change) when one is already running: pulls are
    /// looked at one at a time.
    pub fn begin_pull(&mut self) -> bool {
        if self.pulling {
            self.say("a team pull is already running");
            return false;
        }
        self.pulling = true;
        self.say("pulling the team…");
        true
    }

    /// Raise the app's copy of the conversation floors to what this pull accepted, so the next
    /// pull never accepts a record below what this one verified. In memory only: the daemon
    /// owns the persisted floors, and `save_user` does not write these.
    /// Raise the floors a pull accepted. They are per (team, conversation): a record received
    /// under one team never raises another team's floor for the same conversation.
    pub fn absorb_pull_floors(&mut self, accepted: &[(String, String, u64)]) {
        for (space, conv, seq) in accepted {
            self.state.raise_seen(space, conv, *seq);
        }
    }

    /// A pull ended without a result (its worker failed or was lost). Stop the wait, say so,
    /// and leave the list as it was.
    pub fn pull_failed(&mut self) {
        self.pulling = false;
        self.fail("the team pull did not finish");
    }

    /// Whether a pull is in flight.
    pub fn pulling(&self) -> bool {
        self.pulling
    }

    /// Record what a team pull returned: every verified copy, by team (the list shows the newest
    /// copy of each conversation), and how many records the app refused.
    pub fn set_pull_result(&mut self, copies: Vec<crate::team_watch::TeamCopy>, refused: usize) {
        let mut copies = copies;
        // A team the server would not list shows nothing in this pull: its earlier copies stay, so a team-only row
        // does not vanish and a row that was behind is not taken for up to date.
        let kept: Vec<crate::team_watch::TeamCopy> = std::mem::take(&mut self.team_copies)
            .into_iter()
            .filter(|c| self.team_problems.contains_key(&c.space) && !copies.iter().any(|n| n.space == c.space))
            .collect();
        copies.extend(kept);
        self.team_copies = copies;
        self.clamp_team_index();
        self.pulling = false;
        let shown = self.team_rows().len();
        self.last_pull = Some((Instant::now(), shown, refused));
        self.say(if refused == 0 {
            format!("team pull: {shown} verified")
        } else {
            format!("team pull: {shown} verified, {refused} refused; the authors are outside the verified member list")
        });
    }

    /// One dim line above the team list: how many rows it shows, when this run last pulled, and
    /// how many records the pull refused. So an empty list is never mistaken for an empty team.
    pub fn team_header(&self, now: Instant) -> String {
        let mut s = format!("{} session(s)", self.team_rows().len());
        match self.last_pull {
            Some((at, _, refused)) => {
                s.push_str(&format!(" · pulled {}s ago", now.saturating_duration_since(at).as_secs()));
                if refused > 0 {
                    s.push_str(&format!(" · {refused} refused"));
                }
            }
            None => s.push_str(" · not pulled yet this run"),
        }
        s
    }

    /// The team session ids imported during this run.
    pub fn imported(&self) -> Vec<String> {
        self.imported.clone()
    }

    /// Choose the space whose sessions Ctrl+R refreshes.
    pub fn select_space(&mut self, space: &str) {
        self.space = Some(space.to_string());
    }

    pub fn set_status(&mut self, msg: &str) {
        self.say(msg);
    }

    /// A caller-reported problem (missing configuration, network failure): drawn in the error
    /// colour, and unlike an informational message it does not fade on its own.
    pub fn set_error(&mut self, msg: &str) {
        self.fail(msg);
    }

    /// Sessions fetched from the server for the selected space, in server order.
    pub fn remote_rows(&self) -> &[crate::remote::SpaceSession] {
        &self.remote
    }

    /// Session ids that appeared since the previous refresh.
    pub fn new_remote_ids(&self) -> Vec<String> {
        self.new_ids.clone()
    }

    /// Ask the server for the selected space's sessions. On success the list is replaced and
    /// the sessions not seen before are recorded. On failure the last good list is kept.
    pub fn refresh_space(&mut self, remote: &dyn crate::remote::RemoteSessions, _now: Instant) {
        let Some(space) = self.space.clone() else {
            self.say("no space selected");
            return;
        };
        match remote.list(&space) {
            Ok(sessions) => {
                self.new_ids = sessions.iter()
                    .filter(|s| !self.seen.contains(&s.id))
                    .map(|s| s.id.clone())
                    .collect();
                for s in &sessions {
                    self.seen.insert(s.id.clone());
                }
                self.say(format!("{} new session(s) in '{space}'", self.new_ids.len()));
                self.remote = sessions;
            }
            Err(_) => {
                self.fail(format!("server unreachable; showing last list for '{space}'"));
            }
        }
    }

    /// The key hint for the footer, by mode and view, so every screen says what its keys do.
    /// Kept here (not in the drawing code) so the strings are testable.
    pub fn footer(&self) -> String {
        match self.mode {
            Mode::Rename => "enter save · esc cancel".to_string(),
            Mode::Settings => "enter save · esc cancel".to_string(),
            Mode::Confirm => "y import · any other key cancels".to_string(),
            Mode::Palette => "type to filter · up/down move · enter run · ctrl+p/esc close".to_string(),
            Mode::SessionMenu => "enter run · esc close".to_string(),
            Mode::MirrorPick => "space tick · a all · n none · enter mirror · esc cancel".to_string(),
            Mode::Theme => "up/down preview · enter apply · esc revert".to_string(),
            Mode::Form => "tab next field · enter submit · esc cancel".to_string(),
            Mode::Qr => "scan now · the secret is shown once · esc close".to_string(),
            Mode::Members => "a approve · d refuse · r revoke · m remove · t next team · esc close".to_string(),
            Mode::Filter => "type to filter · enter keep · esc clear".to_string(),
            Mode::QueuePrompt => "type the prompt · enter queue · esc cancel".to_string(),            Mode::Help => "esc close".to_string(),
            Mode::Transcript => "wheel/↑↓ scroll · PgUp/PgDn · Home/End · ←/→ your questions · / search · n/N matches · esc back".to_string(),
            Mode::TranscriptSearch => "enter search the whole conversation · esc cancel".to_string(),
            Mode::DeleteConfirm => "ctrl+d, enter or y delete · any other key cancels".to_string(),
            Mode::SharePick => "space tick · a all · n none · enter keep · esc cancel".to_string(),
            Mode::LeavePick => "up/down move · enter twice leaves · esc cancel".to_string(),
            Mode::Resolve => "up/down scroll · tab switch side · 1-5 choose · y confirm · esc decide later".to_string(),
            Mode::Browse => match self.view {
                View::Sessions => {
                    let view_key = match self.filter_scope {
                        FilterScope::All => "f view".to_string(),
                        s => format!("f view:{}", s.label()),
                    };
                    let mut f = format!("enter menu · t read · m mark · / filter · {view_key} · ? help · ctrl+p cmds · tab team · q quit");
                    if self.has_mirror_flags() {
                        f.push_str("  · ? pending  ! failing");
                    }
                    f
                }
                View::Team => "i import · enter resolve · ctrl+r pull · ? help · ctrl+p cmds · tab machines · q quit".to_string(),
                View::Machines => "enter attach · o open a closed one · p queue prompt · ctrl+r refresh · ? help · ctrl+p cmds · tab settings · q quit".to_string(),
            },
        }
    }

    /// The footer at this width. A sessions list too narrow for all its keys shows the ones that
    /// matter, whole, rather than the long line cut mid-word; a view filter in force stays named.
    pub fn footer_for(&self, width: usize) -> String {
        let full = self.footer();
        if self.mode != Mode::Browse || self.view != View::Sessions || crate::session_cols::text_width(&full) <= width {
            return full;
        }
        // The legend of the mirror flags goes first.
        let keys = full.split("  · ? pending").next().unwrap_or(&full).to_string();
        if crate::session_cols::text_width(&keys) <= width {
            return keys;
        }
        match self.filter_scope {
            FilterScope::All => "enter menu · t read · / filter · ? help · q quit".to_string(),
            s => format!("f view:{} · t read · ? help · q quit", s.label()),
        }
    }

    /// What the list is filtered by.
    pub fn filter_text(&self) -> &str {
        &self.filter_text
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    fn selected(&self) -> Option<Group> {
        self.visible.get(self.model.selected()).and_then(|i| self.groups.get(*i)).cloned()
    }

    /// The session the open dialog is about, while it is still listed (behind a filter or not).
    fn dialog_group(&self) -> Option<Group> {
        let key = self.dialog_for.as_ref()?;
        self.groups.iter().find(|g| &g.key == key).cloned()
    }

    /// `dialog_group` for a confirmed dialog: when the session is gone, the dialog closes and says so.
    fn confirmed_group(&mut self) -> Option<Group> {
        let group = self.dialog_group();
        if group.is_none() {
            self.mode = Mode::Browse;
            self.input.clear();
            self.say("that session is not listed any more; nothing was changed");
        }
        group
    }

    /// Whether a group passes the current scope and typed filter.
    fn passes(&self, g: &Group) -> bool {
        let scope_ok = match self.filter_scope {
            FilterScope::All => true,
            FilterScope::Marked => self.state.is_shared(&self.state.team_id_of(&g.key)),
            FilterScope::Mirrored => {
                !g.mirrors.is_empty()
                    || self.state.sources.get(&g.key).map_or(false, |s| !s.chosen_targets.is_empty())
            }
            // Failing means "asked to mirror and the write failed". A stale failure counter on
            // a session with nothing chosen and no mirrors cannot fail anything.
            FilterScope::Failing => self.state.sources.get(&g.key).map_or(false, |s| {
                s.failures > 0 && (!s.chosen_targets.is_empty() || !s.mirrors.is_empty())
            }),
        };
        scope_ok && palette::fuzzy_matches(&g.title, &self.filter_text)
    }

    /// Recompute which groups the list shows. Cheap (no file reads) and called after any
    /// filter change and after every re-list.
    fn recompute_visible(&mut self) {
        self.visible = (0..self.groups.len()).filter(|i| self.passes(&self.groups[*i])).collect();
    }

    /// Rebuild the cursor model from `visible`, trying to keep the row with this key selected.
    fn rebuild_model_keep(&mut self, keep: Option<String>) {
        let index = keep
            .and_then(|k| self.visible.iter().position(|i| self.groups[*i].key == k))
            .unwrap_or(0);
        self.model = Model::new(self.visible.iter().map(|i| self.groups[*i].title.clone()).collect());
        self.model.select(index.min(self.visible.len().saturating_sub(1)));
    }

    /// The groups the list pane draws, in list order, after the filter.
    pub fn visible_rows(&self) -> Vec<&Group> {
        self.visible.iter().filter_map(|i| self.groups.get(*i)).collect()
    }

    /// A status message about the filter: how many rows of how many are shown.
    fn filter_status(&mut self) {
        let (shown, total) = (self.visible.len(), self.groups.len());
        self.say(if self.filter_text.is_empty() {
            format!("showing {shown} of {total} session(s)")
        } else {
            format!("filter '{}': {shown} of {total} session(s)", self.filter_text)
        });
    }

    /// The teams this machine belongs to (set by the caller at start-up).
    pub fn set_teams(&mut self, teams: Vec<String>) {
        self.teams = teams;
    }

    /// Each joined team with where this machine stands (set by the caller from the credentials).
    pub fn set_team_cards(&mut self, cards: Vec<crate::team_join::TeamCard>) {
        self.team_cards = cards;
    }

    pub fn team_cards(&self) -> &[crate::team_join::TeamCard] {
        &self.team_cards
    }

    /// Whether a listed group is shared with any team. The view uses this to show the mark.
    pub fn is_marked(&self, g: &Group) -> bool {
        self.state.is_shared(&self.state.team_id_of(&g.key))
    }

    /// True when any local session has a chosen mirror still pending or failing, so the
    /// footer carries the marker legend only when it means something.
    pub fn has_mirror_flags(&self) -> bool {
        self.groups.iter().any(|g| {
            self.state.sources.get(&g.key).map_or(false, |s| {
                s.chosen_targets.iter().any(|t| !s.mirrors.contains_key(t))
            })
        })
    }

    /// Whether the selected session is marked for the team.
    /// The sessions-list columns for one row, read from state at the current time.
    pub fn session_cols(&self, g: &Group) -> crate::session_cols::Cols {
        let id = self.state.team_id_of(&g.key);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let last_change = self.state.sources.get(&g.key).map_or(0.0, |s| s.last_seen_change);
        let pushed_at = self.state.shares_of(&id).iter()
            .filter_map(|space| self.state.team_pushed_at(space, &id))
            .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        use crate::session_cols::{is_transient, MirrorState};
        let src = self.state.sources.get(&g.key);
        // A target's state comes from the daemon's per-target record: a recorded problem makes it
        // failing, or busy when the target was only in use. A chosen target with no install and
        // no record yet (a state written before per-target records) is failing once the daemon
        // has counted failed attempts on the source.
        let state_of = |t: &str, base: MirrorState| {
            match src.and_then(|s| s.sync.get(t)) {
                Some(e) if !e.problem.is_empty() => {
                    if is_transient(&e.problem) { MirrorState::Busy } else { MirrorState::Failing }
                }
                Some(_) => base,
                None if base == MirrorState::Pending && src.map_or(false, |s| s.failures > 0) => MirrorState::Failing,
                None => base,
            }
        };
        let mut mirror_targets: Vec<(String, MirrorState)> =
            g.mirrors.iter().map(|(t, _)| (t.clone(), state_of(t, MirrorState::Mirrored))).collect();
        // A chosen target with no install yet is listed too, so a first write that failed shows.
        // A target the user no longer chose is not, whatever record it still has.
        if let Some(s) = src {
            for t in &s.chosen_targets {
                if !s.mirrors.contains_key(t) {
                    mirror_targets.push((t.clone(), state_of(t, MirrorState::Pending)));
                }
            }
        }
        // Unknown write times (0) do not count: they would pin the column to "never".
        let synced_at = mirror_targets.iter()
            .filter_map(|(t, _)| src.and_then(|s| s.sync.get(t)).map(|e| e.ok_at).filter(|at| *at > 0.0))
            .reduce(f64::min)
            .unwrap_or(0.0);
        crate::session_cols::columns(&crate::session_cols::Input {
            marked: self.state.is_shared(&id),
            pushed_at,
            last_change,
            now,
            mirror_targets,
            synced_at,
        })
    }

    pub fn is_selected_marked(&self) -> bool {
        self.selected().map_or(false, |g| self.state.is_shared(&self.state.team_id_of(&g.key)))
    }

    /// Record when the state file was last read (seconds since the epoch), for the tab bar.
    pub fn set_state_written(&mut self, at: Option<f64>) {
        self.state_written = at;
    }

    /// When the state file was last read, if known.
    pub fn state_written_at(&self) -> Option<f64> {
        self.state_written
    }

    /// The highlighted session, borrowed, for the details pane.
    pub fn selected_row(&self) -> Option<&Group> {
        self.visible.get(self.model.selected()).and_then(|i| self.groups.get(*i))
    }

    /// The conversation to show, as (harness, key): the highlighted session when it is on disk.
    /// None on the Team tab.
    fn chat_target(&self) -> Option<(String, String)> {
        if self.view != View::Sessions {
            return None;
        }
        let g = self.selected_row().filter(|g| !g.orphan)?;
        Some((g.fmt.clone(), g.key.clone()))
    }

    fn show_in_chat(&mut self, fmt: String, key: String) {
        if self.chat.key != key {
            self.chat.open(&key);
            self.chat_fmt = fmt;
        }
    }

    /// What to ask the conversation's reader for now (`crate::chat::worker`): the newly
    /// highlighted session, then whatever the view needs to draw or search it. A session being
    /// read on the whole screen stays, whatever the list does meanwhile.
    pub fn chat_requests(&mut self) -> Vec<crate::chat::worker::Request> {
        if !matches!(self.mode, Mode::Transcript | Mode::TranscriptSearch) {
            if let Some((fmt, key)) = self.chat_target() {
                self.show_in_chat(fmt, key);
            }
        }
        let mut out = Vec::new();
        if self.chat.seq != self.chat_opened && !self.chat.key.is_empty() {
            self.chat_opened = self.chat.seq;
            out.push(crate::chat::worker::Request::Open {
                seq: self.chat.seq,
                fmt: self.chat_fmt.clone(),
                key: self.chat.key.clone(),
            });
        }
        out.extend(self.chat.wanted());
        out
    }

    /// The reader's answers, oldest first.
    pub fn apply_chat(&mut self, replies: Vec<crate::chat::worker::Reply>) {
        for reply in replies {
            self.chat.apply(reply);
        }
    }

    /// The conversation the preview pane and the whole-screen view draw.
    pub fn chat(&self) -> &crate::chat::view::ChatView {
        &self.chat
    }

    /// The title of the session being read.
    pub fn chat_title(&self) -> (String, String) {
        let title = self.groups.iter().find(|g| g.key == self.chat.key).map(|g| g.title.clone());
        (title.unwrap_or_default(), self.chat_fmt.clone())
    }

    /// Move the highlight to a visible row, for mouse clicks. Out-of-range rows are ignored.
    pub fn select_row(&mut self, idx: usize) {
        if idx < self.visible.len() {
            let delta = idx as isize - self.model.selected() as isize;
            self.move_selection(delta);
        }
    }

    /// Copy counts over every session, for the tab bar: (copies in place, copies whose last write
    /// failed). A copy that was only busy (in use, retried by the daemon) counts as in place.
    pub fn sync_counts(&self) -> (usize, usize) {
        let mut ok = 0;
        let mut failing = 0;
        for s in self.state.sources.values() {
            for t in s.chosen_targets.iter().filter(|t| **t != s.fmt) {
                let problem = s.sync.get(t).map_or("", |e| e.problem.as_str());
                if !problem.is_empty() && !crate::session_cols::is_transient(problem) {
                    failing += 1;
                } else if s.mirrors.contains_key(t) {
                    ok += 1;
                }
            }
        }
        (ok, failing)
    }

    /// Share, or stop sharing, the selected session. With one team on this machine it toggles
    /// that team directly; with several it opens a picker, one row per team, because one
    /// session can live on more than one. Returns the new state when it toggled, None when a
    /// picker opened (or nothing is selected).
    pub fn toggle_mark(&mut self) -> Option<bool> {
        let g = self.selected()?;
        let id = self.state.team_id_of(&g.key);
        if self.teams.is_empty() {
            self.say("no team is configured; join a team to share a session");
            return None;
        }
        if self.share_rows(&id).len() > 1 {
            self.pick_shares = self.state.shares_of(&id);
            self.share_cursor = 0;
            self.dialog_for = Some(g.key);
            self.mode = Mode::SharePick;
            self.say("Space toggles a team; Enter keeps the share set; Esc cancels.");
            return None;
        }
        let space = self.teams[0].clone();
        let now_shared = if self.state.is_shared_with(&id, &space) {
            self.state.unshare(&id, &space);
            false
        } else {
            self.state.share(&id, &space);
            true
        };
        self.say(if now_shared {
            format!("'{}' is now shared with team '{}'", g.title, space)
        } else {
            format!("'{}' is no longer shared with team '{}'", g.title, space)
        });
        self.mark_view_follow(g);
        self.user_dirty = true;
        Some(now_shared)
    }

    /// In the shared-only view, a row that no longer qualifies leaves the list at once.
    fn mark_view_follow(&mut self, g: Group) {
        if self.filter_scope == FilterScope::Marked {
            self.recompute_visible();
            self.rebuild_model_keep(Some(g.key));
        }
    }

    fn handle_share_pick(&mut self, ev: Ev) {
        let rows = self.share_picker_rows();
        let last = rows.len().saturating_sub(1);
        match ev {
            Ev::Esc => {
                self.mode = Mode::Browse;
                self.say("share cancelled");
            }
            Ev::Up | Ev::Char('k') => self.share_cursor = self.share_cursor.saturating_sub(1),
            Ev::Down | Ev::Char('j') => self.share_cursor = (self.share_cursor + 1).min(last),
            Ev::Char(' ') => {
                if let Some(t) = rows.get(self.share_cursor) {
                    if !self.pick_shares.remove(t) {
                        self.pick_shares.insert(t.clone());
                    }
                }
            }
            Ev::Char('a') => self.pick_shares = rows.iter().cloned().collect(),
            Ev::Char('n') => self.pick_shares.clear(),
            Ev::Enter => {
                let Some(g) = self.confirmed_group() else { return };
                let id = self.state.team_id_of(&g.key);
                let chosen = self.pick_shares.clone();
                self.state.set_shares(&id, chosen);
                self.mode = Mode::Browse;
                let current = self.state.shares_of(&id);
                self.say(if current.is_empty() {
                    format!("'{}' is not shared with any team", g.title)
                } else {
                    format!("'{}' is shared with: {}", g.title,
                        current.iter().cloned().collect::<Vec<_>>().join(", "))
                });
                self.mark_view_follow(g);
                self.user_dirty = true;
            }
            _ => {}
        }
    }

    pub fn share_cursor(&self) -> usize { self.share_cursor }
    pub fn share_is_picked(&self, team: &str) -> bool { self.pick_shares.contains(team) }
    pub fn teams(&self) -> &[String] { &self.teams }

    /// The share picker's rows for a conversation: the teams this machine belongs to, and any
    /// team it is still shared with that is not one of them any more, so that share can be untied.
    pub fn share_rows(&self, conversation: &str) -> Vec<String> {
        let mut rows = self.teams.clone();
        for t in self.state.shares_of(conversation) {
            if !rows.contains(&t) {
                rows.push(t);
            }
        }
        rows
    }

    /// `share_rows` for the session the picker was opened for, as it draws them.
    pub fn share_picker_rows(&self) -> Vec<String> {
        self.dialog_group().map(|g| self.share_rows(&self.state.team_id_of(&g.key))).unwrap_or_default()
    }

    /// Why the last pull of `team` failed, if it did.
    pub fn team_problem(&self, team: &str) -> Option<&str> {
        self.team_problems.get(team).map(String::as_str)
    }

    /// The failures of the last pull, by team (set by the caller from the pull's outcome).
    pub fn set_team_problems(&mut self, problems: std::collections::BTreeMap<String, String>) {
        self.team_problems = problems;
    }

    /// Every team record on this machine that can be left, as (label, what leaving removes): each
    /// membership (listed or waiting) and each team managed here. Leaving a membership never
    /// gives up managing the team, and the other way round.
    pub fn leave_rows(&self) -> Vec<(String, LeaveRequest)> {
        use crate::team_join::Standing;
        let mut rows: Vec<(String, LeaveRequest)> = self.team_cards.iter().map(|c| {
            let standing = match &c.standing {
                Standing::Listed { .. } if self.team_problems.contains_key(&c.space) => "refused by the server",
                Standing::Listed { .. } => "listed",
                Standing::Waiting { .. } => "waiting for the admin",
                Standing::Unreadable(_) => "unreadable",
            };
            let who = if c.member.is_empty() { String::new() } else { format!(" as {}@{}", c.member, c.machine) };
            (format!("{}: leave the team on this machine{who} ({standing})", c.space),
             LeaveRequest { team: c.space.clone(), membership: true, admin: false })
        }).collect();
        rows.extend(self.admin_teams.iter().map(|a| (
            format!("{}: stop managing it here (the admin key stays)", a.team),
            LeaveRequest { team: a.team.clone(), membership: false, admin: true },
        )));
        rows
    }

    fn open_leave(&mut self) {
        if self.leave_rows().is_empty() {
            self.say("no team on this machine");
            return;
        }
        self.leave_cursor = 0;
        self.leave_armed = None;
        self.mode = Mode::LeavePick;
        self.say("pick the team to leave; Enter twice leaves it, Esc cancels");
    }

    fn handle_leave_pick(&mut self, ev: Ev) {
        let rows = self.leave_rows();
        let last = rows.len().saturating_sub(1);
        match ev {
            Ev::Esc => {
                self.mode = Mode::Browse;
                self.leave_armed = None;
                self.say("nothing left");
            }
            Ev::Up | Ev::Char('k') => {
                self.leave_cursor = self.leave_cursor.saturating_sub(1);
                self.leave_armed = None;
            }
            Ev::Down | Ev::Char('j') => {
                self.leave_cursor = (self.leave_cursor + 1).min(last);
                self.leave_armed = None;
            }
            Ev::Enter => {
                let Some((label, req)) = rows.get(self.leave_cursor).cloned() else { return };
                if self.leave_armed == Some(self.leave_cursor) {
                    self.leave_armed = None;
                    self.mode = Mode::Browse;
                    self.say(format!("leaving: {label}"));
                    self.leave_request = Some(req);
                } else {
                    self.leave_armed = Some(self.leave_cursor);
                    self.say(if req.membership {
                        format!("press enter again to leave '{}' on this machine; the team and its sessions stay on the server", req.team)
                    } else {
                        format!("press enter again to stop managing '{}' here; the team and the admin key stay", req.team)
                    });
                }
            }
            _ => {}
        }
    }

    /// The leave picker's cursor and the row a first Enter armed, for drawing.
    pub fn leave_cursor(&self) -> usize { self.leave_cursor }
    pub fn leave_armed(&self) -> Option<usize> { self.leave_armed }

    /// A leave the user confirmed, for the caller to carry out (it owns the configuration
    /// directory), once.
    pub fn take_leave_request(&mut self) -> Option<LeaveRequest> {
        self.leave_request.take()
    }

    /// The caller left (or failed to leave) a team. A membership left drops the team from every
    /// share, so nothing stays shared into a team this machine can no longer reach.
    pub fn left_team(&mut self, req: &LeaveRequest, outcome: Result<String, String>) {
        match outcome {
            Ok(done) => {
                let mut msg = done;
                if req.membership {
                    self.team_problems.remove(&req.team);
                    // Only rows this team's pulls brought over leave the list; a conversation
                    // another team holds too stays, as that team's copy.
                    if self.team_copies.iter().any(|c| c.space == req.team) {
                        let before = self.team_rows().len();
                        self.team_copies.retain(|c| c.space != req.team);
                        let gone = before.saturating_sub(self.team_rows().len());
                        if gone > 0 {
                            msg.push_str(&format!("; {gone} of its session(s) left the Team list"));
                        }
                    }
                    let dropped = self.state.drop_team_shares(&req.team);
                    if dropped > 0 {
                        self.user_dirty = true;
                        msg.push_str(&format!("; {dropped} session(s) no longer shared with it"));
                    }
                }
                self.say(msg);
            }
            Err(e) => self.fail(format!("not left: {e}")),
        }
    }

    /// True once the user changed a field the app owns (a mark or a mirror choice), and
    /// clears the flag. The caller saves state only when this returns true.
    pub fn take_user_dirty(&mut self) -> bool {
        std::mem::take(&mut self.user_dirty)
    }

    /// Index of the highlighted session row. The view uses it to draw the cursor.
    pub fn selected_index(&self) -> usize {
        self.model.selected()
    }

    /// Index of the highlighted team row, in `team_rows`.
    pub fn team_index(&self) -> usize {
        self.team_index
    }

    /// Whether the caller found team-server configuration for this run.
    pub fn team_configured(&self) -> bool {
        self.team_configured
    }

    pub fn set_team_configured(&mut self, yes: bool) {
        self.team_configured = yes;
    }

    /// What the command list needs to know about the current state.
    fn palette_ctx(&self) -> palette::Ctx {
        palette::Ctx {
            view: self.view,
            session_selected: self.selected().is_some(),
            session_shared: self.is_selected_marked(),
            team_selected: self.team_selected().is_some(),
            resolve: self.resolve_ready(),
            team_configured: self.team_configured,
            team_to_manage: !self.manageable_teams().is_empty(),
            teams_here: !self.team_cards.is_empty() || !self.admin_teams.is_empty(),
            admin: self.admin,
        }
    }

    /// The command list as the view draws it, filtered by what has been typed.
    pub fn palette_rows(&self) -> Vec<PaletteRow> {
        let ctx = self.palette_ctx();
        palette::filter(&self.palette_query).into_iter().enumerate().map(|(i, action)| {
            let (why, ok) = match palette::enabled(action, &ctx) {
                Ok(()) => (String::new(), true),
                Err(why) => (why.to_string(), false),
            };
            PaletteRow {
                title: palette::title_of(action),
                key: palette::key_of(action),
                why,
                ok,
                highlighted: i == self.palette_cursor,
            }
        }).collect()
    }

    /// Titles of the filtered commands, in shown order.
    pub fn palette_titles(&self) -> Vec<&'static str> {
        palette::filter(&self.palette_query).into_iter().map(|a| palette::title_of(a)).collect()
    }

    /// What has been typed into the command list so far.
    pub fn palette_query(&self) -> &str {
        &self.palette_query
    }

    fn clamp_team_index(&mut self) {
        self.team_index = self.team_index.min(self.team_rows().len().saturating_sub(1));
    }

    /// Move the cursor by `delta` rows, clamped to the list. The caller has already cancelled any
    /// pending delete, so a moved cursor never deletes the row it was armed on.
    fn move_selection(&mut self, delta: isize) {
        let last = self.visible.len().saturating_sub(1) as isize;
        let next = (self.model.selected() as isize).saturating_add(delta).clamp(0, last);
        self.model.select(next as usize);
    }

    /// Move the team cursor by `delta`, clamped to the team list.
    fn move_team(&mut self, delta: isize) {
        let last = self.team_rows().len().saturating_sub(1) as isize;
        let next = (self.team_index as isize).saturating_add(delta).clamp(0, last);
        self.team_index = next as usize;
    }

    /// Ctrl+R on the local tab: re-read every session file and keep the cursor on the same
    /// session, so a title changed in the harness itself (Claude's /rename, omp, Pi) is visible
    /// immediately without waiting for the daemon.
    pub fn refresh_local(&mut self) {
        self.refresh_rows();
        self.say(format!("{} session(s)", self.groups.len()));
    }

    /// Take the daemon-owned parts of a state file into this app: mirror records, scan stamps,
    /// team floors and subagents, so a mirror the daemon just wrote becomes visible without a
    /// restart. The user's choices (shares, chosen targets, deletes) another TUI saved are taken
    /// too, except the ones changed here and not saved yet (`State::absorb_user_choices`).
    pub fn absorb_daemon_state(&mut self, disk: &State) {
        self.state.mirror_keys = disk.mirror_keys.clone();
        self.state.subagents = disk.subagents.clone();
        // A push the daemon just made shows on the Team tab without a ctrl+r.
        let pushed = |s: &State| s.team.values().map(|t| t.pushed_at).fold(0.0, f64::max);
        if pushed(disk) > pushed(&self.state) {
            self.request_team_refresh();
        }
        self.state.team = disk.team.clone();
        self.state.team_seen = disk.team_seen.clone();
        for (key, dsrc) in &disk.sources {
            if let Some(s) = self.state.sources.get_mut(key) {
                s.last_seen_change = dsrc.last_seen_change;
                s.last_hash = dsrc.last_hash.clone();
                s.failures = dsrc.failures;
                s.sync = dsrc.sync.clone();
                s.mirrors = dsrc.mirrors.clone();
                if !dsrc.title.is_empty() { s.title = dsrc.title.clone(); }
                // The daemon holds the entry now; if it later removes it (a promotion turned it
                // into a mirror), this app must let it go instead of saving it back.
                s.tui_created = false;
            } else {
                self.state.sources.insert(key.clone(), dsrc.clone());
            }
        }
        // Adopt the daemon's deletions: an entry it removed stays removed even though this
        // app's memory still holds it. A stale copy here would otherwise be saved back by
        // this app's next save, resurrecting the session with fingerprints from an older
        // binary — which turn-taking would then read as a fresh edit. An entry the TUI itself
        // created (a choice not scanned yet) survives.
        self.state.sources.retain(|key, s| disk.sources.contains_key(key) || s.tui_created);
        self.state.absorb_user_choices(disk);
        // A session deleted here stays forgotten even before the daemon has applied it. If its
        // marker is missing from the file while the record is still there (the daemon saved over
        // this app's save), the marker is saved again.
        if self.state.deleted.keys().any(|k| disk.sources.contains_key(k) && !disk.deleted.contains_key(k)) {
            self.user_dirty = true;
        }
        self.state.forget_deleted(unix_now());
    }

    /// Save the choices made here into the state file: each one made here goes in, every other
    /// one keeps what the file holds (another TUI's choices, the daemon's records), and this app
    /// then shows the merged choices.
    pub fn save_user(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        let before = (self.state.user_choices(), self.state.deleted.clone());
        if let Err(e) = self.state.save_user(path) {
            // Said, and tried again: the choice made is not saved yet.
            self.user_dirty = true;
            self.fail(&format!("cannot save your choices: {e}"));
            return Err(e);
        }
        if (self.state.user_choices(), self.state.deleted.clone()) != before {
            self.refresh_rows();
        }
        Ok(())
    }

    /// Fold a pre-multi-team `marked` list into shares (`State::migrate_legacy_team_state`). The
    /// folded shares are this app's own change, so they go out with its next save.
    pub fn migrate_legacy_team_state(&mut self, teams: &[String]) {
        let had = !self.state.legacy_marked.is_empty();
        self.state.migrate_legacy_team_state(teams);
        if had && self.state.legacy_marked.is_empty() {
            self.user_dirty = true;
        }
    }

    /// Re-list the local sessions and keep the cursor on the same session, without a status
    /// message. Used for the background refresh after absorbing the daemon's state.
    pub fn refresh_rows(&mut self) {
        let keep = self.selected().map(|g| g.key.clone());
        self.groups = self.list();
        self.recompute_visible();
        self.rebuild_model_keep(keep);
    }

    /// Rebuild the list after a change on disk. The cursor keeps its session when it is still
    /// listed, and otherwise keeps its row position (a delete does not jump back to the top).
    fn reload(&mut self) {
        let keep = self.selected().map(|g| g.key.clone());
        let index = self.model.selected();
        self.groups = self.list();
        self.recompute_visible();
        let found = keep.and_then(|k| self.visible.iter().position(|i| self.groups[*i].key == k));
        self.model = Model::new(self.visible.iter().map(|i| self.groups[*i].title.clone()).collect());
        self.model.select(found.unwrap_or(index).min(self.visible.len().saturating_sub(1)));
    }

    /// Cancel an armed delete. Any key other than ctrl+d does this, in every mode.
    fn disarm(&mut self, now: Instant) {
        if self.model.armed().is_some() {
            self.model.press(Key::Other, now);
            if self.status_msg.starts_with("Press ctrl+d again") {
                self.say("delete cancelled");
            }
        }
    }

    pub fn handle(&mut self, ev: Ev, now: Instant) {
        // ctrl+c is copy here, since raw mode lets us intercept it cleanly: it copies the
        // selected session's path and says how to quit; it does not quit.
        if ev == Ev::CtrlC && self.mode != Mode::Confirm {
            self.disarm(now);
            self.copy_selected_path();
            return;
        }
        // ctrl+t opens the colour scheme picker from anywhere except the questions and dialogs
        // that own the screen; inside them it stays out of the way.
        if ev == Ev::Theme && !matches!(self.mode, Mode::Confirm | Mode::Form | Mode::Qr | Mode::Members | Mode::Resolve | Mode::Transcript | Mode::TranscriptSearch) {
            self.disarm(now);
            self.open_theme();
            return;
        }
        // The first ctrl+d arms and only an immediate second one deletes. Anything typed in
        // between, in any mode, cancels the arm, so a stale arm cannot fire later. Esc on an
        // armed delete does only that, so backing out of a delete never closes the TUI.
        if ev != Ev::CtrlD {
            let was_armed = self.model.armed().is_some();
            self.disarm(now);
            if was_armed && ev == Ev::Esc && self.mode == Mode::Browse {
                return;
            }
        }
        match self.mode {
            Mode::Confirm => self.handle_confirm(ev),
            Mode::Rename => self.handle_rename(ev),
            Mode::Settings => self.handle_settings(ev),
            Mode::Palette => self.handle_palette(ev, now),
            Mode::SessionMenu => self.handle_session_menu(ev, now),
            Mode::MirrorPick => self.handle_mirror_pick(ev),
            Mode::Theme => self.handle_theme(ev),
            Mode::Form => self.handle_form(ev),
            Mode::Qr => self.handle_qr(ev),
            Mode::Members => self.handle_members(ev),
            Mode::Filter => self.handle_filter(ev),
            Mode::QueuePrompt => self.handle_queue_prompt(ev),
            Mode::Help => self.handle_help(ev),
            Mode::Transcript => self.handle_transcript(ev),
            Mode::TranscriptSearch => self.handle_transcript_search(ev),
            Mode::DeleteConfirm => self.handle_delete_confirm(ev),
            Mode::SharePick => self.handle_share_pick(ev),
            Mode::LeavePick => self.handle_leave_pick(ev),
            Mode::Resolve => self.handle_resolve(ev),
            Mode::Browse => self.handle_browse(ev, now),
        }
    }

    /// Ctrl+C's job: put the selected session's file on the clipboard and remind the user that
    /// quitting is done with q, not ctrl+c.
    fn copy_selected_path(&mut self) {
        let Some(g) = self.selected() else {
            self.say("nothing selected; press q to quit");
            return;
        };
        let path = g.key.clone();
        match crate::clipboard::copy(&path) {
            // On the conversation's screen q goes back, not out.
            Ok(()) if self.mode == Mode::Transcript => self.say(format!("copied {} to the clipboard", path)),
            Ok(()) => self.say(format!("copied {} to the clipboard; press q to quit", path)),
            Err(e) => self.fail(format!("could not copy to the clipboard: {e}; press q to quit")),
        }
    }

    fn handle_browse(&mut self, ev: Ev, now: Instant) {
        match ev {
            // Local refresh needs no network: re-list the files so a rename made in the harness
            // itself appears. The team refresh needs the server client, which the caller supplies.
            Ev::CtrlR => match self.view {
                View::Sessions => self.refresh_local(),
                View::Team => self.refresh_requested = true,
                View::Machines => self.refresh_machines_now(),
            },
            Ev::OpenEnroll => self.open_form(Kind::Enroll, &[]),
            Ev::OpenFolder => self.begin_inbox_edit(),
            Ev::OpenRegister => self.open_form(Kind::Register, &[]),
            Ev::OpenInvite => self.open_invite(),
            Ev::OpenMembers => self.open_members(),
            Ev::OpenLeave => self.open_leave(),
            Ev::OpenResolve => self.open_resolve(),
            Ev::CtrlD => {
                if self.view != View::Sessions {
                    self.say("delete works on local sessions only; press tab");
                    return;
                }
                let Some(g) = self.selected() else {
                    self.say("nothing selected");
                    return;
                };
                if self.model.press(Key::CtrlD, now).is_some() {
                    // The arm fires into a confirmation, not straight into deletion: the dialog
                    // names the session and says what stays (mirrors, the team's sealed copies).
                    self.armed_delete = Some(g.key.clone());
                    self.mode = Mode::DeleteConfirm;
                    self.say("");
                } else {
                    self.say(format!("Press ctrl+d again to DELETE '{}'. Any other key cancels.", g.title));
                }
            }
            Ev::Up | Ev::Char('k') => self.move_cursor(-1),
            Ev::Down | Ev::Char('j') => self.move_cursor(1),
            Ev::PageUp => self.move_cursor(-10),
            Ev::PageDown => self.move_cursor(10),
            Ev::Home => self.move_cursor(isize::MIN / 2),
            Ev::End => self.move_cursor(isize::MAX / 2),
            // The preview scrolls by a few lines; the drawing measured how far it can go.
            Ev::PreviewUp => self.chat.scroll(-3),
            Ev::PreviewDown => self.chat.scroll(3),
            Ev::Char('t') => self.open_transcript(),
            // Enter on a local session opens its options; ctrl+p always opens the command list.
            // Tab switches the pane.
            Ev::Enter if self.view == View::Sessions && self.selected().is_some() => self.open_session_menu(),
            Ev::Enter if self.view == View::Team => self.enter_team(),
            Ev::Enter if self.view == View::Machines => self.enter_machine(false),
            Ev::Enter | Ev::CtrlP => self.open_palette(),
            Ev::Tab => self.switch_view(),
            Ev::Char('i') => match self.view {
                View::Sessions | View::Machines => self.say("team sessions are on the Team tab; press tab"),
                View::Team => self.ask_import(),
            },
            Ev::Char('m') => {
                if self.view != View::Sessions {
                    self.say("marking works on local sessions only; press tab");
                    return;
                }
                self.toggle_mark();
            }
            Ev::Char('o') if self.view == View::Machines => self.enter_machine(true),
            Ev::Char('p') if self.view == View::Machines => self.open_queue_prompt(),
            // o opens the selected session in herdr: its tab if one runs it, else a new tab that resumes it.
            Ev::Char('o') => self.open_in_herdr(),
            // s opens the share picker (explicit team choice); u stops sharing everywhere.
            Ev::Char('s') => {
                if self.view != View::Sessions {
                    self.say("sharing a session starts from the Sessions tab");
                    return;
                }
                if self.teams.is_empty() {
                    self.say("no team is configured; join a team to share a session");
                    return;
                }
                if let Some(g) = self.selected() {
                    let id = self.state.team_id_of(&g.key);
                    self.pick_shares = self.state.shares_of(&id);
                    self.share_cursor = 0;
                    self.dialog_for = Some(g.key);
                    self.mode = Mode::SharePick;
                    self.say("Space toggles a team; Enter keeps the share set; Esc cancels.");
                }
            }
            Ev::Char('u') => {
                if self.view != View::Sessions {
                    self.say("sharing a session starts from the Sessions tab");
                    return;
                }
                if let Some(g) = self.selected() {
                    let id = self.state.team_id_of(&g.key);
                    if self.state.shares_of(&id).is_empty() {
                        self.say(format!("'{}' is not shared with any team", g.title));
                        return;
                    }
                    self.state.set_shares(&id, Default::default());
                    self.say(format!("'{}' is no longer shared with any team", g.title));
                    self.mark_view_follow(g);
                    self.user_dirty = true;
                }
            }
            // `/` opens the filter at the status line; `f` cycles which subset is listed.
            Ev::Char('/') => {
                if self.view != View::Sessions {
                    self.say("the filter works on local sessions only; press tab");
                    return;
                }
                self.mode = Mode::Filter;
                self.filter_status();
            }
            Ev::Char('f') => {
                if self.view != View::Sessions {
                    self.say("the view cycle works on local sessions only; press tab");
                    return;
                }
                self.filter_scope = self.filter_scope.next();
                self.recompute_visible();
                self.rebuild_model_keep(None);
                self.say(format!(
                    "view: {}, {} of {} session(s)",
                    self.filter_scope.label(), self.visible.len(), self.groups.len()
                ));
            }
            Ev::Char('?') => self.open_help(),
            Ev::Char('r') => {
                if self.view != View::Sessions {
                    self.say("renaming works on local sessions only; press tab");
                    return;
                }
                let Some(g) = self.selected() else { return };
                self.input = g.title.clone();
                self.dialog_for = Some(g.key);
                self.mode = Mode::Rename;
                self.say("Enter a new name; Esc cancels.");
            }
            // Esc backs out one step: a kept filter first, then the TUI itself, so a popup that
            // runs it (herdr's ctrl+alt+s) closes the way every other popup does.
            Ev::Esc if !self.filter_text.is_empty() => {
                self.filter_text.clear();
                self.recompute_visible();
                self.rebuild_model_keep(None);
                self.say("filter cleared");
            }
            Ev::Char('q') | Ev::Esc => {
                self.quit = true;
            }
            _ => {}
        }
    }

    /// Move whichever cursor belongs to the current list.
    fn move_cursor(&mut self, delta: isize) {
        match self.view {
            View::Sessions => self.move_selection(delta),
            View::Team => self.move_team(delta),
            View::Machines => self.move_machines(delta),
        }
    }

    /// Typing into the session filter. The list narrows live; Enter keeps it, Esc clears it.
    fn handle_filter(&mut self, ev: Ev) {
        match ev {
            Ev::Char(c) => {
                self.filter_text.push(c);
                self.recompute_visible();
                self.rebuild_model_keep(None);
                self.filter_status();
            }
            Ev::Backspace => {
                self.filter_text.pop();
                self.recompute_visible();
                self.rebuild_model_keep(None);
                self.filter_status();
            }
            Ev::Enter => {
                self.mode = Mode::Browse;
                self.filter_status();
                let kept = format!("{}; press / then esc to clear", self.status_msg.clone());
                self.say(kept);
            }
            Ev::Esc => {
                self.filter_text.clear();
                self.recompute_visible();
                self.rebuild_model_keep(None);
                self.mode = Mode::Browse;
                self.say("filter cleared");
            }
            _ => {}
        }
    }

    /// Open the `?` overlay naming the keys of the current tab.
    fn open_help(&mut self) {
        self.mode = Mode::Help;
        self.say("");
    }
    fn handle_help(&mut self, ev: Ev) {
        match ev {
            Ev::Esc | Ev::Char('?') | Ev::Enter => self.mode = Mode::Browse,
            _ => {}
        }
    }

    /// Open the selected session's conversation on the whole screen. The preview beside the list
    /// and this view are one: a scrolled preview opens where it was.
    fn open_transcript(&mut self) {
        if self.view != View::Sessions {
            self.say("reading a conversation starts from the Sessions tab");
            return;
        }
        let Some((fmt, key)) = self.chat_target() else {
            self.say("nothing to read: no session file is selected");
            return;
        };
        self.show_in_chat(fmt, key);
        self.mode = Mode::Transcript;
        self.say("");
    }

    fn handle_transcript(&mut self, ev: Ev) {
        let chat = &mut self.chat;
        match ev {
            // Esc drops a search first, then leaves.
            Ev::Esc if !chat.search.query.is_empty() => chat.clear_search(),
            Ev::Esc | Ev::Char('q') | Ev::Char('t') => self.mode = Mode::Browse,
            Ev::Up | Ev::Char('k') => chat.scroll(-1),
            Ev::Down | Ev::Char('j') => chat.scroll(1),
            Ev::PreviewUp => chat.scroll(-3),
            Ev::PreviewDown => chat.scroll(3),
            Ev::PageUp | Ev::Char('b') => chat.page(true),
            Ev::PageDown | Ev::Char(' ') => chat.page(false),
            Ev::Home | Ev::Char('g') => chat.home(),
            Ev::End | Ev::Char('G') => chat.end(),
            Ev::Left | Ev::Char('[') => chat.question(true),
            Ev::Right | Ev::Char(']') => chat.question(false),
            Ev::Char('n') => chat.step(true),
            Ev::Char('N') => chat.step(false),
            Ev::Char('/') => {
                self.chat_input = chat.search.query.clone();
                self.mode = Mode::TranscriptSearch;
            }
            _ => {}
        }
    }

    /// Typing what to search the conversation for.
    fn handle_transcript_search(&mut self, ev: Ev) {
        match ev {
            Ev::Char(c) => self.chat_input.push(c),
            Ev::Backspace => {
                self.chat_input.pop();
            }
            Ev::Enter => {
                self.chat.find(&self.chat_input);
                self.mode = Mode::Transcript;
            }
            Ev::Esc => self.mode = Mode::Transcript,
            _ => {}
        }
    }

    /// What is being typed to search the conversation for.
    pub fn chat_input(&self) -> &str {
        &self.chat_input
    }

    /// The delete confirmation: a deliberate key deletes what was named, anything else cancels.
    fn handle_delete_confirm(&mut self, ev: Ev) {
        let Some(key) = self.armed_delete.take() else { self.mode = Mode::Browse; return };
        match ev {
            Ev::CtrlD | Ev::Enter | Ev::Char('y') => {
                self.mode = Mode::Browse;
                if let Some(g) = self.groups.iter().find(|g| g.key == key).cloned() {
                    self.delete_selected(&g);
                } else {
                    self.say("that session is not listed any more");
                }
            }
            _ => {
                self.mode = Mode::Browse;
                self.say("delete cancelled");
            }
        }
    }

    /// What the delete dialog shows: the session and exactly what is and is not removed.
    pub fn delete_preview(&self) -> Option<(String, String)> {
        let key = self.armed_delete.as_ref()?;
        let g = self.groups.iter().find(|g| &g.key == key)?;
        Some((g.title.clone(), g.key.clone()))
    }

    /// The `?` overlay's contents: one `(keys, what)` per line, for the tab being shown.
    pub fn help_lines(&self) -> Vec<(&'static str, &'static str)> {
        match self.view {
            View::Sessions => vec![
                ("enter", "open the selected session's menu (rename, mark, mirror, delete)"),
                ("o", "open the session in herdr: focus its tab, or resume it in a new one"),
                ("m", "mark / unmark the session for the team push"),
                ("/", "filter the list by title; enter keeps it, esc clears it"),
                ("f", "cycle what is listed: all, marked, mirrored, failing"),
                ("ctrl+r", "re-list the files, so harness-side renames show"),
                ("t", "read the whole conversation: scroll, search, jump between your questions"),
                ("shift+↑↓", "scroll the conversation in the details pane (wide screens)"),
                ("ctrl+d", "delete the session's source file (press twice); mirrors stay"),
                ("ctrl+c", "copy the session's path; runs in every mode"),
                ("ctrl+t", "change the colour scheme"),
                ("tab", "switch to the team list"),
                ("ctrl+p", "open the command list"),
                ("q / esc", "quit (esc clears a kept filter first)"),
            ],
            View::Team => vec![
                ("enter", "resolve the selected behind or diverged conversation: keep mine, take theirs, or fork"),
                ("i", "import the team copy of a conversation this machine does not hold"),
                ("ctrl+r", "pull the team's verified sessions from the server"),
                ("tab", "switch to the machines list"),
                ("ctrl+p", "open the command list"),
                ("q / esc", "quit"),
            ],
            View::Machines => vec![
                ("enter", "attach to the selected conversation in a new herdr tab (a closed one stays closed)"),
                ("o", "attach to it, and open a closed conversation there"),
                ("p", "queue a prompt to its machine: typed once, when its turn allows"),
                ("ctrl+r", "refresh every machine's conversation list now"),
                ("tab", "switch to the sessions list"),
                ("ctrl+p", "open the command list"),
                ("q / esc", "quit"),
            ],
        }
    }

    /// Switch between the local list and the team list. Each keeps its own cursor.
    fn switch_view(&mut self) {
        // Tab only moves between the views: Sessions, Team, Machines, and back. Opening a bridge session from
        // Machines ends the popup on its own (see `run_pending_attach`).
        self.view = match self.view {
            View::Sessions => View::Team,
            View::Team => View::Machines,
            View::Machines => View::Sessions,
        };
        self.prefs_dirty = true;
        // Opening the Team tab shows what the team holds now, not what this run saw a while ago.
        if self.view == View::Team && self.team_configured && self.team_pull_is_stale(Instant::now()) {
            self.refresh_requested = true;
        }
    }

    /// Whether the Team list should be pulled again before it is looked at: never pulled this run,
    /// or pulled more than [`TEAM_LIST_FRESH`] ago.
    fn team_pull_is_stale(&self, now: Instant) -> bool {
        self.last_pull.map_or(true, |(at, _, _)| now.saturating_duration_since(at) > TEAM_LIST_FRESH)
    }

    /// Ask for a team pull at the next frame (the TUI does it at start, so the Team tab is never
    /// empty only because nothing was pulled yet). Only with a team configured.
    pub fn request_team_refresh(&mut self) {
        if self.team_configured {
            self.refresh_requested = true;
        }
    }

    /// Restore last-run taste before the first draw. An unknown theme name falls back to
    /// whatever this run already has; a view value always applies.
    pub fn restore_prefs(&mut self, theme: Option<String>, view: Option<View>) {
        if let Some(t) = theme {
            if crate::theme::names_sorted().iter().any(|n| n == &t) {
                self.theme_name = t;
            }
        }
        if let Some(v) = view {
            self.view = v;
        }
    }

    /// Whether the taste changed since the caller last persisted it, and clear that flag.
    pub fn take_prefs_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.prefs_dirty, false)
    }

    // ----- the command list ---------------------------------------------------------------

    /// Open the command list over the current view.
    fn open_palette(&mut self) {
        if self.mode == Mode::Palette {
            return;
        }
        self.palette_query.clear();
        self.palette_cursor = 0;
        self.mode = Mode::Palette;
        self.say("Enter runs the highlighted command; Esc closes.");
    }


    /// The session menu options, in display order. Each runs the same event its normal key sends.
    pub fn session_menu_rows(&self) -> Vec<(&'static str, &'static str)> {
        vec![
            ("Open in herdr", "o"),
            ("Rename", "r"),
            ("Mark / unmark for team", "m"),
            ("Mirror to harness", ""),
            ("Show transcript", "t"),
            ("Copy its path", "ctrl+c"),
            ("Delete", "ctrl+d"),
        ]
    }

    fn open_session_menu(&mut self) {
        self.dialog_for = self.selected().map(|g| g.key);
        self.menu_cursor = 0;
        self.mode = Mode::SessionMenu;
        self.say("Enter runs the highlighted option; Esc closes.");
    }

    fn close_session_menu(&mut self) {
        self.menu_cursor = 0;
        self.mode = Mode::Browse;
    }

    fn handle_session_menu(&mut self, ev: Ev, now: Instant) {
        let rows = self.session_menu_rows().len();
        match ev {
            Ev::Esc => self.close_session_menu(),
            Ev::Up | Ev::Char('k') => self.menu_cursor = self.menu_cursor.saturating_sub(1),
            Ev::Down | Ev::Char('j') => self.menu_cursor = (self.menu_cursor + 1).min(rows - 1),
            Ev::Enter => {
                let choice = self.menu_cursor;
                self.close_session_menu();
                // The options act on the highlighted row: it must still be the session the menu was opened for.
                if self.selected().map(|g| g.key) != self.dialog_for {
                    self.say("the list changed; nothing was done, select it again");
                    return;
                }
                match choice {
                    0 => self.handle(Ev::Char('o'), now),
                    1 => self.handle(Ev::Char('r'), now),
                    2 => self.handle(Ev::Char('m'), now),
                    3 => self.open_mirror_pick(),
                    4 => self.open_transcript(),
                    5 => self.copy_selected_path(),
                    6 => self.handle(Ev::CtrlD, now),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Open the selected session in herdr (see `herdr_open`): focus the tab that already runs it,
    /// or open a tab that resumes it. Success leaves the TUI, so the popup closes onto that tab.
    /// The herdr calls take a moment (each is a process), so this only says what is about to
    /// happen; the caller draws that, then calls [`App::run_pending_open`].
    fn open_in_herdr(&mut self) {
        if self.view != View::Sessions {
            self.say("herdr opens local sessions; press tab");
            return;
        }
        let Some(g) = self.selected() else {
            self.say("nothing selected");
            return;
        };
        if g.orphan {
            self.fail(format!("'{}' is no longer on disk, so there is nothing to open", g.title));
            return;
        }
        // A copy the team has gone past (it went on and was closed on another machine) would resume without the
        // newer turns, and the next turn here would diverge: it is caught up first, which makes no fork.
        let conversation = crate::harness::get(&g.fmt).and_then(|h| h.id_in(&g.key));
        let behind = conversation.is_some_and(|c| {
            self.team_rows().iter().any(|r| r.conversation == c && r.here && r.state == team_tab::RowState::Behind)
        });
        if behind {
            self.fail(format!(
                "'{}' is behind the team copy: another machine went on with it. Catch it up first (Team tab, Enter, 1: no fork is made), then open it",
                g.title
            ));
            return;
        }
        match herdr_open::plan(&self.roots.locations, &self.roots.home, &g.fmt, &g.key, &g.title) {
            Ok(plan) => {
                self.say(format!("opening '{}' in herdr…", plan.label));
                self.pending_open = Some(plan);
            }
            Err(e) => self.fail(e),
        }
    }

    /// Whether an "Open in herdr" waits for [`App::run_pending_open`].
    pub fn has_pending_open(&self) -> bool {
        self.pending_open.is_some()
    }

    /// Run the "Open in herdr" the last key asked for.
    pub fn run_pending_open(&mut self) {
        let Some(plan) = self.pending_open.take() else { return };
        let shell = herdr_open::PaneShell::current(&self.roots.home);
        match herdr_open::open(&self.herdr, &plan, shell, herdr_open::Detect::platform()) {
            Ok(opened) => {
                self.say(opened.message(&plan));
                self.quit = true;
            }
            Err(e) => self.fail(e),
        }
    }

    /// Open the mirror-target picker for the selected session. Targets are the harnesses installed
    /// here (passed in by the caller), minus the session's own format. The ticks start from what
    /// the session already has — its saved choice plus its existing mirrors — never from
    /// everything: one stray Enter must not mirror a session everywhere.
    fn open_mirror_pick(&mut self) {
        let Some(g) = self.selected() else { return };
        let own = g.fmt.clone();
        let offered: Vec<String> = self.installed_targets.iter().filter(|t| **t != own).cloned().collect();
        let mut chosen = std::collections::BTreeSet::new();
        if let Some(src) = self.state.sources.get(&g.key) {
            chosen.extend(src.chosen_targets.iter().filter(|t| offered.contains(t)).cloned());
        }
        chosen.extend(g.mirrors.iter().map(|(t, _)| t).filter(|t| offered.contains(t)).cloned());
        self.dialog_for = Some(g.key);
        self.pick_chosen = chosen;
        self.pick_cursor = 0;
        self.mode = Mode::MirrorPick;
        self.say("Space toggles a harness; Enter mirrors the session into the ticked ones; Esc cancels.");
    }

    fn handle_mirror_pick(&mut self, ev: Ev) {
        let targets = self.picker_targets();
        let rows = targets.len();
        match ev {
            Ev::Esc => {
                self.mode = Mode::Browse;
                self.say("mirror cancelled");
            }
            Ev::Up | Ev::Char('k') => self.pick_cursor = self.pick_cursor.saturating_sub(1),
            Ev::Down | Ev::Char('j') => self.pick_cursor = (self.pick_cursor + 1).min(rows.saturating_sub(1)),
            Ev::Char(' ') => {
                if let Some(t) = targets.get(self.pick_cursor) {
                    if !self.pick_chosen.remove(t) {
                        self.pick_chosen.insert(t.clone());
                    }
                }
            }
            Ev::Char('a') => self.pick_chosen = targets.iter().cloned().collect(),
            Ev::Char('n') => self.pick_chosen.clear(),
            Ev::Enter => {
                let chosen: Vec<String> = self.pick_chosen.iter().cloned().collect();
                self.mode = Mode::Browse;
                self.save_chosen_targets(chosen);
            }
            _ => {}
        }
    }

    /// What a picker row is right now, so the user sees what unticking stops: `mirrored` when a
    /// mirror file exists, `chosen` when only the saved intent is there. None when neither.
    pub fn pick_row_note(&self, t: &str) -> Option<&'static str> {
        let g = self.dialog_group()?;
        if g.mirrors.iter().any(|(m, _)| m == t) {
            return Some("mirrored");
        }
        if self.state.sources.get(&g.key).map_or(false, |s| s.chosen_targets.contains(t)) {
            return Some("chosen");
        }
        None
    }

    /// Harness targets offered by the picker: the installed harnesses except the session's own.
    pub fn picker_targets(&self) -> Vec<String> {
        let own = self.dialog_group().map(|g| g.fmt).unwrap_or_default();
        self.installed_targets.iter().filter(|t| **t != own).cloned().collect()
    }

    /// The harnesses installed on this machine, as format names. Set by the caller at start-up.
    pub fn set_installed_targets(&mut self, targets: Vec<String>) {
        self.installed_targets = targets;
    }

    /// Replace the herdr client "Open in herdr" uses. Tests drive a fake herdr through this.
    pub fn set_herdr(&mut self, herdr: herdr_open::Herdr) {
        self.herdr = herdr;
    }

    pub fn menu_cursor(&self) -> usize { self.menu_cursor }
    pub fn pick_cursor(&self) -> usize { self.pick_cursor }
    pub fn pick_is_chosen(&self, t: &str) -> bool { self.pick_chosen.contains(t) }

    /// Record the harnesses the user ticked for the selected session. The daemon reads these on its
    /// next pass and keeps those mirrors in sync; an empty choice removes the session's mirror
    /// intent, so nothing is written for it. The state is saved by the caller's normal save.
    fn save_chosen_targets(&mut self, chosen: Vec<String>) {
        let Some(g) = self.confirmed_group() else { return };
        let title = g.title.clone();
        // The session may not be in state yet (the daemon records sources on its first pass).
        // `choose_targets` creates the entry now so the choice is never lost.
        self.state.choose_targets(&g.fmt, &g.key, &chosen);
        self.user_dirty = true;
        self.say(if chosen.is_empty() {
            format!("'{title}' will not be mirrored anywhere")
        } else {
            format!("'{title}' will be kept in sync with: {}", chosen.join(", "))
        });
    }

    /// Leave the command list without running anything.
    fn close_palette(&mut self) {
        self.palette_query.clear();
        self.palette_cursor = 0;
        self.mode = Mode::Browse;
    }

    /// Run the highlighted command. A command that cannot run here keeps the list open and
    /// the reason is shown; a usable one closes it and acts like the usual key was pressed.
    fn run_palette_choice(&mut self, now: Instant) {
        let filtered = palette::filter(&self.palette_query);
        let Some(&action) = filtered.get(self.palette_cursor) else { return };
        let ctx = self.palette_ctx();
        if let Err(reason) = palette::enabled(action, &ctx) {
            self.say(format!("{} not available here: {reason}", palette::title_of(action)));
            return;
        }
        let ev = palette::event_of(action);
        self.close_palette();
        self.handle(ev, now);
    }

    fn handle_palette(&mut self, ev: Ev, now: Instant) {
        match ev {
            Ev::Enter => self.run_palette_choice(now),
            Ev::CtrlP | Ev::Esc => self.close_palette(),
            Ev::Char(c) => {
                self.palette_query.push(c);
                self.palette_cursor = 0;
            }
            Ev::Backspace => {
                self.palette_query.pop();
                self.palette_cursor = 0;
            }
            Ev::Up | Ev::PageUp => self.move_palette(-1),
            Ev::Down | Ev::PageDown => self.move_palette(1),
            Ev::Home => self.move_palette(isize::MIN / 2),
            Ev::End => self.move_palette(isize::MAX / 2),
            _ => {}
        }
    }

    fn move_palette(&mut self, delta: isize) {
        let last = palette::filter(&self.palette_query).len().saturating_sub(1) as isize;
        self.palette_cursor = ((self.palette_cursor as isize).saturating_add(delta).clamp(0, last)) as usize;
    }

    // ----- the colour scheme picker --------------------------------------------------------

    /// The name of the colour scheme in use.
    pub fn theme_name(&self) -> &str {
        &self.theme_name
    }

    /// The scheme object the view uses.
    pub fn theme(&self) -> &'static crate::theme::Theme {
        crate::theme::by(&self.theme_name)
    }

    /// The scheme the cursor sits on and whether it is the one in use.
    pub fn theme_highlighted(&self) -> (String, bool) {
        let names = crate::theme::names_sorted();
        let name = names.get(self.theme_cursor).unwrap_or(&crate::theme::DEFAULT).to_string();
        let is_current = name == self.theme_name;
        (name, is_current)
    }

    /// Index of the scheme the cursor sits on in the picker.
    pub fn theme_cursor(&self) -> usize {
        self.theme_cursor
    }

    /// What the open form dialog shows, or None when it is closed.
    pub fn form_view(&self) -> Option<FormView> {
        let f = self.form.as_ref()?;
        Some(FormView {
            kind: f.kind,
            cursor: f.cursor,
            fields: f.entries().into_iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            examples: f.fields.iter().map(|x| x.example).collect(),
            help: f.current().map_or("", |x| x.help),
        })
    }

    /// The (team, uri) pair the QR dialog draws, or None.
    pub fn qr_data(&self) -> Option<(String, String)> {
        self.qr.clone()
    }

    /// Open the picker over whatever is on screen. The scheme in use is remembered until the
    /// dialog closes, so Esc can restore it.
    fn open_theme(&mut self) {
        if self.mode == Mode::Theme { return; }
        if self.theme_original.is_none() {
            self.theme_original = Some(self.theme_name.clone());
        }
        let names = crate::theme::names_sorted();
        self.theme_cursor = names.iter().position(|n| *n == self.theme_name).unwrap_or(0);
        self.mode = Mode::Theme;
        self.say("up/down preview · enter apply · esc revert");
    }

    fn handle_theme(&mut self, ev: Ev) {
        let names = crate::theme::names_sorted();
        let last = names.len().saturating_sub(1);
        match ev {
            Ev::Enter => {
                let (name, _) = self.theme_highlighted();
                self.theme_name = name;
                self.theme_original = None;
                self.mode = Mode::Browse;
                self.prefs_dirty = true;
                self.say(format!("colour scheme now '{}'", self.theme_name));
            }
            Ev::Esc => {
                if let Some(original) = self.theme_original.take() {
                    self.theme_name = original;
                }
                self.mode = Mode::Browse;
                self.say("");
            }
            Ev::Up | Ev::PageUp | Ev::Char('k') => {
                self.theme_cursor = self.theme_cursor.saturating_sub(1);
                self.theme_name = self.theme_highlighted().0;
            }
            Ev::Down | Ev::PageDown | Ev::Char('j') => {
                self.theme_cursor = (self.theme_cursor + 1).min(last);
                self.theme_name = self.theme_highlighted().0;
            }
            Ev::Home => {
                self.theme_cursor = 0;
                self.theme_name = self.theme_highlighted().0;
            }
            Ev::End => {
                self.theme_cursor = last;
                self.theme_name = self.theme_highlighted().0;
            }
            _ => {}
        }
    }

    // ----- the team dialogs ----------------------------------------------------------------

    /// Open the join/create/invite dialog, optionally with values prefilled by label. The team
    /// server and admin token file last used fill in first, so a dialog does not ask twice.
    pub fn open_form(&mut self, kind: Kind, prefill: &[(&str, &str)]) {
        if self.form.is_some() { return; }
        let mut form = crate::form::Form::new(kind, &[
            ("server url", self.team_server.as_str()),
            ("admin token file", self.admin_token_file.as_str()),
        ]);
        for (name, value) in prefill {
            form.set_value(name, value);
        }
        self.form = Some(form);
        self.mode = Mode::Form;
        self.say("");
    }

    /// A field's current value, or an empty string when the dialog is closed.
    pub fn form_value(&self, name: &str) -> String {
        self.form.as_ref().map_or(String::new(), |f| f.value(name).to_string())
    }

    /// The field the cursor sits on, by index into the dialog's field order.
    pub fn form_cursor(&self) -> usize {
        self.form.as_ref().map_or(0, |f| f.cursor)
    }

    pub fn set_form_value(&mut self, name: &str, value: &str) {
        if let Some(f) = self.form.as_mut() {
            f.set_value(name, value);
        }
    }

    /// Take the request a completed dialog produced, once.
    pub fn take_setup_request(&mut self) -> Option<SetupRequest> {
        std::mem::take(&mut self.setup)
    }

    /// What the caller reports after performing a team dialog: the message the status shows,
    /// and the authenticator QR when a team was created.
    pub fn finish_setup(&mut self, done: SetupDone) {
        self.setup_running = false;
        match done.result {
            Ok(msg) => self.say(msg),
            Err(e) => self.fail(e),
        }
        if let Some((team, uri)) = done.created {
            self.show_qr(&team, &uri);
        }
    }

    fn handle_form(&mut self, ev: Ev) {
        match ev {
            Ev::Tab => {
                if let Some(f) = self.form.as_mut() {
                    f.next();
                }
            }
            Ev::Down => {
                if let Some(f) = self.form.as_mut() {
                    f.next();
                }
            }
            Ev::Up => {
                if let Some(f) = self.form.as_mut() {
                    f.cursor = f.cursor.saturating_sub(1);
                }
            }
            Ev::Char(c) => {
                if let Some(f) = self.form.as_mut() {
                    f.push_char(c);
                }
            }
            Ev::Backspace => {
                if let Some(f) = self.form.as_mut() {
                    f.pop_char();
                }
            }
            Ev::Enter => self.submit_form(),
            Ev::Esc => {
                self.form = None;
                self.mode = Mode::Browse;
                self.say("");
            }
            _ => {}
        }
    }

    fn submit_form(&mut self) {
        let Some(f) = self.form.as_ref() else { return };
        if let Err(reason) = f.validate() {
            self.fail(reason);
            return;
        }
        // One at a time: a second one would drop the first's answer, and with it the one-time authenticator secret.
        if self.setup_running {
            self.fail("the last team setup is still running; wait for its answer");
            return;
        }
        self.setup_running = true;
        let kind = f.kind;
        let values = f.collected();
        self.form = None;
        self.mode = Mode::Browse;
        self.remember_team_fields(&values);
        self.say(match kind {
            Kind::Enroll => "joining the team…",
            Kind::Register => "starting the team…",
            Kind::Invite => "inviting…",
        });
        self.setup = Some(SetupRequest { kind, values });
    }

    /// Keep the server address and admin token file a dialog was given, for the next dialog.
    fn remember_team_fields(&mut self, values: &[(String, String)]) {
        for (name, value) in values {
            if value.is_empty() { continue; }
            match name.as_str() {
                "server url" => self.team_server = value.clone(),
                "admin token file" => self.admin_token_file = value.clone(),
                _ => {}
            }
        }
    }

    // ----- the authenticator QR ------------------------------------------------------------

    /// Show the one-time authenticator QR for a freshly created team.
    pub fn show_qr(&mut self, team: &str, uri: &str) {
        self.qr = Some((team.to_string(), uri.to_string()));
        self.mode = Mode::Qr;
        // A dialog the user was typing in gives way; left open behind the code it would block every later one.
        self.form = None;
    }

    fn handle_qr(&mut self, ev: Ev) {
        match ev {
            // Esc only: the secret cannot be read again, and a key typed into the dialog it covered must not drop it.
            Ev::Esc => {
                self.qr = None;
                self.mode = Mode::Browse;
                self.say("");
            }
            _ => {}
        }
    }

    // ----- team members and invites (admin only) -------------------------------------------

    /// Open the members dialog for the first configured team and ask the server for its list.
    pub fn open_members(&mut self) {
        if self.members.is_some() { return; }
        if self.admin_busy {
            self.fail("the team server is still answering; try again in a moment");
            return;
        }
        let Some(team) = self.manageable_teams().first().cloned() else {
            self.fail("no team to manage here; start one first");
            return;
        };
        let (server, token_file) = self.admin_target(&team);
        if server.is_empty() || token_file.is_empty() {
            self.fail("the team server or admin token file is not known here: start the team from this machine, or set SESYNC_TEAM_URL and SESYNC_ADMIN_TOKEN_FILE");
            return;
        }
        self.members = Some(Members::new(&team));
        self.mode = Mode::Members;
        self.queue_roster();
        self.say(READING_ROSTER);
    }

    /// Open the invite dialog for the first team this machine manages, with that team's server
    /// and admin token file (the command list checks admin).
    fn open_invite(&mut self) {
        let team = self.manageable_teams().first().cloned().unwrap_or_default();
        let (server, token_file) = self.admin_target(&team);
        self.open_form(Kind::Invite, &[
            ("team", team.as_str()), ("server url", server.as_str()), ("admin token file", token_file.as_str()),
        ]);
    }

    /// The teams the admin dialogs can work on: the ones this machine administers, then the
    /// ones it joined, each once.
    pub fn manageable_teams(&self) -> Vec<String> {
        let mut out: Vec<String> = self.admin_teams.iter().map(|t| t.team.clone()).collect();
        for t in &self.teams {
            if !out.contains(t) {
                out.push(t.clone());
            }
        }
        out
    }

    /// The server and admin token file for an admin action on `team`: the ones the team was
    /// created with on this machine, else the dialogs' defaults.
    fn admin_target(&self, team: &str) -> (String, String) {
        let rec = self.admin_teams.iter().find(|t| t.team == team);
        let pick = |own: Option<&String>, default: &String| {
            own.filter(|v| !v.is_empty()).unwrap_or(default).clone()
        };
        (pick(rec.map(|r| &r.server), &self.team_server), pick(rec.map(|r| &r.token_file), &self.admin_token_file))
    }

    /// The teams this machine administers (set by the caller from `team_cli::administered`).
    pub fn set_admin_teams(&mut self, teams: Vec<crate::team_cli::AdminTeam>) {
        self.admin_teams = teams;
    }

    pub fn admin_teams(&self) -> &[crate::team_cli::AdminTeam] {
        &self.admin_teams
    }

    /// Whether the terminal draws without colours (NO_COLOR is set): the QR then paints its light
    /// modules, since no explicit black-on-white can reach the screen. Set by the caller.
    pub fn set_monochrome(&mut self, yes: bool) {
        self.monochrome = yes;
    }

    pub fn monochrome(&self) -> bool {
        self.monochrome
    }

    /// The open members dialog, if any.
    pub fn members(&self) -> Option<&Members> {
        self.members.as_ref()
    }

    /// Whether an admin job is running on the caller's worker.
    pub fn admin_busy(&self) -> bool {
        self.admin_busy
    }

    /// Whether this machine holds the team admin key. Set by the caller.
    pub fn set_admin(&mut self, yes: bool) {
        self.admin = yes;
    }

    /// The team server and admin token file the dialogs and admin jobs use by default.
    pub fn set_team_defaults(&mut self, server: &str, token_file: &str) {
        self.team_server = server.to_string();
        self.admin_token_file = token_file.to_string();
    }

    /// Take the admin job the caller should run on a worker thread, once.
    pub fn take_admin_request(&mut self) -> Option<AdminJob> {
        self.admin_request.take()
    }

    /// What the caller reports after an admin job: the roster to show, or a message to show.
    pub fn finish_admin(&mut self, result: Result<AdminDone, String>) {
        self.admin_busy = false;
        match result {
            Ok(AdminDone::Roster(view)) => {
                self.remember_roster(&view);
                if let Some(m) = self.members.as_mut() {
                    m.set_roster(&view);
                }
                // The list is on screen now; a message from the change that led here stays.
                if self.status() == READING_ROSTER {
                    self.say("");
                }
            }
            Ok(AdminDone::Message(text)) => {
                self.say(text);
                if self.members.is_some() { self.queue_roster(); }
            }
            Err(e) => self.fail(e),
        }
    }

    fn queue_roster(&mut self) {
        let Some(team) = self.members.as_ref().map(|m| m.team.clone()) else { return };
        self.queue_admin(Command::Roster { name: team });
    }

    fn queue_admin(&mut self, command: Command) {
        let team = self.members.as_ref().map(|m| m.team.clone()).unwrap_or_default();
        let (server, token_file) = self.admin_target(&team);
        self.admin_request = Some(AdminJob { command, server, token_file });
        self.admin_busy = true;
    }

    /// Keys in the members dialog. The change keys need two presses on the same row (see
    /// [`Members::press`]); any other key cancels a pending change.
    fn handle_members(&mut self, ev: Ev) {
        let act = match &ev {
            Ev::Char(c) => Act::from_key(*c),
            _ => None,
        };
        if act.is_none() {
            if let Some(m) = self.members.as_mut() { m.disarm(); }
        }
        match ev {
            Ev::Esc => {
                self.members = None;
                self.mode = Mode::Browse;
                self.say("");
            }
            Ev::Up | Ev::Char('k') => self.members_move(-1),
            Ev::Down | Ev::Char('j') => self.members_move(1),
            Ev::CtrlR => {
                if self.admin_busy {
                    self.say("the team server is still answering; wait a moment");
                } else {
                    self.queue_roster();
                    self.say(READING_ROSTER);
                }
            }
            Ev::Char('t') => self.next_members_team(),
            Ev::Char(_) => {
                if let Some(act) = act { self.members_press(act); }
            }
            _ => {}
        }
    }

    fn members_move(&mut self, by: isize) {
        if let Some(m) = self.members.as_mut() { m.move_cursor(by); }
    }

    fn members_press(&mut self, act: Act) {
        if self.admin_busy {
            self.say("the team server is still answering; wait a moment");
            return;
        }
        let step = match self.members.as_mut() {
            Some(m) => m.press(act),
            None => return,
        };
        match step {
            Step::Armed(prompt) => self.say(prompt),
            Step::Refused(why) => self.fail(why),
            Step::Run(command) => {
                self.say("working…");
                self.queue_admin(command);
            }
        }
    }

    /// Move the members dialog to the next configured team, when there is more than one.
    fn next_members_team(&mut self) {
        if self.admin_busy {
            self.say("the team server is still answering; wait a moment");
            return;
        }
        let Some(current) = self.members.as_ref().map(|m| m.team.clone()) else { return };
        let teams = self.manageable_teams();
        if teams.len() < 2 {
            self.say("only one team is managed here");
            return;
        }
        let at = teams.iter().position(|t| *t == current).unwrap_or(0);
        let next = teams[(at + 1) % teams.len()].clone();
        self.members = Some(Members::new(&next));
        self.queue_roster();
        self.say(READING_ROSTER);
    }

    // ----- confirm and rename -------------------------------------------------------------

    /// Confirm or cancel the pending import. Only `y` writes; everything else cancels.
    fn handle_confirm(&mut self, ev: Ev) {
        match ev {
            Ev::Char('y') => {
                let pending = self.pending_import.take();
                self.mode = Mode::Browse;
                if let Some((id, bytes)) = pending {
                    self.import_team_session(&id, &bytes);
                }
            }
            _ => {
                self.pending_import = None;
                self.mode = Mode::Browse;
                self.say("import cancelled");
            }
        }
    }

    fn handle_rename(&mut self, ev: Ev) {
        match ev {
            Ev::Char(c) => self.input.push(c),
            Ev::Backspace => {
                self.input.pop();
            }
            Ev::Esc => {
                self.mode = Mode::Browse;
                self.input.clear();
                self.say("rename cancelled");
            }
            Ev::Enter => {
                let Some(g) = self.confirmed_group() else { return };
                let title = self.input.clone();
                match manage::rename_group_noted(&self.roots, &g, &title, &self.lock_dir, &self.sesync_lock) {
                    Ok((saved, note)) => {
                        self.mode = Mode::Browse;
                        self.input.clear();
                        match note {
                            Some(note) => self.say(format!("renamed to '{saved}'. {note}")),
                            None => self.say(format!("renamed to '{saved}'")),
                        }
                        self.reload();
                    }
                    Err(e) => {
                        // Invalid titles and refusals keep the input open so the user can fix it.
                        self.fail(format!("refused: {e}"));
                    }
                }
            }
            _ => {}
        }
    }

    fn delete_selected(&mut self, g: &Group) {
        // A session already gone (its file, or its row in a harness's store) has nothing left to
        // delete: only its record goes. Anything else is deleted on disk first.
        let removed = if g.orphan {
            Ok(Vec::new())
        } else {
            manage::delete_group(&self.roots, g, &self.lock_dir, &self.sesync_lock)
        };
        match removed {
            Ok(done) => {
                // The record goes with the file, or the session would be listed as missing from
                // now on; its copies stay and are listed as sessions of their own. The daemon
                // learns of it through the saved state.
                let now = unix_now();
                self.state.deleted.insert(g.key.clone(), now);
                self.state.forget_deleted(now);
                self.user_dirty = true;
                self.say(if g.orphan {
                    format!("forgot '{}': it was already gone", g.title)
                } else {
                    format!("deleted {} item(s) for '{}'", done.len(), g.title)
                });
                self.reload();
            }
            Err(e) => self.fail(format!("refused: {e}")),
        }
    }
}

#[allow(dead_code)]
fn _unused(_: ClaimOutcome<()>) {}

/// Seconds since the epoch, for the records that carry wall time.
fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// The status while the members dialog waits for the team's list.
const READING_ROSTER: &str = "reading the team's list…";
