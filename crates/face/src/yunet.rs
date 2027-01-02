//! YuNet face detector (OpenCV Zoo, MIT) run with WinML, the ONNX runtime
//! built into Windows, so there is no runtime DLL to ship.
//!
//! The model takes a BGR image (0-255 floats, NCHW, sides padded to a
//! multiple of 32) and outputs, for strides 8/16/32, per-cell class and
//! objectness scores, box offsets and five landmarks. Decoding follows
//! OpenCV's `FaceDetectorYN`.

use crate::{Face, FaceError, Image, Rect, winml::Session};
use windows::core::HSTRING;

static MODEL: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");

const STRIDES: [usize; 3] = [8, 16, 32];
const NMS_IOU: f32 = 0.3;

pub struct YuNet {
    session: Session,
    /// Input size if the model fixes it, else any multiple of 32.
    fixed: Option<(usize, usize)>,
    pub threshold: f32,
}

/// The model with its input height and width, 640 as published, left open:
/// the network itself works at any size. In ONNX (protobuf) terms, both
/// dimensions go from `dim_value: 640` to a `dim_param` of the same length.
fn free_size(model: &[u8]) -> Vec<u8> {
    const FIXED: [u8; 5] = [0x0a, 3, 0x08, 0x80, 0x05];
    let mut model = model.to_vec();
    let at: Vec<usize> = (0..model.len().saturating_sub(FIXED.len()))
        .filter(|&i| model[i..].starts_with(&FIXED))
        .collect();
    if let [h, w] = at[..] {
        model[h + 2..h + 5].copy_from_slice(&[0x12, 1, b'h']);
        model[w + 2..w + 5].copy_from_slice(&[0x12, 1, b'w']);
    }
    model
}

impl YuNet {
    pub fn new(threshold: f32) -> Result<Self, FaceError> {
        // With sizes left free it takes as long as the image is big; if that
        // does not load, as it comes.
        let session =
            Session::new(&free_size(MODEL), "YuNet").or_else(|_| Session::new(MODEL, "YuNet"))?;
        let fixed = match session.input_shape.as_slice() {
            [_, _, h, w] if *h > 0 && *w > 0 => Some((*w as usize, *h as usize)),
            _ => None,
        };
        Ok(Self {
            session,
            fixed,
            threshold,
        })
    }

    /// Model input size for an image: the fixed size, or the image padded
    /// up to multiples of 32.
    fn input_size(&self, w: usize, h: usize) -> (usize, usize) {
        self.fixed
            .unwrap_or((w.div_ceil(32) * 32, h.div_ceil(32) * 32))
    }

    pub fn detect(&mut self, image: &Image) -> Result<Vec<Face>, FaceError> {
        let (w, h) = (image.width as usize, image.height as usize);
        if w == 0 || h == 0 || image.bgra.len() < w * h * 4 {
            return Ok(Vec::new());
        }
        let (iw, ih) = self.input_size(w, h);
        // With a fixed input, scale the image to fit (keeping its aspect).
        let scale = (iw as f32 / w as f32).min(ih as f32 / h as f32).min(1.0);
        let (sw, sh) = (
            ((w as f32 * scale) as usize).max(1),
            ((h as f32 * scale) as usize).max(1),
        );
        let plane = iw * ih;
        let mut data = vec![0f32; plane * 3];
        for y in 0..sh {
            let src_y = (y as f32 / scale) as usize;
            let row = &image.bgra[src_y.min(h - 1) * w * 4..];
            for x in 0..sw {
                let src_x = ((x as f32 / scale) as usize).min(w - 1);
                let p = &row[src_x * 4..src_x * 4 + 3];
                let i = y * iw + x;
                data[i] = p[0] as f32; // B
                data[plane + i] = p[1] as f32; // G
                data[2 * plane + i] = p[2] as f32; // R
            }
        }

        let out = self.session.run(&[1, 3, ih as i64, iw as i64], &data)?;
        let read = |what: &str, stride: usize| out.read(&HSTRING::from(format!("{what}_{stride}")));

        let (nw, nh) = (sw as f32, sh as f32);
        let mut found = Vec::new();
        for stride in STRIDES {
            let cls = read("cls", stride)?;
            let obj = read("obj", stride)?;
            let bbox = read("bbox", stride)?;
            // Older exports lack landmarks; faces then come without them.
            let kps = read("kps", stride).unwrap_or_default();
            let cols = iw / stride;
            let rows = ih / stride;
            for r in 0..rows {
                for c in 0..cols {
                    let i = r * cols + c;
                    let (Some(&cl), Some(&ob)) = (cls.get(i), obj.get(i)) else {
                        continue;
                    };
                    let score = (cl.clamp(0.0, 1.0) * ob.clamp(0.0, 1.0)).sqrt();
                    if score < self.threshold || bbox.len() < i * 4 + 4 {
                        continue;
                    }
                    let s = stride as f32;
                    let cx = (c as f32 + bbox[i * 4]) * s;
                    let cy = (r as f32 + bbox[i * 4 + 1]) * s;
                    let bw = bbox[i * 4 + 2].exp() * s;
                    let bh = bbox[i * 4 + 3].exp() * s;
                    let landmarks = kps.get(i * 10..i * 10 + 10).map(|k| {
                        std::array::from_fn(|j| {
                            [
                                (c as f32 + k[j * 2]) * s / nw,
                                (r as f32 + k[j * 2 + 1]) * s / nh,
                            ]
                        })
                    });
                    // Back to normalized coordinates of the original image.
                    found.push((
                        Face {
                            rect: Rect {
                                x: ((cx - bw / 2.0) / nw).clamp(0.0, 1.0),
                                y: ((cy - bh / 2.0) / nh).clamp(0.0, 1.0),
                                w: (bw / nw).min(1.0),
                                h: (bh / nh).min(1.0),
                            },
                            score,
                            landmarks,
                        },
                        score,
                    ));
                }
            }
        }
        Ok(crate::nms(found, |f| f.rect, NMS_IOU)
            .into_iter()
            .map(|(f, _)| f)
            .collect())
    }
}
