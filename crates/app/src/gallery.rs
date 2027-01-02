//! What slots can be dressed up with: pictures crewcam comes with and ones
//! the user brought, for frames and for when there is no face.
//!
//! Picked files are copied next to the saved state (`frames\`, `pictures\`),
//! so they stay when the original is moved or deleted.

use crewcam_art::{EffectPreset, Fit, files::File};
use gpui::RenderImage;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage, imageops::FilterType};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Bigger pictures are scaled down to this on their longer side: slots are
/// never taller than the 1080 px canvas, and mipmaps cover the rest.
const MAX_SIDE: u32 = 2048;
/// Longer side of the pictures to choose from, in device pixels.
pub const THUMB: u32 = 104;

/// The one chosen.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pick<P> {
    Preset(P),
    /// The copy crewcam keeps.
    Own(PathBuf),
}

/// What the loaded picture was made from: presets are drawn for the slots'
/// shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source<P> {
    Preset(P, (u32, u32), Fit),
    /// A preset that comes as a picture.
    File(File),
    Own(PathBuf),
}

/// A picture the user brought.
pub struct Own {
    pub path: PathBuf,
    pub thumb: Arc<RenderImage>,
}

/// The choice between presets `P` and the user's own, and the chosen one
/// ready to use, `L`.
pub struct Shelf<P, L> {
    pub pick: Option<Pick<P>>,
    pub loaded: Option<L>,
    /// What `loaded` was made from.
    pub source: Option<Source<P>>,
    pub loading: bool,
    /// In the order of the presets.
    pub thumbs: Vec<Arc<RenderImage>>,
    pub own: Vec<Own>,
    /// Why the last file could not be used.
    pub error: Option<String>,
}

impl<P: Copy + PartialEq, L> Shelf<P, L> {
    pub fn new(preset: Option<P>, own: Option<PathBuf>) -> Self {
        Self {
            pick: preset.map(Pick::Preset).or(own.map(Pick::Own)),
            loaded: None,
            source: None,
            loading: false,
            thumbs: Vec::new(),
            own: Vec::new(),
            error: None,
        }
    }

    pub fn preset(&self) -> Option<P> {
        match &self.pick {
            Some(Pick::Preset(p)) => Some(*p),
            _ => None,
        }
    }

    pub fn own_path(&self) -> Option<&PathBuf> {
        match &self.pick {
            Some(Pick::Own(path)) => Some(path),
            _ => None,
        }
    }
}

/// A picture for the preview, each step half the size of the one before:
/// GPUI makes a mess of pictures drawn much smaller than they are.
pub struct Steps(Vec<Arc<RenderImage>>);

impl Steps {
    pub fn new(mut w: u32, mut h: u32, rgba: &[u8]) -> Option<Self> {
        let mut bgra = swapped(rgba);
        let mut steps = vec![render_image(w, h, bgra.clone())?];
        while w.min(h) >= 64 {
            (w, h, bgra) = halve(w, h, &bgra);
            steps.push(render_image(w, h, bgra.clone())?);
        }
        Some(Self(steps))
    }

    /// The one to draw `width` device pixels wide.
    pub fn at(&self, width: f32) -> Arc<RenderImage> {
        let full = self.0[0].size(0).width.0 as f32;
        let halvings = (full / width.max(1.0)).log2().floor();
        let i = (halvings.max(0.0) as usize).min(self.0.len() - 1);
        self.0[i].clone()
    }

    /// All of them, to free them.
    pub fn into_images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.0.into_iter()
    }
}

/// A picture of the user's, or for slots without a face, ready for the output and the preview.
pub struct LoadedPicture {
    pub output: crewcam_output::Picture,
    pub steps: Steps,
}

impl LoadedPicture {
    pub fn new(w: u32, h: u32, rgba: Vec<u8>) -> Result<Self, String> {
        let steps = Steps::new(w, h, &rgba).ok_or(WRONG_SIZE)?;
        let output = crewcam_output::Picture::new(w, h, rgba).ok_or(WRONG_SIZE)?;
        Ok(Self { output, steps })
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        Self::of(open(path)?)
    }

    pub fn of(image: RgbaImage) -> Result<Self, String> {
        let (w, h) = image.dimensions();
        Self::new(w, h, image.into_raw())
    }
}

/// A picture of an effect.
pub fn load_effect(from: &Pick<EffectPreset>) -> Result<LoadedPicture, String> {
    let image = match from {
        Pick::Preset(e) => decode(e.file().bytes)?,
        Pick::Own(path) => {
            let mut image = open(path)?;
            out_of_black(&mut image);
            image
        }
    };
    let (w, h) = image.dimensions();
    LoadedPicture::new(w, h, image.into_raw())
}

/// Image AIs often draw light on black instead of on nothing: makes a picture
/// without any see-through pixels and with black all along its edge as
/// see-through as it is dark.
pub fn out_of_black(image: &mut RgbaImage) {
    let (w, h) = image.dimensions();
    let black = |x: u32, y: u32| image.get_pixel(x, y).0[..3].iter().all(|&c| c < 40);
    let edge = (0..w)
        .flat_map(|x| [(x, 0), (x, h - 1)])
        .chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
    let dark = edge.filter(|&(x, y)| black(x, y)).count();
    let opaque = image.pixels().all(|p| p.0[3] > 250);
    if !opaque || dark * 10 < (w + h) as usize * 2 * 9 {
        return;
    }
    for p in image.pixels_mut() {
        let [r, g, b, _] = p.0;
        let light = r.max(g).max(b);
        // What black is not quite black counts as black.
        let a = (light.saturating_sub(12) as u32 * 255 / 243) as u8;
        let full = |c: u8| (c as u32 * 255 / light.max(1) as u32).min(255) as u8;
        p.0 = [full(r), full(g), full(b), a];
    }
}

pub const WRONG_SIZE: &str = "쓸 수 없는 그림 크기";

/// GPUI wants BGRA bytes.
fn swapped(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    for p in bgra.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    bgra
}

pub fn render_image(w: u32, h: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// `w`×`h` RGBA pixels as something to choose from.
pub fn thumb(w: u32, h: u32, rgba: &[u8]) -> Option<Arc<RenderImage>> {
    render_image(w, h, swapped(rgba))
}

/// The same of a picture crewcam comes with.
pub fn file_thumb(file: File) -> Option<Arc<RenderImage>> {
    let image = decode(file.bytes).ok()?;
    let (w, h) = image.dimensions();
    // What fills a slot fills its tile too.
    let image = match image.pixels().all(|p| p.0[3] == 255) {
        true => {
            let s = w.min(h);
            image::imageops::crop_imm(&image, (w - s) / 2, (h - s) / 2, s, s).to_image()
        }
        false => image,
    };
    let image = fit(image, THUMB);
    thumb(image.width(), image.height(), image.as_raw())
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

/// Scaled down to `side` on the longer side, if it is bigger.
fn fit(image: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w.max(h) <= side {
        return image;
    }
    let s = side as f32 / w.max(h) as f32;
    let scaled = |v: u32| ((v as f32 * s).round() as u32).max(1);
    image::imageops::resize(&image, scaled(w), scaled(h), FilterType::Triangle)
}

/// Decodes a picture file, the right way up.
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    let read = |bytes| -> image::ImageResult<DynamicImage> {
        let reader = ImageReader::new(io::Cursor::new(bytes)).with_guessed_format()?;
        let mut decoder = reader.into_decoder()?;
        let turned = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(turned);
        Ok(image)
    };
    let image = read(bytes).map_err(|e| format!("그림 읽기 실패: {e}"))?;
    Ok(fit(image.into_rgba8(), MAX_SIDE))
}

pub fn open(path: &Path) -> Result<RgbaImage, String> {
    decode(&fs::read(path).map_err(|e| format!("파일 열기 실패: {e}"))?)
}

/// Everything kept in `dir` that can be read, oldest first, each `prepare`d
/// as it is for use.
pub fn list(dir: &Path, prepare: fn(&mut RgbaImage)) -> Vec<Own> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, e.path()))
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|(_, path)| {
            let mut image = fit(open(&path).ok()?, THUMB);
            prepare(&mut image);
            let (w, h) = image.dimensions();
            let thumb = thumb(w, h, image.as_raw())?;
            Some(Own { path, thumb })
        })
        .collect()
}

/// Copies the picture at `src` into `dir` and says where to. `check` turns
/// it down before that. One that is there already is not copied again, and
/// another one of the same name stays.
pub fn add(
    src: &Path,
    dir: &Path,
    types: &[&str],
    check: impl Fn(RgbaImage) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase());
    if !ext.is_some_and(|e| types.contains(&e.as_str())) {
        let types = types.join("·").to_uppercase();
        return Err(format!("{types} 파일만 가능"));
    }
    let bytes = fs::read(src).map_err(|e| format!("파일 열기 실패: {e}"))?;
    check(decode(&bytes)?)?;
    let name = |part: Option<&std::ffi::OsStr>| {
        part.map(|n| n.to_string_lossy().into_owned())
            .ok_or("파일 이름 없음")
    };
    let (stem, ext) = (name(src.file_stem())?, name(src.extension())?);
    let save = |e: io::Error| format!("그림 저장 실패: {e}");
    fs::create_dir_all(dir).map_err(save)?;
    for n in 1.. {
        let dest = dir.join(match n {
            1 => format!("{stem}.{ext}"),
            _ => format!("{stem} ({n}).{ext}"),
        });
        match fs::read(&dest) {
            Ok(there) if there == bytes => return Ok(dest),
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::write(&dest, &bytes).map_err(save)?;
                return Ok(dest);
            }
            Err(e) => return Err(save(e)),
        }
    }
    unreachable!("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba(color));
        let mut out = io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crewcam-gallery-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn added_pictures_are_copied_and_kept_side_by_side() {
        let root = temp("add");
        let kept = root.join("kept");
        let any = |_| Ok(());
        let src = |dir: &str, color| {
            let dir = root.join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("a.PNG"), png(4, 2, color)).unwrap();
            dir.join("a.PNG")
        };
        let (red, blue) = (src("1", [255, 0, 0, 255]), src("2", [0, 0, 255, 255]));
        let first = add(&red, &kept, &["png"], any).unwrap();
        assert_eq!(first, kept.join("a.PNG"));
        let second = add(&blue, &kept, &["png"], any).unwrap();
        assert_eq!(second, kept.join("a (2).PNG"));
        // The same picture again is the one already there.
        assert_eq!(add(&blue, &kept, &["png"], any).unwrap(), second);
        assert_eq!(add(&first, &kept, &["png"], any).unwrap(), first);

        let paths: Vec<_> = list(&kept, |_| ()).into_iter().map(|o| o.path).collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&first) && paths.contains(&second));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn what_cannot_be_used_is_not_kept() {
        let root = temp("refuse");
        let kept = root.join("kept");
        fs::write(root.join("x.gif"), b"nope").unwrap();
        fs::write(root.join("fake.png"), b"nope").unwrap();
        fs::write(root.join("ok.png"), png(3, 3, [0; 4])).unwrap();
        let any = |_| Ok(());
        let e = add(&root.join("x.gif"), &kept, &["png", "jpg"], any).unwrap_err();
        assert!(e.contains("PNG·JPG"), "{e}");
        assert!(add(&root.join("fake.png"), &kept, &["png"], any).is_err());
        let no = |_| Err("no".to_string());
        assert!(add(&root.join("ok.png"), &kept, &["png"], no).is_err());
        assert!(!kept.exists());
        assert!(list(&kept, |_| ()).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn big_pictures_are_scaled_down_and_drawn_from_the_next_size_up() {
        let image = decode(&png(4096, 1024, [255, 0, 0, 128])).unwrap();
        assert_eq!(image.dimensions(), (2048, 512));
        let steps = Steps::new(2048, 512, image.as_raw()).unwrap();
        let width = |w| steps.at(w).size(0).width.0;
        assert_eq!(
            (width(3000.0), width(600.0), width(500.0)),
            (2048, 1024, 512)
        );
        assert_eq!(width(1.0), 128);
    }

    #[test]
    fn light_on_black_becomes_light_on_nothing() {
        let mut img = RgbaImage::from_pixel(40, 40, image::Rgba([3, 2, 4, 255]));
        img.put_pixel(20, 20, image::Rgba([200, 100, 0, 255]));
        let mut lit = img.clone();
        out_of_black(&mut lit);
        assert_eq!(lit.get_pixel(5, 5).0[3], 0);
        let p = lit.get_pixel(20, 20).0;
        assert!(
            p[0] == 255 && p[1] == 127 && (190..205).contains(&p[3]),
            "{p:?}"
        );
        // Anything else stays as it is.
        img.put_pixel(1, 1, image::Rgba([0, 0, 0, 0]));
        let same = img.clone();
        out_of_black(&mut img);
        assert_eq!(img, same);
        let mut photo = RgbaImage::from_pixel(40, 40, image::Rgba([90, 80, 70, 255]));
        out_of_black(&mut photo);
        assert_eq!(photo.get_pixel(0, 0).0, [90, 80, 70, 255]);
    }

    #[test]
    fn a_saved_preset_goes_before_a_file() {
        let shelf =
            |preset, own: Option<&str>| Shelf::<u8, ()>::new(preset, own.map(PathBuf::from)).pick;
        assert_eq!(shelf(None, None), None);
        assert_eq!(shelf(None, Some("a")), Some(Pick::Own("a".into())));
        assert_eq!(shelf(Some(3), Some("a")), Some(Pick::Preset(3)));
    }
}
