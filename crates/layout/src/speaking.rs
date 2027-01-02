//! How a slot shows that its broadcaster is speaking: a light or a mark, and
//! a movement. Shared by the output and the preview, so both look the same.

use crate::{CANVAS, Rect};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

/// What lights up. The first ones go around the slot, the rest are small
/// marks in a corner of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightStyle {
    /// Around the outline, with a bright line along it.
    #[default]
    Glow,
    /// Two thin lines.
    Double,
    /// The glow, swelling and fading.
    Breathe,
    /// Like a neon tube.
    Neon,
    /// Brackets in the corners.
    Corners,
    /// From below.
    Floor,
    /// Running along the outline.
    Orbit,
    /// Rings that spread from the outline.
    Ripple,
    /// Bars that dance.
    Equalizer,
    /// A sound wave in a disc.
    Wave,
    /// A speech bubble with three dots.
    Bubble,
    /// A pulsing dot.
    Dot,
}

impl LightStyle {
    /// As the picker shows them; the output tells them apart by their place.
    pub const ALL: [LightStyle; 12] = [
        LightStyle::Glow,
        LightStyle::Double,
        LightStyle::Breathe,
        LightStyle::Neon,
        LightStyle::Corners,
        LightStyle::Floor,
        LightStyle::Orbit,
        LightStyle::Ripple,
        LightStyle::Equalizer,
        LightStyle::Wave,
        LightStyle::Bubble,
        LightStyle::Dot,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LightStyle::Glow => "테두리 빛",
            LightStyle::Double => "이중선",
            LightStyle::Breathe => "숨쉬는 빛",
            LightStyle::Neon => "네온",
            LightStyle::Corners => "모서리",
            LightStyle::Floor => "아래 빛",
            LightStyle::Orbit => "도는 빛",
            LightStyle::Ripple => "파동",
            LightStyle::Equalizer => "이퀄라이저",
            LightStyle::Wave => "음파 배지",
            LightStyle::Bubble => "말풍선",
            LightStyle::Dot => "점",
        }
    }

    /// Changes over time, not just when speaking starts and stops.
    pub fn is_animated(self) -> bool {
        !matches!(
            self,
            LightStyle::Glow | LightStyle::Double | LightStyle::Neon
        )
    }
}

/// Several styles, shown together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "Vec<LightStyle>", into = "Vec<LightStyle>")]
pub struct LightStyles(u16);

impl LightStyles {
    pub const NONE: LightStyles = LightStyles(0);

    fn bit(style: LightStyle) -> u16 {
        1 << style as u16
    }

    pub fn contains(self, style: LightStyle) -> bool {
        self.0 & Self::bit(style) != 0
    }

    pub fn toggled(self, style: LightStyle) -> Self {
        LightStyles(self.0 ^ Self::bit(style))
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = LightStyle> {
        LightStyle::ALL
            .into_iter()
            .filter(move |&s| self.contains(s))
    }

    pub fn is_animated(self) -> bool {
        self.iter().any(LightStyle::is_animated)
    }

    /// A bit for each style, in the order of [`LightStyle::ALL`].
    pub fn bits(self) -> u16 {
        self.0
    }
}

impl From<LightStyle> for LightStyles {
    fn from(style: LightStyle) -> Self {
        LightStyles(Self::bit(style))
    }
}

impl From<Vec<LightStyle>> for LightStyles {
    fn from(styles: Vec<LightStyle>) -> Self {
        LightStyles(styles.into_iter().fold(0, |all, s| all | Self::bit(s)))
    }
}

impl From<LightStyles> for Vec<LightStyle> {
    fn from(styles: LightStyles) -> Self {
        styles.iter().collect()
    }
}

/// Where the user's own picture goes on a slot covering `on`: a little past
/// it on every side, for what glows around it.
pub fn picture_area(on: &Rect) -> Rect {
    let (x, y) = (on.w * PICTURE_PAST, on.h * PICTURE_PAST);
    Rect {
        x: on.x - x,
        y: on.y - y,
        w: on.w + 2.0 * x,
        h: on.h + 2.0 * y,
    }
}

/// How much of it shows with the light `level` on, at `secs`: it breathes a
/// little.
pub fn picture_strength(level: f32, secs: f32) -> f32 {
    level * (0.86 + 0.14 * (secs * TAU / 1.6).sin())
}

/// A tenth of the picture is past the slot on each side.
const PICTURE_PAST: f32 = 0.125;

/// How the slot moves while its broadcaster speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    #[default]
    Still,
    /// A little bigger.
    Grow,
    /// Much bigger, over its neighbours.
    Spotlight,
    /// Small hops.
    Hop,
    /// Swelling twice in a row, like a heart.
    Pulse,
    /// Slowly up and down.
    Float,
    /// From side to side.
    Sway,
    /// Trembling.
    Shake,
    /// Squashed and stretched on its lower edge.
    Jelly,
}

impl Motion {
    pub const ALL: [Motion; 9] = [
        Motion::Still,
        Motion::Grow,
        Motion::Spotlight,
        Motion::Hop,
        Motion::Pulse,
        Motion::Float,
        Motion::Sway,
        Motion::Shake,
        Motion::Jelly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Motion::Still => "없음",
            Motion::Grow => "살짝 커지기",
            Motion::Spotlight => "크게 강조",
            Motion::Hop => "통통 튀기",
            Motion::Pulse => "두근두근",
            Motion::Float => "둥실둥실",
            Motion::Sway => "좌우로 흔들",
            Motion::Shake => "부르르 떨기",
            Motion::Jelly => "말랑말랑",
        }
    }

    /// Goes on moving, rather than staying where it got to.
    pub fn is_animated(self) -> bool {
        !matches!(self, Motion::Still | Motion::Grow | Motion::Spotlight)
    }
}

/// Seconds a light takes to come on and to fade: quick enough for a short
/// word, and no flicker between words.
const LIGHT: (f32, f32) = (0.08, 0.35);
/// Likewise for the movement, which a short word barely sets off.
const MOTION: (f32, f32) = (0.45, 0.45);

/// How far on the light and the movement are, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Level {
    pub light: f32,
    pub motion: f32,
}

impl Level {
    /// Where they are `secs` later, while speaking or not.
    pub fn after(self, speaking: bool, secs: f32) -> Level {
        let fade = |level: f32, (up, down): (f32, f32)| match speaking {
            true => (level + secs / up).min(1.0),
            false => (level - secs / down).max(0.0),
        };
        Level {
            light: fade(self.light, LIGHT),
            motion: fade(self.motion, MOTION),
        }
    }

    pub fn is_off(self) -> bool {
        self == Level::default()
    }
}

/// A slot moved out of its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// Across and down.
    scale: (f32, f32),
    /// What it grows from, and how far it is moved then.
    about: (f32, f32),
    by: (f32, f32),
}

impl Pose {
    /// Of a slot taking up `whole`, `level` into `motion`, at `secs`. It
    /// stays on the canvas as far as it was.
    pub fn new(motion: Motion, whole: Rect, level: f32, secs: f32) -> Pose {
        let eased = level * level * (3.0 - 2.0 * level);
        // Once around every `every` seconds.
        let wave = |every: f32| (secs * TAU / every).sin();
        let big = |by: f32| (1.0 + by * eased, 1.0 + by * eased);
        let still = (1.0, 1.0);
        // How much bigger, and how far to the right and down, in shares of
        // its size.
        let (scale, (right, down)) = match motion {
            Motion::Still => (still, (0.0, 0.0)),
            Motion::Grow => (big(0.08), (0.0, 0.0)),
            Motion::Spotlight => (big(0.22), (0.0, 0.0)),
            Motion::Hop => (still, (0.0, -0.035 * (secs / 0.42 * PI).sin().abs())),
            Motion::Pulse => {
                let at = (secs / 0.95).fract();
                let beat = |from: f32| (1.0 - ((at - from) / 0.11).abs()).max(0.0);
                (big(0.075 * (beat(0.12) + 0.7 * beat(0.36))), (0.0, 0.0))
            }
            Motion::Float => (still, (0.0, -0.025 - 0.025 * wave(2.2))),
            Motion::Sway => (still, (0.032 * wave(0.9), 0.0)),
            Motion::Shake => (still, (0.008 * wave(0.11), 0.007 * wave(0.083))),
            Motion::Jelly => {
                let by = 0.055 * wave(0.55) * eased;
                // What it gets wider it gets lower; the lower edge stays.
                ((1.0 + by, 1.0 - by), (0.0, 0.5 * by))
            }
        };
        let (right, down) = match motion {
            // Eased already.
            Motion::Jelly => (right, down),
            _ => (right * eased, down * eased),
        };
        let mut pose = Pose {
            scale,
            about: (whole.x + whole.w / 2.0, whole.y + whole.h / 2.0),
            by: (right * whole.w, down * whole.h),
        };
        let now = pose.apply(whole);
        // Past the near edge, back in; past the far one likewise.
        let back = |near: f32, far: f32, was: (f32, f32), end: f32| {
            (was.0.min(0.0) - near).max(0.0) - (far - was.1.max(end)).max(0.0)
        };
        pose.by.0 += back(now.x, now.right(), (whole.x, whole.right()), CANVAS.0);
        pose.by.1 += back(now.y, now.bottom(), (whole.y, whole.bottom()), CANVAS.1);
        pose
    }

    pub fn apply(&self, r: Rect) -> Rect {
        let (sx, sy) = self.scale;
        Rect {
            x: self.about.0 + (r.x - self.about.0) * sx + self.by.0,
            y: self.about.1 + (r.y - self.about.1) * sy + self.by.1,
            w: r.w * sx,
            h: r.h * sy,
        }
    }

    /// How much bigger it is; bigger ones go over their neighbours.
    pub fn growth(&self) -> f32 {
        self.scale.0 * self.scale.1
    }
}

/// Whether a mark goes in the top left corner of `video`, as the name
/// (aligned by `align` in `name`) is in the top right one.
pub fn mark_left(align: (u8, u8), video: &Rect, name: &Rect) -> bool {
    let y = name.y + name.h / 2.0;
    align == (2, 0) && y > video.y && y < video.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: Rect = Rect {
        x: 100.0,
        y: 700.0,
        w: 300.0,
        h: 300.0,
    };

    #[test]
    fn lights_come_on_fast_and_fade_slowly() {
        let frame = 1.0 / 60.0;
        let (mut level, mut frames) = (Level::default(), 0);
        while level.light < 1.0 {
            (level, frames) = (level.after(true, frame), frames + 1);
        }
        assert!(frames <= 6, "{frames}");
        // By then it has hardly moved.
        assert!(level.motion < 0.25, "{level:?}");
        // A gap between words does not put it out.
        for _ in 0..9 {
            level = level.after(false, frame);
        }
        assert!(level.light > 0.5 && level.light < 1.0, "{level:?}");
        for _ in 0..30 {
            level = level.after(false, frame);
        }
        assert!(level.is_off());
    }

    #[test]
    fn a_speaker_grows_in_place() {
        let pose = Pose::new(Motion::Grow, SLOT, 1.0, 0.0);
        let r = pose.apply(SLOT);
        assert!((r.w - 324.0).abs() < 0.01 && (r.x - 88.0).abs() < 0.01);
        assert_eq!(Pose::new(Motion::Grow, SLOT, 0.0, 9.0).apply(SLOT), SLOT);
        assert_eq!(Pose::new(Motion::Still, SLOT, 1.0, 9.0).apply(SLOT), SLOT);
    }

    #[test]
    fn a_speaker_stays_on_the_canvas() {
        let corner = Rect {
            x: 1620.0,
            y: 0.0,
            ..SLOT
        };
        let r = Pose::new(Motion::Grow, corner, 1.0, 0.0).apply(corner);
        assert!((r.right() - 1920.0).abs() < 0.01 && r.y.abs() < 0.01);
        // No movement leaves it, or the place for long.
        for motion in Motion::ALL {
            for i in 0..200 {
                let pose = Pose::new(motion, corner, 1.0, i as f32 * 0.037);
                let r = pose.apply(corner);
                assert!(r.right() < 1920.02 && r.y > -0.02, "{motion:?} {r:?}");
                let r = Pose::new(motion, SLOT, 1.0, i as f32 * 0.037).apply(SLOT);
                let off = (r.x + r.w / 2.0 - 250.0).hypot(r.y + r.h / 2.0 - 850.0);
                assert!(off < 20.0, "{motion:?} {off}");
            }
        }
        // Halfway through a hop.
        let r = Pose::new(Motion::Hop, corner, 1.0, 0.21).apply(corner);
        assert!(r.y.abs() < 0.01);
        let r = Pose::new(Motion::Hop, SLOT, 1.0, 0.21).apply(SLOT);
        assert!((r.y - 689.5).abs() < 0.01);
    }

    #[test]
    fn styles_add_up_and_are_saved_by_name() {
        let two = LightStyles::from(vec![LightStyle::Dot, LightStyle::Glow]);
        assert_eq!(two.bits(), 1 | 1 << 11);
        let json = serde_json::to_string(&two).unwrap();
        assert_eq!(json, r#"["glow","dot"]"#);
        assert_eq!(serde_json::from_str::<LightStyles>(&json).unwrap(), two);
        assert!(two.is_animated());
        let one = two.toggled(LightStyle::Dot);
        assert_eq!(one, LightStyle::Glow.into());
        assert!(!one.is_animated() && one.toggled(LightStyle::Glow).is_empty());
        for (i, s) in LightStyle::ALL.into_iter().enumerate() {
            assert_eq!(LightStyles::from(s).bits(), 1 << i);
        }
    }

    #[test]
    fn marks_make_way_for_the_name() {
        assert!(mark_left((2, 0), &SLOT, &SLOT));
        assert!(!mark_left((0, 0), &SLOT, &SLOT));
        let above = Rect {
            y: 640.0,
            h: 40.0,
            ..SLOT
        };
        assert!(!mark_left((2, 0), &SLOT, &above));
    }
}
