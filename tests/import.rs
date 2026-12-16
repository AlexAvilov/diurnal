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
            .arg("--import").arg(&path).output().unwrap();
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
