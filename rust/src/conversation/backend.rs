//! The seam between conversation logic and the speech engine. Everything above talks to
//! `TranscriptionBackend`; `InProcBackend` (A) or a future subprocess backend (B) plug in.

use super::queue::SourceId;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum BackendError {
    NotStarted,
    AlreadyStarted,
    /// Operation is not available on this backend.
    Unsupported(&'static str),
    Load(String),
    Feed(String),
    Stopped,
    Other(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::NotStarted => write!(f, "backend not started"),
            BackendError::AlreadyStarted => write!(f, "backend already started"),
            BackendError::Unsupported(w) => write!(f, "unsupported: {w}"),
            BackendError::Load(e) => write!(f, "model load failed: {e}"),
            BackendError::Feed(e) => write!(f, "feed failed: {e}"),
            BackendError::Stopped => write!(f, "backend stopped"),
            BackendError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BackendError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecycleReason {
    Timer,
    Watchdog,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecyclePhase {
    Requested,
    WaitingForQuiet,
    Draining,
    Freed,
    Reloading,
    Resumed,
    CatchingUp,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecycleReport {
    pub reason: RecycleReason,
    /// Last audio fed to the old handle until first audio accepted by the new one.
    pub blackout_ms: u64,
    /// Resume until backlog depth < 1 s again.
    pub catchup_ms: u64,
    /// Cut happened at the hard cap rather than in a quiet window.
    pub forced_cut: bool,
    pub reload_attempts: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    Partial { src: SourceId, text: String, t_ms: u64 },
    Final { src: SourceId, text: String, start_ms: u64, end_ms: u64 },
    Recycling { phase: RecyclePhase },
    /// Audio dropped inside the backend (e.g. stop-mid-recycle tail discarded).
    Gap { src: SourceId, at_ms: u64, len_ms: u64, cause: String },
    /// Non-fatal condition worth surfacing (low RAM, deferred recycle, ...).
    Warning(String),
    Fatal(String),
}

pub trait TranscriptionBackend: Send {
    fn start(&mut self, sources: &[SourceId]) -> Result<(), BackendError>;
    /// Feed 16 kHz mono f32 with its session-clock start (ms). Never blocks > 50 ms.
    fn feed(&mut self, src: SourceId, pcm: &[f32], session_ms: u64) -> Result<(), BackendError>;
    /// Drain events (partial/final text, recycle progress). Non-blocking.
    fn poll(&mut self, out: &mut Vec<BackendEvent>);
    /// Full-handle recycle at a safe cut. Returns when new handle is ready.
    fn recycle(&mut self, reason: RecycleReason) -> Result<RecycleReport, BackendError>;
    /// Process PrivateUsage (or the child's under B).
    fn private_bytes(&self) -> u64;
    /// Flush finals, free everything.
    fn stop(&mut self) -> Result<(), BackendError>;
}

/// Dictation's model holder. Conversation Mode frees it first so two models are never
/// resident at once; dictation reloads lazily on its next use.
pub trait DictationResidency {
    fn unload(&self);
    fn is_loaded(&self) -> bool;
    /// Bring dictation back after Conversation Mode released it. Default: lazy reload.
    fn restore(&self) {}
}

impl DictationResidency for crate::moonshine::MoonshineTranscriber {
    fn unload(&self) {
        crate::moonshine::MoonshineTranscriber::unload(self)
    }
    fn is_loaded(&self) -> bool {
        crate::moonshine::MoonshineTranscriber::is_loaded(self)
    }
    fn restore(&self) {
        let _ = self.preload_async();
    }
}

/// Start a conversation backend with zero simultaneous model residency.
pub fn start_with_residency(
    dictation: &dyn DictationResidency,
    backend: &mut dyn TranscriptionBackend,
    sources: &[SourceId],
) -> Result<(), BackendError> {
    dictation.unload();
    backend.start(sources)
}

/// Deterministic backend for unit tests: every 1000 ms of non-silent audio fed for a
/// source becomes one `Final` line `"<src>-<n>"`.
pub struct FakeBackend {
    started: bool,
    events: Vec<BackendEvent>,
    acc: [(u64, Option<u64>, u32); 2], // (ms accumulated, start_ms, line counter)
    pub recycles: u32,
    pub fail_recycles: u32,
    pub fake_private_bytes: u64,
    pub fed_ms: [u64; 2],
}

const SPEECH_RMS: f32 = 0.01;

fn idx(src: SourceId) -> usize {
    match src {
        SourceId::Me => 0,
        SourceId::Others => 1,
    }
}

impl FakeBackend {
    pub fn new() -> Self {
        Self {
            started: false,
            events: Vec::new(),
            acc: [(0, None, 0); 2],
            recycles: 0,
            fail_recycles: 0,
            fake_private_bytes: 0,
            fed_ms: [0; 2],
        }
    }

    fn close_line(&mut self, src: SourceId, end_ms: u64) {
        let a = &mut self.acc[idx(src)];
        if let Some(start) = a.1.take() {
            a.2 += 1;
            let text = format!("{}-{}", src.as_str(), a.2);
            a.0 = 0;
            self.events.push(BackendEvent::Final { src, text, start_ms: start, end_ms });
        }
    }
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptionBackend for FakeBackend {
    fn start(&mut self, _sources: &[SourceId]) -> Result<(), BackendError> {
        if self.started {
            return Err(BackendError::AlreadyStarted);
        }
        self.started = true;
        Ok(())
    }

    fn feed(&mut self, src: SourceId, pcm: &[f32], session_ms: u64) -> Result<(), BackendError> {
        if !self.started {
            return Err(BackendError::NotStarted);
        }
        let ms = pcm.len() as u64 * 1000 / 16_000;
        self.fed_ms[idx(src)] += ms;
        let rms = (pcm.iter().map(|v| v * v).sum::<f32>() / pcm.len().max(1) as f32).sqrt();
        if rms >= SPEECH_RMS {
            let a = &mut self.acc[idx(src)];
            a.1.get_or_insert(session_ms);
            a.0 += ms;
            self.events.push(BackendEvent::Partial { src, text: "...".into(), t_ms: session_ms + ms });
            if self.acc[idx(src)].0 >= 1000 {
                self.close_line(src, session_ms + ms);
            }
        } else {
            self.close_line(src, session_ms);
        }
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<BackendEvent>) {
        out.append(&mut self.events);
    }

    fn recycle(&mut self, reason: RecycleReason) -> Result<RecycleReport, BackendError> {
        if !self.started {
            return Err(BackendError::NotStarted);
        }
        self.events.push(BackendEvent::Recycling { phase: RecyclePhase::Requested });
        if self.fail_recycles > 0 {
            self.fail_recycles -= 1;
            return Err(BackendError::Load("fake reload failure".into()));
        }
        self.recycles += 1;
        self.events.push(BackendEvent::Recycling { phase: RecyclePhase::Done });
        Ok(RecycleReport { reason, blackout_ms: 0, catchup_ms: 0, forced_cut: false, reload_attempts: 1 })
    }

    fn private_bytes(&self) -> u64 {
        self.fake_private_bytes
    }

    fn stop(&mut self) -> Result<(), BackendError> {
        if !self.started {
            return Ok(());
        }
        for (src, i) in [(SourceId::Me, 0), (SourceId::Others, 1)] {
            let end = self.acc[i].1.unwrap_or(0) + self.acc[i].0;
            self.close_line(src, end);
        }
        self.started = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speech() -> Vec<f32> {
        vec![0.1; 1600]
    }

    #[test]
    fn fake_emits_one_final_per_second_of_speech() {
        let mut b = FakeBackend::new();
        b.start(&[SourceId::Me]).unwrap();
        for i in 0..25u64 {
            b.feed(SourceId::Me, &speech(), i * 100).unwrap();
        }
        b.stop().unwrap();
        let mut ev = Vec::new();
        b.poll(&mut ev);
        let finals: Vec<_> = ev
            .iter()
            .filter_map(|e| match e {
                BackendEvent::Final { text, start_ms, end_ms, .. } => Some((text.clone(), *start_ms, *end_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 3);
        assert_eq!(finals[0], ("me-1".to_string(), 0, 1000));
        assert_eq!(finals[1].1, 1000);
    }

    #[test]
    fn lifecycle_errors() {
        let mut b = FakeBackend::new();
        assert_eq!(b.feed(SourceId::Me, &speech(), 0), Err(BackendError::NotStarted));
        b.start(&[SourceId::Me]).unwrap();
        assert_eq!(b.start(&[SourceId::Me]), Err(BackendError::AlreadyStarted));
        b.fail_recycles = 1;
        assert!(matches!(b.recycle(RecycleReason::Manual), Err(BackendError::Load(_))));
        assert_eq!(b.recycle(RecycleReason::Manual).unwrap().reload_attempts, 1);
    }
}
