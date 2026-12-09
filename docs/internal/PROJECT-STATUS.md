# LocalDictate Project Status

- **Last updated:** 2026-12-09
- **Project:** **CLOSED** on 2026-12-09 by the operator. No active work. Reopen by updating this line.
- **Release:** v2.0.2 (latest). v2.0.1 fixed v2.0.0 idling at about 40% CPU and upgrades leaving the old copy running; v2.0.2 embeds the app icon so the taskbar and Start Menu show it. Built and published by CI with a clean-runner install check.
- **Status:** **ACCEPTED** (v2.0.0, 2026-12-09). The operator ran every item in [ACCEPTANCE-CHECKLIST.md](../ACCEPTANCE-CHECKLIST.md) on the installed release and all passed. This includes Mode Switcher keyboard input and paste into three apps.
- **Superseded:** the `99.0%` weighted readiness in `ORCHESTRATION-STATE.json` and the earlier "READY FOR OPERATOR ACCEPTANCE" status. They were self-scored and were set while the `WH_KEYBOARD_LL` hook was dead on the real machine.

## What is verified (2026-12-09, commit 5f3d56f and later)

- **Rust tests:** `cargo test --manifest-path rust/Cargo.toml` → `31 passed, 0 failed` (30 unit + 1 single-instance integration). `cargo clippy --all-targets -- -D warnings` clean.
- **Installer:** `LocalDictate-Setup.exe` installs per-user to `%LOCALAPPDATA%\Programs\LocalDictate`, creates the Start Menu shortcut, and the installed `localdictate-tray.exe --check` returns `"ok": true` with `"model_ready": true`.
- **Bundled model:** with `LOCALAPPDATA` and `USERPROFILE` pointed at an empty folder, the installed copy transcribed `beckett.wav` correctly, so it uses the model shipped in the installer.
- **UI:** HUD (9 states) and Settings (7 tabs at 1020x648 and 840x528) checked from headless-Chrome screenshots. Animations not checked.
- **Human acceptance:** full checklist passed on 2026-12-09 (see sign-off log in the checklist).

## Not verified

- Install on a physical clean PC. CI installs on a fresh GitHub Windows runner and transcribes with the bundled model on every push and release (passing for v2.0.2).
- Antivirus on other machines. Kaspersky was running during acceptance and did not block the installed app, but this machine may still have old dev exclusions.
- Paste into elevated (admin) windows and over RDP.

## Known gaps

- **Real-OS tests are manual.** `rust/tests/os_boundary.rs` presses a real hotkey and pastes into a real window, but it needs an unlocked desktop, so it is `#[ignore]` and not in CI.
- **Push-to-talk release is polled every 15 ms** (`PTT_POLL_MS`) because `RegisterHotKey` has no key-up event. Known debt.
- **Clipboard race:** dictated text sits on the clipboard briefly before the original contents are restored. Not assessed.
- **Not code-signed:** users see the SmartScreen warning on first run.

## Resolved on 2026-12-09

- Python implementation deleted (single supported app).
- CI added (`.github/workflows/build.yml`): lint, tests, installer build, clean-runner install and transcription, release on tag.
- v2 benchmarks measured (`docs/benchmarks/v2.0.1.json`). This exposed the hidden-WebView2 CPU bug, fixed in v2.0.1.
- Real-OS hotkey and paste test added.

## Records

- `LOCALDICTATE-DEVELOPMENT-PLAN.md`, `TASK-DECOMPOSITION-REGISTER.md`, `ORCHESTRATION-STATE.json`: historical M1–M12 records. They still describe the removed `WH_KEYBOARD_LL` hook as built at the time; the current design is `RegisterHotKey` (commit `ce414fd`).
- `TEST-AND-VERIFICATION-REPORT.md`: v2 results as of 2026-12-08 (25 Rust tests, hook era).
- `moonshine-metrics.json`: v1 benchmark figures (superseded by `docs/benchmarks/`).
- The local-coder delegation experiment records (ledger, learning log, capability evolution, learning-DB snapshots) were moved out of this repo on 2026-12-09. They remain in git history before that date.
