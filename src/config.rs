use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::paths;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageProtocol {
    Kitty,
    Sixel,
    #[default]
    Halfblocks,
}

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub auto_update: bool,
    pub unread_only: bool,
    pub saved_reminder: usize,
    pub preview_lines: u16,
    pub images: bool,
    pub animate_gifs: bool,
    pub image_protocol: Option<ImageProtocol>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_update: true,
            unread_only: false,
            saved_reminder: 200,
            preview_lines: 10,
            images: true,
            animate_gifs: true,
            image_protocol: None,
        }
    }
}

pub fn load(custom: Option<PathBuf>, interactive: bool) -> Result<Config> {
    let default = custom.is_none();
    let path = match custom {
        Some(path) => path,
        None => paths::directory("XDG_CONFIG_HOME", ".config")?.join("config.toml"),
    };
    let read = || -> Result<Config> {
        let text = match fs::read_to_string(&path) {
            Err(e) if default && e.kind() == ErrorKind::NotFound => {
                if !interactive {
                    return Ok(Config::default());
                }
                paths::create(path.parent().unwrap())?;
                match fs::File::create_new(&path) {
                    Ok(mut file) => {
                        file.write_all(include_bytes!("../config.example.toml"))?;
                        return Ok(Config::default());
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => fs::read_to_string(&path)?,
                    Err(e) => return Err(e.into()),
                }
            }
            other => other?,
        };
        let config: Config = toml::from_str(&text)?;
        ensure!(config.preview_lines > 0, "preview_lines must be positive");
        Ok(config)
    };
    read().with_context(|| format!("configuration {}", path.display()))
}
