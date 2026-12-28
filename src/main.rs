mod config;
mod model;
mod net;
mod page;
mod parse;
mod paths;
mod pictures;
mod store;
mod ui;
mod update;
mod worker;

use std::{
    env,
    io::{ErrorKind, IsTerminal, Write, stdout},
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender, unbounded};
use model::{Action, ArticleMode, Reader, View};
use pictures::Pictures;
use ratatui::{
    crossterm::{
        event::{
            self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste,
            EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton,
            MouseEventKind,
        },
        execute,
        terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate},
    },
    layout::Position,
};
use store::{FolderEdit, Store};
use ui::Controls;
use worker::{Command, Message};

fn main() {
    if let Err(err) = start() {
        eprintln!("Diurnal · {}", parse::diagnostic(&err));
        std::process::exit(1);
    }
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn open_library(path: &Path, imports: &[parse::Subscriptions], interactive: bool) -> Result<Store> {
    // Check before SQLite creates the file. An existing library can be empty by choice.
    let first_run = interactive && imports.is_empty() && !path.try_exists()?;
    let db = Store::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    if first_run {
        db.import(&parse::opml(include_str!("../starter-feeds.opml"))?.outlines)?;
    }
    for batch in imports {
        let added = db.import(&batch.outlines)?;
        eprintln!("Added {}", count(added, "new feed"));
        if batch.skipped > 0 {
            eprintln!("Skipped {}", count(batch.skipped, "invalid feed"));
        }
    }
    Ok(db)
}

fn start() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut imports = vec![];
    let mut once = false;
    let mut export = None;
    let mut config_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "update" if env::args().len() == 2 => return update::command(),
            "update" => bail!("Use diurnal update on its own"),
            "--config" | "-c" => {
                config_path = Some(PathBuf::from(args.next().context("Missing config path")?))
            }
            _ if arg.starts_with("--config=") => config_path = Some(PathBuf::from(&arg[9..])),
            "--import" => imports.push(Command::Import(
                args.next().context("Missing OPML path")?.into(),
            )),
            "--export" if export.is_none() => {
                export = Some(PathBuf::from(args.next().context("Missing OPML path")?))
            }
            "--add-local" => imports.push(Command::AddLocal(
                args.next().context("Missing local feed URL")?,
            )),
            "--add" => imports.push(Command::Add(args.next().context("Missing feed URL")?, 0)),
            "--refresh-only" => once = true,
            "--licenses" => {
                let text = concat!(
                    include_str!("../LICENSE"),
                    "\n",
                    include_str!("../THIRD-PARTY-NOTICES.txt")
                );
                if let Err(err) = stdout().lock().write_all(text.as_bytes())
                    && err.kind() != ErrorKind::BrokenPipe
                {
                    return Err(err.into());
                }
                return Ok(());
            }
            "--version" | "-V" => {
                println!("diurnal {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!(
                    "diurnal [-c FILE | --config FILE] [--import FILE.opml] [--add FEED_URL | --add-local LOCAL_URL] [--refresh-only]\n\
                    diurnal --export FILE.opml\n\
                    diurnal update    Install the latest release for the next launch (F5 while browsing)\n\
                    diurnal --version | --licenses\n\
                    Config defaults to $XDG_CONFIG_HOME/diurnal/config.toml or ~/.config/diurnal/config.toml\n\
                    ?  Help    a  Subscribe    i/e  Import/export OPML    r  Refresh    s  Save/unsave    u  Filter    U  Mark unread    q  Quit\n\
                    In Feeds: c  Create folder    R  Rename folder    d  Delete folder or remove feed"
                );
                return Ok(());
            }
            _ => bail!("Unknown option. See diurnal --help"),
        }
    }
    if let Some(path) = export {
        if once || !imports.is_empty() || config_path.is_some() {
            bail!("Use --export FILE.opml on its own");
        }
        return Store::read_only(&paths::database()?)?.export(&path);
    }
    // Report invalid input before checking the terminal or changing the library.
    let imports = imports
        .into_iter()
        .map(worker::subscriptions)
        .collect::<Result<Vec<_>>>()?;
    let tty = stdout().is_terminal() && std::io::stdin().is_terminal();
    let config = config::load(config_path, !once && tty)?;
    if !once && !tty {
        bail!("Run Diurnal in a terminal or pass --refresh-only");
    }
    let paths = paths::prepare(!once)?;
    let db = open_library(&paths.database, &imports, !once)?;
    drop(imports);
    let (tx, commands) = unbounded();
    let (ui, rx) = crossbeam_channel::bounded(4);
    let handle = thread::spawn(move || worker::run(db, commands, ui, once));
    let result = if once {
        headless(&rx)
    } else {
        ratatui::crossterm::style::force_color_output(true);
        ratatui::run(|term| -> Result<()> {
            let _modes = TerminalModes;
            execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
            let mut input = pictures::Input::new()?;
            let graphics = if config.images {
                pictures::detect(config.image_protocol, &mut input)
            } else {
                Default::default()
            };
            let mut pics = Pictures::new(paths.images, graphics);
            pics.animate_gifs = config.animate_gifs;
            run(
                term,
                &tx,
                &rx,
                &mut pics,
                config,
                &mut input,
                Store::read_only(&paths.database)?,
            )
        })
    };
    // FIFO ensures queued changes are committed before closing the database.
    let _ = tx.send(Command::Quit);
    // Drain the bounded result channel while the worker finishes queued writes.
    for _ in rx {}
    handle
        .join()
        .map_err(|_| anyhow::anyhow!("Storage worker stopped"))??;
    result
}

struct TerminalModes;

impl Drop for TerminalModes {
    fn drop(&mut self) {
        let _ = execute!(
            stdout(),
            EndSynchronizedUpdate,
            DisableBracketedPaste,
            DisableMouseCapture
        );
    }
}

fn headless(rx: &Receiver<Message>) -> Result<()> {
    let mut articles = 0;
    for message in rx {
        match message {
            Message::Count(n) => articles = n,
            Message::Finished(n, errors, wait) => {
                println!(
                    "Checked {}, {}, {}{wait}",
                    count(n, "feed"),
                    count(errors, "error"),
                    count(articles, "stored article")
                );
                if errors > 0 {
                    bail!("Some feeds could not refresh");
                }
                return Ok(());
            }
            Message::Error(e) => bail!("{e}"),
            _ => {}
        }
    }
    bail!("Storage worker stopped")
}

fn prompt(reader: &mut Reader, event: Event, tx: &Sender<Command>) -> Result<()> {
    let Some((kind, mut text)) = reader.prompt.take() else {
        return Ok(());
    };
    match event {
        Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
            KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter if kind == '?' => {
                return Ok(());
            }
            KeyCode::Down | KeyCode::Char('j') if kind == '?' => {
                reader.help_top = reader.help_top.saturating_add(1)
            }
            KeyCode::Up | KeyCode::Char('k') if kind == '?' => {
                reader.help_top = reader.help_top.saturating_sub(1)
            }
            KeyCode::Char('y' | 'n') | KeyCode::Esc if matches!(kind, 'm' | 'd') => {
                if k.code == KeyCode::Char('y') && kind == 'd' {
                    let section = &reader.sections[reader.section];
                    if section.expanded.is_some() {
                        tx.send(Command::Folder(FolderEdit::Delete(section.id)))?;
                        reader.saving_folder = true;
                        reader.prompt = Some((kind, text));
                        return Ok(());
                    }
                    tx.send(Command::Unsubscribe(section.id))?;
                } else if k.code == KeyCode::Char('y') {
                    let ids = reader.mark(true);
                    reader.status = format!("Marked {} read", count(ids.len(), "article"));
                    tx.send(Command::Mark(ids))?;
                    reader.view = View::Tree;
                }
                reader.resume_updates();
                return Ok(());
            }
            KeyCode::Esc => {
                reader.input_error = None;
                reader.resume_updates();
                return Ok(());
            }
            KeyCode::Enter if matches!(kind, 'c' | 'R') => {
                let name = parse::clean(&text);
                if name.is_empty() {
                    reader.input_error = Some("Enter a folder name".into());
                } else {
                    let edit = if kind == 'c' {
                        FolderEdit::Create(reader.folder().id, name)
                    } else {
                        FolderEdit::Rename(reader.sections[reader.section].id, name)
                    };
                    tx.send(Command::Folder(edit))?;
                    reader.saving_folder = true;
                    reader.prompt = Some((kind, text));
                    reader.input_error = None;
                    return Ok(());
                }
            }
            KeyCode::Enter if kind == 'a' => match parse::url(&text) {
                Ok(url) => {
                    tx.send(Command::Add(url.into(), reader.folder().id))?;
                    reader.resume_updates();
                    reader.input_error = None;
                    return Ok(());
                }
                Err(error) => reader.input_error = Some(error.to_string()),
            },
            KeyCode::Enter if matches!(kind, 'i' | 'e') => {
                let path = match text.strip_prefix("~/") {
                    Some(rel) => {
                        let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty()) else {
                            reader.input_error = Some("HOME is unset. Use a full path.".into());
                            reader.prompt = Some((kind, text));
                            return Ok(());
                        };
                        PathBuf::from(home).join(rel.trim_start_matches('/'))
                    }
                    None => PathBuf::from(text),
                };
                tx.send(if kind == 'i' {
                    Command::Import(path)
                } else {
                    Command::Export(path)
                })?;
                return Ok(());
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => text.clear(),
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Char(c)
                if matches!(kind, 'a' | 'i' | 'e' | 'c' | 'R')
                    && !c.is_control()
                    && text.len() + c.len_utf8() <= 8192 =>
            {
                text.push(c)
            }
            _ => {}
        },
        Event::Paste(s) if matches!(kind, 'a' | 'i' | 'e' | 'c' | 'R') => {
            let value = s.trim();
            if text.len() + value.len() > 8192 || value.chars().any(char::is_control) {
                reader.input_error = Some("Paste one line up to 8192 bytes".into());
            } else {
                reader.input_error = None;
                text.push_str(value);
            }
        }
        _ => {}
    }
    reader.prompt = Some((kind, text));
    Ok(())
}

fn vertical_action(view: View, key: event::KeyEvent) -> Action {
    use KeyCode::*;
    let down = matches!(key.code, Down | Char('j' | 'J'));
    let shifted =
        key.modifiers.contains(KeyModifiers::SHIFT) || matches!(key.code, Char('J' | 'K'));
    // Clicking a feed puts focus on its headlines. The selected feed is
    // still the target of a reorder shortcut in either browsing pane.
    if view != View::Reading && shifted {
        Action::Move(down)
    } else {
        Action::Step(if down { 1 } else { -1 })
    }
}

fn run(
    term: &mut ratatui::DefaultTerminal,
    tx: &Sender<Command>,
    rx: &Receiver<Message>,
    pics: &mut Pictures,
    config: config::Config,
    events: &mut pictures::Input,
    headlines: Store,
) -> Result<()> {
    let mut reader = Reader::new();
    reader.unread_only = config.unread_only;
    let mut pages = page::Pages::new();
    let mut updates = update::Updates::new(config.auto_update);
    let mut ui = Controls {
        config,
        ..Controls::default()
    };
    let mut queued = std::collections::VecDeque::new();
    let mut show_time = false;
    let mut last_ms = 0.0;
    let mut dirty = true;
    loop {
        loop {
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    bail!("Storage worker stopped")
                }
            };
            dirty = true;
            match msg {
                Message::Count(_) => {}
                Message::Data(data) => reader.update(data),
                Message::Acknowledged(ids) => reader.acknowledge(&ids),
                Message::Saved(id, result) => {
                    if reader.finish_save(id, result) {
                        tx.send(Command::Reload)?;
                    }
                }
                Message::Missing(id) => {
                    if reader.view == View::Reading && reader.current().is_some_and(|a| a.id == id)
                    {
                        reader.act(Action::Back);
                        ui.notice = Some("Story no longer in your library");
                    }
                }
                Message::Folder(data, result) => {
                    if result.is_err() {
                        // These keys were intended for a selection that never
                        // took effect. Don't type them into the reopened name.
                        queued.clear();
                        events.discard_typeahead();
                    }
                    ui.notice = reader.finish_folder(data, result);
                }
                Message::Tree(_) if reader.editing_section() => tx.send(Command::Reload)?,
                Message::Tree(tree) => reader.replace_tree(tree),
                Message::Notice(text) => ui.notice = Some(text),
                Message::Excerpt(id, text) => {
                    if let Some(&index) = reader.rows.get(reader.row)
                        && reader.articles[index].id == id
                        && let Some(story) = reader.articles[index].details.as_mut()
                    {
                        story.excerpt = text;
                        reader.trim_bodies();
                    }
                }
                Message::Status(s) => reader.status = s,
                Message::Error(s) => reader.input_error = Some(s),
                Message::Finished(n, e, wait) => {
                    reader.status = format!(
                        "Updated {}  ·  {}{wait}",
                        count(n, "feed"),
                        count(e, "error")
                    )
                }
            }
        }
        while let Some(msg) = pages.poll() {
            if reader.view != View::Reading {
                continue;
            }
            let a = &mut reader.articles[reader.rows[reader.row]];
            match msg {
                page::Event::Loaded(id, result)
                    if a.id == id && reader.article_mode == ArticleMode::Loading =>
                {
                    match result {
                        Ok(parts) => {
                            let Some(story) = a.details.as_mut() else {
                                continue;
                            };
                            story.full = parts;
                            reader.trim_bodies();
                            reader.show_full();
                        }
                        Err(_) => {
                            reader.article_mode = ArticleMode::Preview;
                            reader.article_status =
                                "Extraction failed. Showing feed text. Press b for browser.".into()
                        }
                    }
                }
                page::Event::Browser(id, ok) if a.id == id => {
                    reader.article_status = if ok {
                        "Opened in browser"
                    } else {
                        "Cannot open browser"
                    }
                    .into();
                }
                _ => continue,
            }
            dirty = true;
        }
        if let Some(notice) = updates.poll() {
            ui.update_notice = Some(notice);
            dirty = true;
        }
        dirty |= pics.poll_cell(events)?;
        if pics.poll(events, dirty || !queued.is_empty()) || dirty {
            if let Err(err) = reader.prepare_page(&headlines, term.size()?.height) {
                reader.input_error = Some(parse::diagnostic(&err));
            }
            ui.timing = show_time.then_some(last_ms);
            let tick = Instant::now();
            execute!(stdout(), BeginSynchronizedUpdate)?;
            term.draw(|f| ui::render(f.buffer_mut(), &mut reader, pics, &mut ui))?;
            pics.finish_frame();
            pics.flush_retired(stdout().lock())?;
            execute!(stdout(), EndSynchronizedUpdate)?;
            pics.drawn(tick.elapsed());
            last_ms = tick.elapsed().as_secs_f64() * 1000.;
            dirty = false;
        }
        // Preserve type-ahead until the write and selection are complete.
        // Bound the queue even if another window holds the SQLite writer.
        let input = if reader.saving_folder {
            if queued.len() >= 4096 {
                thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
            events.next(pics.wait())?
        } else if let Some(next) = queued.pop_front() {
            Some(next)
        } else {
            events.next(pics.wait())?
        };
        let Some(input) = input else {
            continue;
        };
        if let Event::Resize(..) = input {
            pics.resize(events);
            dirty = true;
            continue;
        }
        if let Event::Key(k) = input
            && k.code == KeyCode::Char('c')
            && k.modifiers.contains(KeyModifiers::CONTROL)
        {
            return Ok(());
        }
        if reader.saving_folder {
            queued.push_back(input);
            continue;
        }
        if matches!(input, Event::Key(k) if k.kind != KeyEventKind::Release)
            || matches!(input, Event::Mouse(m) if matches!(m.kind, MouseEventKind::Down(_)))
        {
            dirty |= ui.notice.take().is_some();
            dirty |= reader.input_error.take().is_some();
        }
        if let Event::Key(k) = input {
            let edit = matches!(reader.prompt, Some(('a' | 'i' | 'e' | 'c' | 'R', _)));
            let clear =
                edit && k.code == KeyCode::Char('u') && k.modifiers == KeyModifiers::CONTROL;
            if !clear
                && k.modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL | KeyModifiers::SUPER)
            {
                continue;
            }
            if !edit
                && k.kind == KeyEventKind::Repeat
                && !matches!(
                    k.code,
                    KeyCode::Down
                        | KeyCode::Up
                        | KeyCode::PageDown
                        | KeyCode::PageUp
                        | KeyCode::Char('j' | 'k' | 'J' | 'K')
                )
            {
                continue;
            }
        }
        if reader.prompt.is_some() {
            let input = if let Event::Mouse(m) = input {
                if m.kind != MouseEventKind::Down(MouseButton::Left) {
                    continue;
                }
                let pos = Position::new(m.column, m.row);
                match ui
                    .hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .map(|(_, a)| a)
                {
                    Some(Action::Open) => Event::Key(KeyCode::Enter.into()),
                    Some(Action::Back) => Event::Key(KeyCode::Esc.into()),
                    _ => continue,
                }
            } else {
                input
            };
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
                Char('?') => {
                    reader.help_top = 0;
                    reader.prompt = Some(('?', String::new()));
                    dirty = true;
                    continue;
                }
                Char('U') if reader.view != View::Tree => {
                    if let Some(id) = reader.mark_unread() {
                        tx.send(Command::Unread(id))?;
                        if browsing {
                            ui.notice = Some("Marked unread");
                        }
                        dirty = true;
                    }
                    continue;
                }
                Char('s') if reader.view != View::Tree => {
                    if let Some((id, save)) = reader.toggle_saved() {
                        tx.send(Command::SetSaved(id, save))?;
                        dirty = true;
                    }
                    continue;
                }
                Char('o') if ui.reminder_visible() => ReviewOldest,
                Char('o') if browsing && reader.in_saved() => ToggleOldest,
                F(5) if browsing => {
                    ui.notice = Some(updates.request());
                    dirty = true;
                    continue;
                }
                F(2) => {
                    show_time = !show_time;
                    dirty = true;
                    continue;
                }
                Down | Up | Char('j' | 'k' | 'J' | 'K') => vertical_action(reader.view, k),
                PageDown => Step(8),
                PageUp => Step(-8),
                Home => Step(-isize::MAX),
                End => Step(isize::MAX),
                Enter | Char('f') if !browsing => More,
                Char('b') if !browsing && k.kind == KeyEventKind::Press => Browser,
                Enter => Open,
                Esc if ui.reminder_visible() => DismissReminder,
                Esc => Back,
                Char('h') | Left | Char('l') | Right | Tab | BackTab => Panel,
                Char('u') if browsing => ToggleUnread,
                Char('n') if reader.view == View::Reading => Story(1),
                Char('p') if reader.view == View::Reading => Story(-1),
                Char('r') => {
                    tx.send(Command::Refresh)?;
                    continue;
                }
                Char('a') if browsing => Subscribe,
                Char(c @ ('c' | 'R' | 'd')) if reader.view == View::Tree => {
                    let section = &reader.sections[reader.section];
                    let value = match c {
                        'c' => String::new(),
                        'd' if section.id > 0 => String::new(),
                        'R' if section.expanded.is_some() => section.name.clone(),
                        _ => continue,
                    };
                    reader.prompt = Some((c, value));
                    dirty = true;
                    continue;
                }
                Char(c @ ('i' | 'e' | 'm')) if browsing => {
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
                        if let Some((_, act)) = ui.hits.iter().find(|(rect, _)| rect.contains(pos))
                        {
                            *act
                        } else {
                            continue;
                        }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                        if browsing && ui.sidebar.contains(pos) != (reader.view == View::Tree) {
                            reader.act(Panel);
                        }
                        Step(if m.kind == MouseEventKind::ScrollDown {
                            1
                        } else {
                            -1
                        })
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        if matches!(action, Subscribe) {
            reader.prompt = Some(('a', String::new()));
            dirty = true;
            continue;
        }
        if let Move(down) = action {
            if reader.view == View::List {
                reader.act(Panel);
            }
            let id = reader.sections[reader.section].id;
            if id <= 0 {
                ui.notice = Some("Select a feed or folder to move");
            } else {
                tx.send(Command::Move(id, down))?;
            }
            dirty = true;
            continue;
        }
        if matches!(action, More | Browser) {
            let a = reader.current().unwrap();
            let Some(story) = a.details.as_ref() else {
                continue;
            };
            if let Some(link) = &story.link {
                if matches!(action, Browser) {
                    reader.article_status = if pages.browser(a.id, link.clone()) {
                        "Opening in browser…"
                    } else {
                        "Browser opener still running"
                    }
                    .into();
                } else if reader.article_mode == ArticleMode::Preview {
                    if !story.full.is_empty() {
                        reader.show_full();
                    } else if pages.request(a.id, link.clone(), story.lead_image.clone()) {
                        reader.article_mode = ArticleMode::Loading;
                    } else {
                        reader.article_status = "Busy. Press f again shortly.".into();
                    }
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
            let ids = reader.mark(false);
            if !ids.is_empty() {
                tx.send(Command::Mark(ids))?;
            }
            let a = &mut reader.articles[reader.rows[reader.row]];
            if let Some(story) = a.details.as_mut()
                && story.excerpt.is_empty()
            {
                story.excerpt.clone_from(&story.snippet);
            }
            tx.send(Command::Excerpt(a.id))?;
            reader.trim_bodies();
        }
        dirty = true;
    }
}

#[cfg(test)]
mod tests;
