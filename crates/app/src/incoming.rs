//! Takes in a broadcast on a thread of its own, so that what the decoder has
//! no time for yet is known, and can be skipped instead of dragged along.

use crewcam_source_soop::{
    grid::{GridError, GridEvent, GridSession},
    media::{self, FrameKind},
};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

/// This far behind (in pts units), what is waiting is skipped up to its last
/// keyframe.
const BEHIND: u64 = 15_000_000;
/// Anything beyond is another timeline.
const JUMP: u64 = 300_000_000;

/// Some frames of a broadcast, as they came.
pub struct Packet {
    pub data: Vec<u8>,
    /// Pts of its first and last video frame.
    span: Option<(u64, u64)>,
    key: bool,
}

impl Packet {
    fn new(data: Vec<u8>) -> Self {
        let (mut span, mut key) = (None::<(u64, u64)>, false);
        for f in media::frames(&data).flatten().filter(|f| f.kind.is_video()) {
            span = Some((span.map_or(f.pts, |s| s.0), f.pts));
            key |= f.kind == FrameKind::VideoKey;
        }
        Self { data, span, key }
    }
}

/// What comes next.
pub enum Next {
    Packet(Packet),
    /// The same, after skipping some: decoding starts over at its keyframe.
    Jump(Packet),
    Nothing,
}

pub struct Incoming {
    packets: Receiver<Result<Packet, GridError>>,
    waiting: VecDeque<Packet>,
}

impl Incoming {
    /// Goes on until this is dropped or the broadcast ends.
    pub fn start(mut session: GridSession, id: &str) -> std::io::Result<Self> {
        let (tx, packets) = mpsc::channel();
        thread::Builder::new()
            .name(format!("receive-{id}"))
            .spawn(move || {
                loop {
                    let packet = match session.next(Duration::from_millis(200)) {
                        Ok(Some(GridEvent::Media(data))) => Ok(Packet::new(data)),
                        // Nothing to hand over: still, is anybody there?
                        Ok(_) => Ok(Packet::new(Vec::new())),
                        Err(e) => Err(e),
                    };
                    let over = packet.is_err();
                    if tx.send(packet).is_err() {
                        session.close();
                        return;
                    }
                    if over {
                        return;
                    }
                }
            })?;
        Ok(Self {
            packets,
            waiting: VecDeque::new(),
        })
    }

    /// Waits for more for up to `most`.
    pub fn next(&mut self, most: Duration) -> Result<Next, GridError> {
        while let Ok(p) = self.packets.try_recv() {
            self.waiting.push_back(p?);
        }
        if self.waiting.is_empty() {
            match self.packets.recv_timeout(most) {
                Ok(p) => self.waiting.push_back(p?),
                Err(RecvTimeoutError::Timeout) => return Ok(Next::Nothing),
                Err(RecvTimeoutError::Disconnected) => return Err(GridError::BroadcastEnded),
            }
        }
        let skip = to_skip(self.waiting.iter().map(|p| (p.span, p.key)));
        self.waiting.drain(..skip);
        Ok(match self.waiting.pop_front() {
            Some(p) if skip > 0 => Next::Jump(p),
            Some(p) => Next::Packet(p),
            None => Next::Nothing,
        })
    }
}

/// How many of the packets waiting (span of pts, has a keyframe) to leave out.
fn to_skip(waiting: impl DoubleEndedIterator<Item = (Option<(u64, u64)>, bool)> + Clone) -> usize {
    let mut spans = waiting.clone().filter_map(|(span, _)| span);
    let Some((first, last)) = spans.next() else {
        return 0;
    };
    let last = spans.next_back().map_or(last, |s| s.1);
    let behind = last.saturating_sub(first);
    if !(BEHIND..JUMP).contains(&behind) {
        return 0;
    }
    let mut at = 0;
    for (i, (_, key)) in waiting.enumerate() {
        if key {
            at = i;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet every half a second, with a keyframe in every `n`th.
    fn packets(count: u64, n: u64) -> Vec<(Option<(u64, u64)>, bool)> {
        (0..count)
            .map(|i| {
                let from = i * 5_000_000;
                (Some((from, from + 4_800_000)), i % n == 0)
            })
            .collect()
    }

    #[test]
    fn only_what_is_far_behind_is_skipped() {
        let skip = |p: Vec<_>| to_skip(p.into_iter());
        assert_eq!(skip(vec![]), 0);
        assert_eq!(skip(vec![(None, false)]), 0);
        assert_eq!(skip(packets(2, 1)), 0);
        // To the last keyframe there is.
        assert_eq!(skip(packets(7, 4)), 4);
        assert_eq!(skip(packets(7, 3)), 6);
        // None but the one it starts with: no way around.
        assert_eq!(skip(packets(7, 10)), 0);
        // A broadcast that started over is not behind.
        let mut p = packets(2, 2);
        p.push((Some((900_000_000, 900_000_001)), true));
        assert_eq!(skip(p), 0);
    }
}
