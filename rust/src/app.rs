use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex, RwLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::audio::{
    buffer_duration, frame_count, list_input_devices, read_pcm_wav, MicLevelMonitor,
    WindowsMicRecorder,
};
use crate::config::{load_config, save_config, DictateConfig};
use crate::conversation::backend::DictationResidency;
use crate::conversation::backend_inproc::InProcConfig;
use crate::conversation::controller::{new_session_id, PipelineDeps};
use crate::conversation::{store, CaptureConfig, ConversationController, CpalProvider};
use crate::history::HistoryStore;
use crate::hotkey_hook::{KeyboardHookManager, ShortcutConfig};
use crate::engine::{build_engine, EngineKind, SpeechEngine};
use crate::platform::{paste_text, Callback, GlobalHotkeyListener, SystemTrayIcon};
use crate::state::{can_transition, AppState};
use crate::text::{DictationMode, TranscriptCleaner};

#[derive(Debug, Clone)]
pub struct AudioStats {
    pub bytes: usize,
    pub frames: usize,
    pub duration_seconds: f64,
}

struct StreamPipeline {
    tx: mpsc::Sender<Vec<u8>>,
    worker: JoinHandle<()>,
    error: Arc<Mutex<Option<String>>>,
}

pub struct LocalDictateApp {
    pub config: DictateConfig,
    live_config: Mutex<DictateConfig>,
    config_path: Mutex<Option<PathBuf>>,
    engine: RwLock<Arc<dyn SpeechEngine>>,
    pub recorder: Arc<WindowsMicRecorder>,
    active_recorder: Mutex<Arc<WindowsMicRecorder>>,
    pub cleaner: TranscriptCleaner,
    pub history: Arc<HistoryStore>,
    pub mic_monitor: Arc<MicLevelMonitor>,
    kb_hook: Mutex<Option<Arc<KeyboardHookManager>>>,
    partial_text: Arc<Mutex<String>>,
    is_ptt_recording: AtomicBool,
    mic_testing: AtomicBool,
    dictation_testing: AtomicBool,
    capturing_shortcut_field: Mutex<Option<String>>,
    last_self_test: Mutex<Option<serde_json::Value>>,
    state: Mutex<AppState>,
    last_error: Mutex<Option<String>>,
    last_audio_stats: Mutex<Option<AudioStats>>,
    stop_flag: AtomicBool,
    tray: Mutex<Option<Arc<SystemTrayIcon>>>,
    hotkey: Mutex<Option<Arc<GlobalHotkeyListener>>>,
    stream_pipe: Mutex<Option<StreamPipeline>>,
    conversation_active: Arc<AtomicBool>,
    pub conversation: Arc<ConversationController>,
}

impl LocalDictateApp {
    pub fn new(config: DictateConfig) -> Result<Self, String> {
        config.validate()?;
        let mut config = config;
        let kind = EngineKind::from_id(&config.engine);
        config.engine = kind.id().to_string();
        config.active_mode = kind
            .coerce_mode(DictationMode::from_str_id(&config.active_mode))
            .as_str_id()
            .to_string();
        let engine = build_engine(&config);
        let recorder = Arc::new(WindowsMicRecorder::with_device_name(
            config.sample_rate,
            config.channels,
            config.sample_width,
            config.device_index,
            config.max_seconds,
            50,
            config.input_device_name.clone(),
        )?);
        let conversation_active = Arc::new(AtomicBool::new(false));
        let conversation = Arc::new(ConversationController::new(
            Arc::new(CpalProvider),
            Arc::clone(&conversation_active),
        ));
        let cleaner = TranscriptCleaner {
            fillers: config.fillers.clone(),
            vocabulary: config.vocabulary.clone(),
            ensure_punctuation: config.ensure_punctuation,
        };
        Ok(Self {
            live_config: Mutex::new(config.clone()),
            config_path: Mutex::new(None),
            config,
            engine: RwLock::new(engine),
            active_recorder: Mutex::new(Arc::clone(&recorder)),
            recorder,
            cleaner,
            history: Arc::new(HistoryStore::new()),
            mic_monitor: Arc::new(MicLevelMonitor::new()),
            kb_hook: Mutex::new(None),
            partial_text: Arc::new(Mutex::new(String::new())),
            is_ptt_recording: AtomicBool::new(false),
            mic_testing: AtomicBool::new(false),
            dictation_testing: AtomicBool::new(false),
            capturing_shortcut_field: Mutex::new(None),
            last_self_test: Mutex::new(None),
            state: Mutex::new(AppState::Idle),
            last_error: Mutex::new(None),
            last_audio_stats: Mutex::new(None),
            stop_flag: AtomicBool::new(false),
            tray: Mutex::new(None),
            hotkey: Mutex::new(None),
            stream_pipe: Mutex::new(None),
            conversation_active,
            conversation,
        })
    }

    pub fn live_config(&self) -> DictateConfig {
        self.live_config.lock().unwrap().clone()
    }

    pub fn set_config_path(&self, path: Option<PathBuf>) {
        *self.config_path.lock().unwrap() = path;
    }

    pub fn config_path(&self) -> Option<PathBuf> {
        self.config_path.lock().unwrap().clone()
    }

    pub fn current_recorder(&self) -> Arc<WindowsMicRecorder> {
        Arc::clone(&self.active_recorder.lock().unwrap())
    }

    pub fn set_kb_hook(&self, hook: Option<Arc<KeyboardHookManager>>) {
        *self.kb_hook.lock().unwrap() = hook;
    }

    pub fn kb_hook(&self) -> Option<Arc<KeyboardHookManager>> {
        self.kb_hook.lock().unwrap().clone()
    }

    pub fn set_tray(&self, tray: Option<Arc<SystemTrayIcon>>) {
        *self.tray.lock().unwrap() = tray;
    }

    pub fn partial_text(&self) -> String {
        self.partial_text.lock().unwrap().clone()
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    pub fn set_last_error(&self, err: Option<String>) {
        *self.last_error.lock().unwrap() = err;
    }

    pub fn clear_last_error(&self) {
        *self.last_error.lock().unwrap() = None;
    }

    pub fn engine(&self) -> Arc<dyn SpeechEngine> {
        Arc::clone(&self.engine.read().unwrap())
    }

    /// Swap the speech engine. Frees the old model first so two are never resident.
    pub fn switch_engine(&self, cfg: &DictateConfig) {
        let next = build_engine(cfg);
        let prev = std::mem::replace(&mut *self.engine.write().unwrap(), Arc::clone(&next));
        prev.close();
        let _ = next.preload_async();
    }

    pub fn is_ptt_recording(&self) -> bool {
        self.is_ptt_recording.load(Ordering::SeqCst)
    }

    pub fn is_mic_testing(&self) -> bool {
        self.mic_testing.load(Ordering::SeqCst)
    }

    /// True while Conversation Mode owns the audio devices.
    pub fn conversation_active(&self) -> bool {
        self.conversation_active.load(Ordering::SeqCst)
    }

    /// Start Conversation Mode: capture + in-process Moonshine backend + segment store.
    pub fn start_conversation(&self) -> Result<(), String> {
        let engine = self.engine();
        if !engine.is_model_ready() {
            return Err("Speech model not found. Install the model first.".to_string());
        }
        let Some(backend) = engine.conversation_backend(InProcConfig::default()) else {
            return Err(format!("Conversation Mode is not available with {}", engine.kind().label()));
        };
        let residency: Arc<dyn DictationResidency + Send + Sync> = engine;
        self.conversation.start_session(
            CaptureConfig::default(),
            PipelineDeps {
                backend: Box::new(backend),
                residency,
                store_root: store::default_root(),
                fallback_root: std::env::temp_dir().join("LocalDictate").join("conversations"),
                segment_ms: store::SEGMENT_MS,
                session_id: new_session_id(),
            },
        )
    }

    pub fn set_conversation_active(&self, active: bool) {
        self.conversation_active.store(active, Ordering::SeqCst);
    }

    pub fn set_mic_testing(&self, active: bool) {
        if active && self.conversation_active() {
            return;
        }
        self.mic_testing.store(active, Ordering::SeqCst);
    }

    pub fn is_dictation_testing(&self) -> bool {
        self.dictation_testing.load(Ordering::SeqCst)
    }

    pub fn set_dictation_testing(&self, active: bool) {
        if active && self.conversation_active() {
            return;
        }
        self.dictation_testing.store(active, Ordering::SeqCst);
    }

    pub fn capturing_shortcut_field(&self) -> Option<String> {
        self.capturing_shortcut_field.lock().unwrap().clone()
    }

    pub fn set_capturing_shortcut_field(&self, field: Option<String>) {
        *self.capturing_shortcut_field.lock().unwrap() = field;
    }

    pub fn current_levels(&self) -> Vec<f32> {
        self.current_recorder().latest_levels()
    }

    pub fn last_self_test(&self) -> Option<serde_json::Value> {
        self.last_self_test.lock().unwrap().clone()
    }

    pub fn model_status_str(&self) -> &'static str {
        if self.engine().is_loaded() {
            "loaded"
        } else if self.engine().is_model_ready() {
            "ready"
        } else {
            "not_found"
        }
    }

    pub fn update_live_config(&self, mut new_cfg: DictateConfig) -> Result<(), String> {
        if new_cfg.toggle_hotkey.trim().is_empty() && !new_cfg.hotkey.trim().is_empty() {
            new_cfg.toggle_hotkey = new_cfg.hotkey.clone();
        } else if !new_cfg.toggle_hotkey.trim().is_empty() {
            new_cfg.hotkey = new_cfg.toggle_hotkey.clone();
        }
        if new_cfg.hotkey.trim().is_empty() {
            new_cfg.hotkey = crate::config::DEFAULT_HOTKEY.to_string();
        }
        new_cfg.validate()?;

        let prev = self.live_config();
        let kind = EngineKind::from_id(&new_cfg.engine);
        new_cfg.engine = kind.id().to_string();
        let mode = DictationMode::from_str_id(&new_cfg.active_mode);
        new_cfg.active_mode = kind.coerce_mode(mode).as_str_id().to_string();
        let engine_changed = EngineKind::from_id(&prev.engine) != kind
            || prev.model_path != new_cfg.model_path
            || prev.model_arch != new_cfg.model_arch
            || prev.models_dir != new_cfg.models_dir
            || prev.parakeet_model_dir != new_cfg.parakeet_model_dir
            || prev.whisper_model_dir != new_cfg.whisper_model_dir
            || prev.whisper_python != new_cfg.whisper_python;
        if engine_changed && (self.state() != AppState::Idle || self.conversation_active()) {
            return Err("Finish dictation before switching the speech model".to_string());
        }
        let audio_changed = prev.input_device_name != new_cfg.input_device_name
            || prev.device_index != new_cfg.device_index
            || (prev.max_seconds - new_cfg.max_seconds).abs() > f64::EPSILON
            || prev.sample_rate != new_cfg.sample_rate
            || prev.channels != new_cfg.channels
            || prev.sample_width != new_cfg.sample_width;

        if audio_changed && self.state() == AppState::Idle {
            let rebuilt = Arc::new(WindowsMicRecorder::with_device_name(
                new_cfg.sample_rate,
                new_cfg.channels,
                new_cfg.sample_width,
                new_cfg.device_index,
                new_cfg.max_seconds,
                50,
                new_cfg.input_device_name.clone(),
            )?);
            *self.active_recorder.lock().unwrap() = rebuilt;
        }

        if let Some(hook) = self.kb_hook() {
            let sc = ShortcutConfig::from_strings(
                &new_cfg.push_to_talk_hotkey,
                &new_cfg.toggle_hotkey,
                &new_cfg.cancel_hotkey,
                &new_cfg.change_mode_hotkey,
            )?;
            hook.update_shortcuts(sc);
        }

        if let Some(path) = self.config_path() {
            save_config(&new_cfg, &path)?;
        }
        *self.live_config.lock().unwrap() = new_cfg.clone();
        if engine_changed {
            self.switch_engine(&new_cfg);
        }
        Ok(())
    }

    pub fn run_self_test(&self) -> serde_json::Value {
        let t0 = Instant::now();
        let res = (|| -> Result<String, String> {
            self.engine().load()?;
            let silence = vec![0u8; 3200];
            self.engine().start_stream(0.25)?;
            let _ = self.engine().push_pcm_chunk(&silence, 16_000)?;
            let out = self.engine().finish_stream()?;
            Ok(out)
        })();
        let latency_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        let payload = match res {
            Ok(_) => serde_json::json!({
                "ok": true,
                "latency_ms": latency_ms,
                "message": "Moonshine Small Streaming ONNX CPU session & stream cycle verified offline."
            }),
            Err(e) => serde_json::json!({
                "ok": false,
                "latency_ms": latency_ms,
                "message": e
            }),
        };
        *self.last_self_test.lock().unwrap() = Some(payload.clone());
        payload
    }

    pub fn state(&self) -> AppState {
        *self.state.lock().unwrap()
    }

    pub fn last_audio_stats(&self) -> Option<AudioStats> {
        self.last_audio_stats.lock().unwrap().clone()
    }

    fn update_tray_tooltip(&self, st: AppState) {
        if let Ok(guard) = self.tray.lock() {
            if let Some(ref tray) = *guard {
                tray.update_tooltip(&st.tooltip());
            }
        }
    }

    fn transition(&self, target: AppState) -> Result<(), String> {
        {
            let mut guard = self.state.lock().unwrap();
            if !can_transition(*guard, target) {
                return Err(format!(
                    "Invalid state transition: {} -> {}",
                    guard.as_str(),
                    target.as_str()
                ));
            }
            *guard = target;
        }
        self.update_tray_tooltip(target);
        Ok(())
    }

    fn begin_transcribing(&self) -> Result<(), String> {
        let mut entered_recording = false;
        {
            let mut guard = self.state.lock().unwrap();
            if *guard == AppState::Idle && can_transition(AppState::Idle, AppState::Recording) {
                *guard = AppState::Recording;
                entered_recording = true;
            }
            if !can_transition(*guard, AppState::Transcribing) {
                return Err(format!(
                    "Invalid state transition: {} -> TRANSCRIBING",
                    guard.as_str()
                ));
            }
            *guard = AppState::Transcribing;
        }
        if entered_recording {
            self.update_tray_tooltip(AppState::Recording);
        }
        self.update_tray_tooltip(AppState::Transcribing);
        Ok(())
    }

    fn recover_to_idle(&self, err_msg: &str) {
        self.is_ptt_recording.store(false, Ordering::SeqCst);
        self.dictation_testing.store(false, Ordering::SeqCst);
        if let Some(hook) = self.kb_hook() {
            hook.set_recording_active(false);
        }
        if let Ok(mut pt) = self.partial_text.lock() {
            pt.clear();
        }
        if let Ok(mut e) = self.last_error.lock() {
            *e = Some(err_msg.to_string());
        }
        if let Ok(mut guard) = self.state.lock() {
            if *guard != AppState::Error && can_transition(*guard, AppState::Error) {
                *guard = AppState::Error;
            }
            *guard = AppState::Idle;
        }
        self.update_tray_tooltip(AppState::Idle);
    }

    fn record_stats(&self, pcm_bytes: &[u8]) -> Result<AudioStats, String> {
        let cfg = self.live_config();
        let frames = frame_count(pcm_bytes.len(), cfg.channels, cfg.sample_width)?;
        let dur = buffer_duration(pcm_bytes.len(), cfg.sample_rate, cfg.channels, cfg.sample_width)?;
        let stats = AudioStats {
            bytes: pcm_bytes.len(),
            frames,
            duration_seconds: (dur * 10_000.0).round() / 10_000.0,
        };
        *self.last_audio_stats.lock().unwrap() = Some(stats.clone());
        Ok(stats)
    }

    pub fn process_audio(&self, pcm_bytes: &[u8], paste: bool) -> Result<String, String> {
        self.begin_transcribing()?;
        let cfg = self.live_config();
        let res: Result<String, String> = (|| {
            let stats = self.record_stats(pcm_bytes)?;
            let raw = self.engine().transcribe_pcm16(pcm_bytes, cfg.sample_rate)?;
            let cleaner = TranscriptCleaner {
                fillers: cfg.fillers.clone(),
                vocabulary: cfg.vocabulary.clone(),
                ensure_punctuation: cfg.ensure_punctuation,
            };
            let mode = DictationMode::from_str_id(&cfg.active_mode);
            let cleaned = cleaner.clean_for_mode(&raw, mode);
            if !cleaned.is_empty() {
                let _ = self
                    .history
                    .record(mode.as_str_id(), stats.duration_seconds, &cleaned);
            }
            if paste && !cleaned.is_empty() {
                self.transition(AppState::Pasting)?;
                paste_text(&cleaned, cfg.preserve_clipboard, 15, true)?;
            }
            self.transition(AppState::Idle)?;
            Ok(cleaned)
        })();
        if let Err(ref e) = res {
            self.recover_to_idle(e);
        }
        res
    }

    pub fn transcribe_wav(&self, path: &Path, paste: bool) -> Result<String, String> {
        let cfg = self.live_config();
        let pcm = read_pcm_wav(path, cfg.sample_rate, cfg.channels, cfg.sample_width)?;
        self.process_audio(&pcm, paste)
    }

    fn cleanup_stream_worker(&self) {
        self.current_recorder().set_chunk_callback(None);
        let pipe = self.stream_pipe.lock().unwrap().take();
        if let Some(p) = pipe {
            drop(p.tx);
            let _ = p.worker.join();
        }
        self.engine().abort_stream();
    }

    pub fn start_recording(&self, is_ptt: bool) -> Result<(), String> {
        if self.conversation_active() {
            return Err("Conversation Mode owns audio".to_string());
        }
        {
            let mut guard = self.state.lock().unwrap();
            if *guard != AppState::Idle || !can_transition(AppState::Idle, AppState::Recording) {
                return Ok(());
            }
            *guard = AppState::Recording;
        }
        self.is_ptt_recording.store(is_ptt, Ordering::SeqCst);
        self.clear_last_error();
        if let Ok(mut pt) = self.partial_text.lock() {
            pt.clear();
        }
        if let Some(hook) = self.kb_hook() {
            hook.set_recording_active(true);
        }
        self.update_tray_tooltip(AppState::Recording);

        if let Err(err) = self.engine().start_stream(0.35) {
            self.cleanup_stream_worker();
            self.recover_to_idle(&err);
            return Err(err);
        }

        let cfg = self.live_config();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let tr = self.engine();
        let sr = cfg.sample_rate;
        let err_arc = Arc::new(Mutex::new(None));
        let err_worker = Arc::clone(&err_arc);
        let partial_worker = Arc::clone(&self.partial_text);

        let worker = thread::Builder::new()
            .name("localdictate-stream".to_string())
            .spawn(move || {
                while let Ok(chunk) = rx.recv() {
                    match tr.push_pcm_chunk(&chunk, sr) {
                        Ok(Some(partial)) => {
                            let trimmed = partial.trim();
                            if !trimmed.is_empty() {
                                if let Ok(mut pt) = partial_worker.lock() {
                                    *pt = trimmed.to_string();
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            *err_worker.lock().unwrap() = Some(e);
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed spawning stream thread: {e}"))?;

        *self.stream_pipe.lock().unwrap() = Some(StreamPipeline {
            tx: tx.clone(),
            worker,
            error: err_arc,
        });
        let recorder = self.current_recorder();
        recorder.set_chunk_callback(Some(Arc::new(move |chunk| {
            let _ = tx.send(chunk.to_vec());
        })));
        if let Err(err) = recorder.start() {
            self.cleanup_stream_worker();
            self.recover_to_idle(&err);
            return Err(err);
        }
        Ok(())
    }

    pub fn stop_recording(&self) -> Result<String, String> {
        let auto_paste = self.live_config().auto_paste;
        self.stop_recording_with_paste(auto_paste)
    }

    pub fn stop_recording_with_paste(&self, allow_paste: bool) -> Result<String, String> {
        {
            let mut guard = self.state.lock().unwrap();
            if *guard != AppState::Recording || !can_transition(AppState::Recording, AppState::Transcribing) {
                return Ok(String::new());
            }
            *guard = AppState::Transcribing;
        }
        self.is_ptt_recording.store(false, Ordering::SeqCst);
        if let Some(hook) = self.kb_hook() {
            hook.set_recording_active(false);
        }
        self.update_tray_tooltip(AppState::Transcribing);

        let recorder = self.current_recorder();
        recorder.set_chunk_callback(None);
        let pcm = match recorder.stop() {
            Ok(p) => p,
            Err(err) => {
                self.cleanup_stream_worker();
                self.recover_to_idle(&err);
                return Err(err);
            }
        };

        let cfg = self.live_config();
        let pipe = self.stream_pipe.lock().unwrap().take();
        if let Some(p) = pipe {
            let res: Result<String, String> = (|| {
                let stats = self.record_stats(&pcm)?;
                drop(p.tx);
                let _ = p.worker.join();
                if let Some(ref e) = *p.error.lock().unwrap() {
                    return Err(e.clone());
                }
                let raw = self.engine().finish_stream()?;
                let cleaner = TranscriptCleaner {
                    fillers: cfg.fillers.clone(),
                    vocabulary: cfg.vocabulary.clone(),
                    ensure_punctuation: cfg.ensure_punctuation,
                };
                let mode = DictationMode::from_str_id(&cfg.active_mode);
                let cleaned = cleaner.clean_for_mode(&raw, mode);
                if !cleaned.is_empty() {
                    let _ = self
                        .history
                        .record(mode.as_str_id(), stats.duration_seconds, &cleaned);
                }
                if allow_paste && !cleaned.is_empty() {
                    self.transition(AppState::Pasting)?;
                    paste_text(&cleaned, cfg.preserve_clipboard, 15, true)?;
                }
                if let Ok(mut pt) = self.partial_text.lock() {
                    pt.clear();
                }
                self.dictation_testing.store(false, Ordering::SeqCst);
                self.transition(AppState::Idle)?;
                Ok(cleaned)
            })();
            if let Err(ref e) = res {
                self.engine().abort_stream();
                self.recover_to_idle(e);
            }
            res
        } else {
            self.recover_to_idle("Missing stream pipeline");
            Err("Missing stream pipeline".to_string())
        }
    }

    pub fn cancel_recording(&self) {
        self.is_ptt_recording.store(false, Ordering::SeqCst);
        self.dictation_testing.store(false, Ordering::SeqCst);
        if let Some(hook) = self.kb_hook() {
            hook.set_recording_active(false);
        }
        let should_stop = {
            let mut guard = self.state.lock().unwrap();
            if *guard == AppState::Recording && can_transition(AppState::Recording, AppState::Idle) {
                *guard = AppState::Idle;
                true
            } else {
                false
            }
        };
        if should_stop {
            let recorder = self.current_recorder();
            recorder.set_chunk_callback(None);
            let _ = recorder.stop();
            self.cleanup_stream_worker();
            if let Ok(mut pt) = self.partial_text.lock() {
                pt.clear();
            }
            self.update_tray_tooltip(AppState::Idle);
        }
    }

    pub fn toggle_recording(&self) -> Result<String, String> {
        let st = self.state();
        if st == AppState::Idle {
            self.start_recording(false)?;
            Ok(String::new())
        } else if st == AppState::Recording {
            self.stop_recording()
        } else {
            Ok(String::new())
        }
    }

    pub fn health_json(&self) -> String {
        let cfg_res = self.config.validate();
        let (cfg_valid, cfg_err) = match cfg_res {
            Ok(()) => (true, serde_json::Value::Null),
            Err(e) => (false, serde_json::Value::String(e)),
        };
        let devs = list_input_devices();
        let model_ready = self.engine().is_model_ready();
        let ok = cfg_valid && model_ready;
        let payload = serde_json::json!({
            "ok": ok,
            "state": self.state().as_str(),
            "config_valid": cfg_valid,
            "config_error": cfg_err,
            "model_ready": model_ready,
            "input_devices": devs.len(),
            "devices_error": serde_json::Value::Null
        });
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        self.stop_flag.store(false, Ordering::SeqCst);

        let app_toggle = Arc::clone(self);
        let on_toggle: Callback = Arc::new(move || {
            if let Err(err) = app_toggle.toggle_recording() {
                app_toggle.recover_to_idle(&err);
            }
        });
        let app_exit = Arc::clone(self);
        let on_exit: Callback = Arc::new(move || {
            app_exit.stop();
        });

        let tray = Arc::new(SystemTrayIcon::new(
            &self.state().tooltip(),
            Some(Arc::clone(&on_toggle)),
            Some(on_exit),
        ));
        tray.start()?;
        *self.tray.lock().unwrap() = Some(Arc::clone(&tray));

        let hk = Arc::new(GlobalHotkeyListener::new(&self.config.hotkey, on_toggle, 1)?);
        if let Err(e) = hk.start() {
            tray.stop();
            *self.tray.lock().unwrap() = None;
            return Err(e);
        }
        *self.hotkey.lock().unwrap() = Some(hk);

        let _ = self.engine().preload_async();
        Ok(())
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.mic_testing.store(false, Ordering::SeqCst);
        self.mic_monitor.stop();
        if let Some(kb) = self.kb_hook.lock().unwrap().take() {
            kb.stop();
        }
        if let Some(hk) = self.hotkey.lock().unwrap().take() {
            hk.stop();
        }
        if let Some(tray) = self.tray.lock().unwrap().take() {
            tray.stop();
        }
        let mut stopping_rec = false;
        {
            let mut guard = self.state.lock().unwrap();
            if *guard == AppState::Recording && can_transition(AppState::Recording, AppState::Error) {
                *guard = AppState::Error;
                stopping_rec = true;
            }
        }
        if stopping_rec {
            let _ = self.current_recorder().stop();
            self.cleanup_stream_worker();
            self.recover_to_idle("Recording stopped during shutdown");
        }
        self.conversation.stop();
        self.conversation.wait_finished(Duration::from_secs(40));
        self.engine().close();
    }

    pub fn run_forever(self: &Arc<Self>) -> Result<(), String> {
        self.start()?;
        while !self.stop_flag.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
        self.stop();
        Ok(())
    }
}

fn rss_mb() -> (f64, f64) {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            let ws = pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
            let peak = pmc.PeakWorkingSetSize as f64 / (1024.0 * 1024.0);
            ((ws * 100.0).round() / 100.0, (peak * 100.0).round() / 100.0)
        } else {
            (0.0, 0.0)
        }
    }
}

fn find_default_config() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p1 = dir.join("localdictate.config.json");
            if p1.is_file() {
                return Some(p1);
            }
            if let Some(parent) = dir.parent() {
                let p2 = parent.join("localdictate.config.json");
                if p2.is_file() {
                    return Some(p2);
                }
            }
        }
    }
    let cwd_cfg = PathBuf::from("localdictate.config.json");
    if cwd_cfg.is_file() {
        return Some(cwd_cfg);
    }
    // Installed copies save settings here (see gui::default_fallback_config_path).
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local_app)
            .join("LocalDictate")
            .join("localdictate.config.json");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn run_cli(args: &[String], default_run: bool) -> i32 {
    let mut cfg_path: Option<PathBuf> = None;
    let mut write_cfg_path: Option<PathBuf> = None;
    let mut wav_path: Option<PathBuf> = None;
    let mut bench_path: Option<PathBuf> = None;
    let mut test_mic_ms: Option<u64> = None;
    let mut smoke_exit_ms: Option<u64> = None;
    let mut do_check = false;
    let mut do_list = false;
    let mut do_paste = false;
    let mut do_run = false;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--config" if i + 1 < args.len() => {
                cfg_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--write-default-config" if i + 1 < args.len() => {
                write_cfg_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--transcribe-wav" if i + 1 < args.len() => {
                wav_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--benchmark-wav" if i + 1 < args.len() => {
                bench_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--test-mic-ms" if i + 1 < args.len() => {
                match args[i + 1].parse::<u64>() {
                    Ok(v) if v > 0 => test_mic_ms = Some(v),
                    _ => {
                        eprintln!("Invalid --test-mic-ms value: {}", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            }
            "--smoke-exit-ms" if i + 1 < args.len() => {
                match args[i + 1].parse::<u64>() {
                    Ok(v) if v > 0 => smoke_exit_ms = Some(v),
                    _ => {
                        eprintln!("Invalid --smoke-exit-ms value: {}", args[i + 1]);
                        return 2;
                    }
                }
                i += 2;
            }
            "--check" => {
                do_check = true;
                i += 1;
            }
            "--list-devices" => {
                do_list = true;
                i += 1;
            }
            "--paste" => {
                do_paste = true;
                i += 1;
            }
            "--run" => {
                do_run = true;
                i += 1;
            }
            "--help" | "-h" => {
                println!("Usage: localdictate [--config PATH] [--check] [--list-devices] [--test-mic-ms MS] [--write-default-config PATH] [--transcribe-wav PATH] [--benchmark-wav PATH] [--paste] [--run] [--smoke-exit-ms MS]");
                return 0;
            }
            other => {
                eprintln!("Unknown argument: {other}");
                return 2;
            }
        }
    }

    if let Some(path) = write_cfg_path {
        if let Err(e) = save_config(&DictateConfig::default(), &path) {
            eprintln!("{e}");
            return 1;
        }
        println!("Wrote default config to {}", path.display());
        return 0;
    }

    let instance_guard = if do_run || default_run {
        let name = crate::instance::instance_name();
        match crate::instance::InstanceGuard::acquire(&name) {
            Some(g) => Some(Arc::new(g)),
            None => {
                crate::instance::signal_running_instance(&name);
                eprintln!("LocalDictate is already running.");
                return crate::instance::ALREADY_RUNNING_EXIT_CODE;
            }
        }
    } else {
        None
    };

    let resolved_cfg = cfg_path.or_else(find_default_config);
    let config = match resolved_cfg {
        Some(ref p) => match load_config(p) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        },
        None => DictateConfig::default(),
    };

    if do_list {
        for dev in list_input_devices() {
            println!("[{}] {} ({} ch)", dev.index, dev.name, dev.channels);
        }
        return 0;
    }

    let app = match LocalDictateApp::new(config) {
        Ok(a) => Arc::new(a),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    app.set_config_path(resolved_cfg.clone());

    if let Some(ms) = test_mic_ms {
        let recorder = app.current_recorder();
        if let Err(e) = recorder.start() {
            let err_payload = serde_json::json!({
                "ok": false,
                "error": e,
                "bytes": 0,
                "frames": 0,
                "duration_seconds": 0.0,
                "max_level": 0.0,
                "levels_count": 0
            });
            println!("{}", serde_json::to_string_pretty(&err_payload).unwrap());
            return 1;
        }
        thread::sleep(Duration::from_millis(ms));
        match recorder.stop() {
            Ok(pcm) => {
                let levels = recorder.latest_levels();
                let max_level = levels.iter().copied().fold(0.0_f32, f32::max);
                let cfg = app.live_config();
                let frames = frame_count(pcm.len(), cfg.channels, cfg.sample_width).unwrap_or(0);
                let dur = buffer_duration(pcm.len(), cfg.sample_rate, cfg.channels, cfg.sample_width)
                    .unwrap_or(0.0);
                let ok = !pcm.is_empty();
                let report = serde_json::json!({
                    "ok": ok,
                    "bytes": pcm.len(),
                    "frames": frames,
                    "duration_seconds": (dur * 10_000.0).round() / 10_000.0,
                    "max_level": (max_level * 10_000.0).round() / 10_000.0,
                    "levels_count": levels.len()
                });
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
                return if ok { 0 } else { 1 };
            }
            Err(e) => {
                let err_payload = serde_json::json!({
                    "ok": false,
                    "error": e,
                    "bytes": 0,
                    "frames": 0,
                    "duration_seconds": 0.0,
                    "max_level": 0.0,
                    "levels_count": 0
                });
                println!("{}", serde_json::to_string_pretty(&err_payload).unwrap());
                return 1;
            }
        }
    }

    if do_check {
        let json = app.health_json();
        println!("{json}");
        let ok = serde_json::from_str::<serde_json::Value>(&json)
            .ok()
            .and_then(|v| v.get("ok").and_then(|b| b.as_bool()))
            .unwrap_or(false);
        return if ok { 0 } else { 1 };
    }

    if let Some(wav) = wav_path {
        match app.transcribe_wav(&wav, do_paste) {
            Ok(text) => {
                println!("{text}");
                return 0;
            }
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    }

    if let Some(wav) = bench_path {
        let (idle_rss, _) = rss_mb();
        let pcm = match read_pcm_wav(
            &wav,
            app.config.sample_rate,
            app.config.channels,
            app.config.sample_width,
        ) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        let t_load = Instant::now();
        if let Err(e) = app.engine().load() {
            eprintln!("{e}");
            return 1;
        }
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
        let _ = app.engine().transcribe_pcm16(&pcm, app.config.sample_rate);
        let t_batch = Instant::now();
        let batch_raw = app
            .engine()
            .transcribe_pcm16(&pcm, app.config.sample_rate)
            .unwrap_or_default();
        let batch_ms = t_batch.elapsed().as_secs_f64() * 1000.0;

        let _ = app.engine().start_stream(0.25);
        for ch in pcm.chunks(1600) {
            let _ = app.engine().push_pcm_chunk(ch, app.config.sample_rate);
        }
        let t_fin = Instant::now();
        let stream_raw = app.engine().finish_stream().unwrap_or_default();
        let stream_finish_ms = t_fin.elapsed().as_secs_f64() * 1000.0;
        let (_, peak_rss) = rss_mb();
        app.engine().close();

        let report = serde_json::json!({
            "rust_idle_rss_mb": idle_rss,
            "rust_peak_rss_mb": peak_rss,
            "rust_load_ms": (load_ms * 100.0).round() / 100.0,
            "rust_warm_batch_ms": (batch_ms * 100.0).round() / 100.0,
            "rust_stream_finish_ms": (stream_finish_ms * 100.0).round() / 100.0,
            "batch_clean": app.cleaner.clean(&batch_raw),
            "stream_clean": app.cleaner.clean(&stream_raw),
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return 0;
    }

    if do_run || default_run {
        if let Err(e) = crate::gui::run_gui_app(app, resolved_cfg, smoke_exit_ms, instance_guard) {
            eprintln!("{e}");
            return 1;
        }
        return 0;
    }

    println!("Usage: localdictate [--config PATH] [--check] [--list-devices] [--test-mic-ms MS] [--write-default-config PATH] [--transcribe-wav PATH] [--benchmark-wav PATH] [--paste] [--run] [--smoke-exit-ms MS]");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_live_config_update_and_cancel_recording() {
        let cfg = DictateConfig {
            auto_paste: false,
            ..Default::default()
        };
        let app = LocalDictateApp::new(cfg).unwrap();

        let tmp = std::env::temp_dir().join(format!(
            "localdictate_app_live_cfg_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        app.set_config_path(Some(tmp.clone()));

        let mut next = app.live_config();
        next.push_to_talk_hotkey = "alt+space".to_string();
        next.toggle_hotkey = ".".to_string();
        next.window_style = "mini".to_string();
        next.active_mode = "code".to_string();
        next.live_preview = false;
        app.update_live_config(next).unwrap();

        let reloaded = load_config(&tmp).unwrap();
        assert_eq!(reloaded.push_to_talk_hotkey, "alt+space");
        assert_eq!(reloaded.hotkey, ".");
        assert_eq!(reloaded.window_style, "mini");
        assert_eq!(reloaded.active_mode, "code");
        assert!(!reloaded.live_preview);

        // Cancel from Idle should cleanly keep state Idle and clear PTT flags.
        app.cancel_recording();
        assert_eq!(app.state(), AppState::Idle);
        assert!(!app.is_ptt_recording());
        assert!(matches!(app.model_status_str(), "loaded" | "ready" | "not_found"));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn conversation_lock_blocks_dictation_and_restores() {
        let app = LocalDictateApp::new(DictateConfig { auto_paste: false, ..Default::default() }).unwrap();
        app.set_conversation_active(true);
        assert!(app.start_recording(false).is_err());
        assert_eq!(app.state(), AppState::Idle);
        app.set_mic_testing(true);
        app.set_dictation_testing(true);
        assert!(!app.is_mic_testing());
        assert!(!app.is_dictation_testing());
        app.set_conversation_active(false);
        app.set_mic_testing(true);
        assert!(app.is_mic_testing());
        app.set_mic_testing(false);
    }
}
