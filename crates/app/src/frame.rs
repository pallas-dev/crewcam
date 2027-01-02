//! The frame: a picture laid over every slot, stretched to fit it, and the
//! prompt that has an image AI draw one.

use crate::gallery::{self, Steps, WRONG_SIZE};
use crate::prompts::with_concept;
use crewcam_art::files::Drawing;
use crewcam_layout::{
    Around, Aspect, FrameEdges, FrameInfo, NAME_PX_RANGE, NamePos, Side, SlotLayout, SlotShape,
    arrange,
};
use gpui::RenderImage;
use std::{path::Path, sync::Arc};

/// A frame, ready for the output and the preview.
pub struct LoadedFrame {
    pub output: crewcam_output::Frame,
    /// The same picture for the preview.
    steps: Steps,
    /// The middle is see-through, so faces show (see [`clear_middle`]).
    pub clear: bool,
}

impl LoadedFrame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, String> {
        let clear = clear_middle(&rgba, width, height);
        let output = crewcam_output::Frame::new(width, height, rgba).ok_or(WRONG_SIZE)?;
        // The output has cut the empty margins off by now.
        let steps = Steps::new(output.width(), output.height(), output.rgba()).ok_or(WRONG_SIZE)?;
        Ok(Self {
            output,
            steps,
            clear,
        })
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        Self::of(gallery::open(path)?)
    }

    pub fn of(image: image::RgbaImage) -> Result<Self, String> {
        let (w, h) = image.dimensions();
        Self::new(w, h, image.into_raw())
    }

    /// The picture to draw `width` device pixels wide.
    pub fn image(&self, width: f32) -> Arc<RenderImage> {
        self.steps.at(width)
    }

    /// Everything drawn, to free it.
    pub fn into_images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.steps.into_images()
    }
}

/// Width of the slots frames from files were drawn for, and the text size and
/// the distance of names there.
const DRAWN_FOR: (f32, f32, f32) = (300.0, 28.0, 6.0);

/// How much `layout` is like what `d` was drawn for. The shape counts most: to
/// move the names is less of a change.
fn likeness(d: &Drawing, layout: &SlotLayout) -> u32 {
    let s = &d.slots;
    let (col, row) = layout.name_pos.grid();
    let strip = layout.name_strip();
    let place = match strip {
        Some(Side::Left) => (-1, 0),
        Some(Side::Right) => (1, 0),
        Some(Side::Top) => (0, -1),
        Some(Side::Bottom) => (0, 1),
        None => (col as i8 - 1, row as i8 - 1),
    };
    let name = layout.names
        && s.inside == strip.is_none()
        && s.name == place
        && s.down == layout.name_vertical;
    let round = s.round == (layout.shape == SlotShape::Circle);
    let wide = s.wide == (layout.aspect().ratio() > 1.5);
    let square = s.wide || (0.8..1.25).contains(&layout.aspect().ratio());
    u32::from(round) * 8 + u32::from(name) * 4 + u32::from(wide) * 2 + u32::from(square)
}

/// The one of `drawings` that suits `layout` best.
pub fn drawing_for(drawings: &'static [Drawing], layout: &SlotLayout) -> Option<&'static Drawing> {
    // The first of equals.
    drawings.iter().rev().max_by_key(|d| likeness(d, layout))
}

/// Gives `layout` the shape and names `d` was drawn for; `width` is that of its
/// slots.
pub fn suit(layout: &mut SlotLayout, d: &Drawing, width: f32) {
    let s = &d.slots;
    layout.shape = match s.round {
        true => SlotShape::Circle,
        false => SlotShape::Rect,
    };
    if !s.round {
        layout.aspect = match s.wide {
            true => Aspect::SIXTEEN_NINE,
            false => Aspect::SQUARE,
        };
    }
    layout.names = true;
    layout.name_vertical = s.down;
    let at = (s.name.1 + 1) * 3 + s.name.0 + 1;
    layout.put_name(NamePos::ALL[at as usize], !s.inside);
    let (slot, text, gap) = DRAWN_FOR;
    let scale = width / slot;
    let (least, most) = NAME_PX_RANGE;
    layout.name_px = (text * scale).round().clamp(least, most);
    let gap = (gap * scale).round();
    let (x, y) = layout.name_at_edge();
    let past = layout.name_strip().map(Side::is_vertical);
    layout.name_x = if x && past != Some(true) { gap } else { 0.0 };
    layout.name_y = if y && past != Some(false) { gap } else { 0.0 };
}

/// Shorter side of the presets as drawn for the slots.
const PRESET_SIDE: f32 = 720.0;

/// A size with the proportions `w`:`h`, close enough for a picture stretched
/// to them. Small changes leave it as it is, so it is not drawn anew for
/// each.
pub fn preset_size(w: f32, h: f32) -> (u32, u32) {
    let ratio = ((w / h).ln() / 0.02).round() * 0.02;
    let ratio = ratio.exp().clamp(0.25, 4.0);
    let side = |share: f32| (PRESET_SIDE * share.max(1.0)).round() as u32;
    (side(ratio), side(1.0 / ratio))
}

/// The size presets are drawn in for slots as `layout` has them, and whether
/// as a ring.
pub fn preset_shape(layout: &SlotLayout) -> ((u32, u32), bool) {
    let aspect = layout.aspect();
    let round = layout.shape == SlotShape::Circle;
    (preset_size(aspect.w as f32, aspect.h.max(1) as f32), round)
}

/// Border thickness the prompt asks for, as a share of the video's width and height
/// between them.
const BORDER: f32 = 0.05;

/// Slots narrower than this need simpler frames.
pub const SMALL: f32 = 200.0;

/// The rules every frame prompt carries, whatever the concept and settings.
pub const GUIDE_LINES: [&str; 4] = [
    "Output a PNG with a real transparent background (alpha channel), not a checkerboard pattern and not a white or black fill.",
    "Seen straight on, flat: no perspective, no mockup, no background scene, no shadow or glow outside the border.",
    "No text, letters, numbers, logos, watermarks, people or faces anywhere.",
    "Crisp, clean edges that still read when the frame is shown small (about 300 px).",
];

/// An English prompt for an image AI that draws a frame
/// in the style of `concept` (any language) for slots as `layout` has them:
/// their proportions with `count` broadcasts on air, shape, and where the
/// names (the longest `name_len`) go and how big they are.
pub fn prompt(concept: &str, layout: &SlotLayout, count: usize, name_len: f32) -> String {
    let side = layout.name_strip();
    // What the slots will be like with the frame asked for here: the plate as
    // big as the name needs, not as some picture has it.
    let (x, y) = {
        // As thick on every side.
        let a = layout.aspect();
        let (w, h) = (a.w as f32, a.h as f32);
        let thick = BORDER * (w + h) / 2.0;
        (thick / w, thick / h)
    };
    let mut info = FrameInfo::from(FrameEdges {
        left: x,
        top: y,
        right: x,
        bottom: y,
    });
    let line = layout.name_px * 1.3;
    // Short names still get a plate.
    let long = name_len.max(layout.name_px * 4.0);
    let text = match layout.name_vertical {
        true => (line, long),
        false => (long, line),
    };
    let arranged = |frame| {
        let around = Around {
            name_len,
            frame: Some(frame),
        };
        arrange(layout, count.max(1), &around)
    };
    let mut placed = arranged(info);
    // The plate and the slots depend on each other; this settles at once.
    for _ in 0..4 {
        let Some(s) = side else { break };
        let video = placed.slots[0].video;
        // Room for the name, its distance from the video and as much past it, up
        // to the border. Towards the video there is but a thin line.
        let (text, gap, along) = match s.is_vertical() {
            true => (text.1, layout.name_y, video.h),
            false => (text.0, layout.name_x, video.w),
        };
        let rim = (video.w + video.h) / 2.0;
        let plate = text + 2.0 * gap.max(layout.name_px * 0.15) + BORDER * rim;
        let share = (plate / (along + plate)).max(0.11);
        match s {
            Side::Left => info.edges.left = share,
            Side::Top => info.edges.top = share,
            Side::Right => info.edges.right = share,
            Side::Bottom => info.edges.bottom = share,
        }
        info.ratio = match s.is_vertical() {
            true => video.w / (video.h / (1.0 - share)),
            false => video.w / (1.0 - share) / video.h,
        };
        placed = arranged(info);
    }
    let slot = placed.slots[0];
    let (w, h) = (slot.card.w, slot.card.h);
    let circle = layout.shape == SlotShape::Circle;
    let pct = |part: f32, of: f32| (part / of * 100.0).round();

    let ratio = match (side, layout.aspect()) {
        (None, a) => format!("{}:{}", a.w, a.h),
        _ => format!("{:.2}:1", w / h),
    };
    let kind = match w / h {
        r if (r - 1.0).abs() < 0.02 => "square",
        r if r < 1.0 => "portrait",
        _ => "landscape",
    };
    let mut out = format!(
        "Create a decorative frame overlay for a livestream face-cam.\n\n\
         Canvas: width:height = {ratio} ({kind}), shown at about {w:.0}x{h:.0} px on stream. \
         Draw it large in this proportion; if that size is not available, use the closest one and still fill it edge to edge.\n\n\
         MOST IMPORTANT - edge to edge: "
    );
    out.push_str(match (circle, side) {
        (true, None) => {
            "the outer line of the ring touches the exact middle of all four canvas edges (0 px margin). \
             Only the four corners outside the ring stay transparent."
        }
        _ => {
            "the outer line of the border lies exactly on all four edges of the canvas: top, bottom, left and right, 0 px margin. \
             No transparent strip, padding, shadow or glow between the border and the canvas edge. Do not draw the frame smaller than the canvas."
        }
    });
    out.push_str("\n\nLayout:\n");
    match side {
        None if circle => out.push_str(
            "- One circular ring border. Everything inside the ring is the video window: fully transparent.\n",
        ),
        None => out.push_str(
            "- One rectangular border along the canvas edges. Everything inside it is the video window: fully transparent.\n",
        ),
        Some(s) => {
            let (place, along, share) = match s {
                Side::Top => ("top", "height", pct(h - slot.video.h, h)),
                Side::Bottom => ("bottom", "height", pct(h - slot.video.h, h)),
                Side::Left => ("left", "width", pct(w - slot.video.w, w)),
                Side::Right => ("right", "width", pct(w - slot.video.w, w)),
            };
            let rest = match s {
                Side::Top => "bottom",
                Side::Bottom => "top",
                Side::Left => "right",
                Side::Right => "left",
            };
            let full = if s.is_vertical() { "width" } else { "height" };
            let window = match circle {
                true => "A circle in the middle of that part, reaching the border on every side, fully transparent. The corners around the circle are filled: solid, opaque, part of the card",
                false => "A rectangle, fully transparent",
            };
            out.push_str(&format!(
                "- One card with a single border wrapped around the whole of it: the video window and the name plate together.\n\
                 - Video window: the {rest} {:.0}% of the {along}. {window}.\n\
                 - Name plate: the {place} {share:.0}% of the {along}, across the full {full}. A solid, opaque bar that belongs to the frame, with only a thin line between it and the video window.\n",
                100.0 - share
            ));
        }
    }
    if layout.names {
        let color = layout.name_color.0;
        let light = crewcam_output::luma(color) > 0.45;
        let (tone, contrast) = if light {
            ("light", "dark")
        } else {
            ("dark", "light")
        };
        let px = layout.name_px;
        let letters = pct(px, h).max(1.0);
        let written = match layout.name_vertical {
            true => "written downwards with one letter under another, ",
            false => "",
        };
        let (col, row) = layout.name_pos.grid();
        if side.is_some() {
            let at = match (side.is_some_and(Side::is_vertical), col) {
                (true, 0) => "left-aligned",
                (true, 2) => "right-aligned",
                (false, _) if row == 0 => "centered at its top",
                (false, _) if row == 2 => "centered at its bottom",
                _ => "centered",
            };
            // What the longest name leaves free at the ends of the plate, the
            // border included.
            let (across, mid) = match side.is_some_and(Side::is_vertical) {
                true => (pct(text.0, w), col == 1),
                false => (pct(text.1, h), row == 1),
            };
            let free = (100.0 - across) / if mid { 2.0 } else { 1.0 };
            let ornaments = if free < BORDER * 100.0 + 7.0 {
                "no ornaments on the plate, the name fills it".to_string()
            } else {
                let full = match side.is_some_and(Side::is_vertical) {
                    true => "width",
                    false => "height",
                };
                format!(
                    "the name takes up to {across:.0}% of the canvas {full}, so ornaments only beside it, within {:.0}% of the canvas {full} from an end",
                    free.min(15.0).floor()
                )
            };
            out.push_str(&format!(
                "- The app writes the broadcaster's name on the plate later: {at}, {written}letters about {px:.0} px tall ({letters:.0}% of the canvas height), color #{color:06X}. \
                 Leave the plate plain and empty there, in a {contrast} color that this {tone} text reads on; {ornaments}.\n"
            ));
        } else {
            let at = match (col, row) {
                (0, 0) => "top-left corner",
                (1, 0) => "top center",
                (2, 0) => "top-right corner",
                (0, 1) => "left side, halfway down,",
                (1, 1) => "center",
                (2, 1) => "right side, halfway down,",
                (0, _) => "bottom-left corner",
                (1, _) => "bottom center",
                _ => "bottom-right corner",
            };
            // It would seem to float otherwise.
            let joined = match circle {
                true => "A small ornament at each of its two ends joins it to the ring.",
                false => {
                    "It grows out of the border next to it: no gap between the two, in the same style."
                }
            };
            // A plate just behind the text, where the app will put it.
            let text = (text.0.min(slot.name.w), text.1.min(slot.name.h));
            let [x, y] = crewcam_output::place(slot.name, placed.align, (text.0, text.1, 0.0));
            let (wide, tall) = match layout.name_vertical {
                true => (text.0 + px * 0.2, text.1 + px * 0.8),
                false => (text.0 + px * 0.8, text.1 + px * 0.2),
            };
            if (col, row) == (1, 1) {
                out.push_str(
                    "- The app writes the broadcaster's name over the middle of the video later. Draw no name plate.\n",
                );
            } else {
                out.push_str(&format!(
                    "- Name plate: one small, solid, opaque panel that belongs to the frame, at the {at} of the video window: {:.0}% of the canvas width and {:.0}% of its height, \
                     its center {:.0}% from the left and {:.0}% from the top. Exactly this size: no bigger, no second outline or ribbon around it. {joined}\n\
                     - The app writes the broadcaster's name on the plate later: {written}letters about {px:.0} px tall ({letters:.0}% of the canvas height), color #{color:06X}. \
                     Leave the plate plain and empty, in a {contrast} color that this {tone} text reads on.\n",
                    pct(wide, w).min(90.0),
                    pct(tall, h).max(1.0),
                    pct(x + text.0 / 2.0 - slot.card.x, w),
                    pct(y + text.1 / 2.0 - slot.card.y, h),
                ));
            }
        }
    }
    if w < SMALL {
        out.push_str(&format!(
            "- It is shown tiny, only {w:.0} px wide: use few, big, simple shapes with strong contrast. A plain border with one bold motif in two corners is enough. \
             No beads, thin ribbons, small stars or fine texture: they turn into noise.\n"
        ));
    }
    out.push_str("\nRules:\n");
    let thick = BORDER * (slot.video.w + slot.video.h) / 2.0;
    let (bx, by) = (pct(thick, w).max(1.0), pct(thick, h).max(1.0));
    let border = if circle && side.is_none() {
        format!(
            "One closed, unbroken ring, equally thick all around: about {bx:.0}% of the canvas width. Ornaments sit on it and reach at most {:.0}% of the canvas width inward. Nothing sticks out past the ring's outer line.",
            bx * 2.0
        )
    } else {
        format!(
            "One closed, unbroken border, equally thick on all four sides: {bx:.0}% of the canvas width at the left and right, {by:.0}% of its height at the top and bottom. \
             Ornaments only in the corners, growing inward: at most {:.0}% of the canvas width and {:.0}% of its height. Nothing sticks out past the border's outer line.",
            bx * 3.0,
            by * 3.0
        )
    };
    let plate = match layout.names && side.is_none() && layout.name_pos != NamePos::Center {
        true => "Apart from the name plate, the",
        false => "The",
    };
    let window = format!(
        "{plate} video window is completely empty and transparent: no tint, no haze, no glow, no sparkles. A face fills it, so nothing else hangs down into it: no pendants, garlands or bows over the head."
    );
    let [png, rest @ ..] = GUIDE_LINES;
    for line in [png, &border, &window].into_iter().chain(rest) {
        out.push_str("- ");
        out.push_str(line);
        out.push('\n');
    }
    with_concept(out, concept)
}

/// Whether most of the middle of `rgba` (straight alpha, `w`×`h`) is see-through,
/// as a frame's should be.
pub fn clear_middle(rgba: &[u8], w: u32, h: u32) -> bool {
    let (x0, x1, y0, y1) = (w / 4, w * 3 / 4, h / 4, h * 3 / 4);
    let (mut clear, mut all) = (0u64, 0u64);
    for y in (y0..y1).step_by(4) {
        for x in (x0..x1).step_by(4) {
            let a = rgba[((y * w + x) * 4 + 3) as usize];
            all += 1;
            clear += (a < 128) as u64;
        }
    }
    all > 0 && clear * 10 >= all * 8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crewcam_art::{FramePreset, Scene};

    fn slots(change: impl Fn(&mut SlotLayout)) -> SlotLayout {
        let mut l = SlotLayout {
            auto_size: false,
            slot_size: 300.0,
            ..SlotLayout::default()
        };
        change(&mut l);
        l
    }

    #[test]
    fn prompt_carries_the_slot_shape_and_concept() {
        let p = prompt("벚꽃, 파스텔 핑크", &slots(|_| ()), 3, 0.0);
        assert!(p.contains("1:1 (square)"));
        assert!(p.contains("rectangular border"));
        assert!(p.contains("lies exactly on all four edges"));
        assert!(p.ends_with("Concept: 벚꽃, 파스텔 핑크"));
        assert!(GUIDE_LINES.iter().all(|l| p.contains(l)));
        let wide = slots(|l| l.aspect = crewcam_layout::Aspect::SIXTEEN_NINE);
        let p = prompt("  ", &wide, 3, 0.0);
        assert!(p.contains("16:9 (landscape)"));
        assert!(p.ends_with("Concept: [your concept]"));
        let round = slots(|l| l.shape = SlotShape::Circle);
        assert!(prompt("", &round, 3, 0.0).contains("circular ring"));
    }

    #[test]
    fn prompt_follows_the_name_settings() {
        use crewcam_layout::{NameColor, NamePos, NameSide};
        let below = |px: f32, gap: f32| {
            slots(|l| {
                l.name_pos = NamePos::Bottom;
                l.name_side = NameSide::Outside;
                (l.name_px, l.name_x, l.name_y) = (px, 0.0, gap);
            })
        };
        let p = prompt("", &below(24.0, 12.0), 3, 0.0);
        // 31.2 + 24 px and the 15 px border for the name: 19% of 370 px.
        assert!(p.contains("300x370 px") && p.contains("(portrait)"), "{p}");
        assert!(
            p.contains("Name plate: the bottom 19% of the height"),
            "{p}"
        );
        assert!(p.contains("about 24 px tall") && p.contains("#FFFFFF"));
        assert!(p.contains("in a dark color"));
        // Ornaments leave room for the longest name.
        assert!(p.contains("up to 32% of the canvas width"), "{p}");
        assert!(p.contains("within 15% of the canvas width"), "{p}");
        let p = |w: f32| prompt("", &below(24.0, 12.0), 3, w);
        assert!(p(225.0).contains("within 12% of the canvas width"));
        assert!(p(270.0).contains("no ornaments on the plate"));
        let p = p(0.0);
        // Bigger letters or gaps make a taller plate.
        assert!(prompt("", &below(48.0, 12.0), 3, 0.0).contains("the bottom 25%"));
        assert_ne!(p, prompt("", &below(24.0, 20.0), 3, 0.0));
        // Small slots ask for a simpler picture.
        assert!(!p.contains("shown tiny"));
        let tiny = SlotLayout {
            slot_size: 120.0,
            ..below(18.0, 0.0)
        };
        assert!(prompt("", &tiny, 3, 0.0).contains("only 120 px wide"));

        let mut l = below(24.0, 12.0);
        l.move_name(NamePos::Right, NameSide::Outside);
        l.name_color = NameColor(0x101010);
        let p = prompt("", &l, 3, 100.0);
        assert!(p.contains("Name plate: the right") && p.contains("(landscape)"));
        assert!(p.contains("in a light color"));

        l.move_name(NamePos::Right, NameSide::Inside);
        let p = prompt("", &l, 3, 100.0);
        // Inside, a small one where the name goes: 24 * 0.8 px wider than it, 10 px
        // and the border from the edge.
        assert!(p.contains("one small, solid") && p.contains("right side, halfway down"));
        assert!(
            p.contains("40% of the canvas width and 12% of its height"),
            "{p}"
        );
        assert!(p.contains("74% from the left and 50% from the top"), "{p}");
        l.move_name(NamePos::Center, NameSide::Inside);
        assert!(prompt("", &l, 3, 100.0).contains("Draw no name plate"));
        l.names = false;
        assert!(!prompt("", &l, 3, 100.0).contains("broadcaster's name"));
    }

    #[test]
    fn frames_must_be_clear_in_the_middle() {
        let (w, h) = (40u32, 40u32);
        let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 0]));
        for (x, y, p) in img.enumerate_pixels_mut() {
            if x < 4 || y < 4 || x >= w - 4 || y >= h - 4 {
                *p = image::Rgba([255, 255, 255, 255]);
            }
        }
        assert!(clear_middle(img.as_raw(), w, h));
        let solid = image::RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, 255]));
        assert!(!clear_middle(solid.as_raw(), w, h));
    }

    #[test]
    fn presets_are_drawn_in_the_proportions_of_the_slots() {
        use crewcam_layout::{NamePos, NameSide};
        assert_eq!(preset_shape(&slots(|_| ())), ((720, 720), false));
        let round = slots(|l| l.shape = SlotShape::Circle);
        assert_eq!(preset_shape(&round), ((720, 720), true));
        // Around the video alone, also with the name below it.
        let below = slots(|l| {
            l.name_pos = NamePos::Bottom;
            l.name_side = NameSide::Outside;
            l.aspect = crewcam_layout::Aspect::SIXTEEN_NINE;
        });
        let ((w, h), _) = preset_shape(&below);
        assert!(h == 720 && (1270..1290).contains(&w), "{w}x{h}");

        // And then fit without being stretched, edge to edge.
        for (layout, round) in [(&below, false), (&round, true)] {
            for preset in FramePreset::ALL.into_iter().filter(|p| p.is_drawn()) {
                let (size, ring) = preset_shape(layout);
                assert_eq!(ring, round);
                let rgba = preset.draw(size.0, size.1, ring);
                let f = LoadedFrame::new(size.0, size.1, rgba).unwrap();
                assert!(f.clear && f.output.mask().is_some(), "{preset:?}");
                let around = Around {
                    name_len: 80.0,
                    frame: Some(f.output.info()),
                };
                let placed = arrange(layout, 3, &around);
                assert!(placed.stretch < 1.06, "{preset:?} {}", placed.stretch);
            }
        }
    }

    #[test]
    fn slots_suit_the_frames_from_files() {
        for preset in FramePreset::ALL {
            for d in preset.drawings() {
                let mut l = SlotLayout::default();
                suit(&mut l, d, 300.0);
                let found = drawing_for(preset.drawings(), &l).unwrap();
                assert!(found == d, "{d:?}: {found:?}");
                let f = LoadedFrame::of(gallery::decode(d.file.bytes).unwrap()).unwrap();
                assert!(f.clear, "{d:?}");
                let around = Around {
                    name_len: 120.0,
                    frame: Some(f.output.info()),
                };
                let placed = arrange(&l, 2, &around);
                assert!(placed.stretch < 1.12, "{d:?} {}", placed.stretch);
                assert_eq!(placed.split.is_some(), !d.slots.inside, "{d:?}");
            }
        }
        // Names elsewhere: still one for the shape.
        for shape in [SlotShape::Circle, SlotShape::Rect] {
            let l = slots(|l| (l.shape, l.name_pos) = (shape, NamePos::Bottom));
            let d = drawing_for(FramePreset::Ribbon.drawings(), &l).unwrap();
            assert_eq!(d.slots.round, shape == SlotShape::Circle);
        }
        for file in Scene::ALL.iter().filter_map(|s| s.file(Default::default())) {
            assert!(gallery::decode(file.bytes).is_ok(), "{file:?}");
        }
    }
}
