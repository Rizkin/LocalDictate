"""Filler-word removal helpers."""

def is_filler_token(token: str, fillers: tuple[str, ...] = ("um", "uh", "er")) -> bool:
    """Return True if token stripped and lowercased is in fillers."""
    return token.strip().lower() in fillers


def strip_fillers(words: list[str], fillers: tuple[str, ...] = ("um", "uh", "er")) -> list[str]:
    """Return words excluding any token whose lowercase form is in fillers."""
    return [word for word in words if not is_filler_token(word, fillers)]
