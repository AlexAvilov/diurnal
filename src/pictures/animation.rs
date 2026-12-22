// Keep a single visible animation in flight. The decoder can get at most one
// queued frame ahead of the UI. Dropping its receiver cancels the stream.
use super::{ImageProtocol, Key, SlicedProtocol, render_protocol, scale_image};
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, bounded};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, Limits, codecs::gif::GifDecoder,
    metadata::LoopCount,
};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Frame {
    delay: Duration,
    image: Option<(u32, SlicedProtocol)>,
}

struct Job {
    key: Key,
    source: Arc<[u8]>,
    ids: [u32; 2],
    frames: Sender<Frame>,
    interval_ms: Arc<AtomicU64>,
}

const MIN_INTERVAL: Duration = Duration::from_millis(67);

impl Job {
    fn stream(&self, protocol: ImageProtocol, passthrough: bool) -> Result<()> {
        // The decoder reports "infinite" for both a missing loop extension
        // (play once) and an explicit infinite repeat.
        let repeat = self
            .source
            .windows(11)
            .any(|s| matches!(s, b"NETSCAPE2.0" | b"ANIMEXTS1.0"));
        let mut turn = 0;
        let mut id = 0;
        let mut end = Duration::ZERO;
        let mut sample = Duration::ZERO;
        loop {
            let mut gif = GifDecoder::new(Cursor::new(&*self.source))?;
            let mut limits = Limits::default();
            limits.max_alloc = Some(64 * 1024 * 1024);
            gif.set_limits(limits)?;
            let final_turn =
                !repeat || matches!(gif.loop_count(), LoopCount::Finite(n) if turn + 1 >= n.get());
            let mut count = 0;
            let mut frames = gif.into_frames().peekable();
            while let Some(frame) = frames.next() {
                let frame = frame?;
                count += 1;
                let (n, d) = frame.delay().numer_denom_ms();
                end += Duration::from_millis(u64::from((n / d).max(10)));
                // Decode disposal/compositing for every frame, but only scale
                // samples on the source timeline. Preserve a one-shot's ending.
                if end <= sample && !(final_turn && frames.peek().is_none()) {
                    continue;
                }
                let interval = Duration::from_millis(self.interval_ms.load(Ordering::Relaxed));
                let delay = end.saturating_sub(sample).max(interval);
                sample += delay;
                let image = if count == 1 && turn == 0 {
                    // The normal cache already displays the first frame.
                    None
                } else {
                    let original = DynamicImage::ImageRgba8(frame.into_buffer());
                    let img = scale_image(&original, self.key.size, self.key.cell, protocol);
                    let next = self.ids[id];
                    id ^= 1;
                    Some((
                        next,
                        render_protocol(
                            img,
                            self.key.size,
                            self.key.cell,
                            next,
                            protocol,
                            passthrough,
                            true,
                        )?,
                    ))
                };
                if self.frames.send(Frame { delay, image }).is_err() {
                    return Ok(());
                }
            }
            turn += 1;
            if count < 2 || final_turn {
                return Ok(());
            }
        }
    }
}

struct Playback {
    picture: u32,
    frames: Receiver<Frame>,
    current: Option<(u32, SlicedProtocol)>,
    due: Instant,
    interval_ms: Arc<AtomicU64>,
    advanced: bool,
}

struct Finished {
    id: u32,
    image: SlicedProtocol,
    seen: bool,
}

#[derive(Default)]
pub(super) struct Player {
    worker: Option<Sender<Job>>,
    active: Option<Playback>,
    finished: HashMap<u32, Finished>,
    visible: bool,
    retry: bool,
    protocol: ImageProtocol,
    passthrough: bool,
}

impl Player {
    pub fn new(protocol: ImageProtocol, passthrough: bool) -> Self {
        Self {
            protocol,
            passthrough,
            ..Self::default()
        }
    }

    pub fn show(
        &mut self,
        picture: u32,
        key: &Key,
        source: &Arc<[u8]>,
        ids: &mut u32,
        retired: &mut Vec<u32>,
    ) -> Option<&SlicedProtocol> {
        if self.finished.contains_key(&picture) {
            let last = self.finished.get_mut(&picture)?;
            last.seen = true;
            return Some(&last.image);
        }
        if !self.visible {
            if self.active.as_ref().is_none_or(|p| p.picture != picture) {
                self.stop_active(retired);
                let (protocol, passthrough) = (self.protocol, self.passthrough);
                let worker = self.worker.get_or_insert_with(|| {
                    let (tx, rx) = bounded::<Job>(1);
                    thread::spawn(move || {
                        for job in rx {
                            let _ = std::panic::catch_unwind(|| job.stream(protocol, passthrough));
                        }
                    });
                    tx
                });
                let (frames, rx) = bounded(1);
                // Alternate between two IDs. Retire each after the replacement
                // is drawn, before it is ever reused by the terminal.
                let mut next = *ids;
                let pair = [super::next_id(&mut next), super::next_id(&mut next)];
                let interval_ms = Arc::new(AtomicU64::new(MIN_INTERVAL.as_millis() as u64));
                let job = Job {
                    key: key.clone(),
                    source: source.clone(),
                    ids: pair,
                    interval_ms: interval_ms.clone(),
                    frames,
                };
                if worker.try_send(job).is_err() {
                    self.retry = true;
                    return None;
                }
                *ids = next;
                self.retry = false;
                self.active = Some(Playback {
                    interval_ms,
                    advanced: false,
                    picture,
                    frames: rx,
                    current: None,
                    due: Instant::now(),
                });
            }
            self.visible = true;
        }
        let stream = self.active.as_ref().filter(|p| p.picture == picture)?;
        stream.current.as_ref().map(|(_, image)| image)
    }

    pub fn ready(&self) -> bool {
        self.retry
            || self
                .active
                .as_ref()
                .is_some_and(|p| Instant::now() >= p.due)
    }

    pub fn wait(&self) -> Duration {
        let normal = Duration::from_millis(25);
        self.active.as_ref().map_or(normal, |p| {
            p.due
                .saturating_duration_since(Instant::now())
                .clamp(Duration::from_millis(3), normal)
        })
    }

    // Leave time for input between expensive frame transfers. Tell the decoder
    // to sample less often on a slow terminal instead of queuing stale frames.
    pub fn drawn(&mut self, elapsed: Duration) {
        if let Some(p) = &mut self.active
            && std::mem::take(&mut p.advanced)
        {
            let period = (elapsed * 2).clamp(MIN_INTERVAL, Duration::from_secs(1));
            p.interval_ms
                .store(period.as_millis() as u64, Ordering::Relaxed);
            if elapsed >= MIN_INTERVAL / 2 {
                p.due = p.due.max(Instant::now() + period / 2);
            }
        }
    }

    pub fn poll(
        &mut self,
        retired: &mut Vec<u32>,
        cache: &mut super::VecDeque<(Key, super::Picture)>,
        bytes: &mut usize,
    ) -> bool {
        if self.retry && self.worker.as_ref().is_some_and(|w| !w.is_full()) {
            self.retry = false;
            return true;
        }
        if let Some(p) = &mut self.active
            && Instant::now() >= p.due
        {
            let frame = match p.frames.try_recv() {
                Ok(frame) => frame,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    if let Some((id, image)) = p.current.take() {
                        // Keep the final frame only while visible, and free
                        // the single decoder slot for another visible GIF.
                        self.finished.insert(
                            p.picture,
                            Finished {
                                id,
                                image,
                                seen: false,
                            },
                        );
                    } else if let Some((_, picture)) =
                        cache.iter_mut().find(|(_, pic)| pic.id == p.picture)
                        && let Some(data) = picture.gif.take()
                    {
                        picture.bytes -= data.len();
                        *bytes -= data.len();
                    }
                    self.active = None;
                    return true;
                }
                Err(_) => return false,
            };
            p.due = Instant::now() + frame.delay;
            if let Some(image) = frame.image {
                if let Some((id, _)) = p.current.replace(image)
                    && self.protocol == ImageProtocol::Kitty
                {
                    retired.push(id);
                }
                p.advanced = true;
                return true;
            }
        }
        false
    }

    pub fn finish_frame(&mut self, retired: &mut Vec<u32>) {
        if !std::mem::take(&mut self.visible) {
            self.stop_active(retired);
        }
        self.finished.retain(|_, last| {
            let visible = std::mem::take(&mut last.seen);
            if !visible && self.protocol == ImageProtocol::Kitty {
                retired.push(last.id);
            }
            visible
        });
    }

    pub fn stop(&mut self, retired: &mut Vec<u32>) {
        self.stop_active(retired);
        if self.protocol == ImageProtocol::Kitty {
            retired.extend(self.finished.drain().map(|(_, last)| last.id));
        }
    }

    fn stop_active(&mut self, retired: &mut Vec<u32>) {
        if let Some((id, _)) = self.active.take().and_then(|p| p.current)
            && self.protocol == ImageProtocol::Kitty
        {
            retired.push(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::FeedOrigin;
    use image::{Delay, RgbaImage, codecs::gif::GifEncoder};
    use ratatui::layout::Size;

    fn job(delays: &[u8]) -> Result<(Job, Receiver<Frame>)> {
        let mut source = vec![];
        {
            let mut encoder = GifEncoder::new(&mut source);
            for &delay in delays {
                let pixel = RgbaImage::from_pixel(1, 1, image::Rgba([delay, 0, 0, 255]));
                encoder.encode_frame(image::Frame::from_parts(
                    pixel,
                    0,
                    0,
                    Delay::from_numer_denom_ms(delay.into(), 1),
                ))?;
            }
        }
        let url = crate::parse::url("https://example.org/animation.gif")?;
        let feed = Arc::new(FeedOrigin::new(&url, false));
        let key = Key {
            resource: feed.resource(url.into()).unwrap(),
            cell: (10, 20),
            size: Size::new(2, 1),
        };
        let (frames, rx) = bounded(delays.len());
        let job = Job {
            key,
            source: source.into(),
            ids: [10, 11],
            interval_ms: Arc::new(AtomicU64::new(67)),
            frames,
        };
        Ok((job, rx))
    }

    #[test]
    fn gif_without_a_repeat_extension_plays_once_and_limits_fast_frames() -> Result<()> {
        let (job, rx) = job(&[10, 200])?;
        let worker = thread::spawn(move || job.stream(ImageProtocol::Kitty, false));
        let first = rx.recv_timeout(Duration::from_secs(3))?;
        assert!(first.image.is_none());
        assert_eq!(first.delay, Duration::from_millis(67));
        let second = rx.recv_timeout(Duration::from_secs(3))?;
        assert_eq!(second.image.unwrap().0, 10);
        assert_eq!(first.delay + second.delay, Duration::from_millis(210));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        ));
        worker.join().unwrap()
    }

    #[test]
    fn fast_frames_are_sampled_on_the_original_timeline() -> Result<()> {
        let (job, rx) = job(&[30; 30])?;
        job.stream(ImageProtocol::Kitty, false)?;
        let delays: Vec<_> = rx.try_iter().map(|frame| frame.delay).collect();
        assert_eq!(delays.len(), 14);
        assert!(delays.iter().all(|d| *d >= MIN_INTERVAL));
        let total: Duration = delays.iter().sum();
        assert!((Duration::from_millis(900)..Duration::from_millis(967)).contains(&total));
        Ok(())
    }

    #[test]
    fn completed_gif_keeps_last_frame_and_allows_next_visible_gif() -> Result<()> {
        let (job, rx) = job(&[10, 10])?;
        job.stream(ImageProtocol::Kitty, false)?;
        let mut player = Player::new(ImageProtocol::Kitty, false);
        let mut ids = 11;
        let mut retired = vec![];
        player.active = Some(Playback {
            picture: 1,
            frames: rx,
            current: None,
            due: Instant::now(),
            interval_ms: job.interval_ms.clone(),
            advanced: false,
        });
        drop(job.frames);
        for changed in [false, true, true] {
            player.active.as_mut().unwrap().due = Instant::now();
            assert_eq!(
                player.poll(&mut retired, &mut Default::default(), &mut 0),
                changed
            );
        }
        assert!(
            player
                .show(1, &job.key, &job.source, &mut ids, &mut retired)
                .is_some()
        );
        player.show(2, &job.key, &job.source, &mut ids, &mut retired);
        assert_eq!(player.active.as_ref().unwrap().picture, 2);
        player.finish_frame(&mut retired);
        assert!(retired.is_empty());
        player.finish_frame(&mut retired);
        assert_eq!(retired, [10]);
        Ok(())
    }

    #[test]
    fn still_gif_releases_the_compressed_bytes_and_thumbnail_can_upgrade() -> Result<()> {
        let (job, rx) = job(&[100])?;
        let mut request = super::super::Request {
            key: job.key.clone(),
            id: 1,
            animate: true,
            bounds: None,
        };
        let prepare = |request: &super::super::Request| {
            super::super::prepare(&job.source, request, ImageProtocol::Kitty, false)
        };
        let thumb = prepare(&request)?;
        assert!(thumb.gif_thumbnail && thumb.gif.is_none());
        request.bounds = Some(job.key.size);
        let full = prepare(&request)?;
        assert!(!full.gif_thumbnail && full.gif.is_some());
        let mut bytes = full.bytes;
        let expected = bytes - job.source.len();
        let mut cache = super::super::VecDeque::from([(job.key, full)]);
        let mut player = Player::new(ImageProtocol::Kitty, false);
        player.active = Some(Playback {
            picture: 1,
            frames: rx,
            current: None,
            due: Instant::now(),
            interval_ms: job.interval_ms,
            advanced: false,
        });
        drop(job.frames);
        assert!(player.poll(&mut vec![], &mut cache, &mut bytes));
        assert!(cache[0].1.gif.is_none());
        assert_eq!(cache[0].1.bytes, expected);
        assert_eq!(bytes, expected);
        Ok(())
    }
}
