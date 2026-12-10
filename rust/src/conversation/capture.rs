//! Fixed-device dual capture: `Me` (mic) and `Others` (WASAPI render loopback).
//! Callbacks only downmix, resample, re-chunk, stamp and push. No blocking I/O.

use super::clock::{samples_to_ms, SessionClock, SourceClock, RATE_HZ};
use super::queue::{AudioBlock, BoundedAudioQueue, SourceId};
use crate::mic_guard::{classify_mic_open_error, DigitalSilenceGuard, MIC_BLOCK_MESSAGE};
use super::resample::{new_default_resampler, Resampler};
use crate::audio::{cpal_device_name, candidate_input_devices, downmix_to_mono_f32};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::sync::mpsc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// 100 ms of 16 kHz mono.
pub const BLOCK_SAMPLES: usize = 1600;

#[derive(Debug, Clone, PartialEq)]
pub enum SourceState {
    Idle,
    Running,
    /// Stream alive but the OS reported glitches (xruns, reroutes). Audio may have gaps.
    Degraded { glitches: u64 },
    /// Mic stream is open but returns bit-exact digital silence (security software or
    /// Windows privacy block). Non-fatal; clears on the first non-zero sample.
    MicBlockSuspected,
    Failed { reason: String, at_ms: u64 },
}

/// `None` = system default device.
#[derive(Debug, Clone, Default)]
pub struct CaptureConfig {
    pub mic_device: Option<String>,
    pub playback_device: Option<String>,
}

/// Shared slot a source writes its state into (callbacks and err_fn).
pub type StateSlot = Arc<Mutex<SourceState>>;

pub fn set_failed(slot: &StateSlot, clock: &SessionClock, reason: String) {
    if let Ok(mut s) = slot.lock() {
        if !matches!(*s, SourceState::Failed { .. }) {
            *s = SourceState::Failed { reason, at_ms: clock.now_ms() };
        }
    }
}

/// cpal reports xruns and reroutes through the error callback while the stream keeps
/// running. Only these kinds are non-fatal; anything else ends the source.
pub fn is_nonfatal(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied
    )
}

pub fn mic_block_message() -> &'static str {
    MIC_BLOCK_MESSAGE
}

/// Applies a guard transition. Never overrides `Failed`.
pub fn set_mic_block(slot: &StateSlot, suspected: bool) {
    if let Ok(mut s) = slot.lock() {
        match (&*s, suspected) {
            (SourceState::Running | SourceState::Degraded { .. }, true) => *s = SourceState::MicBlockSuspected,
            (SourceState::MicBlockSuspected, false) => *s = SourceState::Running,
            _ => {}
        }
    }
}

pub fn note_glitch(slot: &StateSlot) {
    if let Ok(mut s) = slot.lock() {
        *s = match *s {
            SourceState::Degraded { glitches } => SourceState::Degraded { glitches: glitches + 1 },
            SourceState::Running => SourceState::Degraded { glitches: 1 },
            ref other => other.clone(),
        };
    }
}

/// No callbacks for this long, right after audible audio, means a dead stream (not silence).
pub const STALL_MS: u64 = 15_000;
const ENERGY_EPS: f32 = 1e-4;

pub fn has_energy(data: &[f32]) -> bool {
    data.iter().any(|s| s.abs() > ENERGY_EPS)
}

/// Written by the audio callback, read by the capture thread's watchdog.
#[derive(Default)]
pub struct CaptureHealth {
    last_cb_ms: AtomicU64,
    last_had_energy: AtomicBool,
    // Add one to timestamps where zero means no sample has been observed.
    first_audio_ms: AtomicU64,
    last_energy_ms: AtomicU64,
    xrun_since_energy: AtomicBool,
    device_changed: AtomicBool,
}

impl CaptureHealth {
    fn new(now_ms: u64) -> Self {
        Self { last_cb_ms: AtomicU64::new(now_ms), ..Self::default() }
    }

    fn on_callback(&self, now_ms: u64, audio_start_ms: u64, energy: bool) {
        if energy {
            self.last_energy_ms.store(now_ms + 1, Ordering::Relaxed);
            self.xrun_since_energy.store(false, Ordering::Relaxed);
        }
        self.last_had_energy.store(energy, Ordering::Relaxed);
        self.last_cb_ms.store(now_ms, Ordering::Release);
        let _ = self.first_audio_ms.compare_exchange(0, audio_start_ms + 1, Ordering::Release, Ordering::Relaxed);
    }
    pub fn flag_device_changed(&self) {
        self.device_changed.store(true, Ordering::SeqCst);
    }
    fn flag_xrun(&self) {
        self.xrun_since_energy.store(true, Ordering::Release);
    }

    fn first_audio_ms(&self) -> Option<u64> {
        self.first_audio_ms.load(Ordering::Acquire).checked_sub(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallAction {
    None,
    /// Stream silent > `STALL_MS` after non-zero energy; log once (mic: nothing else to do).
    LogStall,
    /// Rebuild the stream on the current default device.
    Reopen { stalled_ms: u64, device_changed: bool },
}

/// Pure stall decision. WASAPI loopback legitimately stops delivering during system
/// silence, so a stall only counts when the last audio heard was audible.
#[derive(Default)]
pub struct StallWatch {
    logged: bool,
    outage_start: Option<u64>,
}

impl StallWatch {
    pub fn check(&mut self, now_ms: u64, h: &CaptureHealth, loopback: bool) -> StallAction {
        let last = h.last_cb_ms.load(Ordering::Acquire);
        let silent = now_ms.saturating_sub(last);
        let changed = h.device_changed.swap(false, Ordering::SeqCst);
        if silent <= STALL_MS {
            self.logged = false;
        }
        let recent_xrun = loopback && h.xrun_since_energy.load(Ordering::Acquire)
            && h.last_energy_ms.load(Ordering::Relaxed).checked_sub(1)
                .is_some_and(|at| last.saturating_sub(at) <= STALL_MS);
        let audible = h.last_had_energy.load(Ordering::Relaxed) || recent_xrun;
        if loopback && changed {
            // A reroute can happen long after playback ended. Only backdate the
            // gap when there is evidence that audio had been flowing.
            let stalled_ms = if audible { silent } else { 0 };
            return StallAction::Reopen { stalled_ms, device_changed: true };
        }
        if silent > STALL_MS && audible {
            if loopback {
                return StallAction::Reopen { stalled_ms: silent, device_changed: false };
            }
            if !self.logged {
                self.logged = true;
                return StallAction::LogStall;
            }
        }
        StallAction::None
    }

    fn begin_recovery(&mut self, at_ms: u64) {
        self.outage_start.get_or_insert(at_ms);
    }

    fn confirm_capture(&mut self, h: &CaptureHealth, queue: &BoundedAudioQueue, state: &StateSlot) {
        if let Some(at_ms) = h.first_audio_ms() {
            if self.outage_start.is_some() {
                self.finish_outage(at_ms, queue);
                clear_degraded(state);
            }
        }
    }

    fn finish_outage(&mut self, end_ms: u64, queue: &BoundedAudioQueue) {
        if let Some(start_ms) = self.outage_start.take() {
            let len_ms = end_ms.saturating_sub(start_ms);
            if len_ms >= super::clock::RESYNC_THRESHOLD_MS {
                queue.note_stall(start_ms, len_ms);
            }
        }
    }
}

/// A reopened stream is healthy again: drop the sticky `Degraded` flag.
pub fn clear_degraded(slot: &StateSlot) {
    if let Ok(mut s) = slot.lock() {
        if matches!(*s, SourceState::Degraded { .. }) {
            *s = SourceState::Running;
        }
    }
}

/// Pure per-source pipeline: native interleaved f32 -> 16 kHz mono -> 100 ms
/// blocks -> stamped -> queue.
pub struct SourcePipe {
    src: SourceId,
    resampler: Box<dyn Resampler>,
    clock: SourceClock,
    queue: Arc<BoundedAudioQueue>,
    scratch: Vec<f32>,
    resampled: Vec<f32>,
    anchored: bool,
    native_rate: u32,
    /// Microphone sources only. Loopback yields exact zeros legitimately.
    guard: Option<DigitalSilenceGuard>,
    guard_change: Option<bool>,
}

impl SourcePipe {
    pub fn new(src: SourceId, native_rate: u32, queue: Arc<BoundedAudioQueue>) -> Self {
        Self {
            src,
            resampler: new_default_resampler(native_rate, RATE_HZ as u32),
            clock: SourceClock::new(0),
            queue,
            scratch: Vec::with_capacity(BLOCK_SAMPLES * 2),
            resampled: Vec::new(),
            anchored: false,
            native_rate: native_rate.max(1),
            guard: (src == SourceId::Me).then(|| DigitalSilenceGuard::new(native_rate)),
            guard_change: None,
        }
    }

    /// Latest guard transition since the last call (mic only).
    pub fn take_mic_block_change(&mut self) -> Option<bool> {
        self.guard_change.take()
    }

    /// `wall_now_ms`: session time when this callback's last sample was captured.
    pub fn feed_interleaved(&mut self, data: &[f32], channels: usize, wall_now_ms: u64) {
        if let Some(g) = self.guard.as_mut() {
            if let Some(c) = g.update(data, channels) {
                self.guard_change = Some(c);
            }
        }
        let mono = downmix_to_mono_f32(data, channels.max(1), |&s| s);
        self.feed_mono(&mono, wall_now_ms);
    }

    pub fn feed_mono(&mut self, mono: &[f32], wall_now_ms: u64) {
        // Anchor the sample clock to the first callback's capture time (device-open
        // latency would otherwise look like a gap on every callback). Uses the native
        // callback duration: resampler look-ahead makes the first output shorter.
        if !self.anchored && !mono.is_empty() {
            let native_ms = mono.len() as u64 * 1000 / self.native_rate as u64;
            self.clock = SourceClock::new(wall_now_ms.saturating_sub(native_ms));
            self.anchored = true;
        }
        self.resampled.clear();
        self.resampler.process(mono, &mut self.resampled);
        let incoming = std::mem::take(&mut self.resampled);
        if incoming.is_empty() {
            self.resampled = incoming;
            return;
        }
        let in_ms = samples_to_ms(incoming.len() as u64);
        // Callbacks paused (e.g. loopback silence) with a partial block pending:
        // close the partial at its own sample-clock end before the gap.
        if !self.scratch.is_empty() {
            let pending_end = self.clock.expected_ms() + samples_to_ms(self.scratch.len() as u64);
            if wall_now_ms.saturating_sub(in_ms) > pending_end + super::clock::RESYNC_THRESHOLD_MS {
                self.flush_partial(pending_end);
                self.clock.force_resync();
            }
        }
        self.scratch.extend_from_slice(&incoming);
        let total = self.scratch.len();
        let mut consumed = 0usize;
        while total - consumed >= BLOCK_SAMPLES {
            consumed += BLOCK_SAMPLES;
            // Wall time at the end of this block within this callback.
            let block_end_wall = wall_now_ms.saturating_sub(samples_to_ms((total - consumed) as u64));
            let start = self.clock.stamp(BLOCK_SAMPLES, block_end_wall);
            let samples: Box<[f32]> = self.scratch[consumed - BLOCK_SAMPLES..consumed].into();
            self.queue.push(AudioBlock { src: self.src, session_ms: start, samples });
        }
        self.scratch.drain(..consumed);
        self.resampled = incoming;
    }

    fn flush_partial(&mut self, wall_end_ms: u64) {
        if self.scratch.is_empty() {
            return;
        }
        let n = self.scratch.len();
        let start = self.clock.stamp(n, wall_end_ms);
        let samples: Box<[f32]> = std::mem::take(&mut self.scratch).into_boxed_slice();
        self.queue.push(AudioBlock { src: self.src, session_ms: start, samples });
    }

    /// Flush resampler tail and any trailing partial block (on stop).
    pub fn flush(&mut self) {
        let mut tail = Vec::new();
        self.resampler.flush(&mut tail);
        self.scratch.extend_from_slice(&tail);
        while self.scratch.len() >= BLOCK_SAMPLES {
            let rest = self.scratch.split_off(BLOCK_SAMPLES);
            let blk = std::mem::replace(&mut self.scratch, rest);
            let start = self.clock.stamp(BLOCK_SAMPLES, self.clock.expected_ms() + 100);
            self.queue.push(AudioBlock { src: self.src, session_ms: start, samples: blk.into_boxed_slice() });
        }
        let end = self.clock.expected_ms() + samples_to_ms(self.scratch.len() as u64);
        self.flush_partial(end);
    }
}

/// A running capture for one source. Dropping or stopping releases the device.
pub trait CaptureHandle: Send {
    fn stop(&mut self);
}

/// Opens one source. Real impl uses cpal; tests inject fakes.
pub trait CaptureProvider: Send + Sync {
    fn open(
        &self,
        src: SourceId,
        cfg: &CaptureConfig,
        clock: SessionClock,
        queue: Arc<BoundedAudioQueue>,
        state: StateSlot,
    ) -> Result<Box<dyn CaptureHandle>, String>;
}

pub struct CpalProvider;

struct CpalHandle {
    stop_tx: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureHandle for CpalHandle {
    fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !t.is_finished() && std::time::Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for CpalHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl CaptureProvider for CpalProvider {
    fn open(
        &self,
        src: SourceId,
        cfg: &CaptureConfig,
        clock: SessionClock,
        queue: Arc<BoundedAudioQueue>,
        state: StateSlot,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        let device_name = match src {
            SourceId::Me => cfg.mic_device.clone(),
            SourceId::Others => cfg.playback_device.clone(),
        };
        let (start_tx, start_rx) = mpsc::channel::<Result<(), String>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name(format!("conv-capture-{}", src.as_str()))
            .spawn(move || run_capture(src, device_name, clock, queue, state, start_tx, stop_rx))
            .map_err(|e| format!("Failed to spawn capture thread: {e}"))?;
        let mut handle = CpalHandle { stop_tx: Some(stop_tx), thread: Some(thread) };
        match start_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Box::new(handle)),
            Ok(Err(e)) => {
                handle.stop();
                Err(e)
            }
            Err(_) => {
                handle.stop();
                Err(mic_err(src, "Timed out opening audio device".to_string()))
            }
        }
    }
}

/// Microphone open failures get Kaspersky / Windows privacy guidance; loopback does not.
fn mic_err(src: SourceId, e: String) -> String {
    if src == SourceId::Me {
        classify_mic_open_error(&e)
    } else {
        e
    }
}

fn find_output_device(host: &cpal::Host, name: &Option<String>) -> Result<cpal::Device, String> {
    match name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        None => host
            .default_output_device()
            .ok_or_else(|| "No default playback device for loopback".to_string()),
        Some(wanted) => {
            let lower = wanted.to_ascii_lowercase();
            let devices: Vec<cpal::Device> = host
                .output_devices()
                .map_err(|e| format!("Failed enumerating playback devices: {e}"))?
                .collect();
            devices
                .iter()
                .enumerate()
                .find(|(i, d)| cpal_device_name(d, *i).to_ascii_lowercase() == lower)
                .or_else(|| {
                    devices
                        .iter()
                        .enumerate()
                        .find(|(i, d)| cpal_device_name(d, *i).to_ascii_lowercase().contains(&lower))
                })
                .map(|(_, d)| d.clone())
                .ok_or_else(|| format!("Playback device not found: {wanted:?}"))
        }
    }
}

struct Opened {
    stream: cpal::Stream,
    pipe: Arc<Mutex<SourcePipe>>,
}

fn open_stream(
    src: SourceId,
    device_name: &Option<String>,
    clock: SessionClock,
    queue: &Arc<BoundedAudioQueue>,
    state: &StateSlot,
    health: &Arc<CaptureHealth>,
) -> Result<Opened, String> {
    let host = cpal::default_host();
    let (device, supported) = match src {
        SourceId::Me => {
            let name = device_name.clone().unwrap_or_default();
            let dev = candidate_input_devices(&host, &name, 0)?
                .into_iter()
                .next()
                .ok_or("No microphone device available")?;
            let cfg = dev
                .default_input_config()
                .map_err(|e| mic_err(src, format!("Microphone config error: {e}")))?;
            (dev, cfg)
        }
        SourceId::Others => {
            let dev = find_output_device(&host, device_name)?;
            // Loopback: capture on a render endpoint, so use the OUTPUT config.
            let cfg = dev
                .default_output_config()
                .map_err(|e| format!("Loopback config error: {e}"))?;
            (dev, cfg)
        }
    };
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate();
    let fmt = supported.sample_format();
    let stream_config: StreamConfig = supported.into();
    let pipe = Arc::new(Mutex::new(SourcePipe::new(src, rate, Arc::clone(queue))));
    let err_state = Arc::clone(state);
    let err_health = Arc::clone(health);
    let err_fn = move |e: cpal::Error| {
        if is_nonfatal(e.kind()) {
            note_glitch(&err_state);
            match e.kind() {
                cpal::ErrorKind::DeviceChanged => err_health.flag_device_changed(),
                cpal::ErrorKind::Xrun => err_health.flag_xrun(),
                _ => {}
            }
        } else {
            set_failed(&err_state, &clock, format!("{} stream error: {e}", src.as_str()));
        }
    };
    let timeout = Some(Duration::from_secs(2));
    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let p = Arc::clone(&pipe);
            let st = Arc::clone(state);
            let h = Arc::clone(health);
            device.build_input_stream(
                stream_config.clone(),
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let now = clock.now_ms();
                    let conv = $conv;
                    let v: Vec<f32> = data.iter().map(conv).collect();
                    if let Ok(mut g) = p.try_lock() {
                        g.feed_interleaved(&v, channels, now);
                        if !v.is_empty() {
                            let duration = v.len() as u64 * 1000 / (channels as u64 * rate as u64);
                            h.on_callback(now, now.saturating_sub(duration), has_energy(&v));
                        }
                        if let Some(c) = g.take_mic_block_change() {
                            set_mic_block(&st, c);
                        }
                    }
                },
                err_fn,
                timeout,
            )
        }};
    }
    let stream = match fmt {
        SampleFormat::F32 => {
            let p = Arc::clone(&pipe);
            let st = Arc::clone(state);
            let h = Arc::clone(health);
            device.build_input_stream(
                stream_config.clone(),
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    let now = clock.now_ms();
                    if let Ok(mut g) = p.try_lock() {
                        g.feed_interleaved(data, channels, now);
                        if !data.is_empty() {
                            let duration = data.len() as u64 * 1000 / (channels as u64 * rate as u64);
                            h.on_callback(now, now.saturating_sub(duration), has_energy(data));
                        }
                        if let Some(c) = g.take_mic_block_change() {
                            set_mic_block(&st, c);
                        }
                    }
                },
                err_fn,
                timeout,
            )
        }
        SampleFormat::I16 => build!(i16, |&s: &i16| s as f32 / 32768.0),
        SampleFormat::I32 => build!(i32, |&s: &i32| (s as f64 / 2_147_483_648.0) as f32),
        SampleFormat::U16 => build!(u16, |&s: &u16| (s as f32 - 32768.0) / 32768.0),
        other => return Err(format!("Unsupported sample format: {other:?}")),
    }
    .map_err(|e| mic_err(src, format!("Failed building capture stream: {e}")))?;
    stream.play().map_err(|e| mic_err(src, format!("Failed starting capture stream: {e}")))?;
    Ok(Opened { stream, pipe })
}

const REOPEN_RETRY_MS: u64 = 2_000;

fn run_capture(
    src: SourceId,
    device_name: Option<String>,
    clock: SessionClock,
    queue: Arc<BoundedAudioQueue>,
    state: StateSlot,
    start_tx: mpsc::Sender<Result<(), String>>,
    stop_rx: mpsc::Receiver<()>,
) {
    let mut health = Arc::new(CaptureHealth::new(clock.now_ms()));
    if let Ok(mut s) = state.lock() {
        *s = SourceState::Running;
    }
    let first = match open_stream(src, &device_name, clock, &queue, &state, &health) {
        Ok(o) => o,
        Err(e) => {
            let _ = start_tx.send(Err(e));
            return;
        }
    };
    let _ = start_tx.send(Ok(()));

    let loopback = src == SourceId::Others;
    let mut cur = Some(first);
    let mut watch = StallWatch::default();
    let mut retry_at = 0u64;
    loop {
        match stop_rx.recv_timeout(Duration::from_millis(500)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => break,
        }
        let now = clock.now_ms();
        let reopen = if cur.is_some() {
            watch.confirm_capture(&health, &queue, &state);
            match watch.check(now, &health, loopback) {
                StallAction::None => None,
                StallAction::LogStall => {
                    stall_log(src, now, now.saturating_sub(health.last_cb_ms.load(Ordering::Acquire)), false, false);
                    None
                }
                StallAction::Reopen { stalled_ms, device_changed } => {
                    stall_log(src, now, stalled_ms, device_changed, true);
                    if watch.outage_start.is_none() {
                        note_glitch(&state);
                    }
                    watch.begin_recovery(now.saturating_sub(stalled_ms));
                    if let Some(old) = cur.take() {
                        drop(old.stream);
                        if let Ok(mut g) = old.pipe.lock() {
                            g.flush();
                        }
                    }
                    Some(())
                }
            }
        } else if now >= retry_at {
            Some(())
        } else {
            None
        };
        if reopen.is_some() {
            // The new callback can run during play(). Give it fresh health before opening.
            health = Arc::new(CaptureHealth::new(clock.now_ms()));
            match open_stream(src, &device_name, clock, &queue, &state, &health) {
                Ok(o) => cur = Some(o),
                Err(e) => {
                    crate::hotkey_hook::debug_log(|| format!("{} reopen failed: {e}", src.as_str()));
                    retry_at = clock.now_ms() + REOPEN_RETRY_MS;
                }
            }
        }
    }
    if let Some(o) = cur {
        drop(o.stream);
        if let Ok(mut g) = o.pipe.lock() {
            g.flush();
        }
        watch.confirm_capture(&health, &queue, &state);
    }
    watch.finish_outage(clock.now_ms(), &queue);
}

fn stall_log(src: SourceId, now_ms: u64, stalled_ms: u64, device_changed: bool, reopening: bool) {
    let msg = format!(
        "conversation: {} stream stall {stalled_ms} ms at {now_ms} ms ({}); {}",
        src.as_str(),
        if device_changed { "playback device changed" } else { "callback stopped after audible audio" },
        if reopening { "reopening" } else { "no action for microphone" }
    );
    eprintln!("LocalDictate: {msg}");
    crate::hotkey_hook::debug_log(|| msg.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe(rate: u32) -> (SourcePipe, Arc<BoundedAudioQueue>) {
        let q = Arc::new(BoundedAudioQueue::new(1000));
        (SourcePipe::new(SourceId::Others, rate, Arc::clone(&q)), q)
    }

    #[test]
    fn stereo_48k_becomes_exact_1600_sample_blocks() {
        let (mut p, q) = pipe(48_000);
        // 1 s of 48 kHz stereo, delivered in 10 ms callbacks (480 frames).
        let mut wall = 0u64;
        for _ in 0..100 {
            let data = vec![0.1f32; 480 * 2];
            wall += 10;
            p.feed_interleaved(&data, 2, wall);
        }
        let mut n = 0;
        let mut expect_ms = 0u64;
        while let Some(b) = q.pop() {
            assert_eq!(b.samples.len(), BLOCK_SAMPLES);
            assert_eq!(b.session_ms, expect_ms);
            assert_eq!(b.src, SourceId::Others);
            expect_ms += 100;
            n += 1;
        }
        assert!((9..=10).contains(&n), "got {n} blocks");
    }

    #[test]
    fn sixty_seconds_of_10ms_callbacks_is_exactly_600_blocks() {
        // Regression: first callback arrives 300 ms after session start (device open
        // latency). Used to emit one 160-sample block per callback (~10x blocks).
        let (mut p, q) = pipe(48_000);
        let mut wall = 300u64;
        for _ in 0..6000 {
            wall += 10;
            p.feed_interleaved(&vec![0.1f32; 480 * 2], 2, wall);
        }
        p.flush();
        let blocks: Vec<AudioBlock> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(blocks.len(), 600, "got {}", blocks.len());
        assert!(blocks.iter().all(|b| b.samples.len() == BLOCK_SAMPLES));
        assert_eq!(blocks[0].session_ms, 300);
        for w in blocks.windows(2) {
            assert_eq!(w[1].session_ms, w[0].session_ms + 100);
        }
    }

    #[test]
    fn large_callback_does_not_trigger_false_resync() {
        let (mut p, q) = pipe(16_000);
        // One 800 ms callback = 8 blocks, wall at its end.
        p.feed_mono(&vec![0.0; 12_800], 800);
        let stamps: Vec<u64> = std::iter::from_fn(|| q.pop()).map(|b| b.session_ms).collect();
        assert_eq!(stamps, vec![0, 100, 200, 300, 400, 500, 600, 700]);
    }

    #[test]
    fn five_second_callback_pause_jumps_next_stamp() {
        let (mut p, q) = pipe(16_000);
        for i in 0..10u64 {
            p.feed_mono(&vec![0.0; 1600], (i + 1) * 100);
        }
        p.feed_mono(&vec![0.0; 1600], 6100);
        let stamps: Vec<u64> = std::iter::from_fn(|| q.pop()).map(|b| b.session_ms).collect();
        assert_eq!(stamps.len(), 11);
        assert_eq!(stamps[9], 900);
        assert_eq!(stamps[10], 6000);
    }

    #[test]
    fn trailing_partial_block_flushes_on_stop() {
        let (mut p, q) = pipe(16_000);
        p.feed_mono(&vec![0.0; 2000], 125);
        assert_eq!(q.depth_blocks(), 1);
        p.flush();
        assert_eq!(q.depth_blocks(), 2);
        q.pop();
        assert_eq!(q.pop().unwrap().samples.len(), 400);
    }

    #[test]
    fn loopback_exact_zeros_never_flag_mic_block() {
        let (mut p, _q) = pipe(48_000); // Others
        for i in 0..1000u64 {
            p.feed_interleaved(&vec![0.0f32; 480 * 2], 2, (i + 1) * 10);
        }
        assert_eq!(p.take_mic_block_change(), None);
    }

    #[test]
    fn mic_exact_zeros_flag_then_clear_via_state_slot() {
        let q = Arc::new(BoundedAudioQueue::new(1000));
        let mut p = SourcePipe::new(SourceId::Me, 48_000, q);
        let slot: StateSlot = Arc::new(Mutex::new(SourceState::Running));
        for i in 0..320u64 {
            p.feed_interleaved(&vec![0.0f32; 480], 1, (i + 1) * 10);
            if let Some(c) = p.take_mic_block_change() {
                set_mic_block(&slot, c);
            }
        }
        assert_eq!(*slot.lock().unwrap(), SourceState::MicBlockSuspected);
        let mut d = vec![0.0f32; 480];
        d[7] = 0.001;
        p.feed_interleaved(&d, 1, 3300);
        set_mic_block(&slot, p.take_mic_block_change().unwrap());
        assert_eq!(*slot.lock().unwrap(), SourceState::Running);
    }

    #[test]
    fn mic_block_never_overrides_failed() {
        let slot: StateSlot = Arc::new(Mutex::new(SourceState::Failed { reason: "x".into(), at_ms: 1 }));
        set_mic_block(&slot, true);
        assert!(matches!(*slot.lock().unwrap(), SourceState::Failed { .. }));
    }

    #[test]
    fn xrun_is_a_glitch_not_a_failure() {
        let slot: StateSlot = Arc::new(Mutex::new(SourceState::Running));
        assert!(is_nonfatal(cpal::ErrorKind::Xrun));
        assert!(!is_nonfatal(cpal::ErrorKind::DeviceNotAvailable));
        note_glitch(&slot);
        note_glitch(&slot);
        assert_eq!(*slot.lock().unwrap(), SourceState::Degraded { glitches: 2 });
        set_failed(&slot, &SessionClock::start(), "gone".into());
        note_glitch(&slot);
        assert!(matches!(*slot.lock().unwrap(), SourceState::Failed { .. }));
    }

    #[test]
    fn zero_rms_silence_is_not_a_failure() {
        // Silence is just samples; only err_fn sets Failed.
        let (mut p, q) = pipe(16_000);
        p.feed_mono(&vec![0.0; 16_000], 1000);
        assert_eq!(q.depth_blocks(), 10);
    }

    fn health(last_cb: u64, energy: bool) -> CaptureHealth {
        let h = CaptureHealth::default();
        h.on_callback(last_cb, last_cb, energy);
        h
    }

    #[test]
    fn loopback_dead_after_audible_audio_is_reopened() {
        // Regression: others went quiet at ~281 s (state degraded, no gaps, no reopen).
        let mut w = StallWatch::default();
        let h = health(280_900, true);
        assert_eq!(w.check(290_000, &h, true), StallAction::None);
        assert_eq!(
            w.check(296_000, &h, true),
            StallAction::Reopen { stalled_ms: 15_100, device_changed: false }
        );
    }

    #[test]
    fn xrun_after_audible_loopback_reopens_and_accounts_for_outage_until_audio_resumes() {
        let mut watch = StallWatch::default();
        let old = CaptureHealth::default();
        let state = Arc::new(Mutex::new(SourceState::Running));
        let queue = BoundedAudioQueue::new(1);
        old.on_callback(280_900, 280_890, has_energy(&[0.01; 160]));
        note_glitch(&state);
        old.flag_xrun();
        old.on_callback(280_910, 280_900, has_energy(&[0.0; 160]));
        assert_eq!(watch.check(295_910, &old, true), StallAction::None);
        let StallAction::Reopen { stalled_ms, device_changed: false } = watch.check(296_000, &old, true)
        else { panic!("a zero block after an xrun must not hide the stall") };
        watch.begin_recovery(296_000 - stalled_ms);
        let retry = CaptureHealth::new(298_000);
        watch.confirm_capture(&retry, &queue, &state);
        assert!(queue.stats().stalls.is_empty(), "no audio has resumed yet");
        assert!(matches!(*state.lock().unwrap(), SourceState::Degraded { .. }));
        retry.on_callback(298_110, 298_100, true);
        watch.confirm_capture(&retry, &queue, &state);
        watch.confirm_capture(&retry, &queue, &state);
        assert_eq!(queue.stats().stalls, [(280_910, 17_190)]);
        assert_eq!(*state.lock().unwrap(), SourceState::Running);
    }

    #[test]
    fn loopback_silence_is_not_a_stall() {
        let mut w = StallWatch::default();
        let h = health(10_000, false);
        assert_eq!(w.check(300_000, &h, true), StallAction::None);
    }

    #[test]
    fn device_change_reopens_loopback_immediately_once() {
        let mut w = StallWatch::default();
        let h = health(50_000, true);
        h.flag_device_changed();
        assert!(matches!(w.check(50_200, &h, true), StallAction::Reopen { device_changed: true, .. }));
        assert_eq!(w.check(50_700, &h, true), StallAction::None);
    }

    #[test]
    fn reopen_resets_the_watch() {
        let mut w = StallWatch::default();
        let h = health(0, true);
        assert!(matches!(w.check(20_000, &h, true), StallAction::Reopen { .. }));
        let h = CaptureHealth::new(20_000);
        assert_eq!(w.check(30_000, &h, true), StallAction::None);
    }

    #[test]
    fn mic_stall_is_logged_once_and_never_reopened() {
        let mut w = StallWatch::default();
        let h = health(1_000, true);
        h.flag_device_changed();
        assert_eq!(w.check(20_000, &h, false), StallAction::LogStall);
        assert_eq!(w.check(21_000, &h, false), StallAction::None);
        h.on_callback(22_000, 22_000, true);
        assert_eq!(w.check(22_500, &h, false), StallAction::None);
        assert_eq!(w.check(40_000, &h, false), StallAction::LogStall);
    }

    #[test]
    fn energy_detector_and_degraded_clear() {
        assert!(!has_energy(&[0.0; 64]));
        assert!(has_energy(&[0.0, 0.01]));
        let slot: StateSlot = Arc::new(Mutex::new(SourceState::Degraded { glitches: 3 }));
        clear_degraded(&slot);
        assert_eq!(*slot.lock().unwrap(), SourceState::Running);
        *slot.lock().unwrap() = SourceState::Failed { reason: "x".into(), at_ms: 1 };
        clear_degraded(&slot);
        assert!(matches!(*slot.lock().unwrap(), SourceState::Failed { .. }));
    }

    /// Manual: `cargo test --offline --locked manual_dual_capture_60s -- --ignored --nocapture`
    /// Plays a quiet 440 Hz tone on the default output for the duration so loopback has signal.
    #[test]
    #[ignore]
    fn manual_dual_capture_60s() {
        use crate::conversation::controller::ConversationController;
        use std::sync::atomic::AtomicBool;
        let flag = Arc::new(AtomicBool::new(false));
        let c = ConversationController::new(Arc::new(CpalProvider), Arc::clone(&flag));
        let host = cpal::default_host();
        let dev = host.default_output_device().expect("no output device");
        let cfg = dev.default_output_config().unwrap();
        let (rate, ch) = (cfg.sample_rate() as f32, cfg.channels() as usize);
        let sc: StreamConfig = cfg.into();
        let mut t = 0f32;
        let out = dev
            .build_output_stream(
                sc,
                move |d: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    for f in d.chunks_mut(ch) {
                        let v = (t * 440.0 * std::f32::consts::TAU / rate).sin() * 0.03;
                        t += 1.0;
                        for x in f {
                            *x = v;
                        }
                    }
                },
                |e| eprintln!("out err {e}"),
                None,
            )
            .unwrap();
        out.play().unwrap();
        c.start(CaptureConfig::default()).expect("start");
        let secs: u64 = std::env::var("CONV_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        for i in 0..secs {
            std::thread::sleep(Duration::from_secs(1));
            // Drain like a consumer would, so only real overflow counts as a drop.
            for src in [SourceId::Me, SourceId::Others] {
                if let Some(q) = c.queue(src) {
                    while q.pop().is_some() {}
                }
            }
            if i % 10 == 9 {
                println!("t={}s states={:?}", i + 1, c.source_states());
            }
        }
        let st = c.stop();
        drop(out);
        println!("duration_ms={}", st.duration_ms);
        for s in &st.sources {
            println!(
                "{:?} state={:?} pushed={} popped={} dropped_blocks={} dropped_ms={} depth={}",
                s.src, s.state, s.queue.pushed_blocks, s.queue.popped_blocks,
                s.queue.dropped_blocks, s.queue.dropped_ms, s.depth_blocks
            );
        }
        assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
    }
}
