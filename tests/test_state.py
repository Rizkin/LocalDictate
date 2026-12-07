from localdictate.state import ERROR, IDLE, PASTING, RECORDING, TRANSCRIBING, can_transition


def test_valid_transitions():
    assert can_transition(IDLE, RECORDING) is True
    assert can_transition(RECORDING, TRANSCRIBING) is True
    assert can_transition(RECORDING, IDLE) is True
    assert can_transition(TRANSCRIBING, PASTING) is True
    assert can_transition(TRANSCRIBING, IDLE) is True
    assert can_transition(PASTING, IDLE) is True
    assert can_transition(ERROR, IDLE) is True
    assert can_transition(RECORDING, ERROR) is True
    assert can_transition(TRANSCRIBING, ERROR) is True
    assert can_transition(PASTING, ERROR) is True


def test_invalid_transitions():
    assert can_transition(IDLE, PASTING) is False
    assert can_transition(IDLE, TRANSCRIBING) is False
    assert can_transition(IDLE, IDLE) is False
    assert can_transition(PASTING, RECORDING) is False
    assert can_transition("UNKNOWN", IDLE) is False
