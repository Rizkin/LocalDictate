# Acceptance Checklist

A release is ready only when a person has run every item below on a real Windows desktop and each one passes. Automated tests don't count here.

Takes about 15 minutes. Fill in each line with **PASS** or **FAIL: what happened**, then commit this file.

- **Tester:**
- **Date:**
- **Version / commit:**
- **Windows version:**
- **Antivirus:**
- **Installed from:** `LocalDictate-Setup.exe` / dev build

Your shortcuts may differ from the defaults. Check Settings > Configuration and use whatever is set there.

## 1. Install and start

| # | Do this | Expect | Result |
|---|---|---|---|
| 1.1 | Run `LocalDictate-Setup.exe`, click Install, then Finish | Installs with no admin prompt. The app starts and a tray icon appears | |
| 1.2 | Sign out and back in (if "Start when I sign in" was ticked) | Tray icon is back without you doing anything | |
| 1.3 | Click the tray icon | Settings window opens | |

## 2. Dictate into three apps

Do each row in **Notepad**, a **browser text box** (for example Gmail or ChatGPT), and **one chat or office app** (for example Teams, Slack, WhatsApp or Word).

| # | Do this | Expect | Notepad | Browser | Third app |
|---|---|---|---|---|---|
| 2.1 | Toggle (default `Ctrl+Shift+Space`): press, say "testing one two three", press again | HUD appears without taking focus. The text is typed where your cursor is | | | |
| 2.2 | Push-to-talk (default `Ctrl+Space`): hold, say a sentence, release | Text is typed on release | | | |
| 2.3 | Start recording, then press `Esc` | Recording is cancelled. Nothing is typed | | | |
| 2.4 | Copy some text first, then dictate | After dictation, `Ctrl+V` still pastes what you copied before | | | |

## 3. Modes

| # | Do this | Expect | Result |
|---|---|---|---|
| 3.1 | Press `Ctrl+Alt+K` | Mode Switcher appears | |
| 3.2 | With it open, press arrow keys, then Enter (or a number key `1`–`4`) | The selection moves and the mode changes. **This is the unverified one.** If the keys do nothing, write FAIL | |
| 3.3 | Choose **Code**, dictate "get user by id" | Pasted text has no trailing period | |
| 3.4 | Switch back to Voice to text | Normal sentences with punctuation again | |

## 4. HUD and Settings

| # | Do this | Expect | Result |
|---|---|---|---|
| 4.1 | While recording, look at the HUD | Bars move with your voice. The timer counts up | |
| 4.2 | After you stop, watch the HUD | "Transcribing" shows briefly, then the HUD hides | |
| 4.3 | Settings > Configuration > window style **Mini**, then record | Small pill instead of the full card | |
| 4.4 | Settings > Sound > Start Mic Test | Meter moves when you speak | |
| 4.5 | Settings > History | Your test dictations are listed | |
| 4.6 | Change a setting, then quit (tray right-click > Exit) and restart from the Start Menu | The setting is kept | |

## 5. Edge cases

| # | Do this | Expect | Result |
|---|---|---|---|
| 5.1 | Launch LocalDictate a second time from the Start Menu | No second tray icon. The running app opens its Settings window | |
| 5.2 | Unplug or turn off the mic, then try to record | HUD shows a readable error, no crash | |
| 5.3 | Uninstall from Windows Settings > Apps | App and Start Menu entry are gone. The tray icon disappears | |

## Verdict

- [ ] **All items PASS. The release is accepted.**
- Failures and follow-ups:

## Sign-off log

| Date | Version | Tester | Setup | Result |
|---|---|---|---|---|
| 2026-12-09 | v2.0.0 (installer from GitHub release, commit 5f3d56f) | Rizkin | Windows 11, Kaspersky, fresh per-user install with default settings | All items PASS. Accepted. |
