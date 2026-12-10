# Fix: Kaspersky / Windows blocks the LocalDictate microphone

Symptom: recording starts but the mic is silent, or the stream fails to open.
LocalDictate now warns after 3 s of pure digital silence, and open errors name these settings.

## 1. Kaspersky: allow the app
1. Open Kaspersky → **Security** → **Intrusion Prevention** (may be under *Protection → Application Control*).
2. **Manage Applications** → find `LocalDictate.exe` (and `localdictate-tray.exe`).
3. Right-click → **Application Rules** (Details and rules) → **Rights** tab.
4. Find **Access sound recording devices** → set to **Allow**. Apply.
5. Restart LocalDictate.

## 2. Kaspersky: stop dev rebuilds re-triggering blocks
Every `cargo build` changes the exe hash, so Kaspersky treats it as new/unknown.
1. Settings → **Security Settings** → **Threats and Exclusions** → **Manage Exclusions** / **Specify Trusted Applications**.
2. Add folder `D:\Projects\LocalDictate\rust\target\` as an exclusion.
3. Optionally add `D:\Projects\LocalDictate\dist-rust\` as trusted too.

## 3. Windows privacy
Settings → **Privacy & security** → **Microphone**:
- **Microphone access** = On
- **Let apps access your microphone** = On
- **Let desktop apps access your microphone** = On

## Verify
Start dictation and speak. If the warning "Microphone is returning pure digital silence" still appears, repeat step 1 and confirm the right device is selected.
