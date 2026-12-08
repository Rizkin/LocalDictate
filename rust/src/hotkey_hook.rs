use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{GetLastError, HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F12,
    VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT,
    VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA,
    VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RCONTROL, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_ALTDOWN, LLKHF_INJECTED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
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
    ShortcutCaptured(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModifierState {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

#[derive(Debug, Clone)]
pub struct HookState {
    pub config: ShortcutConfig,
    pub recording_active: bool,
    pub capture_mode: bool,
    pub ptt_active: bool,
    pub toggle_held: bool,
    pub change_mode_held: bool,
}

impl HookState {
    pub fn new(config: ShortcutConfig) -> Self {
        Self {
            config,
            recording_active: false,
            capture_mode: false,
            ptt_active: false,
            toggle_held: false,
            change_mode_held: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTransitionResult {
    pub event: Option<HookEvent>,
    pub suppress: bool,
}

fn is_ctrl_vk(vk: u32) -> bool {
    matches!(vk, x if x == VK_CONTROL as u32 || x == VK_LCONTROL as u32 || x == VK_RCONTROL as u32)
}

fn is_alt_vk(vk: u32) -> bool {
    matches!(vk, x if x == VK_MENU as u32 || x == VK_LMENU as u32 || x == VK_RMENU as u32)
}

fn is_shift_vk(vk: u32) -> bool {
    matches!(vk, x if x == VK_SHIFT as u32 || x == VK_LSHIFT as u32 || x == VK_RSHIFT as u32)
}

fn is_win_vk(vk: u32) -> bool {
    matches!(vk, x if x == VK_LWIN as u32 || x == VK_RWIN as u32)
}

pub fn is_modifier_vk(vk: u32) -> bool {
    is_ctrl_vk(vk) || is_alt_vk(vk) || is_shift_vk(vk) || is_win_vk(vk)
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

fn matches_spec(spec: ShortcutSpec, vk: u32, mods: ModifierState) -> bool {
    spec.vk == vk
        && spec.ctrl == mods.ctrl
        && spec.alt == mods.alt
        && spec.shift == mods.shift
        && spec.win == mods.win
}

fn vk_releases_spec(spec: ShortcutSpec, vk: u32) -> bool {
    vk == spec.vk
        || (spec.ctrl && is_ctrl_vk(vk))
        || (spec.alt && is_alt_vk(vk))
        || (spec.shift && is_shift_vk(vk))
        || (spec.win && is_win_vk(vk))
}

pub fn process_key_transition(
    state: &mut HookState,
    vk: u32,
    is_key_down: bool,
    mods: ModifierState,
) -> KeyTransitionResult {
    if is_key_down {
        if state.capture_mode {
            if is_modifier_vk(vk) {
                return KeyTransitionResult {
                    event: None,
                    suppress: false,
                };
            }
            state.capture_mode = false;
            if vk == VK_ESCAPE as u32 {
                return KeyTransitionResult {
                    event: None,
                    suppress: false,
                };
            }
            let captured = format_shortcut(&ShortcutSpec {
                ctrl: mods.ctrl,
                alt: mods.alt,
                shift: mods.shift,
                win: mods.win,
                vk,
            });
            return KeyTransitionResult {
                event: Some(HookEvent::ShortcutCaptured(captured)),
                suppress: true,
            };
        }

        if let Some(ptt) = state.config.push_to_talk {
            if matches_spec(ptt, vk, mods) {
                if !state.ptt_active {
                    state.ptt_active = true;
                    return KeyTransitionResult {
                        event: Some(HookEvent::PushToTalkDown),
                        suppress: true,
                    };
                }
                return KeyTransitionResult {
                    event: None,
                    suppress: true,
                };
            } else if state.ptt_active && vk == ptt.vk {
                return KeyTransitionResult {
                    event: None,
                    suppress: true,
                };
            }
        }

        if let Some(toggle) = state.config.toggle {
            if matches_spec(toggle, vk, mods) {
                if !state.toggle_held {
                    state.toggle_held = true;
                    return KeyTransitionResult {
                        event: Some(HookEvent::ToggleTriggered),
                        suppress: true,
                    };
                }
                return KeyTransitionResult {
                    event: None,
                    suppress: true,
                };
            }
        }

        if state.recording_active {
            if let Some(cancel) = state.config.cancel {
                if matches_spec(cancel, vk, mods) {
                    state.ptt_active = false;
                    return KeyTransitionResult {
                        event: Some(HookEvent::CancelTriggered),
                        suppress: true,
                    };
                }
            }
        }

        if let Some(cm) = state.config.change_mode {
            if matches_spec(cm, vk, mods) {
                if !state.change_mode_held {
                    state.change_mode_held = true;
                    return KeyTransitionResult {
                        event: Some(HookEvent::ChangeModeTriggered),
                        suppress: true,
                    };
                }
                return KeyTransitionResult {
                    event: None,
                    suppress: true,
                };
            }
        }

        return KeyTransitionResult {
            event: None,
            suppress: false,
        };
    }

    if let Some(toggle) = state.config.toggle {
        if state.toggle_held && vk_releases_spec(toggle, vk) {
            state.toggle_held = false;
        }
    }
    if let Some(cm) = state.config.change_mode {
        if state.change_mode_held && vk_releases_spec(cm, vk) {
            state.change_mode_held = false;
        }
    }

    if state.ptt_active {
        if let Some(ptt) = state.config.push_to_talk {
            if vk_releases_spec(ptt, vk) {
                state.ptt_active = false;
                return KeyTransitionResult {
                    event: Some(HookEvent::PushToTalkUp),
                    suppress: !is_modifier_vk(vk),
                };
            }
        }
    }

    KeyTransitionResult {
        event: None,
        suppress: false,
    }
}

struct HookContext {
    state: Mutex<HookState>,
    tx: mpsc::Sender<HookEvent>,
}

static ACTIVE_HOOK: Mutex<Option<Arc<HookContext>>> = Mutex::new(None);

unsafe fn is_key_down_async(vk: u16) -> bool {
    GetAsyncKeyState(vk as i32) < 0
}

unsafe fn current_modifier_state(alt_flag_down: bool) -> ModifierState {
    ModifierState {
        ctrl: is_key_down_async(VK_CONTROL)
            || is_key_down_async(VK_LCONTROL)
            || is_key_down_async(VK_RCONTROL),
        alt: alt_flag_down
            || is_key_down_async(VK_MENU)
            || is_key_down_async(VK_LMENU)
            || is_key_down_async(VK_RMENU),
        shift: is_key_down_async(VK_SHIFT)
            || is_key_down_async(VK_LSHIFT)
            || is_key_down_async(VK_RSHIFT),
        win: is_key_down_async(VK_LWIN) || is_key_down_async(VK_RWIN),
    }
}

unsafe extern "system" fn low_level_keyboard_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    if n_code < 0 {
        return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
    }

    let msg_id = w_param as u32;
    let is_key_down = match msg_id {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param),
    };

    if l_param == 0 {
        return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
    }
    let kb = &*(l_param as *const KBDLLHOOKSTRUCT);
    if (kb.flags & LLKHF_INJECTED) != 0 {
        return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
    }

    let ctx_opt = ACTIVE_HOOK.lock().ok().and_then(|g| g.as_ref().cloned());
    let Some(ctx) = ctx_opt else {
        return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
    };

    let alt_down = is_key_down && (kb.flags & LLKHF_ALTDOWN) != 0;
    let mods = current_modifier_state(alt_down);

    let res = {
        let Ok(mut st) = ctx.state.lock() else {
            return CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param);
        };
        process_key_transition(&mut st, kb.vkCode, is_key_down, mods)
    };

    if let Some(ev) = res.event {
        let _ = ctx.tx.send(ev);
    }

    if res.suppress {
        1
    } else {
        CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param)
    }
}

pub struct KeyboardHookManager {
    ctx: Arc<HookContext>,
    thread_id: Arc<AtomicU32>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl KeyboardHookManager {
    pub fn start(config: ShortcutConfig, tx: mpsc::Sender<HookEvent>) -> Result<Self, String> {
        let ctx = Arc::new(HookContext {
            state: Mutex::new(HookState::new(config)),
            tx,
        });
        let thread_id = Arc::new(AtomicU32::new(0));

        let ctx_thread = Arc::clone(&ctx);
        let tid_thread = Arc::clone(&thread_id);
        let (startup_tx, startup_rx) = mpsc::channel::<Result<(), String>>();

        let handle = thread::Builder::new()
            .name("localdictate-kb-hook".to_string())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                tid_thread.store(tid, Ordering::SeqCst);

                let mut msg: MSG = std::mem::zeroed();
                let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);

                if let Ok(mut slot) = ACTIVE_HOOK.lock() {
                    *slot = Some(Arc::clone(&ctx_thread));
                }

                let hinst: HINSTANCE = GetModuleHandleW(std::ptr::null());
                let hook: HHOOK =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinst, 0);
                if hook.is_null() {
                    let err = GetLastError();
                    if let Ok(mut slot) = ACTIVE_HOOK.lock() {
                        if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &ctx_thread)) {
                            *slot = None;
                        }
                    }
                    tid_thread.store(0, Ordering::SeqCst);
                    let _ = startup_tx.send(Err(format!(
                        "SetWindowsHookExW(WH_KEYBOARD_LL) failed (error={err})"
                    )));
                    return;
                }

                let _ = startup_tx.send(Ok(()));

                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = UnhookWindowsHookEx(hook);
                if let Ok(mut slot) = ACTIVE_HOOK.lock() {
                    if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &ctx_thread)) {
                        *slot = None;
                    }
                }
                tid_thread.store(0, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed spawning keyboard hook thread: {e}"))?;

        match startup_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self {
                ctx,
                thread_id,
                thread: Mutex::new(Some(handle)),
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let tid = thread_id.load(Ordering::SeqCst);
                if tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_QUIT, 0, 0);
                    }
                }
                let _ = handle.join();
                Err("Keyboard hook thread failed to start in time".to_string())
            }
        }
    }

    pub fn set_recording_active(&self, active: bool) {
        if let Ok(mut st) = self.ctx.state.lock() {
            st.recording_active = active;
            if !active {
                st.ptt_active = false;
            }
        }
    }

    pub fn begin_shortcut_capture(&self) {
        if let Ok(mut st) = self.ctx.state.lock() {
            st.capture_mode = true;
        }
    }

    pub fn cancel_shortcut_capture(&self) {
        if let Ok(mut st) = self.ctx.state.lock() {
            st.capture_mode = false;
        }
    }

    pub fn update_shortcuts(&self, cfg: ShortcutConfig) {
        if let Ok(mut st) = self.ctx.state.lock() {
            st.config = cfg;
            st.ptt_active = false;
            st.toggle_held = false;
            st.change_mode_held = false;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    fn mods(ctrl: bool, alt: bool, shift: bool, win: bool) -> ModifierState {
        ModifierState {
            ctrl,
            alt,
            shift,
            win,
        }
    }

    #[test]
    fn parse_and_format_shortcuts() {
        let _ = size_of::<KBDLLHOOKSTRUCT>();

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

        assert!(parse_shortcut("").is_err());
        assert!(parse_shortcut("ctrl+shift").is_err());
        assert!(parse_shortcut("ctrl+a+b").is_err());
        assert!(parse_shortcut("f13").is_err());
    }

    #[test]
    fn ptt_press_repeat_and_release_transitions() {
        let cfg = ShortcutConfig::from_strings("ctrl+space", "ctrl+shift+space", "esc", "ctrl+alt+k").unwrap();
        let mut st = HookState::new(cfg);

        // Unrelated key passes through.
        let r = process_key_transition(&mut st, b'A' as u32, true, mods(false, false, false, false));
        assert_eq!(r, KeyTransitionResult { event: None, suppress: false });

        // Press Ctrl+Space -> Down + suppressed.
        let r = process_key_transition(&mut st, VK_SPACE as u32, true, mods(true, false, false, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::PushToTalkDown),
                suppress: true
            }
        );
        assert!(st.ptt_active);

        // Auto-repeat Space while holding -> suppressed, no duplicate Down event.
        let r = process_key_transition(&mut st, VK_SPACE as u32, true, mods(true, false, false, false));
        assert_eq!(r, KeyTransitionResult { event: None, suppress: true });

        // Release Space -> Up + suppressed.
        let r = process_key_transition(&mut st, VK_SPACE as u32, false, mods(true, false, false, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::PushToTalkUp),
                suppress: true
            }
        );
        assert!(!st.ptt_active);

        // Press again and release via Ctrl modifier instead of Space -> Up, modifier release not swallowed.
        let r = process_key_transition(&mut st, VK_SPACE as u32, true, mods(true, false, false, false));
        assert_eq!(r.event, Some(HookEvent::PushToTalkDown));
        let r = process_key_transition(&mut st, VK_LCONTROL as u32, false, mods(false, false, false, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::PushToTalkUp),
                suppress: false
            }
        );
        assert!(!st.ptt_active);
    }

    #[test]
    fn single_key_period_ptt_suppresses_repeats() {
        let cfg = ShortcutConfig::from_strings(".", "ctrl+shift+space", "esc", "").unwrap();
        let mut st = HookState::new(cfg);

        let r1 = process_key_transition(&mut st, VK_OEM_PERIOD as u32, true, mods(false, false, false, false));
        assert_eq!(r1.event, Some(HookEvent::PushToTalkDown));
        assert!(r1.suppress);

        let r2 = process_key_transition(&mut st, VK_OEM_PERIOD as u32, true, mods(false, false, false, false));
        assert_eq!(r2, KeyTransitionResult { event: None, suppress: true });

        let r3 = process_key_transition(&mut st, VK_OEM_PERIOD as u32, false, mods(false, false, false, false));
        assert_eq!(r3.event, Some(HookEvent::PushToTalkUp));
        assert!(r3.suppress);
    }

    #[test]
    fn toggle_cancel_and_change_mode_transitions() {
        let cfg = ShortcutConfig::default();
        let mut st = HookState::new(cfg);

        // Esc when not recording MUST NOT trigger or suppress.
        let r = process_key_transition(&mut st, VK_ESCAPE as u32, true, mods(false, false, false, false));
        assert_eq!(r, KeyTransitionResult { event: None, suppress: false });

        // Toggle shortcut triggers once and suppresses repeat until released.
        let r = process_key_transition(&mut st, VK_SPACE as u32, true, mods(true, false, true, false));
        assert_eq!(r.event, Some(HookEvent::ToggleTriggered));
        assert!(r.suppress);

        let r_rep = process_key_transition(&mut st, VK_SPACE as u32, true, mods(true, false, true, false));
        assert_eq!(r_rep, KeyTransitionResult { event: None, suppress: true });

        let _ = process_key_transition(&mut st, VK_SPACE as u32, false, mods(true, false, true, false));

        // Esc when recording MUST trigger CancelTriggered and suppress.
        st.recording_active = true;
        let r = process_key_transition(&mut st, VK_ESCAPE as u32, true, mods(false, false, false, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::CancelTriggered),
                suppress: true
            }
        );
        st.recording_active = false;

        // Change mode shortcut.
        let r = process_key_transition(&mut st, b'K' as u32, true, mods(true, true, false, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::ChangeModeTriggered),
                suppress: true
            }
        );
    }

    #[test]
    fn shortcut_capture_mode_ignores_modifiers_and_cancels_on_esc() {
        let mut st = HookState::new(ShortcutConfig::default());
        st.capture_mode = true;

        // Lone Ctrl down does not capture.
        let r = process_key_transition(&mut st, VK_LCONTROL as u32, true, mods(true, false, false, false));
        assert_eq!(r, KeyTransitionResult { event: None, suppress: false });
        assert!(st.capture_mode);

        // Esc cancels capture cleanly without suppressing.
        let r = process_key_transition(&mut st, VK_ESCAPE as u32, true, mods(false, false, false, false));
        assert_eq!(r, KeyTransitionResult { event: None, suppress: false });
        assert!(!st.capture_mode);

        // Capture a real combo.
        st.capture_mode = true;
        let r = process_key_transition(&mut st, b'D' as u32, true, mods(true, false, true, false));
        assert_eq!(
            r,
            KeyTransitionResult {
                event: Some(HookEvent::ShortcutCaptured("ctrl+shift+d".to_string())),
                suppress: true
            }
        );
        assert!(!st.capture_mode);
    }

    #[test]
    fn hook_manager_start_and_stop_lifecycle() {
        let (tx, _rx) = mpsc::channel();
        let mgr = KeyboardHookManager::start(ShortcutConfig::default(), tx).unwrap();
        mgr.set_recording_active(true);
        mgr.begin_shortcut_capture();
        mgr.cancel_shortcut_capture();
        mgr.update_shortcuts(ShortcutConfig::default());
        mgr.set_recording_active(false);
        mgr.stop();
    }
}
