//! crewcam output: composites every source's face crop into one transparent
//! canvas on the GPU and publishes it as a Spout2 sender for OBS, and to the
//! browser source while one is open.
//!
//! - Ingest workers call [`Output::submit_gpu`] for each decoded frame; it
//!   copies the frame (GPU → GPU) into a short queue for that source along
//!   with its crop.
//! - Frames come off the network unevenly, so each one is held for a while
//!   and then shown by its pts (see [`pace`]): motion stays even at the cost
//!   of that much latency.
//! - A render thread sends exactly 60 frames a second: it redraws all slots
//!   when something changed and otherwise repeats the last canvas, so
//!   receivers see a steady 60 fps whatever the sources do.

pub mod compositor;
mod frame;
mod labels;
pub mod pace;
mod painter;
pub mod spout;

pub use compositor::Layer;
pub use frame::{Frame, Mask, Picture};
pub use labels::{LabelStyle, luma, place};
pub use painter::{LabelPixels, LightView, Painter, Pending, Pixels, light_area};

use compositor::{Compositor, Draw, SourceTexture};
use crewcam_browser::Stream;
use crewcam_decode::{GpuDevice, GpuFrame, Nv12};
use crewcam_layout::{Level, LightStyles, Motion, Pose, Rect, Split};
use pace::{Clock, Pacer, Step};
use spout::SpoutSender;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Default Spout sender name.
pub const SENDER_NAME: &str = "crewcam-main";
/// Output frame interval: 60 fps.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// Textures a source keeps besides those its queue has room for.
const SPARES: usize = 4;

/// One slot of the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub source: String,
    /// Canvas pixels: the video, what the frame covers (at least the video),
    /// and where the name is aligned.
    pub video: Rect,
    pub frame: Rect,
    pub name: Rect,
    /// Name drawn on the slot, if any.
    pub label: Option<String>,
}

/// Slot shape on the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Rect,
    /// The circle inscribed in the slot; the rest stays transparent.
    Circle,
}

/// What a slot shows while its source has no face in view.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Faceless {
    /// Leave the slot out (transparent).
    #[default]
    Hide,
    /// Fill it with black, name included.
    Black,
    /// Fill it with a picture, likewise.
    Picture(Picture),
}

/// The light on the slots of those speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Light {
    /// `0xRRGGBB`.
    pub color: u32,
    pub styles: LightStyles,
}

/// The canvas: everything outside the slots is transparent.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub slots: Vec<Slot>,
    pub shape: Shape,
    pub faceless: Faceless,
    /// Contrast-adaptive sharpening of the video, 0 (off) to 1.
    pub sharpen: f32,
    /// How names look.
    pub label: LabelStyle,
    /// Column and row (0 start, 1 middle, 2 end) of names in [`Slot::name`].
    pub align: (u8, u8),
    /// Drawn over each slot, under its name.
    pub frame: Option<Frame>,
    /// Fits the frame's name plate to the slots.
    pub split: Option<Split>,
    /// How the slots of those speaking (see [`Output::set_speaking`]) light up,
    /// if at all, and move.
    pub light: Option<Light>,
    /// Pictures of the user's laid over those slots too, a little past them.
    pub effects: Vec<Picture>,
    pub motion: Motion,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            slots: Vec::new(),
            shape: Shape::Rect,
            faceless: Faceless::Hide,
            sharpen: 0.0,
            label: LabelStyle::default(),
            align: (0, 2),
            frame: None,
            split: None,
            light: None,
            effects: Vec::new(),
            motion: Motion::Still,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutputState {
    Off,
    Starting,
    Sending {
        name: String,
        width: u32,
        height: u32,
        /// Frames sent per second.
        fps: f32,
    },
    Failed(String),
}

/// A frame waiting for its time, or on screen.
struct Queued {
    pts: u64,
    /// The frame, unless the slot is hidden (then it is not copied at all).
    texture: Option<SourceTexture>,
    /// Normalized x, y, w, h; `None` when there is no face to show.
    crop: Option<[f32; 4]>,
}

/// One source: frames waiting to be shown, the one on screen, and spare
/// textures to copy the next ones into.
#[derive(Default)]
struct Feed {
    clock: Clock,
    pacer: Pacer,
    queue: VecDeque<Queued>,
    shown: Option<Queued>,
    spare: Vec<SourceTexture>,
}

impl Feed {
    fn recycle(&mut self, q: Queued) {
        // Frames come in bursts: what the next one needs is kept rather than
        // made again every time.
        let most = (self.clock.room() + SPARES).saturating_sub(self.queue.len());
        if let Some(t) = q.texture
            && self.spare.len() < most
        {
            self.spare.push(t);
        }
    }

    /// A texture to copy `size` of the next frame into: a spare one, the
    /// oldest waiting frame's when the queue is full, or a new one.
    fn texture(&mut self, gpu: &GpuDevice, size: (u32, u32)) -> Option<SourceTexture> {
        while let Some(t) = self.spare.pop() {
            if t.fits(size) {
                return Some(t);
            }
        }
        if self.queue.len() >= self.clock.room()
            && let Some(old) = self.queue.pop_front()
            && let Some(t) = old.texture.filter(|t| t.fits(size))
        {
            return Some(t);
        }
        SourceTexture::new(gpu.device(), size.0, size.1, gpu.shares()).ok()
    }

    /// Queues a frame arriving at `now`.
    fn push(&mut self, now: f64, q: Queued) {
        if !self.clock.arrive(q.pts, now) {
            while let Some(old) = self.queue.pop_front() {
                self.recycle(old);
            }
        }
        while self.queue.len() >= self.clock.room() {
            if let Some(old) = self.queue.pop_front() {
                self.recycle(old);
            }
        }
        self.queue.push_back(q);
    }

    /// Puts the frame for the tick at `now` on screen; true if that changed it.
    fn advance(&mut self, now: f64) -> bool {
        while let Some(q) = self.queue.front() {
            let following = self.queue.get(1).map(|n| self.clock.due(n.pts));
            let step = self
                .pacer
                .step(now, q.pts, self.clock.due(q.pts), following);
            if step == Step::Wait {
                return false;
            }
            let Some(next) = self.queue.pop_front() else {
                return false;
            };
            if step == Step::Show {
                self.pacer.show(next.pts, now);
                if let Some(old) = self.shown.replace(next) {
                    self.recycle(old);
                }
                return true;
            }
            self.recycle(next);
        }
        false
    }
}

struct Inner {
    gpu: Arc<GpuDevice>,
    name: String,
    /// The same canvas for browser sources.
    stream: Option<Arc<Stream>>,
    /// Zero point of the queues' local time.
    epoch: Instant,
    layout: Mutex<Layout>,
    /// Sources whose broadcaster is speaking.
    speaking: Mutex<HashSet<String>>,
    feeds: Mutex<HashMap<String, Arc<Mutex<Feed>>>>,
    /// Something changed since the last frame sent.
    dirty: AtomicBool,
    enabled: AtomicBool,
    stop: AtomicBool,
    state: Mutex<OutputState>,
    /// How much each source's crop was enlarged to fill its slot, last frame.
    zoom: Mutex<HashMap<String, f32>>,
}

pub struct Output {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Output {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Output {
    /// Starts the render thread (disabled until [`set_enabled`](Self::set_enabled)).
    pub fn start(gpu: Arc<GpuDevice>, name: &str, stream: Option<Arc<Stream>>) -> Self {
        let inner = Arc::new(Inner {
            gpu,
            name: name.to_string(),
            stream,
            epoch: Instant::now(),
            layout: Mutex::new(Layout::default()),
            speaking: Mutex::default(),
            feeds: Mutex::default(),
            dirty: AtomicBool::new(true),
            enabled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            state: Mutex::new(OutputState::Off),
            zoom: Mutex::default(),
        });
        let worker = inner.clone();
        let thread = thread::Builder::new()
            .name("output".into())
            .spawn(move || render_loop(worker))
            .ok();
        Self {
            inner,
            thread: Mutex::new(thread),
        }
    }

    /// Stops the render thread for good; its Spout sender is unregistered.
    pub fn shutdown(&self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        let thread = self.thread.lock().ok().and_then(|mut t| t.take());
        if let Some(t) = thread {
            let _ = t.join();
        }
        set_state(&self.inner, OutputState::Off);
    }

    pub fn set_enabled(&self, on: bool) {
        if self.inner.enabled.swap(on, Ordering::Relaxed) != on {
            self.inner.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Relaxed)
    }

    /// Sets the canvas and slots; feeds of sources not in it are dropped.
    pub fn set_layout(&self, layout: Layout) {
        if let Ok(mut feeds) = self.inner.feeds.lock() {
            feeds.retain(|id, _| layout.slots.iter().any(|s| &s.source == id));
        }
        if let Ok(mut l) = self.inner.layout.lock()
            && *l != layout
        {
            *l = layout;
            self.inner.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// Sets whose slots light up and move, see [`Layout::light`].
    pub fn set_speaking(&self, sources: HashSet<String>) {
        if let Ok(mut s) = self.inner.speaking.lock() {
            *s = sources;
        }
    }

    pub fn state(&self) -> OutputState {
        self.inner
            .state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(OutputState::Off)
    }

    /// How many times larger than the original pixels `source` is drawn
    /// (above 1 means enlarged, so softer), while it is on air.
    pub fn zoom(&self, source: &str) -> Option<f32> {
        self.inner.zoom.lock().ok()?.get(source).copied()
    }

    /// Whether `source` is shown, so workers can skip work otherwise.
    pub fn wants(&self, source: &str) -> bool {
        self.is_enabled()
            && self
                .inner
                .layout
                .lock()
                .is_ok_and(|l| l.slots.iter().any(|s| s.source == source))
    }

    fn feed(&self, source: &str) -> Option<Arc<Mutex<Feed>>> {
        let mut feeds = self.inner.feeds.lock().ok()?;
        Some(feeds.entry(source.to_string()).or_default().clone())
    }

    /// Queues `source`'s frame with `pts` (100 ns units). With a crop,
    /// `copy` puts that part of the frame, which is `size` big, in a texture;
    /// `None` hides the slot from that frame on.
    fn queue(
        &self,
        source: &str,
        pts: u64,
        size: (u32, u32),
        crop: Option<[f32; 4]>,
        copy: impl FnOnce(&mut SourceTexture, [f32; 4]) -> bool,
    ) {
        if !self.wants(source) {
            return;
        }
        let Some(feed) = self.feed(source) else {
            return;
        };
        let texture = match crop {
            Some(crop) => {
                let size = SourceTexture::size_for(size, crop);
                let free = feed
                    .lock()
                    .ok()
                    .and_then(|mut f| f.texture(&self.inner.gpu, size));
                // Not while holding the feed: the render thread needs it, and
                // the decoder's device may be busy.
                let Some(t) = free.and_then(|mut t| copy(&mut t, crop).then_some(t)) else {
                    return;
                };
                Some(t)
            }
            None => None,
        };
        let Ok(mut feed) = feed.lock() else { return };
        let now = self.inner.epoch.elapsed().as_secs_f64();
        feed.push(now, Queued { pts, texture, crop });
    }

    /// Takes a GPU-decoded frame of `source` and its crop (normalized x, y,
    /// w, h); `None` hides the slot.
    pub fn submit_gpu(&self, source: &str, frame: &GpuFrame<'_>, crop: Option<[f32; 4]>) {
        let size = (frame.width, frame.height);
        self.queue(source, frame.pts, size, crop, |t, crop| {
            t.copy_from(frame, crop)
        });
    }

    /// Takes a CPU frame of `source` (software decoding) with its `pts`.
    pub fn submit_cpu(&self, source: &str, frame: &Nv12<'_>, pts: u64, crop: Option<[f32; 4]>) {
        let ctx = self.inner.gpu.context();
        let size = (frame.width, frame.height);
        self.queue(source, pts, size, crop, |t, crop| {
            t.upload(ctx, frame, crop)
        });
    }
}

fn set_state(inner: &Inner, s: OutputState) {
    if let Ok(mut st) = inner.state.lock()
        && *st != s
    {
        *st = s;
    }
}

fn render_loop(inner: Arc<Inner>) {
    let mut compositor: Option<Compositor> = None;
    let mut sender: Option<SpoutSender> = None;
    let mut retry_at = Instant::now();
    let mut spout_retry_at = retry_at;
    let stream = inner.stream.as_deref();
    let (mut fps_start, mut sent) = (Instant::now(), 0u32);
    let mut fps = 0.0f32;
    // Of the slots that are lit or moved.
    let mut levels: HashMap<String, Level> = HashMap::new();
    let mut next = Instant::now();
    raise_priority();

    while !inner.stop.load(Ordering::Relaxed) {
        // Keep to a fixed 60 Hz grid: a frame that ran late is made up by
        // sending the next one right away, so the count per second stays 60.
        // Only a long stall (a few frames) starts the grid over.
        next += FRAME_INTERVAL;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else if now - next > FRAME_INTERVAL * 4 {
            next = now;
        }

        if !inner.enabled.load(Ordering::Relaxed) {
            // Dropping the sender unregisters it from Spout.
            sender = None;
            spout_retry_at = Instant::now();
            if let Some(s) = stream {
                s.blank();
            }
            set_state(&inner, OutputState::Off);
            if let Ok(mut z) = inner.zoom.lock() {
                z.clear();
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        if Instant::now() < retry_at {
            continue;
        }
        let layout = inner.layout.lock().map(|l| l.clone()).unwrap_or_default();

        if compositor.is_none() {
            set_state(&inner, OutputState::Starting);
            match Compositor::new(inner.gpu.device(), inner.gpu.context()) {
                Ok(c) => compositor = Some(c),
                Err(e) => {
                    set_state(&inner, OutputState::Failed(e.to_string()));
                    retry_at = Instant::now() + Duration::from_secs(5);
                    continue;
                }
            }
        }
        let size = (layout.width.max(2), layout.height.max(2));
        let sender_ok = match sender.as_mut() {
            None if Instant::now() < spout_retry_at => Ok(()),
            Some(s) if s.size() == size => Ok(()),
            Some(s) => s.resize(inner.gpu.device(), size.0, size.1).map(|()| {
                inner.dirty.store(true, Ordering::Relaxed);
            }),
            None => SpoutSender::new(inner.gpu.device(), &inner.name, size.0, size.1).map(|s| {
                sender = Some(s);
                inner.dirty.store(true, Ordering::Relaxed);
            }),
        };
        if let Err(e) = sender_ok {
            sender = None;
            set_state(&inner, OutputState::Failed(e.to_string()));
            spout_retry_at = Instant::now() + Duration::from_secs(5);
        }
        // Without Spout there may still be browser sources.
        let watched = stream.is_some_and(|s| s.watchers() > 0);
        if sender.is_none() && !watched {
            continue;
        }
        if stream.is_some_and(Stream::is_waiting) {
            inner.dirty.store(true, Ordering::Relaxed);
        }

        // Frames whose time has come, by the grid rather than by when this
        // tick really ran: a late tick must not show two frames' worth.
        let now = next.saturating_duration_since(inner.epoch).as_secs_f64();
        let feeds = inner.feeds.lock().map(|f| f.clone()).unwrap_or_default();
        for feed in feeds.values() {
            if feed.lock().is_ok_and(|mut f| f.advance(now)) {
                inner.dirty.store(true, Ordering::Relaxed);
            }
        }

        let speaking = inner.speaking.lock().map(|s| s.clone()).unwrap_or_default();
        let restless = layout.motion.is_animated()
            || !layout.effects.is_empty()
            || layout.light.is_some_and(|l| l.styles.is_animated());
        for slot in &layout.slots {
            let was = levels.get(&slot.source).copied().unwrap_or_default();
            let on = speaking.contains(&slot.source);
            let next = was.after(on, FRAME_INTERVAL.as_secs_f32());
            if next != was {
                levels.insert(slot.source.clone(), next);
            }
            if next != was || (restless && !next.is_off()) {
                inner.dirty.store(true, Ordering::Relaxed);
            }
        }
        levels.retain(|id, l| !l.is_off() && layout.slots.iter().any(|s| &s.source == id));

        if inner.dirty.swap(false, Ordering::Relaxed) {
            let circle = layout.shape == Shape::Circle;
            let mut zoom = HashMap::new();
            // Small enough for the shader to tell frames apart.
            let secs = (now % 3600.0) as f32;
            let mut draws: Vec<Draw> = layout
                .slots
                .iter()
                .filter_map(|slot| {
                    let feed = feeds.get(&slot.source)?.lock().ok()?;
                    let shown = feed.shown.as_ref()?;
                    let (crop, source) = match (shown.crop, &shown.texture) {
                        (Some(crop), Some(t)) => (t.crop(crop), Some(t.clone())),
                        _ => match &layout.faceless {
                            Faceless::Hide => return None,
                            Faceless::Black => ([0.0, 0.0, 1.0, 1.0], None),
                            Faceless::Picture(p) => (p.crop(slot.video.w, slot.video.h), None),
                        },
                    };
                    if let Some(t) = &source {
                        let z = slot_zoom(slot.video.h, crop, t.height);
                        zoom.insert(slot.source.clone(), z);
                    }
                    let level = levels.get(&slot.source).copied().unwrap_or_default();
                    let whole = slot.video.union(&slot.frame).union(&slot.name);
                    Some(Draw {
                        pose: Pose::new(layout.motion, whole, level.motion, secs),
                        video: slot.video,
                        frame: slot.frame,
                        name: slot.name,
                        crop,
                        circle,
                        label: slot.label.clone(),
                        source,
                        sharpen: layout.sharpen,
                        light: level.light,
                    })
                })
                .collect();
            // Those who grew go over their neighbours, and so do effects that
            // reach past the slot.
            let over = |d: &Draw| match layout.effects.is_empty() {
                true => (d.pose.growth(), 0.0),
                false => (d.pose.growth(), d.light),
            };
            draws.sort_by(|a, b| {
                over(a)
                    .partial_cmp(&over(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if let Ok(mut z) = inner.zoom.lock() {
                *z = zoom;
            }
            let Some(c) = compositor.as_mut() else {
                continue;
            };
            match c.render(size.0, size.1, &draws, &layout, secs) {
                Ok(canvas) => {
                    if let Some(s) = sender.as_mut()
                        && s.send(inner.gpu.context(), &canvas)
                    {
                        sent += 1;
                    }
                    if let Some(s) = stream {
                        s.send(&canvas, size.0, size.1);
                    }
                }
                Err(e) => {
                    set_state(&inner, OutputState::Failed(e.to_string()));
                    compositor = None;
                    retry_at = Instant::now() + Duration::from_secs(5);
                    continue;
                }
            }
        } else if let Some(s) = sender.as_mut()
            && s.repeat()
        {
            sent += 1;
        }

        let elapsed = fps_start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            fps = sent as f32 / elapsed.as_secs_f32();
            (fps_start, sent) = (Instant::now(), 0);
        }
        if let Some(s) = &sender {
            set_state(
                &inner,
                OutputState::Sending {
                    name: s.name().to_string(),
                    width: size.0,
                    height: size.1,
                    fps,
                },
            );
        }
    }
}

/// A tick that waits for a busy CPU is a stutter on air, and a tick is short.
fn raise_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// Output pixels per source pixel for a slot `slot_h` pixels tall showing `crop` (normalized) of a frame `frame_h` pixels tall.
fn slot_zoom(slot_h: f32, crop: [f32; 4], frame_h: u32) -> f32 {
    slot_h / (crop[3] * frame_h as f32).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_compares_slot_and_source_pixels() {
        // A 470 px slot showing a fifth of a 1080p frame (216 px) is ~2.2x.
        let z = slot_zoom(470.0, [0.4, 0.4, 0.2, 0.2], 1080);
        assert!((z - 470.0 / 216.0).abs() < 1e-4);
    }

    const DELAY: f64 = 0.2;
    /// pts of frame `i` at 60 fps, in 100 ns units.
    fn pts(i: u64) -> u64 {
        i * 166_667
    }
    fn frame(i: u64) -> Queued {
        Queued {
            pts: pts(i),
            texture: None,
            crop: Some([0.0, 0.0, 1.0, 1.0]),
        }
    }
    fn shown(f: &Feed) -> Option<u64> {
        f.shown.as_ref().map(|q| q.pts / 166_667)
    }

    #[test]
    fn late_frames_still_play_on_their_pts() {
        let mut f = Feed::default();
        // Frame 0 arrives on time, 1 and 2 arrive together 120 ms late.
        f.push(10.0, frame(0));
        f.push(10.0 + 1.0 / 60.0 + 0.12, frame(1));
        f.push(10.0 + 1.0 / 60.0 + 0.12, frame(2));
        assert!(!f.advance(10.0 + DELAY - 0.01));
        // (+1 ms here and below: the clock may drift later by a hair.)
        assert!(f.advance(10.0 + DELAY + 0.001));
        assert_eq!(shown(&f), Some(0));
        f.advance(10.0 + DELAY + 1.0 / 60.0 + 0.001);
        assert_eq!(shown(&f), Some(1));
        f.advance(10.0 + DELAY + 2.0 / 60.0 + 0.001);
        assert_eq!(shown(&f), Some(2));
    }

    #[test]
    fn a_burst_on_join_plays_from_its_end() {
        let mut f = Feed::default();
        // Three seconds of buffered video arrive at once.
        for i in 0..180 {
            f.push(5.0, frame(i));
        }
        assert!(f.queue.len() <= f.clock.room());
        f.advance(5.0 + DELAY);
        // Within the few frames a source may run late.
        assert!(shown(&f) >= Some(177));
    }

    #[test]
    fn the_clock_starts_over_after_a_stall() {
        let mut f = Feed::default();
        f.push(1.0, frame(0));
        // Frame 1 shows up three seconds late: start again from it rather
        // than rushing every frame after it out at once.
        f.push(4.0, frame(1));
        assert!(!f.advance(4.0 + DELAY - 0.01));
        f.advance(4.0 + DELAY);
        assert_eq!(shown(&f), Some(1));
    }

    #[test]
    fn pts_going_backwards_drops_the_old_timeline() {
        let mut f = Feed::default();
        f.push(1.0, frame(600));
        f.push(1.01, frame(0));
        assert_eq!(f.queue.len(), 1);
        f.advance(1.01 + DELAY);
        assert_eq!(shown(&f), Some(0));
    }
}
