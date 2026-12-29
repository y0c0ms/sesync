//! One message as lines of a given width: the user's words behind a bar, answers with light
//! markdown (headings, code, bold), each tool call on one line. Pure: the drawing only gives the
//! tags their colours.
//!
//! A message is first a list of paragraphs (one per source line), then those are wrapped. Search
//! counts and highlights work on the paragraphs, so what is counted is what is highlighted.

use super::{Kind, Msg, Part};
use crate::session_cols::{is_hidden, is_unsafe_glyph, text_width};
use unicode_width::UnicodeWidthChar;

/// How a piece of a line is meant, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Text,
    Dim,
    Bold,
    Heading,
    Code,
    Accent,
    Error,
    /// The bar in front of the user's words.
    Bar,
    /// "You" over the user's words.
    You,
}

/// A stretch of one line in one style; `hit` numbers the search match it belongs to, counted from
/// the message's first.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    pub tag: Tag,
    pub hit: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RLine {
    pub pieces: Vec<Piece>,
    /// Part of what the user typed: drawn on the bar colour.
    pub user: bool,
    /// A header whose age is written after it when drawn.
    pub at: Option<f64>,
}

impl RLine {
    pub fn text(&self) -> String {
        self.pieces.iter().map(|p| p.text.as_str()).collect()
    }
}

#[derive(Debug, Default)]
pub struct Layout {
    pub lines: Vec<RLine>,
    /// The line each search match starts on.
    pub hits: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Wrap {
    /// At spaces; a word longer than a line is cut.
    Words,
    /// At the width, spaces kept (code).
    Cut,
    /// One line, ended with "…".
    One,
}

struct Para {
    /// Characters of the text and their styles.
    chars: Vec<(char, Tag)>,
    /// In front of the first line, and of the ones it wraps onto.
    first: Vec<(String, Tag)>,
    rest: Vec<(String, Tag)>,
    wrap: Wrap,
    user: bool,
    at: Option<f64>,
    searchable: bool,
}

/// Text safe to lay out: terminal escape sequences, control characters and glyphs of uneven width
/// left out, tabs as four spaces.
pub fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // CSI: ESC [ ... final byte. Anything else: the one character after ESC.
                if chars.next() == Some('[') {
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
            }
            '\t' => out.push_str("    "),
            c if is_hidden(c) || is_unsafe_glyph(c) => {}
            c => out.push(c),
        }
    }
    out
}

fn styled(text: &str, tag: Tag) -> Vec<(char, Tag)> {
    text.chars().map(|c| (c, tag)).collect()
}

/// `**bold**` and `` `code` `` within a line of an answer; a marker without its other half is text.
fn inline(text: &str, base: Tag) -> Vec<(char, Tag)> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut bold = false;
    while !rest.is_empty() {
        let plain = if bold { Tag::Bold } else { base };
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.extend(styled(&after[..end], Tag::Code));
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("**") {
            if bold || after.contains("**") {
                bold = !bold;
                rest = after;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push((c, plain));
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn para(chars: Vec<(char, Tag)>) -> Para {
    Para { chars, first: Vec::new(), rest: Vec::new(), wrap: Wrap::Words, user: false, at: None, searchable: true }
}

fn prefixed(mut p: Para, first: &str, rest: &str, tag: Tag) -> Para {
    p.first = vec![(first.to_string(), tag)];
    p.rest = vec![(rest.to_string(), tag)];
    p
}

/// The hang indent of a list item (`- `, `* `, `1. `), in cells.
fn list_indent(line: &str) -> usize {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let body = &line[indent..];
    let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if body.starts_with("- ") || body.starts_with("* ") || body.starts_with("+ ") {
        indent + 2
    } else if digits > 0 && (body[digits..].starts_with(". ") || body[digits..].starts_with(") ")) {
        indent + digits + 2
    } else {
        indent
    }
}

/// An answer's text: fenced code kept as it is, headings, lists and inline styles.
fn markdown(text: &str, out: &mut Vec<Para>) {
    let mut fence: Option<&str> = None;
    let mut blank = false;
    for raw in text.lines() {
        let line = clean(raw);
        let trimmed = line.trim_start();
        if let Some(mark) = fence {
            if trimmed.starts_with(mark) {
                fence = None;
            } else {
                let mut p = prefixed(para(styled(&line, Tag::Code)), "  ", "  ", Tag::Dim);
                p.wrap = Wrap::Cut;
                out.push(p);
            }
            continue;
        }
        if let Some(mark) = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m)) {
            fence = Some(mark);
            blank = false;
            continue;
        }
        if trimmed.is_empty() {
            // Several blank lines in a row are one.
            if !blank && !out.is_empty() {
                out.push(para(Vec::new()));
            }
            blank = true;
            continue;
        }
        blank = false;
        let heading = trimmed.trim_start_matches('#');
        if heading.len() < trimmed.len() && heading.starts_with(' ') {
            out.push(para(styled(heading.trim(), Tag::Heading)));
            continue;
        }
        if trimmed.starts_with('|') {
            let mut p = para(inline(&line, Tag::Text));
            p.wrap = Wrap::Cut;
            out.push(p);
            continue;
        }
        let hang = " ".repeat(list_indent(&line));
        let mut p = para(inline(&line, Tag::Text));
        p.rest = vec![(hang, Tag::Text)];
        out.push(p);
    }
    while out.last().is_some_and(|p| p.chars.is_empty() && p.first.is_empty()) {
        out.pop();
    }
}

/// `header` starts a turn: "You" or "Assistant" over it. Answers that follow answers have none.
fn paragraphs(msg: &Msg, header: bool) -> Vec<Para> {
    let mut out = Vec::new();
    // A blank line between turns, and before an answer's text after its tools.
    if header || matches!(msg.parts.first(), Some(Part::Text(_))) {
        out.push(Para { searchable: false, ..para(Vec::new()) });
    }
    if header && msg.kind != Kind::Note {
        let mut p = match msg.kind {
            Kind::Question => prefixed(para(styled("You", Tag::You)), "▌ ", "▌ ", Tag::Bar),
            _ => para(styled("Assistant", Tag::Bold)),
        };
        p.user = msg.kind == Kind::Question;
        p.at = (msg.at > 0.0).then_some(msg.at);
        p.searchable = false;
        out.push(p);
    }
    for (i, part) in msg.parts.iter().enumerate() {
        match part {
            Part::Text(t) if msg.kind == Kind::Question => {
                for raw in t.lines() {
                    let line = clean(raw);
                    let mut p = prefixed(para(styled(&line, Tag::Text)), "▌ ", "▌ ", Tag::Bar);
                    p.user = true;
                    out.push(p);
                }
            }
            Part::Text(t) => {
                // Text after a tool call in the same message stands apart from it.
                if i > 0 && matches!(msg.parts[i - 1], Part::Tool { .. }) {
                    out.push(Para { searchable: false, ..para(Vec::new()) });
                }
                let mut body = Vec::new();
                markdown(t, &mut body);
                out.extend(body);
            }
            Part::Tool { name, arg, failed } => {
                let mut chars = styled(&clean(name), Tag::Accent);
                if !arg.is_empty() {
                    chars.extend(styled("  ", Tag::Dim));
                    chars.extend(styled(&clean(arg), Tag::Dim));
                }
                let mut p = prefixed(para(chars), if *failed { "  × " } else { "  › " }, "    ",
                    if *failed { Tag::Error } else { Tag::Dim });
                if *failed {
                    p.first.push(("failed: ".into(), Tag::Error));
                }
                p.wrap = Wrap::One;
                out.push(p);
            }
            Part::Note(t) => {
                let mut p = prefixed(para(styled(&clean(t), Tag::Dim)), "· ", "  ", Tag::Dim);
                if msg.kind == Kind::Question {
                    p = prefixed(p, "▌ ", "▌ ", Tag::Bar);
                    p.user = true;
                } else {
                    p.wrap = Wrap::One;
                }
                out.push(p);
            }
        }
    }
    out
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `needle` (folded) starts in the paragraph, without overlaps.
fn find(chars: &[(char, Tag)], needle: &[char]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        if needle.iter().enumerate().all(|(j, &n)| fold(chars[i + j].0) == n) {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

fn needle(query: &str) -> Vec<char> {
    query.chars().map(fold).collect()
}

/// How many times `query` appears in what the message shows.
pub fn count(msg: &Msg, query: &str) -> u32 {
    let needle = needle(query);
    paragraphs(msg, false).iter().filter(|p| p.searchable).map(|p| find(&p.chars, &needle).len() as u32).sum()
}

/// Where each line of a wrapped paragraph starts and ends, as character indexes.
fn breaks(chars: &[(char, Tag)], first: usize, rest: usize, wrap: Wrap) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let room = if out.is_empty() { first } else { rest }.max(1);
        let mut used = 0;
        let mut end = start;
        while end < chars.len() {
            let w = chars[end].0.width().unwrap_or(0);
            if used + w > room {
                break;
            }
            used += w;
            end += 1;
        }
        if end >= chars.len() {
            out.push((start, chars.len()));
            return out;
        }
        if wrap == Wrap::One {
            out.push((start, end));
            return out;
        }
        // At least one character, however narrow the line.
        end = end.max(start + 1);
        if end >= chars.len() {
            out.push((start, chars.len()));
            return out;
        }
        let mut next = end;
        if wrap == Wrap::Words && chars[end].0 != ' ' {
            if let Some(space) = chars[start..end].iter().rposition(|c| c.0 == ' ').filter(|&i| {
                // Not the indent in front of the first word.
                chars[start..start + i].iter().any(|c| c.0 != ' ')
            }) {
                end = start + space;
                next = end + 1;
            } else {
                next = end;
            }
        } else if wrap == Wrap::Words {
            next = end + 1;
        }
        out.push((start, end));
        start = next;
        if start >= chars.len() {
            return out;
        }
    }
}

/// The message as lines of at most `width` cells. With a `query`, matches are marked, and a tool
/// line that holds one is shown whole.
pub fn layout(msg: &Msg, header: bool, width: usize, query: &str) -> Layout {
    let needle = needle(query);
    let mut out = Layout::default();
    for p in paragraphs(msg, header) {
        let matches = if p.searchable { find(&p.chars, &needle) } else { Vec::new() };
        let base = out.hits.len() as u32;
        let prefix_w = |v: &[(String, Tag)]| v.iter().map(|(t, _)| text_width(t)).sum::<usize>();
        // A prefix never takes the whole line.
        let room = |v: &[(String, Tag)]| width.saturating_sub(prefix_w(v)).max(width.min(8));
        let wrap = if p.wrap == Wrap::One && !matches.is_empty() { Wrap::Words } else { p.wrap };
        let cut_one = wrap == Wrap::One && text_width(&p.chars.iter().map(|c| c.0).collect::<String>()) > room(&p.first);
        let ellipsis = usize::from(cut_one);
        let lines = breaks(&p.chars, room(&p.first).saturating_sub(ellipsis), room(&p.rest), wrap);
        let mut next_match = 0;
        for (n, &(start, end)) in lines.iter().enumerate() {
            let prefix = if n == 0 { &p.first } else { &p.rest };
            let mut pieces: Vec<Piece> = prefix
                .iter()
                .filter(|(t, _)| !t.is_empty())
                .map(|(t, tag)| Piece { text: t.clone(), tag: *tag, hit: None })
                .collect();
            let fixed = pieces.len();
            for (i, &(c, tag)) in p.chars.iter().enumerate().take(end).skip(start) {
                // The matches are in order and apart: only the first that ends past here can hold it.
                let k = matches.partition_point(|&m| m + needle.len() <= i);
                let hit = matches.get(k).filter(|&&m| m <= i).map(|_| base + k as u32);
                let joinable = pieces.len() > fixed;
                match pieces.last_mut() {
                    Some(last) if joinable && last.tag == tag && last.hit == hit => last.text.push(c),
                    _ => pieces.push(Piece { text: c.to_string(), tag, hit }),
                }
            }
            if cut_one {
                pieces.push(Piece { text: "…".into(), tag: Tag::Dim, hit: None });
            }
            while next_match < matches.len() && (matches[next_match] < end || n + 1 == lines.len()) {
                out.hits.push(out.lines.len());
                next_match += 1;
            }
            out.lines.push(RLine { pieces, user: p.user, at: p.at.filter(|_| n == 0) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(kind: Kind, parts: Vec<Part>) -> Msg {
        Msg { key: 1, kind, at: 0.0, parts }
    }

    fn lines(l: &Layout) -> Vec<String> {
        l.lines.iter().map(RLine::text).collect()
    }

    #[test]
    fn the_users_words_sit_behind_a_bar_and_wrap_at_spaces() {
        let m = msg(Kind::Question, vec![Part::Text("one two three four\n\n  indented".into())]);
        assert_eq!(lines(&layout(&m, true, 12, "")),
            vec!["", "▌ You", "▌ one two", "▌ three four", "▌ ", "▌   indented"]);
    }

    #[test]
    fn answers_show_markdown_lightly_and_each_tool_on_one_line() {
        let m = msg(Kind::Answer, vec![
            Part::Text("## Plan\n\n\n- first item that wraps here\n```sh\ncargo  test\n```\nuse `x` and **y**".into()),
            Part::Tool { name: "bash".into(), arg: "a very long command line that cannot fit".into(), failed: false },
            Part::Tool { name: "read".into(), arg: "a.rs".into(), failed: true },
        ]);
        assert_eq!(lines(&layout(&m, true, 20, "")), vec![
            "", "Assistant", "Plan", "", "- first item that", "  wraps here", "  cargo  test", "use x and y",
            "  › bash  a very lo…", "  × failed: read  a…",
        ]);
    }

    #[test]
    fn a_match_is_found_across_a_wrap_and_in_a_cut_tool_line_and_counted_alike() {
        let m = msg(Kind::Answer, vec![
            Part::Text("alpha beta Gamma delta".into()),
            Part::Tool { name: "bash".into(), arg: "echo one two three four gamma".into(), failed: false },
        ]);
        let l = layout(&m, false, 12, "gamma");
        assert_eq!(count(&m, "GAMMA"), 2);
        assert_eq!(l.hits.len(), 2);
        assert!(l.lines[l.hits[0]].text().contains("Gamma"), "{:?}", lines(&l));
        assert!(l.lines[l.hits[1]].text().contains("gamma"), "the tool line is shown whole: {:?}", lines(&l));
        let split = layout(&m, false, 12, "beta gamma");
        assert_eq!(split.hits.len(), 1, "a match over a wrap is one match");
        assert!(split.lines.iter().flat_map(|l| &l.pieces).filter(|p| p.hit == Some(0)).count() >= 2);
    }

    #[test]
    fn escapes_and_uneven_glyphs_never_reach_a_line() {
        assert_eq!(clean("\x1b[31mred\x1b[0m\tx \u{2705}\u{200b}ok"), "red    x ok");
    }

    #[test]
    fn a_huge_message_full_of_matches_is_laid_out_at_once() {
        let m = msg(Kind::Question, vec![Part::Text("e ".repeat(100 * 1024))]);
        let start = std::time::Instant::now();
        assert_eq!(layout(&m, true, 80, "e").hits.len(), 100 * 1024);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_narrow_width_still_ends() {
        let m = msg(Kind::Question, vec![Part::Text("abcdefghij 世界".into())]);
        for width in 0..6 {
            assert!(!layout(&m, true, width, "c").lines.is_empty());
        }
    }
}
