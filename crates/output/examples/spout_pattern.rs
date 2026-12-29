//! Sends a test pattern through the real compositor + Spout sender.
//!
//! ```text
//! cargo run -p crewcam-output --example spout_pattern -- [seconds] [rect|circle] [black]|circle]
//! ```
//!
//! `SPOUT_NAME` overrides the sender name, so it can run next to the app.
//! `FRAME` names a PNG laid over every slot; `LABEL` set to any of `center`,
//! `outside`, `black` and `big` (e.g. `center,black`) and `FONT` (a family name)
//! change where and how names are drawn.
//!
//! Two slots show a 4-colour NV12 frame (red, green, blue, white quadrants);
//! the second slot crops only its top-left (red) quarter. With `black`, the
//! second slot has no face: it is filled black (the app's 「검은 화면」).

use crewcam_decode::{GpuDevice, Nv12};
use crewcam_output::{
    Faceless, Frame, LabelStyle, Layout, Output, OutputState, SENDER_NAME, Shape, Slot,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// BT.709 limited-range YUV for an RGB colour.
fn yuv(r: f32, g: f32, b: f32) -> (u8, u8, u8) {
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let u = (b - y) / 1.8556;
    let v = (r - y) / 1.5748;
    (
        (16.0 + 219.0 * y).round() as u8,
        (128.0 + 224.0 * u).round() as u8,
        (128.0 + 224.0 * v).round() as u8,
    )
}

fn main() {
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let (w, h) = (640usize, 360usize);
    let colors = [
        yuv(1.0, 0.0, 0.0),
        yuv(0.0, 1.0, 0.0),
        yuv(0.0, 0.0, 1.0),
        yuv(1.0, 1.0, 1.0),
    ];
    let quadrant = |x: usize, y: usize| colors[(y >= h / 2) as usize * 2 + (x >= w / 2) as usize];
    let mut data = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            data[y * w + x] = quadrant(x, y).0;
        }
    }
    for y in 0..h / 2 {
        for x in 0..w / 2 {
            let (_, u, v) = quadrant(x * 2, y * 2);
            data[w * h + y * w + x * 2] = u;
            data[w * h + y * w + x * 2 + 1] = v;
        }
    }
    let frame = Nv12 {
        data: &data,
        pitch: w,
        width: w as u32,
        height: h as u32,
        uv_offset: w * h,
    };

    let gpu = Arc::new(GpuDevice::new().expect("gpu"));
    let name = std::env::var("SPOUT_NAME").unwrap_or_else(|_| SENDER_NAME.to_string());
    let output = Output::start(gpu, &name);
    let label = std::env::var("LABEL").unwrap_or_default();
    let overlay = std::env::var_os("FRAME").map(|path| {
        let png = image::open(path).expect("FRAME png").into_rgba8();
        let (w, h) = png.dimensions();
        Frame::new(w, h, png.into_raw()).expect("frame")
    });
    output.set_layout(Layout {
        width: 1920,
        height: 1080,
        slots: vec![
            Slot {
                source: "a".into(),
                x: 100.0,
                y: 100.0,
                w: 640.0,
                h: 360.0,
                label: Some("김민교.".into()),
            },
            Slot {
                source: "b".into(),
                x: 900.0,
                y: 600.0,
                w: 300.0,
                h: 300.0,
                label: Some("아주아주 긴 방송인 이름 테스트".into()),
            },
        ],
        // `circle` as the argument after seconds cuts slots round.
        shape: if std::env::args().nth(2).as_deref() == Some("circle") {
            Shape::Circle
        } else {
            Shape::Rect
        },
        faceless: Faceless::Black,
        sharpen: 0.3,
        label: LabelStyle {
            col: if label.contains("center") { 1 } else { 0 },
            row: 2,
            outside: label.contains("outside"),
            color: if label.contains("black") {
                0x000000
            } else {
                0xFFFFFF
            },
            font: std::env::var("FONT").ok(),
            scale: if label.contains("big") { 1.65 } else { 1.0 },
        },
        frame: overlay,
    });
    output.set_enabled(true);
    let black = std::env::args().nth(3).as_deref() == Some("black");
    let start = Instant::now();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut last_print = Instant::now();
    while Instant::now() < end {
        // pts in 100 ns units, as the decoder gives them.
        let pts = start.elapsed().as_nanos() as u64 / 100;
        output.submit_cpu("a", &frame, pts, Some([0.0, 0.0, 1.0, 1.0]));
        let b_crop = (!black).then_some([0.0, 0.0, 0.5, 0.5]);
        output.submit_cpu("b", &frame, pts, b_crop);
        std::thread::sleep(Duration::from_millis(16));
        if last_print.elapsed() > Duration::from_secs(2) {
            last_print = Instant::now();
            match output.state() {
                OutputState::Sending {
                    name,
                    width,
                    height,
                    fps,
                } => {
                    println!("sending {name} {width}x{height} {fps:.1} fps")
                }
                s => println!("{s:?}"),
            }
        }
    }
}
