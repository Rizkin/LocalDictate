# Task Decomposition Register

Total tasks: **27** (**19** delegable Level 0–2 atomic tasks: `9` verified & integrated via `qwen2.5-coder:0.5b` + `10` primary fallback after retry/empirical capability boundary; **8** primary-authored platform/composition/architecture tasks).

| ID | Feature | Module / Function | Complexity | Eligible | Strategy | Final Status |
|---|---|---|---|---|---|---|
| LD-CFG-001 | Config | `localdictate/config.py::validate_sample_rate` | Level 0 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 571–574; `bool`-in-`int` boundary) |
| LD-CFG-002 | Config | `localdictate/config.py::validate_channels` | Level 0 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 575–583, 613–614; `bool`-in-`int`) |
| LD-CFG-003 | Config | `localdictate/config.py::validate_sample_width` | Level 0 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 615–617; `bool`-in-`int`) |
| LD-CFG-004 | Config | `localdictate/config.py::validate_positive_seconds` | Level 0 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 618–619; `bool`-in-`int`) |
| LD-CFG-005 | Config | `localdictate/config.py::DictateConfig`, `load_config`, `save_config` | Level 2/3 | No (dataclass/IO) | Primary | Completed & Tested |
| LD-AUD-001 | Audio | `localdictate/audio/buffer.py::bytes_per_frame` | Level 0 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep 586, `vp-64b05b3ead62`) |
| LD-AUD-002 | Audio | `localdictate/audio/buffer.py::frame_count` | Level 0 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `587–589`, win ep `589`, `vp-f8c589115ece`) |
| LD-AUD-003 | Audio | `localdictate/audio/buffer.py::buffer_duration` | Level 1 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep `590–591`) |
| LD-AUD-004 | Audio | `localdictate/audio/buffer.py::exceeds_byte_limit` | Level 0 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `598–599`, win ep `599`, `vp-60bd079b2da0`) |
| LD-AUD-005 | Audio | `localdictate/audio/devices.py::is_valid_device` | Level 0 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 584–585; `bool`-in-`int`) |
| LD-AUD-006 | Audio | `localdictate/audio/capture.py` (Win32 `winmm` mic capture & devices) | Platform | No | Primary | Completed & Device Enumeration Tested |
| LD-AUD-007 | Audio | `localdictate/audio/buffer.py::max_buffer_bytes` | Level 1 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 600–602; H-09 5-fn extraction ceiling) |
| LD-TXT-001 | Text | `localdictate/text/normalize.py::normalize_newlines` | Level 0 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep 603, `vp-e189dbc3c637`) |
| LD-TXT-002 | Text | `localdictate/text/normalize.py::collapse_spaces` | Level 1 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 604–605; negative prompt priming) |
| LD-TXT-003 | Text | `localdictate/text/normalize.py::ensure_terminal_punctuation` | Level 1 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep 606–607) |
| LD-TXT-004 | Text | `localdictate/text/fillers.py::strip_fillers` | Level 1 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `612`, `vp-32e69bb5cc7a`; wired to `is_filler_token` post-audit) |
| LD-TXT-005 | Text | `localdictate/text/vocab.py::apply_vocab_entry` | Level 1 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `592`, `vp-2040d1b259cb`) |
| LD-TXT-006 | Text | `localdictate/text/cleaner.py::TranscriptCleaner` | Level 3 | No (composition) | Primary (`thr_areadipap3` + Gemini) | Completed & Tested |
| LD-TXT-007 | Text | `localdictate/text/normalize.py::capitalize_first` | Level 1 | Yes | Delegate (`SUPERVISED`) | Primary Fallback (ep `608–609`) |
| LD-TXT-008 | Text | `localdictate/text/fillers.py::is_filler_token` | Level 0 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `610–611`, win ep `611`, `vp-2a3c2c5fbfd1`) |
| LD-TXT-009 | Text | `localdictate/text/vocab.py::sort_vocab_keys` | Level 1 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `620`, `vp-c9d53f2ede07`) |
| LD-STA-001 | Lifecycle | `localdictate/state.py::can_transition` | Level 2 | Yes | Delegate (`SUPERVISED`) | **Qwen Verified & Integrated** (ep `593–597`, win ep `597`, `vp-ea641ae859c1`) |
| LD-TRN-001 | Transcription | `localdictate/transcription/engine.py` (`MoonshineTranscriber`, arch 4 CPU) | Platform/ML | No | Primary (`thr_36iw7px82g`) | Completed & Offline Verified (Network Disabled) |
| LD-PLT-001 | Clipboard | `localdictate/platform/clipboard.py` (Win32 clipboard + `SendInput` Ctrl+V) | Platform | No | Primary | Completed & Clipboard Round-Trip Tested |
| LD-PLT-002 | Hotkey | `localdictate/platform/hotkey.py` (Win32 `RegisterHotKey`) | Platform | No | Primary | Completed & Live Hotkey Listener Tested |
| LD-PLT-003 | Tray | `localdictate/platform/tray.py` (64-bit Win32 `Shell_NotifyIconW`) | Platform | No | Primary | Completed & Live Tray Lifecycle Tested |
| LD-APP-001 | Lifecycle | `localdictate/app.py` & `__main__.py` (`LocalDictateApp`, CLI, `last_audio_stats`) | Architecture | No | Primary (`thr_areadipap3` + Gemini) | Completed & E2E Verified |
