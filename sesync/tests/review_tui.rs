//! What the screen keeps and shows: dialogs on an 80x24 terminal, typed text, the one-time secret, the team list
//! after a failed pull, and a save that failed.

#[path = "support/team_list.rs"]
mod team_list;

use sesync::app::{App, Ev, Mode};
use sesync::form::Kind;
use sesync::manage::Roots;
use sesync::state::State;
use sesync::team_actions::SetupDone;
use sesync::team_join::{Standing, TeamCard};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use team_list::*;

fn press(a: &mut App, ev: Ev) {
    a.handle(ev, Instant::now());
}

fn sessions_app(sb: &Path) -> App {
    write_local(sb, SAME, "Same", &[("ask one", "answer one")]);
    let mut a = App::new(
        Roots::under(sb, sb.join("no-sesync-conv")),
        State::default(),
        sb.join("locks"),
        sb.join("no-lock"),
    );
    a.refresh_rows();
    a
}

#[test]
fn the_divergence_dialog_shows_both_sides_turns_on_a_small_terminal() {
    let sb = sandbox("review-resolve");
    let mut a = five_states(&sb);
    select_team_row(&mut a, DIVERGED);
    press(&mut a, Ev::Enter);
    let text = screen_text(&a, 80, 24);
    assert!(text.contains("mine") && text.contains("theirs"), "{text}");
}

#[test]
fn the_join_fingerprint_is_whole_on_a_small_terminal() {
    let sb = sandbox("review-fingerprint");
    let mut a = five_states(&sb);
    a.set_team_cards(vec![TeamCard {
        space: "personal".into(),
        member: "ana".into(),
        machine: "laptop".into(),
        server: "https://sync.example.com".into(),
        standing: Standing::Waiting {
            fingerprint: "a1b2-c3d4-e5f6-a7b8".into(),
        },
    }]);
    press(&mut a, Ev::Tab);
    let text = screen_text(&a, 80, 24);
    assert!(text.contains("a1b2-c3d4-e5f6-a7b8"), "{text}");
}

#[test]
fn the_delete_dialog_shows_the_file_name_and_the_whole_warning() {
    let sb = sandbox("review-delete");
    let deep: PathBuf = sb.join("a-very-long-project-folder-name-that-goes-on/and-on-and-on/further-still-and-further");
    let mut a = sessions_app(&deep);
    press(&mut a, Ev::CtrlD);
    press(&mut a, Ev::CtrlD);
    assert_eq!(a.mode(), Mode::DeleteConfirm);
    let (_, path) = a.delete_preview().unwrap();
    assert!(path.len() > 120, "{path}");
    let name = Path::new(&path).file_name().unwrap().to_str().unwrap().to_string();
    let text = screen_text(&a, 120, 30);
    assert!(text.contains(&name), "{text}");
    assert!(text.contains("copies stay"), "{text}");
    assert!(
        text.contains("enter or y delete"),
        "every key that deletes is named:\n{text}"
    );
}

#[test]
fn typed_filter_text_stays_on_screen_when_another_message_arrives() {
    let sb = sandbox("review-filter");
    let mut a = sessions_app(&sb);
    press(&mut a, Ev::Char('/'));
    assert_eq!(a.mode(), Mode::Filter);
    for c in "x".repeat(100).chars().chain("zebra".chars()) {
        press(&mut a, Ev::Char(c));
    }
    let text = screen_text(&a, 80, 24);
    assert!(
        text.contains("zebra_"),
        "the end of a long input stays visible:\n{text}"
    );
    a.set_status("team pull: 3 verified");
    let text = screen_text(&a, 80, 24);
    assert!(text.contains("zebra_"), "{text}");
}

#[test]
fn the_one_time_secret_is_closed_by_esc_only_and_blocks_no_later_dialog() {
    let sb = sandbox("review-qr");
    let mut a = sessions_app(&sb);
    a.open_form(Kind::Invite, &[]);
    a.show_qr("personal", "otpauth://totp/x?secret=[REDACTED:Generic Secret]");
    press(&mut a, Ev::Char('x'));
    assert_eq!(
        a.mode(),
        Mode::Qr,
        "a key typed into the covered dialog keeps the secret on screen"
    );
    press(&mut a, Ev::Esc);
    a.open_form(Kind::Enroll, &[]);
    assert_eq!(a.mode(), Mode::Form);
}

#[test]
fn a_second_team_setup_waits_for_the_first() {
    let sb = sandbox("review-setup");
    let mut a = sessions_app(&sb);
    let submit = |a: &mut App| {
        a.open_form(
            Kind::Enroll,
            &[
                ("server url", "http://127.0.0.1:1"),
                ("team", "t"),
                ("member", "m"),
                ("machine", "box"),
                ("code", "123456"),
            ],
        );
        press(a, Ev::Enter);
    };
    submit(&mut a);
    assert!(a.take_setup_request().is_some(), "{}", a.status());
    submit(&mut a);
    assert!(
        a.take_setup_request().is_none(),
        "the first answer, maybe a secret, would be dropped"
    );
    press(&mut a, Ev::Esc);
    a.finish_setup(SetupDone {
        result: Ok("done".into()),
        created: None,
        joined: false,
    });
    submit(&mut a);
    assert!(a.take_setup_request().is_some());
}

#[test]
fn a_team_that_could_not_be_listed_keeps_its_rows() {
    let sb = sandbox("review-pull");
    let mut a = five_states(&sb);
    let rows = a.team_rows().len();
    a.set_team_problems([("team".to_string(), "the team service could not be reached".to_string())].into());
    a.set_pull_result(Vec::new(), 0);
    assert_eq!(a.team_rows().len(), rows);
}

#[test]
fn a_conversation_held_here_is_not_imported_beside_itself() {
    let sb = sandbox("review-import");
    let mut a = five_states(&sb);
    select_team_row(&mut a, SAME);
    press(&mut a, Ev::Char('i'));
    assert_ne!(a.mode(), Mode::Confirm, "{}", a.status());
}

#[test]
fn a_save_that_failed_is_said_and_tried_again() {
    let sb = sandbox("review-save");
    let mut a = sessions_app(&sb);
    let path = sb.join("state.json");
    fs::create_dir_all(&path).unwrap();
    assert!(a.save_user(&path).is_err());
    assert!(a.take_user_dirty(), "the choice is still to be saved");
    assert!(a.status_is_error(), "{}", a.status());
}

#[test]
fn a_save_waits_for_the_writer_that_holds_the_state_file() {
    let sb = sandbox("review-lock");
    let path = sb.join("state.json");
    State::default().save(&path).unwrap();
    // As the daemon holds it, between its read and its write.
    let held = fs::File::create(path.with_extension("json.lock")).unwrap();
    held.lock().unwrap();
    let (sent, done) = std::sync::mpsc::channel();
    let writer_path = path.clone();
    std::thread::spawn(move || sent.send(State::default().save_user(&writer_path).is_ok()));
    assert!(
        done.recv_timeout(std::time::Duration::from_millis(500)).is_err(),
        "it saved over the writer's read"
    );
    drop(held);
    assert_eq!(done.recv_timeout(std::time::Duration::from_secs(10)), Ok(true));
}
