# LocalDictate Project Status

- **Last updated:** 2026-12-09
- **Release:** v2.0.0 (native Rust app, one-click installer on GitHub Releases).
- **Status:** **ACCEPTED** (v2.0.0, 2026-12-09). The operator ran every item in [ACCEPTANCE-CHECKLIST.md](../ACCEPTANCE-CHECKLIST.md) on the installed release and all passed. This includes Mode Switcher keyboard input and paste into three apps.
- **Superseded:** the `99.0%` weighted readiness in `ORCHESTRATION-STATE.json` and the earlier "READY FOR OPERATOR ACCEPTANCE" status. They were self-scored and were set while the `WH_KEYBOARD_LL` hook was dead on the real machine.

## What is verified (2026-12-09, commit 5f3d56f and later)

- **Rust tests:** `cargo test --manifest-path rust/Cargo.toml` → `31 passed, 0 failed` (30 unit + 1 single-instance integration). `cargo clippy --all-targets -- -D warnings` clean.
- **Installer:** `LocalDictate-Setup.exe` installs per-user to `%LOCALAPPDATA%\Programs\LocalDictate`, creates the Start Menu shortcut, and the installed `localdictate-tray.exe --check` returns `"ok": true` with `"model_ready": true`.
- **Bundled model:** with `LOCALAPPDATA` and `USERPROFILE` pointed at an empty folder, the installed copy transcribed `beckett.wav` correctly, so it uses the model shipped in the installer.
- **UI:** HUD (9 states) and Settings (7 tabs at 1020x648 and 840x528) checked from headless-Chrome screenshots. Animations not checked.
- **Human acceptance:** full checklist passed on 2026-12-09 (see sign-off log in the checklist).

## Not verified

- Install on a clean Windows PC or VM (only tested on the development machine).
- Antivirus on other machines. Kaspersky was running during acceptance and did not block the installed app, but this machine may still have old dev exclusions.
- v2 latency and memory. The figures in `DEVELOPER.md` and `moonshine-metrics.json` are v1 (pre-WebView2).
- Paste into elevated (admin) windows and over RDP.

## Known gaps

- **Python app (`localdictate/`) has drifted.** No v2 UI, different mode cleaning and shortcut grammar. Decision pending: freeze or delete.
- **No CI.** The installer builds only on the development machine (`scripts/build_installer.ps1`), which pulls the DLLs from `dist-rust\` or `.venv` and the model from the local Moonshine cache.
- **No real-OS test for hotkeys or paste.** Hotkey tests drive the state machine with synthetic events.
- **Push-to-talk release is polled every 15 ms** (`PTT_POLL_MS`) because `RegisterHotKey` has no key-up event. Known debt.
- **Clipboard race:** dictated text sits on the clipboard briefly before the original contents are restored. Not assessed.
- **Not code-signed:** users see the SmartScreen warning on first run.

## Records

- `LOCALDICTATE-DEVELOPMENT-PLAN.md`, `TASK-DECOMPOSITION-REGISTER.md`, `ORCHESTRATION-STATE.json`: historical M1–M12 records. They still describe the removed `WH_KEYBOARD_LL` hook as built at the time; the current design is `RegisterHotKey` (commit `ce414fd`).
- `TEST-AND-VERIFICATION-REPORT.md`: v2 results as of 2026-12-08 (25 Rust tests, hook era).
- `moonshine-metrics.json`: v1 benchmark figures.
- The local-coder delegation experiment records (ledger, learning log, capability evolution, learning-DB snapshots) were moved out of this repo on 2026-12-09. They remain in git history before that date.
