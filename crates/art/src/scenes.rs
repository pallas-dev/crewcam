//! Pictures that fill a slot while its broadcaster's face is not in view.

use crate::{
    Fit, away,
    draw::*,
    files::{File, file},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    Person,
    Night,
    Heart,
    Coffee,
    Bars,
    // Saying 「자리비움」.
    Neon,
    Curtain,
    Board,
    Pop,
    Burst,
    Flaps,
    Tape,
    Chair,
    // From files.
    Nap,
    Latte,
}

impl Scene {
    pub const ALL: [Scene; 15] = [
        Scene::Person,
        Scene::Night,
        Scene::Heart,
        Scene::Coffee,
        Scene::Bars,
        Scene::Neon,
        Scene::Curtain,
        Scene::Board,
        Scene::Pop,
        Scene::Burst,
        Scene::Flaps,
        Scene::Tape,
        Scene::Chair,
        Scene::Nap,
        Scene::Latte,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Scene::Person => "실루엣",
            Scene::Night => "밤하늘",
            Scene::Heart => "하트",
            Scene::Coffee => "커피",
            Scene::Bars => "화면 조정",
            Scene::Neon => "네온",
            Scene::Curtain => "커튼",
            Scene::Board => "팻말",
            Scene::Pop => "컬러 팝",
            Scene::Burst => "만화",
            Scene::Flaps => "안내판",
            Scene::Tape => "테이프",
            Scene::Chair => "빈 의자",
            Scene::Nap => "낮잠 고양이",
            Scene::Latte => "라떼",
        }
    }

    /// The picture for slots like `fit` of one that comes as files; `None` if
    /// it is drawn.
    pub fn file(self, fit: Fit) -> Option<File> {
        Some(match self {
            Scene::Nap => file!("nap.jpg"),
            // This one leaves room below.
            Scene::Latte if fit.name == (0, 1) => file!("latte-low.jpg"),
            Scene::Latte => file!("latte.jpg"),
            _ => return None,
        })
    }

    /// How much smaller things are drawn where `fit` takes room, and where
    /// their middle goes, on a picture of `w`×`h`.
    fn placed(self, (w, h): (u32, u32), fit: Fit) -> (f32, (f32, f32)) {
        let round = self.in_circle();
        // The others have nothing to read.
        let Some(round) = round else {
            return (1.0, (0.0, 0.0));
        };
        let (by, off) = match (fit.round, fit.name) {
            (false, (0, 0)) => (1.0, 0.0),
            (true, (0, 0)) => (round, 0.0),
            (false, _) => (1.22, 0.08),
            // The name is further in, and there is less room beside it.
            (true, _) => (round * 1.3, 0.11),
        };
        let (x, y) = fit.name;
        // A name takes more of a side that is short.
        let long = |a: u32, b: u32| a * 5 > b * 6;
        let (by, off) = match (y != 0 && long(w, h)) || (x != 0 && long(h, w)) {
            true => (by * 1.2, off + 0.04),
            false => (by, off),
        };
        (by, (-off * x as f32, -off * y as f32))
    }

    /// How much smaller it is to be in a circle, which would lose what reaches
    /// into the corners; none for pictures without the word.
    fn in_circle(self) -> Option<f32> {
        Some(match self {
            Scene::Neon | Scene::Flaps | Scene::Chair => 1.4,
            Scene::Curtain | Scene::Pop => 1.3,
            Scene::Board => 1.25,
            Scene::Burst => 1.1,
            Scene::Tape => 1.0,
            _ => return None,
        })
    }

    /// The picture as `w`×`h` opaque RGBA pixels, for slots like `fit`;
    /// nothing but black for those that come as files.
    pub fn draw(self, w: u32, h: u32, fit: Fit) -> Vec<u8> {
        let (by, (dx, dy)) = self.placed((w, h), fit);
        picture(w, h, |sheet, (x, y)| {
            let (sheet, at) = (&sheet.shrunk(by), ((x - dx) * by, (y - dy) * by));
            let mut p = Paint::default();
            match self {
                Scene::Person => person(sheet, at, &mut p),
                Scene::Night => night(sheet, at, &mut p),
                Scene::Heart => hearts(sheet, at, &mut p),
                Scene::Coffee => coffee(sheet, at, &mut p),
                Scene::Bars => bars(sheet, at, &mut p),
                Scene::Neon => away::neon(sheet, at, &mut p),
                Scene::Curtain => away::curtain(sheet, at, &mut p),
                Scene::Board => away::board(sheet, at, &mut p),
                Scene::Pop => away::pop(sheet, at, &mut p),
                Scene::Burst => away::burst(sheet, at, &mut p),
                Scene::Flaps => away::flaps(sheet, at, &mut p),
                Scene::Tape => away::tape(sheet, at, &mut p),
                Scene::Chair => away::chair(sheet, at, &mut p),
                Scene::Nap | Scene::Latte => p.over(rgb(0), 1.0),
            }
            p
        })
    }
}

/// How far down `y` is, 0 to 1.
fn down(sheet: &Sheet, y: f32) -> f32 {
    y / sheet.half.1 / 2.0 + 0.5
}

fn person(sheet: &Sheet, (x, y): (f32, f32), p: &mut Paint) {
    p.over(ramp(&[0x4A5470, 0x262C3F], down(sheet, y)), 1.0);
    let head = disc((x, y + 0.09), 0.15);
    let body = round_box((x, y - 0.44), (0.28, 0.27), 0.22);
    p.over(rgb(0x8893B3), sheet.cover(head.min(body)));
}

fn night(sheet: &Sheet, (x, y): (f32, f32), p: &mut Paint) {
    p.over(ramp(&[0x0B1033, 0x232A6B, 0x4B3B8F], down(sheet, y)), 1.0);
    // At most one star in each square of a grid, off its middle.
    const CELL: f32 = 0.11;
    let (cx, cy) = ((x / CELL).floor(), (y / CELL).floor());
    let seed = (cx as i32 + 512) as u32 * 1031 + (cy as i32 + 512) as u32;
    if chance(seed) < 0.55 {
        let at = (
            x - (cx + 0.3 + 0.4 * chance(seed ^ 77)) * CELL,
            y - (cy + 0.3 + 0.4 * chance(seed ^ 991)) * CELL,
        );
        let size = 0.002 + 0.004 * chance(seed ^ 4242);
        let bright = 0.5 + 0.5 * chance(seed ^ 31);
        p.over(rgb(0xFFF7DA), bright * sheet.cover(disc(at, size)));
    }
    let moon = disc((x, y), 0.17).max(-disc((x - 0.085, y + 0.05), 0.145));
    let glow = (1.0 - disc((x + 0.03, y), 0.17).max(0.0) / 0.2).clamp(0.0, 1.0);
    p.over(rgb(0xFFE9A8), 0.14 * glow * glow);
    p.over(rgb(0xFFE9A8), sheet.cover(moon));
}

fn hearts(sheet: &Sheet, (x, y): (f32, f32), p: &mut Paint) {
    p.over(ramp(&[0xFFD9E8, 0xFFB5D2], down(sheet, y)), 1.0);
    // Small ones all over, every other row moved by half.
    const CELL: f32 = 0.17;
    let row = (y / CELL).round();
    let shift = if row.rem_euclid(2.0) == 1.0 { 0.5 } else { 0.0 };
    let col = (x / CELL - shift).round() + shift;
    let small = heart((x - col * CELL, y - row * CELL), 0.03);
    p.over(rgb(0xFFFFFF), 0.5 * sheet.cover(small));
    let big = heart((x, y), 0.21);
    p.over(
        ramp(&[0xFFC6DC, 0xFFBAD5], down(sheet, y)),
        sheet.cover(big - 0.05),
    );
    p.over(rgb(0xFF5F96), sheet.cover(big));
    let shine = disc((x + 0.105, y + 0.095), 0.03);
    p.over(rgb(0xFFFFFF), 0.75 * sheet.cover(shine));
}

fn coffee(sheet: &Sheet, (x, y): (f32, f32), p: &mut Paint) {
    p.over(ramp(&[0xF8EAD6, 0xEED5B4], down(sheet, y)), 1.0);
    let y = y - 0.03;
    let (brown, cup) = (rgb(0x7B4B2A), rgb(0xFFFFFF));
    // The saucer, the handle, then the cup over both.
    p.over(
        rgb(0xD8B58A),
        sheet.cover(round_box((x, y - 0.215), (0.25, 0.018), 0.018)),
    );
    let handle = disc((x - 0.165, y - 0.06), 0.065).abs() - 0.017;
    p.over(cup, sheet.cover(handle));
    // Rounder below than above.
    let body = match y > 0.05 {
        true => round_box((x, y - 0.06), (0.17, 0.135), 0.11),
        false => round_box((x, y - 0.06), (0.17, 0.135), 0.015),
    };
    p.over(cup, sheet.cover(body));
    p.over(
        brown,
        sheet.cover(round_box((x, y + 0.045), (0.145, 0.013), 0.013)),
    );
    let mark = heart((x, y - 0.075), 0.042);
    p.over(rgb(0xE08D5B), sheet.cover(mark));
    // Steam.
    for (i, sx) in [-0.075, 0.0, 0.075].into_iter().enumerate() {
        let wave = 0.016 * ((y + 0.1) * 42.0 + i as f32 * 1.3).sin();
        let along = (y + 0.18).abs() - 0.065;
        let line = (x - sx - wave).abs() - 0.009;
        let fade = (1.0 - along.max(-0.065) / 0.065 - 1.0).clamp(0.0, 1.0);
        p.over(brown, 0.5 * fade.sqrt() * sheet.cover(line.max(along)));
    }
}

fn bars(sheet: &Sheet, (x, y): (f32, f32), p: &mut Paint) {
    const TOP: [u32; 7] = [
        0xC0C0C0, 0xC0C000, 0x00C0C0, 0x00C000, 0xC000C0, 0xC00000, 0x0000C0,
    ];
    const MIDDLE: [u32; 7] = [
        0x0000C0, 0x131313, 0xC000C0, 0x131313, 0x00C0C0, 0x131313, 0xC0C0C0,
    ];
    const BELOW: [u32; 7] = [
        0x00214C, 0xFFFFFF, 0x32006A, 0x131313, 0x131313, 0x090909, 0x1D1D1D,
    ];
    let across = (x / sheet.half.0 / 2.0 + 0.5) * 7.0;
    let row = match down(sheet, y) {
        d if d < 0.68 => TOP,
        d if d < 0.76 => MIDDLE,
        _ => BELOW,
    };
    let i = (across as usize).min(6);
    p.over(rgb(row[i]), 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_cover_the_whole_slot() {
        for (w, h) in [(120, 120), (160, 90), (90, 120)] {
            let fits = [(false, (0, 0)), (true, (0, 1)), (false, (-1, 0))];
            let fits = fits.map(|(round, name)| Fit { round, name });
            for (scene, fit) in Scene::ALL.into_iter().flat_map(|s| fits.map(|f| (s, f))) {
                let px = scene.draw(w, h, fit);
                assert_eq!(px.len(), (w * h * 4) as usize);
                assert!(
                    px.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
                    "{scene:?}"
                );
            }
        }
    }
}
