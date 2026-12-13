//! Multi-Roblox: keep Roblox's singleton names owned by RAM so every launch opens a new client.
//!
//! Roblox refuses a second instance when the named objects "ROBLOX_singletonMutex" /
//! "ROBLOX_singletonEvent" already exist as *its* objects; a new client then hands its join
//! over to the running one, which swaps the old account out. Holding them as our own mutexes
//! stops Roblox from creating them. But when a Roblox client was already running when RAM
//! started, it has created "ROBLOX_singletonEvent" as an Event, `CreateMutexW` on that name
//! fails, and multi-instance silently breaks. In that case we close that one handle inside the
//! running Roblox processes (the client keeps playing) and claim the name ourselves.
//!
//! `ensure()` runs at startup and before every launch, so it also recovers later.

use std::ffi::c_void;
use std::sync::Mutex;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE};
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_DUP_HANDLE, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

const NAMES: [&str; 2] = ["ROBLOX_singletonMutex", "ROBLOX_singletonEvent"];

/// Handles we own (as isize so the static is Send). Index matches NAMES.
static HELD: Mutex<[isize; 2]> = Mutex::new([0, 0]);

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    fn NtQueryObject(handle: isize, class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
}

const SYSTEM_EXTENDED_HANDLE_INFORMATION: u32 = 64;
const OBJECT_NAME_INFORMATION: u32 = 1;
const OBJECT_TYPE_INFORMATION: u32 = 2;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

#[repr(C)]
struct HandleEntryEx {
    object: *mut c_void,
    pid: usize,
    handle: usize,
    access: u32,
    backtrace_index: u16,
    type_index: u16,
    attributes: u32,
    reserved: u32,
}

#[repr(C)]
struct UnicodeStr {
    length: u16,
    max_length: u16,
    buffer: *const u16,
}

fn create_mutex(name: &str) -> Option<isize> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let h = unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
    if h.is_null() { None } else { Some(h as isize) }
}

/// Make sure RAM owns both singleton names. Returns true when multi-instance is active.
pub fn ensure() -> bool {
    let mut held = HELD.lock().unwrap();
    let mut ok = true;
    for (i, name) in NAMES.iter().enumerate() {
        if held[i] != 0 {
            continue;
        }
        if let Some(h) = create_mutex(name) {
            held[i] = h;
            log::info!("Acquired {name}");
            continue;
        }
        // The name exists as another object type (Roblox's Event): take it back.
        let closed = close_in_roblox(name);
        log::warn!("{name} is held by a running Roblox client; closed {closed} handle(s)");
        match create_mutex(name) {
            Some(h) => {
                held[i] = h;
                log::info!("Acquired {name} after closing Roblox's handle");
            }
            None => {
                log::warn!("Failed to acquire {name}");
                ok = false;
            }
        }
    }
    if ok {
        log::info!("Multi-Roblox enabled");
    } else {
        log::warn!("Multi-Roblox may not work — not all singleton names acquired");
    }
    ok
}

fn is_roblox_pid(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok && String::from_utf16_lossy(&buf[..len as usize])
            .to_ascii_lowercase()
            .ends_with("\\robloxplayerbeta.exe")
    }
}

fn roblox_pids() -> Vec<u32> {
    let mut pids = vec![0u32; 4096];
    let mut needed = 0u32;
    unsafe {
        if !K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut needed).as_bool() {
            return Vec::new();
        }
    }
    pids.truncate(needed as usize / 4);
    pids.into_iter().filter(|&p| p != 0 && is_roblox_pid(p)).collect()
}

fn query_unicode(handle: isize, class: u32) -> Option<String> {
    let mut buf = vec![0u8; 2048];
    let mut ret = 0u32;
    let st = unsafe { NtQueryObject(handle, class, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut ret) };
    if st < 0 {
        return None;
    }
    // Both OBJECT_NAME_INFORMATION and OBJECT_TYPE_INFORMATION start with a UNICODE_STRING.
    let us = unsafe { &*(buf.as_ptr() as *const UnicodeStr) };
    if us.buffer.is_null() || us.length == 0 {
        return Some(String::new());
    }
    let s = unsafe { std::slice::from_raw_parts(us.buffer, us.length as usize / 2) };
    Some(String::from_utf16_lossy(s))
}

fn system_handles() -> Option<Vec<u8>> {
    let mut size: u32 = 1 << 20;
    for _ in 0..8 {
        let mut buf = vec![0u8; size as usize];
        let mut ret = 0u32;
        let st = unsafe {
            NtQuerySystemInformation(SYSTEM_EXTENDED_HANDLE_INFORMATION, buf.as_mut_ptr() as *mut c_void, size, &mut ret)
        };
        if st == STATUS_INFO_LENGTH_MISMATCH {
            size = ret.max(size * 2) + (1 << 16);
            continue;
        }
        return if st >= 0 { Some(buf) } else { None };
    }
    None
}

/// Close every handle named `\...\<name>` inside running RobloxPlayerBeta processes.
fn close_in_roblox(name: &str) -> usize {
    let pids = roblox_pids();
    if pids.is_empty() {
        return 0;
    }
    let Some(buf) = system_handles() else { return 0 };
    let count = unsafe { *(buf.as_ptr() as *const usize) };
    // SYSTEM_HANDLE_INFORMATION_EX: NumberOfHandles, Reserved, then entries.
    let entries = unsafe { buf.as_ptr().add(2 * std::mem::size_of::<usize>()) as *const HandleEntryEx };
    let max = (buf.len() - 2 * std::mem::size_of::<usize>()) / std::mem::size_of::<HandleEntryEx>();
    let suffix = format!("\\{name}");
    let me = unsafe { GetCurrentProcess() };
    let mut closed = 0;

    for &pid in &pids {
        let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, pid) }) else { continue };
        for i in 0..count.min(max) {
            let e = unsafe { &*entries.add(i) };
            if e.pid != pid as usize {
                continue;
            }
            let mut dup = HANDLE::default();
            let src = HANDLE(e.handle as *mut c_void);
            if unsafe { DuplicateHandle(proc_h, src, me, &mut dup, 0, false, DUPLICATE_SAME_ACCESS) }.is_err() {
                continue;
            }
            // Only events and mutants: querying names of other types (pipes) can block.
            let ty = query_unicode(dup.0 as isize, OBJECT_TYPE_INFORMATION).unwrap_or_default();
            let matches = (ty == "Event" || ty == "Mutant")
                && query_unicode(dup.0 as isize, OBJECT_NAME_INFORMATION)
                    .map(|n| n.ends_with(&suffix))
                    .unwrap_or(false);
            unsafe {
                let _ = CloseHandle(dup);
            }
            if matches {
                let mut ignored = HANDLE::default();
                let r = unsafe {
                    DuplicateHandle(proc_h, src, me, &mut ignored, 0, false, DUPLICATE_CLOSE_SOURCE)
                };
                if r.is_ok() {
                    unsafe {
                        let _ = CloseHandle(ignored);
                    }
                    closed += 1;
                }
            }
        }
        unsafe {
            let _ = CloseHandle(proc_h);
        }
    }
    closed
}

#[cfg(test)]
mod tests {
    /// Live check against a running Roblox client: `cargo test --lib multi_roblox -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn claims_names_from_running_roblox() {
        let ok = super::ensure();
        let held = *super::HELD.lock().unwrap();
        println!("ensure={ok} held={held:?}");
        assert!(ok);
        std::thread::sleep(std::time::Duration::from_secs(20));
    }
}
