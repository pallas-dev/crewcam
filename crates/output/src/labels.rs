//! Name labels: text with a soft outline in the opposite colour, drawn
//! once per name, size and colour with Direct2D/DirectWrite into a small texture the compositor reuses.

use crewcam_layout::{NameWeight, Rect};
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Factory, ID2D1SolidColorBrush,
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

/// How names look.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelStyle {
    /// Text colour, `0xRRGGBB`; the outline contrasts with it.
    pub color: u32,
    /// Font family; the default one when `None` or not installed.
    pub font: Option<String>,
    pub weight: NameWeight,
    /// Text size in canvas pixels.
    pub size: f32,
}

impl Default for LabelStyle {
    fn default() -> Self {
        Self {
            color: 0xFFFFFF,
            font: None,
            weight: NameWeight::default(),
            size: 24.0,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    color: u32,
    font: Option<String>,
    weight: NameWeight,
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

    /// `text` in `style`, cut with "…" past `max_width`; cached.
    pub fn get(
        &mut self,
        device: &ID3D11Device,
        text: &str,
        style: &LabelStyle,
        max_width: f32,
    ) -> Option<Label> {
        let key = Key {
            text: text.to_string(),
            color: style.color & 0xFF_FFFF,
            font: style.font.clone().filter(|f| self.installed(f)),
            weight: style.weight,
            size: style.size.round().max(1.0) as u32,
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
        let thicken = size * key.weight.thicken();
        let outline = (size * 0.07).max(1.5) + thicken;
        let pad = (outline * 2.0 + 2.0).ceil();
        unsafe {
            let family = key.font.as_deref().map(HSTRING::from);
            let format = self.dwrite.CreateTextFormat(
                family.as_ref().unwrap_or(&self.font),
                None,
                match key.weight {
                    NameWeight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
                    NameWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
                    NameWeight::Heavy => DWRITE_FONT_WEIGHT_BLACK,
                },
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
            let draw = |dx: f32, dy: f32, brush: &ID2D1SolidColorBrush| {
                target.DrawTextLayout(
                    Vector2 {
                        X: pad + dx,
                        Y: pad + dy,
                    },
                    &layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                )
            };
            for (dx, dy) in around(outline).into_iter().chain([(0.0, outline * 1.8)]) {
                draw(dx, dy, &shade);
            }
            if thicken > 0.0 {
                for (dx, dy) in around(thicken) {
                    draw(dx, dy, &fill);
                }
            }
            draw(0.0, 0.0, &fill);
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

/// Eight steps of `o` in every direction, for copies of the text around itself.
fn around(o: f32) -> [(f32, f32); 8] {
    let d = o * std::f32::consts::FRAC_1_SQRT_2;
    [
        (o, 0.0),
        (-o, 0.0),
        (0.0, o),
        (0.0, -o),
        (d, d),
        (-d, d),
        (d, -d),
        (-d, -d),
    ]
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

/// Top-left of a label's texture (`width`, `height`, `pad`) whose text sits in
/// `area` at column `col` and row `row` (0 start, 1 middle, 2 end).
pub fn place(area: Rect, (col, row): (u8, u8), (width, height, pad): (f32, f32, f32)) -> [f32; 2] {
    let along = |start: f32, len: f32, at: u8, size: f32| match at {
        0 => start,
        1 => start + (len - size) / 2.0,
        _ => start + len - size,
    };
    // Whole pixels keep the text sharp.
    [
        (along(area.x, area.w, col, width - 2.0 * pad) - pad).round(),
        (along(area.y, area.h, row, height - 2.0 * pad) - pad).round(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_aligned_by_their_text() {
        let area = Rect {
            x: 100.0,
            y: 200.0,
            w: 300.0,
            h: 100.0,
        };
        // 120×40 texture with a 4 px pad: 112×32 of text.
        let text = |align| {
            let [x, y] = place(area, align, (120.0, 40.0, 4.0));
            (x + 4.0, y + 4.0)
        };
        assert_eq!(text((0, 0)), (100.0, 200.0));
        assert_eq!(text((1, 1)), (194.0, 234.0));
        assert_eq!(text((2, 2)), (288.0, 268.0));
    }

    #[test]
    fn outline_contrasts_with_the_text() {
        assert!(luma(0xFFFFFF) > 0.45);
        assert!(luma(0xFFD43B) > 0.45);
        assert!(luma(0x000000) < 0.45);
        assert!(luma(0x3B2BFF) < 0.45);
    }
}
