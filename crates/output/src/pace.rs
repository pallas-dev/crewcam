//! When to show each frame of a source, so that motion stays even although
//! frames arrive in bursts, late, or a little off the output's 60 Hz grid.

use std::time::Duration;

/// Output frame interval in seconds: 60 fps.
pub const TICK: f64 = 1.0 / 60.0;
/// How long a frame is held after its pts says it is due, at least. Most
/// sources deliver within about 100–150 ms (p95); see `grid_probe --timing`.
pub const MIN_DELAY: Duration = Duration::from_millis(200);
/// The delay grows up to this for sources that deliver later than that.
const MAX_DELAY: f64 = 0.8;
/// Kept on top of the latest arrival seen.
const MARGIN: f64 = 0.035;
/// Lateness this far beyond the usual means the stream stalled or restarted:
/// the clock starts over instead of rushing through stale frames.
const RESYNC_SECS: f64 = 1.5;
/// How fast the clock may drift later on its own (seconds per second), so a
/// source clock that runs a little slow does not grow the delay forever.
const CLOCK_RELAX: f64 = 0.002;
/// How fast a grown delay goes back (seconds per second): one frame skipped
/// every four seconds.
const DELAY_RELAX: f64 = 0.004;
/// A frame may be shown this many ticks before or after it is due. Together
/// well over one tick, so a source running at 60 fps settles on one tick per
/// frame instead of flipping between none and two, and one with uneven
/// timestamps still gets all of its frames on screen.
const EARLY: f64 = 0.75;
const LATE: f64 = 2.25;

/// Maps a source's pts to local time. The frame that arrived earliest
/// relative to its pts sets the offset; the rest wait until they line up with
/// it, plus a delay that covers how late frames have been arriving.
#[derive(Debug, Clone)]
pub struct Clock {
    /// Local seconds minus pts seconds for the earliest frame.
    offset: Option<f64>,
    last: f64,
    delay: f64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            offset: None,
            last: 0.0,
            delay: MIN_DELAY.as_secs_f64(),
        }
    }
}

impl Clock {
    /// Records a frame arriving at `now`; false when the clock started over
    /// (frames queued before are on the old timeline).
    pub fn arrive(&mut self, pts: u64, now: f64) -> bool {
        let lag = now - pts as f64 / 1e7;
        let passed = (now - self.last).max(0.0);
        self.last = now;
        match self.offset {
            Some(o) if lag - o < RESYNC_SECS => {
                let offset = (o + passed * CLOCK_RELAX).min(lag);
                self.offset = Some(offset);
                self.delay = (self.delay - passed * DELAY_RELAX)
                    .max(lag - offset + MARGIN)
                    .clamp(MIN_DELAY.as_secs_f64(), MAX_DELAY);
                true
            }
            _ => {
                self.offset = Some(lag);
                false
            }
        }
    }

    /// Local time at which the frame with `pts` is shown.
    pub fn due(&self, pts: u64) -> f64 {
        pts as f64 / 1e7 + self.offset.unwrap_or(0.0) + self.delay
    }

    /// Frames a 60 fps source may have waiting.
    pub fn room(&self) -> usize {
        (self.delay / TICK).ceil() as usize + 6
    }
}

/// Picks the output tick for each frame: as many ticks after the last one as
/// their pts are apart, kept close to when it is due.
#[derive(Debug, Default)]
pub struct Pacer {
    /// The frame on screen: its pts and the tick it came on.
    shown: Option<(u64, f64)>,
}

/// What to do with the frame that is next in line.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    Show,
    /// Behind: on to the frame after it.
    Skip,
}

impl Pacer {
    /// For the tick at `now`, a frame `due` at some time, with `following`
    /// being when the one after it is due.
    pub fn step(&self, now: f64, pts: u64, due: f64, following: Option<f64>) -> Step {
        if now - due > LATE * TICK && following.is_some_and(|f| f <= now) {
            return Step::Skip;
        }
        let at = match self.shown {
            Some((last, at)) if pts > last && pts - last < 2_500_000 => {
                let apart = ((pts - last) as f64 / 1e7 / TICK).round().max(1.0);
                let mut at = at + apart * TICK;
                // A gap in the video is where lateness is made up unseen.
                if at - due > EARLY * TICK && apart > 1.0 {
                    at -= TICK;
                }
                if at - due < -EARLY * TICK {
                    at = due - (EARLY - 0.25) * TICK;
                }
                at
            }
            _ => due,
        };
        // A quarter tick of slack: ticks are not exactly even.
        match now + TICK / 4.0 >= at {
            true => Step::Show,
            false => Step::Wait,
        }
    }

    pub fn show(&mut self, pts: u64, now: f64) {
        self.shown = Some((pts, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays frames (pts, arrival) and returns the ones shown, tick by tick.
    fn play(frames: &[(f64, f64)], ticks: usize, wobble: impl Fn(usize) -> f64) -> Vec<f64> {
        let (mut clock, mut pacer) = (Clock::default(), Pacer::default());
        let (mut queue, mut out) = (std::collections::VecDeque::new(), Vec::new());
        let mut next = 0;
        for i in 0..ticks {
            let now = i as f64 * TICK + wobble(i);
            while next < frames.len() && frames[next].1 <= now {
                let pts = (frames[next].0 * 1e7) as u64;
                clock.arrive(pts, frames[next].1);
                queue.push_back(pts);
                next += 1;
            }
            while let Some(&pts) = queue.front() {
                let following = queue.get(1).map(|p| clock.due(*p));
                match pacer.step(now, pts, clock.due(pts), following) {
                    Step::Wait => break,
                    Step::Skip => {
                        queue.pop_front();
                    }
                    Step::Show => {
                        queue.pop_front();
                        pacer.show(pts, now);
                        out.push(pts as f64 / 1e7);
                        break;
                    }
                }
            }
        }
        out
    }

    #[test]
    fn sixty_fps_shows_every_frame_whatever_the_phase() {
        for phase in 0..17 {
            // Timestamps in whole milliseconds, as broadcasts have them.
            let frames: Vec<(f64, f64)> = (0..600)
                .map(|i| {
                    let pts = (i as f64 * 1000.0 / 60.0).round() / 1000.0;
                    (pts, pts + phase as f64 / 1000.0)
                })
                .collect();
            let wobble = |i: usize| [0.0, 0.0004, -0.0003][i % 3];
            let shown = play(&frames, 600, wobble);
            // 200 ms of delay: 12 ticks without a frame, then one each.
            assert!(shown.len() >= 585, "phase {phase}: {}", shown.len());
        }
    }

    #[test]
    fn a_source_running_fast_or_slow_slips_one_frame_now_and_then() {
        for rate in [59.9, 60.1] {
            let frames: Vec<(f64, f64)> = (0..1200)
                .map(|i| (i as f64 / rate, i as f64 / rate))
                .collect();
            let shown = play(&frames, 1200, |_| 0.0);
            assert!(shown.len() >= 1180, "{rate}: {}", shown.len());
        }
    }

    #[test]
    fn thirty_fps_keeps_two_ticks_per_frame() {
        let frames: Vec<(f64, f64)> = (0..300)
            .map(|i| (i as f64 / 30.0, i as f64 / 30.0))
            .collect();
        assert!(play(&frames, 600, |_| 0.0).len() >= 292);
    }

    #[test]
    fn uneven_timestamps_lose_no_frames() {
        // Stamped by a 64 Hz timer: 15.4 ms apart, then a double step.
        let mut t = 0.0;
        let frames: Vec<(f64, f64)> = (0..1200)
            .map(|i| {
                t += if i % 12 == 11 { 0.0308 } else { 0.0154 };
                (t, t)
            })
            .collect();
        let shown = play(&frames, 1200, |_| 0.0);
        assert!(shown.len() >= 1170, "{}", shown.len());
    }

    #[test]
    fn the_delay_grows_for_late_sources_and_comes_back() {
        let mut c = Clock::default();
        c.arrive(0, 10.0);
        assert!((c.due(0) - 10.2).abs() < 1e-9);
        // A frame half a second late: everything waits that long from now on.
        c.arrive(10_000_000, 11.5);
        assert!(c.due(10_000_000) >= 11.5 + MARGIN - 1e-9);
        assert!(c.room() > 30);
        for i in 2..200u64 {
            c.arrive(i * 10_000_000, 10.0 + i as f64);
        }
        assert!((c.delay - 0.2).abs() < 1e-9);
    }

    #[test]
    fn late_bursts_stop_the_picture_only_once() {
        // Every second the frames of 400 ms arrive together at its end.
        let frames: Vec<(f64, f64)> = (0..1200)
            .map(|i| {
                let pts = i as f64 / 60.0;
                let held = (i % 60) as f64 / 60.0;
                (pts, if held < 0.4 { pts + 0.4 - held } else { pts })
            })
            .collect();
        let shown = play(&frames, 1200, |_| 0.0);
        let late = shown.iter().filter(|t| **t > 3.0).collect::<Vec<_>>();
        let gaps = late.windows(2).filter(|w| w[1] - w[0] > 0.02).count();
        assert!(gaps <= 6, "{gaps} skips");
        assert!(shown.len() >= 1140, "{}", shown.len());
    }
}
