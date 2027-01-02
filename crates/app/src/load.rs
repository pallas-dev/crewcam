//! Keeps the GPU's video decoder from having more to do than it can.
//!
//! It decodes about 14 broadcasts of 1080p60 (NVDEC of an RTX 3070); one more
//! and every one of them stutters. So when it falls behind, the processor
//! takes over some: at the next keyframe, at the same quality.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A decoder busy for more of the time than this can't keep up.
const STRAINED: f32 = 0.8;
/// How long it must not before something is done: catching up with a
/// broadcast that was just joined looks the same.
const PATIENCE: Duration = Duration::from_secs(4);
/// Time for a change to show.
const SETTLE: Duration = Duration::from_secs(3);

#[derive(Debug, Default)]
struct State {
    /// How much of the time each GPU decoder is busy.
    busy: HashMap<String, f32>,
    /// Broadcasts the processor decodes.
    soft: HashSet<String>,
    /// Since when the GPU has been falling behind.
    since: Option<Instant>,
    changed: Option<Instant>,
    /// GPU decoders it was too much with.
    limit: Option<usize>,
}

/// Who decodes what, for all sources together.
#[derive(Debug)]
pub struct Load {
    state: Mutex<State>,
    /// Most broadcasts for the processor to decode.
    most: usize,
}

impl Default for Load {
    fn default() -> Self {
        // Each takes more than half a thread.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        Self::with_most(threads / 4)
    }
}

impl Load {
    fn with_most(most: usize) -> Self {
        Self {
            state: Mutex::default(),
            most,
        }
    }

    /// Notes that the GPU decoder of `id` was busy for `busy` (0 to 1) of the
    /// last while, by `now`.
    pub fn report(&self, id: &str, busy: f32, now: Instant) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        if s.soft.contains(id) {
            return;
        }
        s.busy.insert(id.to_string(), busy);
        // One alone is slow for its own reasons.
        let strained = s.busy.values().filter(|b| **b >= STRAINED).count();
        if strained < 2 || strained * 2 < s.busy.len() {
            s.since = None;
            return;
        }
        let since = *s.since.get_or_insert(now);
        let waited = now.duration_since(since) >= PATIENCE;
        let settled = s.changed.is_none_or(|c| now.duration_since(c) >= SETTLE);
        if waited && settled && s.soft.len() < self.most {
            s.limit = Some(s.busy.len());
            s.busy.remove(id);
            s.soft.insert(id.to_string());
            s.changed = Some(now);
        }
    }

    /// Whether the processor should decode `id`.
    pub fn soft(&self, id: &str) -> bool {
        self.state.lock().is_ok_and(|s| s.soft.contains(id))
    }

    /// `id` is not received any more. The GPU takes one back if it has room.
    pub fn gone(&self, id: &str) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        s.busy.remove(id);
        s.soft.remove(id);
        let room = s.limit.is_none_or(|l| s.busy.len() + 1 < l);
        if room && let Some(back) = s.soft.iter().next().cloned() {
            s.soft.remove(&back);
            s.busy.insert(back, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(load: &Load, ids: &[String], busy: f32, from: Instant, secs: u64) {
        for s in 0..secs {
            for id in ids {
                load.report(id, busy, from + Duration::from_secs(s));
            }
        }
    }

    #[test]
    fn the_processor_takes_over_what_is_too_much() {
        let load = Load::with_most(3);
        let ids: Vec<String> = (0..16).map(|i| format!("s{i}")).collect();
        let soft = || ids.iter().filter(|i| load.soft(i)).count();
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        // Joining, for a moment.
        run(&load, &ids, 1.0, t, 3);
        run(&load, &ids, 0.3, at(3), 2);
        assert_eq!(soft(), 0);
        run(&load, &ids, 1.0, at(5), 5);
        assert_eq!(soft(), 1);
        // Still too much: one after another, but no more than it can take.
        run(&load, &ids, 1.0, at(10), 4);
        assert_eq!(soft(), 2);
        run(&load, &ids, 1.0, at(14), 30);
        assert_eq!(soft(), 3);
        // It was still too much with 14; one leaves, and there is room for 13.
        let on_gpu: Vec<&String> = ids.iter().filter(|i| !load.soft(i)).collect();
        load.gone(on_gpu[0]);
        assert_eq!(soft(), 2);
    }

    #[test]
    fn one_slow_decoder_is_no_reason() {
        let load = Load::with_most(3);
        let t = Instant::now();
        for s in 0..20 {
            load.report("a", 1.0, t + Duration::from_secs(s));
            load.report("b", 0.2, t + Duration::from_secs(s));
            load.report("c", 0.2, t + Duration::from_secs(s));
        }
        assert!(!load.soft("a"));
    }
}
