//! Tells real people from drawn ones (VTuber avatars).
//!
//! Both face models find both, so which of them found a face says little: a
//! clean avatar scores as high with YuNet as a badly lit webcam. A closer
//! look at the face does tell: how sure each model is then, and how the face
//! is shaded (avatars are flat areas with hard lines between them). One look
//! is right for about 99% of faces (295 from 66 broadcasts, each judged by
//! what the others taught); [`Sorter`] takes several.

use crate::{Change, Face, Image, Rect};

/// What kind of face it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Human,
    Virtual,
}

/// Side of the picture a face is judged by.
pub(crate) const SIDE: usize = 320;
/// Frame width the judgement was tuned on; sharper frames are brought down to
/// it, or the same face would look less flat.
const TUNED_WIDTH: f32 = 1280.0;
/// Side of a close-up in face sizes.
const AROUND: f32 = 2.5;

/// The square around `face` (normalized) to judge it by, in a frame of
/// `width`×`height` pixels: also normalized, and how many pixels wide to cut
/// it out.
pub fn close_up(face: &Rect, width: u32, height: u32) -> (Rect, u32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let side = (face.h * h).max(face.w * w) * AROUND;
    let side = side.clamp(16.0, w.min(h).max(16.0));
    let (cx, cy) = face.center();
    let at = |c: f32, all: f32| (c * all - side / 2.0).clamp(0.0, (all - side).max(0.0)) / all;
    let area = Rect {
        x: at(cx, w),
        y: at(cy, h),
        w: side / w,
        h: side / h,
    };
    let pixels = side * (TUNED_WIDTH / w).min(1.0);
    (area, pixels.round() as u32)
}

/// `image` at [`SIDE`]×[`SIDE`], each pixel averaged over what it covers.
pub(crate) fn resize(image: &Image) -> Image {
    let (w, h) = (image.width as usize, image.height as usize);
    // Source pixels and weights of every output pixel along one axis.
    let taps = |len: usize| -> Vec<Vec<(usize, f32)>> {
        let scale = len as f32 / SIDE as f32;
        let reach = scale.max(1.0);
        (0..SIDE)
            .map(|i| {
                let c = (i as f32 + 0.5) * scale - 0.5;
                let (a, b) = ((c - reach).ceil() as i64, (c + reach).floor() as i64);
                let mut v: Vec<(usize, f32)> = (a..=b)
                    .filter(|x| (0..len as i64).contains(x))
                    .map(|x| (x as usize, 1.0 - (x as f32 - c).abs() / reach))
                    .filter(|t| t.1 > 0.0)
                    .collect();
                let sum: f32 = v.iter().map(|t| t.1).sum();
                v.iter_mut().for_each(|t| t.1 /= sum.max(1e-6));
                v
            })
            .collect()
    };
    let (xs, ys) = (taps(w), taps(h));
    let mut across = vec![[0f32; 3]; SIDE * h];
    for y in 0..h {
        let row = &image.bgra[y * w * 4..(y + 1) * w * 4];
        for (x, taps) in xs.iter().enumerate() {
            let p = &mut across[y * SIDE + x];
            for &(sx, k) in taps {
                for c in 0..3 {
                    p[c] += row[sx * 4 + c] as f32 * k;
                }
            }
        }
    }
    let mut bgra = vec![255u8; SIDE * SIDE * 4];
    for (y, taps) in ys.iter().enumerate() {
        for x in 0..SIDE {
            for c in 0..3 {
                let v: f32 = taps
                    .iter()
                    .map(|&(sy, k)| across[sy * SIDE + x][c] * k)
                    .sum();
                bgra[(y * SIDE + x) * 4 + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Image {
        width: SIDE as u32,
        height: SIDE as u32,
        bgra,
    }
}

/// How sure the model that found `faces` is of the one at `at`.
fn score(faces: &[Face], at: &Rect) -> Option<f32> {
    faces
        .iter()
        .filter(|f| f.rect.iou(at) > 0.3)
        .map(|f| f.score)
        .max_by(f32::total_cmp)
}

/// Judges the face at `at` in a [`resize`]d close-up, given what each model
/// finds in it: above 0 for a drawn face, below for a real one, the further
/// the surer. `None` when neither model sees a face there.
pub(crate) fn judge(image: &Image, at: &Rect, human: &[Face], drawn: &[Face]) -> Option<f32> {
    let (h, a) = (score(human, at), score(drawn, at));
    if h.is_none() && a.is_none() {
        return None;
    }
    let side = SIDE as i32;
    let light = |x: i32, y: i32| {
        let i = (y.clamp(0, side - 1) * side + x.clamp(0, side - 1)) as usize * 4;
        let p = &image.bgra[i..i + 3];
        0.11 * p[0] as f32 + 0.59 * p[1] as f32 + 0.3 * p[2] as f32
    };
    let range =
        |from: f32, len: f32| (from * SIDE as f32) as i32..((from + len) * SIDE as f32) as i32;
    let (mut flat, mut edge, mut bright, mut texture, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for y in range(at.y, at.h) {
        for x in range(at.x, at.w) {
            let g = (light(x + 2, y) - light(x - 2, y)).abs()
                + (light(x, y + 2) - light(x, y - 2)).abs();
            n += 1.0;
            flat += f32::from(g < 3.0);
            edge += f32::from(g > 50.0);
            bright += f32::from(light(x, y) > 215.0);
            texture += g.min(30.0);
        }
    }
    let n = f32::max(n, 1.0);
    Some(
        -9.80 - 19.11 * h.unwrap_or(0.6)
            + 12.51 * a.unwrap_or(0.35)
            + 23.09 * flat / n
            + 20.43 * edge / n
            + 7.75 * bright / n
            + 0.33 * texture / n,
    )
}

/// A place a face is at, and what it was judged to be.
#[derive(Debug, Clone)]
struct Place {
    face: Rect,
    last: f64,
    /// Looks that found a face, and their average (see [`judge`]).
    looks: u32,
    mean: f32,
    /// Looks in a row that found none.
    misses: u32,
    looked: f64,
    /// The last look said otherwise than the ones before.
    doubt: bool,
}

/// Remembers what kind of face is where, and which one to look at next.
#[derive(Debug, Default)]
pub struct Sorter {
    places: Vec<Place>,
}

/// Looks before a face is only checked now and then, that often (s).
const LOOKS: u32 = 3;
const CHECK: f64 = 10.0;
/// Looks that count; older ones fade.
const MEMORY: u32 = 5;
/// A single look this clear is enough.
const CLEAR: f32 = 3.0;
/// This much of the picture around a face changing makes it another scene.
const CHANGED: f32 = 0.55;
/// A place is forgotten after this long without a face (s).
const FORGET: f64 = 20.0;

impl Place {
    fn sort(&self) -> Option<Sort> {
        let known = self.looks >= 2 || self.looks == 1 && self.mean.abs() >= CLEAR;
        known.then_some(match self.mean > 0.0 {
            true => Sort::Virtual,
            false => Sort::Human,
        })
    }

    /// What was taken for a face is none. One that was seen close up before
    /// has only turned away.
    fn nothing(&self) -> bool {
        self.misses >= 3 && self.looks == 0
    }
}

/// Whether `f` may be the face that was at `was` a moment ago.
fn near(f: &Rect, was: &Rect, aspect: f32) -> bool {
    let ((x, y), (wx, wy)) = (f.center(), was.center());
    let d = (((x - wx) * aspect).powi(2) + (y - wy).powi(2)).sqrt();
    d <= 1.0 * was.h.max(f.h) && (0.5..=2.0).contains(&(f.h / was.h.max(1e-3)))
}

impl Sorter {
    /// The picture changed: whoever is where it did may be someone else, so
    /// what they are is checked again. Until then it stands; games change all
    /// the time.
    pub fn changed(&mut self, change: &Change) {
        for p in &mut self.places {
            let (cx, cy) = p.face.center();
            let (w, h) = (p.face.w * 2.0, p.face.h * 2.0);
            let around = Rect {
                x: cx - w / 2.0,
                y: cy - h / 2.0,
                w,
                h,
            };
            if p.looks > 1 && change.within(around) >= CHANGED {
                p.looks = 1;
                p.misses = 0;
            }
        }
    }

    /// Whether what the face at `face` is has been settled.
    pub fn settled(&self, face: &Rect, aspect: f32) -> bool {
        self.place(face, aspect)
            .is_some_and(|i| self.places[i].looks >= LOOKS)
    }

    /// Notes the `faces` in a frame `aspect` = width / height at time `t`.
    pub fn see(&mut self, faces: &[Rect], aspect: f32, t: f64) {
        self.places.retain(|p| t - p.last < FORGET);
        let mut taken = vec![false; self.places.len()];
        for f in faces {
            let at = (0..taken.len())
                .filter(|&i| !taken[i] && near(f, &self.places[i].face, aspect))
                .max_by(|&a, &b| {
                    let iou = |i: usize| self.places[i].face.iou(f);
                    iou(a).total_cmp(&iou(b))
                });
            if let Some(i) = at {
                taken[i] = true;
                self.places[i].face = *f;
                self.places[i].last = t;
                continue;
            }
            self.places.push(Place {
                face: *f,
                last: t,
                looks: 0,
                mean: 0.0,
                misses: 0,
                looked: f64::NEG_INFINITY,
                doubt: false,
            });
        }
    }

    fn place(&self, face: &Rect, aspect: f32) -> Option<usize> {
        (0..self.places.len())
            .filter(|&i| near(face, &self.places[i].face, aspect))
            .max_by(|&a, &b| {
                let iou = |i: usize| self.places[i].face.iou(face);
                iou(a).total_cmp(&iou(b))
            })
    }

    /// What the face at `face` is, once known.
    pub fn sort(&self, face: &Rect, aspect: f32) -> Option<Sort> {
        self.places[self.place(face, aspect)?].sort()
    }

    /// Whether a closer look showed that there is no face at `face`.
    pub fn nothing(&self, face: &Rect, aspect: f32) -> bool {
        self.place(face, aspect)
            .is_some_and(|i| self.places[i].nothing())
    }

    /// The face that needs a closer look most, of those there at time `t` that
    /// are `wanted`.
    pub fn next(&self, t: f64, wanted: impl Fn(&Rect) -> bool) -> Option<Rect> {
        self.places
            .iter()
            .filter(|p| p.last == t && wanted(&p.face))
            .filter(|p| match p.nothing() {
                true => t - p.looked >= CHECK,
                false => p.looks < LOOKS || p.doubt || t - p.looked >= CHECK,
            })
            .min_by(|a, b| {
                let tries = |p: &Place| (p.looks + p.misses).min(LOOKS);
                let big = b.face.area().total_cmp(&a.face.area());
                tries(a).cmp(&tries(b)).then(big)
            })
            .map(|p| p.face)
    }

    /// Takes in what a closer look at `face` at time `t` said.
    pub fn judged(&mut self, face: &Rect, verdict: Option<f32>, aspect: f32, t: f64) {
        let Some(i) = self.place(face, aspect) else {
            return;
        };
        let p = &mut self.places[i];
        p.looked = t;
        let Some(v) = verdict else {
            p.misses += 1;
            return;
        };
        p.misses = 0;
        // No single look outweighs the others.
        let v = v.clamp(-8.0, 8.0);
        p.doubt = p.looks > 0 && (v > 0.0) != (p.mean > 0.0);
        p.looks = (p.looks + 1).min(MEMORY);
        p.mean += (v - p.mean) / p.looks as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f32 = 16.0 / 9.0;

    fn face(x: f32, y: f32, h: f32) -> Rect {
        let w = h * 0.8 / WIDE;
        Rect {
            x: x - w / 2.0,
            y: y - h / 2.0,
            w,
            h,
        }
    }

    #[test]
    fn a_close_up_is_square_and_stays_in_the_frame() {
        let (a, n) = close_up(&face(0.95, 0.95, 0.1), 1920, 1080);
        assert!((a.w * 1920.0 - a.h * 1080.0).abs() < 0.5);
        assert!((a.h - 0.25).abs() < 1e-4 && n == 180);
        assert!(a.x + a.w <= 1.0001 && a.y + a.h <= 1.0001);
        // A face filling the frame: no more than the frame.
        let (a, n) = close_up(&face(0.5, 0.5, 0.8), 1280, 720);
        assert!((a.h - 1.0).abs() < 1e-4 && n == 720);
    }

    #[test]
    fn resizing_keeps_what_is_there() {
        for side in [40usize, 320, 700] {
            let mut bgra = vec![255u8; side * side * 4];
            for (i, p) in bgra.chunks_mut(4).enumerate() {
                p[2] = if i % side < side / 2 { 0 } else { 200 };
            }
            let small = resize(&Image {
                width: side as u32,
                height: side as u32,
                bgra,
            });
            assert_eq!(small.bgra[(100 * SIDE + 20) * 4 + 2], 0, "{side}");
            assert_eq!(small.bgra[(100 * SIDE + 300) * 4 + 2], 200, "{side}");
            assert_eq!(small.bgra[(100 * SIDE + 300) * 4], 255, "{side}");
        }
    }

    #[test]
    fn a_face_is_sorted_by_several_looks() {
        let mut s = Sorter::default();
        let f = face(0.85, 0.8, 0.12);
        s.see(&[f], WIDE, 0.0);
        assert_eq!(s.sort(&f, WIDE), None);
        assert_eq!(s.next(0.0, |_| true), Some(f));
        // Not clear at once.
        s.judged(&f, Some(1.0), WIDE, 0.0);
        assert_eq!(s.sort(&f, WIDE), None);
        s.judged(&f, Some(-5.0), WIDE, 0.2);
        assert_eq!(s.sort(&f, WIDE), Some(Sort::Human));
        s.judged(&f, Some(-5.0), WIDE, 0.4);
        // Settled: looked at again only after a while.
        let moved = face(0.86, 0.81, 0.13);
        s.see(&[moved], WIDE, 1.0);
        assert_eq!(s.sort(&moved, WIDE), Some(Sort::Human));
        assert_eq!(s.next(1.0, |_| true), None);
        s.see(&[moved], WIDE, 11.0);
        assert_eq!(s.next(11.0, |_| true), Some(moved));
        // An avatar in its place is noticed from then on.
        s.judged(&moved, Some(6.0), WIDE, 11.0);
        assert_eq!(s.sort(&moved, WIDE), Some(Sort::Human));
        for i in 1..3 {
            let t = 11.0 + i as f64 * 0.25;
            s.see(&[moved], WIDE, t);
            assert_eq!(s.next(t, |_| true), Some(moved));
            s.judged(&moved, Some(6.0), WIDE, t);
        }
        assert_eq!(s.sort(&moved, WIDE), Some(Sort::Virtual));
    }

    #[test]
    fn what_turns_out_to_be_no_face_is_dropped() {
        let mut s = Sorter::default();
        let (f, other) = (face(0.3, 0.3, 0.2), face(0.85, 0.8, 0.12));
        for i in 0..3 {
            s.see(&[f], WIDE, i as f64);
            assert!(!s.nothing(&f, WIDE));
            assert_eq!(s.next(i as f64, |_| true), Some(f));
            s.judged(&f, None, WIDE, i as f64);
        }
        assert!(s.nothing(&f, WIDE));
        s.see(&[f, other], WIDE, 4.0);
        assert_eq!(s.next(4.0, |_| true), Some(other));
        // It may be one by now.
        s.see(&[f], WIDE, 13.0);
        assert_eq!(s.next(13.0, |_| true), Some(f));
        s.judged(&f, Some(5.0), WIDE, 13.0);
        assert_eq!(s.sort(&f, WIDE), Some(Sort::Virtual));
        assert!(!s.nothing(&f, WIDE));
    }
}
