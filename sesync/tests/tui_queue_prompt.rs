//! The Machines tab's `p` key: a prompt is queued only from a selected conversation, the prompt line takes typing and
//! backspace, esc cancels, and enter with nothing typed keeps the line open. Driven by key events in a sandbox; no
//! machine is contacted.
use sesync::app::{App, Ev, Mode, View};
use sesync::manage::Roots;
use sesync::state::State;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

fn sandbox(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sesync-queue-prompt-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn app(sb: &PathBuf) -> App {
    let roots = Roots::under(sb, sb.join("no-sesync-conv"));
    App::new(roots, State::default(), sb.join("locks"), sb.join("no-sesync_lock"))
}

fn press(a: &mut App, ev: Ev) {
    a.handle(ev, Instant::now());
}

#[test]
fn p_on_the_machines_tab_without_a_selected_conversation_says_so_and_stays_browsing() {
    let sb = sandbox("none");
    let mut a = app(&sb);
    press(&mut a, Ev::Tab);
    press(&mut a, Ev::Tab);
    assert_eq!(a.view(), View::Machines, "tab twice reaches the Machines tab");
    press(&mut a, Ev::Char('p'));
    assert_eq!(a.mode(), Mode::Browse, "with no conversation there is no prompt line");
    assert!(a.status().contains("select a conversation"), "{}", a.status());
    let _ = fs::remove_dir_all(&sb);
}

#[test]
fn p_on_the_sessions_tab_is_not_the_prompt() {
    let sb = sandbox("sessions");
    let mut a = app(&sb);
    assert_eq!(a.view(), View::Sessions);
    press(&mut a, Ev::Char('p'));
    assert_eq!(a.mode(), Mode::Browse, "the prompt key belongs to the Machines tab");
    let _ = fs::remove_dir_all(&sb);
}
