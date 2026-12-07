"""Live Windows platform integration tests (no config.py or leaf stubs required)."""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes

import pyperclip
import pytest

from localdictate.audio.capture import AudioDevice, _configure_winmm, list_input_devices
from localdictate.platform import clipboard, hotkey as hotkey_mod, tray as tray_mod
from localdictate.platform.clipboard import (
    _INPUT,
    INPUT_KEYBOARD,
    KEYEVENTF_KEYUP,
    VK_CONTROL,
    VK_V,
    _configure_user32,
    get_clipboard_text,
    paste_text,
    send_ctrl_v,
    set_clipboard_text,
)
from localdictate.platform.hotkey import (
    MOD_ALT,
    MOD_CONTROL,
    MOD_NOREPEAT,
    MOD_SHIFT,
    GlobalHotkeyListener,
    parse_hotkey,
)
from localdictate.platform.tray import SystemTrayIcon


def test_list_input_devices_returns_audio_devices() -> None:
    devices = list_input_devices()
    assert isinstance(devices, list)
    for dev in devices:
        assert isinstance(dev, AudioDevice)
        assert isinstance(dev.index, int)
        assert isinstance(dev.name, str)
        assert isinstance(dev.channels, int)


@pytest.mark.parametrize(
    ("spec", "expected"),
    [
        ("ctrl+shift+space", (MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 0x20)),
        ("ctrl+alt+f12", (MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, 0x7B)),
        ("win+a", (MOD_NOREPEAT | 0x0008, ord("A"))),
        (".", (MOD_NOREPEAT, 0xBE)),
        ("period", (MOD_NOREPEAT, 0xBE)),
        ("dot", (MOD_NOREPEAT, 0xBE)),
        ("ctrl+.", (MOD_NOREPEAT | MOD_CONTROL, 0xBE)),
    ],
)
def test_parse_hotkey_valid(spec: str, expected: tuple[int, int]) -> None:
    assert parse_hotkey(spec) == expected


@pytest.mark.parametrize(
    "spec",
    [
        "",
        "   ",
        "ctrl+shift",
        "ctrl+a+b",
        "ctrl+unknownkey",
    ],
)
def test_parse_hotkey_invalid(spec: str) -> None:
    with pytest.raises(ValueError):
        parse_hotkey(spec)


def test_global_hotkey_listener_start_stop() -> None:
    listener = GlobalHotkeyListener("ctrl+alt+f12", lambda: None, hotkey_id=9123)
    try:
        listener.start(timeout=2.0)
    except OSError as exc:
        pytest.skip(f"ctrl+alt+f12 already registered by another app: {exc}")
    finally:
        listener.stop()


def test_global_hotkey_listener_dot_start_stop() -> None:
    listener = GlobalHotkeyListener(".", lambda: None, hotkey_id=9124)
    try:
        listener.start(timeout=2.0)
    except OSError as exc:
        pytest.skip(f"'.' already registered by another app: {exc}")
    finally:
        listener.stop()


def test_clipboard_round_trip_preserves_prior_content() -> None:
    try:
        prior = get_clipboard_text()
    except pyperclip.PyperclipWindowsException as exc:
        if "OpenClipboard" in str(exc):
            pytest.skip(f"Win32 OpenClipboard unavailable in isolated desktop session: {exc}")
        raise
    sentinel = "LocalDictate-Clipboard-RoundTrip-Test-12345"
    try:
        set_clipboard_text(sentinel)
        assert get_clipboard_text() == sentinel
    finally:
        set_clipboard_text(prior)
    assert get_clipboard_text() == prior


def test_win32_input_struct_size_and_send_ctrl_v(monkeypatch: pytest.MonkeyPatch) -> None:
    expected_size = 40 if ctypes.sizeof(ctypes.c_void_p) == 8 else 28
    assert ctypes.sizeof(_INPUT) == expected_size

    real_user32 = _configure_user32()
    assert real_user32.SendInput.argtypes == [wintypes.UINT, ctypes.POINTER(_INPUT), ctypes.c_int]
    assert real_user32.SendInput.restype is wintypes.UINT

    captured: list[tuple[int, list[tuple[int, int, int]], int]] = []

    class _FakeUser32:
        def SendInput(self, count: int, arr: object, cb_size: int) -> int:
            events = [
                (arr[i].type, arr[i].union.ki.wVk, arr[i].union.ki.dwFlags)  # type: ignore[index]
                for i in range(count)
            ]
            captured.append((count, events, cb_size))
            return count

    monkeypatch.setattr(clipboard, "_configure_user32", lambda: _FakeUser32())
    send_ctrl_v()
    assert captured == [
        (
            4,
            [
                (INPUT_KEYBOARD, VK_CONTROL, 0),
                (INPUT_KEYBOARD, VK_V, 0),
                (INPUT_KEYBOARD, VK_V, KEYEVENTF_KEYUP),
                (INPUT_KEYBOARD, VK_CONTROL, KEYEVENTF_KEYUP),
            ],
            expected_size,
        )
    ]

    class _FailUser32:
        def SendInput(self, count: int, arr: object, cb_size: int) -> int:
            return 2

    monkeypatch.setattr(clipboard, "_configure_user32", lambda: _FailUser32())
    with pytest.raises(OSError, match="SendInput sent 2 of 4 events"):
        send_ctrl_v()


def test_paste_text_copies_pastes_and_restores_on_error(monkeypatch: pytest.MonkeyPatch) -> None:
    clip_state = {"text": "original clipboard"}
    ops: list[str] = []

    monkeypatch.setattr(clipboard, "get_clipboard_text", lambda: clip_state["text"])
    monkeypatch.setattr(
        clipboard,
        "set_clipboard_text",
        lambda val: (ops.append(f"set:{val}"), clip_state.__setitem__("text", val)),
    )
    monkeypatch.setattr(clipboard, "send_ctrl_v", lambda: ops.append("ctrl_v"))

    paste_text("dictated text", preserve_clipboard=True, settle_seconds=0.0)
    assert ops == ["set:dictated text", "ctrl_v", "set:original clipboard"]
    assert clip_state["text"] == "original clipboard"

    def _boom() -> None:
        ops.append("ctrl_v_fail")
        raise OSError("SendInput failed")

    ops.clear()
    monkeypatch.setattr(clipboard, "send_ctrl_v", _boom)
    with pytest.raises(OSError, match="SendInput failed"):
        paste_text("new text", preserve_clipboard=True, settle_seconds=0.0)
    assert ops == ["set:new text", "ctrl_v_fail", "set:original clipboard"]
    assert clip_state["text"] == "original clipboard"


def test_win32_ctypes_signatures_configured() -> None:
    tray_mod._configure_win32_apis()
    user32_tray = ctypes.windll.user32
    kernel32_tray = ctypes.windll.kernel32
    assert kernel32_tray.GetCurrentThreadId.argtypes == []
    assert kernel32_tray.GetCurrentThreadId.restype is wintypes.DWORD
    for fn_name in (
        "CreatePopupMenu",
        "AppendMenuW",
        "GetCursorPos",
        "SetForegroundWindow",
        "TrackPopupMenu",
        "DestroyMenu",
        "PostQuitMessage",
    ):
        fn = getattr(user32_tray, fn_name)
        assert fn.argtypes is not None, f"tray.{fn_name} missing argtypes"
    assert user32_tray.CreatePopupMenu.restype is wintypes.HMENU
    assert user32_tray.PostQuitMessage.restype is None

    hk_user32, hk_kernel32 = hotkey_mod._get_win32_apis()
    assert hk_kernel32.GetCurrentThreadId.argtypes == []
    for fn_name in (
        "RegisterHotKey",
        "UnregisterHotKey",
        "PostThreadMessageW",
        "GetMessageW",
        "TranslateMessage",
        "DispatchMessageW",
    ):
        fn = getattr(hk_user32, fn_name)
        assert fn.argtypes is not None, f"hotkey.{fn_name} missing argtypes"

    _configure_winmm()
    assert ctypes.windll.winmm.waveInGetDevCapsW.argtypes[0] is ctypes.c_size_t


def test_system_tray_icon_lifecycle() -> None:
    tray = SystemTrayIcon(tooltip="LocalDictate Test (Idle)")
    tray.start(timeout=2.0)
    try:
        tray.update_tooltip("LocalDictate Test (Recording)")
    finally:
        tray.stop()
