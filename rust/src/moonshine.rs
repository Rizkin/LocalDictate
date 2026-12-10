use std::ffi::{c_char, c_float, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

use crate::audio::pcm16_to_float32;

pub const MOONSHINE_HEADER_VERSION: i32 = 30000;
pub const DEFAULT_MODEL_ARCH: u32 = 4;

#[repr(C)]
pub struct TranscriptWordC {
    pub text: *const c_char,
    pub start: c_float,
    pub end: c_float,
    pub confidence: c_float,
}

#[repr(C)]
pub struct SpeakerSpanC {
    pub start_time: c_float,
    pub duration: c_float,
    pub speaker_id: u64,
    pub speaker_index: u32,
    pub start_char: u64,
    pub end_char: u64,
}

#[repr(C)]
pub struct TranscriptLineC {
    pub text: *const c_char,
    pub audio_data: *const c_float,
    pub audio_data_count: usize,
    pub start_time: c_float,
    pub duration: c_float,
    pub id: u64,
    pub is_complete: i8,
    pub is_updated: i8,
    pub is_new: i8,
    pub has_text_changed: i8,
    pub have_speakers_changed: i8,
    pub speaker_spans: *const SpeakerSpanC,
    pub speaker_span_count: u64,
    pub last_transcription_latency_ms: u32,
    pub words: *const TranscriptWordC,
    pub word_count: u64,
}

#[repr(C)]
pub struct TranscriptC {
    pub lines: *const TranscriptLineC,
    pub line_count: u64,
}

#[repr(C)]
pub struct TranscriberOptionC {
    pub name: *const c_char,
    pub value: *const c_char,
}

type FnErrorToString = unsafe extern "C" fn(i32) -> *const c_char;
type FnLoadFromFiles =
    unsafe extern "C" fn(*const c_char, u32, *const TranscriberOptionC, u64, i32) -> i32;
type FnFreeTranscriber = unsafe extern "C" fn(i32);
type FnTranscribeNoStream =
    unsafe extern "C" fn(i32, *const c_float, u64, i32, u32, *mut *mut TranscriptC) -> i32;
type FnCreateStream = unsafe extern "C" fn(i32, u32) -> i32;
type FnFreeStream = unsafe extern "C" fn(i32, i32) -> i32;
type FnStartStream = unsafe extern "C" fn(i32, i32) -> i32;
type FnStopStream = unsafe extern "C" fn(i32, i32) -> i32;
type FnAddAudioToStream =
    unsafe extern "C" fn(i32, i32, *const c_float, u64, i32, u32) -> i32;
type FnTranscribeStream = unsafe extern "C" fn(i32, i32, u32, *mut *mut TranscriptC) -> i32;

pub(crate) struct MoonshineApi {
    module: HMODULE,
    pub(crate) error_to_string: FnErrorToString,
    pub(crate) load_from_files: FnLoadFromFiles,
    pub(crate) free_transcriber: FnFreeTranscriber,
    pub(crate) transcribe_without_streaming: FnTranscribeNoStream,
    pub(crate) create_stream: FnCreateStream,
    pub(crate) free_stream: FnFreeStream,
    pub(crate) start_stream: FnStartStream,
    pub(crate) stop_stream: FnStopStream,
    pub(crate) add_audio_to_stream: FnAddAudioToStream,
    pub(crate) transcribe_stream: FnTranscribeStream,
}

unsafe impl Send for MoonshineApi {}
unsafe impl Sync for MoonshineApi {}

impl Drop for MoonshineApi {
    fn drop(&mut self) {
        if !self.module.is_null() {
            unsafe {
                FreeLibrary(self.module);
            }
        }
    }
}

pub(crate) unsafe fn load_sym<T>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let sym = GetProcAddress(module, name.as_ptr());
    match sym {
        Some(f) => Ok(std::mem::transmute_copy(&f)),
        None => Err(format!(
            "Missing symbol {} in moonshine.dll",
            String::from_utf8_lossy(name).trim_end_matches('\0')
        )),
    }
}

pub fn resolve_moonshine_dll_path() -> PathBuf {
    if let Ok(env_dll) = std::env::var("LOCALDICTATE_MOONSHINE_DLL") {
        let p = PathBuf::from(env_dll);
        if p.is_file() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside_exe = dir.join("moonshine.dll");
            if beside_exe.is_file() {
                return beside_exe;
            }
            for ancestor in exe.ancestors() {
                let candidate = ancestor
                    .join(".venv")
                    .join("Lib")
                    .join("site-packages")
                    .join("moonshine_voice")
                    .join("moonshine.dll");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor
                .join(".venv")
                .join("Lib")
                .join("site-packages")
                .join("moonshine_voice")
                .join("moonshine.dll");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("moonshine.dll")
}

pub const MOONSHINE_FOLDER: &str = "small-streaming-en";

pub fn resolve_moonshine_model_dir(explicit: Option<&str>) -> PathBuf {
    resolve_moonshine_model_dir_in(explicit, "")
}

/// Order: explicit path, env var, `<models_dir>\small-streaming-en`, installer layout,
/// Moonshine's own cache, then `<models_dir>\small-streaming-en` as the download target.
pub fn resolve_moonshine_model_dir_in(explicit: Option<&str>, models_dir: &str) -> PathBuf {
    if let Some(s) = explicit {
        if !s.trim().is_empty() {
            return PathBuf::from(s);
        }
    }
    if let Ok(env_dir) = std::env::var("LOCALDICTATE_MOONSHINE_MODEL_DIR") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    if let Some(found) = crate::config::existing_model_folder(models_dir, MOONSHINE_FOLDER) {
        return found;
    }
    // Installer layout: <install dir>\models\small-streaming-en
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("models").join("small-streaming-en");
            if bundled.is_dir() {
                return bundled;
            }
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let cached = PathBuf::from(local_app)
            .join("moonshine_voice")
            .join("moonshine_voice")
            .join("Cache")
            .join("download.moonshine.ai")
            .join("model")
            .join("small-streaming-en")
            .join("quantized_26_11_02");
        if cached.is_dir() {
            return cached;
        }
    }
    crate::config::model_folder(models_dir, MOONSHINE_FOLDER)
}

impl MoonshineApi {
    pub(crate) fn load() -> Result<Self, String> {
        let dll_path = resolve_moonshine_dll_path();
        let wide: Vec<u16> = dll_path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let module = LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            );
            if module.is_null() {
                return Err(format!(
                    "Failed to load {} (Ensure onnxruntime.dll is alongside moonshine.dll)",
                    dll_path.display()
                ));
            }
            let api = Self {
                module,
                error_to_string: load_sym(module, b"moonshine_error_to_string\0")?,
                load_from_files: load_sym(module, b"moonshine_load_transcriber_from_files\0")?,
                free_transcriber: load_sym(module, b"moonshine_free_transcriber\0")?,
                transcribe_without_streaming: load_sym(
                    module,
                    b"moonshine_transcribe_without_streaming\0",
                )?,
                create_stream: load_sym(module, b"moonshine_create_stream\0")?,
                free_stream: load_sym(module, b"moonshine_free_stream\0")?,
                start_stream: load_sym(module, b"moonshine_start_stream\0")?,
                stop_stream: load_sym(module, b"moonshine_stop_stream\0")?,
                add_audio_to_stream: load_sym(
                    module,
                    b"moonshine_transcribe_add_audio_to_stream\0",
                )?,
                transcribe_stream: load_sym(module, b"moonshine_transcribe_stream\0")?,
            };
            Ok(api)
        }
    }

    /// Load a transcriber handle with `moonshine_option_t` key/value pairs
    /// (e.g. `return_audio_data=false`, `identify_speakers=false`).
    pub(crate) fn open_handle(
        &self,
        model_dir: &Path,
        arch: u32,
        options: &[(&str, &str)],
    ) -> Result<i32, String> {
        let path_c = CString::new(model_dir.to_string_lossy().as_bytes())
            .map_err(|e| format!("Invalid model path NUL byte: {e}"))?;
        let owned: Vec<(CString, CString)> = options
            .iter()
            .map(|(k, v)| {
                Ok((
                    CString::new(*k).map_err(|e| e.to_string())?,
                    CString::new(*v).map_err(|e| e.to_string())?,
                ))
            })
            .collect::<Result<_, String>>()?;
        let raw: Vec<TranscriberOptionC> = owned
            .iter()
            .map(|(k, v)| TranscriberOptionC { name: k.as_ptr(), value: v.as_ptr() })
            .collect();
        let handle = unsafe {
            (self.load_from_files)(
                path_c.as_ptr(),
                arch,
                if raw.is_empty() { std::ptr::null() } else { raw.as_ptr() },
                raw.len() as u64,
                MOONSHINE_HEADER_VERSION,
            )
        };
        if handle < 0 {
            return Err(format!("Failed to load Moonshine transcriber: {}", self.err_msg(handle)));
        }
        Ok(handle)
    }

    pub(crate) fn err_msg(&self, code: i32) -> String {
        unsafe {
            let ptr = (self.error_to_string)(code);
            if ptr.is_null() {
                format!("Moonshine error {code}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }
}

pub(crate) unsafe fn extract_transcript_text(ptr: *mut TranscriptC) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let transcript = &*ptr;
    if transcript.lines.is_null() || transcript.line_count == 0 {
        return String::new();
    }
    let lines = std::slice::from_raw_parts(transcript.lines, transcript.line_count as usize);
    let mut parts = Vec::with_capacity(lines.len());
    for line in lines {
        if !line.text.is_null() {
            let text = CStr::from_ptr(line.text).to_string_lossy().trim().to_string();
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    parts.join(" ")
}

/// (id, text, start_s, duration_s, is_complete) for every line in the transcript.
pub(crate) unsafe fn extract_transcript_text_lines(ptr: *mut TranscriptC) -> Vec<(u64, String, f32, f32, bool)> {
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    let transcript = &*ptr;
    if transcript.lines.is_null() || transcript.line_count == 0 {
        return out;
    }
    for line in std::slice::from_raw_parts(transcript.lines, transcript.line_count as usize) {
        let text = if line.text.is_null() {
            String::new()
        } else {
            CStr::from_ptr(line.text).to_string_lossy().into_owned()
        };
        out.push((line.id, text, line.start_time, line.duration, line.is_complete != 0));
    }
    out
}

struct TranscriberInner {
    api: Option<MoonshineApi>,
    handle: Option<i32>,
    stream_handle: Option<i32>,
    stream_time: f64,
    last_update_time: f64,
    last_pass: f64,
    update_interval: f64,
    preload_error: Option<String>,
}

impl Drop for TranscriberInner {
    fn drop(&mut self) {
        if let Some(ref api) = self.api {
            if let (Some(h), Some(sh)) = (self.handle, self.stream_handle.take()) {
                unsafe {
                    let _ = (api.stop_stream)(h, sh);
                    let _ = (api.free_stream)(h, sh);
                }
            }
            if let Some(h) = self.handle.take() {
                unsafe {
                    (api.free_transcriber)(h);
                }
            }
        }
    }
}

pub struct MoonshineTranscriber {
    pub model_path: PathBuf,
    pub model_arch: u32,
    inner: Arc<Mutex<TranscriberInner>>,
}

impl MoonshineTranscriber {
    pub fn new(model_path: Option<&str>, model_arch: u32) -> Self {
        Self::new_in(model_path, "", model_arch)
    }

    pub fn new_in(model_path: Option<&str>, models_dir: &str, model_arch: u32) -> Self {
        Self {
            model_path: resolve_moonshine_model_dir_in(model_path, models_dir),
            model_arch,
            inner: Arc::new(Mutex::new(TranscriberInner {
                api: None,
                handle: None,
                stream_handle: None,
                stream_time: 0.0,
                last_update_time: 0.0,
                last_pass: 0.0,
                update_interval: 0.35,
                preload_error: None,
            })),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.handle.is_some())
            .unwrap_or(false)
    }

    pub fn is_model_ready(&self) -> bool {
        if !self.model_path.is_dir() {
            return false;
        }
        let has_tokenizer = self.model_path.join("tokenizer.bin").is_file();
        if !has_tokenizer {
            return false;
        }
        if let Ok(entries) = std::fs::read_dir(&self.model_path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                    if ext.eq_ignore_ascii_case("ort") || ext.eq_ignore_ascii_case("onnx") {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn load(&self) -> Result<(), String> {
        let mut guard = self.inner.lock().map_err(|_| "Transcriber lock poisoned".to_string())?;
        if guard.handle.is_some() {
            return Ok(());
        }
        if !self.is_model_ready() {
            return Err(format!(
                "Moonshine model files not found in: {}",
                self.model_path.display()
            ));
        }
        if guard.api.is_none() {
            guard.api = Some(MoonshineApi::load()?);
        }
        let api = guard.api.as_ref().unwrap();
        let path_c = CString::new(self.model_path.to_string_lossy().as_bytes())
            .map_err(|e| format!("Invalid model path NUL byte: {e}"))?;
        let handle = unsafe {
            (api.load_from_files)(
                path_c.as_ptr(),
                self.model_arch,
                std::ptr::null(),
                0,
                MOONSHINE_HEADER_VERSION,
            )
        };
        if handle < 0 {
            return Err(format!("Failed to load Moonshine transcriber: {}", api.err_msg(handle)));
        }
        guard.handle = Some(handle);
        Ok(())
    }

    pub fn preload_async(&self) -> JoinHandle<()> {
        let inner = Arc::clone(&self.inner);
        let model_path = self.model_path.clone();
        let model_arch = self.model_arch;
        thread::Builder::new()
            .name("localdictate-preload".to_string())
            .spawn(move || {
                let tmp = MoonshineTranscriber {
                    model_path,
                    model_arch,
                    inner,
                };
                if let Err(err) = tmp.load() {
                    if let Ok(mut guard) = tmp.inner.lock() {
                        guard.preload_error = Some(err);
                    }
                }
            })
            .unwrap_or_else(|_| thread::spawn(|| {}))
    }

    pub fn transcribe_pcm16(&self, pcm_bytes: &[u8], sample_rate: u32) -> Result<String, String> {
        if sample_rate != 16_000 {
            return Err(format!("Moonshine requires 16000 Hz audio, got {sample_rate}"));
        }
        let audio = pcm16_to_float32(pcm_bytes)?;
        if audio.is_empty() {
            return Ok(String::new());
        }
        self.load()?;
        let guard = self.inner.lock().map_err(|_| "Transcriber lock poisoned".to_string())?;
        let api = guard.api.as_ref().ok_or("Moonshine API not loaded")?;
        let handle = guard.handle.ok_or("Moonshine transcriber handle missing")?;
        let mut out_ptr: *mut TranscriptC = std::ptr::null_mut();
        let rc = unsafe {
            (api.transcribe_without_streaming)(
                handle,
                audio.as_ptr(),
                audio.len() as u64,
                sample_rate as i32,
                0,
                &mut out_ptr,
            )
        };
        if rc < 0 {
            return Err(api.err_msg(rc));
        }
        Ok(unsafe { extract_transcript_text(out_ptr) })
    }

    pub fn start_stream(&self, update_interval: f64) -> Result<(), String> {
        self.load()?;
        let mut guard = self.inner.lock().map_err(|_| "Transcriber lock poisoned".to_string())?;
        free_stream_locked(&mut guard, false);
        let api = guard.api.as_ref().ok_or("Moonshine API not loaded")?;
        let handle = guard.handle.ok_or("Moonshine handle missing")?;
        let stream_handle = unsafe { (api.create_stream)(handle, 0) };
        if stream_handle < 0 {
            return Err(api.err_msg(stream_handle));
        }
        let rc = unsafe { (api.start_stream)(handle, stream_handle) };
        if rc < 0 {
            let msg = api.err_msg(rc);
            unsafe {
                let _ = (api.free_stream)(handle, stream_handle);
            }
            return Err(msg);
        }
        guard.stream_handle = Some(stream_handle);
        guard.stream_time = 0.0;
        guard.last_update_time = 0.0;
        guard.last_pass = 0.0;
        guard.update_interval = update_interval;
        Ok(())
    }

    pub fn push_pcm_chunk(&self, pcm_bytes: &[u8], sample_rate: u32) -> Result<Option<String>, String> {
        if sample_rate != 16_000 {
            return Err(format!("Moonshine requires 16000 Hz audio, got {sample_rate}"));
        }
        let audio = pcm16_to_float32(pcm_bytes)?;
        if audio.is_empty() {
            return Ok(None);
        }
        let mut guard = self.inner.lock().map_err(|_| "Transcriber lock poisoned".to_string())?;
        let handle = guard.handle.ok_or("Transcriber not loaded")?;
        let stream_handle = guard.stream_handle.ok_or("Stream is not active")?;
        let rc = {
            let api = guard.api.as_ref().ok_or("Moonshine API not loaded")?;
            unsafe {
                (api.add_audio_to_stream)(
                    handle,
                    stream_handle,
                    audio.as_ptr(),
                    audio.len() as u64,
                    sample_rate as i32,
                    0,
                )
            }
        };
        if rc < 0 {
            let msg = guard.api.as_ref().unwrap().err_msg(rc);
            return Err(msg);
        }
        guard.stream_time += audio.len() as f64 / sample_rate as f64;
        let needed = guard.update_interval.max(guard.last_pass);
        let mut partial: Option<String> = None;
        if guard.stream_time - guard.last_update_time >= needed {
            let mut out_ptr: *mut TranscriptC = std::ptr::null_mut();
            let t0 = Instant::now();
            let rc_tr = {
                let api = guard.api.as_ref().ok_or("Moonshine API not loaded")?;
                unsafe { (api.transcribe_stream)(handle, stream_handle, 0, &mut out_ptr) }
            };
            guard.last_pass = t0.elapsed().as_secs_f64();
            if rc_tr < 0 {
                let msg = guard.api.as_ref().unwrap().err_msg(rc_tr);
                return Err(msg);
            }
            guard.last_update_time = guard.stream_time;
            partial = Some(unsafe { extract_transcript_text(out_ptr) });
        }
        Ok(partial)
    }

    pub fn finish_stream(&self) -> Result<String, String> {
        let mut guard = self.inner.lock().map_err(|_| "Transcriber lock poisoned".to_string())?;
        let handle = guard.handle.ok_or("Transcriber not loaded")?;
        let stream_handle = guard.stream_handle.ok_or("Stream is not active")?;
        let res = {
            let api = guard.api.as_ref().ok_or("Moonshine API not loaded")?;
            let rc_stop = unsafe { (api.stop_stream)(handle, stream_handle) };
            if rc_stop < 0 {
                Err(api.err_msg(rc_stop))
            } else {
                let mut out_ptr: *mut TranscriptC = std::ptr::null_mut();
                let rc_tr =
                    unsafe { (api.transcribe_stream)(handle, stream_handle, 0, &mut out_ptr) };
                if rc_tr < 0 {
                    Err(api.err_msg(rc_tr))
                } else {
                    Ok(unsafe { extract_transcript_text(out_ptr) })
                }
            }
        };
        free_stream_locked(&mut guard, false);
        res
    }

    pub fn abort_stream(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            free_stream_locked(&mut guard, true);
        }
    }

    /// Free the model handle (and any dictation stream) but keep the DLL mapped, so a
    /// later `load()` is cheap. Used to avoid two resident models during Conversation Mode.
    pub fn unload(&self) {
        self.close();
    }

    pub fn close(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            free_stream_locked(&mut guard, true);
            let h_opt = guard.handle.take();
            if let (Some(ref api), Some(h)) = (&guard.api, h_opt) {
                unsafe {
                    (api.free_transcriber)(h);
                }
            }
        }
    }
}

fn free_stream_locked(guard: &mut TranscriberInner, stop_first: bool) {
    if let (Some(ref api), Some(h), Some(sh)) = (&guard.api, guard.handle, guard.stream_handle.take()) {
        unsafe {
            if stop_first {
                let _ = (api.stop_stream)(h, sh);
            }
            let _ = (api.free_stream)(h, sh);
        }
    }
    guard.stream_time = 0.0;
    guard.last_update_time = 0.0;
    guard.last_pass = 0.0;
    // keep unused field cleanly referenced
    let _ = &guard.preload_error;
}

// Keep unused Path/c_void import warnings clean if needed
#[allow(dead_code)]
fn _check_types(_: &Path, _: *const c_void) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::read_pcm_wav;
    use std::mem::size_of;

    #[test]
    fn moonshine_c_struct_sizes_match_win64_abi() {
        assert_eq!(size_of::<TranscriptWordC>(), 24);
        assert_eq!(size_of::<SpeakerSpanC>(), 40);
        assert_eq!(size_of::<TranscriptLineC>(), 88);
        assert_eq!(size_of::<TranscriptC>(), 16);
        assert_eq!(size_of::<TranscriberOptionC>(), 16);
    }

    #[test]
    fn unload_when_not_loaded_is_a_noop() {
        let tr = MoonshineTranscriber::new(Some("Z:/definitely/missing"), DEFAULT_MODEL_ARCH);
        assert!(!tr.is_loaded());
        tr.unload();
        tr.unload();
        assert!(!tr.is_loaded());
        assert!(tr.load().is_err());
    }

    #[test]
    fn unload_frees_handle_and_load_recovers() {
        let tr = MoonshineTranscriber::new(None, DEFAULT_MODEL_ARCH);
        if !tr.is_model_ready() || std::env::var("LOCALDICTATE_MOONSHINE_DLL").is_err() {
            return; // needs model + staged DLLs (see R04 stage dir); skipped otherwise
        }
        tr.load().unwrap();
        assert!(tr.is_loaded());
        tr.unload();
        assert!(!tr.is_loaded());
        tr.load().unwrap();
        assert!(tr.is_loaded());
        tr.close();
    }

    #[test]
    fn offline_moonshine_batch_and_streaming_match() {
        let wav = std::env::var("LOCALDICTATE_TEST_WAV")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| {
                let p = PathBuf::from("scratch").join("test_speech.wav");
                if p.is_file() {
                    Some(p)
                } else {
                    None
                }
            });
        let Some(wav) = wav else {
            return;
        };
        let tr = MoonshineTranscriber::new(None, DEFAULT_MODEL_ARCH);
        assert!(tr.is_model_ready(), "Moonshine Small Streaming model must be present");
        let pcm = read_pcm_wav(&wav, 16000, 1, 2).unwrap();

        let batch = tr.transcribe_pcm16(&pcm, 16000).unwrap();
        assert!(batch.to_lowercase().contains("hello"));
        assert!(batch.to_lowercase().contains("offline"));
        assert!(batch.to_lowercase().contains("speech"));

        tr.start_stream(0.25).unwrap();
        let mut partials = Vec::new();
        for chunk in pcm.chunks(1600) {
            if let Some(p) = tr.push_pcm_chunk(chunk, 16000).unwrap() {
                partials.push(p);
            }
        }
        assert!(
            !partials.is_empty(),
            "Expected at least one partial transcript emission during streaming"
        );
        let streamed = tr.finish_stream().unwrap();
        assert!(streamed.to_lowercase().contains("hello"));
        assert!(streamed.to_lowercase().contains("offline"));
        assert!(streamed.to_lowercase().contains("speech"));
        tr.close();
    }
}
