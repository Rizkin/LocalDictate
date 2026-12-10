//! Candidate A: one worker thread owns ONE Moonshine handle and TWO independent streams
//! (`Me`, `Others`). Every C-ABI call (add audio, transcribe, free_stream, free_transcriber)
//! happens on that thread (upstream moonshine#223). A stopped stream is never restarted:
//! it is freed and a fresh one created (moonshine#231).

use super::backend::*;
use super::capture::{has_energy, STALL_MS};
use super::clock::RATE_HZ;
use super::queue::{AudioBlock, BoundedAudioQueue, PushOutcome, QueueStats, SourceId, DEFAULT_CAPACITY_BLOCKS};
use super::sysmem;
use super::watchdog::{Watchdog, WatchdogConfig};
use crate::moonshine::{extract_transcript_text_lines, MoonshineApi};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Mutex;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// One transcript line as reported by an engine, in stream-relative time.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineLine {
    pub id: u64,
    pub text: String,
    pub start_s: f32,
    pub dur_s: f32,
    pub complete: bool,
}

/// A loaded model handle plus its two streams. Lives on the worker thread only (not Send).
pub trait Engine {
    fn feed(&mut self, src: SourceId, pcm: &[f32]) -> Result<(), String>;
    /// All lines currently known for the stream. `finalize` stops and frees the stream
    /// first (its last call); the stream is never restarted.
    fn poll(&mut self, src: SourceId, finalize: bool, out: &mut Vec<EngineLine>) -> Result<(), String>;
    /// Free streams and the model handle. Idempotent.
    fn close(&mut self);
}

pub type EngineFactory = Box<dyn FnMut() -> Result<Box<dyn Engine>, String> + Send>;

fn ix(src: SourceId) -> usize {
    match src {
        SourceId::Me => 0,
        SourceId::Others => 1,
    }
}
const SRCS: [SourceId; 2] = [SourceId::Me, SourceId::Others];

/// Maps stream-relative time to session time across discontinuities in the fed blocks.
#[derive(Debug, Default, Clone)]
pub struct TimeMap {
    anchors: Vec<(u64, u64)>, // (stream_ms, session_ms)
    fed_samples: u64,
}

/// Block start differing from the continuous expectation by more than this re-anchors.
const REANCHOR_MS: u64 = 250;
const ASR_STALL_SAMPLES: u64 = STALL_MS * RATE_HZ / 1000;

impl TimeMap {
    pub fn fed_ms(&self) -> u64 {
        self.fed_samples * 1000 / 16_000
    }

    /// Register a block about to be fed. Return true when it starts a new time anchor.
    pub fn note_block(&mut self, session_ms: u64, samples: usize) -> bool {
        let stream_ms = self.fed_ms();
        let reanchor = self.anchors.last().map_or(true, |&(s0, t0)| {
            let expected = t0 + (stream_ms - s0);
            session_ms.abs_diff(expected) > REANCHOR_MS
        });
        if reanchor {
            self.anchors.push((stream_ms, session_ms));
        }
        self.fed_samples += samples as u64;
        reanchor
    }

    pub fn to_session(&self, stream_ms: u64) -> u64 {
        match self.anchors.iter().rev().find(|(s, _)| *s <= stream_ms) {
            Some(&(s, t)) => t + (stream_ms - s),
            None => self.anchors.first().map(|&(_, t)| t).unwrap_or(0) + stream_ms,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Per-source line bookkeeping: dedupes finals, derives partial text, stamps session time.
#[derive(Default)]
struct Track {
    map: TimeMap,
    emitted: HashSet<u64>,
    last_partial: String,
    audible_without_text: u64,
    finalized: bool,
}

impl Track {
    fn reset_stream(&mut self) {
        self.map.reset();
        self.emitted.clear();
        self.last_partial.clear();
        self.audible_without_text = 0;
        self.finalized = false;
    }

    fn lines_to_events(&mut self, src: SourceId, lines: &[EngineLine], out: &mut Vec<BackendEvent>) {
        let mut partial = String::new();
        for l in lines {
            let text = l.text.trim();
            if text.is_empty() {
                continue;
            }
            let s_ms = (l.start_s.max(0.0) * 1000.0) as u64;
            let e_ms = s_ms + (l.dur_s.max(0.0) * 1000.0) as u64;
            if l.complete {
                if self.emitted.insert(l.id) {
                    out.push(BackendEvent::Final {
                        src,
                        text: text.to_string(),
                        start_ms: self.map.to_session(s_ms),
                        end_ms: self.map.to_session(e_ms),
                    });
                }
            } else {
                if !partial.is_empty() {
                    partial.push(' ');
                }
                partial.push_str(text);
            }
        }
        if !partial.is_empty() && partial != self.last_partial {
            let t = self.map.to_session(self.map.fed_ms());
            out.push(BackendEvent::Partial { src, text: partial.clone(), t_ms: t });
        }
        self.last_partial = partial;
    }
}

#[derive(Clone)]
pub struct InProcConfig {
    /// Poll for text after this many blocks fed per source (4 x 100 ms = 400 ms).
    pub poll_every_blocks: usize,
    /// Stop: drain at most this much wall time of backlog, then record the rest as a gap.
    pub drain_cap: Duration,
    /// Timer recycle becomes eligible this long after the handle opened (None = no timer).
    pub recycle_after: Option<Duration>,
    /// A requested recycle waits this long for a quiet window, then cuts anyway.
    pub quiet_wait_cap: Duration,
    pub quiet_rms: f32,
    pub quiet_window_ms: u64,
    pub reload_retry_delay: Duration,
    /// Memory watchdog (None = off).
    pub watchdog: Option<WatchdogConfig>,
}

impl Default for InProcConfig {
    fn default() -> Self {
        Self {
            poll_every_blocks: 4,
            drain_cap: Duration::from_secs(20),
            recycle_after: Some(Duration::from_secs(120)),
            quiet_wait_cap: Duration::from_secs(180),
            quiet_rms: 0.01,
            quiet_window_ms: 300,
            reload_retry_delay: Duration::from_secs(2),
            watchdog: Some(WatchdogConfig::default()),
        }
    }
}

pub type RecycleReply = Sender<Result<RecycleReport, BackendError>>;

enum Cmd {
    Stop,
    Recycle { reason: RecycleReason, reply: RecycleReply },
}

/// What one recycle looked like (memory columns are PrivateUsage bytes).
#[derive(Debug, Clone)]
pub struct RecycleRecord {
    pub reason: RecycleReason,
    pub forced_cut: bool,
    pub attempts: u32,
    /// Right after `free_transcriber`.
    pub trough_bytes: u64,
    /// Right after `Model::open` + streams created.
    pub post_open_bytes: u64,
    pub blackout_ms: u64,
    pub catchup_ms: u64,
    pub max_depth_blocks: usize,
}

struct Shared {
    inbox: [Arc<BoundedAudioQueue>; 2],
    max_depth: AtomicUsize,
    alive: AtomicBool,
    records: Mutex<Vec<RecycleRecord>>,
}

pub struct InProcBackend {
    factory: Option<EngineFactory>,
    cfg: InProcConfig,
    shared: Arc<Shared>,
    cmd_tx: Option<Sender<Cmd>>,
    evt_rx: Option<Receiver<BackendEvent>>,
    evt_tx: Sender<BackendEvent>,
    join: Option<JoinHandle<()>>,
    started: bool,
}

impl InProcBackend {
    pub fn with_factory(factory: EngineFactory, cfg: InProcConfig) -> Self {
        let shared = Arc::new(Shared {
            inbox: [
                Arc::new(BoundedAudioQueue::new(DEFAULT_CAPACITY_BLOCKS)),
                Arc::new(BoundedAudioQueue::new(DEFAULT_CAPACITY_BLOCKS)),
            ],
            max_depth: AtomicUsize::new(0),
            alive: AtomicBool::new(false),
            records: Mutex::new(Vec::new()),
        });
        let (tx, rx) = mpsc::channel();
        Self {
            factory: Some(factory),
            cfg,
            shared,
            cmd_tx: None,
            evt_rx: Some(rx),
            evt_tx: tx,
            join: None,
            started: false,
        }
    }

    /// Real engine: one Moonshine handle, `return_audio_data=false`, `identify_speakers=false`.
    pub fn moonshine(model_dir: PathBuf, arch: u32, cfg: InProcConfig) -> Self {
        Self::with_factory(moonshine_factory(model_dir, arch), cfg)
    }

    /// Parakeet TDT engine: one model, a speech/silence segmenter per source.
    pub fn parakeet(model_dir: PathBuf, cfg: InProcConfig) -> Self {
        Self::with_factory(super::parakeet_engine::parakeet_factory(model_dir), cfg)
    }

    pub fn inbox_stats(&self, src: SourceId) -> QueueStats {
        self.shared.inbox[ix(src)].stats()
    }

    pub fn inbox_depth_blocks(&self) -> usize {
        self.shared.inbox.iter().map(|q| q.depth_blocks()).sum()
    }

    pub fn recycle_records(&self) -> Vec<RecycleRecord> {
        self.shared.records.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Non-blocking recycle request; the report arrives once catch-up is done.
    pub fn request_recycle(&self, reason: RecycleReason) -> Result<Receiver<Result<RecycleReport, BackendError>>, BackendError> {
        let tx = self.cmd_tx.as_ref().ok_or(BackendError::NotStarted)?;
        let (reply, rx) = mpsc::channel();
        tx.send(Cmd::Recycle { reason, reply }).map_err(|_| BackendError::Stopped)?;
        Ok(rx)
    }

    pub fn max_inbox_depth_blocks(&self) -> usize {
        self.shared.max_depth.load(Ordering::Relaxed)
    }
}

impl TranscriptionBackend for InProcBackend {
    fn start(&mut self, _sources: &[SourceId]) -> Result<(), BackendError> {
        if self.started {
            return Err(BackendError::AlreadyStarted);
        }
        let factory = self.factory.take().ok_or(BackendError::AlreadyStarted)?;
        let evt_tx = self.evt_tx.clone();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let shared = Arc::clone(&self.shared);
        let cfg = self.cfg.clone();
        let join = thread::Builder::new()
            .name("conv-moonshine-worker".into())
            .spawn(move || {
                let mut w = Worker::new(factory, cfg, shared, evt_tx);
                match w.open_engine() {
                    Ok(()) => {
                        let _ = ready_tx.send(Ok(()));
                        w.run(cmd_rx);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| BackendError::Other(format!("spawn worker: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.shared.alive.store(true, Ordering::SeqCst);
                self.cmd_tx = Some(cmd_tx);
                self.join = Some(join);
                self.started = true;
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = join.join();
                Err(BackendError::Load(e))
            }
            Err(_) => Err(BackendError::Other("worker died during start".into())),
        }
    }

    fn feed(&mut self, src: SourceId, pcm: &[f32], session_ms: u64) -> Result<(), BackendError> {
        if !self.started {
            return Err(BackendError::NotStarted);
        }
        if !self.shared.alive.load(Ordering::SeqCst) {
            return Err(BackendError::Stopped);
        }
        let outcome = self.shared.inbox[ix(src)].push(AudioBlock { src, session_ms, samples: pcm.into() });
        if let PushOutcome::DroppedOldest { at_ms, dropped_ms } = outcome {
            let _ = self.evt_tx.send(BackendEvent::Gap {
                src,
                at_ms,
                len_ms: dropped_ms,
                cause: "transcription queue overflow".into(),
            });
        }
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<BackendEvent>) {
        if let Some(rx) = &self.evt_rx {
            while let Ok(e) = rx.try_recv() {
                out.push(e);
            }
        }
    }

    fn recycle(&mut self, reason: RecycleReason) -> Result<RecycleReport, BackendError> {
        let rx = self.request_recycle(reason)?;
        let cap = self.cfg.quiet_wait_cap + Duration::from_secs(120);
        rx.recv_timeout(cap).map_err(|_| BackendError::Other("recycle timed out".into()))?
    }

    fn private_bytes(&self) -> u64 {
        sysmem::private_bytes()
    }

    fn stop(&mut self) -> Result<(), BackendError> {
        if !self.started {
            return Ok(());
        }
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(Cmd::Stop);
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        self.shared.alive.store(false, Ordering::SeqCst);
        self.started = false;
        Ok(())
    }
}

impl Drop for InProcBackend {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Worker {
    factory: EngineFactory,
    cfg: InProcConfig,
    shared: Arc<Shared>,
    evt_tx: Sender<BackendEvent>,
    engine: Option<Box<dyn Engine>>,
    tracks: [Track; 2],
    next_source: usize,
    since_poll: [usize; 2],
    quiet_ms: [u64; 2],
    last_block_at: [Option<Instant>; 2],
    opened_at: Instant,
    pending: Option<Pending>,
    active: Option<Active>,
    wd: Option<Watchdog>,
    wd_baseline_pending: bool,
    epoch: Instant,
    last_wd_tick: Instant,
    last_warn: Option<Instant>,
    slice_blocks: usize,
    slice_start: Instant,
}

struct Pending {
    reason: RecycleReason,
    since: Instant,
    reply: Option<RecycleReply>,
}

struct Active {
    reason: RecycleReason,
    t_start: Instant,
    forced: bool,
    attempts: u32,
    trough: u64,
    post_open: u64,
    blackout_ms: Option<u64>,
    catchup_start: Option<Instant>,
    max_depth: usize,
    reply: Option<RecycleReply>,
}

impl Worker {
    fn new(factory: EngineFactory, cfg: InProcConfig, shared: Arc<Shared>, evt_tx: Sender<BackendEvent>) -> Self {
        let now = Instant::now();
        let wd = cfg.watchdog.map(Watchdog::new);
        Self {
            factory,
            cfg,
            shared,
            evt_tx,
            engine: None,
            tracks: Default::default(),
            next_source: 0,
            since_poll: [0; 2],
            quiet_ms: [0; 2],
            last_block_at: [None; 2],
            opened_at: now,
            pending: None,
            active: None,
            wd,
            wd_baseline_pending: true,
            epoch: now,
            last_wd_tick: now,
            last_warn: None,
            slice_blocks: 0,
            slice_start: now,
        }
    }

    fn emit(&self, e: BackendEvent) {
        let _ = self.evt_tx.send(e);
    }

    fn open_engine(&mut self) -> Result<(), String> {
        let e = (self.factory)()?;
        self.engine = Some(e);
        for t in self.tracks.iter_mut() {
            t.reset_stream();
        }
        self.since_poll = [0; 2];
        self.quiet_ms = [0; 2];
        self.last_block_at = [None; 2];
        self.opened_at = Instant::now();
        self.wd_baseline_pending = true;
        Ok(())
    }

    fn feed_block(&mut self, b: &AudioBlock) -> Result<(), String> {
        let i = ix(b.src);
        let eng = self.engine.as_mut().ok_or("engine closed")?;
        eng.feed(b.src, &b.samples)?;
        let track = &mut self.tracks[i];
        let reanchor = track.map.note_block(b.session_ms, b.samples.len());
        if b.src == SourceId::Others {
            let audible = has_energy(&b.samples);
            if reanchor || !audible {
                track.audible_without_text = 0;
            }
            if audible {
                track.audible_without_text += b.samples.len() as u64;
            }
        }
        let previous = track.audible_without_text.saturating_sub(b.samples.len() as u64);
        if self.last_block_at[i].is_none() {
            crate::hotkey_hook::debug_log(|| {
                format!("conversation: first {} block in stream at {} ms", b.src.as_str(), b.session_ms)
            });
        }
        let rms = (b.samples.iter().map(|v| v * v).sum::<f32>() / b.samples.len().max(1) as f32).sqrt();
        let dur = b.samples.len() as u64 * 1000 / 16_000;
        if rms < self.cfg.quiet_rms {
            self.quiet_ms[i] += dur;
        } else {
            self.quiet_ms[i] = 0;
        }
        self.last_block_at[i] = Some(Instant::now());
        if let Some(a) = self.active.as_mut() {
            if a.blackout_ms.is_none() {
                a.blackout_ms = Some(a.t_start.elapsed().as_millis() as u64);
            }
        }
        self.since_poll[i] += 1;
        if self.since_poll[i] >= self.cfg.poll_every_blocks.max(1) {
            self.since_poll[i] = 0;
            self.poll_src(b.src, false)?;
        }
        if previous <= ASR_STALL_SAMPLES && self.tracks[i].audible_without_text > ASR_STALL_SAMPLES {
            let warning = format!(
                "others: more than 15 s of non-silent audio without new ASR text (session {} ms)",
                b.session_ms + dur,
            );
            crate::hotkey_hook::debug_log(|| warning.clone());
            self.emit(BackendEvent::Warning(warning));
        }
        Ok(())
    }

    fn poll_src(&mut self, src: SourceId, finalize: bool) -> Result<(), String> {
        let i = ix(src);
        if self.tracks[i].finalized {
            return Ok(());
        }
        let eng = self.engine.as_mut().ok_or("engine closed")?;
        let mut lines = Vec::new();
        eng.poll(src, finalize, &mut lines)?;
        let mut evs = Vec::new();
        let first_final = self.tracks[i].emitted.is_empty();
        self.tracks[i].lines_to_events(src, &lines, &mut evs);
        if first_final && !self.tracks[i].emitted.is_empty() {
            crate::hotkey_hook::debug_log(|| format!("conversation: first {} final in stream", src.as_str()));
        }
        if !evs.is_empty() {
            self.tracks[i].audible_without_text = 0;
        }
        if finalize {
            self.tracks[i].finalized = true;
        }
        for e in evs {
            self.emit(e);
        }
        Ok(())
    }

    fn pop_next(&mut self) -> Option<AudioBlock> {
        for i in [self.next_source, 1 - self.next_source] {
            if let Some(block) = self.shared.inbox[i].pop() {
                self.next_source = 1 - i;
                return Some(block);
            }
        }
        None
    }

    fn note_depth(&self) {
        let d: usize = self.shared.inbox.iter().map(|q| q.depth_blocks()).sum();
        self.shared.max_depth.fetch_max(d, Ordering::Relaxed);
    }

    fn max_depth_now(&self) -> usize {
        self.shared.inbox.iter().map(|q| q.depth_blocks()).max().unwrap_or(0)
    }

    fn request(&mut self, reason: RecycleReason, reply: Option<RecycleReply>) {
        if self.pending.is_some() || self.active.is_some() {
            if let Some(r) = reply {
                let _ = r.send(Err(BackendError::Other("recycle already pending".into())));
            }
            return;
        }
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Requested });
        self.pending = Some(Pending { reason, since: Instant::now(), reply });
    }

    fn warn_once(&mut self, msg: String) {
        if self.last_warn.map_or(true, |t| t.elapsed() >= Duration::from_secs(30)) {
            self.last_warn = Some(Instant::now());
            self.emit(BackendEvent::Warning(msg));
        }
    }

    fn tick_timers(&mut self) {
        if let Some(d) = self.cfg.recycle_after {
            if self.pending.is_none() && self.active.is_none() && self.opened_at.elapsed() >= d {
                self.request(RecycleReason::Timer, None);
            }
        }
        if self.wd.is_none() || self.last_wd_tick.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_wd_tick = Instant::now();
        let now_ms = self.epoch.elapsed().as_millis() as u64;
        let fed = self.tracks.iter().map(|t| t.map.fed_ms()).max().unwrap_or(0);
        let private = sysmem::private_bytes();
        let avail = sysmem::available_phys_bytes();
        let baseline_due = self.wd_baseline_pending && fed >= 10_000;
        let mut warnings = Vec::new();
        let mut want_recycle = false;
        if let Some(wd) = self.wd.as_mut() {
            if baseline_due {
                wd.set_baseline(private);
            }
            let d = wd.tick(now_ms, private, avail);
            if d.warn_low_ram {
                warnings.push(format!("low system memory: {} MiB available", avail / sysmem::MIB));
            }
            if d.deferred_low_ram {
                warnings.push("memory recycle deferred: system RAM below 1.0 GiB".to_string());
            }
            if d.suggest_pause {
                warnings.push("system RAM below 1.0 GiB for over 30 s: pause capture suggested".to_string());
            }
            want_recycle = d.request_recycle;
        }
        if baseline_due {
            self.wd_baseline_pending = false;
        }
        for w in warnings {
            self.warn_once(w);
        }
        if want_recycle {
            self.request(RecycleReason::Watchdog, None);
        }
    }

    fn quiet_ok(&self) -> bool {
        let win = self.cfg.quiet_window_ms;
        (0..2).all(|i| {
            self.quiet_ms[i] >= win
                || match self.last_block_at[i] {
                    None => true,
                    // Source stopped delivering (loopback during system silence).
                    Some(t) => t.elapsed().as_millis() as u64 >= win && self.shared.inbox[i].depth_blocks() == 0,
                }
        })
    }

    /// Returns false if the worker must exit (fatal).
    fn maybe_cut(&mut self) -> bool {
        let Some(p) = self.pending.as_ref() else { return true };
        let quiet = self.quiet_ok();
        if !quiet && p.since.elapsed() < self.cfg.quiet_wait_cap {
            return true;
        }
        let p = self.pending.take().unwrap();
        self.do_recycle(p.reason, !quiet, p.reply)
    }

    fn do_recycle(&mut self, reason: RecycleReason, forced: bool, reply: Option<RecycleReply>) -> bool {
        let t_start = Instant::now();
        let now_ms = self.epoch.elapsed().as_millis() as u64;
        if let Some(wd) = self.wd.as_mut() {
            wd.on_recycle_started(now_ms);
        }
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Draining });
        for s in SRCS {
            if let Err(e) = self.poll_src(s, true) {
                self.emit(BackendEvent::Warning(format!("finalize {} before recycle: {e}", s.as_str())));
            }
        }
        if let Some(mut e) = self.engine.take() {
            e.close(); // free_stream x2 (already freed by finalize) + free_transcriber
        }
        let trough = sysmem::private_bytes();
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Freed });
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Reloading });
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            match self.open_engine() {
                Ok(()) => break,
                Err(e) if attempts < 2 => {
                    self.emit(BackendEvent::Warning(format!("model reload failed ({e}); retrying")));
                    thread::sleep(self.cfg.reload_retry_delay);
                }
                Err(e) => {
                    self.emit(BackendEvent::Fatal(format!("model reload failed after retry: {e}")));
                    if let Some(r) = reply {
                        let _ = r.send(Err(BackendError::Load(e)));
                    }
                    self.shared.alive.store(false, Ordering::SeqCst);
                    self.record_tail_gap(None);
                    return false;
                }
            }
        }
        let post_open = sysmem::private_bytes();
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Resumed });
        self.active = Some(Active {
            reason,
            t_start,
            forced,
            attempts,
            trough,
            post_open,
            blackout_ms: None,
            catchup_start: Some(Instant::now()),
            max_depth: self.max_depth_now(),
            reply,
        });
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::CatchingUp });
        self.slice_blocks = 0;
        self.slice_start = Instant::now();
        true
    }

    /// Duty-cap and completion bookkeeping after each fed block while catching up.
    fn after_block(&mut self) {
        let depth = self.max_depth_now();
        let Some(a) = self.active.as_mut() else { return };
        a.max_depth = a.max_depth.max(depth);
        if a.blackout_ms.is_none() {
            return;
        }
        if depth < 10 {
            self.finish_active();
            return;
        }
        // 2:1 duty cap: yield half the time spent feeding each 1 s slice.
        self.slice_blocks += 1;
        if self.slice_blocks >= 10 {
            let work = self.slice_start.elapsed();
            thread::sleep(work / 2);
            self.slice_blocks = 0;
            self.slice_start = Instant::now();
        }
    }

    fn finish_active(&mut self) {
        let Some(a) = self.active.take() else { return };
        let catchup_ms = a.catchup_start.map_or(0, |t| t.elapsed().as_millis() as u64);
        let rec = RecycleRecord {
            reason: a.reason,
            forced_cut: a.forced,
            attempts: a.attempts,
            trough_bytes: a.trough,
            post_open_bytes: a.post_open,
            blackout_ms: a.blackout_ms.unwrap_or(0),
            catchup_ms,
            max_depth_blocks: a.max_depth,
        };
        if let Ok(mut g) = self.shared.records.lock() {
            g.push(rec.clone());
        }
        self.emit(BackendEvent::Recycling { phase: RecyclePhase::Done });
        if let Some(r) = a.reply {
            let _ = r.send(Ok(RecycleReport {
                reason: a.reason,
                blackout_ms: rec.blackout_ms,
                catchup_ms,
                forced_cut: a.forced,
                reload_attempts: a.attempts,
            }));
        }
    }

    fn run(&mut self, cmd_rx: Receiver<Cmd>) {
        loop {
            match cmd_rx.try_recv() {
                Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => break,
                Ok(Cmd::Recycle { reason, reply }) => self.request(reason, Some(reply)),
                Err(TryRecvError::Empty) => {}
            }
            self.note_depth();
            self.tick_timers();
            match self.pop_next() {
                Some(b) => {
                    if let Err(e) = self.feed_block(&b) {
                        self.emit(BackendEvent::Fatal(e));
                        self.shared.alive.store(false, Ordering::SeqCst);
                        self.shutdown(false);
                        return;
                    }
                    self.after_block();
                }
                None => {
                    // Idle: nothing left to catch up on.
                    if self.active.as_ref().is_some_and(|a| a.blackout_ms.is_some()) {
                        self.finish_active();
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            if !self.maybe_cut() {
                self.shutdown(false);
                return;
            }
        }
        self.shutdown(true);
    }

    /// Drain backlog (bounded), finalize both streams, free everything. Worker thread only.
    fn shutdown(&mut self, drain: bool) {
        self.shared.alive.store(false, Ordering::SeqCst);
        if let Some(p) = self.pending.take() {
            if let Some(r) = p.reply {
                let _ = r.send(Err(BackendError::Stopped));
            }
        }
        if drain && self.engine.is_some() {
            let deadline = Instant::now() + self.cfg.drain_cap;
            while let Some(b) = self.pop_next() {
                if Instant::now() >= deadline {
                    self.record_tail_gap(Some(b));
                    break;
                }
                if self.feed_block(&b).is_err() {
                    break;
                }
            }
            for s in SRCS {
                let _ = self.poll_src(s, true);
            }
        }
        if self.active.is_some() {
            self.finish_active();
        }
        if let Some(mut e) = self.engine.take() {
            e.close();
        }
    }

    /// Everything still queued becomes one explicit gap per source.
    fn record_tail_gap(&mut self, first: Option<AudioBlock>) {
        let mut per: [(Option<u64>, u64); 2] = [(None, 0); 2];
        let mut add = |b: AudioBlock| {
            let i = ix(b.src);
            per[i].0.get_or_insert(b.session_ms);
            per[i].1 += b.samples.len() as u64 * 1000 / 16_000;
        };
        if let Some(b) = first {
            add(b);
        }
        while let Some(b) = self.pop_next() {
            add(b);
        }
        for (i, src) in SRCS.iter().enumerate() {
            if let (Some(at), len) = per[i] {
                self.emit(BackendEvent::Gap { src: *src, at_ms: at, len_ms: len, cause: "stop: backlog not drained".into() });
            }
        }
    }
}

// ---------- real engine ----------

const OPTIONS: &[(&str, &str)] = &[("return_audio_data", "false"), ("identify_speakers", "false")];

pub fn moonshine_factory(model_dir: PathBuf, arch: u32) -> EngineFactory {
    let mut api: Option<Arc<MoonshineApi>> = None;
    Box::new(move || {
        if api.is_none() {
            api = Some(Arc::new(MoonshineApi::load()?));
        }
        let eng = MoonshineEngine::open(Arc::clone(api.as_ref().unwrap()), &model_dir, arch)?;
        Ok(Box::new(eng) as Box<dyn Engine>)
    })
}

pub(crate) struct MoonshineEngine {
    api: Arc<MoonshineApi>,
    handle: i32,
    streams: [Option<i32>; 2],
    closed: bool,
}

impl MoonshineEngine {
    pub(crate) fn open(api: Arc<MoonshineApi>, model_dir: &std::path::Path, arch: u32) -> Result<Self, String> {
        Self::open_with(api, model_dir, arch, OPTIONS)
    }

    pub(crate) fn open_with(
        api: Arc<MoonshineApi>,
        model_dir: &std::path::Path,
        arch: u32,
        options: &[(&str, &str)],
    ) -> Result<Self, String> {
        let handle = api.open_handle(model_dir, arch, options)?;
        let mut eng = Self { api, handle, streams: [None, None], closed: false };
        for s in SRCS {
            let sh = unsafe { (eng.api.create_stream)(eng.handle, 0) };
            if sh < 0 {
                let m = eng.api.err_msg(sh);
                eng.close();
                return Err(format!("create_stream: {m}"));
            }
            eng.streams[ix(s)] = Some(sh);
            let rc = unsafe { (eng.api.start_stream)(eng.handle, sh) };
            if rc < 0 {
                let m = eng.api.err_msg(rc);
                eng.close();
                return Err(format!("start_stream: {m}"));
            }
        }
        Ok(eng)
    }
}

impl Engine for MoonshineEngine {
    fn feed(&mut self, src: SourceId, pcm: &[f32]) -> Result<(), String> {
        let sh = self.streams[ix(src)].ok_or("stream finalized")?;
        let rc = unsafe {
            (self.api.add_audio_to_stream)(self.handle, sh, pcm.as_ptr(), pcm.len() as u64, 16_000, 0)
        };
        if rc < 0 {
            return Err(self.api.err_msg(rc));
        }
        Ok(())
    }

    fn poll(&mut self, src: SourceId, finalize: bool, out: &mut Vec<EngineLine>) -> Result<(), String> {
        let sh = self.streams[ix(src)].ok_or("stream finalized")?;
        if finalize {
            let rc = unsafe { (self.api.stop_stream)(self.handle, sh) };
            if rc < 0 {
                return Err(self.api.err_msg(rc));
            }
        }
        let mut ptr: *mut crate::moonshine::TranscriptC = std::ptr::null_mut();
        let rc = unsafe { (self.api.transcribe_stream)(self.handle, sh, 0, &mut ptr) };
        let res = if rc < 0 {
            Err(self.api.err_msg(rc))
        } else {
            for l in unsafe { extract_transcript_text_lines(ptr) } {
                out.push(EngineLine { id: l.0, text: l.1, start_s: l.2, dur_s: l.3, complete: l.4 });
            }
            Ok(())
        };
        if finalize {
            // Never restart a stopped stream: free it; a recycle creates a fresh one.
            unsafe {
                let _ = (self.api.free_stream)(self.handle, sh);
            }
            self.streams[ix(src)] = None;
        }
        res
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        for s in self.streams.iter_mut() {
            if let Some(sh) = s.take() {
                unsafe {
                    let _ = (self.api.stop_stream)(self.handle, sh);
                    let _ = (self.api.free_stream)(self.handle, sh);
                }
            }
        }
        unsafe {
            (self.api.free_transcriber)(self.handle);
        }
    }
}

impl Drop for MoonshineEngine {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------- test support ----------

#[cfg(test)]
pub(crate) mod fake_engine {
    use super::*;
    use std::sync::Mutex;
    use std::thread::ThreadId;

    #[derive(Default)]
    pub struct Log {
        pub opens: u32,
        pub closes: u32,
        pub frees_after_finalize: u32,
        pub feeds: [u64; 2],
        pub threads: HashSet<ThreadId>,
        pub fed_after_finalize: u32,
        pub open_failures_left: u32,
        pub open_delay_ms: u64,
        pub mute_others: bool,
    }

    pub struct FakeEngine {
        log: Arc<Mutex<Log>>,
        fed_ms: [u64; 2],
        done_lines: [u64; 2],
        finalized: [bool; 2],
        closed: bool,
    }

    pub fn factory(log: Arc<Mutex<Log>>) -> EngineFactory {
        Box::new(move || {
            let mut l = log.lock().unwrap();
            l.threads.insert(thread::current().id());
            if l.open_failures_left > 0 {
                l.open_failures_left -= 1;
                return Err("injected open failure".into());
            }
            let delay = if l.opens >= 1 { l.open_delay_ms } else { 0 };
            l.opens += 1;
            drop(l);
            if delay > 0 {
                thread::sleep(Duration::from_millis(delay));
            }
            Ok(Box::new(FakeEngine { log: Arc::clone(&log), fed_ms: [0; 2], done_lines: [0; 2], finalized: [false; 2], closed: false }) as Box<dyn Engine>)
        })
    }

    impl Engine for FakeEngine {
        fn feed(&mut self, src: SourceId, pcm: &[f32]) -> Result<(), String> {
            let mut l = self.log.lock().unwrap();
            l.threads.insert(thread::current().id());
            if self.finalized[ix(src)] {
                l.fed_after_finalize += 1;
                return Err("fed finalized stream".into());
            }
            l.feeds[ix(src)] += pcm.len() as u64;
            self.fed_ms[ix(src)] += pcm.len() as u64 / 16;
            Ok(())
        }
        fn poll(&mut self, src: SourceId, finalize: bool, out: &mut Vec<EngineLine>) -> Result<(), String> {
            let mut l = self.log.lock().unwrap();
            l.threads.insert(thread::current().id());
            let i = ix(src);
            if src == SourceId::Others && l.mute_others {
                self.finalized[i] = finalize;
                l.frees_after_finalize += u32::from(finalize);
                return Ok(());
            }
            // One complete line per full second fed; the remainder is an in-progress line.
            let full = self.fed_ms[i] / 1000;
            for n in 0..full {
                out.push(EngineLine { id: n, text: format!("{}-{}", src.as_str(), n), start_s: n as f32, dur_s: 1.0, complete: true });
            }
            let rem = self.fed_ms[i] % 1000;
            if rem > 0 {
                out.push(EngineLine {
                    id: full,
                    text: format!("{}-{}", src.as_str(), full),
                    start_s: full as f32,
                    dur_s: rem as f32 / 1000.0,
                    complete: finalize,
                });
            }
            self.done_lines[i] = full;
            if finalize {
                self.finalized[i] = true;
                l.frees_after_finalize += 1;
            }
            Ok(())
        }
        fn close(&mut self) {
            if !self.closed {
                self.closed = true;
                let mut l = self.log.lock().unwrap();
                l.threads.insert(thread::current().id());
                l.closes += 1;
            }
        }
    }

    impl Drop for FakeEngine {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake_engine::{factory, Log};
    use super::*;
    use std::sync::Mutex;

    fn speech_block(n: usize) -> Vec<f32> {
        vec![0.1; n]
    }

    fn collect(b: &mut InProcBackend) -> Vec<BackendEvent> {
        let mut v = Vec::new();
        b.poll(&mut v);
        v
    }

    #[test]
    fn timemap_continuous_and_gap() {
        let mut m = TimeMap::default();
        m.note_block(5000, 1600);
        m.note_block(5100, 1600);
        assert_eq!(m.to_session(0), 5000);
        assert_eq!(m.to_session(150), 5150);
        // 3 s gap in session time: new anchor at stream 200 ms.
        m.note_block(8200, 1600);
        assert_eq!(m.to_session(199), 5199);
        assert_eq!(m.to_session(250), 8250);
        assert_eq!(m.to_session(0), 5000);
    }

    #[test]
    fn small_jitter_does_not_reanchor() {
        let mut m = TimeMap::default();
        m.note_block(1000, 1600);
        m.note_block(1100 + 40, 1600);
        assert_eq!(m.to_session(100), 1100);
    }

    #[test]
    fn finals_get_session_time_and_are_not_duplicated() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig::default());
        b.start(&[SourceId::Me, SourceId::Others]).unwrap();
        // 3 s of Me starting at session 10_000 ms.
        for i in 0..30u64 {
            b.feed(SourceId::Me, &speech_block(1600), 10_000 + i * 100).unwrap();
        }
        b.stop().unwrap();
        let finals: Vec<_> = collect(&mut b)
            .into_iter()
            .filter_map(|e| match e {
                BackendEvent::Final { src, text, start_ms, end_ms } => Some((src, text, start_ms, end_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 3, "{finals:?}");
        assert_eq!(finals[0], (SourceId::Me, "me-0".to_string(), 10_000, 11_000));
        assert_eq!(finals[2].2, 12_000);
        let l = log.lock().unwrap();
        assert_eq!(l.opens, 1);
        assert_eq!(l.closes, 1);
        assert_eq!(l.fed_after_finalize, 0);
    }

    #[test]
    fn all_engine_calls_run_on_one_dedicated_thread() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig::default());
        b.start(&[SourceId::Me, SourceId::Others]).unwrap();
        for i in 0..20u64 {
            b.feed(SourceId::Me, &speech_block(1600), i * 100).unwrap();
            b.feed(SourceId::Others, &speech_block(1600), i * 100).unwrap();
        }
        b.stop().unwrap();
        let l = log.lock().unwrap();
        assert_eq!(l.threads.len(), 1, "engine touched from several threads");
        assert!(!l.threads.contains(&thread::current().id()));
    }

    #[test]
    fn drop_frees_the_engine_without_explicit_stop() {
        let log = Arc::new(Mutex::new(Log::default()));
        {
            let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig::default());
            b.start(&[SourceId::Me]).unwrap();
            b.feed(SourceId::Me, &speech_block(1600), 0).unwrap();
        }
        let l = log.lock().unwrap();
        assert_eq!(l.opens, 1);
        assert_eq!(l.closes, 1);
        assert_eq!(l.frees_after_finalize, 2, "both streams freed after finalize");
    }

    #[test]
    fn open_failure_surfaces_from_start() {
        let log = Arc::new(Mutex::new(Log { open_failures_left: 1, ..Default::default() }));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig::default());
        assert!(matches!(b.start(&[SourceId::Me]), Err(BackendError::Load(_))));
        assert_eq!(log.lock().unwrap().opens, 0);
    }

    #[test]
    fn feed_before_start_and_after_stop_is_an_error() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(log), InProcConfig::default());
        assert_eq!(b.feed(SourceId::Me, &[0.0], 0), Err(BackendError::NotStarted));
        b.start(&[SourceId::Me]).unwrap();
        b.stop().unwrap();
        assert!(b.feed(SourceId::Me, &[0.0], 0).is_err());
    }

    #[test]
    fn stop_with_expired_drain_cap_records_tail_gap() {
        let log = Arc::new(Mutex::new(Log::default()));
        let cfg = InProcConfig { drain_cap: Duration::from_millis(0), recycle_after: None, watchdog: None, ..Default::default() };
        let mut b = InProcBackend::with_factory(factory(log), cfg);
        b.start(&[SourceId::Me]).unwrap();
        // Stop is queued before the worker can consume a large burst.
        for i in 0..200u64 {
            b.feed(SourceId::Me, &speech_block(1600), i * 100).unwrap();
        }
        b.stop().unwrap();
        let evs = collect(&mut b);
        let gap_ms: u64 = evs
            .iter()
            .filter_map(|e| if let BackendEvent::Gap { len_ms, .. } = e { Some(*len_ms) } else { None })
            .sum();
        let finals = evs.iter().filter(|e| matches!(e, BackendEvent::Final { .. })).count();
        // Whatever was not fed is accounted as a gap, never silently lost.
        assert!(gap_ms > 0 || finals >= 19, "gap_ms={gap_ms} finals={finals}");
    }

    fn quick_cfg() -> InProcConfig {
        InProcConfig {
            recycle_after: None,
            watchdog: None,
            reload_retry_delay: Duration::from_millis(10),
            quiet_wait_cap: Duration::from_millis(300),
            ..Default::default()
        }
    }

    fn feed_ms(b: &mut InProcBackend, src: SourceId, from_ms: u64, to_ms: u64, level: f32) {
        let mut t = from_ms;
        while t < to_ms {
            b.feed(src, &vec![level; 1600], t).unwrap();
            t += 100;
        }
    }

    fn finals(evs: &[BackendEvent], src: SourceId) -> Vec<(u64, u64)> {
        evs.iter()
            .filter_map(|e| match e {
                BackendEvent::Final { src: s, start_ms, end_ms, .. } if *s == src => Some((*start_ms, *end_ms)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn both_sources_make_progress_while_catching_up_after_two_recycles() {
        let cfg = InProcConfig { poll_every_blocks: 1, ..quick_cfg() };
        let log = Arc::new(Mutex::new(Log::default()));
        let backend = InProcBackend::with_factory(factory(Arc::clone(&log)), cfg.clone());
        let (tx, rx) = mpsc::channel();
        let mut worker = Worker::new(factory(Arc::clone(&log)), cfg, Arc::clone(&backend.shared), tx);
        worker.open_engine().unwrap();

        for (generation, start_ms) in [278_900, 279_900, 280_900].into_iter().enumerate() {
            if generation > 0 {
                assert!(worker.do_recycle(RecycleReason::Manual, false, None));
            }
            for src in SRCS {
                for i in 0..10 {
                    worker.shared.inbox[ix(src)].push(AudioBlock {
                        src,
                        session_ms: start_ms + i * 100,
                        samples: speech_block(1600).into_boxed_slice(),
                    });
                }
            }
            let first = worker.pop_next().unwrap();
            let second = worker.pop_next().unwrap();
            assert_ne!(first.src, second.src, "both sources need progress under backlog");
            for block in [first, second] {
                worker.feed_block(&block).unwrap();
                worker.after_block();
            }
            while let Some(block) = worker.pop_next() {
                worker.feed_block(&block).unwrap();
                worker.after_block();
            }
            let events: Vec<_> = rx.try_iter().collect();
            for src in SRCS {
                let lines = finals(&events, src);
                assert_eq!(lines.len(), 1, "{events:?}");
                assert_eq!((lines[0].0, lines[0].1), (start_ms, start_ms + 1000));
            }
        }
        assert_eq!(backend.recycle_records().len(), 2);
        assert_eq!(log.lock().unwrap().feeds, [48_000; 2]);
    }

    #[test]
    fn audible_loopback_without_new_text_warns_after_fifteen_seconds() {
        let cfg = InProcConfig { poll_every_blocks: 1, ..quick_cfg() };
        let log = Arc::new(Mutex::new(Log { mute_others: true, ..Default::default() }));
        let backend = InProcBackend::with_factory(factory(Arc::clone(&log)), cfg.clone());
        let (tx, rx) = mpsc::channel();
        let mut worker = Worker::new(factory(log), cfg, Arc::clone(&backend.shared), tx);
        worker.open_engine().unwrap();
        let mut feed = |src, ms, value| {
            worker.feed_block(&AudioBlock {
                src, session_ms: ms, samples: vec![value; 1600].into_boxed_slice(),
            }).unwrap();
        };
        let warnings = |events: Vec<BackendEvent>| {
            events.into_iter().filter(|ev| matches!(ev, BackendEvent::Warning(_))).count()
        };

        for i in 0..150 {
            feed(SourceId::Me, i * 100, 0.1);
            feed(SourceId::Others, i * 100, 0.01);
        }
        let before: Vec<_> = rx.try_iter().collect();
        assert_eq!(finals(&before, SourceId::Me).len(), 15);
        assert_eq!(warnings(before), 0);
        feed(SourceId::Others, 15_000, 0.01);
        let event = rx.try_recv().unwrap();
        assert!(matches!(event, BackendEvent::Warning(w) if w.contains("others") && w.contains("15100 ms")));
        feed(SourceId::Others, 15_100, 0.01);
        feed(SourceId::Others, 15_200, 0.0);
        feed(SourceId::Others, 15_300, 0.01);
        assert_eq!(warnings(rx.try_iter().collect()), 0);
    }

    #[test]
    fn dropped_backend_audio_surfaces_its_source_and_session_time() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(log), quick_cfg());
        // With the worker paused at reload, fills the backend queue deterministically.
        b.started = true;
        b.shared.alive.store(true, Ordering::SeqCst);
        for i in 0..=DEFAULT_CAPACITY_BLOCKS {
            b.feed(SourceId::Others, &[0.1; 1600], 5000 + i as u64 * 100).unwrap();
        }
        let events = collect(&mut b);
        assert!(matches!(&events[..], [BackendEvent::Gap {
            src: SourceId::Others, at_ms: 5000, len_ms: 100, cause,
        }] if cause == "transcription queue overflow"));
    }

    #[test]
    fn recycle_keeps_timestamps_monotonic_and_frees_old_handle() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), quick_cfg());
        b.start(&[SourceId::Me, SourceId::Others]).unwrap();
        feed_ms(&mut b, SourceId::Me, 0, 3000, 0.1);
        feed_ms(&mut b, SourceId::Me, 3000, 3500, 0.0); // quiet window
        let rx = b.request_recycle(RecycleReason::Manual).unwrap();
        feed_ms(&mut b, SourceId::Me, 3500, 8000, 0.1);
        let rep = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(rep.reload_attempts, 1);
        b.stop().unwrap();
        let evs = collect(&mut b);
        let f = finals(&evs, SourceId::Me);
        assert!(f.len() >= 6, "{f:?}");
        assert!(f.windows(2).all(|w| w[1].0 >= w[0].0), "non-monotonic: {f:?}");
        let mut acc = super::super::accumulator::TranscriptAccumulator::new();
        acc.apply_all(evs);
        assert_eq!(acc.monotonic_fixes, 0);
        assert_eq!(acc.recycles_seen, 1);
        let l = log.lock().unwrap();
        assert_eq!((l.opens, l.closes), (2, 2));
        assert_eq!(l.fed_after_finalize, 0);
        assert_eq!(l.feeds[0], 80 * 1600, "no audio lost across the recycle");
        assert_eq!(b.recycle_records().len(), 1);
    }

    #[test]
    fn stop_during_reload_finishes_cleanly_and_drains_through_new_handle() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig { quiet_wait_cap: Duration::ZERO, ..quick_cfg() });
        b.start(&[SourceId::Me]).unwrap();
        log.lock().unwrap().open_delay_ms = 400;
        feed_ms(&mut b, SourceId::Me, 0, 2000, 0.1);
        let rx = b.request_recycle(RecycleReason::Manual).unwrap();
        feed_ms(&mut b, SourceId::Me, 2000, 5000, 0.1);
        thread::sleep(Duration::from_millis(100)); // worker is inside the delayed reload
        let t0 = Instant::now();
        b.stop().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5));
        let _ = rx.recv_timeout(Duration::from_secs(1));
        let l = log.lock().unwrap();
        assert_eq!((l.opens, l.closes), (2, 2));
        assert_eq!(l.feeds[0], 50 * 1600, "backlog drained through the reloaded handle");
    }

    #[test]
    fn reload_failure_is_retried_once() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig { quiet_wait_cap: Duration::ZERO, ..quick_cfg() });
        b.start(&[SourceId::Me]).unwrap();
        log.lock().unwrap().open_failures_left = 1;
        feed_ms(&mut b, SourceId::Me, 0, 1000, 0.1);
        let rep = b.recycle(RecycleReason::Manual).unwrap();
        assert_eq!(rep.reload_attempts, 2);
        b.stop().unwrap();
        assert_eq!(log.lock().unwrap().opens, 2);
    }

    #[test]
    fn double_reload_failure_is_fatal_and_preserves_transcript() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut b = InProcBackend::with_factory(factory(Arc::clone(&log)), InProcConfig { quiet_wait_cap: Duration::ZERO, ..quick_cfg() });
        b.start(&[SourceId::Me]).unwrap();
        feed_ms(&mut b, SourceId::Me, 0, 2500, 0.1);
        thread::sleep(Duration::from_millis(100));
        log.lock().unwrap().open_failures_left = 2;
        let r = b.recycle(RecycleReason::Manual);
        assert!(matches!(r, Err(BackendError::Load(_))), "{r:?}");
        let t0 = Instant::now();
        b.stop().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5));
        let evs = collect(&mut b);
        assert!(evs.iter().any(|e| matches!(e, BackendEvent::Fatal(_))));
        assert!(finals(&evs, SourceId::Me).len() >= 2, "finals before the failure are kept");
        assert!(b.feed(SourceId::Me, &[0.0], 0).is_err());
    }

    #[test]
    fn conversation_start_unloads_dictation_before_any_model_opens() {
        use std::sync::atomic::AtomicBool;
        struct Dict(AtomicBool);
        impl DictationResidency for Dict {
            fn unload(&self) {
                self.0.store(false, Ordering::SeqCst);
            }
            fn is_loaded(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let dict = Arc::new(Dict(AtomicBool::new(true)));
        let violations = Arc::new(AtomicUsize::new(0));
        let (d2, v2) = (Arc::clone(&dict), Arc::clone(&violations));
        let log = Arc::new(Mutex::new(Log::default()));
        let mut inner = factory(log);
        let f: EngineFactory = Box::new(move || {
            if d2.is_loaded() {
                v2.fetch_add(1, Ordering::SeqCst);
            }
            inner()
        });
        let mut b = InProcBackend::with_factory(f, quick_cfg());
        start_with_residency(&*dict, &mut b, &[SourceId::Me]).unwrap();
        b.stop().unwrap();
        assert_eq!(violations.load(Ordering::SeqCst), 0);
        assert!(!dict.is_loaded());
    }
}
