//! Borders with a see-through middle.

use crate::{draw::*, files};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FramePreset {
    White,
    Neon,
    Cloud,
    Gold,
    Candy,
    Stars,
    Pixel,
    // From files.
    Sakura,
    Ribbon,
    Duck,
    Circuit,
    Moon,
    Leaves,
}

impl FramePreset {
    pub const ALL: [FramePreset; 13] = [
        FramePreset::White,
        FramePreset::Neon,
        FramePreset::Cloud,
        FramePreset::Gold,
        FramePreset::Candy,
        FramePreset::Stars,
        FramePreset::Pixel,
        FramePreset::Sakura,
        FramePreset::Ribbon,
        FramePreset::Duck,
        FramePreset::Circuit,
        FramePreset::Moon,
        FramePreset::Leaves,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FramePreset::White => "화이트",
            FramePreset::Neon => "네온",
            FramePreset::Cloud => "구름",
            FramePreset::Gold => "골드",
            FramePreset::Candy => "캔디",
            FramePreset::Stars => "별밤",
            FramePreset::Pixel => "픽셀",
            FramePreset::Sakura => "벚꽃",
            FramePreset::Ribbon => "벚꽃 리본",
            FramePreset::Duck => "노란 오리",
            FramePreset::Circuit => "네온 회로",
            FramePreset::Moon => "달과 별",
            FramePreset::Leaves => "나무와 잎",
        }
    }

    /// The pictures of one that comes as files, each for other slots; none if
    /// it is drawn.
    pub fn drawings(self) -> &'static [files::Drawing] {
        match self {
            FramePreset::Sakura => &files::SAKURA,
            FramePreset::Ribbon => &files::RIBBON,
            FramePreset::Duck => &files::DUCK,
            FramePreset::Circuit => &files::CIRCUIT,
            FramePreset::Moon => &files::MOON,
            FramePreset::Leaves => &files::LEAVES,
            _ => &[],
        }
    }

    pub fn is_drawn(self) -> bool {
        self.drawings().is_empty()
    }

    /// The frame as `w`×`h` RGBA pixels (straight alpha), for round slots as
    /// a ring. Nothing for those that come as files.
    pub fn draw(self, w: u32, h: u32, round: bool) -> Vec<u8> {
        picture(w, h, |sheet, at| {
            let corner = |r: f32| match round {
                true => Outline::Circle { r: 0.5 },
                false => Outline::Box {
                    half: sheet.half,
                    r,
                },
            };
            match self {
                FramePreset::White => white(sheet, corner(0.1), at),
                FramePreset::Neon => neon(sheet, corner(0.12), at),
                FramePreset::Cloud => cloud(sheet, corner(0.16), at),
                FramePreset::Gold => gold(sheet, corner(0.05), at),
                FramePreset::Candy => candy(sheet, corner(0.13), at),
                FramePreset::Stars => stars(sheet, corner(0.11), at),
                FramePreset::Pixel => pixel(sheet, corner(0.1), at),
                _ => Paint::default(),
            }
        })
    }
}

/// How far down and right `at` is, 0 to 1.
fn slant(sheet: &Sheet, (x, y): (f32, f32)) -> f32 {
    (x / sheet.half.0 + y / sheet.half.1) / 4.0 + 0.5
}

/// A band of the border between two depths.
fn band(sheet: &Sheet, depth: f32, from: f32, to: f32) -> f32 {
    sheet.cover(from - depth) * sheet.cover(depth - to)
}

fn white(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    let d = line.depth(at);
    let mut p = Paint::default();
    // A soft shade on the video, so it stands out on bright ones too.
    let shade = (1.0 - (d - 0.034) / 0.022).clamp(0.0, 1.0);
    p.over(rgb(0x0B1220), 0.38 * shade * sheet.cover(-d));
    p.over(
        ramp(&[0xFFFFFF, 0xE9EDF2], slant(sheet, at)),
        band(sheet, d, 0.0, 0.034),
    );
    p
}

fn neon(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    let d = line.depth(at);
    let color = ramp(&[0x22D3EE, 0x8B5CF6, 0xF472B6], slant(sheet, at));
    let off = (d - 0.03).abs();
    let mut p = Paint::default();
    // The glow ends at the slot's edge, and a little way into the video.
    let glow = (-(off - 0.011).max(0.0) / 0.014).exp();
    let fade = (d / 0.012).clamp(0.0, 1.0);
    p.over(color, 0.85 * glow * fade);
    p.over(color, sheet.cover(off - 0.011));
    p.over(mix(color, rgb(0xFFFFFF), 0.85), sheet.cover(off - 0.0045));
    p
}

fn cloud(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    const EVERY: f32 = 0.085;
    let d = line.depth(at);
    let (spot, _) = line.inset(0.03).nearest(at, EVERY);
    let mut p = Paint::default();
    let puff = disc(spot, 0.046);
    let pink = ramp(&[0xFFC4DC, 0xE3C6FF], slant(sheet, at));
    // A white lining under the puffs.
    let lining = disc(spot, 0.055).min(d - 0.042);
    p.over(rgb(0xFFFFFF), sheet.cover(lining) * sheet.cover(-d));
    p.over(pink, sheet.cover(puff.min(d - 0.034)) * sheet.cover(-d));
    p.over(rgb(0xFFFFFF), sheet.cover(disc(spot, 0.011)));
    p
}

fn metal(t: f32) -> Rgb {
    ramp(
        &[
            0x9A6A1C, 0xF3D27A, 0xFFF6CF, 0xD9A441, 0x8C5B14, 0xE9C05F, 0xFFF1BF, 0xB57F25,
        ],
        t,
    )
}

fn gold(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    let d = line.depth(at);
    let shine = metal(slant(sheet, at));
    let mut p = Paint::default();
    p.over(rgb(0x171528), band(sheet, d, 0.0, 0.046));
    p.over(shine, band(sheet, d, 0.0, 0.016));
    p.over(shine, band(sheet, d, 0.036, 0.046));
    // A cut stone in each corner; on a ring, at its diagonals.
    let (cx, cy) = match line {
        Outline::Box { half, .. } => (half.0 - 0.062, half.1 - 0.062),
        Outline::Circle { r } => {
            let to = (r - 0.05) / 2f32.sqrt();
            (to, to)
        }
    };
    let stone = (at.0.abs() - cx, at.1.abs() - cy);
    let size = match line {
        Outline::Box { .. } => 0.06,
        Outline::Circle { .. } => 0.046,
    };
    p.over(shine, sheet.cover(diamond(stone, size)));
    p.over(rgb(0x171528), sheet.cover(diamond(stone, size - 0.016)));
    p.over(rgb(0xFFF1BF), sheet.cover(diamond(stone, size - 0.03)));
    p
}

fn candy(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    const STRIPE: f32 = 0.075;
    let d = line.depth(at);
    let turn = match line {
        Outline::Box { .. } => (at.0 + at.1) / 2f32.sqrt(),
        // All the way around, leaning.
        Outline::Circle { r } => {
            let around = std::f32::consts::TAU * r;
            let n = (around / STRIPE).round();
            let angle = at.1.atan2(at.0) / std::f32::consts::TAU;
            (angle * n + d * 14.0) * STRIPE
        }
    };
    let phase = (turn / STRIPE).rem_euclid(1.0);
    let edge = ((phase - 0.5).abs() - 0.25) * STRIPE;
    let mut p = Paint::default();
    p.over(rgb(0xFFFFFF), band(sheet, d, 0.0, 0.056));
    p.over(
        rgb(0xFF5A6E),
        sheet.cover(edge) * band(sheet, d, 0.0, 0.056),
    );
    // Round, like a cane: light along the middle, darker at the sides.
    let across = ((d - 0.028) / 0.028).clamp(-1.0, 1.0);
    p.over(
        rgb(0x7A1028),
        0.28 * across.powi(4) * band(sheet, d, 0.0, 0.056),
    );
    p.over(rgb(0xFFFFFF), 0.55 * sheet.cover((d - 0.02).abs() - 0.004));
    p
}

fn stars(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    const EVERY: f32 = 0.12;
    let d = line.depth(at);
    let (spot, n) = line.inset(0.032).nearest(at, EVERY);
    let night = ramp(&[0x1B2559, 0x3A2A78, 0x1F3A7A], slant(sheet, at));
    let mut p = Paint::default();
    p.over(night, band(sheet, d, 0.0, 0.07));
    p.over(rgb(0xBFD0FF), band(sheet, d, 0.063, 0.07));
    match n % 2 {
        0 => p.over(rgb(0xFFE08A), sheet.cover(star(spot, 0.024))),
        _ => p.over(rgb(0xFFFFFF), 0.9 * sheet.cover(disc(spot, 0.0065))),
    }
    p
}

fn pixel(sheet: &Sheet, line: Outline, at: (f32, f32)) -> Paint {
    /// Blocks along the shorter side.
    const BLOCKS: f32 = 44.0;
    let snap = |v: f32, half: f32| {
        let n = (half * 2.0 * BLOCKS).round();
        let size = half * 2.0 / n;
        ((v + half) / size).floor() * size + size / 2.0 - half
    };
    let at = (snap(at.0, sheet.half.0), snap(at.1, sheet.half.1));
    let block = 1.0 / BLOCKS;
    let mut p = Paint::default();
    let depth = line.depth(at) / block;
    if depth < 0.0 {
        return p;
    }
    // Lit from the top left.
    let lit = at.0 / sheet.half.0 + at.1 / sheet.half.1 < 0.0;
    let color = match depth {
        d if d < 1.0 => 0x23264F,
        d if d < 2.0 && lit => 0xC9CCFF,
        d if d < 2.0 => 0x7D84F5,
        d if d < 3.0 && lit => 0x8C93FF,
        d if d < 3.0 => 0x5158CF,
        d if d < 4.0 => 0x23264F,
        _ => return p,
    };
    p.over(rgb(color), 1.0);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(px: &[u8], w: u32, x: u32, y: u32) -> u8 {
        px[((y * w + x) * 4 + 3) as usize]
    }

    #[test]
    fn every_frame_reaches_the_edges_and_leaves_the_middle_clear() {
        for (w, h, round) in [(300, 300, false), (480, 270, false), (300, 300, true)] {
            for preset in FramePreset::ALL.into_iter().filter(|p| p.is_drawn()) {
                let px = preset.draw(w, h, round);
                assert_eq!(px.len(), (w * h * 4) as usize);
                for (x, y) in [(w / 2, h / 2), (w / 4 + 10, h / 2), (w / 2, h / 4 + 10)] {
                    assert_eq!(alpha(&px, w, x, y), 0, "{preset:?} {x},{y}");
                }
                // Solid somewhere close to the middle of each side.
                let near = h.min(w) / 10;
                let solid = |at: &dyn Fn(u32) -> (u32, u32)| {
                    (0..near).any(|i| {
                        let (x, y) = at(i);
                        alpha(&px, w, x, y) > 250
                    })
                };
                assert!(solid(&|i| (i, h / 2)), "{preset:?} left");
                assert!(solid(&|i| (w - 1 - i, h / 2)), "{preset:?} right");
                assert!(solid(&|i| (w / 2, i)), "{preset:?} top");
                assert!(solid(&|i| (w / 2, h - 1 - i)), "{preset:?} bottom");
                if round {
                    assert_eq!(alpha(&px, w, 3, 3), 0, "{preset:?} corner");
                }
            }
        }
    }
}
