//! Background video ingest: one worker thread per received source.
//!
//! Each worker joins the broadcast through the SOOP Grid agent, decodes every
//! video frame on the GPU and publishes a BGRA preview a few times a second.
//! With face following on, a helper thread runs face detection a few times a
//! second on a small copy of the frame, and the preview is the
//! face-following crop taken from the full-resolution frame. Workers
//! reconnect on their own until stopped.

use crewcam_decode::{
    Decoder, GpuDevice, GpuFrame, Nv12, PixelRect, PreviewFrame, nv12_crop_to_bgra,
    nv12_to_bgra_scaled,
};
use crewcam_face::{
    DETECT_WIDTH, Embedder, Embedding, Face, FaceDetector, FaceKind, Framing, Image, Rect,
    SAME_PERSON, Tracker,
};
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
    /// Following a picked person.
    pub person: PersonState,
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
            person: PersonState::Auto,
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
    /// Picked person per source, kept across worker restarts.
    targets: HashMap<String, Embedding>,
    /// Priority region per source, likewise.
    regions: HashMap<String, Rect>,
    /// Sources whose region is shown as is, without looking for faces.
    fixed: HashSet<String>,
    /// Kind of faces to look for per source, when not real people.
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
            targets: HashMap::new(),
            regions: HashMap::new(),
            fixed: HashSet::new(),
            kinds: HashMap::new(),
        }
    }

    /// Looks for real faces, anime-style ones (VTuber avatars) or both in `id`.
    pub fn set_kind(&mut self, id: &str, kind: FaceKind) {
        if kind == FaceKind::Human {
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

    /// Follows the person with this face feature in `id` (or, with `None`,
    /// whoever is biggest).
    pub fn set_target(&mut self, id: &str, target: Option<Embedding>) {
        match &target {
            Some(t) => self.targets.insert(id.to_string(), t.clone()),
            None => self.targets.remove(id),
        };
        if let Some(w) = self.workers.get(id)
            && let Ok(mut t) = w.person.target.lock()
        {
            *t = target;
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
                target: Mutex::new(self.targets.get(id).cloned()),
                region: Mutex::new(self.regions.get(id).copied()),
                fixed: AtomicBool::new(self.fixed.contains(id)),
                kind: AtomicU8::new(kind_code(self.kinds.get(id).copied().unwrap_or_default())),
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

/// Width of the frame copy identity features and picker snapshots use:
/// small webcam faces need more pixels than detection does.
const EMBED_WIDTH: u32 = 1280;
/// How often faces are identified while a person is picked.
const IDENTIFY_INTERVAL: Duration = Duration::from_millis(1000);
/// At most this many faces (largest first) are identified per frame.
const MAX_IDENTIFY: usize = 4;
/// A picker snapshot identifies up to this many, so everyone visible can be picked.
const MAX_PICKABLE: usize = 12;
/// Another face must be this much more alike to take over from the one being followed.
const SWITCH_MARGIN: f32 = 0.1;

/// A detection request.
struct DetectJob {
    /// `DETECT_WIDTH` copy of the frame, for finding faces.
    small: Image,
    /// `EMBED_WIDTH` copy, when faces should be identified this time.
    big: Option<Image>,
    /// The priority region cut out at up to `DETECT_WIDTH`, so small faces
    /// in it get more pixels than in `small`.
    zoom: Option<(Image, Rect)>,
    /// Frame time (seconds since the worker started).
    t: f64,
    /// Publish a picker snapshot of this frame.
    snapshot: bool,
}

/// Latest detection result: faces to follow + time of the frame they came from.
type DetectResult = Arc<Mutex<Option<(Vec<Rect>, f64)>>>;

/// Who to follow in one source, set from the editor.
#[derive(Default)]
pub struct PersonCtl {
    /// Feature of the picked person; `None` follows whoever is biggest.
    target: Mutex<Option<Embedding>>,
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
    fn target(&self) -> Option<Embedding> {
        self.target.lock().ok().and_then(|t| t.clone())
    }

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

    fn has_target(&self) -> bool {
        self.target.lock().is_ok_and(|t| t.is_some())
    }
}

/// Following status of a picked person.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum PersonState {
    /// Nobody picked: follows the biggest face.
    #[default]
    Auto,
    /// The priority face is in view; how alike (0..1).
    Matched(f32),
    /// The priority face is not in view; whoever is gets shown.
    Searching,
    /// Face recognition could not start.
    Unavailable(String),
}

/// One face in a picker snapshot.
#[derive(Debug, Clone)]
pub struct SnapshotFace {
    /// Normalized position in the snapshot frame.
    pub rect: Rect,
    /// `None` if this face could not be identified (e.g. too small).
    pub embedding: Option<Embedding>,
    /// Likeness to the currently picked person.
    pub similarity: Option<f32>,
}

/// A full frame with its faces, for picking whom to follow.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub frame: PreviewFrame,
    pub faces: Vec<SnapshotFace>,
    /// Why faces could not be identified, if so.
    pub error: Option<String>,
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

/// Face recognition, loaded the first time it is needed.
enum Recognizer {
    NotLoaded,
    Ready(Embedder),
    Failed(String),
}

impl Recognizer {
    fn get(&mut self) -> Result<&mut Embedder, String> {
        if matches!(self, Recognizer::NotLoaded) {
            *self = match Embedder::new() {
                Ok(e) => Recognizer::Ready(e),
                Err(e) => Recognizer::Failed(e.to_string()),
            };
        }
        match self {
            Recognizer::Ready(e) => Ok(e),
            Recognizer::Failed(e) => Err(e.clone()),
            Recognizer::NotLoaded => unreachable!(),
        }
    }
}

fn set_person(shared: &SharedHandle, state: PersonState) {
    if let Ok(mut s) = shared.lock() {
        s.stats.person = state;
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
    let mut recognizer = Recognizer::NotLoaded;
    // Where the picked person was last seen, to follow them between identifications.
    let mut locked: Option<Rect> = None;
    // Identification rounds so far, to rotate through crowds.
    let mut round = 0usize;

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
        let region = person.region();
        // Faces outside the region never get followed; a snapshot keeps them
        // all so anyone can still be picked.
        if !job.snapshot
            && let Some(r) = region
        {
            faces.retain(|f| in_region(r, f.rect));
        }
        let target = person.target();

        // Identify faces when the frame comes with a big copy.
        let identified: Option<Result<Vec<Option<Embedding>>, String>> =
            job.big.as_ref().map(|big| {
                let embedder = recognizer.get()?;
                let rects: Vec<Rect> = faces.iter().map(|f| f.rect).collect();
                let chosen = to_identify(&rects, locked, job.snapshot, round);
                if !job.snapshot {
                    round += 1;
                }
                Ok(faces
                    .iter()
                    .zip(chosen)
                    .map(|(f, on)| on.then(|| embedder.embed(big, f).ok().flatten()).flatten())
                    .collect())
            });

        if job.snapshot
            && let Some(big) = &job.big
        {
            let (embeddings, error) = match &identified {
                Some(Ok(e)) => (e.clone(), None),
                Some(Err(e)) => (vec![None; faces.len()], Some(e.clone())),
                None => (vec![None; faces.len()], None),
            };
            let snapshot = Snapshot {
                frame: PreviewFrame {
                    width: big.width,
                    height: big.height,
                    bgra: big.bgra.clone(),
                    pts: 0,
                },
                faces: faces
                    .iter()
                    .zip(embeddings)
                    .map(|(f, embedding)| SnapshotFace {
                        rect: f.rect,
                        similarity: target
                            .as_ref()
                            .zip(embedding.as_ref())
                            .map(|(t, e)| t.similarity(e)),
                        embedding,
                    })
                    .collect(),
                error,
            };
            if let Ok(mut s) = shared.lock() {
                s.snapshot = Some(snapshot);
                s.snapshot_seq += 1;
            }
        }
        let (faces, identified) = match region.filter(|_| job.snapshot) {
            Some(r) => {
                let keep: Vec<bool> = faces.iter().map(|f| in_region(r, f.rect)).collect();
                (
                    only(faces, &keep),
                    identified.map(|i| i.map(|e| only(e, &keep))),
                )
            }
            None => (faces, identified),
        };

        let follow: Vec<Rect> = match &target {
            None => {
                locked = None;
                set_person(&shared, PersonState::Auto);
                faces.iter().map(|f| f.rect).collect()
            }
            Some(target) => match identified {
                Some(Err(e)) => {
                    set_person(&shared, PersonState::Unavailable(e));
                    Vec::new()
                }
                // Identification round: follow the most alike face, if alike enough.
                Some(Ok(embeddings)) => {
                    let alike: Vec<(Rect, f32)> = faces
                        .iter()
                        .zip(&embeddings)
                        .filter_map(|(f, e)| Some((f.rect, target.similarity(e.as_ref()?))))
                        .filter(|(_, sim)| *sim >= SAME_PERSON)
                        .collect();
                    let best = alike.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1));
                    // Two look-alikes near the threshold would make the slot
                    // flip between them; stay put unless the other is clearly closer.
                    let stay = locked.and_then(|l| {
                        let r = nearest(l, alike.iter().map(|a| a.0))?;
                        alike.iter().copied().find(|a| a.0 == r)
                    });
                    let best = match (stay, best) {
                        (Some(s), Some(b)) if b.1 - s.1 < SWITCH_MARGIN => Some(s),
                        (_, b) => b,
                    };
                    locked = best.map(|(r, _)| r);
                    match best {
                        Some((rect, sim)) => {
                            set_person(&shared, PersonState::Matched(sim));
                            vec![rect]
                        }
                        // The priority face is not in view: show whoever is.
                        None => {
                            set_person(&shared, PersonState::Searching);
                            faces.iter().map(|f| f.rect).collect()
                        }
                    }
                }
                // Between identifications: stay on the face nearest to where
                // the person was.
                None => {
                    let next = locked.and_then(|l| nearest(l, faces.iter().map(|f| f.rect)));
                    locked = next;
                    match next {
                        Some(r) => vec![r],
                        None => faces.iter().map(|f| f.rect).collect(),
                    }
                }
            },
        };
        if let Ok(mut r) = result.lock() {
            *r = Some((follow, job.t));
        }
    }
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

/// The items of `v` whose `keep` is true.
fn only<T>(v: Vec<T>, keep: &[bool]) -> Vec<T> {
    v.into_iter()
        .zip(keep)
        .filter_map(|(x, &k)| k.then_some(x))
        .collect()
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

/// Which of `rects` (largest first) to identify this time. A snapshot takes all
/// it can, so anyone can be picked. Otherwise the face where the person was
/// last seen goes first and the rest take turns, so a small face in a crowd
/// still gets checked within a few rounds.
fn to_identify(rects: &[Rect], locked: Option<Rect>, snapshot: bool, round: usize) -> Vec<bool> {
    let n = rects.len();
    if snapshot {
        return (0..n).map(|i| i < MAX_PICKABLE).collect();
    }
    let mut chosen = vec![false; n];
    let mut budget = MAX_IDENTIFY.min(n);
    if let Some(i) = locked
        .and_then(|l| nearest(l, rects.iter().copied()))
        .and_then(|r| rects.iter().position(|x| *x == r))
    {
        chosen[i] = true;
        budget -= 1;
    }
    let start = if n == 0 { 0 } else { round * MAX_IDENTIFY % n };
    for i in (0..n).map(|k| (start + k) % n) {
        if budget == 0 {
            break;
        }
        if !chosen[i] {
            chosen[i] = true;
            budget -= 1;
        }
    }
    chosen
}

/// The face in `rects` nearest to `last`, if it is within about one face
/// height of it (the same person moving, not someone else).
fn nearest(last: Rect, rects: impl Iterator<Item = Rect>) -> Option<Rect> {
    let (lx, ly) = last.center();
    rects
        .map(|r| {
            let (x, y) = r.center();
            (r, ((x - lx).powi(2) + (y - ly).powi(2)).sqrt())
        })
        .filter(|(_, d)| *d <= last.h.max(0.02))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(r, _)| r)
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
    /// Used while face following is off: never fed, so it always gives
    /// the centered crop (what the preview's cover fit shows).
    center: Tracker,
    /// Time of the last detection fed to the tracker.
    fed: f64,
    last_sent: Option<Instant>,
    /// When faces were last identified (picked person only).
    last_identify: Option<Instant>,
    /// Crop of the latest decoded frame, normalized.
    crop: Rect,
    /// Whether the slot is on air: hidden while face following finds nobody.
    shown: bool,
}

impl Default for Follow {
    fn default() -> Self {
        Self {
            tracker: Tracker::default(),
            center: Tracker::default(),
            fed: f64::NEG_INFINITY,
            last_sent: None,
            last_identify: None,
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
                    let face_needed = ctx.settings.face_follow()
                        || ctx.person.want_snapshot.load(Ordering::Relaxed);
                    if face_needed && face.is_none() {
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
    if ctx.person.fixed().is_some() {
        return FaceState::Fixed;
    }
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

/// Moves the crop for a new frame: follows the face when face following is
/// on, else the centered crop. Runs for every decoded frame, so the output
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
    } else if ctx.settings.face_follow() {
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
    } else {
        follow.shown = true;
        follow.center.crop(aspect, frame_aspect, t)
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
    let due = ctx.settings.face_follow()
        && ctx.person.fixed().is_none()
        && follow
            .last_sent
            .is_none_or(|s| s.elapsed() >= DETECT_INTERVAL);
    if !snapshot && !due {
        return;
    }
    let identify = snapshot
        || (ctx.person.has_target()
            && follow
                .last_identify
                .is_none_or(|s| s.elapsed() >= IDENTIFY_INTERVAL));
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
        big: identify.then(|| image(EMBED_WIDTH)),
        zoom,
        t,
        snapshot,
    };
    let now = Some(Instant::now());
    match fw.jobs.try_send(job) {
        Ok(()) => {
            follow.last_sent = now;
            if identify {
                follow.last_identify = now;
            }
            if snapshot {
                ctx.person.want_snapshot.store(false, Ordering::Relaxed);
            }
        }
        // Busy: skip this frame (a wanted snapshot is retried with the next one).
        Err(TrySendError::Full(_)) => follow.last_sent = now,
        Err(TrySendError::Disconnected(_)) => {}
    }
}

/// Builds the preview for a decoded frame: the face-following crop when
/// face following is on, else the whole frame (the UI cover-fits it).
fn make_preview(ctx: &WorkerCtx, crop: Rect, frame: &Nv12<'_>, pts: u64) -> PreviewFrame {
    if !ctx.settings.face_follow() && ctx.person.fixed().is_none() {
        let (width, height, bgra) = nv12_to_bgra_scaled(frame, PREVIEW_WIDTH);
        return PreviewFrame {
            width,
            height,
            bgra,
            pts,
        };
    }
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

    fn face(x: f32) -> Rect {
        Rect {
            x,
            y: 0.4,
            w: 0.05,
            h: 0.08,
        }
    }

    fn picked(chosen: &[bool]) -> Vec<usize> {
        (0..chosen.len()).filter(|&i| chosen[i]).collect()
    }

    #[test]
    fn crowds_take_turns() {
        let rects: Vec<Rect> = (0..6).map(|i| face(i as f32 * 0.15)).collect();
        assert_eq!(picked(&to_identify(&rects, None, false, 0)), [0, 1, 2, 3]);
        assert_eq!(picked(&to_identify(&rects, None, false, 1)), [0, 1, 4, 5]);
        assert_eq!(
            picked(&to_identify(&rects, None, true, 0)),
            [0, 1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn the_followed_face_is_always_identified() {
        let rects: Vec<Rect> = (0..6).map(|i| face(i as f32 * 0.15)).collect();
        let near_five = face(0.76);
        for round in 0..4 {
            let chosen = to_identify(&rects, Some(near_five), false, round);
            assert!(chosen[5], "round {round}");
            assert_eq!(chosen.iter().filter(|&&c| c).count(), MAX_IDENTIFY);
        }
    }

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

    #[test]
    fn nearest_ignores_faces_far_away() {
        let rects = [face(0.1), face(0.5)];
        assert_eq!(nearest(face(0.52), rects.into_iter()), Some(face(0.5)));
        assert_eq!(nearest(face(0.3), rects.into_iter()), None);
    }
}
