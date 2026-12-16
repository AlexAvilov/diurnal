use std::{fs, path::Path, process::Command};

use anyhow::Result;
use rusqlite::{Connection, config::DbConfig};
use tempfile::tempdir;

fn reader(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_diurnal"));
    command.env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--refresh-only");
    command
}

fn launch(home: &Path) -> Result<String> {
    let output = reader(home).output()?;
    let message = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{message}");
    Ok(message)
}

#[test]
fn moves_library_and_images_once_including_pending_read_marks() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let old = home.join("data/folio");
    let new = home.join("data/diurnal");
    let database = new.join("diurnal.sqlite3");
    // Seed the previous layout using the real schema, with no feeds due.
    assert!(launch(home)?.is_empty());
    fs::rename(&new, &old)?;
    let original = old.join("folio.sqlite3");
    fs::rename(old.join("diurnal.sqlite3"), &original)?;
    let db = Connection::open(&original)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    db.execute_batch("
        INSERT INTO feeds(id,url,title,retry_after) VALUES(1,'http://127.0.0.1/feed','Daily',9999999999);
        INSERT INTO outlines(parent,feed,title) VALUES(0,1,'Daily');
        INSERT INTO articles(feed,uid,title,author,published,unread,snippet,excerpt)
            VALUES(1,'one','Yesterday','Sam',1,0,'sample','text');")?;
    drop(db);
    assert!(old.join("folio.sqlite3-wal").metadata()?.len() > 0);
    let images = home.join("cache/folio/images");
    fs::create_dir_all(&images)?;
    fs::write(images.join("thumb"), b"cached")?;
    #[cfg(unix)]
    let inodes = {
        use std::os::unix::fs::MetadataExt;
        (original.metadata()?.ino(), images.join("thumb").metadata()?.ino())
    };

    assert_eq!(launch(home)?, "Moved data & cache to Diurnal\n");
    assert!(!old.exists() && !home.join("cache/folio").exists());
    assert!(!new.join("folio.sqlite3").exists());
    let thumb = home.join("cache/diurnal/images/thumb");
    assert_eq!(fs::read(&thumb)?, b"cached");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(inodes, (database.metadata()?.ino(), thumb.metadata()?.ino()));
    }
    assert!(launch(home)?.is_empty());
    let db = Connection::open(database)?;
    let unread: i64 = db.query_row("SELECT unread FROM articles WHERE uid='one'", [], |r| r.get(0))?;
    assert_eq!(unread, 0);
    Ok(())
}

#[test]
fn existing_destinations_are_skipped_independently() -> Result<()> {
    for (data_exists, cache_exists, notice) in [
        (true, false, "Moved cache to Diurnal\n"),
        (false, true, "Moved library to Diurnal\n"),
        (true, true, ""),
    ] {
        let dir = tempdir()?;
        let home = dir.path();
        let folders = [("data", data_exists), ("cache", cache_exists)];
        for (name, exists) in folders {
            let root = home.join(name);
            fs::create_dir_all(root.join("folio"))?;
            fs::write(root.join("folio/marker"), "old")?;
            if exists {
                fs::create_dir(root.join("diurnal"))?;
                fs::write(root.join("diurnal/marker"), "new")?;
            }
        }
        assert_eq!(launch(home)?, notice);
        for (name, exists) in folders {
            let root = home.join(name);
            assert_eq!(root.join("folio").exists(), exists);
            if exists { assert_eq!(fs::read_to_string(root.join("folio/marker"))?, "old"); }
            assert_eq!(fs::read_to_string(root.join("diurnal/marker"))?, if exists { "new" } else { "old" });
        }
    }
    Ok(())
}

#[test]
fn open_library_stays_in_place_until_closed() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let old = home.join("data/folio");
    fs::create_dir_all(&old)?;
    let original = old.join("folio.sqlite3");
    let db = Connection::open(&original)?;
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE marker(id);")?;
    let output = reader(home).output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("Close the previous reader"));
    assert!(original.exists() && !home.join("data/diurnal").exists());
    drop(db);
    assert_eq!(launch(home)?, "Moved library to Diurnal\n");
    Ok(())
}
