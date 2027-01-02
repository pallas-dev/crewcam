//! Discord's local RPC pipe: little-endian opcode and length, then JSON.

use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::PeekNamedPipe;

pub const HANDSHAKE: u32 = 0;
pub const FRAME: u32 = 1;
pub const CLOSE: u32 = 2;
pub const PING: u32 = 3;
pub const PONG: u32 = 4;

/// Discord's messages are a few KB; anything this long is not Discord.
const MAX_LEN: usize = 4 * 1024 * 1024;
/// The pipe's other end may learn who we are, but not act as us.
const SECURITY_IDENTIFICATION: u32 = 1 << 16;

/// A connection to the Discord app. Nothing here waits for Discord: a pipe
/// opened this way cannot be read and written at once, so it is only read
/// when something is there.
pub struct Pipe {
    file: File,
    buf: Vec<u8>,
}

impl Pipe {
    /// Connects to the first Discord found (stable, PTB and Canary may run
    /// side by side); `None` when there is none.
    pub fn open(prefix: &str) -> Option<Self> {
        (0..10).find_map(|n| {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(format!("{prefix}{n}"))
                .ok()?;
            let buf = Vec::new();
            Some(Self { file, buf })
        })
    }

    pub fn send(&mut self, op: u32, body: &Value) -> io::Result<()> {
        self.file.write_all(&encode(op, body))
    }

    /// The next message, if one has fully arrived. An error means the
    /// connection is over.
    pub fn poll(&mut self) -> io::Result<Option<(u32, Value)>> {
        if let Some(m) = decode(&mut self.buf)? {
            return Ok(Some(m));
        }
        let mut waiting = 0u32;
        let handle = HANDLE(self.file.as_raw_handle());
        unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut waiting), None) }
            .map_err(io::Error::from)?;
        if waiting == 0 {
            return Ok(None);
        }
        let start = self.buf.len();
        self.buf.resize(start + waiting as usize, 0);
        let n = self.file.read(&mut self.buf[start..])?;
        self.buf.truncate(start + n);
        decode(&mut self.buf)
    }
}

pub fn encode(op: u32, body: &Value) -> Vec<u8> {
    let body = body.to_string();
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

/// Takes one whole message off the front of `buf`.
pub fn decode(buf: &mut Vec<u8>) -> io::Result<Option<(u32, Value)>> {
    let Some(head) = buf.first_chunk::<8>() else {
        return Ok(None);
    };
    let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (op, len) = (word(0), word(4) as usize);
    if len > MAX_LEN {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if buf.len() < 8 + len {
        return Ok(None);
    }
    let body = serde_json::from_slice(&buf[8..8 + len]).map_err(io::Error::from);
    buf.drain(..8 + len);
    Ok(Some((op, body?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_survive_being_split_and_joined() {
        let (a, b) = (json!({"cmd": "안녕"}), json!({"v": 1}));
        let bytes = [encode(FRAME, &a), encode(CLOSE, &b)].concat();
        let (mut buf, mut got) = (Vec::new(), Vec::new());
        for byte in bytes {
            buf.push(byte);
            while let Some(m) = decode(&mut buf).unwrap() {
                got.push(m);
            }
        }
        assert_eq!(got, [(FRAME, a), (CLOSE, b)]);
        assert!(buf.is_empty());
    }

    #[test]
    fn nonsense_ends_the_connection() {
        let mut long = [1u32.to_le_bytes(), u32::MAX.to_le_bytes()].concat();
        assert!(decode(&mut long).is_err());
        let mut broken = [&1u32.to_le_bytes()[..], &2u32.to_le_bytes(), b"{]"].concat();
        assert!(decode(&mut broken).is_err());
    }
}
