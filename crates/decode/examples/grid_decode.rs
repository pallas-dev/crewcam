//! Receive a live broadcast through the SOOP Grid agent, decode every frame
//! and save the last preview as PNG.
//!
//! ```text
//! cargo run -p crewcam-decode --example grid_decode -- <station> [seconds] [out.png]
//! ```

use crewcam_decode::Decoder;
use crewcam_source_soop::grid::{self, GridEvent, Quality};
use crewcam_source_soop::media::{self, FrameKind};
use crewcam_source_soop::{SoopClient, parse_station};
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let station = args
        .next()
        .expect("usage: grid_decode <station> [seconds] [out.png]");
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let out = args.next();

    let id = parse_station(&station).expect("station").id;
    let info = SoopClient::new()
        .join_info(&id)
        .expect("lookup")
        .expect("not live");
    let ports = grid::start_agent(Duration::from_secs(15)).expect("agent");
    let mut session = grid::GridSession::join(
        ports,
        &info,
        Quality::for_1080p(&info),
        &grid::random_guid(),
        Duration::from_secs(20),
        |_, _| {},
    )
    .expect("join");
    session.set_buffer_left(2.0);

    let mut dec = Decoder::new(640).expect("decoder");
    println!(
        "decoder: {}",
        if dec.is_hardware() {
            "hardware (D3D11)"
        } else {
            "software"
        }
    );

    let (mut fed, mut previews, mut decode_time) = (0usize, 0usize, Duration::ZERO);
    let mut started = false;
    let mut last = None;
    let mut last_preview = Instant::now() - Duration::from_secs(1);
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        let Ok(Some(GridEvent::Media(msg))) = session.next(Duration::from_millis(500)) else {
            continue;
        };
        for f in media::frames(&msg).flatten() {
            if !f.kind.is_video() {
                continue;
            }
            // Start decoding at a keyframe.
            started |= f.kind == FrameKind::VideoKey;
            if !started {
                continue;
            }
            let want = last_preview.elapsed() >= Duration::from_millis(66);
            let t = Instant::now();
            match dec.push(f.payload, f.pts, want) {
                Ok(Some(p)) => {
                    previews += 1;
                    last_preview = Instant::now();
                    last = Some(p);
                }
                Ok(None) => {}
                Err(e) => println!("decode error: {e}"),
            }
            decode_time += t.elapsed();
            fed += 1;
        }
    }
    session.close();
    println!(
        "fed {fed} frames, {previews} previews, avg {:.2} ms per frame (incl. preview conversion)",
        decode_time.as_secs_f64() * 1000.0 / fed.max(1) as f64
    );
    if let (Some(p), Some(path)) = (last, out) {
        // BGRA → RGBA for PNG.
        let mut rgba = p.bgra.clone();
        rgba.chunks_mut(4).for_each(|px| px.swap(0, 2));
        image::RgbaImage::from_raw(p.width, p.height, rgba)
            .expect("size")
            .save(&path)
            .expect("save png");
        println!("saved {}x{} preview to {path}", p.width, p.height);
    }
}
