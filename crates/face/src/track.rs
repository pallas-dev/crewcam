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
//! - falls back to the whole frame when nobody has been seen for a while.
//!
//! Internally positions are in frame-height units (x in `0..aspect`, y in
//! `0..1`) so that distances mean the same on both axes.

use crate::Rect;

/// How a face is placed in the crop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    /// Face box height as a fraction of the crop height (bigger = tighter).
    pub face_height: f32,
    /// Face center position from the crop top, as a fraction of crop height.
    pub face_y: f32,
    /// Smallest crop height as a fraction of the frame height. Limits zoom
    /// so a small webcam face is not blown up into a blur.
    pub min_crop: f32,
}

impl Default for Framing {
    fn default() -> Self {
        Self {
            face_height: 0.36,
            face_y: 0.42,
            min_crop: 0.14,
        }
    }
}

/// A detection this close (in face heights) to the followed face is the same person.
const MATCH_DISTANCE: f32 = 1.2;
/// Keep following a missing face this long before switching to someone else (s).
const KEEP_LOST: f64 = 1.5;
/// Show the whole frame after no face for this long (s).
const RELEASE: f64 = 4.0;
/// Easing time constant (s).
const EASE: f64 = 0.28;
/// The crop only moves once the ideal crop is this far away (fraction of crop height).
const DEAD_ZONE: f32 = 0.07;
/// How much of each new detection is blended into the followed face box.
const BOX_BLEND: f32 = 0.5;

#[derive(Debug, Clone, Copy)]
struct Followed {
    face: Rect,
    last_seen: f64,
}

/// Face-following crop for one video source.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    pub framing: Framing,
    followed: Option<Followed>,
    /// Crop the view is easing towards.
    goal: Option<Rect>,
    /// Crop shown right now.
    current: Option<Rect>,
    last_t: Option<f64>,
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
                let o = followed.face;
                followed.face = Rect {
                    x: lerp(o.x, f.x, BOX_BLEND),
                    y: lerp(o.y, f.y, BOX_BLEND),
                    w: lerp(o.w, f.w, BOX_BLEND),
                    h: lerp(o.h, f.h, BOX_BLEND),
                };
                followed.last_seen = t;
                return;
            }
            if t - followed.last_seen < KEEP_LOST {
                return;
            }
        }
        // Start following the biggest face.
        if let Some(f) = faces.iter().max_by(|a, b| a.area().total_cmp(&b.area())) {
            self.followed = Some(Followed {
                face: *f,
                last_seen: t,
            });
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
        self.followed.is_some_and(|f| t - f.last_seen < RELEASE)
    }

    /// The ideal crop right now, before easing.
    fn ideal(&self, out_aspect: f32, frame_aspect: f32, t: f64) -> Rect {
        let max_h = max_height(out_aspect, frame_aspect);
        match self.followed.filter(|f| t - f.last_seen < RELEASE) {
            Some(f) => {
                let fr = &self.framing;
                let h = (f.face.h / fr.face_height.max(0.05)).clamp(fr.min_crop.min(max_h), max_h);
                let (cx, fcy) = f.face.center();
                // Face center sits `face_y` down from the top.
                let cy = fcy - fr.face_y * h + h / 2.0;
                place(cx, cy, h, out_aspect, frame_aspect)
            }
            None => place(frame_aspect / 2.0, 0.5, max_h, out_aspect, frame_aspect),
        }
    }

    /// Crop to show at time `t` for an output of `out_aspect` (w / h), in
    /// normalized coordinates of a frame with `frame_aspect` (w / h).
    pub fn crop(&mut self, out_aspect: f32, frame_aspect: f32, t: f64) -> Rect {
        let out_aspect = out_aspect.max(0.05);
        let ideal = self.ideal(out_aspect, frame_aspect, t);

        // A different output shape (preset change) snaps straight to the new crop.
        let shape_changed = self
            .current
            .is_some_and(|c| (c.w / c.h - out_aspect).abs() > 0.01);
        if shape_changed {
            self.goal = None;
            self.current = None;
        }

        let goal = match self.goal {
            Some(g) => {
                let (gx, gy) = g.center();
                let (ix, iy) = ideal.center();
                let limit = DEAD_ZONE * g.h;
                let moved = (gx - ix).abs() > limit
                    || (gy - iy).abs() > limit
                    || (g.h - ideal.h).abs() > limit;
                if moved { ideal } else { g }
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
                let (cx, cy) = c.center();
                let (gx, gy) = goal.center();
                place(
                    lerp(cx, gx, k),
                    lerp(cy, gy, k),
                    lerp(c.h, goal.h, k),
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

    const WIDE: f32 = 16.0 / 9.0;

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
