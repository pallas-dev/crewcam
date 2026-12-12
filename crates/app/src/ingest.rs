//! Background video ingest: one worker thread per received source.
//!
//! Each worker joins the broadcast through the SOOP Grid agent, decodes every
//! video frame on the GPU and publishes a BGRA preview a few times a second.
//! A helper thread runs face detection a few times a
//! second on a small copy of the frame, and the preview is the
//! face-following crop taken from the full-resolution frame. Workers
//! reconnect on their own until stopped.

use crewcam_decode::{
    Decoder, GpuDevice, GpuFrame, Nv12, PixelRect, PreviewFrame, nv12_crop_to_bgra,
    nv12_to_bgra_scaled,
};
use crewcam_face::{DETECT_WIDTH, Face, FaceDetector, FaceKind, Framing, Image, Rect, Tracker};
use crewcam_output::{Output, SENDER_NAME};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, AgentPorts, GridError, GridEvent, Quality},
    media::{self, FrameKind},
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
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
    /// Showing a fixed region; no face is looked for.
    Fixed,
    /// Nobody in view; showing the whole frame.
    NotFound,
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    /// The broadcast's frame rate, from the timestamps of the frames
    /// received in the last second (steady even when they arrive in bursts).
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
    /// Latest picker snapshot, when one was asked for.
    pub snapshot: Option<Snapshot>,
    pub snapshot_seq: u64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: IngestState::Connecting,
            stats: Stats::default(),
            frame: None,
            frame_seq: 0,
            snapshot: None,
            snapshot_seq: 0,
        }
    }
}

pub type SharedHandle = Arc<Mutex<Shared>>;

/// Settings the editor changes while workers run.
#[derive(Debug)]
pub struct Settings {
    /// Slot aspect ratio (w / h) as `f32` bits.
    aspect: AtomicU32,
    /// [`Framing::face_height`] as `f32` bits.
    face_height: AtomicU32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            aspect: AtomicU32::new(1f32.to_bits()),
            face_height: AtomicU32::new(Framing::default().face_height.to_bits()),
        }
    }
}

impl Settings {
    pub fn set(&self, aspect: f32, face_height: f32) {
        self.aspect.store(aspect.to_bits(), Ordering::Relaxed);
        self.face_height
            .store(face_height.to_bits(), Ordering::Relaxed);
    }

    fn aspect(&self) -> f32 {
        f32::from_bits(self.aspect.load(Ordering::Relaxed))
    }

    fn face_height(&self) -> f32 {
        f32::from_bits(self.face_height.load(Ordering::Relaxed))
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    shared: SharedHandle,
    person: Arc<PersonCtl>,
}

/// The set of running workers, plus the GPU device they decode on and the
/// Spout2 output they feed.
pub struct Ingest {
    workers: HashMap<String, Worker>,
    /// Agent ports, discovered once through the launcher and shared.
    ports: Arc<Mutex<Option<AgentPorts>>>,
    pub settings: Arc<Settings>,
    gpu: Option<Arc<GpuDevice>>,
    output: Option<Arc<Output>>,
    /// Priority region per source, kept across worker restarts.
    regions: HashMap<String, Rect>,
    /// Sources whose region is shown as is, without looking for faces.
    fixed: HashSet<String>,
    /// Kind of faces to look for per source, when not the default.
    kinds: HashMap<String, FaceKind>,
}

impl Drop for Ingest {
    fn drop(&mut self) {
        self.sync(&[]);
        self.shutdown();
    }
}

impl Ingest {
    pub fn new() -> Self {
        // Made on its own thread: setup joins the COM multithreaded
        // apartment, which the UI thread must not.
        let gpu = match thread::spawn(GpuDevice::new).join() {
            Ok(Ok(gpu)) => Some(Arc::new(gpu)),
            Ok(Err(e)) => {
                eprintln!("crewcam: no shared GPU device, Spout2 output is off: {e}");
                None
            }
            Err(_) => None,
        };
        let output = gpu
            .clone()
            .map(|gpu| Arc::new(Output::start(gpu, sender_name())));
        Self {
            workers: HashMap::new(),
            ports: Arc::default(),
            settings: Arc::default(),
            gpu,
            output,
            regions: HashMap::new(),
            fixed: HashSet::new(),
            kinds: HashMap::new(),
        }
    }

    /// Looks for real faces, anime-style ones (VTuber avatars) or both in `id`.
    pub fn set_kind(&mut self, id: &str, kind: FaceKind) {
        if kind == default_kind() {
            self.kinds.remove(id);
        } else {
            self.kinds.insert(id.to_string(), kind);
        }
        if let Some(w) = self.workers.get(id) {
            w.person.kind.store(kind_code(kind), Ordering::Relaxed);
        }
    }

    /// Shows the region of `id` as is instead of following faces in it, for
    /// broadcasters the detector cannot see (VTuber avatars).
    pub fn set_fixed(&mut self, id: &str, on: bool) {
        if on {
            self.fixed.insert(id.to_string());
        } else {
            self.fixed.remove(id);
        }
        if let Some(w) = self.workers.get(id) {
            w.person.fixed.store(on, Ordering::Relaxed);
        }
    }

    /// Only follows faces inside `region` (normalized frame coordinates) of
    /// `id`, looking there more closely; `None` searches the whole frame.
    pub fn set_region(&mut self, id: &str, region: Option<Rect>) {
        match region {
            Some(r) => self.regions.insert(id.to_string(), r),
            None => self.regions.remove(id),
        };
        if let Some(w) = self.workers.get(id)
            && let Ok(mut r) = w.person.region.lock()
        {
            *r = region;
        }
    }

    /// Asks the worker of `id` for a picker snapshot (arrives in its `Shared`).
    /// Returns false if `id` is not being received.
    pub fn request_snapshot(&self, id: &str) -> bool {
        let Some(w) = self.workers.get(id) else {
            return false;
        };
        if let Ok(mut s) = w.shared.lock() {
            s.snapshot = None;
        }
        w.person.want_snapshot.store(true, Ordering::Relaxed);
        true
    }

    /// The Spout2 output, if the GPU device could be created.
    pub fn output(&self) -> Option<&Output> {
        self.output.as_deref()
    }

    /// Stops the output so its Spout sender is unregistered before exit.
    pub fn shutdown(&self) {
        if let Some(o) = &self.output {
            o.shutdown();
        }
    }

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
            let person = PersonCtl {
                region: Mutex::new(self.regions.get(id).copied()),
                fixed: AtomicBool::new(self.fixed.contains(id)),
                kind: AtomicU8::new(kind_code(
                    self.kinds.get(id).copied().unwrap_or_else(default_kind),
                )),
                want_snapshot: AtomicBool::new(false),
            };
            let worker = Worker {
                stop: Arc::new(AtomicBool::new(false)),
                shared: Arc::new(Mutex::new(Shared::default())),
                person: Arc::new(person),
            };
            let ctx = WorkerCtx {
                id: id.clone(),
                stop: worker.stop.clone(),
                shared: worker.shared.clone(),
                ports: self.ports.clone(),
                settings: self.settings.clone(),
                gpu: self.gpu.clone(),
                output: self.output.clone(),
                person: worker.person.clone(),
            };
            let spawned = thread::Builder::new()
                .name(format!("ingest-{id}"))
                .spawn(move || run(ctx));
            if spawned.is_ok() {
                self.workers.insert(id.clone(), worker);
            }
        }
    }

    pub fn shared(&self, id: &str) -> Option<&SharedHandle> {
        self.workers.get(id).map(|w| &w.shared)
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
    gpu: Option<Arc<GpuDevice>>,
    output: Option<Arc<Output>>,
    person: Arc<PersonCtl>,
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
/// Spout sender name: `CREWCAM_SPOUT_NAME` if set (to run a second copy
/// next to one that already sends), otherwise [`SENDER_NAME`].
pub fn sender_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("CREWCAM_SPOUT_NAME")
            .ok()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| SENDER_NAME.to_string())
    })
}

fn nap(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(100));
    }
}

// ---- face detection thread ------------------------------------------------

/// Width of the frame copy shown in the region picker, sharp enough to see
/// small webcam faces when drawing a box around one.
const SNAPSHOT_WIDTH: u32 = 1280;

/// A detection request.
struct DetectJob {
    /// `DETECT_WIDTH` copy of the frame, for finding faces.
    small: Image,
    /// The priority region cut out at up to `DETECT_WIDTH`, so small faces
    /// in it get more pixels than in `small`.
    zoom: Option<(Image, Rect)>,
    /// Frame time (seconds since the worker started).
    t: f64,
    /// `SNAPSHOT_WIDTH` copy to publish as a picker snapshot, when one is wanted.
    snapshot: Option<Image>,
}

/// Latest detection result: faces to follow + time of the frame they came from.
type DetectResult = Arc<Mutex<Option<(Vec<Rect>, f64)>>>;

/// Where to look in one source, set from the editor.
#[derive(Default)]
pub struct PersonCtl {
    /// Priority region: only faces centred in it are followed.
    region: Mutex<Option<Rect>>,
    /// Show the region itself, without looking for faces.
    fixed: AtomicBool,
    /// Kind of faces to look for, as [`kind_code`].
    kind: AtomicU8,
    /// The editor wants a snapshot to pick from.
    want_snapshot: AtomicBool,
}

impl PersonCtl {
    fn region(&self) -> Option<Rect> {
        self.region.lock().ok().and_then(|r| *r)
    }

    fn kind(&self) -> FaceKind {
        match self.kind.load(Ordering::Relaxed) {
            1 => FaceKind::Anime,
            2 => FaceKind::Both,
            _ => FaceKind::Human,
        }
    }

    /// The region to show as is, if this source has one.
    fn fixed(&self) -> Option<Rect> {
        self.region().filter(|_| self.fixed.load(Ordering::Relaxed))
    }
}

/// A full frame with the faces found in it, for drawing a priority region.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub frame: PreviewFrame,
    /// Normalized positions, inside the region or not.
    pub faces: Vec<Rect>,
}

/// Detection runs on its own thread so a slow detection never holds up
/// decoding. It is started lazily the first time it is needed.
struct FaceWorker {
    jobs: SyncSender<DetectJob>,
    result: DetectResult,
    /// Set once the detector is up: its name, or why it failed.
    status: Arc<Mutex<Option<Result<&'static str, String>>>>,
}

impl FaceWorker {
    fn start(ctx: &WorkerCtx) -> Option<Self> {
        // Capacity 1: while one detection runs, newer frames are skipped.
        let (jobs, rx) = mpsc::sync_channel::<DetectJob>(1);
        let result: DetectResult = Arc::default();
        let status = Arc::new(Mutex::new(None));
        let (r, s) = (result.clone(), status.clone());
        let (person, shared) = (ctx.person.clone(), ctx.shared.clone());
        thread::Builder::new()
            .name(format!("face-{}", ctx.id))
            .spawn(move || detect_loop(rx, r, s, person, shared))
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
    person: Arc<PersonCtl>,
    shared: SharedHandle,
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
    for job in jobs {
        let kind = person.kind();
        let Ok(mut faces) = detector.detect_kind(&job.small, kind) else {
            continue;
        };
        // A second, closer look inside the priority region.
        if let Some((image, region)) = &job.zoom
            && let Ok(near) = detector.detect_kind(image, kind)
        {
            faces = merge_zoomed(faces, near, *region);
        }
        // The picker shows every face, so the region can be drawn around one.
        if let Some(view) = job.snapshot {
            let snapshot = Snapshot {
                frame: PreviewFrame {
                    width: view.width,
                    height: view.height,
                    bgra: view.bgra,
                    pts: 0,
                },
                faces: faces.iter().map(|f| f.rect).collect(),
            };
            if let Ok(mut s) = shared.lock() {
                s.snapshot = Some(snapshot);
                s.snapshot_seq += 1;
            }
        }
        // Faces outside the region never get followed.
        if let Some(r) = person.region() {
            faces.retain(|f| in_region(r, f.rect));
        }
        let follow: Vec<Rect> = faces.iter().map(|f| f.rect).collect();
        if let Ok(mut r) = result.lock() {
            *r = Some((follow, job.t));
        }
    }
}

/// Kind of faces looked for unless a source says otherwise.
fn default_kind() -> FaceKind {
    crate::state::Faces::default().kind()
}

/// [`FaceKind`] as stored in an atomic.
fn kind_code(kind: FaceKind) -> u8 {
    match kind {
        FaceKind::Human => 0,
        FaceKind::Anime => 1,
        FaceKind::Both => 2,
    }
}

/// Whether a face (its centre) is inside the priority region.
fn in_region(region: Rect, face: Rect) -> bool {
    let (x, y) = face.center();
    x >= region.x && x <= region.x + region.w && y >= region.y && y <= region.y + region.h
}

/// Adds faces found in the zoomed-in `region` (coordinates of that cut-out)
/// to the whole-frame ones. Where both found the same face, the closer look
/// wins. Largest first, like the detector's own results.
fn merge_zoomed(whole: Vec<Face>, near: Vec<Face>, region: Rect) -> Vec<Face> {
    let to_frame = |x: f32, y: f32| [region.x + x * region.w, region.y + y * region.h];
    let mut faces: Vec<Face> = near
        .into_iter()
        .map(|f| {
            let [x, y] = to_frame(f.rect.x, f.rect.y);
            Face {
                rect: Rect {
                    x,
                    y,
                    w: f.rect.w * region.w,
                    h: f.rect.h * region.h,
                },
                score: f.score,
                landmarks: f.landmarks.map(|l| l.map(|[x, y]| to_frame(x, y))),
            }
        })
        .collect();
    let rest: Vec<Face> = whole
        .into_iter()
        .filter(|w| faces.iter().all(|z| z.rect.iou(&w.rect) < 0.3))
        .collect();
    faces.extend(rest);
    faces.sort_by(|a, b| b.rect.area().total_cmp(&a.rect.area()));
    faces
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

/// Per-session framing state.
struct Follow {
    tracker: Tracker,
    /// Time of the last detection fed to the tracker.
    fed: f64,
    last_sent: Option<Instant>,
    /// Crop of the latest decoded frame, normalized.
    crop: Rect,
    /// Whether the slot is on air: hidden while no face is in view.
    shown: bool,
}

impl Default for Follow {
    fn default() -> Self {
        Self {
            tracker: Tracker::default(),
            fed: f64::NEG_INFINITY,
            last_sent: None,
            crop: Rect::FULL,
            shown: false,
        }
    }
}

/// A decoder on the shared GPU device when there is one, so frames can go
/// to the output without leaving the GPU. Returns whether it is shared.
fn new_decoder(ctx: &WorkerCtx) -> Result<(Decoder, bool), String> {
    if let Some(gpu) = &ctx.gpu
        && let Ok(d) = Decoder::with_gpu(PREVIEW_WIDTH, gpu.clone())
    {
        return Ok((d, true));
    }
    Decoder::new(PREVIEW_WIDTH)
        .map(|d| (d, false))
        .map_err(|e| e.to_string())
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

    let (mut decoder, mut shared_gpu) = new_decoder(ctx)?;
    ctx.update(|s| {
        s.state = IngestState::Receiving;
        s.stats.hardware = decoder.is_hardware();
    });

    let clock = Instant::now();
    let follow = RefCell::new(Follow::default());
    let mut started = false; // decoding starts at a keyframe
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    let (mut window_start, mut frames, mut bytes) = (Instant::now(), 0u32, 0usize);
    let mut rate = FrameRate::default();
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
                    rate.push(f.pts);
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
                    if face.is_none() {
                        *face = FaceWorker::start(ctx);
                    }
                    let face = face.as_ref();
                    let output = ctx.output.as_deref().filter(|o| o.wants(&ctx.id));
                    let gpu_frames = shared_gpu && decoder.is_hardware();
                    let preview_due = last_preview.elapsed() >= PREVIEW_INTERVAL;
                    // Software decoding: every frame the output shows comes from the CPU.
                    let cpu_output = output.filter(|_| !gpu_frames);
                    let want_cpu = preview_due || cpu_output.is_some();

                    let mut preview = None;
                    let pushed = decoder.push_frames(
                        f.payload,
                        f.pts,
                        want_cpu,
                        &mut |frame: GpuFrame<'_>| {
                            if !gpu_frames {
                                return;
                            }
                            let t = clock.elapsed().as_secs_f64();
                            let aspect = frame.width as f32 / frame.height.max(1) as f32;
                            let crop = update_crop(ctx, face, &mut follow.borrow_mut(), aspect, t);
                            if let Some(out) = output {
                                let shown = follow.borrow().shown;
                                out.submit_gpu(
                                    &ctx.id,
                                    &frame,
                                    shown.then_some([crop.x, crop.y, crop.w, crop.h]),
                                );
                            }
                        },
                        &mut |frame: Nv12<'_>, pts| {
                            let t = clock.elapsed().as_secs_f64();
                            let mut follow = follow.borrow_mut();
                            if !gpu_frames {
                                let aspect = frame.width as f32 / frame.height.max(1) as f32;
                                update_crop(ctx, face, &mut follow, aspect, t);
                            }
                            if let Some(fw) = face {
                                send_detection(ctx, fw, &mut follow, &frame, t);
                            }
                            let crop = follow.crop;
                            if let Some(out) = cpu_output {
                                out.submit_cpu(
                                    &ctx.id,
                                    &frame,
                                    pts,
                                    follow.shown.then_some([crop.x, crop.y, crop.w, crop.h]),
                                );
                            }
                            if preview_due {
                                preview = Some(make_preview(ctx, crop, &frame, pts));
                            }
                        },
                    );
                    match pushed {
                        Ok(()) => {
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
                            (decoder, shared_gpu) = new_decoder(ctx)?;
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
            let face_state = face_state(ctx, face, &follow.borrow(), clock.elapsed().as_secs_f64());
            let detector = face
                .as_ref()
                .and_then(|f| f.status.lock().ok()?.clone()?.ok());
            ctx.update(|s| {
                s.stats.fps = rate.fps().unwrap_or(frames as f32 / secs);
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

/// Frame rate from presentation timestamps: frames arrive in bursts and in
/// decode order (B-frames go back in time), so the rate is taken from the
/// gaps between neighbouring timestamps. Gaps well above the typical one
/// (a dropped frame, a restart) are left out, and the rest are averaged:
/// SOOP stamps whole milliseconds, so 60 fps comes as 17, 17, 16 ms.
#[derive(Default)]
struct FrameRate {
    /// pts seen since the last [`FrameRate::fps`], 100 ns units.
    pts: Vec<u64>,
}

impl FrameRate {
    fn push(&mut self, pts: u64) {
        self.pts.push(pts);
    }

    /// The rate over the frames pushed since the last call, then starts
    /// over. `None` with too few frames to tell.
    fn fps(&mut self) -> Option<f32> {
        let mut pts = std::mem::take(&mut self.pts);
        pts.sort_unstable();
        pts.dedup();
        let mut gaps: Vec<u64> = pts.windows(2).map(|w| w[1] - w[0]).collect();
        if gaps.len() < 2 {
            return None;
        }
        let mid = gaps.len() / 2;
        let typical = *gaps.select_nth_unstable(mid).1;
        let normal: Vec<u64> = gaps.into_iter().filter(|&g| g * 2 < typical * 3).collect();
        let mean = normal.iter().sum::<u64>() as f32 / normal.len() as f32;
        Some(1e7 / mean)
    }
}

fn face_state(ctx: &WorkerCtx, face: &Option<FaceWorker>, follow: &Follow, t: f64) -> FaceState {
    if ctx.person.fixed().is_some() {
        return FaceState::Fixed;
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

/// Moves the crop for a new frame: follows the face, or shows the fixed
/// region. Runs for every decoded frame, so the output
/// moves smoothly at the full frame rate.
fn update_crop(
    ctx: &WorkerCtx,
    face: Option<&FaceWorker>,
    follow: &mut Follow,
    frame_aspect: f32,
    t: f64,
) -> Rect {
    let aspect = ctx.settings.aspect().clamp(0.2, 5.0);
    let crop = if let Some(region) = ctx.person.fixed() {
        follow.shown = true;
        fixed_crop(region, aspect, frame_aspect)
    } else {
        // Feed any new detection to the tracker.
        let latest = face.and_then(|fw| fw.result.lock().ok().and_then(|r| r.clone()));
        if let Some((faces, at)) = latest
            && at > follow.fed
        {
            follow.tracker.update(&faces, frame_aspect, at);
            follow.fed = at;
        }
        // Nobody in view: the slot goes off air rather than showing the whole
        // frame. Without a working detector there is no telling, so it stays.
        let blind = face.is_none_or(|fw| matches!(fw.status.lock().as_deref(), Ok(Some(Err(_)))));
        let shown = blind || follow.tracker.has_face(t);
        if shown && !follow.shown {
            follow.tracker.snap();
        }
        follow.shown = shown;
        follow.tracker.framing.face_height = ctx.settings.face_height();
        follow.tracker.crop(aspect, frame_aspect, t)
    };
    follow.crop = crop;
    crop
}

/// The crop of the slot's shape (`aspect`, w / h in pixels) that holds all of
/// `region`, centred on it and kept inside the frame (`frame_aspect`).
fn fixed_crop(region: Rect, aspect: f32, frame_aspect: f32) -> Rect {
    // Normalized width per normalized height for this pixel shape.
    let k = aspect / frame_aspect.max(0.01);
    let mut h = region.h.max(region.w / k);
    let mut w = h * k;
    if w > 1.0 {
        w = 1.0;
        h = w / k;
    }
    if h > 1.0 {
        h = 1.0;
        w = h * k;
    }
    let (cx, cy) = region.center();
    Rect {
        x: (cx - w / 2.0).clamp(0.0, 1.0 - w),
        y: (cy - h / 2.0).clamp(0.0, 1.0 - h),
        w,
        h,
    }
}

/// Hands a small copy of the frame to the detector a few times a second.
fn send_detection(ctx: &WorkerCtx, fw: &FaceWorker, follow: &mut Follow, frame: &Nv12<'_>, t: f64) {
    let snapshot = ctx.person.want_snapshot.load(Ordering::Relaxed);
    // A fixed region needs no faces (a snapshot still finds them for the picker).
    let due = ctx.person.fixed().is_none()
        && follow
            .last_sent
            .is_none_or(|s| s.elapsed() >= DETECT_INTERVAL);
    if !snapshot && !due {
        return;
    }
    let image = |w| {
        let (width, height, bgra) = nv12_to_bgra_scaled(frame, w);
        Image {
            width,
            height,
            bgra,
        }
    };
    // The region at full resolution, up to twice enlarged but no wider than
    // the detector input.
    let zoom = ctx.person.region().and_then(|r| {
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        let px = PixelRect {
            x: (r.x * fw) as u32,
            y: (r.y * fh) as u32,
            w: (r.w * fw).round() as u32,
            h: (r.h * fh).round() as u32,
        };
        if px.w < 16 || px.h < 16 {
            return None;
        }
        let width = (px.w * 2).min(DETECT_WIDTH);
        let height = ((width as f32 * px.h as f32 / px.w as f32).round() as u32).max(1);
        let image = Image {
            width,
            height,
            bgra: nv12_crop_to_bgra(frame, px, width, height),
        };
        Some((image, r))
    });
    let job = DetectJob {
        small: image(DETECT_WIDTH),
        zoom,
        t,
        snapshot: snapshot.then(|| image(SNAPSHOT_WIDTH)),
    };
    let now = Some(Instant::now());
    match fw.jobs.try_send(job) {
        Ok(()) => {
            follow.last_sent = now;
            if snapshot {
                ctx.person.want_snapshot.store(false, Ordering::Relaxed);
            }
        }
        // Busy: skip this frame (a wanted snapshot is retried with the next one).
        Err(TrySendError::Full(_)) => follow.last_sent = now,
        Err(TrySendError::Disconnected(_)) => {}
    }
}

/// Builds the preview for a decoded frame: the slot's crop of it.
fn make_preview(ctx: &WorkerCtx, crop: Rect, frame: &Nv12<'_>, pts: u64) -> PreviewFrame {
    let aspect = ctx.settings.aspect().clamp(0.2, 5.0);
    let (fw_px, fh_px) = (frame.width as f32, frame.height as f32);
    let rect = PixelRect {
        x: (crop.x * fw_px) as u32,
        y: (crop.y * fh_px) as u32,
        w: ((crop.w * fw_px).round() as u32).max(1),
        h: ((crop.h * fh_px).round() as u32).max(1),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoomed_faces_land_in_frame_coordinates_and_replace_duplicates() {
        let region = Rect {
            x: 0.5,
            y: 0.5,
            w: 0.5,
            h: 0.5,
        };
        let at = |x, y, w, h| Face {
            rect: Rect { x, y, w, h },
            score: 0.9,
            landmarks: Some([[0.5, 0.5]; 5]),
        };
        // Seen in both: once in the frame, once larger in the cut-out.
        let whole = vec![at(0.6, 0.6, 0.1, 0.1), at(0.1, 0.1, 0.05, 0.05)];
        let near = vec![at(0.2, 0.2, 0.2, 0.2), at(0.8, 0.8, 0.1, 0.1)];
        let faces = merge_zoomed(whole, near, region);
        assert_eq!(faces.len(), 3, "the duplicate is dropped");
        assert_eq!(
            faces[0].rect,
            Rect {
                x: 0.6,
                y: 0.6,
                w: 0.1,
                h: 0.1
            }
        );
        assert_eq!(faces[0].landmarks.unwrap()[0], [0.75, 0.75]);
        let inside: Vec<bool> = faces.iter().map(|f| in_region(region, f.rect)).collect();
        assert_eq!(inside, [true, true, false]);
    }

    #[test]
    fn frame_rate_comes_from_timestamps_not_arrival() {
        let pts = |i: u64| 1_000_000_000 + i * 10_000_000 / 60;
        let mut r = FrameRate::default();
        // 50 frames of a 60 fps stream in decode order (I P B B …): a late
        // burst, so fewer than 60 arrived this second.
        for i in 0..50u64 {
            let display = match i % 3 {
                0 => i,
                1 => i + 1,
                _ => i - 1,
            };
            r.push(pts(display));
        }
        let fps = r.fps().unwrap();
        assert!((fps - 60.0).abs() < 0.01, "{fps}");
        assert_eq!(r.fps(), None);
        // A dropped frame and a restart far back in time change nothing.
        for i in [200, 201, 203, 204, 205] {
            r.push(pts(i));
        }
        for i in 0..4 {
            r.push(5 + i * 10_000_000 / 60);
        }
        assert!((r.fps().unwrap() - 60.0).abs() < 0.01);
        // Millisecond stamps: 17, 17, 16 ms …
        for i in 0..60u64 {
            r.push(i * 1000 / 60 * 10_000);
        }
        let fps = r.fps().unwrap();
        assert!((fps - 60.0).abs() < 0.2, "{fps}");
    }

    #[test]
    fn a_fixed_region_is_shown_whole_in_the_slot_shape() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        // A tall box in the lower right of a 16:9 frame, shown in a square slot.
        let region = Rect {
            x: 0.75,
            y: 0.5,
            w: 0.1,
            h: 0.4,
        };
        let c = fixed_crop(region, 1.0, 16.0 / 9.0);
        assert!(near(c.h, 0.4) && near(c.w, 0.4 * 9.0 / 16.0), "{c:?}");
        assert!(near(c.x + c.w / 2.0, 0.8), "centred on the box");
        // A wide box decides by its width, and the crop stays in the frame.
        let wide = Rect {
            x: 0.8,
            y: 0.9,
            w: 0.2,
            h: 0.05,
        };
        let c = fixed_crop(wide, 1.0, 16.0 / 9.0);
        assert!(near(c.w, 0.2) && near(c.h, 0.2 * 16.0 / 9.0), "{c:?}");
        assert!(c.x + c.w <= 1.0 + 1e-6 && c.y + c.h <= 1.0 + 1e-6);
    }
}
