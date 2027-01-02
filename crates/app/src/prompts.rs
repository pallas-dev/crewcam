//! Prompts that have an image AI draw things for crewcam; the one for
//! frames is in [`crate::frame`].

use crewcam_layout::{Side, Slot, SlotLayout, SlotShape, letter_line};

/// What there is an 「AI 프롬프트 생성」 for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ai {
    Frame,
    /// Shown while there is no face.
    Scene,
    Effect,
}

impl Ai {
    /// A concept to go by, in the empty field.
    pub fn example(self) -> &'static str {
        match self {
            Ai::Frame => "예: 벚꽃과 파스텔 핑크 리본",
            Ai::Scene => "예: 의자에서 잠든 고양이, 밤하늘",
            Ai::Effect => "예: 튀어 오르는 파란 번개",
        }
    }
}

/// `concept` (any language) as the prompts end with it.
pub fn with_concept(mut prompt: String, concept: &str) -> String {
    let concept = match concept.trim() {
        "" => "[your concept]",
        c => c,
    };
    prompt.push_str("\nUse the concept below for the style, colors and motifs (it may be written in Korean).\n\nConcept: ");
    prompt.push_str(concept);
    prompt
}

/// The side of the video a name of `px` is written along inside it, and the
/// percentage of the video it takes up there. `edge` is its step across and
/// down.
pub fn name_over(edge: (i8, i8), slot: &Slot, px: f32) -> Option<(Side, u32)> {
    let (v, n, line) = (&slot.video, &slot.name, letter_line(px));
    let (side, share) = match edge {
        (_, 1) => (Side::Bottom, (v.bottom() - n.bottom() + line) / v.h),
        (_, -1) => (Side::Top, (n.y - v.y + line) / v.h),
        (1, _) => (Side::Right, (v.right() - n.right() + line) / v.w),
        (-1, _) => (Side::Left, (n.x - v.x + line) / v.w),
        _ => return None,
    };
    Some((side, ((share * 20.0).ceil() as u32 * 5).clamp(10, 45)))
}

/// Draws what a slot shows while there is no face in the video; `name` is from
/// [`name_over`].
pub fn scene(concept: &str, layout: &SlotLayout, name: Option<(Side, u32)>) -> String {
    let a = layout.aspect();
    let round = match layout.shape {
        SlotShape::Circle => {
            "- It is cut to a circle: the four corners are not seen, so keep them plain.\n"
        }
        SlotShape::Rect => "",
    };
    let name = match name {
        None => String::new(),
        Some((side, share)) => {
            let (side, of) = match side {
                Side::Left => ("left", "width"),
                Side::Right => ("right", "width"),
                Side::Top => ("top", "height"),
                Side::Bottom => ("bottom", "height"),
            };
            format!(
                "- The person's name is written over the {side} {share}% of the {of}: nothing but the calm background there. The motif, with any text in it, is smaller and sits in the middle of the remaining {}%.\n",
                100 - share
            )
        }
    };
    with_concept(
        format!(
            "Create a stand-in picture for a livestream face-cam. It is shown in place of the video while the person is away or their face is not in view.\n\n\
             Canvas: width:height = {w}:{h}. Draw it large in this proportion; if that size is not available, use the closest one. It is shown about 200-400 px wide.\n\n\
             MOST IMPORTANT - a full picture:\n\
             - The picture fills the whole canvas edge to edge and is fully opaque. No transparency, no border, no frame, no rounded corners, no margin.\n\
             - One simple, big motif in the center: it fills the middle 65% of the width or height, whichever it reaches first, and no more.\n\
             - Around it only a calm background: a frame and the person's name may cover the outer 15-20% on every side.\n\
             {name}{round}\n\
             Rules:\n\
             - Calm and easy on the eyes: it stays on screen for minutes next to other people's videos.\n\
             - Few, big, clear shapes that still read when shown small (about 200 px).\n\
             - No real people and no realistic faces.\n\
             - No logos or watermarks. No text, unless the concept asks for it.\n",
            w = a.w,
            h = a.h,
        ),
        concept,
    )
}

/// Draws an effect laid over a slot while its broadcaster speaks, see
/// [`crewcam_layout::picture_area`]. The slot is `w`×`h` with its frame, whose
/// name plate the effect goes around as well.
pub fn effect(concept: &str, layout: &SlotLayout, (w, h): (f32, f32)) -> String {
    let a = layout.aspect();
    let bare = (w / h * a.h as f32 / a.w as f32 - 1.0).abs() < 0.02;
    let ratio = match bare {
        true => format!("{}:{}", a.w, a.h),
        false => format!("{:.2}:1", w / h),
    };
    let (shape, line) = match layout.shape {
        SlotShape::Circle if bare => ("circle", "the circle's outline"),
        // A ring with a name plate next to it is a card with four corners.
        _ => ("rectangle", "the rectangle's four sides"),
    };
    with_concept(
        format!(
            "Create a light effect overlay for a livestream face-cam. It appears around the face-cam while the person is speaking.\n\n\
             Canvas: width:height = {ratio}. Draw it large in this proportion; if that size is not available, use the closest one.\n\n\
             MOST IMPORTANT - where the effect goes:\n\
             - Imagine an invisible {shape} in the center, 80% of the canvas wide and 80% of it tall: that is the face-cam. Do not draw it.\n\
             - The effect runs all the way along {line}: brightest on it, fading outward to nothing before the canvas edge, and reaching at most 8% of the canvas inward.\n\
             - Inside that the canvas is completely empty and transparent: no tint, no haze, no sparkles. A face is there.\n\n\
             Rules:\n\
             - Output a PNG with a real transparent background (alpha channel). If you cannot, put the effect on pure black #000000 and nothing else; the app turns black into transparent.\n\
             - Glowing, vivid light: an aura, flames, sparks, electricity or whatever fits the concept. Not a solid picture frame.\n\
             - About the same brightness on all sides, nothing cut off at the canvas edges.\n\
             - No text, letters, numbers, logos, watermarks, people or faces anywhere.\n\
             - Clear shapes that still read when shown small (about 300 px).\n"
        ),
        concept,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crewcam_layout::Aspect;

    #[test]
    fn prompts_follow_the_settings() {
        let mut l = SlotLayout {
            aspect: Aspect::SIXTEEN_NINE,
            ..SlotLayout::default()
        };
        let p = effect(" ", &l, (160.0, 90.0));
        assert!(p.contains("width:height = 16:9") && p.contains("invisible rectangle"));
        assert!(p.ends_with("Concept: [your concept]"));
        // The slot's share of the picture.
        let slot = crewcam_layout::Rect {
            x: 0.0,
            y: 0.0,
            w: 80.0,
            h: 40.0,
        };
        assert_eq!(crewcam_layout::picture_area(&slot).w, 100.0);
        // With a name plate below.
        assert!(effect("", &l, (160.0, 110.0)).contains("width:height = 1.45:1"));
        let p = scene("고양이", &l, Some((Side::Bottom, 25)));
        assert!(p.contains("width:height = 16:9") && p.contains("fully opaque"));
        assert!(p.contains("bottom 25% of the height") && p.contains("remaining 75%"));
        assert!(!p.contains("cut to a circle") && p.ends_with("Concept: 고양이"));
        l.shape = SlotShape::Circle;
        let p = scene("", &l, None);
        assert!(p.contains("cut to a circle") && !p.contains("name is written"));
        let p = effect("", &l, (90.0, 90.0));
        assert!(p.contains("width:height = 1:1") && p.contains("invisible circle"));
        assert!(effect("", &l, (90.0, 108.0)).contains("invisible rectangle"));
    }
}
