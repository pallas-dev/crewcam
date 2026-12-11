//! Receives a live station, detects faces and saves face-following crops.
//!
//! ```text
//! cargo run -p crewcam-face --release --example face_probe -- <station> [seconds] [out_dir] [aspect]
//! ```
//!
//! Saves `<out_dir>/<station>-full.png` (last frame, faces boxed) and
//! `<station>-crop.png` (the tracker's crop), and prints detection timing.

use crewcam_decode::{Decoder, Nv12, PixelRect, nv12_crop_to_bgra, nv12_to_bgra_scaled};
use crewcam_face::{DETECT_WIDTH, FaceDetector, Image, Rect, Tracker};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, GridEvent, Quality},
    media::{self, FrameKind},
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn detect_width() -> u32 {
    std::env::var("DETECT_WIDTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DETECT_WIDTH)
}
const DETECT_EVERY: Duration = Duration::from_millis(250);
const CROP_HEIGHT: u32 = 360;

fn save_bgra(path: &PathBuf, w: u32, h: u32, mut bgra: Vec<u8>) {
    bgra.chunks_mut(4).for_each(|p| p.swap(0, 2));
    image::RgbaImage::from_raw(w, h, bgra)
        .expect("size")
        .save(path)
        .expect("save png");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let station = args
        .first()
        .expect("usage: face_probe <station> [secs] [out_dir] [aspect]");
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(8);
    let out_dir = PathBuf::from(args.get(2).map_or(".", String::as_str));
    let out_aspect: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1.0);

    let info = SoopClient::new()
        .join_info(station)
        .expect("join info")
        .expect("not live");
    let ports = grid::start_agent(Duration::from_secs(15)).expect("agent");
    let mut sess = grid::GridSession::join(
        ports,
        &info,
        Quality::for_1080p(&info),
        &grid::random_guid(),
        Duration::from_secs(20),
        |_, _| {},
    )
    .expect("join");
    sess.set_buffer_left(2.0);

    let mut decoder = Decoder::new(640).expect("decoder");
    let mut detector = FaceDetector::new().expect("face detector");
    println!("detector: {}", detector.backend_name());
    let mut tracker = Tracker::default();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(secs);
    let mut started = false;
    let mut last_detect = Instant::now() - DETECT_EVERY;
    let (mut runs, mut found, mut detect_ms, mut max_ms) = (0u32, 0u32, 0f64, 0f64);
    let mut last_faces: Vec<Rect> = Vec::new();
    let mut last_full: Option<(u32, u32, Vec<u8>)> = None;
    let mut last_crop: Option<(u32, u32, Vec<u8>)> = None;

    while Instant::now() < deadline {
        let Some(GridEvent::Media(msg)) = sess.next(Duration::from_millis(200)).expect("stream")
        else {
            continue;
        };
        for f in media::frames(&msg).flatten() {
            if !f.kind.is_video() {
                continue;
            }
            started |= f.kind == FrameKind::VideoKey;
            if !started {
                continue;
            }
            let want = last_detect.elapsed() >= DETECT_EVERY;
            decoder
                .push_with(f.payload, f.pts, want, &mut |frame: Nv12<'_>, _| {
                    last_detect = Instant::now();
                    let t = start.elapsed().as_secs_f64();
                    let frame_aspect = frame.width as f32 / frame.height as f32;
                    let (gw, gh, small) = nv12_to_bgra_scaled(&frame, detect_width());
                    let t0 = Instant::now();
                    let faces = detector
                        .detect(&Image {
                            width: gw,
                            height: gh,
                            bgra: small,
                        })
                        .expect("detect");
                    let ms = t0.elapsed().as_secs_f64() * 1e3;
                    runs += 1;
                    detect_ms += ms;
                    max_ms = max_ms.max(ms);
                    if !faces.is_empty() {
                        found += 1;
                    }
                    tracker.update(&faces, frame_aspect, t);
                    let c = tracker.crop(out_aspect, frame_aspect, t);
                    let (fw, fh) = (frame.width as f32, frame.height as f32);
                    let rect = PixelRect {
                        x: (c.x * fw) as u32,
                        y: (c.y * fh) as u32,
                        w: (c.w * fw).round() as u32,
                        h: (c.h * fh).round() as u32,
                    };
                    let oh = CROP_HEIGHT.min(rect.h);
                    let ow = ((oh as f32) * out_aspect).round() as u32;
                    last_crop = Some((ow, oh, nv12_crop_to_bgra(&frame, rect, ow, oh)));
                    last_faces = faces;
                    let full = PixelRect {
                        x: 0,
                        y: 0,
                        w: frame.width,
                        h: frame.height,
                    };
                    last_full = Some((960, 540, nv12_crop_to_bgra(&frame, full, 960, 540)));
                })
                .expect("decode");
        }
    }
    sess.close();

    println!(
        "{station}: {runs} detections, faces in {found} ({:.0}%), avg {:.1} ms, max {:.1} ms (input {}px wide)",
        found as f64 * 100.0 / runs.max(1) as f64,
        detect_ms / runs.max(1) as f64,
        max_ms,
        detect_width()
    );
    for f in &last_faces {
        println!(
            "  face x={:.3} y={:.3} w={:.3} h={:.3} (≈{:.0}px tall at 1080p)",
            f.x,
            f.y,
            f.w,
            f.h,
            f.h * 1080.0
        );
    }
    if let Some((w, h, mut bgra)) = last_full {
        // Box the faces in green.
        for f in &last_faces {
            let (x0, y0) = ((f.x * w as f32) as i64, (f.y * h as f32) as i64);
            let (x1, y1) = (
                ((f.x + f.w) * w as f32) as i64,
                ((f.y + f.h) * h as f32) as i64,
            );
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let edge = y - y0 < 2 || y1 - y < 2 || x - x0 < 2 || x1 - x < 2;
                    if edge && (0..w as i64).contains(&x) && (0..h as i64).contains(&y) {
                        let i = ((y as u32 * w + x as u32) * 4) as usize;
                        bgra[i..i + 4].copy_from_slice(&[0, 255, 0, 255]);
                    }
                }
            }
        }
        save_bgra(&out_dir.join(format!("{station}-full.png")), w, h, bgra);
    }
    if let Some((w, h, bgra)) = last_crop {
        save_bgra(&out_dir.join(format!("{station}-crop.png")), w, h, bgra);
    }
}
