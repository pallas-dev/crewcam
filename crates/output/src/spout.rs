//! Spout2 sender (DirectX 11 texture sharing), compatible with the Spout SDK
//! 2.007 and the OBS Spout2 plugin.
//!
//! What a sender publishes (names and layouts from the Spout SDK sources,
//! `SpoutSenderNames.cpp`, `SpoutSharedMemory.cpp`, `SpoutFrameCount.cpp`):
//!
//! - **`SpoutSenderNames`** shared memory: the sender list, `MaxSenders`
//!   (registry `HKCU\Software\Leading Edge\Spout`, default 64) slots of 256
//!   bytes, NUL-terminated names in sorted order, an empty slot ends the list.
//! - **`<name>`** shared memory, 280 bytes (`SharedTextureInfo`): share
//!   handle (u32), width, height, DXGI format, usage, 256-byte description
//!   (host exe path), partner id.
//! - **`ActiveSenderName`** shared memory, 256 bytes: the default sender.
//! - Every shared memory block is guarded by a mutex named `<map>_mutex`.
//! - **`<name>_SpoutAccessMutex`**: held while the texture is written/read.
//! - **`<name>_Count_Semaphore`**: frame counter receivers poll for new frames.
//! - The texture: BGRA, `D3D11_RESOURCE_MISC_SHARED` (legacy share handle).

use std::ffi::CString;
use thiserror::Error;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_EVENT, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::Win32::System::Memory::{
    CreateFileMappingA, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingA, PAGE_READWRITE, UnmapViewOfFile,
    VirtualQuery,
};
use windows::Win32::System::Threading::{
    CreateMutexA, CreateSemaphoreA, ReleaseMutex, ReleaseSemaphore, WaitForSingleObject,
};
use windows::core::{Interface, PCSTR};

const NAME_LEN: usize = 256;
const INFO_SIZE: usize = 280;
const DEFAULT_MAX_SENDERS: usize = 64;
/// Spout waits this long for its locks (4 frames at 60 fps).
const LOCK_TIMEOUT_MS: u32 = 67;
const SENDER_NAMES: &str = "SpoutSenderNames";
const ACTIVE_SENDER: &str = "ActiveSenderName";

#[derive(Debug, Error)]
pub enum SpoutError {
    #[error("Spout 공유 메모리 {0}: {1}")]
    SharedMemory(String, String),
    #[error("Spout 텍스처: {0}")]
    Texture(String),
    #[error("Spout 보낸이 목록이 잠겨 있어요")]
    Locked,
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("no NUL")
}

/// RAII guard for a Win32 mutex taken with [`lock_mutex`].
struct MutexGuard(HANDLE);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
        }
    }
}

fn lock_mutex(m: HANDLE, timeout_ms: u32) -> Option<MutexGuard> {
    let r: WAIT_EVENT = unsafe { WaitForSingleObject(m, timeout_ms) };
    // An abandoned mutex (previous owner crashed) is still ours now.
    (r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then_some(MutexGuard(m))
}

/// A named, paging-file backed shared memory block plus its `<name>_mutex`.
struct SharedMemory {
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    /// Usable size: the requested size, or less if the block already existed
    /// smaller (older Spout apps create a 10-sender list).
    len: usize,
    mutex: HANDLE,
}

// SAFETY: plain kernel handles and a mapped view; access is serialized by
// the owning `SpoutSender` (which is used from one thread at a time).
unsafe impl Send for SharedMemory {}

impl SharedMemory {
    fn create(name: &str, size: usize) -> Result<Self, SpoutError> {
        let err = |e: windows::core::Error| SpoutError::SharedMemory(name.into(), e.to_string());
        let cname = cstr(name);
        unsafe {
            let map = CreateFileMappingA(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size as u32,
                PCSTR(cname.as_ptr().cast()),
            )
            .map_err(err)?;
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(map);
                return Err(err(windows::core::Error::from_thread()));
            }
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let got = VirtualQuery(
                Some(view.Value),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            let len = if got == 0 {
                size
            } else {
                size.min(info.RegionSize)
            };
            let mname = cstr(&format!("{name}_mutex"));
            let mutex = match CreateMutexA(None, false, PCSTR(mname.as_ptr().cast())) {
                Ok(m) => m,
                Err(e) => {
                    let _ = UnmapViewOfFile(view);
                    let _ = CloseHandle(map);
                    return Err(err(e));
                }
            };
            Ok(Self {
                map,
                view,
                len,
                mutex,
            })
        }
    }

    /// Locks the block and returns its bytes.
    fn lock(&mut self) -> Option<(MutexGuard, &mut [u8])> {
        let guard = lock_mutex(self.mutex, LOCK_TIMEOUT_MS)?;
        // SAFETY: the view is at least `len` bytes and lives as long as self.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(self.view.Value.cast::<u8>(), self.len) };
        Some((guard, bytes))
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.map);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// Reads the NUL-terminated names in 256-byte slots, stopping at an empty slot.
pub fn read_names(buf: &[u8]) -> Vec<String> {
    buf.chunks(NAME_LEN)
        .map(|slot| {
            let end = slot.iter().position(|&b| b == 0).unwrap_or(slot.len());
            String::from_utf8_lossy(&slot[..end]).into_owned()
        })
        .take_while(|n| !n.is_empty())
        .collect()
}

/// Writes `names` (sorted, like the SDK's `std::set`) into 256-byte slots
/// and terminates the list with an empty slot when there is room.
pub fn write_names(buf: &mut [u8], names: &[String]) {
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    sorted.dedup();
    let slots = buf.len() / NAME_LEN;
    let mut i = 0;
    for name in sorted.into_iter().take(slots) {
        let slot = &mut buf[i * NAME_LEN..(i + 1) * NAME_LEN];
        slot.fill(0);
        let bytes = name.as_bytes();
        let n = bytes.len().min(NAME_LEN - 1);
        slot[..n].copy_from_slice(&bytes[..n]);
        i += 1;
    }
    if i < slots {
        buf[i * NAME_LEN] = 0;
    }
}

/// `SharedTextureInfo` as the SDK lays it out (280 bytes, little endian).
pub fn encode_info(
    handle: u32,
    width: u32,
    height: u32,
    format: u32,
    host: &str,
) -> [u8; INFO_SIZE] {
    let mut out = [0u8; INFO_SIZE];
    out[0..4].copy_from_slice(&handle.to_le_bytes());
    out[4..8].copy_from_slice(&width.to_le_bytes());
    out[8..12].copy_from_slice(&height.to_le_bytes());
    out[12..16].copy_from_slice(&format.to_le_bytes());
    // 16..20 usage = 0
    let host = host.as_bytes();
    let n = host.len().min(255);
    out[20..20 + n].copy_from_slice(&host[..n]);
    // 276..280 partner id = 0 (GPU sharing)
    out
}

/// Parsed `SharedTextureInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderInfo {
    pub handle: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub host: String,
}

pub fn decode_info(b: &[u8]) -> Option<SenderInfo> {
    if b.len() < INFO_SIZE {
        return None;
    }
    let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"));
    let desc = &b[20..276];
    let end = desc.iter().position(|&c| c == 0).unwrap_or(desc.len());
    Some(SenderInfo {
        handle: u(0),
        width: u(4),
        height: u(8),
        format: u(12),
        host: String::from_utf8_lossy(&desc[..end]).into_owned(),
    })
}

fn max_senders() -> usize {
    windows_registry::CURRENT_USER
        .open(r"Software\Leading Edge\Spout")
        .and_then(|k| k.get_u32("MaxSenders"))
        .map(|n| (n as usize).clamp(1, 1000))
        .unwrap_or(DEFAULT_MAX_SENDERS)
}

/// Whether a sender's info block exists (i.e. the sender is alive).
fn sender_alive(name: &str) -> bool {
    let cname = cstr(name);
    match unsafe { OpenFileMappingA(FILE_MAP_READ.0, false, PCSTR(cname.as_ptr().cast())) } {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(_) => false,
    }
}

/// A registered Spout sender with its shared BGRA texture.
pub struct SpoutSender {
    name: String,
    names: SharedMemory,
    info: SharedMemory,
    active: SharedMemory,
    access: HANDLE,
    count: HANDLE,
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
    host: String,
}

// SAFETY: kernel handles and a free-threaded D3D11 texture; used from one
// thread at a time.
unsafe impl Send for SpoutSender {}

impl SpoutSender {
    /// Registers a sender called `name` (or `name_1`, `name_2`… if another
    /// live sender has it) with a `width`×`height` texture.
    pub fn new(
        device: &ID3D11Device,
        name: &str,
        width: u32,
        height: u32,
    ) -> Result<Self, SpoutError> {
        let mut names = SharedMemory::create(SENDER_NAMES, max_senders() * NAME_LEN)?;
        let name = {
            let (_g, buf) = names.lock().ok_or(SpoutError::Locked)?;
            let mut list = read_names(buf);
            // Forget entries whose sender is gone (crashed without cleanup).
            list.retain(|n| sender_alive(n));
            let mut chosen = name.to_string();
            let mut i = 1;
            while list.contains(&chosen) {
                chosen = format!("{name}_{i}");
                i += 1;
            }
            list.push(chosen.clone());
            write_names(buf, &list);
            chosen
        };

        let host = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let texture = create_texture(device, width, height)?;
        let info = SharedMemory::create(&name, INFO_SIZE)?;
        let active = SharedMemory::create(ACTIVE_SENDER, NAME_LEN)?;
        let access_name = cstr(&format!("{name}_SpoutAccessMutex"));
        let count_name = cstr(&format!("{name}_Count_Semaphore"));
        let (access, count) = unsafe {
            (
                CreateMutexA(None, false, PCSTR(access_name.as_ptr().cast()))
                    .map_err(|e| SpoutError::SharedMemory("access mutex".into(), e.to_string()))?,
                CreateSemaphoreA(None, 1, i32::MAX, PCSTR(count_name.as_ptr().cast()))
                    .map_err(|e| SpoutError::SharedMemory("frame count".into(), e.to_string()))?,
            )
        };
        let mut me = Self {
            name,
            names,
            info,
            active,
            access,
            count,
            texture,
            width,
            height,
            host,
        };
        me.write_info()?;
        // The newest sender becomes the default one, as in the SDK.
        if let Some((_g, buf)) = me.active.lock() {
            buf.fill(0);
            let n = me.name.len().min(NAME_LEN - 1);
            buf[..n].copy_from_slice(&me.name.as_bytes()[..n]);
        }
        Ok(me)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn write_info(&mut self) -> Result<(), SpoutError> {
        let handle = shared_handle(&self.texture)?;
        let bytes = encode_info(
            handle,
            self.width,
            self.height,
            DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            &self.host,
        );
        let (_g, buf) = self.info.lock().ok_or(SpoutError::Locked)?;
        buf[..INFO_SIZE].copy_from_slice(&bytes);
        Ok(())
    }

    /// Changes the texture size (receivers pick up the new handle).
    pub fn resize(
        &mut self,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<(), SpoutError> {
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        let texture = create_texture(device, width, height)?;
        let _g = lock_mutex(self.access, LOCK_TIMEOUT_MS);
        self.texture = texture;
        self.width = width;
        self.height = height;
        self.write_info()
    }

    /// Copies `frame` (same size, BGRA) into the shared texture and signals
    /// a new frame. Skips the frame if a receiver holds the texture too long.
    pub fn send(&mut self, ctx: &ID3D11DeviceContext, frame: &ID3D11Texture2D) -> bool {
        let Some(_g) = lock_mutex(self.access, LOCK_TIMEOUT_MS) else {
            return false;
        };
        unsafe {
            ctx.CopyResource(&self.texture, frame);
            // Make the copy visible to other devices before releasing the lock.
            ctx.Flush();
            // Frame counter: take one, give back two (the SDK's SetNewFrame).
            if WaitForSingleObject(self.count, 0) == WAIT_OBJECT_0 {
                let _ = ReleaseSemaphore(self.count, 2, None);
            }
        }
        true
    }

    /// Signals a new frame without changing the picture, so receivers see a
    /// steady frame rate while nothing on the canvas moves.
    pub fn repeat(&mut self) -> bool {
        let Some(_g) = lock_mutex(self.access, LOCK_TIMEOUT_MS) else {
            return false;
        };
        unsafe {
            if WaitForSingleObject(self.count, 0) == WAIT_OBJECT_0 {
                let _ = ReleaseSemaphore(self.count, 2, None);
            }
        }
        true
    }
}

impl Drop for SpoutSender {
    fn drop(&mut self) {
        // Unregister: remove our name and hand "active" to someone else.
        if let Some((_g, buf)) = self.names.lock() {
            let mut list = read_names(buf);
            list.retain(|n| n != &self.name);
            write_names(buf, &list);
            if let Some((_a, active)) = self.active.lock() {
                let current = read_names(active).into_iter().next();
                if current.as_deref() == Some(self.name.as_str()) {
                    active.fill(0);
                    if let Some(first) = list.iter().min() {
                        let n = first.len().min(NAME_LEN - 1);
                        active[..n].copy_from_slice(&first.as_bytes()[..n]);
                    }
                }
            }
        }
        unsafe {
            let _ = CloseHandle(self.access);
            let _ = CloseHandle(self.count);
        }
    }
}

fn create_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, SpoutError> {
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
        MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| SpoutError::Texture(e.to_string()))?;
    tex.ok_or_else(|| SpoutError::Texture("텍스처 없음".into()))
}

fn shared_handle(tex: &ID3D11Texture2D) -> Result<u32, SpoutError> {
    let h = unsafe {
        tex.cast::<IDXGIResource>()
            .and_then(|r| r.GetSharedHandle())
    }
    .map_err(|e| SpoutError::Texture(e.to_string()))?;
    // Legacy share handles are global 32-bit values (the SDK stores a u32).
    Ok(h.0 as usize as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_list_round_trip() {
        let mut buf = vec![0xAAu8; NAME_LEN * 4];
        write_names(
            &mut buf,
            &["zeta".into(), "crewcam-main".into(), "alpha".into()],
        );
        assert_eq!(read_names(&buf), vec!["alpha", "crewcam-main", "zeta"]);
        assert_eq!(buf[3 * NAME_LEN], 0, "list is terminated");
        // Full list: no terminator slot needed.
        let mut small = vec![0u8; NAME_LEN * 2];
        write_names(&mut small, &["b".into(), "a".into(), "c".into()]);
        assert_eq!(read_names(&small), vec!["a", "b"]);
        assert!(read_names(&[0u8; NAME_LEN]).is_empty());
    }

    #[test]
    fn info_layout() {
        let b = encode_info(0x4000_0A42, 1920, 1080, 87, r"C:\crewcam.exe");
        assert_eq!(b.len(), 280);
        assert_eq!(&b[0..4], &[0x42, 0x0A, 0x00, 0x40]);
        assert_eq!(&b[12..16], &87u32.to_le_bytes());
        assert_eq!(&b[16..20], &[0; 4]);
        assert_eq!(&b[276..280], &[0; 4]);
        let info = decode_info(&b).unwrap();
        assert_eq!((info.width, info.height, info.format), (1920, 1080, 87));
        assert_eq!(info.host, r"C:\crewcam.exe");
    }
}
