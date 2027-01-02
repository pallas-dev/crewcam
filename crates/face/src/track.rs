//! Turns face detections into a steady, face-following crop.
//!
//! Detections arrive a few times a second and jitter by a few pixels, and a
//! face is sometimes missed for a moment (turned head, hand in front). The
//! tracker:
//!
//! - follows **one** person, whoever is most likely the streamer: real people
//!   before drawn ones, and faces where webcams usually are (the lower
//!   corners, or big in the middle) before the rest;
//! - keeps matching the face it already follows, and only switches after that
//!   face has been gone for a while and, as [`Tracker::ignore`] asks, not to a
//!   face that merely popped up or that shared the picture with the followed
//!   one; or when a much likelier one turns out to be there to stay;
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

use crate::{Rect, Sort, scene::Change};
use std::collections::VecDeque;

/// A face in the picture, and what kind it is if that is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    pub rect: Rect,
    pub sort: Option<Sort>,
}

impl From<Rect> for Seen {
    fn from(rect: Rect) -> Self {
        Self { rect, sort: None }
    }
}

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

/// Faces not to switch to when the followed one is out of sight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ignore {
    /// Those that just appeared, like a video donation playing on the stream,
    /// until they have stayed for [`POP_UP`].
    pub pop_ups: bool,
    /// Those seen together with the followed face, so someone else: the others
    /// in a collab.
    pub guests: bool,
}

/// A face in a place it has not been before is a pop-up for this long (s).
const POP_UP: f64 = 15.0;
/// Someone seen together with the followed face takes over after all once
/// seen this many times longer (and than this long, s): then the first pick
/// was the passer-by.
const OUTSEEN: f64 = 3.0;
const BRIEFLY: f64 = 10.0;
/// With [`Ignore::pop_ups`], a box this many times bigger or smaller than the
/// followed face is something else on top of it.
const SAME_SIZE: f32 = 2.5;
/// The scene changed when this much of the picture did, all over and where
/// the followed face was.
const SCENE_CUT: f32 = 0.55;
/// When this much changed around the followed face, and well beyond it (moving
/// about changes up to a third there), something may have come
/// up on top of it: then only a face this close to it (in face heights) and at
/// most this many times bigger or smaller is it, or one a little further off
/// that is as good as the same size: they may just have moved.
const COVERED: f32 = 0.45;
const COVERED_BEYOND: f32 = 0.4;
const SAME_PLACE: f32 = 0.5;
const SAME_FACE: f32 = 1.5;
const MOVED_FACE: f32 = 1.3;
/// A face this much less likely the streamer than the followed one (see
/// [`rank`]) has to stay this many times longer to be followed.
const WORSE: f32 = 0.5;
const UNLIKELY: f64 = 4.0;
/// One this much likelier is followed instead, once it has been there for a
/// part of the time the followed one was seen, within these limits (s).
const BETTER: f32 = 0.3;
const BETTER_PART: f64 = 0.25;
const BETTER_AFTER: (f64, f64) = (3.0, 60.0);
/// With [`Ignore::pop_ups`], the first face to be followed has to be there
/// for this long (s) where no webcam is expected.
const SETTLED: f64 = 3.0;
const EXPECTED: f32 = 0.5;
/// Places remembered, and for how long after a face was last there (s).
const SPOTS: usize = 32;
const FORGET: f64 = 600.0;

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

/// A place where a face is or was.
#[derive(Debug, Clone)]
struct Spot {
    id: u64,
    face: Rect,
    sort: Option<Sort>,
    /// How long a face was there in all (s).
    seen: f64,
    /// When it last appeared, and when it was last there.
    since: f64,
    last: f64,
    /// Was there at the same time as the followed face.
    guest: bool,
}

#[derive(Debug, Clone)]
struct Followed {
    /// The [`Spot`] it is at.
    spot: u64,
    /// Blended position, pooled size.
    face: Rect,
    last_seen: f64,
    /// Latest detected sizes (w, h), oldest first.
    sizes: VecDeque<(f32, f32)>,
    /// The pooled height, smoothed further: when it is clearly off, zoom.
    slow_h: f32,
}

impl Followed {
    fn new(face: Rect, spot: u64, t: f64) -> Self {
        Self {
            spot,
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
    pub ignore: Ignore,
    /// Where the user said the face is, if they did (normalized); faces passed
    /// to [`Tracker::update`] are in it.
    pub region: Option<Rect>,
    followed: Option<Followed>,
    /// The one followed is no longer wanted, see [`Tracker::restart`].
    over: bool,
    /// Width / height of the frames.
    aspect: f32,
    /// Every face seen lately, the followed one's included.
    spots: Vec<Spot>,
    next_spot: u64,
    /// Who was followed before a pop-up that stayed took over.
    before: Option<u64>,
    /// When the scene last changed.
    cut_at: Option<f64>,
    /// The picture changed where the followed face was, which has not been
    /// seen in its place since.
    covered: bool,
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

/// From the centre of `r` to a point.
fn distance(r: &Rect, (x, y): (f32, f32)) -> f32 {
    let (cx, cy) = r.center();
    ((cx - x).powi(2) + (cy - y).powi(2)).sqrt()
}

/// Whether `f` can be the face last seen as `was`; `covered` when something may
/// have come up on top of it since.
fn same_face(f: &Rect, was: &Rect, covered: bool) -> bool {
    let d = distance(f, was.center()) / was.h.max(0.02);
    let size = |most| same_size(f.h, was.h, most);
    if covered {
        (d <= SAME_PLACE && size(SAME_FACE)) || (d <= MATCH_DISTANCE && size(MOVED_FACE))
    } else {
        d <= MATCH_DISTANCE && size(SAME_SIZE)
    }
}

/// Whether neither of two face heights is over `most` times the other.
fn same_size(a: f32, b: f32, most: f32) -> bool {
    (1.0 / most..=most).contains(&(a / b.max(1e-3)))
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

/// How likely a webcam is at `r` (normalized), from 0 to 1. While playing, it
/// is mostly in one of the lower corners; otherwise big and in the middle. In
/// the middle of a game a small face is rather part of the game.
fn place_rank(r: &Rect) -> f32 {
    let (x, y) = r.center();
    let side = x.min(1.0 - x);
    let corner = (side - 0.12).hypot(y - 0.8);
    let corner = 1.0 - ((corner - 0.2) / 0.5).clamp(0.0, 1.0);
    let middle = (x - 0.5).hypot(y - 0.5);
    let middle = 1.0 - ((middle - 0.15) / 0.35).clamp(0.0, 1.0);
    let size = ((r.h - 0.05) / 0.15).clamp(0.0, 1.0);
    corner.max(0.75 * middle * size)
}

/// How likely a face is the streamer's: real people before drawn ones, likely
/// places before others, and big before small. Only a face in an unlikely
/// place loses to a drawn one in a likely one.
fn rank(r: &Rect, sort: Option<Sort>) -> f32 {
    let human = f32::from(sort == Some(Sort::Human));
    human + 1.5 * place_rank(r) + 0.3 * (r.h / 0.5).min(1.0)
}

/// The same in a `region` the user set: whoever it was put around, so big for
/// it and in its middle (a little above, with the shoulders in it too). What
/// kind of face that is hardly matters.
fn rank_within(r: &Rect, sort: Option<Sort>, region: &Rect) -> f32 {
    let (x, y) = r.within(region).center();
    let off = (x - 0.5).hypot((y - 0.45).abs() - 0.05);
    let size = (r.h / region.h.max(0.01) * 3.5).min(1.0);
    0.3 * f32::from(sort == Some(Sort::Human)) + (1.0 - 2.0 * off).max(0.0) + size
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
    pub fn update<F: Into<Seen> + Copy>(&mut self, faces: &[F], frame_aspect: f32, t: f64) {
        self.aspect = frame_aspect;
        let (faces, sorts): (Vec<Rect>, Vec<Option<Sort>>) = faces
            .iter()
            .map(|f| (*f).into())
            .map(|f: Seen| (to_units(&f.rect, frame_aspect), f.sort))
            .unzip();
        let at = self.see_spots(&faces, &sorts, t);
        if self.over && self.follow_likeliest(&faces, &at, t) {
            self.before = None;
            self.over = false;
            self.snap();
            return;
        }
        let ignore = self.ignore;
        let covered = ignore.pop_ups && self.covered;
        if let Some(followed) = &mut self.followed {
            let (fx, fy) = followed.face.center();
            let near = followed.face.h.max(0.02) * SAME_PLACE;
            let reach = followed.face.h.max(0.02) * MATCH_DISTANCE;
            let was = followed.face;
            let nearest = faces
                .iter()
                .zip(&at)
                .filter(|(f, _)| !ignore.pop_ups || same_face(f, &was, covered))
                .map(|(f, id)| (f, *id, distance(f, (fx, fy))))
                .filter(|(_, id, d)| {
                    // Not someone known to be next to the followed face.
                    let guest = || self.spots.iter().any(|s| s.id == *id && s.guest);
                    *d <= reach && !(ignore.guests && *d > near && guest())
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((f, id, _)) = nearest {
                followed.see(f, t);
                followed.spot = id;
                self.covered = false;
                for s in &mut self.spots {
                    // A second box on the same face is no guest.
                    let apart = distance(&s.face, f.center()) > near;
                    s.guest = s.id != id && apart && (s.guest || s.last == t);
                }
                // Back to who was there before the pop-up.
                if let Some(back) = self.before.and_then(|b| self.spot(b))
                    && back.id != id
                    && back.last == t
                    && t - back.since >= 1.0
                    && self.spot(id).is_none_or(|s| back.seen >= s.seen)
                {
                    let (face, spot) = (back.face, back.id);
                    self.follow(face, spot, t);
                } else if let Some((face, spot)) = self.better(id, t) {
                    self.follow(face, spot, t);
                }
                return;
            }
            if t - followed.last_seen < KEEP_LOST {
                return;
            }
        }

        let Some((spot, last_seen)) = self.followed.as_ref().map(|f| (f.spot, f.last_seen)) else {
            let settled = |s: &Spot| {
                let place = place_rank(&to_normalized(&s.face, frame_aspect));
                !ignore.pop_ups
                    || self.region.is_some()
                    || place >= EXPECTED
                    || t - s.since >= SETTLED
            };
            let (faces, at) = self.only(&faces, &at, settled);
            self.follow_likeliest(&faces, &at, t);
            return;
        };
        if self.cut_at.is_some_and(|c| c > last_seen) {
            // Another scene: who was where no longer says anything.
            if !faces.is_empty() {
                self.spots.retain(|s| s.last == t);
                for s in &mut self.spots {
                    (s.seen, s.since, s.guest) = (0.0, t, false);
                }
                self.follow_likeliest(&faces, &at, t);
                self.before = None;
            }
            return;
        }
        let lost_seen = self.spot(spot).map_or(0.0, |s| s.seen);
        let lost_rank = self.spot(spot).map_or(0.0, |s| self.rank(s));
        let allowed = |s: &Spot| {
            let wait = match self.rank(s) >= lost_rank - WORSE {
                true => POP_UP,
                false => POP_UP * UNLIKELY,
            };
            let popped_up = ignore.pop_ups && t - s.since < wait;
            let guest = ignore.guests && s.guest && s.seen < OUTSEEN * lost_seen.max(BRIEFLY);
            self.before == Some(s.id) || !(popped_up || guest)
        };
        let (faces, at) = self.only(&faces, &at, allowed);
        if self.follow_likeliest(&faces, &at, t) {
            self.before = Some(self.before.unwrap_or(spot))
                .filter(|b| self.followed.as_ref().is_some_and(|f| f.spot != *b));
        }
    }

    /// Starts over, for when the user asked for someone else: whoever is most
    /// likely the streamer among the faces passed next is followed at once.
    /// The view stays until then, if that does not take long.
    pub fn restart(&mut self) {
        self.over = true;
        self.before = None;
        self.covered = false;
        self.cut_at = None;
        for s in &mut self.spots {
            (s.seen, s.guest) = (0.0, false);
        }
    }

    /// Notes what changed in the picture by time `t`; call before [`update`]
    /// with the faces of the same frame.
    ///
    /// [`update`]: Tracker::update
    pub fn see_change(&mut self, change: &Change, frame_aspect: f32, t: f64) {
        let Some(f) = &self.followed else {
            return;
        };
        // Around the face too: a game cutting to another view leaves the
        // webcam in its corner alone.
        let r = to_normalized(&f.face, frame_aspect);
        let around = |times: f32| {
            let (cx, cy) = r.center();
            let (w, h) = (r.w * times, r.h * times);
            change.within(Rect {
                x: cx - w / 2.0,
                y: cy - h / 2.0,
                w,
                h,
            })
        };
        let there = around(2.0);
        self.covered |= there >= COVERED && around(4.0) >= COVERED_BEYOND;
        if there >= SCENE_CUT && change.within(Rect::FULL) >= SCENE_CUT {
            self.cut_at = Some(t);
        }
    }

    fn spot(&self, id: u64) -> Option<&Spot> {
        self.spots.iter().find(|s| s.id == id)
    }

    /// Matches `faces` to the places known, adding new ones; returns the place
    /// of each.
    fn see_spots(&mut self, faces: &[Rect], sorts: &[Option<Sort>], t: f64) -> Vec<u64> {
        self.spots.retain(|s| t - s.last < FORGET);
        let hidden = self
            .followed
            .as_ref()
            .filter(|_| self.ignore.pop_ups && self.covered)
            .map(|f| f.spot);
        let mut ids = Vec::with_capacity(faces.len());
        for (f, sort) in faces.iter().zip(sorts) {
            let near = self
                .spots
                .iter_mut()
                .filter(|s| !ids.contains(&s.id))
                .map(|s| (distance(f, s.face.center()), s))
                .filter(|(_, s)| same_face(f, &s.face, hidden == Some(s.id)))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, s)) = near {
                if t - s.last < KEEP_LOST {
                    s.seen += t - s.last;
                } else {
                    s.since = t;
                }
                // The size eases, so one odd box does not make a new place.
                let (w, h) = (lerp(s.face.w, f.w, 0.3), lerp(s.face.h, f.h, 0.3));
                let (cx, cy) = f.center();
                s.face = Rect {
                    x: cx - w / 2.0,
                    y: cy - h / 2.0,
                    w,
                    h,
                };
                s.last = t;
                s.sort = sort.or(s.sort);
                ids.push(s.id);
                continue;
            }
            if self.spots.len() >= SPOTS {
                // Make room: the briefest one that is not in the picture.
                let kept = self.followed.as_ref().map(|f| f.spot);
                let briefest = (0..self.spots.len())
                    .filter(|&i| self.spots[i].last < t && Some(self.spots[i].id) != kept)
                    .min_by(|&a, &b| self.spots[a].seen.total_cmp(&self.spots[b].seen));
                if let Some(i) = briefest {
                    self.spots.swap_remove(i);
                }
            }
            self.next_spot += 1;
            self.spots.push(Spot {
                id: self.next_spot,
                face: *f,
                sort: *sort,
                seen: 0.0,
                since: t,
                last: t,
                guest: false,
            });
            ids.push(self.next_spot);
        }
        ids
    }

    fn follow(&mut self, face: Rect, spot: u64, t: f64) {
        self.followed = Some(Followed::new(face, spot, t));
        self.zoom_until = t + ZOOM_FOLLOW;
        self.before = None;
        self.covered = false;
        for s in &mut self.spots {
            s.guest = s.id != spot && s.last == t;
        }
    }

    fn rank(&self, s: &Spot) -> f32 {
        let face = to_normalized(&s.face, self.aspect);
        match &self.region {
            Some(r) => rank_within(&face, s.sort, r),
            None => rank(&face, s.sort),
        }
    }

    /// Those of `faces`, at the places `at`, whose place is `fine`.
    fn only(
        &self,
        faces: &[Rect],
        at: &[u64],
        fine: impl Fn(&Spot) -> bool,
    ) -> (Vec<Rect>, Vec<u64>) {
        faces
            .iter()
            .zip(at)
            .filter(|(_, id)| self.spot(**id).is_none_or(&fine))
            .map(|(f, id)| (*f, *id))
            .unzip()
    }

    /// A face much likelier the streamer's than the one at `followed`, and
    /// there to stay.
    fn better(&self, followed: u64, t: f64) -> Option<(Rect, u64)> {
        let now = self.spot(followed)?;
        let (least, most) = BETTER_AFTER;
        let wait = (now.seen * BETTER_PART).clamp(least, most);
        self.spots
            .iter()
            .filter(|s| s.id != followed && s.last == t && t - s.since >= wait)
            .filter(|s| self.rank(s) > self.rank(now) + BETTER)
            .max_by(|a, b| self.rank(a).total_cmp(&self.rank(b)))
            .map(|s| (s.face, s.id))
    }

    /// Starts following the one of `faces`, at the places `at`, that is most
    /// likely the streamer's.
    fn follow_likeliest(&mut self, faces: &[Rect], at: &[u64], t: f64) -> bool {
        let likeliest = faces
            .iter()
            .zip(at)
            .map(|f| (f, self.spot(*f.1).map_or(0.0, |s| self.rank(s))))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(f, _)| f);
        let Some((f, id)) = likeliest else {
            return false;
        };
        let before = self.before;
        self.follow(*f, *id, t);
        self.before = before;
        true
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
            .is_some_and(|f| t - f.last_seen < self.release())
    }

    /// How long a missing face is kept in view (s).
    fn release(&self) -> f64 {
        match self.over {
            true => KEEP_LOST,
            false => RELEASE,
        }
    }

    /// Where the followed face was last seen (normalized), at time `t`.
    pub fn face(&self, t: f64) -> Option<Rect> {
        let f = self.followed.as_ref().filter(|_| !self.over)?;
        (t - f.last_seen < RELEASE).then(|| to_normalized(&f.face, self.aspect))
    }

    /// The face to frame at time `t`, if any.
    fn framed(&self, t: f64) -> Option<&Followed> {
        self.followed.as_ref().filter(|f| match self.home {
            Some(_) => !self.over && f.sizes.len() >= HOME_SEEN && t - f.last_seen < HOME_RELEASE,
            None => t - f.last_seen < self.release(),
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
    fn the_face_asked_for_is_followed_at_once() {
        let (streamer, guest) = (face(0.15, 0.8, 0.2), face(0.7, 0.4, 0.1));
        let mut tr = Tracker {
            ignore: Ignore {
                pop_ups: true,
                guests: true,
            },
            ..Tracker::default()
        };
        for i in 0..40 {
            tr.update(&[streamer, guest], WIDE, i as f64 * 0.25);
            tr.crop(1.0, WIDE, i as f64 * 0.25);
        }
        // Only the guest is in the region now.
        tr.restart();
        assert_eq!(tr.face(10.0), None);
        tr.update(&[] as &[Rect], WIDE, 10.0);
        assert!(tr.has_face(10.0), "the view stays for a moment");
        tr.update(&[guest], WIDE, 10.1);
        assert!(tr.face(10.1).unwrap().iou(&guest) > 0.9);
        let shown = tr.crop(1.0, WIDE, 10.1);
        let (x, _) = shown.center();
        assert!((x - 0.7).abs() < 0.02, "no sweep across the picture: {x}");
        // Nobody there: not for long.
        tr.restart();
        assert!(!tr.has_face(12.0));
    }

    #[test]
    fn a_region_is_for_the_face_it_was_put_around() {
        let avatar = face(0.85, 0.6, 0.34);
        let region = Rect {
            x: 0.85 - 1.5 * avatar.w,
            y: 0.0,
            w: 3.0 * avatar.w * 0.9,
            h: 1.0,
        };
        let seen = |rect, sort| Seen {
            rect,
            sort: Some(sort),
        };
        let other = seen(face(0.68, 0.55, 0.07), Sort::Human);
        let mut tr = Tracker::default();
        for i in 0..40 {
            tr.update(&[other, seen(avatar, Sort::Virtual)], WIDE, i as f64 * 0.25);
        }
        assert!(tr.face(9.75).unwrap().iou(&other.rect) > 0.9);
        tr.region = Some(region);
        tr.restart();
        for i in 40..80 {
            let t = i as f64 * 0.25;
            tr.update(&[other, seen(avatar, Sort::Virtual)], WIDE, t);
            assert!(tr.face(t).unwrap().iou(&avatar) > 0.9);
        }
    }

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

    /// A streamer in the corner, and someone bigger elsewhere.
    fn streamer() -> Rect {
        face(0.85, 0.75, 0.15)
    }
    fn other() -> Rect {
        face(0.35, 0.45, 0.3)
    }

    /// Feeds `faces` 4 times a second over `from..to`.
    fn feed(tr: &mut Tracker, from: f64, to: f64, faces: &[Rect]) {
        for i in 0..((to - from) * 4.0) as usize {
            tr.update(faces, WIDE, from + i as f64 * 0.25);
        }
    }

    fn on_streamer(tr: &Tracker) -> bool {
        tr.followed.as_ref().unwrap().face.center().0 > 0.6 * WIDE
    }

    fn picky() -> Tracker {
        Tracker {
            ignore: Ignore {
                pop_ups: true,
                guests: true,
            },
            ..Tracker::default()
        }
    }

    #[test]
    fn a_guest_does_not_take_over_when_the_streamer_is_away() {
        let mut tr = picky();
        feed(&mut tr, 0.0, 1.0, &[streamer()]);
        feed(&mut tr, 1.0, 60.0, &[streamer(), other()]);
        feed(&mut tr, 60.0, 120.0, &[other()]);
        assert!(on_streamer(&tr) && !tr.has_face(119.0));
        feed(&mut tr, 120.0, 121.0, &[streamer(), other()]);
        assert!(on_streamer(&tr) && tr.has_face(121.0));
        // Not asked to: the guest is followed.
        let mut tr = Tracker::default();
        feed(&mut tr, 0.0, 1.0, &[streamer()]);
        feed(&mut tr, 1.0, 60.0, &[streamer(), other()]);
        feed(&mut tr, 60.0, 64.0, &[other()]);
        assert!(!on_streamer(&tr));
    }

    #[test]
    fn a_pop_up_is_waited_out_and_left_again() {
        let mut tr = picky();
        tr.ignore.guests = false;
        feed(&mut tr, 0.0, 30.0, &[streamer()]);
        // It covers the streamer, for a short while.
        feed(&mut tr, 30.0, 40.0, &[other()]);
        assert!(on_streamer(&tr));
        feed(&mut tr, 40.0, 50.0, &[streamer()]);
        assert!(on_streamer(&tr));
        // One that stays is followed, until the streamer is back.
        feed(&mut tr, 50.0, 70.0, &[other()]);
        assert!(!on_streamer(&tr));
        feed(&mut tr, 70.0, 72.0, &[streamer(), other()]);
        assert!(on_streamer(&tr));
    }

    #[test]
    fn a_pop_up_on_top_of_the_streamer_is_not_the_streamer() {
        let mut tr = picky();
        feed(&mut tr, 0.0, 30.0, &[streamer()]);
        let on_top = face(0.8, 0.7, 0.45);
        feed(&mut tr, 30.0, 40.0, &[on_top]);
        assert!(!tr.has_face(39.0));
    }

    #[test]
    fn someone_close_by_is_not_taken_for_the_streamer() {
        // Two big avatars side by side, one face height apart.
        let (host, guest) = (face(0.35, 0.5, 0.4), face(0.58, 0.45, 0.3));
        let mut tr = picky();
        feed(&mut tr, 0.0, 20.0, &[host, guest]);
        feed(&mut tr, 20.0, 40.0, &[guest]);
        assert!(!tr.has_face(39.0));
        // A pop-up over the streamer with a face almost where theirs was.
        let mut tr = picky();
        feed(&mut tr, 0.0, 20.0, &[streamer()]);
        let pop = face(0.79, 0.75, 0.1);
        tr.see_change(&Change::of(face(0.8, 0.7, 0.5)), WIDE, 20.0);
        feed(&mut tr, 20.0, 30.0, &[pop]);
        assert!(!tr.has_face(29.0));
        feed(&mut tr, 30.0, 31.0, &[streamer()]);
        assert!(on_streamer(&tr) && tr.has_face(31.0));
        // Or right on it, but half as big.
        let mut tr = picky();
        feed(&mut tr, 0.0, 31.0, &[streamer()]);
        tr.see_change(&Change::of(face(0.8, 0.7, 0.5)), WIDE, 31.0);
        feed(&mut tr, 31.0, 40.0, &[face(0.85, 0.75, 0.08)]);
        assert!(!tr.has_face(39.0));
    }

    #[test]
    fn a_streamer_moving_about_is_still_followed() {
        let mut tr = picky();
        feed(&mut tr, 0.0, 20.0, &[face(0.8, 0.6, 0.2)]);
        // Leaning over changes the picture around the face, not beyond it.
        tr.see_change(&Change::of(face(0.8, 0.6, 0.45)), WIDE, 20.0);
        feed(&mut tr, 20.0, 22.0, &[face(0.88, 0.65, 0.2)]);
        assert!(tr.followed.as_ref().unwrap().last_seen > 21.0);
        // At the edge there is little beyond it to tell by: still followed.
        tr.see_change(
            &Change::of(Rect {
                x: 0.6,
                y: 0.2,
                w: 0.4,
                h: 0.8,
            }),
            WIDE,
            22.0,
        );
        feed(&mut tr, 22.0, 24.0, &[face(0.8, 0.6, 0.19)]);
        assert!(tr.followed.as_ref().unwrap().last_seen > 23.0);
    }

    #[test]
    fn a_new_scene_starts_over_at_once() {
        let mut tr = picky();
        feed(&mut tr, 0.0, 1.0, &[streamer()]);
        feed(&mut tr, 1.0, 60.0, &[streamer(), other()]);
        // Only the game cuts: the webcam is as it was.
        let game = Rect {
            x: 0.0,
            y: 0.0,
            w: 0.7,
            h: 1.0,
        };
        tr.see_change(&Change::of(game), WIDE, 60.0);
        feed(&mut tr, 60.0, 65.0, &[other()]);
        assert!(on_streamer(&tr));
        // To a full-size webcam, where the guest was.
        tr.see_change(&Change::of(Rect::FULL), WIDE, 65.0);
        feed(&mut tr, 65.0, 66.0, &[other()]);
        assert!(!on_streamer(&tr) && tr.has_face(66.0));
    }

    #[test]
    fn a_passer_by_picked_first_does_not_keep_the_streamer_out() {
        // Two about as likely: the bigger one first, until only the other is left.
        let (big, small) = (face(0.15, 0.75, 0.25), streamer());
        let mut tr = picky();
        feed(&mut tr, 0.0, 10.0, &[small, big]);
        assert!(!on_streamer(&tr));
        feed(&mut tr, 10.0, 40.0, &[small]);
        assert!(on_streamer(&tr));
    }

    #[test]
    fn webcam_places_come_first() {
        let p = |x, y, h| place_rank(&face(x, y, h));
        for corner in [p(0.12, 0.8, 0.12), p(0.9, 0.85, 0.1), p(0.78, 0.9, 0.1)] {
            assert!(corner > 0.95, "{corner}");
        }
        let (big, small) = (p(0.5, 0.45, 0.35), p(0.5, 0.45, 0.06));
        assert!(big > 0.7 && big < 0.8 && small < 0.5, "{big} {small}");
        // Halfway up the side is still likelier than the top.
        assert!(p(0.9, 0.5, 0.12) > 0.7 && p(0.85, 0.15, 0.12) < 0.2);

        let mut tr = picky();
        feed(&mut tr, 0.0, 1.0, &[face(0.5, 0.15, 0.3), streamer()]);
        assert!(on_streamer(&tr));
        // Somewhere else only once it has been there for a while.
        let mut tr = picky();
        feed(&mut tr, 0.0, 2.0, &[face(0.4, 0.2, 0.3)]);
        assert!(!tr.has_face(2.0));
        feed(&mut tr, 2.0, 4.0, &[face(0.4, 0.2, 0.3)]);
        assert!(tr.has_face(4.0));
    }

    #[test]
    fn real_people_come_before_drawn_ones() {
        let seen = |rect, sort| Seen {
            rect,
            sort: Some(sort),
        };
        let feed = |tr: &mut Tracker, from: f64, to: f64, faces: &[Seen]| {
            for i in 0..((to - from) * 4.0) as usize {
                tr.update(faces, WIDE, from + i as f64 * 0.25);
            }
        };
        // Halfway up the side, next to a character in the corner.
        let person = seen(face(0.9, 0.5, 0.12), Sort::Human);
        let drawn = seen(face(0.12, 0.8, 0.3), Sort::Virtual);
        let mut tr = Tracker::default();
        feed(&mut tr, 0.0, 1.0, &[drawn, person]);
        assert!(on_streamer(&tr));
        // Nobody else there: the avatar; then the person, once they stay.
        let mut tr = Tracker::default();
        feed(&mut tr, 0.0, 8.0, &[drawn]);
        assert!(!on_streamer(&tr) && tr.has_face(8.0));
        feed(&mut tr, 8.0, 10.0, &[drawn, person]);
        assert!(!on_streamer(&tr));
        feed(&mut tr, 10.0, 12.0, &[drawn, person]);
        assert!(on_streamer(&tr));
        // A real face in a video is not why to leave an avatar in its corner.
        let video = seen(face(0.55, 0.2, 0.2), Sort::Human);
        let avatar = seen(streamer(), Sort::Virtual);
        let mut tr = picky();
        feed(&mut tr, 0.0, 60.0, &[video, avatar]);
        assert!(on_streamer(&tr));
    }

    #[test]
    fn a_face_in_an_odd_place_has_to_stay_longer() {
        let mut tr = picky();
        feed(&mut tr, 0.0, 30.0, &[streamer()]);
        feed(&mut tr, 30.0, 80.0, &[face(0.5, 0.15, 0.3)]);
        assert!(on_streamer(&tr));
        feed(&mut tr, 80.0, 95.0, &[face(0.5, 0.15, 0.3)]);
        assert!(!on_streamer(&tr));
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
