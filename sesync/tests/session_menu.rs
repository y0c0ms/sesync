//! The per-session menu and the mirror-target picker, driven by key events in a sandbox. Enter on a
//! local session opens its options; the picker only offers installed harnesses other than the
//! session's own format; nothing is saved until the picker is confirmed. No real store is used.
use sesync::app::{App, Ev, Mode};
use sesync::manage::Roots;
use sesync::state::State;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

const SID: &str = "aaaaaaaa-1111-2222-3333-444444444444";

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-menu-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn fixture(sb: &PathBuf) -> Roots {
    let roots = Roots::under(&sb, sb.join("no-sesync-conv"));
    let dir = roots.locations.sessions_dir("omp").join("-tmp");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&roots.locations.sessions_dir("pi")).unwrap();
    fs::create_dir_all(&roots.locations.sessions_dir("claude")).unwrap();
    fs::write(
        dir.join(format!("2026-10-01T10-00-00-000Z_{SID}.jsonl")),
        format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{SID}\",\"cwd\":\"/tmp\",\"title\":\"Old\"}}\n"),
    ).unwrap();
    roots
}

fn app(sb: &PathBuf, roots: Roots) -> App {
    App::new(roots, State::default(), sb.join("locks"), sb.join("no-sesync_lock"))
}

fn press(a: &mut App, ev: Ev) {
    a.handle(ev, Instant::now());
}

/// Enter on the only session, then three rows down, then Enter: the mirror-target picker.
fn open_picker(a: &mut App) {
    press(a, Ev::Enter);
    press(a, Ev::Down);
    press(a, Ev::Down);
    press(a, Ev::Down);
    press(a, Ev::Enter);
}

#[test]
fn enter_on_a_session_opens_its_menu_not_the_palette() {
    let sb = sandbox("enter");
    let mut a = app(&sb, fixture(&sb));
    press(&mut a, Ev::Enter);
    assert_eq!(a.mode(), Mode::SessionMenu, "Enter on a session opens its options");
}

#[test]
fn ctrl_p_still_opens_the_global_palette() {
    let sb = sandbox("ctrlp");
    let mut a = app(&sb, fixture(&sb));
    press(&mut a, Ev::CtrlP);
    assert_eq!(a.mode(), Mode::Palette, "ctrl+p keeps the command palette");
}

#[test]
fn only_a_key_that_changes_a_choice_marks_state_for_saving() {
    // The TUI saves state only after a key that changed something user-owned: every other
    // keypress must not rewrite the state file.
    let sb = sandbox("dirty");
    let mut a = app(&sb, fixture(&sb));
    a.set_teams(vec!["team-a".into()]);
    assert!(!a.take_user_dirty(), "a fresh app has nothing to save");
    press(&mut a, Ev::Down);
    assert!(!a.take_user_dirty(), "moving the cursor changes nothing to save");
    press(&mut a, Ev::Char('m'));
    assert!(a.take_user_dirty(), "a mark must be saved");
    assert!(!a.take_user_dirty(), "taking the flag clears it");
}

#[test]
fn a_chosen_mirror_with_no_file_yet_is_marked_pending_or_failed() {
    // The MIRRORS column must show a chosen target the daemon has not written, and must say
    // when the write has been failing — an invisible failure is how a mirror gets forgotten.
    let sb = sandbox("mirror-marks");
    let roots = fixture(&sb);
    let key = roots.locations.sessions_dir("omp").join("-tmp")
        .join(format!("2026-10-01T10-00-00-000Z_{SID}.jsonl"))
        .display().to_string();
    let group = sesync::manage::Group::file("omp", key.clone(), "Old");

    let chosen = |failures: u32| {
        let mut src = sesync::state::Source::new("omp", &key);
        src.chosen_targets.insert("pi".into());
        src.failures = failures;
        let mut st = State::default();
        st.sources.insert(key.clone(), src);
        st
    };
    let a = App::new(fixture(&sb), chosen(0), sb.join("locks"), sb.join("no-sesync_lock"));
    assert_eq!(a.session_cols(&group).mirrors, "pi?", "pending shows a question mark");
    let a = App::new(fixture(&sb), chosen(3), sb.join("locks"), sb.join("no-sesync_lock"));
    assert_eq!(a.session_cols(&group).mirrors, "pi!", "a failing write shows a bang");
}

#[test]
fn escape_closes_the_menu_without_running_anything() {
    let sb = sandbox("esc");
    let mut a = app(&sb, fixture(&sb));
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Esc);
    assert_eq!(a.mode(), Mode::Browse);
}

#[test]
fn the_menu_lists_the_session_actions() {
    let sb = sandbox("rows");
    let a = app(&sb, fixture(&sb));
    let titles: Vec<&str> = a.session_menu_rows().iter().map(|(t, _)| *t).collect();
    assert_eq!(titles, vec!["Open in herdr", "Rename", "Mark / unmark for team", "Mirror to harness", "Show transcript", "Copy its path", "Delete"]);
}

#[test]
fn rename_from_the_menu_enters_rename_mode() {
    let sb = sandbox("rename");
    let mut a = app(&sb, fixture(&sb));
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Enter); // row 1: Rename
    assert_eq!(a.mode(), Mode::Rename, "Rename from the menu runs the same path as the r key");
}

#[test]
fn mark_from_the_menu_shares_the_session_with_the_team() {
    let sb = sandbox("mark");
    let mut a = app(&sb, fixture(&sb));
    a.set_teams(vec!["team-a".into()]);
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Enter); // row 2: share with the team
    assert_eq!(a.mode(), Mode::Browse);
    assert!(a.status().contains("shared with team 'team-a'"), "status: {}", a.status());
    assert!(a.is_selected_marked(), "the view shows the share");
}

#[test]
fn mirror_picker_offers_only_installed_harnesses_other_than_the_source() {
    let sb = sandbox("picker");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["omp".into(), "pi".into(), "claude".into()]);
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Enter); // row 3: Mirror to harness
    assert_eq!(a.mode(), Mode::MirrorPick);
    let targets = a.picker_targets();
    assert!(!targets.contains(&"omp".to_string()), "the source's own format is never offered");
    assert_eq!(targets, vec!["pi".to_string(), "claude".to_string()]);
}

#[test]
fn mirror_picker_offers_antigravity_once_installed() {
    let sb = sandbox("picker-agy");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["omp".into(), "antigravity".into(), "pi".into()]);
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Enter); // row 3: Mirror to harness
    assert_eq!(a.mode(), Mode::MirrorPick);
    assert_eq!(a.picker_targets(), vec!["antigravity".to_string(), "pi".to_string()],
        "antigravity is offered, the source's own format is never offered");
}

#[test]
fn opening_the_picker_writes_nothing_until_confirmed() {
    let sb = sandbox("noop");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["pi".into()]);
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Down);
    press(&mut a, Ev::Enter);
    press(&mut a, Ev::Esc);
    assert_eq!(a.mode(), Mode::Browse);
    assert!(a.status().contains("cancelled"), "status: {}", a.status());
}

#[test]
fn a_fresh_picker_starts_unticked_and_a_then_n_toggle_everything() {
    // The old picker pre-ticked every installed harness: one stray Enter mirrored a session
    // everywhere. A fresh session now starts with nothing ticked.
    let sb = sandbox("fresh");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["pi".into(), "claude".into()]);
    open_picker(&mut a);
    assert!(!a.pick_is_chosen("pi") && !a.pick_is_chosen("claude"), "a fresh picker ticks nothing");
    press(&mut a, Ev::Char('a'));
    assert!(a.pick_is_chosen("pi") && a.pick_is_chosen("claude"), "'a' ticks every offered harness");
    press(&mut a, Ev::Char('n'));
    assert!(!a.pick_is_chosen("pi") && !a.pick_is_chosen("claude"), "'n' clears every tick");
}

#[test]
fn the_picker_starts_from_the_sessions_saved_choice() {
    let sb = sandbox("existing");
    let roots = fixture(&sb);
    let key = roots.locations.sessions_dir("omp").join("-tmp").join(format!("2026-10-01T10-00-00-000Z_{SID}.jsonl"));
    let mut state = State::default();
    let mut src = sesync::state::Source::new("omp", key.to_str().unwrap());
    src.chosen_targets.insert("claude".to_string());
    state.sources.insert(key.to_string_lossy().to_string(), src);
    let mut a = App::new(roots, state, sb.join("locks"), sb.join("no-sesync_lock"));
    a.set_installed_targets(vec!["pi".into(), "claude".into()]);
    open_picker(&mut a);
    assert!(a.pick_is_chosen("claude"), "the saved choice comes back ticked");
    assert!(!a.pick_is_chosen("pi"), "an unchosen harness stays unticked");
    assert_eq!(a.pick_row_note("claude"), Some("chosen"));
    assert_eq!(a.pick_row_note("pi"), None);
}

#[test]
fn confirming_the_picker_saves_the_chosen_targets_to_state() {
    let sb = sandbox("confirm");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["pi".into(), "claude".into()]);
    open_picker(&mut a);
    press(&mut a, Ev::Char('a')); // tick both
    press(&mut a, Ev::Enter); // confirm
    assert_eq!(a.mode(), Mode::Browse);
    let key = a.rows()[0].key.clone();
    let chosen: Vec<String> = a.state().sources[&key].chosen_targets.iter().cloned().collect();
    assert_eq!(chosen, vec!["claude".to_string(), "pi".to_string()]);
}

#[test]
fn unticking_everything_clears_the_mirror_intent() {
    let sb = sandbox("clear");
    let mut a = app(&sb, fixture(&sb));
    a.set_installed_targets(vec!["pi".into()]);
    open_picker(&mut a);
    press(&mut a, Ev::Char('a')); // tick pi
    press(&mut a, Ev::Char(' ')); // untick pi
    press(&mut a, Ev::Enter);
    let key = a.rows()[0].key.clone();
    assert!(a.state().sources.get(&key).map_or(true, |s| s.chosen_targets.is_empty()),
        "an empty choice means nothing is mirrored");
}

#[test]
fn show_transcript_opens_the_conversation_in_the_tui() {
    let sb = sandbox("transcript");
    let mut a = app(&sb, fixture(&sb));
    open_menu_row(&mut a, 4); // Show transcript
    assert_eq!(a.mode(), Mode::Transcript, "the menu opens the conversation view");
    assert_eq!(a.chat().key, a.rows()[0].key, "on the highlighted session");
    press(&mut a, Ev::Esc);
    assert_eq!(a.mode(), Mode::Browse, "esc closes it");
    press(&mut a, Ev::Char('t'));
    assert_eq!(a.mode(), Mode::Transcript, "t opens it from the list");
    press(&mut a, Ev::Char('q'));
    assert!(a.mode() == Mode::Browse && !a.should_quit(), "q goes back to the list, not out");
}

#[test]
fn copy_path_from_the_menu_copies_the_session_file() {
    let sb = sandbox("copy-path");
    let mut a = app(&sb, fixture(&sb));
    open_menu_row(&mut a, 5); // Copy its path
    assert!(a.status().contains("copied"), "status: {}", a.status());
    assert!(a.status().contains("2026-10-01T10-00-00-000Z"), "the copied thing is the file path: {}", a.status());
}

/// Enter on the only session, then `row` downs, then Enter: run that menu row.
fn open_menu_row(a: &mut App, row: usize) {
    press(a, Ev::Enter);
    for _ in 0..row {
        press(a, Ev::Down);
    }
    press(a, Ev::Enter);
}

const OTHER: &str = "bbbbbbbb-1111-2222-3333-444444444444";

/// Two omp sessions, the newer one (`OTHER`) first in the list, and the cursor on the older one (`SID`).
fn two_sessions(sb: &PathBuf) -> (App, PathBuf) {
    let roots = fixture(sb);
    let dir = roots.locations.sessions_dir("omp").join("-tmp");
    let session = |id: &str, title: &str| {
        let path = dir.join(format!("2026-10-01T10-00-00-000Z_{id}.jsonl"));
        fs::write(&path, format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"cwd\":\"/tmp\",\"title\":\"{title}\"}}\n")).unwrap();
        path
    };
    let mine = session(SID, "Mine");
    fs::File::options().write(true).open(&mine).unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
    session(OTHER, "Somebody else's");
    let mut a = app(sb, roots);
    a.set_teams(vec!["team-a".into(), "team-b".into()]);
    a.set_installed_targets(vec!["omp".into(), "pi".into(), "claude".into()]);
    press(&mut a, Ev::Down);
    assert!(a.selected_row().unwrap().key.contains(SID));
    (a, mine)
}

/// The list is read again under an open dialog (the daemon wrote its state, a title arrived), and the session the dialog
/// was opened for is not in it any more. The highlight falls back to the first row, which is another session.
#[test]
fn a_dialog_never_acts_on_another_session_than_the_one_it_was_opened_for() {
    let dialogs: [(&str, fn(&mut App)); 4] = [
        ("share", |a| { press(a, Ev::Char('s')); press(a, Ev::Char(' ')); }),
        ("rename", |a| press(a, Ev::Char('r'))),
        ("mirror", |a| { open_picker(a); press(a, Ev::Char('a')); }),
        ("menu", |a| { press(a, Ev::Enter); press(a, Ev::Down); }),
    ];
    for (name, open) in dialogs {
        let sb = sandbox(&format!("moved-{name}"));
        let (mut a, mine) = two_sessions(&sb);
        open(&mut a);
        let other = a.visible_rows()[0].key.clone();
        let before = fs::read(&other).unwrap();
        fs::remove_file(&mine).unwrap();
        a.refresh_rows();
        assert!(a.selected_row().unwrap().key.contains(OTHER), "{name}: the highlight is on the other session now");
        if name == "rename" { press(&mut a, Ev::Char('X')); }
        press(&mut a, Ev::Enter);
        assert_eq!(a.mode(), Mode::Browse, "{name}");
        assert!(a.state().shares_of(OTHER).is_empty(), "{name}: another session is not shared");
        assert_eq!(fs::read(&other).unwrap(), before, "{name}: another session is not renamed");
        assert!(a.state().sources.get(&other).is_none_or(|s| s.chosen_targets.is_empty()), "{name}: another session is not mirrored");
        assert!(a.status().contains("not listed any more") || a.status().contains("nothing was done"), "{name}: {}", a.status());
        let _ = fs::remove_dir_all(&sb);
    }
}

/// The same dialogs still work when the list only changes its order or its filter.
#[test]
fn a_dialog_keeps_its_session_while_the_list_moves_around_it() {
    let sb = sandbox("reordered");
    let (mut a, mine) = two_sessions(&sb);
    press(&mut a, Ev::Char('s'));
    press(&mut a, Ev::Char(' '));
    fs::File::options().write(true).open(&mine).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    a.refresh_rows();
    press(&mut a, Ev::Enter);
    assert_eq!(a.state().shares_of(SID).into_iter().collect::<Vec<_>>(), ["team-a"]);
    assert!(a.state().shares_of(OTHER).is_empty());
}
