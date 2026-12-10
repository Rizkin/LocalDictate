# LocalDictate code map

Line anchors refer to overnight code HEAD `73060ad`. Rust paths below are relative to `rust/`.

## Conversation

- `src/conversation/capture.rs:85` — capture stall threshold. `:94` tracks callback, energy and xrun state. `:142` opens the outage on interruption and measures it through resumed audio.
- `src/conversation/capture.rs:211` — per-source FIR resampler, session stamps and queue. `:446` opens CPAL streams on dedicated capture threads. `:559` retries loopback opens and confirms data has resumed. DigitalSilenceGuard applies only to the microphone.
- `src/conversation/queue.rs:56` — bounded drop-oldest queue. `:69` returns the dropped block's session timestamp and duration. `:89` records a capture stall.
- `src/conversation/clock.rs:12` — common session clock. `:34` and `:57` track and resync an individual source.
- `src/conversation/controller.rs:289` — pipeline start. `:346` constructs the GUI view. `:400` owns backend, accumulator and store, and imports capture drops and stalls.
- `src/conversation/backend.rs:78` — TranscriptionBackend seam. `:114` releases dictation's model before starting Conversation.
- `src/conversation/backend_inproc.rs:54` — TimeMap maps stream-relative timestamps through discontinuities. `:113` deduplicates source finals.
- `src/conversation/backend_inproc.rs:466` — feeds and observes non-silent loopback with no new ASR text. `:516` polls a stream. `:542` rotates queue priority. `:646` frees and replaces the full engine handle. `:844` holds Moonshine options.
- `src/conversation/watchdog.rs:68` — process memory watchdog. `src/conversation/sysmem.rs:14` and `:45` sample private memory and available physical RAM.
- `src/conversation/parakeet_engine.rs:33` — independent segmenter for each source. `:118` finds the lowest-RMS dip near the 10 s cap and retains the suffix.
- `src/conversation/accumulator.rs:49` — applies transcript events. `:86` and `:95` retain capture gaps. `:153` handles repeated phrases before persisting a final.
- `src/conversation/store.rs:71` — atomic writes. `:244` checkpoints the open segment. `:288` rolls it on the 10-minute schedule.
- `src/conversation/merge.rs:65` — merges stored segments. `src/conversation/export.rs:137` exports text, Markdown or JSON. `:147` makes the read-only 60 s context tail.
- `src/conversation/resample.rs:67` — streaming FIR. `src/conversation/gates.rs:112` — ignored, real-model conversation harness. `assets/conversation.html:93` — conversation IPC.

## Integration

- `src/app.rs:194` — conversation-active check and audio ownership. Engine switching and dictation are guarded while Conversation is active.
- `src/gui.rs:165` — picker session lifetime. `:209` applies WS_EX_NOACTIVATE. `:368` builds Settings model metadata. `:561` syncs the HUD and native hotkey gate.
- `src/hotkey_hook.rs:407` — maps current-session hotkey IDs to events. `:466` updates picker registration. `assets/hud.html:1883` handles the forwarded keys.
- `assets/settings.html:2002` — Home model card. `:2301` — Models badge row. `:3288` fills both from host state.
- `src/config.rs:39` — D: model root with LocalAppData fallback. `:58` — configured and legacy model search with per-engine file checks.
- `src/engine.rs:20` — runtime and mode labels. `:27` measures model-folder size. `src/moonshine.rs:182`, `src/parakeet.rs:25` and `src/whisper.rs:39` resolve engine paths.
- `src/audio.rs:946` — dictation capture's default input configuration. `src/mic_guard.rs:14` — 3 s exact-zero mic guard. `src/text.rs` — unchanged four-mode dictation processing.

## Runtime

- `rust/target/release/` contains both Windows executables and the Moonshine and ONNX Runtime DLLs. Deployment copies these to `%LOCALAPPDATA%\Programs\LocalDictate`.
- Preferred model root is `D:\LocalDictate\models`. The legacy root is `%LOCALAPPDATA%\LocalDictate\models`.
- Conversation segments live under `%LOCALAPPDATA%\LocalDictate\conversations`, with a temp fallback. JSON holds source-attributed lines, gaps, warnings and recycle count.
- `LOCALDICTATE_DEBUG_LOG` enables the hotkey, capture and ASR progress trace.
- Keep the local `CONSTRAINTS.md` handy for Moonshine, CPAL, Windows packaging and live-test rules.
