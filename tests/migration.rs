use std::{fs, path::Path, process::Command};

use anyhow::Result;
use rusqlite::Connection;
use tempfile::tempdir;

fn reader(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_diurnal"));
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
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
fn leaves_other_applications_data_and_cache_untouched() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let data = home.join("data/folio");
    let cache = home.join("cache/folio/images");
    fs::create_dir_all(&data)?;
    fs::create_dir_all(&cache)?;
    let original = data.join("folio.sqlite3");
    Connection::open(&original)?.execute_batch("CREATE TABLE marker(id);")?;
    let before = fs::read(&original)?;
    fs::write(cache.join("image"), "original")?;
    for _ in 0..2 {
        assert!(launch(home)?.is_empty());
        assert_eq!(fs::read(&original)?, before);
        assert_eq!(fs::read_to_string(cache.join("image"))?, "original");
        assert!(home.join("data/diurnal/diurnal.sqlite3").is_file());
        assert!(!home.join("cache/diurnal").exists());
    }
    Ok(())
}
