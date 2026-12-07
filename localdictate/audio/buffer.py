def bytes_per_frame(channels: int, sample_width: int) -> int:
    """Return bytes per audio frame (channels * sample_width)."""
    if channels <= 0 or sample_width <= 0:
        raise ValueError("Channels and sample width must be positive integers.")
    return channels * sample_width

def frame_count(byte_count: int, channels: int, sample_width: int) -> int:
    """Return whole frame count for byte_count."""
    if byte_count < 0 or channels <= 0 or sample_width <= 0:
        raise ValueError("Channels and sample width must be positive integers.")
    return byte_count // (channels * sample_width)


def buffer_duration(byte_count: int, sample_rate: int, channels: int, sample_width: int) -> float:
    """Return buffer duration in seconds. (Primary fallback after LD-AUD-003)."""
    if byte_count < 0 or sample_rate <= 0 or channels <= 0 or sample_width <= 0:
        raise ValueError("byte_count must be >= 0 and sample_rate, channels, sample_width > 0")
    return byte_count / (sample_rate * channels * sample_width)


def exceeds_byte_limit(byte_count: int, max_bytes: int) -> bool:
    """Return True if byte_count is strictly greater than max_bytes."""
    return byte_count > max_bytes


def max_buffer_bytes(sample_rate: int, channels: int, sample_width: int, max_seconds: float) -> int:
    """Return maximum allowed buffer size in bytes for max_seconds. (Primary fallback after LD-AUD-007)."""
    if sample_rate <= 0 or channels <= 0 or sample_width <= 0 or max_seconds <= 0:
        raise ValueError("sample_rate, channels, sample_width, and max_seconds must be > 0")
    return int(sample_rate * channels * sample_width * max_seconds)
