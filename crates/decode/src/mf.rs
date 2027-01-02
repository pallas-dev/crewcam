//! Media Foundation H.264 decoder, D3D11 (DXVA) when available.

use crate::{DecodeError, GpuDevice, GpuFrame, Nv12};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::Interface;

/// Nominal frame duration for input samples (60 fps); the decoder only uses it
/// as a hint.
const FRAME_DURATION: i64 = 166_667;

/// Copies to the CPU that may be under way at once.
const COPIES: usize = 4;

/// Gives decoded frames their times. Broadcasts stamp frames in the order
/// they are sent, which is not the order they are shown in when there are
/// B-frames; pictures come out of the decoder in the latter. So every picture
/// takes the earliest time not used yet rather than the one it was sent with.
struct Times {
    /// Times fed in and not handed out, ascending.
    waiting: VecDeque<u64>,
    /// Fewest left over after an input lately, and inputs since then: times
    /// that are never used up belong to frames that never came out.
    least: usize,
    inputs: u32,
}

impl Times {
    const WINDOW: u32 = 120;

    fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            least: usize::MAX,
            inputs: 0,
        }
    }

    fn fed(&mut self, t: u64) {
        // The broadcast started over: what is left is on its old timeline.
        if self
            .waiting
            .back()
            .is_some_and(|b| b.abs_diff(t) > 20_000_000)
        {
            self.waiting.clear();
        }
        let at = self.waiting.partition_point(|w| *w <= t);
        self.waiting.insert(at, t);
    }

    /// Time of the picture that just came out, which was sent at `sent`.
    fn next(&mut self, sent: u64) -> u64 {
        self.waiting.pop_front().unwrap_or(sent)
    }

    /// Everything an input gave has come out.
    fn drained(&mut self) {
        self.least = self.least.min(self.waiting.len());
        self.inputs += 1;
        if self.inputs >= Self::WINDOW {
            self.waiting.drain(..self.least.min(self.waiting.len()));
            (self.least, self.inputs) = (usize::MAX, 0);
        }
    }
}

/// A frame on its way to the CPU.
struct Copy {
    texture: ID3D11Texture2D,
    size: (u32, u32),
    visible: (u32, u32),
    pts: u64,
}

fn init_err(what: &'static str) -> impl Fn(windows::core::Error) -> DecodeError {
    move |e| DecodeError::Init(format!("{what}: {e}"))
}

fn dec_err(what: &'static str) -> impl Fn(windows::core::Error) -> DecodeError {
    move |e| DecodeError::Decode(format!("{what}: {e}"))
}

struct Gpu {
    _device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    _manager: IMFDXGIDeviceManager,
    /// Keeps a shared device alive while this decoder uses it.
    _shared: Option<Arc<GpuDevice>>,
    /// Copies under way, oldest first, and textures for the next ones.
    /// Reading a copy right after asking for it would wait for the GPU, and
    /// hold up everything else on the device meanwhile.
    copies: VecDeque<Copy>,
    spare: Vec<(ID3D11Texture2D, (u32, u32))>,
}

struct State {
    mft: IMFTransform,
    gpu: Option<Gpu>,
    /// The decoder allocates output samples (always true with D3D).
    provides_samples: bool,
    out_buffer_size: u32,
    /// Coded frame size (e.g. 1920×1088).
    coded: (u32, u32),
    /// Visible size (e.g. 1920×1080).
    visible: (u32, u32),
    stride: usize,
    times: Times,
}

/// Receives every decoded frame while it is still on the GPU.
pub type GpuSink<'a> = &'a mut dyn FnMut(GpuFrame<'_>);

pub struct MfDecoder {
    state: Option<State>,
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        // Release every MF/D3D object before shutting MF down.
        self.state = None;
        unsafe {
            let _ = MFShutdown();
        }
    }
}

impl MfDecoder {
    /// `shared`: decode on this device (frames can then be used by other
    /// code on it); `None` creates a private device. Without `hardware` the
    /// CPU decodes.
    pub fn new(shared: Option<Arc<GpuDevice>>, hardware: bool) -> Result<Self, DecodeError> {
        unsafe {
            // S_FALSE / RPC_E_CHANGED_MODE are fine: COM is usable either way.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(init_err("MFStartup"))?;
        }
        // From here on, Drop shuts MF down again if anything fails.
        let mut me = Self { state: None };
        me.state = Some(unsafe { State::new(shared, hardware)? });
        Ok(me)
    }

    pub fn is_hardware(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.gpu.is_some())
    }

    /// Decodes one access unit. Every output frame decoded on the GPU goes to
    /// `on_gpu`. Frames are copied to the CPU only while `want` is set: the
    /// first one that comes out is then copied, which clears it, and goes to
    /// `sink` once it is there, a frame or two later.
    pub fn push(
        &mut self,
        access_unit: &[u8],
        pts: u64,
        want: &mut bool,
        on_gpu: Option<GpuSink<'_>>,
        sink: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<(), DecodeError> {
        let st = self.state.as_mut().expect("decoder state");
        unsafe { st.push(access_unit, pts, want, on_gpu, sink) }
    }
}

impl Gpu {
    /// A CPU-readable NV12 texture.
    unsafe fn staging(&self, (width, height): (u32, u32)) -> Result<ID3D11Texture2D, DecodeError> {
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
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe {
            self._device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .map_err(dec_err("스테이징 텍스처"))?;
        }
        texture.ok_or_else(|| DecodeError::Decode("스테이징 텍스처 없음".into()))
    }
}

impl State {
    unsafe fn new(shared: Option<Arc<GpuDevice>>, hardware: bool) -> Result<Self, DecodeError> {
        unsafe {
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(init_err("H.264 디코더"))?;
            if let Ok(attrs) = mft.GetAttributes() {
                // Emit each frame as soon as it is decoded instead of buffering.
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            // Hardware first; on any failure keep going in software.
            let gpu = match hardware {
                true => Self::attach_gpu(&mft, shared).ok(),
                false => None,
            };

            let input = MFCreateMediaType().map_err(init_err("입력 형식"))?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(init_err("입력 형식"))?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(init_err("입력 형식"))?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(init_err("입력 형식"))?;
            mft.SetInputType(0, &input, 0)
                .map_err(init_err("입력 형식 설정"))?;

            let mut st = Self {
                mft,
                gpu,
                provides_samples: false,
                out_buffer_size: 0,
                coded: (0, 0),
                visible: (0, 0),
                stride: 0,
                times: Times::new(),
            };
            st.set_output_type()
                .map_err(|e| DecodeError::Init(e.to_string()))?;
            let _ = st.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = st.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(st)
        }
    }

    unsafe fn attach_gpu(
        mft: &IMFTransform,
        shared: Option<Arc<GpuDevice>>,
    ) -> windows::core::Result<Gpu> {
        unsafe {
            let attrs = mft.GetAttributes()?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::E_NOTIMPL,
                ));
            }
            if let Some(shared) = shared {
                let manager = shared.manager().clone();
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
                return Ok(Gpu {
                    _device: shared.device().clone(),
                    ctx: shared.context().clone(),
                    _manager: manager,
                    _shared: Some(shared),
                    copies: VecDeque::new(),
                    spare: Vec::new(),
                });
            }
            let (mut device, mut ctx) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT
                    | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device = device.ok_or_else(windows::core::Error::empty)?;
            let ctx = ctx.ok_or_else(windows::core::Error::empty)?;
            // The decoder uses the device from its own threads.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(windows::core::Error::empty)?;
            manager.ResetDevice(&device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            Ok(Gpu {
                _device: device,
                ctx,
                _manager: manager,
                _shared: None,
                copies: VecDeque::new(),
                spare: Vec::new(),
            })
        }
    }

    /// Picks NV12 output and records the frame geometry. Called at start and
    /// whenever the decoder reports a format change (e.g. after the first SPS).
    unsafe fn set_output_type(&mut self) -> windows::core::Result<()> {
        unsafe {
            let mut i = 0;
            loop {
                let t = self.mft.GetOutputAvailableType(0, i)?;
                i += 1;
                if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.mft.SetOutputType(0, &t, 0)?;
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                self.coded = ((size >> 32) as u32, size as u32);
                self.visible = self.coded;
                let mut area = MFVideoArea::default();
                let blob = std::slice::from_raw_parts_mut(
                    (&mut area as *mut MFVideoArea).cast::<u8>(),
                    size_of::<MFVideoArea>(),
                );
                if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob, None)
                    .is_ok()
                    && area.Area.cx > 0
                    && area.Area.cy > 0
                {
                    self.visible = (
                        (area.Area.cx as u32).min(self.coded.0),
                        (area.Area.cy as u32).min(self.coded.1),
                    );
                }
                self.stride = match t.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                    Ok(s) => (s as i32).unsigned_abs() as usize,
                    Err(_) => self.coded.0 as usize,
                };
                let info = self.mft.GetOutputStreamInfo(0)?;
                let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                self.provides_samples = info.dwFlags & provides != 0;
                self.out_buffer_size = info.cbSize;
                return Ok(());
            }
        }
    }

    unsafe fn push<'s>(
        &mut self,
        access_unit: &[u8],
        pts: u64,
        want: &mut bool,
        mut on_gpu: Option<&mut (dyn FnMut(GpuFrame<'_>) + 's)>,
        sink: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<(), DecodeError> {
        unsafe {
            let len = u32::try_from(access_unit.len())
                .map_err(|_| DecodeError::Decode("프레임이 너무 커요".into()))?;
            let buf = MFCreateMemoryBuffer(len.max(1)).map_err(dec_err("입력 버퍼"))?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None).map_err(dec_err("입력 버퍼"))?;
            std::ptr::copy_nonoverlapping(access_unit.as_ptr(), p, access_unit.len());
            buf.Unlock().map_err(dec_err("입력 버퍼"))?;
            buf.SetCurrentLength(len).map_err(dec_err("입력 버퍼"))?;
            let sample = MFCreateSample().map_err(dec_err("입력 샘플"))?;
            sample.AddBuffer(&buf).map_err(dec_err("입력 샘플"))?;
            sample
                .SetSampleTime(pts as i64)
                .map_err(dec_err("입력 샘플"))?;
            sample
                .SetSampleDuration(FRAME_DURATION)
                .map_err(dec_err("입력 샘플"))?;

            for _ in 0..8 {
                match self.mft.ProcessInput(0, &sample, 0) {
                    Ok(()) => {
                        self.times.fed(pts);
                        self.drain(want, on_gpu.as_deref_mut(), sink)?;
                        self.times.drained();
                        return self.collect(sink);
                    }
                    // Full: take frames out, then retry.
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        self.drain(want, on_gpu.as_deref_mut(), sink)?
                    }
                    Err(e) => return Err(DecodeError::Decode(format!("ProcessInput: {e}"))),
                }
            }
            Err(DecodeError::Decode("디코더가 입력을 받지 않아요".into()))
        }
    }

    unsafe fn drain<'s>(
        &mut self,
        want: &mut bool,
        mut on_gpu: Option<&mut (dyn FnMut(GpuFrame<'_>) + 's)>,
        sink: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<(), DecodeError> {
        unsafe {
            loop {
                let own = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample().map_err(dec_err("출력 샘플"))?;
                    let b = MFCreateMemoryBuffer(self.out_buffer_size.max(1))
                        .map_err(dec_err("출력 버퍼"))?;
                    s.AddBuffer(&b).map_err(dec_err("출력 샘플"))?;
                    Some(s)
                };
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(own),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                drop(ManuallyDrop::take(&mut out[0].pEvents));
                match r {
                    Ok(()) => {
                        let Some(s) = sample else { continue };
                        let sent = s.GetSampleTime().unwrap_or(0).max(0) as u64;
                        let pts = self.times.next(sent);
                        if let Some(f) = on_gpu.as_deref_mut() {
                            self.emit_gpu(&s, pts, f);
                        }
                        if *want && self.readback(&s, pts, sink)? {
                            *want = false;
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.set_output_type().map_err(dec_err("출력 형식 변경"))?;
                    }
                    Err(e) => return Err(DecodeError::Decode(format!("ProcessOutput: {e}"))),
                }
            }
        }
    }

    /// Hands a GPU-decoded frame to `f` (no-op for software output).
    unsafe fn emit_gpu(&self, sample: &IMFSample, pts: u64, f: &mut dyn FnMut(GpuFrame<'_>)) {
        unsafe {
            let Some(gpu) = &self.gpu else {
                return;
            };
            let Ok(dx) = sample
                .GetBufferByIndex(0)
                .and_then(|b| b.cast::<IMFDXGIBuffer>())
            else {
                return;
            };
            let mut raw: *mut c_void = std::ptr::null_mut();
            if dx.GetResource(&ID3D11Texture2D::IID, &mut raw).is_err() || raw.is_null() {
                return;
            }
            let tex = ID3D11Texture2D::from_raw(raw);
            let Ok(sub) = dx.GetSubresourceIndex() else {
                return;
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            f(GpuFrame {
                texture: &tex,
                subresource: sub,
                device: &gpu._device,
                context: &gpu.ctx,
                width: self.visible.0.min(desc.Width),
                height: self.visible.1.min(desc.Height),
                pts,
            });
        }
    }

    /// Hands the copies that are there to `sink`, oldest first.
    unsafe fn collect(&mut self, sink: &mut dyn FnMut(Nv12<'_>, u64)) -> Result<(), DecodeError> {
        let Some(gpu) = self.gpu.as_mut() else {
            return Ok(());
        };
        while let Some(copy) = gpu.copies.front() {
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            unsafe {
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                match gpu
                    .ctx
                    .Map(&copy.texture, 0, D3D11_MAP_READ, flags, Some(&mut map))
                {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(()),
                    Err(e) => return Err(dec_err("텍스처 읽기")(e)),
                }
                let pitch = map.RowPitch as usize;
                let rows = copy.size.1 as usize;
                let data = std::slice::from_raw_parts(map.pData as *const u8, pitch * rows * 3 / 2);
                sink(
                    Nv12 {
                        data,
                        pitch,
                        width: copy.visible.0.min(copy.size.0),
                        height: copy.visible.1.min(copy.size.1),
                        uv_offset: pitch * rows,
                    },
                    copy.pts,
                );
                gpu.ctx.Unmap(&copy.texture, 0);
            }
            if let Some(c) = gpu.copies.pop_front() {
                gpu.spare.push((c.texture, c.size));
            }
        }
        Ok(())
    }

    /// Starts copying a frame decoded on the GPU to the CPU (see
    /// [`collect`](Self::collect)); hands one decoded in software to `sink`.
    unsafe fn readback(
        &mut self,
        sample: &IMFSample,
        pts: u64,
        sink: &mut dyn FnMut(Nv12<'_>, u64),
    ) -> Result<bool, DecodeError> {
        unsafe {
            let buf = sample.GetBufferByIndex(0).map_err(dec_err("출력 버퍼"))?;
            let visible = self.visible;

            if self.gpu.is_some()
                && let Ok(dx) = buf.cast::<IMFDXGIBuffer>()
            {
                self.collect(sink)?;
                // All of them under way: a later frame then. Waiting for the
                // GPU keeps a processor core busy.
                let Some(gpu) = self.gpu.as_mut().filter(|g| g.copies.len() < COPIES) else {
                    return Ok(false);
                };
                let mut raw: *mut c_void = std::ptr::null_mut();
                dx.GetResource(&ID3D11Texture2D::IID, &mut raw)
                    .map_err(dec_err("GPU 텍스처"))?;
                let tex = ID3D11Texture2D::from_raw(raw);
                let sub = dx.GetSubresourceIndex().map_err(dec_err("GPU 텍스처"))?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                let size = (desc.Width, desc.Height);
                gpu.spare.retain(|(_, s)| *s == size);
                let texture = match gpu.spare.pop() {
                    Some((t, _)) => t,
                    None => gpu.staging(size)?,
                };
                gpu.ctx
                    .CopySubresourceRegion(&texture, 0, 0, 0, 0, &tex, sub, None);
                gpu.ctx.Flush();
                gpu.copies.push_back(Copy {
                    texture,
                    size,
                    visible,
                    pts,
                });
                return Ok(true);
            }

            // Software output in system memory.
            let rows = self.coded.1 as usize;
            if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                let (mut p, mut pitch) = (std::ptr::null_mut(), 0i32);
                b2.Lock2D(&mut p, &mut pitch)
                    .map_err(dec_err("출력 버퍼"))?;
                let pitch = pitch.unsigned_abs() as usize;
                let data = std::slice::from_raw_parts(p as *const u8, pitch * rows * 3 / 2);
                sink(
                    Nv12 {
                        data,
                        pitch,
                        width: visible.0,
                        height: visible.1,
                        uv_offset: pitch * rows,
                    },
                    pts,
                );
                let _ = b2.Unlock2D();
            } else {
                let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                buf.Lock(&mut p, None, Some(&mut len))
                    .map_err(dec_err("출력 버퍼"))?;
                let data = std::slice::from_raw_parts(p as *const u8, len as usize);
                let pitch = self.stride.max(1);
                sink(
                    Nv12 {
                        data,
                        pitch,
                        width: visible.0,
                        height: visible.1,
                        uv_offset: pitch * rows,
                    },
                    pts,
                );
                let _ = buf.Unlock();
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_take_times_in_the_order_they_are_shown() {
        let mut t = Times::new();
        // I P B P B: every B comes out with the P sent before it.
        t.fed(0);
        assert_eq!(t.next(0), 0);
        t.drained();
        let mut out = Vec::new();
        for i in 0..50u64 {
            let (p, b) = (17 + i * 33, 33 + i * 33);
            t.fed(p);
            t.drained();
            t.fed(b);
            out.extend([t.next(b), t.next(p)]);
            t.drained();
        }
        assert!(out.windows(2).all(|w| w[0] < w[1]), "{out:?}");
    }

    #[test]
    fn times_of_lost_frames_are_dropped() {
        let mut t = Times::new();
        // Two inputs never come out.
        t.fed(1);
        t.fed(2);
        for i in 3..200u64 {
            t.fed(i);
            t.next(i);
            t.drained();
        }
        t.fed(500);
        assert_eq!(t.next(500), 500);
    }
}
