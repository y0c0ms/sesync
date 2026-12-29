use std::path::Path;

use parking_lot::Mutex;
use serde_json::{json, Value};

use super::*;

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!("../../tests/fixtures/money/", $name, ".txt"))
    };
}

/// Real screens: the released engine (`quota`, 0.2.11-quota) and main, at 150 and 50 columns.
const SCREENS: [(&str, &str, Kind, Option<u64>); 12] = [
    ("quota idle wide", screen!("quota-idle-wide"), Kind::Idle, None),
    ("quota idle narrow", screen!("quota-idle-narrow"), Kind::Idle, None),
    ("main idle wide", screen!("main-idle-wide"), Kind::Idle, Some(300)),
    ("main idle narrow", screen!("main-idle-narrow"), Kind::Idle, Some(300)),
    ("quota level wide", screen!("quota-level-wide"), Kind::Thinking, None),
    ("quota level narrow", screen!("quota-level-narrow"), Kind::Thinking, None),
    ("main level wide", screen!("main-level-wide"), Kind::Thinking, Some(300)),
    ("main level narrow", screen!("main-level-narrow"), Kind::Thinking, Some(300)),
    ("quota update wide", screen!("quota-update-wide"), Kind::Update, None),
    ("quota update narrow", screen!("quota-update-narrow"), Kind::Update, None),
    ("main update wide", screen!("main-update-wide"), Kind::Update, Some(300)),
    ("main update narrow", screen!("main-update-narrow"), Kind::Update, Some(300)),
];

#[test]
fn every_captured_question_is_found_at_both_widths() {
    for (name, screen, kind, alone) in SCREENS {
        let shown = find(screen).unwrap_or_else(|| panic!("{name}: no question found"));
        assert_eq!(shown.kind, kind, "{name}");
        assert_eq!(shown.selected, 0, "{name}");
        assert_eq!(shown.alone_after.map(|d| d.as_secs()), alone, "{name}");
    }
    let side = find(screen!("quota-idle-side-panel")).expect("the dialog spans the pane beside an open side panel");
    assert_eq!(side.kind, Kind::Idle);
    assert_eq!(find(screen!("quota-idle-narrow-ansi")), find(screen!("quota-idle-narrow")));
    assert_eq!(find(screen!("quota-idle-moved")).map(|s| s.selected), Some(1));
}

#[test]
fn an_answered_question_another_prompt_and_quoted_choices_are_no_question() {
    assert_eq!(find(screen!("quota-answered")), None);
    for other in [
        include_str!("../../tests/fixtures/approvals/omp-approval.txt"),
        include_str!("../../tests/fixtures/approvals/omp-question.txt"),
        include_str!("../../tests/fixtures/approvals/opencode-question.txt"),
    ] {
        assert_eq!(find(other), None);
    }
    // An answer that quotes a whole dialog has the input box under it, not the dialog's own end.
    let quoted = format!("{}\n╭─ claude ─╮\n│          │\n╰──────────╯\n", screen!("quota-idle-wide"));
    assert_eq!(find(&quoted.replace("enter select", "enter select\n\nand so it asked")), None);
}

#[test]
fn the_cost_comes_from_the_screen_only_when_it_is_whole() {
    assert_eq!(dollars("Sending now re-sends ~150k tokens (about $0.90). Compact"), Some(0.90));
    assert_eq!(dollars("re-writes about 149800 tokens, about $0.90."), Some(0.90));
    assert_eq!(dollars("Sending now re-sends ~150k tokens (about $0.9"), None);
    assert_eq!(dollars("about $12.50"), None, "the pane may cut more digits");
    assert_eq!(dollars("The provider cache expired (idle 2.0 h, it keeps"), None);
    assert_eq!(tokens("re-sends ~150k tokens"), Some(150_000));
    assert_eq!(tokens("re-sends ~1.2M tokens"), Some(1_200_000));
    assert_eq!(tokens("about 149800 tokens, about $0.90."), Some(149_800));
    assert_eq!(tokens("Sending now re-sends ~15"), None);
}

/// A herdr with one spidair pane whose screen is a dialog: the arrow keys move its highlight and Enter closes it.
struct Dialog {
    screen: Mutex<String>,
    keys: Mutex<Vec<String>>,
    /// False: the pane takes no keys.
    live: bool,
}

impl Dialog {
    fn new(screen: &str) -> Dialog {
        Dialog { screen: Mutex::new(screen.to_string()), keys: Mutex::default(), live: true }
    }

    fn show(&self, screen: &str) {
        *self.screen.lock() = screen.to_string();
    }

    fn typed(&self) -> Vec<String> {
        self.keys.lock().clone()
    }

    fn press(&self, key: &str) {
        let mut screen = self.screen.lock();
        let Some(shown) = find(&screen) else { return };
        if key == "enter" {
            *screen = screen!("quota-answered").to_string();
            return;
        }
        let to = if key == "down" { (shown.selected + 1).min(2) } else { shown.selected.saturating_sub(1) };
        let from = shown.choices[shown.selected];
        let moved = screen.replace(&format!("→ {from}"), &format!("  {from}"));
        *screen = moved.replace(&format!("  {}", shown.choices[to]), &format!("→ {}", shown.choices[to]));
    }
}

impl Herdr for Dialog {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "pane.read" => Ok(json!({ "read": { "text": *self.screen.lock() } })),
            "pane.send_keys" => {
                for key in params["keys"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    self.keys.lock().push(key.to_string());
                    if self.live {
                        self.press(key);
                    }
                }
                Ok(json!({}))
            }
            other => Err(format!("unexpected {other}")),
        }
    }

    fn scope(&self) -> String {
        format!("dialog-{:p}", self)
    }
}

fn spidair_pane() -> Pane {
    Pane {
        pane_id: "w1:p1".into(),
        terminal_id: "term_a".into(),
        tab_id: "w1:t1".into(),
        focused: false,
        agent_status: "idle".into(),
        agent: Some("spidair".into()),
        title: None,
        rows: None,
        label: None,
            foreground_cwd: None,
    }
}

fn card_of(h: &dyn Herdr) -> Value {
    let text = read(h, &spidair_pane()).expect("a card");
    assert!(text.starts_with(ENVELOPE), "{text}");
    serde_json::from_str::<Value>(&text).unwrap()["money"].clone()
}

#[test]
fn the_card_says_the_cost_the_choices_and_what_happens_without_an_answer() {
    let h = Dialog::new(screen!("quota-idle-wide"));
    let card = card_of(&h);
    assert_eq!(card["kind"], "idle");
    assert_eq!(card["title"], "The cache expired. Sending now re-reads the whole chat.");
    assert_eq!(card["cost"], "Costs about $0.90 (about 150k tokens).");
    assert_eq!(card["alone"], "It waits for you. Nothing is sent until you answer.");
    assert_eq!(card["aloneAfterMs"], Value::Null);
    assert_eq!(
        card["choices"],
        json!([
            { "label": "Send as is", "action": "send" },
            { "label": "Compact first, then send", "action": "compact" },
            { "label": "Cancel (keep the prompt in the editor)", "action": "keep" },
        ])
    );
    let main = card_of(&Dialog::new(screen!("main-idle-narrow")));
    assert_eq!(main["alone"], "Without an answer in 5 min it compacts first and goes on by itself.");
    assert_eq!(main["aloneAfterMs"], 300_000);
    assert_eq!(main["cost"], "Costs about $0.90 (about 150k tokens).");
    let level = card_of(&Dialog::new(screen!("main-level-wide")));
    assert_eq!(level["alone"], "Without an answer in 5 min the level stays as it is.");
}

#[test]
fn a_question_keeps_its_id_while_the_pane_changes_width_and_loses_it_when_it_closes() {
    let h = Dialog::new(screen!("quota-idle-narrow"));
    let first = card_of(&h)["id"].clone();
    h.show(screen!("quota-idle-wide"));
    assert_eq!(card_of(&h)["id"], first);
    h.show(screen!("quota-answered"));
    assert_eq!(read(&h, &spidair_pane()), None);
    std::thread::sleep(Duration::from_millis(3));
    h.show(screen!("quota-idle-wide"));
    assert_ne!(card_of(&h)["id"], first, "asked again, it is another question");
}

#[test]
fn only_a_spidair_pane_is_read() {
    let h = Dialog::new(screen!("quota-idle-wide"));
    let pane = Pane { agent: Some("omp".into()), ..spidair_pane() };
    assert_eq!(read(&h, &pane), None);
    assert!(!open_in(&h, &pane));
    assert!(open_in(&h, &spidair_pane()));
}

#[test]
fn an_answer_moves_the_highlight_and_confirms_it() {
    for (choice, keys) in [(0, vec!["enter"]), (1, vec!["down", "enter"]), (2, vec!["down", "down", "enter"])] {
        let h = Dialog::new(screen!("quota-idle-narrow"));
        let id = card_of(&h)["id"].as_str().unwrap().to_string();
        answer(&h, &spidair_pane(), &id, choice).unwrap();
        assert_eq!(h.typed(), keys);
    }
    // The operator moved the highlight on the computer.
    let h = Dialog::new(screen!("quota-idle-moved"));
    let id = card_of(&h)["id"].as_str().unwrap().to_string();
    answer(&h, &spidair_pane(), &id, 0).unwrap();
    assert_eq!(h.typed(), ["up", "enter"]);
}

#[test]
fn an_old_card_types_nothing() {
    let h = Dialog::new(screen!("quota-idle-wide"));
    let id = card_of(&h)["id"].as_str().unwrap().to_string();
    assert_eq!(answer(&h, &spidair_pane(), "idle:1", 1).unwrap_err().0, "question_gone");
    // Answered on the computer, or by the engine's own time.
    h.show(screen!("quota-answered"));
    assert_eq!(answer(&h, &spidair_pane(), &id, 1).unwrap_err().0, "question_gone");
    // Another question took its place before the bridge looked again.
    h.show(screen!("quota-level-wide"));
    assert_eq!(answer(&h, &spidair_pane(), &id, 1).unwrap_err().0, "question_gone");
    assert_eq!(h.typed(), Vec::<String>::new());
}

#[test]
fn enter_is_not_pressed_on_a_highlight_that_did_not_move() {
    let h = Dialog { live: false, ..Dialog::new(screen!("quota-idle-wide")) };
    let id = card_of(&h)["id"].as_str().unwrap().to_string();
    assert_eq!(answer(&h, &spidair_pane(), &id, 2).unwrap_err().0, "question_changed");
    assert_eq!(h.typed(), ["down", "down"]);
    assert_eq!(answer(&h, &spidair_pane(), &id, 0).unwrap_err().0, "not_taken");
}

fn session(dir: &Path, rows: &[Value]) -> std::path::PathBuf {
    let path = dir.join("s.jsonl");
    std::fs::write(&path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    path
}

#[test]
fn a_cut_question_is_priced_from_the_session() {
    let dir = std::env::temp_dir().join(format!("sesync-money-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let answer = |total: u64, read: u64, write: u64, cost: f64| {
        json!({ "type": "message", "message": { "role": "assistant", "model": "opus",
            "usage": { "totalTokens": total, "cacheRead": read, "cacheWrite": write, "cost": { "cacheWrite": cost } } } })
    };
    // The last request wrote nothing: the price is the one of the last request that did.
    let path = session(&dir, &[answer(1_000, 0, 1_000, 0.01), answer(152_000, 150_000, 0, 0.0)]);
    assert_eq!(session_price(&path, Kind::Idle), Price { tokens: Some(152_000), usd: Some(1.52) });
    assert_eq!(session_price(&path, Kind::Thinking), Price { tokens: Some(150_000), usd: Some(1.5) });
    let unpriced = session(&dir, &[answer(152_000, 150_000, 100, 0.0)]);
    assert_eq!(session_price(&unpriced, Kind::Idle), Price { tokens: Some(152_000), usd: None });
    let compacted = session(&dir, &[answer(152_000, 150_000, 100, 0.001), json!({ "type": "compaction" })]);
    assert_eq!(session_price(&compacted, Kind::Idle), Price::default());
    std::fs::remove_dir_all(&dir).unwrap();
}
