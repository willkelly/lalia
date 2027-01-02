//! The desktop launcher creates the job and the AppContainer before the
//! first instruction. Refuse direct execution outside an AppContainer.
#[cfg(not(feature = "installed"))]
use win_custody::{Process, ProcessAccess};

use super::refuse;

#[path = "dynamic_code.rs"]
mod dynamic_code;
#[cfg(feature = "installed")]
#[path = "protected.rs"]
mod protected;
#[cfg(feature = "installed")]
pub use protected::enter;

pub fn stop(code: i32) -> ! {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
    }
    // SAFETY: the pseudo-handle denotes this process and needs no close.
    // Terminating ourselves is synchronous. Never run exit handlers in
    // the global allocator, even if the call unexpectedly returns.
    unsafe {
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    std::process::abort()
}

#[cfg(not(feature = "installed"))]
pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    dynamic_code::forbid();
    let worker = Process::open(std::process::id(), ProcessAccess::QueryLimited)?;
    if !worker.is_app_container()? {
        return Err("worker requires an AppContainer".into());
    }
    Ok(())
}
