//! What of an agent's answer is said aloud (`voice.rs`). The voice prompt asks the agent to begin with a line
//! `SPOKEN: one to three short sentences`, then `---`, then the written answer; an answer without one is cut down by
//! rules. Where the lines come from is `spoken_lines.rs`. `Watch` follows the answer to one prompt and passes each
//! sentence on once, however often its line is seen, from whichever source and over however many connections.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::herdr::{self, Herdr};
use super::rpc::{Ctx, Failure};
use super::spoken_lines::{now_ms, Line, Lines};
use super::transcript;
use super::money_question;
use super::voice::Session;

const MARKER: &str = "SPOKEN:";
/// The first piece ends at a comma, semicolon or colon once it has this many characters: speech starts while the rest of
/// a long first sentence is still being made.
const FIRST_CLAUSE_CHARS: usize = 12;
/// The most a rule-made spoken line holds.
const SUMMARY_SENTENCES: usize = 3;
const SUMMARY_CHARS: usize = 360;
const POLL: Duration = Duration::from_millis(50);
/// And when the answer is over: what the agent says later by itself (a job has finished) may take this much longer.
const LATER_POLL: Duration = Duration::from_millis(300);
const STATUS_EVERY: Duration = Duration::from_millis(500);
/// How long a turn may take to show up as working before the watch believes what it sees.
const START_GRACE: Duration = Duration::from_secs(8);
/// How long after the agent stopped its last message may still be on its way to the journal, and with it already there.
const SETTLE: Duration = Duration::from_millis(1_500);
const SETTLE_ANSWERED: Duration = Duration::from_millis(200);
const LONGEST_TURN: Duration = Duration::from_secs(2 * 60 * 60);

/// The end of a sentence: where the next one starts, or None when `text` holds no whole sentence with more after it.
fn sentence_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if !matches!(c, '.' | '!' | '?' | '…') {
            continue;
        }
        while chars.peek().is_some_and(|(_, c)| matches!(c, '.' | '!' | '?' | '…' | '"' | '\'' | ')' | '”' | '’')) {
            chars.next();
        }
        // "0.2.10" and "e.g. this" do not end a sentence: a space and a capital, digit or opening quote does.
        let rest = chars.peek().map_or("", |(at, _)| &text[*at..]);
        let next = rest.trim_start();
        let starts = next.chars().next().is_some_and(|c| c.is_uppercase() || c.is_ascii_digit() || matches!(c, '"' | '“' | '¿' | '¡'));
        if rest.len() > next.len() && starts {
            return Some(text.len() - next.len());
        }
    }
    None
}

fn pieces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some(end) = sentence_end(rest) {
        out.push(rest[..end].trim_end());
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// `text` in the pieces it is synthesised in: its sentences, the first one cut at its first pause.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = pieces(text).into_iter().map(str::to_string).collect();
    if let Some(first) = out.first().cloned() {
        let cut = first
            .char_indices()
            .filter(|(at, c)| *at >= FIRST_CLAUSE_CHARS && matches!(c, ',' | ';' | ':'))
            .map(|(at, c)| at + c.len_utf8())
            .find(|at| first[*at..].starts_with(' ') && first[*at..].trim().chars().count() >= 12);
        if let Some(cut) = cut {
            out[0] = first[..cut].to_string();
            out.insert(1, first[cut..].trim().to_string());
        }
    }
    out
}

/// `pt` or `en`, the two languages of the voices, by common words and by letters only Portuguese has. None when a short
/// text has none of them.
pub fn language(text: &str) -> Option<&'static str> {
    const PT: [&str; 52] = ["vou", "ver", "estou", "ainda", "isso", "agora", "aqui", "tem",
        "o", "os", "as", "um", "uma", "de", "do", "da", "dos", "das", "em", "no", "na", "nos", "nas", "que", "não", "sim",
        "está", "estão", "é", "são", "foi", "foram", "com", "para", "por", "mais", "já", "tudo", "seu", "sua", "ao", "à",
        "há", "ficou", "feito", "pronto", "dois", "duas", "três", "ou", "mas", "e",
    ];
    const EN: [&str; 40] = [
        "the", "a", "an", "of", "to", "in", "is", "are", "was", "were", "and", "it", "that", "this", "with", "for", "on",
        "not", "yes", "have", "has", "all", "done", "now", "there", "your", "you", "i", "be", "two", "three", "but", "or",
        "from", "at", "by", "no", "will", "can", "one",
    ];
    let lower = text.to_lowercase();
    let letters = lower.chars().filter(|c| matches!(c, 'ã' | 'õ' | 'ç' | 'á' | 'é' | 'í' | 'ó' | 'ú' | 'â' | 'ê' | 'ô' | 'à')).count();
    let words = || lower.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty());
    let pt = words().filter(|w| PT.contains(w)).count() + letters;
    let en = words().filter(|w| EN.contains(w)).count();
    match pt.cmp(&en) {
        std::cmp::Ordering::Greater => Some("pt"),
        std::cmp::Ordering::Less => Some("en"),
        std::cmp::Ordering::Equal => None,
    }
}

fn is_rule(line: &str) -> bool {
    line.chars().count() >= 3 && line.chars().all(|c| matches!(c, '-' | '─' | '—' | '━' | '*' | '_'))
}

/// The spoken block of a finished message, without its marker. None when the message has none. In a code block the
/// marker is an example.
pub fn block(message: &str) -> Option<String> {
    let mut fenced = false;
    let mut lines = message.lines().map(str::trim).skip_while(|l| {
        fenced ^= l.starts_with("```");
        fenced || !l.trim_start_matches('*').starts_with(MARKER)
    });
    let first = lines.next()?.trim_start_matches('*');
    let mut said = first[MARKER.len()..].trim_start_matches('*').trim().to_string();
    if let Some((before, _)) = said.split_once(" --- ") {
        said = before.to_string();
    } else {
        for line in lines.take_while(|l| !l.is_empty() && !is_rule(l)) {
            said.push(' ');
            said.push_str(line);
        }
    }
    let said = plain(&said);
    (!said.is_empty()).then_some(said)
}

/// Markdown as it is said: no marks, a link by its text, a path by its file name.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        let link = rest[at..].find("](").and_then(|mid| Some((mid, rest[at + mid..].find(')')?)));
        let Some((mid, end)) = link else { break };
        out.push_str(&rest[..at]);
        out.push_str(&rest[at + 1..at + mid]);
        rest = &rest[at + mid + end + 1..];
    }
    out.push_str(rest);
    let words = out.split_whitespace().map(|word| {
        let bare = word.trim_matches(|c| matches!(c, '*' | '`' | '_' | '#'));
        let (path, tail) = bare.split_at(bare.trim_end_matches([',', '.', ':', ';', '!', '?', ')']).len());
        let named = path.contains("://").then_some("a link").or_else(|| {
            (path.starts_with(['/', '~']) || path.matches('/').count() > 1).then(|| path.rsplit('/').find(|p| !p.is_empty())).flatten()
        });
        format!("{}{tail}", named.unwrap_or(path)).replace('`', "")
    });
    words.filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// A row of a list: `- this`, `2. that`.
fn is_item(line: &str) -> bool {
    let numbered = line.trim_start_matches(|c: char| c.is_ascii_digit());
    line.starts_with("- ")
        || line.starts_with("* ")
        || line.starts_with("+ ")
        || (numbered.len() < line.len() && (numbered.starts_with(". ") || numbered.starts_with(") ")))
}

/// The spoken line of an answer that has no spoken block: its first plain sentences, with what cannot be said named.
pub fn summary(message: &str) -> String {
    let mut said = String::new();
    let mut fenced = false;
    let (mut code, mut table, mut list) = (false, false, false);
    for line in message.lines().map(str::trim) {
        if line.starts_with("```") {
            fenced = !fenced;
            code = true;
            continue;
        }
        if fenced || line.is_empty() || is_rule(line) {
            continue;
        }
        if line.starts_with('|') {
            table = true;
            continue;
        }
        if !said.is_empty() && is_item(line) {
            list = true;
            continue;
        }
        let text = plain(line.trim_start_matches(['#', '>', '-', '*', '+', ' ']));
        if text.is_empty() {
            continue;
        }
        if !said.is_empty() {
            said.push(' ');
        }
        // "Two files changed:" announces what is only shown.
        said.push_str(text.trim_end_matches(':'));
        if !text.ends_with(['.', '!', '?', '…']) {
            said.push('.');
        }
    }
    let mut out = String::new();
    for sentence in pieces(&said).into_iter().take(SUMMARY_SENTENCES) {
        if !out.is_empty() && out.chars().count() + sentence.chars().count() > SUMMARY_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(sentence.chars().take(SUMMARY_CHARS));
    }
    let portuguese = language(&said) == Some("pt");
    let shown = match (code, table, list) {
        (true, _, _) if portuguese => " O código está no ecrã.",
        (true, _, _) => " The code is on the screen.",
        (_, true, _) if portuguese => " A tabela está no ecrã.",
        (_, true, _) => " The table is on the screen.",
        (_, _, true) if portuguese => " A lista está no ecrã.",
        (_, _, true) => " The list is on the screen.",
        _ => "",
    };
    format!("{out}{shown}").trim().to_string()
}

/// What of the answers the phone has: for each line how many of its pieces, and whether it knows that it is complete.
pub type Told = HashMap<String, (usize, bool)>;

/// Where following stands. A prompt sent while the answer to the one before is still coming goes on from here.
#[derive(Clone)]
pub struct Follow {
    chat: String,
    from: Option<(u64, u64)>,
    told: Told,
    /// The sentences told, each with the message it answers: an agent may say its line again at the end of its answer.
    heard: HashSet<(String, String)>,
    /// The answer has ended: the next prompt begins anew.
    over: bool,
}

impl Follow {
    pub fn is_over(&self) -> bool {
        self.over
    }

    fn new(chat: &str, lines: &Lines, told: Told) -> Follow {
        Follow { chat: chat.to_string(), from: lines.after.map(|after| (after, lines.since)), told, heard: HashSet::new(), over: false }
    }
}

/// The answer to one prompt, and what still comes of the one before it.
pub struct Watch {
    pub turn: String,
    herdr: Arc<dyn Herdr>,
    pane: String,
    lines: Lines,
    /// A phone that names lines by itself. Older ones count pieces, and hear all lines as one speech.
    by_line: bool,
    count: usize,
    started: u64,
}

/// A line's new pieces, for whoever makes the sound.
pub struct Piece<'a> {
    pub text: &'a str,
    pub language: &'a str,
    /// The first of its line.
    pub first: bool,
}

impl Watch {
    /// Notes where the conversation stands, so what follows is this turn's. Call before the prompt is sent. `follow` is what
    /// the session knows of the answers so far: one record for all its watches, so that each piece is told by one of them.
    pub fn start(params: &Value, ctx: &Ctx, turn: String, follow: &mut Option<Follow>) -> Result<Watch, Failure> {
        let conversation = transcript::resolve(ctx, params)?;
        let handle = params["terminal"].as_str().unwrap_or("");
        let pane = herdr::list_panes(ctx.herdr.as_ref())
            .map_err(|m| ("herdr_unavailable", m))?
            .into_iter()
            .find(|p| p.terminal_id == handle)
            .ok_or_else(|| ("terminal_not_found", format!("no terminal {handle}")))?
            .pane_id;
        // Another chat has other answers.
        let before = follow.take().filter(|b| b.chat == conversation.key && !b.over);
        let chat = conversation.key.clone();
        let placed = params["after"].as_u64().map(|after| (after, params["since"].as_u64().unwrap_or(0)));
        let resumed = placed.or_else(|| params["ago"].as_u64().map(|ago| Lines::back(&conversation, ago)));
        let started = resumed.map_or_else(now_ms, |(_, since)| since);
        let mut told = before.as_ref().map(|b| b.told.clone()).unwrap_or_default();
        for (key, count) in params["told"].as_object().into_iter().flatten() {
            let had = told.entry(key.clone()).or_default();
            had.0 = had.0.max(count.as_u64().unwrap_or(0) as usize);
        }
        let from = resumed.or_else(|| before.and_then(|b| b.from));
        let lines = Lines::new(Arc::clone(&ctx.catalog), ctx.dir.clone(), conversation, herdr::spoken_file(&pane), from);
        *follow = Some(Follow::new(&chat, &lines, told));
        Ok(Watch {
            turn,
            herdr: Arc::clone(&ctx.herdr),
            pane,
            lines,
            by_line: params["byLine"] == true,
            count: params["told"].as_u64().unwrap_or(0) as usize,
            started,
        })
    }

    /// What the phone gives back when it follows on over a new connection.
    pub fn place(&self) -> (Option<u64>, u64) {
        (self.lines.after, self.lines.since)
    }

    fn status(&self) -> String {
        herdr::pane_info(self.herdr.as_ref(), &self.pane).map(|p| p.agent_status).unwrap_or_default()
    }

    fn asks_money(&self) -> bool {
        herdr::pane_info(self.herdr.as_ref(), &self.pane).is_ok_and(|p| money_question::open_in(self.herdr.as_ref(), &p))
    }

    /// Follow the turn, and after its end what the agent still says by itself, until the next prompt or the end of voice
    /// mode. `say` gets each piece to read aloud; the phone gets `answer` events, each with the whole spoken line so far,
    /// the pieces new in it, and whether it is complete.
    pub fn run(mut self, session: &Session, say: impl Fn(Piece)) {
        let began = Instant::now();
        let (mut status_at, mut worked) = (Instant::now(), false);
        let mut idle_since: Option<Instant> = None;
        let mut asked = false;
        while session.open() && session.following(&self.turn) && began.elapsed() < LONGEST_TURN {
            thread::sleep(POLL);
            let lines = self.lines.now();
            if self.by_line && !asked && self.lines.asked(self.started) {
                asked = true;
                session.send(json!({ "type": "asked", "turn": self.turn }));
            }
            for line in lines {
                self.tell(session, &line, &say);
            }
            let answered = self.lines.answered(self.started);
            if answered {
                // The last message is here and has no line of its own: it is cut down to one, without waiting for the end.
                if let Some(line) = self.lines.summary() {
                    self.tell(session, &line, &say);
                }
            }
            if status_at.elapsed() < if answered { SETTLE_ANSWERED } else { STATUS_EVERY } {
                continue;
            }
            status_at = Instant::now();
            // A turn that stops on a cost question is not over: it goes on with the answer.
            let working = matches!(self.status().as_str(), "working" | "blocked") || self.asks_money();
            worked |= working;
            if working || (!worked && !answered && began.elapsed() < START_GRACE) {
                idle_since = None;
                continue;
            }
            let settle = if answered { SETTLE_ANSWERED } else { SETTLE };
            if idle_since.get_or_insert_with(Instant::now).elapsed() < settle {
                continue;
            }
            for line in self.lines.now().into_iter().chain(self.lines.summary()) {
                self.tell(session, &line, &say);
            }
            let mut follow = session.follow.lock();
            if session.following(&self.turn) {
                let lines = follow.as_ref().map_or(0, |f| f.told.len());
                if let Some(record) = follow.as_mut() {
                    record.over = true;
                }
                eprintln!("bridge: voice {}: {} ended after {} ms, lines={lines}", session.id(), self.turn, began.elapsed().as_millis());
                session.send(json!({ "type": "turn-end", "turn": self.turn, "answered": lines > 0 }));
            }
            break;
        }
        // An older phone takes no more of a turn that has ended.
        while self.by_line && session.open() && session.following(&self.turn) && began.elapsed() < LONGEST_TURN {
            thread::sleep(LATER_POLL);
            for line in self.lines.now() {
                self.tell(session, &line, &say);
            }
        }
    }

    fn tell(&mut self, session: &Session, line: &Line, say: &impl Fn(Piece)) {
        let mut follow = session.follow.lock();
        // A newer watch goes on from here: what this one has not told yet is that one's.
        let Some(record) = follow.as_mut().filter(|_| session.following(&self.turn)) else { return };
        let (told, closed) = record.told.get(&line.key).copied().unwrap_or_default();
        if closed {
            return;
        }
        let all = pieces(&line.text);
        // The last piece may still be growing until the line is complete.
        let ready = if line.complete { all.len() } else { all.len().saturating_sub(1) };
        // An older phone counts the pieces of the turn, whatever their line.
        let skipped = self.count.min(ready.saturating_sub(told));
        self.count -= skipped;
        let from = told + skipped;
        if ready <= from && !line.complete {
            return;
        }
        let asked_at = line.key.split('.').next().unwrap_or_default().to_string();
        let mut heard = |piece: &str| !record.heard.insert((asked_at.clone(), piece.to_string()));
        // What the phone had over another connection counts, too.
        all.iter().take(from).for_each(|piece| {
            heard(piece);
        });
        let new: Vec<&str> = all.get(from..ready).unwrap_or_default().iter().copied().filter(|piece| !heard(piece)).collect();
        let language = language(&line.text).unwrap_or(self.lines.asked_in);
        let mut event = json!({
            "type": "answer", "turn": self.turn, "text": line.text, "pieces": new, "language": language, "complete": line.complete,
        });
        if self.by_line {
            event["line"] = json!(line.key);
            event["from"] = json!(from);
            event["upTo"] = json!(ready.max(from));
        }
        eprintln!(
            "bridge: voice {}: {} line {} from {}, pieces {from}..{ready}{} at {} ms",
            session.id(),
            self.turn,
            line.key,
            line.source,
            if line.complete { ", complete" } else { "" },
            now_ms().saturating_sub(self.started),
        );
        if !session.send(event) {
            return;
        }
        for (n, text) in new.iter().enumerate() {
            say(Piece { text, language, first: from + n == 0 });
        }
        record.told.insert(line.key.clone(), (ready.max(from), line.complete));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_into_sentences_and_its_first_at_a_pause() {
        assert_eq!(sentences("The build is green. Two tests were slow."), ["The build is green.", "Two tests were slow."]);
        assert_eq!(
            sentences("The build is green on Linux and on Windows, so the release can go out tonight. Shall I?"),
            ["The build is green on Linux and on Windows,", "so the release can go out tonight.", "Shall I?"]
        );
        assert_eq!(sentences("Use 0.2.10, e.g. for you."), ["Use 0.2.10, e.g. for you."]);
        assert_eq!(sentences("  "), Vec::<String>::new());
    }

    #[test]
    fn the_language_of_a_short_answer_is_told_apart() {
        for pt in ["A compilação está pronta.", "Dois testes falharam no Windows.", "Sim, já apaguei.", "O disco tem 20 gigas livres."] {
            assert_eq!(language(pt), Some("pt"), "{pt}");
        }
        for en in ["The build is ready.", "Two tests failed on Windows.", "Yes, I deleted it.", "Done.", "There are no errors."] {
            assert_eq!(language(en), Some("en"), "{en}");
        }
        assert_eq!(language("No errors."), None, "no is a word of both");
    }

    #[test]
    fn the_spoken_block_ends_at_the_rule_or_the_empty_line() {
        assert_eq!(block("SPOKEN: The tests pass.\n---\nAll 12 ran.").as_deref(), Some("The tests pass."));
        assert_eq!(block("SPOKEN: One line\nwrapped on.\n\nFull answer.").as_deref(), Some("One line wrapped on."));
        assert_eq!(block("**SPOKEN:** See [the docs](https://a.b/c) in `/etc/ssh/sshd_config`.").as_deref(), Some("See the docs in sshd_config."));
        assert_eq!(block("SPOKEN: Short. --- Full: long").as_deref(), Some("Short."));
        assert_eq!(block("The tests pass."), None);
    }

    #[test]
    fn an_answer_without_a_spoken_line_is_cut_down_by_rules() {
        let long = "## Result\n\nThe **gate** is green. Two files changed:\n\n```rust\nfn x() {}\n```\n\n- `src/a/b.rs`\n- more\n\nLast words. And more. And more.";
        assert_eq!(summary(long), "Result. The gate is green. Two files changed. The code is on the screen.");
        assert_eq!(summary("| a | b |\n|---|---|\n| 1 | 2 |"), "The table is on the screen.");
        assert_eq!(summary("Está feito."), "Está feito.");
        assert_eq!(summary("Three pods fail:\n1. one\n2. two"), "Three pods fail. The list is on the screen.");
    }
}
