//! Streaming resamplers to 16 kHz. `StreamingFirResampler` is a stateful port of R02.1's
//! 129-tap windowed-sinc anti-alias filter (T4). Output is bit-identical to the R02.1 batch
//! filter for any input chunking; samples are emitted `HALF` input samples late (the filter
//! is centred, so each output needs 64 samples of look-ahead) and the tail is flushed with
//! zero padding exactly as the batch version pads.

use crate::audio::LinearResampler;

/// Common interface so capture/backends do not care which DSP is in use.
pub trait Resampler: Send {
    fn process(&mut self, input: &[f32], out: &mut Vec<f32>);
    /// Emit everything still held back (stream end).
    fn flush(&mut self, out: &mut Vec<f32>);
}

impl Resampler for LinearResampler {
    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        LinearResampler::process(self, input, out)
    }
    fn flush(&mut self, out: &mut Vec<f32>) {
        LinearResampler::flush(self, out)
    }
}

/// Which DSP capture uses by default (decided by the M2 ASR parity gate).
pub const DEFAULT_USE_FIR: bool = true;

pub fn new_default_resampler(src_rate: u32, dst_rate: u32) -> Box<dyn Resampler> {
    if DEFAULT_USE_FIR {
        Box::new(StreamingFirResampler::new(src_rate, dst_rate))
    } else {
        Box::new(LinearResampler::new(src_rate, dst_rate))
    }
}

pub const FIR_HALF_LEN: usize = 64;

fn design_taps(src_rate: u32, dst_rate: u32) -> Vec<f64> {
    let cutoff_hz = (dst_rate as f64 / 2.0) * 0.94; // margin below output Nyquist
    let fc = cutoff_hz / src_rate as f64;
    let n = 2 * FIR_HALF_LEN + 1;
    let mut taps = vec![0.0f64; n];
    for (i, t) in taps.iter_mut().enumerate() {
        let m = i as f64 - FIR_HALF_LEN as f64;
        let sinc = if m == 0.0 {
            2.0 * fc
        } else {
            (2.0 * std::f64::consts::PI * fc * m).sin() / (std::f64::consts::PI * m)
        };
        let w = 0.54 - 0.46 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos();
        *t = sinc * w;
    }
    let sum: f64 = taps.iter().sum();
    for t in taps.iter_mut() {
        *t /= sum;
    }
    taps
}

enum Mode {
    Passthrough,
    /// Upsampling is out of scope for the FIR (cutoff would exceed Nyquist).
    Linear(LinearResampler),
    Fir,
}

pub struct StreamingFirResampler {
    mode: Mode,
    taps: Vec<f64>,
    src: u64,
    dst: u64,
    stride_mode: bool,
    /// Input samples from absolute index `base`.
    buf: Vec<f32>,
    base: u64,
    total_in: u64,
    next_out: u64,
}

impl StreamingFirResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let (src, dst) = (src_rate.max(1) as u64, dst_rate.max(1) as u64);
        let mode = if src == dst {
            Mode::Passthrough
        } else if src < dst {
            Mode::Linear(LinearResampler::new(src_rate, dst_rate))
        } else {
            Mode::Fir
        };
        Self {
            taps: if matches!(mode, Mode::Fir) { design_taps(src_rate, dst_rate) } else { Vec::new() },
            mode,
            src,
            dst,
            stride_mode: src % dst == 0,
            buf: Vec::new(),
            base: 0,
            total_in: 0,
            next_out: 0,
        }
    }

    /// Filtered value at absolute input index `n` (zero outside the data seen so far).
    fn y_at(&self, n: u64) -> f64 {
        let end = self.base + self.buf.len() as u64;
        let mut acc = 0.0f64;
        for (k, &tap) in self.taps.iter().enumerate() {
            let j = n as i64 + k as i64 - FIR_HALF_LEN as i64;
            if j >= self.base as i64 && (j as u64) < end {
                acc += tap * self.buf[(j as u64 - self.base) as usize] as f64;
            }
        }
        acc
    }

    fn out_len_final(&self) -> u64 {
        if self.stride_mode {
            let stride = self.src / self.dst;
            self.total_in.div_ceil(stride)
        } else {
            self.total_in * self.dst / self.src
        }
    }

    fn drain(&mut self, out: &mut Vec<f32>, flushing: bool) {
        let final_len = if flushing { self.out_len_final() } else { u64::MAX };
        loop {
            let num = self.next_out * self.src;
            let i0 = num / self.dst;
            let rem = num % self.dst;
            let exact = self.stride_mode || rem == 0;
            if flushing {
                if self.next_out >= final_len {
                    break;
                }
            } else {
                let need = i0 + FIR_HALF_LEN as u64 + 1 + if exact { 0 } else { 1 };
                if self.total_in < need {
                    break;
                }
            }
            let v = if exact {
                self.y_at(i0)
            } else {
                let i1 = (i0 + 1).min(self.total_in.saturating_sub(1));
                let (v0, v1) = (self.y_at(i0), self.y_at(i1));
                v0 + (v1 - v0) * (rem as f64 / self.dst as f64)
            };
            out.push(v as f32);
            self.next_out += 1;
        }
        // Drop input no future output can reach.
        let num = self.next_out * self.src;
        let keep_from = (num / self.dst).saturating_sub(FIR_HALF_LEN as u64);
        if keep_from > self.base {
            let drop = ((keep_from - self.base) as usize).min(self.buf.len());
            self.buf.drain(..drop);
            self.base += drop as u64;
        }
    }
}

impl Resampler for StreamingFirResampler {
    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        match &mut self.mode {
            Mode::Passthrough => out.extend_from_slice(input),
            Mode::Linear(l) => LinearResampler::process(l, input, out),
            Mode::Fir => {
                self.buf.extend_from_slice(input);
                self.total_in += input.len() as u64;
                self.drain(out, false);
            }
        }
    }

    fn flush(&mut self, out: &mut Vec<f32>) {
        match &mut self.mode {
            Mode::Passthrough => {}
            Mode::Linear(l) => LinearResampler::flush(l, out),
            Mode::Fir => {
                self.drain(out, true);
                // Ready for a fresh stream.
                self.buf.clear();
                self.base = 0;
                self.total_in = 0;
                self.next_out = 0;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// R02.1 `FirResampler::process_all`, verbatim logic, as the batch oracle.
    pub(crate) fn batch_reference(x: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
        let taps = design_taps(src_rate, dst_rate);
        let half = taps.len() / 2;
        let n = x.len();
        let mut y = vec![0.0f64; n];
        for (i, yi) in y.iter_mut().enumerate() {
            let mut acc = 0.0f64;
            for (k, &tap) in taps.iter().enumerate() {
                let j = i as i64 + k as i64 - half as i64;
                if j >= 0 && (j as usize) < n {
                    acc += tap * x[j as usize] as f64;
                }
            }
            *yi = acc;
        }
        if src_rate % dst_rate == 0 {
            let stride = (src_rate / dst_rate) as usize;
            y.iter().step_by(stride).map(|&v| v as f32).collect()
        } else {
            let step = src_rate as f64 / dst_rate as f64;
            let out_len = (x.len() as f64 / step).floor() as usize;
            (0..out_len)
                .map(|i| {
                    let pos = i as f64 * step;
                    let i0 = pos.floor() as usize;
                    let frac = pos - i0 as f64;
                    let i1 = (i0 + 1).min(y.len() - 1);
                    let v0 = y[i0.min(y.len() - 1)];
                    let v1 = y[i1];
                    (v0 + (v1 - v0) * frac) as f32
                })
                .collect()
        }
    }

    pub(crate) fn tone(freq: f64, rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize)
            .map(|i| amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() as f32)
            .collect()
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x1234_5678u32;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
            })
            .collect()
    }

    pub(crate) fn run_chunked(x: &[f32], src: u32, chunk: usize) -> Vec<f32> {
        let mut r = StreamingFirResampler::new(src, 16_000);
        let mut out = Vec::new();
        for c in x.chunks(chunk) {
            r.process(c, &mut out);
        }
        r.flush(&mut out);
        out
    }

    fn assert_matches_batch(src: u32) {
        let x = noise(src as usize * 2 + 37);
        let want = batch_reference(&x, src, 16_000);
        for chunk_ms in [10usize, 23, 100] {
            let chunk = src as usize * chunk_ms / 1000;
            let got = run_chunked(&x, src, chunk);
            assert_eq!(got.len(), want.len(), "{src} Hz chunk {chunk_ms} ms length");
            let maxd = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
            assert!(maxd < 1e-5, "{src} Hz chunk {chunk_ms} ms max diff {maxd}");
        }
    }

    #[test]
    fn chunk_invariant_and_equals_batch_48k() {
        assert_matches_batch(48_000);
    }

    #[test]
    fn chunk_invariant_and_equals_batch_44k1() {
        assert_matches_batch(44_100);
    }

    #[test]
    fn tiny_odd_chunks_still_match() {
        let x = noise(48_000);
        let want = batch_reference(&x, 48_000, 16_000);
        let got = run_chunked(&x, 48_000, 7);
        assert_eq!(got.len(), want.len());
        assert!(got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn alias_rejection_12k_to_4k_at_least_35_db() {
        for src in [48_000u32, 44_100] {
            let x = tone(12_000.0, src, 1.0, 0.5);
            let y = run_chunked(&x, src, src as usize / 100);
            let mid = &y[200..y.len() - 200];
            let rej = 20.0 * (rms(&x) / rms(mid)).log10();
            assert!(rej >= 35.0, "{src}: rejection {rej:.1} dB");
        }
    }

    #[test]
    fn passband_within_one_db() {
        for src in [48_000u32, 44_100] {
            for f in [440.0, 3_000.0] {
                let x = tone(f, src, 1.0, 0.5);
                let y = run_chunked(&x, src, src as usize / 100);
                let mid = &y[200..y.len() - 200];
                let db = 20.0 * (rms(mid) / rms(&x)).log10();
                assert!(db.abs() <= 1.0, "{src} {f} Hz: {db:.2} dB");
            }
        }
    }

    #[test]
    fn linear_resampler_implements_the_trait_and_equal_rates_pass_through() {
        let mut r: Box<dyn Resampler> = Box::new(LinearResampler::new(48_000, 16_000));
        let mut out = Vec::new();
        r.process(&vec![0.5; 4800], &mut out);
        assert!(!out.is_empty());
        let mut p = StreamingFirResampler::new(16_000, 16_000);
        let mut o2 = Vec::new();
        p.process(&[0.1, 0.2], &mut o2);
        assert_eq!(o2, vec![0.1, 0.2]);
    }

    #[test]
    fn flush_resets_for_reuse() {
        let x = noise(4800);
        let a = run_chunked(&x, 48_000, 480);
        let mut r = StreamingFirResampler::new(48_000, 16_000);
        let mut o = Vec::new();
        r.process(&x, &mut o);
        r.flush(&mut o);
        let mut o2 = Vec::new();
        r.process(&x, &mut o2);
        r.flush(&mut o2);
        assert_eq!(o, a);
        assert_eq!(o2, a);
    }
}
