//! Background video ingest: one worker thread per received source.
//!
//! Each worker joins the broadcast through the SOOP Grid agent, decodes every
//! video frame on the GPU and publishes BGRA previews for the window. A helper thread runs face detection a few times a
//! second on a small copy of the frame, and the preview is the
//! face-following crop taken from the full-resolution frame. Workers
//! reconnect on their own until stopped.

use crate::incoming::{Incoming, Next};
use crate::load::Load;
use crewcam_browser::{Stream, serve};
use crewcam_decode::{
    Decoder, GpuDevice, GpuFrame, Nv12, PixelRect, PreviewFrame, nv12_crop_to_bgra,
    nv12_to_bgra_scaled,
};
use crewcam_face::{
    Change, DETECT_WIDTH, Face, FaceDetector, FaceError, FaceKind, Found, Framing, Ignore, Image,
    Rect, Scan, SceneWatch, Seen, Sort, Sorter, Tracker, close_up,
};
use crewcam_output::pace::{Clock, Pacer, Step};
use crewcam_output::{Output, SENDER_NAME};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, AgentPorts, GridError, Quality},
    media::{self, FrameKind},
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
use std::thread;
use std::time::{Duration, Instant};

/// Width of full-frame previews handed to the UI.
pub const PREVIEW_WIDTH: u32 = 640;
/// Height of face-crop previews (taken from the full 1080p frame).
const CROP_HEIGHT: u32 = 360;
/// Least time between previews, in pts units: every second frame of a 60 fps
/// broadcast, every one of a 30 fps broadcast.
const PREVIEW_INTERVAL: u64 = 300_000;
/// The same while the window is out of sight: enough for face detection,
/// which works on the same frames.
const HIDDEN_INTERVAL: u64 = 1_200_000;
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
    /// Nobody in view; showing the region instead.
    Fixed,
    /// Nobody in view; showing the whole frame.
    NotFound,
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub hardware: bool,
    pub resolution: Option<(u32, u32)>,
    pub face: FaceState,
    /// Detector in use, e.g. "YuNet (WinML)".
    pub detector: Option<&'static str>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            hardware: false,
            resolution: None,
            face: FaceState::Off,
            detector: None,
        }
    }
}

/// Seconds since the first call, for the previews' clocks.
pub fn local_time() -> f64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Previews waiting for their time, so that they move as evenly as the output.
#[derive(Debug, Default)]
pub struct Previews {
    clock: Clock,
    pacer: Pacer,
    queue: VecDeque<PreviewFrame>,
}

impl Previews {
    /// A frame of the broadcast came in, whether it gets a preview or not.
    fn arrive(&mut self, pts: u64, now: f64) {
        if !self.clock.arrive(pts, now) {
            self.queue.clear();
        }
    }

    fn push(&mut self, frame: PreviewFrame) {
        while self.queue.len() >= self.clock.room() {
            self.queue.pop_front();
        }
        self.queue.push_back(frame);
    }

    /// The preview to show from `now` on, if it is time for another one.
    pub fn take(&mut self, now: f64) -> Option<PreviewFrame> {
        loop {
            let pts = self.queue.front()?.pts;
            let following = self.queue.get(1).map(|n| self.clock.due(n.pts));
            match self.pacer.step(now, pts, self.clock.due(pts), following) {
                Step::Wait => return None,
                Step::Skip => {
                    self.queue.pop_front();
                }
                Step::Show => {
                    self.pacer.show(pts, now);
                    return self.queue.pop_front();
                }
            }
        }
    }
}

/// Seconds along a broadcast, by the pts of its frames: what follows a face
/// has to move by when frames are shown, not by when they happen to arrive.
/// Goes on across gaps and restarts.
#[derive(Debug, Default)]
struct FrameTime {
    /// A pts and its time.
    base: Option<(u64, f64)>,
    last: f64,
}

impl FrameTime {
    /// A jump longer than this is a new timeline.
    const JUMP: f64 = 5.0;

    fn at(&mut self, pts: u64) -> f64 {
        let t = self
            .base
            .map(|(p, t)| t + (pts as f64 - p as f64) / 1e7)
            .filter(|t| (t - self.last).abs() < Self::JUMP);
        let t = t.unwrap_or_else(|| {
            let t = self.last + 1.0 / 60.0;
            self.base = Some((pts, t));
            t
        });
        self.last = self.last.max(t);
        t
    }
}

/// What a worker publishes for the UI.
#[derive(Debug)]
pub struct Shared {
    pub state: IngestState,
    pub stats: Stats,
    pub previews: Previews,
    /// The full frame, when the picker asked for one, and the faces in it
    /// (normalized, in the region or not), which take a little longer.
    pub snapshot: Option<PreviewFrame>,
    pub snapshot_faces: Option<Vec<Rect>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: IngestState::Connecting,
            stats: Stats::default(),
            previews: Previews::default(),
            snapshot: None,
            snapshot_faces: None,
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
    /// What a frame hides of the slot at the left, top, right and bottom
    /// (fractions), as `f32` bits.
    covered: [AtomicU32; 4],
    /// [`Ignore`].
    ignore_pop_ups: AtomicBool,
    ignore_guests: AtomicBool,
    /// Nobody can see the window.
    hidden: AtomicBool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            aspect: AtomicU32::new(1f32.to_bits()),
            face_height: AtomicU32::new(Framing::default().face_height.to_bits()),
            covered: Default::default(),
            ignore_pop_ups: AtomicBool::new(false),
            ignore_guests: AtomicBool::new(false),
            hidden: AtomicBool::new(false),
        }
    }
}

impl Settings {
    pub fn set(&self, aspect: f32, face_height: f32, covered: [f32; 4], ignore: Ignore) {
        self.ignore_pop_ups.store(ignore.pop_ups, Ordering::Relaxed);
        self.ignore_guests.store(ignore.guests, Ordering::Relaxed);
        for (to, v) in self.covered.iter().zip(covered) {
            to.store(v.to_bits(), Ordering::Relaxed);
        }
        self.aspect.store(aspect.to_bits(), Ordering::Relaxed);
        self.face_height
            .store(face_height.to_bits(), Ordering::Relaxed);
    }

    fn aspect(&self) -> f32 {
        f32::from_bits(self.aspect.load(Ordering::Relaxed))
    }

    pub fn set_hidden(&self, hidden: bool) {
        self.hidden.store(hidden, Ordering::Relaxed);
    }

    /// Time between previews, in pts units.
    fn preview_interval(&self) -> u64 {
        match self.hidden.load(Ordering::Relaxed) {
            true => HIDDEN_INTERVAL,
            false => PREVIEW_INTERVAL,
        }
    }

    fn face_height(&self) -> f32 {
        f32::from_bits(self.face_height.load(Ordering::Relaxed))
    }

    fn ignore(&self) -> Ignore {
        Ignore {
            pop_ups: self.ignore_pop_ups.load(Ordering::Relaxed),
            guests: self.ignore_guests.load(Ordering::Relaxed),
        }
    }

    fn covered(&self) -> [f32; 4] {
        [0, 1, 2, 3].map(|i| f32::from_bits(self.covered[i].load(Ordering::Relaxed)))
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
    load: Arc<Load>,
    gpu: Option<Arc<GpuDevice>>,
    output: Option<Arc<Output>>,
    /// Port and stream of the browser source.
    browser: Option<(u16, Arc<Stream>)>,
    /// Priority region per source, kept across worker restarts.
    regions: HashMap<String, Rect>,
    /// Sources whose region is shown as is while no face is found in it.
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
        let stream = gpu.clone().map(|gpu| Arc::new(Stream::new(gpu)));
        let browser = stream.clone().and_then(|s| Some((serve(s.clone())?, s)));
        let output = gpu
            .clone()
            .map(|gpu| Arc::new(Output::start(gpu, sender_name(), stream.clone())));
        Self {
            workers: HashMap::new(),
            ports: Arc::default(),
            settings: Arc::default(),
            load: Arc::default(),
            gpu,
            output,
            browser,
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
            w.person.set_kind(kind);
        }
    }

    /// Shows the region of `id` while no face is found in it, for
    /// broadcasters the detector often misses (some avatars).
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
        if let Some(w) = self.workers.get(id) {
            w.person.set_region(region);
        }
    }

    /// Asks the worker of `id` for a picker snapshot (arrives in its `Shared`).
    /// Returns false if `id` is not being received.
    pub fn request_snapshot(&self, id: &str) -> bool {
        let Some(w) = self.workers.get(id) else {
            return false;
        };
        if let Ok(mut s) = w.shared.lock() {
            (s.snapshot, s.snapshot_faces) = (None, None);
        }
        w.person.want_snapshot.store(true, Ordering::Relaxed);
        w.person.want_faces.store(true, Ordering::Relaxed);
        true
    }

    /// The Spout2 output, if the GPU device could be created.
    pub fn output(&self) -> Option<&Output> {
        self.output.as_deref()
    }

    /// The browser source: its port and stream, if it could be set up.
    pub fn browser(&self) -> Option<(u16, &Stream)> {
        self.browser.as_ref().map(|(port, s)| (*port, &**s))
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
                ..PersonCtl::default()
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
                load: self.load.clone(),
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
    load: Arc<Load>,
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

/// Sleeps up to `d`, waking early when stopped.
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
    /// A face to tell the kind of.
    look: Option<Look>,
    /// Frame time, see [`FrameTime`].
    t: f64,
    /// Priority region and [`PersonCtl::turn`] when it was made.
    region: Option<Rect>,
    turn: u32,
}

impl DetectJob {
    fn aspect(&self) -> f32 {
        self.small.width as f32 / self.small.height.max(1) as f32
    }
}

/// A face close up.
struct Look {
    image: Image,
    /// What the image shows of the frame, and where the face is in that.
    area: Rect,
    face: Rect,
}

/// What the detection of a source goes by, and asks for.
#[derive(Default)]
struct Watch {
    /// Where the followed face was last.
    followed: Option<Rect>,
    /// The face to take a closer look at next.
    look: Option<Rect>,
}

/// What was found in a frame.
#[derive(Clone)]
struct Detected {
    /// Faces to follow.
    faces: Vec<Seen>,
    /// What changed in the picture.
    change: Change,
    /// Time of the frame.
    t: f64,
    /// See [`DetectJob::turn`].
    turn: u32,
}
/// Latest detection result.
type DetectResult = Arc<Mutex<Option<Detected>>>;

/// Where to look in one source, set from the editor.
#[derive(Default)]
pub struct PersonCtl {
    /// Priority region: only faces centred in it are followed.
    region: Mutex<Option<Rect>>,
    /// Show the region itself while no face is found in it.
    fixed: AtomicBool,
    /// Kind of faces to look for, as [`kind_code`].
    kind: AtomicU8,
    /// Goes up when the user asks for other faces; what was found before no
    /// longer counts then.
    turn: AtomicU32,
    /// The turn a face was found for, or none for long enough.
    settled: AtomicU32,
    /// The editor wants a snapshot to pick from, and the faces in it.
    want_snapshot: AtomicBool,
    want_faces: AtomicBool,
}

impl PersonCtl {
    fn region(&self) -> Option<Rect> {
        self.region.lock().ok().and_then(|r| *r)
    }

    fn set_region(&self, region: Option<Rect>) {
        let old = self
            .region
            .lock()
            .map(|mut r| std::mem::replace(&mut *r, region));
        if old.is_ok_and(|old| old != region) {
            self.turn.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn set_kind(&self, kind: FaceKind) {
        let kind = kind_code(kind);
        if self.kind.swap(kind, Ordering::Relaxed) != kind {
            self.turn.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn turn(&self) -> u32 {
        self.turn.load(Ordering::Relaxed)
    }

    /// The user is waiting to see what they just asked for.
    fn urgent(&self) -> bool {
        self.want_faces.load(Ordering::Relaxed)
            || self.turn() != self.settled.load(Ordering::Relaxed)
    }

    fn kind(&self) -> FaceKind {
        match self.kind.load(Ordering::Relaxed) {
            1 => FaceKind::Anime,
            2 => FaceKind::Both,
            _ => FaceKind::Human,
        }
    }

    /// The region to show while no face is found, if this source has one.
    fn fixed(&self) -> Option<Rect> {
        self.region().filter(|_| self.fixed.load(Ordering::Relaxed))
    }
}

/// Detection runs on its own thread so a slow detection never holds up
/// decoding. It is started lazily the first time it is needed.
struct FaceWorker {
    jobs: SyncSender<DetectJob>,
    result: DetectResult,
    watch: Arc<Mutex<Watch>>,
    /// Set once the detector is up: its name, or why it failed.
    status: Arc<Mutex<Option<Result<&'static str, String>>>>,
}

impl FaceWorker {
    fn start(ctx: &WorkerCtx) -> Option<Self> {
        // Capacity 1: while one detection runs, newer frames are skipped.
        let (jobs, rx) = mpsc::sync_channel::<DetectJob>(1);
        let result: DetectResult = Arc::default();
        let status = Arc::new(Mutex::new(None));
        let watch: Arc<Mutex<Watch>> = Arc::default();
        let (r, w, s) = (result.clone(), watch.clone(), status.clone());
        let (person, shared) = (ctx.person.clone(), ctx.shared.clone());
        thread::Builder::new()
            .name(format!("face-{}", ctx.id))
            .spawn(move || detect_loop(rx, r, w, s, person, shared))
            .ok()?;
        Some(Self {
            jobs,
            result,
            watch,
            status,
        })
    }
}

#[derive(Default)]
struct Pool {
    free: Vec<FaceDetector>,
    /// How many there are in all.
    made: usize,
    /// Sources waiting for one.
    waiting: Vec<Arc<PersonCtl>>,
}

/// Detectors, shared by every source: a few of them keep up with all, and
/// each takes memory. Made when first needed.
struct Detectors {
    pool: Mutex<Pool>,
    returned: Condvar,
    most: usize,
}

impl Detectors {
    fn shared() -> &'static Self {
        static ALL: OnceLock<Detectors> = OnceLock::new();
        ALL.get_or_init(|| {
            let threads = thread::available_parallelism().map_or(4, |n| n.get());
            Detectors {
                pool: Mutex::default(),
                returned: Condvar::new(),
                // Leaves most of the processor to the game.
                most: (threads / 4).clamp(1, 4),
            }
        })
    }

    /// Runs `f` with a detector, waiting for one if all are in use. Sources
    /// the user is waiting for go first.
    fn with<R>(
        &self,
        person: &Arc<PersonCtl>,
        f: impl FnOnce(&mut FaceDetector) -> R,
    ) -> Result<R, String> {
        let lock = || self.pool.lock().unwrap_or_else(|e| e.into_inner());
        let mut pool = lock();
        pool.waiting.push(person.clone());
        let detector = loop {
            if person.urgent() || !pool.waiting.iter().any(|p| p.urgent()) {
                if let Some(d) = pool.free.pop() {
                    break Ok(d);
                }
                if pool.made < self.most {
                    let d = FaceDetector::new().map_err(|e| e.to_string());
                    pool.made += usize::from(d.is_ok());
                    break d;
                }
            }
            pool = self.returned.wait(pool).unwrap_or_else(|e| e.into_inner());
        };
        pool.waiting.retain(|p| !Arc::ptr_eq(p, person));
        drop(pool);
        // Those who let this one go first may find another.
        self.returned.notify_all();
        let mut detector = detector?;
        let r = f(&mut detector);
        lock().free.push(detector);
        self.returned.notify_all();
        Ok(r)
    }
}

/// How often (s) the whole picture is searched while someone is followed, and
/// for avatars while it is a real person, who comes first anyway.
const SCAN: f64 = 1.0;
const SCAN_BEHIND: f64 = 2.0;
/// How often (s) for avatars while nobody is: it takes that model long.
const SCAN_LOST: f64 = 0.5;
/// How long (s) the faces the user just asked for are looked for as fast as
/// possible.
const HURRY: f64 = 2.0;
/// How often (s) a closer look is taken at the other faces once it is known
/// what the followed one is.
const LOOK_EVERY: f64 = 3.0;

/// Finds the faces of one source, and remembers what kind they are.
#[derive(Default)]
struct Finder {
    scene: SceneWatch,
    sorter: Sorter,
    /// When each model last went over the whole picture.
    people: Option<f64>,
    avatars: Option<f64>,
    /// The followed face was not where it had been.
    lost: bool,
    /// When a face was last looked at closer.
    looked: Option<f64>,
    /// Since when other faces are asked for.
    since: Option<f64>,
}

impl Finder {
    /// Other faces are asked for from time `t` on: searches everywhere again.
    fn restart(&mut self, t: f64) {
        (self.people, self.avatars, self.looked) = (None, None, None);
        self.lost = false;
        self.since = Some(t);
    }

    /// The face to take a closer look at next, `t` being now: those outside
    /// `region` do not matter.
    fn next(
        &self,
        followed: Option<Rect>,
        region: Option<Rect>,
        aspect: f32,
        t: f64,
    ) -> Option<Rect> {
        let settled = followed.is_some_and(|f| self.sorter.settled(&f, aspect));
        let early = self.looked.is_some_and(|l| t - l < LOOK_EVERY);
        let wanted = |f: &Rect| region.is_none_or(|r| in_region(r, *f));
        self.sorter.next(t, wanted).filter(|_| !(settled && early))
    }

    /// Whether it is known what the biggest of `faces` is, if there are any.
    fn knows_biggest<'a>(&self, faces: impl Iterator<Item = &'a Rect>, aspect: f32) -> bool {
        faces
            .filter(|f| !self.sorter.nothing(f, aspect))
            .max_by(|a, b| a.area().total_cmp(&b.area()))
            .is_none_or(|f| self.sorter.sort(f, aspect).is_some())
    }

    /// Faces in the frame of `job`: all there are, and those of the kind
    /// asked for. `followed` is where the followed one was last; `everything`
    /// searches the whole picture whatever the time.
    fn find(
        &mut self,
        detector: &mut FaceDetector,
        job: &DetectJob,
        kind: FaceKind,
        followed: Option<Rect>,
        everything: bool,
    ) -> Result<(Vec<Rect>, Vec<Seen>, Change), FaceError> {
        let t = job.t;
        let aspect = job.aspect();
        let change = self.scene.see(&job.small);
        self.sorter.changed(&change);
        if let Some(look) = &job.look {
            let verdict = detector.judge(&look.image, &look.area, &look.face)?;
            self.sorter.judged(&look.face, verdict, aspect, t);
            self.looked = Some(t);
        }

        let now = followed.map(|f| (f, self.sorter.sort(&f, aspect)));
        let sort = now.and_then(|(_, sort)| sort);
        // Somebody else may have come: now and then the whole picture is
        // searched, in between only where the followed face was. Once it is not
        // there, everywhere again.
        let (people, avatars) = match (now, self.lost) {
            (None, _) if self.since.is_some_and(|s| t - s < HURRY) => (0.0, 0.0),
            (None, _) | (_, true) => (0.0, SCAN_LOST),
            _ if sort == Some(Sort::Human) => (SCAN, SCAN_BEHIND),
            _ => (SCAN, SCAN),
        };
        // A little early rather than a whole look late.
        let due = |last: Option<f64>, every: f64| last.is_none_or(|l| t - l >= every - 0.1);
        let plan = |last: &mut Option<f64>, wanted: bool, every: f64, other: Sort| {
            if everything || wanted && due(*last, every) {
                *last = Some(t);
                return Scan::Everywhere;
            }
            match now {
                Some((f, _)) if wanted && sort != Some(other) => Scan::Near(f),
                _ => Scan::No,
            }
        };
        let human = plan(
            &mut self.people,
            kind != FaceKind::Anime,
            people,
            Sort::Virtual,
        );
        let drawn = plan(
            &mut self.avatars,
            kind != FaceKind::Human,
            avatars,
            Sort::Human,
        );
        let whole = human == Scan::Everywhere || drawn == Scan::Everywhere;
        // With a closer look at the priority region, the rest only matters
        // now and then, for faces too big for the region.
        let mut found = match job.zoom.is_none() || whole {
            true => detector.find(&job.small, human, drawn)?,
            false => Vec::new(),
        };
        if let Some((image, region)) = &job.zoom {
            let inside = |scan| match scan {
                Scan::Near(f) => Scan::Near(f.within(region)),
                scan => scan,
            };
            let near = detector.find(image, inside(human), inside(drawn))?;
            found = merge_zoomed(found, near, *region);
        }

        let rects: Vec<Rect> = found.iter().map(|f| f.rect(None)).collect();
        self.lost = followed.is_some_and(|f| rects.iter().all(|r| r.iou(&f) < 0.1));
        if !detector.can_judge() {
            // Nor wait for it.
            self.since = None;
            let seen = rects.iter().map(|r| (*r).into()).collect();
            return Ok((rects, seen, change));
        }
        self.sorter.see(&rects, aspect, t);
        let wanted = |sort| match kind {
            FaceKind::Human => sort == Sort::Human,
            FaceKind::Anime => sort == Sort::Virtual,
            FaceKind::Both => true,
        };
        let seen = found
            .iter()
            .zip(&rects)
            .filter(|(_, r)| !self.sorter.nothing(r, aspect))
            .filter_map(|(f, r)| {
                let sort = self.sorter.sort(r, aspect).filter(|s| wanted(*s))?;
                Some(Seen {
                    rect: f.rect(Some(sort)),
                    sort: Some(sort),
                })
            })
            .collect();
        Ok((rects, seen, change))
    }
}

fn detect_loop(
    jobs: Receiver<DetectJob>,
    result: DetectResult,
    watch: Arc<Mutex<Watch>>,
    status: Arc<Mutex<Option<Result<&'static str, String>>>>,
    person: Arc<PersonCtl>,
    shared: SharedHandle,
) {
    let detectors = Detectors::shared();
    let up = detectors.with(&person, |d| d.backend_name());
    let failed = up.is_err();
    *status.lock().unwrap_or_else(|e| e.into_inner()) = Some(up);
    if failed {
        return;
    }
    let mut finder = Finder::default();
    // Ends when the worker drops its sender.
    let mut turn = 0;
    for job in jobs {
        let found = detectors.with(&person, |d| {
            // Out of date by the time there was a detector.
            if job.turn != person.turn() {
                return None;
            }
            if job.turn != turn {
                turn = job.turn;
                finder.restart(job.t);
                watch.lock().map(|mut w| *w = Watch::default()).ok();
            }
            let followed = watch.lock().ok().and_then(|w| w.followed);
            let everything = person.want_faces.load(Ordering::Relaxed);
            let found = finder.find(d, &job, person.kind(), followed, everything);
            Some((found.ok()?, followed, everything))
        });
        let Ok(Some(((all, mut seen, change), followed, everything))) = found else {
            continue;
        };
        if let Ok(mut w) = watch.lock() {
            w.look = finder.next(followed, job.region, job.aspect(), job.t);
        }
        // The picker shows every face, so the region can be drawn around one.
        if everything {
            if let Ok(mut s) = shared.lock() {
                s.snapshot_faces = Some(all.clone());
            }
            person.want_faces.store(false, Ordering::Relaxed);
        }
        // Faces outside the region never get followed.
        let wanted = |f: &Rect| job.region.is_none_or(|r| in_region(r, *f));
        seen.retain(|f| wanted(&f.rect));
        // Rather a moment later than someone else first: the biggest is looked
        // at next if it is not known what it is.
        let hurry = finder.since.is_some_and(|s| job.t - s < HURRY);
        if hurry && !finder.knows_biggest(all.iter().filter(|f| wanted(f)), job.aspect()) {
            seen.clear();
        }
        if !seen.is_empty() || !hurry {
            person.settled.store(job.turn, Ordering::Relaxed);
        }
        if let Ok(mut r) = result.lock() {
            *r = Some(Detected {
                faces: seen,
                change,
                t: job.t,
                turn: job.turn,
            });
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
/// wins.
fn merge_zoomed(whole: Vec<Found>, near: Vec<Found>, region: Rect) -> Vec<Found> {
    let to_frame = |x: f32, y: f32| [region.x + x * region.w, region.y + y * region.h];
    let face = |f: Face| {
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
    };
    let mut faces: Vec<Found> = near
        .into_iter()
        .map(|f| Found {
            human: f.human.map(face),
            drawn: f.drawn.map(face),
        })
        .collect();
    let rest: Vec<Found> = whole
        .into_iter()
        .filter(|w| {
            let w = w.rect(None);
            faces.iter().all(|z| z.rect(None).iou(&w) < 0.3)
        })
        .collect();
    faces.extend(rest);
    faces
}

// ---- worker -----------------------------------------------------------------

/// Adds the time until it is dropped to a total.
struct Aside<'a>(&'a Cell<Duration>, Instant);

impl<'a> Aside<'a> {
    fn new(total: &'a Cell<Duration>) -> Self {
        Self(total, Instant::now())
    }
}

impl Drop for Aside<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() + self.1.elapsed());
    }
}

fn run(ctx: WorkerCtx) {
    let client = SoopClient::new();
    let mut face: Option<FaceWorker> = None;
    let mut times = FrameTime::default();
    let mut backoff = Duration::from_secs(1);
    while !ctx.stopped() {
        ctx.update(|s| s.state = IngestState::Connecting);
        match session(&ctx, &client, &mut face, &mut times) {
            Ok(Outcome::Stopped) => break,
            Ok(Outcome::Ended) => {
                ctx.update(|s| s.state = IngestState::Ended);
                ctx.load.gone(&ctx.id);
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
    ctx.load.gone(&ctx.id);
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
    /// [`PersonCtl::turn`] the tracker is at.
    turn: u32,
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
            turn: 0,
            last_sent: None,
            crop: Rect::FULL,
            shown: false,
        }
    }
}

/// A decoder whose frames can go to the output without leaving the GPU, if
/// possible and not too much for it. Returns whether they can.
fn new_decoder(ctx: &WorkerCtx, soft: bool) -> Result<(Decoder, bool), String> {
    if soft && let Ok(d) = Decoder::software(PREVIEW_WIDTH) {
        return Ok((d, false));
    }
    if let Some(gpu) = &ctx.gpu {
        let d = match gpu.shares() {
            true => Decoder::new(PREVIEW_WIDTH),
            false => Decoder::with_gpu(PREVIEW_WIDTH, gpu.clone()),
        };
        if let Ok(d) = d {
            return Ok((d, true));
        }
    }
    Decoder::new(PREVIEW_WIDTH)
        .map(|d| (d, false))
        .map_err(|e| e.to_string())
}

fn session(
    ctx: &WorkerCtx,
    client: &SoopClient,
    face: &mut Option<FaceWorker>,
    times: &mut FrameTime,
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
    let mut incoming = Incoming::start(sess, &ctx.id).map_err(|e| e.to_string())?;

    let mut soft = ctx.load.soft(&ctx.id);
    let (mut decoder, mut shared_gpu) = new_decoder(ctx, soft)?;
    // Time spent decoding, and on what comes out in between.
    let (mut busy, aside) = (Duration::ZERO, Cell::new(Duration::ZERO));
    ctx.update(|s| {
        s.state = IngestState::Receiving;
        s.stats.hardware = decoder.is_hardware();
    });

    let times = RefCell::new(times);
    let follow = RefCell::new(Follow::default());
    let mut started = false; // decoding starts at a keyframe
    // Pts of the last frame asked for and of the last preview made.
    let (mut asked, mut made) = (None::<u64>, None::<u64>);
    let due = |last: Option<u64>, pts: u64| {
        last.is_none_or(|l| l.abs_diff(pts) >= ctx.settings.preview_interval())
    };
    let mut window_start = Instant::now();
    let mut resolution = None;

    while !ctx.stopped() {
        let event = match incoming.next(Duration::from_millis(200)) {
            Ok(e) => e,
            Err(GridError::BroadcastEnded) => return Ok(Outcome::Ended),
            Err(e) => return Err(e.to_string()),
        };
        let packet = match event {
            Next::Packet(p) => Some(p),
            Next::Jump(p) => {
                started = false;
                Some(p)
            }
            Next::Nothing => None,
        };
        if let Some(packet) = packet {
            for f in media::frames(&packet.data).flatten() {
                if !f.kind.is_video() {
                    continue;
                }
                if f.kind == FrameKind::VideoKey {
                    started = true;
                    if soft != ctx.load.soft(&ctx.id) {
                        soft = !soft;
                        (decoder, shared_gpu) = new_decoder(ctx, soft)?;
                        let hardware = decoder.is_hardware();
                        ctx.update(|s| s.stats.hardware = hardware);
                    }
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
                let preview_due = due(asked, f.pts);
                if preview_due {
                    asked = Some(f.pts);
                }
                // Software decoding: every frame the output shows comes from the CPU.
                let cpu_output = output.filter(|_| !gpu_frames);
                let want_cpu = preview_due || cpu_output.is_some();

                let decoded_on_gpu = decoder.is_hardware();
                let pushing = Instant::now();
                let pushed = decoder.push_frames(
                    f.payload,
                    f.pts,
                    want_cpu,
                    &mut |frame: GpuFrame<'_>| {
                        let _aside = Aside::new(&aside);
                        ctx.update(|s| s.previews.arrive(frame.pts, local_time()));
                        if !gpu_frames {
                            return;
                        }
                        let t = times.borrow_mut().at(frame.pts);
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
                        let _aside = Aside::new(&aside);
                        let t = times.borrow_mut().at(pts);
                        let mut follow = follow.borrow_mut();
                        if !decoded_on_gpu {
                            ctx.update(|s| s.previews.arrive(pts, local_time()));
                        }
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
                        if due(made, pts) {
                            made = Some(pts);
                            let p = make_preview(ctx, crop, &frame, pts);
                            ctx.update(|s| s.previews.push(p));
                        }
                    },
                );
                busy += pushing.elapsed();
                match pushed {
                    Ok(()) => {}
                    Err(_) => {
                        // Start over cleanly from the next keyframe.
                        (decoder, shared_gpu) = new_decoder(ctx, soft)?;
                        started = false;
                    }
                }
            }
        }

        let elapsed = window_start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let face_state = face_state(ctx, face.as_ref(), &follow.borrow(), times.borrow().last);
            let detector = face
                .as_ref()
                .and_then(|f| f.status.lock().ok()?.clone()?.ok());
            ctx.update(|s| {
                s.stats.resolution = resolution;
                s.stats.face = face_state;
                s.stats.detector = detector;
            });
            if decoder.is_hardware() {
                let share = busy.saturating_sub(aside.take()).as_secs_f32();
                let now = Instant::now();
                ctx.load.report(&ctx.id, share / elapsed.as_secs_f32(), now);
            }
            (busy, window_start) = (Duration::ZERO, Instant::now());
            aside.set(Duration::ZERO);
        }
    }
    Ok(Outcome::Stopped)
}

fn face_state(ctx: &WorkerCtx, face: Option<&FaceWorker>, follow: &Follow, t: f64) -> FaceState {
    let Some(fw) = face else {
        return FaceState::Starting;
    };
    match fw.status.lock().ok().and_then(|s| s.clone()) {
        None => FaceState::Starting,
        Some(Err(e)) => FaceState::Unavailable(e),
        Some(Ok(_)) if follow.tracker.has_face(t) => FaceState::Found,
        Some(Ok(_)) if ctx.person.fixed().is_some() => FaceState::Fixed,
        Some(Ok(_)) => FaceState::NotFound,
    }
}

/// Moves the crop for a new frame: follows the face, or shows the region
/// kept for when there is none. Runs for every decoded frame, so the output
/// moves smoothly at the full frame rate.
fn update_crop(
    ctx: &WorkerCtx,
    face: Option<&FaceWorker>,
    follow: &mut Follow,
    frame_aspect: f32,
    t: f64,
) -> Rect {
    let aspect = ctx.settings.aspect().clamp(0.2, 5.0);
    // A region to fall back on keeps the slot on air when no face is found.
    follow.tracker.home = ctx
        .person
        .fixed()
        .map(|r| fixed_crop(r, aspect, frame_aspect, ctx.settings.covered()));
    // Feed any new detection to the tracker.
    let latest = face.and_then(|fw| fw.result.lock().ok().and_then(|r| r.clone()));
    follow.tracker.ignore = ctx.settings.ignore();
    if let Some(Detected {
        faces,
        change,
        t: at,
        turn,
    }) = latest
        && at > follow.fed
        && turn == ctx.person.turn()
    {
        if turn != follow.turn {
            follow.turn = turn;
            follow.tracker.restart();
        }
        follow.tracker.region = ctx.person.region();
        follow.tracker.see_change(&change, frame_aspect, at);
        follow.tracker.update(&faces, frame_aspect, at);
        follow.fed = at;
        if let Some(mut w) = face.and_then(|fw| fw.watch.lock().ok()) {
            w.followed = follow.tracker.face(at);
        }
    }
    // Nobody in view: the slot goes off air rather than showing the whole
    // frame. Without a working detector there is no telling, so it stays.
    let blind = face.is_none_or(|fw| matches!(fw.status.lock().as_deref(), Ok(Some(Err(_)))));
    let shown = blind || follow.tracker.home.is_some() || follow.tracker.has_face(t);
    if shown && !follow.shown {
        follow.tracker.snap();
    }
    if shown != follow.shown {
        follow.shown = shown;
        let state = face_state(ctx, face, follow, t);
        ctx.update(|s| s.stats.face = state);
    }
    follow.tracker.framing = Framing::within(ctx.settings.face_height(), ctx.settings.covered());
    let crop = follow.tracker.crop(aspect, frame_aspect, t);
    follow.crop = crop;
    crop
}

/// The crop of the slot's shape (`aspect`, w / h in pixels) that holds all of
/// `region`, centred on it and kept inside the frame (`frame_aspect`).
/// `covered` of the slot (left, top, right, bottom) is hidden by a picture:
/// the region goes in the rest.
fn fixed_crop(region: Rect, aspect: f32, frame_aspect: f32, covered: [f32; 4]) -> Rect {
    let [l, t, r, b] = covered;
    let (across, down) = ((1.0 - l - r).max(0.2), (1.0 - t - b).max(0.2));
    // Normalized width per normalized height for this pixel shape.
    let k = aspect / frame_aspect.max(0.01);
    let mut h = (region.h / down).max(region.w / k / across);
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
    let (cx, cy) = (cx + (r - l) / 2.0 * w, cy + (b - t) / 2.0 * h);
    Rect {
        x: (cx - w / 2.0).clamp(0.0, 1.0 - w),
        y: (cy - h / 2.0).clamp(0.0, 1.0 - h),
        w,
        h,
    }
}

/// Hands a small copy of the frame to the detector a few times a second.
fn send_detection(ctx: &WorkerCtx, fw: &FaceWorker, follow: &mut Follow, frame: &Nv12<'_>, t: f64) {
    let image = |w| {
        let (width, height, bgra) = nv12_to_bgra_scaled(frame, w);
        Image {
            width,
            height,
            bgra,
        }
    };
    // The picture at once, its faces when they are found.
    if ctx.person.want_snapshot.swap(false, Ordering::Relaxed) {
        let view = image(SNAPSHOT_WIDTH);
        let view = PreviewFrame {
            width: view.width,
            height: view.height,
            bgra: view.bgra,
            pts: 0,
        };
        ctx.update(|s| s.snapshot = Some(view));
    }
    let due = follow
        .last_sent
        .is_none_or(|s| s.elapsed() >= DETECT_INTERVAL);
    if !due && !ctx.person.urgent() {
        return;
    }
    // (Before the region, which may change in between.)
    let turn = ctx.person.turn();
    let region = ctx.person.region();
    // The region at full resolution, up to twice enlarged but no wider than
    // the detector input.
    let zoom = region.and_then(|r| {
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
    let look = fw.watch.lock().ok().and_then(|w| w.look).map(|face| {
        let (area, side) = close_up(&face, frame.width, frame.height);
        let px = PixelRect {
            x: (area.x * frame.width as f32) as u32,
            y: (area.y * frame.height as f32) as u32,
            w: (area.w * frame.width as f32).round() as u32,
            h: (area.h * frame.height as f32).round() as u32,
        };
        let image = Image {
            width: side,
            height: side,
            bgra: nv12_crop_to_bgra(frame, px, side, side),
        };
        Look { image, area, face }
    });
    let job = DetectJob {
        small: image(DETECT_WIDTH),
        zoom,
        look,
        t,
        region,
        turn,
    };
    // Busy: skip this frame.
    if let Ok(()) | Err(TrySendError::Full(_)) = fw.jobs.try_send(job) {
        follow.last_sent = Some(Instant::now());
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
    fn frame_time_goes_by_pts_and_over_gaps() {
        let mut f = FrameTime::default();
        let a = f.at(50_000_000);
        // Arriving together or not, frames are as far apart as their pts.
        assert!((f.at(50_166_667) - a - 1.0 / 60.0).abs() < 1e-6);
        assert!((f.at(60_000_000) - a - 1.0).abs() < 1e-6);
        // Another timeline goes on from there.
        let b = f.at(1_000);
        assert!(b > a + 1.0 && b < a + 1.1);
        assert!((f.at(10_001_000) - b - 1.0).abs() < 1e-6);
    }

    #[test]
    fn previews_wait_for_their_time() {
        let preview = |pts| PreviewFrame {
            width: 1,
            height: 1,
            bgra: vec![0; 4],
            pts,
        };
        let mut p = Previews::default();
        // Three frames at once are still shown one after another.
        for i in 0..3u64 {
            p.arrive(i * 333_333, 1.0 + i as f64 / 30.0);
            p.push(preview(i * 333_333));
        }
        assert!(p.take(1.1).is_none());
        let shown: Vec<u64> = (0..20)
            .filter_map(|i| Some(p.take(1.2 + i as f64 / 60.0)?.pts))
            .collect();
        assert_eq!(shown, [0, 333_333, 666_666]);
    }

    #[test]
    fn zoomed_faces_land_in_frame_coordinates_and_replace_duplicates() {
        let region = Rect {
            x: 0.5,
            y: 0.5,
            w: 0.5,
            h: 0.5,
        };
        let at = |x, y, w, h| Found {
            human: Some(Face {
                rect: Rect { x, y, w, h },
                score: 0.9,
                landmarks: Some([[0.5, 0.5]; 5]),
            }),
            drawn: None,
        };
        // Seen in both: once in the frame, once larger in the cut-out.
        let whole = vec![at(0.6, 0.6, 0.1, 0.1), at(0.1, 0.1, 0.05, 0.05)];
        let near = vec![at(0.2, 0.2, 0.2, 0.2), at(0.8, 0.8, 0.1, 0.1)];
        let faces = merge_zoomed(whole, near, region);
        assert_eq!(faces.len(), 3, "the duplicate is dropped");
        let inside: Vec<bool> = faces
            .iter()
            .map(|f| in_region(region, f.rect(None)))
            .collect();
        let first = faces[0].human.unwrap();
        assert_eq!(
            first.rect,
            Rect {
                x: 0.6,
                y: 0.6,
                w: 0.1,
                h: 0.1
            }
        );
        assert_eq!(first.landmarks.unwrap()[0], [0.75, 0.75]);
        assert_eq!(inside, [true, true, false]);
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
        let c = fixed_crop(region, 1.0, 16.0 / 9.0, [0.0; 4]);
        assert!(near(c.h, 0.4) && near(c.w, 0.4 * 9.0 / 16.0), "{c:?}");
        assert!(near(c.x + c.w / 2.0, 0.8), "centred on the box");
        // With a fifth hidden at the top, it fits into and sits in the rest.
        let c = fixed_crop(region, 1.0, 16.0 / 9.0, [0.0, 0.2, 0.0, 0.0]);
        assert!(near(c.h, 0.5) && near(c.y, 0.4), "{c:?}");
        // A wide box decides by its width, and the crop stays in the frame.
        let wide = Rect {
            x: 0.8,
            y: 0.9,
            w: 0.2,
            h: 0.05,
        };
        let c = fixed_crop(wide, 1.0, 16.0 / 9.0, [0.0; 4]);
        assert!(near(c.w, 0.2) && near(c.h, 0.2 * 16.0 / 9.0), "{c:?}");
        assert!(c.x + c.w <= 1.0 + 1e-6 && c.y + c.h <= 1.0 + 1e-6);
    }
}
