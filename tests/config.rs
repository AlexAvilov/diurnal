use std::{fs, process::Command};
use tempfile::tempdir;

#[test]
fn config_defaults_overrides_and_errors() {
    let dir = tempdir().unwrap();
    let home = dir.path();
    let run = |args: &[&str], xdg: &str| {
        Command::new(env!("CARGO_BIN_EXE_diurnal"))
            .current_dir(home)
            .env("HOME", home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("XDG_CONFIG_HOME", xdg)
            .args(args)
            .arg("--refresh-only")
            .output()
            .unwrap()
    };
    let xdg = home.join("xdg");
    let root = xdg.to_str().unwrap();
    assert!(run(&[], root).status.success());
    assert!(!xdg.exists());
    fs::create_dir_all(xdg.join("diurnal")).unwrap();
    let config = xdg.join("diurnal/config.toml");
    fs::write(&config, "preview_lines = 0").unwrap();
    let error = run(&[], root);
    assert!(!error.status.success());
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains(config.to_str().unwrap()) && error.contains("preview_lines"));
    fs::write(
        home.join("custom.toml"),
        include_str!("../config.example.toml"),
    )
    .unwrap();
    for args in [
        &["-c", "custom.toml"][..],
        &["--config", "custom.toml"],
        &["--config=custom.toml"],
    ] {
        assert!(run(args, root).status.success());
    }
    assert!(!run(&["--config", "missing.toml"], root).status.success());
    assert!(!home.join("missing.toml").exists());
    fs::write(&config, "images = false").unwrap();
    assert!(run(&[], root).status.success());
    for count in [0, 2, 500] {
        fs::write(&config, format!("saved_reminder = {count}")).unwrap();
        assert!(run(&[], root).status.success());
    }
    fs::write(&config, "saved_reminder = -1").unwrap();
    assert!(!run(&[], root).status.success());
    for protocol in ["kitty", "sixel", "halfblocks"] {
        fs::write(&config, format!("image_protocol = \"{protocol}\"")).unwrap();
        let output = run(&[], root);
        assert!(output.status.success());
        assert!(!output.stdout.contains(&0x1b));
    }
    fs::write(&config, "image_protocol = \"unknown\"").unwrap();
    assert!(!run(&[], root).status.success());
    let fallback = home.join(".config/diurnal");
    fs::create_dir_all(&fallback).unwrap();
    fs::write(fallback.join("config.toml"), "unexpected_key = true").unwrap();
    assert!(!run(&[], "relative").status.success());
    fs::write(fallback.join("config.toml"), "unread_only = true").unwrap();
    assert!(run(&[], "").status.success());
}
