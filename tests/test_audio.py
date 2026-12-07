import pytest
from localdictate.audio.buffer import (
    buffer_duration,
    bytes_per_frame,
    exceeds_byte_limit,
    frame_count,
    max_buffer_bytes,
)
from localdictate.audio.capture import WindowsMicRecorder
from localdictate.audio.devices import is_valid_device


def test_bytes_per_frame():
    assert bytes_per_frame(1, 2) == 2
    assert bytes_per_frame(2, 2) == 4
    with pytest.raises(ValueError):
        bytes_per_frame(0, 2)
    with pytest.raises(ValueError):
        bytes_per_frame(1, 0)


def test_frame_count():
    assert frame_count(0, 1, 2) == 0
    assert frame_count(3200, 1, 2) == 1600
    assert frame_count(4000, 2, 2) == 1000
    with pytest.raises(ValueError):
        frame_count(-1, 1, 2)


def test_buffer_duration():
    assert buffer_duration(0, 16000, 1, 2) == 0.0
    assert buffer_duration(32000, 16000, 1, 2) == pytest.approx(1.0)
    assert buffer_duration(64000, 16000, 2, 2) == pytest.approx(1.0)
    with pytest.raises(ValueError):
        buffer_duration(-2, 16000, 1, 2)
    with pytest.raises(ValueError):
        buffer_duration(100, 0, 1, 2)


def test_exceeds_byte_limit():
    assert exceeds_byte_limit(100, 100) is False
    assert exceeds_byte_limit(101, 100) is True
    assert exceeds_byte_limit(0, 0) is False


def test_max_buffer_bytes():
    assert max_buffer_bytes(16000, 1, 2, 1.0) == 32000
    assert max_buffer_bytes(16000, 1, 2, 0.5) == 16000
    with pytest.raises(ValueError):
        max_buffer_bytes(0, 1, 2, 1.0)
    with pytest.raises(ValueError):
        max_buffer_bytes(16000, 1, 2, 0.0)


def test_is_valid_device():
    assert is_valid_device(0, 1) is True
    assert is_valid_device(1, 2) is True
    assert is_valid_device(2, 2) is False
    assert is_valid_device(-1, 2) is False
    assert is_valid_device(0, 0) is False


def test_windows_mic_recorder_requires_available_device(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("localdictate.audio.capture.list_input_devices", lambda: [])
    recorder = WindowsMicRecorder()
    with pytest.raises(OSError, match="No Windows audio input devices"):
        recorder.start()
