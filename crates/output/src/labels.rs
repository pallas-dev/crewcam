//! Name labels: white bold text with a dark outline, drawn once per name and
//! size with Direct2D/DirectWrite into a small texture the compositor reuses.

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

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    /// Font size and maximum text width, whole pixels.
    size: u32,
    max_width: u32,
}

pub struct Labels {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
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
                font: HSTRING::from(font),
                cache: HashMap::new(),
                used: Vec::new(),
            })
        }
    }

    /// `text` at `size` px, cut with "…" past `max_width`; cached.
    pub fn get(
        &mut self,
        device: &ID3D11Device,
        text: &str,
        size: f32,
        max_width: f32,
    ) -> Option<Label> {
        let key = Key {
            text: text.to_string(),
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
            let format = self.dwrite.CreateTextFormat(
                &self.font,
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
            let shade = target.CreateSolidColorBrush(&color(0.0, 0.0, 0.0, 0.32), None)?;
            let white = target.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?;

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
                &white,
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

/// Where a label goes in a slot, as (x, y) of the label texture's top-left and
/// the widest the text may be. Rectangles get it bottom-left; circles centred
/// low inside the circle.
pub fn place(slot: [f32; 4], circle: bool, label: Option<(f32, f32, f32)>) -> ([f32; 2], f32) {
    let [x, y, w, h] = slot;
    let inset = (h * 0.05).max(8.0);
    let max_width = if circle { w * 0.7 } else { w - 2.0 * inset };
    let Some((lw, lh, pad)) = label else {
        return ([x, y], max_width);
    };
    let text_h = lh - 2.0 * pad;
    let pos = if circle {
        [x + (w - lw) / 2.0, y + h * 0.88 - text_h - pad]
    } else {
        [x + inset - pad, y + h - inset - text_h - pad]
    };
    // Whole pixels keep the text sharp.
    ([pos[0].round(), pos[1].round()], max_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_labels_sit_bottom_left_inside_the_slot() {
        let slot = [100.0, 200.0, 300.0, 300.0];
        let ([lx, ly], max) = place(slot, false, Some((120.0, 40.0, 4.0)));
        assert!(max < 300.0);
        assert!(lx + 4.0 >= 100.0 && lx < 130.0);
        assert!(ly + 40.0 - 4.0 <= 500.0, "text bottom inside the slot");
        assert!(ly > 400.0, "near the bottom");
    }

    #[test]
    fn circle_labels_are_centred_and_narrower() {
        let slot = [0.0, 0.0, 300.0, 300.0];
        let ([lx, _], max) = place(slot, true, Some((100.0, 40.0, 4.0)));
        assert_eq!(lx, 100.0);
        assert!(max <= 210.0);
    }

    #[test]
    fn text_size_follows_the_slot_within_limits() {
        assert_eq!(text_size(100.0), 16.0);
        assert!((text_size(260.0) - 22.1).abs() < 0.01);
        assert_eq!(text_size(1000.0), 40.0);
    }
}
