//! Minimal Spout2 receiver, written from the Spout SDK sources, for checking
//! crewcam's sender from another process.
//!
//! ```text
//! cargo run -p crewcam-output --example spout_receive -- [sender] [out.png]
//! ```
//!
//! Lists senders, reads the chosen one's info, measures the frame rate from
//! its frame counter and saves the shared texture (with alpha) as PNG.

use crewcam_output::spout::{decode_info, read_names};
use std::ffi::CString;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Memory::{
    FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingA,
    UnmapViewOfFile, VirtualQuery,
};
use windows::Win32::System::Threading::{
    MUTEX_ALL_ACCESS, OpenMutexW, OpenSemaphoreW, ReleaseMutex, ReleaseSemaphore,
    SEMAPHORE_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::{HSTRING, PCSTR};

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// Reads `len` bytes of an existing named shared memory block, under its lock.
fn read_shared(name: &str, len: usize) -> Option<Vec<u8>> {
    unsafe {
        let n = c(name);
        let map = OpenFileMappingA(FILE_MAP_ALL_ACCESS.0, false, PCSTR(n.as_ptr().cast())).ok()?;
        let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
        let mutex = OpenMutexW(
            MUTEX_ALL_ACCESS,
            false,
            &HSTRING::from(format!("{name}_mutex")),
        )
        .ok();
        let locked = mutex.is_some_and(|m| {
            let r = WaitForSingleObject(m, 67);
            r == WAIT_OBJECT_0 || r == WAIT_ABANDONED
        });
        // Another Spout app may have made the block smaller than asked for.
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let size = VirtualQuery(
            Some(view.Value),
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        let len = if size == 0 {
            0
        } else {
            len.min(mbi.RegionSize)
        };
        let out = (!view.Value.is_null())
            .then(|| std::slice::from_raw_parts(view.Value.cast::<u8>(), len).to_vec());
        if let (true, Some(m)) = (locked, mutex) {
            let _ = ReleaseMutex(m);
        }
        if let Some(m) = mutex {
            let _ = CloseHandle(m);
        }
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(map);
        out
    }
}

/// The SDK's GetNewFrame: peek the semaphore count without changing it.
fn frame_count(sem: HANDLE) -> Option<i32> {
    unsafe {
        if WaitForSingleObject(sem, 0) != WAIT_OBJECT_0 {
            return None;
        }
        let mut prev = 0;
        ReleaseSemaphore(sem, 1, Some(&mut prev)).ok()?;
        Some(prev + 1)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let names = read_shared("SpoutSenderNames", 64 * 256)
        .map(|b| read_names(&b))
        .unwrap_or_default();
    println!("senders: {names:?}");
    let active = read_shared("ActiveSenderName", 256)
        .map(|b| read_names(&b))
        .unwrap_or_default();
    println!("active: {:?}", active.first());
    let name = args
        .first()
        .cloned()
        .or_else(|| active.first().cloned())
        .expect("no sender");
    let info = read_shared(&name, 280)
        .and_then(|b| decode_info(&b))
        .expect("sender info");
    println!(
        "{name}: handle 0x{:X}, {}x{}, format {}, host {}",
        info.handle, info.width, info.height, info.format, info.host
    );

    unsafe {
        // Frame rate from the frame counter.
        let sem = OpenSemaphoreW(
            SEMAPHORE_ALL_ACCESS,
            false,
            &HSTRING::from(format!("{name}_Count_Semaphore")),
        )
        .expect("frame count semaphore");
        let a = frame_count(sem).unwrap_or(0);
        let t0 = Instant::now();
        std::thread::sleep(Duration::from_secs(2));
        let b = frame_count(sem).unwrap_or(0);
        println!(
            "frames: {} in {:.1}s ({:.1} fps)",
            b - a,
            t0.elapsed().as_secs_f32(),
            (b - a) as f32 / t0.elapsed().as_secs_f32()
        );
        let _ = CloseHandle(sem);

        // Open the shared texture on our own device, like any receiver.
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .expect("device");
        let (device, ctx) = (device.unwrap(), ctx.unwrap());
        let mut shared: Option<ID3D11Texture2D> = None;
        device
            .OpenSharedResource(HANDLE(info.handle as usize as *mut _), &mut shared)
            .expect("OpenSharedResource");
        let shared = shared.unwrap();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        shared.GetDesc(&mut desc);
        println!(
            "opened shared texture {}x{} format {:?}",
            desc.Width, desc.Height, desc.Format
        );

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..desc
        };
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .expect("staging");
        let staging = staging.unwrap();

        let access = OpenMutexW(
            MUTEX_ALL_ACCESS,
            false,
            &HSTRING::from(format!("{name}_SpoutAccessMutex")),
        )
        .ok();
        if let Some(a) = access {
            WaitForSingleObject(a, 67);
        }
        ctx.CopyResource(&staging, &shared);
        ctx.Flush();
        if let Some(a) = access {
            let _ = ReleaseMutex(a);
            let _ = CloseHandle(a);
        }
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .expect("map");
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            let row = std::slice::from_raw_parts(
                map.pData.cast::<u8>().add(y * map.RowPitch as usize),
                w * 4,
            );
            for x in 0..w {
                let p = &row[x * 4..x * 4 + 4];
                rgba[(y * w + x) * 4..(y * w + x) * 4 + 4]
                    .copy_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        ctx.Unmap(&staging, 0);
        let opaque = rgba.chunks(4).filter(|p| p[3] == 255).count();
        println!(
            "opaque pixels: {:.1}% (rest transparent)",
            opaque as f64 * 100.0 / (w * h) as f64
        );
        if let Some(out) = args.get(1) {
            image::RgbaImage::from_raw(w as u32, h as u32, rgba)
                .unwrap()
                .save(out)
                .expect("save");
            println!("saved {out}");
        }
    }
}
