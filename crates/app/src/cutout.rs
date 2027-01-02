//! Cuts what slots show to the shape of their frame for the preview, as the
//! output does: nothing outside the border, so what is around it shows.

use crate::gallery::render_image;
use crewcam_layout::{Rect, Slot, Split};
use crewcam_output::{Frame, Mask};
use gpui::RenderImage;
use std::{collections::HashMap, sync::Arc};

/// The part of a slot the preview draws the video in: at a name plate `under`
/// canvas pixels more, so that no line shows between the two.
pub fn shown(slot: &Slot, split: Option<Split>, under: f32) -> Rect {
    let mut r = slot.video;
    // The plate is before the cut or after it.
    match split.map(|s| (s.vertical, s.to > 0.5)) {
        Some((true, true)) => r.h += under,
        Some((false, true)) => r.w += under,
        Some((true, false)) => (r.y, r.h) = (r.y - under, r.h + under),
        Some((false, false)) => (r.x, r.w) = (r.x - under, r.w + under),
        None => {}
    }
    r
}

/// What is cut, and how.
#[derive(Clone, PartialEq)]
struct Shape {
    frame: Frame,
    /// Where it is under the frame, as shares of that.
    on: [f32; 4],
    /// Width by height.
    ratio: f32,
    split: Option<Split>,
}

/// What fills slots without video, cut out.
pub struct Fills {
    /// The colour of an empty slot.
    pub empty: Arc<RenderImage>,
    pub black: Arc<RenderImage>,
    /// The picture for slots without a face.
    pub picture: Option<Arc<RenderImage>>,
    made_of: (u32, Option<Arc<RenderImage>>),
}

impl Fills {
    fn into_images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        [self.empty, self.black].into_iter().chain(self.picture)
    }
}

/// Longer side of the fills in pixels.
const FILL: f32 = 480.0;

#[derive(Default)]
pub struct Cutouts {
    shape: Option<Shape>,
    /// How much shows, by size of the picture to cut.
    alphas: HashMap<(u32, u32), Vec<u8>>,
    pub fills: Option<Fills>,
}

impl Cutouts {
    /// Gets ready for slots like `slot` with `frame` over them, in which empty
    /// ones are `empty` and those without a face show `picture`. Returns the
    /// images replaced.
    pub fn set(
        &mut self,
        slot: Option<(&Slot, Option<Split>, &Frame)>,
        under: f32,
        empty: u32,
        picture: Option<Arc<RenderImage>>,
    ) -> Vec<Arc<RenderImage>> {
        let shape = slot.map(|(slot, split, frame)| {
            let (r, f) = (shown(slot, split, under), slot.frame);
            // Coarse enough to stay the same wherever the slot is.
            let round = |v: f32| (v * 2000.0).round() / 2000.0;
            Shape {
                frame: frame.clone(),
                on: [
                    round((r.x - f.x) / f.w),
                    round((r.y - f.y) / f.h),
                    round(r.w / f.w),
                    round(r.h / f.h),
                ],
                ratio: round(r.w / r.h),
                split,
            }
        });
        let made_of = (empty, picture);
        let same = shape == self.shape;
        if same && self.fills.as_ref().is_none_or(|f| f.made_of == made_of) {
            return Vec::new();
        }
        if !same {
            self.alphas.clear();
            self.shape = shape;
        }
        let fills = self.fill(made_of);
        let old = std::mem::replace(&mut self.fills, fills);
        old.into_iter().flat_map(Fills::into_images).collect()
    }

    fn fill(&mut self, made_of: (u32, Option<Arc<RenderImage>>)) -> Option<Fills> {
        let ratio = self.shape.as_ref()?.ratio;
        let side = |share: f32| (FILL * share.min(1.0)).round().max(1.0) as u32;
        let (w, h) = (side(ratio), side(1.0 / ratio));
        let mut solid = |color: u32| {
            let [_, r, g, b] = color.to_be_bytes();
            let mut bgra = [b, g, r, 255].repeat((w * h) as usize);
            self.cut(w, h, &mut bgra);
            render_image(w, h, bgra)
        };
        let (empty, black) = (solid(made_of.0)?, solid(0)?);
        let picture = made_of.1.as_ref().and_then(|p| {
            let size = p.size(0);
            let (w, h) = (size.width.0 as u32, size.height.0 as u32);
            let mut bgra = p.as_bytes(0)?.to_vec();
            self.cut(w, h, &mut bgra);
            render_image(w, h, bgra)
        });
        Some(Fills {
            empty,
            black,
            picture,
            made_of,
        })
    }

    /// Cuts a picture that is to cover the slot.
    pub fn cut(&mut self, w: u32, h: u32, bgra: &mut [u8]) {
        let Some(shape) = &self.shape else {
            return;
        };
        let Some(mask) = shape.frame.mask() else {
            return;
        };
        // A few sizes at most: small faces have small pictures.
        if self.alphas.len() > 16 {
            self.alphas.clear();
        }
        let alpha = self
            .alphas
            .entry((w, h))
            .or_insert_with(|| alpha(shape, mask, w, h));
        for (px, a) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
            px[3] = (px[3] as u32 * *a as u32 / 255) as u8;
        }
    }
}

fn alpha(shape: &Shape, mask: &Mask, w: u32, h: u32) -> Vec<u8> {
    const SUB: u32 = 3;
    // The slot shows the middle of a picture with other proportions.
    let own = w as f32 / h as f32 / shape.ratio;
    let (sx, sy) = (own.max(1.0), (1.0 / own).max(1.0));
    let [x0, y0, on_w, on_h] = shape.on;
    // Columns and rows of the mask under each of the picture.
    let along = |n: u32, stretch: f32, from: f32, len: f32, vertical: bool, size: u32| {
        (0..n * SUB)
            .map(|i| {
                let t = (i as f32 + 0.5) / (n * SUB) as f32;
                let t = from + ((t - 0.5) * stretch + 0.5) * len;
                // What goes under the edge of a plate is still video there, and
                // the edge itself may count as the plate.
                const EDGE: f32 = 0.008;
                let t = match shape.split.filter(|s| s.vertical == vertical) {
                    Some(s) if s.to > 0.5 => (t / s.to * s.from).min(s.from - EDGE),
                    Some(s) => (1.0 - (1.0 - t) / (1.0 - s.to) * (1.0 - s.from)).max(s.from + EDGE),
                    None => t,
                };
                ((t * size as f32).max(0.0) as usize).min(size as usize - 1)
            })
            .collect::<Vec<_>>()
    };
    let columns = along(w, sx, x0, on_w, false, mask.width);
    let rows = along(h, sy, y0, on_h, true, mask.height);
    let mut out = Vec::with_capacity((w * h) as usize);
    for ys in rows.chunks(SUB as usize) {
        for xs in columns.chunks(SUB as usize) {
            let sum: u32 = ys
                .iter()
                .flat_map(|y| xs.iter().map(move |x| y * mask.width as usize + x))
                .map(|i| mask.data[i] as u32)
                .sum();
            out.push((sum / (SUB * SUB)) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crewcam_art::FramePreset;
    use crewcam_layout::{Around, SlotLayout, arrange};

    #[test]
    fn nothing_shows_outside_the_border() {
        let rgba = FramePreset::Cloud.draw(720, 720, false);
        let frame = Frame::new(720, 720, rgba).unwrap();
        let around = Around {
            name_len: 0.0,
            frame: Some(frame.info()),
        };
        let placed = arrange(&SlotLayout::default(), 2, &around);
        let mut cuts = Cutouts::default();
        let slot = Some((&placed.slots[0], placed.split, &frame));
        assert!(cuts.set(slot, 2.0, 0xD1D6DB, None).is_empty());

        let px = |bgra: &[u8], w: u32, x: u32, y: u32| bgra[((y * w + x) * 4 + 3) as usize];
        // Square, and a wide one of which the middle shows.
        let mut square = vec![255; 200 * 200 * 4];
        cuts.cut(200, 200, &mut square);
        assert_eq!(px(&square, 200, 0, 0), 0);
        assert_eq!(px(&square, 200, 199, 199), 0);
        assert_eq!(px(&square, 200, 100, 100), 255);
        let mut wide = vec![255; 400 * 200 * 4];
        cuts.cut(400, 200, &mut wide);
        assert_eq!(px(&wide, 400, 100, 0), 0);
        assert_eq!(px(&wide, 400, 200, 100), 255);

        // Made once, and gone with the frame.
        let fill = cuts.fills.as_ref().unwrap().empty.clone();
        assert_eq!(fill.as_bytes(0).unwrap()[3], 0);
        assert!(cuts.set(slot, 2.0, 0xD1D6DB, None).is_empty());
        assert_eq!(cuts.set(slot, 2.0, 0x2C2C35, None).len(), 2);
        assert_eq!(cuts.set(None, 2.0, 0x2C2C35, None).len(), 2);
        let mut free = vec![255; 16];
        cuts.cut(2, 2, &mut free);
        assert_eq!(free, [255; 16]);
    }

    #[test]
    fn video_goes_on_under_the_edge_of_a_plate() {
        use crewcam_layout::{NamePos, NameSide};
        // A border with a plate along the bottom or the top.
        for (pos, plate) in [(NamePos::Bottom, 300..400), (NamePos::Top, 0..100)] {
            let rgba = (0..400 * 320u32)
                .flat_map(|i| {
                    let (x, y) = (i % 320, i / 320);
                    let edge = !(12..308).contains(&x) || !(12..388).contains(&y);
                    [9, 9, 9, if edge || plate.contains(&y) { 255 } else { 0 }]
                })
                .collect();
            let frame = Frame::new(320, 400, rgba).unwrap();
            let layout = SlotLayout {
                name_pos: pos,
                name_side: NameSide::Outside,
                name_x: 0.0,
                name_y: 0.0,
                ..SlotLayout::default()
            };
            let around = Around {
                name_len: 80.0,
                frame: Some(frame.info()),
            };
            let placed = arrange(&layout, 2, &around);
            let slot = &placed.slots[0];
            let r = shown(slot, placed.split, 4.0);
            assert_eq!(r.h, slot.video.h + 4.0);
            assert_eq!(pos == NamePos::Top, r.y < slot.video.y);
        }
    }
}
