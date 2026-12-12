//! Runs the real-face and anime-face detectors on a picture, placed in the
//! lower right of a 1920×1080 frame as a VTuber avatar sits on a stream, then
//! scaled to `DETECT_WIDTH` as crewcam does.
//!
//! ```text
//! cargo run -p crewcam-face --example image_faces -- <picture.png> [avatar_height] [out.png]
//! ```
//!
//! Prints the faces each detector finds and saves the frame with real faces
//! boxed in green and anime faces in magenta.

use crewcam_face::{DETECT_WIDTH, FaceDetector, FaceKind, Image};
use image::{Rgba, RgbaImage, imageops};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .expect("usage: image_faces <picture.png> [height] [out.png]");
    let height: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(540);
    let out = args.get(2).cloned().unwrap_or_else(|| "faces.png".into());

    let pic = image::open(path).expect("open picture").to_rgba8();
    let width = pic.width() * height / pic.height().max(1);
    let pic = imageops::resize(&pic, width, height, imageops::FilterType::Triangle);
    let mut frame = RgbaImage::from_pixel(1920, 1080, Rgba([40, 44, 52, 255]));
    let (x0, y0) = (1920 - width.min(1920) - 40, 1080 - height.min(1080));
    imageops::overlay(&mut frame, &pic, x0 as i64, y0 as i64);

    let small = imageops::resize(
        &frame,
        DETECT_WIDTH,
        DETECT_WIDTH * 1080 / 1920,
        imageops::FilterType::Triangle,
    );
    let mut bgra = small.into_raw();
    bgra.chunks_mut(4).for_each(|p| p.swap(0, 2));
    let image = Image {
        width: DETECT_WIDTH,
        height: DETECT_WIDTH * 1080 / 1920,
        bgra,
    };

    let mut detector = FaceDetector::new().expect("detector");
    // Load both models first so the timings below are detection only.
    detector
        .detect_kind(&image, FaceKind::Both)
        .expect("warm up");
    for (kind, color) in [
        (FaceKind::Human, Rgba([0, 220, 0, 255])),
        (FaceKind::Anime, Rgba([255, 0, 255, 255])),
    ] {
        let t = std::time::Instant::now();
        let faces = detector.detect_kind(&image, kind).expect("detect");
        println!("{kind:?}: {} face(s) in {:?}", faces.len(), t.elapsed());
        for f in &faces {
            let r = f.rect;
            println!(
                "  x {:.3} y {:.3} w {:.3} h {:.3} score {:.2}",
                r.x, r.y, r.w, r.h, f.score
            );
            let (x, y) = ((r.x * 1920.0) as u32, (r.y * 1080.0) as u32);
            let (w, h) = ((r.w * 1920.0) as u32, (r.h * 1080.0) as u32);
            for i in 0..w {
                for t in 0..3 {
                    frame.put_pixel((x + i).min(1919), (y + t).min(1079), color);
                    frame.put_pixel((x + i).min(1919), (y + h - t).min(1079), color);
                }
            }
            for j in 0..h {
                for t in 0..3 {
                    frame.put_pixel((x + t).min(1919), (y + j).min(1079), color);
                    frame.put_pixel((x + w - t).min(1919), (y + j).min(1079), color);
                }
            }
        }
    }
    frame.save(&out).expect("save");
    println!("saved {out}");
}
