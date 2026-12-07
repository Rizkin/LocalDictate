"""Custom vocabulary replacement helpers."""

def apply_vocab_entry(text: str, source: str, target: str) -> str:
    """Replace occurrences of source with target in text when source is non-empty."""
    if not source:
        return text
    return text.replace(source, target)


def sort_vocab_keys(vocab: dict[str, str]) -> list[str]:
    """Return vocabulary keys sorted from longest to shortest."""
    return sorted(vocab.keys(), key=len, reverse=True)
