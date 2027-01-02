//! Lights and names as pictures, for the preview: drawn as the output does it,
//! so the preview shows what is sent.

use crate::compositor::{
    Canvas, Compositor, CompositorError, Layer, Lit, Target, fit_target, grown, light_reach,
};
use crate::{Frame, LabelStyle, Light};
use crewcam_decode::GpuDevice;
use crewcam_layout::{Rect, Slot, Split, mark_left};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::core::Interface;

/// A light to draw.
pub struct LightView<'a> {
    pub slot: &'a Slot,
    /// Of names in their area, as in [`crate::Layout::align`].
    pub align: (u8, u8),
    pub circle: bool,
    pub frame: Option<&'a Frame>,
    pub split: Option<Split>,
    pub light: Light,
    /// Time of the animation.
    pub secs: f32,
    /// Pixels to draw per canvas pixel.
    pub scale: f32,
}

/// BGRA, straight alpha.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// A name; premultiplied no more.
pub struct LabelPixels {
    pub pixels: Pixels,
    /// Around the text, in pixels, see [`crate::place`].
    pub pad: f32,
}

/// The part of the canvas a layer of the light of `slot` covers.
pub fn light_area(slot: &Slot, framed: bool, layer: Layer) -> Rect {
    let on = if framed { slot.frame } else { slot.video };
    match layer {
        Layer::Around => grown(on, light_reach(&on)),
        Layer::Upon => on,
    }
}

/// A drawn layer on its way back from the GPU.
pub struct Pending {
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

// SAFETY: see `SourceTexture`.
unsafe impl Send for Pending {}

/// Has a device of its own: the output sets the state of the shared one from
/// its thread.
pub struct Painter {
    gpu: GpuDevice,
    compositor: Compositor,
    target: Option<Target>,
}

// SAFETY: see `Compositor`.
unsafe impl Send for Painter {}

impl Painter {
    /// Takes a moment (compiles shaders).
    pub fn new() -> Result<Self, CompositorError> {
        let gpu = GpuDevice::new().map_err(|e| CompositorError::Resource(e.to_string()))?;
        let compositor = Compositor::new(gpu.device(), gpu.context())?;
        Ok(Self {
            gpu,
            compositor,
            target: None,
        })
    }

    /// Starts drawing `layer` of `view`; [`read`](Self::read) picks it up.
    pub fn start(&mut self, view: &LightView, layer: Layer) -> Option<Pending> {
        let area = light_area(view.slot, view.frame.is_some(), layer);
        let size = |len: f32| (len * view.scale).ceil().clamp(1.0, 4096.0) as u32;
        let (width, height) = (size(area.w), size(area.h));
        let device = self.gpu.device();
        let target = fit_target(&mut self.target, device, width, height).ok()?;
        let lit = Lit {
            video: view.slot.video,
            frame: view.slot.frame,
            circle: view.circle,
            split: view.split,
            light: view.light,
            level: 1.0,
            left: mark_left(view.align, &view.slot.video, &view.slot.name),
            secs: view.secs,
        };
        let canvas = Canvas {
            size: (width as f32, height as f32),
            origin: (area.x, area.y),
            scale: view.scale,
        };
        self.compositor
            .draw_light(target, &lit, view.frame, &canvas, layer);

        let texture = target.texture.clone();
        self.fetch(&texture, width, height)
    }

    /// `text` in `style`, whose size is in pixels to draw, at most `room` long.
    pub fn label(&mut self, text: &str, style: &LabelStyle, room: f32) -> Option<LabelPixels> {
        let label = self.compositor.label(text, style, room)?;
        let texture = unsafe { label.view.GetResource() }.ok()?.cast().ok()?;
        let pending = self.fetch(&texture, label.width, label.height)?;
        let mut pixels = self.read(pending, true).ok()??;
        for p in pixels.bgra.as_chunks_mut::<4>().0 {
            let a = p[3].max(1) as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
        Some(LabelPixels {
            pixels,
            pad: label.pad,
        })
    }

    /// Starts copying `texture` to where it can be read.
    fn fetch(&self, texture: &ID3D11Texture2D, width: u32, height: u32) -> Option<Pending> {
        let device = self.gpu.device();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        let mut staging = None;
        unsafe {
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .ok()?;
            let staging = staging?;
            self.gpu.context().CopyResource(&staging, texture);
            self.gpu.context().Flush();
            Some(Pending {
                staging,
                width,
                height,
            })
        }
    }

    /// The pixels of `pending`; gives it back while it is still being drawn,
    /// unless told to `wait`. `Ok(None)` if that failed.
    pub fn read(&self, pending: Pending, wait: bool) -> Result<Option<Pixels>, Pending> {
        let (width, height) = (pending.width, pending.height);
        let ctx = self.gpu.context();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let flags = match wait {
            true => 0,
            false => D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
        };
        let row = width as usize * 4;
        unsafe {
            match ctx.Map(
                &pending.staging,
                0,
                D3D11_MAP_READ,
                flags,
                Some(&mut mapped),
            ) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Err(pending),
                Err(_) => return Ok(None),
            }
            let mut bgra = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                let from = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                bgra.extend_from_slice(std::slice::from_raw_parts(from, row));
            }
            ctx.Unmap(&pending.staging, 0);
            Ok(Some(Pixels {
                width,
                height,
                bgra,
            }))
        }
    }
}
