"""Windows clipboard and paste integration (primary-authored, platform-specific)."""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import threading
import time

import pyperclip

# Win32 SendInput constants
INPUT_KEYBOARD = 1
KEYEVENTF_KEYUP = 0x0002
VK_CONTROL = 0x11
VK_V = 0x56


class _MOUSEINPUT(ctypes.Structure):
    _fields_ = [
        ("dx", wintypes.LONG),
        ("dy", wintypes.LONG),
        ("mouseData", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _KEYBDINPUT(ctypes.Structure):
    _fields_ = [
        ("wVk", wintypes.WORD),
        ("wScan", wintypes.WORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _HARDWAREINPUT(ctypes.Structure):
    _fields_ = [
        ("uMsg", wintypes.DWORD),
        ("wParamL", wintypes.WORD),
        ("wParamH", wintypes.WORD),
    ]


class _INPUT_UNION(ctypes.Union):
    _fields_ = [
        ("mi", _MOUSEINPUT),
        ("ki", _KEYBDINPUT),
        ("hi", _HARDWAREINPUT),
    ]


class _INPUT(ctypes.Structure):
    _fields_ = [
        ("type", wintypes.DWORD),
        ("union", _INPUT_UNION),
    ]


def _configure_user32() -> ctypes.WinDLL:
    """Return user32 WinDLL with explicit 64-bit SendInput ctypes signatures."""
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.SendInput.argtypes = [wintypes.UINT, ctypes.POINTER(_INPUT), ctypes.c_int]
    user32.SendInput.restype = wintypes.UINT
    return user32


def get_clipboard_text() -> str:
    """Read current text from the Windows clipboard."""
    return pyperclip.paste() or ""


def set_clipboard_text(text: str) -> None:
    """Write text to the Windows clipboard."""
    if not isinstance(text, str):
        raise TypeError("text must be a str")
    pyperclip.copy(text)


def send_ctrl_v() -> None:
    """Simulate Ctrl+V keystroke on Windows using user32.SendInput."""
    user32 = _configure_user32()

    def _key_event(vk: int, flags: int = 0) -> _INPUT:
        ki = _KEYBDINPUT(
            wVk=vk,
            wScan=0,
            dwFlags=flags,
            time=0,
            dwExtraInfo=0,
        )
        return _INPUT(type=INPUT_KEYBOARD, union=_INPUT_UNION(ki=ki))

    events = (
        _key_event(VK_CONTROL, 0),
        _key_event(VK_V, 0),
        _key_event(VK_V, KEYEVENTF_KEYUP),
        _key_event(VK_CONTROL, KEYEVENTF_KEYUP),
    )
    arr = (_INPUT * len(events))(*events)
    sent = user32.SendInput(len(events), arr, ctypes.sizeof(_INPUT))
    if sent != len(events):
        err = ctypes.get_last_error()
        raise OSError(f"SendInput sent {sent} of {len(events)} events (error={err})")


def paste_text(
    text: str,
    *,
    preserve_clipboard: bool = True,
    settle_seconds: float = 0.015,
    restore_delay_seconds: float = 0.12,
    async_restore: bool | None = None,
) -> None:
    """Copy text to clipboard, trigger Ctrl+V, and optionally restore prior clipboard."""
    prior = get_clipboard_text() if preserve_clipboard else None
    use_async = (settle_seconds > 0 and restore_delay_seconds > 0) if async_restore is None else async_restore
    set_clipboard_text(text)
    try:
        if settle_seconds > 0:
            time.sleep(settle_seconds)
        send_ctrl_v()
    except Exception:
        if preserve_clipboard and prior is not None:
            if settle_seconds > 0:
                time.sleep(max(settle_seconds, 0.05))
            set_clipboard_text(prior)
        raise

    if preserve_clipboard and prior is not None:
        if use_async and restore_delay_seconds > 0:
            def _restore_clipboard() -> None:
                try:
                    set_clipboard_text(prior)
                except Exception:
                    pass

            timer = threading.Timer(restore_delay_seconds, _restore_clipboard)
            timer.daemon = True
            timer.start()
        else:
            if settle_seconds > 0:
                time.sleep(max(settle_seconds, 0.10))
            set_clipboard_text(prior)
