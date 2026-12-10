//! Conversation session lifecycle: owns the dictation lock and the two sources.

use super::accumulator::TranscriptAccumulator;
use super::backend::{start_with_residency, BackendEvent, DictationResidency, RecyclePhase, TranscriptionBackend};
use super::capture::{
    mic_block_message, set_failed, CaptureConfig, CaptureHandle, CaptureProvider, SourceState, StateSlot,
};
use super::clock::SessionClock;
use super::export::{self, Format};
use super::merge;
use super::queue::{BoundedAudioQueue, QueueStats, SourceId, DEFAULT_CAPACITY_BLOCKS};
use super::store::{self, LineDoc, SegmentDoc, SegmentStore};
use super::sysmem;
use super::watchdog::{Watchdog, WatchdogConfig};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    /// A pump thread owns the backend; `active` stays set until it has finished.
    pipeline_running: Arc<AtomicBool>,
    stop_req: Arc<AtomicBool>,
    view: Arc<Mutex<SessionView>>,
}

impl ConversationController {
    pub fn new(provider: Arc<dyn CaptureProvider>, active: Arc<AtomicBool>) -> Self {
        Self {
            provider,
            active,
            pipeline_running: Arc::new(AtomicBool::new(false)),
            stop_req: Arc::new(AtomicBool::new(false)),
            view: Arc::new(Mutex::new(SessionView::default())),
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
    /// With a pipeline running this only requests the stop: the pump drains, saves and
    /// releases the dictation lock itself. Harmless when idle.
    pub fn stop(&self) -> ConversationStats {
        if self.pipeline_running.load(Ordering::SeqCst) {
            self.stop_req.store(true, Ordering::SeqCst);
            return self.stop_capture();
        }
        let stats = self.stop_capture();
        self.active.store(false, Ordering::SeqCst);
        stats
    }

    fn stop_capture(&self) -> ConversationStats {
        let mut g = self.inner.lock().unwrap();
        if g.sources.is_empty() {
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
        stats
    }
}

// ---------------------------------------------------------------------------------------
// Pipeline: capture queues -> backend -> accumulator -> segment store
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Loading,
    Recording,
    Paused,
    Stopping,
    Done,
    Failed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Loading => "loading",
            Phase::Recording => "recording",
            Phase::Paused => "paused",
            Phase::Stopping => "stopping",
            Phase::Done => "done",
            Phase::Failed => "failed",
        }
    }
}

/// Everything the UI shows, refreshed by the pump every loop.
#[derive(Debug, Clone, Default)]
pub struct SessionView {
    pub phase: Phase,
    pub error: Option<String>,
    pub elapsed_ms: u64,
    pub seg_index: u32,
    pub seg_start_ms: u64,
    pub saved: u32,
    pub lines: Vec<LineDoc>,
    pub partial_me: Option<String>,
    pub partial_others: Option<String>,
    pub warnings: Vec<String>,
    pub disk_error: Option<String>,
    pub mic_block_suspected: bool,
    pub recycling: bool,
    pub recycles: u32,
    pub session_dir: Option<PathBuf>,
    /// Closed segments once the session is done (export source if disk is unusable).
    pub docs: Vec<SegmentDoc>,
}

pub struct PipelineDeps {
    pub backend: Box<dyn TranscriptionBackend>,
    pub residency: Arc<dyn DictationResidency + Send + Sync>,
    pub store_root: PathBuf,
    pub fallback_root: PathBuf,
    pub segment_ms: u64,
    pub session_id: String,
}

pub fn new_session_id() -> String {
    store::utc_now_iso().replace(['-', ':'], "").replace('T', "-").trim_end_matches('Z').to_string()
}

struct PumpSource {
    src: SourceId,
    queue: Arc<BoundedAudioQueue>,
    state: StateSlot,
}

fn state_label(s: &SourceState) -> &'static str {
    match s {
        SourceState::Idle => "idle",
        SourceState::Running => "running",
        SourceState::Degraded { .. } => "degraded",
        SourceState::MicBlockSuspected => "mic_block_suspected",
        SourceState::Failed { .. } => "failed",
    }
}

const PUMP_SLEEP: Duration = Duration::from_millis(40);
const MAX_BLOCKS_PER_LOOP: usize = 50;
const CHECKPOINT_EVERY_MS: u64 = 30_000;

impl ConversationController {
    /// Start capture and the pump. Unloads dictation's model first (inside the pump, before
    /// the backend loads) so two models are never resident at once.
    pub fn start_session(self: &Arc<Self>, cfg: CaptureConfig, deps: PipelineDeps) -> Result<(), String> {
        if self.pipeline_running.load(Ordering::SeqCst) {
            return Err("Conversation session already active".to_string());
        }
        self.start(cfg)?;
        let (sources, clock) = {
            let g = self.inner.lock().unwrap();
            (
                g.sources
                    .iter()
                    .map(|s| PumpSource { src: s.src, queue: Arc::clone(&s.queue), state: Arc::clone(&s.state) })
                    .collect::<Vec<_>>(),
                g.clock.expect("clock set by start"),
            )
        };
        self.stop_req.store(false, Ordering::SeqCst);
        self.pipeline_running.store(true, Ordering::SeqCst);
        *self.view.lock().unwrap() = SessionView { phase: Phase::Loading, ..Default::default() };
        let ctl = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("conv-pump".into())
            .spawn(move || run_pump(ctl, sources, clock, deps));
        if let Err(e) = spawned {
            self.pipeline_running.store(false, Ordering::SeqCst);
            self.stop_capture();
            self.active.store(false, Ordering::SeqCst);
            return Err(format!("spawn pump: {e}"));
        }
        Ok(())
    }

    /// Show a start failure in the conversation window instead of a 3 s HUD flash.
    pub fn report_start_error(&self, msg: String) {
        *self.view.lock().unwrap() = SessionView { phase: Phase::Failed, error: Some(msg), ..Default::default() };
    }

    pub fn is_pipeline_running(&self) -> bool {
        self.pipeline_running.load(Ordering::SeqCst)
    }

    /// Block until the pump has fully finished (app shutdown).
    pub fn wait_finished(&self, timeout: Duration) -> bool {
        let t = std::time::Instant::now();
        while self.pipeline_running.load(Ordering::SeqCst) {
            if t.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    pub fn view(&self) -> SessionView {
        self.view.lock().unwrap().clone()
    }

    /// JSON for the conversation window. Only the last `tail` lines are sent.
    pub fn view_json(&self, tail: usize) -> serde_json::Value {
        let v = self.view.lock().unwrap();
        let skip = v.lines.len().saturating_sub(tail);
        let seg_ms = store::SEGMENT_MS;
        serde_json::json!({
            "phase": v.phase.as_str(),
            "error": v.error,
            "elapsed_ms": v.elapsed_ms,
            "seg_elapsed_ms": v.elapsed_ms.saturating_sub(v.seg_start_ms),
            "seg_total_ms": seg_ms,
            "seg_index": v.seg_index,
            "saved": v.saved,
            "total_lines": v.lines.len(),
            "lines": v.lines[skip..],
            "partial_me": v.partial_me,
            "partial_others": v.partial_others,
            "warnings": v.warnings,
            "disk_error": v.disk_error,
            "mic_block_suspected": v.mic_block_suspected,
            "recycling": v.recycling,
            "recycles": v.recycles,
            "session_dir": v.session_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
        })
    }

    /// "Copy current segment + 60 s tail" text for manual AI paste.
    pub fn context_text(&self) -> String {
        let v = self.view.lock().unwrap();
        export::context_text(&v.lines, v.seg_start_ms)
    }

    /// Merge the finished session (from disk, else from memory) and export it.
    pub fn export(&self, f: Format) -> Result<PathBuf, String> {
        let (dir, docs, phase) = {
            let v = self.view.lock().unwrap();
            (v.session_dir.clone(), v.docs.clone(), v.phase)
        };
        if phase != Phase::Done {
            return Err("Export is available after Stop".to_string());
        }
        let dir = dir.ok_or("no session folder")?;
        let merged = match merge::merge_dir(&dir) {
            Ok(m) => m,
            Err(_) if !docs.is_empty() => merge::merge_docs(docs),
            Err(e) => return Err(e),
        };
        export::export_to(&merged, f, &dir)
    }

    pub fn session_dir(&self) -> Option<PathBuf> {
        self.view.lock().unwrap().session_dir.clone()
    }
}

fn run_pump(ctl: Arc<ConversationController>, sources: Vec<PumpSource>, clock: SessionClock, deps: PipelineDeps) {
    let PipelineDeps { mut backend, residency, store_root, fallback_root, segment_ms, session_id } = deps;
    let finish = |ctl: &ConversationController| {
        ctl.pipeline_running.store(false, Ordering::SeqCst);
        ctl.active.store(false, Ordering::SeqCst);
    };

    if let Err(e) = start_with_residency(&*residency, &mut *backend, &[SourceId::Me, SourceId::Others]) {
        drop(backend);
        residency.restore();
        ctl.stop_capture();
        let mut v = ctl.view.lock().unwrap();
        v.phase = Phase::Failed;
        v.error = Some(format!("Could not start Conversation Mode: {e}"));
        drop(v);
        finish(&ctl);
        return;
    }

    let mut acc = TranscriptAccumulator::new();
    let mut store = SegmentStore::with_options(&store_root, &fallback_root, &session_id, segment_ms);
    let mut wd = Watchdog::new(WatchdogConfig::default());
    let mut paused = false;
    let mut low_ram: Option<u64> = None;
    let mut recycling = false;
    let mut last_wd_ms = 0u64;
    let mut last_ckpt_ms = 0u64;
    let mut view_cursor = 0usize;
    // Per-source span of audio discarded while paused for low memory.
    let mut pause_span: [Option<(u64, u64)>; 2] = [None, None];
    let mut feed_errors = 0u32;
    {
        let mut v = ctl.view.lock().unwrap();
        v.phase = Phase::Recording;
        v.session_dir = Some(store.session_dir().to_path_buf());
    }

    let flush_pause = |acc: &mut TranscriptAccumulator, span: &mut [Option<(u64, u64)>; 2]| {
        for (i, src) in [SourceId::Me, SourceId::Others].into_iter().enumerate() {
            if let Some((a, b)) = span[i].take() {
                acc.apply(BackendEvent::Gap {
                    src,
                    at_ms: a,
                    len_ms: b.saturating_sub(a),
                    cause: "paused: low system memory".into(),
                });
            }
        }
    };

    loop {
        let stopping = ctl.stop_req.load(Ordering::SeqCst);
        let now_ms = clock.now_ms();

        // 1. Queues -> backend.
        let mut drained_all = true;
        for s in &sources {
            for _ in 0..MAX_BLOCKS_PER_LOOP {
                let Some(b) = s.queue.pop() else { break };
                if paused && !stopping {
                    let end = b.session_ms + (b.samples.len() as u64 * 1000 / 16_000);
                    let i = if s.src == SourceId::Me { 0 } else { 1 };
                    let span = pause_span[i].get_or_insert((b.session_ms, end));
                    span.1 = end;
                } else if let Err(e) = backend.feed(s.src, &b.samples, b.session_ms) {
                    feed_errors += 1;
                    if feed_errors == 1 {
                        acc.warnings.push(format!("backend feed failed: {e}"));
                    }
                }
            }
            if s.queue.depth_blocks() > 0 {
                drained_all = false;
            }
        }

        // 2. Backend -> accumulator.
        let mut evs = Vec::new();
        backend.poll(&mut evs);
        for e in evs {
            if let BackendEvent::Recycling { phase } = &e {
                recycling = *phase != RecyclePhase::Done;
            }
            acc.apply(e);
        }
        for s in &sources {
            let st = s.queue.stats();
            acc.record_queue_gaps(s.src, &st.gaps);
            acc.record_stall_gaps(s.src, &st.stalls);
        }

        // 3. Memory watchdog (1 Hz). Recycle triggers live in the backend; here: warn + pause.
        if now_ms.saturating_sub(last_wd_ms) >= 1000 {
            last_wd_ms = now_ms;
            let avail = sysmem::available_phys_bytes();
            let d = wd.tick(now_ms, backend.private_bytes(), avail);
            low_ram = d.warn_low_ram.then_some(avail / sysmem::MIB);
            if d.suggest_pause && !paused {
                paused = true;
                let devs = device_labels(&sources);
                store.checkpoint(&acc, &devs, now_ms);
            } else if !d.suggest_pause && paused && avail >= sysmem::FLOOR_AVAIL_BYTES {
                paused = false;
                flush_pause(&mut acc, &mut pause_span);
            }
        }

        // 4. Persistence.
        let devs = device_labels(&sources);
        store.tick(&acc, &devs, now_ms);
        if now_ms.saturating_sub(last_ckpt_ms) >= CHECKPOINT_EVERY_MS {
            last_ckpt_ms = now_ms;
            store.checkpoint(&acc, &devs, now_ms);
        }

        // 5. Publish the view.
        {
            let mut v = ctl.view.lock().unwrap();
            v.phase = if stopping {
                Phase::Stopping
            } else if paused {
                Phase::Paused
            } else {
                Phase::Recording
            };
            v.elapsed_ms = now_ms;
            v.seg_index = store.segment_index();
            v.seg_start_ms = store.segment_start_ms();
            v.saved = store.saved_count();
            if acc.lines().len() > view_cursor {
                v.lines.extend(acc.lines()[view_cursor..].iter().map(store::line_doc));
                view_cursor = acc.lines().len();
            }
            v.partial_me = acc.partial(SourceId::Me).map(str::to_string);
            v.partial_others = acc.partial(SourceId::Others).map(str::to_string);
            v.mic_block_suspected = sources
                .iter()
                .any(|s| s.src == SourceId::Me && matches!(*s.state.lock().unwrap(), SourceState::MicBlockSuspected));
            v.recycling = recycling;
            v.recycles = acc.recycles_seen;
            v.disk_error = store.last_error().map(str::to_string);
            v.warnings = collect_warnings(&sources, &acc, low_ram, paused);
        }

        if stopping && drained_all {
            break;
        }
        std::thread::sleep(PUMP_SLEEP);
    }

    // Stop: flush backend finals, record everything, save the open segment.
    let _ = backend.stop();
    let mut evs = Vec::new();
    backend.poll(&mut evs);
    acc.apply_all(evs);
    for s in &sources {
        let st = s.queue.stats();
        acc.record_queue_gaps(s.src, &st.gaps);
        acc.record_stall_gaps(s.src, &st.stalls);
    }
    flush_pause(&mut acc, &mut pause_span);
    drop(backend);
    let now_ms = clock.now_ms();
    let devs = device_labels(&sources);
    store.finish(&acc, &devs, now_ms);
    residency.restore();
    {
        let mut v = ctl.view.lock().unwrap();
        v.lines = acc.lines().iter().map(store::line_doc).collect();
        v.partial_me = None;
        v.partial_others = None;
        v.elapsed_ms = now_ms;
        // After finish the "current" segment is the last one written.
        v.seg_index = store.docs().last().map_or(0, |d| d.segment_index);
        v.seg_start_ms = store.docs().last().map_or(0, |d| d.session_ms_start);
        v.saved = store.saved_count();
        v.recycling = false;
        v.recycles = acc.recycles_seen;
        v.disk_error = store.last_error().map(str::to_string);
        v.warnings = collect_warnings(&sources, &acc, None, false);
        v.session_dir = Some(store.session_dir().to_path_buf());
        v.docs = store.docs().to_vec();
        v.phase = Phase::Done;
    }
    finish(&ctl);
}

fn device_labels(sources: &[PumpSource]) -> Vec<String> {
    sources.iter().map(|s| format!("{}:{}", s.src.as_str(), state_label(&s.state.lock().unwrap()))).collect()
}

fn collect_warnings(
    sources: &[PumpSource],
    acc: &TranscriptAccumulator,
    low_ram_mib: Option<u64>,
    paused: bool,
) -> Vec<String> {
    let mut w = Vec::new();
    for s in sources {
        let name = if s.src == SourceId::Me { "Mic" } else { "System audio" };
        match &*s.state.lock().unwrap() {
            SourceState::MicBlockSuspected => w.push(mic_block_message().to_string()),
            SourceState::Degraded { glitches } => w.push(format!("{name} degraded ({glitches} glitches): audio may have gaps")),
            SourceState::Failed { reason, .. } => w.push(format!("{name} failed: {reason}")),
            _ => {}
        }
        let st = s.queue.stats();
        if st.dropped_ms > 0 {
            w.push(format!("{name}: {} ms of audio dropped (queue overflow)", st.dropped_ms));
        }
    }
    if paused {
        w.push("Capture paused: system RAM below 1.0 GiB. Free memory to resume.".to_string());
    } else if let Some(mib) = low_ram_mib {
        w.push(format!("Low system memory: {mib} MiB available"));
    }
    if let Some(f) = &acc.fatal {
        w.push(format!("Speech engine error: {f}"));
    }
    for x in acc.warnings.iter().rev().take(3).rev() {
        if !w.contains(x) {
            w.push(x.clone());
        }
    }
    w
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

    // ---- pipeline: Capture -> FakeBackend -> Accumulator -> Store ----

    use crate::conversation::backend::FakeBackend;
    use std::sync::atomic::AtomicU32;

    #[derive(Default)]
    struct Res {
        unloads: AtomicU32,
        restores: AtomicU32,
    }
    impl DictationResidency for Res {
        fn unload(&self) {
            self.unloads.fetch_add(1, Ordering::SeqCst);
        }
        fn is_loaded(&self) -> bool {
            false
        }
        fn restore(&self) {
            self.restores.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn tmp_root(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("ld-m4-ctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn deps(root: &PathBuf, res: &Arc<Res>, segment_ms: u64) -> PipelineDeps {
        PipelineDeps {
            backend: Box::new(FakeBackend::new()),
            residency: Arc::clone(res) as Arc<dyn DictationResidency + Send + Sync>,
            store_root: root.clone(),
            fallback_root: root.join("fb"),
            segment_ms,
            session_id: "sess".into(),
        }
    }

    fn push_speech(q: &BoundedAudioQueue, src: SourceId, blocks: u64) {
        for i in 0..blocks {
            q.push(AudioBlock { src, session_ms: i * 100, samples: vec![0.1; 1600].into() });
        }
    }

    fn wait_done(c: &ConversationController) {
        assert!(c.wait_finished(Duration::from_secs(10)), "pump did not finish");
    }

    #[test]
    fn pipeline_end_to_end_capture_to_store() {
        let root = tmp_root("e2e");
        let fake = Arc::new(Fake::default());
        let (c, flag) = make(Arc::clone(&fake));
        let c = Arc::new(c);
        let res = Arc::new(Res::default());
        c.start_session(CaptureConfig::default(), deps(&root, &res, store::SEGMENT_MS)).unwrap();
        assert!(flag.load(Ordering::SeqCst));
        assert!(c.start_session(CaptureConfig::default(), deps(&root, &res, store::SEGMENT_MS)).is_err());
        let (qm, qo) = (c.queue(SourceId::Me).unwrap(), c.queue(SourceId::Others).unwrap());
        push_speech(&qm, SourceId::Me, 25);
        push_speech(&qo, SourceId::Others, 12);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(c.view().phase, Phase::Recording);
        c.stop();
        wait_done(&c);
        assert!(!flag.load(Ordering::SeqCst), "dictation lock released after the pump finished");
        assert_eq!(res.unloads.load(Ordering::SeqCst), 1);
        assert_eq!(res.restores.load(Ordering::SeqCst), 1);
        let v = c.view();
        assert_eq!(v.phase, Phase::Done);
        let me = v.lines.iter().filter(|l| l.src == "me").count();
        let ot = v.lines.iter().filter(|l| l.src == "others").count();
        assert_eq!((me, ot), (3, 2), "25 blocks = 2.5 s -> 3 lines (last on flush); 12 blocks -> 2");
        assert_eq!(v.saved, 1);
        let on_disk = merge::merge_dir(&root.join("sess")).unwrap();
        assert_eq!(on_disk.lines.len(), 5);
        assert_eq!(on_disk.lines[0].src, "me");
        // Export after stop: all three formats.
        for f in [Format::Txt, Format::Md, Format::Json] {
            let p = c.export(f).unwrap();
            assert!(p.is_file());
        }
        assert!(c.context_text().contains("Me: me-1"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pipeline_rolls_segments_on_the_session_clock() {
        let root = tmp_root("roll");
        let fake = Arc::new(Fake::default());
        let (c, _f) = make(fake);
        let c = Arc::new(c);
        let res = Arc::new(Res::default());
        // 200 ms stand-in for the 10-minute segment.
        c.start_session(CaptureConfig::default(), deps(&root, &res, 200)).unwrap();
        let qm = c.queue(SourceId::Me).unwrap();
        push_speech(&qm, SourceId::Me, 25);
        std::thread::sleep(Duration::from_millis(500));
        // Feed a later line after the boundary has passed on the real clock.
        qm.push(AudioBlock { src: SourceId::Me, session_ms: 5000, samples: vec![0.1; 1600].into() });
        qm.push(AudioBlock { src: SourceId::Me, session_ms: 5100, samples: vec![0.0; 1600].into() });
        std::thread::sleep(Duration::from_millis(400));
        assert!(c.view().saved >= 1, "a closed segment is already on disk before Stop");
        assert!(root.join("sess").join("segment_000.json").is_file());
        c.stop();
        wait_done(&c);
        let v = c.view();
        assert!(v.saved >= 2, "saved={}", v.saved);
        let merged = merge::merge_dir(&root.join("sess")).unwrap();
        assert_eq!(merged.lines.len(), 3, "no line lost or duplicated across segments");
        assert!(merged.segments >= 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pipeline_surfaces_source_failure_and_disk_error() {
        let base = tmp_root("warn");
        std::fs::create_dir_all(&base).unwrap();
        let blocked = base.join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let fake = Arc::new(Fake::default());
        let (c, _f) = make(Arc::clone(&fake));
        let c = Arc::new(c);
        let res = Arc::new(Res::default());
        let mut d = deps(&blocked, &res, 100);
        d.fallback_root = base.join("fb");
        c.start_session(CaptureConfig::default(), d).unwrap();
        {
            let slots = fake.slots.lock().unwrap();
            let (_, st, _) = slots.iter().find(|(s, _, _)| *s == SourceId::Others).unwrap();
            set_failed(st, &SessionClock::start(), "unplugged".into());
            let (_, st, _) = slots.iter().find(|(s, _, _)| *s == SourceId::Me).unwrap();
            *st.lock().unwrap() = SourceState::MicBlockSuspected;
        }
        push_speech(&c.queue(SourceId::Me).unwrap(), SourceId::Me, 5);
        std::thread::sleep(Duration::from_millis(800));
        let v = c.view();
        assert!(v.mic_block_suspected);
        assert!(v.warnings.iter().any(|w| w.contains("System audio failed: unplugged")), "{:?}", v.warnings);
        c.stop();
        wait_done(&c);
        let v = c.view();
        assert!(v.disk_error.as_deref().unwrap_or("").contains("Saved to"), "{:?}", v.disk_error);
        assert!(base.join("fb").join("sess").join("segment_000.json").is_file());
        // Export still works from the fallback location.
        assert!(c.export(Format::Txt).is_ok());
        let _ = std::fs::remove_dir_all(&base);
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
