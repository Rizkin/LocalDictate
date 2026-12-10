//! Conversation Mode on Parakeet. Parakeet does not stream, so each source gets a small
//! speech/silence segmenter. A finished utterance becomes one final line, and a long
//! utterance gets a refreshed partial every few seconds. It plugs in at the `Engine` seam,
//! so the queues, time mapping and recycling in `InProcBackend` stay unchanged.

use super::backend_inproc::{Engine, EngineFactory, EngineLine};
use super::queue::SourceId;
use std::path::PathBuf;

const RATE: usize = 16_000;
const FRAME: usize = RATE * 30 / 1000;
const PREROLL: usize = RATE * 300 / 1000;
const END_SILENCE: usize = RATE * 700 / 1000;
const MIN_SPEECH: usize = RATE * 250 / 1000;
/// Unbroken speech is forced out at this length, at the quietest point of its last `DIP_WINDOW`
/// instead of mid-word. Short windows also keep Parakeet from looping on long inputs.
const MAX_UTTERANCE: usize = RATE * 10;
const DIP_WINDOW: usize = RATE * 2;
const PARTIAL_EVERY: usize = RATE * 2;
const MIN_THRESHOLD: f32 = 0.008;

pub trait Recognizer {
    fn recognize(&mut self, audio: &[f32]) -> Result<String, String>;
}

impl Recognizer for crate::parakeet::ParakeetSession {
    fn recognize(&mut self, audio: &[f32]) -> Result<String, String> {
        self.transcribe(audio.to_vec())
    }
}

#[derive(Default)]
struct Segmenter {
    fed: usize,
    tail: Vec<f32>,
    buf: Vec<f32>,
    start: usize,
    speech: usize,
    voiced_frames: Vec<usize>,
    silence: usize,
    in_speech: bool,
    floor: f32,
    next_id: u64,
    partial_len: usize,
    partial: String,
    finals: Vec<EngineLine>,
    closed: bool,
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

impl Segmenter {
    fn push(&mut self, pcm: &[f32], rec: &mut dyn Recognizer) -> Result<(), String> {
        self.tail.extend_from_slice(pcm);
        let mut used = 0;
        while self.tail.len() - used >= FRAME {
            let frame: Vec<f32> = self.tail[used..used + FRAME].to_vec();
            used += FRAME;
            self.frame(&frame, rec)?;
        }
        self.tail.drain(..used);
        Ok(())
    }

    fn frame(&mut self, f: &[f32], rec: &mut dyn Recognizer) -> Result<(), String> {
        let level = rms(f);
        let threshold = (self.floor * 3.0).max(MIN_THRESHOLD);
        let loud = level > threshold;
        if !loud {
            self.floor = if self.floor == 0.0 { level } else { self.floor * 0.95 + level * 0.05 };
        }
        let at = self.fed;
        self.fed += f.len();
        if loud {
            self.voiced_frames.push(at);
        }

        if !self.in_speech {
            self.buf.extend_from_slice(f);
            if self.buf.len() > PREROLL {
                let cut = self.buf.len() - PREROLL;
                self.buf.drain(..cut);
            }
            if loud {
                self.in_speech = true;
                self.start = (at + f.len()).saturating_sub(self.buf.len());
                self.speech = f.len();
                self.silence = 0;
                self.partial_len = 0;
            }
            return Ok(());
        }

        self.buf.extend_from_slice(f);
        if loud {
            self.speech += f.len();
            self.silence = 0;
        } else {
            self.silence += f.len();
        }
        if self.silence >= END_SILENCE {
            return self.finish_utterance(rec);
        }
        if self.buf.len() >= MAX_UTTERANCE {
            return self.split_at_dip(rec);
        }
        if self.buf.len() >= self.partial_len + PARTIAL_EVERY && self.speech >= MIN_SPEECH {
            self.partial_len = self.buf.len();
            self.partial = rec.recognize(&self.buf)?;
        }
        Ok(())
    }

    /// Cut at the lowest-RMS frame of the trailing `DIP_WINDOW`; the rest carries on as the
    /// next utterance of the same unbroken speech.
    fn split_at_dip(&mut self, rec: &mut dyn Recognizer) -> Result<(), String> {
        let n = self.buf.len();
        let mut best = (f32::MAX, n);
        let mut i = n.saturating_sub(DIP_WINDOW);
        while i + FRAME <= n {
            let level = rms(&self.buf[i..i + FRAME]);
            if level <= best.0 {
                best = (level, i + FRAME / 2);
            }
            i += FRAME;
        }
        let cut = best.1.clamp(1, n);
        let text = rec.recognize(&self.buf[..cut])?;
        if !text.trim().is_empty() {
            self.finals.push(EngineLine {
                id: self.next_id,
                text,
                start_s: self.start as f32 / RATE as f32,
                dur_s: cut as f32 / RATE as f32,
                complete: true,
            });
        }
        self.next_id += 1;
        self.buf.drain(..cut);
        self.start += cut;
        let consumed = self.voiced_frames.partition_point(|&at| at + FRAME <= self.start);
        self.voiced_frames.drain(..consumed);
        self.speech = self.voiced_frames.iter()
            .map(|&at| at + FRAME - at.max(self.start))
            .sum();
        self.silence = self.silence.min(self.buf.len());
        self.partial.clear();
        self.partial_len = 0;
        Ok(())
    }

    fn finish_utterance(&mut self, rec: &mut dyn Recognizer) -> Result<(), String> {
        if self.in_speech && self.speech >= MIN_SPEECH {
            let trim = self.silence.saturating_sub(PREROLL).min(self.buf.len());
            let text = rec.recognize(&self.buf[..self.buf.len() - trim])?;
            if !text.trim().is_empty() {
                self.finals.push(EngineLine {
                    id: self.next_id,
                    text,
                    start_s: self.start as f32 / RATE as f32,
                    dur_s: (self.buf.len() - trim) as f32 / RATE as f32,
                    complete: true,
                });
            }
            self.next_id += 1;
        }
        self.buf.clear();
        self.in_speech = false;
        self.speech = 0;
        self.voiced_frames.clear();
        self.silence = 0;
        self.partial.clear();
        self.partial_len = 0;
        Ok(())
    }

    fn lines(&mut self, finalize: bool, rec: &mut dyn Recognizer, out: &mut Vec<EngineLine>) -> Result<(), String> {
        if finalize {
            self.finish_utterance(rec)?;
            self.closed = true;
        }
        out.append(&mut self.finals);
        if !finalize && self.in_speech && !self.partial.trim().is_empty() {
            out.push(EngineLine {
                id: self.next_id,
                text: self.partial.clone(),
                start_s: self.start as f32 / RATE as f32,
                dur_s: self.buf.len() as f32 / RATE as f32,
                complete: false,
            });
        }
        Ok(())
    }
}

pub struct ParakeetEngine {
    rec: Box<dyn Recognizer>,
    segs: [Segmenter; 2],
}

fn ix(src: SourceId) -> usize {
    match src {
        SourceId::Me => 0,
        SourceId::Others => 1,
    }
}

impl ParakeetEngine {
    pub fn new(rec: Box<dyn Recognizer>) -> Self {
        Self { rec, segs: [Segmenter::default(), Segmenter::default()] }
    }
}

impl Engine for ParakeetEngine {
    fn feed(&mut self, src: SourceId, pcm: &[f32]) -> Result<(), String> {
        let seg = &mut self.segs[ix(src)];
        if seg.closed {
            return Err("stream finalized".to_string());
        }
        seg.push(pcm, self.rec.as_mut())
    }

    fn poll(&mut self, src: SourceId, finalize: bool, out: &mut Vec<EngineLine>) -> Result<(), String> {
        let seg = &mut self.segs[ix(src)];
        if seg.closed {
            return Err("stream finalized".to_string());
        }
        seg.lines(finalize, self.rec.as_mut(), out)
    }

    fn close(&mut self) {
        self.segs = [Segmenter::default(), Segmenter::default()];
    }
}

pub fn parakeet_factory(dir: PathBuf) -> EngineFactory {
    Box::new(move || {
        let session = crate::parakeet::ParakeetSession::open(&dir)?;
        Ok(Box::new(ParakeetEngine::new(Box::new(session))) as Box<dyn Engine>)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Count;
    impl Recognizer for Count {
        fn recognize(&mut self, audio: &[f32]) -> Result<String, String> {
            Ok(format!("{} ms", audio.len() * 1000 / RATE))
        }
    }

    fn tone(secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect()
    }
    fn quiet(secs: f32) -> Vec<f32> {
        vec![0.0005; (secs * RATE as f32) as usize]
    }

    fn engine() -> ParakeetEngine {
        ParakeetEngine::new(Box::new(Count))
    }

    fn poll(e: &mut ParakeetEngine, src: SourceId, finalize: bool) -> Vec<EngineLine> {
        let mut out = Vec::new();
        e.poll(src, finalize, &mut out).unwrap();
        out
    }

    #[test]
    fn an_utterance_becomes_one_final_with_stream_relative_start() {
        let mut e = engine();
        for chunk in [quiet(1.0), tone(1.5), quiet(1.2)] {
            e.feed(SourceId::Me, &chunk).unwrap();
        }
        let lines = poll(&mut e, SourceId::Me, false);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].complete);
        assert!((lines[0].start_s - 0.7).abs() < 0.1, "start {}", lines[0].start_s);
        assert!(lines[0].dur_s > 1.5 && lines[0].dur_s < 2.2, "dur {}", lines[0].dur_s);
        assert!(poll(&mut e, SourceId::Me, false).is_empty(), "a final is reported once");
    }

    #[test]
    fn silence_alone_produces_nothing() {
        let mut e = engine();
        e.feed(SourceId::Me, &quiet(5.0)).unwrap();
        assert!(poll(&mut e, SourceId::Me, true).is_empty());
    }

    #[test]
    fn long_speech_gets_a_partial_then_a_final() {
        let mut e = engine();
        e.feed(SourceId::Others, &tone(5.0)).unwrap();
        let mid = poll(&mut e, SourceId::Others, false);
        assert_eq!(mid.len(), 1);
        assert!(!mid[0].complete);
        e.feed(SourceId::Others, &quiet(1.0)).unwrap();
        let done = poll(&mut e, SourceId::Others, false);
        assert_eq!(done.len(), 1);
        assert!(done[0].complete);
    }

    #[test]
    fn finalize_flushes_open_speech_and_closes_the_stream() {
        let mut e = engine();
        e.feed(SourceId::Me, &tone(2.0)).unwrap();
        let lines = poll(&mut e, SourceId::Me, true);
        assert!(lines.iter().any(|l| l.complete));
        assert!(e.feed(SourceId::Me, &tone(0.1)).is_err());
        e.feed(SourceId::Others, &tone(0.1)).unwrap();
    }

    #[test]
    fn sources_are_independent_and_unbroken_speech_is_cut_at_the_cap() {
        let mut e = engine();
        e.feed(SourceId::Me, &tone(27.0)).unwrap();
        let lines = poll(&mut e, SourceId::Me, false);
        assert!(lines.iter().any(|l| l.complete && l.dur_s <= 10.1), "{lines:?}");
        assert!(poll(&mut e, SourceId::Others, false).is_empty());
    }

    #[test]
    fn quiet_suffix_after_forced_cut_does_not_make_a_second_final() {
        let mut e = engine();
        for chunk in [tone(9.4), vec![0.0; FRAME * 2], quiet(0.64)] {
            e.feed(SourceId::Others, &chunk).unwrap();
        }
        let lines = poll(&mut e, SourceId::Others, true);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].complete && lines[0].dur_s < 9.6);
    }

    #[test]
    fn forced_cut_lands_on_the_quietest_dip_not_mid_word() {
        let mut e = engine();
        // Speech with a 150 ms dip at 9.0 s, then more speech: the 10 s cap fires at ~10 s.
        for chunk in [tone(9.0), quiet(0.15), tone(3.0)] {
            e.feed(SourceId::Me, &chunk).unwrap();
        }
        let lines = poll(&mut e, SourceId::Me, false);
        let first = lines.iter().find(|l| l.complete).expect("a forced final");
        assert!(first.dur_s > 8.9 && first.dur_s < 9.3, "cut at {}", first.dur_s);
        // The remainder keeps going as the next utterance, starting where the cut was.
        let rest = poll(&mut e, SourceId::Me, true);
        let next = rest.iter().find(|l| l.complete).expect("remainder final");
        assert!((next.start_s - (first.start_s + first.dur_s)).abs() < 0.05, "{first:?} {next:?}");
    }
}
