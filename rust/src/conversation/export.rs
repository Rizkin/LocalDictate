//! Pure exporters (JSON / TXT / Markdown) and the manual-AI context helper.

use super::merge::MergedSession;
use super::store::{write_atomic, LineDoc};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Txt,
    Md,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "txt" => Some(Format::Txt),
            "md" => Some(Format::Md),
            "json" => Some(Format::Json),
            _ => None,
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Format::Txt => "txt",
            Format::Md => "md",
            Format::Json => "json",
        }
    }
}

pub fn fmt_clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn who(src: &str) -> &'static str {
    if src == "me" {
        "Me"
    } else {
        "Others"
    }
}

/// `MM:SS · Me: text` lines, one per utterance.
pub fn lines_to_text(lines: &[LineDoc]) -> String {
    let mut s = String::new();
    for l in lines {
        s.push_str(&format!("{} · {}: {}\n", fmt_clock(l.start_ms), who(&l.src), l.text));
    }
    s
}

pub fn to_txt(m: &MergedSession) -> String {
    let mut s = format!(
        "Conversation {}\nStarted: {}\nDuration: {}\n\n",
        m.session_id,
        m.started_at_utc,
        fmt_clock(m.duration_ms)
    );
    // Interleave gap markers at their time.
    let mut gi = 0;
    for l in &m.lines {
        while gi < m.gaps.len() && m.gaps[gi].at_ms <= l.start_ms {
            s.push_str(&gap_line(&m.gaps[gi]));
            gi += 1;
        }
        s.push_str(&format!("{} · {}: {}\n", fmt_clock(l.start_ms), who(&l.src), l.text));
    }
    for g in &m.gaps[gi..] {
        s.push_str(&gap_line(g));
    }
    s
}

fn gap_line(g: &super::store::GapDoc) -> String {
    format!("{} · [{} audio gap {:.1} s: {}]\n", fmt_clock(g.at_ms), who(&g.src), g.len_ms as f64 / 1000.0, g.cause)
}

pub fn to_md(m: &MergedSession) -> String {
    let mut s = format!(
        "# Conversation {}\n\n- Started: {}\n- Duration: {}\n- Segments: {}\n\n## Transcript\n\n",
        m.session_id,
        m.started_at_utc,
        fmt_clock(m.duration_ms),
        m.segments
    );
    let mut gi = 0;
    for l in &m.lines {
        while gi < m.gaps.len() && m.gaps[gi].at_ms <= l.start_ms {
            s.push_str(&format!("> {}", gap_line(&m.gaps[gi])));
            gi += 1;
        }
        s.push_str(&format!("**{}** · **{}**: {}\n\n", fmt_clock(l.start_ms), who(&l.src), l.text));
    }
    for g in &m.gaps[gi..] {
        s.push_str(&format!("> {}", gap_line(g)));
    }
    if !m.warnings.is_empty() {
        s.push_str("\n## Warnings\n\n");
        for w in &m.warnings {
            s.push_str(&format!("- {w}\n"));
        }
    }
    s
}

pub fn to_json(m: &MergedSession) -> String {
    let v = serde_json::json!({
        "schema_version": 1,
        "session_id": m.session_id,
        "started_at_utc": m.started_at_utc,
        "duration_ms": m.duration_ms,
        "segments": m.segments,
        "devices": m.devices,
        "lines": m.lines,
        "gaps": m.gaps,
        "recycles": m.recycles,
        "warnings": m.warnings,
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

pub fn render(m: &MergedSession, f: Format) -> String {
    match f {
        Format::Txt => to_txt(m),
        Format::Md => to_md(m),
        Format::Json => to_json(m),
    }
}

/// Write `conversation.<ext>` atomically into `dir`.
pub fn export_to(m: &MergedSession, f: Format, dir: &Path) -> Result<PathBuf, String> {
    let path = dir.join(format!("conversation.{}", f.ext()));
    write_atomic(&path, render(m, f).as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

pub const TAIL_MS: u64 = 60_000;

/// Manual-AI paste text: every line of the current segment plus the last 60 s of the
/// previous one as lead-in context. `lines` may be in any order.
pub fn context_text(lines: &[LineDoc], segment_start_ms: u64) -> String {
    let from = segment_start_ms.saturating_sub(TAIL_MS);
    let mut sel: Vec<LineDoc> = lines.iter().filter(|l| l.end_ms >= from).cloned().collect();
    sel.sort_by(|a, b| (a.start_ms, a.src != "me", &a.text).cmp(&(b.start_ms, b.src != "me", &b.text)));
    lines_to_text(&sel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::merge::merge_docs;
    use crate::conversation::store::{GapDoc, SegmentDoc};

    fn sample() -> MergedSession {
        merge_docs(vec![SegmentDoc {
            schema_version: 1,
            session_id: "abc".into(),
            segment_index: 0,
            started_at_utc: "2026-01-01T00:00:00Z".into(),
            session_ms_start: 0,
            session_ms_end: 125_000,
            devices: vec![],
            lines: vec![
                LineDoc { src: "others".into(), start_ms: 65_000, end_ms: 66_000, text: "Hi there".into() },
                LineDoc { src: "me".into(), start_ms: 3_000, end_ms: 4_000, text: "Hello".into() },
            ],
            gaps: vec![GapDoc { src: "me".into(), at_ms: 10_000, len_ms: 2_500, cause: "queue overflow".into() }],
            recycles: 0,
            warnings: vec![],
        }])
    }

    #[test]
    fn txt_is_deterministic_and_exact() {
        let m = sample();
        let want = "Conversation abc\nStarted: 2026-01-01T00:00:00Z\nDuration: 02:05\n\n\
00:03 · Me: Hello\n00:10 · [Me audio gap 2.5 s: queue overflow]\n01:05 · Others: Hi there\n";
        assert_eq!(to_txt(&m), want);
        assert_eq!(to_txt(&m), to_txt(&sample()));
    }

    #[test]
    fn md_and_json_contain_the_data() {
        let m = sample();
        let md = to_md(&m);
        assert!(md.starts_with("# Conversation abc"));
        assert!(md.contains("**00:03** · **Me**: Hello"));
        assert!(md.contains("> 00:10 · [Me audio gap"));
        let j: serde_json::Value = serde_json::from_str(&to_json(&m)).unwrap();
        assert_eq!(j["schema_version"], 1);
        assert_eq!(j["lines"][0]["text"], "Hello");
        assert_eq!(j["lines"][1]["src"], "others");
        assert_eq!(to_json(&m), to_json(&sample()));
    }

    #[test]
    fn context_includes_current_segment_plus_sixty_second_tail() {
        let mk = |t: u64, x: &str| LineDoc { src: "me".into(), start_ms: t, end_ms: t + 500, text: x.into() };
        let lines = vec![mk(100_000, "old"), mk(545_000, "tail"), mk(610_000, "cur")];
        let c = context_text(&lines, 600_000);
        assert!(!c.contains("old"));
        assert!(c.contains("tail") && c.contains("cur"));
        assert!(c.starts_with("09:05 · Me: tail\n"));
    }
}
