//! `Windows.Media.FaceAnalysis.FaceDetector` wrapper.

use crate::{FaceError, Image, Rect};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, BitmapSize, SoftwareBitmap},
    Media::FaceAnalysis::FaceDetector,
    Security::Cryptography::CryptographicBuffer,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
};

fn init_err(e: windows::core::Error) -> FaceError {
    FaceError::Init(e.message().to_string())
}

fn detect_err(e: windows::core::Error) -> FaceError {
    FaceError::Detect(e.message().to_string())
}

pub struct WinDetector {
    inner: FaceDetector,
}

impl WinDetector {
    pub fn new(min_face_px: u32) -> Result<Self, FaceError> {
        // Fine if the thread is already in the MTA (e.g. the decoder's COM init).
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        if !FaceDetector::IsSupported().map_err(init_err)? {
            return Err(FaceError::Unsupported);
        }
        if !FaceDetector::IsBitmapPixelFormatSupported(BitmapPixelFormat::Gray8)
            .map_err(init_err)?
        {
            return Err(FaceError::Unsupported);
        }
        let inner = FaceDetector::CreateAsync()
            .and_then(|op| op.join())
            .map_err(init_err)?;
        let min = min_face_px.max(8);
        inner
            .SetMinDetectableFaceSize(BitmapSize {
                Width: min,
                Height: min,
            })
            .map_err(init_err)?;
        Ok(Self { inner })
    }

    pub fn detect(&mut self, image: &Image) -> Result<Vec<Rect>, FaceError> {
        let (w, h) = (image.width, image.height);
        if w == 0 || h == 0 || image.bgra.len() < (w * h * 4) as usize {
            return Ok(Vec::new());
        }
        let gray: Vec<u8> = image
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .take((w * h) as usize)
            .map(|p| ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8)
            .collect();
        let bitmap = SoftwareBitmap::Create(BitmapPixelFormat::Gray8, w as i32, h as i32)
            .map_err(detect_err)?;
        let buffer = CryptographicBuffer::CreateFromByteArray(&gray).map_err(detect_err)?;
        bitmap.CopyFromBuffer(&buffer).map_err(detect_err)?;
        let faces = self
            .inner
            .DetectFacesAsync(&bitmap)
            .and_then(|op| op.join())
            .map_err(detect_err)?;
        let (fw, fh) = (w as f32, h as f32);
        let mut out = Vec::new();
        for i in 0..faces.Size().map_err(detect_err)? {
            let b = faces
                .GetAt(i)
                .and_then(|f| f.FaceBox())
                .map_err(detect_err)?;
            out.push(Rect {
                x: b.X as f32 / fw,
                y: b.Y as f32 / fh,
                w: b.Width as f32 / fw,
                h: b.Height as f32 / fh,
            });
        }
        Ok(out)
    }
}
