//! Layout engine for crewcam.
//!
//! A [`SlotLayout`] describes how face-cam slots are arranged on the
//! 1920×1080 output canvas and how they look. [`arrange`] turns it and a slot
//! count into concrete pixel rectangles: each slot is a card holding the video
//! and, when names go outside, a strip for the name. Ordering of sources (manual drag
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

/// How thick the strokes of names are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameWeight {
    Regular,
    #[default]
    Bold,
    /// Heavier than the font's own bold, whatever weights it comes in.
    Heavy,
}

impl NameWeight {
    pub const ALL: [NameWeight; 3] = [NameWeight::Regular, NameWeight::Bold, NameWeight::Heavy];

    /// How far strokes are thickened on each side beyond what the font has,
    /// relative to the text size.
    pub fn thicken(self) -> f32 {
        match self {
            NameWeight::Heavy => 0.03,
            _ => 0.0,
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
    /// Name text size in canvas pixels.
    pub name_px: f32,
    /// Distance in canvas pixels between the name and the border next to it.
    pub name_gap: f32,
    pub name_color: NameColor,
    /// Font family for names; `None` for the default.
    pub name_font: Option<String>,
    pub name_weight: NameWeight,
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
            name_px: 24.0,
            name_gap: 12.0,
            name_color: NameColor::default(),
            name_font: None,
            name_weight: NameWeight::default(),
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

    /// The side of the video a name outside it sits on; `None` when names are
    /// off or inside.
    pub fn name_strip(&self) -> Option<Side> {
        if !self.names || self.name_side == NameSide::Inside {
            return None;
        }
        match self.name_pos.grid() {
            (_, 0) => Some(Side::Top),
            (_, 2) => Some(Side::Bottom),
            (0, _) => Some(Side::Left),
            (2, _) => Some(Side::Right),
            _ => None,
        }
    }
}

/// Smallest and largest slot width the editor allows.
pub const SLOT_SIZE_RANGE: (f32, f32) = (120.0, 1000.0);

/// With [`SlotLayout::auto_size`], an edge bar's video never reaches further
/// into the canvas than this (about a quarter of its height), so the game
/// stays visible.
pub const AUTO_MAX_DEPTH: f32 = 300.0;

/// Smallest and largest name text the editor allows, in canvas pixels.
pub const NAME_PX_RANGE: (f32, f32) = (10.0, 120.0);

/// Smallest and largest distance between a name and the border next to it.
pub const NAME_GAP_RANGE: (f32, f32) = (0.0, 100.0);

/// Height of a line of text relative to its size.
const LINE: f32 = 1.3;

/// Names beside a slot get at most this much width; longer ones are cut.
const NAME_MAX_WIDTH: f32 = 400.0;

/// An axis-aligned rectangle in canvas pixels. Fractional values are kept on
/// purpose: the compositor samples sub-pixel crops so motion stays smooth.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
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

    /// Less `l`, `t`, `r` and `b` at the sides; never below 1 px.
    fn inset(&self, l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect {
            x: self.x + l,
            y: self.y + t,
            w: (self.w - l - r).max(1.0),
            h: (self.h - t - b).max(1.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

impl Side {
    fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Top => Side::Bottom,
            Side::Right => Side::Left,
            Side::Bottom => Side::Top,
        }
    }

    /// Above or below, rather than beside.
    pub fn is_vertical(self) -> bool {
        matches!(self, Side::Top | Side::Bottom)
    }
}

/// How thick a frame picture's border is on each side, as a share of the
/// picture's width (left, right) or height (top, bottom).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameEdges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl FrameEdges {
    pub fn at(&self, side: Side) -> f32 {
        match side {
            Side::Left => self.left,
            Side::Top => self.top,
            Side::Right => self.right,
            Side::Bottom => self.bottom,
        }
    }

    /// The border is so much thicker on `side` that it is a plate to put a
    /// name on.
    pub fn has_plate(&self, side: Side) -> bool {
        let (here, across) = (self.at(side), self.at(side.opposite()));
        here > across * 2.0 && here - across > 0.04
    }
}

/// What the layout needs to know about a frame picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameInfo {
    /// The border itself.
    pub edges: FrameEdges,
    /// The border with what typically hangs from it into the window: the rest
    /// is where a face can be seen.
    pub clear: FrameEdges,
    /// Width over height of the picture.
    pub ratio: f32,
}

impl From<FrameEdges> for FrameInfo {
    /// A square picture without ornaments.
    fn from(edges: FrameEdges) -> Self {
        Self {
            edges,
            clear: edges,
            ratio: 1.0,
        }
    }
}

/// What the slots have to make room for besides the video.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Around {
    /// Width of the widest name (see [`name_width`]).
    pub name_width: f32,
    /// The frame laid over the slots, if any.
    pub frame: Option<FrameInfo>,
}

/// Where one broadcast goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    /// Everything that belongs to it: the video, and the name outside it.
    pub card: Rect,
    pub video: Rect,
    /// What the frame covers: the card, or just the video when it cannot
    /// wrap the name too.
    pub frame: Rect,
    /// The name is aligned in here (see [`Placement::align`]).
    pub name: Rect,
}

/// Stretches the two parts of a frame picture separately, so that the edge of
/// its name plate lands on the edge of the video.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Split {
    /// Cut across the height (a plate above or below) or the width.
    pub vertical: bool,
    /// The cut, as a share of the picture and of [`Slot::frame`].
    pub from: f32,
    pub to: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placement {
    pub slots: Vec<Slot>,
    /// Column and row (0 start, 1 middle, 2 end) of names in [`Slot::name`].
    pub align: (u8, u8),
    pub split: Option<Split>,
    /// How much of the video the frame covers on each side, as a share of the
    /// video's width or height; faces are framed in the rest.
    pub covered: FrameEdges,
    /// How far the frame is stretched out of its own proportions: 1 for not at
    /// all, 2 for twice as wide or tall as drawn.
    pub stretch: f32,
}

/// Roughly how wide `name` is in bold text of `px`; rather too wide than cut.
pub fn name_width(name: &str, px: f32) -> f32 {
    let em: f32 = name
        .chars()
        .map(|c| match c {
            'A'..='Z' | '@' | '%' => 0.78,
            'a'..='z' | '0'..='9' => 0.64,
            ' '..='~' => 0.45,
            _ => 1.02,
        })
        .sum();
    (em * px).ceil()
}

/// A slot's proportions: the video, and the strip for a name outside it.
#[derive(Clone, Copy)]
struct Card {
    /// Width over height of the video.
    ratio: f32,
    side: Option<Side>,
    strip: Strip,
}

#[derive(Clone, Copy)]
enum Strip {
    /// `fixed` pixels plus `share` of the whole card: the border around the
    /// name grows with the card.
    Open { fixed: f32, share: f32 },
    /// The frame's own name plate: `fixed` pixels plus `per` of the video's
    /// width, but at least `least` of it, so a plate is not squashed.
    Plate { fixed: f32, per: f32, least: f32 },
}

impl Card {
    fn is_vertical(&self) -> bool {
        self.side.is_none_or(Side::is_vertical)
    }

    /// Size of the card around a video `w` wide.
    fn size(&self, w: f32) -> (f32, f32) {
        let h = w / self.ratio;
        let grow = |len: f32| match self.strip {
            Strip::Open { fixed, share } => (len + fixed) / (1.0 - share),
            Strip::Plate { fixed, per, least } => len + (fixed + per * w).max(least * w),
        };
        if self.is_vertical() {
            (w, grow(h))
        } else {
            (grow(w), h)
        }
    }

    /// Widest video whose card fits `max_w`×`max_h`.
    fn fit(&self, max_w: f32, max_h: f32) -> f32 {
        // `per_w`: length of the video along the strip's side per width.
        let shrink = |len: f32, per_w: f32| match self.strip {
            Strip::Open { fixed, share } => (len * (1.0 - share) - fixed) / per_w,
            Strip::Plate { fixed, per, least } => {
                ((len - fixed) / (per_w + per)).min(len / (per_w + least))
            }
        };
        let w = if self.is_vertical() {
            max_w.min(shrink(max_h, 1.0 / self.ratio))
        } else {
            shrink(max_w, 1.0).min(max_h * self.ratio)
        };
        w.max(1.0)
    }
}

/// `a` and `b` as a factor of at least 1, whichever is bigger.
fn off_by(a: f32, b: f32) -> f32 {
    if a > 0.0 && b > 0.0 {
        (a / b).max(b / a)
    } else {
        1.0
    }
}

/// Places `count` slots, in on-air order.
pub fn arrange(layout: &SlotLayout, count: usize, around: &Around) -> Placement {
    if count == 0 {
        return Placement::default();
    }
    let ratio = layout.aspect().ratio();
    let line = layout.name_px * LINE;
    let name_gap = layout.name_gap.max(0.0);
    let side = layout.name_strip();
    let frame = around.frame.unwrap_or(FrameEdges::default().into());
    let edges = frame.edges;
    let plate = side.is_some_and(|s| edges.has_plate(s));
    // A ring stretched over a circle and a name would no longer be round.
    let wraps = around.frame.is_some() && (layout.shape == SlotShape::Rect || plate);

    let card = match side {
        None => Card {
            ratio,
            side,
            strip: Strip::Open {
                fixed: 0.0,
                share: 0.0,
            },
        },
        Some(s) => {
            let text = if s.is_vertical() {
                line
            } else {
                around.name_width.clamp(line, NAME_MAX_WIDTH)
            };
            let strip = if plate {
                // The plate keeps the picture's proportions, within reason:
                // it has to hold the text, its distance on both sides and a
                // border as thin as the thinnest one. In picture heights:
                let rim = [Side::Left, Side::Top, Side::Right, Side::Bottom]
                    .into_iter()
                    .filter(|&b| b != s)
                    .map(|b| edges.at(b) * if b.is_vertical() { 1.0 } else { frame.ratio })
                    .fold(f32::MAX, f32::min);
                let drawn = edges.at(s) * if s.is_vertical() { 1.0 } else { frame.ratio };
                // Pixels per picture height for each pixel of video width.
                let scale = 1.0 / if s.is_vertical() { frame.ratio } else { ratio };
                Strip::Plate {
                    fixed: text + 2.0 * name_gap,
                    per: 2.0 * rim * scale,
                    least: 0.8 * drawn * scale,
                }
            } else if wraps {
                Strip::Open {
                    fixed: text + 2.0 * name_gap,
                    share: edges.at(s).clamp(0.0, 0.5),
                }
            } else {
                Strip::Open {
                    fixed: text + name_gap,
                    share: 0.0,
                }
            };
            Card { ratio, side, strip }
        }
    };

    let (cw, ch) = CANVAS;
    let gap = layout.gap.max(0.0);
    let margin = layout.margin.max(0.0).min(cw.min(ch) / 2.0 - 1.0);
    let manual = (!layout.auto_size).then_some(layout.slot_size);
    let (video_w, spots) = match layout.kind {
        LayoutKind::Grid => grid(count, manual, &card, gap, margin),
        kind => {
            let size = manual.unwrap_or_else(|| auto_edge_size(kind, count, &card, gap, margin));
            edge(kind, count, size, &card, gap, margin)
        }
    };
    let (card_w, card_h) = card.size(video_w);
    let video_h = video_w / ratio;

    let slots = spots
        .into_iter()
        .map(|(x, y)| {
            let whole = Rect {
                x,
                y,
                w: card_w,
                h: card_h,
            };
            let video = Rect {
                x: if side == Some(Side::Left) {
                    whole.right() - video_w
                } else {
                    x
                },
                y: if side == Some(Side::Top) {
                    whole.bottom() - video_h
                } else {
                    y
                },
                w: video_w,
                h: video_h,
            };
            let name = match side {
                None => inside_box(&video, &edges, layout.shape, name_gap, line),
                Some(s) => {
                    let strip = match s {
                        Side::Left => whole.inset(0.0, 0.0, video_w, 0.0),
                        Side::Right => whole.inset(video_w, 0.0, 0.0, 0.0),
                        Side::Top => whole.inset(0.0, 0.0, 0.0, video_h),
                        Side::Bottom => whole.inset(0.0, video_h, 0.0, 0.0),
                    };
                    // The border under the name, unless it is a plate: that
                    // has a border on both sides, so the middle is the middle.
                    let border = |b: Side| {
                        if !wraps || (plate && b == s) {
                            0.0
                        } else if b.is_vertical() {
                            edges.at(b) * card_h
                        } else {
                            edges.at(b) * card_w
                        }
                    };
                    let far = if wraps { name_gap } else { 0.0 };
                    let (l, t, r, b) = match s {
                        Side::Top => (
                            border(Side::Left) + far,
                            border(s) + far,
                            border(Side::Right) + far,
                            name_gap,
                        ),
                        Side::Bottom => (
                            border(Side::Left) + far,
                            name_gap,
                            border(Side::Right) + far,
                            border(s) + far,
                        ),
                        Side::Left => (border(s) + far, 0.0, name_gap, 0.0),
                        Side::Right => (name_gap, 0.0, border(s) + far, 0.0),
                    };
                    strip.inset(l, t, r, b)
                }
            };
            Slot {
                card: whole,
                video,
                frame: if wraps { whole } else { video },
                name,
            }
        })
        .collect();

    let (col, row) = layout.name_pos.grid();
    let align = match side {
        None => (col, row),
        Some(Side::Top | Side::Bottom) => (col, 1),
        // Beside a bare slot names keep close to it.
        Some(_) if wraps => (1, 1),
        Some(Side::Left) => (2, 1),
        Some(Side::Right) => (0, 1),
    };
    let split = side.filter(|_| plate).map(|s| {
        let (strip, len) = if s.is_vertical() {
            (card_h - video_h, card_h)
        } else {
            (card_w - video_w, card_w)
        };
        let (from, to) = (edges.at(s), strip / len);
        let (from, to) = match s {
            Side::Left | Side::Top => (from, to),
            Side::Right | Side::Bottom => (1.0 - from, 1.0 - to),
        };
        Split {
            vertical: s.is_vertical(),
            from,
            to,
        }
    });
    let drawn = |across: f32, down: f32| across * frame.ratio / down.max(0.01);
    let mut covered = FrameEdges::default();
    let mut stretch = 1.0;
    if around.frame.is_some() {
        // A ring's opening is round: how far it is from the sides in the
        // middle counts, not on the whole.
        let clear = match layout.shape {
            SlotShape::Rect => frame.clear,
            SlotShape::Circle => edges,
        };
        // The part of the picture over the video, and its size on the canvas.
        let (mut part, mut size) = ((1.0, 1.0), (video_w, video_h));
        match side.filter(|_| wraps) {
            Some(s) if plate => {
                let left = 1.0 - edges.at(s);
                part = if s.is_vertical() {
                    (1.0, left)
                } else {
                    (left, 1.0)
                };
                let name = if s.is_vertical() {
                    off_by((card_h - video_h) / card_w, 1.0 / drawn(1.0, edges.at(s)))
                } else {
                    off_by((card_w - video_w) / card_h, drawn(edges.at(s), 1.0))
                };
                stretch = name;
            }
            Some(_) => size = (card_w, card_h),
            None => {}
        }
        stretch = off_by(size.0 / size.1, drawn(part.0, part.1)).max(stretch);
        let over = |b: Side| {
            let (part, size, video) = if b.is_vertical() {
                (part.1, size.1, video_h)
            } else {
                (part.0, size.0, video_w)
            };
            let share = match side.filter(|_| wraps) {
                // Towards the name only what pokes out of the plate counts.
                Some(s) if s == b && plate => clear.at(b) - edges.at(b),
                Some(s) if s == b => 0.0,
                _ => clear.at(b),
            };
            (share / part * size / video).clamp(0.0, 0.3)
        };
        covered = FrameEdges {
            left: over(Side::Left),
            top: over(Side::Top),
            right: over(Side::Right),
            bottom: over(Side::Bottom),
        };
    }
    Placement {
        slots,
        align,
        split,
        covered,
        stretch,
    }
}

/// Where a name inside the video goes: within the frame's border, `gap` from
/// it (less if that leaves no room for the text). For a circle, the square
/// inscribed in it.
fn inside_box(video: &Rect, edges: &FrameEdges, shape: SlotShape, gap: f32, line: f32) -> Rect {
    let clear = match shape {
        SlotShape::Rect => video.inset(
            edges.left * video.w,
            edges.top * video.h,
            edges.right * video.w,
            edges.bottom * video.h,
        ),
        SlotShape::Circle => {
            let border = edges.left.max(edges.top).max(edges.right).max(edges.bottom);
            let d = video.w.min(video.h) * (1.0 - 2.0 * border).max(0.2);
            let s = d * std::f32::consts::FRAC_1_SQRT_2;
            let (l, t) = ((video.w - s) / 2.0, (video.h - s) / 2.0);
            video.inset(l, t, l, t)
        }
    };
    let across = gap.min(clear.w / 4.0);
    let down = gap.min((clear.h - line) / 2.0).max(0.0);
    clear.inset(across, down, across, down)
}

/// Largest video width that puts all `count` slots in one line along the edge
/// without the video reaching deeper than [`AUTO_MAX_DEPTH`].
fn auto_edge_size(kind: LayoutKind, count: usize, card: &Card, gap: f32, margin: f32) -> f32 {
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
        let each = (span - (n - 1.0) * gap) / n;
        card.fit(each, f32::INFINITY)
            .min(AUTO_MAX_DEPTH * card.ratio)
    } else {
        let each = (ch - 2.0 * margin - (n - 1.0) * gap) / n;
        card.fit(f32::INFINITY, each).min(AUTO_MAX_DEPTH)
    }
}

/// Video width and the top-left of every card.
type Spots = (f32, Vec<(f32, f32)>);

fn grid(count: usize, max_w: Option<f32>, card: &Card, gap: f32, margin: f32) -> Spots {
    let (cw, ch) = CANVAS;
    // Pick the column count that yields the widest slot that still fits.
    let (cols, rows, w) = (1..=count)
        .map(|cols| {
            let rows = count.div_ceil(cols);
            let each_w = (cw - 2.0 * margin - (cols as f32 - 1.0) * gap) / cols as f32;
            let each_h = (ch - 2.0 * margin - (rows as f32 - 1.0) * gap) / rows as f32;
            (cols, rows, card.fit(each_w, each_h))
        })
        .fold((1, count, 0.0_f32), |best, cand| {
            if cand.2 > best.2 { cand } else { best }
        });

    let video_w = max_w.map_or(w, |m| w.min(m.clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1)));
    let (w, h) = card.size(video_w);
    let total_h = rows as f32 * h + (rows as f32 - 1.0) * gap;
    let y0 = (ch - total_h) / 2.0;

    let spots = (0..count)
        .map(|i| {
            let row = i / cols;
            let in_row = cols.min(count - row * cols);
            let row_w = in_row as f32 * w + (in_row as f32 - 1.0) * gap;
            let x0 = (cw - row_w) / 2.0;
            (
                x0 + (i - row * cols) as f32 * (w + gap),
                y0 + row as f32 * (h + gap),
            )
        })
        .collect();
    (video_w, spots)
}

fn edge(
    kind: LayoutKind,
    count: usize,
    slot_size: f32,
    card: &Card,
    gap: f32,
    margin: f32,
) -> Spots {
    let (cw, ch) = CANVAS;
    let horizontal = kind.is_row();
    // Never let a slot exceed the usable area in either direction.
    let (avail_w, avail_h) = (cw - 2.0 * margin, ch - 2.0 * margin);
    let mut video_w = slot_size
        .clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1)
        .min(card.fit(avail_w, avail_h));

    // Lay slots along the main axis, wrapping into extra lines when needed. If
    // the wrapped lines would run off the canvas, shrink slots until they fit.
    let (span, cross_avail) = if horizontal {
        (avail_w, avail_h)
    } else {
        (avail_h, avail_w)
    };
    let (per_line, unit, cross) = loop {
        let (w, h) = card.size(video_w);
        let (unit, cross) = if horizontal { (w, h) } else { (h, w) };
        // (A hair of slack: auto size fills the span exactly.)
        let per_line = (((span + gap + 0.01) / (unit + gap)).floor() as usize).max(1);
        let lines = count.div_ceil(per_line) as f32;
        if lines * cross + (lines - 1.0) * gap <= cross_avail + 0.01 || video_w < 8.0 {
            break (per_line, unit, cross);
        }
        video_w *= 0.97;
    };
    let main_len = if horizontal { cw } else { ch };

    let spots = (0..count)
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
            match kind {
                LayoutKind::Bottom | LayoutKind::BottomLeft | LayoutKind::BottomRight => {
                    (main, ch - margin - cross - offset)
                }
                LayoutKind::Top | LayoutKind::TopLeft | LayoutKind::TopRight => {
                    (main, margin + offset)
                }
                LayoutKind::Left => (margin + offset, main),
                LayoutKind::Right => (cw - margin - cross - offset, main),
                LayoutKind::Grid => unreachable!("grid handled separately"),
            }
        })
        .collect();
    (video_w, spots)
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

    /// The video rectangles, with nothing but names around them.
    fn compute(l: &SlotLayout, count: usize) -> Vec<Rect> {
        arrange(l, count, &Around::default())
            .slots
            .iter()
            .map(|s| s.video)
            .collect()
    }

    fn cards(p: &Placement) -> Vec<Rect> {
        p.slots.iter().map(|s| s.card).collect()
    }

    fn outside(pos: NamePos, kind: LayoutKind) -> SlotLayout {
        SlotLayout {
            name_pos: pos,
            name_side: NameSide::Outside,
            name_px: 20.0,
            name_gap: 10.0,
            ..layout(kind, 200.0, Aspect::SQUARE)
        }
    }

    const PLAIN: FrameEdges = FrameEdges {
        left: 0.05,
        top: 0.05,
        right: 0.05,
        bottom: 0.05,
    };
    const PLATE: FrameEdges = FrameEdges {
        bottom: 0.2,
        ..PLAIN
    };

    fn within(inner: &Rect, outer: &Rect) -> bool {
        inner.x >= outer.x - EPS
            && inner.y >= outer.y - EPS
            && inner.right() <= outer.right() + EPS
            && inner.bottom() <= outer.bottom() + EPS
    }

    #[test]
    fn a_name_below_pushes_the_video_up() {
        let mut l = outside(NamePos::Bottom, LayoutKind::Bottom);
        let out = arrange(&l, 3, &Around::default());
        l.name_side = NameSide::Inside;
        let inside = arrange(&l, 3, &Around::default());
        let (o, i) = (&out.slots[0], &inside.slots[0]);
        assert_eq!(i.card, i.video);
        assert_eq!(o.video.w, i.video.w, "same size, just moved");
        // 10 px gap and a 26 px line of text.
        assert!((i.video.y - o.video.y - 36.0).abs() < EPS);
        assert!((o.name.y - o.video.bottom() - 10.0).abs() < EPS);
        assert!((o.name.h - 26.0).abs() < EPS);
        inside_canvas(&cards(&out));
    }

    #[test]
    fn bigger_names_push_neighbours_further() {
        let gap = |px: f32, name_gap: f32| {
            let l = SlotLayout {
                name_px: px,
                name_gap,
                ..outside(NamePos::Bottom, LayoutKind::Left)
            };
            let p = arrange(&l, 2, &Around::default());
            p.slots[1].video.y - p.slots[0].video.bottom()
        };
        assert!((gap(20.0, 10.0) - (10.0 + 36.0)).abs() < EPS);
        assert!((gap(40.0, 10.0) - gap(20.0, 10.0) - 26.0).abs() < EPS);
        assert!((gap(20.0, 25.0) - gap(20.0, 10.0) - 15.0).abs() < EPS);
    }

    #[test]
    fn names_beside_a_slot_take_the_widest_names_width() {
        let l = outside(NamePos::Right, LayoutKind::Bottom);
        let around = Around {
            name_width: 90.0,
            frame: None,
        };
        let p = arrange(&l, 3, &around);
        assert!((p.slots[1].card.x - p.slots[0].video.right() - 110.0).abs() < EPS);
        assert_eq!(p.align, (0, 1));
        assert!((p.slots[0].name.w - 90.0).abs() < EPS);
        let l = outside(NamePos::Left, LayoutKind::Bottom);
        let p = arrange(&l, 3, &around);
        assert!((p.slots[0].video.x - p.slots[0].card.x - 100.0).abs() < EPS);
        assert_eq!(p.align, (2, 1));
    }

    #[test]
    fn a_frame_wraps_the_name_too() {
        for pos in [NamePos::Top, NamePos::Bottom, NamePos::Left, NamePos::Right] {
            let l = outside(pos, LayoutKind::Bottom);
            let around = Around {
                name_width: 80.0,
                frame: Some(PLAIN.into()),
            };
            let p = arrange(&l, 2, &around);
            let s = &p.slots[0];
            assert_eq!(s.frame, s.card);
            assert!(within(&s.video, &s.card) && within(&s.name, &s.card));
            assert!(p.split.is_none());
            // Text, its gap on both sides and the border fill the strip.
            let side = l.name_strip().unwrap();
            let (strip, border, text) = if side.is_vertical() {
                (s.card.h - s.video.h, 0.05 * s.card.h, 26.0)
            } else {
                (s.card.w - s.video.w, 0.05 * s.card.w, 80.0)
            };
            assert!((strip - (text + 20.0 + border)).abs() < EPS);
        }
    }

    #[test]
    fn a_name_plate_lines_up_with_the_video() {
        let l = outside(NamePos::Bottom, LayoutKind::Bottom);
        let around = Around {
            name_width: 80.0,
            frame: Some(PLATE.into()),
        };
        let p = arrange(&l, 2, &around);
        let (s, split) = (&p.slots[0], p.split.unwrap());
        assert!(split.vertical);
        assert!((split.from - 0.8).abs() < 1e-5);
        assert!((s.card.y + split.to * s.card.h - s.video.bottom()).abs() < EPS);
        // The name is in the middle of the plate.
        let mid = s.name.y + s.name.h / 2.0;
        assert!((mid - (s.video.bottom() + s.card.bottom()) / 2.0).abs() < EPS);
        // The plate is at the bottom: names above get an ordinary border.
        let l = outside(NamePos::Top, LayoutKind::Bottom);
        assert!(arrange(&l, 2, &around).split.is_none());
    }

    /// A picture as an image AI draws them: a lot hangs from the top.
    const DRAWN: FrameInfo = FrameInfo {
        edges: FrameEdges {
            left: 0.045,
            top: 0.08,
            right: 0.045,
            bottom: 0.2,
        },
        clear: FrameEdges {
            left: 0.05,
            top: 0.12,
            right: 0.05,
            bottom: 0.21,
        },
        ratio: 0.79,
    };

    #[test]
    fn a_plate_keeps_its_proportions() {
        for (size, px, gap) in [(120.0, 18.0, 0.0), (300.0, 24.0, 6.0), (400.0, 18.0, 0.0)] {
            let l = SlotLayout {
                slot_size: size,
                name_px: px,
                name_gap: gap,
                ..outside(NamePos::Bottom, LayoutKind::Left)
            };
            let around = Around {
                name_width: 0.0,
                frame: Some(DRAWN),
            };
            let p = arrange(&l, 3, &around);
            assert!(p.stretch < 1.3, "{size} {px}: {}", p.stretch);
            assert!(p.slots[0].name.h > px, "room for the text");
        }
        // Text too big for the plate still gets its room.
        let l = SlotLayout {
            name_px: 80.0,
            ..outside(NamePos::Bottom, LayoutKind::Left)
        };
        let around = Around {
            name_width: 0.0,
            frame: Some(DRAWN),
        };
        let p = arrange(&l, 2, &around);
        assert!(p.stretch > 1.5 && p.slots[0].name.h > 100.0);
    }

    #[test]
    fn faces_are_framed_where_the_frame_leaves_them_visible() {
        let around = Around {
            name_width: 0.0,
            frame: Some(DRAWN),
        };
        let mut l = outside(NamePos::Bottom, LayoutKind::Left);
        let c = arrange(&l, 1, &around).covered;
        assert!((c.top - 0.12 / 0.8).abs() < 1e-4);
        assert!((c.left - 0.05).abs() < 1e-4);
        assert!(c.bottom < 0.02, "the plate is below the video");
        // Without room for the name, the plate covers the video.
        l.name_side = NameSide::Inside;
        let c = arrange(&l, 1, &around).covered;
        assert!((c.top - 0.12).abs() < 1e-4 && (c.bottom - 0.21).abs() < 1e-4);
        assert_eq!(
            arrange(&l, 1, &Around::default()).covered,
            FrameEdges::default()
        );
    }

    #[test]
    fn a_ring_stays_round_unless_it_has_a_plate() {
        let mut l = outside(NamePos::Bottom, LayoutKind::Bottom);
        l.shape = SlotShape::Circle;
        let with = |frame| {
            arrange(
                &l,
                2,
                &Around {
                    name_width: 80.0,
                    frame: Some(FrameInfo::from(frame)),
                },
            )
        };
        let s = with(PLAIN).slots[0];
        assert_eq!(s.frame, s.video);
        assert!(s.card.h > s.video.h);
        let s = with(PLATE).slots[0];
        assert_eq!(s.frame, s.card);
    }

    #[test]
    fn names_inside_keep_their_distance_from_the_border() {
        let mut l = outside(NamePos::BottomLeft, LayoutKind::Bottom);
        l.name_side = NameSide::Inside;
        let bare = arrange(&l, 1, &Around::default()).slots[0];
        assert!((bare.name.x - bare.video.x - 10.0).abs() < EPS);
        assert!((bare.video.bottom() - bare.name.bottom() - 10.0).abs() < EPS);
        let around = Around {
            name_width: 0.0,
            frame: Some(PLAIN.into()),
        };
        let framed = arrange(&l, 1, &around).slots[0];
        assert!((framed.name.x - framed.video.x - 20.0).abs() < EPS);
        // A gap with no room left for the text gives way.
        l.name_gap = 100.0;
        let tight = arrange(&l, 1, &around).slots[0];
        assert!(within(&tight.name, &tight.video) && tight.name.h > 25.0);
    }

    #[test]
    fn cards_fit_the_canvas_in_every_arrangement() {
        for kind in LayoutKind::BOARD {
            for pos in NamePos::ALL {
                for auto in [true, false] {
                    for frame in [None, Some(PLAIN.into()), Some(PLATE.into())] {
                        for (count, px) in [(1, 24.0), (5, 60.0), (12, 24.0)] {
                            let l = SlotLayout {
                                auto_size: auto,
                                name_px: px,
                                ..outside(pos, kind)
                            };
                            let around = Around {
                                name_width: name_width("깽깽이.", px),
                                frame,
                            };
                            let p = arrange(&l, count, &around);
                            assert_eq!(p.slots.len(), count);
                            inside_canvas(&cards(&p));
                            no_overlap(&cards(&p));
                            for s in &p.slots {
                                assert!(within(&s.video, &s.card), "{kind:?} {pos:?} {s:?}");
                                assert!((s.video.w - s.video.h).abs() < EPS);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn name_widths_are_estimated_on_the_safe_side() {
        assert!(name_width("깽깽이.", 20.0) >= 65.0);
        assert!(name_width("abc", 20.0) < name_width("ABC", 20.0));
        assert_eq!(name_width("", 20.0), 0.0);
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
    fn layouts_saved_with_named_sizes_still_load() {
        let l: SlotLayout =
            serde_json::from_str(r#"{"name_side":"outside","name_size":"large"}"#).unwrap();
        assert_eq!(l.name_side, NameSide::Outside);
        assert_eq!((l.name_px, l.name_gap), (24.0, 12.0));
        assert_eq!(l.name_weight, NameWeight::Bold, "as names were before");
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
