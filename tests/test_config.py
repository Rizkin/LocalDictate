import json
import pytest
from pathlib import Path
from localdictate.config import (
    DictateConfig,
    load_config,
    save_config,
    validate_channels,
    validate_positive_seconds,
    validate_sample_rate,
    validate_sample_width,
)
from localdictate.text.cleaner import TranscriptCleaner


def test_validate_sample_rate_valid():
    assert validate_sample_rate(8000) is True
    assert validate_sample_rate(16000) is True
    assert validate_sample_rate(44100) is True
    assert validate_sample_rate(48000) is True


def test_validate_sample_rate_invalid():
    assert validate_sample_rate(0) is False
    assert validate_sample_rate(-16000) is False
    assert validate_sample_rate(12345) is False
    assert validate_sample_rate(True) is False
    assert validate_sample_rate("16000") is False


def test_validate_channels():
    assert validate_channels(1) is True
    assert validate_channels(2) is True
    assert validate_channels(0) is False
    assert validate_channels(3) is False
    assert validate_channels(-1) is False
    assert validate_channels(True) is False
    assert validate_channels("1") is False


def test_validate_sample_width():
    assert validate_sample_width(1) is True
    assert validate_sample_width(2) is True
    assert validate_sample_width(4) is True
    assert validate_sample_width(3) is False
    assert validate_sample_width(0) is False
    assert validate_sample_width(-2) is False
    assert validate_sample_width(True) is False
    assert validate_sample_width("2") is False


def test_validate_positive_seconds():
    assert validate_positive_seconds(1) is True
    assert validate_positive_seconds(0.5) is True
    assert validate_positive_seconds(60.0) is True
    assert validate_positive_seconds(3600) is True
    assert validate_positive_seconds(0) is False
    assert validate_positive_seconds(-1.0) is False
    assert validate_positive_seconds(3600.1) is False
    assert validate_positive_seconds(True) is False
    assert validate_positive_seconds("10") is False
    assert validate_positive_seconds(float("nan")) is False
    assert validate_positive_seconds(float("inf")) is False


def test_dictate_config_defaults_and_validate():
    cfg = DictateConfig()
    cfg.validate()
    assert cfg.hotkey == "ctrl+shift+space"
    assert cfg.sample_rate == 16000
    assert cfg.channels == 1
    assert cfg.sample_width == 2
    assert cfg.model_arch == 4


@pytest.mark.parametrize(
    "kwargs",
    [
        {"sample_rate": 12345},
        {"channels": 0},
        {"sample_width": 3},
        {"max_seconds": 0},
        {"device_index": -1},
        {"device_index": True},
        {"model_arch": -1},
        {"model_arch": True},
        {"hotkey": "not_a_hotkey"},
        {"model_path": 123},
        {"vocabulary": {"bad": 1}},
    ],
)
def test_dictate_config_validate_rejects_invalid(kwargs):
    cfg = DictateConfig(**kwargs)
    with pytest.raises(ValueError):
        cfg.validate()


def test_save_and_load_config_roundtrip(tmp_path: Path):
    cfg_path = tmp_path / "nested" / "config.json"
    missing_default = load_config(cfg_path)
    assert missing_default == DictateConfig()

    custom = DictateConfig(
        hotkey="ctrl+alt+f12",
        sample_rate=16000,
        channels=1,
        sample_width=2,
        device_index=1,
        max_seconds=30.0,
        model_path="",
        model_arch=4,
        fillers=("um", "uh"),
        vocabulary={"café": "Café", "local dictate": "LocalDictate"},
        preserve_clipboard=False,
        auto_paste=False,
        ensure_punctuation=True,
    )
    saved_path = save_config(custom, cfg_path)
    assert saved_path == cfg_path
    loaded = load_config(cfg_path)
    assert loaded == custom


def test_load_config_invalid_json_and_root(tmp_path: Path):
    bad_json = tmp_path / "bad.json"
    bad_json.write_text("{not valid json", encoding="utf-8")
    with pytest.raises(ValueError, match="Invalid config JSON"):
        load_config(bad_json)

    list_json = tmp_path / "list.json"
    list_json.write_text("[1, 2, 3]", encoding="utf-8")
    with pytest.raises(ValueError, match="JSON object"):
        load_config(list_json)


def test_dictate_config_v2_defaults_and_empty_hotkeys():
    cfg = DictateConfig()
    assert cfg.push_to_talk_hotkey == "ctrl+space"
    assert cfg.toggle_hotkey == "ctrl+shift+space"
    assert cfg.cancel_hotkey == "esc"
    assert cfg.change_mode_hotkey == "ctrl+alt+k"
    assert cfg.window_style == "classic"
    assert cfg.active_mode == "voice_to_text"
    assert cfg.input_device_name == ""
    assert cfg.live_preview is True
    assert cfg.start_minimized is False

    disabled = DictateConfig(
        push_to_talk_hotkey="",
        toggle_hotkey="",
        cancel_hotkey="",
        change_mode_hotkey="",
    )
    disabled.validate()


@pytest.mark.parametrize(
    "kwargs",
    [
        {"window_style": "floating"},
        {"window_style": ""},
        {"window_style": 123},
        {"active_mode": "dictate"},
        {"active_mode": ""},
        {"active_mode": 123},
        {"push_to_talk_hotkey": "not_a_hotkey"},
        {"push_to_talk_hotkey": "   "},
        {"push_to_talk_hotkey": 123},
        {"toggle_hotkey": "not_a_hotkey"},
        {"cancel_hotkey": "badkey"},
        {"change_mode_hotkey": "ctrl+"},
        {"input_device_name": 42},
        {"live_preview": "yes"},
        {"start_minimized": 1},
        {"auto_paste": 1},
        {"preserve_clipboard": 0},
        {"ensure_punctuation": "true"},
    ],
)
def test_dictate_config_v2_validate_rejects_invalid(kwargs):
    cfg = DictateConfig(**kwargs)
    with pytest.raises(ValueError):
        cfg.validate()


def test_v2_roundtrip_and_legacy_v1_load(tmp_path: Path):
    v2_path = tmp_path / "v2.json"
    custom = DictateConfig(
        hotkey="ctrl+alt+f12",
        push_to_talk_hotkey="ctrl+alt+space",
        toggle_hotkey="ctrl+alt+f12",
        cancel_hotkey="esc",
        change_mode_hotkey="ctrl+alt+m",
        window_style="mini",
        active_mode="code",
        input_device_name="Microphone Array (Realtek(R) Audio)",
        live_preview=False,
        start_minimized=True,
    )
    save_config(custom, v2_path)
    assert load_config(v2_path) == custom

    v1_path = tmp_path / "v1.json"
    v1_path.write_text(
        json.dumps({"hotkey": "ctrl+alt+f10", "auto_paste": False}),
        encoding="utf-8",
    )
    loaded_v1 = load_config(v1_path)
    assert loaded_v1.hotkey == "ctrl+alt+f10"
    assert loaded_v1.toggle_hotkey == "ctrl+alt+f10"
    assert loaded_v1.auto_paste is False
    assert loaded_v1.window_style == "classic"
    assert loaded_v1.active_mode == "voice_to_text"
    assert loaded_v1.live_preview is True


def test_transcript_cleaner_modes():
    code_cleaner = TranscriptCleaner(ensure_punctuation=True, mode="code")
    assert code_cleaner.clean("um print hello world") == "Print hello world"

    voice_cleaner = TranscriptCleaner(ensure_punctuation=True, mode="voice_to_text")
    assert voice_cleaner.clean("um hello world") == "Hello world."

    msg_cleaner = TranscriptCleaner(ensure_punctuation=True, mode="message")
    assert msg_cleaner.clean("uh see you soon") == "See you soon."
