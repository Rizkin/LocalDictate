use std::collections::BTreeMap;

pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn ensure_terminal_punctuation(text: &str) -> String {
    if text.is_empty() || text.ends_with(['.', '!', '?']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

pub fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = String::with_capacity(text.len());
            for ch in first.to_uppercase() {
                out.push(ch);
            }
            out.push_str(chars.as_str());
            out
        }
    }
}

pub fn is_filler_token(token: &str, fillers: &[String]) -> bool {
    let norm = token.trim().to_lowercase();
    fillers.iter().any(|f| f.trim().to_lowercase() == norm)
}

pub fn strip_fillers(words: &[&str], fillers: &[String]) -> Vec<String> {
    words
        .iter()
        .filter(|w| !is_filler_token(w, fillers))
        .map(|w| (*w).to_string())
        .collect()
}

pub fn sort_vocab_keys(vocab: &BTreeMap<String, String>) -> Vec<String> {
    let mut keys: Vec<String> = vocab.keys().cloned().collect();
    keys.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
    keys
}

pub fn apply_vocab_entry(text: &str, source: &str, target: &str) -> String {
    if source.is_empty() {
        text.to_string()
    } else {
        text.replace(source, target)
    }
}

#[derive(Debug, Clone)]
pub struct TranscriptCleaner {
    pub fillers: Vec<String>,
    pub vocabulary: BTreeMap<String, String>,
    pub ensure_punctuation: bool,
}

impl Default for TranscriptCleaner {
    fn default() -> Self {
        Self {
            fillers: vec!["um".to_string(), "uh".to_string(), "er".to_string()],
            vocabulary: BTreeMap::new(),
            ensure_punctuation: true,
        }
    }
}

impl TranscriptCleaner {
    pub fn clean(&self, raw: &str) -> String {
        let mut s = normalize_newlines(raw);
        let words: Vec<&str> = s.split_whitespace().collect();
        let filtered = strip_fillers(&words, &self.fillers);
        s = filtered.join(" ");
        for key in sort_vocab_keys(&self.vocabulary) {
            if let Some(val) = self.vocabulary.get(&key) {
                s = apply_vocab_entry(&s, &key, val);
            }
        }
        s = collapse_spaces(&s);
        if s.is_empty() {
            return String::new();
        }
        s = capitalize_first(&s);
        if self.ensure_punctuation {
            s = ensure_terminal_punctuation(&s);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_pipeline_matches_python() {
        let mut vocab = BTreeMap::new();
        vocab.insert("open ai".to_string(), "OpenAI".to_string());
        vocab.insert("ai".to_string(), "AI".to_string());
        let cleaner = TranscriptCleaner {
            fillers: vec!["um".into(), "uh".into(), "er".into()],
            vocabulary: vocab,
            ensure_punctuation: true,
        };
        assert_eq!(cleaner.clean("um\r\nopen ai   uh  rocks"), "OpenAI rocks.");
        assert_eq!(cleaner.clean("   "), "");
        assert_eq!(
            cleaner.clean("Um hello local dictate testing offline speech recognition"),
            "Hello local dictate testing offline speech recognition."
        );
    }
}
