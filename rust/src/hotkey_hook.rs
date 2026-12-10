//! Global shortcuts via `RegisterHotKey`.
//!
//! An earlier version used a `WH_KEYBOARD_LL` hook. On machines running
//! security suites with keylogger protection (e.g. Kaspersky) the hook was
//! installed but never called, so no shortcut worked. `RegisterHotKey` is the
//! sanctioned API for global shortcuts and is not treated as keylogging.
//! Push-to-talk release is detected by polling the key state on a timer.

use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VK_ADD, VK_BACK, VK_CONTROL, VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1,
    VK_F12, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_MULTIPLY, VK_NEXT, VK_NUMPAD0, VK_OEM_1, VK_OEM_2,
    VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS,
    VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE,
    VK_SUBTRACT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, KillTimer, PeekMessageW, PostThreadMessageW, SetTimer, MSG, PM_NOREMOVE,
    WM_APP, WM_HOTKEY, WM_QUIT, WM_TIMER,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConfig {
    pub push_to_talk: Option<ShortcutSpec>,
    pub toggle: Option<ShortcutSpec>,
    pub cancel: Option<ShortcutSpec>,
    pub change_mode: Option<ShortcutSpec>,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            push_to_talk: parse_shortcut("ctrl+space").ok(),
            toggle: parse_shortcut("ctrl+shift+space").ok(),
            cancel: parse_shortcut("esc").ok(),
            change_mode: parse_shortcut("ctrl+alt+k").ok(),
        }
    }
}

impl ShortcutConfig {
    pub fn from_strings(
        push_to_talk: &str,
        toggle: &str,
        cancel: &str,
        change_mode: &str,
    ) -> Result<Self, String> {
        let opt = |s: &str| -> Result<Option<ShortcutSpec>, String> {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                parse_shortcut(trimmed).map(Some)
            }
        };
        Ok(Self {
            push_to_talk: opt(push_to_talk)?,
            toggle: opt(toggle)?,
            cancel: opt(cancel)?,
            change_mode: opt(change_mode)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookEvent {
    PushToTalkDown,
    PushToTalkUp,
    ToggleTriggered,
    CancelTriggered,
    ChangeModeTriggered,
    /// A navigation key pressed while the mode picker is open.
    Picker { session: u32, key: PickerKey },
}

/// Keys the mode picker claims, but only while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKey {
    Up,
    Down,
    Enter,
    Escape,
    /// 1-based row number, 1..=5.
    Digit(u8),
}

impl PickerKey {
    /// Name understood by `window.pickerKey` in `hud.html`.
    pub fn js_name(self) -> String {
        match self {
            Self::Up => "up".into(),
            Self::Down => "down".into(),
            Self::Enter => "enter".into(),
            Self::Escape => "escape".into(),
            Self::Digit(n) => n.to_string(),
        }
    }
}

const ID_PICKER_BASE: i32 = 10;

// Use a different WM_HOTKEY id for each opening so queued messages from the
// previous opening cannot be interpreted as keys for the current picker.
fn picker_base(session: u32) -> i32 {
    // Keep application hotkey ids below the system-reserved 0xC000 range.
    ID_PICKER_BASE + (session % 5000) as i32 * PICKER_KEYS.len() as i32
}
const PICKER_KEYS: [(PickerKey, u32); 9] = [
    (PickerKey::Up, VK_UP as u32),
    (PickerKey::Down, VK_DOWN as u32),
    (PickerKey::Enter, VK_RETURN as u32),
    (PickerKey::Escape, VK_ESCAPE as u32),
    (PickerKey::Digit(1), b'1' as u32),
    (PickerKey::Digit(2), b'2' as u32),
    (PickerKey::Digit(3), b'3' as u32),
    (PickerKey::Digit(4), b'4' as u32),
    (PickerKey::Digit(5), b'5' as u32),
];

fn picker_key_for_id(id: i32, session: u32) -> Option<PickerKey> {
    let i = id.checked_sub(picker_base(session))?;
    PICKER_KEYS.get(usize::try_from(i).ok()?).map(|(k, _)| *k)
}

pub fn parse_shortcut(spec: &str) -> Result<ShortcutSpec, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("shortcut spec must be a non-empty string".to_string());
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|p| p.trim().to_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("shortcut spec has no key".to_string());
    }

    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut vk: Option<u32> = None;

    for token in parts {
        match token.as_str() {
            "CTRL" | "CONTROL" => ctrl = true,
            "ALT" | "MENU" => alt = true,
            "SHIFT" => shift = true,
            "WIN" | "SUPER" | "META" => win = true,
            other => {
                if vk.is_some() {
                    return Err(format!("multiple non-modifier keys in shortcut: {spec:?}"));
                }
                vk = Some(match other {
                    "SPACE" => VK_SPACE as u32,
                    "ENTER" | "RETURN" => VK_RETURN as u32,
                    "TAB" => VK_TAB as u32,
                    "ESC" | "ESCAPE" => VK_ESCAPE as u32,
                    "BACKSPACE" | "BACK" => VK_BACK as u32,
                    "DELETE" | "DEL" => VK_DELETE as u32,
                    "INSERT" | "INS" => VK_INSERT as u32,
                    "HOME" => VK_HOME as u32,
                    "END" => VK_END as u32,
                    "PAGEUP" | "PGUP" => VK_PRIOR as u32,
                    "PAGEDOWN" | "PGDN" => VK_NEXT as u32,
                    "LEFT" => VK_LEFT as u32,
                    "UP" => VK_UP as u32,
                    "RIGHT" => VK_RIGHT as u32,
                    "DOWN" => VK_DOWN as u32,
                    "." | "PERIOD" | "DOT" => VK_OEM_PERIOD as u32,
                    "," | "COMMA" => VK_OEM_COMMA as u32,
                    "/" | "SLASH" => VK_OEM_2 as u32,
                    ";" | "SEMICOLON" => VK_OEM_1 as u32,
                    "'" | "QUOTE" | "APOSTROPHE" => VK_OEM_7 as u32,
                    "[" | "LBRACKET" => VK_OEM_4 as u32,
                    "]" | "RBRACKET" => VK_OEM_6 as u32,
                    "\\" | "BACKSLASH" => VK_OEM_5 as u32,
                    "-" | "MINUS" => VK_OEM_MINUS as u32,
                    "=" | "EQUAL" | "EQUALS" => VK_OEM_PLUS as u32,
                    "`" | "GRAVE" | "BACKTICK" => VK_OEM_3 as u32,
                    "NUM." | "NUMDECIMAL" | "NUMPADDECIMAL" | "DECIMAL" => VK_DECIMAL as u32,
                    "NUMADD" => VK_ADD as u32,
                    "NUMSUB" | "NUMSUBTRACT" => VK_SUBTRACT as u32,
                    "NUMMUL" | "NUMMULTIPLY" => VK_MULTIPLY as u32,
                    "NUMDIV" | "NUMDIVIDE" => VK_DIVIDE as u32,
                    s if s.len() == 4 && s.starts_with("NUM") && s.as_bytes()[3].is_ascii_digit() => {
                        VK_NUMPAD0 as u32 + (s.as_bytes()[3] - b'0') as u32
                    }
                    s if s.starts_with('F') && s.len() >= 2 => {
                        let num: u32 = s[1..]
                            .parse()
                            .map_err(|_| format!("unsupported shortcut token: {other:?}"))?;
                        if (1..=12).contains(&num) {
                            VK_F1 as u32 + (num - 1)
                        } else {
                            return Err(format!("unsupported function key: {other:?}"));
                        }
                    }
                    s if s.len() == 1 => {
                        let b = s.as_bytes()[0];
                        if b.is_ascii_uppercase() || b.is_ascii_digit() {
                            b as u32
                        } else {
                            return Err(format!("unsupported shortcut token: {other:?}"));
                        }
                    }
                    _ => return Err(format!("unsupported shortcut token: {other:?}")),
                });
            }
        }
    }

    let key = vk.ok_or_else(|| format!("shortcut spec missing primary key: {spec:?}"))?;
    Ok(ShortcutSpec {
        ctrl,
        alt,
        shift,
        win,
        vk: key,
    })
}

fn vk_to_key_name(vk: u32) -> String {
    match vk {
        x if x == VK_SPACE as u32 => "space".to_string(),
        x if x == VK_RETURN as u32 => "enter".to_string(),
        x if x == VK_TAB as u32 => "tab".to_string(),
        x if x == VK_ESCAPE as u32 => "esc".to_string(),
        x if x == VK_BACK as u32 => "backspace".to_string(),
        x if x == VK_DELETE as u32 => "delete".to_string(),
        x if x == VK_INSERT as u32 => "insert".to_string(),
        x if x == VK_HOME as u32 => "home".to_string(),
        x if x == VK_END as u32 => "end".to_string(),
        x if x == VK_PRIOR as u32 => "pageup".to_string(),
        x if x == VK_NEXT as u32 => "pagedown".to_string(),
        x if x == VK_LEFT as u32 => "left".to_string(),
        x if x == VK_UP as u32 => "up".to_string(),
        x if x == VK_RIGHT as u32 => "right".to_string(),
        x if x == VK_DOWN as u32 => "down".to_string(),
        x if x == VK_OEM_PERIOD as u32 => ".".to_string(),
        x if x == VK_OEM_COMMA as u32 => ",".to_string(),
        x if x == VK_OEM_2 as u32 => "/".to_string(),
        x if x == VK_OEM_1 as u32 => ";".to_string(),
        x if x == VK_OEM_7 as u32 => "'".to_string(),
        x if x == VK_OEM_4 as u32 => "[".to_string(),
        x if x == VK_OEM_6 as u32 => "]".to_string(),
        x if x == VK_OEM_5 as u32 => "\\".to_string(),
        x if x == VK_OEM_MINUS as u32 => "-".to_string(),
        x if x == VK_OEM_PLUS as u32 => "=".to_string(),
        x if x == VK_OEM_3 as u32 => "`".to_string(),
        x if x == VK_DECIMAL as u32 => "num.".to_string(),
        x if x == VK_ADD as u32 => "numadd".to_string(),
        x if x == VK_SUBTRACT as u32 => "numsub".to_string(),
        x if x == VK_MULTIPLY as u32 => "nummul".to_string(),
        x if x == VK_DIVIDE as u32 => "numdiv".to_string(),
        x if (VK_NUMPAD0 as u32..=VK_NUMPAD0 as u32 + 9).contains(&x) => {
            format!("num{}", x - VK_NUMPAD0 as u32)
        }
        x if x >= VK_F1 as u32 && x <= VK_F12 as u32 => format!("f{}", x - VK_F1 as u32 + 1),
        0x41..=0x5A => ((vk as u8 as char).to_ascii_lowercase()).to_string(),
        0x30..=0x39 => (vk as u8 as char).to_string(),
        other => format!("vk_{other:#x}"),
    }
}

pub fn format_shortcut(spec: &ShortcutSpec) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if spec.ctrl {
        parts.push("ctrl".to_string());
    }
    if spec.alt {
        parts.push("alt".to_string());
    }
    if spec.shift {
        parts.push("shift".to_string());
    }
    if spec.win {
        parts.push("win".to_string());
    }
    parts.push(vk_to_key_name(spec.vk));
    parts.join("+")
}

/// Appends a line to the file named by `LOCALDICTATE_DEBUG_LOG`, if set.
pub fn debug_log(msg: impl FnOnce() -> String) {
    use std::io::Write;
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var("LOCALDICTATE_DEBUG_LOG").ok()) else {
        return;
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "{t} {}", msg());
    }
}

const ID_PTT: i32 = 1;
const ID_TOGGLE: i32 = 2;
const ID_CANCEL: i32 = 3;
const ID_CHANGE_MODE: i32 = 4;
const ID_CHANGE_MODE_ALIAS: i32 = 5;
const CTRL_K: ShortcutSpec = ShortcutSpec {
    ctrl: true, alt: false, shift: false, win: false, vk: b'K' as u32,
};
const LEGACY_MODE_SHORTCUT: ShortcutSpec = ShortcutSpec { alt: true, ..CTRL_K };
const WM_RESYNC: u32 = WM_APP + 1;
const PTT_POLL_MS: u32 = 15;

struct HotkeyState {
    config: ShortcutConfig,
    recording_active: bool,
    capture_mode: bool,
    picker_open: AtomicBool,
    picker_session: u32,
    picker_ack: Option<mpsc::Sender<()>>,
}

impl HotkeyState {
    fn active_picker(&self) -> Option<u32> {
        (!self.capture_mode && self.picker_open.load(Ordering::Acquire))
            .then_some(self.picker_session)
    }
}

/// Which shortcuts should be registered right now, keyed by hotkey id.
/// Nothing is registered while the Settings window captures a new shortcut,
/// and Cancel (usually Esc) is only claimed while recording.
fn active_hotkeys(st: &HotkeyState) -> Vec<(i32, ShortcutSpec)> {
    if st.capture_mode {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Picker keys come first so Esc closes the picker instead of cancelling.
    if let Some(session) = st.active_picker() {
        for (i, (_, vk)) in PICKER_KEYS.iter().enumerate() {
            let spec = ShortcutSpec { ctrl: false, alt: false, shift: false, win: false, vk: *vk };
            out.push((picker_base(session) + i as i32, spec));
        }
    }
    let mut add = |id: i32, spec: Option<ShortcutSpec>| {
        if let Some(spec) = spec {
            if !out.iter().any(|(_, s)| *s == spec) {
                out.push((id, spec));
            }
        }
    };
    add(ID_PTT, st.config.push_to_talk);
    add(ID_TOGGLE, st.config.toggle);
    add(ID_CHANGE_MODE, st.config.change_mode);
    if st.recording_active {
        add(ID_CANCEL, st.config.cancel);
    }
    if st.config.change_mode == Some(LEGACY_MODE_SHORTCUT) {
        add(ID_CHANGE_MODE_ALIAS, Some(CTRL_K));
    }
    out
}

fn hotkey_modifiers(spec: ShortcutSpec) -> u32 {
    let mut m = MOD_NOREPEAT;
    if spec.ctrl {
        m |= MOD_CONTROL;
    }
    if spec.alt {
        m |= MOD_ALT;
    }
    if spec.shift {
        m |= MOD_SHIFT;
    }
    if spec.win {
        m |= MOD_WIN;
    }
    m
}

/// True once any key that makes up `spec` is no longer held.
fn ptt_released(spec: ShortcutSpec, is_down: impl Fn(u16) -> bool) -> bool {
    !is_down(spec.vk as u16)
        || (spec.ctrl && !is_down(VK_CONTROL))
        || (spec.alt && !is_down(VK_MENU))
        || (spec.shift && !is_down(VK_SHIFT))
        || (spec.win && !is_down(VK_LWIN) && !is_down(VK_RWIN))
}

fn event_for_id(id: i32, picker_session: Option<u32>) -> Option<HookEvent> {
    if let Some(session) = picker_session {
        if let Some(key) = picker_key_for_id(id, session) {
            return Some(HookEvent::Picker { session, key });
        }
    }
    match id {
        ID_TOGGLE => Some(HookEvent::ToggleTriggered),
        ID_CANCEL => Some(HookEvent::CancelTriggered),
        ID_CHANGE_MODE | ID_CHANGE_MODE_ALIAS => Some(HookEvent::ChangeModeTriggered),
        _ => None,
    }
}

/// Owns a thread that registers the global shortcuts and turns `WM_HOTKEY`
/// messages into `HookEvent`s.
pub struct KeyboardHookManager {
    state: Arc<Mutex<HotkeyState>>,
    thread_id: Arc<AtomicU32>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl KeyboardHookManager {
    pub fn start(config: ShortcutConfig, tx: mpsc::Sender<HookEvent>) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(HotkeyState {
            config,
            recording_active: false,
            capture_mode: false,
            picker_open: AtomicBool::new(false),
            picker_session: 0,
            picker_ack: None,
        }));
        let thread_id = Arc::new(AtomicU32::new(0));
        let st_thread = Arc::clone(&state);
        let tid_thread = Arc::clone(&thread_id);
        let (startup_tx, startup_rx) = mpsc::channel::<()>();

        let handle = thread::Builder::new()
            .name("localdictate-hotkeys".to_string())
            .spawn(move || unsafe { hotkey_thread(st_thread, tid_thread, tx, startup_tx) })
            .map_err(|e| format!("Failed spawning hotkey thread: {e}"))?;

        if startup_rx.recv_timeout(Duration::from_secs(2)).is_err() {
            let mgr = Self {
                state,
                thread_id,
                thread: Mutex::new(Some(handle)),
            };
            mgr.stop();
            return Err("Hotkey thread failed to start in time".to_string());
        }
        Ok(Self {
            state,
            thread_id,
            thread: Mutex::new(Some(handle)),
        })
    }

    /// Apply Windows registrations before the GUI completes the visibility change.
    pub fn set_picker_open(&self, session: Option<u32>) {
        let (ack, done) = mpsc::channel();
        let Ok(mut st) = self.state.lock() else { return };
        if st.active_picker() == session && st.picker_open.load(Ordering::Acquire) == session.is_some() {
            return;
        }
        st.picker_session = session.unwrap_or(0);
        st.picker_open.store(session.is_some(), Ordering::Release);
        st.picker_ack = Some(ack);
        drop(st);

        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid == 0
            || unsafe { PostThreadMessageW(tid, WM_RESYNC, 0, 0) } == 0
            || done.recv_timeout(Duration::from_millis(250)).is_err()
        {
            debug_log(|| "picker hotkey registration did not synchronize".into());
        }
    }

    fn update(&self, f: impl FnOnce(&mut HotkeyState)) {
        if let Ok(mut st) = self.state.lock() {
            f(&mut st);
        }
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_RESYNC, 0, 0);
            }
        }
    }

    pub fn set_recording_active(&self, active: bool) {
        self.update(|st| st.recording_active = active);
    }

    pub fn begin_shortcut_capture(&self) {
        self.update(|st| st.capture_mode = true);
    }

    pub fn cancel_shortcut_capture(&self) {
        self.update(|st| st.capture_mode = false);
    }

    pub fn update_shortcuts(&self, cfg: ShortcutConfig) {
        self.update(|st| {
            st.config = cfg;
            st.capture_mode = false;
        });
    }

    pub fn stop(&self) {
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Ok(mut guard) = self.thread.lock() {
            if let Some(h) = guard.take() {
                if h.thread().id() != thread::current().id() {
                    let _ = h.join();
                }
            }
        }
    }
}

impl Drop for KeyboardHookManager {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe fn hotkey_thread(
    state: Arc<Mutex<HotkeyState>>,
    tid_out: Arc<AtomicU32>,
    tx: mpsc::Sender<HookEvent>,
    startup_tx: mpsc::Sender<()>,
) {
    let mut msg: MSG = std::mem::zeroed();
    // Create the thread's message queue before anyone posts to it.
    let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
    tid_out.store(GetCurrentThreadId(), Ordering::SeqCst);

    let mut registered: Vec<(i32, ShortcutSpec)> = Vec::new();
    let mut ptt: Option<ShortcutSpec> = None;
    let mut ptt_timer: usize = 0;

    let resync = |registered: &mut Vec<(i32, ShortcutSpec)>| {
        let Ok(mut st) = state.lock() else { return };
        let want = active_hotkeys(&st);
        registered.retain(|&(id, spec)| {
            let keep = want.contains(&(id, spec));
            if !keep {
                UnregisterHotKey(std::ptr::null_mut(), id);
            }
            keep
        });
        for (id, spec) in want {
            if registered.contains(&(id, spec)) {
                continue;
            }
            if RegisterHotKey(std::ptr::null_mut(), id, hotkey_modifiers(spec), spec.vk) != 0 {
                registered.push((id, spec));
            } else {
                let err = GetLastError();
                eprintln!(
                    "LocalDictate: could not register shortcut {} (error {err}); another app may own it",
                    format_shortcut(&spec)
                );
                debug_log(|| format!("register {} failed error={err}", format_shortcut(&spec)));
            }
        }
        if let Some(ack) = st.picker_ack.take() {
            let _ = ack.send(());
        }
        debug_log(|| format!("registered {registered:?}"));
    };

    resync(&mut registered);
    let _ = startup_tx.send(());

    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        match msg.message {
            WM_RESYNC => resync(&mut registered),
            WM_HOTKEY => {
                let id = msg.wParam as i32;
                debug_log(|| format!("WM_HOTKEY id={id}"));
                let Some(&(_, spec)) = registered.iter().find(|(i, _)| *i == id) else { continue };
                let Ok(st) = state.lock() else { continue };
                if !active_hotkeys(&st).contains(&(id, spec)) {
                    continue;
                }
                let session = st.active_picker();
                drop(st);
                if id == ID_PTT {
                    if ptt.is_none() {
                        ptt = Some(spec);
                        ptt_timer = SetTimer(std::ptr::null_mut(), 0, PTT_POLL_MS, None);
                        let _ = tx.send(HookEvent::PushToTalkDown);
                    }
                } else if let Some(ev) = event_for_id(id, session) {
                    let _ = tx.send(ev);
                }
            }
            WM_TIMER if ptt_timer != 0 && msg.wParam == ptt_timer => {
                if let Some(spec) = ptt {
                    if ptt_released(spec, |vk| GetAsyncKeyState(vk as i32) < 0) {
                        KillTimer(std::ptr::null_mut(), ptt_timer);
                        ptt_timer = 0;
                        ptt = None;
                        let _ = tx.send(HookEvent::PushToTalkUp);
                    }
                }
            }
            _ => {}
        }
    }

    if ptt_timer != 0 {
        KillTimer(std::ptr::null_mut(), ptt_timer);
    }
    for (id, _) in registered {
        UnregisterHotKey(std::ptr::null_mut(), id);
    }
    tid_out.store(0, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_shortcuts() {
        let ptt = parse_shortcut("Ctrl+Space").unwrap();
        assert_eq!(
            ptt,
            ShortcutSpec {
                ctrl: true,
                alt: false,
                shift: false,
                win: false,
                vk: VK_SPACE as u32
            }
        );
        assert_eq!(format_shortcut(&ptt), "ctrl+space");

        let dot = parse_shortcut(".").unwrap();
        assert_eq!(dot.vk, VK_OEM_PERIOD as u32);
        assert_eq!(format_shortcut(&dot), ".");
        assert_eq!(parse_shortcut("period").unwrap(), dot);
        assert_eq!(parse_shortcut("dot").unwrap(), dot);

        let esc = parse_shortcut("escape").unwrap();
        assert_eq!(esc.vk, VK_ESCAPE as u32);
        assert_eq!(format_shortcut(&esc), "esc");

        let cm = parse_shortcut("ctrl+alt+k").unwrap();
        assert_eq!(cm.vk, b'K' as u32);
        assert_eq!(format_shortcut(&cm), "ctrl+alt+k");

        let fn_key = parse_shortcut("shift+win+f12").unwrap();
        assert_eq!(format_shortcut(&fn_key), "shift+win+f12");

        let num_dot = parse_shortcut("num.").unwrap();
        assert_eq!(num_dot.vk, VK_DECIMAL as u32);
        assert_ne!(num_dot, dot);
        assert_eq!(format_shortcut(&num_dot), "num.");
        assert_eq!(parse_shortcut("ctrl+num7").unwrap().vk, VK_NUMPAD0 as u32 + 7);
        assert_eq!(format_shortcut(&parse_shortcut("numadd").unwrap()), "numadd");

        assert!(parse_shortcut("").is_err());
        assert!(parse_shortcut("ctrl+shift").is_err());
        assert!(parse_shortcut("ctrl+a+b").is_err());
        assert!(parse_shortcut("f13").is_err());
    }

    fn state(recording: bool, capture: bool) -> HotkeyState {
        HotkeyState {
            config: ShortcutConfig::default(),
            recording_active: recording,
            capture_mode: capture,
            picker_open: AtomicBool::new(false),
            picker_session: 0,
            picker_ack: None,
        }
    }

    #[test]
    fn picker_keys_are_claimed_only_while_open() {
        let st = state(false, false);
        assert!(active_hotkeys(&st).iter().all(|(id, _)| picker_key_for_id(*id, 0).is_none()));
        st.picker_open.store(true, Ordering::Release);
        let keys: Vec<_> = active_hotkeys(&st).iter().filter_map(|(id, _)| picker_key_for_id(*id, 0)).collect();
        assert_eq!(keys.len(), 9);
        assert!(keys.contains(&PickerKey::Digit(5)) && keys.contains(&PickerKey::Enter));
        st.picker_open.store(false, Ordering::Release);
        assert!(active_hotkeys(&st).iter().all(|(id, _)| picker_key_for_id(*id, 0).is_none()));
    }

    #[test]
    fn picker_escape_beats_cancel_while_recording() {
        let st = state(true, false);
        st.picker_open.store(true, Ordering::Release);
        let hk = active_hotkeys(&st);
        let esc = hk.iter().find(|(_, s)| s.vk == VK_ESCAPE as u32).unwrap();
        assert_eq!(event_for_id(esc.0, st.active_picker()), Some(HookEvent::Picker { session: 0, key: PickerKey::Escape }));
        assert!(!hk.iter().any(|(id, _)| *id == ID_CANCEL));
        st.picker_open.store(false, Ordering::Release);
        assert!(active_hotkeys(&st).iter().any(|(id, _)| *id == ID_CANCEL));
    }

    #[test]
    fn picker_capture_mode_releases_everything() {
        let st = state(false, true);
        st.picker_open.store(true, Ordering::Release);
        assert!(active_hotkeys(&st).is_empty());
    }

    #[test]
    fn picker_ids_map_to_keys_and_js_names() {
        assert_eq!(picker_key_for_id(ID_PICKER_BASE, 0), Some(PickerKey::Up));
        assert_eq!(picker_key_for_id(ID_PICKER_BASE + 4, 0), Some(PickerKey::Digit(1)));
        assert_eq!(picker_key_for_id(ID_PICKER_BASE + 9, 0), None);
        assert_eq!(picker_key_for_id(ID_CHANGE_MODE, 0), None);
        assert_eq!(PickerKey::Digit(3).js_name(), "3");
        assert_eq!(PickerKey::Escape.js_name(), "escape");
    }

    #[test]
    fn cancel_is_only_claimed_while_recording() {
        let ids = |st: &HotkeyState| active_hotkeys(st).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(&state(false, false)), vec![ID_PTT, ID_TOGGLE, ID_CHANGE_MODE, ID_CHANGE_MODE_ALIAS]);
        assert_eq!(ids(&state(true, false)), vec![ID_PTT, ID_TOGGLE, ID_CHANGE_MODE, ID_CANCEL, ID_CHANGE_MODE_ALIAS]);
        assert!(ids(&state(true, true)).is_empty());
    }

    #[test]
    fn queued_picker_keys_cannot_target_a_later_opening() {
        let old_enter = picker_base(7) + 2;
        assert_eq!(event_for_id(old_enter, Some(7)), Some(HookEvent::Picker { session: 7, key: PickerKey::Enter }));
        assert_eq!(event_for_id(old_enter, None), None);
        assert_eq!(event_for_id(old_enter, Some(8)), None);
    }

    #[test]
    fn legacy_picker_shortcut_also_accepts_ctrl_k() {
        let mut st = state(false, false);
        let ctrl_k = parse_shortcut("ctrl+k").unwrap();
        let (_, spec) = active_hotkeys(&st).into_iter().find(|(_, spec)| *spec == ctrl_k).unwrap();
        assert_eq!(spec, ctrl_k);
        st.config.change_mode = parse_shortcut("ctrl+alt+j").ok();
        assert!(!active_hotkeys(&st).iter().any(|(_, spec)| *spec == ctrl_k));
    }

    #[test]
    fn duplicate_shortcuts_register_once() {
        let mut st = state(false, false);
        st.config = ShortcutConfig::from_strings(".", ".", "esc", "").unwrap();
        let got = active_hotkeys(&st);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, ID_PTT);
    }

    #[test]
    fn ptt_release_tracks_key_and_modifiers() {
        let spec = parse_shortcut("ctrl+space").unwrap();
        let held = |keys: &'static [u16]| move |vk: u16| keys.contains(&vk);
        assert!(!ptt_released(spec, held(&[VK_SPACE, VK_CONTROL])));
        assert!(ptt_released(spec, held(&[VK_CONTROL])));
        assert!(ptt_released(spec, held(&[VK_SPACE])));
        let dot = parse_shortcut(".").unwrap();
        assert!(!ptt_released(dot, held(&[VK_OEM_PERIOD])));
        assert!(ptt_released(dot, held(&[])));
    }

    #[test]
    fn modifiers_map_to_register_hotkey_flags() {
        let spec = parse_shortcut("ctrl+shift+space").unwrap();
        assert_eq!(hotkey_modifiers(spec), MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT);
        assert_eq!(hotkey_modifiers(parse_shortcut(".").unwrap()), MOD_NOREPEAT);
    }

    #[test]
    fn manager_start_update_and_stop() {
        let (tx, _rx) = mpsc::channel();
        let mgr = KeyboardHookManager::start(ShortcutConfig::default(), tx).unwrap();
        mgr.set_recording_active(true);
        mgr.begin_shortcut_capture();
        mgr.cancel_shortcut_capture();
        mgr.update_shortcuts(ShortcutConfig::default());
        mgr.set_picker_open(Some(1));
        mgr.set_picker_open(None);
        mgr.set_recording_active(false);
        mgr.stop();
    }
}
