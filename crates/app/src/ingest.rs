//! Background video ingest: one worker thread per received source.
//!
//! Each worker joins the broadcast through the SOOP Grid agent, decodes every
//! video frame on the GPU and publishes a small BGRA preview a few times a
//! second. It reconnects on its own until it is stopped.

use crewcam_decode::{Decoder, PreviewFrame};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, AgentPorts, GridError, GridEvent, Quality},
    media::{self, FrameKind},
};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

/// Width of preview images handed to the UI.
pub const PREVIEW_WIDTH: u32 = 640;
/// How often a decoded frame is converted for the preview (~15 fps).
const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);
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

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    /// Video frames per second received.
    pub fps: f32,
    /// Received bitrate, Mbit/s.
    pub mbps: f32,
    /// Agent reports P2P (`true`) or CDN (`false`) delivery.
    pub p2p: Option<bool>,
    pub hardware: bool,
    pub resolution: Option<(u32, u32)>,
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
            let (stop, shared, ports, id2) = (
                worker.stop.clone(),
                worker.shared.clone(),
                self.ports.clone(),
                id.clone(),
            );
            let spawned = thread::Builder::new()
                .name(format!("ingest-{id}"))
                .spawn(move || run(id2, stop, shared, ports));
            if spawned.is_ok() {
                self.workers.insert(id.clone(), worker);
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &SharedHandle)> {
        self.workers.iter().map(|(id, w)| (id, &w.shared))
    }
}

fn set_state(shared: &SharedHandle, state: IngestState) {
    if let Ok(mut s) = shared.lock() {
        s.state = state;
    }
}

/// Sleeps up to `d`, waking early when stopped.
fn nap(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(100));
    }
}

fn run(
    id: String,
    stop: Arc<AtomicBool>,
    shared: SharedHandle,
    ports: Arc<Mutex<Option<AgentPorts>>>,
) {
    let client = SoopClient::new();
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Ordering::Relaxed) {
        set_state(&shared, IngestState::Connecting);
        match session(&id, &client, &stop, &shared, &ports) {
            Ok(Outcome::Stopped) => break,
            Ok(Outcome::Ended) => {
                set_state(&shared, IngestState::Ended);
                backoff = Duration::from_secs(1);
                nap(&stop, ENDED_RETRY);
            }
            Err(e) => {
                set_state(&shared, IngestState::Retrying(e));
                nap(&stop, backoff);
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
    let p = grid::start_agent(Duration::from_secs(15)).map_err(|e| e.to_string())?;
    *cached = Some(p);
    Ok(p)
}

fn session(
    id: &str,
    client: &SoopClient,
    stop: &AtomicBool,
    shared: &SharedHandle,
    ports: &Mutex<Option<AgentPorts>>,
) -> Result<Outcome, String> {
    let Some(info) = client.join_info(id).map_err(|e| e.to_string())? else {
        return Ok(Outcome::Ended);
    };
    let agent = agent_ports(ports)?;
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
                ports.lock().map(|mut p| *p = None).ok();
            }
            return Err(e.to_string());
        }
    };
    sess.set_buffer_left(2.0);

    let mut decoder = Decoder::new(PREVIEW_WIDTH).map_err(|e| e.to_string())?;
    if let Ok(mut s) = shared.lock() {
        s.state = IngestState::Receiving;
        s.stats.hardware = decoder.is_hardware();
    }

    let mut started = false; // decoding starts at a keyframe
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    let (mut window_start, mut frames, mut bytes) = (Instant::now(), 0u32, 0usize);
    let mut p2p = None;
    let mut resolution = None;

    while !stop.load(Ordering::Relaxed) {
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
                    match decoder.push(f.payload, f.pts, want) {
                        Ok(Some(p)) => {
                            last_preview = Instant::now();
                            if let Ok(mut s) = shared.lock() {
                                s.frame = Some(p);
                                s.frame_seq += 1;
                            }
                        }
                        Ok(None) => {}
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
            if let Ok(mut s) = shared.lock() {
                s.stats.fps = frames as f32 / secs;
                s.stats.mbps = bytes as f32 * 8.0 / secs / 1e6;
                s.stats.p2p = p2p;
                s.stats.resolution = resolution;
            }
            (window_start, frames, bytes) = (Instant::now(), 0, 0);
        }
    }
    sess.close();
    Ok(Outcome::Stopped)
}
