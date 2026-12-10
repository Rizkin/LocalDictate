# LocalDictate handoff

## Checkout

- 2026-12-11, `feat/conversation-mode`. Overnight code HEAD `73060ad`. The scripts and this handoff follow in a separate commit. Use `git rev-parse --short HEAD` for the full checkout tip.
- Starting tip `7f17768` was already on origin, one commit beyond the requested review base `cea8fe0`.
- Preserve the pre-existing unstaged `localdictate.config.json` diff. SHA-256 `3bc9ea577e707aff269f0779a699d6728dfa0cd3da550204f4a168fdb9b2dfd7`.
- Keep local reports, `AGENTS.MD`, `CLAUDE.md`, `tests/`, `docs/handoff/CONSTRAINTS.md`, and the morning summary out of commits.

## Overnight changes

- `a3c0cbf` Settings Home and Models use active engine badges and current folder size. Incomplete automatic candidates cannot hide a usable legacy copy. The configured per-engine path and environment override remain authoritative.
- `6ddef9e` The no-activate HUD uses native picker hotkeys gated by the active session. Arrow keys, Enter, Escape and 1–5 drive the picker. Ctrl+K aliases the existing default Ctrl+Alt+K. Custom bindings keep their precedence.
- `66fdab0` Parakeet's 10 s cap cuts at the lowest-RMS point in the trailing 2 s and carries forward measured speech and silence. Final text collapses consecutive 2–12-word repeats.
- `73060ad` Capture recovers loopback callback outages after device changes or >15 s after audible audio, preserving Xrun evidence across a zero block. A gap covers reopen retries through resumed capture. The ASR worker alternates queues, records inbox drops, and warns when >15 s of non-silent loopback yields no new text.
- `scripts/move_models_to_d.ps1` copies and verifies models. Run `scripts/deploy_local.ps1` afterward to deploy the tested release and relaunch it.

## Checks and live acceptance

- `cargo test --offline --locked` from `rust`: 146 passed, 0 failed, 12 ignored. This includes 145 library tests and one single-instance integration test.
- `cargo build --offline --locked --release` passed with zero warnings. Keep `moonshine.dll` and `onnxruntime.dll` beside the two release executables.
- The 280.9 s dropout reported `others:degraded`, two recycles and no gaps. CPAL degradation and silent mic-first backend starvation or overflow are verified code paths. The original audio, callback and queue trace is insufficient to identify the precise trigger.
- M1–M3 are implemented. The prior five-cycle memory gate measured +2.0 MiB trough growth and 851 ms worst blackout. It was not rerun overnight.
- M4–M5 need a live run with wired headphones, mic and known playback beyond 280.9 s and across two recycles. M6 (optional AI copilot) and M7 (final packaging and acceptance) remain pending.
- Kaspersky can block live microphone opens after a rebuild. See `docs/KASPERSKY_MIC_FIX.md`. Leave the ignored live tests for an attended run.
