use std::{env, fs, path::{Path, PathBuf}};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};

const DATABASE: &str = "diurnal.sqlite3";

pub struct Paths {
    pub database: PathBuf,
    pub images: PathBuf,
    pub notice: Option<&'static str>,
}

fn directory(var: &str, fallback: &str) -> Result<PathBuf> {
    let root = match env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(root) => root,
        None => PathBuf::from(env::var_os("HOME").context("Set HOME or XDG directories")?).join(fallback),
    };
    Ok(root.join("diurnal"))
}

fn create(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path).with_context(|| format!("cannot create {}", path.display()))
}

// A second launch must never replace a destination created during migration.
fn move_path(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    }
    #[cfg(not(target_os = "linux"))]
    {
        ensure!(!to.try_exists()?, "{} already exists", to.display());
        fs::rename(from, to)?;
    }
    Ok(())
}

fn checkpoint(path: &Path) -> Result<()> {
    // Open the existing journal first so SQLite recovers any uncheckpointed
    // writes. Refuse the move while the previous reader still has it open.
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::ZERO)?;
    db.execute_batch("PRAGMA schema_version; PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    ensure!(busy == 0, "library is busy");
    Ok(())
}

fn migrate(destination: &Path, library: bool) -> Result<bool> {
    let old = destination.with_file_name("folio");
    if destination.try_exists()? || !old.try_exists()? { return Ok(false); }
    ensure!(old.is_dir(), "{} is not a directory", old.display());

    // Rename the database before publishing the directory. An interrupted
    // move can then resume without ever opening a new, empty library.
    let original = old.join("folio.sqlite3");
    let renamed = old.join(DATABASE);
    let rename_db = library && original.try_exists()?;
    if rename_db {
        checkpoint(&original).with_context(|| format!(
            "cannot prepare {} for migration. Close the previous reader and retry", original.display()))?;
        move_path(&original, &renamed).context("cannot rename the library database")?;
    }
    if let Err(err) = move_path(&old, destination) {
        if rename_db {
            move_path(&renamed, &original).context("cannot restore the previous database name")?;
        }
        return Err(err).with_context(|| format!("cannot move {} to {}", old.display(), destination.display()));
    }
    Ok(true)
}

pub fn prepare(interactive: bool) -> Result<Paths> {
    let data = directory("XDG_DATA_HOME", ".local/share")?;
    let cache = directory("XDG_CACHE_HOME", ".cache")?;
    let moved_data = migrate(&data, true)?;
    let moved_cache = if cache == data {
        moved_data && cache.join("images").is_dir()
    } else {
        migrate(&cache, false)?
    };
    let notice = match (moved_data, moved_cache) {
        (true, true) => Some("Moved data & cache to Diurnal"),
        (true, false) => Some("Moved library to Diurnal"),
        (false, true) => Some("Moved cache to Diurnal"),
        (false, false) => None,
    };
    create(&data)?;
    let images = cache.join("images");
    if interactive { create(&images)?; }
    Ok(Paths { database: data.join(DATABASE), images, notice })
}
