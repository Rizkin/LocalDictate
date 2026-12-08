"""Windows global hotkey listener using Win32 RegisterHotKey (primary-authored)."""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import threading
from typing import Callable

MOD_ALT = 0x0001
MOD_CONTROL = 0x0002
MOD_SHIFT = 0x0004
MOD_WIN = 0x0008
MOD_NOREPEAT = 0x4000
WM_HOTKEY = 0x0312
WM_QUIT = 0x0012

_SPECIAL_KEYS = {
    "SPACE": 0x20,
    "ENTER": 0x0D,
    "TAB": 0x09,
    "ESCAPE": 0x1B,
    "ESC": 0x1B,
    "F1": 0x70,
    "F2": 0x71,
    "F3": 0x72,
    "F4": 0x73,
    "F5": 0x74,
    "F6": 0x75,
    "F7": 0x76,
    "F8": 0x77,
    "F9": 0x78,
    "F10": 0x79,
    "F11": 0x7A,
    "F12": 0x7B,
    ".": 0xBE,
    "PERIOD": 0xBE,
    "DOT": 0xBE,
    "NUM.": 0x6E,
    "NUMDECIMAL": 0x6E,
    "DECIMAL": 0x6E,
    "NUMADD": 0x6B,
    "NUMSUB": 0x6D,
    "NUMMUL": 0x6A,
    "NUMDIV": 0x6F,
    **{f"NUM{d}": 0x60 + d for d in range(10)},
}


def parse_hotkey(spec: str) -> tuple[int, int]:
    """Parse a hotkey spec like 'ctrl+shift+space' into (modifiers, vk_code)."""
    if not isinstance(spec, str) or not spec.strip():
        raise ValueError("hotkey spec must be a non-empty string")
    parts = [p.strip().upper() for p in spec.split("+") if p.strip()]
    if not parts:
        raise ValueError("hotkey spec has no key")
    mods = MOD_NOREPEAT
    vk: int | None = None
    for token in parts:
        if token in ("CTRL", "CONTROL"):
            mods |= MOD_CONTROL
        elif token == "ALT":
            mods |= MOD_ALT
        elif token == "SHIFT":
            mods |= MOD_SHIFT
        elif token in ("WIN", "SUPER"):
            mods |= MOD_WIN
        else:
            if vk is not None:
                raise ValueError(f"multiple non-modifier keys in hotkey: {spec!r}")
            if token in _SPECIAL_KEYS:
                vk = _SPECIAL_KEYS[token]
            elif len(token) == 1 and ("A" <= token <= "Z" or "0" <= token <= "9"):
                vk = ord(token)
            else:
                raise ValueError(f"unsupported hotkey token: {token!r}")
    if vk is None:
        raise ValueError(f"hotkey spec missing primary key: {spec!r}")
    return mods, vk


def _get_win32_apis() -> tuple[ctypes.WinDLL, ctypes.WinDLL]:
    """Configure explicit 64-bit ctypes signatures for RegisterHotKey message loop APIs."""
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    kernel32.GetCurrentThreadId.argtypes = []
    kernel32.GetCurrentThreadId.restype = wintypes.DWORD

    user32.RegisterHotKey.argtypes = [wintypes.HWND, ctypes.c_int, wintypes.UINT, wintypes.UINT]
    user32.RegisterHotKey.restype = wintypes.BOOL

    user32.UnregisterHotKey.argtypes = [wintypes.HWND, ctypes.c_int]
    user32.UnregisterHotKey.restype = wintypes.BOOL

    user32.PostThreadMessageW.argtypes = [wintypes.DWORD, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user32.PostThreadMessageW.restype = wintypes.BOOL

    user32.GetMessageW.argtypes = [ctypes.POINTER(wintypes.MSG), wintypes.HWND, wintypes.UINT, wintypes.UINT]
    user32.GetMessageW.restype = ctypes.c_int

    user32.TranslateMessage.argtypes = [ctypes.POINTER(wintypes.MSG)]
    user32.TranslateMessage.restype = wintypes.BOOL

    user32.DispatchMessageW.argtypes = [ctypes.POINTER(wintypes.MSG)]
    user32.DispatchMessageW.restype = ctypes.c_ssize_t

    return user32, kernel32


class GlobalHotkeyListener:
    """Background Win32 RegisterHotKey listener."""

    def __init__(self, hotkey: str, callback: Callable[[], None], hotkey_id: int = 1) -> None:
        self.hotkey = hotkey
        self.modifiers, self.vk = parse_hotkey(hotkey)
        self.callback = callback
        self.hotkey_id = hotkey_id
        self._thread: threading.Thread | None = None
        self._thread_id: int | None = None
        self._ready = threading.Event()
        self._error: BaseException | None = None

    def start(self, timeout: float = 2.0) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        self._ready.clear()
        self._error = None
        self._thread = threading.Thread(target=self._run, name="localdictate-hotkey", daemon=True)
        self._thread.start()
        if not self._ready.wait(timeout):
            raise TimeoutError("Hotkey listener failed to start in time")
        if self._error is not None:
            raise self._error

    def stop(self) -> None:
        user32, _ = _get_win32_apis()
        thread = self._thread
        thread_id = self._thread_id
        if thread_id is not None:
            user32.PostThreadMessageW(thread_id, WM_QUIT, 0, 0)
        on_listener_thread = thread is threading.current_thread()
        if thread is not None and not on_listener_thread:
            thread.join(timeout=2.0)
        if on_listener_thread or thread is None or not thread.is_alive():
            self._thread = None
            self._thread_id = None

    def _run(self) -> None:
        user32, kernel32 = _get_win32_apis()
        self._thread_id = kernel32.GetCurrentThreadId()
        if not user32.RegisterHotKey(None, self.hotkey_id, self.modifiers, self.vk):
            err = ctypes.get_last_error()
            self._error = OSError(f"RegisterHotKey failed for {self.hotkey!r} (error={err})")
            self._ready.set()
            return
        self._ready.set()
        msg = wintypes.MSG()
        try:
            while user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
                if msg.message == WM_HOTKEY and msg.wParam == self.hotkey_id:
                    try:
                        self.callback()
                    except Exception:
                        pass
                user32.TranslateMessage(ctypes.byref(msg))
                user32.DispatchMessageW(ctypes.byref(msg))
        finally:
            user32.UnregisterHotKey(None, self.hotkey_id)
