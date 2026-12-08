# LocalDictate Project Status

- **Last updated:** 2026-12-08
- **Current Phase:** M12 — LocalDictate v2 (Superwhisper-inspired Edition); follows M11, Python optimization & native Rust rewrite
- **Status:** **READY FOR OPERATOR ACCEPTANCE** — all automated suites and staged-binary smoke checks pass; the interactive checks under "Remaining Operator Actions" still need a person at an unlocked desktop.
- **Active Blockers:** None.
- **Source control:** the v2 change set was uncommitted when this status was written — `rust/assets/`, `rust/src/gui.rs`, `rust/src/history.rs`, and `rust/src/hotkey_hook.rs` are untracked. Commit before publishing or building on another machine.
- **How v2 was built:** multi-provider parallel offload — Antigravity Wave 1 (Python WASAPI + v2 schema, WebView2 HUD + Settings assets, Rust WASAPI / hook / modes / history), Main Orchestrator Wave 2 (`rust/src/gui.rs`, `rust/src/app.rs`, `rust/src/platform.rs`, bounded fallback + COM MTA fixes, `dist-rust\` staging), Wave 3 finalization (docs + read-only audit). The work is registered as the 10 `LD-V2-*` tasks in `TASK-DECOMPOSITION-REGISTER.md`.

## v2 Capability Map

| Area | Native Rust (`rust/`) | Python (`localdictate/`) |
|---|---|---|
| Microphone capture | WASAPI via `cpal 0.18`; `2.5 s` per-endpoint startup timeout with automatic fallback on System Default; stateful `LinearResampler` (`48 kHz` / `44.1 kHz` → `16 kHz`); 64-bin level ring; `MicLevelMonitor` | WASAPI-first `sounddevice`; same `2.5 s` timeout and fallback; COM MTA worker thread; per-block resampling |
| Dictation shortcuts | `WH_KEYBOARD_LL` hook: push-to-talk, toggle, cancel, change mode, interactive capture | Single `hotkey` via `RegisterHotKey` |
| Dictation modes | `voice_to_text`, `message`, `code`, `custom` (`clean_for_mode`) | `code` skips the trailing period; the other three behave as `voice_to_text` |
| Config | v1-compatible v2 schema; live updates saved from Settings | Same schema and validators |
| UI | Floating HUD (Classic / Mini / Mode Switcher), 7-tab Settings & Control Center, tray | Tray icon + tooltip |
| History | `%LOCALAPPDATA%\LocalDictate\history.json` (500 entries) | Not implemented |
| Extra CLI flags | `--test-mic-ms`, `--benchmark-wav`, `--smoke-exit-ms` | Not implemented |
| Automated tests | `25` | `99` |

## Verification Snapshot

- **Python:** `pytest tests -v` → **`99 passed, 0 failed`** (`4.63s`), including live WASAPI capture and the offline Moonshine WAV end-to-end checks.
- **Rust:** `cargo test --manifest-path rust\Cargo.toml -- --nocapture` → **`25 passed, 0 failed`** (`8.21s`); `cargo clippy --all-targets -- -D warnings` → exit `0`.
- **Hygiene:** `pip check` clean; `27/27` Python files pass `py_compile`.
- **Staged binaries:** `dist-rust\localdictate.exe` and `dist-rust\localdictate-tray.exe` at `2,125,824` bytes each (`~2.03 MiB`), alongside `localdictate.ico`, `moonshine.dll`, and `onnxruntime.dll`.
- **Live smoke (`dist-rust\`):** `--check` → `"ok": true`, `3` input devices, model ready · `--list-devices` → `3` WASAPI inputs · `--test-mic-ms 400` → `12,480` bytes / `6,240` frames / `0.39 s`, `"ok": true` · `--transcribe-wav` → exact transcript · `localdictate-tray.exe --run --smoke-exit-ms 2500` → exit `0`.
- **Details:** [TEST-AND-VERIFICATION-REPORT.md](TEST-AND-VERIFICATION-REPORT.md).

## Weighted Readiness

`ORCHESTRATION-STATE.json` records **`99.0%`** for M12 (M11: `97.0%`; threshold `95%`). The state file carries only the headline figure, so the table below does not recompute it — it lists the evidence behind each criterion and what is still open.

| Criterion | Weight | Evidence | Still open |
|---|---|---|---|
| Architecture & Modularity | `15%` | Modular Python package + zero-Python native Rust crate sharing the v1-compatible `localdictate.config.json` schema. v2 splits the native app into `gui.rs` (windows + event loop), `hotkey_hook.rs` (input state machine), and `history.rs` (persistence). | — |
| Core Functionality & Offline Speech | `25%` | Offline Moonshine Small Streaming (`arch=4`) CPU batch & live streaming in both Python & Rust; WASAPI capture verified live (`--test-mic-ms 400` → `0.39 s` of PCM; Python live-capture tests). | End-to-end human-voice dictation through a real microphone into a target app. |
| Automated Verification & QA | `20%` | Python `99 passed, 0 failed`; Rust `25 passed; 0 failed`; `clippy -D warnings` exit `0`; `pip check` clean; `py_compile` `27/27`. | — |
| Supervised Delegation & Learning Hygiene | `20%` | M11 record: `19/19` eligible Python tasks delegated, `50` DB rows reconciled, `9` patches integrated unchanged, `246` `local-coder` tests passing. v2 used multi-provider threads (`LD-V2-*`), leaving M1–M11 ledger rows separate. | — |
| Windows Platform Integration | `10%` | Native Win64 `SendInput` (`40` B `INPUT`), `WH_KEYBOARD_LL` hook, WASAPI capture, `Shell_NotifyIconW` tray, WebView2 HUD + Settings — all exercised by automated tests or smoke runs. | Physical key presses, HUD rendering, cross-window Ctrl+V into a focused editor. |
| Documentation & Packaging | `10%` | README, this status, and the verification report cover v2; M12 plan / register / state entries are in place; binaries, icon, and DLLs staged in `dist-rust\`. | v2 sources uncommitted. |
| **Total (recorded)** | **`100%`** | **`99.0%`** per `ORCHESTRATION-STATE.json` | |

## Remaining Operator Actions

1. **End-to-end dictation.** On an unlocked desktop run `.\dist-rust\localdictate-tray.exe --config localdictate.config.json --run`. With the bundled config (`"hotkey": "."`, migrated to the toggle shortcut) press `.`, speak, press `.` again, and confirm the Classic HUD appears bottom-center without stealing focus and the transcript is pasted into the focused editor. Repeat holding `ctrl+space` (push-to-talk), and press `esc` mid-recording to confirm cancel.
2. **Modes.** Press `ctrl+alt+k`, select `code`, dictate a phrase ending in a period, and confirm the pasted text has no trailing period. While there, confirm whether the Mode Switcher's in-page keys (↑/↓, Enter, Esc, `1`–`4`) reach the HUD at all — the window is created with `WS_EX_NOACTIVATE`, so this is unverified.
3. **Settings & tray.** Left-click the tray icon (or right-click → **Open LocalDictate**) and walk the 7 tabs: Sound → **Start Mic Test** (meter moves), Home → **Hold or Click to Test Dictation**, Configuration → record a shortcut, History → entries appear. Close the window and confirm the app stays in the tray; right-click → **Exit**.
4. **HUD styles.** Switch the recording window style to **Mini** and **None** and confirm the HUD shrinks / hides as expected.
5. **Commit v2.** The v2 sources are untracked or modified in the working tree (see Source control above).

## Known Gaps & Open Issues

- **No interactive visual verification yet.** Automated tests and `--smoke-exit-ms 2500` do not exercise live desktop HUD painting, interactive shortcut capture, or cross-window Ctrl+V paste into an external editor.
- **Resolved Wave 3 audit findings (`thr_f6f5i5xejt`):**
  - *Settings close mic test leak:* `gui.rs` now stops `mic_monitor`, zeroes RMS bins, and cancels any active shortcut capture when `CloseRequested` hides the Settings window.
  - *Stale UI reset defaults:* `rust/assets/settings.html` `SHORTCUT_ROWS` and fallback config now match `config.rs` (`push_to_talk_hotkey: "ctrl+space"`, `toggle_hotkey: "ctrl+shift+space"`).
  - *Panic path strings in `.exe` binaries:* Release builds use `RUSTFLAGS="--remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=D:\Projects\LocalDictate=."` so local user profile paths do not appear in compiled binaries.
- **Mode cleaning is not identical across implementations.** Rust `code` keeps the transcript's casing (`"um getUserById."` → `"getUserById"`) and `message` strips a trailing period (`"um hey there."` → `"Hey there"`). Python `code` capitalizes the first letter (`"um print hello world"` → `"Print hello world"`) and Python `message` still ends with punctuation (`"uh see you soon"` → `"See you soon."`).
- **Shortcut token sets differ.** The native `parse_shortcut` accepts navigation and punctuation keys (`delete`, `,`, `[`, …) and the `menu` / `meta` aliases; the Python validator accepts only `space`, `enter`, `tab`, `esc`, `f1`–`f12`, `.`/`period`/`dot`, `a`–`z`, `0`–`9`. A shortcut using the wider set loads in the native app but fails Python validation.
- **Python app lacks the v2 UI.** No HUD, Settings window, history, or push-to-talk / cancel / change-mode shortcuts.
- **v1 benchmarks not re-measured.** The latency and RSS figures in the README and verification report were taken on the v1 binaries.
- **Icon is not reproducible from the repo.** The only copy of `localdictate.ico` is in the git-ignored `dist-rust\` folder; without it the app falls back to the generic Windows icon.

## Records & History

- `LOCALDICTATE-DEVELOPMENT-PLAN.md` — milestones M1–M12 (M12 = v2).
- `TASK-DECOMPOSITION-REGISTER.md` — M1–M11 tasks plus the 10 `LD-V2-*` M12 tasks.
- `ORCHESTRATION-STATE.json` — current phase, readiness, provider waves, and audits.
- `DELEGATION-LEDGER.csv` — M1–M11 local-coder delegation only (19 task IDs, 50 attempt rows); no M12 rows.
- `LOCAL-CODER-LEARNING-LOG.md` — `PL-1`..`PL-3` remain **Proposed** until `H-16` CLI/gateway wiring connects the `learn_review.py` functions.
- `CAPABILITY-EVOLUTION.md` — capability profile of the M11 worker model.
- `moonshine-metrics.json` — v1 baseline benchmark figures.
- Admission policy: project-scoped `supervised-experimental-0.10` (global `0.50` untouched), as recorded in the plan and state files.
- Independent audits: Wave 3 (thr_sawri37jw3) findings all resolved; Wave 3b (thr_gifass4uc5) returned **PASS**; Wave 3 M12 read-only audit (`thr_f6f5i5xejt`) returned **VERDICT: PASS**, and all 3 reported findings (Settings close mic leak, stale UI shortcut reset defaults, and panic path remapping) have been fixed and verified.
