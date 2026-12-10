//! Process-scoped memory watchdog (pure logic, time and readings injected).
//!
//! * Recycle trigger = own-process PrivateUsage growth over the post-reload baseline.
//! * System available RAM is never a trigger. It only warns, defers a pending recycle, and
//!   after 30 s below the floor suggests a clean capture pause.

use super::sysmem::{FLOOR_AVAIL_BYTES, MIB, WARN_AVAIL_BYTES};

#[derive(Debug, Clone, Copy)]
pub struct WatchdogConfig {
    pub growth_trigger_bytes: u64,
    pub cooldown_ms: u64,
    pub warn_avail_bytes: u64,
    pub floor_avail_bytes: u64,
    pub pause_after_ms: u64,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            growth_trigger_bytes: 150 * MIB,
            cooldown_ms: 90_000,
            warn_avail_bytes: WARN_AVAIL_BYTES,
            floor_avail_bytes: FLOOR_AVAIL_BYTES,
            pause_after_ms: 30_000,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Decision {
    pub request_recycle: bool,
    /// Growth says recycle, but low system RAM postponed it.
    pub deferred_low_ram: bool,
    /// Growth says recycle, but the cooldown has not elapsed.
    pub blocked_by_cooldown: bool,
    pub warn_low_ram: bool,
    /// Below the floor for longer than `pause_after_ms`: flush and pause capture.
    pub suggest_pause: bool,
}

pub struct Watchdog {
    cfg: WatchdogConfig,
    baseline: Option<u64>,
    last_recycle_start_ms: Option<u64>,
    below_floor_since_ms: Option<u64>,
}

impl Watchdog {
    pub fn new(cfg: WatchdogConfig) -> Self {
        Self { cfg, baseline: None, last_recycle_start_ms: None, below_floor_since_ms: None }
    }

    /// Private bytes right after a (re)load has settled.
    pub fn set_baseline(&mut self, private_bytes: u64) {
        self.baseline = Some(private_bytes);
    }

    pub fn on_recycle_started(&mut self, now_ms: u64) {
        self.last_recycle_start_ms = Some(now_ms);
        self.baseline = None;
    }

    pub fn has_baseline(&self) -> bool {
        self.baseline.is_some()
    }

    pub fn tick(&mut self, now_ms: u64, private_bytes: u64, avail_bytes: u64) -> Decision {
        let mut d = Decision::default();
        d.warn_low_ram = avail_bytes < self.cfg.warn_avail_bytes;
        let below_floor = avail_bytes < self.cfg.floor_avail_bytes;
        if below_floor {
            let since = *self.below_floor_since_ms.get_or_insert(now_ms);
            d.suggest_pause = now_ms.saturating_sub(since) > self.cfg.pause_after_ms;
        } else {
            self.below_floor_since_ms = None;
        }
        let Some(base) = self.baseline else { return d };
        if private_bytes.saturating_sub(base) < self.cfg.growth_trigger_bytes {
            return d;
        }
        let cooled = self
            .last_recycle_start_ms
            .map_or(true, |t| now_ms.saturating_sub(t) >= self.cfg.cooldown_ms);
        if !cooled {
            d.blocked_by_cooldown = true;
        } else if below_floor {
            d.deferred_low_ram = true;
        } else {
            d.request_recycle = true;
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * MIB;

    fn wd() -> Watchdog {
        let mut w = Watchdog::new(WatchdogConfig::default());
        w.set_baseline(500 * MIB);
        w
    }

    #[test]
    fn growth_over_150mb_requests_recycle() {
        let mut w = wd();
        assert!(!w.tick(1000, 640 * MIB, 4 * GIB).request_recycle);
        assert!(w.tick(2000, 650 * MIB, 4 * GIB).request_recycle);
    }

    #[test]
    fn cooldown_blocks_back_to_back_recycles() {
        let mut w = wd();
        assert!(w.tick(100_000, 700 * MIB, 4 * GIB).request_recycle);
        w.on_recycle_started(100_000);
        w.set_baseline(500 * MIB);
        let d = w.tick(150_000, 700 * MIB, 4 * GIB); // 50 s later, still growing
        assert!(!d.request_recycle && d.blocked_by_cooldown);
        let d = w.tick(189_999, 700 * MIB, 4 * GIB);
        assert!(!d.request_recycle && d.blocked_by_cooldown);
        assert!(w.tick(190_000, 700 * MIB, 4 * GIB).request_recycle);
    }

    #[test]
    fn low_system_ram_defers_but_never_triggers() {
        let mut w = wd();
        // No growth + very low RAM: no recycle.
        let d = w.tick(1000, 500 * MIB, 200 * MIB);
        assert!(!d.request_recycle && !d.deferred_low_ram && d.warn_low_ram);
        // Growth + low RAM: deferred, not requested.
        let d = w.tick(2000, 700 * MIB, 900 * MIB);
        assert!(!d.request_recycle && d.deferred_low_ram);
        // RAM recovers: now it goes.
        assert!(w.tick(3000, 700 * MIB, 3 * GIB).request_recycle);
    }

    #[test]
    fn warn_band_and_pause_after_30s_below_floor() {
        let mut w = wd();
        let d = w.tick(0, 500 * MIB, 1400 * MIB);
        assert!(d.warn_low_ram && !d.suggest_pause);
        assert!(!w.tick(1000, 500 * MIB, 900 * MIB).suggest_pause);
        assert!(!w.tick(31_000, 500 * MIB, 900 * MIB).suggest_pause); // exactly 30 s
        assert!(w.tick(31_001, 500 * MIB, 900 * MIB).suggest_pause);
        // Recovery above the floor resets the timer.
        assert!(!w.tick(32_000, 500 * MIB, 3 * GIB).suggest_pause);
        assert!(!w.tick(33_000, 500 * MIB, 900 * MIB).suggest_pause);
    }

    #[test]
    fn no_baseline_means_no_growth_trigger() {
        let mut w = Watchdog::new(WatchdogConfig::default());
        assert!(!w.tick(0, 5 * GIB, 4 * GIB).request_recycle);
    }
}
