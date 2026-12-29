//! The custom frame: a PNG laid over every slot, stretched to fit it.
//!
//! The picked file is copied next to the saved state (`frames\`), so the
//! frame stays when the original is moved or deleted.

use gpui::RenderImage;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Bigger pictures are scaled down to this on their longer side: slots are
/// never taller than the 1080 px canvas, and mipmaps cover the rest.
const MAX_SIDE: u32 = 2048;

/// A decoded frame, ready for the output and the preview.
pub struct LoadedFrame {
    /// The copy crewcam keeps.
    pub path: PathBuf,
    pub output: crewcam_output::Frame,
    /// The same picture for the preview (BGRA, as GPUI wants).
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    /// The middle is see-through, so faces show (see [`clear_middle`]).
    pub clear: bool,
}

impl LoadedFrame {
    /// File name to show.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Where kept frames go, next to the saved state.
pub fn dir() -> Option<PathBuf> {
    crate::state::dir().map(|d| d.join("frames"))
}

/// Decodes the PNG at `path`.
pub fn load(path: &Path) -> Result<LoadedFrame, String> {
    let bytes = fs::read(path).map_err(|e| format!("파일을 열지 못했어요: {e}"))?;
    decode(&bytes, path.to_path_buf())
}

/// Checks that `src` is a PNG, copies it into `dir` (replacing any frame
/// kept there before) and decodes it.
pub fn import(src: &Path, dir: &Path) -> Result<LoadedFrame, String> {
    let is_png = src
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if !is_png {
        return Err("PNG 파일만 쓸 수 있어요".into());
    }
    let bytes = fs::read(src).map_err(|e| format!("파일을 열지 못했어요: {e}"))?;
    let name = src.file_name().ok_or("파일 이름이 없어요")?;
    let dest = dir.join(name);
    // Decode first: a broken file must not replace the frame in use.
    let frame = decode(&bytes, dest.clone())?;
    let save = |e: std::io::Error| format!("프레임을 저장하지 못했어요: {e}");
    fs::create_dir_all(dir).map_err(save)?;
    if !same_file(src, &dest) {
        let tmp = dir.join(".importing");
        fs::write(&tmp, &bytes).map_err(save)?;
        fs::rename(&tmp, &dest).map_err(save)?;
    }
    remove_others(dir, &dest);
    Ok(frame)
}

/// Deletes every kept frame.
pub fn remove_all(dir: &Path) {
    remove_others(dir, Path::new(""));
}

fn remove_others(dir: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && !same_file(&path, keep) {
            let _ = fs::remove_file(path);
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn decode(bytes: &[u8], path: PathBuf) -> Result<LoadedFrame, String> {
    let mut rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| format!("PNG를 읽지 못했어요: {e}"))?
        .into_rgba8();
    let (w, h) = rgba.dimensions();
    if w.max(h) > MAX_SIDE {
        let s = MAX_SIDE as f32 / w.max(h) as f32;
        let (nw, nh) = (
            ((w as f32 * s).round() as u32).max(1),
            ((h as f32 * s).round() as u32).max(1),
        );
        rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
    }
    let (width, height) = rgba.dimensions();
    let clear = clear_middle(rgba.as_raw(), width, height);
    let mut bgra = rgba.clone();
    for p in bgra.pixels_mut() {
        p.0.swap(0, 2);
    }
    let output = crewcam_output::Frame::new(width, height, rgba.into_raw())
        .ok_or("그림 크기가 잘못됐어요")?;
    Ok(LoadedFrame {
        path,
        output,
        image: Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])),
        width,
        height,
        clear,
    })
}

/// The rules every frame prompt carries, whatever the concept.
pub const GUIDE_LINES: [&str; 6] = [
    "Output a PNG with a real transparent background (alpha channel), not a checkerboard pattern and not a white or black fill.",
    "It is a border only: the whole center stays fully transparent so the face-cam video shows through.",
    "Keep the border inside the outer 10-15% of each side; small accents may reach a little further into the corners.",
    "The design fills the canvas edge to edge, seen straight on: no perspective, no mockup, no background scene.",
    "No text, letters, logos, watermarks, people or faces.",
    "Crisp, clean edges that still read when the frame is shown small (about 300 px).",
];

/// An English prompt for an image AI (ChatGPT and the like) that draws a
/// frame for slots of `aspect` (w, h), round ones if `circle`, in the style
/// of `concept` (any language).
pub fn prompt(concept: &str, aspect: (u32, u32), circle: bool) -> String {
    let (w, h) = aspect;
    let ratio = if w == h {
        format!("{w}:{h} (square)")
    } else {
        format!("{w}:{h}")
    };
    let shape = if circle {
        "a circular ring border that touches the canvas edges; the four corners outside the ring may hold small decorations"
    } else {
        "a rectangular border that follows the canvas edges"
    };
    let concept = concept.trim();
    let concept = if concept.is_empty() {
        "[your concept]"
    } else {
        concept
    };
    let mut out = format!(
        "Create a decorative frame overlay for a livestream face-cam.\n\nCanvas: aspect ratio {ratio}.\nShape: {shape}.\n\nRules:\n"
    );
    for line in GUIDE_LINES {
        out.push_str("- ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("\nUse the concept below for the style, colors and motifs (it may be written in Korean).\n\nConcept: ");
    out.push_str(concept);
    out
}

/// Whether most of the middle of `rgba` (straight alpha, `w`×`h`) is see-through,
/// as a frame's should be.
pub fn clear_middle(rgba: &[u8], w: u32, h: u32) -> bool {
    let (x0, x1, y0, y1) = (w / 4, w * 3 / 4, h / 4, h * 3 / 4);
    let (mut clear, mut all) = (0u64, 0u64);
    for y in (y0..y1).step_by(4) {
        for x in (x0..x1).step_by(4) {
            let a = rgba[((y * w + x) * 4 + 3) as usize];
            all += 1;
            clear += (a < 128) as u64;
        }
    }
    all > 0 && clear * 10 >= all * 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_carries_the_slot_shape_and_concept() {
        let p = prompt("벚꽃, 파스텔 핑크", (1, 1), false);
        assert!(p.contains("1:1 (square)"));
        assert!(p.contains("rectangular border"));
        assert!(p.ends_with("Concept: 벚꽃, 파스텔 핑크"));
        let p = prompt("  ", (16, 9), true);
        assert!(p.contains("16:9"));
        assert!(p.contains("circular ring"));
        assert!(p.ends_with("Concept: [your concept]"));
        assert!(GUIDE_LINES.iter().all(|l| p.contains(l)));
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 128]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crewcam-frame-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn import_copies_the_png_and_replaces_the_old_one() {
        let root = temp("import");
        let (src, kept) = (root.join("src"), root.join("frames"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.png"), png(4, 2)).unwrap();
        fs::write(src.join("b.PNG"), png(3, 3)).unwrap();

        let a = import(&src.join("a.png"), &kept).unwrap();
        assert_eq!((a.width, a.height), (4, 2));
        assert_eq!(a.path, kept.join("a.png"));
        assert_eq!(&a.output.rgba()[..4], &[255, 0, 0, 128]);

        let b = import(&src.join("b.PNG"), &kept).unwrap();
        assert_eq!(b.name(), "b.PNG");
        assert!(kept.join("b.PNG").is_file());
        assert!(!kept.join("a.png").exists(), "old frame removed");
        // Picking the kept copy itself works too.
        assert!(import(&kept.join("b.PNG"), &kept).is_ok());
        assert!(kept.join("b.PNG").is_file());

        remove_all(&kept);
        assert!(!kept.join("b.PNG").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn import_refuses_what_is_not_a_png() {
        let root = temp("refuse");
        fs::write(root.join("x.jpg"), b"nope").unwrap();
        fs::write(root.join("fake.png"), b"nope").unwrap();
        assert!(import(&root.join("x.jpg"), &root.join("frames")).is_err());
        assert!(import(&root.join("fake.png"), &root.join("frames")).is_err());
        assert!(!root.join("frames").join("fake.png").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn frames_must_be_clear_in_the_middle() {
        let (w, h) = (40u32, 40u32);
        let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 0]));
        for (x, y, p) in img.enumerate_pixels_mut() {
            if x < 4 || y < 4 || x >= w - 4 || y >= h - 4 {
                *p = image::Rgba([255, 255, 255, 255]);
            }
        }
        assert!(clear_middle(img.as_raw(), w, h));
        let solid = image::RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, 255]));
        assert!(!clear_middle(solid.as_raw(), w, h));
    }

    #[test]
    fn big_frames_are_scaled_down() {
        let f = decode(&png(4096, 1024), PathBuf::from("big.png")).unwrap();
        assert_eq!((f.width, f.height), (2048, 512));
    }
}
