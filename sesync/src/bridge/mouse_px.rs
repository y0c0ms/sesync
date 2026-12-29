//! Mouse positions for a program that asked its terminal for pixels (SGR mode 1016). A client (the phone, `sesync machine
//! attach`) sends the cell under the finger; spidair in a herdr pane that knows its size in pixels reads the numbers as
//! pixels, so a click landed in the top left corner. herdr does not report a pane's modes: spidair turns the mode on exactly
//! when the pane has a pixel size, so that size is the sign here too.

use super::herdr::{self, Herdr, Pane};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const REPORT: &str = "\x1b[<";

/// `text` with its mouse reports in the unit the pane's program reads.
pub fn for_pane<'a>(h: &dyn Herdr, pane: &Pane, text: &'a str) -> Cow<'a, str> {
    if !text.contains(REPORT) || pane.agent.as_deref() != Some("spidair") {
        return Cow::Borrowed(text);
    }
    match remembered_cell(h, pane) {
        Some(cell) => Cow::Owned(to_pixels(text, cell)),
        None => Cow::Borrowed(text),
    }
}

/// How long a pane's cell size is used again. A swipe is hundreds of reports, and asking takes herdr several calls.
const FRESH: Duration = Duration::from_secs(5);
/// The cell size by herdr server and terminal, and when it was asked for.
type Cells = HashMap<(String, String), (Instant, Option<(u32, u32)>)>;
static CELLS: Mutex<Option<Cells>> = Mutex::new(None);

/// [`pane_cell`], asked at most every [`FRESH`].
fn remembered_cell(h: &dyn Herdr, pane: &Pane) -> Option<(u32, u32)> {
    let key = (h.scope(), pane.terminal_id.clone());
    if let Some((_, cell)) = CELLS.lock().as_ref().and_then(|all| all.get(&key)).filter(|(at, _)| at.elapsed() < FRESH) {
        return *cell;
    }
    let cell = pane_cell(h, &pane.pane_id);
    let mut cells = CELLS.lock();
    let cells = cells.get_or_insert_with(HashMap::new);
    cells.retain(|_, (at, _)| at.elapsed() < FRESH);
    cells.insert(key, (Instant::now(), cell));
    cell
}

/// The last cell size a pane reported.
static LAST: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// The cell size the program in `pane_id` counts with. A pane held at a viewer's size has no pixel size, while its program
/// still uses the one it started with: then the last size seen counts, else the one of another pane (all are drawn with the
/// same font). None when no pane has one: such a program reads cells.
fn pane_cell(h: &dyn Herdr, pane_id: &str) -> Option<(u32, u32)> {
    let ask = |id: &str| h.call("pane.process_info", json!({ "pane_id": id })).ok().and_then(|info| cell_px(&info));
    if let Some(own) = ask(pane_id) {
        *LAST.lock() = Some(own);
        return Some(own);
    }
    let known = *LAST.lock();
    if known.is_some() {
        return known;
    }
    let other = herdr::list_panes(h).ok()?.iter().filter(|p| p.pane_id != pane_id).find_map(|p| ask(&p.pane_id));
    *LAST.lock() = other;
    other
}

/// The size of a cell in pixels, from the terminal of the pane's foreground program. None when it has no pixel size.
fn cell_px(info: &Value) -> Option<(u32, u32)> {
    let list = info["process_info"]["foreground_processes"].as_array().or_else(|| info["foreground_processes"].as_array())?;
    list.iter().filter_map(|p| p["pid"].as_u64()).find_map(window_cell)
}

#[cfg(target_os = "linux")]
fn window_cell(pid: u64) -> Option<(u32, u32)> {
    use std::os::unix::fs::OpenOptionsExt;
    // Only the size is read; the terminal must not become this process's own.
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOCTTY.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(format!("/proc/{pid}/fd/0"))
        .ok()?;
    let size = rustix::termios::tcgetwinsize(&tty).ok()?;
    let cell = |px: u16, cells: u16| (cells > 0).then(|| u32::from(px / cells)).filter(|c| *c > 0);
    Some((cell(size.ws_xpixel, size.ws_col)?, cell(size.ws_ypixel, size.ws_row)?))
}

#[cfg(not(target_os = "linux"))]
fn window_cell(_pid: u64) -> Option<(u32, u32)> {
    None
}

/// Every whole SGR report of `text` moved from its cell to the middle of that cell in pixels; the rest is kept as it is.
fn to_pixels(text: &str, (width, height): (u32, u32)) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(at) = rest.find(REPORT) {
        let (before, from) = rest.split_at(at + REPORT.len());
        out.push_str(before);
        let end = from.find(|c: char| !(c.is_ascii_digit() || c == ';')).unwrap_or(from.len());
        let fields: Vec<Option<u32>> = from[..end].split(';').map(|f| f.parse().ok()).collect();
        let whole = matches!(from.as_bytes().get(end), Some(b'M' | b'm'));
        match fields.as_slice() {
            [Some(button), Some(x), Some(y)] if whole => {
                let middle = |cell: u32, px: u32| cell.saturating_sub(1).saturating_mul(px).saturating_add(px / 2 + 1);
                out.push_str(&format!("{button};{};{}", middle(*x, width), middle(*y, height)));
            }
            _ => out.push_str(&from[..end]),
        }
        rest = &from[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_is_sent_as_the_middle_of_its_cell_in_pixels() {
        assert_eq!(to_pixels("\x1b[<0;149;1M\x1b[<0;149;1m", (10, 21)), "\x1b[<0;1486;11M\x1b[<0;1486;11m");
        assert_eq!(to_pixels("\x1b[<64;1;48M", (10, 21)), "\x1b[<64;6;998M", "the wheel, too");
    }

    #[test]
    fn typing_and_what_is_no_whole_report_stay_as_they_are() {
        for text in ["hello", "a\x1b[5~b", "\x1b[<0;4", "\x1b[<0;4;5x", "\x1b[<;;M", "\x1b[<0;4;5;6M", "é\x1b[<"] {
            assert_eq!(to_pixels(text, (10, 21)), text);
        }
        assert_eq!(to_pixels("é\x1b[<0;1;1Mü", (10, 20)), "é\x1b[<0;6;11Mü");
    }

    #[test]
    fn a_swipe_asks_for_the_cell_size_once() {
        let herdr = crate::bridge::testkit::FakeHerdr::new();
        herdr.open_tab("w", "a", "/work", &["spidair"]);
        let mut pane = herdr::list_panes(herdr.as_ref()).unwrap().remove(0);
        pane.agent = Some("spidair".into());
        let asked = || herdr.calls().iter().filter(|c| *c == "pane.process_info").count();
        for_pane(herdr.as_ref(), &pane, "\x1b[<65;4;5M");
        let once = asked();
        assert!(once > 0);
        for _ in 0..50 {
            for_pane(herdr.as_ref(), &pane, "\x1b[<65;4;5M");
        }
        assert_eq!(asked(), once);
    }

    #[test]
    fn a_pane_without_a_known_program_has_no_cell_size() {
        assert_eq!(cell_px(&json!({})), None);
        assert_eq!(cell_px(&json!({ "foreground_processes": [{ "pid": u64::MAX }] })), None);
    }
}
