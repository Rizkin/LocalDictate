"""Configuration, validation helpers, and JSON persistence for LocalDictate."""

from __future__ import annotations

import json
import math
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from localdictate.platform.hotkey import parse_hotkey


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
    }
    kwargs: dict[str, Any] = {k: v for k, v in raw.items() if k in allowed}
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
