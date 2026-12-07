# Capability Evolution — Qwen2.5-Coder 0.5B (`qwen2.5-coder:0.5b`)

Measured directly from canonical database `~/.local-coder/learning.db` via `local_coder.learning.capability_profile()`.

## Baseline vs. Midpoint vs. Final Comparison

| Category (`language=python`) | Stage | `n` | `successes` | `first_attempt_successes` | `wilson_lower` | `wilson_upper` | `confidence_band` | Median Exec (s) |
|---|---|---|---|---|---|---|---|---|
| `function_implementation` | Pre-LocalDictate Baseline | `8` | `3` | `—` | `0.1368` | `—` | `moderate` | `—` |
| `function_implementation` | Midpoint (ep `<=612`) | `22` | `11` | `—` | `0.3072` | `—` | `strong` | `—` |
| `function_implementation` | **Final (ep `<=620`)** | **`23`** | **`12`** | **`6`** | **`0.3296`** | **`0.7076`** | **`strong`** | **`8.1155`** |
| `configuration` | Pre-LocalDictate Baseline | `0` | `0` | `0` | `0.0000` | `—` | `none` | `—` |
| `configuration` | Midpoint | `1` | `0` | `0` | `0.0000` | `—` | `sparse` | `—` |
| `configuration` | **Final (ep `<=620`)** | **`4`** | **`0`** | **`0`** | **`0.0000`** | **`0.4899`** | **`sparse`** | **`12.1410`** |

_Note on Global Policy:_ `POLICY["decline_wilson_lower"]` remains **`0.50`**. Only project-scoped `supervised-experimental-0.10` (`profile="SUPERVISED"`, workspace containing `localdictate`, `complexity="low"`) admits at `0.10`. At `wilson_lower=0.3296`, `qwen2.5-coder:0.5b` genuinely improved (`+0.1928` lower bound) while appropriately staying below unattended `0.50` autonomy.

## Verified Contributions Accepted Unchanged (`9/9`)

1. `LD-AUD-001` (`audio/buffer.py::bytes_per_frame`, Level 0) — ep `586`, `vp-64b05b3ead62`, 1st attempt (`5/5`).
2. `LD-AUD-002` (`audio/buffer.py::frame_count`, Level 0) — ep `589`, `vp-f8c589115ece`, internal repair (`5/5`).
3. `LD-TXT-005` (`text/vocab.py::apply_vocab_entry`, Level 1) — ep `592`, `vp-2040d1b259cb`, 1st attempt (`3/3`).
4. `LD-STA-001` (`state.py::can_transition`, Level 2) — ep `597`, `vp-ea641ae859c1`, contract revision (`8/8`).
5. `LD-AUD-004` (`audio/buffer.py::exceeds_byte_limit`, Level 0) — ep `599`, `vp-60bd079b2da0`, contract revision (`4/4`).
6. `LD-TXT-001` (`text/normalize.py::normalize_newlines`, Level 0) — ep `603`, `vp-e189dbc3c637`, 1st attempt (`3/3`).
7. `LD-TXT-008` (`text/fillers.py::is_filler_token`, Level 0) — ep `611`, `vp-2a3c2c5fbfd1`, 1st attempt (`5/5`).
8. `LD-TXT-004` (`text/fillers.py::strip_fillers`, Level 1) — ep `612`, `vp-32e69bb5cc7a`, 1st attempt (`3/3`).
9. `LD-TXT-009` (`text/vocab.py::sort_vocab_keys`, Level 1) — ep `620`, `vp-c9d53f2ede07`, 1st attempt (`2/2`).

## Mapped Empirical Envelope (`qwen2.5-coder:0.5b`)

- **Inside Verified Envelope:**
  - Single-function files and `<=4`-function modules (`~25–30` lines) with `pass` stubs and positive anchors.
  - Arithmetic & bounds guards (`bytes_per_frame`, `frame_count`, `exceeds_byte_limit`).
  - String/token transformations (`normalize_newlines`, `is_filler_token`, `strip_fillers`, `apply_vocab_entry`, `sort_vocab_keys`).
  - Level 2 dictionary-backed state-machine transitions (`can_transition`, `8/8`).
- **Outside Verified Envelope (Routed to Primary Fallback):**
  - Strict Python `isinstance(True, int)` exclusion across numeric validators (`LD-CFG-001`, `002`, `003`, `004`, `LD-AUD-005`).
  - Whole-file extraction at >=5 functions (`LD-AUD-007` truncated at ~`289` tokens -> H-09).
  - Multi-line cross-function `ValueError` copy/paste interference & regex/string-collapse edge cases (`LD-AUD-003`, `LD-TXT-002`, `LD-TXT-003`, `LD-TXT-007`).
