//! crewcam output: composites every source's face crop into one transparent
//! canvas on the GPU and publishes it as a Spout2 sender for OBS.
//!
//! - Ingest workers call [`Output::submit_gpu`] for each decoded frame; it
//!   copies the frame (GPU → GPU) into a short queue for that source along
//!   with its crop.
//! - Frames reach the network unevenly, so each one is held until its pts
//!   plus [`JITTER_DELAY`] and then shown: motion stays even at the cost of
//!   that much latency.
//! - A render thread sends exactly 60 frames a second: it redraws all slots
//!   when something changed and otherwise repeats the last canvas, so
//!   receivers see a steady 60 fps whatever the sources do.

pub mod compositor;
mod labels;
pub mod spout;

pub use labels::{LabelStyle, gap as label_gap, inner_box as label_box, luma, text_size};

use compositor::{Compositor, Draw, SourceTexture};
use crewcam_decode::{GpuDevice, GpuFrame, Nv12};
use spout::SpoutSender;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

/// Default Spout sender name.
pub const SENDER_NAME: &str = "crewcam-main";
/// Output frame interval: 60 fps.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// How long a frame is held after its pts says it is due. Measured arrival
/// jitter is about 100–150 ms at p95, so this shows almost every frame on
/// time; see `grid_probe --timing`.
pub const JITTER_DELAY: Duration = Duration::from_millis(200);
/// Most frames a source may hold back: the delay at 60 fps, plus headroom.
const QUEUE_LEN: usize = 16;
/// Lateness this far beyond the usual means the stream stalled or restarted:
/// the clock starts over instead of rushing through stale frames.
const RESYNC_SECS: f64 = 1.5;
/// How fast the clock may drift later on its own (seconds per second), so a
/// source clock that runs a little slow does not grow the delay forever.
const CLOCK_RELAX: f64 = 0.002;

/// One slot of the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub source: String,
    /// Canvas pixels.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Faceless {
    /// Leave the slot out (transparent).
    #[default]
    Hide,
    /// Fill it with black, name tag included.
    Black,
}

/// A picture laid over every slot, stretched to fit it: typically a border
/// with a see-through middle. Cheap to clone; equal only to its own clones.
#[derive(Clone)]
pub struct Frame(Arc<FrameData>);

struct FrameData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Frame {
    /// `rgba`: `width`Ã`height` pixels, straight (not premultiplied) alpha.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        (width > 0 && height > 0 && rgba.len() == width as usize * height as usize * 4).then(|| {
            Self(Arc::new(FrameData {
                width,
                height,
                rgba,
            }))
        })
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.0.rgba
    }
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({}x{})", self.0.width, self.0.height)
    }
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
    /// How names look and where they go.
    pub label: LabelStyle,
    /// Drawn over each slot, under its name.
    pub frame: Option<Frame>,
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
            frame: None,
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

/// Maps a source's pts to local time. The frame that arrived earliest
/// relative to its pts sets the offset; the rest wait until they line up with
/// it, plus [`JITTER_DELAY`].
#[derive(Default)]
struct PtsClock {
    /// Local seconds minus pts seconds for the earliest frame.
    offset: Option<f64>,
    last: f64,
}

impl PtsClock {
    /// Records a frame arriving at `now`; false when the clock started over
    /// (frames queued before are on the old timeline).
    fn arrive(&mut self, pts: u64, now: f64) -> bool {
        let lag = now - pts as f64 / 1e7;
        let kept = match self.offset {
            Some(o) if lag - o < RESYNC_SECS => {
                let relaxed = o + (now - self.last).max(0.0) * CLOCK_RELAX;
                self.offset = Some(relaxed.min(lag));
                true
            }
            _ => {
                self.offset = Some(lag);
                false
            }
        };
        self.last = now;
        kept
    }

    /// Local time at which the frame with `pts` is shown.
    fn due(&self, pts: u64) -> f64 {
        pts as f64 / 1e7 + self.offset.unwrap_or(0.0) + JITTER_DELAY.as_secs_f64()
    }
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
    clock: PtsClock,
    queue: VecDeque<Queued>,
    shown: Option<Queued>,
    spare: Vec<SourceTexture>,
}

impl Feed {
    fn recycle(&mut self, q: Queued) {
        if let Some(t) = q.texture {
            self.spare.push(t);
        }
    }

    /// A texture of `w`×`h` to copy the next frame into: a spare one, the
    /// oldest waiting frame's when the queue is full, or a new one.
    fn texture(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Option<SourceTexture> {
        let (w, h) = (w.max(2) & !1, h.max(2) & !1);
        while let Some(t) = self.spare.pop() {
            if (t.width, t.height) == (w, h) {
                return Some(t);
            }
        }
        if self.queue.len() >= QUEUE_LEN
            && let Some(old) = self.queue.pop_front()
            && let Some(t) = old.texture.filter(|t| (t.width, t.height) == (w, h))
        {
            return Some(t);
        }
        SourceTexture::new(device, w, h).ok()
    }

    /// Queues a frame arriving at `now`.
    fn push(&mut self, now: f64, q: Queued) {
        if !self.clock.arrive(q.pts, now) {
            while let Some(old) = self.queue.pop_front() {
                self.recycle(old);
            }
        }
        while self.queue.len() >= QUEUE_LEN {
            if let Some(old) = self.queue.pop_front() {
                self.recycle(old);
            }
        }
        self.queue.push_back(q);
    }

    /// Puts the newest frame that is due on screen; true if that changed it.
    fn advance(&mut self, now: f64) -> bool {
        let mut changed = false;
        while self
            .queue
            .front()
            .is_some_and(|q| self.clock.due(q.pts) <= now)
        {
            let next = self.queue.pop_front().expect("front");
            if let Some(old) = self.shown.replace(next) {
                self.recycle(old);
            }
            changed = true;
        }
        changed
    }
}

struct Inner {
    gpu: Arc<GpuDevice>,
    name: String,
    /// Zero point of the queues' local time.
    epoch: Instant,
    layout: Mutex<Layout>,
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
    pub fn start(gpu: Arc<GpuDevice>, name: &str) -> Self {
        let inner = Arc::new(Inner {
            gpu,
            name: name.to_string(),
            epoch: Instant::now(),
            layout: Mutex::new(Layout::default()),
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
    /// `copy` fills a texture of `width`×`height` with the frame; `None`
    /// hides the slot from that frame on.
    fn queue(
        &self,
        source: &str,
        pts: u64,
        (width, height): (u32, u32),
        crop: Option<[f32; 4]>,
        copy: impl FnOnce(&SourceTexture),
    ) {
        if !self.wants(source) {
            return;
        }
        let Some(feed) = self.feed(source) else {
            return;
        };
        let Ok(mut feed) = feed.lock() else { return };
        let texture = match crop {
            Some(_) => {
                let Some(t) = feed.texture(self.inner.gpu.device(), width, height) else {
                    return;
                };
                copy(&t);
                Some(t)
            }
            None => None,
        };
        let now = self.inner.epoch.elapsed().as_secs_f64();
        feed.push(now, Queued { pts, texture, crop });
    }

    /// Takes a GPU-decoded frame of `source` and its crop (normalized x, y,
    /// w, h); `None` hides the slot.
    pub fn submit_gpu(&self, source: &str, frame: &GpuFrame<'_>, crop: Option<[f32; 4]>) {
        let ctx = self.inner.gpu.context();
        self.queue(source, frame.pts, (frame.width, frame.height), crop, |t| {
            t.copy_from(ctx, frame)
        });
    }

    /// Takes a CPU frame of `source` (software decoding) with its `pts`.
    pub fn submit_cpu(&self, source: &str, frame: &Nv12<'_>, pts: u64, crop: Option<[f32; 4]>) {
        let ctx = self.inner.gpu.context();
        self.queue(source, pts, (frame.width, frame.height), crop, |t| {
            t.upload(ctx, frame)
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
    let (mut fps_start, mut sent) = (Instant::now(), 0u32);
    let mut fps = 0.0f32;
    let mut next = Instant::now();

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
            retry_at = Instant::now() + Duration::from_secs(5);
            continue;
        }

        // Frames whose time has come.
        let now = inner.epoch.elapsed().as_secs_f64();
        let feeds = inner.feeds.lock().map(|f| f.clone()).unwrap_or_default();
        for feed in feeds.values() {
            if feed.lock().is_ok_and(|mut f| f.advance(now)) {
                inner.dirty.store(true, Ordering::Relaxed);
            }
        }

        if inner.dirty.swap(false, Ordering::Relaxed) {
            let circle = layout.shape == Shape::Circle;
            let mut zoom = HashMap::new();
            let draws: Vec<Draw> = layout
                .slots
                .iter()
                .filter_map(|slot| {
                    let feed = feeds.get(&slot.source)?.lock().ok()?;
                    let shown = feed.shown.as_ref()?;
                    let (crop, source) = match (shown.crop, &shown.texture) {
                        (Some(crop), Some(t)) => (crop, Some(t.clone())),
                        _ if layout.faceless == Faceless::Black => ([0.0, 0.0, 1.0, 1.0], None),
                        _ => return None,
                    };
                    if let Some(t) = &source {
                        let dst = [slot.x, slot.y, slot.w, slot.h];
                        zoom.insert(slot.source.clone(), slot_zoom(dst, crop, t.height));
                    }
                    Some(Draw {
                        dst: [slot.x, slot.y, slot.w, slot.h],
                        crop,
                        circle,
                        label: slot.label.clone(),
                        source,
                        sharpen: layout.sharpen,
                    })
                })
                .collect();
            if let Ok(mut z) = inner.zoom.lock() {
                *z = zoom;
            }
            let (Some(c), Some(s)) = (compositor.as_mut(), sender.as_mut()) else {
                continue;
            };
            match c.render(size.0, size.1, &draws, layout.frame.as_ref(), &layout.label) {
                Ok(canvas) => {
                    if s.send(inner.gpu.context(), &canvas) {
                        sent += 1;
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

/// Output pixels per source pixel for a slot of `dst` (canvas x, y, w, h)
/// showing `crop` (normalized) of a frame `frame_h` pixels tall.
fn slot_zoom(dst: [f32; 4], crop: [f32; 4], frame_h: u32) -> f32 {
    dst[3] / (crop[3] * frame_h as f32).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_compares_slot_and_source_pixels() {
        // A 470 px slot showing a fifth of a 1080p frame (216 px) is ~2.2x.
        let z = slot_zoom([0.0, 0.0, 470.0, 470.0], [0.4, 0.4, 0.2, 0.2], 1080);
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
        assert!(!f.advance(10.0 + DELAY - 0.001));
        // (+1 ms here and below: the clock may drift later by a hair.)
        assert!(f.advance(10.0 + DELAY + 0.001));
        assert_eq!(shown(&f), Some(0));
        f.advance(10.0 + DELAY + 1.0 / 60.0 + 0.001);
        assert_eq!(shown(&f), Some(1));
        f.advance(10.0 + DELAY + 2.0 / 60.0 + 0.001);
        assert_eq!(shown(&f), Some(2));
    }

    #[test]
    fn a_burst_on_join_plays_from_its_newest_frame() {
        let mut f = Feed::default();
        // Three seconds of buffered video arrive at once.
        for i in 0..180 {
            f.push(5.0, frame(i));
        }
        assert!(f.queue.len() <= QUEUE_LEN);
        f.advance(5.0 + DELAY);
        assert_eq!(shown(&f), Some(179));
    }

    #[test]
    fn the_clock_starts_over_after_a_stall() {
        let mut f = Feed::default();
        f.push(1.0, frame(0));
        // Frame 1 shows up three seconds late: start again from it rather
        // than rushing every frame after it out at once.
        f.push(4.0, frame(1));
        assert!(!f.advance(4.0 + DELAY - 0.001));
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
