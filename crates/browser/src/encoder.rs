//! The graphics card's H.264 encoder through Media Foundation.

use crate::{StreamError, err};
use crewcam_decode::GpuDevice;
use std::mem::ManuallyDrop;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

const FPS: u32 = 60;
/// Bits per second. It never leaves the PC, so there is no reason to be thrifty.
const BITRATE: u32 = 40_000_000;
/// Frames between keyframes; pages that join get one right away.
const GOP: u32 = 300;
/// How long one frame may take.
const PATIENCE: Duration = Duration::from_millis(500);

pub struct Encoder {
    size: (u32, u32),
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    /// Inputs the encoder asked for and did not get yet.
    hungry: u32,
    /// Frames inside.
    inside: u32,
    /// SPS and PPS, for keyframes that come without.
    header: Vec<u8>,
}

fn pack64(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

/// The first NAL unit types of an access unit: whether it has an SPS.
fn has_sps(data: &[u8]) -> bool {
    data.windows(4)
        .take(256)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
}

impl Encoder {
    pub fn new(gpu: &GpuDevice, size: (u32, u32)) -> Result<Self, StreamError> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let kind = |subtype| MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };
            let (input, output) = (kind(MFVideoFormat_NV12), kind(MFVideoFormat_H264));
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )
            .map_err(err("찾기"))?;
            let found: Vec<IMFActivate> = (0..count as usize)
                .filter_map(|i| std::ptr::read(list.add(i)))
                .collect();
            CoTaskMemFree(Some(list.cast_const().cast()));
            // Those of other graphics cards refuse the device.
            let mut last = StreamError::NoEncoder;
            for activate in found {
                match Self::open(gpu, &activate, size) {
                    Ok(e) => return Ok(e),
                    Err(e) => last = e,
                }
                let _ = activate.ShutdownObject();
            }
            Err(last)
        }
    }

    unsafe fn open(
        gpu: &GpuDevice,
        activate: &IMFActivate,
        size: (u32, u32),
    ) -> Result<Self, StreamError> {
        unsafe {
            let mft: IMFTransform = activate.ActivateObject().map_err(err("열기"))?;
            let attrs = mft.GetAttributes().map_err(err("열기"))?;
            attrs
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .map_err(err("열기"))?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager().as_raw() as usize)
                .map_err(err("장치"))?;

            let codec = mft.cast::<ICodecAPI>().ok();
            let set = |key, value: VARIANT| {
                if let Some(c) = &codec {
                    let _ = c.SetValue(&key, &value);
                }
            };
            set(
                CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32),
            );
            set(CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(BITRATE));
            set(CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            set(CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            set(CODECAPI_AVEncMPVGOPSize, VARIANT::from(GOP));

            let describe = |t: &IMFMediaType, subtype| {
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack64(size.0, size.1))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack64(FPS, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack64(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)
            };
            let output = MFCreateMediaType().map_err(err("출력 형식"))?;
            describe(&output, &MFVideoFormat_H264).map_err(err("출력 형식"))?;
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, BITRATE)
                .map_err(err("출력 형식"))?;
            output
                .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)
                .map_err(err("출력 형식"))?;
            mft.SetOutputType(0, &output, 0).map_err(err("출력 형식"))?;
            let input = MFCreateMediaType().map_err(err("입력 형식"))?;
            describe(&input, &MFVideoFormat_NV12).map_err(err("입력 형식"))?;
            mft.SetInputType(0, &input, 0).map_err(err("입력 형식"))?;

            let events = mft.cast().map_err(err("열기"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(err("시작"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(err("시작"))?;
            let mut me = Self {
                size,
                mft,
                events,
                codec,
                hungry: 0,
                inside: 0,
                header: Vec::new(),
            };
            me.read_header();
            Ok(me)
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    unsafe fn read_header(&mut self) {
        unsafe {
            let Ok(t) = self.mft.GetOutputCurrentType(0) else {
                return;
            };
            let len = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
            let mut header = vec![0; len as usize];
            if len > 0
                && t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)
                    .is_ok()
            {
                self.header = header;
            }
        }
    }

    /// Encodes one picture, `at` being its time. `out` gets what comes out:
    /// normally this picture, and whether it is a keyframe.
    pub fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        at: Duration,
        key: bool,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<(), StreamError> {
        let deadline = Instant::now() + PATIENCE;
        while self.hungry == 0 {
            self.events(deadline, out)?;
        }
        unsafe {
            if let (true, Some(c)) = (key, &self.codec) {
                let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                .map_err(err("입력"))?;
            let sample = MFCreateSample().map_err(err("입력"))?;
            sample.AddBuffer(&buffer).map_err(err("입력"))?;
            sample
                .SetSampleTime((at.as_nanos() / 100) as i64)
                .map_err(err("입력"))?;
            sample
                .SetSampleDuration(10_000_000 / FPS as i64)
                .map_err(err("입력"))?;
            self.mft.ProcessInput(0, &sample, 0).map_err(err("입력"))?;
        }
        self.hungry -= 1;
        self.inside += 1;
        // Waits for it, unless this encoder wants another one first.
        while self.inside > 0 && self.hungry == 0 {
            self.events(deadline, out)?;
        }
        Ok(())
    }

    /// Handles what the encoder has to say, waiting a moment if it is nothing.
    fn events(
        &mut self,
        deadline: Instant,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<(), StreamError> {
        let event = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
            Ok(e) => e,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                if Instant::now() > deadline {
                    return Err(StreamError::Stuck);
                }
                thread::sleep(Duration::from_micros(500));
                return Ok(());
            }
            Err(e) => return Err(err("이벤트")(e)),
        };
        let kind = unsafe { event.GetType() }.map_err(err("이벤트"))?;
        if kind == METransformNeedInput.0 as u32 {
            self.hungry += 1;
        } else if kind == METransformHaveOutput.0 as u32 {
            unsafe { self.output(out)? };
        } else if kind == MEError.0 as u32 {
            let status = unsafe { event.GetStatus() }.map_err(err("이벤트"))?;
            return Err(err("인코딩")(status.into()));
        }
        Ok(())
    }

    unsafe fn output(&mut self, out: &mut dyn FnMut(&[u8], bool)) -> Result<(), StreamError> {
        unsafe {
            let info = self.mft.GetOutputStreamInfo(0).map_err(err("출력"))?;
            let provided = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let own = if info.dwFlags & provided != 0 {
                None
            } else {
                let s = MFCreateSample().map_err(err("출력"))?;
                let b = MFCreateMemoryBuffer(info.cbSize.max(1 << 20)).map_err(err("출력"))?;
                s.AddBuffer(&b).map_err(err("출력"))?;
                Some(s)
            };
            let mut slot = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;
            let result = self.mft.ProcessOutput(0, &mut slot, &mut status);
            let sample = ManuallyDrop::take(&mut slot[0].pSample);
            drop(ManuallyDrop::take(&mut slot[0].pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self
                        .mft
                        .GetOutputAvailableType(0, 0)
                        .map_err(err("출력 형식"))?;
                    self.mft.SetOutputType(0, &t, 0).map_err(err("출력 형식"))?;
                    self.read_header();
                    return Ok(());
                }
                Err(e) => return Err(err("출력")(e)),
            }
            self.inside = self.inside.saturating_sub(1);
            let Some(sample) = sample else { return Ok(()) };
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let buffer = sample.ConvertToContiguousBuffer().map_err(err("출력"))?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer
                .Lock(&mut data, None, Some(&mut len))
                .map_err(err("출력"))?;
            let bytes = std::slice::from_raw_parts(data.cast_const(), len as usize);
            if key && !has_sps(bytes) {
                out(&[&self.header, bytes].concat(), key);
            } else {
                out(bytes, key);
            }
            let _ = buffer.Unlock();
        }
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_sps() {
        assert!(has_sps(&[0, 0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 1]));
        assert!(!has_sps(&[0, 0, 0, 1, 0x65, 1, 2, 3]));
    }
}
