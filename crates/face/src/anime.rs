//! Anime-style face detector, for VTuber avatars the YuNet model (trained
//! on real faces) mostly misses: deepghs `face_detect_v1.4_n` (MIT, see
//! `models/LICENSE-anime-face`), a single-class YOLOv8 model run with WinML.
//!
//! Input: RGB in 0..1, NCHW, the image scaled to fit and padded with gray at
//! the right and bottom. Output: `[1, 5, N]` rows of centre x, centre y,
//! width, height (input pixels) and the face score.

use crate::{Face, FaceError, Image, Rect, winml::Session};

static MODEL: &[u8] = include_bytes!("../models/anime_face_detect_v1.4_n.onnx");

/// Score threshold the model card gives as best F1 (0.278), raised a little
/// so game art and stickers are taken for faces less often.
pub const THRESHOLD: f32 = 0.35;
const NMS_IOU: f32 = 0.45;
/// Input side when the model leaves it free.
const DEFAULT_SIDE: usize = 640;
/// YOLO's letterbox gray.
const PAD: f32 = 114.0 / 255.0;

pub struct AnimeFaces {
    session: Session,
    fixed: Option<(usize, usize)>,
    pub threshold: f32,
}

impl AnimeFaces {
    pub fn new() -> Result<Self, FaceError> {
        let session = Session::new(MODEL, "anime face")?;
        let fixed = match session.input_shape.as_slice() {
            [_, _, h, w] if *h > 0 && *w > 0 => Some((*w as usize, *h as usize)),
            _ => None,
        };
        Ok(Self {
            session,
            fixed,
            threshold: THRESHOLD,
        })
    }

    pub fn detect(&mut self, image: &Image) -> Result<Vec<Face>, FaceError> {
        let (w, h) = (image.width as usize, image.height as usize);
        if w == 0 || h == 0 || image.bgra.len() < w * h * 4 {
            return Ok(Vec::new());
        }
        let (iw, ih) = self.fixed.unwrap_or_else(|| {
            let s = (DEFAULT_SIDE as f32 / w.max(h) as f32).min(1.0);
            let side = |v: usize| ((v as f32 * s).ceil() as usize).div_ceil(32) * 32;
            (side(w), side(h))
        });
        let scale = (iw as f32 / w as f32).min(ih as f32 / h as f32);
        let (sw, sh) = (
            ((w as f32 * scale) as usize).clamp(1, iw),
            ((h as f32 * scale) as usize).clamp(1, ih),
        );
        let plane = iw * ih;
        let mut data = vec![PAD; plane * 3];
        for y in 0..sh {
            let src_y = ((y as f32 / scale) as usize).min(h - 1);
            let row = &image.bgra[src_y * w * 4..];
            for x in 0..sw {
                let src_x = ((x as f32 / scale) as usize).min(w - 1);
                let p = &row[src_x * 4..src_x * 4 + 3];
                let i = y * iw + x;
                data[i] = p[2] as f32 / 255.0; // R
                data[plane + i] = p[1] as f32 / 255.0; // G
                data[2 * plane + i] = p[0] as f32 / 255.0; // B
            }
        }

        let out = self.session.run(&[1, 3, ih as i64, iw as i64], &data)?;
        let rows = out.read(&self.session.output)?;
        Ok(decode(&rows, self.threshold, sw as f32, sh as f32))
    }
}

/// Faces from a `[1, 5, N]` YOLO output, in coordinates normalized to the
/// `sw`×`sh` part of the input the image filled.
fn decode(rows: &[f32], threshold: f32, sw: f32, sh: f32) -> Vec<Face> {
    let n = rows.len() / 5;
    let at = |k: usize, i: usize| rows[k * n + i];
    let found: Vec<(Face, f32)> = (0..n)
        .filter(|&i| at(4, i) >= threshold)
        .map(|i| {
            let (cx, cy, bw, bh) = (at(0, i), at(1, i), at(2, i), at(3, i));
            let x = ((cx - bw / 2.0) / sw).clamp(0.0, 1.0);
            let y = ((cy - bh / 2.0) / sh).clamp(0.0, 1.0);
            let face = Face {
                rect: Rect {
                    x,
                    y,
                    w: (bw / sw).min(1.0 - x),
                    h: (bh / sh).min(1.0 - y),
                },
                score: at(4, i),
                landmarks: None,
            };
            (face, at(4, i))
        })
        .collect();
    crate::nms(found, |f| f.rect, NMS_IOU)
        .into_iter()
        .map(|(f, _)| f)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_yolo_rows_and_drops_weak_and_overlapping_boxes() {
        // Four candidates: two overlapping strong ones, one weak, one apart.
        let cand = [
            (100.0, 100.0, 50.0, 60.0, 0.9),
            (102.0, 101.0, 50.0, 60.0, 0.8),
            (300.0, 200.0, 40.0, 40.0, 0.1),
            (500.0, 300.0, 80.0, 80.0, 0.6),
        ];
        let mut rows = vec![0.0; 5 * cand.len()];
        for (i, c) in cand.iter().enumerate() {
            let v = [c.0, c.1, c.2, c.3, c.4];
            for k in 0..5 {
                rows[k * cand.len() + i] = v[k];
            }
        }
        let faces = decode(&rows, 0.35, 640.0, 360.0);
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].score, 0.9);
        let r = faces[0].rect;
        assert!((r.x - 75.0 / 640.0).abs() < 1e-5 && (r.h - 60.0 / 360.0).abs() < 1e-5);
    }
}
