//! Name labels: text, with an outline if the user wants one, drawn once per
//! name and style with Direct2D/DirectWrite into a small texture the
//! compositor reuses.

use crewcam_layout::{NameWeight, Rect, letter_line, letters};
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
    /// Around the text: room for its outline, in pixels.
    pub pad: f32,
}

/// How names look.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelStyle {
    /// Text colour, `0xRRGGBB`.
    pub color: u32,
    /// Colour of the outline, if any.
    pub outline: Option<u32>,
    /// Font family; the default one when `None` or not installed.
    pub font: Option<String>,
    pub weight: NameWeight,
    /// Text size in canvas pixels.
    pub size: f32,
    /// One letter under another.
    pub vertical: bool,
}

impl LabelStyle {
    /// How much of `area` text may take along the way it is written.
    pub fn room(&self, area: &Rect) -> f32 {
        if self.vertical { area.h } else { area.w }
    }
}

impl Default for LabelStyle {
    fn default() -> Self {
        Self {
            color: 0xFFFFFF,
            outline: None,
            font: None,
            weight: NameWeight::default(),
            size: 24.0,
            vertical: false,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    color: u32,
    outline: Option<u32>,
    font: Option<String>,
    weight: NameWeight,
    /// Font size in sixteenths of a pixel, and the room there is in pixels.
    size: u32,
    room: u32,
    vertical: bool,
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

    /// `text` in `style`, at most `room` long (longer names are
    /// cut with "…"); cached.
    pub fn get(
        &mut self,
        device: &ID3D11Device,
        text: &str,
        style: &LabelStyle,
        room: f32,
    ) -> Option<Label> {
        let key = Key {
            text: text.to_string(),
            color: style.color & 0xFF_FFFF,
            outline: style.outline.map(|c| c & 0xFF_FFFF),
            font: style.font.clone().filter(|f| self.installed(f)),
            weight: style.weight,
            size: (style.size * 16.0).round().max(16.0) as u32,
            room: room.round().max(1.0) as u32,
            vertical: style.vertical,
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
        let size = key.size as f32 / 16.0;
        let outline = key.outline.map(|color| (color, (size * 0.07).max(1.5)));
        let most = key.room as f32;
        // The text is trimmed to `most` across and `tall` down.
        let (text, most, tall) = match key.vertical {
            true => (
                downwards(&key.text, most, size),
                size * 2.0,
                most + size * 2.0,
            ),
            false => (key.text.clone(), most, size * 2.0),
        };
        unsafe {
            let family = key.font.as_deref().map(HSTRING::from);
            let format = self.dwrite.CreateTextFormat(
                family.as_ref().unwrap_or(&self.font),
                None,
                match key.weight {
                    NameWeight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
                    NameWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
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
            if key.vertical {
                let line = letter_line(size);
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, line, line * 0.82)?;
            }
            let text: Vec<u16> = text.encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(&text, &format, most, tall)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let text_w = m.width.min(most).ceil();
            let pad = (outline.map_or(0.0, |(_, o)| o * 2.0) + 2.0).ceil();
            let width = (text_w + 2.0 * pad) as u32;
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
            let fill = target.CreateSolidColorBrush(&fill, None)?;

            target.BeginDraw();
            target.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            let draw = |dx: f32, dy: f32, brush: &ID2D1SolidColorBrush| {
                target.DrawTextLayout(
                    Vector2 {
                        X: pad - m.left + dx,
                        Y: pad + dy,
                    },
                    &layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                )
            };
            if let Some((c, o)) = outline {
                // Copies of the text around it, a bit heavier below.
                let [r, g, b] = rgb(c);
                let shade = target.CreateSolidColorBrush(&color(r, g, b, 0.9), None)?;
                for (dx, dy) in around(o).into_iter().chain([(0.0, o * 1.8)]) {
                    draw(dx, dy, &shade);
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

/// `text` with each letter on a line of its own, as many as `room` has for
/// letters of `size`.
fn downwards(text: &str, room: f32, size: f32) -> String {
    let mut lines = letters(text);
    let most = ((room / letter_line(size) + 0.05) as usize).max(1);
    if lines.len() > most {
        lines.truncate(most - 1);
        lines.push("⋮");
    }
    lines.join("\n")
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
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    #[test]
    fn letters_go_under_each_other() {
        assert_eq!(downwards("가나다", 63.0, 20.0), "가\n나\n다");
        assert_eq!(downwards("가나다", 50.0, 20.0), "가\n⋮");
    }

    /// The rows of `label` with any ink, as shares of its height.
    fn inked(device: &ID3D11Device, label: &Label) -> Vec<f32> {
        unsafe {
            let texture: ID3D11Texture2D = label.view.GetResource().unwrap().cast().unwrap();
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut copy))
                .unwrap();
            let copy = copy.unwrap();
            let ctx = device.GetImmediateContext().unwrap();
            ctx.CopyResource(&copy, &texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .unwrap();
            (0..desc.Height)
                .filter(|y| {
                    let row = (map.pData as *const u8).add((y * map.RowPitch) as usize);
                    let row = std::slice::from_raw_parts(row, desc.Width as usize * 4);
                    row.chunks(4).any(|p| p[3] > 128)
                })
                .map(|y| y as f32 / desc.Height as f32)
                .collect()
        }
    }

    #[test]
    fn every_letter_of_a_vertical_name_is_drawn() {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .unwrap();
        }
        let device = device.unwrap();
        let mut labels = Labels::new().unwrap();
        let style = LabelStyle {
            size: 28.0,
            vertical: true,
            ..LabelStyle::default()
        };
        let label = labels.get(&device, "HHHHHH", &style, 300.0).unwrap();
        assert!(label.height > 5 * 28 && label.width < 2 * 28);
        let rows = inked(&device, &label);
        for i in 0..6 {
            let (from, to) = (i as f32 / 6.0, (i + 1) as f32 / 6.0);
            assert!(rows.iter().any(|&y| y >= from && y < to), "letter {i}");
        }
    }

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
}
