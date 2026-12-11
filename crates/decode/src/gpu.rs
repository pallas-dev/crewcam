//! One D3D11 device shared by every decoder and the output compositor, so
//! decoded frames can be cropped and composited without leaving the GPU.

use crate::DecodeError;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, MF_VERSION, MFCreateDXGIDeviceManager, MFSTARTUP_NOSOCKET, MFShutdown,
    MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

/// Hardware D3D11 device with video support and multithread protection.
pub struct GpuDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
}

// SAFETY: ID3D11Device is free-threaded, and the immediate context is
// serialized by ID3D11Multithread protection (enabled in `new`). The DXGI
// device manager is designed to be shared between threads.
unsafe impl Send for GpuDevice {}
unsafe impl Sync for GpuDevice {}

impl Drop for GpuDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

impl GpuDevice {
    pub fn new() -> Result<Self, DecodeError> {
        let err = |what: &'static str| {
            move |e: windows::core::Error| DecodeError::Init(format!("GPU 장치 ({what}): {e}"))
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(err("MFStartup"))?;
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(err("D3D11CreateDevice"))?;
            let device = device.ok_or_else(|| DecodeError::Init("GPU 장치 없음".into()))?;
            let context = context.ok_or_else(|| DecodeError::Init("GPU 장치 없음".into()))?;
            // Decoders, workers and the compositor all use it from their own threads.
            let _ = device
                .cast::<ID3D11Multithread>()
                .map_err(err("멀티스레드"))?
                .SetMultithreadProtected(true);
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(err("장치 관리자"))?;
            let manager =
                manager.ok_or_else(|| DecodeError::Init("GPU 장치 관리자 없음".into()))?;
            manager
                .ResetDevice(&device, token)
                .map_err(err("장치 관리자"))?;
            Ok(Self {
                device,
                context,
                manager,
            })
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// The immediate context. Calls are serialized across threads by the
    /// device's multithread protection.
    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub(crate) fn manager(&self) -> &IMFDXGIDeviceManager {
        &self.manager
    }
}
