//! Session-wide monotonic clock and per-source sample-count clocks.

use std::time::Instant;

/// Output sample rate of every conversation queue (16 kHz mono).
pub const RATE_HZ: u64 = 16_000;
/// A source clock resyncs to wall time when it lags by more than this.
pub const RESYNC_THRESHOLD_MS: u64 = 250;

/// Shared origin for both sources. Cheap to copy into callbacks.
#[derive(Debug, Clone, Copy)]
pub struct SessionClock {
    origin: Instant,
}

impl SessionClock {
    pub fn start() -> Self {
        Self { origin: Instant::now() }
    }

    pub fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }
}

pub fn samples_to_ms(samples: u64) -> u64 {
    samples * 1000 / RATE_HZ
}

/// Sample-count clock: advances by audio length (drift free) and resyncs to
/// wall time when callbacks pause (WASAPI loopback stops delivering during
/// system silence).
#[derive(Debug, Clone)]
pub struct SourceClock {
    origin_ms: u64,
    samples: u64,
    resync_next: bool,
}

impl SourceClock {
    pub fn new(origin_ms: u64) -> Self {
        Self { origin_ms, samples: 0, resync_next: false }
    }

    /// Next stamp re-anchors to wall time (after a pause was detected and closed out).
    pub fn force_resync(&mut self) {
        self.resync_next = true;
    }

    /// Session ms at which the next sample would start by the sample clock.
    pub fn expected_ms(&self) -> u64 {
        self.origin_ms + samples_to_ms(self.samples)
    }

    /// Stamp a block of `samples_16k` samples whose last sample was captured at
    /// `wall_now_ms`. Returns the session ms of the block start.
    pub fn stamp(&mut self, samples_16k: usize, wall_now_ms: u64) -> u64 {
        let dur = samples_to_ms(samples_16k as u64);
        let expected_end = self.expected_ms() + dur;
        if self.resync_next || wall_now_ms > expected_end + RESYNC_THRESHOLD_MS {
            self.resync_next = false;
            self.origin_ms = wall_now_ms.saturating_sub(dur);
            self.samples = 0;
        }
        let start = self.expected_ms();
        self.samples += samples_16k as u64;
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_audio_stamps_are_sequential() {
        let mut c = SourceClock::new(0);
        for i in 0..10u64 {
            let wall = (i + 1) * 100;
            assert_eq!(c.stamp(1600, wall), i * 100);
        }
    }

    #[test]
    fn origin_offset_is_respected() {
        let mut c = SourceClock::new(500);
        assert_eq!(c.stamp(1600, 600), 500);
        assert_eq!(c.stamp(1600, 700), 600);
    }

    #[test]
    fn small_jitter_does_not_resync() {
        let mut c = SourceClock::new(0);
        assert_eq!(c.stamp(1600, 100), 0);
        // callback arrives 200 ms late (< 250): sample clock wins.
        assert_eq!(c.stamp(1600, 400), 100);
    }

    #[test]
    fn five_second_silence_gap_jumps_forward() {
        let mut c = SourceClock::new(0);
        for i in 0..10u64 {
            assert_eq!(c.stamp(1600, (i + 1) * 100), i * 100);
        }
        // Callbacks pause 5 s: next block ends at wall 1000 + 5000 + 100.
        let s = c.stamp(1600, 6100);
        assert_eq!(s, 6000, "stamp must jump ~5000 ms, not drift behind");
        assert_eq!(c.stamp(1600, 6200), 6100);
    }

    #[test]
    fn stamps_are_monotonic_with_random_walls() {
        let mut c = SourceClock::new(0);
        let mut last = 0;
        for i in 0..200u64 {
            let s = c.stamp(1600, 100 * (i + 1) + (i * 37) % 120);
            assert!(s >= last);
            last = s;
        }
    }
}
