//! The link against a real bridge in this process, over a real socket, with a herdr held in memory.

use super::here;
use super::link::{keep, News, Order};
use super::model::{sessions_of, State, Tag};
use crate::bridge::door::Door;
use crate::bridge::server::{serve_until, Shared};
use crate::bridge::testkit::{conversation, ctx_on, sandbox, FakeHerdr};
use crate::bridge::{devices, keys, net, start};
use crate::machines::store::{self, Machine};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;

/// A bridge on `at` whose herdr is `herdr`; its address, and what stops it.
async fn bridge(dir: &Path, at: &str, herdr: Arc<FakeHerdr>) -> (std::net::SocketAddr, watch::Sender<bool>) {
    let keys = keys::load_or_create(&dir.join("server.key")).unwrap();
    // A port just left is free again in a moment.
    let mut listener = TcpListener::bind(at).await;
    for _ in 0..100 {
        if listener.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        listener = TcpListener::bind(at).await;
    }
    let listener = listener.unwrap();
    let addr = listener.local_addr().unwrap();
    let ctx = ctx_on(vec![conversation("Fix the login", "/work/shop")], herdr, start::Launch::default(), dir);
    let door = Arc::new(Door::open(dir).unwrap());
    let shared = Arc::new(Shared { dir: dir.to_path_buf(), keys, legacy_hellos: crate::bridge::legacy_hellos::LegacyHellos::load(dir).unwrap(), allow: net::parse_list("127.0.0.1/32").unwrap(), reach: Default::default(), door, ctx });
    let (stop, stopping) = watch::channel(false);
    tokio::spawn(serve_until(listener, shared, stopping));
    (addr, stop)
}

/// This side's entry for the bridge in `dir`, paired as a machine.
fn paired(dir: &Path, addr: std::net::SocketAddr) -> Machine {
    let (_, token) = devices::create(dir, "viewer", devices::Kind::Machine, 1).unwrap();
    let offer = crate::bridge::offer::Offer {
        endpoint: format!("ws://{addr}"),
        device_token: token,
        public_key_b64: keys::load_or_create(&dir.join("server.key")).unwrap().public_key_b64(),
    };
    let path = dir.join("mine.json");
    store::add(&path, "pc", &offer).unwrap();
    store::load(&path).unwrap().remove(0)
}

struct Side {
    orders: UnboundedSender<Order>,
    news: UnboundedReceiver<News>,
}

impl Side {
    fn of(machine: Machine) -> Side {
        let (orders, rx) = unbounded_channel();
        let (tell, news) = unbounded_channel();
        tokio::spawn(keep(machine, "viewer-1".into(), rx, move |n| {
            let _ = tell.send(n);
        }));
        Side { orders, news }
    }

    /// The first news that `want` takes; the others are passed over.
    async fn hear<T>(&mut self, what: &str, mut want: impl FnMut(News) -> Option<T>) -> T {
        let wait = async {
            loop {
                let news = self.news.recv().await.expect("the link lives");
                if let Some(found) = want(news) {
                    return found;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), wait).await.unwrap_or_else(|_| panic!("never heard: {what}"))
    }

    fn tell(&self, order: Order) {
        self.orders.send(order).unwrap();
    }
}

fn is(wanted: News) -> impl FnMut(News) -> Option<()> {
    move |news| (news == wanted).then_some(())
}

fn text_of(news: News) -> Option<String> {
    match news {
        News::Screen { event, .. } => event["serialized"].as_str().or(event["chunk"].as_str()).map(str::to_string),
        _ => None,
    }
}

fn dir(name: &str) -> PathBuf {
    sandbox(&format!("view-{name}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_listed_shown_typed_into_renamed_and_closed() {
    let dir = dir("whole");
    let herdr = FakeHerdr::new();
    let pane = herdr.open_tab("w", "terminal: shop", "/work/shop", &[]);
    // herdr reads the history with the screen below it, a row for each of the pane's.
    let full = |last: &str| format!("$ hello{}{last}", "\r\n.".repeat(29));
    herdr.set_pane(&pane.terminal_id, &full(""), (80, 24));
    herdr.set_history(&pane.terminal_id, &["older"]);
    let (addr, _stop) = bridge(&dir, "127.0.0.1:0", herdr.clone()).await;
    let mut side = Side::of(paired(&dir, addr));
    side.hear("up", is(News::Up)).await;
    let sessions = side.hear("a list", |n| if let News::List(l) = n { Some(sessions_of("pc", &l)) } else { None }).await;
    let shell = sessions.iter().find(|s| s.id.pane == pane.terminal_id).expect("the shell is listed");
    assert!(sessions.iter().any(|s| s.title == "Fix the login" && s.state == State::Closed));

    side.tell(Order::Show { pane: pane.terminal_id.clone(), size: (100, 30) });
    side.hear("the screen", |n| text_of(n).filter(|t| t.contains("$ hello"))).await;
    side.hear("the history", |n| matches!(&n, News::Screen { event, .. } if event["lines"][0].as_str().is_some_and(|l| l.contains("older"))).then_some(())).await;
    assert_eq!(herdr.size_override(&pane.pane_id), Some((100, 30)), "held at the viewer's size");
    side.tell(Order::Resize { pane: pane.terminal_id.clone(), size: (130, 30) });
    // The bridge says the new size only in its reply: a pane that keeps the old one is cut at the top.
    let sized = |event: &serde_json::Value| event["type"] == "size" && event["cols"] == 130 && event["rows"] == 30;
    side.hear("the new size", |n| matches!(&n, News::Screen { event, .. } if sized(event)).then_some(())).await;
    side.tell(Order::Send { pane: pane.terminal_id.clone(), text: "ls\r".into(), copy: false });
    herdr.set_pane(&pane.terminal_id, &full("file"), (80, 24));
    side.hear("the next screen", |n| text_of(n).filter(|t| t.contains("file"))).await;
    assert_eq!(herdr.size_override(&pane.pane_id), Some((130, 30)));
    assert!(herdr.sends().iter().any(|(_, text)| text == "ls\r"), "{:?}", herdr.sends());

    let params = json!({ "worktree": format!("id:{}", shell.id.worktree), "terminal": pane.terminal_id, "title": "My shell" });
    side.tell(Order::Call { tag: Tag::Folders, method: "session.rename", params });
    side.hear("the name is saved", |n| if let News::Reply { answer, .. } = n { answer.ok() } else { None }).await;
    let named = |n| if let News::List(l) = n { sessions_of("pc", &l).into_iter().find(|s| s.title == "My shell") } else { None };
    side.hear("the new name", named).await;

    side.tell(Order::Hide);
    side.tell(Order::Call { tag: Tag::Programs, method: "session.pane.close", params: json!({ "terminal": pane.terminal_id }) });
    side.hear("closed", |n| if let News::Reply { tag: Tag::Programs, answer } = n { Some(answer.unwrap()) } else { None }).await;
    assert!(herdr.panes().is_empty());
    assert_eq!(herdr.size_override(&pane.pane_id), None, "its own size is back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_that_restarts_is_found_again_and_what_was_asked_meanwhile_is_not_done() {
    let dir = dir("restart");
    let herdr = FakeHerdr::new();
    let pane = herdr.open_tab("w", "terminal: shop", "/work/shop", &[]);
    herdr.set_pane(&pane.terminal_id, "$", (80, 24));
    let (addr, stop) = bridge(&dir, "127.0.0.1:0", herdr.clone()).await;
    let mut side = Side::of(paired(&dir, addr));
    side.hear("up", is(News::Up)).await;
    stop.send(true).unwrap();
    side.hear("lost", is(News::Lost)).await;
    side.tell(Order::Send { pane: pane.terminal_id.clone(), text: "rm\r".into(), copy: false });
    side.tell(Order::Call { tag: Tag::Folders, method: "repo.list", params: json!({}) });
    let answer = side.hear("an answer", |n| if let News::Reply { answer, .. } = n { Some(answer) } else { None }).await;
    assert_eq!(answer, Err("pc does not answer".into()));
    let (_, _stop) = bridge(&dir, &addr.to_string(), herdr.clone()).await;
    side.tell(Order::Now);
    side.hear("up again", is(News::Up)).await;
    side.tell(Order::Show { pane: pane.terminal_id.clone(), size: (80, 24) });
    side.hear("the screen again", text_of).await;
    assert_eq!(herdr.sends(), [], "a key typed into a lost link would act blind later");
    herdr.close_all();
    side.hear("the stream ends", |n| matches!(n, News::Ended { .. }).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_that_was_revoked_is_said_and_a_new_one_is_taken() {
    let dir = dir("revoked");
    let (addr, _stop) = bridge(&dir, "127.0.0.1:0", FakeHerdr::new()).await;
    let machine = paired(&dir, addr);
    let device = devices::list(&dir).unwrap().remove(0);
    let mut side = Side::of(machine);
    side.hear("up", is(News::Up)).await;
    devices::revoke(&dir, &device.id).unwrap();
    side.hear("refused", is(News::Refused)).await;
    paired(&dir, addr);
    side.tell(Order::Now);
    side.hear("up with the new pairing", is(News::Up)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn this_computers_own_bridge_is_paired_with_once() {
    let config = dir("here");
    let own = config.join("bridge");
    std::fs::create_dir_all(&own).unwrap();
    let (addr, _stop) = bridge(&own, "127.0.0.1:0", FakeHerdr::new()).await;
    let find = |port: u16, known: Vec<Machine>| {
        let config = config.clone();
        tokio::task::spawn_blocking(move || here::machine(&config, port, &known).unwrap())
    };
    let machine = find(addr.port(), vec![]).await.unwrap().expect("it has a bridge");
    assert_eq!(devices::list(&own).unwrap().len(), 1);
    let mut side = Side::of(machine.clone());
    side.hear("up", is(News::Up)).await;
    let again = find(addr.port(), vec![]).await.unwrap().unwrap();
    assert_eq!((again.name.as_str(), devices::list(&own).unwrap().len()), (machine.name.as_str(), 1), "not a second time");
    assert!(!config.join("machines.json").exists(), "the list of machines is the user's");
    let by_hand = Machine { name: "mine".into(), ..machine };
    assert_eq!(find(addr.port(), vec![by_hand]).await.unwrap().unwrap().name, "mine", "one added by hand is that one");
    let moved = find(1, vec![]).await.unwrap().unwrap();
    assert_eq!((moved.address(), devices::list(&own).unwrap().len()), ("ws://127.0.0.1:1", 1), "another port is the same bridge");
}
