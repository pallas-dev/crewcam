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
//!   --timing        report frame arrival jitter and what a 60 Hz output
//!                   would show, with and without pacing by pts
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
    timing: bool,
    stations: Vec<String>,
}

fn parse_args() -> Opts {
    let mut o = Opts {
        secs: 10,
        quality: None,
        out: None,
        trace: false,
        timing: false,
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
            "--timing" => o.timing = true,
            _ => o.stations.push(a),
        }
    }
    if o.stations.is_empty() {
        eprintln!(
            "usage: grid_probe [--secs N] [--quality Q] [--out DIR] [--trace] [--timing] <station>..."
        );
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
    /// Per video frame: arrival (seconds since join), pts (100 ns), message number.
    arrivals: Vec<(f64, u64, usize)>,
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
    let mut messages = 0usize;
    while Instant::now() < end {
        match session.next(Duration::from_millis(500)) {
            Ok(Some(GridEvent::Media(msg))) => {
                rep.first_media_ms.get_or_insert(t0.elapsed().as_millis());
                rep.bytes += msg.len();
                let now = t0.elapsed().as_secs_f64();
                messages += 1;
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
                            rep.arrivals.push((now, f.pts, messages));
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
        if o.timing {
            timing_report(&r.arrivals);
        }
    }
    println!("합계 수신 {:.1} Mbit/s", total);
}

/// Frame arrival jitter, and what a 60 Hz output would make of it.
fn timing_report(all: &[(f64, u64, usize)]) {
    // Right after joining, the agent hands over its buffer faster than real
    // time; judge the steady state after that.
    const WARMUP: f64 = 8.0;
    let Some(start) = all.first().map(|a| a.0 + WARMUP) else {
        return;
    };
    let caught_up = all.iter().position(|a| a.0 >= start).unwrap_or(all.len());
    let arr = &all[caught_up..];
    if arr.len() < 30 {
        println!("    (프레임이 너무 적어요)");
        return;
    }
    let ms = |s: f64| s * 1000.0;
    let pct = |v: &[f64], p: f64| v[((v.len() - 1) as f64 * p).round() as usize];

    // Frames per network message.
    let mut bunches = std::collections::BTreeMap::<usize, usize>::new();
    let mut run = 1;
    for w in arr.windows(2) {
        if w[1].2 == w[0].2 {
            run += 1;
        } else {
            *bunches.entry(run).or_default() += 1;
            run = 1;
        }
    }
    *bunches.entry(run).or_default() += 1;

    // Frame duration from pts.
    let mut durs: Vec<f64> = arr
        .windows(2)
        .map(|w| (w[1].1 as f64 - w[0].1 as f64) / 1e7)
        .filter(|d| *d > 0.0)
        .collect();
    durs.sort_by(f64::total_cmp);
    // pts is in whole milliseconds (16, 17, 17, ...), so average them.
    let dur = durs.iter().sum::<f64>() / durs.len() as f64;
    let span = arr.last().unwrap().0 - arr[0].0;
    let pts_span = (arr.last().unwrap().1 - arr[0].1) as f64 / 1e7;
    println!(
        "    처음 {WARMUP}초 뒤 {}프레임: {span:.1}초 동안 받은 영상 길이 {pts_span:.1}초 (재생 속도 {:.3}배)",
        arr.len(),
        pts_span / span
    );

    // How late each frame arrives compared to where its pts puts it.
    let p0 = arr[0].1;
    let due = |p: u64| (p as f64 - p0 as f64) / 1e7;
    let lag: Vec<f64> = arr.iter().map(|&(a, p, _)| a - due(p)).collect();
    let base = lag.iter().copied().fold(f64::INFINITY, f64::min);
    let mut late: Vec<f64> = lag.iter().map(|l| l - base).collect();
    late.sort_by(f64::total_cmp);

    let mut gaps: Vec<f64> = arr.windows(2).map(|w| w[1].0 - w[0].0).collect();
    let stalls = gaps.iter().filter(|g| **g > dur * 2.5).count();
    gaps.sort_by(f64::total_cmp);

    println!(
        "    pts 간격 {:.2}ms (≈{:.1}fps), 메시지당 프레임 {:?}",
        ms(dur),
        1.0 / dur,
        bunches
    );
    println!(
        "    도착 간격 p50 {:.1} p95 {:.1} max {:.1}ms, {:.1}프레임 넘게 끊긴 곳 {}번",
        ms(pct(&gaps, 0.5)),
        ms(pct(&gaps, 0.95)),
        ms(pct(&gaps, 1.0)),
        2.5,
        stalls
    );
    println!(
        "    pts 대비 늦게 도착 p50 {:.1} p95 {:.1} p99 {:.1} max {:.1}ms",
        ms(pct(&late, 0.5)),
        ms(pct(&late, 0.95)),
        ms(pct(&late, 0.99)),
        ms(pct(&late, 1.0))
    );

    // A 60 Hz output tick shows the newest frame it may show. Either a frame
    // may be shown as soon as it arrives (what crewcam does now), or at its pts
    // plus a fixed delay (a jitter buffer).
    let tick = 1.0 / 60.0;
    let end = arr.last().unwrap().0 + 0.5;
    let simulate = |delay: Option<f64>| {
        let ready: Vec<f64> = arr
            .iter()
            .map(|&(a, p, _)| match delay {
                None => a,
                Some(d) => a.max(due(p) + base + d),
            })
            .collect();
        let mut shown_at = vec![None; arr.len()];
        let mut next = 0;
        let mut t = arr[0].0;
        let mut newest = None;
        while t < end {
            while next < ready.len() && ready[next] <= t {
                newest = Some(next);
                next += 1;
            }
            if let Some(i) = newest
                && shown_at[i].is_none()
            {
                shown_at[i] = Some(t);
            }
            t += tick;
        }
        let shown: Vec<(usize, f64)> = shown_at
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.map(|s| (i, s)))
            .collect();
        let dropped = arr.len() - shown.len();
        // Spread of (shown − pts): 0 for perfectly even motion.
        let err: Vec<f64> = shown.iter().map(|&(i, s)| s - due(arr[i].1)).collect();
        let mean = err.iter().sum::<f64>() / err.len() as f64;
        let sd = (err.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / err.len() as f64).sqrt();
        // Ticks where the picture should have moved on but did not.
        let mut frozen = 0;
        for w in shown.windows(2) {
            let ideal = due(arr[w[1].0].1) - due(arr[w[0].0].1);
            let actual = w[1].1 - w[0].1;
            if actual > ideal + tick * 0.5 {
                frozen += ((actual - ideal) / tick).round() as usize;
            }
        }
        (dropped, frozen, ms(sd))
    };
    for delay in [None, Some(0.0), Some(0.05), Some(0.1), Some(0.2)] {
        let (dropped, frozen, sd) = simulate(delay);
        println!(
            "    60Hz 출력 {:<22} 버린 프레임 {:>4} ({:>4.1}%), 멈춘 틱 {:>4}, 표시 시각 흔들림 {:>5.1}ms",
            match delay {
                None => "도착 즉시 (현재)".to_string(),
                Some(d) => format!("pts + {}ms 지연", (d * 1000.0) as u32),
            },
            dropped,
            dropped as f64 * 100.0 / arr.len() as f64,
            frozen,
            sd
        );
    }
}
