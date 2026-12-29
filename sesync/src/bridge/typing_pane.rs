//! The herdr pane a terminal handle names, remembered while somebody types into it, so that a key does not ask herdr
//! for its list first.
//!
//! What is typed must never reach another pane. While one herdr server runs, a pane id is given once, and its terminal
//! never changes; a closed pane's id is refused, not reused (herdr 0.9.5: `generate_workspace_id`,
//! `next_public_pane_number`). A herdr that starts again gives its panes new terminals under the old ids. So a pane is
//! remembered with the server it was listed by ([`Herdr::typing_panes`]), and for no other.

use super::herdr::{self, Herdr, Pane};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How old a remembered pane may be for a click or the wheel: they are written in the unit of the program that runs there
/// (`mouse_px`), which may be another one by then.
const POINTER: Duration = Duration::from_secs(1);

struct Known {
    server: String,
    pane: Pane,
    at: Instant,
}

/// The panes typed into, by terminal id.
#[derive(Default)]
pub struct TypingPanes(Mutex<HashMap<String, Known>>);

/// The pane of `terminal_id`, None when herdr has no such terminal.
fn find(h: &dyn Herdr, terminal_id: &str, pointer: bool) -> Result<Option<Pane>, String> {
    // Read before the list: a herdr that starts in between makes what is remembered unusable, not wrong.
    let memory = h.typing_panes();
    if let Some((panes, server)) = &memory {
        if let Some(known) = panes.0.lock().get(terminal_id) {
            if known.server == *server && (!pointer || known.at.elapsed() < POINTER) {
                return Ok(Some(known.pane.clone()));
            }
        }
    }
    let panes = herdr::list_panes(h)?;
    let found = panes.iter().find(|p| p.terminal_id == terminal_id).cloned();
    if let Some((memory, server)) = memory {
        let mut known = memory.0.lock();
        // What this server has closed, and the panes of the one before it, are of no more use.
        known.retain(|id, k| k.server == server && panes.iter().any(|p| p.terminal_id == *id));
        if let Some(pane) = &found {
            known.insert(terminal_id.to_string(), Known { server, pane: pane.clone(), at: Instant::now() });
        }
    }
    Ok(found)
}

/// Why nothing was typed.
#[derive(Debug, PartialEq)]
pub enum Untyped {
    /// herdr has no such terminal.
    Gone,
    /// herdr could not be asked for its panes.
    Unlisted(String),
    /// herdr did not take it.
    Refused(String),
}

/// `type_into` the pane of `terminal_id`. When herdr no longer knows the remembered pane it has typed nothing; the list is
/// then asked once more, as it is for a pane nobody has typed into yet.
pub fn with(h: &dyn Herdr, terminal_id: &str, pointer: bool, type_into: impl Fn(&Pane) -> Result<(), String>) -> Result<(), Untyped> {
    let pane = |pointer| find(h, terminal_id, pointer).map_err(Untyped::Unlisted)?.ok_or(Untyped::Gone);
    let first = pane(pointer)?;
    match type_into(&first) {
        Err(why) if why == format!("pane {} not found", first.pane_id) => {
            if let Some((memory, _)) = h.typing_panes() {
                memory.0.lock().remove(terminal_id);
            }
            type_into(&pane(pointer)?).map_err(Untyped::Refused)
        }
        done => done.map_err(Untyped::Refused),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::testkit::FakeHerdr;
    use std::sync::Arc;

    fn typed(herdr: &Arc<FakeHerdr>, terminal: &str, text: &str, pointer: bool) -> Result<(), Untyped> {
        with(herdr.as_ref(), terminal, pointer, |pane| herdr::send_text(herdr.as_ref(), &pane.pane_id, text))
    }

    fn lists(herdr: &FakeHerdr) -> usize {
        herdr.calls().iter().filter(|c| *c == "pane.list").count()
    }

    #[test]
    fn the_list_is_asked_once_for_many_keys() {
        let herdr = FakeHerdr::new();
        let (a, b) = (herdr.open_tab("w", "a", "/work", &[]), herdr.open_tab("w", "b", "/work", &[]));
        for _ in 0..5 {
            typed(&herdr, &a.terminal_id, "a", false).unwrap();
            typed(&herdr, &b.terminal_id, "b", false).unwrap();
            typed(&herdr, &b.terminal_id, "\x1b[<0;1;1M", true).unwrap();
        }
        assert_eq!(lists(&herdr), 2);
        assert!(herdr.sends().iter().all(|(pane, text)| (*pane == a.pane_id) == (text == "a")), "{:?}", herdr.sends());
    }

    #[test]
    fn a_closed_terminal_gets_nothing_and_neither_does_any_other_pane() {
        let herdr = FakeHerdr::new();
        let (a, _b) = (herdr.open_tab("w", "a", "/work", &[]), herdr.open_tab("w", "b", "/work", &[]));
        typed(&herdr, &a.terminal_id, "1", false).unwrap();
        herdr.close_pane(&a.pane_id);
        assert_eq!(typed(&herdr, &a.terminal_id, "2", false), Err(Untyped::Gone));
        assert_eq!(herdr.sends(), [(a.pane_id.clone(), "1".to_string())]);
    }

    /// herdr was started again: the pane has its old id and another program in it, whose terminal has another handle.
    #[test]
    fn a_pane_id_another_herdr_gives_to_another_terminal_gets_nothing() {
        let herdr = FakeHerdr::new();
        let a = herdr.open_tab("w", "a", "/work", &[]);
        typed(&herdr, &a.terminal_id, "1", false).unwrap();
        herdr.start_again();
        let now = herdr::list_panes(herdr.as_ref()).unwrap();
        assert_eq!(now[0].pane_id, a.pane_id, "the old id");
        assert_ne!(now[0].terminal_id, a.terminal_id, "another terminal");
        assert_eq!(typed(&herdr, &a.terminal_id, "rm -r x", false), Err(Untyped::Gone));
        assert_eq!(herdr.sends().len(), 1, "{:?}", herdr.sends());
    }

    #[test]
    fn a_terminal_whose_pane_got_another_id_is_found_again_and_typed_into_once() {
        let herdr = FakeHerdr::new();
        let a = herdr.open_tab("w", "a", "/work", &[]);
        typed(&herdr, &a.terminal_id, "1", false).unwrap();
        herdr.rename_pane_id(&a.pane_id, "w9:p9");
        typed(&herdr, &a.terminal_id, "2", false).unwrap();
        assert_eq!(herdr.sends(), [(a.pane_id.clone(), "1".to_string()), ("w9:p9".to_string(), "2".to_string())]);
    }

    #[test]
    fn a_herdr_that_does_not_say_which_one_it_is_is_asked_each_time() {
        let herdr = FakeHerdr::new();
        herdr.hide_server();
        let a = herdr.open_tab("w", "a", "/work", &[]);
        typed(&herdr, &a.terminal_id, "1", false).unwrap();
        typed(&herdr, &a.terminal_id, "2", false).unwrap();
        assert_eq!(lists(&herdr), 2);
    }
}
