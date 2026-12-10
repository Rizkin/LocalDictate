//! Conversation session lifecycle: owns the dictation lock and the two sources.

use super::capture::{set_failed, CaptureConfig, CaptureHandle, CaptureProvider, SourceState, StateSlot};
use super::clock::SessionClock;
use super::queue::{BoundedAudioQueue, QueueStats, SourceId, DEFAULT_CAPACITY_BLOCKS};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub enum ConvState {
    Idle,
    Starting,
    Capturing,
    Stopping,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SourceStats {
    pub src: SourceId,
    pub state: SourceState,
    pub queue: QueueStats,
    pub depth_blocks: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ConversationStats {
    pub duration_ms: u64,
    pub sources: Vec<SourceStats>,
}

struct SourceRuntime {
    src: SourceId,
    queue: Arc<BoundedAudioQueue>,
    state: StateSlot,
    handle: Option<Box<dyn CaptureHandle>>,
}

struct Inner {
    state: ConvState,
    clock: Option<SessionClock>,
    sources: Vec<SourceRuntime>,
    last_stats: ConversationStats,
}

pub struct ConversationController {
    provider: Arc<dyn CaptureProvider>,
    /// Shared with `LocalDictateApp`: true while Conversation Mode owns audio.
    active: Arc<AtomicBool>,
    inner: Mutex<Inner>,
}

impl ConversationController {
    pub fn new(provider: Arc<dyn CaptureProvider>, active: Arc<AtomicBool>) -> Self {
        Self {
            provider,
            active,
            inner: Mutex::new(Inner {
                state: ConvState::Idle,
                clock: None,
                sources: Vec::new(),
                last_stats: ConversationStats::default(),
            }),
        }
    }

    pub fn state(&self) -> ConvState {
        self.inner.lock().unwrap().state.clone()
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Start both sources. One failing source is tolerated (reported `Failed`);
    /// both failing returns Err and releases the dictation lock.
    pub fn start(&self, cfg: CaptureConfig) -> Result<(), String> {
        if self
            .active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("Conversation session already active".to_string());
        }
        let mut g = self.inner.lock().unwrap();
        g.state = ConvState::Starting;
        let clock = SessionClock::start();
        let mut sources = Vec::new();
        let mut errors = Vec::new();
        for src in [SourceId::Me, SourceId::Others] {
            let queue = Arc::new(BoundedAudioQueue::new(DEFAULT_CAPACITY_BLOCKS));
            let state: StateSlot = Arc::new(Mutex::new(SourceState::Idle));
            let handle = match self.provider.open(src, &cfg, clock, Arc::clone(&queue), Arc::clone(&state)) {
                Ok(h) => Some(h),
                Err(e) => {
                    set_failed(&state, &clock, e.clone());
                    errors.push(format!("{}: {e}", src.as_str()));
                    None
                }
            };
            sources.push(SourceRuntime { src, queue, state, handle });
        }
        if errors.len() == sources.len() {
            drop(sources);
            let msg = format!("Conversation capture failed: {}", errors.join("; "));
            g.state = ConvState::Failed(msg.clone());
            self.active.store(false, Ordering::SeqCst);
            return Err(msg);
        }
        g.clock = Some(clock);
        g.sources = sources;
        g.state = ConvState::Capturing;
        Ok(())
    }

    pub fn source_states(&self) -> Vec<(SourceId, SourceState)> {
        let g = self.inner.lock().unwrap();
        g.sources.iter().map(|s| (s.src, s.state.lock().unwrap().clone())).collect()
    }

    pub fn queue(&self, src: SourceId) -> Option<Arc<BoundedAudioQueue>> {
        let g = self.inner.lock().unwrap();
        g.sources.iter().find(|s| s.src == src).map(|s| Arc::clone(&s.queue))
    }

    fn snapshot(g: &Inner) -> ConversationStats {
        ConversationStats {
            duration_ms: g.clock.map(|c| c.now_ms()).unwrap_or(0),
            sources: g
                .sources
                .iter()
                .map(|s| SourceStats {
                    src: s.src,
                    state: s.state.lock().unwrap().clone(),
                    queue: s.queue.stats(),
                    depth_blocks: s.queue.depth_blocks(),
                })
                .collect(),
        }
    }

    pub fn stats(&self) -> ConversationStats {
        let g = self.inner.lock().unwrap();
        if g.sources.is_empty() { g.last_stats.clone() } else { Self::snapshot(&g) }
    }

    /// Stop capture, flush partial blocks, release devices, restore dictation.
    /// Harmless when idle.
    pub fn stop(&self) -> ConversationStats {
        let mut g = self.inner.lock().unwrap();
        if g.sources.is_empty() {
            self.active.store(false, Ordering::SeqCst);
            if !matches!(g.state, ConvState::Failed(_)) {
                g.state = ConvState::Idle;
            }
            return g.last_stats.clone();
        }
        g.state = ConvState::Stopping;
        for s in g.sources.iter_mut() {
            if let Some(mut h) = s.handle.take() {
                h.stop();
            }
        }
        let stats = Self::snapshot(&g);
        g.last_stats = stats.clone();
        g.sources.clear();
        g.clock = None;
        g.state = ConvState::Idle;
        self.active.store(false, Ordering::SeqCst);
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::queue::AudioBlock;

    struct FakeHandle;
    impl CaptureHandle for FakeHandle {
        fn stop(&mut self) {}
    }

    /// Fake provider; keeps slots so tests can simulate runtime failure.
    #[derive(Default)]
    struct Fake {
        fail: Mutex<Vec<SourceId>>,
        slots: Mutex<Vec<(SourceId, StateSlot, Arc<BoundedAudioQueue>)>>,
    }
    impl CaptureProvider for Fake {
        fn open(
            &self,
            src: SourceId,
            _cfg: &CaptureConfig,
            _clock: SessionClock,
            queue: Arc<BoundedAudioQueue>,
            state: StateSlot,
        ) -> Result<Box<dyn CaptureHandle>, String> {
            if self.fail.lock().unwrap().contains(&src) {
                return Err(format!("{} device missing", src.as_str()));
            }
            *state.lock().unwrap() = SourceState::Running;
            self.slots.lock().unwrap().push((src, state, queue));
            Ok(Box::new(FakeHandle))
        }
    }

    fn make(fake: Arc<Fake>) -> (ConversationController, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (ConversationController::new(fake, Arc::clone(&flag)), flag)
    }

    #[test]
    fn start_stop_locks_and_restores() {
        let (c, flag) = make(Arc::new(Fake::default()));
        c.start(CaptureConfig::default()).unwrap();
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(c.state(), ConvState::Capturing);
        let stats = c.stop();
        assert_eq!(stats.sources.len(), 2);
        assert!(!flag.load(Ordering::SeqCst), "lock must be released");
        assert_eq!(c.state(), ConvState::Idle);
    }

    #[test]
    fn double_start_is_rejected() {
        let (c, _f) = make(Arc::new(Fake::default()));
        c.start(CaptureConfig::default()).unwrap();
        assert!(c.start(CaptureConfig::default()).is_err());
        assert_eq!(c.state(), ConvState::Capturing);
        c.stop();
    }

    #[test]
    fn stop_when_idle_is_harmless() {
        let (c, flag) = make(Arc::new(Fake::default()));
        c.stop();
        assert!(!flag.load(Ordering::SeqCst));
        assert_eq!(c.state(), ConvState::Idle);
    }

    #[test]
    fn one_source_failing_at_runtime_keeps_other_running() {
        let fake = Arc::new(Fake::default());
        let (c, _f) = make(Arc::clone(&fake));
        c.start(CaptureConfig::default()).unwrap();
        {
            let slots = fake.slots.lock().unwrap();
            let (_, st, _) = slots.iter().find(|(s, _, _)| *s == SourceId::Others).unwrap();
            set_failed(st, &SessionClock::start(), "device unplugged".into());
        }
        let states = c.source_states();
        let me = states.iter().find(|(s, _)| *s == SourceId::Me).unwrap();
        let ot = states.iter().find(|(s, _)| *s == SourceId::Others).unwrap();
        assert_eq!(me.1, SourceState::Running);
        assert!(matches!(ot.1, SourceState::Failed { .. }));
        // Me keeps flowing
        let q = c.queue(SourceId::Me).unwrap();
        q.push(AudioBlock { src: SourceId::Me, session_ms: 0, samples: vec![0.0; 1600].into() });
        assert_eq!(q.depth_blocks(), 1);
        c.stop();
    }

    #[test]
    fn one_source_failing_at_open_still_starts() {
        let fake = Arc::new(Fake::default());
        fake.fail.lock().unwrap().push(SourceId::Others);
        let (c, flag) = make(fake);
        c.start(CaptureConfig::default()).unwrap();
        let states = c.source_states();
        assert!(matches!(states.iter().find(|(s, _)| *s == SourceId::Others).unwrap().1, SourceState::Failed { .. }));
        c.stop();
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn both_sources_failing_releases_lock() {
        let fake = Arc::new(Fake::default());
        fake.fail.lock().unwrap().extend([SourceId::Me, SourceId::Others]);
        let (c, flag) = make(fake);
        assert!(c.start(CaptureConfig::default()).is_err());
        assert!(!flag.load(Ordering::SeqCst));
        assert!(matches!(c.state(), ConvState::Failed(_)));
        // Can start again afterwards once devices exist.
        assert!(c.start(CaptureConfig::default()).is_err());
    }
}
