//! Memory readers. Own-process PrivateUsage (not WorkingSet) and system available RAM.

use std::mem::size_of;
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub const MIB: u64 = 1024 * 1024;
/// Warn below this much available physical memory.
pub const WARN_AVAIL_BYTES: u64 = 1536 * MIB;
/// Hard floor: abort / defer below this.
pub const FLOOR_AVAIL_BYTES: u64 = 1024 * MIB;

/// Own-process committed private bytes (`PrivateUsage`).
pub fn private_bytes() -> u64 {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut _, pmc.cb) != 0 {
            pmc.PrivateUsage as u64
        } else {
            0
        }
    }
}

#[repr(C)]
struct MemStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page: u64,
    avail_page: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_ext_virtual: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalMemoryStatusEx(buf: *mut MemStatusEx) -> i32;
}

/// System-wide available physical memory (`ullAvailPhys`). 0 if the call fails.
pub fn available_phys_bytes() -> u64 {
    unsafe {
        let mut m: MemStatusEx = std::mem::zeroed();
        m.length = size_of::<MemStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            m.avail_phys
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_return_plausible_values() {
        assert!(private_bytes() > MIB);
        assert!(available_phys_bytes() > 0);
        let v: Vec<u8> = vec![1; 64 * MIB as usize];
        assert!(private_bytes() > 64 * MIB, "{}", v.len());
    }
}
