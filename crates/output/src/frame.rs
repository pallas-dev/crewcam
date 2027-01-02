//! The picture laid over every slot, and what crewcam works out about it
//! once, when it is loaded: how thick its border is, and where the video must
//! not show (outside the border), whatever the picture looks like.

use crewcam_layout::{FrameEdges, FrameInfo, Side};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// The picture is examined at this size at most (longer side).
const MAP_SIDE: usize = 1024;

/// A picture laid over every slot, stretched to fit it: typically a border
/// with a see-through middle. Cheap to clone; equal only to its own clones.
#[derive(Clone)]
pub struct Frame(Arc<FrameData>);

struct FrameData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    info: FrameInfo,
    mask: Option<Mask>,
}

/// Where the video may show under the frame: 255, or 0 outside the border.
/// Usually smaller than the picture, which it covers completely.
pub struct Mask {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Frame {
    /// `rgba`: `width`×`height` pixels, straight (not premultiplied) alpha.
    /// Haze left in the see-through parts is cleaned off, and empty margins are
    /// cut off, so the border reaches the slot's edges.
    pub fn new(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Self> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || rgba.len() != w * h * 4 {
            return None;
        }
        clean(&mut rgba);
        let (w, h, rgba) = trim(w, h, rgba);
        let (edges, clear, mask) = examine(&Map::new(w, h, &rgba));
        Some(Self(Arc::new(FrameData {
            width: w as u32,
            height: h as u32,
            rgba,
            info: FrameInfo {
                edges,
                clear,
                ratio: w as f32 / h as f32,
            },
            mask,
        })))
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.0.rgba
    }

    /// How thick the border is on each side; zero without a clear middle.
    pub fn edges(&self) -> FrameEdges {
        self.0.info.edges
    }

    pub fn info(&self) -> FrameInfo {
        self.0.info
    }

    /// `None` when the video may show everywhere under the frame.
    pub fn mask(&self) -> Option<&Mask> {
        self.0.mask.as_ref()
    }
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({}x{})", self.0.width, self.0.height)
    }
}

/// A picture filling a slot while there is no face to show, cut to its
/// proportions. Cheap to clone; equal only to its own clones.
#[derive(Clone)]
pub struct Picture(Arc<PictureData>);

struct PictureData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Picture {
    /// `rgba`: `width`×`height` pixels, straight (not premultiplied) alpha.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let size = width as usize * height as usize * 4;
        (size > 0 && rgba.len() == size).then(|| {
            Self(Arc::new(PictureData {
                width,
                height,
                rgba,
            }))
        })
    }

    pub fn width(&self) -> u32 {
        self.0.width
    }

    pub fn height(&self) -> u32 {
        self.0.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.0.rgba
    }

    /// The part (x, y, w, h, 0 to 1) that fills a slot of `w`×`h`.
    pub(crate) fn crop(&self, w: f32, h: f32) -> [f32; 4] {
        let (own, slot) = (self.0.width as f32 / self.0.height as f32, w / h);
        let (cw, ch) = match own > slot {
            true => (slot / own, 1.0),
            false => (1.0, own / slot),
        };
        [(1.0 - cw) / 2.0, (1.0 - ch) / 2.0, cw, ch]
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Picture {}

impl Hash for Picture {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state)
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.0.width, self.0.height)
    }
}

/// Image AIs leave a faint film where they cut the background out, and make
/// solid parts not quite solid: pulls both ends of the alpha to where they
/// should be, and everything between along.
fn clean(rgba: &mut [u8]) {
    const CLEAR: f32 = 24.0;
    const SOLID: f32 = 245.0;
    let levels: [u8; 256] = std::array::from_fn(|a| {
        ((a as f32 - CLEAR) / (SOLID - CLEAR) * 255.0)
            .clamp(0.0, 255.0)
            .round() as u8
    });
    for p in rgba.as_chunks_mut::<4>().0 {
        p[3] = levels[p[3] as usize];
    }
}

/// Cuts off rows and columns at the edges with nothing (or only specks and
/// the faint end of a glow) in them.
fn trim(w: usize, h: usize, rgba: Vec<u8>) -> (usize, usize, Vec<u8>) {
    let (mut rows, mut cols) = (vec![0usize; h], vec![0usize; w]);
    for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        if p[3] >= 32 {
            rows[i / w] += 1;
            cols[i % w] += 1;
        }
    }
    let span = |counts: &[usize], across: usize| {
        let enough = |&n: &usize| n > across / 256;
        let first = counts.iter().position(enough)?;
        let last = counts.iter().rposition(enough)?;
        Some((first, last + 1))
    };
    let (Some((x0, x1)), Some((y0, y1))) = (span(&cols, h), span(&rows, w)) else {
        return (w, h, rgba);
    };
    if (x0, y0, x1, y1) == (0, 0, w, h) {
        return (w, h, rgba);
    }
    let out = (y0..y1)
        .flat_map(|y| &rgba[(y * w + x0) * 4..(y * w + x1) * 4])
        .copied()
        .collect();
    (x1 - x0, y1 - y0, out)
}

/// The picture's alpha, averaged down to at most [`MAP_SIDE`].
struct Map {
    w: usize,
    h: usize,
    alpha: Vec<u8>,
}

impl Map {
    fn new(w: usize, h: usize, rgba: &[u8]) -> Self {
        let k = w.max(h).div_ceil(MAP_SIDE);
        let (mw, mh) = (w.div_ceil(k), h.div_ceil(k));
        let (mut sum, mut n) = (vec![0u32; mw * mh], vec![0u32; mw * mh]);
        for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
            let at = (i / w / k) * mw + i % w / k;
            sum[at] += p[3] as u32;
            n[at] += 1;
        }
        Self {
            w: mw,
            h: mh,
            alpha: sum.iter().zip(&n).map(|(s, n)| (s / n) as u8).collect(),
        }
    }

    /// Pixels next to `i` (up, down, left, right).
    fn next_to(&self, i: usize) -> impl Iterator<Item = usize> + use<> {
        let (w, h) = (self.w, self.h);
        let (x, y) = (i % w, i / w);
        [
            (y > 0).then(|| i - w),
            (y + 1 < h).then(|| i + w),
            (x > 0).then(|| i - 1),
            (x + 1 < w).then(|| i + 1),
        ]
        .into_iter()
        .flatten()
    }

    /// Everything reached from `seeds` (steps of one pixel, at most `reach`)
    /// over pixels that are `open`.
    fn flood(
        &self,
        seeds: impl Iterator<Item = usize>,
        reach: u32,
        open: impl Fn(usize) -> bool,
    ) -> Vec<bool> {
        let mut seen = vec![false; self.alpha.len()];
        let mut queue = VecDeque::new();
        for i in seeds {
            if open(i) && !seen[i] {
                seen[i] = true;
                queue.push_back((i, 0));
            }
        }
        while let Some((i, d)) = queue.pop_front() {
            if d == reach {
                continue;
            }
            for j in self.next_to(i) {
                if !seen[j] && open(j) {
                    seen[j] = true;
                    queue.push_back((j, d + 1));
                }
            }
        }
        seen
    }

    fn rim(&self) -> impl Iterator<Item = usize> + use<> {
        let (w, h) = (self.w, self.h);
        (0..w)
            .flat_map(move |x| [x, (h - 1) * w + x])
            .chain((0..h).flat_map(move |y| [y * w, y * w + w - 1]))
    }

    /// The middle fifth, both ways.
    fn middle(&self) -> impl Iterator<Item = usize> + use<> {
        let (w, h) = (self.w, self.h);
        (h * 2 / 5..(h * 3).div_ceil(5))
            .flat_map(move |y| (w * 2 / 5..(w * 3).div_ceil(5)).map(move |x| y * w + x))
    }

    /// Steps (diagonals count as one) from each pixel to the nearest one with
    /// at least `solid` alpha.
    fn distance(&self, solid: u8) -> Vec<u16> {
        let (w, h) = (self.w, self.h);
        let mut d: Vec<u16> = self
            .alpha
            .iter()
            .map(|&a| if a >= solid { 0 } else { u16::MAX - 1 })
            .collect();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let mut v = d[i];
                if x > 0 {
                    v = v.min(d[i - 1] + 1);
                }
                if y > 0 {
                    v = v.min(d[i - w] + 1);
                    if x > 0 {
                        v = v.min(d[i - w - 1] + 1);
                    }
                    if x + 1 < w {
                        v = v.min(d[i - w + 1] + 1);
                    }
                }
                d[i] = v.min(u16::MAX - 1);
            }
        }
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let i = y * w + x;
                let mut v = d[i];
                if x + 1 < w {
                    v = v.min(d[i + 1] + 1);
                }
                if y + 1 < h {
                    v = v.min(d[i + w] + 1);
                    if x > 0 {
                        v = v.min(d[i + w - 1] + 1);
                    }
                    if x + 1 < w {
                        v = v.min(d[i + w + 1] + 1);
                    }
                }
                d[i] = v;
            }
        }
        d
    }

    /// What lies outside the border, and the alpha that counts as border.
    /// `None` when the border has openings so wide that the outside cannot be
    /// told from the inside.
    fn outside(&self) -> Option<(Vec<bool>, u8)> {
        // First as strictly as possible, so soft shadows and glows around the
        // border go too; then letting thinner borders count; then closing
        // small gaps, as between beads or petals.
        let side = self.w.max(self.h) as u32;
        for gap in [0, side / 100, side / 40] {
            for solid in [250u8, 200, 128, 64] {
                let see_through = |i: usize| self.alpha[i] < solid;
                let found = if gap == 0 {
                    self.flood(self.rim(), u32::MAX, see_through)
                } else {
                    let d = self.distance(solid);
                    let wide = self.flood(self.rim(), u32::MAX, |i| d[i] as u32 > gap);
                    // Back up to the border itself.
                    let from = (0..wide.len()).filter(|&i| wide[i]).chain(self.rim());
                    self.flood(from, gap, see_through)
                };
                if !self.middle().any(|i| found[i]) {
                    return Some((found, solid));
                }
            }
        }
        None
    }
}

/// The border, the border with its ornaments, and the mask.
fn examine(map: &Map) -> (FrameEdges, FrameEdges, Option<Mask>) {
    let Some((mut hidden, solid)) = map.outside() else {
        return (FrameEdges::default(), FrameEdges::default(), None);
    };
    let hole = map.flood(map.middle(), u32::MAX, |i| map.alpha[i] < 128 && !hidden[i]);
    let (edges, ornate) = measure(map, &hole);
    // See-through parts of a name plate are not for the video either.
    let clear = |i: usize| {
        let (x, y) = (
            (i % map.w) as f32 / map.w as f32,
            (i / map.w) as f32 / map.h as f32,
        );
        let slack = 0.01;
        [
            (Side::Left, x < edges.left - slack),
            (Side::Top, y < edges.top - slack),
            (Side::Right, x > 1.0 - edges.right + slack),
            (Side::Bottom, y > 1.0 - edges.bottom + slack),
        ]
        .into_iter()
        .any(|(side, past)| past && edges.has_plate(side))
    };
    for i in 0..hidden.len() {
        if map.alpha[i] < solid && !hole[i] && clear(i) {
            hidden[i] = true;
        }
    }
    if !hidden.contains(&true) {
        return (edges, ornate, None);
    }
    // The cut goes along the middle of the border: each of its pixels sides
    // with whichever see-through part is nearer. Then neither scaling nor
    // soft edges let any video out.
    const UNKNOWN: u8 = 1;
    let mut data: Vec<u8> = (0..hidden.len())
        .map(|i| match (hidden[i], map.alpha[i] < solid) {
            (true, _) => 0,
            (false, true) => 255,
            (false, false) => UNKNOWN,
        })
        .collect();
    let mut queue: VecDeque<usize> = (0..data.len()).filter(|&i| data[i] != UNKNOWN).collect();
    while let Some(i) = queue.pop_front() {
        for j in map.next_to(i) {
            if data[j] == UNKNOWN {
                data[j] = data[i];
                queue.push_back(j);
            }
        }
    }
    let mask = Mask {
        width: map.w as u32,
        height: map.h as u32,
        data,
    };
    (edges, ornate, Some(mask))
}

/// How far `hole` stays from each side. Ornaments reaching into it do not
/// count, nor do narrow notches out of it: the furthest tenth of its rows and
/// columns decides. With them, the second result, it is the middle one.
fn measure(map: &Map, hole: &[bool]) -> (FrameEdges, FrameEdges) {
    let (w, h) = (map.w, map.h);
    let (mut left, mut right, mut top, mut bottom) = (vec![], vec![], vec![], vec![]);
    for y in 0..h {
        let row = &hole[y * w..(y + 1) * w];
        if let (Some(a), Some(b)) = (row.iter().position(|&o| o), row.iter().rposition(|&o| o)) {
            left.push(a);
            right.push(w - 1 - b);
        }
    }
    for x in 0..w {
        let col = || (0..h).filter(|&y| hole[y * w + x]);
        if let (Some(a), Some(b)) = (col().next(), col().next_back()) {
            top.push(a);
            bottom.push(h - 1 - b);
        }
    }
    for v in [&mut left, &mut right, &mut top, &mut bottom] {
        v.sort_unstable();
    }
    let at = |tenths: usize| {
        let share = |v: &[usize], len: usize| {
            v.get(v.len() * tenths / 10)
                .map_or(0.0, |&d| d as f32 / len as f32)
        };
        FrameEdges {
            left: share(&left, w),
            top: share(&top, h),
            right: share(&right, w),
            bottom: share(&bottom, h),
        }
    };
    (at(1), at(5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fill_slots_without_being_squeezed() {
        let wide = Picture::new(200, 100, vec![0; 80_000]).unwrap();
        assert_eq!(wide.crop(300.0, 300.0), [0.25, 0.0, 0.5, 1.0]);
        assert_eq!(wide.crop(400.0, 200.0), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(wide.crop(400.0, 100.0), [0.0, 0.25, 1.0, 0.5]);
        assert!(Picture::new(2, 2, vec![0; 3]).is_none());
        assert!(Picture::new(0, 2, Vec::new()).is_none());
    }

    /// A `w`×`h` picture with the alpha `f` gives each pixel.
    fn picture(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Frame {
        let rgba = (0..w * h)
            .flat_map(|i| [200, 100, 150, f(i % w, i / w)])
            .collect();
        Frame::new(w, h, rgba).unwrap()
    }

    /// Distance from the nearest side of a `w`×`h` picture.
    fn depth(x: u32, y: u32, w: u32, h: u32) -> u32 {
        x.min(y).min(w - 1 - x).min(h - 1 - y)
    }

    /// In a corner `r` across of a square picture `side` across.
    fn in_corner(x: u32, y: u32, side: u32, r: u32) -> bool {
        !(r..side - r).contains(&x) && !(r..side - r).contains(&y)
    }

    fn mask_at(f: &Frame, x: f32, y: f32) -> u8 {
        let m = f.mask().expect("mask");
        let (x, y) = (
            (x * m.width as f32) as usize,
            (y * m.height as f32) as usize,
        );
        m.data[y * m.width as usize + x]
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.011
    }

    #[test]
    fn a_border_to_the_edge_needs_no_mask() {
        let f = picture(
            200,
            200,
            |x, y| if depth(x, y, 200, 200) < 10 { 255 } else { 0 },
        );
        assert!(f.mask().is_none());
        let e = f.edges();
        assert!(
            [e.left, e.top, e.right, e.bottom]
                .iter()
                .all(|&v| near(v, 0.05))
        );
        assert!(!e.has_plate(Side::Bottom));
    }

    #[test]
    fn empty_margins_are_cut_off() {
        let f = picture(240, 200, |x, y| match (x, y) {
            (20..220, 10..190) if !(30..210).contains(&x) || !(20..180).contains(&y) => 255,
            // A faint glow all around does not count.
            _ => (x < 20) as u8 * 9,
        });
        assert_eq!((f.width(), f.height()), (200, 180));
        assert!(near(f.edges().left, 0.05));
    }

    #[test]
    fn video_outside_a_rounded_border_is_hidden() {
        // A ring touching the sides: its corners are outside.
        let f = picture(300, 300, |x, y| {
            let r = ((x as f32 - 149.5).powi(2) + (y as f32 - 149.5).powi(2)).sqrt();
            if (130.0..150.0).contains(&r) { 255 } else { 0 }
        });
        assert_eq!(mask_at(&f, 0.02, 0.02), 0);
        assert_eq!(mask_at(&f, 0.98, 0.98), 0);
        assert_eq!(mask_at(&f, 0.5, 0.5), 255);
        // The cut runs inside the border, not along either side of it.
        assert_eq!(mask_at(&f, 0.01, 0.5), 0);
        assert_eq!(mask_at(&f, 0.062, 0.5), 255);
        assert!(near(f.edges().left, 0.065));
    }

    #[test]
    fn soft_shadows_and_ornaments_do_not_fool_it() {
        // Ornaments at the corners reach past the border, a shadow surrounds it.
        let f = picture(300, 300, |x, y| {
            let d = depth(x, y, 300, 300);
            let corner = in_corner(x, y, 300, 40);
            match d {
                _ if corner => 255,
                0..12 => 90,
                12..24 => 255,
                _ => 0,
            }
        });
        assert_eq!(mask_at(&f, 0.5, 0.01), 0, "under the shadow");
        assert_eq!(mask_at(&f, 0.5, 0.5), 255);
        assert!(near(f.edges().top, 0.08));
    }

    #[test]
    fn small_gaps_in_the_border_are_closed() {
        // Dashes 12 px long and 4 px apart, 10 px in from the edge. Marks on
        // the edges keep the margin from being cut off.
        let f = picture(400, 400, |x, y| {
            let d = depth(x, y, 400, 400);
            let along = if y == d || y == 399 - d { x } else { y };
            let corner = in_corner(x, y, 400, 30);
            let dash = (10..22).contains(&d) && (corner || along % 16 < 12);
            let mark = d == 0 && (190..210).contains(&along);
            if dash || mark { 255 } else { 0 }
        });
        assert_eq!((f.width(), f.height()), (400, 400));
        assert_eq!(mask_at(&f, 0.5, 0.5), 255);
        assert_eq!(mask_at(&f, 0.3, 0.005), 0);
        assert_eq!(mask_at(&f, 0.005, 0.3), 0);
    }

    #[test]
    fn a_wide_open_frame_is_left_alone() {
        // Only corner ornaments: there is no outside.
        let f = picture(
            200,
            200,
            |x, y| {
                if in_corner(x, y, 200, 40) { 255 } else { 0 }
            },
        );
        assert!(f.mask().is_none());
        assert_eq!(f.edges(), FrameEdges::default());
    }

    #[test]
    fn a_name_plate_is_found() {
        // A window, a divider at 80%, and a see-through plate under it.
        let f = picture(300, 360, |x, y| {
            if depth(x, y, 300, 360) < 12 || (288..294).contains(&y) {
                255
            } else {
                0
            }
        });
        let e = f.edges();
        assert!(near(e.bottom, 0.2) && near(e.top, 0.033));
        assert!(e.has_plate(Side::Bottom) && !e.has_plate(Side::Top));
        assert_eq!(mask_at(&f, 0.5, 0.5), 255);
        assert_eq!(mask_at(&f, 0.5, 0.9), 0, "no video in the plate");
    }

    #[test]
    fn haze_is_cleaned_off_and_ornaments_measured() {
        // Garlands 40 px deep over most of the top; a film over the window.
        let f = picture(200, 200, |x, y| match depth(x, y, 200, 200) {
            0..10 => 252,
            _ if y < 40 && (30..170).contains(&x) => 252,
            _ => 20,
        });
        let alpha = |x: usize, y: usize| f.rgba()[(y * 200 + x) * 4 + 3];
        assert_eq!((alpha(100, 100), alpha(2, 100)), (0, 255));
        assert!(near(f.info().edges.top, 0.05) && near(f.info().clear.top, 0.2));
        assert!(near(f.info().clear.left, 0.05));
    }

    #[test]
    fn a_solid_picture_has_no_border() {
        let f = picture(50, 50, |_, _| 255);
        assert_eq!(f.edges(), FrameEdges::default());
        assert!(f.mask().is_none());
    }
}
