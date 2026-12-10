//! Offline, deterministic real-model gates (`#[ignore]`: they need the Moonshine model and
//! staged DLLs). No microphone, no playback. Run one per process, for example:
//!   set LOCALDICTATE_MOONSHINE_DLL=D:\Projects\LocalDictate-R04\stage\moonshine.dll
//!   cargo test --offline --locked --release --lib gate_m2_vad -- --ignored --nocapture --test-threads=1
//! Every gate appends to a log file under `R04_RUN_DIR` (default D:\Projects\LocalDictate-R04\runs\s1).

use super::accumulator::{content_word_crosstalk, TranscriptAccumulator};
use super::backend::{BackendEvent, TranscriptionBackend};
use super::backend::RecycleReason;
use super::backend_inproc::{Engine, InProcBackend, InProcConfig, MoonshineEngine};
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

fn cycled(x: &[f32], total: usize) -> Vec<f32> {
    (0..total).map(|i| x[i % x.len()]).collect()
}

/// 90 s paced dual-stream ingest: PrivateUsage growth with return_audio_data=false vs default.
/// AB_MODE=false|true selects the option (run each in its own process).
#[test]
#[ignore]
fn gate_m3_return_audio_ab() {
    let mode = std::env::var("AB_MODE").unwrap_or_else(|_| "false".into());
    let mut log = Log::new("m3_return_audio_ab.txt");
    log.line(format!("== M3 return_audio_data A/B: return_audio_data={mode} (identify_speakers=false in both) =="));
    if !ram_ok(&mut log, "pre") {
        return;
    }
    let secs = 90usize;
    let me = cycled(&clip_16k("beckett"), secs * 16_000);
    let ot = cycled(&clip_16k("endgame_nagg_nell"), secs * 16_000);
    let api = std::sync::Arc::new(crate::moonshine::MoonshineApi::load().expect("dll"));
    let opts: Vec<(&str, &str)> = if mode == "true" {
        vec![("identify_speakers", "false")]
    } else {
        vec![("return_audio_data", "false"), ("identify_speakers", "false")]
    };
    let mut eng = MoonshineEngine::open_with(api, &model_dir(), 4, &opts).expect("open");
    let t0 = Instant::now();
    let mut samples: Vec<(f64, f64)> = Vec::new();
    let mut lines = Vec::new();
    for i in 0..secs * 10 {
        let target = Duration::from_millis(i as u64 * 100);
        if let Some(w) = target.checked_sub(t0.elapsed()) {
            std::thread::sleep(w);
        }
        eng.feed(SourceId::Me, &me[i * 1600..(i + 1) * 1600]).unwrap();
        eng.feed(SourceId::Others, &ot[i * 1600..(i + 1) * 1600]).unwrap();
        if i % 4 == 3 {
            lines.clear();
            eng.poll(SourceId::Me, false, &mut lines).unwrap();
            eng.poll(SourceId::Others, false, &mut lines).unwrap();
        }
        if i % 100 == 0 {
            let mb = sysmem::private_bytes() as f64 / 1048576.0;
            samples.push((i as f64 / 10.0, mb));
            log.line(format!("MEM t_s={:.0} private_mb={mb:.1} avail_mb={}", i as f64 / 10.0, sysmem::available_phys_bytes() / sysmem::MIB));
            if !ram_ok(&mut log, "loop") {
                eng.close();
                return;
            }
        }
    }
    let end = sysmem::private_bytes() as f64 / 1048576.0;
    samples.push((secs as f64, end));
    eng.close();
    let after_free = sysmem::private_bytes() as f64 / 1048576.0;
    // Slope from t=10 s (post warm-up) to the end.
    let (t_a, m_a) = samples.iter().find(|(t, _)| *t >= 10.0).copied().unwrap();
    let slope = (end - m_a) / (secs as f64 - t_a);
    log.line(format!("RESULT return_audio_data={mode} start_mb={:.1} at10s_mb={m_a:.1} end_mb={end:.1} slope_mb_per_s={slope:.3} total_growth_mb={:.1} after_free_mb={after_free:.1}", samples[0].1, end - samples[0].1));
}

fn edit_distance(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() as f64 - 1.0) * p).round() as usize]
}

/// Decisive gate: 5 real-time-paced cycles in ONE process with silence-gated full-handle recycles.
#[test]
#[ignore]
fn gate_m3_5cycle() {
    const CYCLE_S: usize = 120;
    const CYCLES: usize = 5;
    const TOTAL_S: usize = CYCLE_S * CYCLES + 40;
    let mut log = Log::new("m3_5cycle.txt");
    log.line("== M3 5-cycle real-time paced gate (beckett on Me, endgame on Others, recycle every 120 s) ==");
    if !ram_ok(&mut log, "pre") {
        return;
    }
    let total = TOTAL_S * 16_000;
    let mut me = cycled(&clip_16k("beckett"), total);
    let mut ot = cycled(&clip_16k("endgame_nagg_nell"), total);
    // 1.5 s of digital silence on both sources, 5 s after every recycle request point.
    for k in 0..=CYCLES {
        let s = (CYCLE_S * k + 5) * 16_000;
        for x in [&mut me, &mut ot] {
            for v in x[s..(s + 24_000).min(total)].iter_mut() {
                *v = 0.0;
            }
        }
    }
    let cfg = InProcConfig {
        recycle_after: None,
        watchdog: None,
        quiet_wait_cap: Duration::from_secs(30),
        ..Default::default()
    };
    let mut b = InProcBackend::moonshine(model_dir(), 4, cfg);
    let t_open = Instant::now();
    b.start(&[SourceId::Me, SourceId::Others]).expect("start");
    log.line(format!("INITIAL_OPEN ms={} private_mb={:.1}", t_open.elapsed().as_millis(), sysmem::private_bytes() as f64 / 1048576.0));
    let t0 = Instant::now();
    let blocks = TOTAL_S * 10;
    let mut events: Vec<(BackendEvent, f64)> = Vec::new();
    let mut peaks = vec![0u64; CYCLES + 2];
    let mut cycle_wall = vec![0f64; CYCLES + 1];
    let mut rxs = Vec::new();
    let mut aborted = false;
    for i in 0..blocks {
        let target = Duration::from_millis(i as u64 * 100);
        if let Some(w) = target.checked_sub(t0.elapsed()) {
            std::thread::sleep(w);
        }
        if i > 0 && i % (CYCLE_S * 10) == 0 && i / (CYCLE_S * 10) <= CYCLES {
            let k = i / (CYCLE_S * 10);
            cycle_wall[k] = t0.elapsed().as_secs_f64();
            rxs.push(b.request_recycle(RecycleReason::Manual).expect("request"));
            log.line(format!("RECYCLE_REQUEST k={k} t_s={:.1}", cycle_wall[k]));
        }
        let t_ms = i as u64 * 100;
        b.feed(SourceId::Me, &me[i * 1600..(i + 1) * 1600], t_ms).unwrap();
        b.feed(SourceId::Others, &ot[i * 1600..(i + 1) * 1600], t_ms).unwrap();
        let mut v = Vec::new();
        b.poll(&mut v);
        let now = t0.elapsed().as_secs_f64();
        events.extend(v.into_iter().map(|e| (e, now)));
        if i % 10 == 0 {
            let cyc = (i / (CYCLE_S * 10)).min(CYCLES);
            peaks[cyc] = peaks[cyc].max(sysmem::private_bytes());
        }
        if i % 100 == 0 {
            log.line(format!("MEM t_s={} private_mb={:.1} avail_mb={} inbox_depth={}", i / 10, sysmem::private_bytes() as f64 / 1048576.0, sysmem::available_phys_bytes() / sysmem::MIB, b.inbox_depth_blocks()));
            if !ram_ok(&mut log, "loop") {
                aborted = true;
                break;
            }
        }
    }
    let mut reports = Vec::new();
    for rx in &rxs {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(r) => reports.push(r),
            Err(_) => reports.push(Err(super::backend::BackendError::Other("no report".into()))),
        }
    }
    let wall_total = t0.elapsed().as_secs_f64();
    let records = b.recycle_records();
    let dropped: u64 = [SourceId::Me, SourceId::Others].iter().map(|s| b.inbox_stats(*s).dropped_blocks).sum();
    let max_depth = b.max_inbox_depth_blocks();
    b.stop().expect("stop");
    let mut tail = Vec::new();
    b.poll(&mut tail);
    events.extend(tail.into_iter().map(|e| (e, wall_total)));
    let mut acc = TranscriptAccumulator::new();
    acc.apply_all(events.iter().map(|(e, _)| e.clone()));
    log.line(format!("PRIVATE_AFTER_STOP_MB {:.1}", sysmem::private_bytes() as f64 / 1048576.0));

    // pacing validity
    let mut pacing_ok = true;
    for k in 1..=CYCLES {
        let w = if k == 1 { cycle_wall[1] } else { cycle_wall[k] - cycle_wall[k - 1] };
        let ok = w >= 0.95 * CYCLE_S as f64 && w <= 1.25 * CYCLE_S as f64;
        pacing_ok &= ok;
        log.line(format!("PACING cycle={k} audio_s={CYCLE_S} wall_s={w:.2} ok={ok}"));
    }
    // lag per cycle: wall when a Final reached us minus when its audio finished (paced clock)
    for k in 1..=CYCLES {
        let (lo, hi) = (((k - 1) * CYCLE_S * 1000) as u64, (k * CYCLE_S * 1000) as u64);
        let mut lags: Vec<f64> = events
            .iter()
            .filter_map(|(e, w)| match e {
                BackendEvent::Final { end_ms, .. } if *end_ms >= lo && *end_ms < hi => Some((w * 1000.0 - *end_ms as f64).max(0.0)),
                _ => None,
            })
            .collect();
        lags.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let r = records.get(k - 1);
        let mb = |v: u64| v as f64 / 1048576.0;
        log.line(format!(
            "CYCLE {k}: pre_recycle_peak_mb={:.1} trough_after_free_mb={:.1} post_open_mb={:.1} blackout_ms={} catchup_ms={} max_queue_depth_blocks={} forced_cut={} attempts={} lag_ms median={:.0} p95={:.0} max={:.0} (n={})",
            mb(peaks[k - 1]),
            r.map_or(0.0, |r| mb(r.trough_bytes)),
            r.map_or(0.0, |r| mb(r.post_open_bytes)),
            r.map_or(0, |r| r.blackout_ms),
            r.map_or(0, |r| r.catchup_ms),
            r.map_or(0, |r| r.max_depth_blocks),
            r.map_or(false, |r| r.forced_cut),
            r.map_or(0, |r| r.attempts),
            pct(&lags, 0.5), pct(&lags, 0.95), lags.last().copied().unwrap_or(0.0), lags.len()
        ));
    }
    log.line(format!("TOTALS dropped_blocks={dropped} max_inbox_depth_blocks={max_depth} recycles_done={} aborted={aborted} wall_s={wall_total:.1} warnings={:?} fatal={:?}", records.len(), acc.warnings, acc.fatal));

    // continuous control on identical audio (unpaced, no recycle)
    log.line("-- control: same audio, one continuous handle, no recycle --");
    let ctrl = if aborted || !ram_ok(&mut log, "control") { None } else { Some(run_session(Some(&me), Some(&ot))) };
    if let Some(c) = &ctrl {
        for src in [SourceId::Me, SourceId::Others] {
            let cw = words(&c.acc.text_for(src));
            let rw = words(&acc.text_for(src));
            let all = edit_distance(&cw, &rw);
            // boundary windows: lines starting within [t-5 s, t+10 s] of each recycle point
            let (mut be, mut bn) = (0usize, 0usize);
            for k in 1..=CYCLES {
                let (lo, hi) = ((k * CYCLE_S * 1000 - 5000) as u64, (k * CYCLE_S * 1000 + 10_000) as u64);
                let pick = |a: &TranscriptAccumulator| words(&a.lines().iter().filter(|l| l.src == src && l.start_ms >= lo && l.start_ms < hi).map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "));
                let (cb, rb) = (pick(&c.acc), pick(&acc));
                be += edit_distance(&cb, &rb);
                bn += cb.len();
            }
            log.line(format!("PARITY src={} control_words={} recycled_words={} edit={all} ({:.2}%) boundary_edit={be}/{bn} ({:.2}%)", src.as_str(), cw.len(), rw.len(), 100.0 * all as f64 / cw.len().max(1) as f64, 100.0 * be as f64 / bn.max(1) as f64));
        }
    }

    // --- R03 section 1 switching criteria (A -> B) ---
    let mb = |v: u64| v as f64 / 1048576.0;
    let tr: Vec<f64> = records.iter().map(|r| mb(r.trough_bytes)).collect();
    let mut escalate = Vec::new();
    if tr.len() == CYCLES {
        let g = tr[4] - tr[1];
        let max_step = (2..5).map(|i| tr[i] - tr[i - 1]).fold(f64::MIN, f64::max);
        log.line(format!("GATE1 trough growth cycles 2-5: t5-t2={g:+.1} MB, max consecutive step={max_step:+.1} MB (limit < 20) => {}", if g < 20.0 && max_step < 20.0 { "PASS" } else { "ESCALATE TO B" }));
        if !(g < 20.0 && max_step < 20.0) {
            escalate.push(1);
        }
        let d = tr[4] - tr[0];
        log.line(format!("GATE4 post-free cycle5 - cycle1 = {d:+.1} MB (limit <= 60) => {}", if d <= 60.0 { "PASS" } else { "ESCALATE TO B" }));
        if d > 60.0 {
            escalate.push(4);
        }
    } else {
        log.line(format!("GATE1/GATE4 INCOMPLETE: only {} recycles recorded", tr.len()));
        escalate.push(1);
    }
    let fails = acc.warnings.iter().filter(|w| w.contains("reload failed")).count() + usize::from(acc.fatal.is_some()) + reports.iter().filter(|r| r.is_err()).count();
    log.line(format!("GATE2 reload failures/crashes = {fails} (limit 0) => {}", if fails == 0 { "PASS" } else { "ESCALATE TO B" }));
    if fails > 0 {
        escalate.push(2);
    }
    let worst_b = records.iter().map(|r| r.blackout_ms).max().unwrap_or(0);
    let worst_c = records.iter().map(|r| r.catchup_ms).max().unwrap_or(0);
    let g3 = worst_b <= 5000 && worst_c <= 15_000 && records.len() == CYCLES;
    log.line(format!("GATE3 worst blackout={worst_b} ms (<= 5000), worst catch-up={worst_c} ms (<= 15000) => {}", if g3 { "PASS" } else { "ESCALATE TO B" }));
    if !g3 {
        escalate.push(3);
    }
    log.line(format!("PACING_VALID {pacing_ok}"));
    log.line(format!("VERDICT {}", if escalate.is_empty() && pacing_ok { "CANDIDATE A PASS".to_string() } else { format!("ESCALATE TO B (gates {escalate:?}, pacing_ok={pacing_ok})") }));
}
