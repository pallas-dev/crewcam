//! Turns face detections into a steady, face-following crop.
//!
//! Detections arrive a few times a second and jitter by a few pixels, and a
//! face is sometimes missed for a moment (turned head, hand in front). The
//! tracker:
//!
//! - follows **one** person: it keeps matching the face it already follows
//!   and only switches after that face has been gone for a while;
//! - frames that face head-and-shoulders at the slot's aspect ratio;
//! - ignores small movements (dead zone) and eases into big ones, so the
//!   crop does not wobble;
//! - judges the face size by a trimmed mean of the last few detections, and
//!   zooms only on a clear, lasting change, slower than it pans: detected
//!   boxes swing ±10% or more from one look to the next, and following that
//!   made the zoom pump in and out;
//! - falls back to the whole frame, or to [`Tracker::home`], when nobody has
//!   been seen for a while.
//!
//! Internally positions are in frame-height units (x in `0..aspect`, y in
//! `0..1`) so that distances mean the same on both axes.

use crate::Rect;
use std::collections::VecDeque;

/// How a face is placed in the crop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    /// Face box height as a fraction of the crop height (bigger = tighter).
    pub face_height: f32,
    /// Face center position from the crop's left and top, as a fraction of its
    /// width and height.
    pub face_x: f32,
    pub face_y: f32,
    /// Smallest crop height as a fraction of the frame height. Limits zoom
    /// so a small webcam face is not blown up into a blur.
    pub min_crop: f32,
}

impl Default for Framing {
    fn default() -> Self {
        Self {
            face_height: 0.36,
            face_x: 0.5,
            face_y: 0.42,
            min_crop: 0.14,
        }
    }
}

impl Framing {
    /// The default framing with faces `face_height` tall, moved into what is
    /// left visible of the crop with `covered` hidden on each side: left, top,
    /// right and bottom, as fractions of the crop's width and height.
    pub fn within(face_height: f32, [l, t, r, b]: [f32; 4]) -> Self {
        let base = Self::default();
        let (w, h) = ((1.0 - l - r).max(0.2), (1.0 - t - b).max(0.2));
        Self {
            face_height: face_height * w.min(h),
            face_x: l + base.face_x * w,
            face_y: t + base.face_y * h,
            ..base
        }
    }
}

/// A detection this close (in face heights) to the followed face is the same person.
const MATCH_DISTANCE: f32 = 1.2;
/// Keep following a missing face this long before switching to someone else (s).
const KEEP_LOST: f64 = 1.5;
/// Show the whole frame after no face for this long (s).
const RELEASE: f64 = 4.0;
/// With a [`Tracker::home`] to go back to, a face is only framed once seen this
/// many times, and kept in view this long after it was last seen (s): where
/// the detector finds an avatar just now and then, the view must not keep
/// zooming in and out.
const HOME_SEEN: usize = 4;
const HOME_RELEASE: f64 = 12.0;
/// Easing time constant for panning (s).
const EASE: f64 = 0.28;
/// Easing time constant for zooming (s): slower, a size change is never sudden.
const ZOOM_EASE: f64 = 0.7;
/// The crop only pans once the ideal crop is this far away (fraction of crop height).
const DEAD_ZONE: f32 = 0.07;
/// The crop only zooms once the ideal height differs by this fraction.
const ZOOM_DEAD_ZONE: f32 = 0.15;
/// How much of each new detection's position is blended into the followed face.
const BOX_BLEND: f32 = 0.5;
/// Detections whose size is pooled (at 4 a second, ~2.25 s).
const SIZE_HISTORY: usize = 9;
/// Of those, this many of the biggest and of the smallest are left out.
const SIZE_TRIM: usize = 2;
/// Time constant of the slower size estimate that decides when to zoom (s).
const SIZE_SLOW: f64 = 1.0;
/// Once a zoom starts (or a new face is followed), the crop height follows
/// the size this long, then holds again (s).
const ZOOM_FOLLOW: f64 = 2.5;

#[derive(Debug, Clone)]
struct Followed {
    /// Blended position, pooled size.
    face: Rect,
    last_seen: f64,
    /// Latest detected sizes (w, h), oldest first.
    sizes: VecDeque<(f32, f32)>,
    /// The pooled height, smoothed further: when it is clearly off, zoom.
    slow_h: f32,
}

impl Followed {
    fn new(face: Rect, t: f64) -> Self {
        Self {
            face,
            last_seen: t,
            sizes: VecDeque::from([(face.w, face.h)]),
            slow_h: face.h,
        }
    }

    /// Takes in a detection of the same face.
    fn see(&mut self, f: &Rect, t: f64) {
        if self.sizes.len() == SIZE_HISTORY {
            self.sizes.pop_front();
        }
        self.sizes.push_back((f.w, f.h));
        let (w, h) = (
            trimmed_mean(self.sizes.iter().map(|s| s.0)),
            trimmed_mean(self.sizes.iter().map(|s| s.1)),
        );
        let (ox, oy) = self.face.center();
        let (fx, fy) = f.center();
        let (cx, cy) = (lerp(ox, fx, BOX_BLEND), lerp(oy, fy, BOX_BLEND));
        self.face = Rect {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
        };
        let k = (1.0 - (-(t - self.last_seen).max(0.0) / SIZE_SLOW).exp()) as f32;
        self.slow_h = lerp(self.slow_h, h, k);
        self.last_seen = t;
    }
}

/// Face-following crop for one video source.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    pub framing: Framing,
    /// Crop to show while no face is framed (normalized, of the output's
    /// shape), instead of the whole frame.
    pub home: Option<Rect>,
    followed: Option<Followed>,
    /// Crop the view is easing towards.
    goal: Option<Rect>,
    /// Crop shown right now.
    current: Option<Rect>,
    /// Until when the crop height follows the face size (see [`ZOOM_FOLLOW`]).
    zoom_until: f64,
    last_t: Option<f64>,
}

/// Mean of `values` without the [`SIZE_TRIM`] biggest and smallest, once
/// there are enough of them to spare; outliers (a hand, the other model's
/// box) drop out and the rest averages the jitter down.
fn trimmed_mean(values: impl Iterator<Item = f32>) -> f32 {
    let mut v: Vec<f32> = values.collect();
    v.sort_by(f32::total_cmp);
    if v.len() <= 2 * SIZE_TRIM {
        // Too few to trim: the median, which no single outlier moves far.
        return v.get(v.len() / 2).copied().unwrap_or(0.0);
    }
    let kept = &v[SIZE_TRIM..v.len() - SIZE_TRIM];
    kept.iter().sum::<f32>() / kept.len().max(1) as f32
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn to_units(r: &Rect, aspect: f32) -> Rect {
    Rect {
        x: r.x * aspect,
        y: r.y,
        w: r.w * aspect,
        h: r.h,
    }
}

fn to_normalized(r: &Rect, aspect: f32) -> Rect {
    Rect {
        x: r.x / aspect,
        y: r.y,
        w: r.w / aspect,
        h: r.h,
    }
}

/// Crop of height `h`, centered at (`cx`, `cy`), pushed inside the frame.
fn place(cx: f32, cy: f32, h: f32, out_aspect: f32, frame_aspect: f32) -> Rect {
    let w = h * out_aspect;
    Rect {
        x: (cx - w / 2.0).clamp(0.0, (frame_aspect - w).max(0.0)),
        y: (cy - h / 2.0).clamp(0.0, (1.0 - h).max(0.0)),
        w,
        h,
    }
}

/// Tallest crop of `out_aspect` that fits in the frame.
fn max_height(out_aspect: f32, frame_aspect: f32) -> f32 {
    (frame_aspect / out_aspect).min(1.0)
}

impl Tracker {
    pub fn new(framing: Framing) -> Self {
        Self {
            framing,
            ..Self::default()
        }
    }

    /// Feeds one round of detections (normalized, as from
    /// [`FaceDetector::detect`](crate::FaceDetector::detect)) taken at time `t`
    /// (seconds) from a frame `frame_aspect` = width / height.
    pub fn update(&mut self, faces: &[Rect], frame_aspect: f32, t: f64) {
        let faces: Vec<Rect> = faces.iter().map(|f| to_units(f, frame_aspect)).collect();
        if let Some(followed) = &mut self.followed {
            let (fx, fy) = followed.face.center();
            let reach = followed.face.h.max(0.02) * MATCH_DISTANCE;
            let nearest = faces
                .iter()
                .map(|f| {
                    let (x, y) = f.center();
                    (f, ((x - fx).powi(2) + (y - fy).powi(2)).sqrt())
                })
                .filter(|(_, d)| *d <= reach)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((f, _)) = nearest {
                followed.see(f, t);
                return;
            }
            if t - followed.last_seen < KEEP_LOST {
                return;
            }
        }
        // Start following the biggest face.
        if let Some(f) = faces.iter().max_by(|a, b| a.area().total_cmp(&b.area())) {
            self.followed = Some(Followed::new(*f, t));
            self.zoom_until = t + ZOOM_FOLLOW;
        }
    }

    /// Jumps straight to the next crop instead of easing there (e.g. when a
    /// hidden slot shows again, so it does not zoom in on air).
    pub fn snap(&mut self) {
        self.goal = None;
        self.current = None;
    }

    /// Whether a face is being followed at time `t`.
    pub fn has_face(&self, t: f64) -> bool {
        self.followed
            .as_ref()
            .is_some_and(|f| t - f.last_seen < RELEASE)
    }

    /// The face to frame at time `t`, if any.
    fn framed(&self, t: f64) -> Option<&Followed> {
        self.followed.as_ref().filter(|f| match self.home {
            Some(_) => f.sizes.len() >= HOME_SEEN && t - f.last_seen < HOME_RELEASE,
            None => t - f.last_seen < RELEASE,
        })
    }

    /// Crop height that frames a face `face_h` tall.
    fn crop_height(&self, face_h: f32, max_h: f32) -> f32 {
        let fr = &self.framing;
        (face_h / fr.face_height.max(0.05)).clamp(fr.min_crop.min(max_h), max_h)
    }

    /// The ideal crop right now, before easing; with `height`, the best crop
    /// of that height instead.
    fn ideal(&self, out_aspect: f32, frame_aspect: f32, t: f64, height: Option<f32>) -> Rect {
        let max_h = max_height(out_aspect, frame_aspect);
        match self.framed(t) {
            Some(f) => {
                let fr = &self.framing;
                let h = height.unwrap_or_else(|| self.crop_height(f.face.h, max_h));
                let (cx, fcy) = f.face.center();
                // Face center sits `face_x`, `face_y` from the top left.
                let cx = cx + (0.5 - fr.face_x) * h * out_aspect;
                let cy = fcy + (0.5 - fr.face_y) * h;
                place(cx, cy, h, out_aspect, frame_aspect)
            }
            None => place(
                frame_aspect / 2.0,
                0.5,
                height.unwrap_or(max_h),
                out_aspect,
                frame_aspect,
            ),
        }
    }

    /// Crop to show at time `t` for an output of `out_aspect` (w / h), in
    /// normalized coordinates of a frame with `frame_aspect` (w / h).
    pub fn crop(&mut self, out_aspect: f32, frame_aspect: f32, t: f64) -> Rect {
        let out_aspect = out_aspect.max(0.05);
        let ideal = self.ideal(out_aspect, frame_aspect, t, None);

        // A different output shape (preset change) snaps straight to the new crop.
        let shape_changed = self
            .current
            .is_some_and(|c| (c.w / c.h - out_aspect).abs() > 0.01);
        if shape_changed {
            self.goal = None;
            self.current = None;
        }

        let home = self.home.filter(|_| self.framed(t).is_none());
        let goal = match self.goal {
            // Shown exactly as it is, however little it differs.
            _ if home.is_some() => home.map_or(ideal, |h| to_units(&h, frame_aspect)),
            Some(g) => {
                // Zoom and pan are judged apart: the zoom only on a clear
                // size change, the position against the crop at the height
                // kept, so the face sits where the framing wants it.
                // The slow size estimate decides when to zoom; then the
                // height follows the size for a while, so the zoom goes all
                // the way instead of stopping at the first step. A newly
                // followed face starts out following, while its size pools.
                let max_h = max_height(out_aspect, frame_aspect);
                let slow = match self.framed(t) {
                    Some(f) => self.crop_height(f.slow_h, max_h),
                    None => ideal.h,
                };
                if (g.h - slow).abs() > ZOOM_DEAD_ZONE * g.h {
                    self.zoom_until = t + ZOOM_FOLLOW;
                }
                let zoom = t < self.zoom_until && (g.h - ideal.h).abs() > 0.01 * g.h;
                let at = if zoom {
                    ideal
                } else {
                    self.ideal(out_aspect, frame_aspect, t, Some(g.h))
                };
                let (gx, gy) = g.center();
                let (ix, iy) = at.center();
                let limit = DEAD_ZONE * g.h;
                let pan = (gx - ix).abs() > limit || (gy - iy).abs() > limit;
                if zoom || pan { at } else { g }
            }
            None => ideal,
        };
        self.goal = Some(goal);

        let dt = self.last_t.map_or(0.0, |last| (t - last).max(0.0));
        self.last_t = Some(t);
        let current = match self.current {
            None => goal,
            Some(c) => {
                let k = (1.0 - (-dt / EASE).exp()) as f32;
                let kz = (1.0 - (-dt / ZOOM_EASE).exp()) as f32;
                let (cx, cy) = c.center();
                let (gx, gy) = goal.center();
                place(
                    lerp(cx, gx, k),
                    lerp(cy, gy, k),
                    lerp(c.h, goal.h, kz),
                    out_aspect,
                    frame_aspect,
                )
            }
        };
        self.current = Some(current);
        to_normalized(&current, frame_aspect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_covered_side_moves_the_face_into_view() {
        let face = Rect {
            x: 0.45,
            y: 0.45,
            w: 0.05,
            h: 0.1,
        };
        let place = |covered| {
            let mut t = Tracker::new(Framing::within(0.4, covered));
            t.update(&[face], 16.0 / 9.0, 0.0);
            let c = t.crop(1.0, 16.0 / 9.0, 0.0);
            let (x, y) = face.center();
            ((x - c.x) / c.w, (y - c.y) / c.h, face.h / c.h)
        };
        let (x, y, h) = place([0.0; 4]);
        assert!((x - 0.5).abs() < 0.01 && (y - 0.42).abs() < 0.01 && (h - 0.4).abs() < 0.01);
        // Covered at the top and right: down, to the left, and smaller.
        let (x, y, h) = place([0.0, 0.2, 0.1, 0.0]);
        assert!((x - 0.45).abs() < 0.01, "{x}");
        assert!((y - (0.2 + 0.42 * 0.8)).abs() < 0.01, "{y}");
        assert!((h - 0.32).abs() < 0.01, "{h}");
    }

    const WIDE: f32 = 16.0 / 9.0;

    #[test]
    fn a_home_crop_is_shown_until_a_face_is_sure_and_after_it_is_gone() {
        let home = Rect {
            x: 0.6,
            y: 0.3,
            w: 0.7 / WIDE,
            h: 0.7,
        };
        let mut tr = Tracker {
            home: Some(home),
            ..Tracker::default()
        };
        let same = |a: Rect, b: Rect| close(a.x, b.x) && close(a.y, b.y) && close(a.h, b.h);
        assert!(same(tr.crop(1.0, WIDE, 0.0), home), "nobody yet");
        // One look that finds something is not enough to leave it.
        let f = face(0.85, 0.7, 0.15);
        tr.update(&[f], WIDE, 0.0);
        let step = |tr: &mut Tracker, from: f64, to: f64, faces: &[Rect]| {
            let mut c = home;
            for i in 0..((to - from) * 60.0) as usize {
                let t = from + i as f64 / 60.0;
                if i % 15 == 0 {
                    tr.update(faces, WIDE, t);
                }
                c = tr.crop(1.0, WIDE, t);
            }
            c
        };
        assert!(same(step(&mut tr, 0.0, 3.0, &[]), home));
        // Seen steadily, it is framed at the size any other slot gets.
        let c = step(&mut tr, 3.0, 10.0, &[f]);
        let mut other = Tracker::default();
        let want = step(&mut other, 3.0, 10.0, &[f]);
        assert!(close(c.h, want.h) && c.h < 0.5, "{c:?} {want:?}");
        // Lost for a while: still there. Gone for good: back home.
        assert!(close(step(&mut tr, 10.0, 18.0, &[]).h, c.h));
        assert!(same(step(&mut tr, 18.0, 30.0, &[]), home));
    }

    fn face(cx: f32, cy: f32, h: f32) -> Rect {
        // Square face box of height `h` (normalized) on a 16:9 frame.
        let w = h / WIDE;
        Rect {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    /// Deterministic noise in -1..1.
    struct Noise(u64);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
        }
    }

    /// Runs `secs` of a face whose detected height is `h(t, noise)` at 4 Hz,
    /// with the crop drawn at 60 fps; returns (time, crop height) per frame.
    fn run(
        seed: u64,
        secs: f64,
        center: (f32, f32),
        mut h: impl FnMut(f64, &mut Noise) -> f32,
    ) -> Vec<(f64, f32)> {
        let mut t = Tracker::default();
        let mut noise = Noise(seed);
        let mut out = Vec::new();
        let mut next_detect = 0.0;
        let mut now = 0.0;
        while now < secs {
            if now >= next_detect {
                let fh = h(now, &mut noise);
                let (cx, cy) = (
                    center.0 + noise.next() * 0.003,
                    center.1 + noise.next() * 0.003,
                );
                t.update(&[face(cx, cy, fh)], WIDE, now);
                next_detect += 0.25;
            }
            out.push((now, t.crop(1.0, WIDE, now).h));
            now += 1.0 / 60.0;
        }
        out
    }

    /// How often the zoom turns around (grows, then shrinks, â¦), ignoring
    /// sub-0.1% wiggles, and the spread of crop heights, after `from` seconds.
    fn pumping(samples: &[(f64, f32)], from: f64, until: f64, min: f32) -> (usize, f32) {
        let hs: Vec<f32> = samples
            .iter()
            .filter(|s| s.0 >= from && s.0 < until)
            .map(|s| s.1)
            .collect();
        let (mut turns, mut dir) = (0, 0i8);
        let mut anchor = hs[0];
        for &h in &hs {
            let d = h - anchor;
            if d.abs() < anchor * min {
                continue;
            }
            let now = if d > 0.0 { 1 } else { -1 };
            if dir != 0 && now != dir {
                turns += 1;
            }
            dir = now;
            anchor = h;
        }
        let (lo, hi) = hs
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
        let mean = hs.iter().sum::<f32>() / hs.len() as f32;
        (turns, (hi - lo) / mean)
    }

    #[test]
    fn noisy_face_sizes_do_not_pump_the_zoom() {
        // Box height jitters ±12%, and one detection in ten is 35% too big
        // (the other model, a hand, a turned head).
        for seed in 1..=20 {
            let samples = run(seed, 20.0, (0.5, 0.45), |_, n| {
                let outlier = n.next() > 0.8;
                0.2 * (1.0 + 0.12 * n.next()) * if outlier { 1.35 } else { 1.0 }
            });
            // Steady state, once the size has been pooled and eased into.
            let (turns, spread) = pumping(&samples, 4.0, f64::MAX, 0.001);
            let (e1, es) = pumping(&samples, 0.0, 4.0, 0.001);
            let (early, _) = pumping(&samples, 0.0, 4.0, 0.02);
            println!(
                "seed {seed}: settling {e1} turns, spread {:.1}%",
                es * 100.0
            );
            assert!(early <= 2, "seed {seed}: {early} turns while settling");
            println!(
                "seed {seed}: {turns} zoom turns, spread {:.1}%",
                spread * 100.0
            );
            assert!(turns <= 1, "seed {seed}: zoom turned around {turns} times");
            assert!(
                spread < 0.05,
                "seed {seed}: crop height spread {:.1}%",
                spread * 100.0
            );
        }
    }

    #[test]
    fn real_size_changes_are_still_followed() {
        // Leaning in: the face grows 50% at 5 s.
        let samples = run(7, 12.0, (0.5, 0.45), |t, n| {
            let base = if t < 5.0 { 0.2 } else { 0.3 };
            base * (1.0 + 0.08 * n.next())
        });
        let before = samples.iter().rev().find(|s| s.0 < 5.0).unwrap().1;
        let after = samples.last().unwrap().1;
        let fr = Framing::default();
        assert!(
            (before - 0.2 / fr.face_height).abs() / before < 0.06,
            "before {before}"
        );
        assert!(
            (after - 0.3 / fr.face_height).abs() / after < 0.06,
            "after {after}"
        );
        // Got most of the way within 3 s of the change.
        let at8 = samples.iter().find(|s| s.0 >= 8.0).unwrap().1;
        assert!((at8 - before) / (after - before) > 0.8, "only {at8} by 8 s");
    }

    #[test]
    fn no_face_shows_the_whole_frame() {
        let mut t = Tracker::default();
        let c = t.crop(WIDE, WIDE, 0.0);
        assert!(close(c.x, 0.0) && close(c.y, 0.0) && close(c.w, 1.0) && close(c.h, 1.0));
        // Square output: centered, full height.
        let mut t = Tracker::default();
        let c = t.crop(1.0, WIDE, 0.0);
        assert!(close(c.h, 1.0) && close(c.x + c.w / 2.0, 0.5));
    }

    #[test]
    fn frames_the_face_head_and_shoulders() {
        let mut t = Tracker::default();
        t.update(&[face(0.7, 0.4, 0.2)], WIDE, 0.0);
        let c = t.crop(1.0, WIDE, 0.0);
        let fr = Framing::default();
        assert!(close(c.h, 0.2 / fr.face_height));
        // Square in pixels: w (normalized) * 16/9 == h.
        assert!(close(c.w * WIDE, c.h));
        assert!(close(c.x + c.w / 2.0, 0.7));
        assert!(close((0.4 - c.y) / c.h, fr.face_y));
    }

    #[test]
    fn crop_stays_inside_the_frame() {
        let mut t = Tracker::default();
        t.update(&[face(0.98, 0.05, 0.15)], WIDE, 0.0);
        let c = t.crop(1.0, WIDE, 0.0);
        assert!(c.x >= 0.0 && c.y >= 0.0);
        assert!(c.x + c.w <= 1.0 + 1e-4 && c.y + c.h <= 1.0 + 1e-4);
    }

    #[test]
    fn tiny_faces_are_not_over_zoomed() {
        let mut t = Tracker::default();
        t.update(&[face(0.5, 0.5, 0.01)], WIDE, 0.0);
        let c = t.crop(1.0, WIDE, 0.0);
        assert!(close(c.h, Framing::default().min_crop));
    }

    #[test]
    fn ignores_jitter_but_follows_real_moves() {
        let mut t = Tracker::default();
        t.update(&[face(0.5, 0.5, 0.2)], WIDE, 0.0);
        let first = t.crop(1.0, WIDE, 0.0);
        // A couple of pixels of detection noise: crop must not move at all.
        t.update(&[face(0.503, 0.498, 0.201)], WIDE, 0.25);
        let still = t.crop(1.0, WIDE, 0.25);
        assert!(close(first.x, still.x) && close(first.y, still.y) && close(first.h, still.h));
        assert!((first.x - still.x).abs() < 1e-5);
        // A real move: the crop eases over, reaching it after a while.
        for i in 0..8 {
            t.update(&[face(0.7, 0.5, 0.2)], WIDE, 0.5 + i as f64 * 0.25);
        }
        let mid = t.crop(1.0, WIDE, 2.3);
        let later = t.crop(1.0, WIDE, 4.0);
        assert!(mid.x > first.x);
        assert!(close(later.x + later.w / 2.0, 0.7));
    }

    #[test]
    fn eases_instead_of_jumping() {
        let mut t = Tracker::default();
        t.update(&[face(0.3, 0.5, 0.2)], WIDE, 0.0);
        // The view is redrawn ~15 times a second.
        let mut now = 0.0;
        let mut a = t.crop(1.0, WIDE, now);
        while now < 2.0 {
            now += 0.066;
            a = t.crop(1.0, WIDE, now);
        }
        t.update(&[face(0.7, 0.5, 0.2)], WIDE, now); // after KEEP_LOST: switches
        let b = t.crop(1.0, WIDE, now + 0.066);
        let jump = (b.x - a.x).abs();
        assert!(jump > 0.0 && jump < 0.4 * 0.5, "moved {jump}");
    }

    #[test]
    fn sticks_with_the_same_person() {
        let mut t = Tracker::default();
        let small = face(0.25, 0.5, 0.15);
        let big = face(0.75, 0.5, 0.3);
        t.update(&[small], WIDE, 0.0);
        // Someone bigger shows up: keep following the first person.
        t.update(&[small, big], WIDE, 0.25);
        let c = t.crop(1.0, WIDE, 0.25);
        assert!(c.x + c.w / 2.0 < 0.5);
        // First person missed briefly: still followed.
        t.update(&[big], WIDE, 0.5);
        let c = t.crop(1.0, WIDE, 0.5);
        assert!(c.x + c.w / 2.0 < 0.5);
        // Gone for longer than KEEP_LOST: switch to who is there.
        t.update(&[big], WIDE, 2.0);
        assert!(t.followed.unwrap().face.center().0 > 0.5 * WIDE);
    }

    #[test]
    fn releases_to_full_frame_when_nobody_is_seen() {
        let mut t = Tracker::default();
        t.update(&[face(0.5, 0.5, 0.2)], WIDE, 0.0);
        assert!(t.has_face(1.0));
        assert!(!t.has_face(RELEASE + 0.1));
        let mut c = t.crop(WIDE, WIDE, 0.0);
        for i in 1..=40 {
            c = t.crop(WIDE, WIDE, RELEASE + i as f64 * 0.1);
        }
        assert!(close(c.h, 1.0) && close(c.w, 1.0));
    }

    #[test]
    fn output_shape_change_snaps() {
        let mut t = Tracker::default();
        t.update(&[face(0.5, 0.5, 0.2)], WIDE, 0.0);
        t.crop(1.0, WIDE, 0.0);
        let c = t.crop(WIDE, WIDE, 0.1);
        assert!(close(c.w * WIDE / c.h, WIDE));
    }
}
