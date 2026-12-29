//! Rows of a remote screen as cells: the bridge sends each row as text with its colours (SGR), cut from the pane's own
//! grid, so a row needs no terminal emulator, only its colours read and its glyphs placed.

use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// One glyph, with whatever combines with it, and the cells it takes (1 or 2).
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: String,
    pub style: Style,
    pub width: u16,
}

/// The cells of `row`. Escape sequences that are not colours are left out; so are control characters.
pub fn cells(row: &str) -> Vec<Cell> {
    let mut out: Vec<Cell> = Vec::new();
    let mut style = Style::default();
    let mut chars = row.chars().peekable();
    // The last cell ends in a joiner: the next character belongs to it.
    let mut joined = false;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    let mut body = String::new();
                    let mut end = None;
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            end = Some(c);
                            break;
                        }
                        body.push(c);
                    }
                    if end == Some('m') {
                        style = colour(style, &body);
                    }
                }
                // OSC (a hyperlink), DCS, APC, PM: a string up to BEL or ST.
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                // A two-character sequence, or a charset choice with one more.
                Some('(' | ')' | '*' | '+') => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }
        if c == '\t' {
            // A row off a grid has none; one that slips in is a blank.
            out.push(Cell { text: " ".into(), style, width: 1 });
            continue;
        }
        if c.is_control() {
            continue;
        }
        let width = c.width().unwrap_or(0);
        if width == 0 || joined {
            if let Some(last) = out.last_mut() {
                last.text.push(c);
                last.width = (last.text.width() as u16).clamp(1, 2);
            }
            joined = c == '\u{200d}';
            continue;
        }
        out.push(Cell { text: c.to_string(), style, width: width as u16 });
    }
    out
}

/// The cells `row` takes.
pub fn width(cells: &[Cell]) -> usize {
    cells.iter().map(|c| usize::from(c.width)).sum()
}

/// `cells` in rows of at most `cols`: a row that was laid out for a wider window (history from before this one was
/// narrowed) goes on in the next, as a terminal would wrap it.
pub fn wrap(cells: Vec<Cell>, cols: usize) -> Vec<Vec<Cell>> {
    if width(&cells) <= cols || cols < 2 {
        return vec![cells];
    }
    let mut out = vec![Vec::new()];
    let mut used = 0;
    for cell in cells {
        let w = usize::from(cell.width);
        if used + w > cols {
            out.push(Vec::new());
            used = 0;
        }
        used += w;
        if let Some(row) = out.last_mut() {
            row.push(cell);
        }
    }
    // Trailing blanks that only fell over the edge are no row of their own.
    if out.len() > 1 && out.last().is_some_and(|row| row.iter().all(|c| c.text == " " && c.style.bg.is_none())) {
        out.pop();
    }
    out
}

/// `style` after the SGR parameters `body`.
fn colour(mut style: Style, body: &str) -> Style {
    // `4:3` (a curly underline) is one parameter with a detail; `38:2::r:g:b` is the colon form of `38;2;r;g;b`.
    let mut numbers = Vec::new();
    for part in body.split(';') {
        let mut fields = part.split(':');
        let first = fields.next().and_then(|f| f.parse::<u16>().ok()).unwrap_or(0);
        let rest: Vec<u16> = fields.filter_map(|f| f.parse().ok()).collect();
        numbers.push(first);
        match first {
            38 | 48 | 58 if !rest.is_empty() => {
                // The colour space id, when it is there, is one field more than the three colours.
                let skip = usize::from(rest[0] == 2 && rest.len() > 4);
                numbers.push(rest[0]);
                numbers.extend(&rest[1 + skip..]);
            }
            4 if rest.first() == Some(&0) => {
                numbers.pop();
                numbers.push(24);
            }
            _ => {}
        }
    }
    let mut at = 0;
    while at < numbers.len() {
        let n = numbers[at];
        at += 1;
        let set = |s: Style, m| s.add_modifier(m);
        // Only what is on is carried: `remove_modifier` would leave a mark that hides a later style's.
        let unset = |mut s: Style, m: Modifier| {
            s.add_modifier.remove(m);
            s
        };
        style = match n {
            0 => Style::default(),
            1 => set(style, Modifier::BOLD),
            2 => set(style, Modifier::DIM),
            3 => set(style, Modifier::ITALIC),
            4 => set(style, Modifier::UNDERLINED),
            5 | 6 => set(style, Modifier::SLOW_BLINK),
            7 => set(style, Modifier::REVERSED),
            8 => set(style, Modifier::HIDDEN),
            9 => set(style, Modifier::CROSSED_OUT),
            21 => set(style, Modifier::UNDERLINED),
            22 => unset(style, Modifier::BOLD | Modifier::DIM),
            23 => unset(style, Modifier::ITALIC),
            24 => unset(style, Modifier::UNDERLINED),
            25 => unset(style, Modifier::SLOW_BLINK),
            27 => unset(style, Modifier::REVERSED),
            28 => unset(style, Modifier::HIDDEN),
            29 => unset(style, Modifier::CROSSED_OUT),
            30..=37 => style.fg(Color::Indexed((n - 30) as u8)),
            90..=97 => style.fg(Color::Indexed((n - 90 + 8) as u8)),
            40..=47 => style.bg(Color::Indexed((n - 40) as u8)),
            100..=107 => style.bg(Color::Indexed((n - 100 + 8) as u8)),
            39 => Style { fg: None, ..style },
            49 => Style { bg: None, ..style },
            38 | 48 | 58 => {
                let byte = |i: usize| numbers.get(i).map(|&v| v.min(255) as u8);
                let picked = match numbers.get(at) {
                    Some(5) => {
                        let c = byte(at + 1).map(Color::Indexed);
                        at += 2;
                        c
                    }
                    Some(2) => {
                        let c = match (byte(at + 1), byte(at + 2), byte(at + 3)) {
                            (Some(r), Some(g), Some(b)) => Some(Color::Rgb(r, g, b)),
                            _ => None,
                        };
                        at += 4;
                        c
                    }
                    _ => None,
                };
                match (n, picked) {
                    (38, Some(c)) => style.fg(c),
                    (48, Some(c)) => style.bg(c),
                    // An underline's own colour is not drawn.
                    _ => style,
                }
            }
            _ => style,
        };
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(cells: &[Cell]) -> String {
        cells.iter().map(|c| c.text.as_str()).collect()
    }

    #[test]
    fn a_row_keeps_its_colours_and_loses_its_escapes() {
        let row = cells("\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3;48;5;17mx\x1b[22;39;49my\x1b[38:2::4:5:6mz");
        assert_eq!(text(&row), "red xyz");
        assert_eq!(row[0].style, Style::default().fg(Color::Indexed(1)).add_modifier(Modifier::BOLD));
        assert_eq!(row[3].style, Style::default());
        assert_eq!(row[4].style, Style::default().fg(Color::Rgb(1, 2, 3)).bg(Color::Indexed(17)));
        assert_eq!(row[5].style, Style::default());
        assert_eq!(row[6].style.fg, Some(Color::Rgb(4, 5, 6)), "the colon form");
    }

    #[test]
    fn a_hyperlink_and_other_strings_are_not_text() {
        assert_eq!(text(&cells("\x1b]8;;file:///x\x07link\x1b]8;;\x1b\\ \x1b(Bend\x1b_Gi=1;AAAA\x1b\\.")), "link end.");
        assert_eq!(text(&cells("cut \x1b[3")), "cut ", "a sequence cut off is not drawn");
        assert_eq!(text(&cells("a\x07b\x08c")), "abc");
    }

    #[test]
    fn wide_and_combining_glyphs_take_the_cells_a_terminal_gives_them() {
        let row = cells("a日e\u{301}👩\u{200d}💻|");
        assert_eq!(row.iter().map(|c| c.width).collect::<Vec<_>>(), [1, 2, 1, 2, 1]);
        assert_eq!(row[2].text, "e\u{301}");
        assert_eq!(width(&row), 7);
    }

    #[test]
    fn a_curly_underline_is_an_underline_and_off_is_off() {
        assert!(cells("\x1b[4:3mx")[0].style.add_modifier.contains(Modifier::UNDERLINED));
        assert_eq!(cells("\x1b[4mx\x1b[4:0my")[1].style, Style::default());
        assert_eq!(cells("\x1b[58;2;9;9;9;1mx")[0].style.fg, None, "an underline's colour is not the text's");
    }

    #[test]
    fn a_row_from_a_wider_window_goes_on_below() {
        let rows = wrap(cells("abcdefgh日i"), 5);
        assert_eq!(rows.iter().map(|r| text(r)).collect::<Vec<_>>(), ["abcde", "fgh日", "i"]);
        assert_eq!(wrap(cells("ab   "), 2).len(), 2, "only the last row of blanks goes");
        assert_eq!(wrap(cells("ab"), 5).len(), 1);
        assert_eq!(wrap(cells("abcd  "), 4).len(), 1);
    }
}
