//! NV12 → BGRA conversion with downscaling, for previews.

/// A borrowed NV12 image: a full-resolution Y plane followed (at `uv_offset`)
/// by an interleaved half-resolution UV plane, both with `pitch` bytes/row.
#[derive(Debug, Clone, Copy)]
pub struct Nv12<'a> {
    pub data: &'a [u8],
    pub pitch: usize,
    /// Visible size (cropping coded padding such as 1088 → 1080).
    pub width: u32,
    pub height: u32,
    /// Byte offset of the UV plane in `data`.
    pub uv_offset: usize,
}

/// BT.709 limited-range YUV → BGRA, integer math.
#[inline]
fn yuv_to_bgra(y: i32, u: i32, v: i32) -> [u8; 4] {
    let c = 298 * (y - 16);
    let d = u - 128;
    let e = v - 128;
    let clamp = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [
        clamp(c + 541 * d),
        clamp(c - 55 * d - 136 * e),
        clamp(c + 459 * e),
        255,
    ]
}

/// A region of a frame in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl PixelRect {
    /// The region clipped to a `width`×`height` frame (at least 1×1).
    pub fn clamp_to(self, width: u32, height: u32) -> PixelRect {
        let x = self.x.min(width.saturating_sub(1));
        let y = self.y.min(height.saturating_sub(1));
        PixelRect {
            x,
            y,
            w: self.w.clamp(1, width - x),
            h: self.h.clamp(1, height - y),
        }
    }
}

/// Source footprint `[start, end)` of output cell `i` of `n` over `len`
/// source samples starting at `offset`, and two sample points inside it.
#[inline]
fn taps(i: usize, n: usize, offset: usize, len: usize, limit: usize) -> (usize, usize) {
    let a = offset + i * len / n;
    let b = (offset + (i + 1) * len / n).max(a + 1);
    (a + (b - a) / 4, (a + (b - a) * 3 / 4).min(limit - 1))
}

/// Converts the `crop` region of `src` to `out_w`×`out_h` BGRA. Each output
/// pixel averages a 2×2 grid of source samples spread over its footprint,
/// which keeps text and edges from shimmering at 3–4× reduction.
pub fn nv12_crop_to_bgra(src: &Nv12<'_>, crop: PixelRect, out_w: u32, out_h: u32) -> Vec<u8> {
    let (sw, sh) = (src.width.max(1), src.height.max(1));
    let crop = crop.clamp_to(sw, sh);
    let (ow, oh) = (out_w.max(1) as usize, out_h.max(1) as usize);
    let mut out = vec![0u8; ow * oh * 4];
    let (y_plane, uv_plane) = src.data.split_at(src.uv_offset.min(src.data.len()));
    let pitch = src.pitch;
    let y_at = |x: usize, y: usize| y_plane.get(y * pitch + x).copied().unwrap_or(16) as i32;
    let uv_at = |x: usize, y: usize| {
        let i = (y / 2) * pitch + (x / 2) * 2;
        (
            uv_plane.get(i).copied().unwrap_or(128) as i32,
            uv_plane.get(i + 1).copied().unwrap_or(128) as i32,
        )
    };
    let (cx, cy, cw, ch) = (
        crop.x as usize,
        crop.y as usize,
        crop.w as usize,
        crop.h as usize,
    );
    let xs: Vec<(usize, usize)> = (0..ow)
        .map(|ox| taps(ox, ow, cx, cw, sw as usize))
        .collect();
    for oy in 0..oh {
        let (ya, yb) = taps(oy, oh, cy, ch, sh as usize);
        let row = &mut out[oy * ow * 4..(oy + 1) * ow * 4];
        for (ox, &(xa, xb)) in xs.iter().enumerate() {
            let yv = (y_at(xa, ya) + y_at(xb, ya) + y_at(xa, yb) + y_at(xb, yb) + 2) / 4;
            let (u, v) = uv_at((xa + xb) / 2, (ya + yb) / 2);
            row[ox * 4..ox * 4 + 4].copy_from_slice(&yuv_to_bgra(yv, u, v));
        }
    }
    out
}

/// Converts `src` to BGRA at `out_width` wide (height keeps the aspect ratio).
/// Never upscales.
pub fn nv12_to_bgra_scaled(src: &Nv12<'_>, out_width: u32) -> (u32, u32, Vec<u8>) {
    let (sw, sh) = (src.width.max(1), src.height.max(1));
    let ow = out_width.clamp(1, sw);
    let oh = ((sh * ow + sw / 2) / sw).max(1);
    let full = PixelRect {
        x: 0,
        y: 0,
        w: sw,
        h: sh,
    };
    (ow, oh, nv12_crop_to_bgra(src, full, ow, oh))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, pitch: usize, y: u8, u: u8, v: u8) -> Vec<u8> {
        let rows = h.div_ceil(2) * 2;
        let mut d = vec![y; pitch * rows];
        d.extend((0..pitch * rows / 2).map(|i| if i % 2 == 0 { u } else { v }));
        let _ = w;
        d
    }

    #[test]
    fn colors() {
        assert_eq!(yuv_to_bgra(16, 128, 128), [0, 0, 0, 255]);
        assert_eq!(yuv_to_bgra(235, 128, 128), [255, 255, 255, 255]);
        // BT.709 red (R=255,G=0,B=0) ≈ Y 63, U 102, V 240.
        let [b, g, r, _] = yuv_to_bgra(63, 102, 240);
        assert!(r > 240 && g < 15 && b < 15, "{r} {g} {b}");
    }

    #[test]
    fn scales_and_crops_padding() {
        // 64×36 visible inside a 64×40 coded frame with 80-byte pitch.
        let (w, h, pitch, coded_h) = (64, 36, 80, 40);
        let data = solid(w, coded_h, pitch, 235, 128, 128);
        let src = Nv12 {
            data: &data,
            pitch,
            width: w as u32,
            height: h as u32,
            uv_offset: pitch * coded_h,
        };
        let (ow, oh, px) = nv12_to_bgra_scaled(&src, 16);
        assert_eq!((ow, oh), (16, 9));
        assert_eq!(px.len(), 16 * 9 * 4);
        assert!(px.chunks(4).all(|p| p == [255, 255, 255, 255]));
    }

    #[test]
    fn never_upscales() {
        let data = solid(8, 8, 8, 16, 128, 128);
        let src = Nv12 {
            data: &data,
            pitch: 8,
            width: 8,
            height: 8,
            uv_offset: 64,
        };
        let (ow, oh, _) = nv12_to_bgra_scaled(&src, 100);
        assert_eq!((ow, oh), (8, 8));
    }

    /// Left half black, right half white (8×4, pitch 8).
    fn halves() -> Vec<u8> {
        let mut d = Vec::new();
        for _ in 0..4 {
            d.extend([16u8; 4]);
            d.extend([235u8; 4]);
        }
        d.extend([128u8; 16]); // neutral chroma
        d
    }

    #[test]
    fn crops_the_requested_region() {
        let data = halves();
        let src = Nv12 {
            data: &data,
            pitch: 8,
            width: 8,
            height: 4,
            uv_offset: 32,
        };
        let right = PixelRect {
            x: 4,
            y: 0,
            w: 4,
            h: 4,
        };
        let px = nv12_crop_to_bgra(&src, right, 2, 2);
        assert!(px.chunks(4).all(|p| p == [255, 255, 255, 255]));
        let left = PixelRect {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
        };
        let px = nv12_crop_to_bgra(&src, left, 4, 4);
        assert!(px.chunks(4).all(|p| p == [0, 0, 0, 255]));
        // Out-of-frame crops are clipped, not a panic.
        let off = PixelRect {
            x: 100,
            y: 100,
            w: 50,
            h: 50,
        };
        assert_eq!(nv12_crop_to_bgra(&src, off, 3, 3).len(), 3 * 3 * 4);
    }
}
