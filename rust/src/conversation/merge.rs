//! Deterministic offline merge of segment documents into one session.

use super::store::{GapDoc, LineDoc, SegmentDoc};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct MergedSession {
    pub session_id: String,
    pub started_at_utc: String,
    pub duration_ms: u64,
    pub segments: u32,
    pub devices: Vec<String>,
    pub lines: Vec<LineDoc>,
    pub gaps: Vec<GapDoc>,
    pub recycles: u32,
    pub warnings: Vec<String>,
}

fn src_rank(s: &str) -> u8 {
    if s == "me" {
        0
    } else {
        1
    }
}

/// Same input set always yields the same output, regardless of input order.
pub fn merge_docs(mut docs: Vec<SegmentDoc>) -> MergedSession {
    docs.sort_by_key(|d| d.segment_index);
    let mut m = MergedSession {
        session_id: docs.first().map(|d| d.session_id.clone()).unwrap_or_default(),
        started_at_utc: docs.first().map(|d| d.started_at_utc.clone()).unwrap_or_default(),
        duration_ms: 0,
        segments: docs.len() as u32,
        devices: Vec::new(),
        lines: Vec::new(),
        gaps: Vec::new(),
        recycles: 0,
        warnings: Vec::new(),
    };
    for d in docs {
        m.duration_ms = m.duration_ms.max(d.session_ms_end);
        for dev in d.devices {
            if !m.devices.contains(&dev) {
                m.devices.push(dev);
            }
        }
        m.lines.extend(d.lines);
        m.gaps.extend(d.gaps);
        m.recycles += d.recycles;
        for w in d.warnings {
            if !m.warnings.contains(&w) {
                m.warnings.push(w);
            }
        }
    }
    m.lines.sort_by(|a, b| {
        (a.start_ms, src_rank(&a.src), a.end_ms, &a.text).cmp(&(b.start_ms, src_rank(&b.src), b.end_ms, &b.text))
    });
    m.gaps.sort_by(|a, b| (a.at_ms, src_rank(&a.src), a.len_ms).cmp(&(b.at_ms, src_rank(&b.src), b.len_ms)));
    m
}

/// Read every `segment_*.json` in `dir` and merge. Unreadable files are reported, not fatal.
pub fn merge_dir(dir: &Path) -> Result<MergedSession, String> {
    let mut docs = Vec::new();
    let mut bad = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("segment_") && name.ends_with(".json")) {
            continue;
        }
        match std::fs::read(ent.path()).map_err(|e| e.to_string()).and_then(|b| {
            serde_json::from_slice::<SegmentDoc>(&b).map_err(|e| e.to_string())
        }) {
            Ok(d) => docs.push(d),
            Err(e) => bad.push(format!("{name}: {e}")),
        }
    }
    if docs.is_empty() {
        return Err(format!("no readable segments in {}", dir.display()));
    }
    let mut m = merge_docs(docs);
    for b in bad {
        m.warnings.push(format!("skipped unreadable segment {b}"));
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(i: u32, lines: Vec<(&str, u64, &str)>) -> SegmentDoc {
        SegmentDoc {
            schema_version: 1,
            session_id: "s".into(),
            segment_index: i,
            started_at_utc: "2026-01-01T00:00:00Z".into(),
            session_ms_start: i as u64 * 1000,
            session_ms_end: (i as u64 + 1) * 1000,
            devices: vec!["me:Running".into()],
            lines: lines
                .into_iter()
                .map(|(s, t, x)| LineDoc { src: s.into(), start_ms: t, end_ms: t + 100, text: x.into() })
                .collect(),
            gaps: vec![],
            recycles: 1,
            warnings: vec!["w".into()],
        }
    }

    #[test]
    fn merge_is_order_independent_and_sorted() {
        let a = doc(0, vec![("others", 500, "b"), ("me", 500, "a")]);
        let b = doc(1, vec![("me", 1200, "c")]);
        let m1 = merge_docs(vec![a.clone(), b.clone()]);
        let m2 = merge_docs(vec![b, a]);
        assert_eq!(m1, m2);
        let texts: Vec<_> = m1.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["a", "b", "c"], "ties: Me before Others");
        assert_eq!(m1.recycles, 2);
        assert_eq!(m1.warnings, vec!["w"]);
        assert_eq!(m1.duration_ms, 2000);
    }
}
