//! Turns the canvas into what the encoder takes: NV12 twice as tall, colors
//! above and alpha below.

use crate::{StreamError, err};
use crewcam_decode::GpuDevice;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::PCSTR;

/// Textures in turn: one waiting, two inside the encoder, one being packed
/// and one to spare.
const RING: usize = 5;

/// BT.709, limited range, as the encoder is told.
const SHADER: &str = r"
Texture2D<float4> canvas : register(t0);

float4 vs(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1);
}

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The canvas has straight alpha; filtering and the page want it multiplied in.
float3 color(uint2 p) {
    float4 c = canvas.Load(int3(p, 0));
    return c.rgb * c.a;
}

float luma(float4 at : SV_Position) : SV_Target {
    uint w, h;
    canvas.GetDimensions(w, h);
    h &= ~1u;
    uint2 p = uint2(at.xy);
    float v = p.y < h ? dot(color(p), LUMA)
                      : canvas.Load(int3(p.x, p.y - h, 0)).a;
    return (16.0 + 219.0 * v) / 255.0;
}

float2 chroma(float4 at : SV_Position) : SV_Target {
    uint w, h;
    canvas.GetDimensions(w, h);
    h &= ~1u;
    uint2 p = uint2(at.xy) * 2;
    if (p.y >= h) return 128.0 / 255.0;
    float3 c = 0.25 * (color(p) + color(p + uint2(1, 0))
                     + color(p + uint2(0, 1)) + color(p + uint2(1, 1)));
    float y = dot(c, LUMA);
    return (128.0 + 224.0 * float2((c.b - y) / 1.8556, (c.r - y) / 1.5748)) / 255.0;
}
";

fn compile(entry: &str, target: &str) -> Result<Vec<u8>, StreamError> {
    let entry = std::ffi::CString::new(entry).expect("ascii");
    let target = std::ffi::CString::new(target).expect("ascii");
    let (mut code, mut errors) = (None, None);
    let bytes = |b: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
    };
    unsafe {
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
    }
    .map_err(|e| {
        StreamError::Shader(errors.as_ref().map_or_else(
            || e.to_string(),
            |b| String::from_utf8_lossy(&bytes(b)).into_owned(),
        ))
    })?;
    code.as_ref()
        .map(bytes)
        .ok_or_else(|| StreamError::Shader("빈 결과".into()))
}

struct Target {
    texture: ID3D11Texture2D,
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

pub struct Packer {
    /// Of the canvas.
    size: (u32, u32),
    vs: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    targets: Vec<Target>,
    next: usize,
}

impl Packer {
    pub fn new(gpu: &GpuDevice, size: (u32, u32)) -> Result<Self, StreamError> {
        let device = gpu.device();
        let none = || StreamError::Shader("셰이더 없음".into());
        let (mut vs, mut luma, mut chroma) = (None, None, None);
        unsafe {
            device
                .CreateVertexShader(&compile("vs", "vs_5_0")?, None, Some(&mut vs))
                .map_err(err("셰이더"))?;
            device
                .CreatePixelShader(&compile("luma", "ps_5_0")?, None, Some(&mut luma))
                .map_err(err("셰이더"))?;
            device
                .CreatePixelShader(&compile("chroma", "ps_5_0")?, None, Some(&mut chroma))
                .map_err(err("셰이더"))?;
        }
        Ok(Self {
            size,
            vs: vs.ok_or_else(none)?,
            luma: luma.ok_or_else(none)?,
            chroma: chroma.ok_or_else(none)?,
            targets: (0..RING)
                .map(|_| target(device, (size.0, size.1 * 2)))
                .collect::<Result<_, _>>()?,
            next: 0,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn pack(
        &mut self,
        gpu: &GpuDevice,
        canvas: &ID3D11Texture2D,
    ) -> Result<ID3D11Texture2D, StreamError> {
        let t = &self.targets[self.next];
        self.next = (self.next + 1) % RING;
        let ctx = gpu.context();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32 * 2.0);
        unsafe {
            let mut view = None;
            gpu.device()
                .CreateShaderResourceView(canvas, None, Some(&mut view))
                .map_err(err("캔버스"))?;
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.RSSetState(None);
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.VSSetShader(&self.vs, None);
            // Unbinds the canvas as a target first, so that it can be read.
            for (rtv, ps, scale) in [(&t.luma, &self.luma, 1.0), (&t.chroma, &self.chroma, 0.5)] {
                ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                ctx.PSSetShaderResources(0, Some(&[view.clone()]));
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: w * scale,
                    Height: h * scale,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                ctx.PSSetShader(ps, None);
                ctx.Draw(3, 0);
            }
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            ctx.Flush();
        }
        Ok(t.texture.clone())
    }
}

fn target(device: &ID3D11Device, (width, height): (u32, u32)) -> Result<Target, StreamError> {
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
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(err("텍스처"))?;
    let texture = texture.ok_or_else(|| StreamError::Shader("텍스처 없음".into()))?;
    let plane = |format: DXGI_FORMAT| {
        let desc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let mut view = None;
        unsafe { device.CreateRenderTargetView(&texture, Some(&desc), Some(&mut view)) }
            .map_err(err("텍스처"))?;
        view.ok_or_else(|| StreamError::Shader("텍스처 없음".into()))
    };
    let (luma, chroma) = (plane(DXGI_FORMAT_R8_UNORM)?, plane(DXGI_FORMAT_R8G8_UNORM)?);
    Ok(Target {
        texture,
        luma,
        chroma,
    })
}
