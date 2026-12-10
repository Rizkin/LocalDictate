//! Atomic 10-minute segment persistence. Text only; audio is never written.
//!
//! Segment `k` covers session time `[k*10min, (k+1)*10min)` by line start. A segment rolls
//! over once the session clock passes its end *and* a finalized line at or beyond the
//! boundary exists (or a short grace elapses), so no line is cut mid-utterance.

use super::accumulator::{Gap, Line, TranscriptAccumulator};
use super::queue::SourceId;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const SEGMENT_MS: u64 = 10 * 60 * 1000;
/// With no later line, roll anyway this long after the boundary.
pub const ROLL_GRACE_MS: u64 = 15_000;
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineDoc {
    pub src: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GapDoc {
    pub src: String,
    pub at_ms: u64,
    pub len_ms: u64,
    pub cause: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentDoc {
    pub schema_version: u32,
    pub session_id: String,
    pub segment_index: u32,
    pub started_at_utc: String,
    pub session_ms_start: u64,
    pub session_ms_end: u64,
    pub devices: Vec<String>,
    pub lines: Vec<LineDoc>,
    pub gaps: Vec<GapDoc>,
    pub recycles: u32,
    pub warnings: Vec<String>,
}

pub fn line_doc(l: &Line) -> LineDoc {
    LineDoc { src: l.src.as_str().into(), start_ms: l.start_ms, end_ms: l.end_ms, text: l.text.clone() }
}

fn gap_doc(g: &Gap) -> GapDoc {
    GapDoc { src: g.src.as_str().into(), at_ms: g.at_ms, len_ms: g.len_ms, cause: g.cause.clone() }
}

/// `%LOCALAPPDATA%\LocalDictate\conversations` (temp dir if the variable is missing).
pub fn default_root() -> PathBuf {
    match std::env::var("LOCALAPPDATA") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v).join("LocalDictate").join("conversations"),
        _ => std::env::temp_dir().join("LocalDictate").join("conversations"),
    }
}

pub fn segment_file_name(index: u32) -> String {
    format!("segment_{index:03}.json")
}

/// Write `bytes` to `<path>.tmp`, flush + fsync, then rename over `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// `YYYY-MM-DDTHH:MM:SSZ` for the current wall clock.
pub fn utc_now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    iso_from_unix(secs)
}

pub fn iso_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub struct SegmentStore {
    dir: PathBuf,
    fallback_dir: PathBuf,
    session_id: String,
    started_at_utc: String,
    segment_ms: u64,
    index: u32,
    line_cursor: usize,
    gap_cursor: usize,
    warn_cursor: usize,
    recycles_base: u32,
    pending_lines: Vec<Line>,
    pending_gaps: Vec<Gap>,
    pending_warnings: Vec<String>,
    /// Closed segments, kept in memory for the whole session (text is tiny).
    docs: Vec<SegmentDoc>,
    persisted: Vec<bool>,
    last_error: Option<String>,
    ckpt_error: Option<String>,
    used_fallback: bool,
}

impl SegmentStore {
    pub fn new(root: &Path, session_id: &str) -> Self {
        Self::with_options(root, &std::env::temp_dir().join("LocalDictate").join("conversations"), session_id, SEGMENT_MS)
    }

    pub fn with_options(root: &Path, fallback_root: &Path, session_id: &str, segment_ms: u64) -> Self {
        Self {
            dir: root.join(session_id),
            fallback_dir: fallback_root.join(session_id),
            session_id: session_id.to_string(),
            started_at_utc: utc_now_iso(),
            segment_ms: segment_ms.max(1),
            index: 0,
            line_cursor: 0,
            gap_cursor: 0,
            warn_cursor: 0,
            recycles_base: 0,
            pending_lines: Vec::new(),
            pending_gaps: Vec::new(),
            pending_warnings: Vec::new(),
            docs: Vec::new(),
            persisted: Vec::new(),
            last_error: None,
            ckpt_error: None,
            used_fallback: false,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Directory the session lives in (the %TEMP% one once the fallback was used).
    pub fn session_dir(&self) -> &Path {
        if self.used_fallback {
            &self.fallback_dir
        } else {
            &self.dir
        }
    }

    pub fn segment_index(&self) -> u32 {
        self.index
    }

    pub fn segment_start_ms(&self) -> u64 {
        self.index as u64 * self.segment_ms
    }

    pub fn saved_count(&self) -> u32 {
        self.persisted.iter().filter(|p| **p).count() as u32
    }

    pub fn docs(&self) -> &[SegmentDoc] {
        &self.docs
    }

    /// Visible error while a segment is held in memory only.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref().or(self.ckpt_error.as_deref())
    }

    fn absorb(&mut self, acc: &TranscriptAccumulator) {
        self.pending_lines.extend(acc.lines()[self.line_cursor..].iter().cloned());
        self.line_cursor = acc.lines().len();
        self.pending_gaps.extend(acc.gaps()[self.gap_cursor..].iter().cloned());
        self.gap_cursor = acc.gaps().len();
        self.pending_warnings.extend(acc.warnings[self.warn_cursor..].iter().cloned());
        self.warn_cursor = acc.warnings.len();
    }

    /// The open segment as a document, plus the lines/gaps that belong to later segments.
    fn build_doc(
        &self,
        acc: &TranscriptAccumulator,
        devices: &[String],
        now_ms: u64,
        last: bool,
    ) -> (SegmentDoc, Vec<Line>, Vec<Gap>) {
        let start = self.segment_start_ms();
        let end = if last { now_ms.max(start) } else { start + self.segment_ms };
        let (mut lines, rest_lines): (Vec<Line>, Vec<Line>) =
            self.pending_lines.iter().cloned().partition(|l| last || l.start_ms < end);
        let (mut gaps, rest_gaps): (Vec<Gap>, Vec<Gap>) =
            self.pending_gaps.iter().cloned().partition(|g| last || g.at_ms < end);
        lines.sort_by_key(|l| (l.start_ms, l.src == SourceId::Others));
        gaps.sort_by_key(|g| g.at_ms);
        let doc = SegmentDoc {
            schema_version: SCHEMA_VERSION,
            session_id: self.session_id.clone(),
            segment_index: self.index,
            started_at_utc: self.started_at_utc.clone(),
            session_ms_start: start,
            session_ms_end: end,
            devices: devices.to_vec(),
            lines: lines.iter().map(line_doc).collect(),
            gaps: gaps.iter().map(gap_doc).collect(),
            recycles: acc.recycles_seen.saturating_sub(self.recycles_base),
            warnings: self.pending_warnings.clone(),
        };
        (doc, rest_lines, rest_gaps)
    }

    /// Crash safety: write the open segment so far to the file its close will replace.
    pub fn checkpoint(&mut self, acc: &TranscriptAccumulator, devices: &[String], now_ms: u64) {
        self.absorb(acc);
        let (doc, _, _) = self.build_doc(acc, devices, now_ms, false);
        self.ckpt_error = Self::write_doc(&self.dir, &doc)
            .err()
            .map(|e| format!("Could not checkpoint segment {} to {}: {e}", doc.segment_index, self.dir.display()));
    }

    fn close_segment(&mut self, acc: &TranscriptAccumulator, devices: &[String], now_ms: u64, last: bool) {
        let (doc, rest_lines, rest_gaps) = self.build_doc(acc, devices, now_ms, last);
        self.pending_lines = rest_lines;
        self.pending_gaps = rest_gaps;
        self.pending_warnings.clear();
        self.recycles_base = acc.recycles_seen;
        self.docs.push(doc);
        self.persisted.push(false);
        self.index += 1;
    }

    fn write_doc(dir: &Path, doc: &SegmentDoc) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(doc).map_err(|e| e.to_string())?;
        write_atomic(&dir.join(segment_file_name(doc.segment_index)), &json).map_err(|e| e.to_string())
    }

    /// Write every closed segment not yet on disk. Failures stay in memory and retry on the
    /// next call; the error is exposed through `last_error`.
    pub fn flush_pending(&mut self) {
        let mut err = None;
        for i in 0..self.docs.len() {
            if self.persisted[i] {
                continue;
            }
            match Self::write_doc(&self.dir, &self.docs[i]) {
                Ok(()) => self.persisted[i] = true,
                Err(e) => {
                    err = Some(format!("Could not save segment {} to {}: {e}", self.docs[i].segment_index, self.dir.display()));
                    break;
                }
            }
        }
        self.last_error = err;
    }

    /// Call every pump tick with the session clock. Rolls over when due.
    pub fn tick(&mut self, acc: &TranscriptAccumulator, devices: &[String], now_ms: u64) {
        self.absorb(acc);
        let boundary = self.segment_start_ms() + self.segment_ms;
        if now_ms >= boundary {
            let line_past = self.pending_lines.iter().any(|l| l.start_ms >= boundary);
            if line_past || now_ms >= boundary + ROLL_GRACE_MS {
                self.close_segment(acc, devices, now_ms, false);
            }
        }
        self.flush_pending();
    }

    /// Stop: flush the open segment. Unsaved segments go to the %TEMP% fallback if the
    /// primary location still fails.
    pub fn finish(&mut self, acc: &TranscriptAccumulator, devices: &[String], now_ms: u64) {
        self.absorb(acc);
        let has_open = !self.pending_lines.is_empty() || !self.pending_gaps.is_empty() || self.docs.is_empty();
        if has_open {
            self.close_segment(acc, devices, now_ms, true);
        }
        self.flush_pending();
        if self.persisted.iter().all(|p| *p) {
            return;
        }
        let primary_err = self.last_error.clone();
        let mut fb_err = None;
        for i in 0..self.docs.len() {
            if !self.persisted[i] {
                if let Err(e) = Self::write_doc(&self.fallback_dir, &self.docs[i]) {
                    fb_err = Some(e);
                    break;
                }
                self.persisted[i] = true;
                self.used_fallback = true;
            }
        }
        self.last_error = match fb_err {
            None => Some(format!(
                "{} Saved to {} instead.",
                primary_err.unwrap_or_default(),
                self.fallback_dir.display()
            )),
            Some(e) => Some(format!("{} Fallback also failed: {e}. Transcript is in memory only.", primary_err.unwrap_or_default())),
        };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::conversation::backend::BackendEvent;

    pub fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("ld-m4-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn fin(src: SourceId, t: &str, s: u64, e: u64) -> BackendEvent {
        BackendEvent::Final { src, text: t.into(), start_ms: s, end_ms: e }
    }

    #[test]
    fn atomic_write_leaves_no_tmp_and_valid_json() {
        let root = tmp("atomic");
        let mut st = SegmentStore::with_options(&root, &root.join("fb"), "s1", SEGMENT_MS);
        let mut acc = TranscriptAccumulator::new();
        acc.apply(fin(SourceId::Me, "hello", 100, 900));
        st.finish(&acc, &["me:Running".into()], 5_000);
        let dir = root.join("s1");
        let names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["segment_000.json"]);
        let doc: SegmentDoc = serde_json::from_slice(&fs::read(dir.join("segment_000.json")).unwrap()).unwrap();
        assert_eq!(doc.schema_version, 1);
        assert_eq!(doc.lines[0].text, "hello");
        assert_eq!(doc.lines[0].src, "me");
        assert_eq!(st.saved_count(), 1);
        assert!(st.last_error().is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollover_at_next_line_boundary_after_ten_minutes() {
        let root = tmp("roll");
        let mut st = SegmentStore::with_options(&root, &root.join("fb"), "s2", SEGMENT_MS);
        let mut acc = TranscriptAccumulator::new();
        acc.apply(fin(SourceId::Me, "early", 1_000, 2_000));
        st.tick(&acc, &[], 5_000);
        assert_eq!(st.saved_count(), 0);
        // Past 10 min but no line beyond the boundary yet: no rollover (inside grace).
        st.tick(&acc, &[], SEGMENT_MS + 1_000);
        assert_eq!(st.saved_count(), 0);
        acc.apply(fin(SourceId::Others, "late", SEGMENT_MS + 2_000, SEGMENT_MS + 3_000));
        st.tick(&acc, &[], SEGMENT_MS + 3_500);
        assert_eq!(st.saved_count(), 1);
        assert_eq!(st.segment_index(), 1);
        assert_eq!(st.docs()[0].lines.len(), 1);
        assert_eq!(st.docs()[0].session_ms_end, SEGMENT_MS);
        st.finish(&acc, &[], SEGMENT_MS + 4_000);
        assert_eq!(st.saved_count(), 2);
        assert_eq!(st.docs()[1].lines[0].text, "late");
        assert!(root.join("s2").join("segment_001.json").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grace_rolls_silent_segment() {
        let root = tmp("grace");
        let mut st = SegmentStore::with_options(&root, &root.join("fb"), "s3", 1_000);
        let mut acc = TranscriptAccumulator::new();
        acc.apply(fin(SourceId::Me, "a", 100, 200));
        st.tick(&acc, &[], 1_000 + ROLL_GRACE_MS);
        assert_eq!(st.saved_count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn disk_failure_keeps_memory_retries_and_falls_back_on_stop() {
        let base = tmp("fail");
        fs::create_dir_all(&base).unwrap();
        // A *file* where the session directory must be: create_dir_all fails.
        let blocked_root = base.join("blocked");
        fs::write(&blocked_root, b"x").unwrap();
        let fb = base.join("fallback");
        let mut st = SegmentStore::with_options(&blocked_root, &fb, "s4", 1_000);
        let mut acc = TranscriptAccumulator::new();
        acc.apply(fin(SourceId::Me, "keep me", 100, 200));
        acc.apply(fin(SourceId::Me, "next", 1_500, 1_900));
        st.tick(&acc, &[], 2_000);
        assert_eq!(st.docs().len(), 1, "segment stays in memory");
        assert_eq!(st.saved_count(), 0);
        assert!(st.last_error().unwrap().contains("Could not save"));
        st.tick(&acc, &[], 2_050); // retry on next tick, still failing, still visible
        assert!(st.last_error().is_some());
        st.finish(&acc, &[], 2_500);
        assert_eq!(st.saved_count(), 2);
        assert!(st.last_error().unwrap().contains("Saved to"));
        assert!(st.session_dir().starts_with(&fb));
        assert!(fb.join("s4").join("segment_000.json").is_file());
        assert!(fb.join("s4").join("segment_001.json").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn iso_timestamp_is_correct() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_709_210_096), "2024-02-29T12:34:56Z");
    }
}
