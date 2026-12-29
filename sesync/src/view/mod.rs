//! `sesync view`: the sessions of all paired computers in one terminal window. A list of them (who needs the user
//! first), tabs, and the open one live beside it. The list folds to a narrow rail, or goes away.
//!
//! It shows sessions and nothing more: what a session is, where it runs and what its program does with a key stay with
//! the bridge of its computer (docs/BRIDGE.md), which serves the phone and `sesync machine attach` the same way. One key
//! belongs to the viewer (`input::ViewerKey`); every other key goes to the session as the bytes it was.
//!
//! `model` holds what is known and what an input does; `draw` shows it; `link` is the connection to one bridge; this
//! file is the loop between them and the terminal. Pictures of a session are not carried by the bridge yet: `pane` holds
//! rows of text, and a picture would be a layer over them.

mod cells;
mod dialog;
mod draw;
mod here;
mod input;
mod link;
#[cfg(test)]
mod link_tests;
mod memory;
mod model;
#[cfg(test)]
mod model_tests;
mod pane;

use crate::bridge::herdr;
use crate::machines::attach::{copy_here, enable_vt_input, keyboard, log, write_out, Signals};
use crate::machines::paste::{self, Pasted};
use crate::machines::store::{self, Machine};
use input::{Token, Tokens, ViewerKey};
use link::{News, Order};
use memory::Memory;
use model::{Act, App, Id, Side, NARROW};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

const USAGE: &str = "usage: sesync view [--key NAME] [--port N]

  Shows the sessions of this computer and of every computer in `sesync machine list`, in one window.
  Ctrl-Space goes to the list and back; every other key goes to the open session. In the list: type to search, arrows and
  Enter to open, Ctrl-B folds the list, Ctrl-F hides it, Ctrl-N, Ctrl-R and Ctrl-W start, rename and close a session, Tab
  goes to the next tab, Space sends Ctrl-Space itself to the session, Ctrl-D leaves.

  --key NAME   another key for the list, kept for the next start: ctrl-space, ctrl-g, ctrl-], f12, ...
  --port N     the port of this computer's own bridge (6768)";

/// How often time is looked at: the ages in the list, the end of a note, a resized window, a selection at an edge.
const TICK: Duration = Duration::from_millis(100);

/// Run `sesync view`. `config_dir` holds `machines.json`, the bridge's folder and what the viewer remembers.
pub fn run(args: &[String], config_dir: &Path) -> i32 {
    let fail = |code: i32, why: &str| {
        eprintln!("sesync view: {why}");
        code
    };
    let mut memory = memory::load(config_dir);
    let mut port = crate::bridge::DEFAULT_PORT;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--key", Some(name)) => match ViewerKey::parse(name) {
                Ok(key) => {
                    memory.key = Some(key.name);
                    if let Err(why) = memory::save(config_dir, &memory) {
                        return fail(1, &why);
                    }
                }
                Err(why) => return fail(2, &why),
            },
            ("--port", Some(n)) => match n.parse() {
                Ok(n) => port = n,
                Err(_) => return fail(2, &format!("{n} is not a port")),
            },
            ("--help" | "-h" | "help", _) => {
                println!("{USAGE}");
                return 0;
            }
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let key = match memory.key.as_deref().map(ViewerKey::parse) {
        None => ViewerKey::default(),
        Some(Ok(key)) => key,
        // A name edited by hand that is no key: the viewer still starts, with the key that is always there.
        Some(Err(why)) => {
            eprintln!("sesync view: {why}; Ctrl-Space is used");
            memory.key = None;
            ViewerKey::default()
        }
    };
    let mut machines = match store::load(&config_dir.join("machines.json")) {
        Ok(machines) => machines,
        Err(why) => return fail(1, &why),
    };
    let own = match here::machine(config_dir, port, &machines) {
        Ok(own) => own,
        Err(why) => {
            log("here", &why);
            None
        }
    };
    if let Some(own) = &own {
        machines.retain(|m| m.name != own.name);
        machines.insert(0, own.clone());
    }
    let theme = crate::app::prefs::load(config_dir).theme.unwrap_or_else(|| crate::theme::DEFAULT.to_string());
    let mut app = App::new(key, theme, machines.iter().map(|m| m.name.clone()).collect(), now_ms());
    app.here = own.map(|m| m.name);
    app.own_pane = own_pane();
    app.restore(memory.side, memory.tabs.clone(), memory.active);
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => return fail(1, &e.to_string()),
    };
    let result = runtime.block_on(async {
        let mut viewer = Viewer::start(app, machines, config_dir, memory)?;
        viewer.run().await
    });
    // The keyboard's thread still waits for a key: it ends with the process.
    runtime.shutdown_background();
    match result {
        Ok(()) => 0,
        Err(why) => fail(1, &why),
    }
}

/// The terminal id of the herdr pane this runs in, if it runs in one.
fn own_pane() -> Option<String> {
    let pane = std::env::var("HERDR_PANE_ID").ok().filter(|p| !p.is_empty())?;
    herdr::pane_info(&herdr::Socket::new(herdr::default_socket()), &pane).ok().map(|p| p.terminal_id)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// The pane a link was asked to show.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    machine: String,
    pane: String,
    size: (u16, u16),
}

struct Viewer<'a> {
    app: App,
    tokens: Tokens,
    machines: Vec<Machine>,
    orders: HashMap<String, UnboundedSender<Order>>,
    news: UnboundedReceiver<(String, News)>,
    /// Held so that `news` stays open with no machine at all: the window then only says how to pair one.
    _tell: UnboundedSender<(String, News)>,
    keys: UnboundedReceiver<Vec<u8>>,
    signals: Signals,
    shown: Option<Shown>,
    /// The stream of the pane shown ended: it is asked for again when the next list still has it.
    broken: bool,
    /// The paste under way: its session, and what was typed meanwhile, which goes in after it.
    pasting: Option<(Id, tokio::task::JoinHandle<Pasted>, Vec<Order>)>,
    config_dir: &'a Path,
    saved: Memory,
    size: (u16, u16),
    left: bool,
}

/// Restores the terminal however the viewer ends.
struct Window {
    terminal: Terminal<CrosstermBackend<std::io::Stdout>>,
    /// Every motion of the pointer is reported, not only a drag: the rail names what it rests on.
    hover: bool,
    shape: u8,
}

const DRAGS: &str = "\x1b[?1003l\x1b[?1002h\x1b[?1006h";
const HOVER: &str = "\x1b[?1002h\x1b[?1003h\x1b[?1006h";
const NO_MOUSE: &str = "\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l";

impl Window {
    fn enter() -> Result<Window, String> {
        crossterm::terminal::enable_raw_mode().map_err(|e| format!("this needs a terminal: {e}"))?;
        enable_vt_input();
        write_out("\x1b[?1049h\x1b[?2004h");
        write_out(DRAGS);
        let terminal = Terminal::new(CrosstermBackend::new(std::io::stdout())).map_err(|e| e.to_string());
        let terminal = terminal.inspect_err(|_| leave())?;
        Ok(Window { terminal, hover: false, shape: 0 })
    }

    fn draw(&mut self, app: &mut App) -> Result<(), String> {
        let hover = app.side == Side::Folded && self.terminal.size().is_ok_and(|s| s.width >= NARROW);
        if hover != self.hover {
            self.hover = hover;
            write_out(if hover { HOVER } else { DRAGS });
        }
        // One update: the cursor does not run over the screen while it is drawn.
        write_out("\x1b[?2026h");
        let mut shape = None;
        let drawn = self.terminal.draw(|frame| {
            if let Some((x, y, wanted)) = draw::draw(frame.buffer_mut(), app) {
                frame.set_cursor_position((x, y));
                shape = Some(wanted);
            }
        });
        if let Some(shape) = shape.filter(|s| *s != self.shape) {
            self.shape = shape;
            write_out(&format!("\x1b[{shape} q"));
        }
        write_out("\x1b[?2026l");
        drawn.map(|_| ()).map_err(|e| format!("cannot draw: {e}"))
    }
}

fn leave() {
    // The mouse first; then a moment, still raw, so that reports on their way are not printed at the shell's prompt.
    write_out(NO_MOUSE);
    std::thread::sleep(Duration::from_millis(60));
    write_out("\x1b[?2004l\x1b[0 q\x1b[?25h\x1b[?1049l");
    let _ = crossterm::terminal::disable_raw_mode();
}

impl Drop for Window {
    fn drop(&mut self) {
        leave();
    }
}

impl<'a> Viewer<'a> {
    fn start(app: App, machines: Vec<Machine>, config_dir: &'a Path, saved: Memory) -> Result<Viewer<'a>, String> {
        let (tell, news) = unbounded_channel();
        let host = crate::bridge::settings::hostname();
        let mut orders = HashMap::new();
        for machine in &machines {
            let (tx, rx) = unbounded_channel();
            orders.insert(machine.name.clone(), tx);
            let (tell, name) = (tell.clone(), machine.name.clone());
            // Two viewers on one computer are two viewers to a bridge.
            let client = format!("sesync-view-{host}-{}", std::process::id());
            tokio::spawn(link::keep(machine.clone(), client, rx, move |news| {
                let _ = tell.send((name.clone(), news));
            }));
        }
        let signals = Signals::watch()?;
        Ok(Viewer {
            tokens: Tokens::new(app.key.clone()),
            app,
            machines,
            orders,
            news,
            _tell: tell,
            keys: unbounded_channel().1,
            signals,
            shown: None,
            broken: false,
            pasting: None,
            config_dir,
            saved,
            size: (0, 0),
            left: false,
        })
    }

    async fn run(&mut self) -> Result<(), String> {
        let mut window = Window::enter()?;
        self.keys = keyboard();
        let mut tick = tokio::time::interval(TICK);
        let mut typed_at = tokio::time::Instant::now();
        while !self.left {
            let size = window.terminal.size().map_err(|e| e.to_string())?;
            self.size = (size.width, size.height);
            self.app.width = size.width;
            window.draw(&mut self.app)?;
            self.sync();
            self.remember();
            // Wait for something to happen, then take all that has happened before drawing again.
            loop {
                let waiting = self.tokens.waiting();
                tokio::select! {
                    Some((machine, news)) = self.news.recv() => self.hear(&machine, news),
                    bytes = self.keys.recv() => {
                        let Some(bytes) = bytes else { return Ok(()) };
                        typed_at = tokio::time::Instant::now();
                        self.app.now = now_ms();
                        let tokens = self.tokens.feed(&bytes);
                        self.typed(tokens);
                    }
                    () = tokio::time::sleep_until(typed_at + waiting.unwrap_or_default()), if waiting.is_some() => {
                        let tokens = self.tokens.flush();
                        self.typed(tokens);
                    }
                    pasted = async { (&mut self.pasting.as_mut().expect("a paste on its way").1).await }, if self.pasting.is_some() => {
                        let pasted = pasted.unwrap_or_else(|e| Pasted { send: Vec::new(), said: format!("Nothing pasted: {e}") });
                        self.pasted(pasted);
                    }
                    _ = tick.tick() => {
                        let size = window.terminal.size().map_err(|e| e.to_string())?;
                        let acts = self.app.edge();
                        let edge = self.app.selecting_at_edge();
                        self.act(acts);
                        let ticked = self.app.tick(now_ms());
                        let late = self.app.late_copy();
                        let copied = !late.is_empty();
                        self.act(late);
                        if !ticked && !edge && !copied && (size.width, size.height) == self.size {
                            continue;
                        }
                    }
                    () = self.signals.any() => return Ok(()),
                }
                if self.news.is_empty() && self.keys.is_empty() {
                    break;
                }
            }
        }
        Ok(())
    }

    fn tell(&self, machine: &str, order: Order) {
        if let Some(orders) = self.orders.get(machine) {
            let _ = orders.send(order);
        }
    }

    /// Ask for the pane that is to be shown, at the size it is shown at.
    fn sync(&mut self) {
        let area = Rect::new(0, 0, self.size.0, self.size.1);
        let want = self.app.wanted().map(|id| Shown { machine: id.machine, pane: id.pane, size: draw::session_size(&self.app, area) });
        if want == self.shown {
            return;
        }
        match (&self.shown, &want) {
            (Some(old), Some(new)) if (&old.machine, &old.pane) == (&new.machine, &new.pane) => {
                self.tell(&new.machine, Order::Resize { pane: new.pane.clone(), size: new.size });
            }
            (old, new) => {
                if let Some(old) = old.as_ref().filter(|old| new.as_ref().is_none_or(|new| new.machine != old.machine)) {
                    self.tell(&old.machine, Order::Hide);
                }
                if let Some(new) = new {
                    self.tell(&new.machine, Order::Show { pane: new.pane.clone(), size: new.size });
                }
                self.broken = false;
            }
        }
        self.shown = want;
    }

    /// Save what the next start begins with, when it changed.
    fn remember(&mut self) {
        let now = Memory {
            key: self.saved.key.clone(),
            side: self.app.side,
            tabs: self.app.tabs.iter().map(|t| (t.id.clone(), t.title.clone())).collect(),
            active: self.app.active,
        };
        if now != self.saved {
            if let Err(why) = memory::save(self.config_dir, &now) {
                log("here", &why);
            }
            self.saved = now;
        }
    }

    fn hear(&mut self, machine: &str, news: News) {
        self.app.now = now_ms();
        let shown_here = self.shown.as_ref().is_some_and(|s| s.machine == machine);
        match news {
            News::Up => {
                self.app.connected(machine);
                if shown_here {
                    self.shown = None;
                }
            }
            News::Lost => {
                self.app.lost(machine);
                if shown_here {
                    self.shown = None;
                }
            }
            News::Refused => {
                self.app.refused(machine);
                if shown_here {
                    self.shown = None;
                }
            }
            News::List(list) => {
                self.app.listed(machine, &list);
                if shown_here && self.broken {
                    self.shown = None;
                }
            }
            News::Screen { pane, event } => {
                if let Some(id) = self.app.tab_of(machine, &pane) {
                    self.app.screen(&id, &event);
                }
            }
            News::Ended { pane } => {
                if self.shown.as_ref().is_some_and(|s| s.machine == machine && s.pane == pane) {
                    self.broken = true;
                }
            }
            News::Copied(text) => {
                let acts = self.app.copied(text.as_deref());
                self.act(acts);
            }
            News::Reply { tag, answer } => {
                let acts = self.app.reply(tag, answer);
                self.act(acts);
            }
        }
    }

    fn typed(&mut self, tokens: Vec<Token>) {
        for token in tokens {
            let acts = match token {
                Token::Viewer => {
                    self.app.viewer_key();
                    Vec::new()
                }
                Token::Mouse { button, x, y, down } => {
                    let cell = |n: u32| u16::try_from(n.saturating_sub(1)).unwrap_or(u16::MAX);
                    self.app.mouse(button, cell(x), cell(y), down, Instant::now())
                }
                Token::Paste => self.app.paste(),
                Token::Pasted(bytes) => self.app.pasted(bytes),
                Token::Keys(bytes) => self.app.keys(bytes),
            };
            self.act(acts);
        }
    }

    fn act(&mut self, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::Send { id, text, copy } => {
                    let order = Order::Send { pane: id.pane.clone(), text, copy };
                    match &mut self.pasting {
                        Some((into, _, after)) if *into == id => after.push(order),
                        _ => self.tell(&id.machine, order),
                    }
                }
                Act::Paste(id) => {
                    let machine = self.machines.iter().find(|m| m.name == id.machine).cloned();
                    if let (Some(machine), None) = (machine, &self.pasting) {
                        let task = tokio::spawn(paste::paste(machine, id.worktree.clone()));
                        self.pasting = Some((id, task, Vec::new()));
                    }
                }
                Act::Call { machine, tag, method, params } => self.tell(&machine, Order::Call { tag, method, params }),
                Act::Copy(text) => copy_here(&text),
                Act::Retry => {
                    let away: Vec<String> = self.app.machines.iter().map(|m| m.name.clone()).filter(|m| !self.app.live(m)).collect();
                    away.iter().for_each(|m| self.tell(m, Order::Now));
                }
                Act::Quit => self.left = true,
            }
        }
    }

    /// The clipboard has been read, and a picture brought over.
    fn pasted(&mut self, pasted: Pasted) {
        let Some((id, _, after)) = self.pasting.take() else { return };
        for text in pasted.send {
            self.tell(&id.machine, Order::Send { pane: id.pane.clone(), text, copy: false });
        }
        for order in after {
            self.tell(&id.machine, order);
        }
        self.app.say(pasted.said);
    }
}
