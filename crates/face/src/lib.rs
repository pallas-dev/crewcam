//! Face detection and face-following crops for crewcam.
//!
//! - [`FaceDetector`] finds faces in a small BGRA frame. On Windows it runs
//!   the YuNet CNN (OpenCV Zoo, MIT, 230 KB, embedded) on WinML, the ONNX
//!   runtime built into Windows, and falls back to the built-in
//!   `Windows.Media.FaceAnalysis.FaceDetector` if WinML is unavailable.
//!   Either way there is no runtime DLL or model download to ship.
//!   [`FaceKind::Anime`] adds an anime-style face model (deepghs, MIT, YOLOv8
//!   family) for VTuber avatars, loaded the first time it is asked for.
//! - [`Tracker`] turns noisy, occasional detections into a steady crop
//!   rectangle that keeps one person framed head-and-shoulders.

#[cfg(windows)]
mod anime;
#[cfg(windows)]
mod detect;
mod scene;
mod sort;
mod track;
#[cfg(windows)]
mod winml;
#[cfg(windows)]
mod yunet;

pub use scene::{Change, SceneWatch};
pub use sort::{Sort, Sorter, close_up};
use thiserror::Error;
pub use track::{Framing, Ignore, Seen, Tracker};

/// Axis-aligned rectangle in normalized frame coordinates (0..1 on both axes).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const FULL: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// This in the coordinates of `area`.
    pub fn within(&self, area: &Rect) -> Rect {
        Rect {
            x: (self.x - area.x) / area.w,
            y: (self.y - area.y) / area.h,
            w: self.w / area.w,
            h: self.h / area.h,
        }
    }

    /// Intersection over union.
    pub fn iou(&self, o: &Rect) -> f32 {
        let iw = ((self.x + self.w).min(o.x + o.w) - self.x.max(o.x)).max(0.0);
        let ih = ((self.y + self.h).min(o.y + o.h) - self.y.max(o.y)).max(0.0);
        let inter = iw * ih;
        let union = self.area() + o.area() - inter;
        if union > 0.0 { inter / union } else { 0.0 }
    }
}

/// A detected face, in normalized frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub rect: Rect,
    pub score: f32,
    /// Eyes, nose tip and mouth corners (YuNet order), if the detector
    /// gives them.
    pub landmarks: Option<[[f32; 2]; 5]>,
}

/// Non-maximum suppression: keeps the best-scoring item of each group of
/// overlapping boxes.
pub(crate) fn nms<T>(
    mut boxes: Vec<(T, f32)>,
    rect: impl Fn(&T) -> Rect,
    max_iou: f32,
) -> Vec<(T, f32)> {
    boxes.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<(T, f32)> = Vec::new();
    for b in boxes {
        if kept.iter().all(|k| rect(&k.0).iou(&rect(&b.0)) <= max_iou) {
            kept.push(b);
        }
    }
    kept
}

/// BGRA image, rows tightly packed.
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}×{})", self.width, self.height)
    }
}

#[derive(Debug, Error)]
pub enum FaceError {
    #[error("얼굴 감지를 쓸 수 없어요: {0}")]
    Init(String),
    #[error("얼굴 감지 오류: {0}")]
    Detect(String),
    #[error("이 PC에서는 얼굴 감지를 지원하지 않아요")]
    Unsupported,
}

#[cfg(windows)]
enum Backend {
    YuNet(yunet::YuNet),
    Windows(detect::WinDetector),
}

/// Which kind of faces to look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FaceKind {
    /// Real people (YuNet).
    #[default]
    Human,
    /// Anime-style faces such as VTuber avatars.
    Anime,
    /// Both, for streams that mix the two.
    Both,
}

/// Where to look for one kind of faces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scan {
    No,
    /// Only around this place (normalized), to keep up with a face known to
    /// be there: takes a fraction of the time.
    Near(Rect),
    Everywhere,
}

/// One face as each model saw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// By the model for real faces, and by the one for drawn ones.
    pub human: Option<Face>,
    pub drawn: Option<Face>,
}

impl Found {
    /// The box that fits best, for a face of this sort: the models draw them
    /// differently, and going back and forth would make the crop jump.
    pub fn rect(&self, sort: Option<Sort>) -> Rect {
        let (first, second) = match sort {
            Some(Sort::Virtual) => (self.drawn, self.human),
            _ => (self.human, self.drawn),
        };
        first.or(second).map(|f| f.rect).unwrap_or_default()
    }
}

/// Puts together what each model found.
fn pair(human: Vec<Face>, mut drawn: Vec<Face>) -> Vec<Found> {
    let mut found: Vec<Found> = human
        .into_iter()
        .map(|h| {
            let same = (0..drawn.len())
                .map(|i| (i, drawn[i].rect.iou(&h.rect)))
                .filter(|(_, iou)| *iou >= 0.3)
                .max_by(|a, b| a.1.total_cmp(&b.1));
            Found {
                human: Some(h),
                drawn: same.map(|(i, _)| drawn.swap_remove(i)),
            }
        })
        .collect();
    found.extend(drawn.into_iter().map(|d| Found {
        human: None,
        drawn: Some(d),
    }));
    found
}

/// The part of `image` around `at`, big enough for the face there to move.
/// Sides are what the model takes (multiples of 32) where the image allows.
fn around(image: &Image, at: Rect) -> (Image, Rect) {
    let (w, h) = (image.width as f32, image.height as f32);
    let side = ((at.w * w).max(at.h * h) * 3.0).max(128.0) as u32;
    let side = side.div_ceil(32) * 32;
    let (cw, ch) = (side.min(image.width), side.min(image.height));
    let (cx, cy) = at.center();
    let from = |c: f32, all: u32, part: u32| {
        ((c * all as f32 - part as f32 / 2.0).max(0.0) as u32).min(all - part)
    };
    let (x, y) = (from(cx, image.width, cw), from(cy, image.height, ch));
    let mut bgra = Vec::with_capacity((cw * ch * 4) as usize);
    for row in y..y + ch {
        let i = ((row * image.width + x) * 4) as usize;
        bgra.extend_from_slice(&image.bgra[i..i + (cw * 4) as usize]);
    }
    let area = Rect {
        x: x as f32 / w,
        y: y as f32 / h,
        w: cw as f32 / w,
        h: ch as f32 / h,
    };
    let image = Image {
        width: cw,
        height: ch,
        bgra,
    };
    (image, area)
}

/// Finds faces in video frames.
pub struct FaceDetector {
    #[cfg(windows)]
    backend: Backend,
    /// The anime model, loaded the first time it is asked for.
    #[cfg(windows)]
    anime: Option<Result<anime::AnimeFaces, String>>,
}

/// Detection width that works well with [`FaceDetector`]: webcam faces in a
/// 1080p game stream are still 20+ px tall at this size.
pub const DETECT_WIDTH: u32 = 640;

impl FaceDetector {
    pub fn new() -> Result<Self, FaceError> {
        #[cfg(windows)]
        {
            let backend = match yunet::YuNet::new(0.6) {
                Ok(y) => Backend::YuNet(y),
                Err(_) => Backend::Windows(detect::WinDetector::new(16)?),
            };
            Ok(Self {
                backend,
                anime: None,
            })
        }
        #[cfg(not(windows))]
        {
            Err(FaceError::Unsupported)
        }
    }

    /// Which detector is in use, for display.
    pub fn backend_name(&self) -> &'static str {
        #[cfg(windows)]
        {
            match self.backend {
                Backend::YuNet(_) => "YuNet (WinML)",
                Backend::Windows(_) => "Windows FaceDetector",
            }
        }
        #[cfg(not(windows))]
        {
            "none"
        }
    }

    /// Face boxes in `image`, in normalized coordinates, largest first.
    pub fn detect(&mut self, image: &Image) -> Result<Vec<Rect>, FaceError> {
        Ok(self
            .detect_faces(image)?
            .into_iter()
            .map(|f| f.rect)
            .collect())
    }

    /// Faces of `kind` in `image`, largest first. Anime faces come without
    /// landmarks.
    pub fn detect_kind(&mut self, image: &Image, kind: FaceKind) -> Result<Vec<Face>, FaceError> {
        let (human, drawn) = match kind {
            FaceKind::Human => (Scan::Everywhere, Scan::No),
            FaceKind::Anime => (Scan::No, Scan::Everywhere),
            FaceKind::Both => (Scan::Everywhere, Scan::Everywhere),
        };
        let found = self.find(image, human, drawn)?;
        let mut faces: Vec<Face> = found.iter().filter_map(|f| f.human.or(f.drawn)).collect();
        faces.sort_by(|a, b| b.rect.area().total_cmp(&a.rect.area()));
        Ok(faces)
    }

    /// Looks for faces with the model for real ones where `human` says, and
    /// with the anime model where `drawn` does. If the latter cannot load, its error is
    /// returned when it was all that was asked for.
    pub fn find(
        &mut self,
        image: &Image,
        human: Scan,
        drawn: Scan,
    ) -> Result<Vec<Found>, FaceError> {
        let real = self.scan(image, human, Self::detect_faces)?;
        let drawn = self.scan(image, drawn, Self::detect_drawn);
        match drawn {
            Err(e) if human == Scan::No => Err(e),
            drawn => Ok(pair(real, drawn.unwrap_or_default())),
        }
    }

    fn scan(
        &mut self,
        image: &Image,
        scan: Scan,
        detect: fn(&mut Self, &Image) -> Result<Vec<Face>, FaceError>,
    ) -> Result<Vec<Face>, FaceError> {
        let at = match scan {
            Scan::No => return Ok(Vec::new()),
            Scan::Everywhere => return detect(self, image),
            Scan::Near(at) => at,
        };
        let (part, area) = around(image, at);
        let place = |x: f32, y: f32| [area.x + x * area.w, area.y + y * area.h];
        let mut faces = detect(self, &part)?;
        for f in &mut faces {
            let [x, y] = place(f.rect.x, f.rect.y);
            f.rect = Rect {
                x,
                y,
                w: f.rect.w * area.w,
                h: f.rect.h * area.h,
            };
            f.landmarks = f.landmarks.map(|l| l.map(|[x, y]| place(x, y)));
        }
        Ok(faces)
    }

    fn detect_drawn(&mut self, image: &Image) -> Result<Vec<Face>, FaceError> {
        #[cfg(windows)]
        {
            let anime = self
                .anime
                .get_or_insert_with(|| anime::AnimeFaces::new().map_err(|e| e.to_string()));
            match anime {
                Ok(a) => a.detect(image),
                Err(e) => Err(FaceError::Init(e.clone())),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = image;
            Err(FaceError::Unsupported)
        }
    }

    /// Whether real and drawn faces can be told apart.
    pub fn can_judge(&mut self) -> bool {
        #[cfg(windows)]
        {
            let anime = self
                .anime
                .get_or_insert_with(|| anime::AnimeFaces::new().map_err(|e| e.to_string()));
            matches!(self.backend, Backend::YuNet(_)) && anime.is_ok()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Judges `face` by `image`, which shows `area` of the frame (see
    /// [`close_up`]): above 0 for a drawn face, below for a real one; `None`
    /// when it is no face after all.
    pub fn judge(
        &mut self,
        image: &Image,
        area: &Rect,
        face: &Rect,
    ) -> Result<Option<f32>, FaceError> {
        let image = sort::resize(image);
        let human = self.detect_faces(&image)?;
        let drawn = self.detect_drawn(&image)?;
        let at = face.within(area);
        Ok(sort::judge(&image, &at, &human, &drawn))
    }

    /// Faces in `image` with landmarks when available, largest first.
    pub fn detect_faces(&mut self, image: &Image) -> Result<Vec<Face>, FaceError> {
        #[cfg(windows)]
        {
            let mut faces = match &mut self.backend {
                Backend::YuNet(y) => y.detect(image)?,
                Backend::Windows(d) => d
                    .detect(image)?
                    .into_iter()
                    .map(|rect| Face {
                        rect,
                        score: 1.0,
                        landmarks: None,
                    })
                    .collect(),
            };
            faces.sort_by(|a, b| b.rect.area().total_cmp(&a.rect.area()));
            Ok(faces)
        }
        #[cfg(not(windows))]
        {
            let _ = image;
            Err(FaceError::Unsupported)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn iou() {
        let a = r(0.0, 0.0, 0.2, 0.2);
        assert!((a.iou(&a) - 1.0).abs() < 1e-6);
        assert_eq!(a.iou(&r(0.5, 0.5, 0.1, 0.1)), 0.0);
        assert!((a.iou(&r(0.1, 0.0, 0.2, 0.2)) - 1.0 / 3.0).abs() < 1e-5);
    }

    #[test]
    fn nms_keeps_best_of_each_group() {
        let kept = nms(
            vec![
                (r(0.0, 0.0, 0.2, 0.2), 0.7),
                (r(0.01, 0.0, 0.2, 0.2), 0.9),
                (r(0.6, 0.6, 0.2, 0.2), 0.8),
            ],
            |r| *r,
            0.3,
        );
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].1, 0.9);
        assert_eq!(kept[1].1, 0.8);
    }
}
