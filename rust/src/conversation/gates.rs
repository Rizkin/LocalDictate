//! Offline, deterministic real-model gates (`#[ignore]`: they need the Moonshine model and
//! staged DLLs). No microphone, no playback. Run one per process, for example:
//!   set LOCALDICTATE_MOONSHINE_DLL=D:\Projects\LocalDictate-R04\stage\moonshine.dll
//!   cargo test --offline --locked --release --lib gate_m2_vad -- --ignored --nocapture --test-threads=1
//! Every gate appends to a log file under `R04_RUN_DIR` (default D:\Projects\LocalDictate-R04\runs\s1).

use super::accumulator::{content_word_crosstalk, TranscriptAccumulator};
use super::backend::{BackendEvent, TranscriptionBackend};
use super::backend_inproc::{InProcBackend, InProcConfig};
use super::queue::SourceId;
use super::resample::{Resampler, StreamingFirResampler};
use super::sysmem;
use crate::audio::LinearResampler;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(crate) const ASSETS: &str = "D:/Projects/LocalDictate/.venv/Lib/site-packages/moonshine_voice/assets";

pub(crate) fn run_dir() -> PathBuf {
    PathBuf::from(std::env::var("R04_RUN_DIR").unwrap_or_else(|_| r"D:\Projects\LocalDictate-R04\runs\s1".into()))
}

pub(crate) fn model_dir() -> PathBuf {
    crate::moonshine::resolve_moonshine_model_dir(None)
}

/// Line-buffered append log (flush every line, so a crash keeps partial results).
pub(crate) struct Log {
    f: std::fs::File,
}

impl Log {
    pub fn new(name: &str) -> Self {
        let dir = run_dir();
        std::fs::create_dir_all(&dir).unwrap();
        Self { f: std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)).unwrap() }
    }
    pub fn line(&mut self, s: impl AsRef<str>) {
        println!("{}", s.as_ref());
        let _ = writeln!(self.f, "{}", s.as_ref());
        let _ = self.f.flush();
    }
}

/// Two-tier RAM guard. Returns false (abort safely) below 1.0 GiB; warns below 1.5 GiB.
pub(crate) fn ram_ok(log: &mut Log, label: &str) -> bool {
    let avail = sysmem::available_phys_bytes();
    let mb = avail / sysmem::MIB;
    if avail < sysmem::FLOOR_AVAIL_BYTES {
        log.line(format!("RAM_ABORT label={label} available_mb={mb} (< 1024)"));
        return false;
    }
    if avail < sysmem::WARN_AVAIL_BYTES {
        log.line(format!("RAM_WARN label={label} available_mb={mb} (< 1536)"));
    }
    true
}

pub(crate) fn read_wav_mono(name: &str) -> (Vec<f32>, u32) {
    let b = std::fs::read(format!("{ASSETS}/{name}.wav")).expect("wav");
    let ch = u16::from_le_bytes([b[22], b[23]]) as usize;
    let rate = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
    let mut pos = 12;
    let (mut start, mut len) = (0, 0);
    while pos + 8 <= b.len() {
        let l = u32::from_le_bytes([b[pos + 4], b[pos + 5], b[pos + 6], b[pos + 7]]) as usize;
        if &b[pos..pos + 4] == b"data" {
            start = pos + 8;
            len = l.min(b.len() - start);
            break;
        }
        pos += 8 + l + (l % 2);
    }
    let s: Vec<f32> = b[start..start + len]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
        .collect();
    let mono = if ch == 2 { s.chunks(2).map(|c| (c[0] + c[1]) / 2.0).collect() } else { s };
    (mono, rate)
}

pub(crate) fn run_resampler(mut r: impl Resampler, x: &[f32]) -> Vec<f32> {
    let mut out = Vec::new();
    for c in x.chunks(1024) {
        r.process(c, &mut out);
    }
    r.flush(&mut out);
    out
}

/// Clip at 16 kHz mono via the FIR (anti-aliased) path.
pub(crate) fn clip_16k(name: &str) -> Vec<f32> {
    let (x, rate) = read_wav_mono(name);
    run_resampler(StreamingFirResampler::new(rate, 16_000), &x)
}

pub(crate) fn scaled(x: &[f32], g: f32) -> Vec<f32> {
    x.iter().map(|v| v * g).collect()
}

pub(crate) struct Session {
    pub acc: TranscriptAccumulator,
    pub wall_s: f64,
    #[allow(dead_code)]
    pub events: Vec<BackendEvent>,
}

/// Feed 100 ms blocks of both sources interleaved on one Moonshine handle, unpaced but
/// bounded (never overflows the inbox), then stop and collect everything.
pub(crate) fn run_session(me: Option<&[f32]>, others: Option<&[f32]>) -> Session {
    let mut b = InProcBackend::moonshine(model_dir(), 4, InProcConfig::default());
    b.start(&[SourceId::Me, SourceId::Others]).expect("start");
    let t0 = Instant::now();
    let n = me.map_or(0, |d| d.len()).max(others.map_or(0, |d| d.len())).div_ceil(1600);
    for i in 0..n {
        for (src, data) in [(SourceId::Me, me), (SourceId::Others, others)] {
            if let Some(d) = data {
                let (s, e) = (i * 1600, ((i + 1) * 1600).min(d.len()));
                if s < e {
                    while b.inbox_depth_blocks() > 100 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    b.feed(src, &d[s..e], i as u64 * 100).expect("feed");
                }
            }
        }
    }
    b.stop().expect("stop");
    let wall_s = t0.elapsed().as_secs_f64();
    let mut events = Vec::new();
    b.poll(&mut events);
    let mut acc = TranscriptAccumulator::new();
    acc.apply_all(events.clone());
    Session { acc, wall_s, events }
}

pub(crate) fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect::<String>().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

pub(crate) fn lcs(a: &[String], b: &[String]) -> usize {
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            dp[i][j] = if a[i - 1] == b[j - 1] { dp[i - 1][j - 1] + 1 } else { dp[i - 1][j].max(dp[i][j - 1]) };
        }
    }
    dp[a.len()][b.len()]
}

/// Share of reference words found in order in the hypothesis.
pub(crate) fn recall(reference: &[String], hyp: &[String]) -> f64 {
    if reference.is_empty() {
        return 1.0;
    }
    lcs(reference, hyp) as f64 / reference.len() as f64
}

fn line_count(s: &Session, src: SourceId) -> usize {
    s.acc.lines().iter().filter(|l| l.src == src).count()
}

#[test]
#[ignore]
fn gate_m2_vad_asymmetry() {
    let mut log = Log::new("m2_vad_asymmetry.txt");
    log.line("== M2 moonshine#229 shared-VAD asymmetry gate ==");
    if !ram_ok(&mut log, "pre") {
        return;
    }
    let a_full = clip_16k("beckett");
    let b_full = clip_16k("endgame_nagg_nell");
    let a_quiet = scaled(&a_full, 0.02);
    log.line(format!(
        "clips: beckett {:.2}s (Me, x0.02 = -34 dB), endgame_nagg_nell {:.2}s (Others, x1.0)",
        a_full.len() as f64 / 16000.0,
        b_full.len() as f64 / 16000.0
    ));

    let ref_a = run_session(Some(&a_full), None);
    let ref_b = run_session(None, Some(&b_full));
    let ref_a_text = ref_a.acc.text_for(SourceId::Me);
    let ref_b_text = ref_b.acc.text_for(SourceId::Others);
    log.line(format!("REF_A words={} text={ref_a_text:?}", words(&ref_a_text).len()));
    log.line(format!("REF_B words={} text={ref_b_text:?}", words(&ref_b_text).len()));
    if !ram_ok(&mut log, "mid") {
        return;
    }

    let solo = run_session(Some(&a_quiet), None);
    let conc = run_session(Some(&a_quiet), Some(&b_full));
    let (solo_t, conc_t) = (solo.acc.text_for(SourceId::Me), conc.acc.text_for(SourceId::Me));
    let oth_t = conc.acc.text_for(SourceId::Others);
    let ra = words(&ref_a_text);
    let (solo_w, conc_w) = (words(&solo_t), words(&conc_t));
    let r_solo = recall(&ra, &solo_w);
    let r_conc = recall(&ra, &conc_w);
    let ratio = if r_solo > 0.0 { r_conc / r_solo } else { f64::NAN };
    let xt_me = content_word_crosstalk(&conc_t, &ref_a_text, &ref_b_text);
    let xt_oth = content_word_crosstalk(&oth_t, &ref_b_text, &ref_a_text);
    log.line(format!("SOLO_QUIET words={} lines={} recall_vs_ref={r_solo:.3} text={solo_t:?}", solo_w.len(), line_count(&solo, SourceId::Me)));
    log.line(format!("CONC_QUIET words={} lines={} recall_vs_ref={r_conc:.3} text={conc_t:?}", conc_w.len(), line_count(&conc, SourceId::Me)));
    log.line(format!("CONC_OTHERS words={} lines={} recall_vs_ref_b={:.3}", words(&oth_t).len(), line_count(&conc, SourceId::Others), recall(&words(&ref_b_text), &words(&oth_t))));
    log.line(format!("RATIO conc_recall/solo_recall={ratio:.3} crosstalk_me={xt_me:.3} crosstalk_others={xt_oth:.3}"));
    let verdict = if r_solo < 0.5 {
        "INCONCLUSIVE (solo quiet baseline recall < 0.5; installed model cannot hear x0.02 alone)"
    } else if ratio >= 0.85 && xt_me == 0.0 && xt_oth == 0.0 {
        "PASS"
    } else {
        "FAIL (BUG #229 PRESENT IN INSTALLED DLL)"
    };
    log.line(format!("VERDICT {verdict}"));
}

#[test]
#[ignore]
fn gate_m2_attribution() {
    let mut log = Log::new("m2_attribution.txt");
    log.line("== M2 attribution: beckett on Me, endgame_nagg_nell on Others, both x1.0, one handle ==");
    if !ram_ok(&mut log, "pre") {
        return;
    }
    let a = clip_16k("beckett");
    let b = clip_16k("endgame_nagg_nell");
    let ref_a = run_session(Some(&a), None).acc.text_for(SourceId::Me);
    let ref_b = run_session(None, Some(&b)).acc.text_for(SourceId::Others);
    let s = run_session(Some(&a), Some(&b));
    let (me, oth) = (s.acc.text_for(SourceId::Me), s.acc.text_for(SourceId::Others));
    let (x_me, x_oth) = (content_word_crosstalk(&me, &ref_a, &ref_b), content_word_crosstalk(&oth, &ref_b, &ref_a));
    log.line(format!("ME words={} recall_vs_solo={:.3} text={me:?}", words(&me).len(), recall(&words(&ref_a), &words(&me))));
    log.line(format!("OTHERS words={} recall_vs_solo={:.3}", words(&oth).len(), recall(&words(&ref_b), &words(&oth))));
    log.line(format!("CROSSTALK me={x_me:.3} others={x_oth:.3}"));
    let mono = s.acc.lines().windows(1).count();
    log.line(format!("lines={mono} monotonic_fixes={} wall_s={:.1}", s.acc.monotonic_fixes, s.wall_s));
    log.line(format!("VERDICT {}", if x_me == 0.0 && x_oth == 0.0 { "PASS" } else { "FAIL" }));
}

#[test]
#[ignore]
fn gate_m2_resampler_eval() {
    use super::resample::tests::{run_chunked, tone};
    let mut log = Log::new("m2_resampler_eval.txt");
    log.line("== M2 resampler evaluation (run in --release) ==");
    // DSP
    let rms = |x: &[f32]| (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    for src in [48_000u32, 44_100] {
        let t = tone(12_000.0, src, 1.0, 0.5);
        let y = run_chunked(&t, src, src as usize / 100);
        let rej = 20.0 * (rms(&t) / rms(&y[200..y.len() - 200])).log10();
        let yl = run_resampler(LinearResampler::new(src, 16_000), &t);
        let rej_lin = 20.0 * (rms(&t) / rms(&yl[200..yl.len() - 200])).log10();
        let mut pb = Vec::new();
        for f in [440.0, 3_000.0] {
            let t = tone(f, src, 1.0, 0.5);
            let y = run_chunked(&t, src, src as usize / 100);
            pb.push(format!("{f}Hz={:+.3}dB", 20.0 * (rms(&y[200..y.len() - 200]) / rms(&t)).log10()));
        }
        log.line(format!("DSP src={src} alias12k_fir={rej:.1}dB alias12k_linear={rej_lin:.1}dB passband {}", pb.join(" ")));
    }
    let x = tone(1000.0, 48_000, 10.0, 0.3);
    let t0 = Instant::now();
    let y = run_chunked(&x, 48_000, 480);
    let rtf = t0.elapsed().as_secs_f64() / 10.0;
    log.line(format!("RTF fir 48k->16k = {rtf:.5} (out {} samples) gate < 0.05 => {}", y.len(), if rtf < 0.05 { "PASS" } else { "FAIL" }));

    // ASR parity: native -> 48 kHz (linear up) -> 16 kHz via linear vs FIR
    if !ram_ok(&mut log, "pre-asr") {
        return;
    }
    let mut deltas = Vec::new();
    for name in ["beckett", "endgame_nagg_nell"] {
        let (x, rate) = read_wav_mono(name);
        let up = run_resampler(LinearResampler::new(rate, 48_000), &x);
        let reference = words(&run_session(Some(&clip_16k(name)), None).acc.text_for(SourceId::Me));
        let lin = words(&run_session(Some(&run_resampler(LinearResampler::new(48_000, 16_000), &up)), None).acc.text_for(SourceId::Me));
        let fir = words(&run_session(Some(&run_resampler(StreamingFirResampler::new(48_000, 16_000), &up)), None).acc.text_for(SourceId::Me));
        let (rl, rf) = (recall(&reference, &lin), recall(&reference, &fir));
        let missing = |h: &[String]| reference.iter().filter(|w| !h.contains(w)).cloned().collect::<Vec<_>>();
        log.line(format!("ASR clip={name} ref_words={} linear_recall={rl:.4} fir_recall={rf:.4} delta_fir_minus_linear={:+.4}", reference.len(), rf - rl));
        log.line(format!("  missing_in_linear={:?}", missing(&lin)));
        log.line(format!("  missing_in_fir={:?}", missing(&fir)));
        deltas.push(rf - rl);
    }
    let avg = deltas.iter().sum::<f64>() / deltas.len() as f64;
    log.line(format!("ASR average recall delta (fir - linear) = {avg:+.4}; FIR default if avg > -0.03"));
    log.line(format!("DECISION {}", if avg > -0.03 { "KEEP StreamingFirResampler as default" } else { "FALL BACK to LinearResampler as default" }));
}
