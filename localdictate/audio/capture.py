"""Windows microphone capture via Win32 winmm (primary-authored, platform-specific)."""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import threading
import time
from dataclasses import dataclass
from typing import Callable

from localdictate.audio.buffer import bytes_per_frame, exceeds_byte_limit, max_buffer_bytes
from localdictate.audio.devices import is_valid_device

WAVE_FORMAT_PCM = 1
CALLBACK_NULL = 0x00000000
WHDR_DONE = 0x00000001
MMSYSERR_NOERROR = 0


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


def list_input_devices() -> list[AudioDevice]:
    """Enumerate Windows audio input devices using winmm."""
    _configure_winmm()
    winmm = ctypes.windll.winmm
    count = int(winmm.waveInGetNumDevs())
    devices: list[AudioDevice] = []
    caps = _WAVEINCAPSW()
    for idx in range(count):
        rc = winmm.waveInGetDevCapsW(idx, ctypes.byref(caps), ctypes.sizeof(caps))
        if rc == MMSYSERR_NOERROR:
            devices.append(AudioDevice(index=idx, name=caps.szPname, channels=int(caps.wChannels)))
    return devices


class WindowsMicRecorder:
    """Bounded PCM microphone recorder using Win32 winmm waveIn API."""

    def __init__(
        self,
        sample_rate: int = 16000,
        channels: int = 1,
        sample_width: int = 2,
        device_index: int = 0,
        max_seconds: float = 60.0,
        chunk_ms: int = 50,
        on_chunk: Callable[[bytes], None] | None = None,
    ) -> None:
        self.sample_rate = sample_rate
        self.channels = channels
        self.sample_width = sample_width
        self.device_index = device_index
        self.max_seconds = max_seconds
        self.chunk_ms = chunk_ms
        self._chunks: list[bytes] = []
        self._total_bytes = 0
        self._max_bytes = max_buffer_bytes(sample_rate, channels, sample_width, max_seconds)
        self._stop_event = threading.Event()
        self._lock = threading.Lock()
        self._thread: threading.Thread | None = None
        self._error: BaseException | None = None
        self._on_chunk: Callable[[bytes], None] | None = on_chunk

    def set_chunk_callback(self, callback: Callable[[bytes], None] | None) -> None:
        """Set or clear an optional callback invoked with each captured PCM chunk."""
        with self._lock:
            self._on_chunk = callback

    def start(self) -> None:
        with self._lock:
            if self._thread is not None and self._thread.is_alive():
                return
            devices = list_input_devices()
            if not devices:
                raise OSError("No Windows audio input devices available")
            if not is_valid_device(self.device_index, len(devices)):
                raise ValueError(f"Invalid audio device_index {self.device_index} (count={len(devices)})")
            self._chunks.clear()
            self._total_bytes = 0
            self._error = None
            self._stop_event.clear()
            thread = threading.Thread(target=self._record_loop, name="localdictate-mic", daemon=True)
            self._thread = thread
            thread.start()

    def stop(self) -> bytes:
        with self._lock:
            thread = self._thread
        self._stop_event.set()
        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=3.0)
            if thread.is_alive():
                raise TimeoutError("Microphone recorder thread did not stop in time")
        with self._lock:
            if thread is None or not thread.is_alive():
                self._thread = None
            err = self._error
            if err is not None:
                raise err
            return b"".join(self._chunks)

    def _record_loop(self) -> None:
        _configure_winmm()
        winmm = ctypes.windll.winmm
        hwi = wintypes.HANDLE()
        block_align = bytes_per_frame(self.channels, self.sample_width)
        wfx = _WAVEFORMATEX(
            wFormatTag=WAVE_FORMAT_PCM,
            nChannels=self.channels,
            nSamplesPerSec=self.sample_rate,
            nAvgBytesPerSec=self.sample_rate * block_align,
            nBlockAlign=block_align,
            wBitsPerSample=self.sample_width * 8,
            cbSize=0,
        )
        rc = winmm.waveInOpen(ctypes.byref(hwi), self.device_index, ctypes.byref(wfx), 0, 0, CALLBACK_NULL)
        if rc != MMSYSERR_NOERROR:
            with self._lock:
                self._error = OSError(f"waveInOpen failed (rc={rc}, device={self.device_index})")
            return

        chunk_bytes = max(block_align, int(self.sample_rate * (self.chunk_ms / 1000.0)) * block_align)
        num_buffers = 4
        raw_buffers = [ctypes.create_string_buffer(chunk_bytes) for _ in range(num_buffers)]
        headers: list[tuple[_WAVEHDR, ctypes.Array[ctypes.c_char]]] = []

        try:
            for buf in raw_buffers:
                hdr = _WAVEHDR()
                hdr.lpData = ctypes.cast(buf, ctypes.c_char_p)
                hdr.dwBufferLength = chunk_bytes
                rc = winmm.waveInPrepareHeader(hwi, ctypes.byref(hdr), ctypes.sizeof(hdr))
                if rc != MMSYSERR_NOERROR:
                    with self._lock:
                        self._error = OSError(f"waveInPrepareHeader failed (rc={rc})")
                    return
                headers.append((hdr, buf))
                rc = winmm.waveInAddBuffer(hwi, ctypes.byref(hdr), ctypes.sizeof(hdr))
                if rc != MMSYSERR_NOERROR:
                    with self._lock:
                        self._error = OSError(f"waveInAddBuffer failed (rc={rc})")
                    return

            rc = winmm.waveInStart(hwi)
            if rc != MMSYSERR_NOERROR:
                with self._lock:
                    self._error = OSError(f"waveInStart failed (rc={rc})")
                return

            while not self._stop_event.is_set():
                with self._lock:
                    total_bytes = self._total_bytes
                if exceeds_byte_limit(total_bytes + 1, self._max_bytes):
                    break
                progressed = False
                for hdr, buf in headers:
                    if hdr.dwFlags & WHDR_DONE:
                        recorded = int(hdr.dwBytesRecorded)
                        emitted_chunk: bytes | None = None
                        cb: Callable[[bytes], None] | None = None
                        if recorded > 0:
                            with self._lock:
                                remaining = self._max_bytes - self._total_bytes
                                take = min(recorded, remaining)
                                if take > 0:
                                    emitted_chunk = buf.raw[:take]
                                    self._chunks.append(emitted_chunk)
                                    self._total_bytes += take
                                cb = self._on_chunk
                                total_bytes = self._total_bytes
                        else:
                            with self._lock:
                                total_bytes = self._total_bytes
                        if emitted_chunk is not None and cb is not None:
                            try:
                                cb(emitted_chunk)
                            except Exception:
                                pass
                        hdr.dwFlags &= ~WHDR_DONE
                        hdr.dwBytesRecorded = 0
                        if not self._stop_event.is_set() and not exceeds_byte_limit(total_bytes + 1, self._max_bytes):
                            rc = winmm.waveInAddBuffer(hwi, ctypes.byref(hdr), ctypes.sizeof(hdr))
                            if rc != MMSYSERR_NOERROR:
                                with self._lock:
                                    self._error = OSError(f"waveInAddBuffer failed (rc={rc})")
                                return
                        progressed = True
                if not progressed:
                    time.sleep(0.01)
        finally:
            winmm.waveInStop(hwi)
            winmm.waveInReset(hwi)
            for hdr, _ in headers:
                winmm.waveInUnprepareHeader(hwi, ctypes.byref(hdr), ctypes.sizeof(hdr))
            winmm.waveInClose(hwi)
