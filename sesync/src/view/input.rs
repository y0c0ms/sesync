//! What comes from the terminal the viewer runs in, cut into the viewer's own key, mouse reports, pastes and keys. Keys
//! for the session stay the bytes they were, so nothing a program understands is lost on the way.

use crate::machines::mouse::{report, Report};
use crate::machines::paste::{PASTE_END, PASTE_KEYS, PASTE_START};
use std::time::Duration;

/// How long the start of a sequence waits for its rest before it is taken as a key (a lone Esc).
const SEQUENCE_WAIT: Duration = Duration::from_millis(40);
/// How long the end of a paste is waited for after its last piece.
const PASTE_WAIT: Duration = Duration::from_secs(2);

/// The key that belongs to the viewer; every other key is the session's.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewerKey {
    /// As it is saved: `ctrl-space`.
    pub name: String,
    /// What a terminal sends for it: the control character, or the key in the kitty and xterm long forms.
    forms: Vec<Vec<u8>>,
}

impl Default for ViewerKey {
    fn default() -> ViewerKey {
        ViewerKey { name: "ctrl-space".into(), forms: control(0, 32) }
    }
}

/// The forms of Ctrl with the key of code `code`, whose control character is `byte`.
fn control(byte: u8, code: u32) -> Vec<Vec<u8>> {
    vec![vec![byte], format!("\x1b[{code};5u").into_bytes(), format!("\x1b[27;5;{code}~").into_bytes()]
}

impl ViewerKey {
    /// The key called `name`: `ctrl-space`, `ctrl-` and a letter or one of `]`, `\`, `^`, `_`, or `f1` to `f12`.
    pub fn parse(name: &str) -> Result<ViewerKey, String> {
        let name = name.trim().to_lowercase().replace("ctrl+", "ctrl-");
        let refuse = |why: &str| Err(format!("{name}: {why}"));
        let forms = if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) {
            const LONG: [u8; 12] = [11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 23, 24];
            let Some(code) = n.checked_sub(1).and_then(|n| LONG.get(n)) else {
                return refuse("there is f1 to f12");
            };
            let mut forms = vec![format!("\x1b[{code}~").into_bytes()];
            if n <= 4 {
                forms.push(vec![0x1b, b'O', b'O' + n as u8]);
            }
            forms
        } else {
            match name.strip_prefix("ctrl-") {
                Some("space") => control(0, 32),
                Some("v") => return refuse("this one pastes"),
                Some("i" | "m" | "h" | "j" | "[") => return refuse("a terminal sends this one for Tab, Enter, Backspace or Esc"),
                Some("c" | "d" | "z") => return refuse("every shell needs this one"),
                Some(key) if key.len() == 1 && (key.as_bytes()[0].is_ascii_lowercase() || "]\\^_".contains(key)) => {
                    let key = key.as_bytes()[0];
                    control(key.to_ascii_uppercase() & 0x1f, key.into())
                }
                _ => return refuse("not a key for this; say for example ctrl-space, ctrl-g, ctrl-] or f12"),
            }
        };
        Ok(ViewerKey { name, forms })
    }

    /// What a program is sent for the key itself.
    pub fn bytes(&self) -> Vec<u8> {
        self.forms[0].clone()
    }

    /// As it is written on the screen: `Ctrl-Space`, `Ctrl-G`, `F12`.
    pub fn shown(&self) -> String {
        match self.name.strip_prefix("ctrl-") {
            Some("space") => "Ctrl-Space".into(),
            Some(key) => format!("Ctrl-{}", key.to_uppercase()),
            None => self.name.to_uppercase(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Token {
    Viewer,
    /// A mouse report: SGR's button, the column and row from 1, and whether it is a release.
    Mouse { button: u32, x: u32, y: u32, down: bool },
    /// This machine's clipboard is to be pasted: Ctrl+V, or an empty paste (the terminal's answer to a clipboard with no
    /// text in it).
    Paste,
    /// A paste from the terminal, its markers included.
    Pasted(Vec<u8>),
    Keys(Vec<u8>),
}

/// The input read so far that is not yet a whole sequence.
#[derive(Default)]
pub struct Tokens {
    pub key: ViewerKey,
    pending: Vec<u8>,
    /// A paste whose end has not come yet, its start marker included.
    pasting: Option<Vec<u8>>,
}

impl Tokens {
    pub fn new(key: ViewerKey) -> Tokens {
        Tokens { key, ..Tokens::default() }
    }

    /// How long to wait for more while the end of the input may be the start of a sequence: then [`Tokens::flush`] it.
    pub fn waiting(&self) -> Option<Duration> {
        match &self.pasting {
            Some(_) => Some(PASTE_WAIT),
            None => (!self.pending.is_empty()).then_some(SEQUENCE_WAIT),
        }
    }

    /// What was held, as keys: nothing followed it.
    pub fn flush(&mut self) -> Vec<Token> {
        let mut held = self.pasting.take().unwrap_or_default();
        held.extend(std::mem::take(&mut self.pending));
        if held.is_empty() {
            Vec::new()
        } else {
            vec![Token::Keys(held)]
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Token> {
        let mut all = std::mem::take(&mut self.pending);
        all.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut keys = Vec::new();
        let mut rest = all.as_slice();
        while !rest.is_empty() {
            if let Some(mut held) = self.pasting.take() {
                held.extend_from_slice(rest);
                let body = PASTE_START.len();
                let Some(at) = held[body..].windows(PASTE_END.len()).position(|w| w == PASTE_END) else {
                    self.pasting = Some(held);
                    break;
                };
                let end = body + at + PASTE_END.len();
                rest = &rest[rest.len() - (held.len() - end)..];
                held.truncate(end);
                out.push(if at == 0 { Token::Paste } else { Token::Pasted(held) });
                continue;
            }
            let (token, len) = match self.next(rest) {
                Next::Token(token, len) => (Some(token), len),
                Next::Pasting => {
                    self.pasting = Some(PASTE_START.to_vec());
                    (None, PASTE_START.len())
                }
                Next::Part => {
                    self.pending = rest.to_vec();
                    break;
                }
                Next::Key => {
                    keys.push(rest[0]);
                    rest = &rest[1..];
                    continue;
                }
            };
            if !keys.is_empty() {
                out.push(Token::Keys(std::mem::take(&mut keys)));
            }
            out.extend(token);
            rest = &rest[len..];
        }
        if !keys.is_empty() {
            out.push(Token::Keys(keys));
        }
        out
    }

    /// What `bytes` start with.
    fn next(&self, bytes: &[u8]) -> Next {
        for form in &self.key.forms {
            if bytes.starts_with(form) {
                return Next::Token(Token::Viewer, form.len());
            }
        }
        for key in PASTE_KEYS {
            if bytes.starts_with(key) {
                return Next::Token(Token::Paste, key.len());
            }
        }
        if bytes.starts_with(PASTE_START) {
            return Next::Pasting;
        }
        match report(bytes) {
            Report::Whole { button, x, y, down, len } => return Next::Token(Token::Mouse { button, x, y, down }, len),
            Report::Part => return Next::Part,
            Report::Not => {}
        }
        let forms = self.key.forms.iter().map(Vec::as_slice);
        if forms.chain(PASTE_KEYS).chain([PASTE_START]).any(|whole| whole.starts_with(bytes)) {
            return Next::Part;
        }
        Next::Key
    }
}

enum Next {
    Token(Token, usize),
    Pasting,
    Part,
    Key,
}

/// A key for the viewer itself, while the list or a dialog has them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Tab,
    Backspace,
    /// Ctrl and a letter, the letter lower case.
    Ctrl(char),
    Char(char),
}

/// The keys in `bytes`. One that the viewer has no use for is left out.
pub fn keys(bytes: &[u8]) -> Vec<Key> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    let mut rest = text.as_ref();
    while let Some(c) = rest.chars().next() {
        if let Some(body) = rest.strip_prefix("\x1b[").or_else(|| rest.strip_prefix("\x1bO")) {
            let Some(end) = body.find(|c| ('\x40'..='\x7e').contains(&c)) else { break };
            let first = body[..end].split(';').next().unwrap_or("");
            match (&body[end..=end], first) {
                ("A", _) => out.push(Key::Up),
                ("B", _) => out.push(Key::Down),
                ("C", _) => out.push(Key::Right),
                ("D", _) => out.push(Key::Left),
                ("H", _) | ("~", "1" | "7") => out.push(Key::Home),
                ("F", _) | ("~", "4" | "8") => out.push(Key::End),
                ("~", "5") => out.push(Key::PageUp),
                ("~", "6") => out.push(Key::PageDown),
                _ => {}
            }
            rest = &body[end + 1..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        out.push(match c {
            '\x1b' => Key::Esc,
            '\r' | '\n' => Key::Enter,
            '\t' => Key::Tab,
            '\x7f' | '\x08' => Key::Backspace,
            '\x01'..='\x1a' => Key::Ctrl((c as u8 - 1 + b'a') as char),
            c if c.is_control() || c == '\u{fffd}' => continue,
            c => Key::Char(c),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(bytes: &[u8]) -> Vec<Token> {
        Tokens::default().feed(bytes)
    }

    #[test]
    fn keys_reach_the_session_as_the_bytes_they_were() {
        let typed = "a\x1b3é\x1b[1;5C\x01\r\x1bOA\x1b[27;2;13~".as_bytes();
        assert_eq!(feed(typed), [Token::Keys(typed.to_vec())], "in one piece: Alt+3 is not Esc and 3");
    }

    #[test]
    fn the_viewers_key_is_known_in_every_form_a_terminal_sends_it() {
        for form in ["\0", "\x1b[32;5u", "\x1b[27;5;32~"] {
            let typed = format!("a{form}b");
            assert_eq!(feed(typed.as_bytes()), [Token::Keys(b"a".to_vec()), Token::Viewer, Token::Keys(b"b".to_vec())], "{form:?}");
        }
    }

    #[test]
    fn another_key_can_be_the_viewers() {
        let forms = |name: &str| ViewerKey::parse(name).unwrap().forms;
        assert_eq!(forms("ctrl-space"), ViewerKey::default().forms);
        assert_eq!(forms("Ctrl+]")[0], [0x1d]);
        assert_eq!(forms("ctrl-g"), [b"\x07".to_vec(), b"\x1b[103;5u".to_vec(), b"\x1b[27;5;103~".to_vec()]);
        assert_eq!(forms("f12"), [b"\x1b[24~".to_vec()]);
        assert_eq!(forms("f1"), [b"\x1b[11~".to_vec(), b"\x1bOP".to_vec()]);
        for bad in ["ctrl-c", "ctrl-m", "ctrl-v", "ctrl-[", "ctrl-1", "f13", "f0", "x", "", "ctrl-"] {
            assert!(ViewerKey::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(ViewerKey::parse("ctrl-]").unwrap().shown(), "Ctrl-]");
        assert_eq!(ViewerKey::default().shown(), "Ctrl-Space");
        let mut tokens = Tokens::new(ViewerKey::parse("ctrl-g").unwrap());
        assert_eq!(tokens.feed(b"\0\x07"), [Token::Keys(vec![0]), Token::Viewer], "Ctrl-Space is the session's then");
    }

    #[test]
    fn a_report_cut_by_the_read_is_put_together() {
        let mut tokens = Tokens::default();
        assert_eq!(tokens.feed(b"x\x1b[<0;1"), [Token::Keys(b"x".to_vec())]);
        assert!(tokens.waiting().is_some());
        assert_eq!(tokens.feed(b"2;3Mz"), [Token::Mouse { button: 0, x: 12, y: 3, down: true }, Token::Keys(b"z".to_vec())]);
        assert_eq!(tokens.waiting(), None);
    }

    #[test]
    fn a_lone_esc_is_a_key_after_a_moment() {
        let mut tokens = Tokens::default();
        assert!(tokens.feed(b"\x1b").is_empty());
        assert_eq!(tokens.waiting(), Some(SEQUENCE_WAIT));
        assert_eq!(tokens.flush(), [Token::Keys(b"\x1b".to_vec())]);
        assert!(tokens.flush().is_empty());
    }

    #[test]
    fn a_paste_is_whole_and_nothing_in_it_is_a_key() {
        let mut tokens = Tokens::default();
        assert!(tokens.feed(b"\x1b[200~one\0\x1b[<0;1;1M").is_empty());
        assert_eq!(tokens.waiting(), Some(PASTE_WAIT));
        let whole = b"\x1b[200~one\0\x1b[<0;1;1Mtwo\x1b[201~".to_vec();
        assert_eq!(tokens.feed(b"two\x1b[201~\x16"), [Token::Pasted(whole), Token::Paste]);
        assert_eq!(feed(b"\x1b[200~\x1b[201~a"), [Token::Paste, Token::Keys(b"a".to_vec())], "an empty one asks for the picture");
    }

    #[test]
    fn the_viewers_own_keys_are_read_out_of_the_bytes() {
        use Key::*;
        assert_eq!(keys("\x1b[A\x1bOB\x1b[1;2C\x1b[5~\r\x7f\x0eé\t".as_bytes()), [Up, Down, Right, PageUp, Enter, Backspace, Ctrl('n'), Char('é'), Tab]);
        assert_eq!(keys(b"\x1b"), [Esc]);
        assert_eq!(keys(b"\x1b[24~\x1b[H\x1b[4~"), [Home, End]);
    }
}
