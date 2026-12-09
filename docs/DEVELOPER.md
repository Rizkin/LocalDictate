# LocalDictate: developer guide

Offline Windows dictation. A native Rust app (`rust/`) records from the microphone, transcribes with [Moonshine](https://github.com/moonshine-ai/moonshine) small-streaming English (`model_arch = 4`) on the CPU, and pastes the text into the focused app. The UI is two WebView2 pages: a floating HUD and a Settings window.

A Python implementation existed until v2.0.1. It was removed because it had drifted from the Rust app (no v2 UI, different mode rules and shortcut grammar). It is in git history before commit `v2.0.1`.

## Layout

```text
rust/
  Cargo.toml           cpal 0.18 (WASAPI), tao 0.38 + wry 0.58 (WebView2), windows-sys 0.59
  assets/              hud.html, settings.html, localdictate.ico, fonts/ (embedded in the exe)
  src/
    app.rs             CLI, streaming worker, live config, history, benchmark
    audio.rs           WASAPI capture with per-device 2.5 s timeout and fallback, resampler, level meter
    config.rs          localdictate.config.json schema (v1 files still load)
    gui.rs             event loop, HUD and Settings windows, tray, shortcut routing
    history.rs         %LOCALAPPDATA%\LocalDictate\history.json (500 entries, atomic writes)
    hotkey_hook.rs     RegisterHotKey shortcuts, push-to-talk release polling
    instance.rs        single instance per session (second launch opens Settings)
    moonshine.rs       C ABI bindings and loader for moonshine.dll
    platform.rs        clipboard, SendInput Ctrl+V, tray icon
    text.rs            dictation modes and transcript cleaning
    bin/               localdictate (console CLI) and localdictate-tray (windowless app)
  tests/               single_instance.rs, os_boundary.rs (real hotkey + paste)
installer/             LocalDictate.iss (Inno Setup)
scripts/               build_installer.ps1, preview_ui.py (render UI to PNG), make_icon.py
.github/workflows/     build.yml (CI and releases)
docs/                  this guide, ACCEPTANCE-CHECKLIST.md, design/ brief, internal/ status and history
```

## Set up

You need Windows 10/11 x64, Rust (`x86_64-pc-windows-msvc`), Visual Studio Build Tools, and Python 3.11+. Python is only used to download Moonshine's DLLs and model.

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install moonshine-voice==0.1.6
.\.venv\Scripts\python.exe -m moonshine_voice.download --stt --language en --model-arch 4
```

This puts `moonshine.dll` and `onnxruntime.dll` in `.venv\Lib\site-packages\moonshine_voice\`, and the model (136 MB) in `%LOCALAPPDATA%\moonshine_voice\moonshine_voice\Cache\download.moonshine.ai\model\small-streaming-en\quantized_26_11_02`.

## Build, test, run

```powershell
cargo clippy --all-targets --manifest-path rust\Cargo.toml -- -D warnings
cargo test --manifest-path rust\Cargo.toml
cargo build --release --manifest-path rust\Cargo.toml
```

To run from a build folder, copy `localdictate.exe`, `localdictate-tray.exe`, `moonshine.dll` and `onnxruntime.dll` into `dist-rust\` (git-ignored), then run `.\dist-rust\localdictate-tray.exe`.

- **Tests:** 30 unit tests and 1 single-instance integration test. `cargo test` briefly opens the default microphone and registers hotkeys and a tray icon. `wasapi_mic_capture_no_hang` fails if another process holds the mic.
- **Real-OS tests:** `cargo test --manifest-path rust\Cargo.toml --test os_boundary -- --ignored --test-threads=1`. These press a real global hotkey with `SendInput` and paste into a real `EDIT` window. They need an unlocked desktop, so they are `#[ignore]` and not run in CI.
- **Human gate:** run [ACCEPTANCE-CHECKLIST.md](ACCEPTANCE-CHECKLIST.md) before calling a release ready.

### CLI

```powershell
.\dist-rust\localdictate.exe --check                    # config, devices, model readiness (JSON)
.\dist-rust\localdictate.exe --list-devices
.\dist-rust\localdictate.exe --test-mic-ms 400          # capture stats, no transcription
.\dist-rust\localdictate.exe --transcribe-wav x.wav     # 16 kHz mono PCM16; add --paste to paste
.\dist-rust\localdictate.exe --benchmark-wav x.wav      # load, batch, stream-finish, RSS
.\dist-rust\localdictate.exe --write-default-config x.json
.\dist-rust\localdictate-tray.exe --run --smoke-exit-ms 2500
```

Debugging: set `LOCALDICTATE_DEBUG_LOG=C:\path\to\log.txt` to log shortcut registration and key events. `LOCALDICTATE_MOONSHINE_DLL` and `LOCALDICTATE_MOONSHINE_MODEL_DIR` override where the DLL and model are loaded from. `LOCALDICTATE_INSTANCE_NAME` lets a second copy run beside an installed one (pair it with a config that uses different shortcuts).

## Where things are looked up

- **Config:** `--config` path, else `localdictate.config.json` next to the exe, its parent folder, the current folder, then `%LOCALAPPDATA%\LocalDictate\`. Settings saves to the file it loaded, or to `%LOCALAPPDATA%\LocalDictate\` if none.
- **Model:** `model_path` in config, `LOCALDICTATE_MOONSHINE_MODEL_DIR`, `models\small-streaming-en` next to the exe (installer layout), the Moonshine Python cache, then `%USERPROFILE%\.localdictate\models\moonshine-small-streaming`.
- **DLLs:** `LOCALDICTATE_MOONSHINE_DLL`, next to the exe, then any ancestor `.venv`.
- **WebView2 data:** `%LOCALAPPDATA%\LocalDictate\webview2`.

## Design notes

- **Shortcuts use `RegisterHotKey`.** v2 first used a `WH_KEYBOARD_LL` hook. On machines with keylogger protection (Kaspersky here) it installed but was never called. `RegisterHotKey` is the sanctioned API. Push-to-talk release has no key-up event, so it is polled every 15 ms (`PTT_POLL_MS`). This polling is known debt.
- **HUD never takes focus:** `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, shown with `SW_SHOWNOACTIVATE`.
- **Hidden windows hide their WebView2 controller too** (`WebView::set_visible`). Hiding only the Win32 window keeps WebView2 rendering, and v2.0.0 idled at about 40% of a CPU core because of it.
- **Audio:** WASAPI via cpal. Each endpoint gets a 2.5 s startup timeout, and System Default falls back to the next device. Any native format is downmixed and resampled to 16 kHz.
- **Paste:** puts the text on the clipboard, sends Ctrl+V, then restores the previous clipboard (`preserve_clipboard`).
- **App icon:** `rust/build.rs` links `rust/assets/localdictate.res` into both exes so Explorer, the Start Menu and the taskbar show it. After changing `localdictate.ico`, regenerate it with `rc.exe /fo localdictate.res localdictate.rc` in `rust/assets` (rc.exe is in the Windows SDK).
- **Offline:** the pages contain no external URLs and no `innerHTML`. Fonts are embedded.

## Config reference (`localdictate.config.json`)

- `push_to_talk_hotkey` (`ctrl+space`), `toggle_hotkey` (`ctrl+shift+space`), `cancel_hotkey` (`esc`), `change_mode_hotkey` (`ctrl+alt+k`): modifiers `ctrl`, `alt`, `shift`, `win` plus one key (`a`–`z`, `0`–`9`, `f1`–`f12`, `space`, `enter`, `tab`, `esc`, `.`, navigation and punctuation keys, `num0`–`num9`, `num.` and the other numpad keys). `""` disables a shortcut. `hotkey` is the legacy v1 toggle key, kept in sync with `toggle_hotkey`.
- `window_style`: `classic`, `mini` or `none`. `active_mode`: `voice_to_text`, `message`, `code` or `custom`. `live_preview`, `start_minimized`.
- `input_device_name` (`""` = System Default; matched case-insensitively, also by substring), `device_index`, `sample_rate` (16000), `channels` (1), `sample_width` (2), `max_seconds` (60).
- `model_path`, `model_arch` (4).
- `fillers` (`um`, `uh`, `er`), `vocabulary` (replacements, longest key first), `ensure_punctuation`, `auto_paste`, `preserve_clipboard`.

**Modes.** All modes normalize whitespace, strip fillers and apply vocabulary. Then:

- `voice_to_text` capitalizes and adds terminal punctuation.
- `message` does the same, then drops a single trailing period.
- `code` keeps the original casing and adds no period.
- `custom` currently behaves like `voice_to_text`.

## Performance (v2.0.1, 2026-12-09)

Measured on the development laptop with `beckett.wav` (9.96 s of speech, from the moonshine-voice package), 3 runs. Raw numbers: [benchmarks/v2.0.1.json](benchmarks/v2.0.1.json).

- **Model load:** 442–554 ms, done in the background at startup.
- **After you stop talking:** the streaming finish takes 2.7–5.4 ms. That is the latency you feel.
- **Full batch transcription of the 10 s clip:** 730–762 ms.
- **CLI memory:** 8.6 MB before the model loads, 293 MB peak.
- **Running app at idle** (tray, hidden HUD, hidden Settings, 8 processes including WebView2): 1.6% of one CPU core, 182 MB private memory. v2.0.0 used 40% and 432 MB because of the hidden-WebView bug.

Re-run before each release: `localdictate.exe --benchmark-wav <wav>`, plus the idle measurement described in the benchmark file.

## Releasing

1. Bump `version` in `rust/Cargo.toml` and `AppVersion` in `installer/LocalDictate.iss`.
2. Run the acceptance checklist on a build.
3. `git tag vX.Y.Z && git push origin vX.Y.Z`. CI builds the installer, installs it on a clean runner, checks that it transcribes with the bundled model, and publishes the GitHub release.

The local equivalent is `powershell -ExecutionPolicy Bypass -File scripts\build_installer.ps1 -Version X.Y.Z`, which needs Inno Setup. It writes `installer\output\LocalDictate-Setup.exe` (about 135 MB, mostly the model) with the app, both Moonshine DLLs, the VC++ runtime DLLs and the model. It installs per-user to `%LOCALAPPDATA%\Programs\LocalDictate` with no admin prompt. You get a Start Menu shortcut, an optional sign-in autostart, an uninstaller, and a WebView2 check. Settings and history in `%LOCALAPPDATA%\LocalDictate` survive upgrades and uninstall.
