# LocalDictate Development Plan

> **Plan reconstruction note:** The referenced 40+ task plan was not present initially; this plan was reconstructed from the authoritative handover (`R08/LOCALDICTATE-PRODUCTION-HANDOVER.md`), operational runbook (`R08/LOCAL-CODER-OPERATIONAL-RUNBOOK.md`), and approved project directive.

## Collaboration Architecture

- **Primary Architect & Integrator:** Gemini (`acp-antigravity`)
- **Subordinate Implementation Worker:** Local Coder (`qwen2.5-coder:0.5b`, Q4_K_M, `num_ctx=2048`, `temperature=0`, WSL Bubblewrap verification)
- **Admission Policy:** Project-scoped `supervised-experimental-0.10` (`profile='SUPERVISED'`, workspace containing `localdictate`, `complexity='low'`, `wilson_lower >= 0.10`); global production policy (`0.50`) remains untouched.
- **Fallback Rule:** Max 1 contract revision round per failed task; if still failing or declined, Gemini implements and records `primary_fallback`.

## Milestones

1. **M1 — Repository setup & foundational contracts (COMPLETED):** Package layout, docs, canonical DB check, `supervised-experimental-0.10` policy and `scheduling.probe(lightweight=True)` RAM fix.
2. **M2 — Configuration & validation (COMPLETED):** `DictateConfig`, validators (`sample_rate`, `channels`, `sample_width`, `positive_seconds`), JSON `load_config` / `save_config` round-trip (`localdictate/config.py`).
3. **M3 — Audio capture & buffer management (COMPLETED):** `bytes_per_frame`, `frame_count`, `buffer_duration`, `exceeds_byte_limit`, `max_buffer_bytes`, `is_valid_device`, and Win32 `winmm` microphone capture + device listing (`localdictate/audio/`).
4. **M4 — Offline transcription (COMPLETED):** `MoonshineTranscriber` (`moonshine-voice==0.1.6`, `ModelArch.SMALL_STREAMING = 4`, CPU ONNX Runtime, `135.87 MiB`), `pcm16_to_float32`, missing-model & sample-rate validation (`localdictate/transcription/engine.py`).
5. **M5 — Text processing & custom vocabulary (COMPLETED):** `normalize_newlines`, `collapse_spaces`, `ensure_terminal_punctuation`, `capitalize_first`, `is_filler_token`, `strip_fillers`, `apply_vocab_entry`, `sort_vocab_keys`, and `TranscriptCleaner` (`localdictate/text/`).
6. **M6 — Clipboard & paste functionality (COMPLETED):** Clipboard read/write/restore via `pyperclip` + Win64 `SendInput` Ctrl+V (`localdictate/platform/clipboard.py`).
7. **M7 — Hotkey & system tray integration (COMPLETED):** 64-bit Win32 `RegisterHotKey` listener and `Shell_NotifyIconW` tray icon (`localdictate/platform/hotkey.py`, `localdictate/platform/tray.py`).
8. **M8 — Application lifecycle & CLI (COMPLETED):** Thread-safe finite state machine (`localdictate/state.py`), `LocalDictateApp`, CLI flags, and `last_audio_stats` (`localdictate/app.py`, `localdictate/__main__.py`).
9. **M9 — Performance & resource optimization (COMPLETED):** Offline CPU latency verified, zero PyTorch/Transformers/Whisper bloat, `scheduling.py` lightweight probe fixed (`0.023 GiB` vs `0.683 GiB`).
10. **M10 — End-to-end verification, audit remediation & packaging (COMPLETED):** Wave 3 (`thr_sawri37jw3`) blockers & minor findings remediated, Wave 3b (`thr_gifass4uc5`) independent re-audit **PASS**, consolidation packet `lp-20261207T162804-4f595b2d` exported.
11. **M11 — UX launcher, Python latency optimization & native Rust rewrite (COMPLETED):**
    - Added `"."` / `"period"` / `"dot"` (`VK_OEM_PERIOD = 0xBE`) hotkey support, `localdictate.config.json`, `localdictate-tray` GUI script, and Windows Desktop shortcut.
    - Implemented live Moonshine streaming (`2.21 ms` post-stop), background model preload, zero-copy `float32` pointers, `50 ms` `winmm` chunks, and non-blocking clipboard restoration in Python (`71 passed, 1 skipped`).
    - Implemented complete native Rust crate (`rust/`) + standalone LTO binaries (`localdictate.exe`, windowless `localdictate-tray.exe`, `663,040` bytes each) staged in `dist-rust\` (`9 passed` `cargo test`, `2.15 ms` post-stop stream finish, `6.36 MiB` idle RSS, `292.34 MiB` peak RSS).
12. **M12 — LocalDictate v2 (Superwhisper-Inspired Edition) (COMPLETED):**
    - **WASAPI Audio Engine & Resilient Fallback:** Implemented `cpal 0.18` WASAPI capture in `rust/src/audio.rs` (`2.5 s` bounded per-candidate startup timeout + hardware fallback when System Default `""`/`0` stalls, `LinearResampler` `48/44.1 kHz -> 16 kHz` mono PCM16, 64-bin levels, `MicLevelMonitor`) and `sounddevice` WASAPI-first capture in `localdictate/audio/capture.py` (worker COM MTA `CoInitializeEx`, bounded `2.5 s` timeout + candidate fallback).
    - **Global Low-Level Hook:** Added `rust/src/hotkey_hook.rs` (`WH_KEYBOARD_LL`, ignores `LLKHF_INJECTED`, true Push-to-Talk hold/release with repeat suppression, Toggle `ctrl+shift+space`/`.`, `Esc` Cancel while recording, `ctrl+alt+k` Mode Switcher toggle, interactive shortcut capture).
    - **v2 Modes & Schema:** Extended `rust/src/text.rs`, `localdictate/text/cleaner.py`, `rust/src/config.rs`, and `localdictate/config.py` with 4 modes (`voice_to_text`, `message`, `code`, `custom`) and v2 shortcut/UI/device fields backward-compatible with v1 `hotkey`.
    - **Superwhisper WebView2 Desktop UI & History:** Built `rust/src/gui.rs` (`tao 0.38` + `wry 0.58`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, `SW_SHOWNOACTIVATE`, minimize-to-tray on close), `rust/assets/hud.html` (Classic 60-bar waveform + control dock, Live Preview, 4-row Mode Switcher, Mini pill, Processing, Error), `rust/assets/settings.html` (7-tab desktop center: Home, Modes, Vocabulary, Configuration, Sound, Models Library, History), and `rust/src/history.rs` (`%LOCALAPPDATA%\LocalDictate\history.json`, atomic save, 500-entry cap).
    - **Multi-Provider Parallel Offload & Verification:**
      - Wave 1 Antigravity (`gemini-pro-orchestrator-argon`): `thr_edt3wy26pm` (Python WASAPI + v2 schema), `thr_j6kczcgfzi` (HTML WebView2 HUD + Settings assets), `thr_mhg8na2a6w` (Rust WASAPI `cpal`, `WH_KEYBOARD_LL`, modes, history).
      - Wave 2 Main Orchestrator: `rust/src/gui.rs`, `rust/src/app.rs`, `rust/src/platform.rs`, bounded fallback + COM MTA fixes, and release staging in `dist-rust/` (`localdictate.exe` & `localdictate-tray.exe` at `2,125,824` bytes each).
      - Wave 3 Multi-Provider Finalization: `thr_uh9mverwkd` (`acp-zcode` / `GLM-5.3-Flash` — user/status/verification docs), `thr_f6f5i5xejt` (`claude-code` / `claude-sonnet-5-5` — read-only Wave 3 audit), and `acp-antigravity` / `gemini-4-hydrogen` (M12 plan/register/state docs).
      - Verified: Python `pytest` (`99 passed, 0 failed` in `4.63 s`, `pip check` clean, `27/27` `py_compile` clean), Rust `cargo test` (`25 passed; 0 failed` in `8.21 s`, `cargo clippy --all-targets -- -D warnings` exit `0`), and `dist-rust/` live CLI/GUI smoke tests (`--check` `ok: true`, `input_devices: 3`, `model_ready: true`; `--list-devices`; `--test-mic-ms 400` `12,480` B, `6,240` frames, `0.39 s`, `ok: true`; `--transcribe-wav`; `--smoke-exit-ms 2500` exit `0`).
