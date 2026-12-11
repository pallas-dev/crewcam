//! Media frames the Grid agent pushes over its WebSocket.
//!
//! Each binary WebSocket message carries one (or more) frames:
//!
//! ```text
//! off  size  field
//!   0    8   magic ff ff ff ff ff ff ff ff
//!   8    2   version (1)
//!  10    2   header length after the magic (69)
//!  12    4   extra payload bytes past `payload length` (seen on audio
//!            frames of transcoded rungs, e.g. 15); part of the payload
//!  16    4   payload length
//!  20    8   global sequence number
//!  28    8   per-track sequence number
//!  48    1   kind: 'I' video keyframe, 'P' video, 'A' audio
//!  49    7   PTS in 100 ns units
//!  69    8   f64 wall clock (unix seconds) when the frame was produced
//!  77        payload: H.264 Annex B (video) or ADTS AAC (audio)
//! ```
//! All integers are little-endian. Worked out from captured 1080p60 streams
//! (2026-12); fields crewcam does not use are left out.

use thiserror::Error;

const MAGIC: [u8; 8] = [0xff; 8];
const FIXED_HEADER: usize = 12;
/// Smallest header length that still holds every field we read.
const MIN_HEADER: usize = 77;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    VideoKey,
    Video,
    Audio,
    Other(u8),
}

impl FrameKind {
    pub fn is_video(self) -> bool {
        matches!(self, FrameKind::VideoKey | FrameKind::Video)
    }
}

/// One frame, borrowing its payload from the message it came in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame<'a> {
    pub kind: FrameKind,
    pub sequence: u64,
    /// Presentation timestamp in 100 ns units.
    pub pts: u64,
    /// Unix-seconds stamp carried in the frame. Its origin (encoder, relay or
    /// agent) is unknown, so do not use it to measure latency.
    pub wall_clock: f64,
    pub payload: &'a [u8],
}

impl Frame<'_> {
    /// PTS in seconds.
    pub fn pts_seconds(&self) -> f64 {
        self.pts as f64 / 10_000_000.0
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FrameError {
    #[error("프레임 시작 표시가 없어요")]
    BadMagic,
    #[error("프레임이 잘렸어요 (필요 {need}바이트, 남은 {have}바이트)")]
    Truncated { need: usize, have: usize },
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

/// Parses the frame at the start of `buf`; returns it and the bytes it used.
pub fn parse_frame(buf: &[u8]) -> Result<(Frame<'_>, usize), FrameError> {
    if buf.len() < FIXED_HEADER {
        return Err(FrameError::Truncated {
            need: FIXED_HEADER,
            have: buf.len(),
        });
    }
    if buf[..8] != MAGIC {
        return Err(FrameError::BadMagic);
    }
    let header = 8 + u16::from_le_bytes([buf[10], buf[11]]) as usize;
    let header = header.max(MIN_HEADER);
    if buf.len() < header {
        return Err(FrameError::Truncated {
            need: header,
            have: buf.len(),
        });
    }
    let len = u32_at(buf, 16) as usize + u32_at(buf, 12) as usize;
    let total = header + len;
    if buf.len() < total {
        return Err(FrameError::Truncated {
            need: total,
            have: buf.len(),
        });
    }
    let kind = match buf[48] {
        b'I' => FrameKind::VideoKey,
        b'P' => FrameKind::Video,
        b'A' => FrameKind::Audio,
        other => FrameKind::Other(other),
    };
    let frame = Frame {
        kind,
        sequence: u64_at(buf, 20),
        pts: u64_at(buf, 48) >> 8,
        wall_clock: f64::from_le_bytes(buf[69..77].try_into().unwrap()),
        payload: &buf[header..total],
    };
    Ok((frame, total))
}

/// Iterates the frames in one WebSocket message.
pub fn frames(mut buf: &[u8]) -> impl Iterator<Item = Result<Frame<'_>, FrameError>> {
    std::iter::from_fn(move || {
        if buf.is_empty() {
            return None;
        }
        match parse_frame(buf) {
            Ok((f, used)) => {
                buf = &buf[used..];
                Some(Ok(f))
            }
            Err(e) => {
                buf = &[];
                Some(Err(e))
            }
        }
    })
}

/// NAL units of an Annex B byte stream (start codes stripped).
pub fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts
        .iter()
        .skip(1)
        .map(|&s| {
            // Back up over the start code, including a 4-byte one's extra zero.
            let mut e = s - 3;
            if e > 0 && data[e - 1] == 0 {
                e -= 1;
            }
            e
        })
        .chain(std::iter::once(data.len()))
        .collect();
    starts
        .into_iter()
        .zip(ends)
        .map(move |(s, e)| &data[s..e.max(s)])
}

/// What crewcam needs from an H.264 sequence parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub width: u32,
    pub height: u32,
}

struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    /// Strips emulation-prevention bytes (`00 00 03`).
    fn new(rbsp: &[u8]) -> Self {
        let mut data = Vec::with_capacity(rbsp.len());
        let mut zeros = 0;
        for &b in rbsp {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let v = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(v as u32)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |acc, _| Some((acc << 1) | self.bit()?))
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }

    fn se(&mut self) -> Option<i32> {
        let k = self.ue()? as i64;
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) } as i32)
    }

    fn skip_scaling_list(&mut self, size: usize) -> Option<()> {
        let (mut last, mut next) = (8i32, 8i32);
        for _ in 0..size {
            if next != 0 {
                next = (last + self.se()? + 256) % 256;
            }
            if next != 0 {
                last = next;
            }
        }
        Some(())
    }
}

/// Parses an SPS NAL unit (with its 1-byte NAL header).
pub fn parse_sps(nal: &[u8]) -> Option<SpsInfo> {
    if nal.first()? & 0x1f != 7 {
        return None;
    }
    let mut r = Bits::new(&nal[1..]);
    let profile_idc = r.bits(8)? as u8;
    r.bits(8)?; // constraint flags
    let level_idc = r.bits(8)? as u8;
    r.ue()?; // seq_parameter_set_id
    let mut chroma_format_idc = 1;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc == 3 {
            r.bit()?; // separate_colour_plane_flag
        }
        r.ue()?; // bit_depth_luma_minus8
        r.ue()?; // bit_depth_chroma_minus8
        r.bit()?; // qpprime_y_zero_transform_bypass_flag
        if r.bit()? == 1 {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.bit()? == 1 {
                    r.skip_scaling_list(if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num_minus4
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.bit()?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = r.ue()? + 1;
    let height_map_units = r.ue()? + 1;
    let frame_mbs_only = r.bit()?;
    if frame_mbs_only == 0 {
        r.bit()?; // mb_adaptive_frame_field_flag
    }
    r.bit()?; // direct_8x8_inference_flag
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.bit()? == 1 {
        (cl, cr, ct, cb) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
    }
    let (sub_w, sub_h) = match chroma_format_idc {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let (unit_x, unit_y) = if chroma_format_idc == 0 {
        (1, 2 - frame_mbs_only)
    } else {
        (sub_w, sub_h * (2 - frame_mbs_only))
    };
    Some(SpsInfo {
        profile_idc,
        level_idc,
        width: (width_mbs * 16).checked_sub(unit_x * (cl + cr))?,
        height: ((2 - frame_mbs_only) * height_map_units * 16).checked_sub(unit_y * (ct + cb))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPS from a real 1080p60 Grid stream (High profile, level 4.2, cropped 1088→1080).
    const SPS_1080P: &[u8] = &[
        0x67, 0x64, 0x00, 0x2a, 0xac, 0x2b, 0x20, 0x0f, 0x00, 0x44, 0xfc, 0xb8, 0x0b, 0x50, 0x10,
        0x10, 0x14, 0x00, 0x00, 0x0f, 0xa0, 0x00, 0x07, 0x53, 0x03, 0x80, 0x00, 0x00, 0x7a, 0x12,
        0x00, 0x00, 0x0f, 0x42, 0x41, 0xbb, 0xcb, 0x82, 0x80,
    ];

    fn frame_bytes(kind: u8, seq: u64, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 77];
        b[..8].copy_from_slice(&MAGIC);
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&69u16.to_le_bytes());
        b[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        b[20..28].copy_from_slice(&seq.to_le_bytes());
        b[48..56].copy_from_slice(&((pts << 8) | kind as u64).to_le_bytes());
        b[69..77].copy_from_slice(&1_796_997_749.5f64.to_le_bytes());
        b.extend_from_slice(payload);
        b
    }

    #[test]
    fn parses_frame_header() {
        let mut msg = frame_bytes(b'I', 7, 99_226_000_672, &[0, 0, 0, 1, 0x65, 0xaa]);
        msg.extend(frame_bytes(b'A', 8, 99_225_000_000, &[0xff, 0xf1]));
        let got: Vec<_> = frames(&msg).collect::<Result<_, _>>().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].kind, FrameKind::VideoKey);
        assert_eq!(got[0].sequence, 7);
        assert_eq!(got[0].pts, 99_226_000_672);
        assert_eq!(got[0].wall_clock, 1_796_997_749.5);
        assert_eq!(got[0].payload, &[0, 0, 0, 1, 0x65, 0xaa]);
        assert_eq!(got[1].kind, FrameKind::Audio);
        assert!(!got[1].kind.is_video());
    }

    #[test]
    fn extra_bytes_belong_to_the_payload() {
        let mut msg = frame_bytes(b'A', 1, 1, &[1, 2, 3, 4, 5]);
        // Declare 3 bytes of payload + 2 extra.
        msg[16..20].copy_from_slice(&3u32.to_le_bytes());
        msg[12..16].copy_from_slice(&2u32.to_le_bytes());
        msg.extend(frame_bytes(b'P', 2, 2, &[9]));
        let got: Vec<_> = frames(&msg).collect::<Result<_, _>>().unwrap();
        assert_eq!(got[0].payload, &[1, 2, 3, 4, 5]);
        assert_eq!(got[1].payload, &[9]);
    }

    #[test]
    fn rejects_bad_or_short_frames() {
        assert_eq!(parse_frame(&[0u8; 80]).unwrap_err(), FrameError::BadMagic);
        let f = frame_bytes(b'P', 1, 1, &[1, 2, 3, 4]);
        assert!(matches!(
            parse_frame(&f[..f.len() - 1]),
            Err(FrameError::Truncated { .. })
        ));
    }

    #[test]
    fn splits_annex_b() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4,
        ];
        let nals: Vec<&[u8]> = nal_units(&data).collect();
        assert_eq!(nals, vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4]]);
    }

    #[test]
    fn sps_1080p() {
        let sps = parse_sps(SPS_1080P).unwrap();
        assert_eq!((sps.width, sps.height), (1920, 1080));
        assert_eq!((sps.profile_idc, sps.level_idc), (100, 42));
    }
}
