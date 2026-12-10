use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DictationMode {
    #[default]
    VoiceToText,
    Message,
    Code,
    Custom,
    Conversation,
}

impl DictationMode {
    pub fn from_str_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "message" => Self::Message,
            "code" => Self::Code,
            "custom" => Self::Custom,
            "conversation" => Self::Conversation,
            _ => Self::VoiceToText,
        }
    }

    pub fn as_str_id(self) -> &'static str {
        match self {
            Self::VoiceToText => "voice_to_text",
            Self::Message => "message",
            Self::Code => "code",
            Self::Custom => "custom",
            Self::Conversation => "conversation",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::VoiceToText => Self::Message,
            Self::Message => Self::Code,
            Self::Code => Self::Custom,
            Self::Custom => Self::Conversation,
            Self::Conversation => Self::VoiceToText,
        }
    }
}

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

fn strip_single_trailing_period(text: &str) -> String {
    if text.ends_with('.') && !text.ends_with("..") {
        text[..text.len() - 1].trim_end().to_string()
    } else {
        text.to_string()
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
    fn clean_base(&self, raw: &str) -> String {
        let mut s = normalize_newlines(raw);
        let words: Vec<&str> = s.split_whitespace().collect();
        let filtered = strip_fillers(&words, &self.fillers);
        s = filtered.join(" ");
        for key in sort_vocab_keys(&self.vocabulary) {
            if let Some(val) = self.vocabulary.get(&key) {
                s = apply_vocab_entry(&s, &key, val);
            }
        }
        collapse_spaces(&s)
    }

    pub fn clean(&self, raw: &str) -> String {
        let s = self.clean_base(raw);
        if s.is_empty() {
            return String::new();
        }
        let s = capitalize_first(&s);
        if self.ensure_punctuation {
            ensure_terminal_punctuation(&s)
        } else {
            s
        }
    }

    pub fn clean_for_mode(&self, raw: &str, mode: DictationMode) -> String {
        match mode {
            DictationMode::VoiceToText | DictationMode::Custom | DictationMode::Conversation => {
                self.clean(raw)
            },
            DictationMode::Message => {
                let s = self.clean_base(raw);
                if s.is_empty() {
                    return String::new();
                }
                let s = capitalize_first(&s);
                strip_single_trailing_period(&s)
            }
            DictationMode::Code => {
                let s = self.clean_base(raw);
                if s.is_empty() {
                    return String::new();
                }
                strip_single_trailing_period(&s)
            }
        }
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

    #[test]
    fn dictation_modes_and_clean_for_mode() {
        assert_eq!(DictationMode::from_str_id("voice_to_text"), DictationMode::VoiceToText);
        assert_eq!(DictationMode::from_str_id("MESSAGE"), DictationMode::Message);
        assert_eq!(DictationMode::from_str_id("code"), DictationMode::Code);
        assert_eq!(DictationMode::from_str_id("custom"), DictationMode::Custom);
        assert_eq!(DictationMode::from_str_id("unknown"), DictationMode::VoiceToText);

        assert_eq!(DictationMode::VoiceToText.next(), DictationMode::Message);
        assert_eq!(DictationMode::Message.next(), DictationMode::Code);
        assert_eq!(DictationMode::Code.next(), DictationMode::Custom);
        assert_eq!(DictationMode::Custom.next(), DictationMode::Conversation);
        assert_eq!(DictationMode::Conversation.next(), DictationMode::VoiceToText);
        assert_eq!(DictationMode::from_str_id("conversation"), DictationMode::Conversation);
        assert_eq!(DictationMode::Conversation.as_str_id(), "conversation");

        let cleaner = TranscriptCleaner::default();
        assert_eq!(
            cleaner.clean_for_mode("um hey there.", DictationMode::VoiceToText),
            "Hey there."
        );
        assert_eq!(
            cleaner.clean_for_mode("um hey there.", DictationMode::Message),
            "Hey there"
        );
        assert_eq!(
            cleaner.clean_for_mode("hey there!", DictationMode::Message),
            "Hey there!"
        );
        assert_eq!(
            cleaner.clean_for_mode("wait...", DictationMode::Message),
            "Wait..."
        );
        assert_eq!(
            cleaner.clean_for_mode("um getUserById.", DictationMode::Code),
            "getUserById"
        );
        assert_eq!(
            cleaner.clean_for_mode("fooBar", DictationMode::Code),
            "fooBar"
        );
        assert_eq!(
            cleaner.clean_for_mode("um custom text", DictationMode::Custom),
            "Custom text."
        );
        assert_eq!(cleaner.clean_for_mode("   ", DictationMode::Code), "");
    }
}
