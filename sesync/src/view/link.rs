//! The viewer's connection to one machine's bridge, kept as long as the viewer runs: it lists the machine's sessions,
//! streams the pane that is shown, carries what is typed, and makes a lost link again by itself. It speaks the same
//! protocol as `sesync machine attach` (docs/BRIDGE.md), over one connection for everything but a picture's upload.

use super::model::Tag;
use crate::machines::attach::{log, BACKOFF, PING_EVERY, QUIET, SEND, STEADY};
use crate::machines::client::{self, Reader, Writer};
use crate::machines::paste;
use crate::machines::store::Machine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

/// How often the sessions are listed when nothing says that they changed. A change of state is told at once by
/// `agentSession.subscribeStatus`; this is for titles and for conversations that nothing runs. A list carries every
/// conversation, so it is not asked for more often over a slow line.
const LIST_EVERY: Duration = Duration::from_secs(15);

/// What the viewer asks of a link.
#[derive(Clone, Debug, PartialEq)]
pub enum Order {
    /// Stream this pane, held at this size; the one streamed before ends.
    Show { pane: String, size: (u16, u16) },
    /// The window changed: hold the pane at this size.
    Resize { pane: String, size: (u16, u16) },
    Hide,
    Send { pane: String, text: String, copy: bool },
    Call { tag: Tag, method: &'static str, params: Value },
    /// Try now, not at the end of the wait.
    Now,
}

/// What a link tells the viewer.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Up,
    List(Value),
    Screen { pane: String, event: Value },
    /// The stream of a pane ended, or could not begin.
    Ended { pane: String },
    /// What the program copied, when it did.
    Copied(Option<String>),
    Reply { tag: Tag, answer: Result<Value, String> },
    Lost,
    /// The machine no longer takes this pairing.
    Refused,
}

/// Why a connection ended.
enum Ended {
    /// The viewer is gone.
    Left,
    Lost { why: String, restarting: bool },
}

/// Keep the link to `machine` until the viewer drops its orders. `client` names this viewer to the bridge.
pub async fn keep(machine: Machine, client: String, mut orders: UnboundedReceiver<Order>, news: impl Fn(News)) {
    let mut tries = 0;
    loop {
        let mut restarting = false;
        match client::connect(&machine).await {
            Ok((writer, reader)) => {
                // What was asked while there was no link is not done now: a key sent late would act blind.
                while let Ok(order) = orders.try_recv() {
                    unanswered(&machine.name, order, &news);
                }
                news(News::Up);
                let since = Instant::now();
                let mut talk = Talk { writer, reader, client: &client, stream: None, copying: None, sizing: HashMap::new(), calls: HashMap::new(), listing: None, list_at: Instant::now() };
                let ended = talk.run(&mut orders, &news).await;
                for (_, tag) in talk.calls {
                    news(News::Reply { tag, answer: Err(gone(&machine.name)) });
                }
                match ended {
                    Ended::Left => return,
                    Ended::Lost { why, restarting: back } => {
                        log(&machine.name, &why);
                        restarting = back;
                        if back || since.elapsed() > STEADY {
                            tries = 0;
                        }
                        news(News::Lost);
                    }
                }
            }
            Err(why) if why.contains(client::REFUSED_PAIRING) => {
                log(&machine.name, &why);
                news(News::Refused);
                // Trying again changes nothing; pairing again here does, so it is looked at now and then.
                tries = BACKOFF.len();
            }
            Err(why) => {
                log(&machine.name, &why);
                news(News::Lost);
            }
        }
        let wait = match (restarting, tries) {
            (true, _) => Duration::from_millis(700),
            _ => Duration::from_secs(BACKOFF[tries.min(BACKOFF.len() - 1)]),
        };
        tries += 1;
        let until = Instant::now() + wait;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(until) => break,
                order = orders.recv() => match order {
                    None => return,
                    Some(Order::Now) => {
                        tries = 0;
                        break;
                    }
                    Some(order) => unanswered(&machine.name, order, &news),
                }
            }
        }
    }
}

fn gone(machine: &str) -> String {
    format!("{machine} does not answer")
}

fn unanswered(machine: &str, order: Order, news: &impl Fn(News)) {
    if let Order::Call { tag, .. } = order {
        news(News::Reply { tag, answer: Err(gone(machine)) });
    }
}

/// One connection while it lives.
struct Talk<'a> {
    writer: Writer,
    reader: Reader,
    client: &'a str,
    /// The request that opened the pane's stream, and the pane.
    stream: Option<(String, String)>,
    /// The request whose reply brings the copied text.
    copying: Option<String>,
    /// The panes asked to take another size, by request.
    sizing: HashMap<String, String>,
    calls: HashMap<String, Tag>,
    /// The list asked for, until it comes.
    listing: Option<String>,
    /// When the next list is due.
    list_at: Instant,
}

impl Talk<'_> {
    async fn run(&mut self, orders: &mut UnboundedReceiver<Order>, news: &impl Fn(News)) -> Ended {
        match self.talk(orders, news).await {
            Ok(ended) => ended,
            Err(why) => Ended::Lost { why, restarting: false },
        }
    }

    async fn talk(&mut self, orders: &mut UnboundedReceiver<Order>, news: &impl Fn(News)) -> Result<Ended, String> {
        let status = self.ask("agentSession.subscribeStatus", json!({})).await?;
        let mut ping = tokio::time::interval(PING_EVERY);
        loop {
            tokio::select! {
                message = self.reader.next() => match message? {
                    Some(message) if message["id"] == status.as_str() => self.list_at = Instant::now(),
                    Some(message) => self.take(message, news),
                    None => return Ok(Ended::Lost { why: "the bridge closed the connection".into(), restarting: self.reader.restarting() }),
                },
                order = orders.recv() => match order {
                    None => return Ok(Ended::Left),
                    Some(order) => self.obey(order).await?,
                },
                () = tokio::time::sleep_until(self.list_at), if self.listing.is_none() => {
                    self.listing = Some(self.ask("worktree.ps", json!({})).await?);
                    self.list_at = Instant::now() + LIST_EVERY;
                }
                _ = ping.tick() => {
                    if self.reader.quiet_for() > QUIET {
                        return Err("nothing came from the bridge".into());
                    }
                    timely(self.writer.ping()).await?;
                }
            }
        }
    }

    async fn ask(&mut self, method: &str, params: Value) -> Result<String, String> {
        timely(self.writer.request(method, params)).await
    }

    async fn obey(&mut self, order: Order) -> Result<(), String> {
        let sized = |(cols, rows): (u16, u16)| json!({ "cols": cols, "rows": rows });
        match order {
            Order::Show { pane, size } => {
                self.hide().await?;
                let params = json!({ "terminal": pane, "client": { "id": self.client }, "viewport": sized(size) });
                let id = self.ask("terminal.subscribe", params).await?;
                self.stream = Some((id, pane));
            }
            Order::Resize { pane, size } => {
                let params = json!({ "terminal": pane, "client": { "id": self.client }, "viewport": sized(size) });
                let id = self.ask("terminal.updateViewport", params).await?;
                self.sizing.insert(id, pane);
            }
            Order::Hide => self.hide().await?,
            Order::Send { pane, text, copy: true } => {
                let params = json!({ "terminal": pane, "text": text, "copy": true });
                self.copying = Some(self.ask("terminal.send", params).await?);
            }
            Order::Send { pane, text, copy: false } => {
                for piece in paste::pieces(&text) {
                    self.ask("terminal.send", json!({ "terminal": pane, "text": piece })).await?;
                }
            }
            Order::Call { tag, method, params } => {
                let id = self.ask(method, params).await?;
                self.calls.insert(id, tag);
            }
            Order::Now => {}
        }
        Ok(())
    }

    /// End the stream, which gives the pane its own size back.
    async fn hide(&mut self) -> Result<(), String> {
        if let Some((_, pane)) = self.stream.take() {
            let key = format!("{pane}:{}", self.client);
            self.ask("terminal.unsubscribe", json!({ "subscriptionId": key })).await?;
        }
        Ok(())
    }

    fn take(&mut self, message: Value, news: &impl Fn(News)) {
        let Some(id) = message["id"].as_str() else { return };
        if self.stream.as_ref().is_some_and(|(stream, _)| stream == id) {
            let refused = client::outcome(&message).is_err();
            let ended = refused || message["result"]["type"] == "end";
            let Some((_, pane)) = self.stream.clone() else { return };
            if ended {
                self.stream = None;
                // A pane that closed is gone from the next list, a moment from now.
                self.list_at = Instant::now() + Duration::from_secs(1);
                news(News::Ended { pane });
            } else {
                news(News::Screen { pane, event: message["result"].clone() });
            }
        } else if self.listing.as_deref() == Some(id) {
            self.listing = None;
            // A refusal (herdr is away for a moment) leaves the list as it is.
            if let Ok(list) = client::outcome(&message) {
                news(News::List(list));
            }
        } else if let Some(pane) = self.sizing.remove(id) {
            // Only this reply says the pane's new size. Without `applied` it keeps the one it has.
            let taken = &message["result"];
            if taken["applied"] == true {
                news(News::Screen { pane, event: json!({ "type": "size", "cols": taken["cols"], "rows": taken["rows"] }) });
            }
        } else if self.copying.as_deref() == Some(id) {
            self.copying = None;
            let text = message["result"]["send"]["copied"].as_str().map(str::to_string);
            news(News::Copied(text));
        } else if let Some(tag) = self.calls.remove(id) {
            self.list_at = Instant::now();
            news(News::Reply { tag, answer: client::outcome(&message) });
        }
    }
}

/// `what`, given up on after a while: a link on which nothing goes out is dead.
async fn timely<T>(what: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(SEND, what).await.map_err(|_| "a send did not go out".to_string())?
}
