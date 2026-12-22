mod animation;
mod terminal;

use terminal::Graphics;
pub use terminal::{Input, detect};

use crate::{
    config::ImageProtocol,
    net,
    parse::{self, Resource},
};
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use image::{DynamicImage, ImageReader, Limits, imageops::FilterType};
use ratatui::{
    buffer::Buffer,
    layout::{Rect, Size},
    style::Color,
    widgets::Widget,
};
use ratatui_image::{
    FontSize, Resize,
    picker::{Picker, ProtocolType},
    protocol::{halfblocks::Halfblocks, kitty::Kitty},
    sliced::{SlicedImage, SlicedProtocol},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    resource: Resource,
    size: Size,
    cell: (u32, u32),
}

struct Request {
    key: Key,
    id: u32,
    animate: bool,
    bounds: Option<Size>,
}

#[derive(Clone, Copy)]
pub struct Fit {
    pub size: Size,
    bounds: Size,
}

fn fitted((w, h): (u32, u32), bounds: Size, cell: (u32, u32)) -> Size {
    let ratio = w as f32 / h as f32 * cell.1 as f32 / cell.0 as f32;
    let cols = bounds
        .width
        .min((bounds.height as f32 * ratio).round() as u16)
        .max(1);
    Size::new(
        cols,
        ((cols as f32 / ratio).round() as u16).clamp(1, bounds.height),
    )
}

struct Picture {
    id: u32,
    drawn: bool,
    size: Size,
    dims: (u32, u32),
    image: SlicedProtocol,
    gif: Option<Arc<[u8]>>,
    gif_thumbnail: bool,
    bytes: usize,
}

const MAX_FILE: u64 = 10 * 1024 * 1024;
const CACHE_LIMIT: u64 = 256 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(7 * 86400);

#[derive(Clone)]
struct DiskCache {
    root: PathBuf,
    written: Sender<u64>,
}

impl DiskCache {
    fn new(root: PathBuf) -> Self {
        let (written, sizes) = crossbeam_channel::unbounded();
        if !root.as_os_str().is_empty() {
            let path = root.clone();
            thread::spawn(move || {
                let mut used = trim_cache(&path, CACHE_LIMIT);
                for bytes in sizes {
                    used += bytes;
                    if used > CACHE_LIMIT {
                        // Leave room for new files before scanning again.
                        used = trim_cache(&path, CACHE_LIMIT - 16 * 1024 * 1024);
                    }
                }
            });
        }
        Self { root, written }
    }
}

fn trim_cache(root: &Path, budget: u64) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut files = Vec::new();
    let mut used = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let digest = name.split('.').next().unwrap_or_default();
        if digest.len() == 64
            && digest.bytes().all(|c| c.is_ascii_hexdigit())
            && (digest == name || name.ends_with(".tmp"))
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(time) = meta.modified()
        {
            let expiry = if digest == name {
                LIFETIME
            } else {
                Duration::from_secs(3600)
            };
            if time.elapsed().is_ok_and(|age| age >= expiry) {
                let _ = fs::remove_file(entry.path());
            } else if digest == name {
                used += meta.len();
                files.push((time, entry.path(), meta.len()));
            }
        }
    }
    if used > budget {
        files.sort_unstable();
        for (_, path, bytes) in files {
            if used <= budget {
                break;
            }
            if fs::remove_file(path).is_ok() {
                used -= bytes;
            }
        }
    }
    used
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let (w, h) = reader()?.into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 24_000_000,
        "Image too large"
    );
    let mut limits = Limits::default();
    limits.max_image_width = Some(12000);
    limits.max_image_height = Some(12000);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut source = reader()?;
    source.limits(limits);
    Ok(source.decode()?)
}

fn encode(
    cache: &DiskCache,
    req: &Request,
    protocol: ImageProtocol,
    passthrough: bool,
) -> Result<Picture> {
    let resource = &req.key.resource;
    // Separate local responses from the public cache for the same URL.
    let key = if resource.feed.local {
        parse::hash(&format!("local\0{}", resource.url))
    } else {
        parse::hash(&resource.url)
    };
    let path = cache.root.join(&key);
    if let Ok(meta) = path.metadata()
        && meta.len() <= MAX_FILE
        && meta.modified()?.elapsed().unwrap_or_default() < LIFETIME
        && let Ok(bytes) = fs::read(&path)
        && let Ok(img) = prepare(&bytes, req, protocol, passthrough)
    {
        return Ok(img);
    }
    let bytes = net::bytes(net::get(resource)?, MAX_FILE)?;
    let image = prepare(&bytes, req, protocol, passthrough)?;
    if let Ok(mut file) = tempfile::Builder::new()
        .prefix(&format!("{key}."))
        .suffix(".tmp")
        .tempfile_in(&cache.root)
        && file.write_all(&bytes).is_ok()
        && file.persist(path).is_ok()
    {
        let _ = cache.written.send(bytes.len() as u64);
    }
    Ok(image)
}

fn prepare(
    bytes: &[u8],
    req: &Request,
    protocol: ImageProtocol,
    passthrough: bool,
) -> Result<Picture> {
    // Parallelize network and encoding work but only hold one full-size decode.
    static DECODING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let permit = DECODING.lock().unwrap_or_else(|p| p.into_inner());
    let original = decode(bytes)?;
    let dims = (original.width(), original.height());
    let cell = req.key.cell;
    let size = req
        .bounds
        .map_or(req.key.size, |bounds| fitted(dims, bounds, cell));
    let img = scale_image(&original, size, cell, protocol);
    drop(original);
    drop(permit);
    // Larger animations keep the first frame. Bound both the compositing
    // canvas and the compressed data retained in the ordinary image cache.
    let playable = req.animate
        && protocol != ImageProtocol::Halfblocks
        && dims.0 * dims.1 <= 4_000_000
        && (bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a"));
    let gif: Option<Arc<[u8]>> = (playable && req.bounds.is_some()).then(|| Arc::from(bytes));
    let bytes = (img.width() * img.height() * 6) as usize + gif.as_ref().map_or(0, |g| g.len());
    let image = render_protocol(
        img,
        size,
        cell,
        req.id,
        protocol,
        passthrough,
        gif.is_some(),
    )?;
    Ok(Picture {
        dims,
        image,
        gif,
        gif_thumbnail: playable && req.bounds.is_none(),
        bytes,
        drawn: false,
        size,
        id: req.id,
    })
}

fn scale_image(
    original: &DynamicImage,
    size: Size,
    cell: (u32, u32),
    protocol: ImageProtocol,
) -> DynamicImage {
    let dims = (original.width(), original.height());
    let w = cell.0 * u32::from(size.width);
    let h = cell.1 * u32::from(size.height);
    // Sixel paints at 1:1. Kitty can scale to fit its cells, so provide Retina
    // pixels on macOS without enlarging the original or exceeding the caps.
    let (w, h) = if protocol == ImageProtocol::Sixel {
        (w, h)
    } else {
        let density = if protocol == ImageProtocol::Kitty && cfg!(target_os = "macos") {
            2.0
        } else {
            1.0
        };
        let scale = (dims.0.min(1000) as f32 / w as f32)
            .min(dims.1.min(820) as f32 / h as f32)
            .min(density);
        (
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
        )
    };
    // Crop in source coordinates first to bound work on extreme aspect ratios.
    let crop_w = dims
        .0
        .min((u64::from(dims.1) * w as u64 / h as u64) as u32)
        .max(1);
    let crop_h = dims
        .1
        .min((u64::from(dims.0) * h as u64 / w as u64) as u32)
        .max(1);
    let crop = image::imageops::crop_imm(
        original,
        (dims.0 - crop_w) / 2,
        (dims.1 - crop_h) / 2,
        crop_w,
        crop_h,
    );
    let img = image::imageops::resize(&*crop, w, h, FilterType::Triangle);
    DynamicImage::ImageRgba8(img)
}

fn render_protocol(
    img: DynamicImage,
    size: Size,
    cell: (u32, u32),
    id: u32,
    protocol: ImageProtocol,
    passthrough: bool,
    animation: bool,
) -> Result<SlicedProtocol> {
    let image = match protocol {
        ImageProtocol::Kitty => {
            let compress = animation && img.width() * img.height() >= 4096;
            SlicedProtocol::Kitty(Kitty::new(img, size, id, passthrough, compress, false)?)
        }
        ImageProtocol::Sixel => {
            // Supply the measured cell size. Only the UI thread may probe stdin.
            #[allow(deprecated)]
            let mut picker = Picker::from_fontsize(FontSize::new(cell.0 as u16, cell.1 as u16));
            picker.set_protocol_type(ProtocolType::Sixel);
            SlicedProtocol::new_with_resize(&picker, img, size, Resize::Crop(None))?
        }
        ImageProtocol::Halfblocks => SlicedProtocol::Halfblocks(Halfblocks::new(img, size)?),
    };
    Ok(image)
}

fn next_id(id: &mut u32) -> u32 {
    *id = id.wrapping_add(1).max(1);
    *id
}

pub struct Pictures {
    protocol: ImageProtocol,
    cell: (u32, u32),
    passthrough: bool,
    retired: Vec<u32>,
    cache: VecDeque<(Key, Picture)>,
    bytes: usize,
    pending: HashSet<Resource>,
    failed: HashMap<Resource, Instant>,
    jobs: Sender<Request>,
    ready: Receiver<(Key, Option<Picture>)>,
    next_id: u32,
    player: animation::Player,
    pub animate_gifs: bool,
}

impl Pictures {
    pub fn new(root: PathBuf, graphics: Graphics) -> Self {
        let Graphics {
            protocol,
            passthrough,
            cell,
        } = graphics;
        let disk = DiskCache::new(root);
        let (jobs, todo) = bounded::<Request>(3);
        let (tx, ready) = bounded(8);
        for _ in 0..3 {
            let (todo, tx, disk) = (todo.clone(), tx.clone(), disk.clone());
            thread::spawn(move || {
                for req in todo {
                    let pic =
                        std::panic::catch_unwind(|| encode(&disk, &req, protocol, passthrough))
                            .ok()
                            .and_then(Result::ok);
                    if tx.send((req.key, pic)).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            protocol,
            cell: cell.unwrap_or((10, 20)),
            passthrough,
            retired: Vec::new(),
            cache: VecDeque::new(),
            bytes: 0,
            pending: HashSet::new(),
            failed: HashMap::new(),
            jobs,
            ready,
            player: animation::Player::new(protocol, passthrough),
            animate_gifs: true,
            next_id: (std::process::id() % 8192) << 10,
        }
    }

    pub fn wait(&self) -> Duration {
        self.player.wait()
    }

    pub fn drawn(&mut self, elapsed: Duration) {
        self.player.drawn(elapsed);
    }

    pub fn poll(&mut self, input: &Input, busy: bool) -> bool {
        let mut dirty = self.player.ready()
            && !busy
            && !input.pending()
            && self
                .player
                .poll(&mut self.retired, &mut self.cache, &mut self.bytes);
        while let Ok((mut key, result)) = self.ready.try_recv() {
            dirty = true;
            self.pending.remove(&key.resource);
            if let Some(pic) = result {
                self.failed.remove(&key.resource);
                key.size = pic.size;
                self.bytes += pic.bytes;
                self.cache.push_front((key, pic));
                while self.cache.len() > 1
                    && (self.bytes > 64 * 1024 * 1024 || self.cache.len() > 160)
                {
                    let (_, old) = self.cache.pop_back().unwrap();
                    self.bytes -= old.bytes;
                    if self.protocol == ImageProtocol::Kitty && old.drawn {
                        self.retired.push(old.id);
                    }
                }
            } else {
                if self.failed.len() >= 160
                    && let Some(old) = self
                        .failed
                        .iter()
                        .min_by_key(|(_, time)| **time)
                        .map(|(path, _)| path.clone())
                {
                    self.failed.remove(&old);
                }
                self.failed.insert(key.resource, Instant::now());
            }
        }
        let before = self.failed.len();
        self.failed.retain(|_, t| t.elapsed().as_secs() < 300);
        dirty || self.failed.len() < before
    }

    pub fn finish_frame(&mut self) {
        self.player.finish_frame(&mut self.retired);
    }

    pub fn flush_retired(&mut self, mut output: impl Write) -> std::io::Result<()> {
        if self.retired.is_empty() {
            return Ok(());
        }
        for id in self.retired.drain(..) {
            if self.passthrough {
                write!(
                    output,
                    "\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\"
                )?;
            } else {
                write!(output, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        output.flush()
    }

    pub fn resize(&mut self, input: &mut Input) {
        if !input.queried_cell
            && let Some(cell) = terminal::window_cell()
        {
            self.cell = cell;
        } else if self.protocol != ImageProtocol::Halfblocks && !self.passthrough {
            input.schedule_cell();
        }
    }

    pub fn poll_cell(&mut self, input: &mut Input) -> std::io::Result<bool> {
        if let Some(cell) = input.poll_cell()?
            && cell != self.cell
        {
            self.cell = cell;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn mode(&self) -> &'static str {
        match self.protocol {
            ImageProtocol::Kitty => "Kitty",
            ImageProtocol::Sixel => "Sixel",
            ImageProtocol::Halfblocks => "Half blocks",
        }
    }

    pub fn thumb_width(&self, height: u16) -> u16 {
        (height as f32 * self.cell.1 as f32 / self.cell.0 as f32 * 4. / 3.).round() as u16
    }

    pub fn fit(&self, path: &Resource, width: u16, max_height: u16) -> Fit {
        let (width, max_height) = if self.protocol == ImageProtocol::Sixel {
            (
                width.min((1000 / self.cell.0) as u16),
                max_height.min((820 / self.cell.1) as u16),
            )
        } else {
            (width, max_height)
        };
        let bounds = Size::new(width, max_height);
        let size = if self.failed.contains_key(path) {
            Size::new(width, 1)
        } else {
            let dims = self
                .cache
                .iter()
                .find(|(k, _)| &k.resource == path)
                .map_or((16, 9), |(_, pic)| pic.dims);
            fitted(dims, bounds, self.cell)
        };
        Fit { size, bounds }
    }

    fn cached(
        &mut self,
        path: &Resource,
        size: Size,
        bounds: Option<Size>,
    ) -> Option<&SlicedProtocol> {
        let key = Key {
            resource: path.clone(),
            cell: self.cell,
            size,
        };
        if let Some(index) = self
            .cache
            .iter()
            .position(|(k, pic)| *k == key && !(bounds.is_some() && pic.gif_thumbnail))
        {
            let pair = self.cache.remove(index)?;
            self.cache.push_front(pair);
            let picture = &mut self.cache[0].1;
            if bounds.is_some()
                && self.animate_gifs
                && let Some(source) = &picture.gif
                && let Some(image) = self.player.show(
                    picture.id,
                    &key,
                    source,
                    &mut self.next_id,
                    &mut self.retired,
                )
            {
                return Some(image);
            }
            picture.drawn = true;
            return Some(&picture.image);
        }
        if !self.pending.contains(path)
            && !self.failed.contains_key(path)
            && self
                .jobs
                .try_send(Request {
                    key: key.clone(),
                    id: next_id(&mut self.next_id),
                    animate: self.animate_gifs,
                    bounds,
                })
                .is_ok()
        {
            self.pending.insert(key.resource);
        }
        None
    }

    pub fn tile(
        &mut self,
        buf: &mut Buffer,
        path: &Resource,
        area: Rect,
        background: Color,
    ) -> bool {
        let Some(image) = self.cached(path, area.as_size(), None) else {
            return false;
        };
        // The entire Sixel payload lives in the first cell. A highlight change
        // behind the image must not cause ratatui to transmit it again.
        if matches!(image, SlicedProtocol::Sixel(_)) {
            buf[(area.x, area.y)].set_bg(background);
        }
        SlicedImage::new(image, (0, 0).into()).render(area, buf);
        true
    }

    pub fn paint(&mut self, buf: &mut Buffer, path: &Resource, fit: Fit, area: Rect, y: i32) {
        let size = fit.size;
        if y >= i32::from(area.height) || y + i32::from(size.height) <= 0 {
            return;
        }
        if let Some(image) = self.cached(path, size, Some(fit.bounds)) {
            let x = (area.width - size.width) / 2;
            SlicedImage::new(image, (x as i16, y as i16).into()).render(area, buf);
        } else {
            let s = if self.failed.contains_key(path) {
                "No image"
            } else {
                "…"
            };
            buf.set_stringn(
                area.x,
                area.y + y.max(0) as u16,
                s,
                area.width as usize,
                ratatui::style::Color::DarkGray,
            );
        }
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.player.stop(&mut self.retired);
        if self.protocol == ImageProtocol::Kitty {
            self.retired.extend(
                self.cache
                    .iter()
                    .filter(|(_, p)| p.drawn)
                    .map(|(_, p)| p.id),
            );
            let _ = self.flush_retired(std::io::stdout().lock());
        }
    }
}

#[test]
fn cache_removes_expired_files_then_oldest_thumbnails_only() -> Result<()> {
    use std::time::SystemTime;
    let dir = tempfile::tempdir()?;
    let path = |name| dir.path().join(parse::hash(name));
    let now = SystemTime::now();
    for (name, age) in [
        ("expired", LIFETIME),
        ("old", Duration::from_secs(600)),
        ("new", Duration::ZERO),
    ] {
        let file = fs::File::create(path(name))?;
        file.set_len(25)?;
        file.set_modified(now - age)?;
    }
    let other = dir.path().join("notes.txt");
    let pending = path("pending").with_extension("123-1.tmp");
    fs::write(&other, "notes")?;
    fs::write(&pending, "still downloading")?;
    let interrupted = path("crashed").with_extension("abc123.tmp");
    fs::File::create(&interrupted)?.set_modified(now - Duration::from_secs(3601))?;
    assert_eq!(trim_cache(dir.path(), 30), 25);
    assert!(!path("expired").exists() && !path("old").exists());
    assert!(!interrupted.exists());
    assert!(path("new").exists() && pending.exists() && other.exists());
    Ok(())
}

#[test]
fn sixel_highlight_reuses_the_image_and_article_scrolling_clips_it() -> Result<()> {
    // The library's Picker constructor can change live tmux pane settings.
    // Keep the same guard as the interactive app.
    if terminal::current() == terminal::Terminal::Tmux {
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let url = parse::url("https://example.org/image.png")?;
    let resource = Resource {
        feed: parse::FeedOrigin::new(&url, false).into(),
        url: url.to_string(),
    };
    DynamicImage::new_rgb8(8, 8).save_with_format(
        root.path().join(parse::hash(&resource.url)),
        image::ImageFormat::Png,
    )?;
    let area = Rect::new(0, 0, 6, 4);
    let req = Request {
        animate: true,
        id: 1,
        bounds: None,
        key: Key {
            resource: resource.clone(),
            size: area.as_size(),
            cell: (9, 18),
        },
    };
    let graphics = Graphics {
        protocol: ImageProtocol::Sixel,
        cell: Some(req.key.cell),
        passthrough: false,
    };
    let picture = encode(
        &DiskCache::new(root.path().into()),
        &req,
        graphics.protocol,
        false,
    )?;
    let mut pics = Pictures::new(PathBuf::new(), graphics);
    pics.cache.push_front((req.key, picture));
    let mut plain = Buffer::empty(area);
    let mut selected = Buffer::empty(area);
    selected.set_style(area, ratatui::style::Style::new().bg(Color::Blue));
    assert!(pics.tile(&mut plain, &resource, area, Color::Black));
    assert!(pics.tile(&mut selected, &resource, area, Color::Black));
    let data = plain[(0, 0)].symbol();
    assert!(data.contains("\x1bP") && data.contains(";54;72"));
    assert!(plain.diff(&selected).is_empty());

    let mut clipped = Buffer::empty(area);
    pics.paint(
        &mut clipped,
        &resource,
        Fit {
            size: area.as_size(),
            bounds: area.as_size(),
        },
        area,
        -1,
    );
    assert!(clipped[(0, 0)].symbol().contains(";54;54"));
    Ok(())
}

#[test]
fn kitty_cleanup_targets_only_owned_ids() -> Result<()> {
    let mut pics = Pictures::new(PathBuf::new(), Graphics::default());
    for wrapped in [false, true] {
        pics.passthrough = wrapped;
        pics.retired.extend([37, 58]);
        let mut output = Vec::new();
        pics.flush_retired(&mut output)?;
        pics.flush_retired(&mut output)?;
        let text = String::from_utf8(output)?;
        assert_eq!(text.matches("a=d,d=I,i=").count(), 2);
        assert!(text.contains("i=37,q=2") && text.contains("i=58,q=2"));
        assert_eq!(text.starts_with("\x1bPtmux;\x1b\x1b_G"), wrapped);
        assert_eq!(text.ends_with("\x1b\x1b\\\x1b\\"), wrapped);
    }
    Ok(())
}

#[test]
fn first_encode_uses_actual_portrait_dimensions() -> Result<()> {
    let root = tempfile::tempdir()?;
    let url = parse::url("https://example.org/portrait.png")?;
    let resource = Resource {
        feed: parse::FeedOrigin::new(&url, false).into(),
        url: url.to_string(),
    };
    DynamicImage::new_rgb8(20, 80).save_with_format(
        root.path().join(parse::hash(&resource.url)),
        image::ImageFormat::Png,
    )?;
    let req = Request {
        animate: true,
        id: 3,
        key: Key {
            resource,
            cell: (9, 18),
            size: Size::new(30, 9),
        },
        bounds: Some(Size::new(30, 20)),
    };
    let pic = encode(
        &DiskCache::new(root.path().into()),
        &req,
        ImageProtocol::Kitty,
        false,
    )?;
    assert_eq!(pic.size, Size::new(10, 20));
    Ok(())
}
