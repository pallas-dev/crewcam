//! Face detection and face-following crops for crewcam.
//!
//! - [`FaceDetector`] finds faces in a small BGRA frame. On Windows it runs
//!   the YuNet CNN (OpenCV Zoo, MIT, 230 KB, embedded) on WinML, the ONNX
//!   runtime built into Windows, and falls back to the built-in
//!   `Windows.Media.FaceAnalysis.FaceDetector` if WinML is unavailable.
//!   Either way there is no runtime DLL or model download to ship.
//! - [`Tracker`] turns noisy, occasional detections into a steady crop
//!   rectangle that keeps one person framed head-and-shoulders.

#[cfg(windows)]
mod detect;
#[cfg(windows)]
mod identity;
mod track;
#[cfg(windows)]
mod winml;
#[cfg(windows)]
mod yunet;

#[cfg(windows)]
pub use identity::{Embedder, aligned_crop};
use thiserror::Error;
pub use track::{Framing, Tracker};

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
    /// gives them. Needed for [`Embedder`].
    pub landmarks: Option<[[f32; 2]; 5]>,
}

/// Identity feature of a face (unit length). Higher [`similarity`](Self::similarity)
/// means more alike; at [`SAME_PERSON`] and above it is probably the same person.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Embedding(pub Vec<f32>);

/// Cosine similarity from which two faces count as the same person (OpenCV's
/// SFace threshold).
pub const SAME_PERSON: f32 = 0.363;

impl Embedding {
    /// Scales `v` to unit length; `None` for a zero vector.
    pub fn normalized(mut v: Vec<f32>) -> Option<Self> {
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm.is_nan() || norm <= 1e-6 {
            return None;
        }
        v.iter_mut().for_each(|x| *x /= norm);
        Some(Self(v))
    }

    /// Cosine similarity, -1..1.
    pub fn similarity(&self, other: &Embedding) -> f32 {
        if self.0.len() != other.0.len() {
            return -1.0;
        }
        self.0.iter().zip(&other.0).map(|(a, b)| a * b).sum()
    }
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

/// Finds faces in video frames.
pub struct FaceDetector {
    #[cfg(windows)]
    backend: Backend,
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
            Ok(Self { backend })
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
