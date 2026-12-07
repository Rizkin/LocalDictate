# Test and Verification Report

## 1. Python Automated Test Suite (`.venv`)

Command:
`LOCALDICTATE_TEST_WAV=<path_to_test_speech.wav> .venv\Scripts\pytest.exe tests -v`

Result after M11 streaming & preload optimizations: **`71 passed, 1 skipped in 3.79s`** (`0 failed`, `0 warnings`).
- **Single skipped test:** `tests/test_platform.py::test_clipboard_round_trip_preserves_prior_content` (`OpenClipboard` denied when the Windows session is screen-locked/unattended or inside an isolated `exebox-*` desktop; earlier unlocked interactive desktop runs passed).
- **Deterministic Win32 / SendInput & Streaming verification:** `test_win32_input_struct_size_and_send_ctrl_v` (`sizeof(_INPUT) == 40`), `test_paste_text_copies_pastes_and_restores_on_error`, `test_win32_ctypes_signatures_configured`, `test_streaming_offline_transcription_matches_batch`, and `test_app_streaming_toggle_recording_and_preload` all passed.

## 2. Rust Automated Test Suite & Static Checks (`rust/`)

Commands:
- `cargo test --manifest-path rust\Cargo.toml -- --nocapture` -> **`9 passed; 0 failed` in `1.35s`** (covers `win64_input_sizeof_and_hotkeys`, `moonshine_c_struct_sizes_match_win64_abi`, `hotkey_and_tray_lifecycle`, `validators_and_config_roundtrip`, `valid_and_invalid_transitions`, `cleaner_pipeline_matches_python`, `buffer_math_and_pcm16`, and `offline_moonshine_batch_and_streaming_match`).
- `cargo clippy --manifest-path rust\Cargo.toml --all-targets` -> exit `0`.
- `cargo build --release --manifest-path rust\Cargo.toml` -> exit `0` (`localdictate.exe` and `localdictate-tray.exe` at `663,040` bytes each).

## 3. Syntax, Packaging & Dependency Audit

- **`py_compile`:** All `27` Python `.py` files compiled with exit code `0`.
- **`pip check`:** `No broken requirements found.` (exit code `0`).
- **Lean Runtime Compliance:** Python venv (`Python 3.13.3`) contains `moonshine-voice==0.1.6`, `pyperclip==1.11.0`, `numpy==2.5.5`, `sounddevice==0.5.6`, `pytest==9.2.0`, and editable `localdictate==0.1.0`. Zero PyTorch, Transformers, or `faster-whisper`.

## 4. Offline Moonshine v2 Small Streaming (`arch 4`, CPU) Benchmarks

Model cache path:
`%LOCALAPPDATA%\moonshine_voice\moonshine_voice\Cache\download.moonshine.ai\model\small-streaming-en\quantized_26_11_02` (`142,465,862` bytes / `135.87 MiB`).

- **Baseline Python Engine (`docs/moonshine-metrics.json`, `4.195 s` speech fixture):**
  - Cold init: `342.12 ms` | First transcribe: `381.21 ms` | Warm transcribe: `338.42 ms`
  - Idle RSS: `33.14 MiB` | Peak RSS: `327.88 MiB`
- **Baseline Python `LocalDictateApp` (`transcribe_wav`):**
  - Init: `114.09 ms` | First call: `923.94 ms` | Warm call: `349.50 ms` | Peak RSS: `325.71 MiB` | CLI `--transcribe-wav`: `995.32 ms`
- **Optimized Python (zero-copy `f32` + streaming):**
  - Load: `405.16 ms` (background preload on `start()`) | Warm batch: `294.55 ms` | Stream `finish_stream()`: **`2.21 ms`** | Idle RSS: `28.22 MiB` | Peak RSS: `323.79 MiB`
- **Native Rust Release (`dist-rust\localdictate.exe` / `localdictate-tray.exe`):**
  - Cold CLI `--check`: `178.07 ms` | Cold CLI `--transcribe-wav`: **`733.87 ms`**
  - Load: **`352.66 ms`** (async preload on startup) | Warm batch: **`289.01 ms`** | Stream `finish_stream()`: **`2.15 ms`**
  - Pre-load Idle RSS: **`6.36 MiB`** | Preloaded tray working set: `203.51 MiB` | Peak RSS: **`292.34 MiB`**

## 5. Live CLI & GUI Tray Smoke Verification

- **Python CLI (`python -m localdictate`):** `--write-default-config`, `--check` (`"ok": true`, `3` input devices), `--list-devices`, and `--transcribe-wav` (`"Hello local dictate testing offline speech recognition."`) all exited `0`.
- **Rust CLI (`dist-rust\localdictate.exe`):** `--config localdictate.config.json --check` (`178.07 ms`, exit `0`), `--list-devices` (exit `0`), `--transcribe-wav` (`733.87 ms`, exit `0`), and `--benchmark-wav` (exit `0`) all passed.
- **Native Rust Tray Smoke Check (`dist-rust\localdictate-tray.exe --config localdictate.config.json --run`):** Stayed running after `1.5 s` (`203.51 MiB` preloaded working set), registered `.` (`VK_OEM_PERIOD`) hotkey, then terminated cleanly in smoke test.

## 6. Local Coder Regression Verification (`local-coder`)

- `pytest tests -q` in `local-coder`: **`246 passed, 8 skipped, 25 subtests passed in 31.44s`** (exit `0`; `0` failures). `scheduling.probe(..., lightweight=True)` cut probe RAM delta from `0.683 GiB` to `0.023 GiB`.

## 7. Independent Audit History (Wave 3 & Wave 3b)

- **Wave 3 (`thr_sawri37jw3`, archived):** Identified 2 Win64 `ctypes` ABI blockers and 7 minor findings (100% pass on DB reconciliation, feedback, Moonshine compliance, Local Coder invariants). All findings resolved.
- **Wave 3b (`thr_gifass4uc5`, archived):** Returned **PASS** (`0` blockers, `0` major, `0` minor).

## 8. Scope Limitations / Remaining Operator Actions

Interactive live human voice capture (`--run` + `.` hotkey into a physical mic) and interactive cross-window `SendInput` Ctrl+V paste into a focused editor window require an unlocked interactive desktop session and live voice input.
