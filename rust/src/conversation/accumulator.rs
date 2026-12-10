//! Collects `BackendEvent`s into an ordered, attributed transcript with explicit gaps.

use super::backend::{BackendEvent, RecyclePhase};
use super::queue::SourceId;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub src: SourceId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    pub src: SourceId,
    pub at_ms: u64,
    pub len_ms: u64,
    pub cause: String,
}

fn ix(src: SourceId) -> usize {
    match src {
        SourceId::Me => 0,
        SourceId::Others => 1,
    }
}

#[derive(Default)]
pub struct TranscriptAccumulator {
    lines: Vec<Line>,
    gaps: Vec<Gap>,
    partial: [Option<String>; 2],
    last_start: [u64; 2],
    queue_gaps_seen: [usize; 2],
    stalls_seen: [usize; 2],
    pub monotonic_fixes: u32,
    pub recycles_seen: u32,
    pub fatal: Option<String>,
    pub warnings: Vec<String>,
}

impl TranscriptAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, ev: BackendEvent) {
        match ev {
            BackendEvent::Partial { src, text, .. } => self.partial[ix(src)] = Some(text),
            BackendEvent::Final { src, text, start_ms, end_ms } => {
                self.partial[ix(src)] = None;
                let text = collapse_repeats(text.trim());
                if text.is_empty() {
                    return;
                }
                let i = ix(src);
                let mut start = start_ms;
                if start < self.last_start[i] {
                    start = self.last_start[i];
                    self.monotonic_fixes += 1;
                }
                let end = end_ms.max(start);
                self.last_start[i] = start;
                self.lines.push(Line { src, start_ms: start, end_ms: end, text });
            }
            BackendEvent::Recycling { phase } => {
                if phase == RecyclePhase::Done {
                    self.recycles_seen += 1;
                }
            }
            BackendEvent::Gap { src, at_ms, len_ms, cause } => self.gaps.push(Gap { src, at_ms, len_ms, cause }),
            BackendEvent::Warning(w) => self.warnings.push(w),
            BackendEvent::Fatal(e) => self.fatal = Some(e),
        }
    }

    pub fn apply_all(&mut self, evs: impl IntoIterator<Item = BackendEvent>) {
        for e in evs {
            self.apply(e);
        }
    }

    /// Record queue overflow gaps (`QueueStats::gaps`). Idempotent: only new entries are taken.
    pub fn record_queue_gaps(&mut self, src: SourceId, gaps: &[(u64, u64)]) {
        let seen = self.queue_gaps_seen[ix(src)];
        for &(at, len) in gaps.iter().skip(seen) {
            self.gaps.push(Gap { src, at_ms: at, len_ms: len, cause: "queue overflow".into() });
        }
        self.queue_gaps_seen[ix(src)] = gaps.len();
    }

    /// Record capture stalls (`QueueStats::stalls`). Idempotent like `record_queue_gaps`.
    pub fn record_stall_gaps(&mut self, src: SourceId, stalls: &[(u64, u64)]) {
        let seen = self.stalls_seen[ix(src)];
        for &(at, len) in stalls.iter().skip(seen) {
            self.gaps.push(Gap { src, at_ms: at, len_ms: len, cause: "capture stalled: stream reopened".into() });
        }
        self.stalls_seen[ix(src)] = stalls.len();
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    pub fn partial(&self, src: SourceId) -> Option<&str> {
        self.partial[ix(src)].as_deref()
    }

    pub fn text_for(&self, src: SourceId) -> String {
        self.lines.iter().filter(|l| l.src == src).map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    /// Merged view: lines and gap markers ordered by time (stable for ties).
    pub fn render(&self) -> String {
        enum Item<'a> {
            L(&'a Line),
            G(&'a Gap),
        }
        let mut items: Vec<(u64, Item)> = self.lines.iter().map(|l| (l.start_ms, Item::L(l))).collect();
        items.extend(self.gaps.iter().map(|g| (g.at_ms, Item::G(g))));
        items.sort_by_key(|(t, _)| *t);
        let mut s = String::new();
        for (_, it) in items {
            match it {
                Item::L(l) => {
                    let who = if l.src == SourceId::Me { "Me" } else { "Others" };
                    s.push_str(&format!("[{:>7.1}s] {who}: {}\n", l.start_ms as f64 / 1000.0, l.text));
                }
                Item::G(g) => s.push_str(&format!("[audio gap {:.1} s]\n", g.len_ms as f64 / 1000.0)),
            }
        }
        s
    }
}

const MIN_PHRASE: usize = 2;
const MAX_PHRASE: usize = 12;
const MIN_REPEATS: usize = 3;

fn norm_word(w: &str) -> String {
    w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(|c| c.to_lowercase()).collect()
}

/// Repetition-hallucination guard: a phrase of 2-12 words repeated 3+ times in a row
/// (ignoring case and punctuation) is kept once. Prefer the run covering the most words;
/// for equal coverage, keep the shortest repeating unit.
pub fn collapse_repeats(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let keys: Vec<String> = words.iter().map(|w| norm_word(w)).collect();
    let mut out: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let mut skip = 0;
        let mut len = 0;
        for l in MIN_PHRASE..=MAX_PHRASE {
            if i + l * MIN_REPEATS > words.len() {
                break;
            }
            let mut reps = 1;
            while i + (reps + 1) * l <= words.len() && keys[i..i + l] == keys[i + reps * l..i + (reps + 1) * l] {
                reps += 1;
            }
            let span = reps * l;
            if reps >= MIN_REPEATS && span > skip {
                skip = span;
                len = l;
            }
        }
        if skip > 0 {
            out.extend_from_slice(&words[i..i + len]);
            i += skip;
        } else {
            out.push(words[i]);
            i += 1;
        }
    }
    out.join(" ")
}

const STOP: &[&str] = &[
    "that", "this", "with", "have", "from", "they", "will", "would", "there", "their", "what", "about", "which",
    "when", "were", "been", "your", "into", "then", "than", "them", "some", "could", "other", "just", "like",
    "more", "also", "only", "over", "here", "very", "much",
];

/// Lowercased alphabetic words of 4+ letters that are not stopwords.
pub fn content_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphabetic() && c != '\'')
        .map(|w| w.trim_matches('\'').to_lowercase())
        .filter(|w| w.len() >= 4 && !STOP.contains(&w.as_str()))
        .collect()
}

/// Fraction of `own_output` content words that appear only in the *other* clip's vocabulary.
/// 0.0 means no leakage from the other source.
pub fn content_word_crosstalk(own_output: &str, own_ref: &str, other_ref: &str) -> f64 {
    let out = content_words(own_output);
    if out.is_empty() {
        return 0.0;
    }
    let own = content_words(own_ref);
    let other = content_words(other_ref);
    let leaked = out.iter().filter(|w| other.contains(*w) && !own.contains(*w)).count();
    leaked as f64 / out.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fin(src: SourceId, t: &str, s: u64, e: u64) -> BackendEvent {
        BackendEvent::Final { src, text: t.into(), start_ms: s, end_ms: e }
    }

    #[test]
    fn per_source_starts_are_made_monotonic() {
        let mut a = TranscriptAccumulator::new();
        a.apply(fin(SourceId::Me, "one", 1000, 2000));
        a.apply(fin(SourceId::Me, "two", 500, 900)); // regression after a recycle
        a.apply(fin(SourceId::Others, "x", 100, 200)); // other source unaffected
        let me: Vec<_> = a.lines().iter().filter(|l| l.src == SourceId::Me).collect();
        assert_eq!(me[1].start_ms, 1000);
        assert_eq!(me[1].end_ms, 1000);
        assert_eq!(a.monotonic_fixes, 1);
        assert_eq!(a.lines()[2].start_ms, 100);
    }

    #[test]
    fn queue_gaps_recorded_once_and_rendered() {
        let mut a = TranscriptAccumulator::new();
        a.apply(fin(SourceId::Me, "before", 0, 900));
        a.apply(fin(SourceId::Me, "after", 5000, 6000));
        a.record_queue_gaps(SourceId::Me, &[(3000, 3200)]);
        a.record_queue_gaps(SourceId::Me, &[(3000, 3200)]);
        assert_eq!(a.gaps().len(), 1);
        let r = a.render();
        let lines: Vec<&str> = r.lines().collect();
        assert!(lines[0].contains("before"));
        assert_eq!(lines[1], "[audio gap 3.2 s]");
        assert!(lines[2].contains("after"));
    }

    #[test]
    fn partial_cleared_by_final_and_empty_finals_ignored() {
        let mut a = TranscriptAccumulator::new();
        a.apply(BackendEvent::Partial { src: SourceId::Me, text: "he".into(), t_ms: 10 });
        assert_eq!(a.partial(SourceId::Me), Some("he"));
        a.apply(fin(SourceId::Me, "  ", 0, 10));
        a.apply(fin(SourceId::Me, "hello", 0, 10));
        assert_eq!(a.partial(SourceId::Me), None);
        assert_eq!(a.lines().len(), 1);
    }

    #[test]
    fn crosstalk_detects_other_clip_words_only() {
        let own = "Waiting for Godot tonight";
        let other = "The sweeping kitchen mountain";
        assert_eq!(content_word_crosstalk("waiting godot tonight", own, other), 0.0);
        assert!(content_word_crosstalk("waiting kitchen", own, other) > 0.4);
        // A word both clips share is not leakage.
        assert_eq!(content_word_crosstalk("tonight", own, "tonight again"), 0.0);
    }

    #[test]
    fn repeated_phrase_collapses_to_one() {
        assert_eq!(collapse_repeats(&["I'm going to do it."; 9].join(" ")), "I'm going to do it.");
        assert_eq!(collapse_repeats(&["So, I have to do this."; 11].join(" ")), "So, I have to do this.");
        assert_eq!(collapse_repeats("well i'm going to do it I'M GOING TO DO IT, i'm going to do it ok"), "well i'm going to do it ok");
    }

    #[test]
    fn normal_speech_and_short_repeats_are_untouched() {
        for t in ["no no no no", "thank you thank you", "I think so. I think so, really.", "one two three four"] {
            assert_eq!(collapse_repeats(t), t);
        }
    }

    #[test]
    fn repeated_phrase_with_an_internal_repeat_collapses_as_a_whole() {
        let phrase = "we go we go we go then";
        assert_eq!(collapse_repeats(&[phrase; 3].join(" ")), phrase);
    }

    #[test]
    fn final_events_are_guarded() {
        let mut a = TranscriptAccumulator::new();
        a.apply(fin(SourceId::Me, &["I'm going to do it."; 9].join(" "), 0, 5000));
        assert_eq!(a.lines()[0].text, "I'm going to do it.");
    }

    #[test]
    fn stall_gaps_recorded_once() {
        let mut a = TranscriptAccumulator::new();
        a.record_stall_gaps(SourceId::Others, &[(281_000, 20_000)]);
        a.record_stall_gaps(SourceId::Others, &[(281_000, 20_000)]);
        assert_eq!(a.gaps().len(), 1);
        assert_eq!(a.gaps()[0].len_ms, 20_000);
        assert!(a.gaps()[0].cause.contains("stalled"));
    }
}
