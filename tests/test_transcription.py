"""Tests for offline Moonshine speech-to-text engine."""

from __future__ import annotations

import os
import socket
import urllib.request
import wave
from pathlib import Path

import numpy as np
import pytest

from localdictate.transcription.engine import (
    MoonshineTranscriber,
    pcm16_to_float32,
    resolve_moonshine_model_dir,
)

def _resolve_wav_fixture() -> Path | None:
    env_wav = os.environ.get("LOCALDICTATE_TEST_WAV")
    candidates = [
        Path(env_wav) if env_wav else None,
        Path(__file__).resolve().parent.parent / "scratch" / "test_speech.wav",
    ]
    return next((p for p in candidates if p is not None and p.is_file()), None)


def test_pcm16_to_float32_values() -> None:
    assert pcm16_to_float32(b"").size == 0

    pcm = np.array([-32768, 0, 16384, 32767], dtype=np.int16).tobytes()
    out = pcm16_to_float32(pcm)
    assert out.dtype == np.float32
    assert np.allclose(out, np.array([-1.0, 0.0, 0.5, 32767 / 32768.0], dtype=np.float32))

    with pytest.raises(ValueError, match="even"):
        pcm16_to_float32(b"\x00\x01\x02")


def test_resolve_moonshine_model_dir_override(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    custom = tmp_path / "custom-model"
    assert resolve_moonshine_model_dir(custom) == custom.resolve()

    env_dir = tmp_path / "env-model"
    monkeypatch.setenv("LOCALDICTATE_MOONSHINE_MODEL_DIR", str(env_dir))
    assert resolve_moonshine_model_dir() == env_dir.resolve()


def test_missing_model_raises_file_not_found(tmp_path: Path) -> None:
    transcriber = MoonshineTranscriber(model_path=tmp_path / "nonexistent")
    assert transcriber.is_model_ready() is False
    with pytest.raises(FileNotFoundError, match="Moonshine model files not found"):
        transcriber.load()


def test_invalid_sample_rate_raises_value_error(tmp_path: Path) -> None:
    transcriber = MoonshineTranscriber(model_path=tmp_path)
    with pytest.raises(ValueError, match="16000 Hz"):
        transcriber.transcribe(b"\x00\x00", sample_rate=8000)


def test_empty_audio_returns_empty_string(tmp_path: Path) -> None:
    transcriber = MoonshineTranscriber(model_path=tmp_path / "missing")
    assert transcriber.transcribe(b"", sample_rate=16000) == ""


def test_offline_transcription_with_network_disabled(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def _deny_network(*_args: object, **_kwargs: object) -> None:
        raise OSError("network disabled")

    monkeypatch.setattr(socket, "create_connection", _deny_network)
    monkeypatch.setattr(urllib.request, "urlopen", _deny_network)

    wav_fixture = _resolve_wav_fixture()
    if wav_fixture is None:
        pytest.skip("test_speech.wav not present (set LOCALDICTATE_TEST_WAV to run)")

    with wave.open(str(wav_fixture), "rb") as wf:
        assert wf.getnchannels() == 1
        assert wf.getframerate() == 16000
        assert wf.getsampwidth() == 2
        pcm_bytes = wf.readframes(wf.getnframes())

    transcriber = MoonshineTranscriber()
    assert transcriber.is_model_ready() is True

    try:
        transcriber.load()
        text = transcriber.transcribe(pcm_bytes, sample_rate=16000)
    finally:
        transcriber.close()

    lowered = text.lower()
    assert "hello" in lowered
    assert "offline" in lowered
    assert "speech" in lowered


def test_streaming_offline_transcription_matches_batch() -> None:
    wav_fixture = _resolve_wav_fixture()
    if wav_fixture is None:
        pytest.skip("test_speech.wav not present (set LOCALDICTATE_TEST_WAV to run)")

    with wave.open(str(wav_fixture), "rb") as wf:
        pcm_bytes = wf.readframes(wf.getnframes())

    transcriber = MoonshineTranscriber()
    if not transcriber.is_model_ready():
        pytest.skip("Moonshine model files not present")

    try:
        transcriber.preload_async().join(timeout=15.0)
        assert transcriber.preload_error is None
        batch_text = transcriber.transcribe(pcm_bytes, sample_rate=16000)

        transcriber.start_stream(update_interval=0.25)
        chunk_bytes = 3200  # 100 ms at 16 kHz mono PCM16
        for offset in range(0, len(pcm_bytes), chunk_bytes):
            transcriber.push_pcm_chunk(pcm_bytes[offset : offset + chunk_bytes], sample_rate=16000)
        stream_text = transcriber.finish_stream()
    finally:
        transcriber.close()

    for word in ("hello", "offline", "speech"):
        assert word in batch_text.lower()
        assert word in stream_text.lower()
