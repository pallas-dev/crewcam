//! Colour maths for the name colour picker.

/// Hue, saturation and value, each 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsv {
    pub h: f32,
    pub s: f32,
    pub v: f32,
}

impl Hsv {
    /// From `0xRRGGBB`. Greys have no hue and black no saturation either:
    /// those are taken from `like`, so the picker's handles stay put.
    pub fn from_rgb(color: u32, like: Hsv) -> Self {
        let [r, g, b] = [16, 8, 0].map(|s| ((color >> s) & 0xFF) as f32 / 255.0);
        let max = r.max(g).max(b);
        let d = max - r.min(g).min(b);
        if max == 0.0 {
            return Hsv { v: 0.0, ..like };
        }
        if d == 0.0 {
            return Hsv {
                h: like.h,
                s: 0.0,
                v: max,
            };
        }
        let h = if max == r {
            (g - b) / d
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        Hsv {
            h: (h / 6.0).rem_euclid(1.0),
            s: d / max,
            v: max,
        }
    }

    pub fn to_rgb(self) -> u32 {
        let h = self.h.rem_euclid(1.0) * 6.0;
        [5.0, 3.0, 1.0].into_iter().fold(0, |out, n: f32| {
            let k = (n + h) % 6.0;
            let c = self.v - self.v * self.s * k.min(4.0 - k).clamp(0.0, 1.0);
            out << 8 | (c * 255.0).round() as u32
        })
    }
}

/// `#RRGGBB`, `RRGGBB` or `#RGB` as typed.
pub fn parse_hex(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(v),
        3 => Some(
            [8, 4, 0]
                .iter()
                .fold(0, |out, s| (out << 8) | ((v >> s & 0xF) * 0x11)),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Hsv = Hsv {
        h: 0.3,
        s: 0.6,
        v: 1.0,
    };

    #[test]
    fn colours_survive_the_round_trip() {
        for c in [
            0xFFFFFF, 0x000000, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFD43B, 0xFF8FC7, 0x123456,
            0x808080,
        ] {
            assert_eq!(Hsv::from_rgb(c, START).to_rgb(), c, "{c:06X}");
        }
    }

    #[test]
    fn greys_keep_the_hue_of_before() {
        assert_eq!(Hsv::from_rgb(0x808080, START).h, 0.3);
        let black = Hsv::from_rgb(0, START);
        assert_eq!((black.h, black.s, black.v), (0.3, 0.6, 0.0));
    }

    #[test]
    fn typed_colours() {
        assert_eq!(parse_hex(" #ff8fc7 "), Some(0xFF8FC7));
        assert_eq!(parse_hex("FFD43B"), Some(0xFFD43B));
        assert_eq!(parse_hex("#f80"), Some(0xFF8800));
        assert_eq!(parse_hex("pink"), None);
        assert_eq!(parse_hex("#ff"), None);
        assert_eq!(parse_hex("+12345"), None);
    }
}
