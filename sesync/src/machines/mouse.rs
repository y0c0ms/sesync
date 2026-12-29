//! What `sesync machine attach` does with this terminal's input when the remote program uses the mouse: the wheel and a
//! click go on to the pane (SGR, at the pane's own row). A drag with the left button is one of two things, told apart by
//! how it starts, since a swipe with a pen, a mouse and a touchpad all report the same (a finger, in ghostty, reports no
//! motion at all): a drag that starts sideways, or after a short hold, selects in the pane, inside the part of the screen
//! it began in; a quick up or down one is a swipe and becomes wheel steps. So the left press is kept back until the
//! drag shows what it is, or the release makes it a click. The end of a selection is marked, since the text the program
//! copies is wanted on this machine. F12 gives the mouse to this terminal and back.
//!
//! For every program, mouse or not: Ctrl+V, and an empty paste (the terminal's answer to a clipboard with no text), ask
//! for this machine's clipboard (`paste.rs`). A paste from this terminal is sent on whole, with nothing in it read as a
//! key. Everything else is typing and goes to the pane byte for byte.

use super::attach::DETACH;
use super::paste::{PASTE_END, PASTE_KEYS, PASTE_START};
use std::time::{Duration, Instant};

/// Button presses, drags and the wheel, in SGR form.
pub const MOUSE_ON: &str = "\x1b[?1002h\x1b[?1006h";
/// The mouse back to the terminal, whatever was turned on.
pub const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1002l\x1b[?1000l";
/// F12: the mouse off (so this terminal selects text) and on again.
pub const TOGGLE: &[u8] = b"\x1b[24~";
/// The start of an SGR mouse report.
const REPORT: &[u8] = b"\x1b[<";
/// A report is never longer than this; anything longer is not one.
const REPORT_MAX: usize = 24;

/// How long the start of a sequence waits for its rest before it is taken as typing (a lone Esc).
const SEQUENCE_WAIT: Duration = Duration::from_millis(40);
/// How long the end of a paste is waited for after its last piece.
const PASTE_WAIT: Duration = Duration::from_secs(2);
/// A press held this long before it moves starts a selection, whatever way it then goes.
pub const HOLD: Duration = Duration::from_millis(300);

const WHEEL: u32 = 64;
const MOTION: u32 = 32;
const EXTRA: u32 = 128;
const MODIFIERS: u32 = 4 | 8 | 16;

/// Where this window shows the pane: its rows (the last one is the status line) and the rows of the screen drawn.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub rows: u16,
    pub lines: usize,
}

impl View {
    /// The pane's row under this window's row `y` (both from 1). The window shows the pane's bottom rows; a row on
    /// the status line or below the screen counts as the last row shown above it.
    pub(crate) fn pane_row(self, y: u32) -> u32 {
        let room = u32::from(self.rows.max(2)) - 1;
        let lines = u32::try_from(self.lines).unwrap_or(u32::MAX).max(1);
        let cut = lines.saturating_sub(room);
        (y.clamp(1, room) + cut).min(lines)
    }
}

/// What the input asks for, in the order it was typed.
#[derive(Debug, PartialEq)]
pub enum Typed {
    Send(Vec<u8>),
    /// Sent on as well; the remote program copies its selection when it reads this.
    Copy(Vec<u8>),
    /// This machine's clipboard is to be pasted.
    Paste,
    Toggle,
    Detach,
}

/// A button that is down.
enum Drag {
    /// The left button went down and has not moved far enough to tell a swipe from a selection: nothing is sent yet.
    Undecided { button: u32, x: u32, y: u32, at: Instant },
    /// The pane has the press: what follows is its own. `at` is where the pointer is, once it moved.
    Held { button: u32, at: Option<(u32, u32)> },
    /// A swipe that began at `x`, `y`; the rows are counted up to `row`.
    Swipe { x: u32, y: u32, row: u32 },
}

/// The input read so far that is not yet a whole sequence, and the drag under way.
#[derive(Default)]
pub struct Input {
    pending: Vec<u8>,
    /// A paste from this terminal whose end has not come yet, its start marker included.
    pasting: Option<Vec<u8>>,
    drag: Option<Drag>,
}

impl Input {
    /// How long to wait for more input while the end of it may be the start of a sequence, or inside a paste: then
    /// [`Input::flush`] it. None when nothing is held.
    pub fn waiting(&self) -> Option<Duration> {
        match &self.pasting {
            Some(_) => Some(PASTE_WAIT),
            None => (!self.pending.is_empty()).then_some(SEQUENCE_WAIT),
        }
    }

    /// The held bytes as typing: nothing followed them, so they were keys (Esc, most often) or a paste that never ended.
    pub fn flush(&mut self) -> Vec<u8> {
        let mut held = self.pasting.take().unwrap_or_default();
        held.extend(std::mem::take(&mut self.pending));
        held
    }

    /// While a selection rests on the first row of the window, or on the status line, one step of scrolling there: the
    /// wheel, then the drag again, so the selection takes in what came into view. None otherwise.
    pub fn edge(&self, view: View) -> Option<Vec<u8>> {
        self.edge_at(view, view.rows)
    }

    /// As [`Input::edge`], in a window whose last row that scrolls on is `last`: one without a status line ends in the text.
    pub(crate) fn edge_at(&self, view: View, last: u16) -> Option<Vec<u8>> {
        let Some(Drag::Held { button, at: Some((x, y)) }) = self.drag else { return None };
        let wheel = match y {
            _ if button & !MODIFIERS != 0 => return None,
            1 => WHEEL,
            _ if y >= u32::from(last) => WHEEL + 1,
            _ => return None,
        };
        let row = view.pane_row(y);
        Some(format!("\x1b[<{wheel};{x};{row}M\x1b[<{};{x};{row}M", button | MOTION).into_bytes())
    }

    /// What `bytes` of input ask for. `view` is given for a program that uses the mouse: its reports and F12 are read.
    pub fn feed(&mut self, bytes: &[u8], view: Option<View>, now: Instant) -> Vec<Typed> {
        let mut all = std::mem::take(&mut self.pending);
        all.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut send = Vec::new();
        let mut rest = all.as_slice();
        while let Some(&first) = rest.first() {
            if let Some(mut held) = self.pasting.take() {
                // Everything up to the end marker is the paste, whatever it looks like.
                held.extend_from_slice(rest);
                let body = PASTE_START.len();
                let Some(at) = held[body..].windows(PASTE_END.len()).position(|w| w == PASTE_END) else {
                    self.pasting = Some(held);
                    break;
                };
                let end = body + at + PASTE_END.len();
                let taken = rest.len() - (held.len() - end);
                if at == 0 {
                    // Nothing in it: the clipboard holds no text (an image). Sent on, the program would read its own.
                    push(&mut out, &mut send, Some(Typed::Paste));
                } else {
                    held.truncate(end);
                    send.extend(held);
                }
                rest = &rest[taken..];
                continue;
            }
            if let Some(after) = PASTE_KEYS.iter().find_map(|key| rest.strip_prefix(*key)) {
                push(&mut out, &mut send, Some(Typed::Paste));
                rest = after;
                continue;
            }
            if let Some(after) = rest.strip_prefix(PASTE_START) {
                self.pasting = Some(PASTE_START.to_vec());
                rest = after;
                if rest.is_empty() {
                    break;
                }
                continue;
            }
            if first == DETACH {
                push(&mut out, &mut send, Some(Typed::Detach));
                return out;
            }
            let starts = |sequence: &[u8]| sequence.starts_with(rest) && rest.len() > 1;
            if first == 0x1b && (rest.len() == 1 || starts(PASTE_START) || PASTE_KEYS.iter().any(|k| starts(k))) {
                self.pending = rest.to_vec();
                break;
            }
            if let (0x1b, Some(view)) = (first, view) {
                if let Some(after) = rest.strip_prefix(TOGGLE) {
                    push(&mut out, &mut send, Some(Typed::Toggle));
                    rest = after;
                    continue;
                }
                match report(rest) {
                    Report::Whole { button, x, y, down, len } => {
                        if self.mouse((button, x, y, down), view, now, &mut send) {
                            out.push(Typed::Copy(std::mem::take(&mut send)));
                        }
                        rest = &rest[len..];
                        continue;
                    }
                    Report::Part => {
                        self.pending = rest.to_vec();
                        break;
                    }
                    Report::Not if starts(TOGGLE) => {
                        self.pending = rest.to_vec();
                        break;
                    }
                    Report::Not => {}
                }
            }
            send.push(first);
            rest = &rest[1..];
        }
        push(&mut out, &mut send, None);
        out
    }

    /// What one mouse report sends on to the pane. True when it ended a selection with the left button: the remote
    /// program copies it then.
    pub(crate) fn mouse(&mut self, (button, x, y, down): (u32, u32, u32, bool), view: View, now: Instant, send: &mut Vec<u8>) -> bool {
        let mut report = |button: u32, x: u32, y: u32, end: char| {
            send.extend_from_slice(format!("\x1b[<{button};{x};{}{end}", view.pane_row(y)).as_bytes());
        };
        if button & EXTRA != 0 {
            return false;
        }
        if button & WHEEL != 0 {
            if down {
                report(button, x, y, 'M');
            }
            return false;
        }
        if button & MOTION != 0 {
            self.drag = match self.drag.take() {
                Some(Drag::Undecided { button: first, x: from_x, y: from_y, at }) => {
                    let (across, rows) = (x.abs_diff(from_x), y.abs_diff(from_y));
                    let held = now.saturating_duration_since(at) >= HOLD && (across, rows) != (0, 0);
                    // A cell is about twice as high as wide, so this is under 45 degrees from the line.
                    if held || (across >= 2 && across >= 2 * rows) {
                        report(first, from_x, from_y, 'M');
                        report(button, x, y, 'M');
                        Some(Drag::Held { button: first, at: Some((x, y)) })
                    } else if rows >= 2 {
                        swipe(&mut report, (from_x, from_y), from_y, y);
                        Some(Drag::Swipe { x: from_x, y: from_y, row: y })
                    } else {
                        // One cell is the hand, not yet a direction.
                        Some(Drag::Undecided { button: first, x: from_x, y: from_y, at })
                    }
                }
                Some(Drag::Held { button: first, .. }) => {
                    report(button, x, y, 'M');
                    Some(Drag::Held { button: first, at: Some((x, y)) })
                }
                Some(Drag::Swipe { x: from_x, y: from_y, row }) => {
                    swipe(&mut report, (from_x, from_y), row, y);
                    Some(Drag::Swipe { x: from_x, y: from_y, row: y })
                }
                None => None,
            };
            return false;
        }
        if down {
            // The status line is this window's own row: nothing starts there.
            self.drag = if y >= u32::from(view.rows) {
                None
            } else if button & !MODIFIERS == 0 {
                Some(Drag::Undecided { button, x, y, at: now })
            } else {
                report(button, x, y, 'M');
                Some(Drag::Held { button, at: None })
            };
            return false;
        }
        match self.drag.take() {
            Some(Drag::Undecided { button, x, y, .. }) => {
                report(button, x, y, 'M');
                report(button, x, y, 'm');
                false
            }
            Some(Drag::Held { button: first, at }) => {
                report(button, x, y, 'm');
                at.is_some() && first & !MODIFIERS == 0
            }
            Some(Drag::Swipe { .. }) | None => false,
        }
    }
}

/// The wheel steps of a swipe that moved from row `from` to row `to`, one a row (a full-screen agent scrolls one line a
/// step, so the text follows the hand): moving down pulls older text into view, the wheel up.
fn swipe(report: &mut impl FnMut(u32, u32, u32, char), (x, y): (u32, u32), from: u32, to: u32) {
    let wheel = if to > from { WHEEL } else { WHEEL + 1 };
    for _ in 0..to.abs_diff(from) {
        report(wheel, x, y, 'M');
    }
}

/// The typing gathered so far, then `next`.
fn push(out: &mut Vec<Typed>, send: &mut Vec<u8>, next: Option<Typed>) {
    if !send.is_empty() {
        out.push(Typed::Send(std::mem::take(send)));
    }
    out.extend(next);
}

pub(crate) enum Report {
    Whole { button: u32, x: u32, y: u32, down: bool, len: usize },
    /// The start of one, cut off by the end of the read.
    Part,
    Not,
}

/// The SGR mouse report `bytes` starts with: `ESC [ < button ; x ; y` and `M` (press, motion, wheel) or `m` (release).
pub(crate) fn report(bytes: &[u8]) -> Report {
    let Some(body) = bytes.strip_prefix(REPORT) else {
        return if REPORT.starts_with(bytes) { Report::Part } else { Report::Not };
    };
    let end = body.iter().position(|b| !(b.is_ascii_digit() || *b == b';'));
    let Some(end) = end else {
        return if bytes.len() < REPORT_MAX { Report::Part } else { Report::Not };
    };
    let down = match body[end] {
        b'M' => true,
        b'm' => false,
        _ => return Report::Not,
    };
    let fields: Vec<Option<u32>> = body[..end].split(|&b| b == b';').map(|f| std::str::from_utf8(f).ok()?.parse().ok()).collect();
    match fields.as_slice() {
        [Some(button), Some(x), Some(y)] => Report::Whole { button: *button, x: *x, y: *y, down, len: REPORT.len() + end + 1 },
        _ => Report::Not,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: View = View { rows: 35, lines: 34 };

    fn sent(text: &str) -> Vec<Typed> {
        vec![Typed::Send(text.as_bytes().to_vec())]
    }

    fn copy(text: &str) -> Vec<Typed> {
        vec![Typed::Copy(text.as_bytes().to_vec())]
    }

    fn nothing() -> Vec<Typed> {
        Vec::new()
    }

    /// `text` read at once, long after anything before it.
    fn feed(input: &mut Input, text: &str, view: View) -> Vec<Typed> {
        input.feed(text.as_bytes(), Some(view), Instant::now())
    }

    #[test]
    fn a_wheel_report_goes_to_the_pane_row_under_the_pointer() {
        let mut input = Input::default();
        assert_eq!(feed(&mut input, "\x1b[<64;10;5M", WHOLE), sent("\x1b[<64;10;5M"), "a window as high as the pane: same row");
        // 40 of the pane's 90 rows do not fit a window with 39 rows above its status line: 51 are cut from the top.
        let small = View { rows: 40, lines: 90 };
        assert_eq!(feed(&mut input, "\x1b[<65;3;1M", small), sent("\x1b[<65;3;52M"));
        assert_eq!(feed(&mut input, "\x1b[<64;3;39M", small), sent("\x1b[<64;3;90M"), "the last row shown is the pane's last");
        assert_eq!(feed(&mut input, "\x1b[<64;3;40M", small), sent("\x1b[<64;3;90M"), "the status line counts as that row");
        let tall = View { rows: 50, lines: 10 };
        assert_eq!(feed(&mut input, "\x1b[<64;3;30M", tall), sent("\x1b[<64;3;10M"), "below a short screen: its last row");
    }

    #[test]
    fn keys_pass_byte_for_byte_and_a_click_goes_to_the_row_under_the_pointer() {
        let mut input = Input::default();
        let keys = "a\x1b[5~\x1b[6~\x1b[F\x1b[1;5A\x1b[200~x\x1b[201~";
        assert_eq!(feed(&mut input, keys, WHOLE), sent(keys), "PgUp, PgDn, End and a paste are typing");
        assert_eq!(feed(&mut input, "\x1b[<0;4;4M", WHOLE), nothing(), "kept until it is a click or a drag");
        assert_eq!(feed(&mut input, "\x1b[<0;4;4m", WHOLE), sent("\x1b[<0;4;4M\x1b[<0;4;4m"));
        assert_eq!(feed(&mut input, "\x1b[<2;4;4M\x1b[<2;4;4m", WHOLE), sent("\x1b[<2;4;4M\x1b[<2;4;4m"), "the right button at once");
        assert_eq!(feed(&mut input, "\x1b[<0;4;35M\x1b[<32;4;20M\x1b[<0;4;20m", WHOLE), nothing(), "the status line is not the pane's");
        let small = View { rows: 40, lines: 90 };
        assert_eq!(feed(&mut input, "\x1b[<0;3;1M\x1b[<0;3;1m", small), sent("\x1b[<0;3;52M\x1b[<0;3;52m"));
        assert_eq!(input.waiting(), None);
    }

    #[test]
    fn a_tap_that_wobbles_by_a_cell_is_a_click_where_it_went_down() {
        let mut input = Input::default();
        let wobble = "\x1b[<0;9;9M\x1b[<32;10;10M\x1b[<32;9;8M\x1b[<0;10;10m";
        assert_eq!(feed(&mut input, wobble, WHOLE), sent("\x1b[<0;9;9M\x1b[<0;9;9m"));
    }

    #[test]
    fn a_drag_that_starts_sideways_selects_and_its_end_asks_for_the_copied_text() {
        let mut input = Input::default();
        assert_eq!(feed(&mut input, "\x1b[<0;4;4M", WHOLE), nothing());
        assert_eq!(feed(&mut input, "\x1b[<32;9;6M", WHOLE), sent("\x1b[<0;4;4M\x1b[<32;9;6M"));
        assert_eq!(feed(&mut input, "\x1b[<32;9;20M", WHOLE), sent("\x1b[<32;9;20M"), "then any way");
        assert_eq!(feed(&mut input, "\x1b[<0;9;20m", WHOLE), copy("\x1b[<0;9;20m"));
        assert_eq!(feed(&mut input, "\x1b[<0;9;6m\x1b[<32;9;9M", WHOLE), nothing(), "nothing is held any more");
        assert_eq!(feed(&mut input, "\x1b[<2;4;4M\x1b[<34;9;6M\x1b[<2;9;6m", WHOLE), sent("\x1b[<2;4;4M\x1b[<34;9;6M\x1b[<2;9;6m"), "only the left button copies");
    }

    #[test]
    fn a_drag_after_a_hold_selects_even_straight_down() {
        let mut input = Input::default();
        let start = Instant::now();
        assert_eq!(input.feed(b"\x1b[<0;4;4M", Some(WHOLE), start), nothing());
        let later = start + HOLD;
        assert_eq!(input.feed(b"\x1b[<32;4;5M", Some(WHOLE), later), sent("\x1b[<0;4;4M\x1b[<32;4;5M"));
        assert_eq!(input.feed(b"\x1b[<0;4;5m", Some(WHOLE), later), copy("\x1b[<0;4;5m"));
    }

    #[test]
    fn a_quick_swipe_down_is_the_wheel_up_and_up_the_wheel_down_at_the_pressed_cell() {
        let mut input = Input::default();
        assert_eq!(feed(&mut input, "\x1b[<0;20;10M", WHOLE), nothing());
        assert_eq!(feed(&mut input, "\x1b[<32;21;12M", WHOLE), sent("\x1b[<64;20;10M\x1b[<64;20;10M"), "2 rows down");
        assert_eq!(feed(&mut input, "\x1b[<32;30;11M", WHOLE), sent("\x1b[<65;20;10M"), "a row back up, sideways or not");
        assert_eq!(feed(&mut input, "\x1b[<0;30;11m", WHOLE), nothing(), "a swipe is no click and copies nothing");
        assert_eq!(feed(&mut input, "\x1b[<0;20;20M\x1b[<32;20;18M\x1b[<0;20;18m", WHOLE), sent("\x1b[<65;20;20M\x1b[<65;20;20M"));
    }

    #[test]
    fn a_selection_resting_at_the_top_or_on_the_status_line_scrolls() {
        let mut input = Input::default();
        assert_eq!(input.edge(WHOLE), None);
        feed(&mut input, "\x1b[<0;4;9M\x1b[<32;9;9M", WHOLE);
        assert_eq!(input.edge(WHOLE), None, "in the middle");
        feed(&mut input, "\x1b[<32;9;1M", WHOLE);
        assert_eq!(input.edge(WHOLE), Some(b"\x1b[<64;9;1M\x1b[<32;9;1M".to_vec()));
        feed(&mut input, "\x1b[<32;9;35M", WHOLE);
        assert_eq!(input.edge(WHOLE), Some(b"\x1b[<65;9;34M\x1b[<32;9;34M".to_vec()));
        feed(&mut input, "\x1b[<0;9;35m", WHOLE);
        assert_eq!(input.edge(WHOLE), None, "released");
        feed(&mut input, "\x1b[<0;4;9M\x1b[<32;4;1M", WHOLE);
        assert_eq!(input.edge(WHOLE), None, "a swipe to the top is not a selection");
    }

    #[test]
    fn a_report_split_between_two_reads_is_one_report() {
        for cut in 1..b"\x1b[<64;10;5M".len() {
            let mut input = Input::default();
            let all = b"\x1b[<64;10;5M";
            assert_eq!(input.feed(&all[..cut], Some(WHOLE), Instant::now()), nothing(), "cut at {cut}");
            assert_eq!(input.waiting(), Some(SEQUENCE_WAIT), "cut at {cut}");
            assert_eq!(input.feed(&all[cut..], Some(WHOLE), Instant::now()), sent("\x1b[<64;10;5M"), "cut at {cut}");
        }
    }

    #[test]
    fn a_lone_escape_is_typed_once_nothing_follows_it() {
        let mut input = Input::default();
        assert_eq!(input.feed(b"ab\x1b", Some(WHOLE), Instant::now()), sent("ab"));
        assert_eq!(input.waiting(), Some(SEQUENCE_WAIT));
        assert_eq!(input.flush(), b"\x1b");
        assert_eq!(input.waiting(), None);
        assert_eq!(input.feed(b"\x1bx", Some(WHOLE), Instant::now()), sent("\x1bx"), "Alt+x is not held");
    }

    #[test]
    fn f12_toggles_and_ctrl_right_bracket_detaches_in_order() {
        let mut input = Input::default();
        assert_eq!(
            input.feed(b"a\x1b[24~b\x1dc", Some(WHOLE), Instant::now()),
            vec![Typed::Send(b"a".to_vec()), Typed::Toggle, Typed::Send(b"b".to_vec()), Typed::Detach]
        );
        assert_eq!(input.feed(b"\x1b\x1d", Some(WHOLE), Instant::now()), vec![Typed::Send(b"\x1b".to_vec()), Typed::Detach]);
    }

    #[test]
    fn ctrl_v_and_an_empty_paste_ask_for_this_machines_clipboard_and_are_not_sent() {
        for view in [Some(WHOLE), None] {
            let mut input = Input::default();
            for key in ["\x16", "\x1b[118;5u", "\x1b[27;5;118~", "\x1b[200~\x1b[201~"] {
                assert_eq!(input.feed(key.as_bytes(), view, Instant::now()), vec![Typed::Paste], "{key:?}");
            }
            assert_eq!(
                input.feed(b"a\x16b", view, Instant::now()),
                vec![Typed::Send(b"a".to_vec()), Typed::Paste, Typed::Send(b"b".to_vec())]
            );
        }
    }

    #[test]
    fn a_paste_from_this_terminal_is_sent_whole_and_read_as_no_key() {
        let paste = "\x1b[200~a\x1d\x16\x1b[<0;1;1M\rb\x1b[201~";
        for view in [Some(WHOLE), None] {
            let mut input = Input::default();
            assert_eq!(input.feed(paste.as_bytes(), view, Instant::now()), sent(paste));
            // In two reads, cut anywhere.
            for cut in 1..paste.len() {
                let mut input = Input::default();
                let mut got = input.feed(&paste.as_bytes()[..cut], view, Instant::now());
                assert_eq!(got, nothing(), "cut at {cut}");
                got = input.feed(&paste.as_bytes()[cut..], view, Instant::now());
                assert_eq!(got, sent(paste), "cut at {cut}");
                assert_eq!(input.waiting(), None);
            }
        }
        let mut input = Input::default();
        assert_eq!(input.feed(b"\x1b[200~half", None, Instant::now()), nothing());
        assert_eq!(input.waiting(), Some(PASTE_WAIT));
        assert_eq!(input.flush(), b"\x1b[200~half");
    }

    #[test]
    fn without_the_mouse_reports_and_f12_are_typing() {
        let mut input = Input::default();
        let keys = "\x1b[<64;3;3M\x1b[24~";
        assert_eq!(input.feed(keys.as_bytes(), None, Instant::now()), sent(keys));
        assert_eq!(input.feed(b"q\x1d", None, Instant::now()), vec![Typed::Send(b"q".to_vec()), Typed::Detach]);
    }

    #[test]
    fn what_is_not_a_report_is_typing() {
        let mut input = Input::default();
        for text in ["\x1b[<a", "\x1b[<1;2M", "\x1b[<999999999999;1;1M", "\x1b[<1;1;1;1;1;1;1;1;1;1;1;1"] {
            assert_eq!(feed(&mut input, text, WHOLE), sent(text), "{text:?}");
        }
    }
}
