use std::fs;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Condvar, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};

const LEVEL_RING_LEN: usize = 64;

pub fn bytes_per_frame(channels: u16, sample_width: u16) -> Result<usize, String> {
    if channels == 0 || sample_width == 0 {
        return Err("Channels and sample width must be positive integers.".to_string());
    }
    Ok(channels as usize * sample_width as usize)
}

pub fn frame_count(byte_count: usize, channels: u16, sample_width: u16) -> Result<usize, String> {
    let bpf = bytes_per_frame(channels, sample_width)?;
    Ok(byte_count / bpf)
}

pub fn buffer_duration(
    byte_count: usize,
    sample_rate: u32,
    channels: u16,
    sample_width: u16,
) -> Result<f64, String> {
    if sample_rate == 0 {
        return Err("sample_rate must be > 0".to_string());
    }
    let bpf = bytes_per_frame(channels, sample_width)?;
    Ok(byte_count as f64 / (sample_rate as f64 * bpf as f64))
}

pub fn exceeds_byte_limit(byte_count: usize, max_bytes: usize) -> bool {
    byte_count > max_bytes
}

pub fn max_buffer_bytes(
    sample_rate: u32,
    channels: u16,
    sample_width: u16,
    max_seconds: f64,
) -> Result<usize, String> {
    if sample_rate == 0
        || channels == 0
        || sample_width == 0
        || max_seconds <= 0.0
        || !max_seconds.is_finite()
    {
        return Err("sample_rate, channels, sample_width, and max_seconds must be > 0".to_string());
    }
    let bytes = sample_rate as f64 * channels as f64 * sample_width as f64 * max_seconds;
    Ok(bytes as usize)
}

pub fn is_valid_device(device_index: u32, device_count: usize) -> bool {
    (device_index as usize) < device_count
}

pub fn pcm16_to_float32(pcm_bytes: &[u8]) -> Result<Vec<f32>, String> {
    if !pcm_bytes.len().is_multiple_of(2) {
        return Err("PCM16 byte length must be even".to_string());
    }
    let (pairs, _) = pcm_bytes.as_chunks::<2>();
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let sample = i16::from_le_bytes(*pair);
        out.push((sample as f32 / 32768.0).clamp(-1.0, 1.0));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub index: u32,
    pub name: String,
    pub channels: u16,
}

pub(crate) fn cpal_device_name(device: &cpal::Device, fallback_index: usize) -> String {
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string());
    let trimmed = name.trim();
    if trimmed.is_empty() {
        format!("Input Device {fallback_index}")
    } else {
        trimmed.to_string()
    }
}

pub fn list_input_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    let Ok(iter) = host.input_devices() else {
        return Vec::new();
    };
    iter.enumerate()
        .map(|(idx, dev)| {
            let name = cpal_device_name(&dev, idx);
            let channels = dev
                .default_input_config()
                .map(|cfg| cfg.channels())
                .unwrap_or(1);
            AudioDevice {
                index: idx as u32,
                name,
                channels,
            }
        })
        .collect()
}

fn join_with_timeout(handle: JoinHandle<()>, max_wait: Duration) {
    if handle.thread().id() == thread::current().id() {
        return;
    }
    let deadline = std::time::Instant::now() + max_wait;
    while !handle.is_finished() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

pub(crate) fn candidate_input_devices(
    host: &cpal::Host,
    device_name: &str,
    device_index: u32,
) -> Result<Vec<cpal::Device>, String> {
    let devices: Vec<cpal::Device> = host
        .input_devices()
        .map_err(|e| format!("Failed enumerating WASAPI input devices: {e}"))?
        .collect();

    let requested_name = device_name.trim();
    if devices.is_empty() {
        if requested_name.is_empty() && device_index == 0 {
            if let Some(default_dev) = host.default_input_device() {
                return Ok(vec![default_dev]);
            }
        }
        return Err("No Windows audio input devices available".to_string());
    }

    if requested_name.is_empty() && device_index == 0 {
        let default_id = host.default_input_device().and_then(|d| d.id().ok());
        let mut ordered = Vec::with_capacity(devices.len());
        if let Some(ref target_id) = default_id {
            for dev in &devices {
                if dev.id().ok().as_ref() == Some(target_id) {
                    ordered.push(dev.clone());
                }
            }
            for dev in devices {
                if dev.id().ok().as_ref() != Some(target_id) {
                    ordered.push(dev);
                }
            }
            return Ok(ordered);
        }
        return Ok(devices);
    }

    if !requested_name.is_empty() {
        if let Some((_, dev)) = devices
            .iter()
            .enumerate()
            .find(|(i, d)| cpal_device_name(d, *i) == requested_name)
        {
            return Ok(vec![dev.clone()]);
        }
        let lower = requested_name.to_ascii_lowercase();
        if let Some((_, dev)) = devices
            .iter()
            .enumerate()
            .find(|(i, d)| cpal_device_name(d, *i).to_ascii_lowercase() == lower)
        {
            return Ok(vec![dev.clone()]);
        }
        if let Some((_, dev)) = devices
            .iter()
            .enumerate()
            .find(|(i, d)| cpal_device_name(d, *i).to_ascii_lowercase().contains(&lower))
        {
            return Ok(vec![dev.clone()]);
        }
        return Err(format!("Audio input device not found: {requested_name:?}"));
    }

    if !is_valid_device(device_index, devices.len()) {
        return Err(format!(
            "Invalid audio device_index {device_index} (count={})",
            devices.len()
        ));
    }
    Ok(vec![devices.into_iter().nth(device_index as usize).unwrap()])
}

pub fn read_pcm_wav(
    path: &Path,
    expected_rate: u32,
    expected_channels: u16,
    expected_sample_width: u16,
) -> Result<Vec<u8>, String> {
    let data = fs::read(path).map_err(|e| format!("Failed reading WAV {}: {e}", path.display()))?;
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(format!("Not a RIFF/WAVE file: {}", path.display()));
    }
    let mut offset = 12usize;
    let mut fmt_found = false;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut pcm: Option<Vec<u8>> = None;

    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(size).min(data.len());
        if id == b"fmt " && payload_end - payload_start >= 16 {
            let fmt = &data[payload_start..payload_end];
            audio_format = u16::from_le_bytes([fmt[0], fmt[1]]);
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);
            fmt_found = true;
        } else if id == b"data" {
            pcm = Some(data[payload_start..payload_end].to_vec());
        }
        offset = payload_start.saturating_add(size).saturating_add(size & 1);
    }

    if !fmt_found {
        return Err("Missing fmt chunk in WAV file".to_string());
    }
    if audio_format != 1 {
        return Err(format!(
            "Unsupported WAV format tag: {audio_format} (expected PCM 1)"
        ));
    }
    if channels != expected_channels {
        return Err(format!(
            "Expected {expected_channels} channel(s), got {channels}"
        ));
    }
    let samp_width = bits_per_sample / 8;
    if samp_width != expected_sample_width {
        return Err(format!(
            "Expected {expected_sample_width}-byte samples, got {samp_width}"
        ));
    }
    if sample_rate != expected_rate {
        return Err(format!(
            "Expected {expected_rate} Hz sample rate, got {sample_rate}"
        ));
    }
    pcm.ok_or_else(|| "Missing data chunk in WAV file".to_string())
}

pub type ChunkCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;
pub type LevelCallback = Arc<dyn Fn(f32) + Send + Sync>;

pub fn compute_smoothed_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    let rms = (sum_sq / samples.len() as f32).sqrt();
    (rms * 4.5_f32).clamp(0.0, 1.0).powf(0.65)
}

pub fn downmix_to_mono_f32<T, F>(samples: &[T], channels: usize, to_f32: F) -> Vec<f32>
where
    F: Fn(&T) -> f32,
{
    if channels <= 1 {
        return samples.iter().map(to_f32).collect();
    }
    let mut mono = Vec::with_capacity(samples.len() / channels);
    let denom = channels as f32;
    for frame in samples.chunks_exact(channels) {
        let mut acc = 0.0f32;
        for s in frame {
            acc += to_f32(s);
        }
        mono.push((acc / denom).clamp(-1.0, 1.0));
    }
    mono
}

pub struct LinearResampler {
    src_rate: u32,
    dst_rate: u32,
    step: f64,
    pos: f64,
    tail: Vec<f32>,
}

impl LinearResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let src = src_rate.max(1);
        let dst = dst_rate.max(1);
        Self {
            src_rate: src,
            dst_rate: dst,
            step: src as f64 / dst as f64,
            pos: 0.0,
            tail: Vec::new(),
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.src_rate == self.dst_rate {
            out.extend_from_slice(input);
            return;
        }

        let mut buf = Vec::with_capacity(self.tail.len() + input.len());
        buf.extend_from_slice(&self.tail);
        buf.extend_from_slice(input);

        while self.pos + 1.0 < buf.len() as f64 {
            let idx = self.pos.floor() as usize;
            let frac = (self.pos - idx as f64) as f32;
            let s = buf[idx] + (buf[idx + 1] - buf[idx]) * frac;
            out.push(s.clamp(-1.0, 1.0));
            self.pos += self.step;
        }

        let keep_from = (self.pos.floor() as usize).min(buf.len());
        self.tail.clear();
        self.tail.extend_from_slice(&buf[keep_from..]);
        self.pos -= keep_from as f64;
    }

    pub fn flush(&mut self, out: &mut Vec<f32>) {
        if self.src_rate != self.dst_rate && !self.tail.is_empty() {
            while (self.pos.floor() as usize) < self.tail.len() {
                let idx = self.pos.floor() as usize;
                let s0 = self.tail[idx];
                let s1 = self.tail.get(idx + 1).copied().unwrap_or(s0);
                let frac = (self.pos - idx as f64) as f32;
                out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
                self.pos += self.step;
            }
        }
        self.tail.clear();
        self.pos = 0.0;
    }
}

struct RecorderShared {
    chunks: Vec<Vec<u8>>,
    total_bytes: usize,
    error: Option<String>,
    on_chunk: Option<ChunkCallback>,
    on_level: Option<LevelCallback>,
    levels: Vec<f32>,
    /// Mic returning bit-exact digital silence (Kaspersky / Windows privacy block).
    mic_block_suspected: bool,
}

struct CaptureSink {
    target_rate: u32,
    target_channels: u16,
    sample_width: u16,
    chunk_bytes: usize,
    max_bytes: usize,
    resampler: LinearResampler,
    silence_guard: crate::mic_guard::DigitalSilenceGuard,
    pending_pcm: Vec<u8>,
    resampled_scratch: Vec<f32>,
    stop_flag: Arc<AtomicBool>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    shared: Arc<Mutex<RecorderShared>>,
}

impl CaptureSink {
    fn encode_samples_into_pending(&mut self, samples: &[f32]) {
        let ch = self.target_channels.max(1) as usize;
        match self.sample_width {
            1 => {
                for &s in samples {
                    let u = ((s.clamp(-1.0, 1.0) * 127.0) + 128.0).round() as u8;
                    for _ in 0..ch {
                        self.pending_pcm.push(u);
                    }
                }
            }
            4 => {
                for &s in samples {
                    let bytes = s.clamp(-1.0, 1.0).to_le_bytes();
                    for _ in 0..ch {
                        self.pending_pcm.extend_from_slice(&bytes);
                    }
                }
            }
            _ => {
                for &s in samples {
                    let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    let bytes = v.to_le_bytes();
                    for _ in 0..ch {
                        self.pending_pcm.extend_from_slice(&bytes);
                    }
                }
            }
        }
    }

    fn process_mono(&mut self, mono: &[f32]) {
        if self.stop_flag.load(Ordering::SeqCst) || mono.is_empty() {
            return;
        }
        if let Some(changed) = self.silence_guard.update(mono, 1) {
            if let Ok(mut sh) = self.shared.lock() {
                sh.mic_block_suspected = changed;
            }
            if changed {
                eprintln!("[mic] {}", crate::mic_guard::MIC_BLOCK_MESSAGE);
            }
        }
        self.resampled_scratch.clear();
        self.resampler.process(mono, &mut self.resampled_scratch);

        let level = if !self.resampled_scratch.is_empty() {
            compute_smoothed_level(&self.resampled_scratch)
        } else {
            compute_smoothed_level(mono)
        };

        let samples = std::mem::take(&mut self.resampled_scratch);
        self.encode_samples_into_pending(&samples);
        self.resampled_scratch = samples;

        let mut emitted: Vec<Vec<u8>> = Vec::new();
        let (cb_chunk, cb_level, reached_limit) = {
            let Ok(mut sh) = self.shared.lock() else {
                return;
            };
            if !sh.levels.is_empty() {
                sh.levels.rotate_left(1);
                let last = sh.levels.len() - 1;
                sh.levels[last] = level;
            }
            while self.pending_pcm.len() >= self.chunk_bytes {
                let remaining = self.max_bytes.saturating_sub(sh.total_bytes);
                if remaining == 0 {
                    self.pending_pcm.clear();
                    break;
                }
                let take = self.chunk_bytes.min(remaining);
                let chunk: Vec<u8> = self.pending_pcm.drain(..self.chunk_bytes).take(take).collect();
                sh.total_bytes += chunk.len();
                sh.chunks.push(chunk.clone());
                emitted.push(chunk);
            }
            let full = sh.total_bytes >= self.max_bytes;
            (sh.on_chunk.clone(), sh.on_level.clone(), full)
        };

        if let Some(cb) = cb_chunk {
            for chunk in &emitted {
                cb(chunk);
            }
        }
        if let Some(cb) = cb_level {
            cb(level);
        }

        if reached_limit {
            self.stop_flag.store(true, Ordering::SeqCst);
            signal_stop(&self.stop_signal);
        }
        let _ = self.target_rate;
    }

    fn flush_remaining(&mut self) {
        self.resampled_scratch.clear();
        self.resampler.flush(&mut self.resampled_scratch);
        if !self.resampled_scratch.is_empty() {
            let samples = std::mem::take(&mut self.resampled_scratch);
            self.encode_samples_into_pending(&samples);
            self.resampled_scratch = samples;
        }
        if self.pending_pcm.is_empty() {
            return;
        }
        let Ok(mut sh) = self.shared.lock() else {
            return;
        };
        let remaining = self.max_bytes.saturating_sub(sh.total_bytes);
        let take = self.pending_pcm.len().min(remaining);
        if take > 0 {
            let tail_chunk = self.pending_pcm[..take].to_vec();
            sh.total_bytes += take;
            sh.chunks.push(tail_chunk);
        }
        self.pending_pcm.clear();
    }
}

fn signal_stop(pair: &(Mutex<bool>, Condvar)) {
    let (lock, cvar) = pair;
    if let Ok(mut done) = lock.lock() {
        *done = true;
        cvar.notify_all();
    }
}

fn wait_for_stop(pair: &(Mutex<bool>, Condvar), stop_flag: &AtomicBool) {
    let (lock, cvar) = pair;
    if let Ok(mut done) = lock.lock() {
        while !*done && !stop_flag.load(Ordering::SeqCst) {
            let (guard, _) = cvar
                .wait_timeout(done, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
        }
    }
}

fn set_err(shared: &Arc<Mutex<RecorderShared>>, msg: String) {
    if let Ok(mut sh) = shared.lock() {
        if sh.error.is_none() {
            sh.error = Some(msg);
        }
    }
}

enum CandidateStartup {
    Started,
    Failed {
        err: String,
        total_candidates: usize,
    },
    NoMoreCandidates,
}

const CANDIDATE_STARTUP_TIMEOUT: Duration = Duration::from_millis(2500);

type StopControl = (Arc<AtomicBool>, Arc<(Mutex<bool>, Condvar)>);

pub struct WindowsMicRecorder {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_width: u16,
    pub device_index: u32,
    pub device_name: String,
    pub chunk_ms: u32,
    max_bytes: usize,
    active_stop: Mutex<StopControl>,
    shared: Arc<Mutex<RecorderShared>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl WindowsMicRecorder {
    pub fn new(
        sample_rate: u32,
        channels: u16,
        sample_width: u16,
        device_index: u32,
        max_seconds: f64,
        chunk_ms: u32,
    ) -> Result<Self, String> {
        Self::with_device_name(
            sample_rate,
            channels,
            sample_width,
            device_index,
            max_seconds,
            chunk_ms,
            String::new(),
        )
    }

    pub fn with_device_name(
        sample_rate: u32,
        channels: u16,
        sample_width: u16,
        device_index: u32,
        max_seconds: f64,
        chunk_ms: u32,
        device_name: String,
    ) -> Result<Self, String> {
        let max_bytes = max_buffer_bytes(sample_rate, channels, sample_width, max_seconds)?;
        Ok(Self {
            sample_rate,
            channels,
            sample_width,
            device_index,
            device_name,
            chunk_ms: chunk_ms.max(10),
            max_bytes,
            active_stop: Mutex::new((
                Arc::new(AtomicBool::new(false)),
                Arc::new((Mutex::new(false), Condvar::new())),
            )),
            shared: Arc::new(Mutex::new(RecorderShared {
                chunks: Vec::new(),
                total_bytes: 0,
                error: None,
                on_chunk: None,
                on_level: None,
                levels: vec![0.0; LEVEL_RING_LEN],
                mic_block_suspected: false,
            })),
            thread: Mutex::new(None),
        })
    }

    pub fn set_chunk_callback(&self, cb: Option<ChunkCallback>) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.on_chunk = cb;
        }
    }

    pub fn set_level_callback(&self, cb: Option<LevelCallback>) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.on_level = cb;
        }
    }

    pub fn latest_levels(&self) -> Vec<f32> {
        self.shared
            .lock()
            .map(|sh| sh.levels.clone())
            .unwrap_or_else(|_| vec![0.0; LEVEL_RING_LEN])
    }

    pub fn start(&self) -> Result<(), String> {
        let mut handle_guard = self
            .thread
            .lock()
            .map_err(|_| "Recorder lock poisoned".to_string())?;
        if let Some(ref handle) = *handle_guard {
            if !handle.is_finished() {
                return Ok(());
            }
        }

        let allow_fallback = self.device_name.trim().is_empty() && self.device_index == 0;
        let max_attempts = if allow_fallback { 8usize } else { 1usize };
        let mut last_err: Option<String> = None;

        for ordinal in 0..max_attempts {
            {
                let mut sh = self
                    .shared
                    .lock()
                    .map_err(|_| "Shared lock poisoned".to_string())?;
                sh.chunks.clear();
                sh.total_bytes = 0;
                sh.error = None;
                sh.levels.fill(0.0);
            }

            let attempt_stop = Arc::new(AtomicBool::new(false));
            let attempt_signal = Arc::new((Mutex::new(false), Condvar::new()));
            if let Ok(mut stop_guard) = self.active_stop.lock() {
                *stop_guard = (Arc::clone(&attempt_stop), Arc::clone(&attempt_signal));
            }

            let sr = self.sample_rate;
            let ch = self.channels;
            let sw = self.sample_width;
            let dev_idx = self.device_index;
            let dev_name = self.device_name.clone();
            let chunk_ms = self.chunk_ms;
            let max_bytes = self.max_bytes;
            let stop_flag = Arc::clone(&attempt_stop);
            let stop_signal = Arc::clone(&attempt_signal);
            let shared = Arc::clone(&self.shared);
            let (startup_tx, startup_rx) = mpsc::channel::<CandidateStartup>();

            let join_handle = thread::Builder::new()
                .name(format!("localdictate-mic-{ordinal}"))
                .spawn(move || {
                    record_loop_cpal(
                        sr,
                        ch,
                        sw,
                        dev_idx,
                        dev_name,
                        ordinal,
                        chunk_ms,
                        max_bytes,
                        stop_flag,
                        stop_signal,
                        shared,
                        startup_tx,
                    );
                })
                .map_err(|e| format!("Failed spawning mic thread: {e}"))?;

            match startup_rx.recv_timeout(CANDIDATE_STARTUP_TIMEOUT) {
                Ok(CandidateStartup::Started) => {
                    *handle_guard = Some(join_handle);
                    return Ok(());
                }
                Ok(CandidateStartup::NoMoreCandidates) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    join_with_timeout(join_handle, Duration::from_millis(300));
                    break;
                }
                Ok(CandidateStartup::Failed {
                    err,
                    total_candidates,
                }) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    join_with_timeout(join_handle, Duration::from_millis(300));
                    last_err = Some(err);
                    if !allow_fallback || ordinal + 1 >= total_candidates {
                        break;
                    }
                }
                Err(_) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    drop(join_handle);
                    last_err = Some(crate::mic_guard::classify_mic_open_error("Timed out starting WASAPI input stream"));
                    if !allow_fallback {
                        break;
                    }
                }
            }
        }

        if let Ok(mut sh) = self.shared.lock() {
            sh.error = last_err.clone();
        }
        Err(last_err.unwrap_or_else(|| "No working Windows audio input devices found".to_string()))
    }

    /// True while the mic stream is returning only bit-exact digital silence.
    pub fn mic_block_suspected(&self) -> bool {
        self.shared.lock().map(|s| s.mic_block_suspected).unwrap_or(false)
    }

    pub fn stop(&self) -> Result<Vec<u8>, String> {
        if let Ok(stop_guard) = self.active_stop.lock() {
            stop_guard.0.store(true, Ordering::SeqCst);
            signal_stop(&stop_guard.1);
        }
        let handle = {
            let mut guard = self
                .thread
                .lock()
                .map_err(|_| "Recorder lock poisoned".to_string())?;
            guard.take()
        };
        if let Some(h) = handle {
            join_with_timeout(h, Duration::from_millis(1500));
        }

        let sh = self
            .shared
            .lock()
            .map_err(|_| "Shared lock poisoned".to_string())?;
        // A mid-recording device dropout (e.g. Bluetooth disconnect) must not discard
        // audio already captured. Only fail when nothing was recorded.
        if let Some(ref err) = sh.error {
            if sh.total_bytes == 0 {
                return Err(err.clone());
            }
        }
        let mut out = Vec::with_capacity(sh.total_bytes);
        for chunk in &sh.chunks {
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }
}

impl Drop for WindowsMicRecorder {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn build_typed_capture_stream(
    device: &cpal::Device,
    stream_config: StreamConfig,
    sample_format: SampleFormat,
    sink: Arc<Mutex<CaptureSink>>,
    shared: Arc<Mutex<RecorderShared>>,
    stop_flag: Arc<AtomicBool>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
) -> Result<cpal::Stream, String> {
    let err_shared = Arc::clone(&shared);
    let err_stop_flag = Arc::clone(&stop_flag);
    let err_stop_signal = Arc::clone(&stop_signal);
    let err_fn = move |err: cpal::Error| {
        if !err_stop_flag.load(Ordering::SeqCst) {
            set_err(&err_shared, format!("WASAPI input stream error: {err}"));
            err_stop_flag.store(true, Ordering::SeqCst);
            signal_stop(&err_stop_signal);
        }
    };

    let native_channels = stream_config.channels.max(1) as usize;

    let stream_timeout = Some(Duration::from_secs(2));

    match sample_format {
        SampleFormat::F32 => {
            let sink_cb = Arc::clone(&sink);
            device.build_input_stream(
                stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s);
                    if let Ok(mut guard) = sink_cb.lock() {
                        guard.process_mono(&mono);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::I16 => {
            let sink_cb = Arc::clone(&sink);
            device.build_input_stream(
                stream_config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s as f32 / 32768.0);
                    if let Ok(mut guard) = sink_cb.lock() {
                        guard.process_mono(&mono);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::U16 => {
            let sink_cb = Arc::clone(&sink);
            device.build_input_stream(
                stream_config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| {
                        (s as f32 - 32768.0) / 32768.0
                    });
                    if let Ok(mut guard) = sink_cb.lock() {
                        guard.process_mono(&mono);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::I32 => {
            let sink_cb = Arc::clone(&sink);
            device.build_input_stream(
                stream_config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| {
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| {
                        (s as f64 / 2_147_483_648.0) as f32
                    });
                    if let Ok(mut guard) = sink_cb.lock() {
                        guard.process_mono(&mono);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::F64 => {
            let sink_cb = Arc::clone(&sink);
            device.build_input_stream(
                stream_config,
                move |data: &[f64], _: &cpal::InputCallbackInfo| {
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s as f32);
                    if let Ok(mut guard) = sink_cb.lock() {
                        guard.process_mono(&mono);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        other => {
            return Err(format!("Unsupported WASAPI sample format: {other:?}"));
        }
    }
    .map_err(|e| crate::mic_guard::classify_mic_open_error(&format!("Failed building WASAPI input stream: {e}")))
}

#[allow(clippy::too_many_arguments)]
fn record_loop_cpal(
    target_rate: u32,
    target_channels: u16,
    sample_width: u16,
    device_index: u32,
    device_name: String,
    candidate_ordinal: usize,
    chunk_ms: u32,
    max_bytes: usize,
    stop_flag: Arc<AtomicBool>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    shared: Arc<Mutex<RecorderShared>>,
    startup_tx: mpsc::Sender<CandidateStartup>,
) {
    let bpf = match bytes_per_frame(target_channels, sample_width) {
        Ok(v) => v,
        Err(err) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err,
                total_candidates: 1,
            });
            return;
        }
    };
    let chunk_bytes = ((target_rate as usize * chunk_ms as usize) / 1000).max(1) * bpf;

    let host = cpal::default_host();
    let candidates = match candidate_input_devices(&host, &device_name, device_index) {
        Ok(list) => list,
        Err(err) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err,
                total_candidates: 1,
            });
            return;
        }
    };
    let total_candidates = candidates.len();
    let Some(device) = candidates.into_iter().nth(candidate_ordinal) else {
        let _ = startup_tx.send(CandidateStartup::NoMoreCandidates);
        return;
    };
    let chosen_name = cpal_device_name(&device, candidate_ordinal);

    let supported = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err: format!("[{chosen_name}] Failed querying default input config: {e}"),
                total_candidates,
            });
            return;
        }
    };

    let native_rate = supported.sample_rate();
    let sample_format = supported.sample_format();
    let stream_config: StreamConfig = supported.into();

    let sink = Arc::new(Mutex::new(CaptureSink {
        target_rate,
        target_channels,
        sample_width,
        chunk_bytes,
        max_bytes,
        resampler: LinearResampler::new(native_rate, target_rate),
        silence_guard: crate::mic_guard::DigitalSilenceGuard::new(native_rate),
        pending_pcm: Vec::with_capacity(chunk_bytes * 2),
        resampled_scratch: Vec::with_capacity(2048),
        stop_flag: Arc::clone(&stop_flag),
        stop_signal: Arc::clone(&stop_signal),
        shared: Arc::clone(&shared),
    }));

    let stream = match build_typed_capture_stream(
        &device,
        stream_config,
        sample_format,
        Arc::clone(&sink),
        Arc::clone(&shared),
        Arc::clone(&stop_flag),
        Arc::clone(&stop_signal),
    ) {
        Ok(s) => s,
        Err(e) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err: format!("[{chosen_name}] {e}"),
                total_candidates,
            });
            return;
        }
    };

    if stop_flag.load(Ordering::SeqCst) {
        return;
    }

    if let Err(e) = stream.play() {
        let _ = startup_tx.send(CandidateStartup::Failed {
            err: format!("[{chosen_name}] Failed starting WASAPI input stream: {e}"),
            total_candidates,
        });
        return;
    }

    let _ = startup_tx.send(CandidateStartup::Started);

    wait_for_stop(&stop_signal, &stop_flag);
    drop(stream);

    if let Ok(mut guard) = sink.lock() {
        guard.flush_remaining();
    };
}

pub struct MicLevelMonitor {
    active_stop: Mutex<StopControl>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Default for MicLevelMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl MicLevelMonitor {
    pub fn new() -> Self {
        Self {
            active_stop: Mutex::new((
                Arc::new(AtomicBool::new(false)),
                Arc::new((Mutex::new(false), Condvar::new())),
            )),
            thread: Mutex::new(None),
        }
    }

    pub fn start(&self, device_name: &str, on_level: LevelCallback) -> Result<(), String> {
        self.stop();

        let mut guard = self
            .thread
            .lock()
            .map_err(|_| "Monitor lock poisoned".to_string())?;

        let allow_fallback = device_name.trim().is_empty();
        let max_attempts = if allow_fallback { 8usize } else { 1usize };
        let mut last_err: Option<String> = None;

        for ordinal in 0..max_attempts {
            let attempt_stop = Arc::new(AtomicBool::new(false));
            let attempt_signal = Arc::new((Mutex::new(false), Condvar::new()));
            if let Ok(mut stop_guard) = self.active_stop.lock() {
                *stop_guard = (Arc::clone(&attempt_stop), Arc::clone(&attempt_signal));
            }

            let dev_name = device_name.to_string();
            let cb = Arc::clone(&on_level);
            let stop_flag = Arc::clone(&attempt_stop);
            let stop_signal = Arc::clone(&attempt_signal);
            let (startup_tx, startup_rx) = mpsc::channel::<CandidateStartup>();

            let handle = thread::Builder::new()
                .name(format!("localdictate-mic-level-{ordinal}"))
                .spawn(move || {
                    monitor_loop_cpal(
                        dev_name,
                        ordinal,
                        cb,
                        stop_flag,
                        stop_signal,
                        startup_tx,
                    );
                })
                .map_err(|e| format!("Failed spawning monitor thread: {e}"))?;

            match startup_rx.recv_timeout(CANDIDATE_STARTUP_TIMEOUT) {
                Ok(CandidateStartup::Started) => {
                    *guard = Some(handle);
                    return Ok(());
                }
                Ok(CandidateStartup::NoMoreCandidates) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    join_with_timeout(handle, Duration::from_millis(300));
                    break;
                }
                Ok(CandidateStartup::Failed {
                    err,
                    total_candidates,
                }) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    join_with_timeout(handle, Duration::from_millis(300));
                    last_err = Some(err);
                    if !allow_fallback || ordinal + 1 >= total_candidates {
                        break;
                    }
                }
                Err(_) => {
                    attempt_stop.store(true, Ordering::SeqCst);
                    signal_stop(&attempt_signal);
                    drop(handle);
                    last_err = Some("Timed out starting mic level monitor".to_string());
                    if !allow_fallback {
                        break;
                    }
                }
            }
        }

        Err(last_err.unwrap_or_else(|| "No working mic level monitor device found".to_string()))
    }

    pub fn stop(&self) {
        if let Ok(stop_guard) = self.active_stop.lock() {
            stop_guard.0.store(true, Ordering::SeqCst);
            signal_stop(&stop_guard.1);
        }
        if let Ok(mut guard) = self.thread.lock() {
            if let Some(h) = guard.take() {
                join_with_timeout(h, Duration::from_millis(1500));
            }
        }
    }
}

impl Drop for MicLevelMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn monitor_loop_cpal(
    device_name: String,
    candidate_ordinal: usize,
    on_level: LevelCallback,
    stop_flag: Arc<AtomicBool>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    startup_tx: mpsc::Sender<CandidateStartup>,
) {
    let host = cpal::default_host();
    let candidates = match candidate_input_devices(&host, &device_name, 0) {
        Ok(list) => list,
        Err(err) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err,
                total_candidates: 1,
            });
            return;
        }
    };
    let total_candidates = candidates.len();
    let Some(device) = candidates.into_iter().nth(candidate_ordinal) else {
        let _ = startup_tx.send(CandidateStartup::NoMoreCandidates);
        return;
    };
    let chosen_name = cpal_device_name(&device, candidate_ordinal);

    let supported = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err: format!("[{chosen_name}] Failed querying input config: {e}"),
                total_candidates,
            });
            return;
        }
    };

    let sample_format = supported.sample_format();
    let native_rate = supported.sample_rate().max(1);
    let stream_config: StreamConfig = supported.into();
    let native_channels = stream_config.channels.max(1) as usize;
    let window_samples = ((native_rate as usize * 35) / 1000).max(1);

    struct MonitorAccum {
        sum_sq: f64,
        count: usize,
    }
    fn push_monitor_sample(
        acc: &Arc<Mutex<MonitorAccum>>,
        s: f32,
        window_samples: usize,
        cb: &LevelCallback,
    ) {
        let mut emit: Option<f32> = None;
        if let Ok(mut g) = acc.lock() {
            let sf = s as f64;
            g.sum_sq += sf * sf;
            g.count += 1;
            if g.count >= window_samples {
                let rms = (g.sum_sq / g.count as f64).sqrt() as f32;
                g.sum_sq = 0.0;
                g.count = 0;
                emit = Some((rms * 4.5_f32).clamp(0.0, 1.0).powf(0.65));
            }
        }
        if let Some(level) = emit {
            cb(level);
        }
    }

    let acc = Arc::new(Mutex::new(MonitorAccum {
        sum_sq: 0.0,
        count: 0,
    }));

    let err_stop_flag = Arc::clone(&stop_flag);
    let err_stop_signal = Arc::clone(&stop_signal);
    let err_fn = move |_err: cpal::Error| {
        err_stop_flag.store(true, Ordering::SeqCst);
        signal_stop(&err_stop_signal);
    };

    let stream_timeout = Some(Duration::from_secs(2));

    let stream_res = match sample_format {
        SampleFormat::F32 => {
            let acc_cb = Arc::clone(&acc);
            let cb = Arc::clone(&on_level);
            let sf = Arc::clone(&stop_flag);
            device.build_input_stream(
                stream_config,
                move |data: &[f32], _| {
                    if sf.load(Ordering::SeqCst) {
                        return;
                    }
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s);
                    for s in mono {
                        push_monitor_sample(&acc_cb, s, window_samples, &cb);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::I16 => {
            let acc_cb = Arc::clone(&acc);
            let cb = Arc::clone(&on_level);
            let sf = Arc::clone(&stop_flag);
            device.build_input_stream(
                stream_config,
                move |data: &[i16], _| {
                    if sf.load(Ordering::SeqCst) {
                        return;
                    }
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s as f32 / 32768.0);
                    for s in mono {
                        push_monitor_sample(&acc_cb, s, window_samples, &cb);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::U16 => {
            let acc_cb = Arc::clone(&acc);
            let cb = Arc::clone(&on_level);
            let sf = Arc::clone(&stop_flag);
            device.build_input_stream(
                stream_config,
                move |data: &[u16], _| {
                    if sf.load(Ordering::SeqCst) {
                        return;
                    }
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| {
                        (s as f32 - 32768.0) / 32768.0
                    });
                    for s in mono {
                        push_monitor_sample(&acc_cb, s, window_samples, &cb);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::I32 => {
            let acc_cb = Arc::clone(&acc);
            let cb = Arc::clone(&on_level);
            let sf = Arc::clone(&stop_flag);
            device.build_input_stream(
                stream_config,
                move |data: &[i32], _| {
                    if sf.load(Ordering::SeqCst) {
                        return;
                    }
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| {
                        (s as f64 / 2_147_483_648.0) as f32
                    });
                    for s in mono {
                        push_monitor_sample(&acc_cb, s, window_samples, &cb);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        SampleFormat::F64 => {
            let acc_cb = Arc::clone(&acc);
            let cb = Arc::clone(&on_level);
            let sf = Arc::clone(&stop_flag);
            device.build_input_stream(
                stream_config,
                move |data: &[f64], _| {
                    if sf.load(Ordering::SeqCst) {
                        return;
                    }
                    let mono = downmix_to_mono_f32(data, native_channels, |&s| s as f32);
                    for s in mono {
                        push_monitor_sample(&acc_cb, s, window_samples, &cb);
                    }
                },
                err_fn,
                stream_timeout,
            )
        }
        other => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err: format!("[{chosen_name}] Unsupported WASAPI sample format: {other:?}"),
                total_candidates,
            });
            return;
        }
    };

    let stream = match stream_res {
        Ok(s) => s,
        Err(e) => {
            let _ = startup_tx.send(CandidateStartup::Failed {
                err: format!("[{chosen_name}] Failed building monitor stream: {e}"),
                total_candidates,
            });
            return;
        }
    };

    if stop_flag.load(Ordering::SeqCst) {
        return;
    }

    if let Err(e) = stream.play() {
        let _ = startup_tx.send(CandidateStartup::Failed {
            err: format!("[{chosen_name}] Failed starting monitor stream: {e}"),
            total_candidates,
        });
        return;
    }

    let _ = startup_tx.send(CandidateStartup::Started);
    wait_for_stop(&stop_signal, &stop_flag);
    drop(stream);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn buffer_math_and_pcm16() {
        assert_eq!(bytes_per_frame(1, 2).unwrap(), 2);
        assert_eq!(frame_count(3200, 1, 2).unwrap(), 1600);
        assert!((buffer_duration(32000, 16000, 1, 2).unwrap() - 1.0).abs() < 1e-6);
        assert!(exceeds_byte_limit(101, 100));
        assert!(!exceeds_byte_limit(100, 100));
        assert_eq!(max_buffer_bytes(16000, 1, 2, 1.0).unwrap(), 32000);
        assert!(is_valid_device(0, 1));
        assert!(!is_valid_device(1, 1));

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&i16::MIN.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&i16::MAX.to_le_bytes());
        let floats = pcm16_to_float32(&bytes).unwrap();
        assert!((floats[0] + 1.0).abs() < 1e-6);
        assert!(floats[1].abs() < 1e-6);
        assert!(floats[2] > 0.999 && floats[2] <= 1.0);
        assert!(pcm16_to_float32(&[0, 1, 2]).is_err());
    }

    #[test]
    fn resampler_downmix_and_rates() {
        // Stereo [L, R] -> mono average
        let stereo = vec![0.5f32, -0.5, 0.2, 0.6, -0.4, -0.8];
        let mono = downmix_to_mono_f32(&stereo, 2, |&s| s);
        assert_eq!(mono.len(), 3);
        assert!(mono[0].abs() < 1e-6);
        assert!((mono[1] - 0.4).abs() < 1e-6);
        assert!((mono[2] + 0.6).abs() < 1e-6);

        // 48000 -> 16000 across uneven chunks (1s = 48000 in -> ~16000 out)
        let mut r48 = LinearResampler::new(48_000, 16_000);
        let input48: Vec<f32> = (0..48_000)
            .map(|i| ((i as f32 / 48_000.0) * std::f32::consts::TAU * 440.0).sin())
            .collect();
        let mut out16 = Vec::new();
        for chunk in input48.chunks(511) {
            r48.process(chunk, &mut out16);
        }
        r48.flush(&mut out16);
        assert!((out16.len() as isize - 16_000).abs() <= 2);

        // 44100 -> 16000 across uneven chunks (1s = 44100 in -> ~16000 out)
        let mut r44 = LinearResampler::new(44_100, 16_000);
        let input44: Vec<f32> = (0..44_100).map(|i| (i as f32 / 44_100.0) - 0.5).collect();
        let mut out44 = Vec::new();
        for chunk in input44.chunks(337) {
            r44.process(chunk, &mut out44);
        }
        r44.flush(&mut out44);
        assert!((out44.len() as isize - 16_000).abs() <= 2);
    }

    #[test]
    #[ignore = "opens the live microphone; run manually (Kaspersky may block it)"]
    fn wasapi_mic_capture_no_hang() {
        let devices = list_input_devices();
        println!("WASAPI input devices ({}):", devices.len());
        for d in &devices {
            println!("  [{}] {} ({} ch)", d.index, d.name, d.channels);
        }
        if devices.is_empty() {
            return;
        }

        let rec = WindowsMicRecorder::new(16000, 1, 2, 0, 5.0, 50).unwrap();
        rec.start().unwrap();
        thread::sleep(Duration::from_millis(300));
        let t0 = Instant::now();
        let pcm = rec.stop().unwrap();
        let stop_elapsed = t0.elapsed();
        println!(
            "WASAPI captured {} bytes in {:?} (stop took {:?})",
            pcm.len(),
            Duration::from_millis(300),
            stop_elapsed
        );
        assert!(
            stop_elapsed < Duration::from_millis(1500),
            "stop() took too long: {stop_elapsed:?}"
        );
        assert!(!pcm.is_empty(), "Expected non-empty PCM bytes from WASAPI capture");
        assert_eq!(rec.latest_levels().len(), 64);

        let monitor = MicLevelMonitor::new();
        let seen = Arc::new(Mutex::new(Vec::<f32>::new()));
        let seen_cb = Arc::clone(&seen);
        monitor
            .start("", Arc::new(move |lvl| {
                if let Ok(mut g) = seen_cb.lock() {
                    g.push(lvl);
                }
            }))
            .unwrap();
        thread::sleep(Duration::from_millis(120));
        monitor.stop();
        let samples = seen.lock().unwrap();
        assert!(samples.iter().all(|&v| (0.0..=1.0).contains(&v)));
    }
}
