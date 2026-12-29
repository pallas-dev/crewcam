//! Layout engine for crewcam.
//!
//! A [`SlotLayout`] describes how face-cam slots are arranged on the
//! 1920×1080 output canvas and how they look. [`compute`] turns it and a slot
//! count into concrete pixel rectangles. Ordering of sources (manual drag
//! order, A→Z, …) lives in [`order`].

pub mod order;

use serde::{Deserialize, Serialize};

/// Output canvas size in pixels: always 16:9 landscape.
pub const CANVAS: (f32, f32) = (1920.0, 1080.0);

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
    /// A row in the top-left corner: along the top edge from the left.
    TopLeft,
    /// A row in the top-right corner: along the top edge, ending at the right.
    TopRight,
    /// A row in the bottom-left corner.
    BottomLeft,
    /// A row in the bottom-right corner.
    BottomRight,
    /// A centered grid that picks the column count giving the largest slots.
    /// Ignores [`SlotLayout::slot_size`].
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

/// What a slot looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotShape {
    #[default]
    Rect,
    /// A circle; the slot is always square.
    Circle,
}

/// What a slot shows while face follow finds no face in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoFace {
    /// Left out of the output; its place stays empty.
    #[default]
    Hide,
    /// Filled with black, name tag included.
    Black,
}

/// Where a slot's name sits: one of nine spots, corners and edges and the middle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamePos {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    #[default]
    BottomLeft,
    Bottom,
    BottomRight,
}

impl NamePos {
    /// Row by row, as the picker shows them.
    pub const ALL: [NamePos; 9] = [
        NamePos::TopLeft,
        NamePos::Top,
        NamePos::TopRight,
        NamePos::Left,
        NamePos::Center,
        NamePos::Right,
        NamePos::BottomLeft,
        NamePos::Bottom,
        NamePos::BottomRight,
    ];

    /// Column (0 left, 1 middle, 2 right) and row (0 top, 1 middle, 2 bottom).
    pub fn grid(self) -> (u8, u8) {
        let i = NamePos::ALL.iter().position(|&p| p == self).unwrap_or(6) as u8;
        (i % 3, i / 3)
    }
}

/// Inside the slot, or just past its nearest edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSide {
    #[default]
    Inside,
    /// Above, below or beside the slot. The middle spot stays inside.
    Outside,
}

/// Name text size, relative to the one picked from the slot height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSize {
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

impl NameSize {
    pub const ALL: [NameSize; 4] = [
        NameSize::Small,
        NameSize::Medium,
        NameSize::Large,
        NameSize::Huge,
    ];

    pub fn scale(self) -> f32 {
        match self {
            NameSize::Small => 0.75,
            NameSize::Medium => 1.0,
            NameSize::Large => 1.3,
            NameSize::Huge => 1.65,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NameSize::Small => "작게",
            NameSize::Medium => "보통",
            NameSize::Large => "크게",
            NameSize::Huge => "더 크게",
        }
    }
}

/// Name text colour, `0xRRGGBB`, saved as `"#RRGGBB"`. Its outline is dark
/// for light colours and light for dark ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameColor(pub u32);

impl Default for NameColor {
    fn default() -> Self {
        NameColor(0xFFFFFF)
    }
}

impl Serialize for NameColor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("#{:06X}", self.0 & 0xFF_FFFF))
    }
}

impl<'de> Deserialize<'de> for NameColor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let hex = s.trim().trim_start_matches('#');
        match u32::from_str_radix(hex, 16) {
            Ok(v) if hex.len() == 6 => Ok(NameColor(v)),
            _ => Ok(NameColor::default()),
        }
    }
}

/// The arrangement and look of the slots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlotLayout {
    pub kind: LayoutKind,
    /// Pick the slot size from the slot count instead of [`SlotLayout::slot_size`].
    pub auto_size: bool,
    /// Slot width in canvas pixels when not [`SlotLayout::auto_size`]. A grid
    /// never grows past it but may shrink below it to fit.
    pub slot_size: f32,
    /// Space between slots in canvas pixels.
    pub gap: f32,
    /// Distance from the canvas edges in canvas pixels.
    pub margin: f32,
    /// Ratio of rectangular slots; see [`SlotLayout::aspect`].
    pub aspect: Aspect,
    pub shape: SlotShape,
    /// Show each broadcaster's name on their slot.
    pub names: bool,
    pub name_pos: NamePos,
    pub name_side: NameSide,
    pub name_size: NameSize,
    pub name_color: NameColor,
    /// Font family for names; `None` for the default.
    pub name_font: Option<String>,
    pub no_face: NoFace,
}

impl LayoutKind {
    /// The picker's 3×3 board, read row by row: corners and edges where the
    /// slots go, the grid in the middle.
    pub const BOARD: [LayoutKind; 9] = [
        LayoutKind::TopLeft,
        LayoutKind::Top,
        LayoutKind::TopRight,
        LayoutKind::Left,
        LayoutKind::Grid,
        LayoutKind::Right,
        LayoutKind::BottomLeft,
        LayoutKind::Bottom,
        LayoutKind::BottomRight,
    ];

    /// Slots run in rows (along the top or bottom edge) rather than columns.
    pub fn is_row(self) -> bool {
        !matches!(
            self,
            LayoutKind::Left | LayoutKind::Right | LayoutKind::Grid
        )
    }
}

/// Smallest and largest space between slots the editor allows.
pub const GAP_RANGE: (f32, f32) = (0.0, 120.0);

impl Default for SlotLayout {
    fn default() -> Self {
        Self {
            kind: LayoutKind::Bottom,
            auto_size: true,
            slot_size: 260.0,
            gap: 12.0,
            margin: 24.0,
            aspect: Aspect::SQUARE,
            shape: SlotShape::Rect,
            names: true,
            name_pos: NamePos::BottomLeft,
            name_side: NameSide::Inside,
            name_size: NameSize::Medium,
            name_color: NameColor::default(),
            name_font: None,
            no_face: NoFace::Hide,
        }
    }
}

impl SlotLayout {
    /// The ratio slots really get: circles are always square.
    pub fn aspect(&self) -> Aspect {
        match self.shape {
            SlotShape::Circle => Aspect::SQUARE,
            SlotShape::Rect => self.aspect,
        }
    }
}

/// Smallest and largest slot width the editor allows.
pub const SLOT_SIZE_RANGE: (f32, f32) = (120.0, 1000.0);

/// With [`SlotLayout::auto_size`], an edge bar never reaches further into the
/// canvas than this (about a quarter of its height), so the game stays visible.
pub const AUTO_MAX_DEPTH: f32 = 300.0;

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
pub fn compute(layout: &SlotLayout, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let (cw, ch) = CANVAS;
    let ratio = layout.aspect().ratio();
    let gap = layout.gap.max(0.0);
    let margin = layout.margin.max(0.0).min(cw.min(ch) / 2.0 - 1.0);

    let manual = (!layout.auto_size).then_some(layout.slot_size);
    match layout.kind {
        LayoutKind::Grid => grid(count, manual, cw, ch, ratio, gap, margin),
        kind => {
            let size = manual.unwrap_or_else(|| auto_edge_size(kind, count, ratio, gap, margin));
            edge(kind, count, size, cw, ch, ratio, gap, margin)
        }
    }
}

/// Largest slot width that puts all `count` slots in one line along the edge
/// without the bar reaching deeper than [`AUTO_MAX_DEPTH`].
fn auto_edge_size(kind: LayoutKind, count: usize, ratio: f32, gap: f32, margin: f32) -> f32 {
    let (cw, ch) = CANVAS;
    let n = count.max(1) as f32;
    if kind.is_row() {
        // A corner keeps to its half of the edge.
        let corner = !matches!(kind, LayoutKind::Top | LayoutKind::Bottom);
        let span = if corner {
            cw / 2.0 - margin
        } else {
            cw - 2.0 * margin
        };
        let fit = (span - (n - 1.0) * gap) / n;
        fit.min(AUTO_MAX_DEPTH * ratio)
    } else {
        let fit_h = (ch - 2.0 * margin - (n - 1.0) * gap) / n;
        (fit_h * ratio).min(AUTO_MAX_DEPTH)
    }
}

fn grid(
    count: usize,
    max_w: Option<f32>,
    cw: f32,
    ch: f32,
    ratio: f32,
    gap: f32,
    margin: f32,
) -> Vec<Rect> {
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

    let w = max_w.map_or(w, |m| w.min(m.clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1)));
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
    let horizontal = kind.is_row();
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
            // Corner rows start at their corner; the rest are centred.
            let start = match kind {
                LayoutKind::TopLeft | LayoutKind::BottomLeft => margin,
                LayoutKind::TopRight | LayoutKind::BottomRight => main_len - margin - line_len,
                _ => (main_len - line_len) / 2.0,
            };
            let main = start + (i - line * per_line) as f32 * (unit + gap);
            let offset = line as f32 * (cross + gap);
            let (x, y) = match kind {
                LayoutKind::Bottom | LayoutKind::BottomLeft | LayoutKind::BottomRight => {
                    (main, ch - margin - h - offset)
                }
                LayoutKind::Top | LayoutKind::TopLeft | LayoutKind::TopRight => {
                    (main, margin + offset)
                }
                LayoutKind::Left => (margin + offset, main),
                LayoutKind::Right => (cw - margin - w - offset, main),
                LayoutKind::Grid => unreachable!("grid handled separately"),
            };
            Rect { x, y, w, h }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 0.01;

    #[test]
    fn name_spots_map_to_the_grid() {
        assert_eq!(NamePos::TopLeft.grid(), (0, 0));
        assert_eq!(NamePos::Center.grid(), (1, 1));
        assert_eq!(NamePos::Right.grid(), (2, 1));
        assert_eq!(NamePos::BottomLeft.grid(), (0, 2));
        assert_eq!(NamePos::BottomRight.grid(), (2, 2));
    }

    #[test]
    fn name_colour_is_saved_as_hex() {
        let s = serde_json::to_string(&NameColor(0xFFD43B)).unwrap();
        assert_eq!(s, "\"#FFD43B\"");
        let c: NameColor = serde_json::from_str("\"#ff8fc7\"").unwrap();
        assert_eq!(c, NameColor(0xFF8FC7));
        let bad: NameColor = serde_json::from_str("\"pink\"").unwrap();
        assert_eq!(bad, NameColor::default());
    }

    fn layout(kind: LayoutKind, size: f32, aspect: Aspect) -> SlotLayout {
        SlotLayout {
            kind,
            auto_size: false,
            slot_size: size,
            gap: 10.0,
            margin: 20.0,
            aspect,
            ..SlotLayout::default()
        }
    }

    fn inside_canvas(rects: &[Rect]) {
        let (cw, ch) = CANVAS;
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
        let l = layout(LayoutKind::Bottom, 200.0, Aspect::SQUARE);
        assert!(compute(&l, 0).is_empty());
    }

    #[test]
    fn bottom_bar_is_centered_single_row() {
        let l = layout(LayoutKind::Bottom, 200.0, Aspect::SQUARE);
        let r = compute(&l, 4);
        assert_eq!(r.len(), 4);
        let row_w = 4.0 * 200.0 + 3.0 * 10.0;
        assert!((r[0].x - (1920.0 - row_w) / 2.0).abs() < EPS);
        for s in &r {
            assert!((s.bottom() - (1080.0 - 20.0)).abs() < EPS);
            assert!((s.w - 200.0).abs() < EPS && (s.h - 200.0).abs() < EPS);
        }
        // Left-to-right in order.
        assert!(r.windows(2).all(|w| w[0].x < w[1].x));
        inside_canvas(&r);
    }

    #[test]
    fn bottom_bar_wraps_upward_when_full() {
        let l = layout(LayoutKind::Bottom, 600.0, Aspect::SQUARE);
        // (1880 + 10) / (600 + 10) = 3 per line.
        let r = compute(&l, 4);
        assert!((r[0].y - r[2].y).abs() < EPS);
        assert!(r[3].y < r[0].y, "4th slot should sit on a higher line");
        inside_canvas(&r);
        no_overlap(&r);
    }

    #[test]
    fn right_stack_hugs_right_edge() {
        let l = layout(LayoutKind::Right, 240.0, Aspect::FOUR_THREE);
        let r = compute(&l, 3);
        for s in &r {
            assert!((s.right() - (1920.0 - 20.0)).abs() < EPS);
            assert!((s.h - 180.0).abs() < EPS);
        }
        assert!(r.windows(2).all(|w| w[0].y < w[1].y));
        inside_canvas(&r);
    }

    #[test]
    fn grid_six_fits_and_does_not_overlap() {
        let l = layout(LayoutKind::Grid, 0.0, Aspect::SIXTEEN_NINE);
        let r = compute(&l, 6);
        assert_eq!(r.len(), 6);
        inside_canvas(&r);
        no_overlap(&r);
        // All slots share a size and keep the aspect ratio.
        for s in &r {
            assert!((s.w - r[0].w).abs() < EPS);
            assert!((s.w / s.h - 16.0 / 9.0).abs() < 0.001);
        }
    }

    #[test]
    fn grid_centers_a_short_last_row() {
        let l = layout(LayoutKind::Grid, 0.0, Aspect::SQUARE);
        let r = compute(&l, 5);
        let last = r.last().unwrap();
        // A lone or partial last row should be centered horizontally.
        let row: Vec<_> = r.iter().filter(|s| (s.y - last.y).abs() < EPS).collect();
        let left = row.iter().map(|s| s.x).fold(f32::MAX, f32::min);
        let right = row.iter().map(|s| s.right()).fold(f32::MIN, f32::max);
        assert!(((left + right) / 2.0 - 960.0).abs() < EPS);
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
            let l = layout(kind, 160.0, Aspect::FOUR_THREE);
            let r = compute(&l, 12);
            assert_eq!(r.len(), 12);
            inside_canvas(&r);
            no_overlap(&r);
        }
    }

    #[test]
    fn big_slots_with_many_sources_shrink_to_fit() {
        // 640px squares, 2 per line → 6 lines would need ~3.9k px of height.
        let l = layout(LayoutKind::Bottom, 640.0, Aspect::SQUARE);
        let r = compute(&l, 12);
        assert!(r[0].w < 640.0);
        inside_canvas(&r);
        no_overlap(&r);
    }

    #[test]
    fn oversized_slot_is_clamped_to_canvas() {
        let l = layout(LayoutKind::Left, 640.0, Aspect::THREE_FOUR);
        inside_canvas(&compute(&l, 2));
    }

    #[test]
    fn circles_are_square_whatever_the_ratio() {
        let mut l = layout(LayoutKind::Left, 200.0, Aspect::SIXTEEN_NINE);
        l.shape = SlotShape::Circle;
        for s in compute(&l, 3) {
            assert!((s.w - s.h).abs() < EPS);
        }
        // The chosen ratio is kept for when slots go back to rectangles.
        assert_eq!(l.aspect, Aspect::SIXTEEN_NINE);
    }

    #[test]
    fn auto_size_fills_one_line_but_stays_shallow() {
        let mut l = layout(LayoutKind::Bottom, 200.0, Aspect::SQUARE);
        l.auto_size = true;
        // Few sources: as big as the depth cap allows.
        let r = compute(&l, 2);
        assert!((r[0].h - AUTO_MAX_DEPTH).abs() < EPS);
        // Many: they shrink to stay on one line.
        let r = compute(&l, 8);
        assert!(r.iter().all(|s| (s.y - r[0].y).abs() < EPS), "one line");
        assert!(r[0].h < AUTO_MAX_DEPTH);
        inside_canvas(&r);
        no_overlap(&r);
        // A corner keeps to half the width.
        l.kind = LayoutKind::BottomLeft;
        let r = compute(&l, 4);
        assert!(r.last().unwrap().right() <= 960.0 + EPS);
        // Columns cap their width instead.
        l.kind = LayoutKind::Left;
        let r = compute(&l, 2);
        assert!((r[0].w - AUTO_MAX_DEPTH).abs() < EPS);
    }

    #[test]
    fn corner_rows_start_at_their_corner() {
        let l = layout(LayoutKind::TopRight, 200.0, Aspect::SQUARE);
        let r = compute(&l, 3);
        assert!((r[2].right() - (1920.0 - 20.0)).abs() < EPS);
        assert!(r.iter().all(|s| (s.y - 20.0).abs() < EPS));
        assert!(r.windows(2).all(|w| w[0].x < w[1].x));
        let l = layout(LayoutKind::BottomLeft, 200.0, Aspect::SQUARE);
        let r = compute(&l, 3);
        assert!((r[0].x - 20.0).abs() < EPS);
        assert!((r[0].bottom() - (1080.0 - 20.0)).abs() < EPS);
        // Wrapping still stays in the corner and on the canvas.
        let l = layout(LayoutKind::BottomRight, 600.0, Aspect::SQUARE);
        let r = compute(&l, 4);
        assert!((r[3].right() - (1920.0 - 20.0)).abs() < EPS);
        inside_canvas(&r);
        no_overlap(&r);
    }

    #[test]
    fn a_manual_grid_never_grows_past_its_size() {
        let mut l = layout(LayoutKind::Grid, 200.0, Aspect::SQUARE);
        for s in compute(&l, 3) {
            assert!((s.w - 200.0).abs() < EPS);
        }
        l.auto_size = true;
        assert!(compute(&l, 3)[0].w > 200.0);
        // Too big to fit: it still shrinks.
        l.auto_size = false;
        l.slot_size = 640.0;
        let r = compute(&l, 9);
        inside_canvas(&r);
        no_overlap(&r);
    }

    #[test]
    fn older_saved_layouts_still_load() {
        // A preset as saved before shapes and names existed.
        let old = r#"{"id":"talk-grid","name":"토크 그리드","orientation":"landscape",
            "kind":"grid","slot_size":300.0,"gap":16.0,"margin":40.0,"aspect":{"w":1,"h":1}}"#;
        let l: SlotLayout = serde_json::from_str(old).unwrap();
        assert_eq!(l.kind, LayoutKind::Grid);
        assert_eq!(l.shape, SlotShape::Rect);
        assert!(l.names);
        let back: SlotLayout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(l, back);
    }
}
