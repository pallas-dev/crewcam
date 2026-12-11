//! Background video ingest: one worker thread per received source.
//!
//! Each worker joins the broadcast through the SOOP Grid agent, decodes every
//! video frame on the GPU and publishes a BGRA preview a few times a second.
//! With face following on, a helper thread runs face detection a few times a
//! second on a small copy of the frame, and the preview is the
//! face-following crop taken from the full-resolution frame. Workers
//! reconnect on their own until stopped.

use crewcam_decode::{
    Decoder, Nv12, PixelRect, PreviewFrame, nv12_crop_to_bgra, nv12_to_bgra_scaled,
};
use crewcam_face::{DETECT_WIDTH, FaceDetector, Framing, Image, Rect, Tracker};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, AgentPorts, GridError, GridEvent, Quality},
    media::{self, FrameKind},
};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
use std::thread;
use std::time::{Duration, Instant};

/// Width of full-frame previews handed to the UI.
pub const PREVIEW_WIDTH: u32 = 640;
/// Height of face-crop previews (taken from the full 1080p frame).
const CROP_HEIGHT: u32 = 360;
/// How often a decoded frame is converted for the preview (~15 fps).
const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);
/// How often face detection runs per source.
const DETECT_INTERVAL: Duration = Duration::from_millis(250);
/// Wait before rejoining after the broadcast ended or was not live.
const ENDED_RETRY: Duration = Duration::from_secs(15);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub enum IngestState {
    Connecting,
    Receiving,
    /// Failed; retrying after a pause.
    Retrying(String),
    /// Not live (any more); checking again later.
    Ended,
}

/// Face-following status of one source.
#[derive(Debug, Clone, PartialEq)]
pub enum FaceState {
    Off,
    /// Detector starting up.
    Starting,
    /// Following someone.
    Found,
    /// Nobody in view; showing the whole frame.
    NotFound,
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// Video frames per second received.
    pub fps: f32,
    /// Received bitrate, Mbit/s.
    pub mbps: f32,
    /// Agent reports P2P (`true`) or CDN (`false`) delivery.
    pub p2p: Option<bool>,
    pub hardware: bool,
    pub resolution: Option<(u32, u32)>,
    pub face: FaceState,
    /// Detector in use, e.g. "YuNet (WinML)".
    pub detector: Option<&'static str>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            fps: 0.0,
            mbps: 0.0,
            p2p: None,
            hardware: false,
            resolution: None,
            face: FaceState::Off,
            detector: None,
        }
    }
}

/// What a worker publishes for the UI.
#[derive(Debug)]
pub struct Shared {
    pub state: IngestState,
    pub stats: Stats,
    pub frame: Option<PreviewFrame>,
    /// Bumped for every new `frame`.
    pub frame_seq: u64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: IngestState::Connecting,
            stats: Stats::default(),
            frame: None,
            frame_seq: 0,
        }
    }
}

pub type SharedHandle = Arc<Mutex<Shared>>;

/// Settings the editor changes while workers run.
#[derive(Debug)]
pub struct Settings {
    /// Slot aspect ratio (w / h) as `f32` bits.
    aspect: AtomicU32,
    face_follow: AtomicBool,
    /// [`Framing::face_height`] as `f32` bits.
    face_height: AtomicU32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            aspect: AtomicU32::new(1f32.to_bits()),
            face_follow: AtomicBool::new(true),
            face_height: AtomicU32::new(Framing::default().face_height.to_bits()),
        }
    }
}

impl Settings {
    pub fn set(&self, aspect: f32, face_follow: bool, face_height: f32) {
        self.aspect.store(aspect.to_bits(), Ordering::Relaxed);
        self.face_follow.store(face_follow, Ordering::Relaxed);
        self.face_height
            .store(face_height.to_bits(), Ordering::Relaxed);
    }

    fn aspect(&self) -> f32 {
        f32::from_bits(self.aspect.load(Ordering::Relaxed))
    }

    fn face_follow(&self) -> bool {
        self.face_follow.load(Ordering::Relaxed)
    }

    fn face_height(&self) -> f32 {
        f32::from_bits(self.face_height.load(Ordering::Relaxed))
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    shared: SharedHandle,
}

/// The set of running workers.
#[derive(Default)]
pub struct Ingest {
    workers: HashMap<String, Worker>,
    /// Agent ports, discovered once through the launcher and shared.
    ports: Arc<Mutex<Option<AgentPorts>>>,
    pub settings: Arc<Settings>,
}

impl Drop for Ingest {
    fn drop(&mut self) {
        self.sync(&[]);
    }
}

impl Ingest {
    /// Runs exactly the workers in `wanted`: starts missing ones, stops the rest.
    pub fn sync(&mut self, wanted: &[String]) {
        self.workers.retain(|id, w| {
            let keep = wanted.contains(id);
            if !keep {
                w.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for id in wanted {
            if self.workers.contains_key(id) {
                continue;
            }
            let worker = Worker {
                stop: Arc::new(AtomicBool::new(false)),
                shared: Arc::new(Mutex::new(Shared::default())),
            };
            let ctx = WorkerCtx {
                id: id.clone(),
                stop: worker.stop.clone(),
                shared: worker.shared.clone(),
                ports: self.ports.clone(),
                settings: self.settings.clone(),
            };
            let spawned = thread::Builder::new()
                .name(format!("ingest-{id}"))
                .spawn(move || run(ctx));
            if spawned.is_ok() {
                self.workers.insert(id.clone(), worker);
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &SharedHandle)> {
        self.workers.iter().map(|(id, w)| (id, &w.shared))
    }
}

struct WorkerCtx {
    id: String,
    stop: Arc<AtomicBool>,
    shared: SharedHandle,
    ports: Arc<Mutex<Option<AgentPorts>>>,
    settings: Arc<Settings>,
}

impl WorkerCtx {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn update(&self, f: impl FnOnce(&mut Shared)) {
        if let Ok(mut s) = self.shared.lock() {
            f(&mut s);
        }
    }
}

/// Sleeps up to `d`, waking early when stopped.
fn nap(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(100));
    }
}

// ---- face detection thread ------------------------------------------------

/// A detection request: small frame + its time (seconds since worker start).
type DetectJob = (Image, f64);
/// Latest detection result: faces + time of the frame they came from.
type DetectResult = Arc<Mutex<Option<(Vec<Rect>, f64)>>>;

/// Detection runs on its own thread so a slow detection never holds up
/// decoding. It is started lazily the first time face following is on.
struct FaceWorker {
    jobs: SyncSender<DetectJob>,
    result: DetectResult,
    /// Set once the detector is up: its name, or why it failed.
    status: Arc<Mutex<Option<Result<&'static str, String>>>>,
}

impl FaceWorker {
    fn start(id: &str) -> Option<Self> {
        // Capacity 1: while one detection runs, newer frames are skipped.
        let (jobs, rx) = mpsc::sync_channel::<DetectJob>(1);
        let result: DetectResult = Arc::default();
        let status = Arc::new(Mutex::new(None));
        let (r, s) = (result.clone(), status.clone());
        thread::Builder::new()
            .name(format!("face-{id}"))
            .spawn(move || detect_loop(rx, r, s))
            .ok()?;
        Some(Self {
            jobs,
            result,
            status,
        })
    }
}

fn detect_loop(
    jobs: Receiver<DetectJob>,
    result: DetectResult,
    status: Arc<Mutex<Option<Result<&'static str, String>>>>,
) {
    let mut detector = match FaceDetector::new() {
        Ok(d) => {
            *status.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(d.backend_name()));
            d
        }
        Err(e) => {
            *status.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(e.to_string()));
            return;
        }
    };
    // Ends when the worker drops its sender.
    for (image, t) in jobs {
        if let Ok(faces) = detector.detect(&image)
            && let Ok(mut r) = result.lock()
        {
            *r = Some((faces, t));
        }
    }
}

// ---- worker -----------------------------------------------------------------

fn run(ctx: WorkerCtx) {
    let client = SoopClient::new();
    let mut face: Option<FaceWorker> = None;
    let mut backoff = Duration::from_secs(1);
    while !ctx.stopped() {
        ctx.update(|s| s.state = IngestState::Connecting);
        match session(&ctx, &client, &mut face) {
            Ok(Outcome::Stopped) => break,
            Ok(Outcome::Ended) => {
                ctx.update(|s| s.state = IngestState::Ended);
                backoff = Duration::from_secs(1);
                nap(&ctx.stop, ENDED_RETRY);
            }
            Err(e) => {
                ctx.update(|s| s.state = IngestState::Retrying(e));
                nap(&ctx.stop, backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

enum Outcome {
    Stopped,
    Ended,
}

fn agent_ports(ports: &Mutex<Option<AgentPorts>>) -> Result<AgentPorts, String> {
    let mut cached = ports.lock().map_err(|e| e.to_string())?;
    if let Some(p) = *cached {
        return Ok(p);
    }
    // Starts SOOPLiveLauncher.exe first if it is not running.
    let p = grid::start_agent(Duration::from_secs(15)).map_err(|e| e.to_string())?;
    *cached = Some(p);
    Ok(p)
}

/// Per-session face-following state.
struct Follow {
    tracker: Tracker,
    /// Time of the last detection fed to the tracker.
    fed: f64,
    last_sent: Option<Instant>,
}

fn session(
    ctx: &WorkerCtx,
    client: &SoopClient,
    face: &mut Option<FaceWorker>,
) -> Result<Outcome, String> {
    let Some(info) = client.join_info(&ctx.id).map_err(|e| e.to_string())? else {
        return Ok(Outcome::Ended);
    };
    let agent = agent_ports(&ctx.ports)?;
    let mut sess = match grid::GridSession::join(
        agent,
        &info,
        Quality::for_1080p(&info),
        &grid::random_guid(),
        Duration::from_secs(20),
        |_, _| {},
    ) {
        Ok(s) => s,
        Err(e) => {
            // The agent may have restarted on another port: rediscover next time.
            if matches!(e, GridError::Socket(_) | GridError::Timeout(_)) {
                ctx.ports.lock().map(|mut p| *p = None).ok();
            }
            return Err(e.to_string());
        }
    };
    sess.set_buffer_left(2.0);

    let mut decoder = Decoder::new(PREVIEW_WIDTH).map_err(|e| e.to_string())?;
    ctx.update(|s| {
        s.state = IngestState::Receiving;
        s.stats.hardware = decoder.is_hardware();
    });

    let clock = Instant::now();
    let mut follow = Follow {
        tracker: Tracker::default(),
        fed: f64::NEG_INFINITY,
        last_sent: None,
    };
    let mut started = false; // decoding starts at a keyframe
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    let (mut window_start, mut frames, mut bytes) = (Instant::now(), 0u32, 0usize);
    let mut p2p = None;
    let mut resolution = None;

    while !ctx.stopped() {
        let event = match sess.next(Duration::from_millis(200)) {
            Ok(e) => e,
            Err(GridError::BroadcastEnded) => return Ok(Outcome::Ended),
            Err(e) => return Err(e.to_string()),
        };
        match event {
            Some(GridEvent::Media(msg)) => {
                bytes += msg.len();
                for f in media::frames(&msg).flatten() {
                    if !f.kind.is_video() {
                        continue;
                    }
                    frames += 1;
                    if f.kind == FrameKind::VideoKey {
                        started = true;
                        if resolution.is_none() {
                            resolution = media::nal_units(f.payload)
                                .find_map(media::parse_sps)
                                .map(|s| (s.width, s.height));
                        }
                    }
                    if !started {
                        continue;
                    }
                    let want = last_preview.elapsed() >= PREVIEW_INTERVAL;
                    let mut preview = None;
                    let pushed = decoder.push_with(f.payload, f.pts, want, &mut |frame, pts| {
                        let t = clock.elapsed().as_secs_f64();
                        preview = Some(make_preview(ctx, face, &mut follow, &frame, pts, t));
                    });
                    match pushed {
                        Ok(_) => {
                            if let Some(p) = preview {
                                last_preview = Instant::now();
                                ctx.update(|s| {
                                    s.frame = Some(p);
                                    s.frame_seq += 1;
                                });
                            }
                        }
                        Err(_) => {
                            // Start over cleanly from the next keyframe.
                            decoder = Decoder::new(PREVIEW_WIDTH).map_err(|e| e.to_string())?;
                            started = false;
                        }
                    }
                }
            }
            Some(GridEvent::Control(v)) if v["SVC"].as_i64() == Some(grid::svc::SEND_LOG) => {
                p2p = v["DATA"]["LOG"].as_str().map(|s| s.ends_with('P'));
            }
            Some(GridEvent::Control(_)) | None => {}
        }

        let elapsed = window_start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let secs = elapsed.as_secs_f32();
            let face_state = face_state(ctx, face, &follow, clock.elapsed().as_secs_f64());
            let detector = face
                .as_ref()
                .and_then(|f| f.status.lock().ok()?.clone()?.ok());
            ctx.update(|s| {
                s.stats.fps = frames as f32 / secs;
                s.stats.mbps = bytes as f32 * 8.0 / secs / 1e6;
                s.stats.p2p = p2p;
                s.stats.resolution = resolution;
                s.stats.face = face_state;
                s.stats.detector = detector;
            });
            (window_start, frames, bytes) = (Instant::now(), 0, 0);
        }
    }
    sess.close();
    Ok(Outcome::Stopped)
}

fn face_state(ctx: &WorkerCtx, face: &Option<FaceWorker>, follow: &Follow, t: f64) -> FaceState {
    if !ctx.settings.face_follow() {
        return FaceState::Off;
    }
    let Some(fw) = face else {
        return FaceState::Starting;
    };
    match fw.status.lock().ok().and_then(|s| s.clone()) {
        None => FaceState::Starting,
        Some(Err(e)) => FaceState::Unavailable(e),
        Some(Ok(_)) if follow.tracker.has_face(t) => FaceState::Found,
        Some(Ok(_)) => FaceState::NotFound,
    }
}

/// Builds the preview for a decoded frame: the face-following crop when
/// face following is on, else the whole frame.
fn make_preview(
    ctx: &WorkerCtx,
    face: &mut Option<FaceWorker>,
    follow: &mut Follow,
    frame: &Nv12<'_>,
    pts: u64,
    t: f64,
) -> PreviewFrame {
    let full = || {
        let (width, height, bgra) = nv12_to_bgra_scaled(frame, PREVIEW_WIDTH);
        PreviewFrame {
            width,
            height,
            bgra,
            pts,
        }
    };
    if !ctx.settings.face_follow() {
        return full();
    }
    if face.is_none() {
        *face = FaceWorker::start(&ctx.id);
    }
    let Some(fw) = face.as_ref() else {
        return full();
    };
    let frame_aspect = frame.width as f32 / frame.height.max(1) as f32;

    // Hand a small copy to the detector a few times a second.
    if follow
        .last_sent
        .is_none_or(|s| s.elapsed() >= DETECT_INTERVAL)
    {
        let (width, height, bgra) = nv12_to_bgra_scaled(frame, DETECT_WIDTH);
        match fw.jobs.try_send((
            Image {
                width,
                height,
                bgra,
            },
            t,
        )) {
            Ok(()) | Err(TrySendError::Full(_)) => follow.last_sent = Some(Instant::now()),
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
    // Feed any new detection to the tracker.
    let latest = fw.result.lock().ok().and_then(|r| r.clone());
    if let Some((faces, at)) = latest
        && at > follow.fed
    {
        follow.tracker.update(&faces, frame_aspect, at);
        follow.fed = at;
    }

    follow.tracker.framing.face_height = ctx.settings.face_height();
    let aspect = ctx.settings.aspect().clamp(0.2, 5.0);
    let c = follow.tracker.crop(aspect, frame_aspect, t);
    let (fw_px, fh_px) = (frame.width as f32, frame.height as f32);
    let rect = PixelRect {
        x: (c.x * fw_px) as u32,
        y: (c.y * fh_px) as u32,
        w: ((c.w * fw_px).round() as u32).max(1),
        h: ((c.h * fh_px).round() as u32).max(1),
    };
    // Never upscale: a small crop stays at its own resolution.
    let height = CROP_HEIGHT.min(rect.h).max(1);
    let width = ((height as f32 * aspect).round() as u32).max(1);
    PreviewFrame {
        width,
        height,
        bgra: nv12_crop_to_bgra(frame, rect, width, height),
        pts,
    }
}
