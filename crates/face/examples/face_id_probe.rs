//! Checks face identity on live stations: takes the biggest face of each
//! station once a second, turns it into an SFace feature and prints how
//! alike the features are, within one station (same person) and across
//! stations (different people).
//!
//! ```text
//! cargo run -p crewcam-face --release --example face_id_probe -- <station> <station>... [--secs N]
//! ```

use crewcam_decode::{Decoder, Nv12, nv12_to_bgra_scaled};
use crewcam_face::{
    DETECT_WIDTH, Embedder, Embedding, FaceDetector, Image, SAME_PERSON, aligned_crop,
};
use crewcam_source_soop::{
    SoopClient,
    grid::{self, GridEvent, Quality},
    media::{self, FrameKind},
};
use std::thread;
use std::time::{Duration, Instant};

/// Width of the frame copy features are taken from.
const EMBED_WIDTH: u32 = 1280;

fn sample(station: String, secs: u64) -> (String, Vec<Embedding>, f64) {
    let info = SoopClient::new()
        .join_info(&station)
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
    let mut detector = FaceDetector::new().expect("detector");
    let mut embedder = Embedder::new().expect("SFace on WinML");
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut last = Instant::now() - Duration::from_secs(1);
    let (mut started, mut out, mut ms) = (false, Vec::new(), 0f64);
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
            let want = last.elapsed() >= Duration::from_secs(1);
            decoder
                .push_with(f.payload, f.pts, want, &mut |frame: Nv12<'_>, _| {
                    last = Instant::now();
                    let image = |w| {
                        let (width, height, bgra) = nv12_to_bgra_scaled(&frame, w);
                        Image {
                            width,
                            height,
                            bgra,
                        }
                    };
                    let faces = detector.detect_faces(&image(DETECT_WIDTH)).expect("detect");
                    let Some(face) = faces.first() else { return };
                    let big = image(EMBED_WIDTH);
                    let t0 = Instant::now();
                    if let (Ok(dir), Some(c)) = (std::env::var("CROPS"), aligned_crop(&big, face)) {
                        let mut bgra = c.bgra;
                        bgra.chunks_mut(4).for_each(|p| p.swap(0, 2));
                        let path = format!("{dir}/{station}-{}.png", out.len());
                        image::RgbaImage::from_raw(c.width, c.height, bgra)
                            .expect("size")
                            .save(path)
                            .expect("save");
                    }
                    if let Some(e) = embedder.embed(&big, face).expect("embed") {
                        ms += t0.elapsed().as_secs_f64() * 1e3;
                        out.push(e);
                    }
                })
                .expect("decode");
        }
    }
    sess.close();
    let avg = ms / out.len().max(1) as f64;
    (station, out, avg)
}

fn mean_similarity(a: &[Embedding], b: &[Embedding], same: bool) -> (f32, f32) {
    let mut v = Vec::new();
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            if !(same && i >= j) {
                v.push(x.similarity(y));
            }
        }
    }
    let mean = v.iter().sum::<f32>() / v.len().max(1) as f32;
    let worst = if same {
        v.iter().copied().fold(f32::MAX, f32::min)
    } else {
        v.iter().copied().fold(f32::MIN, f32::max)
    };
    (mean, worst)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut secs = 12;
    if let Some(i) = args.iter().position(|a| a == "--secs") {
        secs = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(secs);
        args.drain(i..(i + 2).min(args.len()));
    }
    let results: Vec<_> = args
        .into_iter()
        .map(|s| thread::spawn(move || sample(s, secs)))
        .collect::<Vec<_>>()
        .into_iter()
        .map(|h| h.join().expect("station thread"))
        .collect();

    println!("same-person threshold: {SAME_PERSON}");
    for (s, e, ms) in &results {
        println!("{s}: {} faces sampled, embed avg {ms:.1} ms", e.len());
    }
    for (s, e, _) in &results {
        println!("\n{s} pairwise:");
        for a in e {
            let row: Vec<String> = e
                .iter()
                .map(|b| format!("{:5.2}", a.similarity(b)))
                .collect();
            println!("  {}", row.join(" "));
        }
    }
    println!("\nmean similarity (same station: lowest pair / other station: highest pair)");
    for (a, ea, _) in &results {
        for (b, eb, _) in &results {
            let same = a == b;
            let (mean, worst) = mean_similarity(ea, eb, same);
            println!(
                "  {a:>14} vs {b:<14} mean {mean:.3}  {} {worst:.3}",
                if same { "lowest" } else { "highest" }
            );
        }
    }
}
