//! crewcam output: composites every source's face crop into one transparent
//! canvas on the GPU and publishes it as a Spout2 sender for OBS.
//!
//! - Ingest workers call [`Output::submit_gpu`] for each decoded frame; it
//!   copies the frame into that source's texture (GPU → GPU) and records the
//!   crop.
//! - A render thread draws all slots at up to 60 fps, only when something
//!   changed, and hands the canvas to the [`spout::SpoutSender`].

pub mod compositor;
mod labels;
pub mod spout;

use compositor::{Compositor, Draw, SourceTexture};
use crewcam_decode::{GpuDevice, GpuFrame, Nv12};
use spout::SpoutSender;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Default Spout sender name.
pub const SENDER_NAME: &str = "crewcam-main";
/// Highest output frame rate.
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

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

/// The canvas: everything outside the slots is transparent.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub slots: Vec<Slot>,
    pub shape: Shape,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            slots: Vec::new(),
            shape: Shape::Rect,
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

/// A source's latest frame and crop.
struct Feed {
    texture: Option<SourceTexture>,
    /// Normalized x, y, w, h.
    crop: [f32; 4],
    /// Not drawn (no face to show).
    hidden: bool,
}

struct Inner {
    gpu: Arc<GpuDevice>,
    name: String,
    layout: Mutex<Layout>,
    feeds: Mutex<HashMap<String, Arc<Mutex<Feed>>>>,
    /// Something changed since the last frame sent.
    dirty: AtomicBool,
    enabled: AtomicBool,
    stop: AtomicBool,
    state: Mutex<OutputState>,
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
            layout: Mutex::new(Layout::default()),
            feeds: Mutex::default(),
            dirty: AtomicBool::new(true),
            enabled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            state: Mutex::new(OutputState::Off),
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
        Some(
            feeds
                .entry(source.to_string())
                .or_insert_with(|| {
                    Arc::new(Mutex::new(Feed {
                        texture: None,
                        crop: [0.0, 0.0, 1.0, 1.0],
                        hidden: false,
                    }))
                })
                .clone(),
        )
    }

    fn texture_for(&self, feed: &mut Feed, width: u32, height: u32) -> Option<SourceTexture> {
        let (w, h) = (width & !1, height & !1);
        if feed
            .texture
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (w, h))
        {
            feed.texture = SourceTexture::new(self.inner.gpu.device(), w, h).ok();
        }
        feed.texture.clone()
    }

    /// Runs `write` with `source`'s feed and crop when its frame is to be
    /// shown; a `None` crop hides the slot instead.
    fn with_feed(
        &self,
        source: &str,
        crop: Option<[f32; 4]>,
        write: impl FnOnce(&mut Feed, [f32; 4]),
    ) {
        if !self.wants(source) {
            return;
        }
        let Some(feed) = self.feed(source) else {
            return;
        };
        let Ok(mut feed) = feed.lock() else { return };
        let hidden = crop.is_none();
        if feed.hidden != hidden {
            feed.hidden = hidden;
            self.inner.dirty.store(true, Ordering::Relaxed);
        }
        if let Some(crop) = crop {
            write(&mut feed, crop);
        }
    }

    /// Takes a GPU-decoded frame of `source` and its crop (normalized x, y,
    /// w, h); `None` hides the slot.
    pub fn submit_gpu(&self, source: &str, frame: &GpuFrame<'_>, crop: Option<[f32; 4]>) {
        self.with_feed(source, crop, |feed, crop| {
            if let Some(tex) = self.texture_for(feed, frame.width, frame.height) {
                tex.copy_from(self.inner.gpu.context(), frame);
                feed.crop = crop;
                self.inner.dirty.store(true, Ordering::Relaxed);
            }
        });
    }

    /// Takes a CPU frame of `source` (software decoding) and its crop.
    pub fn submit_cpu(&self, source: &str, frame: &Nv12<'_>, crop: Option<[f32; 4]>) {
        self.with_feed(source, crop, |feed, crop| {
            if let Some(tex) = self.texture_for(feed, frame.width, frame.height) {
                tex.upload(self.inner.gpu.context(), frame);
                feed.crop = crop;
                self.inner.dirty.store(true, Ordering::Relaxed);
            }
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
        next += FRAME_INTERVAL;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now;
        }

        if !inner.enabled.load(Ordering::Relaxed) {
            // Dropping the sender unregisters it from Spout.
            sender = None;
            set_state(&inner, OutputState::Off);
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
            Some(s) => s.resize(inner.gpu.device(), size.0, size.1),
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

        if inner.dirty.swap(false, Ordering::Relaxed) {
            let draws: Vec<Draw> = {
                let feeds = inner.feeds.lock().map(|f| f.clone()).unwrap_or_default();
                layout
                    .slots
                    .iter()
                    .filter_map(|slot| {
                        let feed = feeds.get(&slot.source)?.lock().ok()?;
                        if feed.hidden {
                            return None;
                        }
                        Some(Draw {
                            dst: [slot.x, slot.y, slot.w, slot.h],
                            crop: feed.crop,
                            circle: layout.shape == Shape::Circle,
                            label: slot.label.clone(),
                            source: feed.texture.clone()?,
                        })
                    })
                    .collect()
            };
            let (Some(c), Some(s)) = (compositor.as_mut(), sender.as_mut()) else {
                continue;
            };
            match c.render(size.0, size.1, &draws) {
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
