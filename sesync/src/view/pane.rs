//! One session's screen as the viewer holds it: the pane's screen, the history above it, how far the view is scrolled
//! back, and the text selected in it. The bridge's events go in, rows of cells come out.
//!
//! A program that uses the mouse (the bridge says so at the head of its screen) scrolls and selects by itself, so its
//! screen is all there is here. For any other program (a shell, omp) this scrolls and selects.

use super::cells::{self, Cell};
use crate::bridge::stream::{MOUSE_APP_MODES, REPAINT};
use ratatui::style::Modifier;
use serde_json::Value;
use std::collections::VecDeque;

/// The history rows kept of one session.
const HISTORY: usize = 10_000;

/// The pane's cursor: its row and column on the pane's screen from 1, whether it is shown, and its shape (DECSCUSR).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
    pub shape: u8,
}

/// A place in the text: a row counted since the stream began, history included, and a cell in it.
type Place = (u64, usize);

/// One row to draw: where its first cell is, and its cells.
pub struct Row {
    row: u64,
    start: usize,
    pub cells: Vec<Cell>,
}

#[derive(Default)]
pub struct Pane {
    history: VecDeque<String>,
    /// The number of the first history row kept.
    first: u64,
    /// The screen as it is being received: a large one comes in several chunks.
    text: String,
    rows: Vec<String>,
    /// The pane's size as the bridge gave it.
    pub size: (u16, u16),
    /// Whether the program uses the mouse.
    pub mouse: bool,
    pub cursor: Option<Cursor>,
    /// Rows the view is scrolled back.
    back: usize,
    /// Rows that came since the view was scrolled back.
    pub unseen: usize,
    /// Between the head of a new stream and its first screen the history comes again, as it was.
    loading: bool,
    selection: Option<(Place, Place)>,
    /// The size of the area drawn last, which places on the screen are counted in.
    area: (usize, usize),
}

impl Pane {
    /// Take one event of the pane's stream (docs/BRIDGE.md, "terminal.subscribe" in JSON).
    pub fn event(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some(kind @ ("scrollback" | "resized")) => {
                // The reply to a subscribe carries `lines` (always empty) beside the screen: what follows is history.
                let head = kind == "scrollback" && event.get("lines").is_some();
                if head {
                    self.first += self.history.len() as u64;
                    self.history.clear();
                    self.selection = None;
                }
                self.loading = head;
                let text = event["serialized"].as_str().unwrap_or("");
                self.mouse = text.starts_with(MOUSE_APP_MODES);
                self.text = text.strip_prefix(MOUSE_APP_MODES).unwrap_or(text).to_string();
                self.size = self.size_in(event);
                self.split();
            }
            // Of the viewer's own: the size the bridge took for the pane (`link`), whose stream does not say it.
            Some("size") => self.size = self.size_in(event),
            Some("data") => {
                let chunk = event["chunk"].as_str().unwrap_or("");
                if let Some(rest) = chunk.strip_prefix(REPAINT) {
                    self.text = rest.to_string();
                } else {
                    self.text.push_str(chunk);
                }
                self.loading = false;
                self.split();
            }
            Some("history") => {
                let cols = self.area.0;
                for line in event["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if self.back > 0 && !self.loading {
                        // The text stays where it is read.
                        self.back += cells::wrap(cells::cells(line), cols).len();
                        self.unseen += 1;
                    }
                    self.history.push_back(line.to_string());
                }
                while self.history.len() > HISTORY {
                    self.history.pop_front();
                    self.first += 1;
                }
            }
            Some("cursor") => {
                let number = |key: &str| event[key].as_u64().unwrap_or(0);
                self.cursor = Some(Cursor {
                    row: number("row") as usize,
                    col: number("col") as usize,
                    visible: event["visible"].as_bool() == Some(true),
                    shape: number("shape").min(6) as u8,
                });
            }
            _ => {}
        }
    }

    fn size_in(&self, event: &Value) -> (u16, u16) {
        let number = |key: &str| event[key].as_u64().and_then(|n| u16::try_from(n).ok());
        (number("cols").unwrap_or(self.size.0), number("rows").unwrap_or(self.size.1))
    }

    fn split(&mut self) {
        let body = self.text.strip_suffix("\r\n").unwrap_or(&self.text);
        self.rows = body.split("\r\n").map(str::to_string).collect();
        if self.mouse {
            // Its history is its own; what a shell left above is not this program's.
            self.back = 0;
            self.selection = None;
        }
    }

    /// Whether a screen has come.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows of the screen, blank ones at the bottom (which herdr leaves out) included.
    pub fn screen_rows(&self) -> usize {
        self.rows.len().max(usize::from(self.size.1))
    }

    /// The columns of the pane's screen that `cols` do not show. None when all are there.
    pub fn cut(&self, cols: u16) -> Option<usize> {
        let wide = self.rows.iter().map(|r| cells::width(&cells::cells(r))).max().unwrap_or(0);
        wide.checked_sub(usize::from(cols)).filter(|&n| n > 0)
    }

    /// The rows an area of `cols` by `rows` shows, from the top. Fewer when there is less text.
    pub fn view(&mut self, cols: u16, rows: u16) -> Vec<Row> {
        let (cols, rows) = (usize::from(cols), usize::from(rows));
        self.area = (cols, rows);
        let want = rows + self.back;
        let mut found: VecDeque<Row> = VecDeque::new();
        let screen = self.first + self.history.len() as u64;
        for n in (0..self.screen_rows()).rev() {
            let row = self.rows.get(n).map_or_else(Vec::new, |r| cells::cells(r));
            found.push_front(Row { row: screen + n as u64, start: 0, cells: row });
        }
        // One over the end tells whether there is more above.
        if !self.mouse {
            for (n, line) in self.history.iter().enumerate().rev() {
                if found.len() >= want {
                    break;
                }
                let mut pieces = Vec::new();
                let mut start = 0;
                for piece in cells::wrap(cells::cells(line), cols) {
                    let width = cells::width(&piece);
                    pieces.push(Row { row: self.first + n as u64, start, cells: piece });
                    start += width;
                }
                for piece in pieces.into_iter().rev() {
                    found.push_front(piece);
                }
            }
        }
        self.back = self.back.min(found.len().saturating_sub(rows));
        if self.back == 0 {
            self.unseen = 0;
        }
        let bottom = found.len() - self.back;
        let top = bottom.saturating_sub(rows);
        found.into_iter().skip(top).take(bottom - top).collect()
    }

    /// The caret's place in an area of `cols` by `rows` from 0, with its shape. None where it is hidden or out of view.
    pub fn caret(&self, cols: u16, rows: u16) -> Option<(u16, u16, u8)> {
        let c = self.cursor.filter(|c| c.visible && c.row > 0 && c.col > 0)?;
        let above = if self.mouse { 0 } else { self.history.len().min(usize::from(rows)) };
        let whole = self.screen_rows() + above;
        let top = whole.saturating_sub(usize::from(rows));
        let row = (above + c.row - 1).checked_sub(top)? + self.back;
        let col = u16::try_from(c.col - 1).ok().filter(|&c| c < cols)?;
        u16::try_from(row).ok().filter(|&r| r < rows).map(|r| (col, r, c.shape))
    }

    pub fn scrolled_back(&self) -> bool {
        self.back > 0
    }

    /// Scroll `rows` back (or forward, when negative).
    pub fn scroll(&mut self, rows: isize) {
        self.back = self.back.saturating_add_signed(rows);
        if !self.mouse && self.back > 0 {
            // Clamped to what there is.
            let (cols, rows) = self.area;
            self.view(cols as u16, rows as u16);
        } else {
            self.go_to_end();
        }
    }

    /// Back to the newest text.
    pub fn go_to_end(&mut self) {
        self.back = 0;
        self.unseen = 0;
    }

    /// The screen as it is now, to compare a later one with (`highlighted`).
    pub fn screen(&self) -> Vec<String> {
        self.rows.clone()
    }

    /// The text a program highlighted since its screen was `before`: the cells of the rows `rows` that hold the same text on
    /// another ground. This is how a selection looks, whatever the program and its colours. A row a line.
    pub fn highlighted(&self, before: &[String], rows: std::ops::RangeInclusive<usize>) -> Option<String> {
        let ground = |c: &Cell| (c.style.bg, c.style.add_modifier.contains(Modifier::REVERSED));
        let mut lines = Vec::new();
        for n in rows {
            let (Some(old), Some(new)) = (before.get(n), self.rows.get(n)) else { continue };
            let marked = |(a, b): &(Cell, Cell)| a.text == b.text && ground(a) != ground(b);
            let line: String = cells::cells(old).into_iter().zip(cells::cells(new)).filter(marked).map(|(_, b)| b.text).collect();
            lines.push(line.trim_end().to_string());
        }
        let (first, last) = (lines.iter().position(|l| !l.is_empty())?, lines.iter().rposition(|l| !l.is_empty())?);
        let text = lines[first..=last].join("\n");
        // A scroll bar that was dragged is no text.
        text.chars().any(char::is_alphanumeric).then_some(text)
    }

    // ------------------------------------------------------------ the selection

    /// The place under the cell `x`, `y` (from 0) of the area drawn.
    fn place(&mut self, x: usize, y: usize) -> Option<Place> {
        let (cols, rows) = self.area;
        let view = self.view(cols as u16, rows as u16);
        let row = view.get(y).or(view.last())?;
        Some((row.row, row.start + x))
    }

    /// The left button went down here: a selection may begin.
    pub fn press(&mut self, x: usize, y: usize) {
        self.selection = self.place(x, y).map(|at| (at, at));
    }

    /// The pointer moved with the button down.
    pub fn drag(&mut self, x: usize, y: usize) {
        if let (Some((from, _)), Some(to)) = (self.selection, self.place(x, y)) {
            self.selection = Some((from, to));
        }
    }

    pub fn unselect(&mut self) {
        self.selection = None;
    }

    /// The selection's ends, the first one first. None when nothing or a single point is selected.
    fn selected(&self) -> Option<(Place, Place)> {
        let (a, b) = self.selection?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    /// Whether the cell `at` cells into `row` is selected.
    pub fn is_selected(&self, row: &Row, at: usize) -> bool {
        self.selected().is_some_and(|(from, to)| {
            let here = (row.row, row.start + at);
            from <= here && here <= to
        })
    }

    /// The selected text: a row a line, blanks at its end left out.
    pub fn selected_text(&self) -> Option<String> {
        let (from, to) = self.selected()?;
        let screen = self.first + self.history.len() as u64;
        let mut lines = Vec::new();
        for n in from.0.max(self.first)..=to.0 {
            let text = match n.checked_sub(screen) {
                Some(n) => self.rows.get(n as usize),
                None => self.history.get((n - self.first) as usize),
            };
            let mut at = 0;
            let mut line = String::new();
            for cell in text.map_or_else(Vec::new, |t| cells::cells(t)) {
                if (from <= (n, at) || from <= (n, at + usize::from(cell.width) - 1)) && (n, at) <= to {
                    line.push_str(&cell.text);
                }
                at += usize::from(cell.width);
            }
            lines.push(line.trim_end().to_string());
        }
        let text = lines.join("\n");
        (!text.trim().is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| r.cells.iter().map(|c| c.text.as_str()).collect()).collect()
    }

    /// A shell of `rows` rows whose stream just began: `history` above, `screen` in view.
    fn shell(history: &[&str], screen: &str, rows: u16) -> Pane {
        let mut pane = Pane::default();
        pane.view(20, rows);
        pane.event(&json!({ "type": "scrollback", "lines": [], "serialized": screen, "cols": 20, "rows": rows }));
        pane.event(&json!({ "type": "history", "lines": history }));
        pane.event(&json!({ "type": "scrollback", "serialized": screen, "cols": 20, "rows": rows }));
        pane
    }

    #[test]
    fn a_screen_is_drawn_from_the_top_and_its_blank_end_is_there() {
        let mut pane = shell(&[], "$ ls\r\nfile\r\n", 4);
        assert_eq!(text(&pane.view(20, 4)), ["$ ls", "file", "", ""]);
        pane.event(&json!({ "type": "data", "chunk": format!("{REPAINT}$ ls\r\nfi") }));
        pane.event(&json!({ "type": "data", "chunk": "le\r\n$" }));
        assert_eq!(text(&pane.view(20, 4)), ["$ ls", "file", "$", ""], "a large screen comes in pieces");
    }

    #[test]
    fn a_shell_scrolls_back_and_stays_where_it_is_read() {
        let mut pane = shell(&["1", "2", "3", "4"], "5\r\n6", 2);
        assert_eq!(text(&pane.view(20, 2)), ["5", "6"]);
        pane.scroll(3);
        assert_eq!(text(&pane.view(20, 2)), ["2", "3"]);
        pane.event(&json!({ "type": "history", "lines": ["5"] }));
        pane.event(&json!({ "type": "data", "chunk": format!("{REPAINT}6\r\n7") }));
        assert_eq!(text(&pane.view(20, 2)), ["2", "3"], "new text does not move it");
        assert_eq!(pane.unseen, 1);
        pane.scroll(100);
        assert_eq!(text(&pane.view(20, 2)), ["1", "2"], "no further than the first row");
        pane.scroll(-1);
        assert_eq!(text(&pane.view(20, 2)), ["2", "3"], "and back at once, not after 100");
        pane.go_to_end();
        assert_eq!(text(&pane.view(20, 2)), ["6", "7"]);
        assert_eq!(pane.unseen, 0);
    }

    #[test]
    fn a_link_made_again_brings_the_history_once() {
        let mut pane = shell(&["1", "2"], "3", 1);
        pane.scroll(1);
        pane.event(&json!({ "type": "scrollback", "lines": [], "serialized": "4", "cols": 20, "rows": 1 }));
        pane.event(&json!({ "type": "history", "lines": ["1", "2", "3"] }));
        pane.event(&json!({ "type": "scrollback", "serialized": "4", "cols": 20, "rows": 1 }));
        assert_eq!(text(&pane.view(20, 1)), ["3"]);
        assert_eq!(pane.unseen, 0, "nothing new came");
        pane.scroll(100);
        assert_eq!(text(&pane.view(20, 4)), ["1", "2", "3", "4"]);
    }

    #[test]
    fn a_program_with_the_mouse_scrolls_itself() {
        let mut pane = shell(&["old"], "$", 1);
        pane.scroll(1);
        pane.event(&json!({ "type": "resized", "serialized": format!("{MOUSE_APP_MODES}top\r\nend"), "cols": 20, "rows": 2 }));
        assert!(pane.mouse && !pane.scrolled_back());
        pane.scroll(5);
        assert_eq!(text(&pane.view(20, 3)), ["top", "end"], "what the shell left above is not shown");
    }

    #[test]
    fn a_pane_larger_than_the_window_shows_its_bottom_and_says_what_is_cut() {
        let mut pane = shell(&[], &["x"; 5].map(|x| x.repeat(30)).join("\r\n"), 5);
        assert_eq!(pane.view(20, 3).len(), 3);
        assert_eq!(pane.cut(20), Some(10));
        assert_eq!(pane.cut(30), None);
    }

    #[test]
    fn the_caret_is_where_the_program_has_it() {
        let mut pane = shell(&["1", "2", "3"], "$ a\r\n$ b", 4);
        let at = |row, col, visible| json!({ "type": "cursor", "row": row, "col": col, "visible": visible, "shape": 6 });
        pane.event(&at(2, 4, true));
        assert_eq!(pane.caret(20, 4), Some((3, 1, 6)));
        assert_eq!(pane.caret(20, 5), Some((3, 2, 6)), "a window with a row more shows a row of history");
        assert_eq!(pane.caret(3, 4), None, "past the right edge");
        assert_eq!(pane.caret(20, 2), None, "above the rows shown: the pane's last two are blank");
        pane.scroll(1);
        assert_eq!(pane.caret(20, 4), Some((3, 2, 6)), "it moves with the text");
        pane.scroll(3);
        assert_eq!(pane.caret(20, 4), None, "scrolled out of view");
        pane.go_to_end();
        pane.event(&at(2, 4, false));
        assert_eq!(pane.caret(20, 4), None);
    }

    #[test]
    fn a_selection_is_the_text_under_it_across_history_and_screen() {
        let mut pane = shell(&["first row", "second   "], "日本 third\r\nlast", 2);
        pane.scroll(1);
        pane.view(20, 2);
        pane.press(3, 0);
        assert_eq!(pane.selected_text(), None, "a click selects nothing");
        pane.drag(7, 1);
        assert_eq!(pane.selected_text().unwrap(), "ond\n日本 thi");
        pane.scroll(-1);
        assert_eq!(pane.selected_text().unwrap(), "ond\n日本 thi", "scrolling keeps it");
        pane.drag(1, 1);
        assert_eq!(pane.selected_text().unwrap(), "ond\n日本 third\nla");
        pane.drag(0, 0);
        assert_eq!(pane.selected_text().unwrap(), "ond\n日", "half of a wide glyph is the glyph");
        let rows = pane.view(20, 2);
        assert!(pane.is_selected(&rows[0], 0) && !pane.is_selected(&rows[0], 1) && !pane.is_selected(&rows[1], 0));
        pane.unselect();
        assert_eq!(pane.selected_text(), None);
    }

    #[test]
    fn a_window_made_lower_shows_the_screen_from_its_first_row() {
        // An on-screen keyboard comes up: the program draws anew in fewer rows, and the reply to the resize says how many.
        for modes in ["", MOUSE_APP_MODES] {
            let mut pane = Pane::default();
            let tall: Vec<String> = (1..=8).map(|n| format!("tall {n}")).collect();
            pane.event(&json!({ "type": "resized", "serialized": format!("{modes}{}", tall.join("\r\n")), "cols": 20, "rows": 8 }));
            pane.event(&json!({ "type": "size", "cols": 20, "rows": 4 }));
            pane.event(&json!({ "type": "data", "chunk": format!("{REPAINT}one\r\ntwo\r\nthree\r\nfour") }));
            assert_eq!(text(&pane.view(20, 4)), ["one", "two", "three", "four"]);
            assert_eq!(pane.screen_rows(), 4, "a click counts its row from there");
        }
    }

    #[test]
    fn what_a_program_highlights_is_read_off_its_screen() {
        let screen = |rows: &str| json!({ "type": "resized", "serialized": format!("{MOUSE_APP_MODES}{rows}"), "cols": 20, "rows": 4 });
        let mut pane = Pane::default();
        pane.event(&screen("title\r\none two\r\nthree\r\nfour"));
        let before = pane.screen();
        pane.event(&screen("title\r\none \x1b[44mtwo\x1b[0m\r\n\x1b[7mthr\x1b[0mee\r\n\x1b[31mfour"));
        assert_eq!(pane.highlighted(&before, 0..=3).unwrap(), "two\nthr", "another ink is no highlight");
        assert_eq!(pane.highlighted(&before, 2..=9).unwrap(), "thr", "only where the pointer went");
        assert_eq!(pane.highlighted(&pane.screen(), 0..=3), None);
        pane.event(&screen("title\r\n\x1b[44mxxx two\x1b[0m\r\nthree\r\nfour"));
        assert_eq!(pane.highlighted(&before, 0..=3).unwrap(), " two", "what changed its text is not what was pointed at");
        pane.event(&screen("title\r\n│"));
        let bar = pane.screen();
        pane.event(&screen("title\r\n\x1b[44m│"));
        assert_eq!(pane.highlighted(&bar, 0..=3), None, "a scroll bar");
    }

    #[test]
    fn a_history_row_from_a_wider_window_is_one_line_when_copied() {
        let mut pane = shell(&["abcdefghij"], "$", 1);
        pane.view(4, 1);
        pane.scroll(3);
        assert_eq!(text(&pane.view(4, 4)), ["abcd", "efgh", "ij", "$"]);
        pane.press(2, 0);
        pane.drag(1, 2);
        assert_eq!(pane.selected_text().unwrap(), "cdefghij");
    }

    #[test]
    fn the_oldest_history_goes_and_the_places_stay_right() {
        let mut pane = shell(&[], "$", 1);
        let lines: Vec<String> = (0..HISTORY + 5).map(|n| n.to_string()).collect();
        pane.event(&json!({ "type": "history", "lines": lines }));
        pane.scroll(1);
        pane.press(0, 0);
        pane.drag(9, 0);
        assert_eq!(pane.selected_text().unwrap(), (HISTORY + 4).to_string());
        pane.scroll(isize::MAX);
        assert_eq!(text(&pane.view(20, 1)), ["5"]);
    }
}
