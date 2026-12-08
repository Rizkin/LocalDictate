use std::mem::size_of;
use std::sync::{
    atomic::{AtomicU32, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, GlobalFree, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_CONTROL,
    VK_OEM_PERIOD, VK_V,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, LoadIconW, CreateIconFromResourceEx, GetSystemMetrics, SM_CXICON, LR_DEFAULTCOLOR,
    PostQuitMessage, PostThreadMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, TranslateMessage, UnregisterClassW, GWLP_USERDATA, HICON, IDI_APPLICATION,
    MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_QUIT, WM_RBUTTONUP, WM_USER, WNDCLASSW,
};

const WM_TRAYICON: u32 = WM_USER + 20;
const CMD_OPEN_SETTINGS: usize = 1000;
const CMD_TOGGLE: usize = 1001;
const CMD_EXIT: usize = 1002;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const APP_ICON_ICO: &[u8] = include_bytes!("../assets/localdictate.ico");

/// Picks the image in an .ico file closest to `size` px. Returns (offset, length).
fn pick_ico_image(ico: &[u8], size: u32) -> Option<(usize, usize)> {
    let u16_at = |i: usize| ico.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |i: usize| ico.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = u16_at(4)? as usize;
    (0..count)
        .filter_map(|i| {
            let e = 6 + i * 16;
            let w = match *ico.get(e)? {
                0 => 256,
                w => w as u32,
            };
            let len = u32_at(e + 8)? as usize;
            let off = u32_at(e + 12)? as usize;
            (off + len <= ico.len()).then_some((w, off, len))
        })
        .min_by_key(|(w, _, _)| (w.abs_diff(size), u32::MAX - w))
        .map(|(_, off, len)| (off, len))
}

/// Builds the app icon from the .ico embedded in the exe, at the system's large-icon size.
pub fn load_app_hicon() -> HICON {
    unsafe {
        let size = GetSystemMetrics(SM_CXICON).max(16);
        if let Some((off, len)) = pick_ico_image(APP_ICON_ICO, size as u32) {
            let h = CreateIconFromResourceEx(
                APP_ICON_ICO.as_ptr().add(off),
                len as u32,
                1,
                0x0003_0000,
                size,
                size,
                LR_DEFAULTCOLOR,
            );
            if !h.is_null() {
                return h;
            }
        }
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn embedded_icon_has_every_common_size() {
        for size in [16, 24, 32, 48, 256] {
            let (off, len) = pick_ico_image(APP_ICON_ICO, size).expect("image");
            assert!(len > 0 && off + len <= APP_ICON_ICO.len());
        }
        assert!(pick_ico_image(b"not an icon", 32).is_none());
    }
}

pub fn parse_hotkey(spec: &str) -> Result<(u32, u32), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("hotkey spec must be a non-empty string".to_string());
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|p| p.trim().to_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("hotkey spec has no key".to_string());
    }

    let mut mods: u32 = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;

    for token in parts {
        match token.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" => mods |= MOD_WIN,
            other => {
                if vk.is_some() {
                    return Err(format!("multiple non-modifier keys in hotkey: {spec:?}"));
                }
                vk = Some(match other {
                    "SPACE" => 0x20,
                    "ENTER" => 0x0D,
                    "TAB" => 0x09,
                    "ESCAPE" | "ESC" => 0x1B,
                    "F1" => 0x70,
                    "F2" => 0x71,
                    "F3" => 0x72,
                    "F4" => 0x73,
                    "F5" => 0x74,
                    "F6" => 0x75,
                    "F7" => 0x76,
                    "F8" => 0x77,
                    "F9" => 0x78,
                    "F10" => 0x79,
                    "F11" => 0x7A,
                    "F12" => 0x7B,
                    "." | "PERIOD" | "DOT" => VK_OEM_PERIOD as u32,
                    s if s.len() == 1 => {
                        let b = s.as_bytes()[0];
                        if b.is_ascii_uppercase() || b.is_ascii_digit() {
                            b as u32
                        } else {
                            return Err(format!("unsupported hotkey token: {other:?}"));
                        }
                    }
                    _ => return Err(format!("unsupported hotkey token: {other:?}")),
                });
            }
        }
    }

    let key = vk.ok_or_else(|| format!("hotkey spec missing primary key: {spec:?}"))?;
    Ok((mods, key))
}

pub type Callback = Arc<dyn Fn() + Send + Sync>;

pub struct GlobalHotkeyListener {
    pub hotkey: String,
    pub modifiers: u32,
    pub vk: u32,
    pub hotkey_id: i32,
    callback: Callback,
    thread_id: Arc<AtomicU32>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl GlobalHotkeyListener {
    pub fn new(hotkey: &str, callback: Callback, hotkey_id: i32) -> Result<Self, String> {
        let (modifiers, vk) = parse_hotkey(hotkey)?;
        Ok(Self {
            hotkey: hotkey.to_string(),
            modifiers,
            vk,
            hotkey_id,
            callback,
            thread_id: Arc::new(AtomicU32::new(0)),
            thread: Mutex::new(None),
        })
    }

    pub fn start(&self) -> Result<(), String> {
        let mut guard = self.thread.lock().map_err(|_| "Hotkey lock poisoned".to_string())?;
        if let Some(ref h) = *guard {
            if !h.is_finished() {
                return Ok(());
            }
        }

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let hk_str = self.hotkey.clone();
        let mods = self.modifiers;
        let vk = self.vk;
        let hk_id = self.hotkey_id;
        let cb = Arc::clone(&self.callback);
        let tid_ref = Arc::clone(&self.thread_id);

        let handle = thread::Builder::new()
            .name("localdictate-hotkey".to_string())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                tid_ref.store(tid, Ordering::SeqCst);
                if RegisterHotKey(std::ptr::null_mut(), hk_id, mods, vk) == 0 {
                    let err = GetLastError();
                    tid_ref.store(0, Ordering::SeqCst);
                    let _ = tx.send(Err(format!(
                        "RegisterHotKey failed for {hk_str:?} (error={err})"
                    )));
                    return;
                }
                let _ = tx.send(Ok(()));

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam as i32 == hk_id {
                        cb();
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = UnregisterHotKey(std::ptr::null_mut(), hk_id);
                tid_ref.store(0, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed spawning hotkey thread: {e}"))?;

        *guard = Some(handle);
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(res) => res,
            Err(_) => Err("Hotkey listener failed to start in time".to_string()),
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

impl Drop for GlobalHotkeyListener {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn get_clipboard_text() -> Result<String, String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(format!("OpenClipboard failed (error={})", GetLastError()));
        }
        let _guard = ClipboardGuard;
        let handle = GetClipboardData(CF_UNICODETEXT as u32);
        if handle.is_null() {
            return Ok(String::new());
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            return Ok(String::new());
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(handle);
        Ok(text)
    }
}

pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    let wide = to_wide(text);
    let byte_len = wide.len() * size_of::<u16>();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(format!("OpenClipboard failed (error={})", GetLastError()));
        }
        let _guard = ClipboardGuard;
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            return Err(format!("GlobalAlloc failed (error={})", GetLastError()));
        }
        let locked = GlobalLock(hmem) as *mut u16;
        if locked.is_null() {
            let _ = GlobalFree(hmem);
            return Err(format!("GlobalLock failed (error={})", GetLastError()));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT as u32, hmem).is_null() {
            let err = GetLastError();
            let _ = GlobalFree(hmem);
            return Err(format!("SetClipboardData failed (error={err})"));
        }
        Ok(())
    }
}

fn build_ctrl_v_events() -> [INPUT; 4] {
    let mk = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    [
        mk(VK_CONTROL, 0),
        mk(VK_V, 0),
        mk(VK_V, KEYEVENTF_KEYUP),
        mk(VK_CONTROL, KEYEVENTF_KEYUP),
    ]
}

pub fn send_ctrl_v() -> Result<(), String> {
    let events = build_ctrl_v_events();
    let sent = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != events.len() as u32 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "SendInput sent {sent} of {} events (error={err})",
            events.len()
        ));
    }
    Ok(())
}

pub fn paste_text(
    text: &str,
    preserve_clipboard: bool,
    settle_ms: u64,
    async_restore: bool,
) -> Result<(), String> {
    let prior = if preserve_clipboard {
        Some(get_clipboard_text().unwrap_or_default())
    } else {
        None
    };

    set_clipboard_text(text)?;
    if settle_ms > 0 {
        thread::sleep(Duration::from_millis(settle_ms));
    }
    if let Err(err) = send_ctrl_v() {
        if let Some(ref p) = prior {
            if settle_ms > 0 {
                thread::sleep(Duration::from_millis(settle_ms.max(50)));
            }
            let _ = set_clipboard_text(p);
        }
        return Err(err);
    }

    if let Some(p) = prior {
        if async_restore {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(120));
                let _ = set_clipboard_text(&p);
            });
        } else {
            thread::sleep(Duration::from_millis(100));
            let _ = set_clipboard_text(&p);
        }
    }
    Ok(())
}

struct TrayCallbacks {
    on_toggle: Option<Callback>,
    on_open_settings: Option<Callback>,
    on_exit: Option<Callback>,
}

pub struct SystemTrayIcon {
    tooltip: Mutex<String>,
    on_toggle: Option<Callback>,
    on_open_settings: Option<Callback>,
    on_exit: Option<Callback>,
    hwnd: Arc<AtomicUsize>,
    thread_id: Arc<AtomicU32>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl SystemTrayIcon {
    pub fn new(tooltip: &str, on_toggle: Option<Callback>, on_exit: Option<Callback>) -> Self {
        Self::new_with_settings(tooltip, on_toggle, None, on_exit)
    }

    pub fn new_with_settings(
        tooltip: &str,
        on_toggle: Option<Callback>,
        on_open_settings: Option<Callback>,
        on_exit: Option<Callback>,
    ) -> Self {
        Self {
            tooltip: Mutex::new(tooltip.chars().take(127).collect()),
            on_toggle,
            on_open_settings,
            on_exit,
            hwnd: Arc::new(AtomicUsize::new(0)),
            thread_id: Arc::new(AtomicU32::new(0)),
            thread: Mutex::new(None),
        }
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        let clipped: String = tooltip.chars().take(127).collect();
        if let Ok(mut guard) = self.tooltip.lock() {
            *guard = clipped.clone();
        }
        let hwnd_val = self.hwnd.load(Ordering::SeqCst);
        if hwnd_val == 0 {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd_val as HWND;
            nid.uID = 1;
            nid.uFlags = NIF_TIP;
            let wide = to_wide(&clipped);
            let copy_len = wide.len().min(nid.szTip.len());
            nid.szTip[..copy_len].copy_from_slice(&wide[..copy_len]);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn start(&self) -> Result<(), String> {
        let mut guard = self.thread.lock().map_err(|_| "Tray lock poisoned".to_string())?;
        if let Some(ref h) = *guard {
            if !h.is_finished() {
                return Ok(());
            }
        }

        let (tx, rx) = mpsc::channel::<()>();
        let initial_tip = self
            .tooltip
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "LocalDictate (Idle)".to_string());
        let on_toggle = self.on_toggle.clone();
        let on_open_settings = self.on_open_settings.clone();
        let on_exit = self.on_exit.clone();
        let hwnd_ref = Arc::clone(&self.hwnd);
        let tid_ref = Arc::clone(&self.thread_id);

        let handle = thread::Builder::new()
            .name("localdictate-tray".to_string())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                tid_ref.store(tid, Ordering::SeqCst);
                let hinst: HINSTANCE = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide(&format!("LocalDictateRustTray_{tid}"));

                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(tray_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let title = to_wide("LocalDictate");
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                );
                let cb_box = Box::new(TrayCallbacks {
                    on_toggle,
                    on_open_settings,
                    on_exit,
                });
                let cb_ptr = Box::into_raw(cb_box);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cb_ptr as isize);
                hwnd_ref.store(hwnd as usize, Ordering::SeqCst);

                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.uCallbackMessage = WM_TRAYICON;
                nid.hIcon = load_app_hicon();
                let wide_tip = to_wide(&initial_tip);
                let copy_len = wide_tip.len().min(nid.szTip.len());
                nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
                let _ = Shell_NotifyIconW(NIM_ADD, &nid);
                let _ = tx.send(());

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                hwnd_ref.store(0, Ordering::SeqCst);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(class_name.as_ptr(), hinst);
                drop(Box::from_raw(cb_ptr));
                tid_ref.store(0, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed spawning tray thread: {e}"))?;

        *guard = Some(handle);
        let _ = rx.recv_timeout(Duration::from_secs(2));
        Ok(())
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

impl Drop for SystemTrayIcon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn dispatch_async(cb_opt: &Option<Callback>, name: &str) {
    if let Some(cb) = cb_opt {
        let cb = Arc::clone(cb);
        let _ = thread::Builder::new().name(name.to_string()).spawn(move || cb());
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let cb_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayCallbacks;
    match msg {
        WM_TRAYICON => {
            if !cb_ptr.is_null() {
                let cbs = &*cb_ptr;
                let event = lparam as u32;
                if event == WM_LBUTTONUP {
                    if cbs.on_open_settings.is_some() {
                        dispatch_async(&cbs.on_open_settings, "localdictate-tray-open");
                    } else {
                        dispatch_async(&cbs.on_toggle, "localdictate-tray-toggle");
                    }
                } else if event == WM_RBUTTONUP {
                    let menu = CreatePopupMenu();
                    let label_open = to_wide("Open LocalDictate");
                    let label_toggle = to_wide("Toggle Dictation");
                    let label_exit = to_wide("Exit");
                    if cbs.on_open_settings.is_some() {
                        AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS, label_open.as_ptr());
                    }
                    AppendMenuW(menu, MF_STRING, CMD_TOGGLE, label_toggle.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_EXIT, label_exit.as_ptr());
                    let mut pt: POINT = std::mem::zeroed();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = TrackPopupMenu(
                        menu,
                        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        std::ptr::null(),
                    );
                    let _ = DestroyMenu(menu);
                }
            }
            0
        }
        WM_COMMAND => {
            if !cb_ptr.is_null() {
                let cbs = &*cb_ptr;
                let cmd = wparam & 0xFFFF;
                if cmd == CMD_OPEN_SETTINGS {
                    dispatch_async(&cbs.on_open_settings, "localdictate-tray-open");
                } else if cmd == CMD_TOGGLE {
                    dispatch_async(&cbs.on_toggle, "localdictate-tray-toggle");
                } else if cmd == CMD_EXIT {
                    PostQuitMessage(0);
                    dispatch_async(&cbs.on_exit, "localdictate-tray-exit");
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win64_input_sizeof_and_hotkeys() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<INPUT>(), 40);

        assert_eq!(parse_hotkey("ctrl+shift+space").unwrap(), (MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 0x20));
        assert_eq!(parse_hotkey(".").unwrap(), (MOD_NOREPEAT, VK_OEM_PERIOD as u32));
        assert_eq!(parse_hotkey("period").unwrap(), (MOD_NOREPEAT, VK_OEM_PERIOD as u32));
        assert_eq!(parse_hotkey("dot").unwrap(), (MOD_NOREPEAT, VK_OEM_PERIOD as u32));
        assert_eq!(parse_hotkey("ctrl+.").unwrap(), (MOD_NOREPEAT | MOD_CONTROL, VK_OEM_PERIOD as u32));
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("ctrl+shift").is_err());

        let ev = build_ctrl_v_events();
        assert_eq!(ev.len(), 4);
    }

    #[test]
    fn hotkey_and_tray_lifecycle() {
        let cb: Callback = Arc::new(|| {});
        let hk = GlobalHotkeyListener::new("ctrl+alt+f12", cb, 9223).unwrap();
        let _ = hk.start();
        hk.stop();

        let tray = SystemTrayIcon::new("LocalDictate Rust Test", None, None);
        tray.start().unwrap();
        tray.update_tooltip("LocalDictate (Recording)");
        tray.stop();
    }
}
