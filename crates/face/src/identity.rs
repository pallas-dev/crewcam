//! Face identity: SFace (OpenCV Zoo, Apache 2.0) turns an aligned face into
//! a 128-number feature; two faces of the same person have similar
//! features. Runs on WinML like YuNet.
//!
//! Alignment follows OpenCV's `FaceRecognizerSF::alignCrop`: a similarity
//! transform (scale, rotation, shift) maps the five YuNet landmarks onto a
//! fixed 112×112 template, and the face is resampled into it.

use crate::{Embedding, Face, FaceError, Image, winml::Session};

static MODEL: &[u8] = include_bytes!("../models/face_recognition_sface_2021dec.onnx");

/// Input side of the model.
const SIDE: usize = 112;

/// Where the landmarks go in the 112×112 crop (ArcFace template, as in OpenCV).
const TEMPLATE: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

pub struct Embedder {
    session: Session,
}

impl Embedder {
    pub fn new() -> Result<Self, FaceError> {
        Ok(Self {
            session: Session::new(MODEL, "SFace")?,
        })
    }

    /// Feature of `face` in `image` (any resolution: landmarks are
    /// normalized). `None` without landmarks or if the face is degenerate.
    pub fn embed(&mut self, image: &Image, face: &Face) -> Result<Option<Embedding>, FaceError> {
        let Some(landmarks) = face.landmarks else {
            return Ok(None);
        };
        let (w, h) = (image.width as f32, image.height as f32);
        let src = landmarks.map(|[x, y]| [x * w, y * h]);
        let Some(crop) = align(image, &src) else {
            return Ok(None);
        };
        let out = self.session.run(&[1, 3, SIDE as i64, SIDE as i64], &crop)?;
        let feature = out.read(&self.session.output)?;
        Ok(Embedding::normalized(feature))
    }
}

/// The aligned 112×112 crop SFace sees, as BGRA (for checking alignment).
pub fn aligned_crop(image: &Image, face: &Face) -> Option<Image> {
    let (w, h) = (image.width as f32, image.height as f32);
    let src = face.landmarks?.map(|[x, y]| [x * w, y * h]);
    let rgb = align(image, &src)?;
    let plane = SIDE * SIDE;
    let mut bgra = vec![255u8; plane * 4];
    for i in 0..plane {
        for (ch, p) in [2usize, 1, 0].into_iter().enumerate() {
            bgra[i * 4 + p] = rgb[ch * plane + i].clamp(0.0, 255.0) as u8;
        }
    }
    Some(Image {
        width: SIDE as u32,
        height: SIDE as u32,
        bgra,
    })
}

/// Least-squares similarity transform taking `src` onto `dst`:
/// `dst ≈ [a -b; b a]·src + t`. Returns (a, b, tx, ty).
fn similarity(src: &[[f32; 2]; 5], dst: &[[f32; 2]; 5]) -> Option<(f32, f32, f32, f32)> {
    let n = src.len() as f32;
    let mean = |p: &[[f32; 2]; 5]| {
        let (sx, sy) = p.iter().fold((0.0, 0.0), |(x, y), q| (x + q[0], y + q[1]));
        (sx / n, sy / n)
    };
    let (mx, my) = mean(src);
    let (ux, uy) = mean(dst);
    let (mut num_a, mut num_b, mut den) = (0.0, 0.0, 0.0);
    for (s, d) in src.iter().zip(dst) {
        let (sx, sy) = (s[0] - mx, s[1] - my);
        let (dx, dy) = (d[0] - ux, d[1] - uy);
        num_a += sx * dx + sy * dy;
        num_b += sx * dy - sy * dx;
        den += sx * sx + sy * sy;
    }
    if den < 1e-6 {
        return None;
    }
    let (a, b) = (num_a / den, num_b / den);
    Some((a, b, ux - (a * mx - b * my), uy - (b * mx + a * my)))
}

/// The face warped onto the template: RGB, 0–255, NCHW (what SFace takes).
fn align(image: &Image, src: &[[f32; 2]; 5]) -> Option<Vec<f32>> {
    let (a, b, tx, ty) = similarity(src, &TEMPLATE)?;
    let det = a * a + b * b;
    if det < 1e-8 {
        return None;
    }
    let (w, h) = (image.width as usize, image.height as usize);
    let px = |x: usize, y: usize, ch: usize| image.bgra[(y * w + x) * 4 + ch] as f32;
    let plane = SIDE * SIDE;
    let mut out = vec![0f32; plane * 3];
    for v in 0..SIDE {
        for u in 0..SIDE {
            // Inverse transform: where this template pixel comes from.
            let (du, dv) = (u as f32 - tx, v as f32 - ty);
            let sx = (a * du + b * dv) / det;
            let sy = (-b * du + a * dv) / det;
            if sx < 0.0 || sy < 0.0 || sx > (w - 1) as f32 || sy > (h - 1) as f32 {
                continue; // outside the frame stays black, like warpAffine
            }
            let (x0, y0) = (sx as usize, sy as usize);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let i = v * SIDE + u;
            // BGRA in, RGB planes out.
            for (plane_ix, ch) in [2usize, 1, 0].into_iter().enumerate() {
                let top = px(x0, y0, ch) * (1.0 - fx) + px(x1, y0, ch) * fx;
                let bottom = px(x0, y1, ch) * (1.0 - fx) + px(x1, y1, ch) * fx;
                out[plane_ix * plane + i] = top * (1.0 - fy) + bottom * fy;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_recovers_a_known_transform() {
        // dst = 2·rot(30°)·src + (5, -3)
        let (c, s) = (
            30f32.to_radians().cos() * 2.0,
            30f32.to_radians().sin() * 2.0,
        );
        let src = [[1.0, 2.0], [4.0, 1.0], [3.0, 3.0], [0.0, 5.0], [6.0, 6.0]];
        let dst = src.map(|[x, y]| [c * x - s * y + 5.0, s * x + c * y - 3.0]);
        let (a, b, tx, ty) = similarity(&src, &dst).unwrap();
        assert!((a - c).abs() < 1e-4 && (b - s).abs() < 1e-4);
        assert!((tx - 5.0).abs() < 1e-3 && (ty + 3.0).abs() < 1e-3);
    }

    #[test]
    fn align_maps_landmarks_onto_the_template() {
        // A frame whose "landmarks" sit exactly on the template, shifted by
        // (10, 20): the crop must be that region, unscaled.
        let (w, h) = (200usize, 200usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                bgra[(y * w + x) * 4] = x as u8; // blue = x
                bgra[(y * w + x) * 4 + 1] = y as u8; // green = y
            }
        }
        let image = Image {
            width: w as u32,
            height: h as u32,
            bgra,
        };
        let src = TEMPLATE.map(|[x, y]| [x + 10.0, y + 20.0]);
        let crop = align(&image, &src).unwrap();
        let plane = SIDE * SIDE;
        // RGB planes: blue is the third.
        let blue = |u: usize, v: usize| crop[2 * plane + v * SIDE + u];
        let green = |u: usize, v: usize| crop[plane + v * SIDE + u];
        assert!((blue(0, 0) - 10.0).abs() < 0.01);
        assert!((green(0, 0) - 20.0).abs() < 0.01);
        assert!((blue(50, 60) - 60.0).abs() < 0.01);
        assert!((green(50, 60) - 80.0).abs() < 0.01);
    }
}
