"""Transcript cleaning pipeline combining normalization, filler removal, and vocabulary."""

from __future__ import annotations

from collections.abc import Iterable, Mapping

from localdictate.text.fillers import strip_fillers
from localdictate.text.normalize import (
    capitalize_first,
    collapse_spaces,
    ensure_terminal_punctuation,
    normalize_newlines,
)
from localdictate.text.vocab import apply_vocab_entry, sort_vocab_keys


class TranscriptCleaner:
    """Clean raw ASR transcripts using configurable fillers, vocabulary, and punctuation."""

    def __init__(
        self,
        fillers: Iterable[str] = ("um", "uh", "er"),
        vocabulary: Mapping[str, str] | None = None,
        ensure_punctuation: bool = True,
        mode: str = "voice_to_text",
    ) -> None:
        self.fillers: tuple[str, ...] = tuple(fillers)
        self.vocabulary: dict[str, str] = dict(vocabulary) if vocabulary is not None else {}
        self.ensure_punctuation: bool = bool(ensure_punctuation)
        self.mode: str = mode

    def clean(self, text: str) -> str:
        """Run the full text-cleaning pipeline on a transcript string."""
        if not isinstance(text, str):
            raise TypeError(f"Expected str for text, got {type(text).__name__}")

        normalized = normalize_newlines(text)
        words = normalized.split()
        filtered_words = strip_fillers(words, self.fillers)
        cleaned = " ".join(filtered_words)

        for src in sort_vocab_keys(self.vocabulary):
            cleaned = apply_vocab_entry(cleaned, src, self.vocabulary[src])

        cleaned = collapse_spaces(cleaned)
        cleaned = capitalize_first(cleaned)
        if self.ensure_punctuation and self.mode != "code":
            cleaned = ensure_terminal_punctuation(cleaned)
        return cleaned
