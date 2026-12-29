//! GPU compositor: draws each source's crop into its slot on a transparent
//! BGRA canvas. Sources stay NV12 on the GPU; the pixel shader converts
//! BT.709 limited-range YUV to RGB, enlarges crops with Catmull-Rom bicubic
//! and box-filters shrunk ones so they stay smooth. An optional frame picture
//! is laid over each slot (and the strip for its name) in the same pass,
//! hiding the video outside its border, then names are blended on top.

use crate::labels::{self, Labels};
use crate::{Frame, Layout, Mask};
use crewcam_decode::{GpuFrame, Nv12};
use crewcam_layout::Rect;
use thiserror::Error;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM,
    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::PCSTR;

#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("셰이더 컴파일 실패: {0}")]
    Shader(String),
    #[error("GPU 리소스: {0}")]
    Resource(String),
}

fn res(e: windows::core::Error) -> CompositorError {
    CompositorError::Resource(e.to_string())
}

const SHADER: &str = r#"
cbuffer Slot : register(b0) {
    float4 dst; // x0, y0, x1, y1 in clip space
    float4 src; // u0, v0, u1, v1
    float4 params; // x: 1 for a circle, yz: video size in pixels, w: 1 for solid black
    float4 extra; // x: sharpening, 0 (off) to 1; y: 1 to lay the frame over; z: 1 to mask by it
    float4 video; // x0, y0, x1, y1 of the video within dst, 0 to 1
    float4 cut; // x: 0 none, 1 across the width, 2 the height; y: in the picture, z: in dst
};
struct VOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; float2 local : TEXCOORD1; };
VOut vs(uint id : SV_VertexID) {
    float2 t = float2(id & 1, id >> 1);
    VOut o;
    o.pos = float4(lerp(dst.x, dst.z, t.x), lerp(dst.y, dst.w, t.y), 0, 1);
    o.uv = lerp(src.xy, src.zw, t);
    o.local = t;
    return o;
}
Texture2D<float> texY : register(t0);
Texture2D<float2> texUV : register(t1);
Texture2D<float4> texLabel : register(t2);
// Premultiplied, with mipmaps so thin lines survive being shrunk.
Texture2D<float4> texFrame : register(t3);
// Where the video may show under the frame.
Texture2D<float> texMask : register(t4);
SamplerState samp : register(s0);
float3 to_rgb(float y, float2 c) {
    y = (y - 16.0 / 255.0) * (255.0 / 219.0);
    c = (c - 128.0 / 255.0) * (255.0 / 224.0);
    return saturate(float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x));
}
// Catmull-Rom bicubic in nine bilinear taps (the 4x4 kernel folded so the
// middle two taps per axis share one bilinear fetch). Sharper than bilinear
// when a small part of the frame is enlarged to fill a slot.
struct Taps { float2 p0, p12, p3, w0, w12, w3; };
Taps catmull(float2 uv, float2 size) {
    float2 s = uv * size;
    float2 p1 = floor(s - 0.5) + 0.5;
    float2 f = s - p1;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);
    Taps t;
    t.w0 = w0;
    t.w12 = w1 + w2;
    t.w3 = w3;
    t.p0 = (p1 - 1.0) / size;
    t.p12 = (p1 + w2 / t.w12) / size;
    t.p3 = (p1 + 2.0) / size;
    return t;
}
float bicubic_y(float2 uv, float2 size) {
    Taps t = catmull(uv, size);
    float r = 0;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p0.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p0.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p0.y), 0) * t.w3.x) * t.w0.y;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p12.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p12.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p12.y), 0) * t.w3.x) * t.w12.y;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p3.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p3.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p3.y), 0) * t.w3.x) * t.w3.y;
    return r;
}
float2 bicubic_uv(float2 uv, float2 size) {
    Taps t = catmull(uv, size);
    float2 r = 0;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p0.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p0.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p0.y), 0) * t.w3.x) * t.w0.y;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p12.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p12.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p12.y), 0) * t.w3.x) * t.w12.y;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p3.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p3.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p3.y), 0) * t.w3.x) * t.w3.y;
    return r;
}
float4 ps(VOut i) : SV_Target {
    float w, h;
    texY.GetDimensions(w, h);
    float2 size = float2(w, h);
    // Source texels per output pixel along each axis.
    float2 dx = ddx(i.uv), dy = ddy(i.uv);
    float2 step = float2(length(dx * size), length(dy * size));
    float y;
    float2 chroma;
    if (max(step.x, step.y) <= 1.0) {
        // Enlarging (or 1:1): bicubic.
        y = bicubic_y(i.uv, size);
        chroma = bicubic_uv(i.uv, size * 0.5);
    } else {
        // Shrinking: average an n x n grid over the pixel's footprint, so
        // large crops in small slots do not shimmer.
        int n = (int)clamp(ceil(max(step.x, step.y)), 2.0, 6.0);
        y = 0;
        chroma = 0;
        [loop] for (int a = 0; a < n; a++) {
            [loop] for (int b = 0; b < n; b++) {
                float2 o = (float2(a, b) + 0.5) / n - 0.5;
                float2 p = i.uv + dx * o.x + dy * o.y;
                y += texY.SampleLevel(samp, p, 0);
                chroma += texUV.SampleLevel(samp, p, 0);
            }
        }
        y /= n * n;
        chroma /= n * n;
    }
    if (extra.x > 0.0) {
        // Contrast-adaptive sharpening (after AMD's CAS) on luma, one source
        // texel (or one output pixel when shrinking) out: strong where the
        // picture is flat and soft, gentle on edges that are already crisp,
        // so it does not ring.
        float2 ex = float2(max(1.0, step.x) / size.x, 0);
        float2 ey = float2(0, max(1.0, step.y) / size.y);
        float l = texY.SampleLevel(samp, i.uv - ex, 0);
        float r = texY.SampleLevel(samp, i.uv + ex, 0);
        float u = texY.SampleLevel(samp, i.uv - ey, 0);
        float d = texY.SampleLevel(samp, i.uv + ey, 0);
        float mn = min(y, min(min(l, r), min(u, d)));
        float mx = max(y, max(max(l, r), max(u, d)));
        float amp = sqrt(saturate(min(mn, 1.0 - mx) / max(mx, 1e-4)));
        float k = -amp / lerp(8.0, 5.0, saturate(extra.x));
        y = saturate((y + k * (l + r + u + d)) / (1.0 + 4.0 * k));
    }
    float3 c = to_rgb(y, chroma);
    // Position within the video, 0 to 1.
    float2 v = (i.local - video.xy) / (video.zw - video.xy);
    float alpha = 1.0;
    if (params.x > 0.5) {
        // Anti-aliased circle inscribed in the video.
        float2 p = (v - 0.5) * params.yz;
        alpha = saturate(min(params.y, params.z) * 0.5 - length(p) + 0.5);
    } else if (cut.x < 0.5) {
        // Nothing in the strip for the name. (With a name plate the video
        // runs on under its edge, so no gap shows; the mask ends it there.)
        alpha = all(v >= 0.0) && all(v <= 1.0) ? 1.0 : 0.0;
    }
    if (params.w > 0.5) c = float3(0, 0, 0);
    if (extra.y > 0.5) {
        // The parts on either side of the cut are stretched separately.
        float2 t = i.local, scale = 1.0;
        if (cut.x > 0.5) {
            float2 pick = cut.x < 1.5 ? float2(1, 0) : float2(0, 1);
            float at = dot(t, pick);
            float before = cut.y / cut.z, after = (1.0 - cut.y) / (1.0 - cut.z);
            float to = at < cut.z ? at * before : cut.y + (at - cut.z) * after;
            t = lerp(t, to, pick);
            scale = lerp(1.0, at < cut.z ? before : after, pick);
        }
        float2 tx = ddx(i.local) * scale, ty = ddy(i.local) * scale;
        if (extra.z > 0.5) alpha *= texMask.SampleGrad(samp, t, tx, ty);
        // The frame over the video, not cut to the circle: it may reach into
        // the corners.
        float4 f = texFrame.SampleGrad(samp, t, tx, ty);
        float a = f.a + alpha * (1.0 - f.a);
        c = (f.rgb + c * alpha * (1.0 - f.a)) / max(a, 1e-4);
        alpha = a;
    }
    clip(alpha - 0.001);
    // Straight (not premultiplied) alpha, as OBS blends by default.
    return float4(c, alpha);
}
float4 ps_label(VOut i) : SV_Target {
    float4 c = texLabel.Sample(samp, i.uv);
    clip(c.a - 0.002);
    // Direct2D drew it premultiplied; blending wants it straight.
    return float4(c.rgb / c.a, c.a);
}
"#;

fn compile(entry: &str, target: &str) -> Result<ID3DBlob, CompositorError> {
    let entry = std::ffi::CString::new(entry).expect("ascii");
    let target = std::ffi::CString::new(target).expect("ascii");
    let (mut code, mut errors) = (None, None);
    let r = unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(target.as_ptr().cast()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b: ID3DBlob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_else(|| e.to_string());
        return Err(CompositorError::Shader(msg));
    }
    code.ok_or_else(|| CompositorError::Shader("빈 결과".into()))
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) }
}

/// One source's latest frame, NV12 on the GPU, with views on both planes.
#[derive(Clone)]
pub struct SourceTexture {
    texture: ID3D11Texture2D,
    pub y: ID3D11ShaderResourceView,
    pub uv: ID3D11ShaderResourceView,
    pub width: u32,
    pub height: u32,
}

// SAFETY: D3D11 resources are free-threaded; the context they are used with
// is protected by ID3D11Multithread.
unsafe impl Send for SourceTexture {}

impl SourceTexture {
    /// `width`/`height` are rounded down to even (NV12 requirement).
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, CompositorError> {
        let (width, height) = (width.max(2) & !1, height.max(2) & !1);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(res)?;
        let texture = texture.ok_or_else(|| CompositorError::Resource("NV12 텍스처".into()))?;
        // In D3D11 the view format picks the plane: R8 = luma, R8G8 = chroma.
        let view = |format| -> Result<ID3D11ShaderResourceView, CompositorError> {
            let d = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut v = None;
            unsafe { device.CreateShaderResourceView(&texture, Some(&d), Some(&mut v)) }
                .map_err(res)?;
            v.ok_or_else(|| CompositorError::Resource("SRV".into()))
        };
        Ok(Self {
            y: view(DXGI_FORMAT_R8_UNORM)?,
            uv: view(DXGI_FORMAT_R8G8_UNORM)?,
            texture,
            width,
            height,
        })
    }

    /// GPU copy of a decoded frame (must be called before the decoder reuses it).
    pub fn copy_from(&self, ctx: &ID3D11DeviceContext, frame: &GpuFrame<'_>) {
        let b = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: self.width.min(frame.width & !1),
            bottom: self.height.min(frame.height & !1),
            back: 1,
        };
        unsafe {
            ctx.CopySubresourceRegion(
                &self.texture,
                0,
                0,
                0,
                0,
                frame.texture,
                frame.subresource,
                Some(&b),
            );
        }
    }

    /// Upload of a CPU frame (software decoding).
    pub fn upload(&self, ctx: &ID3D11DeviceContext, src: &Nv12<'_>) {
        let (w, h) = (self.width as usize, self.height as usize);
        // Tightly packed Y plane followed by the UV plane, as UpdateSubresource
        // expects for planar formats.
        let mut packed = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            let s = y * src.pitch;
            if let Some(row) = src.data.get(s..s + w) {
                packed[y * w..(y + 1) * w].copy_from_slice(row);
            }
        }
        for y in 0..h / 2 {
            let s = src.uv_offset + y * src.pitch;
            if let Some(row) = src.data.get(s..s + w) {
                let d = w * h + y * w;
                packed[d..d + w].copy_from_slice(row);
            }
        }
        unsafe {
            ctx.UpdateSubresource(&self.texture, 0, None, packed.as_ptr().cast(), w as u32, 0);
        }
    }
}

/// Uploads `frame` premultiplied, so its mipmaps and filtering don't pick up
/// the colour of see-through pixels.
fn upload_frame(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    frame: &Frame,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let premultiplied: Vec<u8> = frame
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            [m(p[0]), m(p[1]), m(p[2]), p[3]]
        })
        .collect();
    let size = (frame.width(), frame.height());
    upload(
        device,
        ctx,
        size,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        4,
        &premultiplied,
    )
}

fn upload_mask(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    mask: &Mask,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let size = (mask.width, mask.height);
    upload(device, ctx, size, DXGI_FORMAT_R8_UNORM, 1, &mask.data)
}

/// A texture of `data` (`bytes` per pixel) with its mipmaps filled in.
fn upload(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    (w, h): (u32, u32),
    format: DXGI_FORMAT,
    bytes: u32,
    data: &[u8],
) -> windows::core::Result<ID3D11ShaderResourceView> {
    debug_assert_eq!(data.len(), (w * h * bytes) as usize);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 0,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
    };
    unsafe {
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.ok_or_else(windows::core::Error::empty)?;
        ctx.UpdateSubresource(&texture, 0, None, data.as_ptr().cast(), w * bytes, 0);
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        let view = view.ok_or_else(windows::core::Error::empty)?;
        ctx.GenerateMips(&view);
        Ok(view)
    }
}

/// One slot to draw.
pub struct Draw {
    /// Canvas pixels: the video, what the frame covers (at least the video),
    /// and where the name is aligned.
    pub video: Rect,
    pub frame: Rect,
    pub name: Rect,
    /// Source crop, normalized: x, y, w, h.
    pub crop: [f32; 4],
    /// Cut the video to the circle inscribed in it.
    pub circle: bool,
    /// Name shown on the slot.
    pub label: Option<String>,
    /// The frame to crop; `None` fills the slot with black.
    pub source: Option<SourceTexture>,
    /// Contrast-adaptive sharpening, 0 (off) to 1.
    pub sharpen: f32,
}

#[repr(C)]
struct SlotConstants {
    dst: [f32; 4],
    src: [f32; 4],
    params: [f32; 4],
    extra: [f32; 4],
    video: [f32; 4],
    cut: [f32; 4],
}

/// A frame as textures: the picture, and its mask if it has one.
#[derive(Clone)]
struct FrameViews {
    picture: ID3D11ShaderResourceView,
    mask: Option<ID3D11ShaderResourceView>,
}

struct Target {
    texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

pub struct Compositor {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    label_ps: ID3D11PixelShader,
    /// Alpha blending, for labels over the video.
    blend: ID3D11BlendState,
    /// `None` when Direct2D/DirectWrite is unavailable: slots go without names.
    labels: Option<Labels>,
    /// The frame last uploaded.
    frame: Option<(Frame, FrameViews)>,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
    constants: ID3D11Buffer,
    target: Option<Target>,
}

// SAFETY: see SourceTexture.
unsafe impl Send for Compositor {}

impl Compositor {
    pub fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<Self, CompositorError> {
        let vs_code = compile("vs", "vs_4_0")?;
        let ps_code = compile("ps", "ps_4_0")?;
        let label_code = compile("ps_label", "ps_4_0")?;
        unsafe {
            let (mut vs, mut ps, mut label_ps) = (None, None, None);
            device
                .CreateVertexShader(blob_bytes(&vs_code), None, Some(&mut vs))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&ps_code), None, Some(&mut ps))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&label_code), None, Some(&mut label_ps))
                .map_err(res)?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device
                .CreateBlendState(&bd, Some(&mut blend))
                .map_err(res)?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device
                .CreateSamplerState(&sd, Some(&mut sampler))
                .map_err(res)?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device
                .CreateRasterizerState(&rd, Some(&mut raster))
                .map_err(res)?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<SlotConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut constants = None;
            device
                .CreateBuffer(&bd, None, Some(&mut constants))
                .map_err(res)?;
            let missing = || CompositorError::Resource("생성 실패".into());
            Ok(Self {
                device: device.clone(),
                ctx: ctx.clone(),
                vs: vs.ok_or_else(missing)?,
                ps: ps.ok_or_else(missing)?,
                label_ps: label_ps.ok_or_else(missing)?,
                blend: blend.ok_or_else(missing)?,
                labels: Labels::new().ok(),
                frame: None,
                sampler: sampler.ok_or_else(missing)?,
                raster: raster.ok_or_else(missing)?,
                constants: constants.ok_or_else(missing)?,
                target: None,
            })
        }
    }

    fn target(&mut self, width: u32, height: u32) -> Result<&Target, CompositorError> {
        if self
            .target
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (width, height))
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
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
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(res)?;
            let texture = texture.ok_or_else(|| CompositorError::Resource("캔버스".into()))?;
            let mut rtv = None;
            unsafe {
                self.device
                    .CreateRenderTargetView(&texture, None, Some(&mut rtv))
            }
            .map_err(res)?;
            self.target = Some(Target {
                texture,
                rtv: rtv.ok_or_else(|| CompositorError::Resource("RTV".into()))?,
                width,
                height,
            });
        }
        Ok(self.target.as_ref().expect("target"))
    }

    /// `frame` as textures, uploaded once.
    fn frame_views(&mut self, frame: Option<&Frame>) -> Option<FrameViews> {
        let Some(frame) = frame else {
            self.frame = None;
            return None;
        };
        if let Some((f, views)) = &self.frame
            && f == frame
        {
            return Some(views.clone());
        }
        self.frame = None;
        let mask = |m| upload_mask(&self.device, &self.ctx, m);
        let views = upload_frame(&self.device, &self.ctx, frame).and_then(|picture| {
            Ok(FrameViews {
                picture,
                mask: frame.mask().map(mask).transpose()?,
            })
        });
        match views {
            Ok(views) => {
                self.frame = Some((frame.clone(), views.clone()));
                Some(views)
            }
            Err(e) => {
                eprintln!("crewcam: frame texture: {e}");
                None
            }
        }
    }

    /// Draws `draws` on a cleared, transparent `width`×`height` canvas, with
    /// `layout`'s frame over every slot and names in its style, and returns
    /// the canvas texture.
    pub fn render(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        layout: &Layout,
    ) -> Result<ID3D11Texture2D, CompositorError> {
        let frame = self.frame_views(layout.frame.as_ref());
        let (picture, mask) = match frame {
            Some(f) => (Some(f.picture), f.mask),
            None => (None, None),
        };
        let (texture, rtv) = {
            let t = self.target(width, height)?;
            (t.texture.clone(), t.rtv.clone())
        };
        let ctx = &self.ctx;
        let (fw, fh) = (width as f32, height as f32);
        unsafe {
            ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: fw,
                Height: fh,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&self.raster);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            let framed = if picture.is_some() { 1.0 } else { 0.0 };
            let masked = if mask.is_some() { 1.0 } else { 0.0 };
            ctx.PSSetShaderResources(3, Some(&[picture, mask]));
            let cut = match layout.split.filter(|_| framed > 0.0) {
                Some(s) => [if s.vertical { 2.0 } else { 1.0 }, s.from, s.to, 0.0],
                None => [0.0; 4],
            };

            let clip = |x: f32, y: f32, w: f32, h: f32| {
                [
                    x / fw * 2.0 - 1.0,
                    1.0 - y / fh * 2.0,
                    (x + w) / fw * 2.0 - 1.0,
                    1.0 - (y + h) / fh * 2.0,
                ]
            };
            for d in draws {
                // Without a frame there is nothing to draw beyond the video.
                let to = if framed > 0.0 { d.frame } else { d.video };
                let video = [
                    (d.video.x - to.x) / to.w,
                    (d.video.y - to.y) / to.h,
                    (d.video.right() - to.x) / to.w,
                    (d.video.bottom() - to.y) / to.h,
                ];
                let [cx, cy, cw, ch] = d.crop;
                // The crop fills the video; carry it on to the edges of `to`.
                let (sx, sy) = (cw / (video[2] - video[0]), ch / (video[3] - video[1]));
                let (u, v) = (cx - video[0] * sx, cy - video[1] * sy);
                let c = SlotConstants {
                    dst: clip(to.x, to.y, to.w, to.h),
                    src: [u, v, u + sx, v + sy],
                    params: [
                        if d.circle { 1.0 } else { 0.0 },
                        d.video.w,
                        d.video.h,
                        if d.source.is_some() { 0.0 } else { 1.0 },
                    ],
                    extra: [d.sharpen, framed, masked, 0.0],
                    video,
                    cut,
                };
                if !self.set_constants(c) {
                    continue;
                }
                let planes = match &d.source {
                    Some(s) => [Some(s.y.clone()), Some(s.uv.clone())],
                    None => [None, None],
                };
                ctx.PSSetShaderResources(0, Some(&planes));
                ctx.Draw(4, 0);
            }
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.PSSetShaderResources(3, Some(&[None, None]));

            // Names on top, blended over the video.
            if let Some(labels) = self.labels.as_mut() {
                let mut placed = Vec::new();
                for d in draws {
                    let Some(text) = d.label.as_deref().filter(|t| !t.trim().is_empty()) else {
                        continue;
                    };
                    if let Some(l) = labels.get(&self.device, text, &layout.label, d.name.w) {
                        let (lw, lh) = (l.width as f32, l.height as f32);
                        let [lx, ly] = labels::place(d.name, layout.align, (lw, lh, l.pad));
                        // Names at the canvas edge stay on the canvas.
                        let lx = lx.min(fw - lw).max(0.0);
                        let ly = ly.min(fh - lh).max(0.0);
                        placed.push((clip(lx, ly, lw, lh), l.view));
                    }
                }
                labels.end_frame();
                ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
                ctx.PSSetShader(&self.label_ps, None);
                for (dst, view) in placed {
                    let c = SlotConstants {
                        dst,
                        src: [0.0, 0.0, 1.0, 1.0],
                        params: [0.0; 4],
                        extra: [0.0; 4],
                        video: [0.0; 4],
                        cut: [0.0; 4],
                    };
                    if self.set_constants(c) {
                        ctx.PSSetShaderResources(2, Some(&[Some(view)]));
                        ctx.Draw(4, 0);
                    }
                }
                ctx.PSSetShaderResources(2, Some(&[None]));
                ctx.OMSetBlendState(None, None, 0xffff_ffff);
            }
            // Unbind so sources can be written again without hazards.
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(texture)
    }

    /// Fills the constant buffer; false if it could not be mapped.
    fn set_constants(&self, c: SlotConstants) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            if self
                .ctx
                .Map(
                    &self.constants,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                )
                .is_err()
            {
                return false;
            }
            std::ptr::write(mapped.pData.cast::<SlotConstants>(), c);
            self.ctx.Unmap(&self.constants, 0);
        }
        true
    }
}
