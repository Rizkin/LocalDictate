//! The speech engines Dictation can use, and which dictation modes each one supports.
//! Moonshine streams natively. Parakeet and Whisper are batch models: `BatchEngine` buffers
//! the recording and transcribes once on stop, so `app.rs` drives all three the same way.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::config::DictateConfig;
use crate::conversation::backend::DictationResidency;
use crate::conversation::backend_inproc::{InProcBackend, InProcConfig};
use crate::moonshine::MoonshineTranscriber;
use crate::parakeet::{resolve_parakeet_dir_in, ParakeetModel};
use crate::text::DictationMode;
use crate::whisper::WhisperSidecar;

pub const DEFAULT_ENGINE: &str = "moonshine-small";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub arch_label: String,
    pub runtime_label: &'static str,
    pub mode_label: &'static str,
}

/// Size of a model folder in MiB, cached per path (Settings refreshes often).
pub fn model_size_mib(dir: &std::path::Path) -> Option<f64> {
    use std::collections::HashMap;
    static CACHE: std::sync::OnceLock<Mutex<HashMap<PathBuf, f64>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(dir).copied()) {
        return Some(v);
    }
    let bytes = dir_bytes(dir, 3)?;
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if let Ok(mut c) = cache.lock() {
        c.insert(dir.to_path_buf(), mib);
    }
    Some(mib)
}

fn dir_bytes(dir: &std::path::Path, depth: u32) -> Option<u64> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut total = 0u64;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if md.is_file() {
            total += md.len();
        } else if md.is_dir() && depth > 0 {
            total += dir_bytes(&e.path(), depth - 1).unwrap_or(0);
        }
    }
    Some(total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    MoonshineSmall,
    ParakeetV2,
    WhisperMediumEn,
}

impl EngineKind {
    pub const ALL: [EngineKind; 3] = [Self::MoonshineSmall, Self::ParakeetV2, Self::WhisperMediumEn];

    /// Unknown ids fall back to Moonshine Small, so a stale config never bricks dictation.
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "parakeet-v2" => Self::ParakeetV2,
            "whisper-medium-en" => Self::WhisperMediumEn,
            _ => Self::MoonshineSmall,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::MoonshineSmall => "moonshine-small",
            Self::ParakeetV2 => "parakeet-v2",
            Self::WhisperMediumEn => "whisper-medium-en",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MoonshineSmall => "Moonshine Small (streaming)",
            Self::ParakeetV2 => "Parakeet TDT 0.6B v2",
            Self::WhisperMediumEn => "Whisper Medium.en (GPU)",
        }
    }

    /// Badges for the Settings model card. Everything here is per engine, never Moonshine's.
    pub fn info(self, moonshine_arch: u32) -> EngineInfo {
        match self {
            Self::MoonshineSmall => EngineInfo {
                arch_label: format!("Arch {moonshine_arch}"),
                runtime_label: "Quantized ORT CPU",
                mode_label: "Streaming",
            },
            Self::ParakeetV2 => EngineInfo {
                arch_label: "TDT 0.6B v2".to_string(),
                runtime_label: "ORT CPU",
                mode_label: "Batch",
            },
            Self::WhisperMediumEn => EngineInfo {
                arch_label: "Medium.en".to_string(),
                runtime_label: "CUDA GPU",
                mode_label: "Batch",
            },
        }
    }

    /// Whisper is limited to Voice to Text and Message. It is a GPU sidecar, which cannot
    /// serve Conversation Mode's two live sources.
    pub fn allows_mode(self, mode: DictationMode) -> bool {
        match self {
            Self::MoonshineSmall | Self::ParakeetV2 => true,
            Self::WhisperMediumEn => matches!(mode, DictationMode::VoiceToText | DictationMode::Message),
        }
    }

    /// Mode to fall back to when the active one is locked.
    pub fn coerce_mode(self, mode: DictationMode) -> DictationMode {
        if self.allows_mode(mode) {
            mode
        } else {
            DictationMode::VoiceToText
        }
    }

    /// The next unlocked mode after `mode`, for the change-mode hotkey.
    pub fn next_mode(self, mode: DictationMode) -> DictationMode {
        let mut next = mode.next();
        for _ in 0..5 {
            if self.allows_mode(next) {
                return next;
            }
            next = next.next();
        }
        DictationMode::VoiceToText
    }
}

/// What `app.rs` needs from a speech engine. The streaming calls are a no-op for batch engines.
pub trait SpeechEngine: DictationResidency + Send + Sync {
    fn kind(&self) -> EngineKind;
    /// Where the model lives, for the settings panel.
    fn describe(&self) -> String;
    /// Conversation Mode backend for this engine. None when the engine cannot serve it.
    fn conversation_backend(&self, cfg: InProcConfig) -> Option<InProcBackend>;
    fn is_model_ready(&self) -> bool;
    fn load(&self) -> Result<(), String>;
    fn preload_async(&self) -> JoinHandle<()>;
    fn transcribe_pcm16(&self, pcm: &[u8], sample_rate: u32) -> Result<String, String>;
    fn start_stream(&self, update_interval: f64) -> Result<(), String>;
    fn push_pcm_chunk(&self, pcm: &[u8], sample_rate: u32) -> Result<Option<String>, String>;
    fn finish_stream(&self) -> Result<String, String>;
    fn abort_stream(&self);
    fn close(&self);
}

impl SpeechEngine for MoonshineTranscriber {
    fn kind(&self) -> EngineKind {
        EngineKind::MoonshineSmall
    }
    fn describe(&self) -> String {
        self.model_path.to_string_lossy().into_owned()
    }
    fn conversation_backend(&self, cfg: InProcConfig) -> Option<InProcBackend> {
        Some(InProcBackend::moonshine(self.model_path.clone(), self.model_arch, cfg))
    }
    fn is_model_ready(&self) -> bool {
        MoonshineTranscriber::is_model_ready(self)
    }
    fn load(&self) -> Result<(), String> {
        MoonshineTranscriber::load(self)
    }
    fn preload_async(&self) -> JoinHandle<()> {
        MoonshineTranscriber::preload_async(self)
    }
    fn transcribe_pcm16(&self, pcm: &[u8], sample_rate: u32) -> Result<String, String> {
        MoonshineTranscriber::transcribe_pcm16(self, pcm, sample_rate)
    }
    fn start_stream(&self, update_interval: f64) -> Result<(), String> {
        MoonshineTranscriber::start_stream(self, update_interval)
    }
    fn push_pcm_chunk(&self, pcm: &[u8], sample_rate: u32) -> Result<Option<String>, String> {
        MoonshineTranscriber::push_pcm_chunk(self, pcm, sample_rate)
    }
    fn finish_stream(&self) -> Result<String, String> {
        MoonshineTranscriber::finish_stream(self)
    }
    fn abort_stream(&self) {
        MoonshineTranscriber::abort_stream(self)
    }
    fn close(&self) {
        MoonshineTranscriber::close(self)
    }
}

/// A model that transcribes a finished 16 kHz mono PCM16 clip.
pub trait BatchModel: Send {
    fn is_ready(&self) -> bool;
    fn is_loaded(&self) -> bool;
    fn describe(&self) -> String;
    fn load(&mut self) -> Result<(), String>;
    fn transcribe(&mut self, pcm16: &[u8]) -> Result<String, String>;
    fn unload(&mut self);
}

struct BatchShared {
    kind: EngineKind,
    model: Mutex<Box<dyn BatchModel>>,
    recording: Mutex<Option<Vec<u8>>>,
    conversation_dir: Option<PathBuf>,
}

pub struct BatchEngine {
    shared: Arc<BatchShared>,
}

impl BatchEngine {
    pub fn new(kind: EngineKind, model: Box<dyn BatchModel>) -> Self {
        Self::with_conversation(kind, model, None)
    }

    /// `conversation_dir` is the model folder Conversation Mode loads its own copy from.
    pub fn with_conversation(kind: EngineKind, model: Box<dyn BatchModel>, conversation_dir: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::new(BatchShared {
                kind,
                model: Mutex::new(model),
                recording: Mutex::new(None),
                conversation_dir,
            }),
        }
    }
}

fn require_16k(rate: u32, who: &str) -> Result<(), String> {
    if rate == 16_000 {
        Ok(())
    } else {
        Err(format!("{who} requires 16000 Hz audio, got {rate}"))
    }
}

impl BatchShared {
    fn lock_model(&self) -> Result<std::sync::MutexGuard<'_, Box<dyn BatchModel>>, String> {
        self.model.lock().map_err(|_| "Speech model lock poisoned".to_string())
    }
}

impl DictationResidency for BatchEngine {
    fn unload(&self) {
        if let Ok(mut m) = self.shared.model.lock() {
            m.unload();
        }
    }
    fn is_loaded(&self) -> bool {
        self.shared.model.lock().map(|m| m.is_loaded()).unwrap_or(false)
    }
    fn restore(&self) {
        let _ = SpeechEngine::preload_async(self);
    }
}

impl SpeechEngine for BatchEngine {
    fn kind(&self) -> EngineKind {
        self.shared.kind
    }
    fn describe(&self) -> String {
        self.shared.model.lock().map(|m| m.describe()).unwrap_or_default()
    }
    fn conversation_backend(&self, cfg: InProcConfig) -> Option<InProcBackend> {
        self.shared.conversation_dir.clone().map(|dir| InProcBackend::parakeet(dir, cfg))
    }
    fn is_model_ready(&self) -> bool {
        self.shared.model.lock().map(|m| m.is_ready()).unwrap_or(false)
    }
    fn load(&self) -> Result<(), String> {
        self.shared.lock_model()?.load()
    }
    fn preload_async(&self) -> JoinHandle<()> {
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("localdictate-preload".to_string())
            .spawn(move || {
                if let Ok(mut m) = shared.model.lock() {
                    let _ = m.load();
                }
            })
            .unwrap_or_else(|_| thread::spawn(|| {}))
    }
    fn transcribe_pcm16(&self, pcm: &[u8], sample_rate: u32) -> Result<String, String> {
        require_16k(sample_rate, self.shared.kind.label())?;
        self.shared.lock_model()?.transcribe(pcm)
    }
    fn start_stream(&self, _update_interval: f64) -> Result<(), String> {
        *self.shared.recording.lock().map_err(|_| "Recording lock poisoned".to_string())? = Some(Vec::new());
        Ok(())
    }
    fn push_pcm_chunk(&self, pcm: &[u8], sample_rate: u32) -> Result<Option<String>, String> {
        require_16k(sample_rate, self.shared.kind.label())?;
        if let Some(buf) = self.shared.recording.lock().map_err(|_| "Recording lock poisoned".to_string())?.as_mut() {
            buf.extend_from_slice(pcm);
        }
        Ok(None)
    }
    fn finish_stream(&self) -> Result<String, String> {
        let clip = self
            .shared
            .recording
            .lock()
            .map_err(|_| "Recording lock poisoned".to_string())?
            .take()
            .ok_or("Stream is not active")?;
        self.shared.lock_model()?.transcribe(&clip)
    }
    fn abort_stream(&self) {
        if let Ok(mut r) = self.shared.recording.lock() {
            *r = None;
        }
    }
    fn close(&self) {
        self.abort_stream();
        DictationResidency::unload(self);
    }
}

pub fn build_engine(cfg: &DictateConfig) -> Arc<dyn SpeechEngine> {
    let kind = EngineKind::from_id(&cfg.engine);
    match kind {
        EngineKind::MoonshineSmall => {
            let override_path = (!cfg.model_path.trim().is_empty()).then_some(cfg.model_path.as_str());
            Arc::new(MoonshineTranscriber::new_in(override_path, &cfg.models_dir, cfg.model_arch))
        }
        EngineKind::ParakeetV2 => {
            let dir = resolve_parakeet_dir_in(&cfg.parakeet_model_dir, &cfg.models_dir);
            Arc::new(BatchEngine::with_conversation(kind, Box::new(ParakeetModel::new(dir.clone())), Some(dir)))
        }
        EngineKind::WhisperMediumEn => Arc::new(BatchEngine::new(
            kind,
            Box::new(WhisperSidecar::new(&cfg.whisper_model_dir, &cfg.models_dir, &cfg.whisper_python)),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DictationMode::*;

    struct Echo(Vec<usize>);
    impl BatchModel for Echo {
        fn is_ready(&self) -> bool { true }
        fn is_loaded(&self) -> bool { true }
        fn describe(&self) -> String { "echo".into() }
        fn load(&mut self) -> Result<(), String> { Ok(()) }
        fn transcribe(&mut self, pcm: &[u8]) -> Result<String, String> {
            self.0.push(pcm.len());
            Ok(format!("{} bytes", pcm.len()))
        }
        fn unload(&mut self) {}
    }

    #[test]
    fn badges_are_per_engine_and_never_borrow_moonshine_labels() {
        let m = EngineKind::MoonshineSmall.info(4);
        assert_eq!((m.arch_label.as_str(), m.runtime_label, m.mode_label), ("Arch 4", "Quantized ORT CPU", "Streaming"));
        let p = EngineKind::ParakeetV2.info(4);
        assert_eq!((p.runtime_label, p.mode_label), ("ORT CPU", "Batch"));
        assert!(!p.arch_label.contains("Arch 4"));
        let w = EngineKind::WhisperMediumEn.info(4);
        assert_eq!((w.runtime_label, w.mode_label), ("CUDA GPU", "Batch"));
    }

    #[test]
    fn model_size_sums_nested_files_and_is_none_for_missing_dir() {
        let t = std::env::temp_dir().join(format!("ld_size_{}", std::process::id()));
        std::fs::create_dir_all(t.join("sub")).unwrap();
        std::fs::write(t.join("a.bin"), vec![0u8; 1024 * 1024]).unwrap();
        std::fs::write(t.join("sub").join("b.bin"), vec![0u8; 1024 * 1024]).unwrap();
        assert!((model_size_mib(&t).unwrap() - 2.0).abs() < 0.001);
        assert!(model_size_mib(&t.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn whisper_allows_only_modes_one_and_two() {
        let k = EngineKind::WhisperMediumEn;
        assert!(k.allows_mode(VoiceToText) && k.allows_mode(Message));
        assert!(!k.allows_mode(Code) && !k.allows_mode(Custom) && !k.allows_mode(Conversation));
    }

    #[test]
    fn parakeet_and_moonshine_allow_every_mode() {
        for k in [EngineKind::MoonshineSmall, EngineKind::ParakeetV2] {
            assert!([VoiceToText, Message, Code, Custom, Conversation].iter().all(|m| k.allows_mode(*m)));
        }
    }

    #[test]
    fn mode_cycle_skips_locked_modes_and_coerces() {
        let k = EngineKind::WhisperMediumEn;
        assert_eq!(k.next_mode(VoiceToText), Message);
        assert_eq!(k.next_mode(Message), VoiceToText);
        assert_eq!(k.coerce_mode(Code), VoiceToText);
        assert_eq!(k.coerce_mode(Message), Message);
        assert_eq!(EngineKind::ParakeetV2.next_mode(Custom), Conversation);
        assert_eq!(EngineKind::MoonshineSmall.next_mode(Custom), Conversation);
    }

    #[test]
    fn ids_roundtrip_and_unknown_falls_back() {
        for k in EngineKind::ALL {
            assert_eq!(EngineKind::from_id(k.id()), k);
        }
        assert_eq!(EngineKind::from_id("nonsense"), EngineKind::MoonshineSmall);
    }

    #[test]
    fn batch_engine_buffers_chunks_and_transcribes_once_on_finish() {
        let eng = BatchEngine::new(EngineKind::ParakeetV2, Box::new(Echo(vec![])));
        eng.start_stream(0.35).unwrap();
        assert_eq!(eng.push_pcm_chunk(&[0u8; 3200], 16_000).unwrap(), None);
        assert_eq!(eng.push_pcm_chunk(&[0u8; 1600], 16_000).unwrap(), None);
        assert_eq!(eng.finish_stream().unwrap(), "4800 bytes");
        assert!(eng.finish_stream().is_err(), "second finish has no active stream");
        eng.start_stream(0.35).unwrap();
        eng.abort_stream();
        assert!(eng.finish_stream().is_err());
        assert!(eng.push_pcm_chunk(&[0u8; 10], 8_000).is_err());
    }
}
