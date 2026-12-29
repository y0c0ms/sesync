//! What the viewer knows and does, without a terminal or a network: answers of a bridge in, acts and screens out.

use super::draw;
use super::input::ViewerKey;
use super::model::*;
use crate::bridge::stream::MOUSE_APP_MODES;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const NOW: f64 = 1_800_000_000_000.0;
const MIN: f64 = 60_000.0;

/// One conversation as `worktree.ps` lists it: its title, its pane's state ("" when no pane runs it), and how many
/// minutes ago it was written.
fn conversation(title: &str, state: &str, minutes: f64) -> Value {
    let agents = if state.is_empty() { json!([]) } else { json!([{ "paneKey": format!("t-{title}"), "state": state, "agentType": "omp", "displayName": "omp: x" }]) };
    json!({ "worktreeId": format!("w::conv-{title}"), "sessionId": title, "conversationAgent": "omp", "repo": "shop",
            "displayName": title, "lastActivityAt": NOW - minutes * MIN, "agents": agents })
}

fn shell(name: &str) -> Value {
    json!({ "worktreeId": "w", "sessionId": null, "repo": "shop", "displayName": "shop", "lastActivityAt": NOW,
            "agents": [{ "paneKey": format!("t-{name}"), "state": "waiting", "agentType": "terminal", "displayName": name }] })
}

fn list(rows: Vec<Value>) -> Value {
    json!({ "worktrees": rows })
}

/// A viewer of the machines `names`, all connected, with nothing listed yet.
fn viewer(names: &[&str]) -> App {
    let mut app = App::new(ViewerKey::default(), "gruvbox (dark)".into(), names.iter().map(|n| n.to_string()).collect(), NOW);
    names.iter().for_each(|n| app.connected(n));
    app.width = 160;
    app
}

/// The usual six: two machines, every state, a shell and a conversation nothing runs.
fn full() -> App {
    let mut app = viewer(&["pc", "tower"]);
    app.here = Some("pc".into());
    app.listed("pc", &list(vec![
        conversation("Fix the login", "waiting", 30.0),
        conversation("Rate limiter per key", "blocked", 9.0),
        conversation("Old notes", "", 9000.0),
        shell("bash"),
    ]));
    app.listed("tower", &list(vec![conversation("Run the benchmarks", "working", 0.5), conversation("Rotate staging keys", "done", 4.0)]));
    app
}

fn id(app: &App, title: &str) -> Id {
    app.sessions.iter().find(|s| s.title == title).unwrap_or_else(|| panic!("no {title}")).id.clone()
}

fn open(app: &mut App, title: &str) -> Id {
    let id = id(app, title);
    app.open(id.clone(), title.into());
    id
}

fn titles(app: &App) -> Vec<&str> {
    app.order().iter().map(|s| s.title.as_str()).collect()
}

fn tabs(app: &App) -> Vec<&str> {
    app.tabs.iter().map(|t| t.title.as_str()).collect()
}

fn press(app: &mut App, keys: &str) -> Vec<Act> {
    app.keys(keys.as_bytes().to_vec())
}

fn screen(app: &mut App, id: &Id, text: &str) {
    app.screen(id, &json!({ "type": "scrollback", "serialized": text, "cols": 100, "rows": 30 }));
}

/// Draw in a window of `w` by `h`; its rows as text.
fn drawn(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    draw::draw(&mut buf, app);
    rows_of(&buf)
}

fn rows_of(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect()
}

fn hit(app: &App, wanted: &Hit) -> (u16, u16) {
    let (r, _) = app.hits.iter().rev().find(|(_, h)| h == wanted).unwrap_or_else(|| panic!("{wanted:?} is not on the screen"));
    (r.x, r.y)
}

fn click(app: &mut App, at: (u16, u16)) -> Vec<Act> {
    let now = Instant::now();
    let mut acts = app.mouse(0, at.0, at.1, true, now);
    acts.extend(app.mouse(0, at.0, at.1, false, now));
    acts
}

// ------------------------------------------------------------ the list

#[test]
fn a_bridges_answer_becomes_sessions() {
    let app = full();
    let shell = app.session(&id(&app, "bash")).unwrap();
    assert_eq!((shell.harness.as_str(), shell.conversation, shell.state), ("shell", false, State::Idle));
    let old = app.session(&id(&app, "Old notes")).unwrap();
    assert_eq!((old.state, old.id.pane.as_str()), (State::Closed, ""));
    let answer = json!({ "worktrees": [{ "worktreeId": "w", "sessionId": "s", "repo": "r", "displayName": "a \u{1F600}b\n", "agents": [
        { "paneKey": "t1", "state": "working", "agentType": "claude", "stateSince": NOW - MIN },
        { "paneKey": "", "state": "working" },
        { "paneKey": "t2", "state": "done", "agentType": "claude", "stateSince": NOW - MIN } ], "lastActivityAt": NOW - 5.0 * MIN }] });
    let both = sessions_of("m", &answer);
    assert_eq!(both.len(), 2, "a pane each; one without a name is none");
    assert_eq!(both[0].title, "a b", "a title draws the same everywhere");
    assert_eq!((both[0].since, both[1].since), (NOW - MIN, NOW - 5.0 * MIN), "a turn ended when it last wrote");
    assert_eq!(sessions_of("m", &json!({ "error": 1 })), []);
}

#[test]
fn who_needs_the_user_stands_first_and_the_newest_first_in_each_state() {
    let mut app = full();
    assert_eq!(titles(&app), ["Rate limiter per key", "Run the benchmarks", "Rotate staging keys", "Fix the login", "bash"]);
    assert_eq!((app.needs(), app.running()), (1, 5));
    app.listed("pc", &list(vec![conversation("a", "waiting", 5.0), conversation("b", "waiting", 2.0)]));
    assert_eq!(titles(&app), ["Run the benchmarks", "Rotate staging keys", "b", "a"]);
}

#[test]
fn the_highlight_begins_on_the_first_session_and_stays_where_it_was_moved() {
    let mut app = viewer(&["pc", "tower"]);
    app.listed("tower", &list(vec![conversation("Done long ago", "done", 60.0)]));
    app.listed("pc", &list(vec![conversation("Asks", "blocked", 1.0), conversation("Works", "working", 1.0)]));
    assert_eq!(app.cursor, Some(id(&app, "Asks")), "whichever computer answers first");
    press(&mut app, "\x1b[B");
    app.listed("tower", &list(vec![conversation("Done long ago", "blocked", 0.0)]));
    assert_eq!(app.cursor, Some(id(&app, "Works")));
}

#[test]
fn the_viewers_own_pane_is_not_a_session() {
    let mut app = viewer(&["pc"]);
    app.own_pane = Some("t-bash".into());
    app.listed("pc", &list(vec![shell("bash"), shell("other"), conversation("Old notes", "", 1.0)]));
    assert_eq!(titles(&app), ["other"]);
}

#[test]
fn a_shells_title_is_what_tells_it_from_the_others() {
    for (title, shown) in [("terminal: shop", "shop"), ("ana@pc:~/shop", "~/shop"), ("@e17b: /work", "/work"), ("make: *** /x", "make: *** /x"), ("ssh a@b", "ssh a@b"), ("a@b:22", "a@b:22")] {
        let mut named = shell("x");
        named["agents"][0]["displayName"] = json!(title);
        assert_eq!(sessions_of("m", &list(vec![named]))[0].title, shown);
    }
    let mut agent = shell("x");
    agent["agents"][0]["displayName"] = json!("terminal: shop");
    agent["agents"][0]["agentType"] = json!("omp");
    assert_eq!(sessions_of("m", &list(vec![agent]))[0].title, "shop");
}

#[test]
fn a_search_goes_through_title_program_project_and_computer_and_finds_what_does_not_run() {
    let mut app = full();
    for (typed, found) in [
        ("tower", vec!["Run the benchmarks", "Rotate staging keys"]),
        ("OMP login", vec!["Fix the login"]),
        ("notes", vec!["Old notes"]),
        ("shell", vec!["bash"]),
        ("zzz", vec![]),
    ] {
        app.query = typed.into();
        assert_eq!(titles(&app), found, "{typed}");
    }
}

#[test]
fn enter_opens_the_marked_session_and_the_keys_go_to_it() {
    let mut app = full();
    assert_eq!(app.focus, Focus::List, "with no tab the list has the keys");
    press(&mut app, "\x1b[B\r");
    assert_eq!(tabs(&app), ["Run the benchmarks"]);
    assert_eq!(app.focus, Focus::Session);
    let acts = press(&mut app, "ls\r");
    assert_eq!(acts, [Act::Send { id: id(&app, "Run the benchmarks"), text: "ls\r".into(), copy: false }]);
    app.viewer_key();
    assert_eq!(app.cursor, Some(id(&app, "Run the benchmarks")), "the list begins at the open one");
    assert_eq!(press(&mut app, "log"), [], "typing searches");
    assert_eq!(titles(&app), ["Fix the login"]);
    press(&mut app, "\x7f\x7f\x7f");
    assert_eq!(app.query, "");
    press(&mut app, "login\r");
    assert_eq!(tabs(&app), ["Run the benchmarks", "Fix the login"]);
    assert_eq!(app.query, "", "the search is over");
    app.viewer_key();
    press(&mut app, "bench\r");
    assert_eq!((tabs(&app).len(), app.active), (2, 0), "one tab for a session");
    app.viewer_key();
    app.viewer_key();
    assert_eq!(app.focus, Focus::Session, "the key a second time goes back");
    app.viewer_key();
    press(&mut app, "\t");
    assert_eq!((app.active, app.focus.clone()), (1, Focus::Session), "Tab: the next tab");
}

#[test]
fn a_program_that_needs_the_viewers_key_gets_it_after_a_space() {
    let mut app = full();
    let login = open(&mut app, "Fix the login");
    app.viewer_key();
    assert_eq!(press(&mut app, " "), [Act::Send { id: login, text: "\0".into(), copy: false }]);
    assert_eq!(app.focus, Focus::Session);
    app.viewer_key();
    press(&mut app, "a b");
    assert_eq!(app.query, "a b", "inside a search a space is a space");
    assert_eq!(press(&mut app, "\x04"), [Act::Quit]);
}

#[test]
fn keys_typed_with_the_one_that_closed_the_list_do_not_reach_the_session() {
    let mut app = full();
    assert_eq!(press(&mut app, "\rrm -rf\r"), []);
    assert_eq!(app.focus, Focus::Session);
}

#[test]
fn a_finished_session_that_was_looked_at_is_idle() {
    let mut app = full();
    let done = open(&mut app, "Rotate staging keys");
    let state = |app: &App| app.state(app.session(&done).unwrap());
    assert_eq!(state(&app), State::Done, "while it is open it stays");
    open(&mut app, "Fix the login");
    assert_eq!(state(&app), State::Idle);
    app.listed("tower", &list(vec![conversation("Rotate staging keys", "done", 4.0)]));
    assert_eq!(state(&app), State::Idle, "the next list does not bring it back");
    app.listed("tower", &list(vec![conversation("Rotate staging keys", "working", 0.0)]));
    app.listed("tower", &list(vec![conversation("Rotate staging keys", "done", 0.0)]));
    assert_eq!(state(&app), State::Done, "another turn does");
}

// ------------------------------------------------------------ the rail

#[test]
fn the_letters_of_a_session_are_its_own_and_stay() {
    let mut app = viewer(&["pc"]);
    app.listed("pc", &list(vec![
        conversation("Honour Retry-After in the client", "waiting", 1.0),
        conversation("How to retry", "waiting", 1.0),
        conversation("Run the benchmarks", "waiting", 1.0),
        conversation("webshop", "waiting", 1.0),
        conversation("404 page", "waiting", 1.0),
        conversation("42", "waiting", 1.0),
        conversation("日本語 title", "waiting", 1.0),
    ]));
    let letters = |app: &App, title: &str| app.letters(&id(app, title)).to_string();
    assert_eq!(letters(&app, "Run the benchmarks"), "RB", "words that say nothing are left out");
    assert_eq!(letters(&app, "webshop"), "We");
    assert_eq!(letters(&app, "404 page"), "Pa", "a number says little");
    assert_eq!(letters(&app, "42"), "?2");
    assert_eq!(letters(&app, "日本語 title"), "日");
    let (a, b) = (letters(&app, "Honour Retry-After in the client"), letters(&app, "How to retry"));
    assert_eq!((a.as_str(), b.as_str()), ("HR", "Ho"), "no two look alike");
    app.listed("pc", &list(vec![conversation("How to retry", "working", 0.0), conversation("A Rather", "waiting", 0.0)]));
    assert_eq!(letters(&app, "How to retry"), "Ho", "they stay when the other one is gone");
}

#[test]
fn one_key_and_one_click_fold_the_list_and_the_session_gets_the_room() {
    let mut app = full();
    let area = Rect::new(0, 0, 171, 48);
    open(&mut app, "Fix the login");
    drawn(&mut app, 171, 48);
    assert_eq!(draw::session_size(&app, area), (136, 47));
    app.viewer_key();
    press(&mut app, "\x02");
    assert_eq!((app.side, app.focus.clone()), (Side::Folded, Focus::Session));
    assert_eq!(draw::session_size(&app, area), (164, 47));
    let rows = drawn(&mut app, 171, 48);
    assert!(rows[0].starts_with(" »"), "{}", rows[0]);
    assert_eq!(&rows[2][..5], " 1!  ", "how many need the user");
    assert_eq!(rows[4].chars().take(6).collect::<String>(), " ! RL ");
    let at = hit(&app, &Hit::Fold);
    click(&mut app, at);
    assert_eq!(app.side, Side::Open);
    drawn(&mut app, 171, 48);
    let at = hit(&app, &Hit::Fold);
    click(&mut app, at);
    assert_eq!(app.side, Side::Folded, "« folds it");
    assert_eq!(draw::session_size(&app, Rect::new(0, 0, 90, 40)), (90, 39), "a narrow window has no rail");
}

#[test]
fn the_rail_names_what_the_pointer_or_the_arrows_rest_on_and_opens_it() {
    let mut app = full();
    open(&mut app, "Fix the login");
    app.side = Side::Folded;
    drawn(&mut app, 140, 40);
    let wanted = Hit::Session(id(&app, "Run the benchmarks"));
    let at = hit(&app, &wanted);
    app.mouse(35, at.0, at.1, false, Instant::now());
    let rows = drawn(&mut app, 140, 40);
    assert!(rows[usize::from(at.1)].contains("Run the benchmarks"), "{}", rows[usize::from(at.1)]);
    assert!(rows[usize::from(at.1) + 1].contains("working · 30s   omp · shop · on tower"), "{}", rows[usize::from(at.1) + 1]);
    app.mouse(35, 60, 20, false, Instant::now());
    assert!(!drawn(&mut app, 140, 40).concat().contains("on tower"), "the name goes with the pointer");
    click(&mut app, at);
    assert_eq!(app.tab().unwrap().title, "Run the benchmarks");
    app.viewer_key();
    press(&mut app, "\x1b[A");
    assert!(drawn(&mut app, 140, 40).concat().contains("Rate limiter per key"));
    press(&mut app, "log");
    let rows = drawn(&mut app, 140, 40);
    assert!(rows[0].contains("sesync") && rows.concat().contains("Fix the login"), "typing opens the whole list");
    assert_eq!(draw::session_size(&app, Rect::new(0, 0, 140, 40)).0, 133, "over the session, which keeps its size");
}

#[test]
fn a_rail_longer_than_the_window_says_how_many_are_below_and_the_wheel_turns_it() {
    let mut app = viewer(&["pc"]);
    app.listed("pc", &list((0..40).map(|n| conversation(&format!("{} session {n}", (b'a' + n % 26) as char), "waiting", f64::from(n))).collect()));
    app.side = Side::Folded;
    app.focus = Focus::Session;
    let first = app.order()[0].id.clone();
    let rows = drawn(&mut app, 120, 20);
    assert_eq!(rows[19].chars().take(5).collect::<String>().trim(), "↓ 25");
    app.mouse(65, 2, 10, true, Instant::now());
    let rows = drawn(&mut app, 120, 20);
    assert_eq!(rows[19].chars().take(5).collect::<String>().trim(), "↓ 22");
    assert!(!app.hits.iter().any(|(_, h)| *h == Hit::Session(first.clone())));
}

#[test]
fn the_list_can_be_away_and_comes_over_the_session_for_the_key() {
    let mut app = full();
    open(&mut app, "Fix the login");
    app.viewer_key();
    press(&mut app, "\x06");
    assert_eq!(app.side, Side::Hidden);
    assert_eq!(draw::session_size(&app, Rect::new(0, 0, 171, 48)), (171, 47));
    let rows = drawn(&mut app, 171, 48);
    assert!(rows[0].contains("≡ sessions 1 needs you"), "one line still says who needs the user: {}", rows[0]);
    app.viewer_key();
    assert!(drawn(&mut app, 171, 48)[5].contains("Rate limiter"));
}

// ------------------------------------------------------------ tabs and their sessions

#[test]
fn a_tab_follows_its_session_and_goes_when_it_is_closed() {
    let mut app = full();
    let login = open(&mut app, "Fix the login");
    screen(&mut app, &login, "$");
    open(&mut app, "Run the benchmarks");
    let mut again = conversation("Fix the login page", "waiting", 0.0);
    again["worktreeId"] = json!("w::conv-Fix the login");
    app.listed("pc", &list(vec![again.clone()]));
    assert_eq!(app.tabs[0].title, "Fix the login page");
    assert_eq!(app.tabs[0].id.pane, "t-Fix the login page", "opened again, it has another pane");
    app.listed("pc", &list(vec![]));
    assert_eq!(app.tabs.len(), 2, "one list without it may be a bridge still starting");
    app.listed("pc", &list(vec![]));
    assert_eq!(tabs(&app), ["Run the benchmarks"]);
    assert_eq!((app.active, app.note.clone()), (0, None), "one that was not open goes quietly");
    let open_one = id(&app, "Run the benchmarks");
    screen(&mut app, &open_one, "$");
    app.listed("tower", &list(vec![]));
    app.listed("tower", &list(vec![]));
    assert_eq!(app.note.as_ref().unwrap().0, "Run the benchmarks was closed");
    assert_eq!(app.focus, Focus::List, "the keys go where they can do something");
}

#[test]
fn a_new_session_gets_a_tab_at_once_and_its_name_with_the_next_list() {
    let mut app = full();
    app.reply(Tag::Opened { machine: "pc".into() }, Ok(json!({ "tab": { "terminal": "t-new", "title": "omp: shop" } })));
    assert_eq!(tabs(&app), ["shop"]);
    assert_eq!(app.wanted().unwrap().pane, "t-new");
    let id = app.tab().unwrap().id.clone();
    screen(&mut app, &id, "hello");
    app.listed("pc", &list(vec![shell("new")]));
    assert_eq!(tabs(&app), ["new"]);
    assert!(!app.panes[&app.tab().unwrap().id].is_empty(), "its screen stays");
}

#[test]
fn the_tabs_of_the_last_run_come_back_except_those_that_are_gone() {
    let mut app = viewer(&["pc", "tower"]);
    let tab = |machine: &str, pane: &str| (Id { machine: machine.into(), worktree: format!("w::conv-{pane}"), pane: format!("t-{pane}") }, pane.to_string());
    app.restore(Side::Folded, vec![tab("pc", "gone"), tab("pc", "Fix the login"), tab("tower", "x")], 1);
    assert_eq!(app.wanted().unwrap().pane, "t-Fix the login");
    app.listed("pc", &list(vec![conversation("Fix the login", "waiting", 1.0)]));
    assert_eq!(tabs(&app), ["Fix the login", "x"], "tower has not said anything yet");
    assert_eq!((app.active, app.side, app.note.clone()), (0, Side::Folded, None));
}

#[test]
fn the_cross_takes_the_tab_and_leaves_the_session() {
    let mut app = full();
    open(&mut app, "Fix the login");
    open(&mut app, "Run the benchmarks");
    open(&mut app, "bash");
    drawn(&mut app, 171, 48);
    let at = hit(&app, &Hit::Tab(0));
    click(&mut app, at);
    assert_eq!(app.active, 0);
    drawn(&mut app, 171, 48);
    let at = hit(&app, &Hit::CloseTab(0));
    assert_eq!(click(&mut app, at), []);
    assert_eq!((tabs(&app), app.active), (vec!["Run the benchmarks", "bash"], 0));
    app.close_tab(1);
    app.close_tab(0);
    assert_eq!((app.tabs.len(), app.focus.clone(), app.running()), (0, Focus::List, 5));
}

// ------------------------------------------------------------ dialogs

#[test]
fn a_dialog_does_what_it_says_and_a_click_beside_it_leaves_it() {
    let mut app = full();
    open(&mut app, "Fix the login");
    app.viewer_key();
    press(&mut app, "\x17");
    let text = drawn(&mut app, 140, 40).concat();
    assert!(text.contains("the session goes on") && text.contains("its program is stopped"));
    let at = hit(&app, &Hit::Choice(1));
    let acts = click(&mut app, at);
    let login = id(&app, "Fix the login");
    assert_eq!(acts, [call("pc", Tag::Closed(login.clone()), "session.pane.close", json!({ "terminal": login.pane }))]);
    app.reply(Tag::Closed(login), Ok(json!({ "closed": true })));
    assert_eq!((app.tabs.len(), app.note.as_ref().unwrap().0.as_str()), (0, "Closed Fix the login"));
    press(&mut app, "\x12");
    assert!(matches!(app.focus, Focus::Dialog(_)));
    drawn(&mut app, 140, 40);
    click(&mut app, (0, 39));
    assert_eq!(app.focus, Focus::List);
}

#[test]
fn the_box_keeps_its_place_while_a_folder_is_searched() {
    let mut app = viewer(&["pc"]);
    press(&mut app, "\x0e");
    let folder = |n: usize| json!({ "id": format!("r{n}"), "displayName": format!("folder {n}"), "path": format!("/w/{n}") });
    app.reply(Tag::Folders, Ok(json!({ "repos": (0..5).map(folder).collect::<Vec<_>>() })));
    let edges = |app: &mut App| drawn(app, 140, 40).iter().enumerate().filter(|(_, r)| r.contains('╭') || r.contains('╰')).map(|(n, _)| n).collect::<Vec<_>>();
    let before = edges(&mut app);
    press(&mut app, "3");
    assert_eq!(edges(&mut app), before);
    press(&mut app, "zzz");
    assert!(drawn(&mut app, 140, 40).concat().contains("nothing fits"));
}

#[test]
fn a_new_name_is_shown_at_once_and_a_refusal_stays_in_the_dialog() {
    let mut app = full();
    let login = open(&mut app, "Fix the login");
    app.viewer_key();
    let acts = press(&mut app, "\x12 page\r");
    let [Act::Call { tag, .. }] = acts.as_slice() else { panic!("{acts:?}") };
    app.reply(tag.clone(), Err("busy: it is working; rename it when it has finished".into()));
    assert!(drawn(&mut app, 140, 40).concat().contains("it is working; rename it when it has finished"));
    app.reply(tag.clone(), Ok(json!({ "title": "Fix the login page" })));
    assert_eq!((app.tab().unwrap().title.as_str(), app.session(&login).unwrap().title.as_str()), ("Fix the login page", "Fix the login page"));
    assert_eq!(app.focus, Focus::Session);
}

#[test]
fn a_conversation_that_does_not_run_is_asked_about_before_it_starts() {
    let mut app = full();
    press(&mut app, "notes\r");
    assert!(drawn(&mut app, 140, 40).concat().contains("Go on with it on pc"));
    let acts = press(&mut app, "\r");
    assert!(matches!(acts.as_slice(), [Act::Call { method: "session.tabs.createTerminal", .. }]), "{acts:?}");
    assert_eq!(app.tabs.len(), 0);
}

#[test]
fn nothing_is_started_where_nobody_answers() {
    let mut app = viewer(&["pc"]);
    app.lost("pc");
    assert_eq!(app.start_new(), []);
    assert!(app.note.is_some() && app.focus == Focus::List);
}

// ------------------------------------------------------------ a lost link

#[test]
fn a_short_break_is_not_shown_and_a_long_one_is_said_in_words() {
    let mut app = full();
    let bench = open(&mut app, "Run the benchmarks");
    screen(&mut app, &bench, "running 3 tests");
    app.lost("tower");
    app.tick(NOW + 1_000.0);
    assert!(!app.away("tower"), "a restart of the bridge");
    assert_eq!(app.wanted(), None);
    assert_eq!(press(&mut app, "x"), [], "what is typed is not sent, now or later");
    assert!(app.note.as_ref().unwrap().0.contains("Not sent"));
    app.tick(NOW + 12_000.0);
    let rows = drawn(&mut app, 160, 40);
    assert!(rows[38].contains("◌ connecting to tower again") && rows[38].contains("for 12s"), "{}", rows[38]);
    assert!(rows[39].contains("What you type is not sent"), "{}", rows[39]);
    assert!(rows.concat().contains("running 3 tests"), "the last screen can still be read");
    assert_eq!(app.state(app.session(&bench).unwrap()), State::Offline, "nobody knows now whether it works");
    app.tick(NOW + 300_000.0);
    let rows = drawn(&mut app, 160, 40);
    assert!(rows[38].contains("× tower is offline") && rows[38].contains("last seen 5m ago"), "{}", rows[38]);
    app.lost("tower");
    assert!(app.away("tower"), "a failed try does not start the time again");
    app.connected("tower");
    assert_eq!(app.wanted(), Some(bench));
    assert_eq!(press(&mut app, "x").len(), 1);
}

#[test]
fn a_computer_that_was_never_reached_and_one_that_refuses_are_told_apart() {
    let mut app = App::new(ViewerKey::default(), "x".into(), vec!["pc".into(), "lap".into()], NOW);
    app.refused("lap");
    let text = drawn(&mut app, 160, 40).concat();
    assert!(text.contains("connecting") && text.contains("pair it again") && text.contains("it forgot this computer"), "{text}");
    app.tick(NOW + 100_000.0);
    assert!(drawn(&mut app, 160, 40).concat().contains("no answer yet"));
}

#[test]
fn opening_a_session_that_is_not_reachable_tries_now() {
    let mut app = full();
    app.lost("tower");
    app.tick(NOW + 10_000.0);
    let bench = Hit::Session(id(&app, "Run the benchmarks"));
    drawn(&mut app, 160, 40);
    let at = hit(&app, &bench);
    assert_eq!(click(&mut app, at), [Act::Retry]);
}

// ------------------------------------------------------------ the mouse on the session

/// A viewer with one open session of `rows`, drawn in 140 by 40; the session's first cell.
fn with_session(text: &str) -> (App, Id, (u16, u16)) {
    let mut app = full();
    let id = open(&mut app, "bash");
    screen(&mut app, &id, text);
    drawn(&mut app, 140, 40);
    let at = (app.body.x, app.body.y);
    (app, id, at)
}

#[test]
fn a_program_with_the_mouse_gets_clicks_wheel_and_drags_in_its_own_cells() {
    let (mut app, id, (x, y)) = with_session(&format!("{MOUSE_APP_MODES}one\r\ntwo"));
    let send = |text: &str, copy| vec![Act::Send { id: id.clone(), text: text.into(), copy }];
    let now = Instant::now();
    assert_eq!(app.mouse(0, x + 4, y + 1, true, now), [], "a press waits for what it becomes");
    assert_eq!(app.mouse(0, x + 4, y + 1, false, now), send("\x1b[<0;5;2M\x1b[<0;5;2m", false));
    assert_eq!(app.mouse(64, x, y, true, now), send("\x1b[<64;1;1M", false));
    app.mouse(0, x, y, true, now);
    assert_eq!(app.mouse(32, x + 5, y, true, now), send("\x1b[<0;1;1M\x1b[<32;6;1M", false), "sideways: a selection");
    assert_eq!(app.mouse(32, 0, y, true, now), send("\x1b[<32;1;1M", false), "over the list it stays in the session");
    assert_eq!(app.mouse(0, 0, y, false, now), send("\x1b[<0;1;1m", true), "its end asks for the copied text");
    assert_eq!(app.copied(Some("one")), [Act::Copy("one".into())]);
    assert_eq!(app.note.as_ref().unwrap().0, "Copied 3 characters");
    assert_eq!(app.copied(None), [], "nothing that is known to have been selected");
    app.lost("pc");
    assert_eq!(app.mouse(64, x, y, true, now), [], "nothing goes to a machine that does not answer");
}

#[test]
fn a_copy_that_the_bridge_cannot_see_is_what_the_program_highlighted() {
    let (mut app, id, (x, y)) = with_session(&format!("{MOUSE_APP_MODES}one two\r\nthree"));
    let now = Instant::now();
    let select = |app: &mut App| {
        app.mouse(0, x, y, true, now);
        app.mouse(32, x + 5, y, true, now);
        app.mouse(0, x + 5, y, false, now)
    };
    select(&mut app);
    assert_eq!(app.copied(None), []);
    screen(&mut app, &id, &format!("{MOUSE_APP_MODES}\x1b[7mone tw\x1b[0mo\r\nthree"));
    screen(&mut app, &id, &format!("{MOUSE_APP_MODES}one two\r\nthree"));
    assert_eq!(app.late_copy(), [], "its last screen may be on its way");
    app.tick(NOW + 500.0);
    assert_eq!(app.late_copy(), [Act::Copy("one tw".into())]);
    assert_eq!(app.late_copy(), [], "once");
    select(&mut app);
    app.copied(None);
    app.tick(NOW + 1_000.0);
    assert_eq!((app.late_copy(), app.note.as_ref().unwrap().0.as_str()), (vec![], "Nothing was copied"));
    click(&mut app, (x, y));
    screen(&mut app, &id, &format!("{MOUSE_APP_MODES}\x1b[7mone two\r\nthree"));
    app.tick(NOW + 9_000.0);
    assert_eq!(app.late_copy(), [], "a button that lights up under a click is no selection");
}

#[test]
fn text_of_a_program_without_the_mouse_is_selected_here_and_only_in_the_session() {
    let (mut app, _, (x, y)) = with_session("first line\r\nsecond line");
    let now = Instant::now();
    app.mouse(0, x + 6, y, true, now);
    app.mouse(32, x + 9, y, true, now);
    app.mouse(32, x + 5, y + 1, true, now);
    let buf = {
        let mut buf = Buffer::empty(Rect::new(0, 0, 140, 40));
        draw::draw(&mut buf, &mut app);
        buf
    };
    assert_ne!(buf[(x + 6, y)].bg, Color::Reset, "it is shown");
    assert_eq!((buf[(x + 5, y)].bg, buf[(x + 6, y + 1)].bg), (Color::Reset, Color::Reset), "and no more than it");
    assert_eq!(app.mouse(0, x + 5, y + 1, false, now), [Act::Copy("line\nsecond".into())]);
    assert_eq!(click(&mut app, (x, y)), [], "a click takes the selection away and sends nothing");
    assert!(!app.selecting_at_edge());
}

#[test]
fn the_wheel_and_a_swipe_scroll_a_shell_and_the_button_goes_to_the_end() {
    let (mut app, id, (x, y)) = with_session("$");
    app.screen(&id, &json!({ "type": "history", "lines": (0..50).map(|n| n.to_string()).collect::<Vec<_>>() }));
    let now = Instant::now();
    app.mouse(64, x, y + 5, true, now);
    app.screen(&id, &json!({ "type": "history", "lines": ["new"] }));
    let rows = drawn(&mut app, 140, 40).concat();
    assert!(rows.contains("↓ 1 new line "));
    let at = hit(&app, &Hit::Bottom);
    click(&mut app, at);
    assert!(!app.panes[&id].scrolled_back());
    // Down with the hand: older text comes, a row for a row.
    app.mouse(0, x, y + 2, true, now);
    app.mouse(32, x, y + 5, true, now);
    app.mouse(0, x, y + 5, false, now + Duration::from_millis(50));
    assert!(app.panes[&id].scrolled_back());
    assert_eq!(press(&mut app, "l").len(), 1);
    assert!(!app.panes[&id].scrolled_back(), "typing goes to the end");
}

#[test]
fn a_touchpad_scrolls_row_by_row_and_a_wheel_by_the_notch() {
    let (mut app, id, (x, y)) = with_session("$");
    app.screen(&id, &json!({ "type": "history", "lines": (0..200).map(|n| format!("line {n}")).collect::<Vec<_>>() }));
    let first = |app: &mut App| drawn(app, 140, 40)[usize::from(y)][usize::from(x)..].trim().to_string();
    assert_eq!(first(&mut app), "line 191");
    let now = Instant::now();
    app.mouse(64, x, y, true, now);
    assert_eq!(first(&mut app), "line 188");
    app.mouse(64, x, y, true, now + Duration::from_millis(100));
    assert_eq!(first(&mut app), "line 185");
    for ms in [110, 120, 130] {
        app.mouse(64, x, y, true, now + Duration::from_millis(ms));
    }
    assert_eq!(first(&mut app), "line 182");
}

#[test]
fn a_selection_held_at_the_edge_scrolls_on() {
    let (mut app, id, (x, y)) = with_session("$");
    app.screen(&id, &json!({ "type": "history", "lines": (0..200).map(|n| format!("line {n}")).collect::<Vec<_>>() }));
    drawn(&mut app, 140, 40);
    let now = Instant::now();
    app.mouse(0, x + 8, y + 3, true, now);
    app.mouse(32, x + 2, y + 3, true, now);
    app.mouse(32, x, 0, true, now);
    assert!(app.selecting_at_edge());
    for _ in 0..5 {
        app.edge();
        drawn(&mut app, 140, 40);
    }
    let acts = app.mouse(0, x, 0, false, now);
    let [Act::Copy(text)] = acts.as_slice() else { panic!("{acts:?}") };
    assert_eq!(text.lines().count(), 4 + 5, "{text}");
    assert!(!app.selecting_at_edge());
}

#[test]
fn a_list_over_the_session_takes_the_clicks_and_the_wheel_on_it() {
    let (mut app, id, _) = with_session("$");
    app.screen(&id, &json!({ "type": "history", "lines": (0..200).map(|n| n.to_string()).collect::<Vec<_>>() }));
    app.side = Side::Hidden;
    app.viewer_key();
    drawn(&mut app, 140, 40);
    app.cursor = Some(app.order()[0].id.clone());
    app.mouse(65, 3, 20, true, Instant::now());
    assert_eq!(app.cursor, Some(app.order()[3].id.clone()), "the wheel moves the highlight");
    assert!(!app.panes[&id].scrolled_back());
    click(&mut app, (3, 1));
    assert_eq!(app.focus, Focus::List, "between its lines nothing happens");
    click(&mut app, (90, 20));
    assert_eq!(app.focus, Focus::Session, "beside it the session is back");
}

#[test]
fn a_click_on_the_session_takes_the_keys_from_the_list_and_is_not_sent() {
    let (mut app, _, (x, y)) = with_session(&format!("{MOUSE_APP_MODES}one"));
    app.viewer_key();
    drawn(&mut app, 140, 40);
    assert_eq!(click(&mut app, (x + 3, y)), []);
    assert_eq!(app.focus, Focus::Session);
}

// ------------------------------------------------------------ pastes

#[test]
fn a_paste_goes_to_the_session_whole_and_to_the_search_as_one_line() {
    let (mut app, id, _) = with_session("$");
    let paste = b"\x1b[200~a\nb\x1b[201~".to_vec();
    assert_eq!(app.pasted(paste.clone()), [Act::Send { id: id.clone(), text: "\x1b[200~a\nb\x1b[201~".into(), copy: false }]);
    app.screen(&id, &json!({ "type": "history", "lines": (0..200).map(|n| n.to_string()).collect::<Vec<_>>() }));
    app.panes.get_mut(&id).unwrap().scroll(9);
    assert_eq!(app.paste(), [Act::Paste(id.clone())]);
    assert!(!app.panes[&id].scrolled_back(), "what is pasted is seen");
    app.viewer_key();
    app.pasted(paste);
    assert_eq!(app.query, "a b");
    assert_eq!(app.paste(), [], "a picture is no search");
}

// ------------------------------------------------------------ what is drawn

#[test]
fn every_window_size_draws_and_no_text_leaves_its_place() {
    let mut app = full();
    let bench = open(&mut app, "Run the benchmarks");
    open(&mut app, "bash");
    screen(&mut app, &bench, &"x".repeat(300));
    app.lost("tower");
    app.tick(NOW + 60_000.0);
    for side in [Side::Open, Side::Folded, Side::Hidden] {
        app.side = side;
        for focus in [Focus::Session, Focus::List] {
            for tab in [0, 1] {
                app.active = tab;
                app.focus = focus.clone();
                for (w, h) in [(1, 1), (12, 4), (20, 6), (40, 12), (60, 40), (99, 10), (100, 8), (100, 30), (171, 48), (300, 90)] {
                    drawn(&mut app, w, h);
                }
            }
        }
    }
    app.focus = Focus::List;
    app.tabs.clear();
    for keys in ["\x0e", "\x12", "\x17"] {
        app.focus = Focus::List;
        app.cursor = Some(id(&app, "Fix the login"));
        press(&mut app, keys);
        assert!(matches!(app.focus, Focus::Dialog(_)), "{keys:?}");
        for (w, h) in [(1, 1), (12, 4), (20, 6), (30, 12), (60, 40), (171, 48)] {
            drawn(&mut app, w, h);
        }
    }
}

#[test]
fn a_narrow_window_shows_the_session_or_the_list() {
    let mut app = full();
    open(&mut app, "Fix the login");
    open(&mut app, "bash");
    let rows = drawn(&mut app, 60, 30);
    assert!(rows[0].starts_with(" ≡ 1! │ ○ bash") && rows[0].trim_end().ends_with("2/2 ›"), "{}", rows[0]);
    let at = hit(&app, &Hit::Tab(0));
    click(&mut app, at);
    assert_eq!(app.active, 0, "› goes to the next, and round");
    let at = hit(&app, &Hit::List);
    click(&mut app, at);
    let rows = drawn(&mut app, 60, 30);
    assert!(rows[0].starts_with(" sesync") && !rows[0].contains('«'), "{}", rows[0]);
    assert!(!rows.concat().contains("fold"));
    press(&mut app, "\x02\x06");
    assert_eq!(app.side, Side::Open, "there is nothing to fold");
    let at = hit(&app, &Hit::Session(id(&app, "Run the benchmarks")));
    click(&mut app, at);
    assert_eq!(app.tab().unwrap().title, "Run the benchmarks");
}

#[test]
fn someone_without_a_computer_reads_what_to_do() {
    let mut app = App::new(ViewerKey::default(), "x".into(), vec![], NOW);
    let text = drawn(&mut app, 120, 40).concat();
    for words in ["No computer yet", "sesync bridge pair", "sesync machine add NAME 'LINK'"] {
        assert!(text.contains(words), "{words}");
    }
    let mut app = viewer(&["pc"]);
    app.listed("pc", &list(vec![]));
    let text = drawn(&mut app, 120, 40).concat();
    assert!(text.contains("No session yet") && text.contains("^N"), "{text}");
}

#[test]
fn a_session_held_at_another_windows_size_says_how_to_get_it() {
    let (mut app, id, _) = with_session("$");
    screen(&mut app, &id, &"x".repeat(150));
    let text = drawn(&mut app, 140, 40).concat();
    assert!(text.contains("columns wider than this window · type to fit it"), "{text}");
}

#[test]
fn a_glyph_terminals_disagree_on_never_reaches_the_viewers_own_part() {
    let mut app = full();
    app.sessions[0].title = "a \u{E0B0} b".into();
    let text = drawn(&mut app, 140, 40).concat();
    assert!(!text.contains('\u{E0B0}'));
    let (mut app, id, _) = with_session("$");
    screen(&mut app, &id, "\u{E0B0} mine");
    assert!(drawn(&mut app, 140, 40).concat().contains('\u{E0B0}'), "a program's own screen is its own");
}
