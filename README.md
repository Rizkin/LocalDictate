# LocalDictate

Lightweight, fully offline Windows dictation application powered by [Moonshine Voice](https://github.com/moonshine-ai/moonshine) (`ModelArch.SMALL_STREAMING = 4` on CPU) and native Win32 desktop integration (`winmm`, `RegisterHotKey`, `Shell_NotifyIconW`, `SendInput`).

Includes both:
- **Native Rust implementation (`rust/`):** Zero-Python runtime (`663 KB` LTO binaries `localdictate.exe` + windowless `localdictate-tray.exe`), direct C ABI bindings to `moonshine.dll`, asynchronous model preloading, live streaming while speaking (`~2.15 ms` post-stop latency), and `6.36 MiB` pre-load idle RSS.
- **Optimized Python implementation (`localdictate/`):** Modular package sharing the exact `localdictate.config.json` format with zero-copy NumPy `float32` pointers, live streaming (`~2.21 ms` post-stop latency), background model preloading, `50 ms` capture chunks, and non-blocking clipboard restoration.

## Architecture & Repository Layout

```text
localdictate/          # Optimized Python implementation (72 tests: 71 passed, 1 skipped on headless/locked clipboard)
  __main__.py          # `python -m localdictate` entrypoint
  app.py               # LocalDictateApp FSM, streaming coordinator, async preload, CLI
  config.py            # DictateConfig dataclass, validators, JSON load/save
  state.py             # Finite state machine transition rules
  audio/               # buffer math, device checks, Win32 winmm 50 ms capture
  text/                # newline/whitespace/case/punctuation normalization, filler & vocab cleaning
  transcription/       # MoonshineTranscriber (ModelArch.SMALL_STREAMING = 4, zero-copy + live stream)
  platform/            # Win64 SendInput clipboard restore, RegisterHotKey, Shell_NotifyIconW tray
rust/                  # Complete native Rust implementation (9 cargo tests passed)
  Cargo.toml           # Crate manifest & LTO release profile
  src/
    lib.rs             # Crate modules
    app.rs             # CLI, streaming worker thread, preload, Win64 RSS benchmark
    audio.rs           # winmm 50 ms capture, WAV reader, PCM16->float32, buffer math
    config.rs          # Serde config compatible with localdictate.config.json
    moonshine.rs       # Win64 #[repr(C)] bindings & dynamic loader for moonshine.dll
    platform.rs        # Win32 clipboard, 40-byte INPUT SendInput, tray icon, RegisterHotKey
    state.rs           # Finite state machine
    text.rs            # TranscriptCleaner pipeline matching Python parity
    bin/               # `localdictate` CLI + `localdictate-tray` (#![windows_subsystem = "windows"])
tests/                 # Python unit, Win32 ABI, offline Moonshine, and E2E test suites
docs/                  # Development plan, delegation ledger, learning log, status & benchmark reports
localdictate.config.json  # Ready-to-use config with `"hotkey": "."`
pyproject.toml         # Python packaging (`localdictate` CLI & `localdictate-tray` GUI script)
```

## Measured Performance (`4.195 s` Speech WAV)

- **Baseline Python (post-recording batch):**
  - Warm transcription: `349.50 ms` | Cold CLI WAV run: `995.32 ms`
  - Idle RSS: `15.74–41.83 MiB` | Peak RSS: `325.71 MiB`
- **Optimized Python (streaming + preload + zero-copy `f32`):**
  - Warm batch: `294.55 ms` | Live streaming post-stop (`finish_stream()`): **`2.21 ms`**
  - Model load: `405.16 ms` (runs asynchronously on startup) | Peak RSS: `323.79 MiB`
- **Native Rust Release (`localdictate.exe` / `localdictate-tray.exe`):**
  - Cold CLI `--check`: `178.07 ms` | Cold CLI WAV run: **`733.87 ms`**
  - Model load: **`352.66 ms`** (async preload on startup)
  - Warm batch: **`289.01 ms`** | Live streaming post-stop (`finish_stream()`): **`2.15 ms`**
  - Pre-load Idle RSS: **`6.36 MiB`** | Preloaded tray working set: `203.51 MiB` | Peak RSS: **`292.34 MiB`**

## Quick Start

### 1. Download Offline Moonshine Model (`arch=4`)

Requires Windows and Python `>=3.11` for model download & Python runtime:

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e ".[dev]"
.\.venv\Scripts\python.exe -m moonshine_voice.download --language en --model-arch 4
```

Only the quantized English **Small Streaming** (`arch=4`) ONNX Runtime artifacts (`142,465,862` bytes / `135.87 MiB`) are needed — no PyTorch, Transformers, or Whisper dependencies.
Cached location on Windows:
`%LOCALAPPDATA%\moonshine_voice\moonshine_voice\Cache\download.moonshine.ai\model\small-streaming-en\quantized_26_11_02`

### 2. Build & Stage Native Rust Release (`dist-rust\`)

Requires `rustc` / `cargo` (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools:

```powershell
cargo test --manifest-path rust\Cargo.toml
cargo build --release --manifest-path rust\Cargo.toml

New-Item -ItemType Directory -Path dist-rust -Force | Out-Null
Copy-Item rust\target\release\localdictate.exe dist-rust\ -Force
Copy-Item rust\target\release\localdictate-tray.exe dist-rust\ -Force
Copy-Item .venv\Lib\site-packages\moonshine_voice\moonshine.dll dist-rust\ -Force
Copy-Item .venv\Lib\site-packages\moonshine_voice\onnxruntime.dll dist-rust\ -Force
```

Once `dist-rust\` contains `localdictate-tray.exe`, `localdictate.exe`, `moonshine.dll`, and `onnxruntime.dll`, the native binaries run independently without Python on PATH.

## Usage (`dist-rust\localdictate.exe` or `python -m localdictate`)

```powershell
# Health check (config, input devices, Moonshine model readiness)
.\dist-rust\localdictate.exe --config localdictate.config.json --check

# List Windows audio input devices
.\dist-rust\localdictate.exe --list-devices

# Benchmark load, batch, streaming post-stop, and RSS on a 16 kHz mono PCM16 WAV
.\dist-rust\localdictate.exe --benchmark-wav path\to\sample.wav

# Launch background tray icon + global hotkey listener (or double-click Desktop shortcut)
.\dist-rust\localdictate-tray.exe --config localdictate.config.json --run
```

For Python CLI equivalents, substitute `.\.venv\Scripts\python.exe -m localdictate`.

## Configuration (`localdictate.config.json`)

The included [localdictate.config.json](localdictate.config.json) sets `"hotkey": "."`. Supported keys:

- `hotkey`: Global toggle hotkey (`ctrl`, `alt`, `shift`, `win` + key; supports `"."` / `"period"` / `"dot"` via `VK_OEM_PERIOD`, `F1`–`F12`, `space`, `enter`, `tab`, `esc`, `A`–`Z`, `0`–`9`). Note: bare `"."` captures the period key globally while LocalDictate is running — use `"ctrl+."` or `"alt+."` if you prefer typing `.` normally without exiting the tray app.
- `sample_rate`: `8000`, `16000`, `22050`, `44100`, or `48000` (`MoonshineTranscriber` requires `16000` Hz mono PCM16).
- `channels`: `1` or `2` (`MoonshineTranscriber` requires `1` mono channel).
- `sample_width`: `1`, `2`, or `4` (`MoonshineTranscriber` requires `2`-byte PCM16).
- `device_index`: Windows wave-in device index (`0` default).
- `max_seconds`: Max utterance duration in seconds `(0, 3600]` (`60.0` default).
- `model_path`: Optional explicit Moonshine model directory override (`""` uses cache or `LOCALDICTATE_MOONSHINE_MODEL_DIR`).
- `model_arch`: Moonshine architecture ID (`4` = `SMALL_STREAMING`).
- `fillers`: Standalone filler tokens to strip case-insensitively (`["um", "uh", "er"]`).
- `vocabulary`: Case-sensitive substring replacement map applied longest-key first.
- `preserve_clipboard`: Restore prior clipboard contents after Ctrl+V paste (`true`).
- `auto_paste`: Automatically paste cleaned transcript after recording stops (`true`).
- `ensure_punctuation`: Append `.` when transcript lacks terminal `.`, `!`, or `?` (`true`).

## Tests & Remaining Operator Verification

- **Python (`pytest tests -v`):** Run with `LOCALDICTATE_TEST_WAV=path\to\16k_mono.wav` to include live offline Moonshine WAV checks (`test_clipboard_round_trip_preserves_prior_content` passes on an unlocked interactive desktop and skips cleanly when Windows denies `OpenClipboard` in locked/isolated sessions).
- **Rust (`cargo test --manifest-path rust\Cargo.toml`):** Verifies buffer math, `DictateConfig`, `AppState`, cleaner parity, Win64 `INPUT` (`40` B), Moonshine C ABI struct sizes, hotkey/tray lifecycles, and offline Moonshine batch + streaming transcription.
- **Interactive Operator Check:** Launch `localdictate-tray.exe --config localdictate.config.json --run` on an unlocked Windows desktop, toggle with `.` (or right-click tray icon -> **Toggle Dictation**), speak into your microphone, and verify automatic Ctrl+V paste into a focused editor.

## Project Documentation

- [LOCALDICTATE-DEVELOPMENT-PLAN.md](docs/LOCALDICTATE-DEVELOPMENT-PLAN.md)
- [TASK-DECOMPOSITION-REGISTER.md](docs/TASK-DECOMPOSITION-REGISTER.md)
- [DELEGATION-LEDGER.csv](docs/DELEGATION-LEDGER.csv)
- [LOCAL-CODER-LEARNING-LOG.md](docs/LOCAL-CODER-LEARNING-LOG.md)
- [CAPABILITY-EVOLUTION.md](docs/CAPABILITY-EVOLUTION.md)
- [TEST-AND-VERIFICATION-REPORT.md](docs/TEST-AND-VERIFICATION-REPORT.md)
- [PROJECT-STATUS.md](docs/PROJECT-STATUS.md)
- [ORCHESTRATION-STATE.json](docs/ORCHESTRATION-STATE.json)
