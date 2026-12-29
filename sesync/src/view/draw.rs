//! What the viewer draws. It takes one line for the tabs and, beside the session, the list or its rail; the session gets
//! the rest, without a frame, in the terminal's own colours.

use super::dialog::Dialog;
use super::model::{App, Focus, Hit, Id, Link, Machine, Session, Side, State, NARROW};
use crate::theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Widget};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The rail: a space, the state's sign, a space, two letters, a space.
const RAIL: u16 = 6;
/// The rail's rows above its sessions: », an empty one, how many need the user, an empty one.
const RAIL_HEAD: u16 = 4;

/// The theme of sesync, with a colour for each state and hints dark enough to read.
struct Look {
    bg: Color,
    text: Color,
    dim: Color,
    faint: Color,
    accent: Color,
    bar: Color,
    raised: Color,
    needs: Color,
    done: Color,
    bad: Color,
}

/// `a` with `part` tenths of `b`.
fn mix(a: Color, b: Color, part: u16) -> Color {
    match (a, b) {
        (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => {
            let m = |a: u8, b: u8| ((u16::from(a) * (10 - part) + u16::from(b) * part) / 10) as u8;
            Color::Rgb(m(ar, br), m(ag, bg), m(ab, bb))
        }
        _ => a,
    }
}

fn look(name: &str) -> Look {
    let t = theme::by(name);
    let light = matches!(t.bg, Color::Rgb(r, g, b) if u32::from(r) + u32::from(g) + u32::from(b) > 384);
    let c = |r, g, b| Color::Rgb(r, g, b);
    let gruvbox = name.contains("gruvbox");
    let (dim, faint, raised, done) = match (gruvbox, light) {
        (true, false) => (c(0xBD, 0xAE, 0x93), c(0x66, 0x5C, 0x54), c(0x50, 0x49, 0x45), c(0xB8, 0xBB, 0x26)),
        (true, true) => (c(0x66, 0x5C, 0x54), c(0xBD, 0xAE, 0x93), c(0xD5, 0xC4, 0xA1), c(0x79, 0x74, 0x0E)),
        (_, true) => (mix(t.text, t.bg, 3), mix(t.text, t.bg, 7), mix(t.bar, t.accent, 2), c(0x13, 0x75, 0x38)),
        _ => (mix(t.text, t.bg, 3), mix(t.text, t.bg, 7), mix(t.bar, t.accent, 2), c(0x7F, 0xC8, 0x7F)),
    };
    let bar = if name == "textual (light)" { c(0xF1, 0xF2, 0xF4) } else { t.bar };
    Look { bg: t.bg, text: t.text, dim, faint, accent: t.accent, bar, raised, needs: t.warn, done, bad: t.error }
}

impl Look {
    fn state(&self, s: State) -> (&'static str, &'static str, Color) {
        match s {
            State::Needs => ("!", "needs you", self.needs),
            State::Working => ("●", "working", self.accent),
            State::Done => ("✓", "done", self.done),
            State::Idle => ("○", "idle", self.dim),
            State::Offline => ("×", "not reachable", self.dim),
            State::Closed => ("·", "not running", self.dim),
        }
    }
}

/// `text` in at most `width` cells, the rest an ellipsis.
fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > width {
            break;
        }
        out.push(c);
    }
    if width > 0 {
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

fn pad(text: &str, width: usize) -> String {
    let text = cut(text, width);
    let gap = width.saturating_sub(text.width());
    text + &" ".repeat(gap)
}

/// Text at both ends of a line; the left one gives way.
fn ends(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let taken: usize = right.iter().map(|s| s.content.width()).sum();
    let mut room = width.saturating_sub(taken + 1);
    let mut out = Vec::new();
    for s in left {
        let t = cut(&s.content, room);
        room -= t.width().min(room);
        out.push(Span::styled(t, s.style));
    }
    out.push(Span::raw(" ".repeat(room + 1)));
    out.extend(right);
    Line::from(out)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The parts of the window.
struct Parts {
    /// The list or its rail, beside the session.
    side: Option<Rect>,
    tabs: Rect,
    body: Rect,
}

fn parts(app: &App, area: Rect) -> Parts {
    let w = match app.side {
        _ if area.width < NARROW => 0,
        Side::Open => list_width(area),
        Side::Folded => RAIL,
        Side::Hidden => 0,
    };
    let right = Rect::new(area.x + w, area.y, area.width - w, area.height);
    let air = u16::from(w > 0);
    Parts {
        side: (w > 0).then(|| Rect::new(area.x, area.y, w, area.height)),
        tabs: Rect { height: 1.min(area.height), ..right },
        // A column of air, so that the session's text does not touch the list.
        body: Rect { x: right.x + air, y: right.y + 1.min(area.height), width: right.width - air, height: area.height.saturating_sub(1) },
    }
}

fn list_width(area: Rect) -> u16 {
    (area.width / 5).clamp(30, 36).min(area.width)
}

/// The size the open session gets in a window of `area`.
pub fn session_size(app: &App, area: Rect) -> (u16, u16) {
    let body = parts(app, area).body;
    (body.width.max(1), body.height.max(1))
}

/// The terminal's cursor: its place and shape. None hides it.
pub type Caret = Option<(u16, u16, u8)>;

pub fn draw(buf: &mut Buffer, app: &mut App) -> Caret {
    let l = look(&app.theme);
    let area = buf.area;
    app.width = area.width;
    app.hits.clear();
    if area.width < 12 || area.height < 4 {
        app.body = Rect::default();
        buf.set_string(area.x, area.y, cut("too small", area.width.into()), Style::default());
        return None;
    }
    let p = parts(app, area);
    app.body = p.body;
    let mut caret = body(buf, app, &l, p.body);
    tabs(buf, app, &l, p.tabs);
    let keys = app.focus == Focus::List;
    match p.side {
        Some(r) if app.side == Side::Folded => rail(buf, app, &l, r),
        Some(r) => list(buf, app, &l, r),
        // No room beside the session, or the list is away: it comes over it while it has the keys.
        None if keys && area.width < NARROW => list(buf, app, &l, area),
        None if keys => list(buf, app, &l, Rect { width: list_width(area), ..area }),
        None => {}
    }
    if keys {
        caret = None;
    }
    if let Focus::Dialog(d) = &app.focus {
        let shown = d.clone();
        caret = dialog(buf, app, &l, area, &shown);
    }
    note(buf, app, &l, p.body);
    // One title or one program must not garble the rest of the screen (AGENTS.md, invariant 21).
    scrub(buf, app.body);
    caret
}

/// Glyphs whose width terminals disagree on, out of what the viewer itself draws; its own ✓ has one width everywhere. The
/// session's own cells stay as its program drew them, as in any terminal.
fn scrub(buf: &mut Buffer, body: Rect) {
    for y in buf.area.top()..buf.area.bottom() {
        for x in buf.area.left()..buf.area.right() {
            if body.contains((x, y).into()) {
                continue;
            }
            let cell = &mut buf[(x, y)];
            if cell.symbol() != "✓" && cell.symbol().chars().any(crate::session_cols::is_unsafe_glyph) {
                cell.set_symbol(" ");
            }
        }
    }
}

// ---------------------------------------------------------------- the list

fn away(app: &App) -> Vec<Machine> {
    app.machines.iter().filter(|m| app.away(&m.name)).cloned().collect()
}

/// A machine that does not answer: its sign, a word, and since when.
fn link_words(app: &App, m: &Machine) -> (&'static str, &'static str, String) {
    let ago = |since: f64| match app.age(since).as_str() {
        "now" => "a moment".to_string(),
        age => age.to_string(),
    };
    match m.link {
        Link::Live => ("", "", String::new()),
        Link::Refused => ("×", "pair it again", "it forgot this computer".into()),
        Link::Lost { since, before: true } if app.offline(m) => ("×", "offline", format!("last seen {} ago", ago(since))),
        Link::Lost { before: false, .. } if app.offline(m) => ("×", "offline", "no answer yet".into()),
        Link::Lost { since, before: true } => ("◌", "connecting again", format!("for {}", ago(since))),
        Link::Lost { .. } => ("◌", "connecting", String::new()),
    }
}

fn list(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect) {
    let keys = app.focus == Focus::List;
    let base = Style::default().bg(l.bar).fg(l.text);
    Clear.render(r, buf);
    buf.set_style(r, base);
    // What is under the list is not hit through it.
    app.hits.push((r, Hit::Panel));
    let w = usize::from(r.width);
    let put = |buf: &mut Buffer, y: u16, line: Line| {
        if y < r.bottom() {
            buf.set_line(r.x, y, &line, r.width);
        }
    };
    let (running, needs) = (app.running(), app.needs());
    let mut right = vec![if needs > 0 {
        Span::styled(format!("{} you ", plural(needs, "needs", "need")), Style::default().fg(l.needs).bold())
    } else if !app.machines.iter().any(|m| m.listed) {
        Span::raw("")
    } else {
        Span::styled(format!("{} ", plural(running, "session", "sessions")), Style::default().fg(l.dim))
    }];
    if app.width >= NARROW && app.side != Side::Hidden {
        right.push(Span::styled(" « ", Style::default().fg(l.text).bold()));
        app.hits.push((Rect::new(r.right() - 4, r.y, 4, 1), Hit::Fold));
    }
    put(buf, r.y, ends(vec![Span::styled(" sesync", Style::default().bold())], right, w));
    let field = Rect::new(r.x + 1, r.y + 2, r.width.saturating_sub(2), 1);
    let all = app.sessions.len();
    if all > 0 && field.y < r.bottom() {
        buf.set_style(field, Style::default().bg(l.bg));
        let caret = Span::styled("▏", Style::default().fg(l.accent));
        let line = if !app.query.is_empty() {
            // The end of a long search is what is being typed.
            let room = usize::from(field.width).saturating_sub(3);
            let skip = app.query.chars().count().saturating_sub(room);
            Line::from(vec![Span::raw(format!(" {}", app.query.chars().skip(skip).collect::<String>())), caret])
        } else if keys {
            Line::from(vec![Span::raw(" "), caret, Span::styled(cut("type to search, old ones too", w - 5), Style::default().fg(l.dim))])
        } else {
            Line::from(Span::styled(format!(" search {}", plural(all, "session", "sessions")), Style::default().fg(l.dim)))
        };
        buf.set_line(field.x, field.y, &line, field.width);
        if !keys {
            app.hits.push((field, Hit::List));
        }
    }
    let lost = away(app);
    let key_rows: u16 = if keys { 3 } else { 2 };
    let foot = key_rows + lost.len() as u16 * 2 + u16::from(!lost.is_empty());
    let top = r.y + 4;
    let bottom = r.bottom().saturating_sub(foot + 1);
    if bottom > top {
        rows(buf, app, l, Rect::new(r.x, top, r.width, bottom - top), keys);
    }
    let mut y = r.bottom().saturating_sub(foot).max(top + 1);
    if y <= r.bottom() {
        buf.set_string(r.x + 1, y - 1, "─".repeat(w - 2), Style::default().fg(l.faint));
    }
    for m in &lost {
        let (sign, word, since) = link_words(app, m);
        let colour = if sign == "×" { l.bad } else { l.needs };
        put(
            buf,
            y,
            ends(
                vec![Span::styled(format!(" {sign} "), Style::default().fg(colour).bold()), Span::styled(m.name.clone(), Style::default().bold())],
                vec![Span::styled(format!("{word} "), Style::default().fg(colour))],
                w,
            ),
        );
        put(buf, y + 1, Line::from(Span::styled(cut(&format!("   {since}"), w - 1), Style::default().fg(l.dim))));
        y += 2;
    }
    y += u16::from(!lost.is_empty());
    let key = |k: &str| Span::styled(k.to_string(), Style::default().fg(l.text).bold());
    let word = |t: String| Span::styled(t, Style::default().fg(l.dim));
    if keys {
        put(buf, y, Line::from(vec![Span::raw(" "), key("Enter"), word(" open  ".into()), key("Esc"), word(" back".into())]));
        let (commands, more) = match (app.width < NARROW, w > 32) {
            // Nothing to fold or hide there: the list and the session take turns.
            (true, _) => (" ^N new  ^R name  ^W close", " ^D leave sesync"),
            (_, true) => (" ^N new ^R name ^W close ^B fold", " ^F no list  ^D leave sesync"),
            _ => (" ^N new ^W close ^B fold", " ^F no list  ^D leave"),
        };
        put(buf, y + 1, Line::from(word(cut(commands, w - 1))));
        put(buf, y + 2, Line::from(word(cut(more, w - 1))));
    } else {
        put(buf, y, Line::from(vec![Span::raw(" "), key(&app.key.shown()), word(" list and keys".into())]));
        put(buf, y + 1, Line::from(word(" or click, or tap".into())));
    }
}

enum Row {
    Head(State, usize),
    Title(usize),
    Under(usize),
    Gap,
}

fn rows(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect, keys: bool) {
    let order: Vec<Session> = app.order().into_iter().cloned().collect();
    let shown_state = |s: &Session| if s.state == State::Closed { State::Closed } else { app.state(s) };
    let w = usize::from(r.width);
    if order.is_empty() {
        let listed = app.machines.iter().any(|m| m.listed);
        let text = match (app.query.is_empty(), listed) {
            (false, _) => "Nothing fits. Backspace widens.",
            (true, true) => "Nothing runs. ^N starts one.",
            (true, false) => "",
        };
        buf.set_string(r.x + 1, r.y, cut(text, w - 1), Style::default().fg(l.dim));
        return;
    }
    let mut groups: Vec<State> = order.iter().map(shown_state).collect();
    groups.dedup();
    // Two lines a session while they all fit, else one.
    let two = order.len() * 2 + groups.len() * 2 <= usize::from(r.height);
    let mut all = Vec::new();
    let mut last = None;
    for (n, s) in order.iter().enumerate() {
        let st = shown_state(s);
        if last != Some(st) {
            if last.is_some() {
                all.push(Row::Gap);
            }
            all.push(Row::Head(st, order.iter().filter(|o| shown_state(o) == st).count()));
            last = Some(st);
        }
        all.push(Row::Title(n));
        if two {
            all.push(Row::Under(n));
        }
    }
    let h = usize::from(r.height);
    let more = all.len() > h;
    let view = if more { h.saturating_sub(1) } else { h };
    let furthest = all.len().saturating_sub(view);
    let top = if keys {
        // The highlight stays in view, with a row after it.
        let at = all.iter().position(|x| matches!(x, Row::Title(n) if Some(&order[*n].id) == app.cursor.as_ref())).unwrap_or(0);
        (at + 3).saturating_sub(view).min(furthest)
    } else {
        app.list_top.min(furthest)
    };
    let open = app.tab().map(|t| t.id.clone());
    let mut hits = Vec::new();
    for (k, row) in all.iter().skip(top).take(view).enumerate() {
        let y = r.y + k as u16;
        let line = Rect::new(r.x, y, r.width, 1);
        match row {
            Row::Gap => {}
            Row::Head(st, n) => {
                let (_, word, colour) = l.state(*st);
                let mut word = word.to_string();
                word[..1].make_ascii_uppercase();
                let colour = if *st == State::Needs { colour } else { l.dim };
                let left = vec![Span::styled(format!(" {word}"), Style::default().fg(colour).bold())];
                buf.set_line(r.x, y, &ends(left, vec![Span::styled(format!("{n} "), Style::default().fg(l.dim))], w), r.width);
            }
            Row::Title(n) | Row::Under(n) => {
                let s = &order[*n];
                let state = shown_state(s);
                let (sign, _, colour) = l.state(state);
                let here = keys && app.cursor.as_ref() == Some(&s.id);
                let open = open.as_ref() == Some(&s.id);
                let bg = if here { l.accent } else if open { l.raised } else { l.bar };
                let (ink, soft) = if here { (l.bg, l.bg) } else { (l.text, l.dim) };
                buf.set_style(line, Style::default().bg(bg));
                hits.push((line, Hit::Session(s.id.clone())));
                if let Row::Title(_) = row {
                    let faded = matches!(state, State::Offline | State::Closed);
                    let mut t = Style::default().fg(if faded { soft } else { ink });
                    if open || state == State::Needs {
                        t = t.add_modifier(Modifier::BOLD);
                    }
                    let left = vec![
                        Span::styled(format!(" {sign} "), Style::default().fg(if here { l.bg } else { colour }).bold()),
                        Span::styled(s.title.clone(), t),
                    ];
                    let right = vec![Span::styled(format!("{} ", app.age(s.since)), Style::default().fg(soft))];
                    buf.set_line(r.x, y, &ends(left, right, w), r.width);
                } else {
                    buf.set_line(r.x, y, &Line::from(Span::styled(cut(&format!("   {}", under(app, s)), w - 1), Style::default().fg(soft))), r.width);
                }
            }
        }
    }
    if more {
        let titles = |rows: &[Row]| rows.iter().filter(|x| matches!(x, Row::Title(_))).count();
        let text = match (titles(&all[..top]), titles(&all[(top + view).min(all.len())..])) {
            (0, b) => format!(" ↓ {b} more"),
            (a, 0) => format!(" ↑ {a} more"),
            (a, b) => format!(" ↑ {a} above   ↓ {b} more"),
        };
        buf.set_string(r.x, r.bottom() - 1, cut(&text, w), Style::default().fg(l.dim));
    }
    app.list_top = top;
    app.hits.extend(hits);
}

/// The second line of a session: its program, its project, and its computer when it is not this one.
fn under(app: &App, s: &Session) -> String {
    let mut parts = vec![s.harness.clone()];
    if !s.project.is_empty() {
        parts.push(s.project.clone());
    }
    if app.here.as_deref() != Some(&s.id.machine) && (app.machines.len() > 1 || app.here.is_some()) {
        parts.push(format!("on {}", s.id.machine));
    }
    parts.join(" · ")
}

// ---------------------------------------------------------------- the rail

/// The rail's rows: a session, or a gap between two states. Sessions that cannot be opened are only counted, below.
fn rail_rows(app: &App) -> Vec<Option<Session>> {
    let query_is_for_the_list = app.query.is_empty();
    let mut out = Vec::new();
    let mut last = None;
    for s in app.order().into_iter().filter(|_| query_is_for_the_list) {
        let st = app.state(s);
        if st == State::Offline {
            continue;
        }
        if last.is_some_and(|l| l != st) {
            out.push(None);
        }
        last = Some(st);
        out.push(Some(s.clone()));
    }
    out
}

/// The folded list: how many need the user, then a sign and two letters for each session that runs.
fn rail(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect) {
    let keys = app.focus == Focus::List;
    Clear.render(r, buf);
    buf.set_style(r, Style::default().bg(l.bar).fg(l.text));
    app.hits.push((r, Hit::Panel));
    if keys && !app.query.is_empty() {
        // Typing needs words: the whole list, over the session, which keeps its size.
        list(buf, app, l, Rect { width: list_width(buf.area), ..r });
        return;
    }
    buf.set_string(r.x + 1, r.y, "»", Style::default().fg(l.text).bold());
    app.hits.push((Rect { height: 1, ..r }, Hit::Fold));
    let needs = app.needs();
    if needs > 0 {
        buf.set_string(r.x + 1, r.y + 2, format!("{needs}!"), Style::default().fg(l.needs).bold());
        app.hits.push((Rect { y: r.y + 2, height: 1, ..r }, Hit::List));
    }
    let lost = away(app);
    let off = app.sessions.iter().filter(|s| s.state != State::Closed && app.state(s) == State::Offline).count();
    let rows = rail_rows(app);
    let room = usize::from(r.height.saturating_sub(RAIL_HEAD + 1 + if lost.is_empty() { 0 } else { 2 }));
    let furthest = rows.len().saturating_sub(room);
    let at = |id: Option<&Id>| rows.iter().position(|x| x.as_ref().map(|s| &s.id) == id && id.is_some());
    let top = if keys { (at(app.cursor.as_ref()).unwrap_or(0) + 2).saturating_sub(room) } else { app.list_top }.min(furthest);
    app.list_top = top;
    let open = app.tab().map(|t| t.id.clone());
    let rested = app.pointer.filter(|&(x, _)| x < r.right() && !keys).map(|(_, y)| y);
    let mut fly = None;
    for (k, row) in rows.iter().skip(top).take(room).enumerate() {
        let Some(s) = row else { continue };
        let y = r.y + RAIL_HEAD + k as u16;
        let line = Rect::new(r.x, y, r.width, 1);
        let state = app.state(s);
        let (sign, _, colour) = l.state(state);
        let here = keys && app.cursor.as_ref() == Some(&s.id);
        let open = open.as_ref() == Some(&s.id);
        let loud = open || state == State::Needs;
        let bg = if here { l.accent } else if open { l.raised } else { l.bar };
        let mut ink = Style::default().fg(if here { l.bg } else if loud { l.text } else { l.dim });
        if loud {
            ink = ink.add_modifier(Modifier::BOLD);
        }
        buf.set_style(line, Style::default().bg(bg));
        let sign = Span::styled(format!(" {sign} "), Style::default().fg(if here { l.bg } else { colour }).bold());
        buf.set_line(r.x, y, &Line::from(vec![sign, Span::styled(app.letters(&s.id).to_string(), ink)]), r.width);
        app.hits.push((line, Hit::Session(s.id.clone())));
        if here || rested == Some(y) {
            fly = Some((s.clone(), y));
        }
    }
    let below = rows[(top + room).min(rows.len())..].iter().flatten().count();
    let below_at = r.y + RAIL_HEAD + room as u16;
    if below > 0 && below_at < r.bottom() {
        buf.set_string(r.x + 1, below_at, format!("↓ {below}"), Style::default().fg(l.dim));
    }
    let sign = lost.iter().map(|m| link_words(app, m).0).max().unwrap_or("");
    let lost_at = r.bottom() - 1;
    if !lost.is_empty() {
        let colour = if lost.iter().any(|m| link_words(app, m).0 == "×") { l.bad } else { l.needs };
        buf.set_string(r.x + 1, lost_at, format!("{sign} {}", if off > 0 { off } else { lost.len() }), Style::default().fg(colour).bold());
    }
    if let Some((s, y)) = fly {
        flag(buf, app, l, &s, r.right(), y, keys);
        return;
    }
    // The counts and the sign say what they are when the pointer rests on them.
    let words = match rested {
        Some(y) if y == r.y => " » opens the list ".to_string(),
        Some(y) if y == r.y + 2 && needs > 0 => format!(" {} you ", plural(needs, "needs", "need")),
        Some(y) if y == below_at && below > 0 => format!(" {below} more: turn the wheel "),
        Some(y) if y == lost_at && !lost.is_empty() => {
            let names: Vec<String> = lost.iter().map(|m| format!("{}: {}", m.name, link_words(app, m).1)).collect();
            format!(" {}{} ", names.join(", "), if off > 0 { format!(" · {}", plural(off, "session", "sessions")) } else { String::new() })
        }
        _ => return,
    };
    if let Some(y) = rested {
        let room = usize::from(buf.area.right().saturating_sub(r.right()));
        buf.set_string(r.right(), y, cut(&words, room), Style::default().bg(l.raised).fg(l.text).bold());
    }
}

/// The full title of one session beside the rail, over the open session's text.
fn flag(buf: &mut Buffer, app: &App, l: &Look, s: &Session, x: u16, y: u16, keys: bool) {
    let (_, word, colour) = l.state(app.state(s));
    let title = format!(" {} ", s.title);
    let age = app.age(s.since);
    let state = if age.is_empty() { format!(" {word} ") } else { format!(" {word} · {age} ") };
    let rest = format!("  {} ", under(app, s));
    let hint = " Enter opens · type to search · ^B unfolds ";
    let mut w = title.width().max(state.width() + rest.width());
    if keys {
        w = w.max(hint.width());
    }
    let w = (w as u16).min(buf.area.right().saturating_sub(x));
    let h = 2 + u16::from(keys);
    let y = y.min(buf.area.bottom().saturating_sub(h));
    let r = Rect::new(x, y, w, h).intersection(buf.area);
    Clear.render(r, buf);
    buf.set_style(r, Style::default().bg(l.raised).fg(l.text));
    buf.set_line(x, y, &Line::from(Span::styled(cut(&title, w.into()), Style::default().bold())), w);
    buf.set_line(x, y + 1, &Line::from(vec![Span::styled(state, Style::default().fg(colour)), Span::styled(rest, Style::default().fg(l.dim))]), w);
    if keys {
        buf.set_line(x, y + 2, &Line::from(Span::styled(hint, Style::default().fg(l.dim))), w);
    }
}

// ---------------------------------------------------------------- the line of tabs

fn tabs(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect) {
    buf.set_style(r, Style::default().bg(l.bar).fg(l.dim));
    let narrow = app.width < NARROW;
    let list_there = !narrow && app.side != Side::Hidden;
    let needs = app.needs();
    let mut x = r.x;
    if !list_there {
        let mut t = vec![Span::styled(if narrow { " ≡ " } else { " ≡ sessions " }, Style::default().fg(l.text).bold())];
        if needs > 0 {
            let text = if narrow { format!("{needs}! ") } else { format!("{} you ", plural(needs, "needs", "need")) };
            t.push(Span::styled(text, Style::default().fg(l.needs).bold()));
        }
        t.push(Span::styled("│", Style::default().fg(l.faint)));
        let line = Line::from(t);
        let w = (line.width() as u16).min(r.width);
        buf.set_line(x, r.y, &line, w);
        app.hits.push((Rect::new(x, r.y, w, 1), Hit::List));
        x += w;
    }
    let count = app.tabs.len();
    if narrow {
        one_tab(buf, app, l, r, x);
        return;
    }
    let hint = if list_there && app.side == Side::Open { String::new() } else { format!("{} sessions ", app.key.shown()) };
    let room = usize::from(r.right() - x).saturating_sub(hint.width() + 5);
    let shown_hint = |buf: &mut Buffer| {
        let w = hint.width() as u16;
        if w > 0 && w < r.width {
            buf.set_string(r.right() - w, r.y, &hint, Style::default().fg(l.dim));
        }
    };
    if count == 0 {
        buf.set_string(x, r.y, " + new session", Style::default().fg(l.text).bold());
        app.hits.push((Rect::new(x, r.y, 15.min(r.right() - x), 1), Hit::New));
        shown_hint(buf);
        return;
    }
    let each = (room / count).clamp(16, 30).min(room.max(1));
    let fit = (room / each.max(1)).max(1);
    let first = app.active.saturating_sub(fit - 1).min(count.saturating_sub(fit));
    if first > 0 {
        buf.set_string(x, r.y, format!("‹{first}"), Style::default().fg(l.dim));
        app.hits.push((Rect::new(x, r.y, 2, 1), Hit::Tab(first - 1)));
        x += 2;
    }
    for t in first..(first + fit).min(count) {
        let tab = &app.tabs[t];
        let (sign, _, colour) = l.state(app.tab_state(tab));
        let on = t == app.active;
        let slot = Rect::new(x, r.y, each as u16, 1).intersection(r);
        let name = pad(&tab.title, each.saturating_sub(if on { 6 } else { 4 }));
        let style = if on { Style::default().fg(l.text).bold() } else { Style::default().fg(l.dim) };
        let mut spans = vec![Span::styled(format!(" {sign} "), Style::default().fg(colour).bold()), Span::styled(name, style)];
        app.hits.push((slot, Hit::Tab(t)));
        if on {
            spans.push(Span::styled(" × ", Style::default().fg(l.dim)));
            app.hits.push((Rect::new(slot.right().saturating_sub(3), r.y, 3, 1), Hit::CloseTab(t)));
        } else {
            spans.push(Span::styled("│", Style::default().fg(l.faint)));
        }
        buf.set_style(slot, Style::default().bg(if on { Color::Reset } else { l.bar }));
        buf.set_line(x, r.y, &Line::from(spans), slot.width);
        x += each as u16;
    }
    let over = count.saturating_sub(first + fit);
    if over > 0 {
        buf.set_string(x, r.y, format!("{over}›"), Style::default().fg(l.dim));
        app.hits.push((Rect::new(x, r.y, 2, 1), Hit::Tab(first + fit)));
        x += 2;
    }
    if x + 3 <= r.right() {
        buf.set_string(x + 1, r.y, "+", Style::default().fg(l.text).bold());
        app.hits.push((Rect::new(x, r.y, 3, 1), Hit::New));
    }
    shown_hint(buf);
}

/// On a narrow window: one tab at a time, and where it stands among the others.
fn one_tab(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect, x: u16) {
    let count = app.tabs.len();
    let w = r.right().saturating_sub(x);
    let Some(tab) = app.tab() else {
        buf.set_string(x, r.y, cut(" + new session", w.into()), Style::default().fg(l.text).bold());
        app.hits.push((Rect::new(x, r.y, w, 1), Hit::New));
        return;
    };
    let (sign, _, colour) = l.state(app.tab_state(tab));
    let left = vec![
        Span::styled(format!(" {sign} "), Style::default().fg(colour).bold()),
        Span::styled(tab.title.clone(), Style::default().fg(l.text).bold()),
    ];
    let mut right = Vec::new();
    if count > 1 {
        right.push(Span::styled(format!("{}/{count} ", app.active + 1), Style::default().fg(l.dim)));
        right.push(Span::styled("› ", Style::default().fg(l.text).bold()));
        app.hits.push((Rect::new(r.right().saturating_sub(6), r.y, 6.min(w), 1), Hit::Tab((app.active + 1) % count)));
    }
    buf.set_line(x, r.y, &ends(left, right, w.into()), w);
}

// ---------------------------------------------------------------- the session

fn body(buf: &mut Buffer, app: &mut App, l: &Look, r: Rect) -> Caret {
    let Some(tab) = app.tab().cloned() else {
        empty(buf, app, l, r);
        return None;
    };
    let away = app.away(&tab.id.machine);
    let mut caret = None;
    let mut first = true;
    let mut back = None;
    let mut cut_columns = None;
    if let Some(pane) = app.panes.get_mut(&tab.id).filter(|p| !p.is_empty()) {
        first = false;
        let rows = pane.view(r.width, r.height);
        for (n, row) in rows.iter().enumerate() {
            let y = r.y + n as u16;
            let mut x = 0u16;
            for cell in &row.cells {
                if x + cell.width > r.width {
                    break;
                }
                let mut style = cell.style;
                if pane.is_selected(row, x.into()) {
                    style = Style::default().bg(l.accent).fg(l.bg);
                }
                let out = &mut buf[(r.x + x, y)];
                out.set_symbol(&cell.text).set_style(style);
                if cell.width == 2 {
                    buf[(r.x + x + 1, y)].reset();
                }
                x += cell.width;
            }
        }
        if pane.scrolled_back() {
            back = Some(pane.unseen);
        }
        cut_columns = pane.cut(r.width);
        caret = pane.caret(r.width, r.height).map(|(x, y, shape)| (r.x + x, r.y + y, shape));
    }
    if first && !away {
        let text = if tab.id.pane.is_empty() { "" } else { "Opening…" };
        buf.set_string(r.x + 1, r.y + r.height / 3, cut(text, r.width.saturating_sub(2).into()), Style::default().fg(l.dim));
    }
    if let Some(n) = back {
        let text = match n {
            0 => " ↓ to the end ".to_string(),
            n => format!(" ↓ {} ", plural(n, "new line", "new lines")),
        };
        let at = corner(buf, r, &text, 2, Style::default().bg(l.accent).fg(l.bg).bold());
        app.hits.push((at, Hit::Bottom));
    } else if let (Some(n), false) = (cut_columns, away) {
        // Another window has the session at its size: typing takes it back.
        corner(buf, r, &format!(" {} wider than this window · type to fit it ", plural(n, "column", "columns")), 2, Style::default().bg(l.raised).fg(l.text));
    }
    if away {
        caret = None;
        lost(buf, app, l, r, &tab.id.machine, first);
    }
    caret
}

/// `text` near the bottom right of `r`, `up` rows from its end; where it was drawn.
fn corner(buf: &mut Buffer, r: Rect, text: &str, up: u16, style: Style) -> Rect {
    let text = cut(text, r.width.into());
    let w = text.width() as u16;
    let at = Rect::new(r.right().saturating_sub(w + 2).max(r.x), r.bottom().saturating_sub(up).max(r.y), w, 1);
    buf.set_string(at.x, at.y, &text, style);
    at
}

/// The open session's computer does not answer: the last screen stays readable, but plainly not live.
fn lost(buf: &mut Buffer, app: &App, l: &Look, r: Rect, machine: &str, nothing: bool) {
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let cell = &mut buf[(x, y)];
            cell.set_fg(l.dim);
            cell.modifier.remove(Modifier::BOLD | Modifier::REVERSED);
        }
    }
    let Some(m) = app.machine(machine) else { return };
    let (sign, _, since) = link_words(app, m);
    let (colour, head) = match m.link {
        Link::Refused => (l.bad, format!(" × {machine} does not know this computer any more ")),
        _ if sign == "×" => (l.bad, format!(" × {machine} is offline ")),
        Link::Lost { before: false, .. } => (l.needs, format!(" ◌ connecting to {machine} ")),
        _ => (l.needs, format!(" ◌ connecting to {machine} again ")),
    };
    let tell = match (&m.link, nothing) {
        (Link::Refused, _) => "Run `sesync bridge pair` there, and `sesync machine add` here.",
        (_, true) => "It is tried again by itself.",
        _ => "Its last screen. What you type is not sent.",
    };
    let bar = Rect::new(r.x, r.bottom().saturating_sub(2).max(r.y), r.width, 2.min(r.height));
    Clear.render(bar, buf);
    buf.set_style(bar, Style::default().bg(l.raised).fg(l.text));
    let w = usize::from(r.width);
    let since = if m.link == Link::Refused { String::new() } else { format!("{since} ") };
    buf.set_line(r.x, bar.y, &ends(vec![Span::styled(head, Style::default().fg(colour).bold())], vec![Span::raw(since)], w), r.width);
    if bar.height > 1 {
        buf.set_line(r.x, bar.y + 1, &Line::from(Span::styled(cut(&format!("   {tell}"), w), Style::default().fg(l.dim))), r.width);
    }
}

fn empty(buf: &mut Buffer, app: &App, l: &Look, r: Rect) {
    let key = app.key.shown();
    let listed = app.machines.iter().any(|m| m.listed);
    let keys = app.focus == Focus::List;
    let lines: Vec<(String, &str, bool)> = if app.machines.is_empty() {
        vec![
            (String::new(), "No computer yet", true),
            (String::new(), "", false),
            (String::new(), "On the computer whose sessions you want to see, run", false),
            (String::new(), "sesync bridge pair", true),
            (String::new(), "and on this one, with the link it prints,", false),
            (String::new(), "sesync machine add NAME 'LINK'", true),
        ]
    } else if !listed {
        vec![(String::new(), "Connecting…", true)]
    } else if app.running() == 0 {
        vec![
            (String::new(), "No session yet", true),
            (String::new(), "", false),
            (if keys { "^N".into() } else { format!("{key} ^N") }, "starts one: pick a computer, a folder and a program", false),
            (String::new(), "", false),
            (String::new(), "Sessions that run in herdr show up here by themselves.", false),
        ]
    } else {
        vec![
            (String::new(), "No tab open", true),
            (String::new(), "", false),
            (if keys { "↑ ↓ Enter".into() } else { key }, "choose a session from the list", false),
            (if keys { "^N".into() } else { "+".into() }, "start a new one", false),
        ]
    };
    let column = lines.iter().map(|(k, ..)| k.width()).max().unwrap_or(0) + 3;
    let wide = lines.iter().filter(|(k, ..)| !k.is_empty()).map(|(_, t, _)| column + t.width()).max().unwrap_or(0) as u16;
    let top = r.y + r.height / 3;
    for (n, (k, t, big)) in lines.iter().enumerate() {
        let y = top + n as u16;
        if y >= r.bottom() {
            break;
        }
        let style = if *big { Style::default().fg(l.text).bold() } else { Style::default().fg(l.dim) };
        let mut spans = vec![];
        if !k.is_empty() {
            spans.push(Span::styled(format!("{k:<column$}"), Style::default().fg(l.accent).bold()));
        }
        spans.push(Span::styled(*t, style));
        let line = Line::from(spans);
        let w = if k.is_empty() { line.width() as u16 } else { wide };
        let x = r.x + r.width.saturating_sub(w) / 2;
        buf.set_line(x, y, &line, r.right().saturating_sub(x));
    }
}

/// What was just done, for a moment, above the session's last row.
fn note(buf: &mut Buffer, app: &App, l: &Look, r: Rect) {
    if let Some((text, _)) = &app.note {
        corner(buf, r, &format!(" {text} "), 3, Style::default().bg(l.raised).fg(l.text).bold());
    }
}

// ---------------------------------------------------------------- the dialogs

fn dialog(buf: &mut Buffer, app: &mut App, l: &Look, area: Rect, d: &Dialog) -> Caret {
    let v = d.view();
    // As wide as a line of it, within the window; as high as what it holds.
    let widest = v.choices.iter().map(|(a, b)| a.width() + b.width() + 6).chain([v.says.width() + 4, v.hint.width() + 4, 56]).max().unwrap_or(56);
    let w = (widest as u16).min(76).min(area.width.saturating_sub(2));
    let error = v.error.as_ref().map(|e| fold(e, usize::from(w).saturating_sub(4)));
    let fixed = 5 + u16::from(!v.says.is_empty()) + if v.field.is_some() { 2 } else { 1 } + error.as_ref().map_or(0, |e| e.len() as u16);
    let room = (area.height * 3 / 4).saturating_sub(fixed).max(1);
    let rows = (v.all as u16).min(12).min(room);
    let h = (fixed + rows).min(area.height);
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 3, w, h);
    Clear.render(r, buf);
    buf.set_style(r, Style::default().bg(l.bar).fg(l.text));
    frame(buf, r, l.accent);
    app.hits.push((r, Hit::Dialog));
    let inner = usize::from(w) - 4;
    let x = r.x + 2;
    let mut y = r.y;
    let mut caret = None;
    buf.set_string(x, y, cut(&format!(" {} ", v.title), inner), Style::default().fg(l.accent).bold());
    y += 1;
    if !v.says.is_empty() {
        buf.set_string(x, y, cut(&v.says, inner), Style::default().fg(l.text));
        y += 1;
    }
    if let Some((text, at)) = &v.field {
        y += u16::from(v.says.is_empty());
        let field = Rect::new(x, y, inner as u16, 1);
        buf.set_style(field, Style::default().bg(l.bg));
        // The caret stays in the field: a long line is shown from where it fits.
        let before: String = text.chars().take(*at).collect();
        let mut skip = 0;
        while before.chars().skip(skip).map(|c| c.width().unwrap_or(0)).sum::<usize>() + 3 > inner {
            skip += 1;
        }
        let shown: String = text.chars().skip(skip).collect();
        if text.is_empty() {
            buf.set_string(x + 1, y, cut(&v.asks, inner - 2), Style::default().fg(l.dim));
        } else {
            buf.set_string(x + 1, y, cut(&shown, inner - 1), Style::default().fg(l.text));
        }
        let ahead: usize = before.chars().skip(skip).map(|c| c.width().unwrap_or(0)).sum();
        caret = Some((x + 1 + ahead as u16, y, 6));
        y += 1;
    }
    y += 1;
    let top = (v.chosen + 1).saturating_sub(rows.into());
    for (n, (a, b)) in v.choices.iter().enumerate().skip(top).take(rows.into()) {
        let line = Rect::new(r.x + 1, y, w - 2, 1);
        let on = n == v.chosen;
        let (ink, soft) = if on { (l.bg, l.bg) } else { (l.text, l.dim) };
        buf.set_style(line, Style::default().bg(if on { l.accent } else { l.bar }));
        let a = cut(a, inner);
        let left = inner.saturating_sub(a.width() + 2);
        let spans = vec![Span::styled(format!(" {a}  "), Style::default().fg(ink)), Span::styled(cut(b, left), Style::default().fg(soft))];
        buf.set_line(line.x, y, &Line::from(spans), line.width);
        app.hits.push((line, Hit::Choice(n)));
        y += 1;
    }
    for e in error.iter().flatten() {
        buf.set_string(x, y, e, Style::default().fg(l.bad));
        y += 1;
    }
    buf.set_string(x, r.bottom().saturating_sub(2), cut(&v.hint, inner), Style::default().fg(l.dim));
    caret
}

/// `text` in lines of at most `width` cells, broken between words.
fn fold(text: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_whitespace() {
        let line = out.last_mut().expect("one line at least");
        if !line.is_empty() && line.width() + 1 + word.width() > width {
            out.push(cut(word, width));
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&cut(word, width));
        }
    }
    out
}

fn frame(buf: &mut Buffer, r: Rect, c: Color) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    let s = Style::default().fg(c);
    let bar = "─".repeat(usize::from(r.width) - 2);
    buf.set_string(r.x, r.y, format!("╭{bar}╮"), s);
    buf.set_string(r.x, r.bottom() - 1, format!("╰{bar}╯"), s);
    for y in r.y + 1..r.bottom() - 1 {
        buf.set_string(r.x, y, "│", s);
        buf.set_string(r.right() - 1, y, "│", s);
    }
}
