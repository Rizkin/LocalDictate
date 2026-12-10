use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::hotkey_hook::parse_shortcut;
use crate::platform::parse_hotkey;

pub const DEFAULT_HOTKEY: &str = "ctrl+shift+space";
pub const DEFAULT_PUSH_TO_TALK_HOTKEY: &str = "ctrl+space";
pub const DEFAULT_TOGGLE_HOTKEY: &str = "ctrl+shift+space";
pub const DEFAULT_CANCEL_HOTKEY: &str = "esc";
pub const DEFAULT_CHANGE_MODE_HOTKEY: &str = "ctrl+alt+k";
pub const DEFAULT_WINDOW_STYLE: &str = "classic";
pub const DEFAULT_ACTIVE_MODE: &str = "voice_to_text";
pub const DEFAULT_SAMPLE_RATE: u32 = 16_000;
pub const DEFAULT_CHANNELS: u16 = 1;
pub const DEFAULT_SAMPLE_WIDTH: u16 = 2;
pub const DEFAULT_MAX_SECONDS: f64 = 60.0;
pub const DEFAULT_MODEL_ARCH: u32 = 4;

const ALLOWED_SAMPLE_RATES: [u32; 5] = [8000, 16000, 22050, 44100, 48000];

pub fn validate_sample_rate(rate: u32) -> bool {
    ALLOWED_SAMPLE_RATES.contains(&rate)
}

pub fn validate_channels(channels: u16) -> bool {
    channels == 1 || channels == 2
}

pub fn validate_sample_width(width: u16) -> bool {
    matches!(width, 1 | 2 | 4)
}

pub fn validate_positive_seconds(seconds: f64) -> bool {
    seconds.is_finite() && seconds > 0.0 && seconds <= 3600.0
}

fn default_hotkey() -> String {
    DEFAULT_HOTKEY.to_string()
}
fn default_push_to_talk_hotkey() -> String {
    DEFAULT_PUSH_TO_TALK_HOTKEY.to_string()
}
fn default_toggle_hotkey() -> String {
    DEFAULT_TOGGLE_HOTKEY.to_string()
}
fn default_cancel_hotkey() -> String {
    DEFAULT_CANCEL_HOTKEY.to_string()
}
fn default_change_mode_hotkey() -> String {
    DEFAULT_CHANGE_MODE_HOTKEY.to_string()
}
fn default_window_style() -> String {
    DEFAULT_WINDOW_STYLE.to_string()
}
fn default_engine() -> String {
    crate::engine::DEFAULT_ENGINE.to_string()
}
fn default_active_mode() -> String {
    DEFAULT_ACTIVE_MODE.to_string()
}
fn default_empty_string() -> String {
    String::new()
}
fn default_sample_rate() -> u32 {
    DEFAULT_SAMPLE_RATE
}
fn default_channels() -> u16 {
    DEFAULT_CHANNELS
}
fn default_sample_width() -> u16 {
    DEFAULT_SAMPLE_WIDTH
}
fn default_device_index() -> u32 {
    0
}
fn default_max_seconds() -> f64 {
    DEFAULT_MAX_SECONDS
}
fn default_model_path() -> String {
    String::new()
}
fn default_model_arch() -> u32 {
    DEFAULT_MODEL_ARCH
}
fn default_fillers() -> Vec<String> {
    vec!["um".to_string(), "uh".to_string(), "er".to_string()]
}
fn default_true() -> bool {
    true
}
fn default_false() -> bool {
    false
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DictateConfig {
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    #[serde(default = "default_push_to_talk_hotkey")]
    pub push_to_talk_hotkey: String,
    #[serde(default = "default_toggle_hotkey")]
    pub toggle_hotkey: String,
    #[serde(default = "default_cancel_hotkey")]
    pub cancel_hotkey: String,
    #[serde(default = "default_change_mode_hotkey")]
    pub change_mode_hotkey: String,
    #[serde(default = "default_window_style")]
    pub window_style: String,
    #[serde(default = "default_active_mode")]
    pub active_mode: String,
    #[serde(default = "default_empty_string")]
    pub input_device_name: String,
    #[serde(default = "default_true")]
    pub live_preview: bool,
    #[serde(default = "default_false")]
    pub start_minimized: bool,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u16,
    #[serde(default = "default_sample_width")]
    pub sample_width: u16,
    #[serde(default = "default_device_index")]
    pub device_index: u32,
    #[serde(default = "default_max_seconds")]
    pub max_seconds: f64,
    #[serde(default = "default_model_path")]
    pub model_path: String,
    #[serde(default = "default_model_arch")]
    pub model_arch: u32,
    /// Speech engine id: "moonshine-small", "parakeet-v2" or "whisper-medium-en".
    #[serde(default = "default_engine")]
    pub engine: String,
    /// Folder with the Parakeet ONNX files. Empty = auto-detect.
    #[serde(default)]
    pub parakeet_model_dir: String,
    /// Folder with the faster-whisper medium.en files. Empty = auto-detect.
    #[serde(default)]
    pub whisper_model_dir: String,
    /// python.exe that has faster-whisper installed. Empty = auto-detect.
    #[serde(default)]
    pub whisper_python: String,
    #[serde(default = "default_fillers")]
    pub fillers: Vec<String>,
    #[serde(default)]
    pub vocabulary: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub preserve_clipboard: bool,
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    #[serde(default = "default_true")]
    pub ensure_punctuation: bool,
}

impl Default for DictateConfig {
    fn default() -> Self {
        Self {
            hotkey: default_hotkey(),
            push_to_talk_hotkey: default_push_to_talk_hotkey(),
            toggle_hotkey: default_toggle_hotkey(),
            cancel_hotkey: default_cancel_hotkey(),
            change_mode_hotkey: default_change_mode_hotkey(),
            window_style: default_window_style(),
            active_mode: default_active_mode(),
            input_device_name: default_empty_string(),
            live_preview: true,
            start_minimized: false,
            sample_rate: default_sample_rate(),
            channels: default_channels(),
            sample_width: default_sample_width(),
            device_index: default_device_index(),
            max_seconds: default_max_seconds(),
            model_path: default_model_path(),
            model_arch: default_model_arch(),
            engine: default_engine(),
            parakeet_model_dir: String::new(),
            whisper_model_dir: String::new(),
            whisper_python: String::new(),
            fillers: default_fillers(),
            vocabulary: BTreeMap::new(),
            preserve_clipboard: true,
            auto_paste: true,
            ensure_punctuation: true,
        }
    }
}

impl DictateConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !validate_sample_rate(self.sample_rate) {
            return Err(format!("Unsupported sample_rate: {}", self.sample_rate));
        }
        if !validate_channels(self.channels) {
            return Err(format!("Unsupported channels: {}", self.channels));
        }
        if !validate_sample_width(self.sample_width) {
            return Err(format!("Unsupported sample_width: {}", self.sample_width));
        }
        if !validate_positive_seconds(self.max_seconds) {
            return Err(format!("Unsupported max_seconds: {}", self.max_seconds));
        }
        parse_hotkey(&self.hotkey)?;
        for (label, value) in [
            ("push_to_talk_hotkey", &self.push_to_talk_hotkey),
            ("toggle_hotkey", &self.toggle_hotkey),
            ("cancel_hotkey", &self.cancel_hotkey),
            ("change_mode_hotkey", &self.change_mode_hotkey),
        ] {
            if !value.trim().is_empty() {
                parse_shortcut(value).map_err(|e| format!("Invalid {label}: {e}"))?;
            }
        }
        Ok(())
    }
}

pub fn load_config(path: &Path) -> Result<DictateConfig, String> {
    if !path.exists() {
        return Ok(DictateConfig::default());
    }
    let text = fs::read_to_string(path)
        .map_err(|e| format!("Failed reading config {}: {e}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("Invalid config JSON in {}: {e}", path.display()))?;
    if !val.is_object() {
        return Err(format!(
            "Config root must be a JSON object in {}",
            path.display()
        ));
    }
    let has_hotkey = val.get("hotkey").is_some();
    let has_toggle = val.get("toggle_hotkey").is_some();
    let mut cfg: DictateConfig = serde_json::from_value(val)
        .map_err(|e| format!("Invalid config fields in {}: {e}", path.display()))?;
    if has_hotkey && !has_toggle && !cfg.hotkey.trim().is_empty() {
        cfg.toggle_hotkey = cfg.hotkey.clone();
    }
    cfg.validate()?;
    Ok(cfg)
}

pub fn save_config(cfg: &DictateConfig, path: &Path) -> Result<(), String> {
    cfg.validate()?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent dir: {e}"))?;
        }
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed serializing config: {e}"))?;
    fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("Failed writing config {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators_and_config_roundtrip() {
        assert!(validate_sample_rate(16000));
        assert!(validate_sample_rate(22050));
        assert!(!validate_sample_rate(12345));
        assert!(validate_channels(1));
        assert!(!validate_channels(3));
        assert!(validate_sample_width(2));
        assert!(!validate_sample_width(3));
        assert!(validate_positive_seconds(60.0));
        assert!(!validate_positive_seconds(0.0));
        assert!(!validate_positive_seconds(f64::NAN));

        let mut cfg = DictateConfig {
            hotkey: ".".to_string(),
            push_to_talk_hotkey: ".".to_string(),
            window_style: "mini".to_string(),
            active_mode: "code".to_string(),
            input_device_name: "Studio Mic".to_string(),
            live_preview: false,
            start_minimized: true,
            ..Default::default()
        };
        cfg.vocabulary
            .insert("local dictate".to_string(), "LocalDictate".to_string());
        assert!(cfg.validate().is_ok());

        let tmp = std::env::temp_dir().join("localdictate_rust_cfg_test.json");
        let _ = fs::remove_file(&tmp);
        save_config(&cfg, &tmp).unwrap();
        let loaded = load_config(&tmp).unwrap();
        assert_eq!(loaded, cfg);
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn legacy_json_and_shortcut_validation() {
        let legacy_json = r#"{"hotkey": "."}"#;
        let parsed: DictateConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.hotkey, ".");
        assert_eq!(parsed.push_to_talk_hotkey, "ctrl+space");
        assert_eq!(parsed.toggle_hotkey, "ctrl+shift+space");
        assert_eq!(parsed.cancel_hotkey, "esc");
        assert_eq!(parsed.change_mode_hotkey, "ctrl+alt+k");
        assert_eq!(parsed.window_style, "classic");
        assert_eq!(parsed.active_mode, "voice_to_text");
        assert_eq!(parsed.input_device_name, "");
        assert!(parsed.live_preview);
        assert!(!parsed.start_minimized);
        assert!(parsed.validate().is_ok());

        let mut bad = DictateConfig {
            push_to_talk_hotkey: "ctrl+shift".to_string(),
            ..Default::default()
        };
        assert!(bad.validate().is_err());

        bad.push_to_talk_hotkey = String::new();
        assert!(bad.validate().is_ok());
    }

    #[test]
    fn loads_workspace_config_if_present() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("localdictate.config.json");
        if p.exists() {
            // The user edits this file; only require that it loads and validates.
            load_config(&p).unwrap();
        }
    }
}
