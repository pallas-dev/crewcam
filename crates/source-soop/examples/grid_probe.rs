//! Phase 0 probe: receive one or more live broadcasts through the SOOP Grid
//! agent at the same time and report what arrives.
//!
//! ```text
//! cargo run -p crewcam-source-soop --example grid_probe -- [options] <station>...
//!   --secs N        how long to receive (default 10)
//!   --quality Q     auto (default: 1080p rung) | original | high8000 | high4000
//!                   | high | normal | low
//!   --out DIR       write each station's video as DIR/<id>.h264 (Annex B)
//!   --trace         print every control message
//! ```
//! `CREWCAM_GRID_PORT=<port>` talks to an already running agent directly,
//! skipping the launcher.

use crewcam_source_soop::grid::{self, AgentPorts, GridEvent, Quality};
use crewcam_source_soop::media::{self, FrameKind};
use crewcam_source_soop::{SoopClient, parse_station};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Opts {
    secs: u64,
    /// `None` = pick the 1080p rung per station.
    quality: Option<Quality>,
    out: Option<PathBuf>,
    trace: bool,
    stations: Vec<String>,
}

fn parse_args() -> Opts {
    let mut o = Opts {
        secs: 10,
        quality: None,
        out: None,
        trace: false,
        stations: Vec::new(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--secs" => o.secs = args.next().and_then(|s| s.parse().ok()).expect("--secs N"),
            "--quality" => {
                o.quality = match args.next().as_deref() {
                    Some("auto") => None,
                    Some("original") => Some(Quality::Original),
                    Some("high8000") => Some(Quality::High8000),
                    Some("high4000") => Some(Quality::High4000),
                    Some("high") => Some(Quality::High),
                    Some("normal") => Some(Quality::Normal),
                    Some("low") => Some(Quality::Low),
                    q => panic!("unknown quality {q:?}"),
                }
            }
            "--out" => o.out = args.next().map(PathBuf::from),
            "--trace" => o.trace = true,
            _ => o.stations.push(a),
        }
    }
    if o.stations.is_empty() {
        eprintln!("usage: grid_probe [--secs N] [--quality Q] [--out DIR] [--trace] <station>...");
        std::process::exit(2);
    }
    o
}

fn shorten(v: &Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > 40 => Value::String(format!(
            "{}…({} chars)",
            s.chars().take(16).collect::<String>(),
            s.chars().count()
        )),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), shorten(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(shorten).collect()),
        other => other.clone(),
    }
}

#[derive(Default)]
struct Report {
    id: String,
    join_ms: u128,
    first_media_ms: Option<u128>,
    bytes: usize,
    video: usize,
    keyframes: usize,
    audio: usize,
    pts_span: (Option<u64>, u64),
    resolution: Option<(u32, u32)>,
    p2p: Option<bool>,
    bad: usize,
    quality: Option<Quality>,
    error: Option<String>,
}

fn receive(id: String, ports: AgentPorts, o: &Opts) -> Report {
    let mut rep = Report {
        id: id.clone(),
        ..Default::default()
    };
    let t0 = Instant::now();
    let info = match SoopClient::new().join_info(&id) {
        Ok(Some(i)) => i,
        Ok(None) => {
            rep.error = Some("방송 중이 아니에요".into());
            return rep;
        }
        Err(e) => {
            rep.error = Some(e.to_string());
            return rep;
        }
    };
    let trace = o.trace;
    let tag = id.clone();
    let quality = o.quality.unwrap_or_else(|| Quality::for_1080p(&info));
    rep.quality = Some(quality);
    let mut session = match grid::GridSession::join(
        ports,
        &info,
        quality,
        &grid::random_guid(),
        Duration::from_secs(20),
        |dir, v| {
            if trace {
                println!("[{tag}] {dir} {}", shorten(v));
            }
        },
    ) {
        Ok(s) => s,
        Err(e) => {
            rep.error = Some(e.to_string());
            return rep;
        }
    };
    rep.join_ms = t0.elapsed().as_millis();
    session.set_buffer_left(2.0);

    let mut out = o.out.as_ref().map(|dir| {
        std::fs::create_dir_all(dir).expect("create out dir");
        std::fs::File::create(dir.join(format!("{id}.h264"))).expect("create out file")
    });
    let end = Instant::now() + Duration::from_secs(o.secs);
    while Instant::now() < end {
        match session.next(Duration::from_millis(500)) {
            Ok(Some(GridEvent::Media(msg))) => {
                rep.first_media_ms.get_or_insert(t0.elapsed().as_millis());
                rep.bytes += msg.len();
                for f in media::frames(&msg) {
                    let f = match f {
                        Ok(f) => f,
                        Err(e) => {
                            rep.bad += 1;
                            if rep.bad <= 3 {
                                println!("[{id}] bad frame ({e}), message {} bytes", msg.len());
                            }
                            break;
                        }
                    };
                    match f.kind {
                        FrameKind::Audio => rep.audio += 1,
                        k if k.is_video() => {
                            rep.video += 1;
                            rep.pts_span.0.get_or_insert(f.pts);
                            rep.pts_span.1 = f.pts;
                            if k == FrameKind::VideoKey {
                                rep.keyframes += 1;
                                if rep.resolution.is_none() {
                                    rep.resolution = media::nal_units(f.payload)
                                        .find_map(media::parse_sps)
                                        .map(|s| (s.width, s.height));
                                }
                            }
                            if let Some(file) = out.as_mut() {
                                file.write_all(f.payload).expect("write");
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Some(GridEvent::Control(v))) => {
                if v["SVC"].as_i64() == Some(grid::svc::SEND_LOG) {
                    rep.p2p = v["DATA"]["LOG"].as_str().map(|s| s.ends_with('P'));
                }
                if trace {
                    println!("[{id}] ← {}", shorten(&v));
                }
            }
            Ok(None) => {}
            Err(e) => {
                rep.error = Some(e.to_string());
                break;
            }
        }
    }
    session.close();
    rep
}

fn main() {
    let o = parse_args();
    let ports = match std::env::var("CREWCAM_GRID_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
    {
        Some(html) => AgentPorts { html, hls: 0 },
        None => grid::start_agent(Duration::from_secs(15)).unwrap_or_else(|e| panic!("{e}")),
    };
    println!("agent ports: {ports:?}");

    let ids: Vec<String> = o
        .stations
        .iter()
        .map(|s| parse_station(s).unwrap_or_else(|e| panic!("{e}")).id)
        .collect();
    let reports: Vec<Report> = std::thread::scope(|s| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| {
                let o = &o;
                let id = id.clone();
                s.spawn(move || receive(id, ports, o))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    println!();
    let mut total = 0.0;
    for r in &reports {
        if let (Some(e), 0) = (&r.error, r.video) {
            println!("{:<14} 실패: {e}", r.id);
            continue;
        }
        let span = r
            .pts_span
            .0
            .map_or(0.0, |a| (r.pts_span.1 - a) as f64 / 1e7);
        let fps = if span > 0.0 {
            (r.video - 1) as f64 / span
        } else {
            0.0
        };
        let mbps = r.bytes as f64 * 8.0 / o.secs as f64 / 1e6;
        total += mbps;
        println!(
            "{:<14} {:<9} {} {:>5.1}fps {:>5.1}Mbit/s  video {} (key {}) audio {}  join {}ms first {}ms  {}  bad {}{}",
            r.id,
            r.quality.map_or("?".into(), |q| format!("{q:?}")),
            r.resolution
                .map_or("?x?".into(), |(w, h)| format!("{w}x{h}")),
            fps,
            mbps,
            r.video,
            r.keyframes,
            r.audio,
            r.join_ms,
            r.first_media_ms.unwrap_or(0),
            match r.p2p {
                Some(true) => "P2P",
                Some(false) => "CDN",
                None => "?",
            },
            r.bad,
            r.error
                .as_ref()
                .map_or(String::new(), |e| format!("  (끝: {e})")),
        );
    }
    println!("합계 수신 {:.1} Mbit/s", total);
}
