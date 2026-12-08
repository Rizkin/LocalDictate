import time

import numpy as np
import pytest
import sounddevice as sd

from localdictate.audio.buffer import (
    buffer_duration,
    bytes_per_frame,
    exceeds_byte_limit,
    frame_count,
    max_buffer_bytes,
)
from localdictate.audio.capture import (
    AudioDevice,
    WindowsMicRecorder,
    _compute_rms_level,
    _convert_pcm_chunk,
    list_input_devices,
    resolve_sounddevice_index,
)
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


def test_list_input_devices_prefers_wasapi_and_skips_virtual(monkeypatch: pytest.MonkeyPatch) -> None:
    hostapis = [
        {"name": "MME", "default_input_device": 0},
        {"name": "Windows WASAPI", "default_input_device": 4},
    ]
    devices = [
        {"index": 0, "name": "Microsoft Sound Mapper - Input", "hostapi": 0, "max_input_channels": 2},
        {"index": 1, "name": "Microphone (Truncated MME Name", "hostapi": 0, "max_input_channels": 1},
        {"index": 2, "name": "Speakers (Realtek)", "hostapi": 1, "max_input_channels": 0},
        {"index": 3, "name": "Microphone Array (Realtek(R) Audio)", "hostapi": 1, "max_input_channels": 2},
        {"index": 4, "name": "Microphone (2- JBL FREE WFH Wireless Full Name)", "hostapi": 1, "max_input_channels": 1},
    ]
    monkeypatch.setattr("localdictate.audio.capture.sd.query_hostapis", lambda: hostapis)
    monkeypatch.setattr("localdictate.audio.capture.sd.query_devices", lambda: devices)

    result = list_input_devices()
    assert result == [
        AudioDevice(index=0, name="Microphone (2- JBL FREE WFH Wireless Full Name)", channels=1),
        AudioDevice(index=1, name="Microphone Array (Realtek(R) Audio)", channels=2),
    ]

    monkeypatch.setattr(
        "localdictate.audio.capture.sd.query_devices",
        lambda: (_ for _ in ()).throw(RuntimeError("portaudio error")),
    )
    assert list_input_devices() == []


def test_resolve_sounddevice_index_and_unknown_device(monkeypatch: pytest.MonkeyPatch) -> None:
    hostapis = [
        {"name": "MME", "default_input_device": 1},
        {"name": "Windows DirectSound", "default_input_device": 2},
        {"name": "Windows WASAPI", "default_input_device": 3},
    ]
    devices = [
        {"index": 0, "name": "Microsoft Sound Mapper - Input", "hostapi": 0, "max_input_channels": 2},
        {"index": 1, "name": "Mic A", "hostapi": 0, "max_input_channels": 1},
        {"index": 2, "name": "Mic A", "hostapi": 1, "max_input_channels": 1},
        {"index": 3, "name": "Mic A", "hostapi": 2, "max_input_channels": 1},
        {"index": 4, "name": "Mic B", "hostapi": 2, "max_input_channels": 2},
    ]
    monkeypatch.setattr("localdictate.audio.capture.sd.query_hostapis", lambda: hostapis)
    monkeypatch.setattr("localdictate.audio.capture.sd.query_devices", lambda: devices)

    assert resolve_sounddevice_index("", 0) is None
    assert resolve_sounddevice_index("Mic A", 0) == 3
    assert resolve_sounddevice_index("", 1) == 4
    assert resolve_sounddevice_index("Missing Mic", 0) is None

    recorder = WindowsMicRecorder(device_name="Missing Mic")
    with pytest.raises(ValueError, match="Audio input device not found"):
        recorder.start()


def test_convert_pcm_chunk_rms_and_fallback_resampling(monkeypatch: pytest.MonkeyPatch) -> None:
    assert _compute_rms_level(np.zeros((0, 1), dtype=np.int16)) == 0.0
    assert _compute_rms_level(np.zeros((100, 1), dtype=np.int16)) == 0.0
    loud_level = _compute_rms_level(np.full((100, 1), 8192, dtype=np.int16))
    assert 0.5 < loud_level <= 1.0

    stereo_48k = np.full((2400, 2), 4000, dtype=np.int16)
    mono_16k = _convert_pcm_chunk(stereo_48k, src_rate=48000, dst_rate=16000, dst_channels=1)
    assert mono_16k.dtype == np.int16
    assert mono_16k.shape == (800, 1)
    assert int(mono_16k[0, 0]) == 4000

    monkeypatch.setattr(
        "localdictate.audio.capture.list_input_devices",
        lambda: [AudioDevice(index=0, name="Mock WASAPI Mic", channels=2)],
    )
    monkeypatch.setattr(
        "localdictate.audio.capture.resolve_sounddevice_index",
        lambda device_name="", device_index=0: 21,
    )
    monkeypatch.setattr(
        "localdictate.audio.capture.sd.query_devices",
        lambda dev=None, kind=None: {
            "name": "Mock WASAPI Mic",
            "default_samplerate": 48000.0,
            "max_input_channels": 2,
        },
    )

    attempted: list[tuple[int, int]] = []

    class _FakeStream:
        def __init__(self, *, samplerate, channels, dtype, blocksize, device, callback) -> None:
            attempted.append((samplerate, channels))
            if (samplerate, channels) != (48000, 2):
                raise sd.PortAudioError("Invalid format")
            self.callback = callback
            self.stopped = False
            self.closed = False

        def start(self) -> None:
            chunk = np.full((2400, 2), 2000, dtype=np.int16)
            self.callback(chunk, 2400, None, None)
            self.callback(chunk, 2400, None, None)

        def stop(self) -> None:
            self.stopped = True

        def close(self) -> None:
            self.closed = True

    monkeypatch.setattr("localdictate.audio.capture.sd.InputStream", _FakeStream)

    chunks: list[bytes] = []
    levels: list[float] = []
    recorder = WindowsMicRecorder(
        sample_rate=16000,
        channels=1,
        sample_width=2,
        device_name="Mock WASAPI Mic",
        max_seconds=0.06,  # 1920 bytes max
        chunk_ms=50,
    )
    recorder.set_chunk_callback(chunks.append)
    recorder.set_level_callback(levels.append)
    recorder.start()
    pcm = recorder.stop()

    assert attempted == [(16000, 1), (48000, 1), (48000, 2)]
    assert len(pcm) == 1920
    assert sum(len(c) for c in chunks) == 1920
    assert len(levels) >= 1
    assert all(0.0 < lvl <= 1.0 for lvl in levels)


def test_windows_mic_recorder_live_capture_no_hang() -> None:
    devices = list_input_devices()
    if not devices:
        pytest.skip("No audio input devices available")

    chunks: list[bytes] = []
    levels: list[float] = []
    recorder = WindowsMicRecorder(
        sample_rate=16000,
        channels=1,
        sample_width=2,
        device_index=0,
        chunk_ms=50,
        on_chunk=chunks.append,
        on_level=levels.append,
    )
    recorder.start()
    try:
        time.sleep(0.25)
    finally:
        t0 = time.perf_counter()
        pcm = recorder.stop()
        stop_ms = (time.perf_counter() - t0) * 1000.0

    assert stop_ms < 1500.0
    assert len(pcm) > 0
    assert len(pcm) % 2 == 0
    assert len(chunks) > 0
    assert len(levels) > 0
    assert all(isinstance(v, float) and 0.0 <= v <= 1.0 for v in levels)


def test_windows_mic_recorder_wasapi_named_device_resample_live() -> None:
    devices = list_input_devices()
    if not devices:
        pytest.skip("No audio input devices available")

    captured_pcm: bytes | None = None
    captured_levels: list[float] = []
    last_err: Exception | None = None

    for dev in devices:
        levels: list[float] = []
        recorder = WindowsMicRecorder(
            sample_rate=16000,
            channels=1,
            sample_width=2,
            device_name=dev.name,
            chunk_ms=50,
            on_level=levels.append,
        )
        try:
            recorder.start()
        except Exception as exc:
            last_err = exc
            continue
        try:
            time.sleep(0.25)
        finally:
            t0 = time.perf_counter()
            pcm = recorder.stop()
            stop_ms = (time.perf_counter() - t0) * 1000.0
        assert stop_ms < 1500.0
        if len(pcm) > 0:
            captured_pcm = pcm
            captured_levels = levels
            break

    if captured_pcm is None:
        pytest.skip(f"No responsive named WASAPI mic available for live test: {last_err}")

    assert len(captured_pcm) > 0
    assert len(captured_pcm) % 2 == 0
    assert len(captured_levels) > 0
    assert all(isinstance(v, float) and 0.0 <= v <= 1.0 for v in captured_levels)
