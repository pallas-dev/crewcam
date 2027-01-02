//! Shapes as distances (negative inside), and colours laid over each other.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// A pixel being painted: straight colour and how solid it is, 0 to 1.
#[derive(Clone, Copy, Default)]
pub struct Paint {
    rgb: [f32; 3],
    a: f32,
}

pub type Rgb = [f32; 3];

pub fn rgb(hex: u32) -> Rgb {
    let [_, r, g, b] = hex.to_be_bytes();
    [r, g, b].map(|c| c as f32 / 255.0)
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// The colour at `t` (0 to 1) along evenly spaced `stops`.
pub fn ramp(stops: &[u32], t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (t as usize).min(stops.len() - 2);
    mix(rgb(stops[i]), rgb(stops[i + 1]), t - i as f32)
}

impl Paint {
    /// Lays `color` over what is there.
    pub fn over(&mut self, color: Rgb, a: f32) {
        let a = a.clamp(0.0, 1.0);
        let out = a + self.a * (1.0 - a);
        if out > 0.0 {
            for (was, new) in self.rgb.iter_mut().zip(color) {
                *was = (new * a + *was * self.a * (1.0 - a)) / out;
            }
        }
        self.a = out;
    }

    fn bytes(self) -> [u8; 4] {
        let [r, g, b] = self.rgb;
        [r, g, b, self.a].map(|c| (c * 255.0).round() as u8)
    }
}

/// What a picture is drawn on.
#[derive(Clone, Copy)]
pub struct Sheet {
    /// Half the width and height, in shares of the shorter side.
    pub half: (f32, f32),
    /// A pixel, likewise: how wide edges are smoothed.
    pub dot: f32,
}

impl Sheet {
    /// For things drawn smaller by `by`.
    pub fn shrunk(&self, by: f32) -> Self {
        Self {
            half: self.half,
            dot: self.dot * by,
        }
    }

    /// How much of a pixel `distance` from an edge is covered.
    pub fn cover(&self, distance: f32) -> f32 {
        (0.5 - distance / self.dot).clamp(0.0, 1.0)
    }
}

/// `w`×`h` pixels (straight alpha), each as `paint` has it.
pub fn picture(w: u32, h: u32, paint: impl Fn(&Sheet, (f32, f32)) -> Paint) -> Vec<u8> {
    let short = w.min(h).max(1) as f32;
    let sheet = Sheet {
        half: (w as f32 / short / 2.0, h as f32 / short / 2.0),
        dot: 1.0 / short,
    };
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        for x in 0..w {
            let at = (
                (x as f32 + 0.5) / short - sheet.half.0,
                (y as f32 + 0.5) / short - sheet.half.1,
            );
            out.extend(paint(&sheet, at).bytes());
        }
    }
    out
}

pub fn disc((x, y): (f32, f32), r: f32) -> f32 {
    x.hypot(y) - r
}

pub fn round_box((x, y): (f32, f32), half: (f32, f32), r: f32) -> f32 {
    let (qx, qy) = (x.abs() - half.0 + r, y.abs() - half.1 + r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// The line from `a` to `b`.
pub fn segment((x, y): (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (px, py) = (x - a.0, y - a.1);
    let t = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - dx * t).hypot(py - dy * t)
}

pub fn diamond((x, y): (f32, f32), r: f32) -> f32 {
    (x.abs() + y.abs() - r) / 2f32.sqrt()
}

/// A star with five soft points reaching `r`.
pub fn star((x, y): (f32, f32), r: f32) -> f32 {
    let fifth = TAU / 5.0;
    // Into the wedge of one half of a point.
    let angle = (x.atan2(-y) + PI).rem_euclid(fifth);
    let angle = (angle - fifth / 2.0).abs();
    let len = x.hypot(y);
    let p = (len * angle.sin(), len * angle.cos());
    // From the tip to the notch between two points.
    let (tip, notch) = (
        (r * (fifth / 2.0).sin(), r * (fifth / 2.0).cos()),
        (0.0, r * 0.52),
    );
    let (ex, ey) = (tip.0 - notch.0, tip.1 - notch.1);
    let side = (p.0 - notch.0) * ey - (p.1 - notch.1) * ex;
    -side / ex.hypot(ey)
}

/// A heart `2 * r` wide, around its middle.
pub fn heart((x, y): (f32, f32), r: f32) -> f32 {
    const WIDE: f32 = 0.604;
    let (x, y) = (x.abs() / r * WIDE, 0.55 - y / r * WIDE);
    let d = if x + y > 1.0 {
        (x - 0.25).hypot(y - 0.75) - 2f32.sqrt() / 4.0
    } else {
        let m = 0.5 * (x + y).max(0.0);
        x.hypot(y - 1.0).min((x - m).hypot(y - m)) * (x - y).signum()
    };
    d * r / WIDE
}

/// A border's outline: a box with round corners, or a circle.
#[derive(Clone, Copy)]
pub enum Outline {
    Box { half: (f32, f32), r: f32 },
    Circle { r: f32 },
}

impl Outline {
    /// How far inside the outline `at` is.
    pub fn depth(self, at: (f32, f32)) -> f32 {
        -match self {
            Outline::Box { half, r } => round_box(at, half, r),
            Outline::Circle { r } => disc(at, r),
        }
    }

    /// The outline this far further in.
    pub fn inset(self, by: f32) -> Self {
        match self {
            Outline::Circle { r } => Outline::Circle { r: r - by },
            Outline::Box { half, r } => Outline::Box {
                half: (half.0 - by, half.1 - by),
                r: (r - by).max(0.0),
            },
        }
    }

    /// For a motif repeated along the outline about every `every`: where `at`
    /// is from the middle of the nearest one, and its number. Each quarter
    /// mirrors the next, so motifs meet at the axes.
    pub fn nearest(self, (x, y): (f32, f32), every: f32) -> ((f32, f32), u32) {
        // From the axis on the right, up around the corner, to the one above.
        let (px, py) = (x.abs(), y.abs());
        let (sx, sy, r) = match self {
            Outline::Circle { r } => (0.0, 0.0, r),
            Outline::Box { half, r } => (half.0 - r, half.1 - r, r),
        };
        let turn = FRAC_PI_2 * r;
        let quarter = sy + turn + sx;
        let (qx, qy) = (px - sx, py - sy);
        let along = if qx > 0.0 && qy > 0.0 {
            sy + qy.atan2(qx) * r
        } else if qx > qy {
            py.min(sy)
        } else {
            sy + turn + (sx - px).max(0.0)
        };
        let n = (quarter / every).round().max(1.0);
        let i = (along / quarter * n).round();
        let at = i * quarter / n;
        let middle = if at <= sy {
            (sx + r, at)
        } else if at < sy + turn {
            let (sin, cos) = ((at - sy) / r).sin_cos();
            (sx + cos * r, sy + sin * r)
        } else {
            (quarter - at, sy + r)
        };
        let off = (
            (px - middle.0) * 1f32.copysign(x),
            (py - middle.1) * 1f32.copysign(y),
        );
        (off, i as u32)
    }
}

/// A fixed "random" number for `i`, 0 to 1.
pub fn chance(i: u32) -> f32 {
    let mut v = i.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    v = (v ^ (v >> 15)).wrapping_mul(0x85eb_ca6b);
    v = (v ^ (v >> 13)).wrapping_mul(0xc2b2_ae35);
    (v >> 8) as f32 / (1u32 << 24) as f32
}
