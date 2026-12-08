"""Configuration, validation helpers, and JSON persistence for LocalDictate."""

from __future__ import annotations

import json
import math
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from localdictate.platform.hotkey import parse_hotkey

VALID_WINDOW_STYLES = frozenset({"classic", "mini", "none"})
VALID_ACTIVE_MODES = frozenset({"voice_to_text", "message", "code", "custom"})


def validate_sample_rate(sample_rate: int) -> bool:
    """Return True if sample_rate is a supported positive integer rate. (Primary fallback after LD-CFG-001)."""
    return type(sample_rate) is int and sample_rate in (8000, 16000, 22050, 44100, 48000)


def validate_channels(channels: int) -> bool:
    """Return True if channels is 1 (mono) or 2 (stereo). (Primary fallback after LD-CFG-002)."""
    return type(channels) is int and channels in (1, 2)


def validate_sample_width(sample_width: int) -> bool:
    """Return True if sample_width is 1, 2, or 4 bytes. (Primary fallback after LD-CFG-003)."""
    return type(sample_width) is int and sample_width in (1, 2, 4)


def validate_positive_seconds(seconds: float) -> bool:
    """Return True if seconds is a finite number in (0, 3600]. (Primary fallback after LD-CFG-004)."""
    return type(seconds) in (int, float) and math.isfinite(seconds) and 0 < seconds <= 3600


@dataclass
class DictateConfig:
    """Application settings for LocalDictate."""

    hotkey: str = "ctrl+shift+space"
    sample_rate: int = 16000
    channels: int = 1
    sample_width: int = 2
    device_index: int = 0
    max_seconds: float = 60.0
    model_path: str = ""
    model_arch: int = 4
    fillers: tuple[str, ...] = ("um", "uh", "er")
    vocabulary: dict[str, str] = field(default_factory=dict)
    preserve_clipboard: bool = True
    auto_paste: bool = True
    ensure_punctuation: bool = True
    push_to_talk_hotkey: str = "ctrl+space"
    toggle_hotkey: str = "ctrl+shift+space"
    cancel_hotkey: str = "esc"
    change_mode_hotkey: str = "ctrl+alt+k"
    window_style: str = "classic"
    active_mode: str = "voice_to_text"
    input_device_name: str = ""
    live_preview: bool = True
    start_minimized: bool = False

    def validate(self) -> None:
        """Validate all configuration fields, raising ValueError on invalid values."""
        if not validate_sample_rate(self.sample_rate):
            raise ValueError(f"Unsupported sample_rate: {self.sample_rate!r}")
        if not validate_channels(self.channels):
            raise ValueError(f"Unsupported channels: {self.channels!r}")
        if not validate_sample_width(self.sample_width):
            raise ValueError(f"Unsupported sample_width: {self.sample_width!r}")
        if not validate_positive_seconds(self.max_seconds):
            raise ValueError(f"Unsupported max_seconds: {self.max_seconds!r}")
        if type(self.device_index) is not int or self.device_index < 0:
            raise ValueError(f"Unsupported device_index: {self.device_index!r}")
        if type(self.model_arch) is not int or self.model_arch < 0:
            raise ValueError(f"Unsupported model_arch: {self.model_arch!r}")
        parse_hotkey(self.hotkey)
        for field_name in (
            "push_to_talk_hotkey",
            "toggle_hotkey",
            "cancel_hotkey",
            "change_mode_hotkey",
        ):
            val = getattr(self, field_name)
            if not isinstance(val, str):
                raise ValueError(f"{field_name} must be a string")
            if val != "":
                parse_hotkey(val)
        if not isinstance(self.window_style, str) or self.window_style not in VALID_WINDOW_STYLES:
            raise ValueError(f"Unsupported window_style: {self.window_style!r}")
        if not isinstance(self.active_mode, str) or self.active_mode not in VALID_ACTIVE_MODES:
            raise ValueError(f"Unsupported active_mode: {self.active_mode!r}")
        if not isinstance(self.input_device_name, str):
            raise ValueError("input_device_name must be a string")
        for field_name in (
            "preserve_clipboard",
            "auto_paste",
            "ensure_punctuation",
            "live_preview",
            "start_minimized",
        ):
            if type(getattr(self, field_name)) is not bool:
                raise ValueError(f"{field_name} must be a bool")
        if not isinstance(self.model_path, str):
            raise ValueError("model_path must be a string")
        if not isinstance(self.vocabulary, dict) or any(
            not isinstance(k, str) or not isinstance(v, str)
            for k, v in self.vocabulary.items()
        ):
            raise ValueError("vocabulary must be a dict[str, str]")


def load_config(path: str | Path) -> DictateConfig:
    """Load and validate DictateConfig from JSON; return defaults if path does not exist."""
    cfg_path = Path(path)
    if not cfg_path.exists():
        return DictateConfig()
    try:
        raw: Any = json.loads(cfg_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ValueError(f"Invalid config JSON in {cfg_path}: {exc}") from exc
    if not isinstance(raw, dict):
        raise ValueError(f"Config root must be a JSON object in {cfg_path}")

    allowed = {
        "hotkey",
        "sample_rate",
        "channels",
        "sample_width",
        "device_index",
        "max_seconds",
        "model_path",
        "model_arch",
        "fillers",
        "vocabulary",
        "preserve_clipboard",
        "auto_paste",
        "ensure_punctuation",
        "push_to_talk_hotkey",
        "toggle_hotkey",
        "cancel_hotkey",
        "change_mode_hotkey",
        "window_style",
        "active_mode",
        "input_device_name",
        "live_preview",
        "start_minimized",
    }
    kwargs: dict[str, Any] = {k: v for k, v in raw.items() if k in allowed}
    if "hotkey" in kwargs and "toggle_hotkey" not in kwargs:
        kwargs["toggle_hotkey"] = kwargs["hotkey"]
    if "fillers" in kwargs and isinstance(kwargs["fillers"], list):
        kwargs["fillers"] = tuple(str(item) for item in kwargs["fillers"])
    cfg = DictateConfig(**kwargs)
    cfg.validate()
    return cfg


def save_config(config: DictateConfig, path: str | Path) -> Path:
    """Validate and write DictateConfig to JSON."""
    config.validate()
    cfg_path = Path(path)
    cfg_path.parent.mkdir(parents=True, exist_ok=True)
    data = asdict(config)
    data["fillers"] = list(config.fillers)
    cfg_path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return cfg_path
