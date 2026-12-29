//! Tells a change of scene from things moving in it.
//!
//! The frame is reduced to a coarse grid of brightness and compared with the
//! one from about a second before, so a cut and a fade both show, while a
//! pop-up or an overlay changes only the cells it covers.

use crate::{Image, Rect};
use std::collections::VecDeque;

const COLS: usize = 32;
const ROWS: usize = 18;
/// A cell this much brighter or darker (0..255) has changed.
const CHANGED: i16 = 18;
/// Frames looked back (at 4 a second, a second).
const BACK: usize = 4;

/// Which parts of the frame changed over the last second.
#[derive(Debug, Clone, Default)]
pub struct Change {
    /// Row by row; empty when there was nothing to compare with.
    cells: Vec<bool>,
}

impl Change {
    /// Fraction of `area` (normalized) that changed.
    pub fn within(&self, area: Rect) -> f32 {
        if self.cells.len() != COLS * ROWS {
            return 0.0;
        }
        let span = |from: f32, size: f32, n: usize| {
            let a = ((from * n as f32).floor().max(0.0) as usize).min(n - 1);
            let b = (((from + size) * n as f32).ceil().max(0.0) as usize).clamp(a + 1, n);
            a..b
        };
        let (xs, ys) = (span(area.x, area.w, COLS), span(area.y, area.h, ROWS));
        let total = xs.len() * ys.len();
        let changed = ys
            .flat_map(|y| xs.clone().map(move |x| y * COLS + x))
            .filter(|&i| self.cells[i])
            .count();
        changed as f32 / total as f32
    }

    #[cfg(test)]
    pub(crate) fn of(area: Rect) -> Self {
        let inside = |i: usize| {
            let (x, y) = (
                (i % COLS) as f32 / COLS as f32,
                (i / COLS) as f32 / ROWS as f32,
            );
            x >= area.x && x < area.x + area.w && y >= area.y && y < area.y + area.h
        };
        Self {
            cells: (0..COLS * ROWS).map(inside).collect(),
        }
    }
}

/// Compares the frames of one source, fed at a steady few a second.
#[derive(Debug, Default)]
pub struct SceneWatch {
    seen: VecDeque<Vec<i16>>,
}

impl SceneWatch {
    pub fn see(&mut self, image: &Image) -> Change {
        let Some(now) = grid(image) else {
            return Change::default();
        };
        let cells = self.seen.front().map_or(Vec::new(), |then| {
            now.iter()
                .zip(then)
                .map(|(a, b)| (a - b).abs() > CHANGED)
                .collect()
        });
        if self.seen.len() == BACK {
            self.seen.pop_front();
        }
        self.seen.push_back(now);
        Change { cells }
    }
}

/// Mean brightness of each cell, from every other pixel.
fn grid(image: &Image) -> Option<Vec<i16>> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w < COLS || h < ROWS || image.bgra.len() < w * h * 4 {
        return None;
    }
    let mut sum = vec![(0u32, 0u32); COLS * ROWS];
    for y in (0..h).step_by(2) {
        let row = &image.bgra[y * w * 4..][..w * 4];
        for x in (0..w).step_by(2) {
            let p = &row[x * 4..x * 4 + 3];
            let luma = (p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4;
            let cell = &mut sum[y * ROWS / h * COLS + x * COLS / w];
            cell.0 += luma;
            cell.1 += 1;
        }
    }
    Some(sum.iter().map(|(s, n)| (s / (*n).max(1)) as i16).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64×36 frame of brightness `base` with a box of brightness `v` in it.
    fn frame(base: u8, area: Rect, v: u8) -> Image {
        let (w, h) = (64u32, 36u32);
        let bgra = (0..w * h)
            .flat_map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                let inside =
                    x >= area.x && x < area.x + area.w && y >= area.y && y < area.y + area.h;
                let l = if inside { v } else { base };
                [l, l, l, 255]
            })
            .collect();
        Image {
            width: w,
            height: h,
            bgra,
        }
    }

    #[test]
    fn a_pop_up_changes_its_place_and_a_cut_everything() {
        let pop = Rect {
            x: 0.25,
            y: 0.25,
            w: 0.5,
            h: 0.5,
        };
        let mut s = SceneWatch::default();
        assert_eq!(s.see(&frame(60, pop, 60)).within(Rect::FULL), 0.0);
        assert_eq!(s.see(&frame(64, pop, 64)).within(Rect::FULL), 0.0, "noise");
        let c = s.see(&frame(60, pop, 200));
        assert!(c.within(pop) > 0.85 && c.within(Rect::FULL) < 0.35);
        // A fade over a second is seen once it has gone far enough.
        let mut most = 0f32;
        for l in [60, 75, 90, 105, 120] {
            most = most.max(s.see(&frame(l, pop, 200)).within(Rect::FULL));
        }
        assert!(most > 0.7, "{most}");
    }
}
