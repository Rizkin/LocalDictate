use std::path::PathBuf;
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::{EventLoopBuilderExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Theme, Window, WindowBuilder};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, HWND_TOPMOST, ICON_BIG, ICON_SMALL, SPI_GETWORKAREA,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WM_SETICON, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use wry::{http::Request, WebContext, WebView, WebViewBuilder};

use crate::app::LocalDictateApp;
use crate::audio::{list_input_devices, AudioDevice};
use crate::config::DictateConfig;
use crate::history::HistoryEntry;
use crate::hotkey_hook::{HookEvent, KeyboardHookManager, ShortcutConfig};
use crate::platform::{load_app_hicon, set_clipboard_text, Callback, SystemTrayIcon};
use crate::state::AppState;
use crate::conversation::export::Format as ExportFormat;
use crate::engine::{model_size_mib, EngineKind};
use crate::text::DictationMode;

const HUD_HTML: &str = include_str!("../assets/hud.html");
const SETTINGS_HTML: &str = include_str!("../assets/settings.html");
const CONVERSATION_HTML: &str = include_str!("../assets/conversation.html");

const FONT_CHAKRA_600: &[u8] = include_bytes!("../assets/fonts/chakra-petch-600.woff2");
const FONT_INTER_VAR: &[u8] = include_bytes!("../assets/fonts/inter-var.woff2");
const FONT_MONO_400: &[u8] = include_bytes!("../assets/fonts/jetbrains-mono-400.woff2");

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Replaces the `/*LD_FONTS*/` marker with @font-face rules for the bundled fonts.
fn with_fonts(html: &str) -> String {
    let face = |family: &str, weight: &str, data: &[u8]| {
        format!(
            "@font-face{{font-family:'{family}';font-weight:{weight};font-style:normal;font-display:block;src:url(data:font/woff2;base64,{}) format('woff2');}}",
            base64(data)
        )
    };
    let css = [
        face("Chakra Petch", "600", FONT_CHAKRA_600),
        face("Inter", "100 900", FONT_INTER_VAR),
        face("JetBrains Mono", "400", FONT_MONO_400),
    ]
    .concat();
    html.replacen("/*LD_FONTS*/", &css, 1)
}

const CLASSIC_W: f64 = 472.0;
const CLASSIC_H: f64 = 160.0;
const MODES_W: f64 = 472.0;
const MODES_H: f64 = 260.0;
const MINI_W: f64 = 156.0;
const MINI_H: f64 = 62.0;

#[derive(Debug)]
enum GuiUserEvent {
    Hook(HookEvent),
    IpcHud(String),
    IpcSettings(String),
    IpcConversation(String),
    ShowSettings,
    Tick,
    FinalizeDone {
        ok: bool,
        error: Option<String>,
    },
    RefreshApp,
    Exit,
}

/// Switch the dictation mode, refusing modes the active engine locks.
fn select_mode(app: &LocalDictateApp, mode_id: &str) {
    let kind = EngineKind::from_id(&app.live_config().engine);
    let mode = DictationMode::from_str_id(mode_id);
    if !kind.allows_mode(mode) {
        app.set_last_error(Some(format!(
            "{} mode is not available with {}",
            mode.as_str_id(),
            kind.label()
        )));
        return;
    }
    let mut next_cfg = app.live_config();
    next_cfg.active_mode = mode.as_str_id().to_string();
    let _ = app.update_live_config(next_cfg);
}

fn locked_modes(kind: EngineKind) -> Vec<&'static str> {
    [
        DictationMode::VoiceToText,
        DictationMode::Message,
        DictationMode::Code,
        DictationMode::Custom,
        DictationMode::Conversation,
    ]
    .into_iter()
    .filter(|m| !kind.allows_mode(*m))
    .map(DictationMode::as_str_id)
    .collect()
}

fn is_conversation_mode(app: &LocalDictateApp) -> bool {
    DictationMode::from_str_id(&app.live_config().active_mode) == DictationMode::Conversation
}

#[derive(Debug, Deserialize)]
struct IpcMessage {
    cmd: String,
    #[serde(default)]
    style: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    picker_session: Option<u32>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    config: Option<serde_json::Value>,
}

struct HudLayoutState {
    mode_switcher_open: bool,
    picker_session: u32,
    preview_until: Option<Instant>,
    error_until: Option<Instant>,
    last_hud_size: (i32, i32),
    hud_visible: bool,
    last_hud_json: String,
}

impl HudLayoutState {
    fn set_picker_open(&mut self, open: bool) {
        if open && !self.mode_switcher_open {
            self.picker_session = self.picker_session.wrapping_add(1);
        }
        self.mode_switcher_open = open;
    }

    fn active_picker(&self) -> Option<u32> {
        self.mode_switcher_open.then_some(self.picker_session)
    }

    fn accepts_picker_action(&self, session: Option<u32>) -> bool {
        session.is_some() && self.active_picker() == session
    }
}

fn default_webview_data_dir() -> PathBuf {
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            return PathBuf::from(local_app)
                .join("LocalDictate")
                .join("webview2");
        }
    }
    std::env::temp_dir().join("LocalDictate").join("webview2")
}

fn default_fallback_config_path() -> PathBuf {
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            return PathBuf::from(local_app)
                .join("LocalDictate")
                .join("localdictate.config.json");
        }
    }
    PathBuf::from("localdictate.config.json")
}

fn apply_hud_ex_style(hwnd: HWND) {
    unsafe {
        let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = cur
            | (WS_EX_TOPMOST as isize)
            | (WS_EX_TOOLWINDOW as isize)
            | (WS_EX_NOACTIVATE as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn apply_settings_icon(window: &Window) {
    let hwnd = window.hwnd() as HWND;
    let hicon = load_app_hicon();
    if !hicon.is_null() {
        unsafe {
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, hicon as isize);
            let _ = SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, hicon as isize);
        }
    }
}

fn position_hud_window(hud_window: &Window, logical_w: f64, logical_h: f64) {
    let scale = hud_window.scale_factor().max(1.0);
    hud_window.set_inner_size(LogicalSize::new(logical_w, logical_h));

    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut RECT as *mut _,
            0,
        );
    }

    let phys_w = (logical_w * scale).round() as i32;
    let phys_h = (logical_h * scale).round() as i32;
    let x = work.left + ((work.right - work.left - phys_w) / 2);
    let bottom_margin = (42.0 * scale).round() as i32;
    let y = (work.bottom - phys_h - bottom_margin).max(work.top + 8);
    hud_window.set_outer_position(PhysicalPosition::new(x, y));
}

fn show_hud_noactivate(hud_window: &Window) {
    let hwnd = hud_window.hwnd() as HWND;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn hide_hud(hud_window: &Window) {
    let hwnd = hud_window.hwnd() as HWND;
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[derive(Debug, Deserialize)]
struct ConvIpc {
    cmd: String,
    #[serde(default)]
    format: Option<String>,
}

fn show_conversation_window(window: &Window) {
    window.set_visible(true);
    window.set_minimized(false);
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    window.set_focus();
}

fn push_conversation_state(webview: &WebView, app: &LocalDictateApp) {
    if let Ok(json_str) = serde_json::to_string(&app.conversation.view_json(400)) {
        let _ = webview.evaluate_script(&format!("window.convUpdate({json_str});"));
    }
}

fn conversation_toast(webview: &WebView, msg: &str, ok: bool) {
    if let Ok(m) = serde_json::to_string(msg) {
        let _ = webview.evaluate_script(&format!("window.convToast({m}, {ok});"));
    }
}

fn show_settings_window(window: &Window) {
    window.set_visible(true);
    window.set_minimized(false);
    let hwnd = window.hwnd() as HWND;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    window.set_focus();
}

fn parse_entry_timestamp_epoch(entry: &HistoryEntry) -> u64 {
    if let Some(rest) = entry.id.strip_prefix("dict-") {
        if let Some(first) = rest.split('-').next() {
            if let Ok(sec) = first.parse::<u64>() {
                return sec;
            }
        }
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_devices_for_ui(raw: &[AudioDevice], cfg: &DictateConfig) -> (Vec<serde_json::Value>, u32) {
    let default_label = raw
        .first()
        .map(|d| format!("System Default ({})", d.name))
        .unwrap_or_else(|| "System Default".to_string());

    let mut out = Vec::with_capacity(raw.len() + 1);
    out.push(serde_json::json!({
        "index": 0,
        "name": default_label,
        "is_default": true,
    }));

    let mut selected_ui_idx = 0u32;
    for (i, dev) in raw.iter().enumerate() {
        let ui_idx = (i + 1) as u32;
        let name_matches =
            !cfg.input_device_name.trim().is_empty() && dev.name == cfg.input_device_name;
        let idx_matches = cfg.input_device_name.trim().is_empty() && cfg.device_index == ui_idx;
        if name_matches || idx_matches {
            selected_ui_idx = ui_idx;
        }
        out.push(serde_json::json!({
            "index": ui_idx,
            "name": dev.name,
            "is_default": false,
        }));
    }
    (out, selected_ui_idx)
}

fn build_settings_state_json(app: &LocalDictateApp) -> serde_json::Value {
    let cfg = app.live_config();
    let devs = list_input_devices();
    let (ui_devices, selected_ui_idx) = format_devices_for_ui(&devs, &cfg);

    let history_entries = app.history.list();
    let history_json: Vec<serde_json::Value> = history_entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "id": e.id,
                "text": e.text,
                "mode": e.mode,
                "duration_sec": e.duration_seconds,
                "timestamp": parse_entry_timestamp_epoch(e),
            })
        })
        .collect();

    let latest_transcript = history_json.first().cloned().unwrap_or(serde_json::Value::Null);
    let status = match app.state() {
        AppState::Idle => {
            if app.last_error().is_some() {
                "error"
            } else {
                "ready"
            }
        }
        AppState::Recording => "recording",
        AppState::Transcribing | AppState::Pasting => "processing",
        AppState::Error => "error",
    };

    let mut cfg_val = serde_json::to_value(&cfg).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = cfg_val.as_object_mut() {
        obj.insert(
            "mode_hotkey".to_string(),
            serde_json::Value::String(cfg.change_mode_hotkey.clone()),
        );
        obj.insert(
            "device_index".to_string(),
            serde_json::Value::Number(selected_ui_idx.into()),
        );
    }

    let engine = app.engine();
    let kind = engine.kind();
    let model_info = kind.info(cfg.model_arch);
    let model_path = engine.describe();

    serde_json::json!({
        "status": status,
        "active_mode": cfg.active_mode,
        "mic_testing": app.is_mic_testing(),
        "dictation_testing": app.is_dictation_testing(),
        "config": cfg_val,
        "devices": ui_devices,
        "model": {
            "name": kind.label(),
            "engine": kind.id(),
            "engines": EngineKind::ALL.iter().map(|k| serde_json::json!({"id": k.id(), "label": k.label()})).collect::<Vec<_>>(),
            "locked_modes": locked_modes(kind),
            "arch_label": model_info.arch_label,
            "runtime_label": model_info.runtime_label,
            "mode_label": model_info.mode_label,
            "size_mib": model_size_mib(std::path::Path::new(&model_path)).map(|v| (v * 100.0).round() / 100.0),
            "models_dir": crate::config::effective_models_dir(&cfg.models_dir).to_string_lossy(),
            "status": app.model_status_str(),
            "path": model_path,
        },
        "latest_transcript": latest_transcript,
        "self_test": app.last_self_test(),
        "history": history_json,
    })
}

fn push_settings_state(webview: &WebView, app: &LocalDictateApp) {
    let payload = build_settings_state_json(app);
    if let Ok(json_str) = serde_json::to_string(&payload) {
        let _ = webview.evaluate_script(&format!("window.appUpdate({json_str});"));
    }
}

fn build_hud_payload(
    app: &LocalDictateApp,
    layout: &HudLayoutState,
) -> (bool, (f64, f64), serde_json::Value) {
    let cfg = app.live_config();
    let app_state = app.state();
    let now = Instant::now();
    let err_active = layout.error_until.is_some_and(|t| now < t) && app.last_error().is_some();
    let preview_active = layout.preview_until.is_some_and(|t| now < t);

    let (phase, should_show) = if err_active {
        ("error", true)
    } else if layout.mode_switcher_open {
        let p = match app_state {
            AppState::Transcribing | AppState::Pasting => "processing",
            _ => "recording",
        };
        (p, true)
    } else {
        match app_state {
            AppState::Recording => ("recording", cfg.window_style != "none"),
            AppState::Transcribing | AppState::Pasting => ("processing", cfg.window_style != "none"),
            AppState::Error => ("error", true),
            AppState::Idle => {
                if preview_active {
                    ("recording", true)
                } else {
                    ("recording", false)
                }
            }
        }
    };

    let effective_style = if err_active
        || layout.mode_switcher_open
        || (preview_active && cfg.window_style == "none")
    {
        "classic"
    } else if cfg.window_style == "mini" {
        "mini"
    } else {
        "classic"
    };

    let dims = if layout.mode_switcher_open {
        (MODES_W, MODES_H)
    } else if effective_style == "mini" {
        (MINI_W, MINI_H)
    } else {
        (CLASSIC_W, CLASSIC_H)
    };

    let is_ptt = app.is_ptt_recording();
    let stop_hotkey = if is_ptt {
        cfg.push_to_talk_hotkey.clone()
    } else if !cfg.toggle_hotkey.trim().is_empty() {
        cfg.toggle_hotkey.clone()
    } else {
        cfg.hotkey.clone()
    };

    let levels = if app_state == AppState::Recording {
        app.current_levels()
    } else if preview_active {
        let rem = layout
            .preview_until
            .map(|t| t.saturating_duration_since(now).as_secs_f32())
            .unwrap_or(0.0);
        let phase_t = (4.0 - rem) * 4.5;
        (0..64)
            .map(|i| {
                let u = i as f32 / 63.0;
                (0.22 + 0.55 * ((u * 12.0 + phase_t).sin() * 0.5 + 0.5)).clamp(0.05, 0.95)
            })
            .collect()
    } else {
        vec![0.0; 64]
    };

    let error_str = if err_active {
        app.last_error().unwrap_or_default()
    } else {
        String::new()
    };

    let partial = if app_state == AppState::Recording {
        app.partial_text()
    } else {
        String::new()
    };

    let payload = serde_json::json!({
        "phase": phase,
        "window_style": effective_style,
        "mode_switcher_open": layout.mode_switcher_open,
        "picker_session": layout.active_picker(),
        "active_mode": cfg.active_mode,
        "locked_modes": locked_modes(EngineKind::from_id(&cfg.engine)),
        "partial_text": partial,
        "live_preview": cfg.live_preview,
        "is_push_to_talk": is_ptt,
        "stop_hotkey": stop_hotkey,
        "cancel_hotkey": cfg.cancel_hotkey,
        "error": error_str,
        "levels": levels,
    });

    (should_show, dims, payload)
}

fn sync_hud(
    hud_window: &Window,
    hud_webview: &WebView,
    app: &LocalDictateApp,
    layout: &mut HudLayoutState,
) {
    let (should_show, (logical_w, logical_h), payload) = build_hud_payload(app, layout);
    if let Some(hook) = app.kb_hook() {
        hook.set_picker_open(layout.active_picker());
    }

    if should_show {
        let size_key = (logical_w.round() as i32, logical_h.round() as i32);
        if layout.last_hud_size != size_key {
            position_hud_window(hud_window, logical_w, logical_h);
            layout.last_hud_size = size_key;
        }
        if let Ok(json_str) = serde_json::to_string(&payload) {
            if layout.last_hud_json != json_str {
                let _ = hud_webview.evaluate_script(&format!("window.hudUpdate({json_str});"));
                layout.last_hud_json = json_str;
            }
        }
        if !layout.hud_visible {
            let _ = hud_webview.set_visible(true);
            show_hud_noactivate(hud_window);
            layout.hud_visible = true;
        }
    } else if layout.hud_visible {
        hide_hud(hud_window);
        let _ = hud_webview.set_visible(false);
        layout.hud_visible = false;
        layout.last_hud_json.clear();
    }
}

fn merge_config_json(current: &DictateConfig, val: &serde_json::Value) -> DictateConfig {
    let mut cfg = current.clone();
    let Some(obj) = val.as_object() else {
        return cfg;
    };

    if let Some(s) = obj.get("push_to_talk_hotkey").and_then(|v| v.as_str()) {
        cfg.push_to_talk_hotkey = s.trim().to_string();
    }
    if let Some(s) = obj.get("toggle_hotkey").and_then(|v| v.as_str()) {
        cfg.toggle_hotkey = s.trim().to_string();
        if !cfg.toggle_hotkey.is_empty() {
            cfg.hotkey = cfg.toggle_hotkey.clone();
        }
    } else if let Some(s) = obj.get("hotkey").and_then(|v| v.as_str()) {
        cfg.hotkey = s.trim().to_string();
        if !cfg.hotkey.is_empty() {
            cfg.toggle_hotkey = cfg.hotkey.clone();
        }
    }
    if let Some(s) = obj.get("cancel_hotkey").and_then(|v| v.as_str()) {
        cfg.cancel_hotkey = s.trim().to_string();
    }
    if let Some(s) = obj.get("change_mode_hotkey").and_then(|v| v.as_str()) {
        cfg.change_mode_hotkey = s.trim().to_string();
    } else if let Some(s) = obj.get("mode_hotkey").and_then(|v| v.as_str()) {
        cfg.change_mode_hotkey = s.trim().to_string();
    }
    if let Some(s) = obj.get("window_style").and_then(|v| v.as_str()) {
        if matches!(s, "classic" | "mini" | "none") {
            cfg.window_style = s.to_string();
        }
    }
    if let Some(s) = obj.get("active_mode").and_then(|v| v.as_str()) {
        cfg.active_mode = DictationMode::from_str_id(s).as_str_id().to_string();
    }
    if let Some(s) = obj.get("engine").and_then(|v| v.as_str()) {
        cfg.engine = EngineKind::from_id(s).id().to_string();
    }
    if let Some(idx) = obj.get("device_index").and_then(|v| v.as_u64()) {
        cfg.device_index = idx as u32;
        if idx == 0 {
            cfg.input_device_name.clear();
        }
    }
    if let Some(s) = obj.get("input_device_name").and_then(|v| v.as_str()) {
        cfg.input_device_name = s.trim().to_string();
    }
    if let Some(secs) = obj.get("max_seconds").and_then(|v| v.as_f64()) {
        if secs.is_finite() && secs > 0.0 && secs <= 3600.0 {
            cfg.max_seconds = secs;
        }
    }
    if let Some(arr) = obj.get("fillers").and_then(|v| v.as_array()) {
        cfg.fillers = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(vmap) = obj.get("vocabulary").and_then(|v| v.as_object()) {
        cfg.vocabulary.clear();
        for (k, v) in vmap {
            if let Some(val_str) = v.as_str() {
                let key_trim = k.trim();
                if !key_trim.is_empty() {
                    cfg.vocabulary
                        .insert(key_trim.to_string(), val_str.to_string());
                }
            }
        }
    }
    if let Some(b) = obj.get("preserve_clipboard").and_then(|v| v.as_bool()) {
        cfg.preserve_clipboard = b;
    }
    if let Some(b) = obj.get("auto_paste").and_then(|v| v.as_bool()) {
        cfg.auto_paste = b;
    }
    if let Some(b) = obj.get("ensure_punctuation").and_then(|v| v.as_bool()) {
        cfg.ensure_punctuation = b;
    }
    if let Some(b) = obj.get("live_preview").and_then(|v| v.as_bool()) {
        cfg.live_preview = b;
    }
    if let Some(b) = obj.get("start_minimized").and_then(|v| v.as_bool()) {
        cfg.start_minimized = b;
    }

    cfg
}

fn spawn_finalize(
    app: &Arc<LocalDictateApp>,
    proxy: &EventLoopProxy<GuiUserEvent>,
    allow_paste: bool,
) {
    let app_bg = Arc::clone(app);
    let proxy_bg = proxy.clone();
    let _ = thread::Builder::new()
        .name("localdictate-finalize".to_string())
        .spawn(move || {
            let res = app_bg.stop_recording_with_paste(allow_paste);
            let _ = match res {
                Ok(_) => proxy_bg.send_event(GuiUserEvent::FinalizeDone {
                    ok: true,
                    error: None,
                }),
                Err(e) => proxy_bg.send_event(GuiUserEvent::FinalizeDone {
                    ok: false,
                    error: Some(e),
                }),
            };
        });
}

pub fn run_gui_app(
    app: Arc<LocalDictateApp>,
    config_path: Option<PathBuf>,
    smoke_exit_ms: Option<u64>,
    instance: Option<Arc<crate::instance::InstanceGuard>>,
) -> Result<(), String> {
    let effective_cfg_path = config_path.unwrap_or_else(default_fallback_config_path);
    app.set_config_path(Some(effective_cfg_path.clone()));

    let data_dir = default_webview_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let mut web_context = WebContext::new(Some(data_dir));

    let mut el_builder = EventLoopBuilder::<GuiUserEvent>::with_user_event();
    el_builder.with_theme(Some(Theme::Dark));
    let event_loop = el_builder.build();
    let proxy = event_loop.create_proxy();

    let hud_window = WindowBuilder::new()
        .with_title("LocalDictate HUD")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_resizable(false)
        .with_visible(false)
        .with_skip_taskbar(true)
        .with_undecorated_shadow(false)
        .with_inner_size(LogicalSize::new(CLASSIC_W, CLASSIC_H))
        .build(&event_loop)
        .map_err(|e| format!("Failed creating HUD window: {e}"))?;

    apply_hud_ex_style(hud_window.hwnd() as HWND);
    position_hud_window(&hud_window, CLASSIC_W, CLASSIC_H);

    let hud_proxy = proxy.clone();
    let hud_webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_transparent(true)
        .with_focused(false)
        // Hidden WebViews keep rendering unless the controller itself is hidden;
        // see sync_hud. Without this the idle app burned ~40% of a core.
        .with_visible(false)
        .with_html(with_fonts(HUD_HTML))
        .with_ipc_handler(move |req: Request<String>| {
            let _ = hud_proxy.send_event(GuiUserEvent::IpcHud(req.body().clone()));
        })
        .build(&hud_window)
        .map_err(|e| format!("Failed creating HUD WebView2: {e}"))?;

    let start_minimized = app.live_config().start_minimized || smoke_exit_ms.is_some();
    let settings_window = WindowBuilder::new()
        .with_title("LocalDictate")
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(1020.0, 680.0))
        .with_min_inner_size(LogicalSize::new(840.0, 560.0))
        .with_visible(!start_minimized)
        .build(&event_loop)
        .map_err(|e| format!("Failed creating Settings window: {e}"))?;

    apply_settings_icon(&settings_window);

    let settings_proxy = proxy.clone();
    let settings_webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_visible(!start_minimized)
        .with_html(with_fonts(SETTINGS_HTML))
        .with_ipc_handler(move |req: Request<String>| {
            let _ = settings_proxy.send_event(GuiUserEvent::IpcSettings(req.body().clone()));
        })
        .build(&settings_window)
        .map_err(|e| format!("Failed creating Settings WebView2: {e}"))?;

    let settings_win_id = settings_window.id();

    let conv_window = WindowBuilder::new()
        .with_title("LocalDictate Conversation")
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(980.0, 640.0))
        .with_min_inner_size(LogicalSize::new(640.0, 420.0))
        .with_resizable(true)
        .with_visible(false)
        .build(&event_loop)
        .map_err(|e| format!("Failed creating Conversation window: {e}"))?;
    apply_settings_icon(&conv_window);
    let conv_proxy = proxy.clone();
    let conv_webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_visible(false)
        .with_html(with_fonts(CONVERSATION_HTML))
        .with_ipc_handler(move |req: Request<String>| {
            let _ = conv_proxy.send_event(GuiUserEvent::IpcConversation(req.body().clone()));
        })
        .build(&conv_window)
        .map_err(|e| format!("Failed creating Conversation WebView2: {e}"))?;
    let conv_win_id = conv_window.id();
    let mut conv_visible = false;
    let mut last_conv_push = Instant::now();

    let (hook_tx, hook_rx) = mpsc::channel::<HookEvent>();
    let cfg = app.live_config();
    let shortcut_cfg = ShortcutConfig::from_strings(
        &cfg.push_to_talk_hotkey,
        &cfg.toggle_hotkey,
        &cfg.cancel_hotkey,
        &cfg.change_mode_hotkey,
    )?;
    let kb_hook = Arc::new(KeyboardHookManager::start(shortcut_cfg, hook_tx)?);
    app.set_kb_hook(Some(kb_hook));

    let proxy_open = proxy.clone();
    let on_open: Callback = Arc::new(move || {
        let _ = proxy_open.send_event(GuiUserEvent::ShowSettings);
    });
    let proxy_toggle = proxy.clone();
    let on_toggle: Callback = Arc::new(move || {
        let _ = proxy_toggle.send_event(GuiUserEvent::Hook(HookEvent::ToggleTriggered));
    });
    let proxy_exit = proxy.clone();
    let on_exit: Callback = Arc::new(move || {
        let _ = proxy_exit.send_event(GuiUserEvent::Exit);
    });

    let tray = Arc::new(SystemTrayIcon::new_with_settings(
        &app.state().tooltip(),
        Some(on_toggle),
        Some(on_open),
        Some(on_exit),
    ));
    tray.start()?;
    app.set_tray(Some(tray));

    let _ = app.engine().preload_async();

    let shutdown_flag = Arc::new(AtomicBool::new(false));

    let hook_bridge_stop = Arc::clone(&shutdown_flag);
    let hook_bridge_proxy = proxy.clone();
    thread::Builder::new()
        .name("localdictate-hook-bridge".to_string())
        .spawn(move || {
            while !hook_bridge_stop.load(Ordering::SeqCst) {
                match hook_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(ev) => {
                        let _ = hook_bridge_proxy.send_event(GuiUserEvent::Hook(ev));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|e| format!("Failed spawning hook bridge thread: {e}"))?;

    if let Some(guard) = instance {
        let show_stop = Arc::clone(&shutdown_flag);
        let show_proxy = proxy.clone();
        thread::Builder::new()
            .name("localdictate-instance".to_string())
            .spawn(move || {
                while !show_stop.load(Ordering::SeqCst) {
                    if guard.wait_for_show_request(250) {
                        let _ = show_proxy.send_event(GuiUserEvent::ShowSettings);
                    }
                }
            })
            .map_err(|e| format!("Failed spawning instance thread: {e}"))?;
    }

    let ticker_stop = Arc::clone(&shutdown_flag);
    let ticker_proxy = proxy.clone();
    thread::Builder::new()
        .name("localdictate-ui-ticker".to_string())
        .spawn(move || {
            let start = Instant::now();
            while !ticker_stop.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(40));
                if ticker_stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Some(ms) = smoke_exit_ms {
                    if start.elapsed() >= Duration::from_millis(ms) {
                        let _ = ticker_proxy.send_event(GuiUserEvent::Exit);
                        break;
                    }
                }
                let _ = ticker_proxy.send_event(GuiUserEvent::Tick);
            }
        })
        .map_err(|e| format!("Failed spawning UI ticker thread: {e}"))?;

    let mic_rms_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
    let mic_bins = Arc::new(Mutex::new([0.0_f32; 44]));

    let mut layout = HudLayoutState {
        mode_switcher_open: false,
        picker_session: 0,
        preview_until: None,
        error_until: None,
        last_hud_size: (CLASSIC_W as i32, CLASSIC_H as i32),
        hud_visible: false,
        last_hud_json: String::new(),
    };

    let mut last_tick_state = AppState::Idle;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::UserEvent(ref ue) = event {
            if !matches!(ue, GuiUserEvent::Tick) {
                crate::hotkey_hook::debug_log(|| format!("event {ue:?} state={:?}", app.state()));
            }
        }

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                window_id,
                ..
            } if window_id == settings_win_id => {
                if app.is_mic_testing() {
                    app.mic_monitor.stop();
                    app.set_mic_testing(false);
                    mic_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
                    if let Ok(mut b) = mic_bins.lock() {
                        b.fill(0.0);
                    }
                    let _ = settings_webview.evaluate_script("window.onMicLevel(0, []);");
                }
                if app.capturing_shortcut_field().is_some() {
                    app.set_capturing_shortcut_field(None);
                    if let Some(hook) = app.kb_hook() {
                        hook.cancel_shortcut_capture();
                    }
                }
                settings_window.set_visible(false);
                let _ = settings_webview.set_visible(false);
                push_settings_state(&settings_webview, &app);
            }

            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                window_id,
                ..
            } if window_id == conv_win_id => {
                if app.conversation_active() {
                    // Session keeps running; never lose the window.
                    conv_window.set_minimized(true);
                } else {
                    conv_visible = false;
                    conv_window.set_visible(false);
                    let _ = conv_webview.set_visible(false);
                }
            }

            Event::UserEvent(GuiUserEvent::IpcConversation(body)) => {
                if let Ok(msg) = serde_json::from_str::<ConvIpc>(&body) {
                    match msg.cmd.as_str() {
                        "ready" => push_conversation_state(&conv_webview, &app),
                        "stop" => {
                            app.conversation.stop();
                            push_conversation_state(&conv_webview, &app);
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "copy_context" => {
                            let text = app.conversation.context_text();
                            if text.trim().is_empty() {
                                conversation_toast(&conv_webview, "Nothing to copy yet", false);
                            } else {
                                match set_clipboard_text(&text) {
                                    Ok(()) => conversation_toast(&conv_webview, "Copied current segment + 60 s tail", true),
                                    Err(e) => conversation_toast(&conv_webview, &format!("Copy failed: {e}"), false),
                                }
                            }
                        }
                        "export" => {
                            let fmt = msg.format.as_deref().and_then(ExportFormat::parse);
                            match fmt.map(|f| app.conversation.export(f)) {
                                Some(Ok(path)) => conversation_toast(&conv_webview, &format!("Saved {}", path.display()), true),
                                Some(Err(e)) => conversation_toast(&conv_webview, &e, false),
                                None => conversation_toast(&conv_webview, "Unknown export format", false),
                            }
                        }
                        "open_folder" => match app.conversation.session_dir() {
                            Some(dir) if dir.is_dir() => {
                                let _ = Command::new("explorer").arg(dir).spawn();
                            }
                            _ => conversation_toast(&conv_webview, "No session folder yet", false),
                        },
                        _ => {}
                    }
                }
            }

            Event::UserEvent(GuiUserEvent::ShowSettings) => {
                let _ = settings_webview.set_visible(true);
                show_settings_window(&settings_window);
                push_settings_state(&settings_webview, &app);
            }

            Event::UserEvent(GuiUserEvent::RefreshApp) => {
                push_settings_state(&settings_webview, &app);
            }

            Event::UserEvent(GuiUserEvent::Hook(ev)) => match ev {
                HookEvent::PushToTalkDown => {
                    if is_conversation_mode(&app) || app.conversation_active() {
                        // Conversation Mode uses the toggle hotkey only.
                        return;
                    }
                    layout.error_until = None;
                    layout.preview_until = None;
                    layout.set_picker_open(false);
                    if let Err(err) = app.start_recording(true) {
                        app.set_last_error(Some(err));
                        layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                    sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                    push_settings_state(&settings_webview, &app);
                }
                HookEvent::PushToTalkUp => {
                    if app.state() == AppState::Recording && app.is_ptt_recording() {
                        spawn_finalize(&app, &proxy, app.live_config().auto_paste);
                        sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        push_settings_state(&settings_webview, &app);
                    }
                }
                HookEvent::ToggleTriggered => {
                    layout.error_until = None;
                    layout.preview_until = None;
                    if is_conversation_mode(&app) || app.conversation_active() {
                        layout.set_picker_open(false);
                        if app.conversation_active() {
                            app.conversation.stop();
                        } else if app.state() != AppState::Idle {
                            app.set_last_error(Some("Finish dictation before Conversation Mode".to_string()));
                            layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                        } else {
                            match app.start_conversation() {
                                Ok(()) => {
                                    conv_visible = true;
                                    let _ = conv_webview.set_visible(true);
                                    show_conversation_window(&conv_window);
                                    push_conversation_state(&conv_webview, &app);
                                }
                                Err(err) => {
                                    crate::hotkey_hook::debug_log(|| format!("conversation start failed: {err}"));
                                    app.conversation.report_start_error(err.clone());
                                    conv_visible = true;
                                    let _ = conv_webview.set_visible(true);
                                    show_conversation_window(&conv_window);
                                    push_conversation_state(&conv_webview, &app);
                                    app.set_last_error(Some(err));
                                    layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                                }
                            }
                        }
                        sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        push_settings_state(&settings_webview, &app);
                        return;
                    }
                    match app.state() {
                        AppState::Idle => {
                            layout.set_picker_open(false);
                            if let Err(err) = app.start_recording(false) {
                                app.set_last_error(Some(err));
                                layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        AppState::Recording => {
                            spawn_finalize(&app, &proxy, app.live_config().auto_paste);
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        _ => {}
                    }
                }
                HookEvent::CancelTriggered => {
                    layout.error_until = None;
                    layout.preview_until = None;
                    layout.set_picker_open(false);
                    app.clear_last_error();
                    app.cancel_recording();
                    sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                    push_settings_state(&settings_webview, &app);
                }
                HookEvent::Picker { session, key } => {
                    if layout.accepts_picker_action(Some(session)) {
                        let _ = hud_webview.evaluate_script(&format!("window.pickerKey('{}', {session});", key.js_name()));
                    }
                }
                HookEvent::ChangeModeTriggered => {
                    if app.conversation_active() {
                        return;
                    }
                    layout.set_picker_open(!layout.mode_switcher_open);
                    sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                }
            },

            Event::UserEvent(GuiUserEvent::FinalizeDone { ok, error }) => {
                if !ok {
                    if let Some(err) = error {
                        app.set_last_error(Some(err));
                    }
                    layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                }
                sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                push_settings_state(&settings_webview, &app);
            }

            Event::UserEvent(GuiUserEvent::IpcHud(body)) => {
                if let Ok(msg) = serde_json::from_str::<IpcMessage>(&body) {
                    match msg.cmd.as_str() {
                        "hud_ready" => {
                            layout.last_hud_json.clear();
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        }
                        "set_window_style" => {
                            if let Some(style) = msg.style {
                                let mut next_cfg = app.live_config();
                                if matches!(style.as_str(), "classic" | "mini" | "none") {
                                    next_cfg.window_style = style;
                                    let _ = app.update_live_config(next_cfg);
                                }
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "open_mode_switcher" => {
                            layout.set_picker_open(true);
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        }
                        "close_mode_switcher" if layout.accepts_picker_action(msg.picker_session) => {
                            layout.set_picker_open(false);
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        }
                        "select_mode" if layout.accepts_picker_action(msg.picker_session) => {
                            layout.set_picker_open(false);
                            if let Some(mode) = msg.mode.filter(|_| !app.conversation_active()) {
                                select_mode(&app, &mode);
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "stop_recording" => {
                            if app.state() == AppState::Recording {
                                spawn_finalize(&app, &proxy, app.live_config().auto_paste);
                            } else {
                                layout.preview_until = None;
                                layout.error_until = None;
                                app.clear_last_error();
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "cancel_recording" | "dismiss_error" => {
                            layout.error_until = None;
                            layout.preview_until = None;
                            layout.set_picker_open(false);
                            app.clear_last_error();
                            app.cancel_recording();
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        _ => {}
                    }
                }
            }

            Event::UserEvent(GuiUserEvent::IpcSettings(body)) => {
                if let Ok(msg) = serde_json::from_str::<IpcMessage>(&body) {
                    match msg.cmd.as_str() {
                        "ready" => {
                            push_settings_state(&settings_webview, &app);
                        }
                        "save_config" => {
                            if let Some(val) = msg.config {
                                let mut merged = merge_config_json(&app.live_config(), &val);
                                if app.conversation_active() {
                                    merged.active_mode = app.live_config().active_mode;
                                }
                                if let Err(err) = app.update_live_config(merged) {
                                    app.set_last_error(Some(err));
                                }
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "select_mode" => {
                            if let Some(mode) = msg.mode.filter(|_| !app.conversation_active()) {
                                select_mode(&app, &mode);
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "preview_hud" => {
                            layout.error_until = None;
                            layout.set_picker_open(false);
                            layout.preview_until = Some(Instant::now() + Duration::from_secs(4));
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                        }
                        "begin_shortcut_capture" => {
                            if let Some(field) = msg.field {
                                layout.set_picker_open(false);
                                sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                                app.set_capturing_shortcut_field(Some(field));
                                if let Some(hook) = app.kb_hook() {
                                    hook.begin_shortcut_capture();
                                }
                            }
                        }
                        "cancel_shortcut_capture" => {
                            app.set_capturing_shortcut_field(None);
                            if let Some(hook) = app.kb_hook() {
                                hook.cancel_shortcut_capture();
                            }
                        }
                        "refresh_devices" => {
                            push_settings_state(&settings_webview, &app);
                        }
                        "start_mic_test" => {
                            let dev_name = app.live_config().input_device_name;
                            let rms_ref = Arc::clone(&mic_rms_bits);
                            let bins_ref = Arc::clone(&mic_bins);
                            let cb = Arc::new(move |level: f32| {
                                rms_ref.store(level.to_bits(), Ordering::Relaxed);
                                if let Ok(mut b) = bins_ref.lock() {
                                    b.rotate_left(1);
                                    b[43] = level;
                                }
                            });
                            if app.mic_monitor.start(&dev_name, cb).is_ok() {
                                app.set_mic_testing(true);
                            } else {
                                app.set_mic_testing(false);
                            }
                            push_settings_state(&settings_webview, &app);
                        }
                        "stop_mic_test" => {
                            app.mic_monitor.stop();
                            app.set_mic_testing(false);
                            mic_rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
                            if let Ok(mut b) = mic_bins.lock() {
                                b.fill(0.0);
                            }
                            let _ = settings_webview.evaluate_script("window.onMicLevel(0, []);");
                            push_settings_state(&settings_webview, &app);
                        }
                        "test_dictation_start" => {
                            layout.error_until = None;
                            layout.preview_until = None;
                            app.set_dictation_testing(true);
                            if let Err(err) = app.start_recording(false) {
                                app.set_dictation_testing(false);
                                app.set_last_error(Some(err));
                                layout.error_until = Some(Instant::now() + Duration::from_secs(3));
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "test_dictation_stop" => {
                            if app.state() == AppState::Recording {
                                spawn_finalize(&app, &proxy, false);
                            } else {
                                app.set_dictation_testing(false);
                            }
                            sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                            push_settings_state(&settings_webview, &app);
                        }
                        "reload_model" => {
                            let app_bg = Arc::clone(&app);
                            let proxy_bg = proxy.clone();
                            let _ = thread::spawn(move || {
                                app_bg.engine().close();
                                let _ = app_bg.engine().load();
                                let _ = proxy_bg.send_event(GuiUserEvent::RefreshApp);
                            });
                        }
                        "run_self_test" => {
                            let app_bg = Arc::clone(&app);
                            let proxy_bg = proxy.clone();
                            let _ = thread::spawn(move || {
                                let _ = app_bg.run_self_test();
                                let _ = proxy_bg.send_event(GuiUserEvent::RefreshApp);
                            });
                        }
                        "delete_history_item" => {
                            if let Some(id) = msg.id {
                                let _ = app.history.delete(&id);
                            }
                            push_settings_state(&settings_webview, &app);
                        }
                        "clear_history" => {
                            let _ = app.history.clear();
                            push_settings_state(&settings_webview, &app);
                        }
                        "copy_text" => {
                            if let Some(txt) = msg.text {
                                let _ = set_clipboard_text(&txt);
                            }
                        }
                        "open_config_dir" => {
                            let target_dir = app
                                .config_path()
                                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                                .filter(|p| p.is_dir())
                                .unwrap_or_else(|| {
                                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                                });
                            let _ = Command::new("explorer.exe").arg(target_dir).spawn();
                        }
                        _ => {}
                    }
                }
            }

            Event::UserEvent(GuiUserEvent::Tick) => {
                let st = app.state();
                let preview_active = layout.preview_until.is_some_and(|t| Instant::now() < t);
                let err_active = layout.error_until.is_some_and(|t| Instant::now() < t);

                if !preview_active && layout.preview_until.is_some() {
                    layout.preview_until = None;
                }
                if !err_active && layout.error_until.is_some() {
                    layout.error_until = None;
                    app.clear_last_error();
                }

                if conv_visible && last_conv_push.elapsed() >= Duration::from_millis(250) {
                    last_conv_push = Instant::now();
                    push_conversation_state(&conv_webview, &app);
                }

                if st != last_tick_state {
                    last_tick_state = st;
                    push_settings_state(&settings_webview, &app);
                }

                if st == AppState::Recording || preview_active || layout.hud_visible {
                    sync_hud(&hud_window, &hud_webview, &app, &mut layout);
                }

                if app.is_mic_testing() {
                    let rms = f32::from_bits(mic_rms_bits.load(Ordering::Relaxed));
                    let bins_vec: Vec<f32> = mic_bins
                        .lock()
                        .map(|b| b.to_vec())
                        .unwrap_or_else(|_| vec![0.0; 44]);
                    if let Ok(bins_json) = serde_json::to_string(&bins_vec) {
                        let _ = settings_webview
                            .evaluate_script(&format!("window.onMicLevel({rms:.4}, {bins_json});"));
                    }
                } else if st == AppState::Recording && app.is_dictation_testing() {
                    let levels = app.current_levels();
                    let rms = levels.last().copied().unwrap_or(0.0);
                    if let Ok(bins_json) = serde_json::to_string(&levels) {
                        let _ = settings_webview
                            .evaluate_script(&format!("window.onMicLevel({rms:.4}, {bins_json});"));
                    }
                }
            }

            Event::UserEvent(GuiUserEvent::Exit) => {
                shutdown_flag.store(true, Ordering::SeqCst);
                app.stop();
                *control_flow = ControlFlow::Exit;
            }

            Event::LoopDestroyed => {
                shutdown_flag.store(true, Ordering::SeqCst);
                app.stop();
            }

            _ => {}
        }
    });
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn base64_matches_reference_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn fonts_are_injected_once() {
        let out = with_fonts("<style>/*LD_FONTS*/</style>");
        assert_eq!(out.matches("@font-face").count(), 3);
        assert!(!out.contains("/*LD_FONTS*/"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_config_and_device_formatting_work() {
        let base = DictateConfig::default();
        let patch = serde_json::json!({
            "push_to_talk_hotkey": "alt+space",
            "toggle_hotkey": ".",
            "mode_hotkey": "ctrl+alt+m",
            "window_style": "mini",
            "active_mode": "code",
            "device_index": 1,
            "input_device_name": "Test USB Mic",
            "max_seconds": 120,
            "fillers": ["um", "like"],
            "vocabulary": { "cloud room": "Cloudroom" },
            "live_preview": false,
            "start_minimized": true
        });
        let merged = merge_config_json(&base, &patch);
        assert_eq!(merged.push_to_talk_hotkey, "alt+space");
        assert_eq!(merged.toggle_hotkey, ".");
        assert_eq!(merged.hotkey, ".");
        assert_eq!(merged.change_mode_hotkey, "ctrl+alt+m");
        assert_eq!(merged.window_style, "mini");
        assert_eq!(merged.active_mode, "code");
        assert_eq!(merged.input_device_name, "Test USB Mic");
        assert_eq!(merged.max_seconds, 120.0);
        assert_eq!(merged.fillers, vec!["um".to_string(), "like".to_string()]);
        assert_eq!(
            merged.vocabulary.get("cloud room").map(String::as_str),
            Some("Cloudroom")
        );
        assert!(!merged.live_preview);
        assert!(merged.start_minimized);

        let devs = vec![
            AudioDevice {
                index: 0,
                name: "Built-in Mic".to_string(),
                channels: 2,
            },
            AudioDevice {
                index: 1,
                name: "Test USB Mic".to_string(),
                channels: 1,
            },
        ];
        let (ui_devs, selected) = format_devices_for_ui(&devs, &merged);
        assert_eq!(ui_devs.len(), 3);
        assert_eq!(selected, 2);
        assert_eq!(
            parse_entry_timestamp_epoch(&HistoryEntry {
                id: "dict-1796703000-000000001-1".to_string(),
                timestamp_iso: "2026-12-08T04:00:00Z".to_string(),
                mode: "voice_to_text".to_string(),
                duration_seconds: 1.5,
                text: "Hello.".to_string(),
            }),
            1_796_703_000
        );
    }

    #[test]
    fn hud_payload_respects_preview_and_mode_switcher() {
        let app = LocalDictateApp::new(DictateConfig::default()).unwrap();
        let mut layout = HudLayoutState {
            mode_switcher_open: false,
            picker_session: 0,
            preview_until: None,
            error_until: None,
            last_hud_size: (CLASSIC_W as i32, CLASSIC_H as i32),
            hud_visible: false,
            last_hud_json: String::new(),
        };

        let (show_idle, _, _) = build_hud_payload(&app, &layout);
        assert!(!show_idle);

        layout.preview_until = Some(Instant::now() + Duration::from_secs(3));
        let (show_prev, dims_prev, payload_prev) = build_hud_payload(&app, &layout);
        assert!(show_prev);
        assert_eq!(dims_prev, (CLASSIC_W, CLASSIC_H));
        assert_eq!(payload_prev["phase"], "recording");

        layout.set_picker_open(true);
        let (show_modes, dims_modes, payload_modes) = build_hud_payload(&app, &layout);
        assert!(show_modes);
        assert_eq!(dims_modes, (MODES_W, MODES_H));
        assert_eq!(payload_modes["mode_switcher_open"], true);
    }
}
