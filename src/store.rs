use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    model::{Article, Details, Section, Snapshot},
    parse::{self, FeedOrigin, Outline, Parsed},
};

pub enum FolderEdit {
    Create(i64, String),
    Rename(i64, String),
    Delete(i64),
}

pub const MAX_WAIT: i64 = 24 * 60 * 60;

pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn now() -> i64 {
    now_millis() / 1000
}

pub fn age(unix: i64) -> String {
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
    pub local: bool,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

pub struct Refresh {
    pub parsed: Option<Parsed>,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub delay: i64,
}

pub struct Store(Connection);

#[cfg(unix)]
fn secure_library(path: &Path) -> Result<()> {
    use rustix::fs::{Mode, OFlags, fchmod, fstat, open};
    let mode = Mode::RUSR | Mode::WUSR;
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        if suffix.is_empty() {
            flags |= OFlags::CREATE;
        }
        let file = match open(&name, flags, mode) {
            Err(rustix::io::Errno::NOENT) if !suffix.is_empty() => continue,
            other => other?,
        };
        let stat = fstat(&file)?;
        anyhow::ensure!(
            rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file() && stat.st_nlink <= 1,
            "Expected a regular private library file"
        );
        // Leave owner permissions alone, including intentionally read-only files.
        let prior = Mode::from_raw_mode(stat.st_mode);
        if prior.intersects(Mode::RWXG | Mode::RWXO) {
            fchmod(&file, prior & mode)?;
        }
    }
    Ok(())
}

impl Store {
    pub fn read_only(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Self(db))
    }

    pub fn open(path: &Path) -> Result<Self> {
        // SQLite inherits the database mode for its WAL and shared-memory files.
        #[cfg(unix)]
        if path != Path::new(":memory:") {
            secure_library(path)?;
        }
        let mut db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=OFF;")?;
        // Serialize schema upgrades across concurrently starting readers.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS feeds (
              id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
              icon TEXT, error TEXT, etag TEXT, modified TEXT, next_fetch INTEGER DEFAULT 0,
              retry_after INTEGER DEFAULT 0
            );
            -- Older local_feeds rows recorded a DNS result, not operator consent.
            CREATE TABLE IF NOT EXISTS local_permissions (
              feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE
            );
        ",
        )?;
        // A second window can still hold the ID of a trimmed story or removed
        // membership. Preserve existing IDs and never recycle them after deletion.
        for (name, columns) in [
            (
                "outlines",
                "(
              id INTEGER PRIMARY KEY AUTOINCREMENT, parent INTEGER NOT NULL,
              feed INTEGER REFERENCES feeds(id), title TEXT NOT NULL
            );",
            ),
            (
                "articles",
                "(
              id INTEGER PRIMARY KEY AUTOINCREMENT, feed INTEGER NOT NULL REFERENCES feeds(id),
              uid TEXT NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL,
              link TEXT, thumb TEXT, lead TEXT, published INTEGER NOT NULL,
              unread INTEGER NOT NULL DEFAULT 1, snippet TEXT NOT NULL, excerpt TEXT NOT NULL,
              UNIQUE(feed, uid)
            );",
            ),
        ] {
            let legacy: Option<bool> = tx
                .query_row(
                    "SELECT instr(upper(sql),'AUTOINCREMENT')=0 FROM sqlite_schema
                 WHERE type='table' AND name=?1",
                    [name],
                    |row| row.get(0),
                )
                .optional()?;
            match legacy {
                None => tx.execute_batch(&format!("CREATE TABLE {name} {columns}"))?,
                Some(true) => tx.execute_batch(&format!(
                    "CREATE TABLE new_{name} {columns}
                     INSERT INTO new_{name} SELECT * FROM {name};
                     DROP TABLE {name};
                     ALTER TABLE new_{name} RENAME TO {name};"
                ))?,
                Some(false) => {}
            }
        }
        // Add the timestamp after the legacy table rebuild, which copies the old columns.
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('articles') WHERE name='saved_at')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            tx.execute_batch("ALTER TABLE articles ADD COLUMN saved_at INTEGER")?;
        }
        tx.execute_batch("
            CREATE UNIQUE INDEX IF NOT EXISTS membership ON outlines(parent, feed);
            CREATE INDEX IF NOT EXISTS by_feed ON outlines(feed);
            CREATE UNIQUE INDEX IF NOT EXISTS folder ON outlines(parent, title) WHERE feed IS NULL;
            CREATE TABLE IF NOT EXISTS outline_order (
              outline INTEGER PRIMARY KEY REFERENCES outlines(id) ON DELETE CASCADE,
              position INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS newest ON articles(published DESC, id DESC);
            CREATE INDEX IF NOT EXISTS read_by_feed ON articles(feed,published DESC,id DESC) WHERE unread=0;
            CREATE TABLE IF NOT EXISTS read_history (
              feed INTEGER NOT NULL REFERENCES feeds(id) ON DELETE CASCADE,
              uid TEXT NOT NULL, PRIMARY KEY(feed,uid)
            ) WITHOUT ROWID;
        ")?;
        let latest = now() + MAX_WAIT;
        tx.execute(
            "UPDATE feeds SET retry_after=min(retry_after,?1), next_fetch=min(next_fetch,?1)
                    WHERE retry_after>?1 OR next_fetch>?1",
            [latest],
        )?;
        tx.commit()?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        Ok(Self(db))
    }

    pub fn import(&self, outlines: &[Outline]) -> Result<usize> {
        self.import_into(outlines, 0)
    }

    pub fn import_into(&self, outlines: &[Outline], parent: i64) -> Result<usize> {
        fn insert(db: &Connection, list: &[Outline], parent: i64) -> Result<usize> {
            let mut added = 0;
            for item in list {
                match item {
                    Outline::Feed(title, url) | Outline::LocalFeed(title, url) => {
                        let host = parse::url(url)?.host_str().unwrap_or_default().to_owned();
                        db.execute(
                            "INSERT OR IGNORE INTO feeds(url,title) VALUES(?1,?2)",
                            params![url, host],
                        )?;
                        let subscribed: bool = db.query_row(
                            "SELECT EXISTS(
                            SELECT 1 FROM outlines o JOIN feeds f ON f.id=o.feed WHERE f.url=?1)",
                            [url],
                            |r| r.get(0),
                        )?;
                        if matches!(item, Outline::LocalFeed(..)) {
                            db.execute(
                                "INSERT OR IGNORE INTO local_permissions(feed) SELECT id FROM feeds WHERE url=?1",
                                [url],
                            )?;
                            // Restoring permission after an OPML import must
                            // leave the existing folder memberships alone.
                            if subscribed {
                                continue;
                            }
                        }
                        added += usize::from(!subscribed);
                        db.execute(
                            "INSERT OR IGNORE INTO outlines(parent,feed,title)
                            SELECT ?1,id,?2 FROM feeds WHERE url=?3",
                            params![parent, title, url],
                        )?;
                    }
                    Outline::Folder(title, children) => {
                        db.execute(
                            "INSERT OR IGNORE INTO outlines(parent,title) VALUES(?1,?2)",
                            params![parent, title],
                        )?;
                        let id = db.query_row(
                            "SELECT id FROM outlines
                            WHERE parent=?1 AND title=?2 AND feed IS NULL",
                            params![parent, title],
                            |r| r.get(0),
                        )?;
                        added += insert(db, children, id)?;
                    }
                }
            }
            Ok(added)
        }
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        if parent != 0 {
            Self::folder_parent(&tx, parent)?;
        }
        let count = insert(&tx, outlines, parent)?;
        tx.commit()?;
        Ok(count)
    }

    fn folder_parent(db: &Connection, id: i64) -> Result<i64> {
        db.query_row(
            "SELECT parent FROM outlines WHERE id=?1 AND feed IS NULL",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .context("Folder no longer exists")
    }

    fn children(db: &Connection, parent: i64) -> Result<Vec<i64>> {
        Ok(db
            .prepare(
                "SELECT o.id
            FROM outlines o LEFT JOIN outline_order p ON p.outline=o.id
            WHERE o.parent=?1 ORDER BY p.position IS NULL, p.position, o.id",
            )?
            .query_map([parent], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn save_order(db: &Connection, ids: &[i64]) -> Result<()> {
        let mut save =
            db.prepare("INSERT OR REPLACE INTO outline_order(outline,position) VALUES(?1,?2)")?;
        for (position, key) in ids.iter().enumerate() {
            save.execute(params![key, position as i64])?;
        }
        Ok(())
    }

    pub fn edit_folder(&self, edit: FolderEdit) -> Result<Option<i64>> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let mut focus = None;
        match edit {
            FolderEdit::Create(parent, name) => {
                let mut ancestor = parent;
                for _ in 1..64 {
                    if ancestor == 0 {
                        break;
                    }
                    ancestor = Self::folder_parent(&tx, ancestor)?;
                }
                anyhow::ensure!(ancestor == 0, "OPML supports up to 64 folder levels");
                let name = parse::clean(&name);
                anyhow::ensure!(!name.is_empty(), "Enter a folder name");
                let added = tx.execute(
                    "INSERT OR IGNORE INTO outlines(parent,title) VALUES(?1,?2)",
                    params![parent, name],
                )?;
                anyhow::ensure!(added == 1, "Folder already exists here");
                focus = Some(tx.last_insert_rowid());
            }
            FolderEdit::Rename(id, name) => {
                Self::folder_parent(&tx, id)?;
                let name = parse::clean(&name);
                anyhow::ensure!(!name.is_empty(), "Enter a folder name");
                let changed = tx.execute(
                    "UPDATE OR IGNORE outlines SET title=?1 WHERE id=?2",
                    params![name, id],
                )?;
                anyhow::ensure!(changed == 1, "Folder already exists here");
            }
            FolderEdit::Delete(id) => {
                let parent = Self::folder_parent(&tx, id)?;
                let mut siblings = Self::children(&tx, parent)?;
                let index = siblings
                    .iter()
                    .position(|&key| key == id)
                    .context("Folder no longer exists")?;
                // Splice children into the old position. When the parent already
                // has the same feed, keep its existing membership and position.
                tx.execute("DELETE FROM outlines WHERE id=?1", [id])?;
                tx.execute(
                    "DELETE FROM outlines WHERE parent=?1 AND feed IN
                    (SELECT feed FROM outlines WHERE parent=?2 AND feed IS NOT NULL)",
                    [id, parent],
                )?;
                let children = Self::children(&tx, id)?;
                let moved = tx.execute(
                    "UPDATE OR IGNORE outlines SET parent=?1 WHERE parent=?2",
                    [parent, id],
                )?;
                anyhow::ensure!(
                    moved == children.len(),
                    "Duplicate folder name above. Rename one folder first."
                );
                // Stay near the contents that just moved, including in a
                // collapsed folder. Fall back to a neighbour at the root.
                focus = children
                    .first()
                    .copied()
                    .or_else(|| (parent != 0).then_some(parent))
                    .or_else(|| siblings.get(index + 1).copied())
                    .or_else(|| index.checked_sub(1).map(|i| siblings[i]));
                siblings.splice(index..=index, children);
                Self::save_order(&tx, &siblings)?;
            }
        }
        tx.commit()?;
        Ok(focus)
    }

    // Keep the original OPML order until the user moves a sibling. New
    // subscriptions then follow the ordered group. Children stay attached.
    pub fn move_outline(&self, id: i64, down: bool) -> Result<Option<Vec<Section>>> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let parent = tx
            .query_row("SELECT parent FROM outlines WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .context("Sidebar changed in another window")?;
        let mut siblings = Self::children(&tx, parent)?;
        let i = siblings
            .iter()
            .position(|&key| key == id)
            .context("Sidebar changed in another window")?;
        let j = if down { i + 1 } else { i.saturating_sub(1) };
        if j == i || j == siblings.len() {
            return Ok(None);
        }
        siblings.swap(i, j);
        Self::save_order(&tx, &siblings)?;
        tx.commit()?;
        Ok(Some(self.load_tree()?))
    }

    pub fn unsubscribe(&self, outline: i64) -> Result<()> {
        // Only remove this membership. Keep the archive and any other folders.
        let removed = self.0.execute(
            "DELETE FROM outlines WHERE id=?1 AND feed IS NOT NULL",
            [outline],
        )?;
        anyhow::ensure!(removed != 0, "Feed already removed in another window");
        Ok(())
    }

    pub fn sources(&self, manual: bool) -> Result<Vec<Source>> {
        let mut st = self.0.prepare(
            "SELECT id,url,etag,modified,EXISTS(SELECT 1 FROM local_permissions WHERE feed=feeds.id) FROM feeds
            WHERE retry_after<=?1 AND (?2 OR next_fetch<=?1)
            AND EXISTS (SELECT 1 FROM outlines WHERE feed=feeds.id) ORDER BY next_fetch,id",
        )?;
        let rows = st.query_map(params![now(), manual], |r| {
            Ok(Source {
                id: r.get(0)?,
                url: r.get(1)?,
                etag: r.get(2)?,
                modified: r.get(3)?,
                local: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn retry_notice(&self) -> Result<String> {
        let (n, first): (i64, Option<i64>) = self.0.query_row(
            "SELECT count(*),min(retry_after) FROM feeds WHERE retry_after>?1
             AND EXISTS (SELECT 1 FROM outlines WHERE feed=feeds.id)",
            [now()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(first.map_or_else(String::new, |time| {
            format!(
                " · {} on publisher hold until {}",
                crate::count(n as usize, "feed"),
                httpdate::fmt_http_date(UNIX_EPOCH + std::time::Duration::from_secs(time as u64))
            )
        }))
    }

    pub fn failure(&self, feed: i64, message: &str, retry_after: i64) -> Result<()> {
        self.0.execute(
            "UPDATE feeds SET error=?2, next_fetch=?3, retry_after=?4 WHERE id=?1",
            params![
                feed,
                parse::clean(message),
                now() + 1800,
                retry_after.min(now() + MAX_WAIT)
            ],
        )?;
        Ok(())
    }

    // A 304 still updates validators and timing, but usually leaves the UI alone.
    pub fn save(&self, id: i64, result: Refresh) -> Result<bool> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let changed = result.parsed.is_some()
            || tx.query_row(
                "SELECT error IS NOT NULL FROM feeds WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )?;
        tx.execute(
            "UPDATE feeds SET error=NULL, retry_after=0, next_fetch=?2,
            etag=CASE WHEN ?5 THEN coalesce(?3,etag) ELSE ?3 END,
            modified=CASE WHEN ?5 THEN coalesce(?4,modified) ELSE ?4 END WHERE id=?1",
            params![
                id,
                now() + result.delay.min(MAX_WAIT),
                result.etag,
                result.modified,
                result.parsed.is_none()
            ],
        )?;
        if let Some(parsed) = result.parsed {
            tx.execute(
                "UPDATE feeds SET title=coalesce(nullif(?2,''),title), icon=?3 WHERE id=?1",
                params![id, parsed.title, parsed.icon],
            )?;
            let mut stmt = tx.prepare("INSERT INTO articles
                (feed,uid,title,author,link,thumb,lead,published,snippet,excerpt)
                SELECT ?1,?2,?3,?4,?5,?6,?7,coalesce(?8,?9),?10,?11
                WHERE NOT EXISTS (SELECT 1 FROM read_history WHERE feed=?1 AND uid=?2)
                ON CONFLICT(feed,uid) DO UPDATE SET title=excluded.title,author=excluded.author,
                link=excluded.link,thumb=excluded.thumb,lead=excluded.lead,
                published=coalesce(?8,articles.published),snippet=excluded.snippet,excerpt=excluded.excerpt")?;
            let fetched = now();
            for item in parsed.entries.into_iter().rev() {
                let snippet: String = item.excerpt.chars().take(420).collect();
                stmt.execute(params![
                    id,
                    item.key,
                    item.title,
                    item.author,
                    item.link,
                    item.thumb,
                    item.lead,
                    item.published,
                    fetched,
                    snippet,
                    item.excerpt
                ])?;
            }
            // Roll back the whole refresh, including its validators, instead
            // of deleting unread stories or silently accepting a partial feed.
            let unread: i64 = tx.query_row(
                "SELECT count(*) FROM articles WHERE feed=?1 AND unread=1",
                [id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                unread <= 10_000,
                "Over 10,000 unread items. Mark some read and refresh."
            );
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn mark(&self, ids: &[i64]) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare("UPDATE articles SET unread=0 WHERE id=?1")?;
            for id in ids {
                stmt.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mark_unread(&self, id: i64) -> Result<()> {
        let updated = self
            .0
            .execute("UPDATE articles SET unread=1 WHERE id=?1", [id])?;
        anyhow::ensure!(updated != 0, "Story no longer available");
        Ok(())
    }

    pub fn set_saved(&self, id: i64, stamp: Option<i64>) -> Result<Option<i64>> {
        // Milliseconds distinguish successive saves even when reviewing quickly.
        // Preserve the first save time if a second window also saves this story.
        self.0
            .query_row(
                "UPDATE articles SET saved_at=CASE WHEN ?2 IS NOT NULL THEN coalesce(saved_at,?2) END
                 WHERE id=?1 RETURNING saved_at",
                params![id, stamp],
                |row| row.get(0),
            )
            .optional()?
            .context("Story no longer available")
    }

    // Run after the last queued mark. Only the feed and hashed entry ID
    // survive for older stories, so a repeated item cannot return as unread.
    pub fn trim_history(&self) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let added = tx.execute(
            "INSERT INTO read_history(feed,uid)
            SELECT feed,uid FROM (
                SELECT feed,uid,row_number() OVER (
                    PARTITION BY feed ORDER BY published DESC,id DESC
                ) AS rank FROM articles WHERE unread=0 AND saved_at IS NULL
            ) WHERE rank > 500",
            [],
        )?;
        if added > 0 {
            tx.execute(
                "DELETE FROM articles WHERE unread=0 AND saved_at IS NULL AND EXISTS (
                SELECT 1 FROM read_history h WHERE h.feed=articles.feed AND h.uid=articles.uid
            )",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn excerpt(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row("SELECT excerpt FROM articles WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    fn ordered_outlines(&self) -> rusqlite::Result<rusqlite::Statement<'_>> {
        self.0.prepare("WITH RECURSIVE ordered(id,parent,pos) AS (
            SELECT o.id,o.parent,printf('%d%016x',p.position IS NULL,coalesce(p.position,o.id))
            FROM outlines o LEFT JOIN outline_order p ON p.outline=o.id
        ), tree(id,sort,depth) AS (
            SELECT id,pos,0 FROM ordered WHERE parent=0
            UNION ALL SELECT o.id,t.sort||o.pos,t.depth+1 FROM ordered o JOIN tree t ON o.parent=t.id
        ) SELECT o.id,o.parent,o.feed,coalesce(nullif(o.title,''),f.title,''),f.error,f.icon,f.url,tree.depth
          FROM tree JOIN outlines o ON o.id=tree.id LEFT JOIN feeds f ON f.id=o.feed
          ORDER BY tree.sort")
    }

    pub fn export(&self, path: &Path) -> Result<()> {
        use std::{fmt::Write as _, io::Write as _};
        fn escape(s: &str) -> String {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        }
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\">\n  <head><title>Diurnal subscriptions</title></head>\n  <body>\n",
        );
        let mut open = 0;
        let mut st = self.ordered_outlines()?;
        let mut rows = st.query([])?;
        loop {
            let row = rows.next()?;
            let depth = match row {
                Some(r) => usize::from(r.get::<_, u16>(7)?),
                None => 0,
            };
            while open > depth {
                open -= 1;
                writeln!(xml, "{}</outline>", "  ".repeat(open + 2))?;
            }
            let Some(row) = row else { break };
            let title = escape(&row.get::<_, String>(3)?);
            write!(xml, "{}<outline text=\"{title}\"", "  ".repeat(depth + 2))?;
            if let Some(url) = row.get::<_, Option<String>>(6)? {
                writeln!(xml, " type=\"rss\" xmlUrl=\"{}\"/>", escape(&url))?;
            } else {
                xml.push_str(">\n");
                open += 1;
            }
        }
        xml.push_str("  </body>\n</opml>\n");
        // Feed URLs can include private tokens. Never overwrite a backup.
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))
            .with_context(|| format!("cannot export to {}", path.display()))?;
        file.write_all(xml.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)
            .with_context(|| format!("cannot export to {}", path.display()))?;
        Ok(())
    }

    fn load_tree(&self) -> Result<Vec<Section>> {
        // Reconstruct permissions from the subscription, never from a URL
        // supplied in a feed body. Share one origin across all its resources.
        let mut origins = HashMap::new();
        let mut feeds = self.0.prepare(
            "SELECT id,url,local_permissions.feed IS NOT NULL
            FROM feeds LEFT JOIN local_permissions ON local_permissions.feed=feeds.id
             WHERE EXISTS (SELECT 1 FROM outlines WHERE feed=feeds.id)",
        )?;
        let mut rows = feeds.query([])?;
        while let Some(row) = rows.next()? {
            let url = parse::url(&row.get::<_, String>(1)?)?;
            origins.insert(
                row.get::<_, i64>(0)?,
                Arc::new(FeedOrigin::new(&url, row.get(2)?)),
            );
        }
        let resource = |id: i64, url: Option<String>| origins.get(&id)?.resource(url?);
        let mut sections = Section::pinned();
        let mut indices = HashMap::new();
        let mut st = self.ordered_outlines()?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let parent = indices.get(&row.get::<_, i64>(1)?).copied();
            let feed: Option<i64> = row.get(2)?;
            let icon = row.get(5)?;
            let depth = row.get(7)?;
            indices.insert(id, sections.len());
            sections.push(Section {
                id,
                parent,
                depth,
                name: row.get(3)?,
                error: row.get(4)?,
                icon: feed.and_then(|id| resource(id, icon)),
                expanded: feed.is_none().then_some(false),
                feeds: feed.into_iter().collect(),
                unread: 0,
            });
        }
        for i in (1..sections.len()).rev() {
            if let Some(p) = sections[i].parent {
                let (ancestors, child) = sections.split_at_mut(i);
                ancestors[p].feeds.extend(&child[0].feeds);
            }
        }
        Ok(sections)
    }

    pub fn active_count(&self) -> Result<usize> {
        let n: i64 = self.0.query_row(
            "SELECT count(*) FROM articles a WHERE a.saved_at IS NOT NULL
              OR EXISTS (SELECT 1 FROM outlines o WHERE o.feed=a.feed)",
            [],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    pub fn load(&self) -> Result<Snapshot> {
        let tx = self.0.unchecked_transaction()?;
        let sections = self.load_tree()?;
        let articles = tx
            .prepare(
                "SELECT a.id,a.feed,a.published,a.unread,a.saved_at,sub.feed IS NULL
                 FROM articles a
                 LEFT JOIN (SELECT DISTINCT feed FROM outlines WHERE feed IS NOT NULL) sub
                   ON sub.feed=a.feed
                 WHERE sub.feed IS NOT NULL OR a.saved_at IS NOT NULL
                 ORDER BY a.published DESC,a.id DESC",
            )?
            .query_map([], |row| {
                Ok(Article {
                    id: row.get(0)?,
                    feed: row.get(1)?,
                    published: row.get(2)?,
                    unread: row.get(3)?,
                    saved_at: row.get(4)?,
                    detached: row.get(5)?,
                    details: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(Snapshot { sections, articles })
    }

    pub fn details(&self, id: i64) -> Result<Details> {
        let mut stmt = self.0.prepare_cached(
            "SELECT f.url,l.feed IS NOT NULL,f.title,a.title,author,link,thumb,lead,snippet
             FROM articles a JOIN feeds f ON f.id=a.feed
             LEFT JOIN local_permissions l ON l.feed=f.id WHERE a.id=?1",
        )?;
        let mut rows = stmt.query([id])?;
        let Some(row) = rows.next()? else {
            return Ok(Details {
                title: "Story no longer in your library".into(),
                ..Details::default()
            });
        };
        let url = parse::url(&row.get::<_, String>(0)?)?;
        let origin = Arc::new(FeedOrigin::new(&url, row.get(1)?));
        let resource = |i| -> rusqlite::Result<_> {
            Ok(row
                .get::<_, Option<String>>(i)?
                .and_then(|url| origin.resource(url)))
        };
        Ok(Details {
            feed_title: row.get(2)?,
            title: row.get(3)?,
            author: row.get(4)?,
            link: resource(5)?,
            thumb: resource(6)?,
            lead_image: resource(7)?,
            snippet: row.get(8)?,
            ..Details::default()
        })
    }
}
