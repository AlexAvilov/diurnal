use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

const DATABASE: &str = "diurnal.sqlite3";

pub struct Paths {
    pub database: PathBuf,
    pub images: PathBuf,
}

pub fn directory(var: &str, fallback: &str) -> Result<PathBuf> {
    let root = match env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(root) => root,
        None => PathBuf::from(env::var_os("HOME").context("Set HOME or XDG directories")?)
            .join(fallback),
    };
    Ok(root.join("diurnal"))
}

pub fn create(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

pub fn database() -> Result<PathBuf> {
    Ok(directory("XDG_DATA_HOME", ".local/share")?.join(DATABASE))
}

pub fn prepare(interactive: bool) -> Result<Paths> {
    let database = database()?;
    let cache = directory("XDG_CACHE_HOME", ".cache")?;
    create(database.parent().unwrap())?;
    let images = cache.join("images");
    if interactive {
        create(&images)?;
    }
    Ok(Paths { database, images })
}
