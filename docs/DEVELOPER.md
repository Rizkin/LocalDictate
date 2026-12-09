# LocalDictate

Lightweight, fully offline Windows dictation application powered by [Moonshine Voice](https://github.com/moonshine-ai/moonshine) (`ModelArch.SMALL_STREAMING = 4` on CPU).

**v2 — Superwhisper-inspired Edition.** The native build now captures audio through Windows WASAPI instead of `winmm`, drives dictation from global shortcuts registered with `RegisterHotKey` (push-to-talk, toggle, cancel, change mode), cleans transcripts per dictation mode, and shows a floating recording HUD plus a dark-mode Settings & Control Center with transcript history.

Includes both:

- **Native Rust implementation (`rust/`):** Zero-Python runtime (`2,125,824` bytes / `~2.03 MiB` per release binary: `localdictate.exe` + windowless `localdictate-tray.exe`), direct C ABI bindings to `moonshine.dll`, asynchronous model preloading, and live streaming while speaking. The complete v2 experience lives here: WASAPI capture (`cpal 0.18`), `RegisterHotKey` global shortcuts, and the HUD + Settings UI (`tao 0.38` + `wry 0.58`, WebView2).
- **Python implementation (`localdictate/`):** Modular package sharing the exact `localdictate.config.json` format, with zero-copy NumPy `float32` pointers, live streaming, background model preloading, `50 ms` capture blocks, and non-blocking clipboard restoration. It picks up the v2 WASAPI-first capture (`sounddevice`), the v2 config fields, and the mode-aware cleaner, and keeps the simple `RegisterHotKey` toggle + tray icon.

## Building the Windows installer

One command produces `installer\output\LocalDictate-Setup.exe` (about 135 MB, mostly the speech model):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build_installer.ps1 -Version 2.0.0
```

It needs Rust, [Inno Setup](https://jrsoftware.org/isinfo.php), Visual Studio Build Tools (for the VC++ runtime DLLs it bundles), `moonshine.dll` + `onnxruntime.dll` in `dist-rust\`, and the Moonshine `small-streaming-en` model (see Quick Start below). The installer definition is [installer/LocalDictate.iss](../installer/LocalDictate.iss).

What it installs: `%LOCALAPPDATA%\Programs\LocalDictate` (per-user, no admin prompt), a Start Menu shortcut, an optional sign-in autostart entry, and an uninstaller. Settings and history stay in `%LOCALAPPDATA%\LocalDictate`. The app finds the bundled model in `models\small-streaming-en` next to the exe.

To publish: `gh release create vX.Y.Z installer\output\LocalDictate-Setup.exe`. The README download link always points at the latest release.

## What's New in v2

### WASAPI Audio Capture (`rust/src/audio.rs`, `localdictate/audio/capture.py`)

- Replaces the legacy `winmm` live capture (`waveInOpen` hung on some Bluetooth HFP / audio drivers) with native Windows WASAPI: `cpal 0.18` in Rust, WASAPI-first `sounddevice` in Python.
- Every candidate input endpoint gets a bounded `2.5 s` startup timeout. On timeout or failure the recorder falls back automatically to the next WASAPI hardware endpoint while the config is on System Default (`input_device_name = ""`, `device_index = 0`); a named device is tried once and reports its error.
- Python opens each candidate on a worker thread that calls `CoInitializeEx(None, 0)` (COM MTA), so capture can start safely from any thread. It also retries at the device's native sample rate / channel count when the configured format is rejected.
- Rust accepts the device's native sample format (`F32` / `I16` / `U16` / `I32` / `F64`), downmixes to mono, and resamples (`48 kHz` / `44.1 kHz` → `16 kHz`) with a stateful `LinearResampler` that carries its tail across chunks. It also keeps a 64-bin smoothed level ring for the HUD waveform and exposes `MicLevelMonitor` for the Settings input meter.

### Global Shortcuts (`rust/src/hotkey_hook.rs`)

- Win32 `RegisterHotKey` on its own message thread, with `MOD_NOREPEAT` so auto-repeat never retriggers a shortcut. Push-to-talk release is detected by polling the key state every `15 ms` (`PTT_POLL_MS`) while the key is held; this polling is known debt.
- Why not a low-level hook: v2 first shipped a `WH_KEYBOARD_LL` hook. On machines with keylogger protection (Kaspersky here) it installed but was never called, so no shortcut worked. `RegisterHotKey` is the sanctioned API and is not treated as keylogging. See commit `ce414fd`.
- Set `LOCALDICTATE_DEBUG_LOG=C:\path\to\log.txt` to log shortcut registration and key events.
- Shortcuts — all remappable, `""` disables one:
  - `push_to_talk_hotkey` — default `ctrl+space`. Hold to record, release to finalize.
  - `toggle_hotkey` — default `ctrl+shift+space`. Press to start, press again to stop.
  - `cancel_hotkey` — default `esc`. Intercepted only while recording; discards the capture.
  - `change_mode_hotkey` — default `ctrl+alt+k`. Opens / closes the Mode Switcher overlay.
- Interactive shortcut capture (Settings → Configuration → Keyboard Shortcuts; `esc` cancels).
- v1 configs migrate cleanly: a `"hotkey": "."` with no `toggle_hotkey` loads with `.` as the toggle shortcut.

### Dictation Modes (`rust/src/text.rs`, `localdictate/text/cleaner.py`)

- Four modes, selected by `active_mode`, the Mode Switcher overlay, or Settings → Modes: `voice_to_text`, `message`, `code` (skips the automatic trailing period), and `custom`.

### v2 Config, v1-Compatible (`rust/src/config.rs`, `localdictate/config.py`)

- New fields: `push_to_talk_hotkey`, `toggle_hotkey`, `cancel_hotkey`, `change_mode_hotkey`, `window_style`, `active_mode`, `input_device_name`, `live_preview`, `start_minimized`.
- A v1 `localdictate.config.json` loads unchanged — every new field has a default. Changes made in Settings are validated and written back to the same file.

### HUD, Settings & Control Center, History (`rust/src/gui.rs`, `rust/assets/hud.html`, `rust/assets/settings.html`, `rust/src/history.rs`)

- Native desktop UI on `tao 0.38` + `wry 0.58` (WebView2). Fully offline: zero external URLs, and no `innerHTML` — the DOM is built with `createElement` / `textContent`.
- **Floating HUD** — topmost and non-focus-stealing (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, shown with `SW_SHOWNOACTIVATE`), centered near the bottom of the screen. Shown while recording, processing, previewing, in the Mode Switcher, or on error; hidden when idle.
  - **Classic** (`472x160` window / `448x136` card): 60-bar Hann-tapered canvas waveform, recessed control dock (mode pill, Release/Stop, Cancel), live streaming preview with an inline 3-bar equalizer cursor (`44 px` right clearance), processing shimmer, error card.
  - **Mini Pill** (`156x62` window / `132x38` card): 14-bar waveform; expands back to Classic on click.
  - **Mode Switcher overlay** (`472x260` window / `448x236` card): 4 rows.
- **Settings & Control Center** — dark-mode, 7 tabs. Closing the window minimizes the app to the system tray.
  - `Home` — live dictation tester, latest transcript, active shortcuts.
  - `Modes` — pick the active dictation mode.
  - `Vocabulary` — replacement pairs, filler list, punctuation toggle.
  - `Configuration` — recording window style (Classic / Mini / None), keyboard shortcuts with record / reset / clear, auto-paste, preserve clipboard, live preview, start minimized.
  - `Sound` — WASAPI input selector with refresh, live input meter (`requestAnimationFrame` render loop) and mic test, max recording duration.
  - `Models Library` — installed model details, reload, offline self-test.
  - `History` — searchable past transcripts.
- **History** — every non-empty transcript is stored locally in `%LOCALAPPDATA%\LocalDictate\history.json` (plain JSON, newest first, capped at 500 entries, written atomically).
- The app icon (`localdictate.ico`) is loaded at runtime for the Settings window and tray icon; WebView2 data lives in `%LOCALAPPDATA%\LocalDictate\webview2`.

## Architecture & Repository Layout

```text
localdictate/          # Python implementation (99 tests)
  __main__.py          # `python -m localdictate` entrypoint
  app.py               # LocalDictateApp FSM, streaming coordinator, async preload, CLI
  config.py            # DictateConfig dataclass, validators, JSON load/save (v1 + v2 fields)
  state.py             # Finite state machine transition rules
  audio/               # buffer math, device checks, WASAPI-first `sounddevice` capture + resampling
  text/                # newline/whitespace/case/punctuation normalization, filler & vocab cleaning, mode-aware cleaner
  transcription/       # MoonshineTranscriber (ModelArch.SMALL_STREAMING = 4, zero-copy + live stream)
  platform/            # Win64 SendInput clipboard restore, RegisterHotKey, Shell_NotifyIconW tray
rust/                  # Complete native Rust implementation (25 cargo tests)
  Cargo.toml           # Crate manifest (cpal 0.18, tao 0.38, wry 0.58, windows-sys 0.59) & thin-LTO release profile
  assets/
    hud.html           # Floating HUD: Classic card, Mini Pill, Mode Switcher, processing + error states
    settings.html      # Dark-mode 7-tab Settings & Control Center
  src/
    lib.rs             # Crate modules
    app.rs             # CLI, streaming worker thread, live config, history recording, Win64 RSS benchmark
    audio.rs           # WASAPI capture (cpal), LinearResampler, MicLevelMonitor, WAV reader, PCM16->float32, buffer math
    config.rs          # Serde config compatible with localdictate.config.json (v1 -> v2 migration)
    gui.rs             # tao/wry event loop: HUD window, Settings window, tray, hook-event routing
    history.rs         # HistoryStore (atomic JSON persistence, 500-entry cap)
    hotkey_hook.rs     # RegisterHotKey shortcuts, PTT release polling, shortcut parsing, PTT/toggle/cancel/change-mode state machine
    moonshine.rs       # Win64 #[repr(C)] bindings & dynamic loader for moonshine.dll
    platform.rs        # Win32 clipboard, 40-byte INPUT SendInput, tray icon, RegisterHotKey (legacy listener)
    state.rs           # Finite state machine
    text.rs            # DictationMode + TranscriptCleaner::clean_for_mode
    bin/               # `localdictate` CLI + `localdictate-tray` (#![windows_subsystem = "windows"])
tests/                 # Python unit, Win32 ABI, offline Moonshine, live WASAPI capture, and E2E test suites
docs/                  # DEVELOPER.md, ACCEPTANCE-CHECKLIST.md, design/ brief, internal/ status & history
localdictate.config.json  # v1-format config with "hotkey": "." (migrates to toggle_hotkey)
pyproject.toml         # Python packaging (`localdictate` CLI & `localdictate-tray` GUI script)
dist-rust/             # Staged release (git-ignored): localdictate.exe, localdictate-tray.exe, localdictate.ico, moonshine.dll, onnxruntime.dll
```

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

Requires `rustc` / `cargo` (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools. The v2 HUD and Settings window need the Microsoft Edge WebView2 Runtime (preinstalled on Windows 11).

```powershell
cargo test --manifest-path rust\Cargo.toml
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"
cargo build --release --manifest-path rust\Cargo.toml

New-Item -ItemType Directory -Path dist-rust -Force | Out-Null
Copy-Item rust\target\release\localdictate.exe dist-rust\ -Force
Copy-Item rust\target\release\localdictate-tray.exe dist-rust\ -Force
Copy-Item .venv\Lib\site-packages\moonshine_voice\moonshine.dll dist-rust\ -Force
Copy-Item .venv\Lib\site-packages\moonshine_voice\onnxruntime.dll dist-rust\ -Force
```

Keep `localdictate.ico` in `dist-rust\` as well — it is not produced by the build. The app looks for it beside the executable (then under any `dist-rust` ancestor) and falls back to the generic Windows application icon when it is absent.

Once `dist-rust\` contains `localdictate-tray.exe`, `localdictate.exe`, `moonshine.dll`, and `onnxruntime.dll`, the native binaries run independently without Python on PATH.

## Usage

### Native App (`dist-rust\localdictate-tray.exe`)

```powershell
# Launch tray icon + global shortcuts + HUD + Settings window
.\dist-rust\localdictate-tray.exe --config localdictate.config.json --run
```

- **Tray:** left-click (or right-click → **Open LocalDictate**) opens Settings; the right-click menu also offers **Toggle Dictation** and **Exit**. Closing the Settings window hides it — the app keeps running in the tray.
- **Default shortcuts:** hold `ctrl+space` to push-to-talk · `ctrl+shift+space` to toggle · `esc` to cancel a recording · `ctrl+alt+k` to change mode.
- **Bundled config:** the included [localdictate.config.json](../localdictate.config.json) is v1-format with `"hotkey": "."`, which v2 migrates to the **toggle** shortcut — with that file, `.` starts and stops dictation. As in v1, a bare `"."` captures the period key globally while LocalDictate is running; use `"ctrl+."` or `"alt+."` if you prefer typing `.` normally.
- **HUD:** appears near the bottom-center of the screen while recording (Classic or Mini per `window_style`; `none` hides it), during transcription, and for errors.

### CLI (`dist-rust\localdictate.exe`)

```powershell
# Health check (config, WASAPI input devices, Moonshine model readiness)
.\dist-rust\localdictate.exe --config localdictate.config.json --check

# List WASAPI input devices
.\dist-rust\localdictate.exe --list-devices

# Capture 400 ms from the configured microphone and print JSON stats (no transcription)
.\dist-rust\localdictate.exe --config localdictate.config.json --test-mic-ms 400

# Transcribe a 16 kHz mono PCM16 WAV (add --paste to paste the result)
.\dist-rust\localdictate.exe --config localdictate.config.json --transcribe-wav path\to\sample.wav

# Benchmark load, batch, streaming post-stop, and RSS on a WAV
.\dist-rust\localdictate.exe --benchmark-wav path\to\sample.wav

# Write a config containing the v2 defaults
.\dist-rust\localdictate.exe --write-default-config localdictate.config.json

# Start the full app and exit after N ms (smoke test; Settings starts hidden)
.\dist-rust\localdictate-tray.exe --config localdictate.config.json --run --smoke-exit-ms 2500
```

`localdictate.exe --run` also launches the full app. Without `--config`, the binaries look for `localdictate.config.json` beside the executable, then in its parent folder, then in the current directory.

### Python (`python -m localdictate`)

```powershell
.\.venv\Scripts\python.exe -m localdictate --config localdictate.config.json --check
.\.venv\Scripts\python.exe -m localdictate --list-devices
.\.venv\Scripts\python.exe -m localdictate --config localdictate.config.json --transcribe-wav path\to\sample.wav
.\.venv\Scripts\python.exe -m localdictate --config localdictate.config.json --run
```

`--run` registers the single `hotkey` via `RegisterHotKey` and shows the tray menu (**Toggle Dictation** / **Exit**). The Python app accepts and preserves the v2 config fields but does not implement the HUD, Settings window, history, or the push-to-talk / cancel / change-mode shortcuts, and it has no `--test-mic-ms`, `--benchmark-wav`, or `--smoke-exit-ms` flags.

## Configuration (`localdictate.config.json`)

Shared by both implementations. Defaults below are what `--write-default-config` emits.

**Shortcuts and window**

- `push_to_talk_hotkey` (`"ctrl+space"`), `toggle_hotkey` (`"ctrl+shift+space"`), `cancel_hotkey` (`"esc"`), `change_mode_hotkey` (`"ctrl+alt+k"`): `modifier+key` strings — modifiers `ctrl`, `alt`, `shift`, `win` plus one key such as `a`–`z`, `0`–`9`, `f1`–`f12`, `space`, `enter`, `tab`, `esc`, or `.` / `period` / `dot` (the native parser also accepts navigation and punctuation keys such as `delete`, `,`, `[`). An empty string disables that shortcut. Native app only.
- `hotkey` (`"ctrl+shift+space"`): legacy v1 toggle key, still validated and kept in sync with `toggle_hotkey`. It is the key the Python app registers.
- `window_style` (`"classic"`): `classic`, `mini`, or `none` — the recording HUD layout.
- `active_mode` (`"voice_to_text"`): `voice_to_text`, `message`, `code`, or `custom`.
- `live_preview` (`true`): stream partial words into the Classic HUD while recording.
- `start_minimized` (`false`): launch with the Settings window hidden (tray only).

**Audio and model**

- `input_device_name` (`""`): microphone name. Empty means System Default; a name is matched exactly, case-insensitively, and (in the native app) by substring.
- `device_index` (`0`): `0` = System Default, with automatic fallback across WASAPI endpoints in the native app; `>0` = index from `--list-devices`.
- `sample_rate`: `8000`, `16000`, `22050`, `44100`, or `48000` (`MoonshineTranscriber` requires `16000` Hz mono PCM16).
- `channels`: `1` or `2` (`MoonshineTranscriber` requires `1` mono channel).
- `sample_width`: `1`, `2`, or `4` (`MoonshineTranscriber` requires `2`-byte PCM16).
- `max_seconds`: Max utterance duration in seconds `(0, 3600]` (`60.0` default; the Settings slider offers `10`–`300`).
- `model_path`: Optional explicit Moonshine model directory override (`""` uses cache or `LOCALDICTATE_MOONSHINE_MODEL_DIR`).
- `model_arch`: Moonshine architecture ID (`4` = `SMALL_STREAMING`).

**Transcript cleaning and paste**

- `fillers`: Standalone filler tokens to strip case-insensitively (`["um", "uh", "er"]`).
- `vocabulary`: Case-sensitive substring replacement map applied longest-key first.
- `ensure_punctuation`: Append `.` when transcript lacks terminal `.`, `!`, or `?` (`true`). Ignored in `code` mode.
- `auto_paste`: Automatically paste cleaned transcript after recording stops (`true`).
- `preserve_clipboard`: Restore prior clipboard contents after Ctrl+V paste (`true`).

**v1 → v2 migration:** a v1 file containing only the original keys loads unchanged. If it has `hotkey` and no `toggle_hotkey`, `toggle_hotkey` is set to the same value. Saving from the app rewrites the file with all v2 fields.

## Dictation Modes

Every mode runs the same base pipeline — normalize newlines, collapse whitespace, strip fillers, apply vocabulary replacements longest-key first — and then formats the result:

- `voice_to_text` — capitalize the first letter and add terminal punctuation (`.`, `!`, `?`) when `ensure_punctuation` is on.
- `message` — like `voice_to_text`, but a single trailing period is removed (`!`, `?`, and `...` are kept).
- `code` — skips the automatic trailing period and preserves the transcript's original casing.
- `custom` — same output as `voice_to_text`.

The Python cleaner implements only the `code` rule (no trailing period; the first letter is still capitalized) — `message` and `custom` behave as `voice_to_text` there.

## Measured Performance (v1 Baseline)

> These figures were measured on the **v1** binaries (`663,040` bytes, before the WASAPI / WebView2 build) with a `4.195 s` speech WAV. They have **not been re-measured on the v2 binaries**. The Moonshine load / batch / streaming calls are unchanged in v2 (only `push_pcm_chunk` now returns partial transcripts), so the latency figures are a reasonable expectation — but the Rust memory figures describe the v1 tray, not the v2 app, which hosts two WebView2 controls. Re-run `--benchmark-wav` on the v2 build to refresh them.

- **Baseline Python (post-recording batch):**
  - Warm transcription: `349.50 ms` | Cold CLI WAV run: `995.32 ms`
  - Idle RSS: `15.74–41.83 MiB` | Peak RSS: `325.71 MiB`
- **Optimized Python (streaming + preload + zero-copy `f32`):**
  - Warm batch: `294.55 ms` | Live streaming post-stop (`finish_stream()`): **`2.21 ms`**
  - Model load: `405.16 ms` (runs asynchronously on startup) | Peak RSS: `323.79 MiB`
- **Native Rust Release, v1 (`localdictate.exe` / `localdictate-tray.exe`):**
  - Cold CLI `--check`: `178.07 ms` | Cold CLI WAV run: **`733.87 ms`**
  - Model load: **`352.66 ms`** (async preload on startup)
  - Warm batch: **`289.01 ms`** | Live streaming post-stop (`finish_stream()`): **`2.15 ms`**
  - Pre-load Idle RSS: **`6.36 MiB`** | Preloaded tray working set: `203.51 MiB` | Peak RSS: **`292.34 MiB`**

## Tests & Remaining Operator Verification

- **Python (`pytest tests -v`):** **`99 passed, 0 failed`**, including live WASAPI capture and the offline Moonshine WAV end-to-end checks. Set `LOCALDICTATE_TEST_WAV=path\to\16k_mono.wav` (or place `scratch\test_speech.wav`) to include the offline Moonshine WAV checks; the live microphone tests need a real input device and skip without one.
- **Rust (`cargo test --manifest-path rust\Cargo.toml`):** **`31 passed, 0 failed`** (30 unit + 1 single-instance integration test, 2026-12-09), plus `cargo clippy --all-targets -- -D warnings` at exit `0`. Covers WASAPI capture + resampling, the shortcut state machine (PTT hold/release, repeat suppression, cancel, change mode, shortcut capture), dictation modes, v1 → v2 config migration, history persistence, HUD payload logic, Win64 `INPUT` (`40` B), Moonshine C ABI struct sizes, hotkey/tray lifecycles, and offline Moonshine batch + streaming. Note: `cargo test` briefly opens the default microphone, and registers global hotkeys and a tray icon for its lifecycle tests.
- Full results, static asset checks, and known gaps: [TEST-AND-VERIFICATION-REPORT.md](internal/TEST-AND-VERIFICATION-REPORT.md).
- **Still needs a person:** automated tests and smoke runs do not exercise the HUD or Settings visually, physical key presses, or cross-window Ctrl+V paste. Run [ACCEPTANCE-CHECKLIST.md](ACCEPTANCE-CHECKLIST.md) before calling a release ready.

## Project Documentation

- [ACCEPTANCE-CHECKLIST.md](ACCEPTANCE-CHECKLIST.md): human end-to-end test, the release gate
- [PROJECT-STATUS.md](internal/PROJECT-STATUS.md): current status, what is and isn't verified, known gaps
- [TEST-AND-VERIFICATION-REPORT.md](internal/TEST-AND-VERIFICATION-REPORT.md): v2 results as of 2026-12-08 (historical)
- [LOCALDICTATE-DEVELOPMENT-PLAN.md](internal/LOCALDICTATE-DEVELOPMENT-PLAN.md), [TASK-DECOMPOSITION-REGISTER.md](internal/TASK-DECOMPOSITION-REGISTER.md), [ORCHESTRATION-STATE.json](internal/ORCHESTRATION-STATE.json): historical M1–M12 records
