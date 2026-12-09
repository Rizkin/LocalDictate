# Test and Verification Report (LocalDictate v2)

> **Historical snapshot, 2026-12-08.** Written while v2 used a `WH_KEYBOARD_LL` hook, which turned out never to fire under Kaspersky and was replaced by `RegisterHotKey` (commit `ce414fd`). "Hook launched cleanly" below means it installed, not that it worked. Current status: [PROJECT-STATUS.md](PROJECT-STATUS.md).

## 1. Python Automated Test Suite (`.venv`)

- **Full live run (`pytest tests -v`):** **`99 passed, 0 failed in 4.63s`** (executed with `LOCALDICTATE_TEST_WAV=<test_speech.wav>`), covering unit tests, config/v2 migration (`test_v2_roundtrip_and_legacy_v1_load`), mode-aware text cleaning (`test_transcript_cleaner_modes`), Win64 `INPUT` (`sizeof == 40`), clipboard/paste round-trip, offline Moonshine batch + streaming WAV checks, live WASAPI mic capture (`test_windows_mic_recorder_live_capture_no_hang`), and named WASAPI capture (`test_windows_mic_recorder_wasapi_named_device_resample_live`).
- **Post-remediation non-mic regression (`pytest tests -v -k "not live_capture and not resample_live"`):** **`97 passed, 2 deselected, 0 failed in 4.57s`**.

## 2. Rust Automated Test Suite & Static Checks (`rust/`)

- **Full live run (`cargo test --manifest-path rust\Cargo.toml -- --nocapture`):** **`25 passed; 0 failed in 8.21s`**, including `wasapi_mic_capture_no_hang` (`8,960` bytes captured in `300 ms`, `stop()` `20.6 ms`), `LinearResampler` (`48 kHz` / `44.1 kHz -> 16 kHz`), `hotkey_hook` (`WH_KEYBOARD_LL` PTT, repeat suppression, cancel, change mode, shortcut capture), `history_roundtrip_delete_clear_and_atomic_save`, `history_caps_at_500_entries`, `validators_and_config_roundtrip`, `legacy_json_and_shortcut_validation`, `dictation_modes_and_clean_for_mode`, `gui` payload/config tests, Win64 `INPUT` (`40` B), Moonshine C ABI structs, and `offline_moonshine_batch_and_streaming_match`.
- **Post-remediation non-mic regression (`cargo test -- --skip wasapi_mic_capture_no_hang`):** **`24 passed; 0 failed; 1 filtered out in 2.15s`**.
- **Clippy lint check (`cargo clippy --manifest-path rust\Cargo.toml --all-targets -- -D warnings`):** **Exit `0`** (`0` warnings, `0` errors).
- **Release build with path remapping (`RUSTFLAGS="--remap-path-prefix=%USERPROFILE%=~ --remap-path-prefix=."`):** **`localdictate.exe` and `localdictate-tray.exe` (`2,125,824` bytes / `~2.03 MiB` each)** staged in `dist-rust\`. Byte scan verified **`0` personal username or local workspace path matches** inside either executable.

## 3. Syntax, Packaging, Dependency & Offline Asset Hygiene

- **`py_compile`:** All **`27 / 27`** Python `.py` files under `localdictate/` and `tests/` compiled with exit `0`.
- **`pip check`:** `No broken requirements found.` (exit `0`).
- **Offline WebView2 assets (`rust/assets/hud.html` `42,438` B, `rust/assets/settings.html` `98,907` B):** Verified via Node static check — **`0` external `http(s)://` URLs**, **`0` `innerHTML` assignments**, **`0` personal paths**, and all `<script>` blocks pass `new Function(...)` syntax validation cleanly.
- **Repository privacy scan:** `rg` scan across all tracked/candidate source, HTML, config, and documentation files returned **`0` personal local path or username matches**.

## 4. Offline Moonshine v2 Small Streaming (`arch 4`, CPU) Benchmarks (v1 Baseline)

Model cache path:
`%LOCALAPPDATA%\moonshine_voice\moonshine_voice\Cache\download.moonshine.ai\model\small-streaming-en\quantized_26_11_02` (`142,465,862` bytes / `135.87 MiB`).

- **Baseline Python Engine (`docs/moonshine-metrics.json`, `4.195 s` speech fixture):**
  - Cold init: `342.12 ms` | First transcribe: `381.21 ms` | Warm transcribe: `338.42 ms`
  - Idle RSS: `33.14 MiB` | Peak RSS: `327.88 MiB`
- **Optimized Python (zero-copy `f32` + streaming):**
  - Load: `405.16 ms` | Warm batch: `294.55 ms` | Stream `finish_stream()`: **`2.21 ms`** | Idle RSS: `28.22 MiB` | Peak RSS: `323.79 MiB`
- **Native Rust Release (v1 measurement, pre-WebView2):**
  - Cold CLI `--check`: `178.07 ms` | Cold CLI `--transcribe-wav`: **`733.87 ms`**
  - Load: **`352.66 ms`** | Warm batch: **`289.01 ms`** | Stream `finish_stream()`: **`2.15 ms`** | Pre-load Idle RSS: **`6.36 MiB`** | Peak RSS: **`292.34 MiB`**

## 5. Live CLI & GUI Tray Smoke Verification (`dist-rust\`)

- **`localdictate.exe --config localdictate.config.json --check`:** `{"config_error": null, "config_valid": true, "devices_error": null, "input_devices": 3, "model_ready": true, "ok": true, "state": "IDLE"}` (exit `0`).
- **`localdictate.exe --list-devices`:** Enumerated `3` WASAPI input endpoints (`Microphone Array (Realtek(R) Audio)`, `Microphone (USB 2.0 Camera)`, `Microphone (2- JBL FREE WFH Wireless)`) (exit `0`).
- **`localdictate.exe --test-mic-ms 400`:** `{"ok": true, "bytes": 12480, "frames": 6240, "duration_seconds": 0.39, "levels_count": 64, "max_level": 0.0467}` (exit `0`).
- **`localdictate.exe --transcribe-wav <test_speech.wav>`:** `"Hello local dictate testing offline speech recognition."` (exit `0`).
- **`localdictate-tray.exe --config localdictate.config.json --run --smoke-exit-ms 2500`:** Launched WebView2 HUD/Settings + tray + `WH_KEYBOARD_LL` hook cleanly and exited with code **`0`**.

## 6. Independent Audit History & Wave 3 Remediation

- **Wave 3 (`thr_sawri37jw3`, M11, archived):** Identified 2 Win64 `ctypes` ABI blockers and 7 minor findings; all resolved.
- **Wave 3b (`thr_gifass4uc5`, M11, archived):** Returned **PASS** (`0` blockers, `0` major, `0` minor).
- **Wave 3 M12 (`thr_f6f5i5xejt`, `claude-code / claude-sonnet-5-5`, archived):** Returned **VERDICT: PASS** (`97` Python non-mic tests passed, `24` Rust non-mic tests passed, `0` Clippy warnings). Its 2 major + UI findings (plus ZCode's shortcut reset check) were subsequently fixed and verified:
  1. **Settings close mic leak:** `rust/src/gui.rs` now stops `mic_monitor`, zeroes `mic_rms_bits` / `mic_bins`, and cancels shortcut capture on `CloseRequested`.
  2. **Stale UI shortcut reset defaults:** `rust/assets/settings.html` `SHORTCUT_ROWS` and fallback config now match `config.rs` (`push_to_talk_hotkey: "ctrl+space"`, `toggle_hotkey: "ctrl+shift+space"`).
  3. **Panic path strings in `.exe` binaries:** Rebuilt with `--remap-path-prefix` (`0` personal username or workspace paths in `dist-rust\*.exe`).

## 7. Scope Limitations / Remaining Operator Actions

Interactive visual inspection of the floating HUD waveforms/Mode Switcher, Settings UI click-through, physical Push-to-Talk key hold/release, and cross-window `SendInput` Ctrl+V paste into an external editor require an unlocked desktop session and live human speech.
