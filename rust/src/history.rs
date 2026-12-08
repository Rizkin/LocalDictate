use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_HISTORY_ENTRIES: usize = 500;

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub timestamp_iso: String,
    pub mode: String,
    pub duration_seconds: f64,
    pub text: String,
}

pub fn default_history_path() -> PathBuf {
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            return PathBuf::from(local_app)
                .join("LocalDictate")
                .join("history.json");
        }
    }
    std::env::temp_dir().join("LocalDictate").join("history.json")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

pub fn format_utc_iso8601(secs_since_epoch: u64) -> String {
    let days = (secs_since_epoch / 86_400) as i64;
    let rem = secs_since_epoch % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn generate_id_and_timestamp() -> (String, String) {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    let nanos = dur.subsec_nanos();
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let id = format!("dict-{secs}-{nanos:09}-{seq}");
    let ts = format_utc_iso8601(secs);
    (id, ts)
}

pub struct HistoryStore {
    path: PathBuf,
    entries: Mutex<Vec<HistoryEntry>>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::with_path(default_history_path())
    }

    pub fn with_path(path: PathBuf) -> Self {
        let store = Self {
            path,
            entries: Mutex::new(Vec::new()),
        };
        let _ = store.reload();
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reload(&self) -> Result<(), String> {
        if !self.path.exists() {
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "History lock poisoned".to_string())?;
            guard.clear();
            return Ok(());
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|e| format!("Failed reading history {}: {e}", self.path.display()))?;
        let mut parsed: Vec<HistoryEntry> = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid history JSON in {}: {e}", self.path.display()))?;
        parsed.truncate(MAX_HISTORY_ENTRIES);
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "History lock poisoned".to_string())?;
        *guard = parsed;
        Ok(())
    }

    pub fn list(&self) -> Vec<HistoryEntry> {
        self.entries
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn add(&self, entry: HistoryEntry) -> Result<(), String> {
        let snapshot = {
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "History lock poisoned".to_string())?;
            guard.insert(0, entry);
            if guard.len() > MAX_HISTORY_ENTRIES {
                guard.truncate(MAX_HISTORY_ENTRIES);
            }
            guard.clone()
        };
        self.save_entries(&snapshot)
    }

    pub fn record(
        &self,
        mode: &str,
        duration_seconds: f64,
        text: &str,
    ) -> Result<HistoryEntry, String> {
        let (id, timestamp_iso) = generate_id_and_timestamp();
        let clean_dur = if duration_seconds.is_finite() && duration_seconds >= 0.0 {
            (duration_seconds * 1000.0).round() / 1000.0
        } else {
            0.0
        };
        let entry = HistoryEntry {
            id,
            timestamp_iso,
            mode: mode.to_string(),
            duration_seconds: clean_dur,
            text: text.to_string(),
        };
        self.add(entry.clone())?;
        Ok(entry)
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let (removed, snapshot) = {
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "History lock poisoned".to_string())?;
            let before = guard.len();
            guard.retain(|e| e.id != id);
            let removed = guard.len() != before;
            (removed, if removed { Some(guard.clone()) } else { None })
        };
        if let Some(entries) = snapshot {
            self.save_entries(&entries)?;
        }
        Ok(removed)
    }

    pub fn clear(&self) -> Result<(), String> {
        let snapshot = {
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "History lock poisoned".to_string())?;
            guard.clear();
            Vec::new()
        };
        self.save_entries(&snapshot)
    }

    fn save_entries(&self, entries: &[HistoryEntry]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating history dir: {e}"))?;
            }
        }
        let json = serde_json::to_string_pretty(entries)
            .map_err(|e| format!("Failed serializing history: {e}"))?;

        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("history.json");
        let tmp_path = self
            .path
            .with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

        let write_res: Result<(), String> = (|| {
            let mut f = File::create(&tmp_path)
                .map_err(|e| format!("Failed creating temp history file: {e}"))?;
            f.write_all(json.as_bytes())
                .and_then(|_| f.write_all(b"\n"))
                .and_then(|_| f.sync_all())
                .map_err(|e| format!("Failed writing temp history file: {e}"))?;
            drop(f);
            fs::rename(&tmp_path, &self.path)
                .map_err(|e| format!("Failed replacing history {}: {e}", self.path.display()))?;
            Ok(())
        })();

        if write_res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_history_dir(name: &str) -> PathBuf {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "localdictate_hist_test_{}_{}_{}",
            name,
            std::process::id(),
            seq
        ))
    }

    #[test]
    fn utc_iso_formatting() {
        assert_eq!(format_utc_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc_iso8601(1_735_689_599), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn history_roundtrip_delete_clear_and_atomic_save() {
        let dir = temp_history_dir("roundtrip");
        let path = dir.join("history.json");
        let store = HistoryStore::with_path(path.clone());
        assert!(store.is_empty());

        let e1 = store.record("voice_to_text", 1.25, "First entry.").unwrap();
        let e2 = store.record("message", 2.5, "Second entry").unwrap();
        assert_eq!(store.len(), 2);

        let list = store.list();
        assert_eq!(list[0].id, e2.id);
        assert_eq!(list[1].id, e1.id);

        let reloaded = HistoryStore::with_path(path.clone());
        assert_eq!(reloaded.list(), list);

        assert!(reloaded.delete(&e1.id).unwrap());
        assert!(!reloaded.delete("nonexistent-id").unwrap());
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.list()[0].id, e2.id);

        reloaded.clear().unwrap();
        assert!(reloaded.is_empty());
        let after_clear = HistoryStore::with_path(path);
        assert!(after_clear.is_empty());

        let leftover_tmps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover_tmps.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_caps_at_500_entries() {
        let dir = temp_history_dir("cap500");
        let path = dir.join("history.json");
        let store = HistoryStore::with_path(path.clone());

        for i in 0..515 {
            store
                .add(HistoryEntry {
                    id: format!("id-{i}"),
                    timestamp_iso: "2026-01-01T00:00:00Z".to_string(),
                    mode: "voice_to_text".to_string(),
                    duration_seconds: 1.0,
                    text: format!("Item {i}"),
                })
                .unwrap();
        }
        assert_eq!(store.len(), MAX_HISTORY_ENTRIES);
        let list = store.list();
        assert_eq!(list.first().unwrap().id, "id-514");
        assert_eq!(list.last().unwrap().id, "id-15");

        let _ = fs::remove_dir_all(&dir);
    }
}
