//! Real-model checks for the switchable engines. Ignored by default because they need the
//! model files. Run with:
//!   LD_E2E_WAV=<16k mono wav> LD_E2E_REF=<reference txt> cargo test --test engines_real -- --ignored --nocapture
//! Whisper also needs LOCALDICTATE_WHISPER_PYTHON pointing at a python with faster-whisper.

use localdictate::audio::read_pcm_wav;
use localdictate::config::DictateConfig;
use localdictate::engine::{build_engine, EngineKind};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

fn words(t: &str) -> Vec<String> {
    t.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Fraction of reference words found in the hypothesis (bag of words, order ignored).
fn recall(reference: &str, hyp: &str) -> f64 {
    let mut pool: HashMap<String, usize> = HashMap::new();
    for w in words(hyp) {
        *pool.entry(w).or_default() += 1;
    }
    let refw = words(reference);
    let hit = refw
        .iter()
        .filter(|w| match pool.get_mut(*w) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        })
        .count();
    hit as f64 / refw.len().max(1) as f64
}

fn run(kind: EngineKind, floor: f64) {
    let wav = PathBuf::from(std::env::var("LD_E2E_WAV").expect("set LD_E2E_WAV"));
    let reference = std::fs::read_to_string(std::env::var("LD_E2E_REF").expect("set LD_E2E_REF")).unwrap();
    let reference: String = reference.lines().filter(|l| !l.starts_with("Section ")).collect::<Vec<_>>().join(" ");
    let cfg = DictateConfig { engine: kind.id().to_string(), ..Default::default() };
    let pcm = read_pcm_wav(&wav, 16_000, 1, 2).unwrap();
    let engine = build_engine(&cfg);
    assert_eq!(engine.kind(), kind);
    assert!(engine.is_model_ready(), "{} model files not found: {}", kind.id(), engine.describe());

    let t = Instant::now();
    engine.load().unwrap();
    let load = t.elapsed();

    let t = Instant::now();
    let batch = engine.transcribe_pcm16(&pcm, 16_000).unwrap();
    let batch_t = t.elapsed();

    engine.start_stream(0.35).unwrap();
    for chunk in pcm.chunks(3200) {
        engine.push_pcm_chunk(chunk, 16_000).unwrap();
    }
    let t = Instant::now();
    let streamed = engine.finish_stream().unwrap();
    let finish_t = t.elapsed();

    let r = recall(&reference, &batch);
    println!("{}: load {load:.1?}, batch {batch_t:.1?}, finish-after-stop {finish_t:.1?}, recall {r:.3}\n{batch}", kind.id());
    assert!(r >= floor, "recall {r:.3} below {floor}");
    assert_eq!(batch.trim(), streamed.trim(), "start/push/finish path must match the batch path");
    engine.close();
}

#[test]
#[ignore]
fn parakeet_v2_transcribes_a_real_recording() {
    run(EngineKind::ParakeetV2, 0.85);
}

#[test]
#[ignore]
fn whisper_medium_en_transcribes_a_real_recording() {
    run(EngineKind::WhisperMediumEn, 0.85);
}

#[test]
#[ignore]
fn parakeet_conversation_backend_transcribes_two_sources() {
    use localdictate::conversation::backend::{BackendEvent, TranscriptionBackend};
    use localdictate::conversation::backend_inproc::{InProcBackend, InProcConfig};
    use localdictate::conversation::SourceId;
    use localdictate::parakeet::resolve_parakeet_dir;

    let me = PathBuf::from(std::env::var("LD_E2E_WAV").expect("set LD_E2E_WAV"));
    let others = PathBuf::from(std::env::var("LD_E2E_WAV2").expect("set LD_E2E_WAV2"));
    let pcm = |p: &PathBuf| -> Vec<f32> {
        let bytes = read_pcm_wav(p, 16_000, 1, 2).unwrap();
        bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
    };
    let (a, b) = (pcm(&me), pcm(&others));
    let mut backend = InProcBackend::parakeet(resolve_parakeet_dir(""), InProcConfig::default());
    backend.start(&[SourceId::Me, SourceId::Others]).unwrap();

    let t = Instant::now();
    let block = 1600; // 100 ms
    let blocks = a.len().max(b.len()).div_ceil(block).min(900); // first 90 s of each
    let mut events = Vec::new();
    for i in 0..blocks {
        let ms = (i * 100) as u64;
        for (src, pcm) in [(SourceId::Me, &a), (SourceId::Others, &b)] {
            let lo = (i * block).min(pcm.len());
            let hi = ((i + 1) * block).min(pcm.len());
            if hi > lo {
                backend.feed(src, &pcm[lo..hi], ms).unwrap();
            }
        }
        backend.poll(&mut events);
        std::thread::sleep(std::time::Duration::from_millis(33)); // 3x real time
    }
    let mut quiet_for = 0;
    let mut seen = events.len();
    while quiet_for < 16 && t.elapsed().as_secs() < 240 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        backend.poll(&mut events);
        if events.len() == seen { quiet_for += 1 } else { quiet_for = 0; seen = events.len() }
    }
    backend.stop().unwrap();
    backend.poll(&mut events);

    let text = |who: SourceId| -> String {
        events
            .iter()
            .filter_map(|e| match e {
                BackendEvent::Final { src, text, .. } if *src == who => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (tm, to) = (text(SourceId::Me), text(SourceId::Others));
    let partials = events.iter().filter(|e| matches!(e, BackendEvent::Partial { .. })).count();
    println!("elapsed {:.1?}, partials {partials}\nME: {tm}\nOTHERS: {to}", t.elapsed());
    assert!(tm.split_whitespace().count() > 40, "Me produced too little text");
    assert!(to.split_whitespace().count() > 40, "Others produced too little text");
    assert!(!events.iter().any(|e| matches!(e, BackendEvent::Fatal(_))), "backend reported Fatal");
}
