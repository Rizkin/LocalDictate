"""End-to-end and unit tests for TranscriptCleaner, LocalDictateApp, and CLI."""

from __future__ import annotations

import json
import wave
from pathlib import Path

import pytest

from localdictate.app import LocalDictateApp, main
from localdictate.config import DictateConfig
from localdictate.state import IDLE
from localdictate.text.cleaner import TranscriptCleaner
from localdictate.transcription.engine import MoonshineTranscriber


class _MockTranscriber:
    def __init__(self, text: str = "um hello world", *, fail: bool = False, ready: bool = True) -> None:
        self.text = text
        self.fail = fail
        self.ready = ready
        self.closed = False
        self.calls: list[tuple[bytes, int]] = []

    def is_model_ready(self) -> bool:
        return self.ready

    def close(self) -> None:
        self.closed = True

    def transcribe(self, pcm_bytes: bytes, sample_rate: int = 16000) -> str:
        self.calls.append((pcm_bytes, sample_rate))
        if self.fail:
            raise RuntimeError("mock transcription failure")
        return self.text


class _MockRecorder:
    def __init__(self, pcm_bytes: bytes = b"\x00\x00" * 160) -> None:
        self.pcm_bytes = pcm_bytes
        self.started = False
        self.stopped = False

    def start(self) -> None:
        self.started = True

    def stop(self) -> bytes:
        self.stopped = True
        return self.pcm_bytes


def _write_pcm_wav(path: Path, pcm_bytes: bytes, sample_rate: int = 16000) -> None:
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm_bytes)


def test_transcript_cleaner_pipeline() -> None:
    cleaner = TranscriptCleaner(
        fillers=("um", "uh", "er"),
        vocabulary={"open ai": "OpenAI", "ai": "AI"},
        ensure_punctuation=True,
    )
    assert cleaner.clean("um\r\nopen ai   uh  rocks") == "OpenAI rocks."
    assert cleaner.clean("   ") == ""
    with pytest.raises(TypeError):
        cleaner.clean(123)  # type: ignore[arg-type]


def test_app_process_audio_and_state_transitions(monkeypatch: pytest.MonkeyPatch) -> None:
    pasted: list[tuple[str, bool]] = []
    monkeypatch.setattr(
        "localdictate.app.paste_text",
        lambda text, preserve_clipboard=True: pasted.append((text, preserve_clipboard)),
    )
    transcriber = _MockTranscriber("uh hello cloud room")
    cleaner = TranscriptCleaner(vocabulary={"cloud room": "Cloudroom"})
    app = LocalDictateApp(
        config=DictateConfig(auto_paste=True, preserve_clipboard=True),
        transcriber=transcriber,
        cleaner=cleaner,
    )

    assert app.state == IDLE
    result = app.process_audio(b"\x01\x00" * 160, paste=True)
    assert result == "Hello Cloudroom."
    assert app.state == IDLE
    assert app.last_audio_stats == {
        "bytes": 320,
        "frames": 160,
        "duration_seconds": 0.01,
    }
    assert pasted == [("Hello Cloudroom.", True)]


def test_app_toggle_recording_and_error_recovery() -> None:
    recorder = _MockRecorder(b"\x01\x00" * 160)
    transcriber = _MockTranscriber(fail=True)
    app = LocalDictateApp(
        config=DictateConfig(auto_paste=False),
        transcriber=transcriber,
        recorder=recorder,
    )

    assert app.toggle_recording() == ""
    assert recorder.started is True
    assert app.state == "RECORDING"

    with pytest.raises(RuntimeError, match="mock transcription failure"):
        app.toggle_recording()

    assert recorder.stopped is True
    assert app.state == IDLE
    assert app.last_error == "mock transcription failure"


def test_app_transcribe_wav_validation(tmp_path: Path) -> None:
    wav_path = tmp_path / "sample.wav"
    _write_pcm_wav(wav_path, b"\x00\x00" * 320, sample_rate=16000)

    app = LocalDictateApp(
        config=DictateConfig(auto_paste=False),
        transcriber=_MockTranscriber("um testing wav"),
    )
    assert app.transcribe_wav(wav_path, paste=False) == "Testing wav."
    assert app.state == IDLE

    bad_rate_wav = tmp_path / "bad_rate.wav"
    _write_pcm_wav(bad_rate_wav, b"\x00\x00" * 320, sample_rate=8000)
    with pytest.raises(ValueError, match="16000 Hz"):
        app.transcribe_wav(bad_rate_wav)


def test_cli_check_and_transcribe_wav(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.setattr(
        "localdictate.app.MoonshineTranscriber",
        lambda model_path=None, model_arch=4: _MockTranscriber("hello cli", ready=True),
    )
    monkeypatch.setattr("localdictate.app.list_input_devices", lambda: [])

    rc_check = main(["--check"])
    assert rc_check == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["ok"] is True
    assert payload["config_valid"] is True
    assert payload["model_ready"] is True

    wav_path = tmp_path / "cli.wav"
    _write_pcm_wav(wav_path, b"\x00\x00" * 160, sample_rate=16000)
    rc_wav = main(["--transcribe-wav", str(wav_path)])
    assert rc_wav == 0
    assert capsys.readouterr().out.strip() == "Hello cli."


def test_live_moonshine_offline_wav_e2e() -> None:
    import os
    repo_root = Path(__file__).resolve().parent.parent
    candidates = [
        Path(os.environ["LOCALDICTATE_TEST_WAV"]) if os.environ.get("LOCALDICTATE_TEST_WAV") else None,
        repo_root / "scratch" / "test_speech.wav",
    ]
    wav_path = next((p for p in candidates if p is not None and p.exists()), None)
    if wav_path is None:
        pytest.skip("test_speech.wav not present")
    transcriber = MoonshineTranscriber()
    if not transcriber.is_model_ready():
        pytest.skip("Moonshine model files not present")

    app = LocalDictateApp(config=DictateConfig(auto_paste=False), transcriber=transcriber)
    result = app.transcribe_wav(wav_path, paste=False)
    assert isinstance(result, str)
    assert len(result) > 0
    assert app.state == IDLE


def test_app_live_start_health_stop_lifecycle() -> None:
    import time

    transcriber = _MockTranscriber("ready", ready=True)
    app = LocalDictateApp(
        config=DictateConfig(hotkey="ctrl+alt+f12", auto_paste=False),
        transcriber=transcriber,
    )
    t0 = time.perf_counter()
    app.start()
    try:
        health = app.health_check()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        assert health["config_valid"] is True
        assert health["model_ready"] is True
        assert health["state"] == IDLE
        assert elapsed_ms < 5000.0
    finally:
        app.stop()
    assert transcriber.closed is True


def test_app_stop_during_recording_stops_recorder_once() -> None:
    recorder = _MockRecorder(b"\x01\x00" * 160)
    transcriber = _MockTranscriber("unused", ready=True)
    app = LocalDictateApp(
        config=DictateConfig(auto_paste=False),
        transcriber=transcriber,
        recorder=recorder,
    )
    assert app.toggle_recording() == ""
    assert app.state == "RECORDING"
    app.stop()
    assert recorder.stopped is True
    assert transcriber.closed is True
    assert app.state == IDLE


def test_app_streaming_toggle_recording_and_preload() -> None:
    class _StreamingRecorder:
        def __init__(self) -> None:
            self._cb = None
            self.payload = b"\x01\x00" * 320

        def set_chunk_callback(self, cb) -> None:
            self._cb = cb

        def start(self) -> None:
            if self._cb is not None:
                self._cb(self.payload[:320])
                self._cb(self.payload[320:])

        def stop(self) -> bytes:
            return self.payload

    class _StreamingTranscriber(_MockTranscriber):
        def __init__(self) -> None:
            super().__init__("unused", ready=True)
            self.preloaded = False
            self.started = False
            self.chunks: list[bytes] = []

        def preload_async(self) -> None:
            self.preloaded = True

        def start_stream(self) -> None:
            self.started = True

        def push_pcm_chunk(self, pcm_bytes: bytes, sample_rate: int = 16000) -> None:
            assert sample_rate == 16000
            self.chunks.append(pcm_bytes)

        def finish_stream(self) -> str:
            return "um streamed text"

    transcriber = _StreamingTranscriber()
    recorder = _StreamingRecorder()
    app = LocalDictateApp(
        config=DictateConfig(hotkey="ctrl+alt+f12", auto_paste=False),
        transcriber=transcriber,
        recorder=recorder,
    )
    app.start()
    try:
        assert transcriber.preloaded is True
        assert app.toggle_recording() == ""
        assert transcriber.started is True
        result = app.toggle_recording()
        assert result == "Streamed text."
        assert b"".join(transcriber.chunks) == recorder.payload
        assert app.last_audio_stats == {"bytes": 640, "frames": 320, "duration_seconds": 0.02}
        assert app.state == IDLE
    finally:
        app.stop()


def test_app_wires_input_device_name_and_active_mode() -> None:
    app = LocalDictateApp(
        config=DictateConfig(
            input_device_name="My Mic",
            active_mode="code",
            auto_paste=False,
        ),
        transcriber=_MockTranscriber("um print hello"),
    )
    assert app.recorder.device_name == "My Mic"
    assert app.cleaner.mode == "code"
    assert app.process_audio(b"\x01\x00" * 160, paste=False) == "Print hello"
