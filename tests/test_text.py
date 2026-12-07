import pytest
from localdictate.text.fillers import is_filler_token, strip_fillers
from localdictate.text.normalize import (
    capitalize_first,
    collapse_spaces,
    ensure_terminal_punctuation,
    normalize_newlines,
)
from localdictate.text.vocab import apply_vocab_entry


def test_normalize_newlines():
    assert normalize_newlines("a\r\nb\rc\n") == "a\nb\nc\n"
    assert normalize_newlines("") == ""


def test_collapse_spaces():
    assert collapse_spaces("  hello   world  ") == "hello world"
    assert collapse_spaces("a\t\nb\n c") == "a b c"
    assert collapse_spaces("   ") == ""


def test_ensure_terminal_punctuation():
    assert ensure_terminal_punctuation("") == ""
    assert ensure_terminal_punctuation("hello") == "hello."
    assert ensure_terminal_punctuation("hello!") == "hello!"
    assert ensure_terminal_punctuation("ready?") == "ready?"
    assert ensure_terminal_punctuation("done.") == "done."


def test_capitalize_first():
    assert capitalize_first("") == ""
    assert capitalize_first("hello") == "Hello"
    assert capitalize_first("Hello") == "Hello"
    assert capitalize_first("a") == "A"


def test_is_filler_token():
    assert is_filler_token("um") is True
    assert is_filler_token("UH") is True
    assert is_filler_token(" er ") is True
    assert is_filler_token("umbrella") is False
    assert is_filler_token("") is False


def test_strip_fillers():
    assert strip_fillers(["um", "hello", "uh", "world", "ER"]) == ["hello", "world"]
    assert strip_fillers(["umbrella", "um"]) == ["umbrella"]
    assert strip_fillers([]) == []


def test_apply_vocab_entry():
    assert apply_vocab_entry("use local dictate now", "local dictate", "LocalDictate") == "use LocalDictate now"
    assert apply_vocab_entry("hello", "", "x") == "hello"


def test_sort_vocab_keys():
    from localdictate.text.vocab import sort_vocab_keys

    assert sort_vocab_keys({"a": "1", "abc": "3", "ab": "2"}) == ["abc", "ab", "a"]
    assert sort_vocab_keys({}) == []
