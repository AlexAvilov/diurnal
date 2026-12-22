use crate::{
    model::Snapshot,
    net,
    parse::{self, Outline},
    store::{Refresh, Source, Store},
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, select, unbounded};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

pub enum Command {
    Add(String, i64),
    AddLocal(String),
    Move(i64, bool),
    Unsubscribe(i64),
    Folder(crate::store::FolderEdit),
    Import(PathBuf),
    Export(PathBuf),
    Refresh,
    Reload,
    Mark(Vec<i64>),
    Unread(i64),
    SetSaved(i64, Option<i64>),
    Excerpt(i64),
    Quit,
}

pub enum Message {
    Data(Snapshot),
    Folder(Snapshot, Result<Option<i64>>),
    Tree(Vec<crate::model::Section>),
    Notice(&'static str),
    Excerpt(i64, String),
    Status(String),
    Finished(usize, usize, String),
    Count(usize),
    Acknowledged(Vec<i64>),
    Saved(i64, Result<Option<i64>>),
    Missing(i64),
    Error(String),
}

pub fn subscriptions(command: Command) -> Result<parse::Subscriptions> {
    let local = matches!(command, Command::AddLocal(_));
    match command {
        Command::Add(value, _) | Command::AddLocal(value) => {
            let url = parse::url(&value)?;
            Ok(parse::Subscriptions {
                outlines: vec![if local {
                    Outline::LocalFeed(String::new(), url.into())
                } else {
                    Outline::Feed(String::new(), url.into())
                }],
                skipped: 0,
            })
        }
        Command::Import(path) => {
            ensure!(!path.as_os_str().is_empty(), "Enter an OPML file path");
            let name = path.display();
            let meta = path
                .metadata()
                .with_context(|| format!("cannot open {name}"))?;
            ensure!(meta.is_file(), "{name} is not a regular file");
            ensure!(
                meta.len() <= 32 * 1024 * 1024,
                "OPML file {name} exceeds 32 MiB"
            );
            let text = fs::read_to_string(&path).with_context(|| format!("cannot read {name}"))?;
            parse::opml(&text).with_context(|| format!("cannot parse {name}"))
        }
        _ => unreachable!(),
    }
}

struct Fetched {
    host: String,
    id: i64,
    result: Result<Refresh>,
    retry: i64,
}

pub fn run(
    db: Store,
    commands: Receiver<Command>,
    ui: Sender<Message>,
    manual: bool,
) -> Result<()> {
    let (jobs, todo) = unbounded::<(String, Source)>();
    let (done, results) = unbounded();
    for _ in 0..5 {
        let todo = todo.clone();
        let done = done.clone();
        thread::spawn(move || {
            for (host, source) in todo {
                let mut retry = 0;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    net::fetch(&source, &mut retry)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Feed parser failed")));
                if done
                    .send(Fetched {
                        host,
                        id: source.id,
                        result,
                        retry,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    drop(todo);
    drop(done);
    let mut queue = VecDeque::new();
    let mut active = HashSet::new();
    let mut refresh = Some(manual);
    let mut total = 0;
    let mut errors = 0;
    let mut dirty = false;
    let mut last = Instant::now();
    let mut next = Instant::now();
    if !manual {
        ui.send(Message::Data(db.load()?))?;
    }
    let finish = |n, errors| -> Result<()> {
        if manual {
            ui.send(Message::Count(db.active_count()?))?;
        }
        ui.send(Message::Finished(n, errors, db.retry_notice()?))?;
        Ok(())
    };
    loop {
        if refresh.is_none() && Instant::now() >= next {
            refresh = Some(false);
        }
        if queue.is_empty() && active.is_empty() {
            if total > 0 {
                if !manual && dirty {
                    ui.send(Message::Data(db.load()?))?;
                    dirty = false;
                }
                finish(total, errors)?;
                total = 0;
            }
            if let Some(force) = refresh.take() {
                for src in db.sources(force)? {
                    let host = parse::url(&src.url)?
                        .host_str()
                        .unwrap_or_default()
                        .to_owned();
                    queue.push_back((host, src));
                }
                next = Instant::now() + Duration::from_secs(60);
                total = queue.len();
                errors = 0;
                if total > 0 {
                    ui.send(Message::Status(format!(
                        "Refreshing {}…",
                        crate::count(total, "feed")
                    )))?;
                } else if force {
                    finish(0, 0)?;
                }
            }
        }
        // Only one in-flight feed per host. Keep unscheduled work out of the UI queue.
        while active.len() < 5 {
            let Some(i) = queue.iter().position(|(host, _)| !active.contains(host)) else {
                break;
            };
            let job = queue.remove(i).unwrap();
            active.insert(job.0.clone());
            jobs.send(job)
                .map_err(|_| anyhow::anyhow!("Refresh workers stopped"))?;
        }
        if !manual && dirty && ui.is_empty() && last.elapsed() >= Duration::from_millis(800) {
            ui.send(Message::Data(db.load()?))?;
            dirty = false;
            last = Instant::now();
        }
        select! {
            recv(commands) -> command => match command {
                Err(_) | Ok(Command::Quit) => return db.trim_history(),
                Ok(Command::Reload) => ui.send(Message::Data(db.load()?))?,
                Ok(Command::Refresh) => {
                    if active.is_empty() { refresh = Some(true); }
                    else { ui.send(Message::Status("Refresh in progress…".into()))?; }
                }
                Ok(Command::Folder(edit)) => {
                    let result = db.edit_folder(edit);
                    // A transient snapshot failure must not lose the edit's
                    // completion event or run the transaction a second time.
                    let data = db.load().or_else(|_| db.load())?;
                    ui.send(Message::Folder(data, result))?;
                }
                Ok(cmd @ (Command::Mark(_) | Command::Unread(_) | Command::Excerpt(_)
                      | Command::SetSaved(..) | Command::Move(..) | Command::Unsubscribe(_))) => {
                    if let Err(error) = apply(&db, &ui, cmd) {
                        ui.send(Message::Data(db.load()?))?;
                        ui.send(Message::Error(parse::diagnostic(&error)))?;
                    }
                }
                Ok(Command::Export(path)) => match db.export(&path) {
                    Ok(()) => ui.send(Message::Notice("Exported subscriptions to OPML"))?,
                    Err(error) => ui.send(Message::Error(parse::diagnostic(&error)))?,
                },
                Ok(cmd) => {
                    let parent = if let Command::Add(_, parent) = &cmd { *parent } else { 0 };
                    let single = matches!(cmd, Command::Add(..));
                    match subscriptions(cmd).and_then(|batch| {
                        Ok((db.import_into(&batch.outlines, parent)?, batch.skipped))
                    }) {
                        Ok((n, skipped)) => {
                            ui.send(Message::Data(db.load()?))?;
                            let status = if single { "Subscribed".into() } else { format!("Added {}", crate::count(n, "subscription")) };
                            if skipped > 0 {
                                ui.send(Message::Error(format!("{status} · skipped {}", crate::count(skipped, "invalid feed"))))?;
                            } else {
                                ui.send(Message::Status(status))?;
                            }
                            refresh = Some(false);
                        }
                        Err(error) => {
                            if parent != 0 {
                                ui.send(Message::Data(db.load()?))?;
                            }
                            ui.send(Message::Error(parse::diagnostic(&error)))?;
                        }
                    }
                },
            },
            recv(results) -> result => {
                let f = result?;
                active.remove(&f.host);
                match f.result.and_then(|r| db.save(f.id, r)) {
                    Ok(changed) => dirty |= changed,
                    Err(error) => {
                        errors += 1;
                        if let Err(write_error) = db.failure(f.id, &parse::diagnostic(&error), f.retry) {
                            if manual { return Err(write_error); }
                            ui.send(Message::Error(parse::diagnostic(&write_error)))?;
                        }
                        dirty = true;
                    }
                }
            },
            default(Duration::from_millis(300)) => {}
        }
    }
}

fn apply(db: &Store, ui: &Sender<Message>, command: Command) -> Result<()> {
    match command {
        Command::Mark(ids) => {
            let result = db.mark(&ids);
            ui.send(Message::Acknowledged(ids))?;
            result?;
        }
        Command::Unread(id) => {
            let result = db.mark_unread(id);
            ui.send(Message::Acknowledged(vec![id]))?;
            result?;
        }
        Command::SetSaved(id, save) => {
            ui.send(Message::Saved(id, db.set_saved(id, save)))?;
        }
        Command::Excerpt(id) => match db.excerpt(id)? {
            Some(body) => ui.send(Message::Excerpt(id, body))?,
            None => {
                ui.send(Message::Data(db.load()?))?;
                ui.send(Message::Missing(id))?;
            }
        },
        Command::Move(id, down) => {
            let message = match db.move_outline(id, down)? {
                Some(tree) => Message::Tree(tree),
                None if down => Message::Notice("Already last in this folder"),
                None => Message::Notice("Already first in this folder"),
            };
            ui.send(message)?;
        }
        Command::Unsubscribe(id) => {
            db.unsubscribe(id)?;
            ui.send(Message::Data(db.load()?))?;
            ui.send(Message::Status(
                "Removed from sidebar · stars and history kept".into(),
            ))?;
        }
        _ => unreachable!(),
    }
    Ok(())
}
