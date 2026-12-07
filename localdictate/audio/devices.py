"""Audio device validation helpers."""


def is_valid_device(index: int, device_count: int) -> bool:
    """Return True if index is within [0, device_count). (Primary fallback after LD-AUD-005)."""
    if isinstance(index, bool) or isinstance(device_count, bool):
        return False
    if not isinstance(index, int) or not isinstance(device_count, int):
        return False
    return 0 <= index < device_count
