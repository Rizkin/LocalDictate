# localdictate/state.py

IDLE = "IDLE"
RECORDING = "RECORDING"
TRANSCRIBING = "TRANSCRIBING"
PASTING = "PASTING"
ERROR = "ERROR"

allowed = {
    IDLE: {RECORDING},
    RECORDING: {TRANSCRIBING, IDLE, ERROR},
    TRANSCRIBING: {PASTING, IDLE, ERROR},
    PASTING: {IDLE, ERROR},
    ERROR: {IDLE}
}

def can_transition(current: str, target: str) -> bool:
    return target in allowed.get(current, ())
