//! Layout engine for crewcam.
//!
//! A [`SlotLayout`] describes how face-cam slots are arranged on the
//! 1920×1080 output canvas and how they look. [`arrange`] turns it and a slot
//! count into concrete pixel rectangles: each slot is a card holding the video
//! and, when names go outside, a strip for the name. Ordering of sources (manual drag
//! order, A→Z, …) lives in [`order`].

pub mod order;
mod speaking;

pub use speaking::{
    Level, LightStyle, LightStyles, Motion, Pose, mark_left, picture_area, picture_strength,
};

use serde::{Deserialize, Serialize};

/// Output canvas size in pixels: always 16:9 landscape.
pub const CANVAS: (f32, f32) = (1920.0, 1080.0);

/// How slots are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    /// At the middle of the bottom edge; wraps upward.
    Bottom,
    /// At the middle of the top edge; wraps downward.
    Top,
    /// At the middle of the left edge; wraps rightward.
    Left,
    /// At the middle of the right edge; wraps leftward.
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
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
    /// Filled with a picture, likewise.
    Picture,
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

/// Inside the slot, or just past one of its edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSide {
    #[default]
    Inside,
    /// Above or below the slot, or beside it halfway down. The middle spot
    /// stays inside.
    Outside,
    /// Beside the slot, also in the corners.
    Beside,
}

/// How thick the strokes of names are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameWeight {
    Regular,
    #[default]
    #[serde(alias = "heavy")]
    Bold,
}

/// Colour of names or their outline, `0xRRGGBB`, saved as `"#RRGGBB"`.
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
    /// Slots go on top of each other rather than next to each other; `None`
    /// for what suits [`SlotLayout::kind`]. A grid is filled that way.
    pub stacked: Option<bool>,
    /// Pick the slot size from the slot count instead of [`SlotLayout::slot_size`].
    pub auto_size: bool,
    /// Slot width in canvas pixels when not [`SlotLayout::auto_size`]. A grid
    /// never grows past it but may shrink below it to fit.
    pub slot_size: f32,
    /// Space between slots side by side, and between those on top of each
    /// other, in canvas pixels.
    pub gap_x: f32,
    pub gap_y: f32,
    /// Spread the slots out as far as the canvas allows instead. Their size is
    /// picked first.
    pub auto_gap_x: bool,
    pub auto_gap_y: bool,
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
    /// Keep [`SlotLayout::name_px`] at what [`name_px_auto`] picks.
    pub auto_name_px: bool,
    /// How far names are from the edges they are at, across and down, in
    /// canvas pixels. Where a name is centred: how far off the middle, to the
    /// right or down.
    pub name_x: f32,
    pub name_y: f32,
    /// Write names from top to bottom, one letter under another.
    pub name_vertical: bool,
    pub name_color: NameColor,
    /// Colour of the outline, if any.
    pub name_outline: Option<NameColor>,
    /// Font family for names; `None` for the default.
    pub name_font: Option<String>,
    pub name_weight: NameWeight,
    pub no_face: NoFace,
    /// Most slots next to each other, and on top of each other; as many as
    /// fit when `None`. If both are too few for everyone, the one along the
    /// rows or columns counts.
    pub max_x: Option<u8>,
    pub max_y: Option<u8>,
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

    /// Column (0 left, 1 middle, 2 right) and row (0 top, 1 middle, 2 bottom).
    fn spot(self) -> (usize, usize) {
        let i = Self::BOARD.iter().position(|&k| k == self).unwrap_or(4);
        (i % 3, i / 3)
    }

    pub fn is_corner(self) -> bool {
        let (col, row) = self.spot();
        col != 1 && row != 1
    }

    /// Slots at the left and right stand on top of each other unless told
    /// otherwise.
    fn stacks(self) -> bool {
        matches!(self, LayoutKind::Left | LayoutKind::Right)
    }
}

/// Space between slots is never in the way up to here: slots that are sized to
/// fit make room for it.
const GAP_ROOM: f32 = 120.0;
/// Least space between slots that are spread out, unless less is asked for.
const GAP_LEAST: f32 = 12.0;

impl Default for SlotLayout {
    fn default() -> Self {
        Self {
            kind: LayoutKind::Bottom,
            stacked: None,
            auto_size: true,
            slot_size: 260.0,
            gap_x: 12.0,
            gap_y: 12.0,
            auto_gap_x: false,
            auto_gap_y: false,
            margin: 24.0,
            aspect: Aspect::SQUARE,
            shape: SlotShape::Rect,
            names: true,
            name_pos: NamePos::BottomLeft,
            name_side: NameSide::Inside,
            name_px: 24.0,
            auto_name_px: false,
            name_x: NAME_GAP,
            name_y: NAME_GAP,
            name_vertical: false,
            name_color: NameColor::default(),
            name_outline: None,
            name_font: None,
            name_weight: NameWeight::default(),
            no_face: NoFace::Hide,
            max_x: None,
            max_y: None,
        }
    }
}

impl SlotLayout {
    /// Slots go on top of each other, see [`SlotLayout::stacked`].
    pub fn is_stacked(&self) -> bool {
        self.stacked.unwrap_or(self.kind.stacks())
    }

    /// The layout with the slots moved to `kind`. Corners keep the direction
    /// chosen; along an edge slots follow it at first.
    pub fn moved_to(&self, kind: LayoutKind) -> Self {
        let keep = kind == self.kind || kind.is_corner() && self.kind.is_corner();
        Self {
            kind,
            stacked: self.stacked.filter(|_| keep),
            ..self.clone()
        }
    }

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
            (0, 1) => Some(Side::Left),
            (2, 1) => Some(Side::Right),
            (1, 1) => None,
            (0, _) if self.name_side == NameSide::Beside => Some(Side::Left),
            (2, _) if self.name_side == NameSide::Beside => Some(Side::Right),
            (_, 0) => Some(Side::Top),
            _ => Some(Side::Bottom),
        }
    }

    /// Whether names keep to an edge across and down, rather than to the
    /// middle.
    pub fn name_at_edge(&self) -> (bool, bool) {
        let (col, row) = self.name_pos.grid();
        let out = SlotLayout {
            names: true,
            ..self.clone()
        };
        match out.name_strip() {
            Some(s) if s.is_vertical() => (col != 1, true),
            Some(_) => (true, row != 1),
            None => (col != 1, row != 1),
        }
    }

    /// Puts names at `pos`, over the video or `outside` it: at a corner above
    /// or below it, or beside it when written downwards. Nothing is outside in
    /// the middle, so names go below then.
    pub fn put_name(&mut self, pos: NamePos, outside: bool) {
        let (pos, side) = match (outside, self.name_vertical) {
            (false, _) => (pos, NameSide::Inside),
            (true, down) => (
                match pos {
                    NamePos::Center => NamePos::Bottom,
                    p => p,
                },
                if down {
                    NameSide::Beside
                } else {
                    NameSide::Outside
                },
            ),
        };
        self.move_name(pos, side);
    }

    /// Puts names at `pos`, and as far from the edges there as they were from
    /// those before.
    pub fn move_name(&mut self, pos: NamePos, side: NameSide) {
        let gap = match (self.name_strip(), self.name_at_edge()) {
            (Some(s), _) if !s.is_vertical() => self.name_x,
            (Some(_), _) | (_, (_, true)) => self.name_y,
            (None, (true, false)) => self.name_x,
            (None, (false, false)) => NAME_GAP,
        };
        (self.name_pos, self.name_side) = (pos, side);
        let now = self.name_at_edge();
        // Past an edge only the distance from it counts.
        let (x, y) = match self.name_strip() {
            Some(s) if s.is_vertical() => (0.0, gap),
            Some(_) => (gap, 0.0),
            None => (gap, gap),
        };
        self.name_x = if now.0 { x } else { 0.0 };
        self.name_y = if now.1 { y } else { 0.0 };
    }
}

/// Smallest and largest slot width the editor allows; see also [`size_max`].
pub const SLOT_SIZE_RANGE: (f32, f32) = (120.0, CANVAS.0);

/// With [`SlotLayout::auto_size`], an edge bar's video never reaches further
/// into the canvas than this (about a quarter of its height), so the game
/// stays visible.
pub const AUTO_MAX_DEPTH: f32 = 300.0;

/// Smallest and largest name text the editor allows, in canvas pixels.
pub const NAME_PX_RANGE: (f32, f32) = (10.0, 120.0);

/// Largest distance of a name past the slot from it.
const NAME_GAP_MAX: f32 = 100.0;

/// Most of the video's height a line of [`name_px_auto`] takes.
const NAME_AUTO_TALL: f32 = 0.16;

/// The distance names start with.
const NAME_GAP: f32 = 12.0;

/// Most slots next to each other the editor lets one ask for.
pub const MAX_SLOTS: u8 = 20;

/// Height of a line of text relative to its size.
const NAME_LINE: f32 = 1.3;

/// From one letter to the one under it, relative to their size.
const LETTER_LINE: f32 = 1.05;

/// Names past a slot get at most this much room; longer ones are cut.
const NAME_MAX_LEN: f32 = 400.0;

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

    /// The smallest one around both.
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: self.right().max(o.right()) - x,
            h: self.bottom().max(o.bottom()) - y,
        }
    }

    /// Less `l`, `t`, `r` and `b` at the sides; never below 1 px.
    pub fn inset(&self, l: f32, t: f32, r: f32, b: f32) -> Rect {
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
    fn at_mut(&mut self, side: Side) -> &mut f32 {
        match side {
            Side::Left => &mut self.left,
            Side::Top => &mut self.top,
            Side::Right => &mut self.right,
            Side::Bottom => &mut self.bottom,
        }
    }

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
    /// Length of the longest name (see [`name_length`]).
    pub name_len: f32,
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

impl Slot {
    /// All that is drawn for it.
    pub fn whole(&self) -> Rect {
        self.video.union(&self.frame).union(&self.name)
    }

    pub fn posed(&self, pose: &Pose) -> Slot {
        Slot {
            card: pose.apply(self.card),
            video: pose.apply(self.video),
            frame: pose.apply(self.frame),
            name: pose.apply(self.name),
        }
    }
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
    /// Least and most that [`SlotLayout::name_x`] and [`SlotLayout::name_y`]
    /// do something: names stop where they touch the other end.
    pub name_range: [(f32, f32); 2],
    /// Space between slots across and down, and the most there can be before
    /// they have to shrink or leave the canvas.
    pub gap: [f32; 2],
    pub gap_max: [f32; 2],
    /// Most slots next to each other and on top of each other.
    pub lines: [usize; 2],
}

/// The letters of `name`, to write under each other.
pub fn letters(name: &str) -> Vec<&str> {
    use unicode_segmentation::UnicodeSegmentation;
    name.trim().graphemes(true).collect()
}

/// Distance from one letter to the next of a name of `px` written downwards.
pub fn letter_line(px: f32) -> f32 {
    px * LETTER_LINE
}

/// Roughly how long `name` is in bold text of `px`, across or downwards.
pub fn name_length(name: &str, px: f32, vertical: bool) -> f32 {
    match vertical {
        true => (letters(name).len() as f32 * letter_line(px)).ceil(),
        false => name_width(name, px),
    }
}

/// Roughly how wide `name` is in bold text of `px`; rather too wide than cut.
pub fn name_width(name: &str, px: f32) -> f32 {
    let em: f32 = name
        .chars()
        .map(|c| match c {
            'A'..='Z' | '@' | '%' => 0.78,
            'a'..='z' | '0'..='9' => 0.64,
            '#' | '$' | '&' | '+' | '<' | '=' | '>' | '~' | '_' => 0.72,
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
    /// This many pixels.
    Open(f32),
    /// The frame's own name plate: `least` of the video's width, as drawn, or
    /// what its text needs: `fixed` pixels plus `per` of that width.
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
            Strip::Open(fixed) => len + fixed,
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
            Strip::Open(fixed) => (len - fixed) / per_w,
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

/// The widest slots can be for `count` of them to stay on the canvas.
pub fn size_max(layout: &SlotLayout, count: usize, around: &Around) -> f32 {
    let widest = SlotLayout {
        auto_size: false,
        slot_size: SLOT_SIZE_RANGE.1,
        ..layout.clone()
    };
    let placed = arrange(&widest, count, around);
    placed
        .slots
        .first()
        .map_or(SLOT_SIZE_RANGE.1, |s| s.video.w)
}

/// The biggest name text with which the longest name still fits its slot whole,
/// a line being at most `tall` of the video's height. `len` tells how long the
/// longest name is at a size.
fn fitting_name_px(
    layout: &SlotLayout,
    count: usize,
    frame: Option<FrameInfo>,
    len: &dyn Fn(f32) -> f32,
    tall: f32,
) -> f32 {
    let fits = |px: f32| {
        let layout = SlotLayout {
            name_px: px,
            ..layout.clone()
        };
        let name_len = len(px);
        let placed = arrange(&layout, count, &Around { name_len, frame });
        placed.slots.first().is_none_or(|s| {
            let room = match layout.name_vertical {
                true => s.name.h,
                false => s.name.w,
            };
            room + 0.5 >= name_len && px * NAME_LINE <= tall * s.video.h
        })
    };
    let (mut least, mut over) = (NAME_PX_RANGE.0 as u32, NAME_PX_RANGE.1 as u32 + 1);
    while over - least > 1 {
        let px = (least + over) / 2;
        match fits(px as f32) {
            true => least = px,
            false => over = px,
        }
    }
    least as f32
}

/// The biggest name text that is not cut off.
pub fn name_px_max(
    layout: &SlotLayout,
    count: usize,
    frame: Option<FrameInfo>,
    len: &dyn Fn(f32) -> f32,
) -> f32 {
    fitting_name_px(layout, count, frame, len, 1.0)
}

/// The same without short names covering the face.
pub fn name_px_auto(
    layout: &SlotLayout,
    count: usize,
    frame: Option<FrameInfo>,
    len: &dyn Fn(f32) -> f32,
) -> f32 {
    fitting_name_px(layout, count, frame, len, NAME_AUTO_TALL)
}

/// Places `count` slots, in on-air order.
pub fn arrange(layout: &SlotLayout, count: usize, around: &Around) -> Placement {
    if count == 0 {
        return Placement::default();
    }
    let ratio = layout.aspect().ratio();
    let line = layout.name_px * NAME_LINE;
    let long = around.name_len.clamp(line, NAME_MAX_LEN.max(line));
    // The longest name's width and height.
    let text = match layout.name_vertical {
        true => (line, long),
        false => (long, line),
    };
    let side = layout.name_strip();
    // Past the slot: from the video to the name.
    let name_gap = match side {
        Some(s) if s.is_vertical() => layout.name_y,
        _ => layout.name_x,
    }
    .max(0.0);
    let frame = around.frame.unwrap_or(FrameEdges::default().into());
    let mut edges = frame.edges;
    let plate = side.is_some_and(|s| edges.has_plate(s));
    if let Some(s) = side.filter(|_| plate && layout.shape == SlotShape::Circle) {
        // A border may go on between a round opening and the plate: the plate
        // begins where the opening's part of the picture is as wide and tall
        // as the video is.
        let part = match s.is_vertical() {
            true => frame.ratio / ratio,
            false => ratio / frame.ratio,
        };
        let drawn = edges.at(s);
        *edges.at_mut(s) = (1.0 - part).clamp(drawn - edges.at(s.opposite()), drawn);
    }

    let card = match side {
        None => Card {
            ratio,
            side,
            strip: Strip::Open(0.0),
        },
        Some(s) => {
            let text = if s.is_vertical() { text.1 } else { text.0 };
            let strip = if plate {
                // The plate keeps the picture's proportions, unless it is too
                // small for the text and a border as thin as the thinnest
                // one. In picture heights:
                let rim = [Side::Left, Side::Top, Side::Right, Side::Bottom]
                    .into_iter()
                    .filter(|&b| b != s)
                    .map(|b| edges.at(b) * if b.is_vertical() { 1.0 } else { frame.ratio })
                    .fold(f32::MAX, f32::min);
                let drawn = edges.at(s) * if s.is_vertical() { 1.0 } else { frame.ratio };
                // Pixels per picture height for each pixel of video width.
                let scale = 1.0 / if s.is_vertical() { frame.ratio } else { ratio };
                Strip::Plate {
                    fixed: text,
                    per: rim * scale,
                    least: drawn * scale,
                }
            } else {
                Strip::Open(text + name_gap.min(NAME_GAP_MAX))
            };
            Card { ratio, side, strip }
        }
    };

    let (cw, ch) = CANVAS;
    let asked = |gap: f32, auto: bool| match auto {
        true => gap.clamp(0.0, GAP_LEAST),
        false => gap.max(0.0),
    };
    let mut gap = (
        asked(layout.gap_x, layout.auto_gap_x),
        asked(layout.gap_y, layout.auto_gap_y),
    );
    let margin = layout.margin.max(0.0).min(cw.min(ch) / 2.0 - 1.0);
    let manual = (!layout.auto_size).then_some(layout.slot_size);
    let Spots {
        video_w,
        spots,
        gap,
        gap_max,
        lines,
    } = loop {
        let spots = match layout.kind {
            LayoutKind::Grid => grid(layout, count, manual, &card, gap, margin),
            kind => {
                let lines = Lines::new(layout, count);
                let size =
                    manual.unwrap_or_else(|| auto_edge_size(kind, &lines, &card, gap, margin));
                edge(layout, &lines, size, &card, gap, margin)
            }
        };
        // A wide space set for a few slots gives way once there are more.
        let wide = gap.0.max(gap.1);
        if spots.video_w >= SLOT_SIZE_RANGE.0 || wide <= GAP_ROOM {
            break spots;
        }
        let less = |gap: f32| match gap == wide {
            true => (gap * 0.9).max(GAP_ROOM),
            false => gap,
        };
        gap = (less(gap.0), less(gap.1));
    };
    let (card_w, card_h) = card.size(video_w);
    let video_h = video_w / ratio;
    // Names start against the video and can go as far as the plate does.
    let (name_gap, most) = match card.strip {
        Strip::Plate { fixed, per, .. } => {
            let long = (card_w - video_w).max(card_h - video_h);
            let room = (long - fixed - per * video_w).max(0.0);
            (name_gap.min(room), room)
        }
        Strip::Open(_) => (name_gap.min(NAME_GAP_MAX), NAME_GAP_MAX),
    };
    let (col, row) = layout.name_pos.grid();
    let mut name_range = [(0.0, most); 2];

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
                None => {
                    let mut r = inside_box(&video, &edges, layout.shape);
                    name_range = [
                        slide(&mut r.x, &mut r.w, text.0, col, layout.name_x),
                        slide(&mut r.y, &mut r.h, text.1, row, layout.name_y),
                    ];
                    r
                }
                Some(s) => {
                    let strip = match s {
                        Side::Left => whole.inset(0.0, 0.0, video_w, 0.0),
                        Side::Right => whole.inset(video_w, 0.0, 0.0, 0.0),
                        Side::Top => whole.inset(0.0, 0.0, 0.0, video_h),
                        Side::Bottom => whole.inset(0.0, video_h, 0.0, 0.0),
                    };
                    // The frame goes on at the ends of a plate, and past it.
                    let border = |b: Side| {
                        if !plate {
                            0.0
                        } else if b.is_vertical() {
                            edges.at(b) * card_h
                        } else {
                            edges.at(b) * card_w
                        }
                    };
                    let end = if plate { layout.name_px * 0.3 } else { 0.0 };
                    let far = match card.strip {
                        Strip::Plate { fixed, .. } if s.is_vertical() => {
                            (strip.h - name_gap - fixed).max(0.0)
                        }
                        Strip::Plate { per, .. } => per * video_w,
                        Strip::Open(_) => 0.0,
                    };
                    let (l, t, r, b) = match s {
                        Side::Top => (
                            border(Side::Left) + end,
                            far,
                            border(Side::Right) + end,
                            name_gap,
                        ),
                        Side::Bottom => (
                            border(Side::Left) + end,
                            name_gap,
                            border(Side::Right) + end,
                            far,
                        ),
                        Side::Left => (
                            far,
                            border(Side::Top) + end,
                            name_gap,
                            border(Side::Bottom) + end,
                        ),
                        Side::Right => (
                            name_gap,
                            border(Side::Top) + end,
                            far,
                            border(Side::Bottom) + end,
                        ),
                    };
                    let mut r = strip.inset(l, t, r, b);
                    // Along the edge.
                    if s.is_vertical() {
                        name_range[0] = slide(&mut r.x, &mut r.w, text.0, col, layout.name_x);
                    } else {
                        name_range[1] = slide(&mut r.y, &mut r.h, text.1, row, layout.name_y);
                    }
                    r
                }
            };
            Slot {
                card: whole,
                video,
                frame: if plate { whole } else { video },
                name,
            }
        })
        .collect();

    let align = match side {
        None => (col, row),
        Some(Side::Top | Side::Bottom) => (col, 1),
        // Beside a slot names keep close to it.
        Some(Side::Left) => (2, row),
        Some(Side::Right) => (0, row),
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
            SlotShape::Circle => frame.edges,
        };
        // The part of the picture over the video.
        let mut part = (1.0, 1.0);
        if let Some(s) = side.filter(|_| plate) {
            let left = 1.0 - edges.at(s);
            part = if s.is_vertical() {
                (1.0, left)
            } else {
                (left, 1.0)
            };
            stretch = if s.is_vertical() {
                off_by((card_h - video_h) / card_w, 1.0 / drawn(1.0, edges.at(s)))
            } else {
                off_by((card_w - video_w) / card_h, drawn(edges.at(s), 1.0))
            };
        }
        stretch = off_by(video_w / video_h, drawn(part.0, part.1)).max(stretch);
        let over = |b: Side| {
            let part = if b.is_vertical() { part.1 } else { part.0 };
            let share = match side.filter(|_| plate) {
                // Towards the name only what pokes out of the plate counts.
                Some(s) if s == b => clear.at(b) - edges.at(b),
                _ => clear.at(b),
            };
            (share / part).clamp(0.0, 0.3)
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
        name_range,
        gap: gap.into(),
        gap_max,
        lines,
    }
}

/// Moves a name `text` long within `len` from `start` by `gap`: away from the
/// edge it is at, or off the middle (`at` 1). It stops at the ends; the range
/// that leaves is returned.
fn slide(start: &mut f32, len: &mut f32, text: f32, at: u8, gap: f32) -> (f32, f32) {
    let free = (*len - text).max(0.0);
    let (least, most) = match at {
        1 => (-free / 2.0, free / 2.0),
        _ => (0.0, free),
    };
    let gap = gap.clamp(least, most);
    if at != 2 {
        *start += gap;
    }
    if at != 1 {
        *len -= gap;
    }
    (least, most)
}

/// Where a name inside the video goes: within the frame's border. For a
/// circle, the square inscribed in it.
fn inside_box(video: &Rect, edges: &FrameEdges, shape: SlotShape) -> Rect {
    match shape {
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
    }
}

/// How slots along an edge may be split into lines.
struct Lines {
    count: usize,
    /// Most slots in one.
    long: usize,
    /// Most lines, if the user said so.
    most: Option<usize>,
    /// They are columns rather than rows.
    stacked: bool,
}

impl Lines {
    fn new(layout: &SlotLayout, count: usize) -> Self {
        let limit = |max: Option<u8>| max.map(|m| usize::from(m.max(1)));
        let (x, y) = (limit(layout.max_x), limit(layout.max_y));
        let stacked = layout.is_stacked();
        let (long, most) = if stacked { (y, x) } else { (x, y) };
        let long = long.unwrap_or(usize::MAX);
        Self {
            count,
            long,
            // Everyone gets a place.
            most: most.map(|m| m.max(count.div_ceil(long))),
            stacked,
        }
    }
}

/// Largest video width that puts all slots along the edge, in one line unless
/// the user wants more, without the video reaching deeper than
/// [`AUTO_MAX_DEPTH`].
fn auto_edge_size(
    kind: LayoutKind,
    lines: &Lines,
    card: &Card,
    gap: (f32, f32),
    margin: f32,
) -> f32 {
    let least = lines.count.div_ceil(lines.long);
    (least..=lines.most.unwrap_or(least))
        .map(|n| {
            let long = lines.count.div_ceil(n);
            auto_lines_size(kind, lines.stacked, long, n, card, gap, margin)
        })
        .fold(0.0, f32::max)
}

/// The same for `lines` lines of at most `count` slots.
fn auto_lines_size(
    kind: LayoutKind,
    stacked: bool,
    count: usize,
    lines: usize,
    card: &Card,
    (gap_x, gap_y): (f32, f32),
    margin: f32,
) -> f32 {
    let (cw, ch) = CANVAS;
    let n = count.max(1) as f32;
    let deep = |len: f32, gap: f32| match lines {
        1 => f32::INFINITY,
        _ => (len - 2.0 * margin - (lines as f32 - 1.0) * gap) / lines as f32,
    };
    if !stacked {
        // At the left or right a row keeps to its half.
        let span = if kind.spot().0 != 1 {
            cw / 2.0 - margin
        } else {
            cw - 2.0 * margin
        };
        let each = (span - (n - 1.0) * gap_x) / n;
        card.fit(each, deep(ch, gap_y))
            .min(AUTO_MAX_DEPTH * card.ratio)
    } else {
        let each = (ch - 2.0 * margin - (n - 1.0) * gap_y) / n;
        card.fit(deep(cw, gap_x), each).min(AUTO_MAX_DEPTH)
    }
}

/// Where the cards go.
struct Spots {
    video_w: f32,
    /// The top-left of every card.
    spots: Vec<(f32, f32)>,
    /// See [`Placement::gap`].
    gap: (f32, f32),
    gap_max: [f32; 2],
    /// See [`Placement::lines`].
    lines: [usize; 2],
}

/// Space there can be between `n` cards `len` long next to each other within
/// `span`.
fn room_between(span: f32, len: f32, n: usize) -> Option<f32> {
    (n > 1).then(|| ((span - n as f32 * len) / (n as f32 - 1.0)).max(0.0))
}

/// The space between slots to use and the most there can be, across and down,
/// when `gap` was reckoned with and there is `room` for that much.
fn spread(layout: &SlotLayout, gap: (f32, f32), room: [Option<f32>; 2]) -> ((f32, f32), [f32; 2]) {
    let gap = [gap.0, gap.1];
    let auto = [layout.auto_gap_x, layout.auto_gap_y];
    let used = [0, 1].map(|i| match auto[i] {
        true => room[i].unwrap_or(gap[i]).max(gap[i]),
        false => gap[i],
    });
    let most = [0, 1].map(|i| {
        // Slots sized to fit make room.
        let least = if layout.auto_size { GAP_ROOM } else { 0.0 };
        room[i].unwrap_or(GAP_ROOM).max(least).max(used[i])
    });
    (used.into(), most)
}

fn grid(
    layout: &SlotLayout,
    count: usize,
    max_w: Option<f32>,
    card: &Card,
    (gap_x, gap_y): (f32, f32),
    margin: f32,
) -> Spots {
    let (cw, ch) = CANVAS;
    let most = |max: Option<u8>| max.map_or(usize::MAX, |m| usize::from(m.max(1)));
    let most_cols = most(layout.max_x).min(count);
    // Everyone gets a place.
    let most_rows = most(layout.max_y).max(count.div_ceil(most_cols));
    // Pick the column count that yields the widest slot that still fits.
    let (cols, rows, w) = (1..=most_cols)
        .filter(|cols| count.div_ceil(*cols) <= most_rows)
        .map(|cols| {
            let rows = count.div_ceil(cols);
            let each_w = (cw - 2.0 * margin - (cols as f32 - 1.0) * gap_x) / cols as f32;
            let each_h = (ch - 2.0 * margin - (rows as f32 - 1.0) * gap_y) / rows as f32;
            (cols, rows, card.fit(each_w, each_h))
        })
        .fold((1, count, 0.0_f32), |best, cand| {
            if cand.2 > best.2 { cand } else { best }
        });

    let video_w = max_w.map_or(w, |m| w.min(m.clamp(SLOT_SIZE_RANGE.0, SLOT_SIZE_RANGE.1)));
    let (w, h) = card.size(video_w);
    let cols = match layout.is_stacked() {
        true => count.div_ceil(rows),
        false => cols,
    };
    let room = [
        room_between(cw - 2.0 * margin, w, cols),
        room_between(ch - 2.0 * margin, h, rows),
    ];
    let ((gap_x, gap_y), gap_max) = spread(layout, (gap_x, gap_y), room);
    let placed = |spots| Spots {
        video_w,
        spots,
        gap: (gap_x, gap_y),
        gap_max,
        lines: [cols, rows],
    };
    let total_h = rows as f32 * h + (rows as f32 - 1.0) * gap_y;
    let y0 = (ch - total_h) / 2.0;

    if layout.is_stacked() {
        // Column by column.
        let total_w = cols as f32 * w + (cols as f32 - 1.0) * gap_x;
        let x0 = (cw - total_w) / 2.0;
        let spots = (0..count)
            .map(|i| {
                let col = i / rows;
                let in_col = rows.min(count - col * rows);
                let col_h = in_col as f32 * h + (in_col as f32 - 1.0) * gap_y;
                (
                    x0 + col as f32 * (w + gap_x),
                    (ch - col_h) / 2.0 + (i - col * rows) as f32 * (h + gap_y),
                )
            })
            .collect();
        return placed(spots);
    }

    let spots = (0..count)
        .map(|i| {
            let row = i / cols;
            let in_row = cols.min(count - row * cols);
            let row_w = in_row as f32 * w + (in_row as f32 - 1.0) * gap_x;
            let x0 = (cw - row_w) / 2.0;
            (
                x0 + (i - row * cols) as f32 * (w + gap_x),
                y0 + row as f32 * (h + gap_y),
            )
        })
        .collect();
    placed(spots)
}

fn edge(
    layout: &SlotLayout,
    lines: &Lines,
    slot_size: f32,
    card: &Card,
    (gap_x, gap_y): (f32, f32),
    margin: f32,
) -> Spots {
    let (cw, ch) = CANVAS;
    let kind = layout.kind;
    let count = lines.count;
    let horizontal = !lines.stacked;
    // Between the slots of a line, and between lines.
    let turned = |(x, y): (f32, f32)| if horizontal { (x, y) } else { (y, x) };
    let (gap, between) = turned((gap_x, gap_y));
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
        let per_line = (((span + gap + 0.01) / (unit + gap)).floor() as usize).clamp(1, lines.long);
        let n = count.div_ceil(per_line);
        let deep = n as f32 * cross + (n as f32 - 1.0) * between;
        let fits = deep <= cross_avail + 0.01 && lines.most.is_none_or(|m| n <= m);
        if fits || video_w < 8.0 {
            break (per_line, unit, cross);
        }
        video_w = (video_w - 1.0).floor();
    };
    let rows = count.div_ceil(per_line);
    let longest = per_line.min(count);
    // At the left or right a row keeps to its half, unless it is already past.
    let half = horizontal && kind.spot().0 != 1 && (layout.auto_size || layout.auto_gap_x);
    let used = longest as f32 * unit + (longest as f32 - 1.0) * gap;
    let along_span = if half {
        (cw / 2.0 - margin).max(used)
    } else {
        span
    };
    let (room_x, room_y) = {
        let along = room_between(along_span, unit, longest);
        let across = room_between(cross_avail, cross, rows);
        if horizontal {
            (along, across)
        } else {
            (across, along)
        }
    };
    let (gaps, gap_max) = spread(layout, (gap_x, gap_y), [room_x, room_y]);
    let (gap, between) = turned(gaps);
    let (main_len, cross_len) = if horizontal { (cw, ch) } else { (ch, cw) };
    let (col, row) = kind.spot();
    let (along, across) = if horizontal { (col, row) } else { (row, col) };
    let n = rows as f32;
    let deep = n * cross + (n - 1.0) * between;

    let spots = (0..count)
        .map(|i| {
            let line = i / per_line;
            let in_line = per_line.min(count - line * per_line);
            let line_len = in_line as f32 * unit + (in_line as f32 - 1.0) * gap;
            // From the edge they are at, or centred.
            let start = match along {
                0 => margin,
                1 => (main_len - line_len) / 2.0,
                _ => main_len - margin - line_len,
            };
            let main = start + (i - line * per_line) as f32 * (unit + gap);
            let offset = line as f32 * (cross + between);
            let side = match across {
                0 => margin + offset,
                1 => (cross_len - deep) / 2.0 + offset,
                _ => cross_len - margin - cross - offset,
            };
            match horizontal {
                true => (main, side),
                false => (side, main),
            }
        })
        .collect();
    Spots {
        video_w,
        spots,
        gap: gaps,
        gap_max,
        lines: match horizontal {
            true => [longest, rows],
            false => [rows, longest],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f32 = 0.01;

    #[test]
    fn names_past_a_corner_go_where_they_fit() {
        let mut l = SlotLayout::default();
        l.put_name(NamePos::TopLeft, true);
        assert_eq!(l.name_strip(), Some(Side::Top));
        l.name_vertical = true;
        l.put_name(NamePos::TopLeft, true);
        assert_eq!(l.name_strip(), Some(Side::Left));
        // As far from the edge as before.
        l.name_x = 9.0;
        l.put_name(NamePos::Right, true);
        assert_eq!((l.name_x, l.name_y), (9.0, 0.0));
        l.put_name(NamePos::Center, true);
        assert_eq!(l.name_strip(), Some(Side::Bottom));
        l.put_name(NamePos::Center, false);
        assert_eq!((l.name_strip(), l.name_pos), (None, NamePos::Center));
    }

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
            gap_x: 10.0,
            gap_y: 10.0,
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

    /// Names `gap` from the edge they are past, or from those they are in.
    fn spaced(l: SlotLayout, gap: f32) -> SlotLayout {
        let (pos, side) = (l.name_pos, l.name_side);
        let mut l = SlotLayout {
            name_pos: NamePos::TopLeft,
            name_side: NameSide::Inside,
            name_y: gap,
            ..l
        };
        l.move_name(pos, side);
        l
    }

    fn outside(pos: NamePos, kind: LayoutKind) -> SlotLayout {
        let l = SlotLayout {
            name_pos: pos,
            name_side: NameSide::Outside,
            name_px: 20.0,
            ..layout(kind, 200.0, Aspect::SQUARE)
        };
        spaced(l, 10.0)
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
        let gap = |px: f32, name_y: f32| {
            let l = SlotLayout {
                name_px: px,
                name_y,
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
            name_len: 90.0,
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
    fn a_frame_goes_around_the_video_alone() {
        for pos in [NamePos::Top, NamePos::Bottom, NamePos::Left, NamePos::Right] {
            let l = outside(pos, LayoutKind::Bottom);
            let bare = Around {
                name_len: 80.0,
                frame: None,
            };
            let framed = Around {
                frame: Some(PLAIN.into()),
                ..bare
            };
            let p = arrange(&l, 2, &framed);
            // Names keep the place they have without one.
            assert_eq!(p.slots, arrange(&l, 2, &bare).slots);
            let s = &p.slots[0];
            assert_eq!(s.frame, s.video);
            assert!(p.split.is_none() && p.stretch < 1.01);
        }
    }

    #[test]
    fn a_name_plate_lines_up_with_the_video() {
        let l = outside(NamePos::Bottom, LayoutKind::Bottom);
        let around = Around {
            name_len: 80.0,
            frame: Some(PLATE.into()),
        };
        let p = arrange(&l, 2, &around);
        let (s, split) = (&p.slots[0], p.split.unwrap());
        assert!(split.vertical);
        assert!((split.from - 0.8).abs() < 1e-5);
        assert!((s.card.y + split.to * s.card.h - s.video.bottom()).abs() < EPS);
        // The plate is at the bottom: names above get an ordinary border.
        let l = outside(NamePos::Top, LayoutKind::Bottom);
        assert!(arrange(&l, 2, &around).split.is_none());
    }

    #[test]
    fn a_ring_over_a_name_plate_stays_round() {
        let mut l = outside(NamePos::Bottom, LayoutKind::Bottom);
        l.shape = SlotShape::Circle;
        let around = |bottom| Around {
            name_len: 80.0,
            frame: Some(FrameInfo {
                ratio: 0.8,
                ..FrameEdges { bottom, ..PLAIN }.into()
            }),
        };
        // The plate is the last 20%, with or without a border above it.
        for bottom in [0.2, 0.25] {
            let p = arrange(&l, 2, &around(bottom));
            assert!((p.split.unwrap().from - 0.8).abs() < 1e-5);
            assert!(p.stretch < 1.01, "{}", p.stretch);
        }
    }

    #[test]
    fn names_slide_from_the_video_to_the_end_of_the_plate() {
        let around = Around {
            name_len: 50.0,
            frame: Some(PLATE.into()),
        };
        let at = |pos, gap| {
            let l = SlotLayout {
                name_y: gap,
                ..outside(pos, LayoutKind::Left)
            };
            arrange(&l, 1, &around)
        };
        let close = at(NamePos::Bottom, 0.0);
        let s = close.slots[0];
        assert!((s.name.y - s.video.bottom()).abs() < EPS);
        assert!((s.name.h - 26.0).abs() < EPS);
        let (_, room) = close.name_range[1];
        assert!(room > 1.0);
        // The plate stays as it is, and names end at its border.
        let far = at(NamePos::Bottom, 100.0);
        assert_eq!(far.slots[0].card, s.card);
        assert!((far.slots[0].name.y - s.video.bottom() - room).abs() < EPS);
        let border = s.card.bottom() - far.slots[0].name.bottom();
        assert!((border - 0.05 * 200.0).abs() < EPS, "{border}");
        // Only plates have an end.
        assert_eq!(at(NamePos::Top, 0.0).name_range[1], (0.0, NAME_GAP_MAX));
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
                name_y: gap,
                ..outside(NamePos::Bottom, LayoutKind::Left)
            };
            let around = Around {
                name_len: 0.0,
                frame: Some(DRAWN),
            };
            let p = arrange(&l, 3, &around);
            assert!(p.stretch < 1.3, "{size} {px}: {}", p.stretch);
            assert!(p.slots[0].name.h > px, "room for the text");
            // Just as drawn, however far the name is.
            assert!((p.slots[0].card.h * 0.2 - p.slots[0].card.h + size).abs() < 0.1 * size);
        }
        // Text too big for the plate still gets its room.
        let l = SlotLayout {
            name_px: 80.0,
            ..outside(NamePos::Bottom, LayoutKind::Left)
        };
        let around = Around {
            name_len: 0.0,
            frame: Some(DRAWN),
        };
        let p = arrange(&l, 2, &around);
        assert!(p.stretch > 1.5 && p.slots[0].name.h > 100.0);
    }

    #[test]
    fn faces_are_framed_where_the_frame_leaves_them_visible() {
        let around = Around {
            name_len: 0.0,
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
                    name_len: 80.0,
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
        l.move_name(NamePos::BottomLeft, NameSide::Inside);
        assert_eq!((l.name_x, l.name_y), (10.0, 10.0));
        let bare = arrange(&l, 1, &Around::default()).slots[0];
        assert!((bare.name.x - bare.video.x - 10.0).abs() < EPS);
        assert!((bare.video.bottom() - bare.name.bottom() - 10.0).abs() < EPS);
        let around = Around {
            name_len: 0.0,
            frame: Some(PLAIN.into()),
        };
        let framed = arrange(&l, 1, &around).slots[0];
        assert!((framed.name.x - framed.video.x - 20.0).abs() < EPS);
        // Across and down on their own, as far as the text finds room.
        l.name_y = 500.0;
        let tight = arrange(&l, 1, &around);
        let (s, [_, (_, most)]) = (tight.slots[0], tight.name_range);
        assert!(within(&s.name, &s.video) && (s.name.h - 26.0).abs() < EPS);
        assert!((s.name.x - framed.name.x).abs() < EPS);
        assert!((most - (180.0 - 26.0)).abs() < EPS);
    }

    #[test]
    fn names_go_beside_the_corners_too() {
        let around = Around {
            name_len: 80.0,
            frame: None,
        };
        let mut l = outside(NamePos::TopLeft, LayoutKind::Bottom);
        assert_eq!(l.name_strip(), Some(Side::Top));
        l.move_name(NamePos::TopLeft, NameSide::Beside);
        assert_eq!((l.name_x, l.name_y), (10.0, 0.0));
        assert_eq!(l.name_strip(), Some(Side::Left));
        let p = arrange(&l, 1, &around);
        let s = p.slots[0];
        // Against the video, at its top.
        assert_eq!(p.align, (2, 0));
        assert!((s.name.right() + 10.0 - s.video.x).abs() < EPS);
        assert!((s.name.y - s.video.y).abs() < EPS);
        l.name_pos = NamePos::BottomRight;
        assert_eq!(l.name_strip(), Some(Side::Right));
        assert_eq!(arrange(&l, 1, &around).align, (0, 2));
        // There is nothing beside the middle of the top and the bottom.
        l.name_pos = NamePos::Top;
        assert_eq!(l.name_strip(), Some(Side::Top));
        // On a plate it keeps off the frame's ends.
        l.name_pos = NamePos::TopLeft;
        let around = Around {
            frame: Some(FrameEdges { left: 0.3, ..PLAIN }.into()),
            ..around
        };
        let p = arrange(&l, 1, &around);
        let s = p.slots[0];
        assert!(p.align == (2, 0) && s.name.y > s.card.y + 15.0);
    }

    #[test]
    fn centred_names_move_both_ways() {
        let around = Around {
            name_len: 80.0,
            frame: None,
        };
        let at = |x: f32| {
            let mut l = outside(NamePos::Bottom, LayoutKind::Bottom);
            l.name_x = x;
            arrange(&l, 1, &around)
        };
        let middle = at(0.0).slots[0].name;
        assert_eq!(at(0.0).name_range[0], (-60.0, 60.0));
        assert!((at(25.0).slots[0].name.x - middle.x - 25.0).abs() < EPS);
        assert!((at(-90.0).slots[0].name.x - middle.x + 60.0).abs() < EPS);
        // Moving to a corner keeps the distance below, and starts at its side.
        let mut l = outside(NamePos::Bottom, LayoutKind::Bottom);
        l.name_x = 25.0;
        l.move_name(NamePos::BottomLeft, NameSide::Outside);
        assert_eq!((l.name_x, l.name_y), (0.0, 10.0));
        l.move_name(NamePos::Left, NameSide::Inside);
        assert_eq!((l.name_x, l.name_y), (10.0, 0.0));
    }

    #[test]
    fn names_written_downwards_need_height() {
        let len = name_length("가나다", 20.0, true);
        assert_eq!(len, 63.0);
        assert_eq!(letters(" 가👨‍👩‍👧 "), ["가", "👨‍👩‍👧"]);
        let around = Around {
            name_len: len,
            frame: None,
        };
        let down = |pos| SlotLayout {
            name_vertical: true,
            ..outside(pos, LayoutKind::Bottom)
        };
        let s = arrange(&down(NamePos::Bottom), 1, &around).slots[0];
        assert!((s.card.h - 200.0 - 10.0 - 63.0).abs() < EPS);
        let s = arrange(&down(NamePos::Left), 1, &around).slots[0];
        assert!((s.card.w - 200.0 - 10.0 - 26.0).abs() < EPS);
    }

    #[test]
    fn rows_and_columns_keep_to_their_limits() {
        // How many share the first one's row and column.
        let shape = |l: &SlotLayout, count: usize| {
            let r = compute(l, count);
            assert_eq!(r.len(), count);
            inside_canvas(&r);
            no_overlap(&r);
            let row = r.iter().filter(|a| (a.y - r[0].y).abs() < 1.0).count();
            let col = r.iter().filter(|a| (a.x - r[0].x).abs() < 1.0).count();
            (row, col, r[0].w)
        };
        let with = |kind, auto_size, max_x, max_y| SlotLayout {
            auto_size,
            max_x,
            max_y,
            ..layout(kind, 200.0, Aspect::SQUARE)
        };
        for auto in [true, false] {
            let corner = with(LayoutKind::TopLeft, auto, Some(3), None);
            let (row, col, _) = shape(&corner, 6);
            assert_eq!((row, col), (3, 2));
            let left = with(LayoutKind::Left, auto, None, Some(2));
            let (row, col, _) = shape(&left, 6);
            assert_eq!((row, col), (3, 2));
            // Two are too few rows: the rows' own limit counts.
            let both = with(LayoutKind::TopLeft, auto, Some(2), Some(1));
            assert_eq!(shape(&both, 6).0, 2);
            let grid = with(LayoutKind::Grid, auto, Some(2), None);
            assert_eq!(shape(&grid, 6), (2, 3, shape(&grid, 6).2));
            let grid = with(LayoutKind::Grid, auto, None, Some(1));
            assert_eq!(shape(&grid, 4).0, 4);
        }
        // One line rather than two, if need be with smaller slots.
        let (_, lines, small) = shape(&with(LayoutKind::Left, false, Some(1), None), 7);
        assert!(lines == 7 && small < 200.0);
        // More lines are for bigger slots.
        let one = shape(&with(LayoutKind::Bottom, true, None, None), 12);
        let two = shape(&with(LayoutKind::Bottom, true, None, Some(2)), 12);
        assert!(one.0 == 12 && two.0 < 12 && two.2 > one.2 * 1.4);
    }

    #[test]
    fn cards_fit_the_canvas_in_every_arrangement() {
        for kind in LayoutKind::BOARD {
            let sides = [NameSide::Outside, NameSide::Beside];
            let spots = NamePos::ALL.into_iter().flat_map(|p| sides.map(|s| (p, s)));
            for (pos, name_side) in spots {
                for auto in [true, false] {
                    for frame in [None, Some(PLAIN.into()), Some(PLATE.into())] {
                        for (count, px) in [(1, 24.0), (5, 60.0), (12, 24.0)] {
                            let l = SlotLayout {
                                auto_size: auto,
                                name_px: px,
                                name_side,
                                ..outside(pos, kind)
                            };
                            let around = Around {
                                name_len: name_width("깽깽이.", px),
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
        assert!(name_width("#", 20.0) > name_width(".", 20.0));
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

    /// Everything on the canvas and nothing over each other.
    fn sound(p: &Placement, what: &str) {
        for (i, a) in p.slots.iter().enumerate() {
            let a = a.card;
            let inside = a.x >= 23.9 && a.y >= 23.9 && a.right() <= 1896.1 && a.bottom() <= 1056.1;
            assert!(inside, "{what}: {a:?}");
            for b in &p.slots[i + 1..] {
                let b = b.card;
                let apart = a.right() <= b.x + 0.1
                    || b.right() <= a.x + 0.1
                    || a.bottom() <= b.y + 0.1
                    || b.bottom() <= a.y + 0.1;
                assert!(apart, "{what}: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn the_most_there_can_be_stays_on_the_canvas() {
        let none = Around::default();
        for kind in LayoutKind::BOARD {
            for count in [1, 2, 3, 5, 8, 16] {
                for auto_size in [true, false] {
                    let l = SlotLayout {
                        auto_size,
                        margin: 24.0,
                        ..layout(kind, 200.0, Aspect::SQUARE)
                    };
                    let what = format!("{kind:?} {count} {auto_size}");
                    let now = arrange(&l, count, &none);
                    sound(&now, &what);
                    let size = now.slots[0].video.w;
                    let lines = |far: fn(&Rect) -> f32| {
                        let mut all: Vec<i32> = cards(&now).iter().map(|c| far(c) as i32).collect();
                        all.sort();
                        all.dedup_by(|a, b| (*a - *b).abs() < 2);
                        all.len()
                    };
                    // (The last line of a grid is centred, off the others.)
                    if kind != LayoutKind::Grid {
                        let across = [lines(|c| c.x), lines(|c| c.y)];
                        assert!(now.lines[0] <= across[0], "{what}");
                        assert!(now.lines[1] <= across[1], "{what}");
                    }
                    assert!(now.lines[0] * now.lines[1] >= count, "{what}");

                    // Spread out: the slots stay as big as they were.
                    let wide = SlotLayout {
                        auto_gap_x: true,
                        auto_gap_y: true,
                        ..l.clone()
                    };
                    let spread = arrange(&wide, count, &none);
                    sound(&spread, &format!("{what} spread"));
                    assert!(spread.slots[0].video.w >= size - 0.1, "{what}");
                    assert!(spread.gap[0] >= 10.0 && spread.gap[1] >= 10.0, "{what}");

                    // As far as the fields go.
                    for axis in 0..2 {
                        let mut most = l.clone();
                        *[&mut most.gap_x, &mut most.gap_y][axis] = now.gap_max[axis].floor();
                        let p = arrange(&most, count, &none);
                        sound(&p, &format!("{what} gap {axis}"));
                        if !auto_size {
                            assert!((p.slots[0].video.w - size).abs() < 0.1, "{what} {axis}");
                        }
                    }

                    // The widest slots there can be, and not one pixel more.
                    let most = size_max(&l, count, &none).floor();
                    let at = |slot_size| {
                        let l = SlotLayout {
                            auto_size: false,
                            slot_size,
                            ..l.clone()
                        };
                        arrange(&l, count, &none)
                    };
                    sound(&at(most), &format!("{what} size"));
                    assert!(
                        (at(most).slots[0].video.w - most).abs() < 0.1,
                        "{what} {most}"
                    );
                    assert!(
                        at(most + 2.0).slots[0].video.w < most + 1.5,
                        "{what} {most}"
                    );

                    // Space set for a few is no trouble for many.
                    let far = SlotLayout {
                        gap_x: 1500.0,
                        gap_y: 800.0,
                        ..l
                    };
                    sound(&arrange(&far, count, &none), &format!("{what} far"));
                }
            }
        }
    }

    #[test]
    fn spread_out_slots_reach_both_ends() {
        let l = SlotLayout {
            auto_gap_x: true,
            margin: 24.0,
            ..layout(LayoutKind::Bottom, 200.0, Aspect::SQUARE)
        };
        let v = cards(&arrange(&l, 3, &Around::default()));
        assert!((v[0].x - 24.0).abs() < EPS && (v[2].right() - 1896.0).abs() < EPS);
        assert!((v[1].x - v[0].right() - (v[2].x - v[1].right())).abs() < EPS);
    }

    #[test]
    fn names_are_as_big_as_the_longest_fits() {
        let l = SlotLayout {
            name_pos: NamePos::Bottom,
            ..layout(LayoutKind::Bottom, 200.0, Aspect::SQUARE)
        };
        let px = |name: &'static str, f: fn(&SlotLayout, &str) -> f32| f(&l, name);
        let most = |l: &SlotLayout, n: &str| name_px_max(l, 3, None, &|px| name_width(n, px));
        let auto = |l: &SlotLayout, n: &str| name_px_auto(l, 3, None, &|px| name_width(n, px));
        let long = "아주아주긴닉네임";
        assert!(name_width(long, px(long, most)) <= 200.5);
        assert!(name_width(long, px(long, most) + 1.0) > 200.0);
        assert_eq!(px(long, auto), px(long, most));
        // A short one would go over the face.
        assert!(px("톰", most) > 90.0);
        assert!(px("톰", auto) * NAME_LINE <= 200.0 * NAME_AUTO_TALL);
    }

    #[test]
    fn distances_along_x_and_y_are_apart() {
        for kind in [LayoutKind::Grid, LayoutKind::Bottom, LayoutKind::Right] {
            for auto_size in [false, true] {
                let l = SlotLayout {
                    auto_size,
                    gap_x: 30.0,
                    gap_y: 6.0,
                    max_x: Some(3),
                    max_y: Some(3),
                    ..layout(kind, 200.0, Aspect::SQUARE)
                };
                let v = cards(&arrange(&l, 9, &Around::default()));
                let next = |from: &Rect, to: &Rect| (to.x - from.right(), to.y - from.bottom());
                let beside = (v.iter().flat_map(|a| v.iter().map(move |b| (a, b))))
                    .filter(|(a, b)| (a.y - b.y).abs() < EPS && b.x > a.x)
                    .map(|(a, b)| next(a, b).0)
                    .fold(f32::INFINITY, f32::min);
                let below = (v.iter().flat_map(|a| v.iter().map(move |b| (a, b))))
                    .filter(|(a, b)| (a.x - b.x).abs() < EPS && b.y > a.y)
                    .map(|(a, b)| next(a, b).1)
                    .fold(f32::INFINITY, f32::min);
                assert!((beside - 30.0).abs() < EPS, "{kind:?} {auto_size} {beside}");
                assert!((below - 6.0).abs() < EPS, "{kind:?} {auto_size} {below}");
            }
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
    fn slots_stand_or_lie_wherever_they_are() {
        for kind in LayoutKind::BOARD {
            for stacked in [true, false] {
                for count in [1, 3, 5, 12] {
                    let l = SlotLayout {
                        stacked: Some(stacked),
                        ..layout(kind, 200.0, Aspect::SQUARE)
                    };
                    let r = compute(&l, count);
                    inside_canvas(&r);
                    no_overlap(&r);
                    if count == 3 && kind != LayoutKind::Grid {
                        let same = |a: f32, b: f32| (a - b).abs() < EPS;
                        assert!(r.iter().all(|s| match stacked {
                            true => same(s.x, r[0].x),
                            false => same(s.y, r[0].y),
                        }));
                        // At the edges they are named after.
                        let (col, row) = kind.spot();
                        let end = r.last().unwrap();
                        assert!(col != 0 || same(r[0].x, 20.0), "{kind:?}");
                        assert!(col != 2 || same(end.right(), 1900.0), "{kind:?}");
                        assert!(row != 0 || same(r[0].y, 20.0), "{kind:?}");
                        assert!(row != 2 || same(end.bottom(), 1060.0), "{kind:?}");
                    }
                }
            }
        }
        // A grid is filled column by column.
        let mut l = layout(LayoutKind::Grid, 200.0, Aspect::SQUARE);
        l.stacked = Some(true);
        let r = compute(&l, 4);
        assert!((r[0].x - r[1].x).abs() < EPS && r[0].y < r[1].y);
    }

    #[test]
    fn corners_keep_the_direction() {
        let mut l = layout(LayoutKind::TopLeft, 200.0, Aspect::SQUARE);
        assert!(!l.is_stacked());
        l.stacked = Some(true);
        assert!(l.moved_to(LayoutKind::BottomRight).is_stacked());
        assert!(!l.moved_to(LayoutKind::Bottom).is_stacked());
        assert!(l.moved_to(LayoutKind::Left).is_stacked());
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
        assert_eq!((l.name_px, l.name_y), (24.0, 12.0));
        assert_eq!(l.name_weight, NameWeight::Bold, "as names were before");
        assert_eq!(l.name_outline, None);
    }

    #[test]
    fn older_saved_layouts_still_load() {
        // A preset as saved before shapes and names existed.
        let old = r#"{"id":"talk-grid","name":"토크 그리드","orientation":"landscape",
            "kind":"grid","slot_size":300.0,"gap_x":16.0,"gap_y":16.0,"margin":40.0,"aspect":{"w":1,"h":1}}"#;
        let l: SlotLayout = serde_json::from_str(old).unwrap();
        assert_eq!(l.kind, LayoutKind::Grid);
        assert_eq!(l.shape, SlotShape::Rect);
        assert!(l.names);
        let back: SlotLayout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(l, back);
    }
}
