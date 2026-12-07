"""Offline speech recognition backend using official moonshine-voice (CPU)."""

from __future__ import annotations

import ctypes
import os
import threading
import time
from pathlib import Path
from typing import Any, Protocol
from urllib.parse import urlparse

import numpy as np


DEFAULT_MODEL_ARCH = 4  # ModelArch.SMALL_STREAMING


class Transcriber(Protocol):
    """Protocol for offline speech-to-text engines."""

    def transcribe(self, pcm_bytes: bytes, sample_rate: int = 16000) -> str:
        """Transcribe 16-bit signed mono PCM audio into text."""
        ...


def pcm16_to_float32(pcm_bytes: bytes) -> np.ndarray:
    """Convert little-endian 16-bit signed PCM bytes to contiguous float32 [-1.0, 1.0]."""
    if len(pcm_bytes) % 2 != 0:
        raise ValueError("PCM16 byte length must be even")
    if not pcm_bytes:
        return np.zeros((0,), dtype=np.float32)
    arr = np.frombuffer(pcm_bytes, dtype=np.int16)
    return np.ascontiguousarray((arr.astype(np.float32) / 32768.0).clip(-1.0, 1.0))


def _default_cached_small_streaming_dir() -> Path | None:
    """Return the official moonshine_voice cache directory for Small Streaming if present."""
    try:
        from moonshine_voice import ModelArch
        from moonshine_voice.download import find_model_info, get_cache_dir

        info = find_model_info("en", ModelArch.SMALL_STREAMING)
        parsed = urlparse(info["download_url"])
        rel = parsed.path.lstrip("/")
        candidate = Path(get_cache_dir()) / parsed.netloc / rel
        if candidate.is_dir():
            return candidate
    except Exception:
        return None
    return None


def resolve_moonshine_model_dir(model_dir: str | Path | None = None) -> Path:
    """Resolve the Moonshine Small Streaming model directory without downloading."""
    if model_dir is not None:
        return Path(model_dir).expanduser().resolve()

    env_dir = os.environ.get("LOCALDICTATE_MOONSHINE_MODEL_DIR")
    if env_dir:
        return Path(env_dir).expanduser().resolve()

    cached = _default_cached_small_streaming_dir()
    if cached is not None:
        return cached.resolve()

    return (Path.home() / ".localdictate" / "models" / "moonshine-small-streaming").resolve()


def _extract_transcript_text(transcript_ptr: Any) -> str:
    """Extract concatenated UTF-8 line text directly from TranscriptC without copying audio buffers."""
    if not transcript_ptr:
        return ""
    transcript = transcript_ptr.contents
    parts: list[str] = []
    for i in range(int(transcript.line_count)):
        line_c = transcript.lines[i]
        if line_c.text:
            text = ctypes.string_at(line_c.text).decode("utf-8", errors="ignore").strip()
            if text:
                parts.append(text)
    return " ".join(parts).strip()


class MoonshineTranscriber:
    """Offline Moonshine Small Streaming transcriber backed by moonshine_voice on CPU."""

    def __init__(
        self,
        model_path: str | Path | None = None,
        model_arch: int = DEFAULT_MODEL_ARCH,
        *,
        options: dict[str, Any] | None = None,
    ) -> None:
        self.model_path = resolve_moonshine_model_dir(model_path)
        self.model_arch = int(model_arch)
        self._options = dict(options) if options else None
        self._lock = threading.Lock()
        self._transcriber: Any = None
        self._stream_handle: int | None = None
        self._stream_time = 0.0
        self._last_update_time = 0.0
        self._last_pass = 0.0
        self._update_interval = 0.35
        self._preload_thread: threading.Thread | None = None
        self.preload_error: BaseException | None = None

    def is_model_ready(self) -> bool:
        """Return True when the resolved model directory contains Moonshine artifacts."""
        if not self.model_path.is_dir():
            return False
        has_tokenizer = (self.model_path / "tokenizer.bin").is_file()
        has_weights = any(self.model_path.glob("*.ort")) or any(self.model_path.glob("*.onnx"))
        return has_tokenizer and has_weights

    def load(self) -> None:
        """Load the Moonshine transcriber into memory if not already loaded."""
        with self._lock:
            if self._transcriber is not None:
                return
            if not self.is_model_ready():
                raise FileNotFoundError(
                    f"Moonshine model files not found in: {self.model_path}"
                )

            from moonshine_voice import ModelArch, Transcriber as NativeTranscriber

            arch = ModelArch(self.model_arch)
            self._transcriber = NativeTranscriber(
                model_path=str(self.model_path),
                model_arch=arch,
                options=self._options,
            )

    def preload_async(self) -> threading.Thread:
        """Preload the Moonshine model asynchronously on a background daemon thread."""
        with self._lock:
            if self._preload_thread is not None and self._preload_thread.is_alive():
                return self._preload_thread
            self.preload_error = None

            def _worker() -> None:
                try:
                    self.load()
                except Exception as exc:
                    self.preload_error = exc

            t = threading.Thread(target=_worker, name="localdictate-preload", daemon=True)
            self._preload_thread = t
            t.start()
            return t

    def transcribe(self, pcm_bytes: bytes, sample_rate: int = 16000) -> str:
        """Transcribe 16 kHz mono 16-bit signed PCM audio into text (zero-copy f32 pointer)."""
        if sample_rate != 16000:
            raise ValueError(f"Moonshine requires 16000 Hz audio, got {sample_rate}")

        audio = pcm16_to_float32(pcm_bytes)
        if audio.size == 0:
            return ""

        self.load()
        from moonshine_voice.errors import check_error
        from moonshine_voice.moonshine_api import TranscriptC

        with self._lock:
            assert self._transcriber is not None
            lib = self._transcriber._lib
            out_transcript = ctypes.POINTER(TranscriptC)()
            ptr = audio.ctypes.data_as(ctypes.POINTER(ctypes.c_float))
            err = lib.moonshine_transcribe_without_streaming(
                self._transcriber._handle,
                ptr,
                int(audio.size),
                int(sample_rate),
                0,
                ctypes.byref(out_transcript),
            )
            check_error(err)
            return _extract_transcript_text(out_transcript)

    def start_stream(self, update_interval: float = 0.35) -> None:
        """Initialize and start a live Moonshine transcription stream."""
        self.load()
        from moonshine_voice.errors import check_error

        with self._lock:
            self._free_stream_locked(stop_first=False)
            assert self._transcriber is not None
            lib = self._transcriber._lib
            stream_handle = int(lib.moonshine_create_stream(self._transcriber._handle, 0))
            check_error(stream_handle)
            try:
                err = lib.moonshine_start_stream(self._transcriber._handle, stream_handle)
                check_error(err)
            except Exception:
                lib.moonshine_free_stream(self._transcriber._handle, stream_handle)
                raise
            self._stream_handle = stream_handle
            self._stream_time = 0.0
            self._last_update_time = 0.0
            self._last_pass = 0.0
            self._update_interval = float(update_interval)

    def push_pcm_chunk(self, pcm_bytes: bytes, sample_rate: int = 16000) -> None:
        """Push a 16 kHz mono PCM16 chunk into the active stream and run incremental decode."""
        if sample_rate != 16000:
            raise ValueError(f"Moonshine requires 16000 Hz audio, got {sample_rate}")
        audio = pcm16_to_float32(pcm_bytes)
        if audio.size == 0:
            return

        from moonshine_voice.errors import check_error
        from moonshine_voice.moonshine_api import TranscriptC

        with self._lock:
            if self._transcriber is None or self._stream_handle is None:
                raise RuntimeError("Transcription stream is not active")
            lib = self._transcriber._lib
            ptr = audio.ctypes.data_as(ctypes.POINTER(ctypes.c_float))
            err = lib.moonshine_transcribe_add_audio_to_stream(
                self._transcriber._handle,
                self._stream_handle,
                ptr,
                int(audio.size),
                int(sample_rate),
                0,
            )
            check_error(err)
            self._stream_time += float(audio.size) / float(sample_rate)
            needed = max(self._update_interval, self._last_pass)
            if self._stream_time - self._last_update_time >= needed:
                out_transcript = ctypes.POINTER(TranscriptC)()
                t0 = time.monotonic()
                err = lib.moonshine_transcribe_stream(
                    self._transcriber._handle,
                    self._stream_handle,
                    0,
                    ctypes.byref(out_transcript),
                )
                self._last_pass = time.monotonic() - t0
                check_error(err)
                self._last_update_time = self._stream_time

    def finish_stream(self) -> str:
        """Flush the active stream, run the final decode pass, extract text, and free it."""
        from moonshine_voice.errors import check_error
        from moonshine_voice.moonshine_api import TranscriptC

        with self._lock:
            if self._transcriber is None or self._stream_handle is None:
                raise RuntimeError("Transcription stream is not active")
            lib = self._transcriber._lib
            handle = self._transcriber._handle
            stream_handle = self._stream_handle
            try:
                err = lib.moonshine_stop_stream(handle, stream_handle)
                check_error(err)
                out_transcript = ctypes.POINTER(TranscriptC)()
                err = lib.moonshine_transcribe_stream(
                    handle,
                    stream_handle,
                    0,
                    ctypes.byref(out_transcript),
                )
                check_error(err)
                return _extract_transcript_text(out_transcript)
            finally:
                self._free_stream_locked(stop_first=False)

    def abort_stream(self) -> None:
        """Abort and free any active stream without raising."""
        with self._lock:
            self._free_stream_locked(stop_first=True)

    def _free_stream_locked(self, *, stop_first: bool) -> None:
        if self._transcriber is not None and self._stream_handle is not None:
            lib = self._transcriber._lib
            handle = self._transcriber._handle
            stream_handle = self._stream_handle
            if stop_first and handle is not None:
                try:
                    lib.moonshine_stop_stream(handle, stream_handle)
                except Exception:
                    pass
            if handle is not None:
                try:
                    lib.moonshine_free_stream(handle, stream_handle)
                except Exception:
                    pass
        self._stream_handle = None
        self._stream_time = 0.0
        self._last_update_time = 0.0
        self._last_pass = 0.0

    def close(self) -> None:
        """Release active stream and native transcriber resources."""
        with self._lock:
            self._free_stream_locked(stop_first=True)
            if self._transcriber is not None:
                self._transcriber.close()
                self._transcriber = None
