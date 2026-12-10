//! Whisper medium.en through a faster-whisper Python sidecar (`scripts/whisper_sidecar.py`).
//! Rust writes the clip to a temp WAV, sends one JSON line, and reads one JSON line back.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use crate::engine::BatchModel;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(300);
const MODEL_FOLDER: &str = "faster-whisper-medium.en";

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).map(PathBuf::from)
}

pub fn resolve_python(explicit: &str) -> Option<PathBuf> {
    if !explicit.trim().is_empty() {
        return Some(PathBuf::from(explicit.trim()));
    }
    env_path("LOCALDICTATE_WHISPER_PYTHON")
        .or_else(|| exe_dir().map(|d| d.join("whisper").join("python").join("python.exe")))
        .filter(|p| p.is_file())
}

pub fn resolve_model_dir(explicit: &str) -> PathBuf {
    resolve_model_dir_in(explicit, "")
}

pub fn resolve_model_dir_in(explicit: &str, models_dir: &str) -> PathBuf {
    if !explicit.trim().is_empty() {
        return PathBuf::from(explicit.trim());
    }
    if let Some(p) = env_path("LOCALDICTATE_WHISPER_MODEL_DIR") {
        return p;
    }
    if let Some(p) = crate::config::existing_model_folder(models_dir, MODEL_FOLDER, has_model_file) {
        return p;
    }
    if let Some(p) = exe_dir().map(|d| d.join("models").join(MODEL_FOLDER)).filter(|p| has_model_file(p)) {
        return p;
    }
    crate::config::model_folder(models_dir, MODEL_FOLDER)
}

fn has_model_file(dir: &Path) -> bool {
    dir.join("model.bin").is_file()
}

fn resolve_script() -> Option<PathBuf> {
    if let Some(p) = env_path("LOCALDICTATE_WHISPER_SIDECAR") {
        return Some(p);
    }
    let start = exe_dir()?;
    if let Some(p) = Some(start.join("whisper_sidecar.py")).filter(|p| p.is_file()) {
        return Some(p);
    }
    start
        .ancestors()
        .take(7)
        .map(|d| d.join("scripts").join("whisper_sidecar.py"))
        .find(|p| p.is_file())
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Proc {
    fn ask(&mut self, request: &serde_json::Value, timeout: Duration) -> Result<serde_json::Value, String> {
        writeln!(self.stdin, "{request}").map_err(|e| format!("Whisper sidecar write failed: {e}"))?;
        self.stdin.flush().map_err(|e| format!("Whisper sidecar flush failed: {e}"))?;
        let line = self.lines.recv_timeout(timeout).map_err(|_| match self.child.try_wait() {
            Ok(Some(status)) => format!("Whisper sidecar exited ({status})"),
            _ => "Whisper sidecar timed out".to_string(),
        })?;
        let reply: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("Whisper sidecar sent bad JSON: {e}"))?;
        match reply.get("error").and_then(|v| v.as_str()) {
            Some(err) => Err(format!("Whisper: {err}")),
            None => Ok(reply),
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "{{\"cmd\":\"quit\"}}");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct WhisperSidecar {
    python_setting: String,
    model_dir: PathBuf,
    proc: Option<Proc>,
}

impl WhisperSidecar {
    pub fn new(model_dir_setting: &str, models_dir: &str, python_setting: &str) -> Self {
        Self {
            python_setting: python_setting.to_string(),
            model_dir: resolve_model_dir_in(model_dir_setting, models_dir),
            proc: None,
        }
    }

    fn spawn(&self) -> Result<Proc, String> {
        let python = resolve_python(&self.python_setting)
            .ok_or("Whisper needs a python.exe with faster-whisper (set whisper_python)")?;
        let script = resolve_script().ok_or("whisper_sidecar.py not found")?;
        let mut child = Command::new(python)
            .arg("-u")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Failed starting Whisper sidecar: {e}"))?;
        let stdin = child.stdin.take().ok_or("Whisper sidecar has no stdin")?;
        let stdout = child.stdout.take().ok_or("Whisper sidecar has no stdout")?;
        let (tx, lines) = mpsc::channel();
        std::thread::Builder::new()
            .name("localdictate-whisper-out".to_string())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Failed spawning Whisper reader: {e}"))?;
        Ok(Proc { child, stdin, lines })
    }
}

fn write_wav(path: &Path, pcm16: &[u8]) -> Result<(), String> {
    let data_len = pcm16.len() as u32;
    let mut buf = Vec::with_capacity(44 + pcm16.len());
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_len).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&16_000u32.to_le_bytes());
    buf.extend_from_slice(&32_000u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(pcm16);
    std::fs::write(path, buf).map_err(|e| format!("Failed writing temp WAV: {e}"))
}

impl BatchModel for WhisperSidecar {
    fn is_ready(&self) -> bool {
        has_model_file(&self.model_dir)
            && resolve_python(&self.python_setting).is_some()
            && resolve_script().is_some()
    }

    fn is_loaded(&self) -> bool {
        self.proc.is_some()
    }

    fn describe(&self) -> String {
        self.model_dir.to_string_lossy().into_owned()
    }

    fn load(&mut self) -> Result<(), String> {
        if self.proc.is_some() {
            return Ok(());
        }
        if !self.is_ready() {
            return Err(format!(
                "Whisper not ready: need model.bin in {}, a python with faster-whisper, and whisper_sidecar.py",
                self.model_dir.display()
            ));
        }
        let mut proc = self.spawn()?;
        proc.ask(
            &serde_json::json!({"cmd": "load", "model_dir": self.model_dir, "device": "auto"}),
            LOAD_TIMEOUT,
        )?;
        self.proc = Some(proc);
        Ok(())
    }

    fn transcribe(&mut self, pcm16: &[u8]) -> Result<String, String> {
        if pcm16.len() < 3200 {
            return Ok(String::new());
        }
        self.load()?;
        let dir = std::env::temp_dir().join("LocalDictate");
        std::fs::create_dir_all(&dir).map_err(|e| format!("Failed creating temp dir: {e}"))?;
        let wav = dir.join(format!("whisper_{}.wav", std::process::id()));
        write_wav(&wav, pcm16)?;
        let proc = self.proc.as_mut().ok_or("Whisper sidecar not running")?;
        let result = proc.ask(&serde_json::json!({"cmd": "transcribe", "wav": wav}), TRANSCRIBE_TIMEOUT);
        let _ = std::fs::remove_file(&wav);
        match result {
            Ok(v) => Ok(v.get("text").and_then(|t| t.as_str()).unwrap_or_default().to_string()),
            Err(err) => {
                self.proc = None;
                Err(err)
            }
        }
    }

    fn unload(&mut self) {
        self.proc = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_matches_pcm_length() {
        let path = std::env::temp_dir().join("localdictate_whisper_wav_test.wav");
        write_wav(&path, &[0u8; 6400]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes.len(), 44 + 6400);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 6400);
    }
}
