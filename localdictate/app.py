"""Main LocalDictate application orchestration and CLI."""

from __future__ import annotations

import argparse
import json
import queue
import sys
import threading
import wave
from pathlib import Path
from typing import Any, Sequence

from localdictate.audio.buffer import buffer_duration, frame_count
from localdictate.audio.capture import WindowsMicRecorder, list_input_devices
from localdictate.config import DictateConfig, load_config, save_config
from localdictate.platform.clipboard import paste_text
from localdictate.platform.hotkey import GlobalHotkeyListener
from localdictate.platform.tray import SystemTrayIcon
from localdictate.state import ERROR, IDLE, PASTING, RECORDING, TRANSCRIBING, can_transition
from localdictate.text.cleaner import TranscriptCleaner
from localdictate.transcription.engine import MoonshineTranscriber, Transcriber


class LocalDictateApp:
    """Coordinates audio capture, offline transcription, text cleaning, and paste."""

    def __init__(
        self,
        config: DictateConfig | None = None,
        *,
        transcriber: Transcriber | Any | None = None,
        recorder: Any | None = None,
        cleaner: TranscriptCleaner | None = None,
        hotkey_listener: GlobalHotkeyListener | Any | None = None,
        tray_icon: SystemTrayIcon | Any | None = None,
    ) -> None:
        self.config: DictateConfig = config if config is not None else DictateConfig()
        self.transcriber = (
            transcriber
            if transcriber is not None
            else MoonshineTranscriber(
                model_path=self.config.model_path or None,
                model_arch=self.config.model_arch,
            )
        )
        self.recorder = (
            recorder
            if recorder is not None
            else WindowsMicRecorder(
                sample_rate=self.config.sample_rate,
                channels=self.config.channels,
                sample_width=self.config.sample_width,
                device_index=self.config.device_index,
                max_seconds=self.config.max_seconds,
                device_name=self.config.input_device_name,
            )
        )
        self.cleaner = (
            cleaner
            if cleaner is not None
            else TranscriptCleaner(
                fillers=self.config.fillers,
                vocabulary=self.config.vocabulary,
                ensure_punctuation=self.config.ensure_punctuation,
                mode=self.config.active_mode,
            )
        )
        self._hotkey_listener = hotkey_listener
        self._tray_icon = tray_icon

        self._lock = threading.Lock()
        self._state: str = IDLE
        self._stop_event = threading.Event()
        self._last_error: str | None = None
        self._last_audio_stats: dict[str, Any] | None = None
        self._stream_queue: queue.Queue[bytes | None] | None = None
        self._stream_thread: threading.Thread | None = None
        self._stream_error: BaseException | None = None

    @property
    def state(self) -> str:
        """Current application lifecycle state."""
        with self._lock:
            return self._state

    @property
    def last_error(self) -> str | None:
        """Last recorded error message, synchronized via _lock."""
        with self._lock:
            return self._last_error

    @last_error.setter
    def last_error(self, value: str | None) -> None:
        with self._lock:
            self._last_error = value

    @property
    def last_audio_stats(self) -> dict[str, Any] | None:
        """Stats for the most recently processed audio payload, synchronized via _lock."""
        with self._lock:
            return dict(self._last_audio_stats) if self._last_audio_stats is not None else None

    @last_audio_stats.setter
    def last_audio_stats(self, value: dict[str, Any] | None) -> None:
        with self._lock:
            self._last_audio_stats = dict(value) if value is not None else None

    def _update_tray_tooltip(self, state: str) -> None:
        if self._tray_icon is not None:
            try:
                self._tray_icon.update_tooltip(f"LocalDictate ({state.title()})")
            except Exception:
                pass

    def _transition(self, target: str) -> None:
        with self._lock:
            if not can_transition(self._state, target):
                raise RuntimeError(f"Invalid state transition: {self._state} -> {target}")
            self._state = target
        self._update_tray_tooltip(target)

    def _begin_transcribing(self) -> None:
        entered_recording = False
        with self._lock:
            if self._state == IDLE and can_transition(IDLE, RECORDING):
                self._state = RECORDING
                entered_recording = True
            if not can_transition(self._state, TRANSCRIBING):
                raise RuntimeError(f"Invalid state transition: {self._state} -> {TRANSCRIBING}")
            self._state = TRANSCRIBING
        if entered_recording:
            self._update_tray_tooltip(RECORDING)
        self._update_tray_tooltip(TRANSCRIBING)

    def _recover_to_idle(self, exc: BaseException) -> None:
        with self._lock:
            self._last_error = str(exc)
            if self._state != ERROR and can_transition(self._state, ERROR):
                self._state = ERROR
            if self._state != IDLE and can_transition(self._state, IDLE):
                self._state = IDLE
            elif self._state != IDLE:
                self._state = IDLE
        self._update_tray_tooltip(IDLE)

    def _record_audio_stats(self, pcm_bytes: bytes) -> None:
        self.last_audio_stats = {
            "bytes": len(pcm_bytes),
            "frames": frame_count(
                len(pcm_bytes),
                self.config.channels,
                self.config.sample_width,
            ),
            "duration_seconds": round(
                buffer_duration(
                    len(pcm_bytes),
                    self.config.sample_rate,
                    self.config.channels,
                    self.config.sample_width,
                ),
                4,
            ),
        }

    def process_audio(
        self,
        pcm_bytes: bytes,
        *,
        paste: bool = False,
        _already_transcribing: bool = False,
    ) -> str:
        """Transcribe PCM16 audio, clean the transcript, and optionally paste it."""
        if not _already_transcribing:
            self._begin_transcribing()
        try:
            self._record_audio_stats(pcm_bytes)
            raw_text = self.transcriber.transcribe(pcm_bytes, sample_rate=self.config.sample_rate)
            cleaned = self.cleaner.clean(raw_text)
            if paste and cleaned:
                self._transition(PASTING)
                paste_text(cleaned, preserve_clipboard=self.config.preserve_clipboard)
            self._transition(IDLE)
            return cleaned
        except Exception as exc:
            self._recover_to_idle(exc)
            raise

    def transcribe_wav(self, wav_path: str | Path, *, paste: bool = False) -> str:
        """Read a PCM WAV file matching the configured format and process it."""
        path = Path(wav_path)
        if not path.is_file():
            raise FileNotFoundError(f"WAV file not found: {path}")

        with wave.open(str(path), "rb") as wf:
            if wf.getcomptype() != "NONE":
                raise ValueError(f"Unsupported compressed WAV format: {wf.getcomptype()}")
            if wf.getnchannels() != self.config.channels:
                raise ValueError(
                    f"Expected {self.config.channels} channel(s), got {wf.getnchannels()}"
                )
            if wf.getsampwidth() != self.config.sample_width:
                raise ValueError(
                    f"Expected {self.config.sample_width}-byte samples, got {wf.getsampwidth()}"
                )
            if wf.getframerate() != self.config.sample_rate:
                raise ValueError(
                    f"Expected {self.config.sample_rate} Hz sample rate, got {wf.getframerate()}"
                )
            pcm_bytes = wf.readframes(wf.getnframes())

        return self.process_audio(pcm_bytes, paste=paste)

    def _can_stream_live(self) -> bool:
        return (
            hasattr(self.transcriber, "start_stream")
            and hasattr(self.transcriber, "push_pcm_chunk")
            and hasattr(self.transcriber, "finish_stream")
            and hasattr(self.recorder, "set_chunk_callback")
        )

    def _cleanup_stream_worker(self) -> None:
        if hasattr(self.recorder, "set_chunk_callback"):
            try:
                self.recorder.set_chunk_callback(None)
            except Exception:
                pass
        q = self._stream_queue
        t = self._stream_thread
        self._stream_queue = None
        self._stream_thread = None
        if q is not None:
            q.put(None)
        if t is not None and t is not threading.current_thread():
            t.join(timeout=5.0)
        if hasattr(self.transcriber, "abort_stream"):
            try:
                self.transcriber.abort_stream()
            except Exception:
                pass

    def toggle_recording(self) -> str:
        """Toggle between IDLE and RECORDING, streaming live when supported."""
        action = ""
        with self._lock:
            if self._state == IDLE and can_transition(IDLE, RECORDING):
                self._state = RECORDING
                action = "start"
            elif self._state == RECORDING and can_transition(RECORDING, TRANSCRIBING):
                self._state = TRANSCRIBING
                action = "stop"
            else:
                return ""

        if action == "start":
            self._update_tray_tooltip(RECORDING)
            try:
                if self._can_stream_live():
                    self.transcriber.start_stream()
                    q: queue.Queue[bytes | None] = queue.Queue()
                    self._stream_error = None
                    self._stream_queue = q

                    def _stream_worker() -> None:
                        while True:
                            chunk = q.get()
                            if chunk is None:
                                break
                            try:
                                self.transcriber.push_pcm_chunk(
                                    chunk,
                                    sample_rate=self.config.sample_rate,
                                )
                            except Exception as exc:
                                self._stream_error = exc
                                break

                    worker = threading.Thread(
                        target=_stream_worker,
                        name="localdictate-stream",
                        daemon=True,
                    )
                    self._stream_thread = worker
                    worker.start()
                    self.recorder.set_chunk_callback(q.put)
                self.recorder.start()
            except Exception as exc:
                self._cleanup_stream_worker()
                self._recover_to_idle(exc)
                raise
            return ""

        self._update_tray_tooltip(TRANSCRIBING)
        if hasattr(self.recorder, "set_chunk_callback"):
            try:
                self.recorder.set_chunk_callback(None)
            except Exception:
                pass
        try:
            pcm_bytes = self.recorder.stop()
        except Exception as exc:
            self._cleanup_stream_worker()
            self._recover_to_idle(exc)
            raise

        q = self._stream_queue
        worker = self._stream_thread
        if q is not None and worker is not None:
            self._stream_queue = None
            self._stream_thread = None
            try:
                self._record_audio_stats(pcm_bytes)
                q.put(None)
                worker.join(timeout=10.0)
                if self._stream_error is not None:
                    raise self._stream_error
                raw_text = self.transcriber.finish_stream()
                cleaned = self.cleaner.clean(raw_text)
                if self.config.auto_paste and cleaned:
                    self._transition(PASTING)
                    paste_text(cleaned, preserve_clipboard=self.config.preserve_clipboard)
                self._transition(IDLE)
                return cleaned
            except Exception as exc:
                if hasattr(self.transcriber, "abort_stream"):
                    try:
                        self.transcriber.abort_stream()
                    except Exception:
                        pass
                self._recover_to_idle(exc)
                raise

        return self.process_audio(
            pcm_bytes,
            paste=self.config.auto_paste,
            _already_transcribing=True,
        )

    def _on_hotkey(self) -> None:
        try:
            self.toggle_recording()
        except Exception as exc:
            self.last_error = str(exc)

    def health_check(self) -> dict[str, Any]:
        """Validate configuration, audio input devices, and transcription model readiness."""
        config_valid = True
        config_error: str | None = None
        try:
            self.config.validate()
        except Exception as exc:
            config_valid = False
            config_error = str(exc)

        devices_error: str | None = None
        try:
            devices = list_input_devices()
            device_count = len(devices)
        except Exception as exc:
            device_count = 0
            devices_error = str(exc)

        model_ready = (
            bool(self.transcriber.is_model_ready())
            if hasattr(self.transcriber, "is_model_ready")
            else True
        )

        return {
            "ok": config_valid and model_ready and devices_error is None,
            "state": self.state,
            "config_valid": config_valid,
            "config_error": config_error,
            "model_ready": model_ready,
            "input_devices": device_count,
            "devices_error": devices_error,
        }

    def start(self) -> None:
        """Start system tray icon and global hotkey listener."""
        self._stop_event.clear()
        if self._tray_icon is None:
            self._tray_icon = SystemTrayIcon(
                tooltip=f"LocalDictate ({self.state.title()})",
                on_toggle=self._on_hotkey,
                on_exit=self.stop,
            )
        if self._hotkey_listener is None:
            self._hotkey_listener = GlobalHotkeyListener(
                self.config.hotkey,
                self._on_hotkey,
            )

        self._tray_icon.start()
        try:
            self._hotkey_listener.start()
        except Exception:
            self._tray_icon.stop()
            raise
        if hasattr(self.transcriber, "preload_async"):
            try:
                self.transcriber.preload_async()
            except Exception:
                pass

    def stop(self) -> None:
        """Stop global hotkey listener, tray icon, active recording, and transcriber."""
        self._stop_event.set()
        if self._hotkey_listener is not None:
            try:
                self._hotkey_listener.stop()
            except Exception:
                pass
        if self._tray_icon is not None:
            try:
                self._tray_icon.stop()
            except Exception:
                pass

        stopping_recording = False
        with self._lock:
            if self._state == RECORDING and can_transition(RECORDING, ERROR):
                self._state = ERROR
                stopping_recording = True
        if stopping_recording:
            try:
                self.recorder.stop()
            except Exception as exc:
                self._cleanup_stream_worker()
                self._recover_to_idle(exc)
            else:
                self._cleanup_stream_worker()
                self._recover_to_idle(RuntimeError("Recording stopped during shutdown"))

        if hasattr(self.transcriber, "close"):
            try:
                self.transcriber.close()
            except Exception:
                pass

    def run_forever(self) -> None:
        """Start the application and block until stopped or interrupted."""
        self.start()
        try:
            while not self._stop_event.wait(0.25):
                pass
        except KeyboardInterrupt:
            pass
        finally:
            self.stop()


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="localdictate",
        description="Lightweight, fully offline Windows dictation application.",
    )
    parser.add_argument("--config", type=Path, help="Path to JSON configuration file.")
    parser.add_argument(
        "--write-default-config",
        type=Path,
        metavar="PATH",
        help="Write a default JSON configuration file to PATH and exit.",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Run health checks and print JSON status.",
    )
    parser.add_argument(
        "--list-devices",
        action="store_true",
        help="List available Windows audio input devices.",
    )
    parser.add_argument(
        "--transcribe-wav",
        type=Path,
        metavar="PATH",
        help="Transcribe a 16-bit mono 16 kHz WAV file.",
    )
    parser.add_argument(
        "--paste",
        action="store_true",
        help="Paste transcribed text when used with --transcribe-wav.",
    )
    parser.add_argument(
        "--run",
        action="store_true",
        help="Run the background tray and global hotkey listener.",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """CLI entrypoint for LocalDictate."""
    parser = _build_parser()
    args = parser.parse_args(list(argv) if argv is not None else None)

    if args.write_default_config is not None:
        save_config(DictateConfig(), args.write_default_config)
        print(f"Wrote default config to {args.write_default_config}")
        return 0

    config = load_config(args.config) if args.config is not None else DictateConfig()
    app = LocalDictateApp(config=config)

    if args.list_devices:
        for dev in list_input_devices():
            print(f"[{dev.index}] {dev.name} ({dev.channels} ch)")
        return 0

    if args.check:
        status = app.health_check()
        print(json.dumps(status, indent=2))
        return 0 if status["ok"] else 1

    if args.transcribe_wav is not None:
        text = app.transcribe_wav(args.transcribe_wav, paste=args.paste)
        print(text)
        return 0

    if args.run:
        app.run_forever()
        return 0

    parser.print_help()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
