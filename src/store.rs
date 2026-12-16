use std::{collections::HashMap, path::Path, sync::Arc, time::{SystemTime, UNIX_EPOCH}};

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::{
    model::{Article, Section, Snapshot},
    parse::{self, FeedOrigin, Outline, Parsed},
};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

fn age(unix: i64) -> String {
    let s = now().saturating_sub(unix);
    match s {
        ..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

#[derive(Debug)]
pub struct Source {
    pub id: i64,
    pub url: String,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

pub struct Refresh {
    pub local: bool,
    pub parsed: Option<Parsed>,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub delay: i64,
}

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS feeds (
              id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
              icon TEXT, error TEXT, etag TEXT, modified TEXT, next_fetch INTEGER DEFAULT 0,
              retry_after INTEGER DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS local_feeds (
              feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS outlines (
              id INTEGER PRIMARY KEY, parent INTEGER NOT NULL,
              feed INTEGER REFERENCES feeds(id), title TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS membership ON outlines(parent, feed);
            CREATE UNIQUE INDEX IF NOT EXISTS folder ON outlines(parent, title) WHERE feed IS NULL;
            CREATE TABLE IF NOT EXISTS articles (
              id INTEGER PRIMARY KEY, feed INTEGER NOT NULL REFERENCES feeds(id),
              uid TEXT NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL,
              link TEXT, thumb TEXT, lead TEXT, published INTEGER NOT NULL,
              unread INTEGER NOT NULL DEFAULT 1, snippet TEXT NOT NULL, excerpt TEXT NOT NULL,
              UNIQUE(feed, uid)
            );
            CREATE INDEX IF NOT EXISTS newest ON articles(published DESC, id DESC);
        ")?;
        Ok(Self(db))
    }

    pub fn import(&self, outlines: &[Outline]) -> Result<usize> {
        fn insert(db: &Connection, list: &[Outline], parent: i64) -> Result<usize> {
            let mut added = 0;
            for item in list {
                match item {
                    Outline::Feed(title, url) => {
                        let host = parse::url(url)?.host_str().unwrap_or_default().to_owned();
                        added += db.execute("INSERT OR IGNORE INTO feeds(url,title) VALUES(?1,?2)",
                            params![url, host])?;
                        db.execute("INSERT OR IGNORE INTO outlines(parent,feed,title)
                            SELECT ?1,id,?2 FROM feeds WHERE url=?3", params![parent, title, url])?;
                    }
                    Outline::Folder(title, children) => {
                        db.execute("INSERT OR IGNORE INTO outlines(parent,title) VALUES(?1,?2)",
                            params![parent, title])?;
                        let id = db.query_row("SELECT id FROM outlines
                            WHERE parent=?1 AND title=?2 AND feed IS NULL",
                            params![parent, title], |r| r.get(0))?;
                        added += insert(db, children, id)?;
                    }
                }
            }
            Ok(added)
        }
        let tx = self.0.unchecked_transaction()?;
        let count = insert(&tx, outlines, 0)?;
        tx.commit()?;
        Ok(count)
    }

    pub fn sources(&self, manual: bool) -> Result<Vec<Source>> {
        let mut st = self.0.prepare("SELECT id,url,etag,modified FROM feeds
            WHERE retry_after<=?1 AND (?2 OR next_fetch<=?1) ORDER BY next_fetch,id")?;
        let rows = st.query_map(params![now(), manual], |r| Ok(Source {
            id: r.get(0)?, url: r.get(1)?, etag: r.get(2)?, modified: r.get(3)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn failure(&self, feed: i64, message: &str, retry_after: i64) -> Result<()> {
        self.0.execute("UPDATE feeds SET error=?2, next_fetch=?3, retry_after=?4 WHERE id=?1",
            params![feed, parse::clean(message), now()+1800, retry_after])?;
        Ok(())
    }

    pub fn save(&self, id: i64, result: Refresh) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        if result.local {
            tx.execute("INSERT OR IGNORE INTO local_feeds(feed) VALUES(?1)", [id])?;
        } else {
            tx.execute("DELETE FROM local_feeds WHERE feed=?1", [id])?;
        }
        tx.execute("UPDATE feeds SET error=NULL, retry_after=0, next_fetch=?2,
            etag=CASE WHEN ?5 THEN coalesce(?3,etag) ELSE ?3 END,
            modified=CASE WHEN ?5 THEN coalesce(?4,modified) ELSE ?4 END WHERE id=?1",
            params![id, now()+result.delay, result.etag, result.modified, result.parsed.is_none()])?;
        if let Some(parsed) = result.parsed {
            tx.execute("UPDATE feeds SET title=coalesce(nullif(?2,''),title), icon=?3 WHERE id=?1",
                params![id, parsed.title, parsed.icon])?;
            let mut stmt = tx.prepare("INSERT INTO articles
                (feed,uid,title,author,link,thumb,lead,published,snippet,excerpt)
                VALUES(?1,?2,?3,?4,?5,?6,?7,coalesce(?8,?9),?10,?11)
                ON CONFLICT(feed,uid) DO UPDATE SET title=excluded.title,author=excluded.author,
                link=excluded.link,thumb=excluded.thumb,lead=excluded.lead,
                published=coalesce(?8,articles.published),snippet=excluded.snippet,excerpt=excluded.excerpt")?;
            let fetched = now();
            for item in parsed.entries.into_iter().rev() {
                let snippet: String = item.excerpt.chars().take(420).collect();
                stmt.execute(params![id,item.key,item.title,item.author,item.link,item.thumb,item.lead,
                    item.published,fetched,snippet,item.excerpt])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mark(&self, ids: &[i64]) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare("UPDATE articles SET unread=0 WHERE id=?1")?;
            for id in ids { stmt.execute([id])?; }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn excerpt(&self, id: i64) -> Result<String> {
        Ok(self.0.query_row("SELECT excerpt FROM articles WHERE id=?1", [id], |r| r.get(0))?)
    }

    pub fn load(&self) -> Result<Snapshot> {
        // Reconstruct permissions from the subscription, never from a URL
        // supplied in a feed body. Share one origin across all its resources.
        let mut origins = HashMap::new();
        let mut feeds = self.0.prepare("SELECT id,url,local_feeds.feed IS NOT NULL
            FROM feeds LEFT JOIN local_feeds ON local_feeds.feed=feeds.id")?;
        let mut rows = feeds.query([])?;
        while let Some(row) = rows.next()? {
            let url = parse::url(&row.get::<_, String>(1)?)?;
            origins.insert(row.get::<_, i64>(0)?, Arc::new(FeedOrigin::new(&url, row.get(2)?)));
        }
        let resource = |id: i64, url: Option<String>| origins.get(&id)?.resource(url?);
        let mut sections = vec![Section { name: "Newsfeed".into(), ..Section::default() }];
        let mut indices = HashMap::new();
        let mut st = self.0.prepare("WITH RECURSIVE tree(id,sort) AS (
            SELECT id,printf('%016x',id) FROM outlines WHERE parent=0
            UNION ALL SELECT o.id,t.sort||printf('%016x',o.id)
            FROM outlines o JOIN tree t ON o.parent=t.id
        ) SELECT o.id,o.parent,o.feed,coalesce(nullif(o.title,''),f.title,''),f.error,f.icon
          FROM tree JOIN outlines o ON o.id=tree.id LEFT JOIN feeds f ON f.id=o.feed
          ORDER BY tree.sort")?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let parent = indices.get(&row.get::<_, i64>(1)?).copied();
            let feed: Option<i64> = row.get(2)?;
            let icon = row.get(5)?;
            let depth = parent.map_or(0, |p: usize| sections[p].depth + 1);
            indices.insert(id, sections.len());
            sections.push(Section {
                id, parent, depth, name: row.get(3)?, error: row.get(4)?,
                icon: feed.and_then(|id| resource(id, icon)),
                expanded: feed.is_none().then_some(false),
                feeds: feed.into_iter().collect(), unread: 0,
            });
        }
        for i in (1..sections.len()).rev() {
            if let Some(p) = sections[i].parent {
                let (ancestors, child) = sections.split_at_mut(i);
                ancestors[p].feeds.extend(&child[0].feeds);
            }
        }
        // Keep the long body on disk until the user opens the story.
        let mut st = self.0.prepare("SELECT a.id,feed,f.title,a.title,author,link,thumb,lead,
            published,unread,snippet FROM articles a JOIN feeds f ON f.id=feed
            ORDER BY published DESC,a.id DESC")?;
        let articles = st.query_map([], |r| {
            let feed = r.get(1)?;
            Ok(Article {
                id: r.get(0)?, feed, feed_title: r.get(2)?, title: r.get(3)?,
                author: r.get(4)?, link: resource(feed, r.get(5)?), thumb: resource(feed, r.get(6)?),
                lead_image: resource(feed, r.get(7)?), age: age(r.get(8)?), unread: r.get(9)?,
                snippet: r.get(10)?, ..Article::default()
            })
        })?.collect::<rusqlite::Result<_>>()?;
        Ok(Snapshot { sections, articles })
    }
}
