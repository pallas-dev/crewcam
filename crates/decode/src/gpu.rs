//! The D3D11 device of the output compositor, and how decoded frames get to
//! it without leaving the GPU.
//!
//! Decoders work on devices of their own where textures can be shared between
//! devices: a video decoder that cannot keep up holds on to its device while
//! it waits, and the output must not wait with it. Otherwise they all work on
//! this one.

use crate::DecodeError;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_RESOURCE_MISC_SHARED, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, MF_VERSION, MFCreateDXGIDeviceManager, MFSTARTUP_NOSOCKET, MFShutdown,
    MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

fn other_device() -> windows::core::Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(windows::core::Error::empty)
}

/// An NV12 texture to sample on `device` that others can write to (see
/// [`open_shared`]).
pub fn shared_nv12(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> windows::core::Result<ID3D11Texture2D> {
    nv12(device, width, height, D3D11_RESOURCE_MISC_SHARED.0 as u32)
}

/// An NV12 texture to sample on `device`.
pub fn nv12(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    misc: u32,
) -> windows::core::Result<ID3D11Texture2D> {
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
        MiscFlags: misc,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.ok_or_else(windows::core::Error::empty)
}

/// A texture made by [`shared_nv12`], as seen from another `device`.
pub fn open_shared(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
) -> windows::core::Result<ID3D11Texture2D> {
    let mut opened = None;
    unsafe {
        let handle = texture.cast::<IDXGIResource>()?.GetSharedHandle()?;
        device.OpenSharedResource(handle, &mut opened)?;
    }
    opened.ok_or_else(windows::core::Error::empty)
}

/// Hardware D3D11 device with video support and multithread protection.
pub struct GpuDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    shares: bool,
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
            let shares = shared_nv12(&device, 64, 64)
                .and_then(|t| {
                    let other = other_device()?;
                    open_shared(&other, &t)
                })
                .is_ok();
            Ok(Self {
                device,
                context,
                manager,
                shares,
            })
        }
    }

    /// Whether frames decoded on another device can be copied over to this one.
    pub fn shares(&self) -> bool {
        self.shares
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// The immediate context. Calls are serialized across threads by the
    /// device's multithread protection.
    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    /// For Media Foundation transforms that work on this device.
    pub fn manager(&self) -> &IMFDXGIDeviceManager {
        &self.manager
    }
}
