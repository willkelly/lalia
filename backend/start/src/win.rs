use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessTimes(
        process: *mut c_void,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
}

fn created(process: *mut c_void) -> Option<u64> {
    let mut time = 0;
    // SAFETY: four separate, aligned FILETIME outputs, each eight bytes.
    let ok = unsafe { GetProcessTimes(process, &mut time, &mut 0, &mut 0, &mut 0) };
    (ok != 0).then_some(time)
}

/// Restart is requested just before exit. Wait for that process to
/// release its files, without holding the lock that other starts need.
pub fn after_parent() {
    let Some(pid) = std::env::var("LALIA_RESTART")
        .ok()
        .and_then(|s| s.parse().ok())
    else {
        return;
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const QUERY_LIMITED: u32 = 0x1000;
    // SAFETY: no pointers go in. A non-null result is ours to close.
    let raw = unsafe { OpenProcess(SYNCHRONIZE | QUERY_LIMITED, 0, pid) };
    if raw.is_null() {
        return; // Already gone.
    }
    // SAFETY: take sole ownership of the handle returned above.
    let parent = unsafe { OwnedHandle::from_raw_handle(raw) };
    // A recycled PID belongs to a process younger than the starter.
    // SAFETY: the pseudo-handle lives for this process.
    let this = unsafe { GetCurrentProcess() };
    if let (Some(before), Some(now)) = (created(parent.as_raw_handle()), created(this))
        && before < now
    {
        // SAFETY: the owned process handle stays live until the wait ends.
        unsafe { WaitForSingleObject(parent.as_raw_handle(), u32::MAX) };
    }
}
