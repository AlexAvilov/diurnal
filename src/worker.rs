use std::{
    collections::{HashSet, VecDeque}, fs, path::PathBuf, thread,
    time::{Duration, Instant},
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, unbounded, select};
use crate::{model::Snapshot, net, parse::{self, Outline}, store::{Refresh, Source, Store}};

pub enum Command {
    Add(String),
    Import(PathBuf),
    Refresh,
    Mark(Vec<i64>),
    Excerpt(i64),
    Quit,
}

pub enum Message {
    Data(Snapshot),
    Excerpt(i64, String),
    Status(String),
    Finished(usize, usize),
    Error(String),
}

pub fn subscriptions(command: Command) -> Result<Vec<Outline>> {
    match command {
        Command::Add(value) => {
            let url = parse::url(&value)?;
            Ok(vec![Outline::Feed(String::new(), url.into())])
        }
        Command::Import(path) => {
            ensure!(!path.as_os_str().is_empty(), "Enter an OPML file path");
            let name = path.display();
            let meta = path.metadata().with_context(|| format!("cannot open {name}"))?;
            ensure!(meta.is_file(), "{name} is not a regular file");
            ensure!(meta.len() <= 32 * 1024 * 1024, "OPML file {name} exceeds 32 MiB");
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

pub fn run(db: Store, commands: Receiver<Command>, ui: Sender<Message>, manual: bool) -> Result<()> {
    let (jobs, todo) = unbounded::<(String, Source)>();
    let (done, results) = unbounded();
    for _ in 0..5 {
        let todo = todo.clone();
        let done = done.clone();
        thread::spawn(move || {
            for (host, source) in todo {
                let mut retry = 0;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
                    net::fetch(&source, &mut retry)))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Feed parser failed")));
                if done.send(Fetched { host, id: source.id, result, retry }).is_err() { break; }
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
    ui.send(Message::Data(db.load()?))?;
    loop {
        if refresh.is_none() && Instant::now() >= next { refresh = Some(false); }
        if queue.is_empty() && active.is_empty() {
            if total > 0 {
                if dirty { ui.send(Message::Data(db.load()?))?; dirty = false; }
                ui.send(Message::Finished(total, errors))?;
                total = 0;
            }
            if let Some(force) = refresh.take() {
                for src in db.sources(force)? {
                    let host = parse::url(&src.url)?.host_str().unwrap_or_default().to_owned();
                    queue.push_back((host, src));
                }
                next = Instant::now() + Duration::from_secs(60);
                total = queue.len();
                errors = 0;
                if total > 0 { ui.send(Message::Status(format!("Refreshing {total} feeds…")))?; }
                else if force { ui.send(Message::Finished(0, 0))?; }
            }
        }
        // Only one in-flight feed per host. Keep unscheduled work out of the UI queue.
        while active.len() < 5 {
            let Some(i) = queue.iter().position(|(host, _)| !active.contains(host)) else { break };
            let job = queue.remove(i).unwrap();
            active.insert(job.0.clone());
            jobs.send(job).map_err(|_| anyhow::anyhow!("Refresh workers stopped"))?;
        }
        if dirty && last.elapsed() >= Duration::from_millis(800) {
            ui.send(Message::Data(db.load()?))?;
            dirty = false;
            last = Instant::now();
        }
        select! {
            recv(commands) -> command => match command {
                Err(_) | Ok(Command::Quit) => break,
                Ok(Command::Refresh) => {
                    if active.is_empty() { refresh = Some(true); }
                    else { ui.send(Message::Status("Refresh in progress…".into()))?; }
                }
                Ok(Command::Mark(ids)) => db.mark(&ids)?,
                Ok(Command::Excerpt(id)) => ui.send(Message::Excerpt(id, db.excerpt(id)?))?,
                Ok(cmd) => match subscriptions(cmd).and_then(|items| db.import(&items)) {
                    Ok(n) => {
                        ui.send(Message::Data(db.load()?))?;
                        ui.send(Message::Status(format!("Added {n} subscriptions")))?;
                        refresh = Some(false);
                    }
                    Err(error) => ui.send(Message::Error(parse::diagnostic(&error)))?,
                },
            },
            recv(results) -> result => {
                let f = result?;
                active.remove(&f.host);
                match f.result {
                    Ok(r) => {
                        dirty = true;
                        db.save(f.id, r)?;
                    }
                    Err(error) => {
                        db.failure(f.id, &error.to_string(), f.retry)?;
                        errors += 1;
                        dirty = true;
                    }
                }
            },
            default(Duration::from_millis(300)) => {}
        }
    }
    Ok(())
}
