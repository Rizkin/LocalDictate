use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Media::Audio::{
    waveInAddBuffer, waveInClose, waveInGetDevCapsW, waveInGetNumDevs, waveInOpen,
    waveInPrepareHeader, waveInReset, waveInStart, waveInStop, waveInUnprepareHeader,
    CALLBACK_NULL, HWAVEIN, WAVEFORMATEX, WAVEHDR, WAVEINCAPSW, WHDR_DONE, WAVE_FORMAT_PCM,
};

const MMSYSERR_NOERROR: u32 = 0;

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
    if sample_rate == 0 || channels == 0 || sample_width == 0 || max_seconds <= 0.0 || !max_seconds.is_finite() {
        return Err("sample_rate, channels, sample_width, and max_seconds must be > 0".to_string());
    }
    let bytes = sample_rate as f64 * channels as f64 * sample_width as f64 * max_seconds;
    Ok(bytes as usize)
}

pub fn is_valid_device(device_index: u32, device_count: usize) -> bool {
    (device_index as usize) < device_count
}

pub fn pcm16_to_float32(pcm_bytes: &[u8]) -> Result<Vec<f32>, String> {
    if pcm_bytes.len() % 2 != 0 {
        return Err("PCM16 byte length must be even".to_string());
    }
    let mut out = Vec::with_capacity(pcm_bytes.len() / 2);
    for pair in pcm_bytes.chunks_exact(2) {
        let sample = i16::from_le_bytes([pair[0], pair[1]]);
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

pub fn list_input_devices() -> Vec<AudioDevice> {
    unsafe {
        let count = waveInGetNumDevs();
        let mut devices = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let mut caps: WAVEINCAPSW = std::mem::zeroed();
            let rc = waveInGetDevCapsW(
                idx as usize,
                &mut caps,
                std::mem::size_of::<WAVEINCAPSW>() as u32,
            );
            if rc == MMSYSERR_NOERROR {
                let sz_pname = caps.szPname;
                let channels = caps.wChannels;
                let end = sz_pname
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(sz_pname.len());
                let name = String::from_utf16_lossy(&sz_pname[..end]);
                devices.push(AudioDevice {
                    index: idx,
                    name,
                    channels,
                });
            }
        }
        devices
    }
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
        return Err(format!("Unsupported WAV format tag: {audio_format} (expected PCM 1)"));
    }
    if channels != expected_channels {
        return Err(format!("Expected {expected_channels} channel(s), got {channels}"));
    }
    let samp_width = bits_per_sample / 8;
    if samp_width != expected_sample_width {
        return Err(format!(
            "Expected {expected_sample_width}-byte samples, got {samp_width}"
        ));
    }
    if sample_rate != expected_rate {
        return Err(format!("Expected {expected_rate} Hz sample rate, got {sample_rate}"));
    }
    pcm.ok_or_else(|| "Missing data chunk in WAV file".to_string())
}

pub type ChunkCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;

struct RecorderShared {
    chunks: Vec<Vec<u8>>,
    total_bytes: usize,
    error: Option<String>,
    on_chunk: Option<ChunkCallback>,
}

pub struct WindowsMicRecorder {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_width: u16,
    pub device_index: u32,
    pub chunk_ms: u32,
    max_bytes: usize,
    stop_flag: Arc<AtomicBool>,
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
        let max_bytes = max_buffer_bytes(sample_rate, channels, sample_width, max_seconds)?;
        Ok(Self {
            sample_rate,
            channels,
            sample_width,
            device_index,
            chunk_ms: chunk_ms.max(10),
            max_bytes,
            stop_flag: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(RecorderShared {
                chunks: Vec::new(),
                total_bytes: 0,
                error: None,
                on_chunk: None,
            })),
            thread: Mutex::new(None),
        })
    }

    pub fn set_chunk_callback(&self, cb: Option<ChunkCallback>) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.on_chunk = cb;
        }
    }

    pub fn start(&self) -> Result<(), String> {
        let mut handle_guard = self.thread.lock().map_err(|_| "Recorder lock poisoned".to_string())?;
        if let Some(ref handle) = *handle_guard {
            if !handle.is_finished() {
                return Ok(());
            }
        }
        let devices = list_input_devices();
        if devices.is_empty() {
            return Err("No Windows audio input devices available".to_string());
        }
        if !is_valid_device(self.device_index, devices.len()) {
            return Err(format!(
                "Invalid audio device_index {} (count={})",
                self.device_index,
                devices.len()
            ));
        }

        {
            let mut sh = self.shared.lock().map_err(|_| "Shared lock poisoned".to_string())?;
            sh.chunks.clear();
            sh.total_bytes = 0;
            sh.error = None;
        }
        self.stop_flag.store(false, Ordering::SeqCst);

        let sr = self.sample_rate;
        let ch = self.channels;
        let sw = self.sample_width;
        let dev_idx = self.device_index;
        let chunk_ms = self.chunk_ms;
        let max_bytes = self.max_bytes;
        let stop_flag = Arc::clone(&self.stop_flag);
        let shared = Arc::clone(&self.shared);

        let join_handle = thread::Builder::new()
            .name("localdictate-mic".to_string())
            .spawn(move || {
                record_loop(sr, ch, sw, dev_idx, chunk_ms, max_bytes, stop_flag, shared);
            })
            .map_err(|e| format!("Failed spawning mic thread: {e}"))?;

        *handle_guard = Some(join_handle);
        Ok(())
    }

    pub fn stop(&self) -> Result<Vec<u8>, String> {
        self.stop_flag.store(true, Ordering::SeqCst);
        let handle = {
            let mut guard = self.thread.lock().map_err(|_| "Recorder lock poisoned".to_string())?;
            guard.take()
        };
        if let Some(h) = handle {
            if h.thread().id() != thread::current().id() {
                let _ = h.join();
            }
        }

        let sh = self.shared.lock().map_err(|_| "Shared lock poisoned".to_string())?;
        if let Some(ref err) = sh.error {
            return Err(err.clone());
        }
        let mut out = Vec::with_capacity(sh.total_bytes);
        for chunk in &sh.chunks {
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }
}

fn set_err(shared: &Arc<Mutex<RecorderShared>>, msg: String) {
    if let Ok(mut sh) = shared.lock() {
        sh.error = Some(msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_loop(
    sample_rate: u32,
    channels: u16,
    sample_width: u16,
    device_index: u32,
    chunk_ms: u32,
    max_bytes: usize,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<RecorderShared>>,
) {
    unsafe {
        let block_align = match bytes_per_frame(channels, sample_width) {
            Ok(v) => v as u16,
            Err(e) => {
                set_err(&shared, e);
                return;
            }
        };
        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: sample_width * 8,
            cbSize: 0,
        };
        let mut hwi: HWAVEIN = std::ptr::null_mut();
        let rc = waveInOpen(&mut hwi, device_index, &wfx, 0, 0, CALLBACK_NULL);
        if rc != MMSYSERR_NOERROR {
            set_err(
                &shared,
                format!("waveInOpen failed (rc={rc}, device={device_index})"),
            );
            return;
        }

        let chunk_bytes = ((sample_rate as usize * chunk_ms as usize) / 1000)
            .max(1)
            * block_align as usize;
        let num_buffers = 4usize;
        let mut raw_buffers: Vec<Vec<u8>> = (0..num_buffers).map(|_| vec![0u8; chunk_bytes]).collect();
        let mut headers: Vec<Box<WAVEHDR>> = Vec::with_capacity(num_buffers);

        for buf in &mut raw_buffers {
            let mut hdr: Box<WAVEHDR> = Box::new(std::mem::zeroed());
            hdr.lpData = buf.as_mut_ptr() as *mut _;
            hdr.dwBufferLength = chunk_bytes as u32;
            let rc_prep = waveInPrepareHeader(
                hwi,
                &mut *hdr,
                std::mem::size_of::<WAVEHDR>() as u32,
            );
            if rc_prep != MMSYSERR_NOERROR {
                set_err(&shared, format!("waveInPrepareHeader failed (rc={rc_prep})"));
                cleanup_wave_in(hwi, &mut headers);
                return;
            }
            headers.push(hdr);
            let last_idx = headers.len() - 1;
            let rc_add = waveInAddBuffer(
                hwi,
                &mut *headers[last_idx],
                std::mem::size_of::<WAVEHDR>() as u32,
            );
            if rc_add != MMSYSERR_NOERROR {
                set_err(&shared, format!("waveInAddBuffer failed (rc={rc_add})"));
                cleanup_wave_in(hwi, &mut headers);
                return;
            }
        }

        let rc_start = waveInStart(hwi);
        if rc_start != MMSYSERR_NOERROR {
            set_err(&shared, format!("waveInStart failed (rc={rc_start})"));
            cleanup_wave_in(hwi, &mut headers);
            return;
        }

        'capture: while !stop_flag.load(Ordering::SeqCst) {
            std::sync::atomic::fence(Ordering::Acquire);
            let mut progressed = false;
            for (idx, hdr) in headers.iter_mut().enumerate() {
                let flags = std::ptr::addr_of!(hdr.dwFlags).read_unaligned();
                if (flags & WHDR_DONE) != 0 {
                    let recorded = std::ptr::addr_of!(hdr.dwBytesRecorded).read_unaligned() as usize;
                    let mut emitted: Option<Vec<u8>> = None;
                    let (cb_opt, total_after) = {
                        let mut sh = shared.lock().unwrap();
                        if recorded > 0 {
                            let remaining = max_bytes.saturating_sub(sh.total_bytes);
                            let take = recorded.min(remaining);
                            if take > 0 {
                                let slice = raw_buffers[idx][..take].to_vec();
                                sh.total_bytes += take;
                                sh.chunks.push(slice.clone());
                                emitted = Some(slice);
                            }
                        }
                        (sh.on_chunk.clone(), sh.total_bytes)
                    };

                    if let (Some(chunk), Some(cb)) = (emitted, cb_opt) {
                        cb(&chunk);
                    }

                    hdr.dwFlags &= !WHDR_DONE;
                    hdr.dwBytesRecorded = 0;

                    if stop_flag.load(Ordering::SeqCst) || exceeds_byte_limit(total_after + 1, max_bytes) {
                        break 'capture;
                    }
                    let rc_add = waveInAddBuffer(
                        hwi,
                        &mut **hdr,
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                    if rc_add != MMSYSERR_NOERROR {
                        set_err(&shared, format!("waveInAddBuffer failed (rc={rc_add})"));
                        break 'capture;
                    }
                    progressed = true;
                }
            }
            if !progressed {
                thread::sleep(Duration::from_millis(5));
            }
        }

        cleanup_wave_in(hwi, &mut headers);
    }
}

unsafe fn cleanup_wave_in(hwi: HWAVEIN, headers: &mut [Box<WAVEHDR>]) {
    let _ = waveInStop(hwi);
    let _ = waveInReset(hwi);
    for hdr in headers.iter_mut() {
        let _ = waveInUnprepareHeader(hwi, &mut **hdr, std::mem::size_of::<WAVEHDR>() as u32);
    }
    let _ = waveInClose(hwi);
    // Keep clippy/compiler aware of explicit pointer lifetime cleanly
    let _: *const c_void = hwi;
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
