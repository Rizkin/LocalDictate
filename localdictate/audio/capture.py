"""Windows microphone capture via WASAPI/sounddevice with Win32 winmm compatibility exports."""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import threading
from dataclasses import dataclass
from typing import Any, Callable

import numpy as np
import sounddevice as sd

from localdictate.audio.buffer import bytes_per_frame, exceeds_byte_limit, max_buffer_bytes
from localdictate.audio.devices import is_valid_device

WAVE_FORMAT_PCM = 1
CALLBACK_NULL = 0x00000000
WHDR_DONE = 0x00000001
MMSYSERR_NOERROR = 0

_VIRTUAL_INPUT_PREFIXES = (
    "microsoft sound mapper",
    "primary sound capture driver",
)


class _WAVEFORMATEX(ctypes.Structure):
    _fields_ = [
        ("wFormatTag", wintypes.WORD),
        ("nChannels", wintypes.WORD),
        ("nSamplesPerSec", wintypes.DWORD),
        ("nAvgBytesPerSec", wintypes.DWORD),
        ("nBlockAlign", wintypes.WORD),
        ("wBitsPerSample", wintypes.WORD),
        ("cbSize", wintypes.WORD),
    ]


class _WAVEHDR(ctypes.Structure):
    _fields_ = [
        ("lpData", ctypes.c_char_p),
        ("dwBufferLength", wintypes.DWORD),
        ("dwBytesRecorded", wintypes.DWORD),
        ("dwUser", ctypes.POINTER(ctypes.c_ulong)),
        ("dwFlags", wintypes.DWORD),
        ("dwLoops", wintypes.DWORD),
        ("lpNext", ctypes.c_void_p),
        ("reserved", ctypes.c_void_p),
    ]


class _WAVEINCAPSW(ctypes.Structure):
    _fields_ = [
        ("wMid", wintypes.WORD),
        ("wPid", wintypes.WORD),
        ("vDriverVersion", wintypes.UINT),
        ("szPname", wintypes.WCHAR * 32),
        ("dwFormats", wintypes.DWORD),
        ("wChannels", wintypes.WORD),
        ("wReserved1", wintypes.WORD),
    ]


@dataclass(frozen=True)
class AudioDevice:
    index: int
    name: str
    channels: int


def _configure_winmm() -> None:
    """Configure explicit 64-bit ctypes signatures for winmm waveIn calls."""
    winmm = ctypes.windll.winmm
    winmm.waveInGetNumDevs.argtypes = []
    winmm.waveInGetNumDevs.restype = wintypes.UINT
    winmm.waveInGetDevCapsW.argtypes = [ctypes.c_size_t, ctypes.POINTER(_WAVEINCAPSW), wintypes.UINT]
    winmm.waveInGetDevCapsW.restype = wintypes.UINT
    winmm.waveInOpen.argtypes = [
        ctypes.POINTER(wintypes.HANDLE), wintypes.UINT, ctypes.POINTER(_WAVEFORMATEX),
        ctypes.c_size_t, ctypes.c_size_t, wintypes.DWORD,
    ]
    winmm.waveInOpen.restype = wintypes.UINT
    winmm.waveInPrepareHeader.argtypes = [wintypes.HANDLE, ctypes.POINTER(_WAVEHDR), wintypes.UINT]
    winmm.waveInPrepareHeader.restype = wintypes.UINT
    winmm.waveInUnprepareHeader.argtypes = [wintypes.HANDLE, ctypes.POINTER(_WAVEHDR), wintypes.UINT]
    winmm.waveInUnprepareHeader.restype = wintypes.UINT
    winmm.waveInAddBuffer.argtypes = [wintypes.HANDLE, ctypes.POINTER(_WAVEHDR), wintypes.UINT]
    winmm.waveInAddBuffer.restype = wintypes.UINT
    winmm.waveInStart.argtypes = [wintypes.HANDLE]
    winmm.waveInStart.restype = wintypes.UINT
    winmm.waveInStop.argtypes = [wintypes.HANDLE]
    winmm.waveInStop.restype = wintypes.UINT
    winmm.waveInReset.argtypes = [wintypes.HANDLE]
    winmm.waveInReset.restype = wintypes.UINT
    winmm.waveInClose.argtypes = [wintypes.HANDLE]
    winmm.waveInClose.restype = wintypes.UINT


def _hostapi_rank(name: str) -> int:
    """Return host API preference rank (lower is preferred)."""
    lowered = name.strip().lower()
    if lowered == "windows wasapi":
        return 0
    if lowered == "windows directsound":
        return 1
    if lowered == "mme":
        return 2
    if lowered == "windows wdm-ks":
        return 4
    return 3


def _is_virtual_input(name: str) -> bool:
    lowered = name.strip().lower()
    return any(lowered.startswith(prefix) for prefix in _VIRTUAL_INPUT_PREFIXES)


def list_input_devices() -> list[AudioDevice]:
    """Enumerate Windows audio input devices via sounddevice, preferring WASAPI."""
    try:
        hostapis = list(sd.query_hostapis())
        raw_devices = list(sd.query_devices())
    except Exception:
        return []

    by_hostapi: dict[int, list[tuple[int, dict[str, Any]]]] = {}
    for idx, dev in enumerate(raw_devices):
        if int(dev.get("max_input_channels", 0) or 0) > 0:
            pa_idx = int(dev.get("index", idx))
            api_idx = int(dev.get("hostapi", 0) or 0)
            by_hostapi.setdefault(api_idx, []).append((pa_idx, dev))

    if not by_hostapi:
        return []

    ordered_apis = sorted(
        enumerate(hostapis),
        key=lambda item: (_hostapi_rank(str(item[1].get("name", ""))), item[0]),
    )
    chosen_api_idx: int | None = None
    for api_idx, _ in ordered_apis:
        if by_hostapi.get(api_idx):
            chosen_api_idx = api_idx
            break

    if chosen_api_idx is None:
        chosen_api_idx = next(iter(by_hostapi))

    candidates = by_hostapi[chosen_api_idx]
    hardware = [(pa_idx, dev) for pa_idx, dev in candidates if not _is_virtual_input(str(dev.get("name", "")))]
    pool = hardware if hardware else candidates

    default_pa_idx = int(hostapis[chosen_api_idx].get("default_input_device", -1)) if chosen_api_idx < len(hostapis) else -1
    prioritized: list[tuple[int, dict[str, Any]]] = []
    for pa_idx, dev in pool:
        if pa_idx == default_pa_idx:
            prioritized.append((pa_idx, dev))
    for pa_idx, dev in pool:
        if pa_idx != default_pa_idx:
            prioritized.append((pa_idx, dev))

    seen_names: set[str] = set()
    devices: list[AudioDevice] = []
    for _, dev in prioritized:
        name = str(dev.get("name", ""))
        if not name or name in seen_names:
            continue
        seen_names.add(name)
        channels = int(dev.get("max_input_channels", 0) or 0)
        devices.append(AudioDevice(index=len(devices), name=name, channels=channels))
    return devices


def _find_portaudio_input_by_name(target_name: str) -> int | None:
    """Resolve a device name to the highest-priority PortAudio input device index."""
    cleaned = target_name.strip()
    if not cleaned:
        return None
    try:
        hostapis = list(sd.query_hostapis())
        raw_devices = list(sd.query_devices())
    except Exception:
        return None

    target_lower = cleaned.lower()
    matches: list[tuple[int, int, int]] = []
    for idx, dev in enumerate(raw_devices):
        if int(dev.get("max_input_channels", 0) or 0) <= 0:
            continue
        dev_name = str(dev.get("name", ""))
        if dev_name == target_name:
            match_rank = 0
        elif dev_name.strip().lower() == target_lower:
            match_rank = 1
        else:
            continue
        api_idx = int(dev.get("hostapi", 0) or 0)
        api_name = str(hostapis[api_idx].get("name", "")) if 0 <= api_idx < len(hostapis) else ""
        pa_idx = int(dev.get("index", idx))
        matches.append((match_rank, _hostapi_rank(api_name), pa_idx))

    if not matches:
        return None
    matches.sort()
    return matches[0][2]


def resolve_sounddevice_index(device_name: str = "", device_index: int = 0) -> int | None:
    """Resolve configured device_name or device_index to a PortAudio device index (None = system default)."""
    if device_name.strip():
        return _find_portaudio_input_by_name(device_name.strip())
    if device_index == 0:
        return None

    devices = list_input_devices()
    entry = next((d for d in devices if d.index == device_index), None)
    if entry is None and is_valid_device(device_index, len(devices)):
        entry = devices[device_index]
    if entry is None:
        return None
    return _find_portaudio_input_by_name(entry.name)


def resolve_candidate_sounddevice_indices(
    device_name: str = "",
    device_index: int = 0,
    devices: list[AudioDevice] | None = None,
) -> list[int | None]:
    """Return ordered PortAudio candidate indices, with WASAPI hardware fallbacks for System Default."""
    if device_name.strip() or device_index > 0:
        return [resolve_sounddevice_index(device_name, device_index)]

    pool = devices if devices is not None else list_input_devices()
    candidates: list[int | None] = []
    seen: set[int] = set()
    for dev in pool:
        pa_idx = _find_portaudio_input_by_name(dev.name)
        if pa_idx is not None and pa_idx not in seen:
            seen.add(pa_idx)
            candidates.append(pa_idx)
    if not candidates:
        candidates.append(resolve_sounddevice_index("", 0))
    return candidates


def _convert_pcm_chunk(
    indata: np.ndarray,
    src_rate: int,
    dst_rate: int,
    dst_channels: int,
) -> np.ndarray:
    """Convert captured PCM frames to target sample rate and channel count as int16."""
    arr_raw = np.asarray(indata)
    if arr_raw.ndim == 1:
        arr_raw = arr_raw.reshape(-1, 1)
    if arr_raw.size == 0:
        return np.empty((0, dst_channels), dtype=np.int16)

    in_frames, in_ch = arr_raw.shape
    if src_rate == dst_rate and in_ch == dst_channels and arr_raw.dtype == np.int16:
        return arr_raw

    arr = arr_raw.astype(np.float32, copy=False)
    if in_ch != dst_channels:
        if dst_channels == 1:
            arr = arr.mean(axis=1, keepdims=True)
        elif in_ch == 1:
            arr = np.repeat(arr, dst_channels, axis=1)
        else:
            arr = arr[:, :dst_channels]

    if src_rate != dst_rate and in_frames > 0:
        out_frames = max(1, int(round(in_frames * (dst_rate / src_rate))))
        if in_frames == 1:
            arr = np.repeat(arr, out_frames, axis=0)
        else:
            x_old = np.linspace(0.0, 1.0, in_frames, endpoint=False)
            x_new = np.linspace(0.0, 1.0, out_frames, endpoint=False)
            cols = [np.interp(x_new, x_old, arr[:, c]) for c in range(arr.shape[1])]
            arr = np.column_stack(cols)

    return np.rint(np.clip(arr, -32768.0, 32767.0)).astype(np.int16)


def _compute_rms_level(pcm_i16: np.ndarray) -> float:
    """Compute perceptual RMS audio level normalized to [0.0, 1.0]."""
    if pcm_i16.size == 0:
        return 0.0
    samples = pcm_i16.astype(np.float32) / 32768.0
    rms = float(np.sqrt(np.mean(samples * samples)))
    if rms <= 0.0:
        return 0.0
    return float(min(1.0, (rms * 4.5) ** 0.65))


class WindowsMicRecorder:
    """Bounded PCM microphone recorder backed by WASAPI/sounddevice InputStream."""

    def __init__(
        self,
        sample_rate: int = 16000,
        channels: int = 1,
        sample_width: int = 2,
        device_index: int = 0,
        max_seconds: float = 60.0,
        chunk_ms: int = 50,
        on_chunk: Callable[[bytes], None] | None = None,
        device_name: str = "",
        on_level: Callable[[float], None] | None = None,
    ) -> None:
        self.sample_rate = sample_rate
        self.channels = channels
        self.sample_width = sample_width
        self.device_index = device_index
        self.device_name = device_name
        self.max_seconds = max_seconds
        self.chunk_ms = chunk_ms
        self._frame_bytes = bytes_per_frame(channels, sample_width)
        self._chunks: list[bytes] = []
        self._total_bytes = 0
        self._max_bytes = max_buffer_bytes(sample_rate, channels, sample_width, max_seconds)
        self._lock = threading.Lock()
        self._stream: sd.InputStream | None = None
        self._stopped = True
        self._error: BaseException | None = None
        self._on_chunk: Callable[[bytes], None] | None = on_chunk
        self._on_level: Callable[[float], None] | None = on_level
        self._active_token: object | None = None
        self.active_device_name: str = ""

    def set_chunk_callback(self, callback: Callable[[bytes], None] | None) -> None:
        """Set or clear an optional callback invoked with each captured PCM chunk."""
        with self._lock:
            self._on_chunk = callback

    def set_level_callback(self, callback: Callable[[float], None] | None) -> None:
        """Set or clear an optional callback invoked with normalized RMS audio levels."""
        with self._lock:
            self._on_level = callback

    def _open_stream(
        self,
        resolved_dev: int | None,
        attempt_token: object | None = None,
    ) -> sd.InputStream:
        """Open a sounddevice InputStream with automatic sample-rate/channel fallback."""
        dev_info: dict[str, Any] = dict(sd.query_devices(resolved_dev, "input"))
        self.active_device_name = str(dev_info.get("name", ""))
        default_sr = int(round(float(dev_info.get("default_samplerate", self.sample_rate) or self.sample_rate)))
        max_in_ch = int(dev_info.get("max_input_channels", self.channels) or self.channels)

        candidates: list[tuple[int, int]] = []
        for sr, ch in (
            (self.sample_rate, self.channels),
            (default_sr, self.channels),
            (default_sr, max_in_ch) if max_in_ch > self.channels else (default_sr, self.channels),
        ):
            if sr > 0 and ch > 0 and (sr, ch) not in candidates:
                candidates.append((sr, ch))

        last_err: Exception | None = None
        for open_sr, open_ch in candidates:
            blocksize = max(1, int(round(open_sr * self.chunk_ms / 1000.0)))

            def _make_callback(src_rate: int) -> Callable[[np.ndarray, int, Any, Any], None]:
                def _audio_callback(indata: np.ndarray, frames: int, time_info: Any, status: Any) -> None:
                    del frames, time_info, status
                    try:
                        pcm_i16 = _convert_pcm_chunk(indata, src_rate, self.sample_rate, self.channels)
                        raw_bytes = pcm_i16.tobytes()
                        if not raw_bytes:
                            return
                        level = _compute_rms_level(pcm_i16)
                        emitted_chunk: bytes | None = None
                        chunk_cb: Callable[[bytes], None] | None = None
                        level_cb: Callable[[float], None] | None = None
                        with self._lock:
                            if (
                                self._stopped
                                or (attempt_token is not None and self._active_token is not attempt_token)
                                or exceeds_byte_limit(self._total_bytes + 1, self._max_bytes)
                            ):
                                return
                            remaining = self._max_bytes - self._total_bytes
                            take = (min(len(raw_bytes), remaining) // self._frame_bytes) * self._frame_bytes
                            if take <= 0:
                                return
                            emitted_chunk = raw_bytes[:take]
                            self._chunks.append(emitted_chunk)
                            self._total_bytes += take
                            chunk_cb = self._on_chunk
                            level_cb = self._on_level
                        if emitted_chunk is not None and chunk_cb is not None:
                            try:
                                chunk_cb(emitted_chunk)
                            except Exception:
                                pass
                        if level_cb is not None:
                            try:
                                level_cb(level)
                            except Exception:
                                pass
                    except Exception as exc:
                        with self._lock:
                            if self._error is None:
                                self._error = exc

                return _audio_callback

            try:
                return sd.InputStream(
                    samplerate=open_sr,
                    channels=open_ch,
                    dtype="int16",
                    blocksize=blocksize,
                    device=resolved_dev,
                    callback=_make_callback(open_sr),
                )
            except sd.PortAudioError as exc:
                last_err = exc

        assert last_err is not None
        raise last_err

    def _start_candidate_with_timeout(
        self,
        resolved_dev: int | None,
        attempt_token: object,
        timeout_sec: float = 2.5,
    ) -> sd.InputStream:
        """Open and start a candidate InputStream with a bounded driver startup timeout."""
        result_box: list[sd.InputStream | None] = [None]
        err_box: list[BaseException | None] = [None]
        timed_out = threading.Event()

        def _worker() -> None:
            coinit_ok = False
            ole32 = getattr(getattr(ctypes, "windll", None), "ole32", None)
            if ole32 is not None:
                try:
                    hr = int(ole32.CoInitializeEx(None, 0))
                    coinit_ok = hr in (0, 1)
                except Exception:
                    coinit_ok = False

            opened: sd.InputStream | None = None
            try:
                opened = self._open_stream(resolved_dev, attempt_token=attempt_token)
                if timed_out.is_set():
                    try:
                        opened.close()
                    except Exception:
                        pass
                    return
                opened.start()
                if timed_out.is_set():
                    try:
                        opened.stop()
                    finally:
                        opened.close()
                    return
                result_box[0] = opened
            except BaseException as exc:
                if opened is not None:
                    try:
                        opened.close()
                    except Exception:
                        pass
                err_box[0] = exc
            finally:
                if coinit_ok and ole32 is not None:
                    try:
                        ole32.CoUninitialize()
                    except Exception:
                        pass

        t = threading.Thread(target=_worker, name="localdictate-mic-start", daemon=True)
        t.start()
        t.join(timeout_sec)
        if t.is_alive():
            timed_out.set()
            raise TimeoutError(f"Timed out starting audio input stream (device={resolved_dev!r})")
        if err_box[0] is not None:
            raise err_box[0]
        assert result_box[0] is not None
        return result_box[0]

    def start(self) -> None:
        """Start capturing microphone audio into the bounded buffer."""
        with self._lock:
            if self._stream is not None:
                return

        devices = list_input_devices()
        if not devices:
            raise OSError("No Windows audio input devices available")

        if self.device_name.strip():
            candidates = resolve_candidate_sounddevice_indices(self.device_name, self.device_index, devices)
            if candidates[0] is None:
                raise ValueError(f"Audio input device not found: {self.device_name!r}")
        else:
            if not is_valid_device(self.device_index, len(devices)):
                raise ValueError(f"Invalid audio device_index {self.device_index} (count={len(devices)})")
            candidates = resolve_candidate_sounddevice_indices("", self.device_index, devices)

        stream: sd.InputStream | None = None
        last_err: BaseException | None = None
        for resolved_dev in candidates:
            attempt_token = object()
            with self._lock:
                if self._stream is not None:
                    return
                self._chunks.clear()
                self._total_bytes = 0
                self._error = None
                self._stopped = False
                self._active_token = attempt_token
                self.active_device_name = ""

            try:
                stream = self._start_candidate_with_timeout(resolved_dev, attempt_token)
                break
            except BaseException as exc:
                last_err = exc
                with self._lock:
                    self._stopped = True
                    self._active_token = None
                stream = None

        if stream is None:
            assert last_err is not None
            raise last_err

        close_immediately = False
        with self._lock:
            if self._stopped:
                close_immediately = True
            else:
                self._stream = stream

        if close_immediately:
            try:
                stream.stop()
            finally:
                stream.close()

    def stop(self) -> bytes:
        """Stop capturing audio and return concatenated PCM16 bytes."""
        with self._lock:
            self._stopped = True
            stream = self._stream
            self._stream = None

        if stream is not None:
            try:
                stream.stop()
            finally:
                stream.close()

        with self._lock:
            err = self._error
            if err is not None:
                raise err
            return b"".join(self._chunks)
