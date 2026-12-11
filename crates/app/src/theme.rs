//! Light and dark palettes, following the Toss design system (Toss Blue
//! primary, gray scale, 8–16px corners, soft elevation instead of borders).
//! Colors are `0xRRGGBB` (or `0xRRGGBBAA` where noted).

use gpui::{App, BoxShadow, WindowAppearance, hsla, px};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Preferred UI fonts, best first. Toss Product Sans is not freely
/// available, so the nearest Korean sans-serifs stand in.
const FONTS: [&str; 3] = ["Pretendard", "Noto Sans KR", "Malgun Gothic"];

static FONT: OnceLock<&'static str> = OnceLock::new();

/// Picks the UI font among the installed ones. Call once at startup.
pub fn init_font(cx: &App) {
    let installed = cx.text_system().all_font_names();
    let pick = FONTS
        .into_iter()
        .find(|f| installed.iter().any(|i| i == f))
        .unwrap_or(FONTS[FONTS.len() - 1]);
    let _ = FONT.set(pick);
}

/// The UI font family.
pub fn font() -> &'static str {
    FONT.get().copied().unwrap_or(FONTS[FONTS.len() - 1])
}

/// Type scale (Toss: body 15–16px, caption 13–14px, never below 12px).
pub mod size {
    use gpui::{Pixels, px};
    pub fn title() -> Pixels {
        px(20.0)
    }
    pub fn heading() -> Pixels {
        px(16.0)
    }
    pub fn body() -> Pixels {
        px(14.0)
    }
    pub fn caption() -> Pixels {
        px(13.0)
    }
    pub fn tiny() -> Pixels {
        px(12.0)
    }
}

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
    /// Window background behind the cards.
    pub bg: u32,
    /// Cards, top bar.
    pub surface: u32,
    /// Raised things on a fill (selected segment, drag ghost).
    pub elevated: u32,
    /// Gray fill of inputs, chips and secondary buttons.
    pub fill: u32,
    pub fill_hover: u32,
    pub border: u32,
    pub text: u32,
    /// Secondary button / chip text.
    pub text_sub: u32,
    pub text_muted: u32,
    pub text_faint: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub on_accent: u32,
    /// Tinted background of selected chips and rows.
    pub accent_weak: u32,
    pub accent_weak_text: u32,
    /// Preview area around the canvas.
    pub preview_frame: u32,
    /// The (transparent) output canvas.
    pub canvas: u32,
    pub slot: u32,
    pub silhouette: u32,
    /// RGBA.
    pub name_tag_bg: u32,
    pub live_bg: u32,
    pub live_fg: u32,
    pub warn: u32,
    pub error: u32,
    pub error_bg: u32,
    /// RGBA.
    pub selection: u32,
}

impl Theme {
    pub const LIGHT: Theme = Theme {
        is_dark: false,
        bg: 0xF9FAFB,           // Gray 50
        surface: 0xFFFFFF,      // White
        elevated: 0xFFFFFF,     // White
        fill: 0xF2F4F6,         // Gray 100
        fill_hover: 0xE5E8EB,   // Gray 200
        border: 0xE5E8EB,       // Gray 200
        text: 0x191F28,         // Gray 900
        text_sub: 0x333D4B,     // Gray 800
        text_muted: 0x6B7684,   // Gray 600
        text_faint: 0x8B95A1,   // Gray 500
        accent: 0x3182F6,       // Blue 500
        accent_hover: 0x1B64DA, // Blue 600
        on_accent: 0xFFFFFF,
        accent_weak: 0xE8F3FF,
        accent_weak_text: 0x1B64DA, // Blue 600
        preview_frame: 0xF2F4F6,    // Gray 100
        canvas: 0xE5E8EB,           // Gray 200
        slot: 0xD1D6DB,             // Gray 300
        silhouette: 0xB0B8C1,       // Gray 400
        name_tag_bg: 0xFFFFFFE6,
        live_bg: 0xE3F7EE,
        live_fg: 0x029359, // Green Dark
        warn: 0xFE9800,    // Orange
        error: 0xF04452,   // Red
        error_bg: 0xFEECEE,
        selection: 0x3182F633,
    };

    pub const DARK: Theme = Theme {
        is_dark: true,
        bg: 0x0D0D0F,
        surface: 0x17171C,
        elevated: 0x2C2C35,
        fill: 0x202027,
        fill_hover: 0x2C2C35,
        border: 0x2C2C35,
        text: 0xECECEF,
        text_sub: 0xC9C9D1,
        text_muted: 0x9A9AA6,
        text_faint: 0x6B6B78,
        accent: 0x4A9DFF,
        accent_hover: 0x6FB1FF,
        on_accent: 0xFFFFFF,
        accent_weak: 0x1A2C48,
        accent_weak_text: 0x8CC2FF,
        preview_frame: 0x0D0D0F,
        canvas: 0x202027,
        slot: 0x2C2C35,
        silhouette: 0x45454B,
        name_tag_bg: 0x17171CE6,
        live_bg: 0x0F3326,
        live_fg: 0x3FD69A,
        warn: 0xFE9800,
        error: 0xFF6B76,
        error_bg: 0x3A1A1E,
        selection: 0x4A9DFF40,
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

    /// Card elevation (Toss level 2: `0 2px 8px rgba(0,0,0,.08)`). Dark mode
    /// uses a border instead, since shadows vanish on dark backgrounds.
    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            Vec::new()
        } else {
            vec![BoxShadow::new(px(0.0), px(2.0), hsla(0.0, 0.0, 0.0, 0.08)).blur_radius(px(8.0))]
        }
    }

    /// Small lift for a selected segment (Toss level 1).
    pub fn raised_shadow(&self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark { 0.3 } else { 0.06 };
        vec![BoxShadow::new(px(0.0), px(1.0), hsla(0.0, 0.0, 0.0, alpha)).blur_radius(px(3.0))]
    }
}
