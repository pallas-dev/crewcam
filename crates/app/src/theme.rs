//! Light and dark palettes. Colors are `0xRRGGBB` (or `0xRRGGBBAA` where noted).

use gpui::WindowAppearance;
use serde::{Deserialize, Serialize};

/// Korean-capable system font on Windows.
pub const FONT: &str = "Malgun Gothic";

/// What the user picked in the theme switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Follow the Windows light/dark setting.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub is_dark: bool,
    pub bg: u32,
    pub panel: u32,
    pub surface: u32,
    pub control: u32,
    pub input_bg: u32,
    pub border: u32,
    pub border_strong: u32,
    pub pill_border: u32,
    pub pill_text: u32,
    pub hover_border: u32,
    pub slot: u32,
    pub canvas: u32,
    pub silhouette: u32,
    pub preview_frame: u32,
    pub preview_frame_border: u32,
    pub avatar: u32,
    pub off_badge_bg: u32,
    /// RGBA.
    pub name_tag_bg: u32,
    pub text: u32,
    pub text_muted: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub live_bg: u32,
    pub live_fg: u32,
    pub warn: u32,
    pub error: u32,
    /// RGBA.
    pub selection: u32,
}

impl Theme {
    pub const DARK: Theme = Theme {
        is_dark: true,
        bg: 0x0E0F12,
        panel: 0x121418,
        surface: 0x16181D,
        control: 0x1B1E24,
        input_bg: 0x0E0F12,
        border: 0x262A31,
        border_strong: 0x3A404A,
        pill_border: 0x2E333B,
        pill_text: 0xC9CDD3,
        hover_border: 0x4A515C,
        slot: 0x1A1D23,
        canvas: 0x111317,
        silhouette: 0x2C323B,
        preview_frame: 0x0A0B0D,
        preview_frame_border: 0x1F2329,
        avatar: 0x252A31,
        off_badge_bg: 0x23262C,
        name_tag_bg: 0x0E0F12CC,
        text: 0xE8EAED,
        text_muted: 0x9AA0A6,
        accent: 0x3DDC97,
        on_accent: 0x0B1F16,
        live_bg: 0x3A1618,
        live_fg: 0xFF8A8B,
        warn: 0xFFB020,
        error: 0xFF8A8B,
        selection: 0x3DDC9740,
    };

    pub const LIGHT: Theme = Theme {
        is_dark: false,
        bg: 0xF4F5F7,
        panel: 0xFFFFFF,
        surface: 0xF7F8FA,
        control: 0xFFFFFF,
        input_bg: 0xFFFFFF,
        border: 0xE3E6EA,
        border_strong: 0xC3C9D1,
        pill_border: 0xD5DAE0,
        pill_text: 0x3A3F47,
        hover_border: 0xA9B0BA,
        slot: 0xE6E9ED,
        canvas: 0xD9DDE3,
        silhouette: 0xC2C8D0,
        preview_frame: 0xECEEF1,
        preview_frame_border: 0xDDE1E6,
        avatar: 0xE6E9ED,
        off_badge_bg: 0xECEEF1,
        name_tag_bg: 0xFFFFFFD9,
        text: 0x16181D,
        text_muted: 0x5C636D,
        accent: 0x15885A,
        on_accent: 0xFFFFFF,
        live_bg: 0xFDE7E7,
        live_fg: 0xB42318,
        warn: 0x9A5B00,
        error: 0xB42318,
        selection: 0x15885A33,
    };

    pub fn resolve(mode: ThemeMode, appearance: WindowAppearance) -> Theme {
        let dark = match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => {
                matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                )
            }
        };
        if dark { Theme::DARK } else { Theme::LIGHT }
    }
}
