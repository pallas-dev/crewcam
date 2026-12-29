//! Name labels: bold text with a soft outline in the opposite colour, drawn
//! once per name, size and colour with Direct2D/DirectWrite into a small texture the compositor reuses.

use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::core::{BOOL, HSTRING, Interface, w};
use windows_numerics::Vector2;

/// Fonts tried in order; DirectWrite falls back per character for anything
/// the chosen one lacks.
const FONTS: [&str; 4] = [
    "Pretendard",
    "Pretendard Variable",
    "Malgun Gothic",
    "Segoe UI",
];

/// A rendered label, premultiplied BGRA.
#[derive(Clone)]
pub struct Label {
    pub view: ID3D11ShaderResourceView,
    pub width: u32,
    pub height: u32,
    /// Transparent border around the text (room for the outline), in pixels.
    pub pad: f32,
}

/// How names look and where they go.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelStyle {
    /// Spot in a 3×3 grid over the slot: column 0 left, 1 middle, 2 right;
    /// row 0 top, 1 middle, 2 bottom.
    pub col: u8,
    pub row: u8,
    /// Just past the slot's nearest edge instead of inside it (the middle
    /// spot stays inside).
    pub outside: bool,
    /// Text colour, `0xRRGGBB`; the outline contrasts with it.
    pub color: u32,
    /// Font family; the default one when `None` or not installed.
    pub font: Option<String>,
    /// Text size relative to [`text_size`].
    pub scale: f32,
}

impl Default for LabelStyle {
    fn default() -> Self {
        Self {
            col: 0,
            row: 2,
            outside: false,
            color: 0xFFFFFF,
            font: None,
            scale: 1.0,
        }
    }
}

impl LabelStyle {
    /// Outside, for a spot that can be (not the middle one).
    fn is_outside(&self) -> bool {
        self.outside && (self.col, self.row) != (1, 1)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    color: u32,
    font: Option<String>,
    /// Font size and maximum text width, whole pixels.
    size: u32,
    max_width: u32,
}

pub struct Labels {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    fonts: Option<IDWriteFontCollection>,
    font: HSTRING,
    cache: HashMap<Key, Label>,
    used: Vec<Key>,
}

impl Labels {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dwrite.GetSystemFontCollection(&mut fonts, false)?;
            let font = fonts
                .as_ref()
                .and_then(|c| {
                    FONTS.into_iter().find(|name| {
                        let (mut ix, mut exists) = (0u32, BOOL(0));
                        c.FindFamilyName(&HSTRING::from(*name), &mut ix, &mut exists)
                            .is_ok()
                            && exists.as_bool()
                    })
                })
                .unwrap_or("Segoe UI");
            Ok(Self {
                d2d,
                dwrite,
                fonts,
                font: HSTRING::from(font),
                cache: HashMap::new(),
                used: Vec::new(),
            })
        }
    }

    /// `text` in `style`'s colour and font at `size` px, cut with "…" past `max_width`; cached.
    pub fn get(
        &mut self,
        device: &ID3D11Device,
        text: &str,
        style: &LabelStyle,
        size: f32,
        max_width: f32,
    ) -> Option<Label> {
        let key = Key {
            text: text.to_string(),
            color: style.color & 0xFF_FFFF,
            font: style.font.clone().filter(|f| self.installed(f)),
            size: size.round().max(1.0) as u32,
            max_width: max_width.round().max(1.0) as u32,
        };
        if !self.cache.contains_key(&key) {
            let label = self.render(device, &key).ok()?;
            self.cache.insert(key.clone(), label);
        }
        self.used.push(key.clone());
        self.cache.get(&key).cloned()
    }

    /// Whether the font family `name` is on the system.
    fn installed(&self, name: &str) -> bool {
        let Some(c) = &self.fonts else {
            return false;
        };
        let (mut ix, mut exists) = (0u32, BOOL(0));
        unsafe { c.FindFamilyName(&HSTRING::from(name), &mut ix, &mut exists) }.is_ok()
            && exists.as_bool()
    }

    /// Forgets labels not asked for since the last call.
    pub fn end_frame(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.cache.retain(|k, _| used.contains(k));
    }

    fn render(&self, device: &ID3D11Device, key: &Key) -> windows::core::Result<Label> {
        let size = key.size as f32;
        let outline = (size * 0.07).max(1.5);
        let pad = (outline * 2.0 + 2.0).ceil();
        unsafe {
            let family = key.font.as_deref().map(HSTRING::from);
            let format = self.dwrite.CreateTextFormat(
                family.as_ref().unwrap_or(&self.font),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("ko-KR"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let ellipsis = self.dwrite.CreateEllipsisTrimmingSign(&format)?;
            format.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                },
                &ellipsis,
            )?;
            let text: Vec<u16> = key.text.encode_utf16().collect();
            let layout =
                self.dwrite
                    .CreateTextLayout(&text, &format, key.max_width as f32, size * 2.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let width = ((m.left + m.width).min(key.max_width as f32).ceil() + 2.0 * pad) as u32;
            let height = (m.height.ceil() + 2.0 * pad) as u32;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: width.max(1),
                Height: height.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.ok_or_else(windows::core::Error::empty)?;
            let surface: IDXGISurface = texture.cast()?;
            let target = self.d2d.CreateDxgiSurfaceRenderTarget(
                &surface,
                &D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                },
            )?;
            // ClearType needs an opaque background; the label has none.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let color = |r, g, b, a| D2D1_COLOR_F { r, g, b, a };
            let [r, g, b] = rgb(key.color);
            let fill = color(r, g, b, 1.0);
            // Dark outline for light text, light for dark; light outlines need
            // more weight to read on bright video.
            let shade = if luma(key.color) > 0.45 {
                color(0.0, 0.0, 0.0, 0.32)
            } else {
                color(1.0, 1.0, 1.0, 0.5)
            };
            let shade = target.CreateSolidColorBrush(&shade, None)?;
            let fill = target.CreateSolidColorBrush(&fill, None)?;

            target.BeginDraw();
            target.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            // A soft outline from overlapping offset copies, a bit heavier below.
            let o = outline;
            let d = o * std::f32::consts::FRAC_1_SQRT_2;
            for (dx, dy) in [
                (o, 0.0),
                (-o, 0.0),
                (0.0, o),
                (0.0, -o),
                (d, d),
                (-d, d),
                (d, -d),
                (-d, -d),
                (0.0, o * 1.8),
            ] {
                target.DrawTextLayout(
                    Vector2 {
                        X: pad + dx,
                        Y: pad + dy,
                    },
                    &layout,
                    &shade,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            target.DrawTextLayout(
                Vector2 { X: pad, Y: pad },
                &layout,
                &fill,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            target.EndDraw(None, None)?;

            let mut view = None;
            device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
            Ok(Label {
                view: view.ok_or_else(windows::core::Error::empty)?,
                width,
                height,
                pad,
            })
        }
    }
}

/// Font size for a slot `slot_h` pixels tall.
pub fn text_size(slot_h: f32) -> f32 {
    (slot_h * 0.085).clamp(16.0, 40.0)
}

/// `0xRRGGBB` as 0..1 channels.
fn rgb(c: u32) -> [f32; 3] {
    [(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF].map(|v| v as f32 / 255.0)
}

/// Perceived brightness, 0..1.
pub fn luma(c: u32) -> f32 {
    let [r, g, b] = rgb(c);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Distance from the slot edge to the name inside it.
pub fn inset(slot_h: f32) -> f32 {
    (slot_h * 0.05).max(8.0)
}

/// Space between the slot and a name outside it.
pub fn gap(slot_h: f32) -> f32 {
    (slot_h * 0.03).max(6.0)
}

/// The box names inside the slot are aligned in: the slot less [`inset`], or
/// for a circle the square inscribed in it, less a little.
pub fn inner_box(slot: [f32; 4], circle: bool) -> [f32; 4] {
    let [x, y, w, h] = slot;
    if circle {
        let s = w.min(h) * std::f32::consts::FRAC_1_SQRT_2;
        let i = (h * 0.02).max(4.0);
        [
            x + (w - s) / 2.0 + i,
            y + (h - s) / 2.0 + i,
            s - 2.0 * i,
            s - 2.0 * i,
        ]
    } else {
        let i = inset(h);
        [x + i, y + i, (w - 2.0 * i).max(1.0), (h - 2.0 * i).max(1.0)]
    }
}

/// Where a label goes, as (x, y) of the label texture's top-left, and the
/// widest the text may be. `label` is the texture's width, height and pad.
///
/// Inside, the text is aligned in [`inner_box`] by column and row. Outside,
/// a top or bottom spot puts it above or below the slot (aligned to its
/// sides), a side spot beside it, vertically centred.
pub fn place(
    slot: [f32; 4],
    circle: bool,
    style: &LabelStyle,
    label: Option<(f32, f32, f32)>,
) -> ([f32; 2], f32) {
    let [x, y, w, h] = slot;
    let inner = inner_box(slot, circle);
    let outside = style.is_outside();
    let max_width = if outside { w } else { inner[2] };
    let Some((lw, lh, pad)) = label else {
        return ([x, y], max_width);
    };
    let (tw, th) = (lw - 2.0 * pad, lh - 2.0 * pad);
    let along = |start: f32, len: f32, at: u8, size: f32| match at {
        0 => start,
        1 => start + (len - size) / 2.0,
        _ => start + len - size,
    };
    let g = gap(h);
    let (tx, ty) = if !outside {
        (
            along(inner[0], inner[2], style.col, tw),
            along(inner[1], inner[3], style.row, th),
        )
    } else if style.row == 1 {
        let tx = if style.col == 0 {
            x - g - tw
        } else {
            x + w + g
        };
        (tx, y + (h - th) / 2.0)
    } else {
        let ty = if style.row == 0 {
            y - g - th
        } else {
            y + h + g
        };
        (along(x, w, style.col, tw), ty)
    };
    // Whole pixels keep the text sharp.
    ([(tx - pad).round(), (ty - pad).round()], max_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(col: u8, row: u8, outside: bool) -> LabelStyle {
        LabelStyle {
            col,
            row,
            outside,
            ..LabelStyle::default()
        }
    }

    const SLOT: [f32; 4] = [100.0, 200.0, 300.0, 300.0];
    /// 120×40 texture with a 4 px pad: 112×32 of text.
    const LABEL: Option<(f32, f32, f32)> = Some((120.0, 40.0, 4.0));

    #[test]
    fn default_labels_sit_bottom_left_inside_the_slot() {
        let ([lx, ly], max) = place(SLOT, false, &LabelStyle::default(), LABEL);
        assert!(max < 300.0);
        assert_eq!(lx + 4.0, 115.0, "text starts at the inset");
        assert_eq!(ly + 4.0 + 32.0, 485.0, "text ends at the inset");
    }

    #[test]
    fn inside_spots_cover_the_grid() {
        let text = |col, row| {
            let ([lx, ly], _) = place(SLOT, false, &at(col, row, false), LABEL);
            (lx + 4.0, ly + 4.0)
        };
        assert_eq!(text(0, 0), (115.0, 215.0));
        assert_eq!(text(1, 1), (194.0, 334.0));
        assert_eq!(text(2, 2), (100.0 + 300.0 - 15.0 - 112.0, 453.0));
        assert_eq!(text(2, 0), (273.0, 215.0));
    }

    #[test]
    fn outside_spots_sit_past_the_nearest_edge() {
        let text = |col, row| {
            let ([lx, ly], _) = place(SLOT, false, &at(col, row, true), LABEL);
            (lx + 4.0, ly + 4.0)
        };
        // Gap is 9 px for a 300 px slot.
        assert_eq!(
            text(0, 0),
            (100.0, 200.0 - 9.0 - 32.0),
            "above, left-aligned"
        );
        assert_eq!(text(1, 2), (194.0, 509.0), "below, centred");
        assert_eq!(text(0, 1), (100.0 - 9.0 - 112.0, 334.0), "left of it");
        assert_eq!(text(2, 1), (409.0, 334.0), "right of it");
        // The middle spot has no outside.
        assert_eq!(text(1, 1), (194.0, 334.0));
    }

    #[test]
    fn circle_labels_stay_inside_the_circle() {
        let slot = [0.0, 0.0, 300.0, 300.0];
        let bottom = at(1, 2, false);
        let ([lx, ly], max) = place(slot, true, &bottom, Some((100.0, 40.0, 4.0)));
        assert_eq!(lx, 100.0);
        assert!(max <= 212.0);
        let (cx, cy) = (lx + 50.0, ly + 36.0);
        assert!(((cx - 150.0).powi(2) + (cy - 150.0).powi(2)).sqrt() < 150.0);
    }

    #[test]
    fn outline_contrasts_with_the_text() {
        assert!(luma(0xFFFFFF) > 0.45);
        assert!(luma(0xFFD43B) > 0.45);
        assert!(luma(0x000000) < 0.45);
        assert!(luma(0x3B2BFF) < 0.45);
    }

    #[test]
    fn text_size_follows_the_slot_within_limits() {
        assert_eq!(text_size(100.0), 16.0);
        assert!((text_size(260.0) - 22.1).abs() < 0.01);
        assert_eq!(text_size(1000.0), 40.0);
    }
}
