//! The cost questions spidair asks before it re-reads a cached chat (idle cache, engine update, thinking level): read
//! off the pane's screen for the phone's card, and answered in the pane.
//!
//! herdr cannot be relied on here: released spidair builds report such a pane `idle`, not `blocked`. So every spidair
//! pane's visible screen is checked, and only a whole dialog at the bottom of it counts: rule, question, the three
//! known choices, key hint, rule. Text that only quotes a choice never does.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};

use super::approvals::plain_screen;
use super::herdr::{self, Herdr, Pane};
use super::terminals::now_ms;

/// How a `interactivePrompt` envelope of this module starts.
pub const ENVELOPE: &str = "{\"money\":";
const HINT: &str = "↑↓ navigate";
const SELECTED: &str = "→ ";
const UNATTENDED: &str = "If no key is pressed for ";
const PROGRAM: &str = "A program's message waits:";
/// The footer lines a screen may show under the dialog.
const MOST_FOOTER: usize = 12;
/// A clipped choice still has to show this much to count.
const LEAST_CHOICE: usize = 12;
/// How much of a session file's end is read to price a question whose text the pane cuts.
const TAIL: u64 = 4 * 1024 * 1024;
const KEY_WAIT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Idle,
    Thinking,
    Update,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Idle => "idle",
            Kind::Thinking => "thinking",
            Kind::Update => "update",
        }
    }
}

/// The dialog's choice lines, as the engine writes them (`cache_idle.rs`, `predicted_bust.rs`).
const CHOICES: [(Kind, [&str; 3]); 6] = [
    (Kind::Idle, ["Send as is", "Compact first, then send", "Cancel (keep the prompt in the editor)"]),
    (Kind::Idle, ["Send as is", "Compact first, then send", "Not now (it goes with my next message)"]),
    (Kind::Thinking, ["Switch now", "Compact, then switch", "Keep the current level"]),
    (Kind::Update, ["Go ahead", "Compact first, then send", "Not now (keep the prompt in the editor)"]),
    (Kind::Update, ["Go ahead", "Compact first, then send", "Not now (it goes with my next message)"]),
    (Kind::Update, ["Go ahead", "Compact first, then go on", "Not now (go on with my next message)"]),
];
/// What each of the three choices does, in the dialog's order.
const ACTIONS: [&str; 3] = ["send", "compact", "keep"];

/// A question as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub kind: Kind,
    /// The question's visible lines joined, up to the sentence about no answer. A narrow pane may cut it.
    pub text: String,
    pub choices: [&'static str; 3],
    pub selected: usize,
    /// The engine's own answer after this long without a key; None when it waits for the operator.
    pub alone_after: Option<Duration>,
    program: bool,
}

fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() >= 10 && line.chars().all(|c| c == '─')
}

fn choice_fits(shown: &str, known: &str) -> bool {
    shown == known || (shown.chars().count() >= LEAST_CHOICE && known.starts_with(shown))
}

/// The cost question open at the bottom of `screen`, if one is.
pub fn find(screen: &str) -> Option<Shown> {
    let plain = plain_screen(screen);
    let lines: Vec<&str> = plain.lines().map(str::trim).collect();
    let hint = lines.iter().rposition(|l| l.starts_with(HINT))?;
    let below = &lines[hint + 1..];
    let rule = below.iter().position(|l| !l.is_empty())?;
    if !is_rule(below[rule]) || below.len() - rule > MOST_FOOTER {
        return None;
    }
    // Upwards from the hint: the choices, then the question, each a block of lines between blank ones, then the rule.
    let mut at = hint;
    let mut block = || {
        while at > 0 && lines[at - 1].is_empty() {
            at -= 1;
        }
        let end = at;
        while at > 0 && !lines[at - 1].is_empty() && !is_rule(lines[at - 1]) {
            at -= 1;
        }
        &lines[at..end]
    };
    let rows = block();
    let question = block();
    while at > 0 && lines[at - 1].is_empty() {
        at -= 1;
    }
    if at == 0 || !is_rule(lines[at - 1]) || rows.len() != 3 || question.is_empty() {
        return None;
    }
    let mut selected = None;
    let mut labels = [""; 3];
    for (i, row) in rows.iter().enumerate() {
        labels[i] = match row.strip_prefix(SELECTED) {
            Some(label) if selected.is_none() => {
                selected = Some(i);
                label.trim()
            }
            Some(_) => return None,
            None => row,
        };
    }
    let selected = selected?;
    let (kind, choices) =
        CHOICES.iter().find(|(_, known)| known.iter().zip(labels).all(|(k, l)| choice_fits(l, k)))?;
    let joined = question.join(" ");
    let (text, alone) = match joined.find(UNATTENDED) {
        Some(cut) => (joined[..cut].trim_end(), patience(&joined[cut + UNATTENDED.len()..])),
        None => (joined.as_str(), None),
    };
    Some(Shown {
        kind: *kind,
        text: text.to_string(),
        choices: *choices,
        selected,
        alone_after: alone,
        program: text.starts_with(PROGRAM),
    })
}

/// `5 min, …` or `30 s, …`.
fn patience(rest: &str) -> Option<Duration> {
    let mut words = rest.split_whitespace();
    let n: u64 = words.next()?.parse().ok()?;
    let unit = words.next()?;
    Some(Duration::from_secs(if unit.starts_with("min") { n * 60 } else { n }))
}

/// The dollars the question names, as `$0.90`, when the pane shows the whole amount.
fn dollars(text: &str) -> Option<f64> {
    let after = &text[text.rfind('$')? + 1..];
    let end = after.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(after.len());
    let number = after[..end].trim_end_matches('.');
    // An amount that runs to the cut edge of the pane may be missing digits: something has to follow it.
    if number.len() == after.len() {
        return None;
    }
    number.contains('.').then(|| number.parse().ok()).flatten()
}

/// The tokens the question names: `~150k tokens` or `about 149800 tokens`.
fn tokens(text: &str) -> Option<u64> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let at = words.iter().position(|w| w.starts_with("tokens"))?;
    let word = words.get(at.checked_sub(1)?)?.trim_start_matches('~');
    let (number, factor) = match word.chars().last()? {
        'k' => (&word[..word.len() - 1], 1e3),
        'M' => (&word[..word.len() - 1], 1e6),
        _ => (word, 1.0),
    };
    number.parse::<f64>().ok().map(|n| (n * factor) as u64)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Price {
    tokens: Option<u64>,
    usd: Option<f64>,
}

/// What the question costs by the session's own records, for a pane too narrow to show it: the size of the last request,
/// at the price its cache writes were billed at.
fn session_price(path: &std::path::Path, kind: Kind) -> Price {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(TAIL)))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        Ok(tail)
    };
    let Ok(tail) = read() else { return Price::default() };
    let mut last: Option<(Value, String)> = None;
    for line in tail.split(|b| *b == b'\n').rev() {
        let Ok(entry) = serde_json::from_slice::<Value>(line) else { continue };
        // After a compaction nothing before it says how large the chat is.
        if entry["type"] == "compaction" && last.is_none() {
            break;
        }
        let message = &entry["message"];
        let usage = &message["usage"];
        if message["role"] != "assistant" || usage.is_null() {
            continue;
        }
        let model = message["model"].as_str().unwrap_or("").to_string();
        let (size, last_model) = last.get_or_insert_with(|| (usage.clone(), model.clone()));
        if *last_model != model {
            continue;
        }
        let written = usage["cacheWrite"].as_f64().unwrap_or(0.0);
        let cost = usage["cost"]["cacheWrite"].as_f64().unwrap_or(0.0);
        if written > 0.0 && cost > 0.0 {
            let tokens = request_size(size, kind);
            return Price { tokens, usd: tokens.map(|t| t as f64 * cost / written) };
        }
    }
    Price { tokens: last.and_then(|(usage, _)| request_size(&usage, kind)), usd: None }
}

fn request_size(usage: &Value, kind: Kind) -> Option<u64> {
    let of = |key: &str| usage[key].as_u64().unwrap_or(0);
    let size = match kind {
        Kind::Idle => of("totalTokens"),
        Kind::Thinking | Kind::Update => of("cacheRead") + of("cacheWrite"),
    };
    (size > 0).then_some(size)
}

/// The session file the pane's spidair runs, from its pane file or its arguments.
fn session_of(h: &dyn Herdr, pane: &Pane) -> Option<std::path::PathBuf> {
    let filed = h.spidair_dirs().and_then(|dirs| herdr::spidair_pane_session(&dirs, &pane.pane_id));
    if let Some(path) = filed {
        return Some(path.into());
    }
    let argvs = herdr::foreground_argvs(h, &pane.pane_id).ok()?;
    let path = argvs.iter().find_map(|argv| argv.windows(2).find(|w| w[0] == "--session").map(|w| w[1].clone()))?;
    Some(path.into()).filter(|p: &std::path::PathBuf| p.is_file())
}

/// A question the bridge has seen open in a terminal: what its card says, kept while it stays open.
#[derive(Clone)]
struct Asked {
    id: String,
    kind: Kind,
    text: String,
    since: f64,
    priced: Option<Price>,
}

/// Open questions by herdr server and terminal id.
static ASKED: LazyLock<Mutex<HashMap<(String, String), Asked>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// One answer is typed at a time.
static ANSWERING: Mutex<()> = Mutex::new(());

/// The same question, though the pane's width cuts its text at another place now.
fn same(asked: &Asked, shown: &Shown) -> bool {
    asked.kind == shown.kind && (asked.text.starts_with(&shown.text) || shown.text.starts_with(&asked.text))
}

fn visible(h: &dyn Herdr, pane_id: &str) -> Option<Shown> {
    find(&herdr::read_visible(h, pane_id).ok()?)
}

/// Whether a question is open in the pane: a look that keeps nothing.
pub fn open_in(h: &dyn Herdr, pane: &Pane) -> bool {
    pane.agent.as_deref() == Some("spidair") && visible(h, &pane.pane_id).is_some()
}

/// The `interactivePrompt` envelope of the question open in the pane, `{"money":{…}}`. None for any pane but spidair's.
pub fn read(h: &dyn Herdr, pane: &Pane) -> Option<String> {
    if pane.agent.as_deref() != Some("spidair") {
        return None;
    }
    let key = (h.scope(), pane.terminal_id.clone());
    let Some(shown) = visible(h, &pane.pane_id) else {
        ASKED.lock().remove(&key);
        return None;
    };
    let known = ASKED.lock().get(&key).filter(|a| same(a, &shown)).cloned();
    let mut asked = known.unwrap_or_else(|| {
        let since = now_ms();
        Asked { id: format!("{}:{}", shown.kind.name(), since as u64), kind: shown.kind, text: String::new(), since, priced: None }
    });
    if shown.text.len() > asked.text.len() {
        asked.text = shown.text.clone();
    }
    let mut price = Price { tokens: tokens(&asked.text), usd: dollars(&asked.text) };
    if price.usd.is_none() {
        let filed = *asked.priced.get_or_insert_with(|| {
            session_of(h, pane).map(|path| session_price(&path, shown.kind)).unwrap_or_default()
        });
        price = Price { tokens: price.tokens.or(filed.tokens), usd: filed.usd };
    }
    let card = card(&asked, &shown, price);
    ASKED.lock().insert(key, asked);
    Some(card)
}

fn card(asked: &Asked, shown: &Shown, price: Price) -> String {
    let what = match shown.kind {
        Kind::Idle => "The cache expired. Sending now re-reads the whole chat.",
        Kind::Thinking => "Changing the thinking level re-reads the cached chat.",
        Kind::Update => "The engine was updated. Its next request re-writes the cached chat.",
    };
    let title = if shown.program { format!("A program's message is waiting. {what}") } else { what.to_string() };
    let size = price.tokens.map(|t| format!("about {}k tokens", (t + 500) / 1000));
    let cost = match (price.usd, size) {
        (Some(usd), Some(size)) => format!("Costs about ${usd:.2} ({size})."),
        (Some(usd), None) => format!("Costs about ${usd:.2}."),
        (None, Some(size)) => format!("Re-reads {size}; the price is not known."),
        (None, None) => "The price is not known.".to_string(),
    };
    let alone = match shown.alone_after {
        Some(after) => {
            let seconds = after.as_secs();
            let span = if seconds >= 60 { format!("{} min", seconds / 60) } else { format!("{seconds} s") };
            match shown.kind {
                Kind::Thinking => format!("Without an answer in {span} the level stays as it is."),
                _ => format!("Without an answer in {span} it compacts first and goes on by itself."),
            }
        }
        None if shown.kind == Kind::Thinking => "The level does not change until you answer.".to_string(),
        None => "It waits for you. Nothing is sent until you answer.".to_string(),
    };
    let choices: Vec<Value> =
        shown.choices.iter().zip(ACTIONS).map(|(label, action)| json!({ "label": label, "action": action })).collect();
    // `money` is the one key, so an app that does not know it shows no card and types nothing.
    json!({ "money": {
        "id": asked.id,
        "kind": shown.kind.name(),
        "title": title,
        "cost": cost,
        "alone": alone,
        "costUsd": price.usd,
        "askedAt": asked.since,
        "aloneAfterMs": shown.alone_after.map(|d| d.as_millis() as u64),
        "choices": choices,
    }})
    .to_string()
}

/// Waits until the pane's screen satisfies `until`, or the time for a key to take effect runs out.
fn settle(h: &dyn Herdr, pane_id: &str, until: impl Fn(Option<&Shown>) -> bool) -> bool {
    let started = Instant::now();
    loop {
        if until(visible(h, pane_id).as_ref()) {
            return true;
        }
        if started.elapsed() >= KEY_WAIT {
            return false;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

/// Answers question `id` with choice `choice`. Keys are typed only while the screen still shows that very question,
/// and Enter only once its highlight is seen on the choice: an old card never types into the pane.
pub fn answer(h: &dyn Herdr, pane: &Pane, id: &str, choice: usize) -> Result<(), (&'static str, String)> {
    let gone = || ("question_gone", "that question was already answered; nothing was typed".to_string());
    let failed = |m: String| ("send_failed", m);
    if choice >= ACTIONS.len() {
        return Err(("bad_request", "no such choice".to_string()));
    }
    let _one = ANSWERING.lock();
    let key = (h.scope(), pane.terminal_id.clone());
    let asked = ASKED.lock().get(&key).filter(|a| a.id == id).cloned().ok_or_else(gone)?;
    let shown = visible(h, &pane.pane_id).filter(|s| same(&asked, s)).ok_or_else(gone)?;
    let steps = if choice > shown.selected { vec!["down"; choice - shown.selected] } else { vec!["up"; shown.selected - choice] };
    if !steps.is_empty() {
        herdr::send_keys(h, &pane.pane_id, &steps).map_err(failed)?;
    }
    if !settle(h, &pane.pane_id, |now| now.is_some_and(|s| same(&asked, s) && s.selected == choice)) {
        return Err(("question_changed", "the question changed on the computer; nothing was chosen".to_string()));
    }
    herdr::send_keys(h, &pane.pane_id, &["enter"]).map_err(failed)?;
    if !settle(h, &pane.pane_id, |now| !now.is_some_and(|s| same(&asked, s))) {
        return Err(("not_taken", "the computer did not take the answer; open the terminal to see why".to_string()));
    }
    ASKED.lock().remove(&key);
    Ok(())
}

#[cfg(test)]
#[path = "money_question_tests.rs"]
mod tests;
