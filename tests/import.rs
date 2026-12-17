use std::{fs, process::Command};
use tempfile::tempdir;

#[test]
fn cli_import_names_problem_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("my export.opml");
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_diurnal"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("XDG_CACHE_HOME", dir.path().join("cache"))
            .arg("--import")
            .arg(&path)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(&path.display().to_string()), "{error}");
        error
    };
    let missing = run();
    assert!(missing.contains(&fs::metadata(&path).unwrap_err().to_string()));
    fs::write(&path, [0xff]).unwrap();
    assert!(run().contains("cannot read"));
    fs::write(&path, "<opml>").unwrap();
    assert!(run().contains("cannot parse"));
}

#[test]
fn export_works_without_a_terminal_and_never_creates_a_library() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("feeds.opml");
    let database = dir.path().join("data/diurnal/diurnal.sqlite3");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_diurnal"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .arg("--export")
            .arg(&file)
            .output()
            .unwrap()
    };
    assert!(!run().status.success());
    assert!(!file.exists() && !database.exists());
    assert!(
        Command::new(env!("CARGO_BIN_EXE_diurnal"))
            .env("XDG_DATA_HOME", dir.path().join("data"))
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .arg("--refresh-only")
            .output()
            .unwrap()
            .status
            .success()
    );
    // A saved feed on cooldown can be reimported without making a request.
    rusqlite::Connection::open(&database).unwrap().execute(
        "INSERT INTO feeds(url,title,retry_after) VALUES('https://example.org/feed','Saved',9999999999)", []
    ).unwrap();
    let input = dir.path().join("mixed.opml");
    fs::write(
        &input,
        r#"<opml><body><outline text="Group">
        <outline text="Good" xmlUrl="https://example.org/feed"/>
        <outline text="Bad" xmlUrl="file:///invalid"/></outline></body></opml>"#,
    )
    .unwrap();
    let imported = Command::new(env!("CARGO_BIN_EXE_diurnal"))
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .arg("--refresh-only")
        .arg("--import")
        .arg(&input)
        .output()
        .unwrap();
    assert!(imported.status.success());
    assert!(
        String::from_utf8(imported.stderr)
            .unwrap()
            .contains("Skipped 1 invalid feed")
    );
    assert!(run().status.success());
    let output = fs::read_to_string(&file).unwrap();
    assert!(output.contains("Group") && output.contains("Good") && !output.contains("Bad"));
    assert!(!run().status.success());
}
