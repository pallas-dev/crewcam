//! Pictures that say 「자리비움」: the broadcaster is away for a while.
//!
//! The word is drawn from strokes, so it looks the same whatever fonts there
//! are, and can glow, lean or have an outline.

use crate::draw::*;

type Point = (f32, f32);

/// The strokes of 자, 리, 비 and 움 in a square of 1 around the middle.
const LETTERS: [&[(Point, Point)]; 4] = [
    &[
        ((-0.43, -0.32), (0.09, -0.32)),
        ((-0.17, -0.32), (-0.17, -0.14)),
        ((-0.17, -0.14), (-0.43, 0.28)),
        ((-0.17, -0.14), (0.09, 0.28)),
        ((0.28, -0.43), (0.28, 0.43)),
        ((0.28, -0.02), (0.46, -0.02)),
    ],
    &[
        ((-0.41, -0.33), (0.07, -0.33)),
        ((0.07, -0.33), (0.07, -0.03)),
        ((-0.41, -0.03), (0.07, -0.03)),
        ((-0.41, -0.03), (-0.41, 0.28)),
        ((-0.41, 0.28), (0.12, 0.28)),
        ((0.36, -0.43), (0.36, 0.43)),
    ],
    &[
        ((-0.39, -0.35), (-0.39, 0.28)),
        ((0.07, -0.35), (0.07, 0.28)),
        ((-0.39, -0.04), (0.07, -0.04)),
        ((-0.39, 0.28), (0.07, 0.28)),
        ((0.36, -0.43), (0.36, 0.43)),
    ],
    &[
        ((-0.44, 0.0), (0.44, 0.0)),
        ((0.0, 0.0), (0.0, 0.17)),
        ((-0.27, 0.17), (0.27, 0.17)),
        ((0.27, 0.17), (0.27, 0.43)),
        ((-0.27, 0.43), (0.27, 0.43)),
        ((-0.27, 0.17), (-0.27, 0.43)),
    ],
];

/// From one letter to the next.
const STEP: f32 = 1.1;

/// How far `at` is from the middle of the strokes of letter `i`.
fn letter(i: usize, at: Point) -> f32 {
    let far = LETTERS[i]
        .iter()
        .map(|&(a, b)| segment(at, a, b))
        .fold(f32::MAX, f32::min);
    match i {
        // The ring of 움.
        3 => far.min(disc((at.0, at.1 + 0.28), 0.14).abs()),
        _ => far,
    }
}

/// How 「자리비움」 is set: in one line, or 자리 over 비움.
#[derive(Clone, Copy)]
struct Word {
    /// Size of a letter.
    em: f32,
    stacked: bool,
}

impl Word {
    /// As big as fits `w`×`h`, stacked only if that makes it bigger.
    fn fit(w: f32, h: f32) -> Self {
        let line = (w / (STEP * 3.0 + 1.0)).min(h);
        let two = (w / (STEP + 1.0)).min(h / (STEP + 1.0));
        match two > line {
            true => Self {
                em: two,
                stacked: true,
            },
            false => Self {
                em: line,
                stacked: false,
            },
        }
    }

    /// In one line whatever the slot's shape.
    fn line(w: f32) -> Self {
        Self {
            em: w / (STEP * 3.0 + 1.0),
            stacked: false,
        }
    }

    /// Where the middle of letter `i` is.
    fn middle(self, i: usize) -> Point {
        let (col, row, cols, rows) = match self.stacked {
            true => (i % 2, i / 2, 2, 2),
            false => (i, 0, 4, 1),
        };
        let at = |n: usize, of: usize| (n as f32 - (of as f32 - 1.0) / 2.0) * STEP * self.em;
        (at(col, cols), at(row, rows))
    }

    /// Distance from the middle of the nearest stroke.
    fn far(self, (x, y): Point) -> f32 {
        (0..4)
            .map(|i| {
                let (mx, my) = self.middle(i);
                letter(i, ((x - mx) / self.em, (y - my) / self.em)) * self.em
            })
            .fold(f32::MAX, f32::min)
    }
}

fn turned((x, y): Point, by: f32) -> Point {
    let (sin, cos) = by.sin_cos();
    (x * cos + y * sin, y * cos - x * sin)
}

/// A pink neon sign on a brick wall at night.
pub fn neon(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    let (bw, bh) = (0.2, 0.075);
    let row = (y / bh).floor();
    let shift = if row.rem_euclid(2.0) == 1.0 { 0.5 } else { 0.0 };
    let col = (x / bw + shift).floor();
    let brick = (x - (col - shift + 0.5) * bw, y - (row + 0.5) * bh);
    let tone = chance((col as i32 * 57 + row as i32 * 131 + 9000) as u32);
    p.over(rgb(0x0C0B18), 1.0);
    let gap = round_box(brick, (bw / 2.0 - 0.005, bh / 2.0 - 0.005), 0.006);
    p.over(mix(rgb(0x1B1931), rgb(0x25213F), tone), sheet.cover(gap));

    let (hw, hh) = (sheet.half.0 * 0.8, 0.5 * 0.8);
    let word = Word::fit(hw * 1.56, hh * 1.5);
    let half = match word.stacked {
        true => (hw.min(word.em * 1.35), hh.min(word.em * 1.35)),
        false => (hw, word.em * 0.95),
    };
    let text = word.far((x, y));
    let tube = round_box((x, y), half, 0.07).abs();
    for (d, color, thick) in [(tube, 0x46D9FF, 0.008), (text, 0xFF5CB8, word.em * 0.055)] {
        let d = d - thick;
        let out = d.max(0.0);
        p.over(rgb(color), 0.55 * (-out / 0.022).exp());
        p.over(rgb(color), 0.28 * (-out / 0.085).exp());
        p.over(rgb(color), sheet.cover(d));
        p.over(rgb(0xFFFFFF), 0.85 * sheet.cover(d + thick * 0.45));
    }
}

/// A closed stage curtain.
pub fn curtain(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    let fold = |x: f32, n: f32| (x * n).sin() * 0.5 + 0.5;
    let sway = 0.012 * (y * 5.0 + x * 3.0).sin();
    let light = fold(x + sway, 42.0) * 0.75 + fold(x - sway, 17.0) * 0.25;
    p.over(ramp(&[0x4E0713, 0x9C1526, 0xD32F3F], light), 1.0);
    // Darker towards the floor and the sides.
    let edge = (x.abs() / sheet.half.0).powi(4) * 0.45;
    let low = (y / sheet.half.1).max(0.0).powi(2) * 0.35;
    p.over(rgb(0x1B0207), edge.max(low));
    // The valance: hanging arcs with a golden hem.
    let top = -sheet.half.1;
    let n = (sheet.half.0 / 0.13).round().max(2.0);
    let wide = sheet.half.0 * 2.0 / n;
    let along = (x + sheet.half.0).rem_euclid(wide) - wide / 2.0;
    let hem = y - top - 0.07 - 0.07 * (1.0 - (along / wide * 2.0).powi(2)).max(0.0).sqrt();
    let shade = 0.55 + 0.45 * (along / wide * 2.0).abs();
    p.over(rgb(0x140106), 0.45 * (1.0 - hem / 0.05).clamp(0.0, 1.0));
    p.over(mix(rgb(0xB91C2E), rgb(0x6A0B18), shade), sheet.cover(hem));
    p.over(rgb(0xF2C14E), sheet.cover((hem + 0.008).abs() - 0.008));

    let word = Word::fit(sheet.half.0 * 1.56, 0.72);
    let at = (x, y - 0.05);
    let thick = word.em * 0.085;
    let soft = word.far((at.0, at.1 - word.em * 0.05)) - thick;
    p.over(rgb(0x160106), 0.6 * (1.0 - soft / 0.03).clamp(0.0, 1.0));
    p.over(rgb(0xFFF0CF), sheet.cover(word.far(at) - thick));
}

/// A wooden board on a string, against the sky.
pub fn board(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    p.over(
        ramp(&[0x8FD3F7, 0xCDEFFC], y / sheet.half.1 / 2.0 + 0.5),
        1.0,
    );
    for (cx, cy, r) in [
        (-0.72, -0.3, 0.1),
        (-0.34, 0.37, 0.13),
        (0.38, -0.36, 0.09),
        (0.66, 0.3, 0.14),
    ] {
        let at = (x - cx * sheet.half.0 * 1.3, y - cy);
        let cloud = disc(at, r)
            .min(disc((at.0 - r, at.1 - r * 0.35), r * 0.65))
            .min(disc((at.0 + r, at.1 - r * 0.35), r * 0.65));
        p.over(rgb(0xFFFFFF), 0.75 * sheet.cover(cloud));
    }
    let at = turned((x, y), -0.05);
    let word = Word::fit((sheet.half.0 * 1.3).min(1.3), 0.5);
    let half = match word.stacked {
        true => (word.em * 1.35, word.em * 1.25),
        false => (word.em * 2.45, word.em * 0.85),
    };
    let at = (at.0, at.1 - 0.09);
    // Two ropes to a nail.
    let nail = (0.0, -half.1 - 0.2);
    for side in [-1.0, 1.0] {
        let end = (side * half.0 * 0.72, -half.1 + 0.03);
        p.over(rgb(0x8A6238), sheet.cover(segment(at, nail, end) - 0.008));
    }
    p.over(
        rgb(0x5D6875),
        sheet.cover(disc((at.0, at.1 - nail.1), 0.02)),
    );
    let drop = round_box((at.0 - 0.008, at.1 - 0.018), half, 0.04);
    p.over(rgb(0x1F4D66), 0.25 * (1.0 - drop / 0.02).clamp(0.0, 1.0));
    let wood = round_box(at, half, 0.04);
    let grain = (at.1 * 95.0 + 2.2 * (at.0 * 6.0).sin() + (at.0 * 17.0).sin() * 0.6).sin();
    let face = mix(rgb(0xD79A57), rgb(0xC78746), grain * 0.5 + 0.5);
    p.over(rgb(0x8C5A2B), sheet.cover(wood));
    p.over(face, sheet.cover(wood + 0.014));
    p.over(rgb(0x4A2A12), sheet.cover(word.far(at) - word.em * 0.08));
}

/// Bright shapes and dots behind fat outlined letters.
pub fn pop(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    p.over(rgb(0xFFD84D), 1.0);
    let (w, h) = sheet.half;
    // Dots growing towards a corner.
    let cell = 0.045;
    let dot = ((x / cell).round() * cell - x, (y / cell).round() * cell - y);
    let grow = ((x / w + y / h) / 2.0).clamp(0.0, 1.0);
    p.over(rgb(0xFF9F45), sheet.cover(disc(dot, 0.021 * grow)));
    p.over(
        rgb(0x3DD6B5),
        sheet.cover(disc((x + w * 0.95, y + h * 0.8), 0.3)),
    );
    p.over(
        rgb(0xFF6F91),
        sheet.cover(disc((x - w * 0.78, y + h * 0.72), 0.075).abs() - 0.022),
    );
    let bar = turned((x + w * 0.66, y - h * 0.74), -0.6);
    p.over(
        rgb(0x5B6CFF),
        sheet.cover(round_box(bar, (0.085, 0.022), 0.022)),
    );
    let small = star((x - w * 0.74, y - h * 0.74), 0.085);
    p.over(rgb(0xFFFFFF), sheet.cover(small));

    let at = turned((x, y), -0.09);
    let word = Word::fit(w * 1.6, 0.74);
    let ink = rgb(0x23204A);
    let far = word.far(at);
    let drop = word.far((at.0 - word.em * 0.06, at.1 - word.em * 0.08));
    p.over(ink, sheet.cover(far.min(drop) - word.em * 0.17));
    p.over(rgb(0xFFFFFF), sheet.cover(far - word.em * 0.1));
}

/// A comic's burst over rays.
pub fn burst(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    let angle = y.atan2(x);
    let ray = (angle * 12.0).sin() * x.hypot(y) / 12.0;
    p.over(rgb(0xFF5A4E), 1.0);
    p.over(rgb(0xFF8A5C), sheet.cover(ray));
    // Points all around, longer and shorter ones in turn.
    let (rx, ry) = (sheet.half.0 * 0.93, 0.5 * 0.9);
    let spikes = |x: f32, y: f32| {
        let (u, v) = (x / rx, y / ry);
        let turn = v.atan2(u) / std::f32::consts::TAU * 18.0;
        let i = turn.floor();
        let t = (turn - i - 0.5).abs() * 2.0;
        let tip = 0.9 + 0.1 * chance((i.rem_euclid(18.0)) as u32 + 7);
        (u.hypot(v) - (0.74 + (tip - 0.74) * (1.0 - t))) * rx.min(ry) * 0.75
    };
    p.over(
        rgb(0x2A1020),
        sheet.cover(spikes(x - 0.014, y - 0.02) - 0.012),
    );
    p.over(rgb(0x2A1020), sheet.cover(spikes(x, y) - 0.012));
    p.over(rgb(0xFFF7E0), sheet.cover(spikes(x, y)));
    let at = turned((x, y), -0.1);
    // Leaning forward.
    let at = (at.0 + at.1 * 0.18, at.1);
    let word = Word::fit(sheet.half.0 * 1.12, 0.54);
    let far = word.far(at);
    p.over(
        rgb(0xFF5A4E),
        sheet.cover(word.far((at.0 - word.em * 0.05, at.1 - word.em * 0.06)) - word.em * 0.1),
    );
    p.over(rgb(0x2A1020), sheet.cover(far - word.em * 0.095));
}

/// A split-flap board, a letter on each flap.
pub fn flaps(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    p.over(
        ramp(&[0x22262E, 0x12151A], y / sheet.half.1 / 2.0 + 0.5),
        1.0,
    );
    let word = Word::fit(sheet.half.0 * 1.72, 0.84);
    let half = word.em * 0.5;
    let em = word.em * 0.78;
    for i in 0..4 {
        let (mx, my) = word.middle(i);
        let at = (x - mx, y - my);
        let flap = round_box(at, (half, half), word.em * 0.09);
        p.over(rgb(0x05070A), 0.6 * (1.0 - flap / 0.018).clamp(0.0, 1.0));
        let tone = match at.1 < 0.0 {
            true => mix(rgb(0x3A404B), rgb(0x2F343E), at.1 / half + 1.0),
            false => mix(rgb(0x3D434F), rgb(0x343A45), at.1 / half),
        };
        p.over(tone, sheet.cover(flap));
        let text = letter(i, (at.0 / em, at.1 / em)) * em - em * 0.085;
        p.over(rgb(0xFFE28A), sheet.cover(text));
        // The joint across the middle, and its pins.
        let joint = at.1.abs() - word.em * 0.012;
        p.over(rgb(0x0B0D11), sheet.cover(joint.max(flap)));
        let pin = round_box(
            (at.0.abs() - half, at.1),
            (word.em * 0.03, word.em * 0.07),
            0.004,
        );
        p.over(rgb(0x8A93A3), sheet.cover(pin));
    }
}

/// Tapes across the picture with the word all along them.
pub fn tape(sheet: &Sheet, at: Point, p: &mut Paint) {
    p.over(rgb(0x23262E), 1.0);
    let stripe = ((at.0 + at.1) * 26.0).sin();
    p.over(rgb(0x2B2F39), if stripe > 0.0 { 1.0 } else { 0.0 });
    for (turn, off, half, back, ink, start) in [
        (0.3, -0.27, 0.085, 0xFFFFFF, 0x1B1D23, 0.1),
        (-0.34, 0.25, 0.085, 0x3DD6B5, 0x10312B, 0.35),
        (-0.06, 0.0, 0.135, 0xFFD23F, 0x1B1D23, 0.0),
    ] {
        let (u, v) = turned(at, turn);
        let v = v - off;
        let band = v.abs() - half;
        p.over(
            rgb(0x000000),
            0.45 * (1.0 - (band - 0.004) / 0.025).clamp(0.0, 1.0),
        );
        p.over(rgb(back), sheet.cover(band));
        // A thin line along both edges.
        p.over(
            rgb(ink),
            sheet.cover((band + half * 0.14).abs() - half * 0.03),
        );
        let word = Word::line(half * 5.0);
        // The word and a dot, again and again; the middle one in the middle.
        let every = half * 6.0;
        let u = u + start * every;
        let near = (u / every).round() * every;
        let text = word.far((u - near, v)) - word.em * 0.085;
        let gap = (u / every - 0.5).round() + 0.5;
        let dot = diamond((u - gap * every, v), half * 0.2);
        p.over(rgb(ink), sheet.cover(text.min(dot)));
    }
}

/// An empty chair in a spotlight.
pub fn chair(sheet: &Sheet, (x, y): Point, p: &mut Paint) {
    p.over(
        ramp(&[0x171A2B, 0x0B0D16], y / sheet.half.1 / 2.0 + 0.5),
        1.0,
    );
    let top = -sheet.half.1;
    let floor = 0.2;
    // The cone of light, and where it meets the floor.
    let reach = ((y - top) / (floor - top)).clamp(0.0, 1.0);
    let wide = 0.05 + 0.27 * reach;
    let cone = ((wide - x.abs()) / 0.07).clamp(0.0, 1.0);
    let above = ((floor - y) / 0.03).clamp(0.0, 1.0);
    p.over(rgb(0xFFF1C9), 0.26 * cone * above * (1.0 - 0.45 * reach));
    let pool = (x / 0.34).hypot((y - floor) / 0.075);
    p.over(rgb(0xFFF1C9), 0.5 * (1.3 - pool).clamp(0.0, 1.0));

    let seat = rgb(0x6F8BFF);
    let dark = rgb(0x3A4BA8);
    let c = (x, y - floor + 0.02);
    // Five feet and the column.
    for end in [(-0.11, 0.0), (0.11, 0.0), (-0.055, 0.022), (0.055, 0.022)] {
        p.over(
            rgb(0x262B45),
            sheet.cover(segment(c, (0.0, -0.045), end) - 0.009),
        );
        p.over(
            rgb(0x171A2B),
            sheet.cover(disc((c.0 - end.0, c.1 - end.1), 0.014)),
        );
    }
    p.over(
        rgb(0x262B45),
        sheet.cover(segment(c, (0.0, -0.11), (0.0, -0.04)) - 0.011),
    );
    // Back with a headrest, arms, seat.
    let back = round_box((c.0, c.1 + 0.28), (0.088, 0.15), 0.05);
    p.over(dark, sheet.cover(back));
    p.over(
        seat,
        sheet.cover(round_box((c.0, c.1 + 0.27), (0.058, 0.125), 0.035)),
    );
    p.over(
        rgb(0xFFFFFF),
        0.9 * sheet.cover(round_box((c.0, c.1 + 0.37), (0.04, 0.018), 0.016)),
    );
    for side in [-1.0, 1.0] {
        let arm = round_box((c.0 - side * 0.122, c.1 + 0.19), (0.02, 0.011), 0.01);
        let post = segment(c, (side * 0.122, -0.185), (side * 0.095, -0.13)) - 0.008;
        p.over(dark, sheet.cover(arm.min(post)));
    }
    p.over(
        dark,
        sheet.cover(round_box((c.0, c.1 + 0.118), (0.112, 0.024), 0.022)),
    );
    p.over(
        seat,
        sheet.cover(round_box((c.0, c.1 + 0.128), (0.1, 0.014), 0.013)),
    );

    let word = Word::line((sheet.half.0 * 1.5).min(0.95));
    let text = word.far((x, y - 0.365)) - word.em * 0.08;
    p.over(rgb(0xFFFFFF), sheet.cover(text));
}
