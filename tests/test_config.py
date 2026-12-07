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
