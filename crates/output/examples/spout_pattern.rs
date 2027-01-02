//! Sends a test pattern through the real compositor + Spout sender, and to the
//! browser source.
//!
//! ```text
//! cargo run -p crewcam-output --example spout_pattern -- [seconds] [rect|circle] [black]
//! ```
//!
//! `SPOUT_NAME` overrides the sender name, so it can run next to the app.
//! `FRAME` names a PNG laid over every slot; `LABEL` set to any of `center`,
//! `top`, `left`, `right`, `outside`, `black`, `big` and `thin` (e.g. `center,black`), `FONT` (a
//! family name) and `OUTLINE` (an RRGGBB colour) change where and how names are drawn.
//! `SLOT`, `NAME_PX` and `NAME_GAP` set the slot width, the text size and its
//! distance from the border in pixels, `ASPECT` its proportions (e.g. `16:9`). `LIGHT` (an RRGGBB colour) lights the
//! first slot, as when its broadcaster speaks; `LIGHT_ALL` set lights both.
//! `STYLE` is which lights (0 to 11, by commas), `EFFECT` a picture to show with
//! them, `MOTION` which movement (0 to 8).
//!
//! `VIDEO` names a picture to show instead of the colours, `NAMES` two names by a comma.
//!
//! Two slots, placed as the app would, show a 4-colour NV12 frame (red, green, blue, white quadrants);
//! the second slot crops only its top-left (red) quarter. With `black`, the
//! second slot has no face: it is filled black (the app's 「검은 화면」), or
//! with the image at `PICTURE` if set.

use crewcam_browser::{Stream, serve};
use crewcam_decode::{GpuDevice, Nv12};
use crewcam_layout::{
    Around, Aspect, LightStyle, LightStyles, Motion, NamePos, NameSide, NameWeight, SlotLayout,
    SlotShape, arrange, name_length,
};
use crewcam_output::{
    Faceless, Frame, LabelStyle, Layout, Light, Output, OutputState, Picture, SENDER_NAME, Shape,
    Slot,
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
    let video = std::env::var_os("VIDEO").map(|path| {
        let png = image::open(path).expect("VIDEO png").into_rgb8();
        image::imageops::resize(
            &png,
            w as u32,
            h as u32,
            image::imageops::FilterType::Triangle,
        )
    });
    let quadrant = |x: usize, y: usize| match &video {
        Some(v) => {
            let [r, g, b] = v.get_pixel(x as u32, y as u32).0.map(|c| c as f32 / 255.0);
            yuv(r, g, b)
        }
        None => colors[(y >= h / 2) as usize * 2 + (x >= w / 2) as usize],
    };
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
    let stream = Arc::new(Stream::new(gpu.clone()));
    if let Some(port) = serve(stream.clone()) {
        println!("http://127.0.0.1:{port}/");
    }
    let output = Output::start(gpu, &name, Some(stream));
    let label = std::env::var("LABEL").unwrap_or_default();
    let overlay = std::env::var_os("FRAME").map(|path| {
        let png = image::open(path).expect("FRAME png").into_rgba8();
        let (w, h) = png.dimensions();
        Frame::new(w, h, png.into_raw()).expect("frame")
    });
    let circle = std::env::args().nth(2).as_deref() == Some("circle");
    let has = |word| label.contains(word);
    let number = |key: &str, or: f32| {
        let v = std::env::var(key).ok();
        v.and_then(|v| v.parse().ok()).unwrap_or(or)
    };
    let hex = |key: &str| u32::from_str_radix(&std::env::var(key).ok()?, 16).ok();
    let picture = |path| {
        let png = image::open(path).expect("png").into_rgba8();
        let (w, h) = png.dimensions();
        Picture::new(w, h, png.into_raw()).expect("picture")
    };
    let styles = std::env::var("STYLE").unwrap_or("0".into());
    let styles: LightStyles = styles
        .split(',')
        .filter_map(|i| LightStyle::ALL.get(i.parse::<usize>().ok()?).copied())
        .collect::<Vec<_>>()
        .into();
    let place = SlotLayout {
        auto_size: false,
        slot_size: number("SLOT", 400.0),
        aspect: std::env::var("ASPECT")
            .ok()
            .and_then(|a| {
                let (w, h) = a.split_once(':')?;
                Some(Aspect {
                    w: w.parse().ok()?,
                    h: h.parse().ok()?,
                })
            })
            .unwrap_or(Aspect::SQUARE),
        shape: if circle {
            SlotShape::Circle
        } else {
            SlotShape::Rect
        },
        name_pos: match () {
            _ if has("left") => NamePos::Left,
            _ if has("right") => NamePos::Right,
            _ if has("top") => NamePos::Top,
            _ if has("center") => NamePos::Bottom,
            _ => NamePos::BottomLeft,
        },
        name_side: if has("outside") {
            NameSide::Outside
        } else {
            NameSide::Inside
        },
        name_px: number("NAME_PX", if has("big") { 48.0 } else { 24.0 }),
        name_x: number("NAME_X", 0.0),
        name_y: number("NAME_Y", 0.0),
        name_vertical: has("vertical"),
        ..SlotLayout::default()
    };
    let given = std::env::var("NAMES").unwrap_or_default();
    let names = match given.split_once(',') {
        Some((a, b)) => [a, b],
        None => ["김민교.", "아주아주 긴 방송인 이름 테스트"],
    };
    let around = Around {
        name_len: names
            .iter()
            .map(|n| name_length(n, place.name_px, place.name_vertical))
            .fold(0.0, f32::max),
        frame: overlay.as_ref().map(Frame::info),
    };
    let placed = arrange(&place, names.len(), &around);
    println!("{:?} {placed:?}", around.frame);
    output.set_layout(Layout {
        width: 1920,
        height: 1080,
        slots: ["a", "b"]
            .iter()
            .zip(names)
            .zip(&placed.slots)
            .map(|((source, name), s)| Slot {
                source: source.to_string(),
                video: s.video,
                frame: s.frame,
                name: s.name,
                label: Some(name.into()),
            })
            .collect(),
        // `circle` as the argument after seconds cuts slots round.
        shape: if circle { Shape::Circle } else { Shape::Rect },
        faceless: match std::env::var_os("PICTURE") {
            None => Faceless::Black,
            Some(path) => Faceless::Picture(picture(path)),
        },
        sharpen: 0.3,
        label: LabelStyle {
            vertical: place.name_vertical,
            color: if has("black") { 0x000000 } else { 0xFFFFFF },
            outline: hex("OUTLINE"),
            font: std::env::var("FONT").ok(),
            weight: match () {
                _ if has("thin") => NameWeight::Regular,
                _ => NameWeight::Bold,
            },
            size: place.name_px,
        },
        align: placed.align,
        frame: overlay,
        split: placed.split,
        light: hex("LIGHT").map(|color| Light { color, styles }),
        effects: std::env::var_os("EFFECT")
            .map(picture)
            .into_iter()
            .collect(),
        motion: Motion::ALL[number("MOTION", 0.0) as usize],
    });
    let lit = if std::env::var_os("LIGHT_ALL").is_some() {
        2
    } else {
        1
    };
    output.set_speaking(["a", "b"][..lit].iter().map(|s| s.to_string()).collect());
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
