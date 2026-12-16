use std::{
    collections::{HashMap, HashSet, VecDeque},
    env, fs, io::Cursor, path::{Path, PathBuf}, thread,
    time::{Duration, Instant},
};
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use image::{DynamicImage, ImageReader, Limits, imageops::FilterType};
use ratatui::{buffer::Buffer, crossterm::terminal::window_size, layout::{Rect, Size}, widgets::Widget};
use ratatui_image::{
    protocol::{halfblocks::Halfblocks, kitty::Kitty},
    sliced::{SlicedImage, SlicedProtocol},
};
use crate::{net, parse::{self, Resource}};

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    resource: Resource,
    size: Size,
    cell: (u32, u32),
}

struct Request {
    key: Key,
    id: u32,
}

struct Picture {
    dims: (u32, u32),
    image: SlicedProtocol,
    bytes: usize,
}

const MAX_FILE: u64 = 10 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(7 * 86400);

fn expire(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let digest = name.split('.').next().unwrap_or_default();
        if digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit())
            && (digest == name || name.ends_with(".tmp"))
            && let Ok(time) = entry.metadata().and_then(|m| m.modified())
            && time.elapsed().is_ok_and(|age| age >= LIFETIME) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let (w, h) = reader()?.into_dimensions()?;
    ensure!(w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 24_000_000, "Image too large");
    let mut limits = Limits::default();
    limits.max_image_width = Some(12000);
    limits.max_image_height = Some(12000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut source = reader()?;
    source.limits(limits);
    Ok(source.decode()?)
}

fn load(root: &Path, resource: &Resource, id: u32) -> Result<DynamicImage> {
    // Separate local responses from the public cache for the same URL.
    let key = if resource.feed.local { parse::hash(&format!("local\0{}", resource.url)) }
        else { parse::hash(&resource.url) };
    let path = root.join(key);
    if let Ok(meta) = path.metadata()
        && meta.len() <= MAX_FILE
        && meta.modified()?.elapsed().unwrap_or_default() < LIFETIME
        && let Ok(bytes) = fs::read(&path)
        && let Ok(img) = decode(&bytes) {
        return Ok(img);
    }
    let bytes = net::bytes(net::get(resource)?, MAX_FILE)?;
    let image = decode(&bytes)?;
    let temp = path.with_extension(format!("{}-{id}.tmp", std::process::id()));
    if fs::write(&temp, bytes).is_ok() {
        let _ = fs::rename(temp, path);
    }
    Ok(image)
}

fn encode(root: &Path, req: &Request, kitty: bool, passthrough: bool) -> Result<Picture> {
    let original = load(root, &req.key.resource, req.id)?;
    let dims = (original.width(), original.height());
    let Key { size, cell, .. } = req.key;
    let w = cell.0 * u32::from(size.width);
    let h = cell.1 * u32::from(size.height);
    let scale = (1000.0 / w as f32).min(820.0 / h as f32).min(1.);
    let w = ((w as f32 * scale).round() as u32).max(1);
    let h = ((h as f32 * scale).round() as u32).max(1);
    // Crop in source coordinates first to bound work on extreme aspect ratios.
    let crop_w = dims.0.min((u64::from(dims.1) * w as u64 / h as u64) as u32).max(1);
    let crop_h = dims.1.min((u64::from(dims.0) * h as u64 / w as u64) as u32).max(1);
    let img = original.crop_imm((dims.0-crop_w)/2, (dims.1-crop_h)/2, crop_w, crop_h)
        .resize_exact(w, h, FilterType::Triangle);
    let image = if kitty {
        SlicedProtocol::Kitty(Kitty::new(img, size, req.id, passthrough, false, false)?)
    } else {
        SlicedProtocol::Halfblocks(Halfblocks::new(img, size)?)
    };
    Ok(Picture { dims, image, bytes: (w * h * 6) as usize })
}

pub struct Pictures {
    kitty: bool,
    cell: (u32, u32),
    sizes: HashMap<Resource, (u32, u32)>,
    cache: VecDeque<(Key, Picture)>,
    bytes: usize,
    pending: HashSet<Key>,
    failed: HashMap<Resource, Instant>,
    jobs: Sender<Request>,
    ready: Receiver<(Key, Option<Picture>)>,
    next_id: u32,
}

impl Pictures {
    pub fn new(root: PathBuf) -> Self {
        let cache = root.clone();
        if !cache.as_os_str().is_empty() { thread::spawn(move || expire(&cache)); }
        let term = env::var("TERM").unwrap_or_default();
        let program = env::var("TERM_PROGRAM").unwrap_or_default();
        let multiplexed = env::var_os("TMUX").is_some() || term.starts_with("tmux") || term.starts_with("screen");
        let passthrough = env::var_os("TMUX").is_some() && std::process::Command::new("tmux")
            .args(["display-message", "-p", "#{client_termname} #{allow-passthrough}"])
            .output().ok().is_some_and(|out| {
                let answer = String::from_utf8_lossy(&out.stdout);
                let mut fields = answer.split_whitespace();
                matches!(fields.next(), Some("xterm-ghostty" | "xterm-kitty"))
                    && matches!(fields.next(), Some("on" | "all"))
            });
        let kitty = passthrough || (!multiplexed && (matches!(term.as_str(), "xterm-ghostty" | "xterm-kitty")
            || matches!(program.as_str(), "ghostty" | "kitty")));
        let (jobs, todo) = bounded::<Request>(12);
        let (tx, ready) = bounded(8);
        for _ in 0..3 {
            let (todo, tx, root) = (todo.clone(), tx.clone(), root.clone());
            thread::spawn(move || {
                for req in todo {
                    let pic = std::panic::catch_unwind(|| encode(&root, &req, kitty, passthrough))
                        .ok().and_then(Result::ok);
                    if tx.send((req.key, pic)).is_err() { break; }
                }
            });
        }
        let mut pics = Self {
            kitty, cell: (10,20), sizes: HashMap::new(), cache: VecDeque::new(),
            bytes: 0, pending: HashSet::new(), failed: HashMap::new(), jobs, ready,
            next_id: (std::process::id() % 8192) << 10,
        };
        pics.resize();
        pics
    }

    pub fn poll(&mut self) -> bool {
        let mut dirty = false;
        while let Ok((key, result)) = self.ready.try_recv() {
            dirty = true;
            self.pending.remove(&key);
            if let Some(pic) = result {
                self.failed.remove(&key.resource);
                self.sizes.insert(key.resource.clone(), pic.dims);
                self.bytes += pic.bytes;
                self.cache.push_front((key, pic));
                while self.bytes > 64 * 1024 * 1024 || self.cache.len() > 160 {
                    self.bytes -= self.cache.pop_back().unwrap().1.bytes;
                }
            } else {
                self.failed.insert(key.resource, Instant::now());
            }
        }
        dirty
    }

    pub fn resize(&mut self) {
        if let Ok(s) = window_size() {
            let w = u32::from(s.width / s.columns.max(1));
            let h = u32::from(s.height / s.rows.max(1));
            if (3..=64).contains(&w) && (6..=128).contains(&h) { self.cell = (w,h); }
        }
    }

    pub fn mode(&self) -> &'static str {
        if self.kitty { "Kitty" } else { "Half blocks" }
    }

    pub fn thumb_width(&self, height: u16) -> u16 {
        (height as f32 * self.cell.1 as f32 / self.cell.0 as f32 * 4. / 3.).round() as u16
    }

    pub fn fit(&self, path: &Resource, width: u16, max_height: u16) -> Size {
        if self.failed.get(path).is_some_and(|t| t.elapsed().as_secs() < 300) {
            return Size::new(width, 1);
        }
        let (w, h) = self.sizes.get(path).copied().unwrap_or((16,9));
        let ratio = w as f32 / h as f32 * self.cell.1 as f32 / self.cell.0 as f32;
        let cols = width.min((max_height as f32 * ratio).round() as u16).max(1);
        Size::new(cols, ((cols as f32 / ratio).round() as u16).clamp(1, max_height))
    }

    fn cached(&mut self, path: &Resource, size: Size) -> Option<&SlicedProtocol> {
        let key = Key { resource: path.clone(), cell: self.cell, size };
        if let Some(index) = self.cache.iter().position(|(k,_)| *k == key) {
            let pair = self.cache.remove(index)?;
            self.cache.push_front(pair);
            return Some(&self.cache[0].1.image);
        }
        if !self.pending.contains(&key) && !self.failed.get(path).is_some_and(|t| t.elapsed().as_secs() < 300) {
            self.next_id += 1;
            if self.jobs.try_send(Request { key: key.clone(), id: self.next_id }).is_ok() {
                self.pending.insert(key);
            }
        }
        None
    }

    pub fn icon(&mut self, buf: &mut Buffer, path: &Resource, area: Rect) -> bool {
        let Some(image) = self.cached(path, area.as_size()) else { return false };
        SlicedImage::new(image, (0, 0).into()).render(area, buf);
        true
    }

    pub fn paint(&mut self, buf: &mut Buffer, path: &Resource, size: Size, area: Rect, y: i32) {
        if y >= i32::from(area.height) || y + i32::from(size.height) <= 0 { return; }
        if let Some(image) = self.cached(path, size) {
            let x = (area.width - size.width) / 2;
            SlicedImage::new(image, (x as i16, y as i16).into()).render(area, buf);
        } else {
            let s = if self.failed.contains_key(path) { "No image" } else { "…" };
            buf.set_stringn(area.x, area.y + y.max(0) as u16, s, area.width as usize,
                ratatui::style::Color::DarkGray);
        }
    }
}
