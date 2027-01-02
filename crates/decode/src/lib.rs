//! H.264 decoding for crewcam.
//!
//! On Windows, [`Decoder`] uses the Media Foundation H.264 decoder. It tries
//! D3D11 hardware decoding first (DXVA: NVDEC, Quick Sync or AMD VCN behind
//! the same API) and falls back to the software decoder. Decoded frames stay
//! on the GPU; only frames asked for as a preview are copied back and shrunk
//! to a small BGRA image for the editor.

#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod mf;
mod nv12;

#[cfg(windows)]
pub use gpu::{GpuDevice, nv12, open_shared, shared_nv12};

pub use nv12::{Nv12, PixelRect, nv12_crop_to_bgra, nv12_to_bgra_scaled};
use thiserror::Error;

/// A decoded frame still in GPU memory: one slice of the decoder's NV12
/// texture array. Valid only during the callback; copy it to keep it.
#[cfg(windows)]
pub struct GpuFrame<'a> {
    pub texture: &'a windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    pub subresource: u32,
    /// What the texture is on.
    pub device: &'a windows::Win32::Graphics::Direct3D11::ID3D11Device,
    pub context: &'a windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    /// Visible size (the texture may be larger, e.g. 1088 rows).
    pub width: u32,
    pub height: u32,
    pub pts: u64,
}

/// A decoded frame, shrunk for display. Pixels are BGRA, rows tightly packed.
#[derive(Clone)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// Presentation timestamp in 100 ns units (as fed in).
    pub pts: u64,
}

impl std::fmt::Debug for PreviewFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pts", &self.pts)
            .finish()
    }
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("디코더를 만들지 못했어요: {0}")]
    Init(String),
    #[error("디코딩 오류: {0}")]
    Decode(String),
    #[error("이 플랫폼에서는 디코딩을 지원하지 않아요")]
    Unsupported,
}

/// H.264 (Annex B) decoder.
pub struct Decoder {
    #[cfg(windows)]
    inner: mf::MfDecoder,
    /// Convert the next frame that comes out.
    want_preview: bool,
    preview_width: u32,
}

impl Decoder {
    /// `preview_width`: width of the preview images; height follows the
    /// source aspect ratio.
    pub fn new(preview_width: u32) -> Result<Self, DecodeError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: mf::MfDecoder::new(None, true)?,
                want_preview: false,
                preview_width: preview_width.max(16),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = preview_width;
            Err(DecodeError::Unsupported)
        }
    }

    /// Decoder on a shared [`GpuDevice`], so its frames (see
    /// [`push_frames`](Self::push_frames)) can be used on that device.
    #[cfg(windows)]
    pub fn with_gpu(
        preview_width: u32,
        gpu: std::sync::Arc<GpuDevice>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            inner: mf::MfDecoder::new(Some(gpu), true)?,
            want_preview: false,
            preview_width: preview_width.max(16),
        })
    }

    /// Decoder that leaves the GPU alone, for broadcasts beyond what its
    /// video decoder can keep up with.
    #[cfg(windows)]
    pub fn software(preview_width: u32) -> Result<Self, DecodeError> {
        Ok(Self {
            inner: mf::MfDecoder::new(None, false)?,
            want_preview: false,
            preview_width: preview_width.max(16),
        })
    }

    /// Feeds one access unit. Every frame decoded on the GPU goes to
    /// `on_gpu`; while `want_cpu` is set, the next frame is also copied to
    /// the CPU and handed to `on_cpu` (also for software decoding).
    #[cfg(windows)]
    pub fn push_frames(
        &mut self,
        access_unit: &[u8],
        pts: u64,
        want_cpu: bool,
        on_gpu: &mut dyn FnMut(GpuFrame<'_>),
        on_cpu: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<(), DecodeError> {
        self.want_preview |= want_cpu;
        self.inner.push(
            access_unit,
            pts,
            &mut self.want_preview,
            Some(on_gpu),
            on_cpu,
        )
    }

    /// Whether frames are decoded on the GPU.
    pub fn is_hardware(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.is_hardware()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Like [`push`](Self::push), but hands the wanted decoded frame (NV12,
    /// full resolution, CPU memory) to `sink` instead of converting it, so
    /// the caller can crop or analyse it. Returns whether `sink` ran.
    pub fn push_with(
        &mut self,
        access_unit: &[u8],
        pts: u64,
        want_frame: bool,
        sink: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<bool, DecodeError> {
        self.want_preview |= want_frame;
        #[cfg(windows)]
        {
            let mut ran = false;
            self.inner.push(
                access_unit,
                pts,
                &mut self.want_preview,
                None,
                &mut |frame: Nv12<'_>, pts| {
                    ran = true;
                    sink(frame, pts);
                },
            )?;
            Ok(ran)
        }
        #[cfg(not(windows))]
        {
            let _ = (access_unit, pts, sink);
            Err(DecodeError::Unsupported)
        }
    }

    /// Feeds one access unit (Annex B, with SPS/PPS on keyframes).
    ///
    /// Every frame is decoded (P-frames depend on the previous ones); when
    /// `want_preview` is set, the next frame the decoder outputs is also
    /// converted and returned.
    pub fn push(
        &mut self,
        access_unit: &[u8],
        pts: u64,
        want_preview: bool,
    ) -> Result<Option<PreviewFrame>, DecodeError> {
        self.want_preview |= want_preview;
        #[cfg(windows)]
        {
            let width = self.preview_width;
            let mut out = None;
            self.inner.push(
                access_unit,
                pts,
                &mut self.want_preview,
                None,
                &mut |frame: Nv12<'_>, pts| {
                    let (w, h, bgra) = nv12_to_bgra_scaled(&frame, width);
                    out = Some(PreviewFrame {
                        width: w,
                        height: h,
                        bgra,
                        pts,
                    });
                },
            )?;
            Ok(out)
        }
        #[cfg(not(windows))]
        {
            let _ = (access_unit, pts);
            Err(DecodeError::Unsupported)
        }
    }
}
