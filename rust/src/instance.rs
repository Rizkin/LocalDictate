//! One running LocalDictate per Windows session.
//!
//! The first instance owns a named mutex. A second launch finds the mutex,
//! signals a named event so the first instance shows its Settings window,
//! and exits with [`ALREADY_RUNNING_EXIT_CODE`].

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

pub const ALREADY_RUNNING_EXIT_CODE: i32 = 3;

/// Base name for the kernel objects. Tests override it with
/// `LOCALDICTATE_INSTANCE_NAME` so they don't collide with a real running app.
pub fn instance_name() -> String {
    std::env::var("LOCALDICTATE_INSTANCE_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "LocalDictate".to_string())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn mutex_name(base: &str) -> Vec<u16> {
    wide(&format!("Local\\{base}.SingleInstance"))
}

fn show_event_name(base: &str) -> Vec<u16> {
    wide(&format!("Local\\{base}.ShowSettings"))
}

/// Held for the lifetime of the primary instance.
pub struct InstanceGuard {
    mutex: HANDLE,
    show_event: HANDLE,
}

// The handles are process-wide kernel objects; using them from any thread is fine.
unsafe impl Send for InstanceGuard {}
unsafe impl Sync for InstanceGuard {}

impl InstanceGuard {
    /// Returns `None` when another instance with the same name already runs.
    pub fn acquire(base: &str) -> Option<Self> {
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name(base).as_ptr());
            if mutex.is_null() {
                // Can't tell; don't block the user from starting the app.
                return Some(Self {
                    mutex,
                    show_event: std::ptr::null_mut(),
                });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                return None;
            }
            let show_event =
                CreateEventW(std::ptr::null(), 0, 0, show_event_name(base).as_ptr());
            Some(Self { mutex, show_event })
        }
    }

    /// Blocks up to `timeout_ms` for a "show yourself" request from a second launch.
    pub fn wait_for_show_request(&self, timeout_ms: u32) -> bool {
        if self.show_event.is_null() {
            std::thread::sleep(std::time::Duration::from_millis(timeout_ms as u64));
            return false;
        }
        unsafe { WaitForSingleObject(self.show_event, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.show_event.is_null() {
                CloseHandle(self.show_event);
            }
            if !self.mutex.is_null() {
                CloseHandle(self.mutex);
            }
        }
    }
}

/// Asks the running instance to show its Settings window. Returns false if none answered.
pub fn signal_running_instance(base: &str) -> bool {
    unsafe {
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, show_event_name(base).as_ptr());
        if ev.is_null() {
            return false;
        }
        let ok = SetEvent(ev) != 0;
        CloseHandle(ev);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(tag: &str) -> String {
        format!("LocalDictateTest.{tag}.{}", std::process::id())
    }

    #[test]
    fn second_acquire_fails_until_first_is_dropped() {
        let name = unique("acquire");
        let first = InstanceGuard::acquire(&name).expect("first instance");
        assert!(InstanceGuard::acquire(&name).is_none(), "second instance must be refused");
        drop(first);
        assert!(InstanceGuard::acquire(&name).is_some(), "lock must free after exit");
    }

    #[test]
    fn second_launch_wakes_the_first() {
        let name = unique("show");
        let first = InstanceGuard::acquire(&name).unwrap();
        assert!(!first.wait_for_show_request(0));
        assert!(signal_running_instance(&name));
        assert!(first.wait_for_show_request(1000));
        assert!(!first.wait_for_show_request(0), "event is auto-reset");
        drop(first);
        assert!(!signal_running_instance(&name));
    }
}
