# LocalDictate

Talk, and your words get typed into whatever app you're using. It runs entirely on your PC. No internet, no account, and your voice never leaves your computer.

Windows 10 and 11 (64-bit).

## Install

1. **[Download LocalDictate-Setup.exe](https://github.com/Rizkin/LocalDictate/releases/latest/download/LocalDictate-Setup.exe)**
2. Open it and click **Install**.
3. Click **Finish**. LocalDictate starts and an icon appears in the system tray (bottom-right of your screen).

That's it. No admin password needed.

> **"Windows protected your PC"?** The app isn't code-signed yet, so Windows warns about it. Click **More info**, then **Run anyway**.

## Use it

Click into any text box (email, chat, document), then:

- **Hold `Ctrl` + `Space`** and speak. Let go and your words are typed in.
- **Or press `Ctrl` + `Shift` + `Space`** to start, and press it again to stop.
- **`Esc`** cancels a recording.
- **`Ctrl` + `Alt` + `K`** switches mode (plain text, message, code, custom).

To change shortcuts, pick a microphone or see past transcripts, click the tray icon to open **Settings**.

## Uninstall

**Settings > Apps > Installed apps > LocalDictate > Uninstall.**

## Trouble?

- **Nothing happens when I speak:** in Settings > Sound, pick your microphone and use the test meter. Check that Windows allows microphone access (Windows Settings > Privacy & security > Microphone).
- **Antivirus blocks it:** allow `localdictate-tray.exe` in your antivirus. It's in `%LOCALAPPDATA%\Programs\LocalDictate`.
- **Something else:** [open an issue](https://github.com/Rizkin/LocalDictate/issues).

---

For developers (building from source, the installer, architecture, tests): see [docs/DEVELOPER.md](docs/DEVELOPER.md).

Speech recognition by [Moonshine](https://github.com/moonshine-ai/moonshine) (MIT license).
