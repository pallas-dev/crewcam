//! Icons and the logo, embedded in the binary and served to GPUI.
//!
//! The icons are crewcam's own, drawn on a 24px grid in the Toss style:
//! outlined, rounded ends, and colored by whatever uses them.

use gpui::{AssetSource, Pixels, SharedString, Svg, prelude::*, rgb, svg};
use std::borrow::Cow;

macro_rules! icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Icon {
            $($variant),*
        }

        impl Icon {
            pub fn path(self) -> &'static str {
                match self {
                    $(Icon::$variant => concat!("icons/", $file, ".svg")),*
                }
            }
        }

        const FILES: &[(&str, &[u8])] = &[
            $((
                concat!("icons/", $file, ".svg"),
                include_bytes!(concat!("../assets/icons/", $file, ".svg")),
            ),)*
            (LOGO, include_bytes!("../assets/logo.svg")),
        ];
    };
}

icons! {
    Alert => "alert",
    Broadcast => "broadcast",
    Check => "check",
    ChevronDown => "chevron-down",
    Close => "close",
    Eye => "eye",
    EyeOff => "eye-off",
    FaceScan => "face-scan",
    Frame => "frame",
    Help => "help",
    LayoutBottom => "layout-bottom",
    LayoutBottomColumn => "layout-bottom-column",
    LayoutBottomLeftColumn => "layout-bottom-left-column",
    LayoutBottomRightColumn => "layout-bottom-right-column",
    LayoutLeftRow => "layout-left-row",
    LayoutRightRow => "layout-right-row",
    LayoutTopColumn => "layout-top-column",
    LayoutTopLeftColumn => "layout-top-left-column",
    LayoutTopRightColumn => "layout-top-right-column",
    LayoutBottomLeft => "layout-bottom-left",
    LayoutBottomRight => "layout-bottom-right",
    LayoutGrid => "layout-grid",
    LayoutLeft => "layout-left",
    LayoutRight => "layout-right",
    LayoutTop => "layout-top",
    LayoutTopLeft => "layout-top-left",
    LayoutTopRight => "layout-top-right",
    Mic => "mic",
    Minus => "minus",
    Monitor => "monitor",
    Moon => "moon",
    More => "more",
    Pencil => "pencil",
    Play => "play",
    Plus => "plus",
    Refresh => "refresh",
    Search => "search",
    Sort => "sort",
    Stop => "stop",
    Sun => "sun",
    Text => "text",
    Trash => "trash",
    Users => "users",
}

/// Full-color app logo (use with `img`, not `svg`, to keep its colors).
pub const LOGO: &str = "logo.svg";

/// Everything above, for `Application::with_assets`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// An icon of `size` in `color` (`0xRRGGBB`).
pub fn icon(icon: Icon, size: Pixels, color: u32) -> Svg {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(rgb(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_asset_is_valid_svg() {
        for (path, data) in FILES {
            let text = std::str::from_utf8(data).unwrap_or_else(|_| panic!("{path}: not UTF-8"));
            assert!(text.trim_start().starts_with("<svg"), "{path}: not an SVG");
            assert!(text.trim_end().ends_with("</svg>"), "{path}: truncated");
        }
    }

    #[test]
    fn serves_icons_by_path() {
        let data = Assets.load(Icon::Plus.path()).unwrap();
        assert!(data.is_some());
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
        assert!(Assets.load(LOGO).unwrap().is_some());
    }
}
