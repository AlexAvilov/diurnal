mod model;
mod net;
mod page;
mod parse;
mod paths;
mod pictures;
mod store;
mod ui;
mod worker;

use std::{
    env,
    io::{IsTerminal, stdout},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender, unbounded};
use ratatui::{
    crossterm::{
        event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste,
            EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind},
        execute,
        terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate},
    },
    layout::Position,
};
use model::{Action, Reader, View};
use pictures::Pictures;
use store::Store;
use ui::Controls;
use worker::{Command, Message};

fn main() {
    if let Err(err) = start() {
        eprintln!("Diurnal · {}", parse::diagnostic(&err));
        std::process::exit(1);
    }
}

fn start() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut imports = vec![];
    let mut once = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--import" => imports.push(Command::Import(args.next().context("Missing OPML path")?.into())),
            "--add" => imports.push(Command::Add(args.next().context("Missing feed URL")?)),
            "--refresh-only" => once = true,
            "--help" | "-h" => {
                println!("diurnal [--import FILE.opml] [--add FEED_URL] [--refresh-only]\n\
                    a  Add URL    i  Import OPML    r  Refresh    u  Unread    m  Mark section read    q  Quit");
                return Ok(());
            }
            _ => bail!("Unknown option. See diurnal --help"),
        }
    }
    // Report invalid input before checking the terminal or changing the library.
    let imports = imports.into_iter().map(worker::subscriptions).collect::<Result<Vec<_>>>()?;
    if !once && (!stdout().is_terminal() || !std::io::stdin().is_terminal()) {
        bail!("Run Diurnal in a terminal or pass --refresh-only");
    }
    let paths = paths::prepare(!once)?;
    if once && let Some(notice) = paths.notice { eprintln!("{notice}"); }
    let db = Store::open(&paths.database)
        .with_context(|| format!("cannot open {}", paths.database.display()))?;
    for outlines in imports {
        let added = db.import(&outlines)?;
        eprintln!("Added {added} new feeds");
    }
    let (tx, commands) = unbounded();
    let (ui, rx) = unbounded();
    let handle = thread::spawn(move || worker::run(db, commands, ui, once));
    let result = if once {
        headless(&rx)
    } else {
        let mut pics = Pictures::new(paths.images);
        ratatui::crossterm::style::force_color_output(true);
        ratatui::run(|term| -> Result<()> {
            execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
            let result = run(term, &tx, &rx, &mut pics, paths.notice);
            execute!(stdout(), EndSynchronizedUpdate, DisableBracketedPaste, DisableMouseCapture)?;
            result
        })
    };
    // FIFO ensures queued read marks are committed before closing the database.
    let _ = tx.send(Command::Quit);
    handle.join().map_err(|_| anyhow::anyhow!("Storage worker stopped"))??;
    result
}

fn headless(rx: &Receiver<Message>) -> Result<()> {
    let mut articles = 0;
    for message in rx {
        match message {
            Message::Data(data) => articles = data.articles.len(),
            Message::Finished(n, errors) => {
                println!("Checked {n} feeds, {errors} errors, {articles} stored articles");
                if errors > 0 { bail!("Some feeds could not refresh"); }
                return Ok(());
            }
            Message::Error(e) => bail!("{e}"),
            _ => {}
        }
    }
    bail!("Storage worker stopped")
}

fn prompt(reader: &mut Reader, event: Event, tx: &Sender<Command>) -> Result<()> {
    let Some((kind, mut text)) = reader.prompt.take() else { return Ok(()) };
    match event {
        Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
            KeyCode::Esc => return Ok(()),
            KeyCode::Char('y') if kind == 'm' => {
                let ids = reader.mark(true);
                reader.status = format!("Marked {} articles read", ids.len());
                tx.send(Command::Mark(ids))?;
                reader.view = View::Tree;
                return Ok(());
            }
            KeyCode::Char('n') if kind == 'm' => return Ok(()),
            KeyCode::Enter if kind != 'm' => {
                if kind == 'a' { tx.send(Command::Add(text))?; }
                else {
                    let path = match text.strip_prefix("~/") {
                        Some(rel) => PathBuf::from(env::var_os("HOME").context("Missing HOME")?).join(rel),
                        None => PathBuf::from(text),
                    };
                    tx.send(Command::Import(path))?;
                }
                return Ok(());
            }
            KeyCode::Backspace => { text.pop(); }
            KeyCode::Char(c) if kind != 'm' && !c.is_control() && text.len() < 8192 => text.push(c),
            _ => {}
        },
        Event::Paste(s) if kind != 'm' => text.extend(s.trim().chars()
            .filter(|c| !c.is_control()).take(8192usize.saturating_sub(text.len()))),
        _ => {}
    }
    reader.prompt = Some((kind, text));
    Ok(())
}

fn run(term: &mut ratatui::DefaultTerminal, tx: &Sender<Command>,
       rx: &Receiver<Message>, pics: &mut Pictures, notice: Option<&'static str>) -> Result<()> {
    let mut reader = Reader::new();
    let pages = page::Pages::new();
    let mut ui = Controls { notice, ..Controls::default() };
    let mut show_time = false;
    let mut last_ms = 0.0;
    let mut dirty = true;
    loop {
        loop {
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => bail!("Storage worker stopped"),
            };
            dirty = true;
            match msg {
                Message::Data(data) => reader.update(data),
                Message::Excerpt(id, text) => {
                    if let Some(&index) = reader.rows.get(reader.row)
                        && reader.articles[index].id == id {
                        reader.articles[index].excerpt = text;
                    }
                }
                Message::Status(s) => reader.status = s,
                Message::Error(s) => reader.input_error = Some(s),
                Message::Finished(n, e) => reader.status = format!("Updated {n} feeds  ·  {e} errors"),
            }
        }
        while let Ok(msg) = pages.events.try_recv() {
            if reader.view != View::Reading { continue; }
            let a = &mut reader.articles[reader.rows[reader.row]];
            match msg {
                page::Event::Loaded(id, result) if a.id == id => {
                    reader.fetching = false;
                    match result {
                        Ok(parts) => {
                            a.full = parts;
                            reader.article_status.clear();
                            reader.full_top = 0;
                        }
                        Err(_) => reader.article_status =
                            "Extraction failed. Showing feed text. Press b for browser.".into(),
                    }
                }
                page::Event::Browser(id, ok) if a.id == id => {
                    reader.article_status = if ok { "Opened in browser" } else { "Cannot open browser" }.into();
                }
                _ => continue,
            }
            dirty = true;
        }
        if pics.poll() || dirty {
            ui.timing = show_time.then_some(last_ms);
            let tick = Instant::now();
            execute!(stdout(), BeginSynchronizedUpdate)?;
            term.draw(|f| ui::render(f.buffer_mut(), &mut reader, pics, &mut ui))?;
            execute!(stdout(), EndSynchronizedUpdate)?;
            last_ms = tick.elapsed().as_secs_f64() * 1000.;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(25))? { continue; }
        let input = event::read()?;
        if let Event::Resize(..) = input { pics.resize(); dirty = true; continue; }
        if matches!(input, Event::Key(k) if k.kind != KeyEventKind::Release)
            || matches!(input, Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_))) {
            dirty |= ui.notice.take().is_some();
            dirty |= reader.input_error.take().is_some();
        }
        if let Event::Key(k) = input
            && k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(());
        }
        if reader.prompt.is_some() {
            prompt(&mut reader, input, tx)?;
            dirty = true;
            continue;
        }
        let browsing = matches!(reader.view, View::List | View::Tree);
        use Action::*;
        use KeyCode::*;
        let action = match input {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                Char('q') => return Ok(()),
                F(2) => { show_time = !show_time; dirty = true; continue; }
                Char('j') | Down => Step(1),
                Char('k') | Up => Step(-1),
                PageDown => Step(8),
                PageUp => Step(-8),
                Home => Step(-isize::MAX),
                End => Step(isize::MAX),
                Enter | Char('f') if !browsing => More,
                Char('b') if !browsing => Browser,
                Enter => Open,
                Esc => Back,
                Char('h') | Left | Char('l') | Right | Tab | BackTab => Panel,
                Char('u') if browsing => ToggleUnread,
                Char('n') if reader.view == View::Reading => Story(1),
                Char('p') if reader.view == View::Reading => Story(-1),
                Char('r') => { tx.send(Command::Refresh)?; continue; }
                Char(c @ ('a' | 'i' | 'm')) if browsing => {
                    reader.prompt = Some((c, String::new()));
                    dirty = true;
                    continue;
                }
                _ => continue,
            },
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some((_, act)) = ui.hits.iter().find(|(rect, _)| rect.contains(pos)) {
                            *act
                        } else { continue; }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                        if browsing {
                            reader.view = if ui.sidebar.contains(pos) { View::Tree } else { View::List };
                        }
                        Step(if m.kind == MouseEventKind::ScrollDown { 1 } else { -1 })
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        if matches!(action, More | Browser) {
            let a = reader.current().unwrap();
            if let Some(link) = &a.link {
                if matches!(action, Browser) {
                    pages.browser(a.id, link.clone());
                } else if !reader.fetching && a.full.is_empty() {
                    reader.fetching = pages.request(a.id, link.clone());
                    reader.article_status = if reader.fetching { "Loading full article…" }
                        else { "Busy. Press f again shortly." }.into();
                }
            } else {
                reader.article_status = "No publisher link in this feed".into();
            }
            dirty = true;
            continue;
        }
        let before = (reader.view, reader.row);
        reader.act(action);
        if reader.view == View::Reading && before != (View::Reading, reader.row) {
            reader.fetching = false;
            reader.article_status.clear();
            let ids = reader.mark(false);
            if !ids.is_empty() { tx.send(Command::Mark(ids))?; }
            let a = &mut reader.articles[reader.rows[reader.row]];
            if a.excerpt.is_empty() { a.excerpt.clone_from(&a.snippet); }
            tx.send(Command::Excerpt(a.id))?;
        }
        dirty = true;
    }
}

#[cfg(test)]
mod tests;
