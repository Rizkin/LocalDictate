//! Detects security software (e.g. Kaspersky Intrusion Prevention) or Windows privacy
//! settings silently feeding a microphone stream bit-exact digital silence, and turns
//! opaque stream-open failures into actionable messages. Microphone streams only:
//! WASAPI loopback legitimately yields exact zeros.

/// Pure digital zero for this long means the mic is almost certainly blocked.
pub const SILENCE_TRIGGER_SECS: f64 = 3.0;

pub const MIC_BLOCK_MESSAGE: &str = "Microphone is returning pure digital silence — check Kaspersky Intrusion Prevention (Access sound recording devices) or Windows Microphone Privacy";

const GUIDANCE: &str = "Check Kaspersky Intrusion Prevention (Manage Applications → Access sound recording devices → Allow) and Windows Settings → Privacy & security → Microphone";

#[derive(Debug, Clone)]
pub struct DigitalSilenceGuard {
    rate: u32,
    zero_samples: u64,
    suspected: bool,
}

impl DigitalSilenceGuard {
    /// `rate`: native sample rate of the microphone stream.
    pub fn new(rate: u32) -> Self {
        Self { rate: rate.max(1), zero_samples: 0, suspected: false }
    }

    pub fn suspected(&self) -> bool {
        self.suspected
    }

    /// Feed raw interleaved samples (before any downmix or resample). Returns
    /// `Some(new_state)` only when the suspected flag changed.
    pub fn update(&mut self, raw: &[f32], channels: usize) -> Option<bool> {
        let ch = channels.max(1) as u64;
        let before = self.suspected;
        match raw.iter().rposition(|&s| s != 0.0) {
            Some(last_nonzero) => {
                self.zero_samples = (raw.len() - 1 - last_nonzero) as u64;
                self.suspected = false;
            }
            None => {
                self.zero_samples += raw.len() as u64;
                let limit = (SILENCE_TRIGGER_SECS * self.rate as f64) as u64 * ch;
                if self.zero_samples >= limit {
                    self.suspected = true;
                }
            }
        }
        (self.suspected != before).then_some(self.suspected)
    }
}

/// Wrap a microphone stream-open failure with actionable guidance.
pub fn classify_mic_open_error(raw: &str) -> String {
    let l = raw.to_ascii_lowercase();
    let access = l.contains("access") && (l.contains("denied") || l.contains("blocked"))
        || l.contains("accessdenied")
        || l.contains("0x80070005")
        || l.contains("permission")
        || l.contains("audclnt_e_device_in_use")
        || l.contains("device in use")
        || l.contains("blocked");
    if access {
        format!("Microphone access was denied or the device is blocked ({raw}). {GUIDANCE}.")
    } else {
        format!("{raw}. If the default microphone will not open, {GUIDANCE}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    fn feed(g: &mut DigitalSilenceGuard, secs: f64, v: f32) -> Option<bool> {
        let mut last = None;
        let n = (secs * RATE as f64) as usize;
        for chunk in vec![v; n].chunks(160) {
            if let Some(c) = g.update(chunk, 1) {
                last = Some(c);
            }
        }
        last
    }

    #[test]
    fn three_point_one_seconds_of_exact_zero_triggers() {
        let mut g = DigitalSilenceGuard::new(RATE);
        assert_eq!(feed(&mut g, 2.9, 0.0), None);
        assert_eq!(feed(&mut g, 0.2, 0.0), Some(true));
        assert!(g.suspected());
    }

    #[test]
    fn quiet_room_noise_never_triggers() {
        let mut g = DigitalSilenceGuard::new(RATE);
        assert_eq!(feed(&mut g, 5.0, 1e-5), None);
        assert!(!g.suspected());
    }

    #[test]
    fn one_nonzero_sample_clears_immediately() {
        let mut g = DigitalSilenceGuard::new(RATE);
        feed(&mut g, 3.1, 0.0);
        assert!(g.suspected());
        let mut buf = vec![0.0f32; 160];
        buf[80] = 1e-9;
        assert_eq!(g.update(&buf, 1), Some(false));
        // Trailing zeros after the non-zero sample restart the count.
        assert_eq!(feed(&mut g, 2.9, 0.0), None);
    }

    #[test]
    fn stereo_threshold_counts_frames_not_samples() {
        let mut g = DigitalSilenceGuard::new(RATE);
        let secs_of_stereo = vec![0.0f32; RATE as usize * 2 * 2];
        assert_eq!(g.update(&secs_of_stereo, 2), None); // 2 s
        assert_eq!(g.update(&vec![0.0f32; RATE as usize * 2 * 2], 2), Some(true)); // 4 s
    }

    #[test]
    fn access_denied_maps_to_kaspersky_guidance() {
        for e in ["Access is denied. (0x80070005)", "AccessDenied", "AUDCLNT_E_DEVICE_IN_USE"] {
            let m = classify_mic_open_error(e);
            assert!(m.contains("Kaspersky Intrusion Prevention"), "{m}");
            assert!(m.contains("Access sound recording devices"), "{m}");
            assert!(m.contains("Microphone"), "{m}");
            assert!(m.contains(e), "{m}");
        }
        let generic = classify_mic_open_error("Timed out starting WASAPI input stream");
        assert!(generic.contains("Kaspersky Intrusion Prevention"));
    }
}
