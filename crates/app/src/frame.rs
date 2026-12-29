//! The custom frame: a PNG laid over every slot, stretched to fit it, and the
//! prompt that has an image AI draw one.
//!
//! The picked file is copied next to the saved state (`frames\`), so the
//! frame stays when the original is moved or deleted.

use crate::theme::Theme;
use crewcam_layout::{Around, FrameEdges, Side, SlotLayout, SlotShape, arrange};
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
    /// The same picture for the preview, each half the size of the one before:
    /// GPUI makes a mess of pictures drawn much smaller than they are.
    images: Vec<Arc<RenderImage>>,
    /// The canvas colour (light, dark) where the video must not show outside
    /// the border; laid between the two in the preview.
    pub covers: Option<[Arc<RenderImage>; 2]>,
    pub width: u32,
    pub height: u32,
    /// The middle is see-through, so faces show (see [`clear_middle`]).
    pub clear: bool,
}

impl LoadedFrame {
    pub fn cover(&self, dark: bool) -> Option<Arc<RenderImage>> {
        self.covers.as_ref().map(|c| c[dark as usize].clone())
    }

    /// The picture to draw `width` device pixels wide.
    pub fn image(&self, width: f32) -> Arc<RenderImage> {
        let halvings = (self.output.width() as f32 / width.max(1.0)).log2().floor();
        let i = (halvings.max(0.0) as usize).min(self.images.len() - 1);
        self.images[i].clone()
    }

    /// Everything drawn, to free it.
    pub fn images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.images
            .into_iter()
            .chain(self.covers.into_iter().flatten())
    }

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
    let output = crewcam_output::Frame::new(width, height, rgba.into_raw())
        .ok_or("그림 크기가 잘못됐어요")?;
    // GPUI wants BGRA; the output has cut the empty margins off by now.
    let picture = |w, h, bgra| {
        let buffer = image::RgbaImage::from_raw(w, h, bgra).ok_or("그림 크기가 잘못됐어요")?;
        Ok::<_, String>(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
    };
    let (mut w, mut h) = (output.width(), output.height());
    let mut bgra = output.rgba().to_vec();
    for p in bgra.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let mut images = vec![picture(w, h, bgra.clone())?];
    while w.min(h) >= 64 {
        (w, h, bgra) = halve(w, h, &bgra);
        images.push(picture(w, h, bgra.clone())?);
    }
    let covers = match output.mask() {
        None => None,
        Some(m) => {
            let cover = |theme: Theme| {
                let [_, r, g, b] = theme.canvas.to_be_bytes();
                let bgra = m.data.iter().flat_map(|&v| [b, g, r, 255 - v]).collect();
                picture(m.width, m.height, bgra)
            };
            Some([cover(Theme::LIGHT)?, cover(Theme::DARK)?])
        }
    };
    Ok(LoadedFrame {
        path,
        output,
        images,
        covers,
        width,
        height,
        clear,
    })
}

/// Half the size, each pixel the average of four, see-through ones counting
/// only for as much as they show.
fn halve(w: u32, h: u32, pixels: &[u8]) -> (u32, u32, Vec<u8>) {
    let (nw, nh) = (w / 2, h / 2);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let i = (((y * 2 + dy) * w + x * 2 + dx) * 4) as usize;
                let a = pixels[i + 3] as u32;
                for c in 0..3 {
                    sum[c] += pixels[i + c] as u32 * a;
                }
                sum[3] += a;
            }
            let a = sum[3].max(1);
            out.extend([
                (sum[0] / a) as u8,
                (sum[1] / a) as u8,
                (sum[2] / a) as u8,
                (sum[3] / 4) as u8,
            ]);
        }
    }
    (nw, nh, out)
}

/// Border thickness the prompt asks for, as a share of the canvas.
const BORDER: f32 = 0.05;

/// Slots narrower than this need simpler frames.
pub const SMALL: f32 = 200.0;

/// The rules every frame prompt carries, whatever the concept and settings.
pub const GUIDE_LINES: [&str; 6] = [
    "Output a PNG with a real transparent background (alpha channel), not a checkerboard pattern and not a white or black fill.",
    "One closed, unbroken border, about 4-6% of the canvas thick; ornaments grow inward from it and may reach about 15% into the corners. Nothing sticks out past the border's outer line.",
    "The video window is completely empty and transparent: no tint, no haze, no glow, no sparkles. A face fills it, so nothing hangs down into it from the top: no pendants, garlands or bows over the head.",
    "Seen straight on, flat: no perspective, no mockup, no background scene, no shadow or glow outside the border.",
    "No text, letters, numbers, logos, watermarks, people or faces anywhere.",
    "Crisp, clean edges that still read when the frame is shown small (about 300 px).",
];

/// An English prompt for an image AI (ChatGPT and the like) that draws a frame
/// in the style of `concept` (any language) for slots as `layout` has them:
/// their proportions with `count` broadcasts on air, shape, and where the
/// names (the widest `name_width`) go and how big they are.
pub fn prompt(concept: &str, layout: &SlotLayout, count: usize, name_width: f32) -> String {
    let side = layout.name_strip();
    // What the slots will be like with the frame asked for here: the plate as
    // big as the name needs, not as some picture has it.
    let mut edges = FrameEdges {
        left: BORDER,
        top: BORDER,
        right: BORDER,
        bottom: BORDER,
    };
    match side {
        Some(Side::Left) => edges.left = 0.11,
        Some(Side::Top) => edges.top = 0.11,
        Some(Side::Right) => edges.right = 0.11,
        Some(Side::Bottom) => edges.bottom = 0.11,
        None => {}
    }
    let around = Around {
        name_width,
        frame: Some(edges.into()),
    };
    let slot = arrange(layout, count.max(1), &around).slots[0];
    let (w, h) = (slot.card.w, slot.card.h);
    let circle = layout.shape == SlotShape::Circle;
    let pct = |part: f32, of: f32| (part / of * 100.0).round();

    let ratio = match (side, layout.aspect()) {
        (None, a) => format!("{}:{}", a.w, a.h),
        _ => format!("{:.2}:1", w / h),
    };
    let kind = match w / h {
        r if (r - 1.0).abs() < 0.02 => "square",
        r if r < 1.0 => "portrait",
        _ => "landscape",
    };
    let mut out = format!(
        "Create a decorative frame overlay for a livestream face-cam.\n\n\
         Canvas: width:height = {ratio} ({kind}), shown at about {w:.0}x{h:.0} px on stream. \
         Draw it large in this proportion; if that size is not available, use the closest one and still fill it edge to edge.\n\n\
         MOST IMPORTANT - edge to edge: "
    );
    out.push_str(match (circle, side) {
        (true, None) => {
            "the outer line of the ring touches the exact middle of all four canvas edges (0 px margin). \
             Only the four corners outside the ring stay transparent."
        }
        _ => {
            "the outer line of the border lies exactly on all four edges of the canvas: top, bottom, left and right, 0 px margin. \
             No transparent strip, padding, shadow or glow between the border and the canvas edge. Do not draw the frame smaller than the canvas."
        }
    });
    out.push_str("\n\nLayout:\n");
    let window = if circle { "circle" } else { "rectangle" };
    match side {
        None if circle => out.push_str(
            "- One circular ring border. Everything inside the ring is the video window: fully transparent.\n",
        ),
        None => out.push_str(
            "- One rectangular border along the canvas edges. Everything inside it is the video window: fully transparent.\n",
        ),
        Some(s) => {
            let (place, along, share) = match s {
                Side::Top => ("top", "height", pct(h - slot.video.h, h)),
                Side::Bottom => ("bottom", "height", pct(h - slot.video.h, h)),
                Side::Left => ("left", "width", pct(w - slot.video.w, w)),
                Side::Right => ("right", "width", pct(w - slot.video.w, w)),
            };
            let rest = match s {
                Side::Top => "bottom",
                Side::Bottom => "top",
                Side::Left => "right",
                Side::Right => "left",
            };
            let full = if s.is_vertical() { "width" } else { "height" };
            out.push_str(&format!(
                "- One card with a single border wrapped around the whole of it: the video window and the name plate together.\n\
                 - Video window: the {rest} {:.0}% of the {along}. A {window}, fully transparent.\n\
                 - Name plate: the {place} {share:.0}% of the {along}, across the full {full}. A solid, opaque bar that belongs to the frame.\n",
                100.0 - share
            ));
        }
    }
    if layout.names {
        let color = layout.name_color.0;
        let light = crewcam_output::luma(color) > 0.45;
        let (tone, contrast) = if light {
            ("light", "dark")
        } else {
            ("dark", "light")
        };
        let px = layout.name_px;
        let letters = pct(px, h).max(1.0);
        let (col, row) = layout.name_pos.grid();
        if side.is_some() {
            let at = match (side.is_some_and(Side::is_vertical), col) {
                (true, 0) => "left-aligned",
                (true, 2) => "right-aligned",
                _ => "centered",
            };
            out.push_str(&format!(
                "- The app writes the broadcaster's name on the plate later: {at}, letters about {px:.0} px tall ({letters:.0}% of the canvas height), color #{color:06X}. \
                 Leave the plate plain and empty there, in a {contrast} color that this {tone} text reads on; small ornaments only at its ends.\n"
            ));
        } else {
            let at = match (col, row) {
                (0, 0) => "top-left corner",
                (1, 0) => "top center",
                (2, 0) => "top-right corner",
                (0, 1) => "left side, halfway down,",
                (1, 1) => "center",
                (2, 1) => "right side, halfway down,",
                (0, _) => "bottom-left corner",
                (1, _) => "bottom center",
                _ => "bottom-right corner",
            };
            out.push_str(&format!(
                "- The app writes the broadcaster's name over the video later, at the {at} of the window: letters about {px:.0} px tall ({letters:.0}% of the canvas height), {gap:.0} px from the border. \
                 Keep ornaments small there so they do not touch it.\n",
                gap = layout.name_gap
            ));
        }
    }
    if w < SMALL {
        out.push_str(&format!(
            "- It is shown tiny, only {w:.0} px wide: use few, big, simple shapes with strong contrast. A plain border with one bold motif in two corners is enough. \
             No beads, thin ribbons, small stars or fine texture: they turn into noise.\n"
        ));
    }
    out.push_str("\nRules:\n");
    for line in GUIDE_LINES {
        out.push_str("- ");
        out.push_str(line);
        out.push('\n');
    }
    let concept = concept.trim();
    let concept = if concept.is_empty() {
        "[your concept]"
    } else {
        concept
    };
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

    fn slots(change: impl Fn(&mut SlotLayout)) -> SlotLayout {
        let mut l = SlotLayout {
            auto_size: false,
            slot_size: 300.0,
            ..SlotLayout::default()
        };
        change(&mut l);
        l
    }

    #[test]
    fn prompt_carries_the_slot_shape_and_concept() {
        let p = prompt("벚꽃, 파스텔 핑크", &slots(|_| ()), 3, 0.0);
        assert!(p.contains("1:1 (square)"));
        assert!(p.contains("rectangular border"));
        assert!(p.contains("lies exactly on all four edges"));
        assert!(p.ends_with("Concept: 벚꽃, 파스텔 핑크"));
        assert!(GUIDE_LINES.iter().all(|l| p.contains(l)));
        let wide = slots(|l| l.aspect = crewcam_layout::Aspect::SIXTEEN_NINE);
        let p = prompt("  ", &wide, 3, 0.0);
        assert!(p.contains("16:9 (landscape)"));
        assert!(p.ends_with("Concept: [your concept]"));
        let round = slots(|l| l.shape = SlotShape::Circle);
        assert!(prompt("", &round, 3, 0.0).contains("circular ring"));
    }

    #[test]
    fn prompt_follows_the_name_settings() {
        use crewcam_layout::{NameColor, NamePos, NameSide};
        let below = |px: f32, gap: f32| {
            slots(|l| {
                l.name_pos = NamePos::Bottom;
                l.name_side = NameSide::Outside;
                (l.name_px, l.name_gap) = (px, gap);
            })
        };
        let p = prompt("", &below(24.0, 12.0), 3, 0.0);
        // 31.2 + 24 px and two 15 px borders for the name: 22% of 385 px.
        assert!(p.contains("300x385 px") && p.contains("(portrait)"), "{p}");
        assert!(
            p.contains("Name plate: the bottom 22% of the height"),
            "{p}"
        );
        assert!(p.contains("about 24 px tall") && p.contains("#FFFFFF"));
        assert!(p.contains("in a dark color"));
        // Bigger letters or gaps make a taller plate.
        assert!(prompt("", &below(48.0, 12.0), 3, 0.0).contains("the bottom 28%"));
        assert_ne!(p, prompt("", &below(24.0, 20.0), 3, 0.0));
        // Small slots ask for a simpler picture.
        assert!(!p.contains("shown tiny"));
        let tiny = SlotLayout {
            slot_size: 120.0,
            ..below(18.0, 0.0)
        };
        assert!(prompt("", &tiny, 3, 0.0).contains("only 120 px wide"));

        let mut l = below(24.0, 12.0);
        l.name_pos = NamePos::Right;
        l.name_color = NameColor(0x101010);
        let p = prompt("", &l, 3, 100.0);
        assert!(p.contains("Name plate: the right") && p.contains("(landscape)"));
        assert!(p.contains("in a light color"));

        l.name_side = NameSide::Inside;
        let p = prompt("", &l, 3, 100.0);
        assert!(!p.contains("Name plate") && p.contains("right side, halfway down"));
        l.names = false;
        assert!(!prompt("", &l, 3, 100.0).contains("broadcaster's name"));
    }

    #[test]
    fn the_outside_is_covered_in_the_preview() {
        // A ring: its corners lie outside.
        let img = image::RgbaImage::from_fn(100, 100, |x, y| {
            let r = ((x as f32 - 49.5).powi(2) + (y as f32 - 49.5).powi(2)).sqrt();
            image::Rgba([9, 9, 9, if (40.0..50.0).contains(&r) { 255 } else { 0 }])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let f = decode(&out.into_inner(), PathBuf::from("ring.png")).unwrap();
        let [light, _] = f.covers.as_ref().unwrap();
        let px = light.as_bytes(0).unwrap();
        let [_, r, g, b] = Theme::LIGHT.canvas.to_be_bytes();
        assert_eq!(&px[..4], &[b, g, r, 255], "corner");
        assert_eq!(px[(50 * 100 + 50) * 4 + 3], 0, "middle");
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
        assert_eq!(&a.output.rgba()[..3], &[255, 0, 0]);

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
        // Drawn from the size next above what is asked for.
        let width = |w| f.image(w).size(0).width.0;
        assert_eq!(
            (width(3000.0), width(600.0), width(500.0)),
            (2048, 1024, 512)
        );
        assert_eq!(width(1.0), 128);
    }
}
