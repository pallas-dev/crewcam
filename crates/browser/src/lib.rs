//! crewcam for programs that have a browser source but no Spout2: the canvas
//! as H.264 with its transparency, served to this PC only.
//!
//! - H.264 has no alpha, so every picture is twice as tall as the canvas:
//!   colors above, alpha as gray below. The page puts them together again.
//! - Nothing is packed or encoded while no page is open.
//! - [`Stream`] takes canvases from the render thread and hands packets to
//!   every open page; [`serve`] is the HTTP side.

mod encoder;
mod pack;
mod server;

pub use server::{PORT, serve};

use crewcam_decode::GpuDevice;
use encoder::Encoder;
use pack::Packer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

#[derive(Debug, thiserror::Error)]
pub enum StreamError {
    #[error("그래픽카드에서 H.264 인코더를 찾지 못했어요")]
    NoEncoder,
    #[error("인코더 오류 ({0}): {1}")]
    Windows(&'static str, windows::core::Error),
    #[error("인코더가 응답하지 않아요")]
    Stuck,
    #[error("셰이더: {0}")]
    Shader(String),
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> StreamError {
    move |e| StreamError::Windows(what, e)
}

/// Packets a page may fall behind before it has to start over at a keyframe.
const BEHIND: usize = 30;
/// Wait after the encoder failed.
const RETRY: Duration = Duration::from_secs(5);

const KEY: u8 = 1;
const BLANK: u8 = 2;

/// A message to the page: length of the data, flags, canvas width and height
/// (little-endian `u32`, `u32`, `u16`, `u16`), then H.264 (Annex B).
fn packet(flags: u8, (width, height): (u32, u32), data: &[u8]) -> Arc<[u8]> {
    let mut p = Vec::with_capacity(12 + data.len());
    p.extend((data.len() as u32).to_le_bytes());
    p.extend((flags as u32).to_le_bytes());
    p.extend((width as u16).to_le_bytes());
    p.extend((height as u16).to_le_bytes());
    p.extend(data);
    p.into()
}

struct Watcher {
    packets: SyncSender<Arc<[u8]>>,
    /// Has had a keyframe, so it can use what follows.
    started: bool,
}

/// The open pages.
#[derive(Default)]
struct Hub {
    watchers: Mutex<Vec<Watcher>>,
    /// Somebody waits for a keyframe.
    want_key: AtomicBool,
}

impl Hub {
    fn join(&self) -> Receiver<Arc<[u8]>> {
        let (packets, rx) = mpsc::sync_channel(BEHIND);
        if let Ok(mut w) = self.watchers.lock() {
            w.push(Watcher {
                packets,
                started: false,
            });
        }
        self.want_key.store(true, Ordering::Relaxed);
        rx
    }

    fn count(&self) -> usize {
        self.watchers.lock().map_or(0, |w| w.len())
    }

    fn send(&self, flags: u8, packet: &Arc<[u8]>) {
        let Ok(mut watchers) = self.watchers.lock() else {
            return;
        };
        watchers.retain_mut(|w| {
            if flags & (KEY | BLANK) == 0 && !w.started {
                return true;
            }
            match w.packets.try_send(packet.clone()) {
                Ok(()) => w.started = flags & BLANK == 0,
                Err(TrySendError::Full(_)) => w.started = false,
                Err(TrySendError::Disconnected(_)) => return false,
            }
            if !w.started {
                self.want_key.store(true, Ordering::Relaxed);
            }
            true
        });
    }
}

/// A packed canvas on its way to the encoder.
struct Job {
    texture: ID3D11Texture2D,
    canvas: (u32, u32),
    at: Instant,
}

// SAFETY: D3D11 textures are free-threaded; the context they are used with is
// serialized by the device's multithread protection (see `GpuDevice`).
unsafe impl Send for Job {}

/// The canvas for every open page.
pub struct Stream {
    gpu: Arc<GpuDevice>,
    hub: Arc<Hub>,
    packer: Mutex<Option<Packer>>,
    jobs: SyncSender<Job>,
    error: Arc<Mutex<Option<String>>>,
    /// The pages show something.
    live: AtomicBool,
}

impl Stream {
    pub fn new(gpu: Arc<GpuDevice>) -> Self {
        // One waits while another is encoded; more would only add delay.
        let (jobs, rx) = mpsc::sync_channel(1);
        let hub = Arc::new(Hub::default());
        let error = Arc::new(Mutex::new(None));
        let (g, h, e) = (gpu.clone(), hub.clone(), error.clone());
        let _ = thread::Builder::new()
            .name("browser-encoder".into())
            .spawn(move || encode_loop(&g, &h, &rx, &e));
        Self {
            gpu,
            hub,
            packer: Mutex::new(None),
            jobs,
            error,
            live: AtomicBool::new(false),
        }
    }

    /// Pages open right now.
    pub fn watchers(&self) -> usize {
        self.hub.count()
    }

    /// A page waits for a picture, even if nothing on the canvas changed.
    pub fn is_waiting(&self) -> bool {
        self.watchers() > 0 && self.hub.want_key.load(Ordering::Relaxed)
    }

    /// Why pages get nothing, if they do not.
    pub fn error(&self) -> Option<String> {
        self.error.lock().ok()?.clone()
    }

    /// Takes the canvas as it is now (BGRA, straight alpha). Skips it if the
    /// encoder is behind. Only for the thread that draws on the device.
    pub fn send(&self, canvas: &ID3D11Texture2D, width: u32, height: u32) {
        if self.watchers() == 0 {
            return;
        }
        let Ok(mut packer) = self.packer.lock() else {
            return;
        };
        let size = (width & !1, height & !1);
        if packer.as_ref().is_none_or(|p| p.size() != size) {
            match Packer::new(&self.gpu, size) {
                Ok(p) => *packer = Some(p),
                Err(e) => return self.fail(e),
            }
        }
        let Some(p) = packer.as_mut() else { return };
        let texture = match p.pack(&self.gpu, canvas) {
            Ok(t) => t,
            Err(e) => {
                *packer = None;
                return self.fail(e);
            }
        };
        self.live.store(true, Ordering::Relaxed);
        let _ = self.jobs.try_send(Job {
            texture,
            canvas: size,
            at: Instant::now(),
        });
    }

    /// Clears the pages: sending was stopped.
    pub fn blank(&self) {
        if self.live.swap(false, Ordering::Relaxed) {
            self.hub.send(BLANK, &packet(BLANK, (0, 0), &[]));
        }
    }

    fn fail(&self, e: StreamError) {
        if let Ok(mut s) = self.error.lock() {
            *s = Some(e.to_string());
        }
    }

    fn join(&self) -> Receiver<Arc<[u8]>> {
        self.hub.join()
    }
}

fn encode_loop(gpu: &GpuDevice, hub: &Hub, jobs: &Receiver<Job>, error: &Mutex<Option<String>>) {
    let mut encoder: Option<Encoder> = None;
    let mut start = Instant::now();
    let mut retry_at = start;
    loop {
        let job = match jobs.recv_timeout(Duration::from_secs(2)) {
            Ok(j) => j,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Nobody watching: give the hardware encoder back.
                encoder = None;
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if Instant::now() < retry_at {
            continue;
        }
        let size = (job.canvas.0, job.canvas.1 * 2);
        let result = (|| {
            if encoder.as_ref().is_none_or(|e| e.size() != size) {
                // The old one goes first: drivers limit how many there are.
                encoder = None;
                encoder = Some(Encoder::new(gpu, size)?);
                start = job.at;
                hub.want_key.store(true, Ordering::Relaxed);
            }
            let e = encoder.as_mut().expect("encoder");
            let key = hub.want_key.swap(false, Ordering::Relaxed);
            let at = job.at.saturating_duration_since(start);
            e.encode(&job.texture, at, key, &mut |data, key| {
                let flags = if key { KEY } else { 0 };
                hub.send(flags, &packet(flags, job.canvas, data));
            })
        })();
        let failed = result.err().map(|e: StreamError| e.to_string());
        if failed.is_some() {
            encoder = None;
            hub.want_key.store(true, Ordering::Relaxed);
            retry_at = Instant::now() + RETRY;
        }
        if let Ok(mut s) = error.lock() {
            *s = failed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_say_what_they_hold() {
        let p = packet(KEY, (1920, 1080), &[1, 2, 3]);
        assert_eq!(&p[..], [3, 0, 0, 0, 1, 0, 0, 0, 128, 7, 56, 4, 1, 2, 3]);
    }

    #[test]
    fn pages_start_at_a_keyframe() {
        let hub = Hub::default();
        let rx = hub.join();
        assert!(hub.want_key.swap(false, Ordering::Relaxed));
        hub.send(0, &packet(0, (2, 2), &[0]));
        assert!(rx.try_recv().is_err());
        assert!(hub.want_key.swap(false, Ordering::Relaxed) || hub.count() == 1);
        hub.send(KEY, &packet(KEY, (2, 2), &[1]));
        hub.send(0, &packet(0, (2, 2), &[2]));
        assert_eq!(rx.try_iter().map(|p| p[12]).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn a_page_that_falls_behind_waits_for_the_next_keyframe() {
        let hub = Hub::default();
        let rx = hub.join();
        hub.send(KEY, &packet(KEY, (2, 2), &[0]));
        hub.want_key.store(false, Ordering::Relaxed);
        for _ in 0..BEHIND {
            hub.send(0, &packet(0, (2, 2), &[1]));
        }
        assert!(hub.want_key.load(Ordering::Relaxed));
        assert_eq!(rx.try_iter().count(), BEHIND);
        hub.send(0, &packet(0, (2, 2), &[1]));
        assert!(rx.try_recv().is_err());
        hub.send(KEY, &packet(KEY, (2, 2), &[9]));
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn closed_pages_are_forgotten() {
        let hub = Hub::default();
        drop(hub.join());
        hub.send(KEY, &packet(KEY, (2, 2), &[0]));
        assert_eq!(hub.count(), 0);
    }
}
