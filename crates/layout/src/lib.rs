//! Layout engine for crewcam.
//!
//! A [`Preset`] describes how face-cam slots are arranged on the output canvas
//! (1920×1080 landscape or 1080×1920 portrait). [`compute`] turns a preset and a
//! slot count into concrete pixel rectangles. Ordering of sources (manual drag
//! order, A→Z, …) lives in [`order`].

pub mod order;

use serde::{Deserialize, Serialize};

/// Output canvas orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// 16:9, 1920×1080.
    Landscape,
    /// 9:16, 1080×1920.
    Portrait,
}

impl Orientation {
    /// Canvas size in pixels as `(width, height)`.
    pub fn canvas_size(self) -> (f32, f32) {
        match self {
            Orientation::Landscape => (1920.0, 1080.0),
            Orientation::Portrait => (1080.0, 1920.0),
        }
    }
}

/// How slots are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    /// A row along the bottom edge; wraps upward when it runs out of width.
    Bottom,
    /// A row along the top edge; wraps downward.
    Top,
    /// A column along the left edge; wraps rightward.
    Left,
    /// A column along the right edge; wraps leftward.
    Right,
    /// A centered grid that picks the column count giving the largest slots.
    /// Ignores [`Preset::slot_size`].
    Grid,
}

/// Slot aspect ratio, e.g. 1:1 or 4:3. Face crops use the same ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aspect {
    pub w: u16,
    pub h: u16,
}

impl Aspect {
    pub const SQUARE: Aspect = Aspect { w: 1, h: 1 };
    pub const FOUR_THREE: Aspect = Aspect { w: 4, h: 3 };
    pub const SIXTEEN_NINE: Aspect = Aspect { w: 16, h: 9 };
    pub const THREE_FOUR: Aspect = Aspect { w: 3, h: 4 };

    /// Width divided by height.
    pub fn ratio(self) -> f32 {
        f32::from(self.w.max(1)) / f32::from(self.h.max(1))
    }
}

/// A saved layout preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub orientation: Orientation,
    pub kind: LayoutKind,
    /// Slot width in canvas pixels (ignored by [`LayoutKind::Grid`]).
    pub slot_size: f32,
    /// Space between slots in canvas pixels.
    pub gap: f32,
    /// Distance from the canvas edges in canvas pixels.
    pub margin: f32,
    pub aspect: Aspect,
}

/// Smallest and largest slot width the editor allows.
pub const SLOT_SIZE_RANGE: (f32, f32) = (120.0, 640.0);

/// An axis-aligned rectangle in canvas pixels. Fractional values are kept on
/// purpose: the compositor samples sub-pixel crops so motion stays smooth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Computes the slot rectangles for `count` sources, in on-air order.
pub fn compute(preset: &Preset, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let (cw, ch) = preset.orientation.canvas_size();
    let ratio = preset.aspect.ratio();
    let gap = preset.gap.max(0.0);
    let margin = preset.margin.max(0.0).min(cw.min(ch) / 2.0 - 1.0);

    match preset.kind {
        LayoutKind::Grid => grid(count, cw, ch, ratio, gap, margin),
        kind => edge(kind, count, preset.slot_size, cw, ch, ratio, gap, margin),
    }
}

fn grid(count: usize, cw: f32, ch: f32, ratio: f32, gap: f32, margin: f32) -> Vec<Rect> {
    // Pick the column count that yields the widest slot that still fits.
    let (cols, rows, w) = (1..=count)
        .map(|cols| {
            let rows = count.div_ceil(cols);
            let by_width = (cw - 2.0 * margin - (cols as f32 - 1.0) * gap) / cols as f32;
            let by_height = (ch - 2.0 * margin - (rows as f32 - 1.0) * gap) / rows as f32 * ratio;
            (cols, rows, by_width.min(by_height).max(1.0))
        })
        .fold((1, count, 0.0_f32), |best, cand| {
            if cand.2 > best.2 { cand } else { best }
        });

    let h = w / ratio;
    let total_h = rows as f32 * h + (rows as f32 - 1.0) * gap;
    let y0 = (ch - total_h) / 2.0;

    (0..count)
        .map(|i| {
            let row = i / cols;
            let in_row = cols.min(count - row * cols);
            let row_w = in_row as f32 * w + (in_row as f32 - 1.0) * gap;
            let x0 = (cw - row_w) / 2.0;
            Rect {
                x: x0 + (i - row * cols) as f32 * (w + gap),
                y: y0 + row as f32 * (h + gap),
                w,
                h,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn edge(
    kind: LayoutKind,
    count: usize,
    slot_size: f32,
    cw: f32,
    ch: f32,
    ratio: f32,
    gap: f32,
    margin: f32,
) -> Vec<Rect> {
    let horizontal = matches!(kind, LayoutKind::Bottom | LayoutKind::Top);
    let mut w = slot_size.clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1);
    let mut h = w / ratio;

    // Never let a slot exceed the usable area in either direction.
    let (avail_w, avail_h) = (cw - 2.0 * margin, ch - 2.0 * margin);
    if w > avail_w {
        w = avail_w;
        h = w / ratio;
    }
    if h > avail_h {
        h = avail_h;
        w = h * ratio;
    }

    // Lay slots along the main axis, wrapping into extra lines when needed. If
    // the wrapped lines would run off the canvas, shrink slots until they fit.
    let (span, cross_avail) = if horizontal {
        (avail_w, avail_h)
    } else {
        (avail_h, avail_w)
    };
    let (per_line, unit, cross) = loop {
        let (unit, cross) = if horizontal { (w, h) } else { (h, w) };
        let per_line = (((span + gap) / (unit + gap)).floor() as usize).max(1);
        let lines = count.div_ceil(per_line) as f32;
        if lines * cross + (lines - 1.0) * gap <= cross_avail || w < 8.0 {
            break (per_line, unit, cross);
        }
        w *= 0.97;
        h = w / ratio;
    };
    let main_len = if horizontal { cw } else { ch };

    (0..count)
        .map(|i| {
            let line = i / per_line;
            let in_line = per_line.min(count - line * per_line);
            let line_len = in_line as f32 * unit + (in_line as f32 - 1.0) * gap;
            let main = (main_len - line_len) / 2.0 + (i - line * per_line) as f32 * (unit + gap);
            let offset = line as f32 * (cross + gap);
            let (x, y) = match kind {
                LayoutKind::Bottom => (main, ch - margin - h - offset),
                LayoutKind::Top => (main, margin + offset),
                LayoutKind::Left => (margin + offset, main),
                LayoutKind::Right => (cw - margin - w - offset, main),
                LayoutKind::Grid => unreachable!("grid handled separately"),
            };
            Rect { x, y, w, h }
        })
        .collect()
}

/// The presets a fresh install starts with.
pub fn default_presets() -> Vec<Preset> {
    let p = |id: &str, name: &str, orientation, kind, slot_size, gap, margin, aspect| Preset {
        id: id.into(),
        name: name.into(),
        orientation,
        kind,
        slot_size,
        gap,
        margin,
        aspect,
    };
    use LayoutKind::*;
    use Orientation::*;
    vec![
        p(
            "bottom-bar",
            "하단 바",
            Landscape,
            Bottom,
            260.0,
            12.0,
            24.0,
            Aspect::SQUARE,
        ),
        p(
            "right-stack",
            "우측 스택",
            Landscape,
            Right,
            240.0,
            10.0,
            24.0,
            Aspect::FOUR_THREE,
        ),
        p(
            "talk-grid",
            "토크 그리드",
            Landscape,
            Grid,
            300.0,
            16.0,
            40.0,
            Aspect::SIXTEEN_NINE,
        ),
        p(
            "portrait-bottom",
            "세로 하단",
            Portrait,
            Bottom,
            340.0,
            10.0,
            24.0,
            Aspect::SQUARE,
        ),
        p(
            "portrait-grid",
            "세로 그리드",
            Portrait,
            Grid,
            300.0,
            12.0,
            32.0,
            Aspect::THREE_FOUR,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 0.01;

    fn preset(kind: LayoutKind, orientation: Orientation, size: f32, aspect: Aspect) -> Preset {
        Preset {
            id: "t".into(),
            name: "t".into(),
            orientation,
            kind,
            slot_size: size,
            gap: 10.0,
            margin: 20.0,
            aspect,
        }
    }

    fn inside_canvas(p: &Preset, rects: &[Rect]) {
        let (cw, ch) = p.orientation.canvas_size();
        for r in rects {
            assert!(r.x >= -EPS && r.y >= -EPS, "{r:?} starts outside canvas");
            assert!(
                r.right() <= cw + EPS && r.bottom() <= ch + EPS,
                "{r:?} ends outside canvas"
            );
        }
    }

    fn no_overlap(rects: &[Rect]) {
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap = a.x < b.right() - EPS
                    && b.x < a.right() - EPS
                    && a.y < b.bottom() - EPS
                    && b.y < a.bottom() - EPS;
                assert!(!overlap, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn zero_sources_gives_no_slots() {
        let p = preset(
            LayoutKind::Bottom,
            Orientation::Landscape,
            200.0,
            Aspect::SQUARE,
        );
        assert!(compute(&p, 0).is_empty());
    }

    #[test]
    fn bottom_bar_is_centered_single_row() {
        let p = preset(
            LayoutKind::Bottom,
            Orientation::Landscape,
            200.0,
            Aspect::SQUARE,
        );
        let r = compute(&p, 4);
        assert_eq!(r.len(), 4);
        let row_w = 4.0 * 200.0 + 3.0 * 10.0;
        assert!((r[0].x - (1920.0 - row_w) / 2.0).abs() < EPS);
        for s in &r {
            assert!((s.bottom() - (1080.0 - 20.0)).abs() < EPS);
            assert!((s.w - 200.0).abs() < EPS && (s.h - 200.0).abs() < EPS);
        }
        // Left-to-right in order.
        assert!(r.windows(2).all(|w| w[0].x < w[1].x));
        inside_canvas(&p, &r);
    }

    #[test]
    fn bottom_bar_wraps_upward_when_full() {
        let p = preset(
            LayoutKind::Bottom,
            Orientation::Landscape,
            600.0,
            Aspect::SQUARE,
        );
        // (1880 + 10) / (600 + 10) = 3 per line.
        let r = compute(&p, 4);
        assert!((r[0].y - r[2].y).abs() < EPS);
        assert!(r[3].y < r[0].y, "4th slot should sit on a higher line");
        inside_canvas(&p, &r);
        no_overlap(&r);
    }

    #[test]
    fn right_stack_hugs_right_edge() {
        let p = preset(
            LayoutKind::Right,
            Orientation::Landscape,
            240.0,
            Aspect::FOUR_THREE,
        );
        let r = compute(&p, 3);
        for s in &r {
            assert!((s.right() - (1920.0 - 20.0)).abs() < EPS);
            assert!((s.h - 180.0).abs() < EPS);
        }
        assert!(r.windows(2).all(|w| w[0].y < w[1].y));
        inside_canvas(&p, &r);
    }

    #[test]
    fn grid_six_landscape_fits_and_does_not_overlap() {
        let p = preset(
            LayoutKind::Grid,
            Orientation::Landscape,
            0.0,
            Aspect::SIXTEEN_NINE,
        );
        let r = compute(&p, 6);
        assert_eq!(r.len(), 6);
        inside_canvas(&p, &r);
        no_overlap(&r);
        // All slots share a size and keep the aspect ratio.
        for s in &r {
            assert!((s.w - r[0].w).abs() < EPS);
            assert!((s.w / s.h - 16.0 / 9.0).abs() < 0.001);
        }
    }

    #[test]
    fn grid_centers_a_short_last_row() {
        let p = preset(
            LayoutKind::Grid,
            Orientation::Landscape,
            0.0,
            Aspect::SQUARE,
        );
        let r = compute(&p, 5);
        let last = r.last().unwrap();
        let centre = last.x + last.w / 2.0;
        // A lone or partial last row should be centered horizontally.
        let row: Vec<_> = r.iter().filter(|s| (s.y - last.y).abs() < EPS).collect();
        let left = row.iter().map(|s| s.x).fold(f32::MAX, f32::min);
        let right = row.iter().map(|s| s.right()).fold(f32::MIN, f32::max);
        assert!(
            ((left + right) / 2.0 - 960.0).abs() < EPS,
            "row centre {centre}"
        );
    }

    #[test]
    fn many_sources_still_fit() {
        for kind in [
            LayoutKind::Bottom,
            LayoutKind::Top,
            LayoutKind::Left,
            LayoutKind::Right,
            LayoutKind::Grid,
        ] {
            for orientation in [Orientation::Landscape, Orientation::Portrait] {
                let p = preset(kind, orientation, 160.0, Aspect::FOUR_THREE);
                let r = compute(&p, 12);
                assert_eq!(r.len(), 12);
                inside_canvas(&p, &r);
                no_overlap(&r);
            }
        }
    }

    #[test]
    fn big_slots_with_many_sources_shrink_to_fit() {
        // 640px squares, 2 per line → 6 lines would need ~3.9k px of height.
        let p = preset(
            LayoutKind::Bottom,
            Orientation::Landscape,
            640.0,
            Aspect::SQUARE,
        );
        let r = compute(&p, 12);
        assert!(r[0].w < 640.0);
        inside_canvas(&p, &r);
        no_overlap(&r);
    }

    #[test]
    fn oversized_slot_is_clamped_to_canvas() {
        let p = preset(
            LayoutKind::Left,
            Orientation::Portrait,
            640.0,
            Aspect::THREE_FOUR,
        );
        let r = compute(&p, 2);
        inside_canvas(&p, &r);
    }

    #[test]
    fn portrait_canvas_size() {
        assert_eq!(Orientation::Portrait.canvas_size(), (1080.0, 1920.0));
    }

    #[test]
    fn presets_round_trip_as_json() {
        let presets = default_presets();
        let json = serde_json::to_string(&presets).unwrap();
        assert!(json.contains("\"orientation\":\"landscape\""));
        let back: Vec<Preset> = serde_json::from_str(&json).unwrap();
        assert_eq!(presets, back);
    }
}
