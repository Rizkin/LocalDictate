use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::audio::{
    buffer_duration, frame_count, list_input_devices, read_pcm_wav, WindowsMicRecorder,
};
use crate::config::{load_config, save_config, DictateConfig};
use crate::moonshine::MoonshineTranscriber;
use crate::platform::{paste_text, Callback, GlobalHotkeyListener, SystemTrayIcon};
use crate::state::{can_transition, AppState};
use crate::text::TranscriptCleaner;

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
    pub transcriber: Arc<MoonshineTranscriber>,
    pub recorder: Arc<WindowsMicRecorder>,
    pub cleaner: TranscriptCleaner,
    state: Mutex<AppState>,
    last_error: Mutex<Option<String>>,
    last_audio_stats: Mutex<Option<AudioStats>>,
    stop_flag: AtomicBool,
    tray: Mutex<Option<Arc<SystemTrayIcon>>>,
    hotkey: Mutex<Option<Arc<GlobalHotkeyListener>>>,
    stream_pipe: Mutex<Option<StreamPipeline>>,
}

impl LocalDictateApp {
    pub fn new(config: DictateConfig) -> Result<Self, String> {
        config.validate()?;
        let model_override = if config.model_path.trim().is_empty() {
            None
        } else {
            Some(config.model_path.as_str())
        };
        let transcriber = Arc::new(MoonshineTranscriber::new(model_override, config.model_arch));
        let recorder = Arc::new(WindowsMicRecorder::new(
            config.sample_rate,
            config.channels,
            config.sample_width,
            config.device_index,
            config.max_seconds,
            50,
        )?);
        let cleaner = TranscriptCleaner {
            fillers: config.fillers.clone(),
            vocabulary: config.vocabulary.clone(),
            ensure_punctuation: config.ensure_punctuation,
        };
        Ok(Self {
            config,
            transcriber,
            recorder,
            cleaner,
            state: Mutex::new(AppState::Idle),
            last_error: Mutex::new(None),
            last_audio_stats: Mutex::new(None),
            stop_flag: AtomicBool::new(false),
            tray: Mutex::new(None),
            hotkey: Mutex::new(None),
            stream_pipe: Mutex::new(None),
        })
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

    fn record_stats(&self, pcm_bytes: &[u8]) -> Result<(), String> {
        let frames = frame_count(
            pcm_bytes.len(),
            self.config.channels,
            self.config.sample_width,
        )?;
        let dur = buffer_duration(
            pcm_bytes.len(),
            self.config.sample_rate,
            self.config.channels,
            self.config.sample_width,
        )?;
        *self.last_audio_stats.lock().unwrap() = Some(AudioStats {
            bytes: pcm_bytes.len(),
            frames,
            duration_seconds: (dur * 10_000.0).round() / 10_000.0,
        });
        Ok(())
    }

    pub fn process_audio(&self, pcm_bytes: &[u8], paste: bool) -> Result<String, String> {
        self.begin_transcribing()?;
        let res: Result<String, String> = (|| {
            self.record_stats(pcm_bytes)?;
            let raw = self
                .transcriber
                .transcribe_pcm16(pcm_bytes, self.config.sample_rate)?;
            let cleaned = self.cleaner.clean(&raw);
            if paste && !cleaned.is_empty() {
                self.transition(AppState::Pasting)?;
                paste_text(&cleaned, self.config.preserve_clipboard, 15, true)?;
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
        let pcm = read_pcm_wav(
            path,
            self.config.sample_rate,
            self.config.channels,
            self.config.sample_width,
        )?;
        self.process_audio(&pcm, paste)
    }

    fn cleanup_stream_worker(&self) {
        self.recorder.set_chunk_callback(None);
        let pipe = self.stream_pipe.lock().unwrap().take();
        if let Some(p) = pipe {
            drop(p.tx);
            let _ = p.worker.join();
        }
        self.transcriber.abort_stream();
    }

    pub fn toggle_recording(&self) -> Result<String, String> {
        let action;
        {
            let mut guard = self.state.lock().unwrap();
            if *guard == AppState::Idle && can_transition(AppState::Idle, AppState::Recording) {
                *guard = AppState::Recording;
                action = "start";
            } else if *guard == AppState::Recording
                && can_transition(AppState::Recording, AppState::Transcribing)
            {
                *guard = AppState::Transcribing;
                action = "stop";
            } else {
                return Ok(String::new());
            }
        }

        if action == "start" {
            self.update_tray_tooltip(AppState::Recording);
            if let Err(err) = self.transcriber.start_stream(0.35) {
                self.cleanup_stream_worker();
                self.recover_to_idle(&err);
                return Err(err);
            }

            let (tx, rx) = mpsc::channel::<Vec<u8>>();
            let tr = Arc::clone(&self.transcriber);
            let sr = self.config.sample_rate;
            let err_arc = Arc::new(Mutex::new(None));
            let err_worker = Arc::clone(&err_arc);

            let worker = thread::Builder::new()
                .name("localdictate-stream".to_string())
                .spawn(move || {
                    while let Ok(chunk) = rx.recv() {
                        if let Err(e) = tr.push_pcm_chunk(&chunk, sr) {
                            *err_worker.lock().unwrap() = Some(e);
                            break;
                        }
                    }
                })
                .map_err(|e| format!("Failed spawning stream thread: {e}"))?;

            *self.stream_pipe.lock().unwrap() = Some(StreamPipeline {
                tx: tx.clone(),
                worker,
                error: err_arc,
            });
            self.recorder.set_chunk_callback(Some(Arc::new(move |chunk| {
                let _ = tx.send(chunk.to_vec());
            })));
            if let Err(err) = self.recorder.start() {
                self.cleanup_stream_worker();
                self.recover_to_idle(&err);
                return Err(err);
            }
            return Ok(String::new());
        }

        self.update_tray_tooltip(AppState::Transcribing);
        self.recorder.set_chunk_callback(None);
        let pcm = match self.recorder.stop() {
            Ok(p) => p,
            Err(err) => {
                self.cleanup_stream_worker();
                self.recover_to_idle(&err);
                return Err(err);
            }
        };

        let pipe = self.stream_pipe.lock().unwrap().take();
        if let Some(p) = pipe {
            let res: Result<String, String> = (|| {
                self.record_stats(&pcm)?;
                drop(p.tx);
                let _ = p.worker.join();
                if let Some(ref e) = *p.error.lock().unwrap() {
                    return Err(e.clone());
                }
                let raw = self.transcriber.finish_stream()?;
                let cleaned = self.cleaner.clean(&raw);
                if self.config.auto_paste && !cleaned.is_empty() {
                    self.transition(AppState::Pasting)?;
                    paste_text(&cleaned, self.config.preserve_clipboard, 15, true)?;
                }
                self.transition(AppState::Idle)?;
                Ok(cleaned)
            })();
            if let Err(ref e) = res {
                self.transcriber.abort_stream();
                self.recover_to_idle(e);
            }
            res
        } else {
            self.recover_to_idle("Missing stream pipeline");
            Err("Missing stream pipeline".to_string())
        }
    }

    pub fn health_json(&self) -> String {
        let cfg_res = self.config.validate();
        let (cfg_valid, cfg_err) = match cfg_res {
            Ok(()) => (true, serde_json::Value::Null),
            Err(e) => (false, serde_json::Value::String(e)),
        };
        let devs = list_input_devices();
        let model_ready = self.transcriber.is_model_ready();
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

        let _ = self.transcriber.preload_async();
        Ok(())
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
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
            let _ = self.recorder.stop();
            self.cleanup_stream_worker();
            self.recover_to_idle("Recording stopped during shutdown");
        }
        self.transcriber.close();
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
    None
}

pub fn run_cli(args: &[String], default_run: bool) -> i32 {
    let mut cfg_path: Option<PathBuf> = None;
    let mut write_cfg_path: Option<PathBuf> = None;
    let mut wav_path: Option<PathBuf> = None;
    let mut bench_path: Option<PathBuf> = None;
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
                println!("Usage: localdictate [--config PATH] [--check] [--list-devices] [--write-default-config PATH] [--transcribe-wav PATH] [--benchmark-wav PATH] [--paste] [--run]");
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

    let resolved_cfg = cfg_path.or_else(find_default_config);
    let config = match resolved_cfg {
        Some(p) => match load_config(&p) {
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
        if let Err(e) = app.transcriber.load() {
            eprintln!("{e}");
            return 1;
        }
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
        let _ = app.transcriber.transcribe_pcm16(&pcm, app.config.sample_rate);
        let t_batch = Instant::now();
        let batch_raw = app
            .transcriber
            .transcribe_pcm16(&pcm, app.config.sample_rate)
            .unwrap_or_default();
        let batch_ms = t_batch.elapsed().as_secs_f64() * 1000.0;

        let _ = app.transcriber.start_stream(0.25);
        for ch in pcm.chunks(1600) {
            let _ = app.transcriber.push_pcm_chunk(ch, app.config.sample_rate);
        }
        let t_fin = Instant::now();
        let stream_raw = app.transcriber.finish_stream().unwrap_or_default();
        let stream_finish_ms = t_fin.elapsed().as_secs_f64() * 1000.0;
        let (_, peak_rss) = rss_mb();
        app.transcriber.close();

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
        if let Err(e) = app.run_forever() {
            eprintln!("{e}");
            return 1;
        }
        return 0;
    }

    println!("Usage: localdictate [--config PATH] [--check] [--list-devices] [--write-default-config PATH] [--transcribe-wav PATH] [--benchmark-wav PATH] [--paste] [--run]");
    0
}
