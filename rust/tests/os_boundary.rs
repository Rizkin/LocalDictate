//! Real-OS tests: global hotkeys via `SendInput`, paste into a native EDIT control.
//!
//! These need an interactive, unlocked desktop, so they are `#[ignore]`d. Run:
//! `cargo test --manifest-path rust/Cargo.toml --test os_boundary -- --ignored --test-threads=1`

#![cfg(windows)]

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use localdictate::hotkey_hook::{HookEvent, KeyboardHookManager, ShortcutConfig};
use localdictate::platform::{get_clipboard_text, paste_text, set_clipboard_text};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, VK_CONTROL, VK_F9, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, PostThreadMessageW, SendMessageW, SetForegroundWindow,
    TranslateMessage, ES_AUTOHSCROLL, MSG, WM_GETTEXT, WM_QUIT, WS_BORDER, WS_CHILD,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    let n = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    assert_eq!(n, inputs.len() as u32, "SendInput injected {n} of {} events", inputs.len());
}

#[test]
#[ignore = "needs an interactive, unlocked desktop"]
fn real_hotkey_press_fires_push_to_talk_down_and_up() {
    // Unusual shortcut; the running tray app only uses ctrl+space, ctrl+shift+space, esc, ctrl+alt+k.
    let cfg = ShortcutConfig::from_strings("ctrl+alt+shift+f9", "", "", "").unwrap();
    let (tx, rx) = mpsc::channel();
    let mgr = KeyboardHookManager::start(cfg, tx).expect("start hotkey manager");

    let (ctrl, alt, shift, f9) = (VK_CONTROL, VK_MENU, VK_SHIFT, VK_F9);
    send(&[key(ctrl, false), key(alt, false), key(shift, false), key(f9, false)]);

    let down = rx.recv_timeout(Duration::from_secs(2));
    // Hold the chord until the Down event is seen so release polling has something to observe.
    thread::sleep(Duration::from_millis(100));
    send(&[key(f9, true), key(shift, true), key(alt, true), key(ctrl, true)]);
    assert_eq!(down, Ok(HookEvent::PushToTalkDown), "no PushToTalkDown within 2s of real key press");

    let up = rx.recv_timeout(Duration::from_secs(2));
    assert_eq!(up, Ok(HookEvent::PushToTalkUp), "no PushToTalkUp within 2s of real key release");
    mgr.stop();
}

/// A visible top-level window with a focused child EDIT, on its own message-pumping thread.
struct EditWindow {
    edit: usize,
    thread_id: u32,
    join: Option<thread::JoinHandle<()>>,
}

impl EditWindow {
    fn open() -> Self {
        let (tx, rx) = mpsc::channel::<Result<(usize, u32), String>>();
        let join = thread::spawn(move || unsafe {
            let tid = GetCurrentThreadId();
            let top = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("os_boundary").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                100,
                100,
                500,
                200,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL as u32,
                10,
                10,
                400,
                30,
                top,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if top.is_null() || edit.is_null() {
                let _ = tx.send(Err("CreateWindowExW failed".into()));
                return;
            }
            // Windows refuses SetForegroundWindow from a background process. Workaround:
            // attach our input queue to the current foreground thread's, then ask again.
            let fg = GetForegroundWindow();
            let fg_tid = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, std::ptr::null_mut()) };
            let attached = fg_tid != 0 && fg_tid != tid && AttachThreadInput(tid, fg_tid, 1) != 0;
            SetForegroundWindow(top);
            SetFocus(edit);
            if attached {
                AttachThreadInput(tid, fg_tid, 0);
            }
            let _ = tx.send(Ok((edit as usize, tid)));

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            DestroyWindow(top);
        });
        let (edit, thread_id) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("window thread did not start")
            .expect("window creation");
        Self { edit, thread_id, join: Some(join) }
    }

    fn text(&self) -> String {
        let mut buf = [0u16; 512];
        let n = unsafe {
            SendMessageW(self.edit as HWND, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)
        };
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn is_foreground(&self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            GetWindowThreadProcessId(fg, std::ptr::null_mut()) == self.thread_id
        }
    }
}

impl Drop for EditWindow {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[test]
#[ignore = "needs an interactive, unlocked desktop"]
fn real_paste_lands_in_focused_edit_and_restores_clipboard() {
    let sentinel = format!("clipboard-before-{}", std::process::id());
    set_clipboard_text(&sentinel).expect("seed clipboard");

    let win = EditWindow::open();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !win.is_foreground() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(win.is_foreground(), "test window could not take foreground (is the desktop locked?)");

    let pasted = format!("LocalDictate paste check {} ünï", std::process::id());
    // Called off the window thread, which keeps pumping so the EDIT can receive Ctrl+V.
    paste_text(&pasted, true, 30, false).expect("paste_text");

    let deadline = Instant::now() + Duration::from_secs(3);
    while win.text() != pasted && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(win.text(), pasted, "EDIT did not receive the pasted text");

    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        get_clipboard_text().expect("read clipboard"),
        sentinel,
        "clipboard was not restored after paste"
    );
}
