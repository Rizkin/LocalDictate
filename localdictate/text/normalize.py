"""Atomic text normalization helpers."""

def normalize_newlines(text: str) -> str:
    """Replace CRLF and CR line endings with LF."""
    return text.replace('\r\n', '\n').replace('\r', '\n')


def collapse_spaces(text: str) -> str:
    """Collapse runs of whitespace to single spaces and strip ends. (Primary fallback after LD-TXT-002)."""
    return " ".join(text.split())


def ensure_terminal_punctuation(text: str) -> str:
    """Append '.' to non-empty text not ending in '.', '!', or '?'. (Primary fallback after LD-TXT-003)."""
    if not text or text[-1] in ".!?":
        return text
    return text + "."


def capitalize_first(text: str) -> str:
    """Uppercase the first character of non-empty text. (Primary fallback after LD-TXT-007)."""
    if not text:
        return ""
    return text[0].upper() + text[1:]
