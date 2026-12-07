#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    Idle,
    Recording,
    Transcribing,
    Pasting,
    Error,
}

impl AppState {
    pub fn as_str(self) -> &'static str {
        match self {
            AppState::Idle => "IDLE",
            AppState::Recording => "RECORDING",
            AppState::Transcribing => "TRANSCRIBING",
            AppState::Pasting => "PASTING",
            AppState::Error => "ERROR",
        }
    }

    pub fn tooltip(self) -> String {
        let title = match self {
            AppState::Idle => "Idle",
            AppState::Recording => "Recording",
            AppState::Transcribing => "Transcribing",
            AppState::Pasting => "Pasting",
            AppState::Error => "Error",
        };
        format!("LocalDictate ({title})")
    }
}

pub fn can_transition(current: AppState, target: AppState) -> bool {
    matches!(
        (current, target),
        (AppState::Idle, AppState::Recording)
            | (AppState::Recording, AppState::Transcribing | AppState::Idle | AppState::Error)
            | (AppState::Transcribing, AppState::Pasting | AppState::Idle | AppState::Error)
            | (AppState::Pasting, AppState::Idle | AppState::Error)
            | (AppState::Error, AppState::Idle)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_and_invalid_transitions() {
        use AppState::*;
        assert!(can_transition(Idle, Recording));
        assert!(can_transition(Recording, Transcribing));
        assert!(can_transition(Recording, Idle));
        assert!(can_transition(Transcribing, Pasting));
        assert!(can_transition(Transcribing, Idle));
        assert!(can_transition(Pasting, Idle));
        assert!(can_transition(Error, Idle));

        assert!(!can_transition(Idle, Pasting));
        assert!(!can_transition(Idle, Transcribing));
        assert!(!can_transition(Idle, Idle));
        assert!(!can_transition(Pasting, Recording));
    }
}
