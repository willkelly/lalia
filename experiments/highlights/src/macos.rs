//! Install Seatbelt after dyld has loaded the trusted worker and before
//! reading the component. Only the already open pipes are needed.
use std::ffi::{c_char, c_int};
use std::io;

// Both functions are exported by libSystem.
unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    let profile = c"(version 1) (deny default (with no-log))";
    let mut error = std::ptr::null_mut();
    // SAFETY: single thread, no Rust files open beyond the standard
    // streams. The NUL-terminated profile lives through the call; Seatbelt
    // owns the diagnostic until sandbox_free_error.
    unsafe {
        // A descriptor can be above today's soft limit. Enumerate the
        // actual descriptors and refuse a possibly truncated answer.
        let mut fds = [libc::proc_fdinfo {
            proc_fd: -1,
            proc_fdtype: 0,
        }; 256];
        let size = c_int::try_from(std::mem::size_of_val(&fds))?;
        let count = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            size,
        );
        if count <= 0 || count >= size || count % libc::PROC_PIDLISTFD_SIZE != 0 {
            return Err("cannot enumerate inherited descriptors".into());
        }
        for fd in &fds[..usize::try_from(count / libc::PROC_PIDLISTFD_SIZE)?] {
            if fd.proc_fd >= 3 && libc::close(fd.proc_fd) != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        let no_core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::setrlimit(libc::RLIMIT_CORE, &no_core) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        if sandbox_init(profile.as_ptr(), 0, &mut error) != 0 {
            if !error.is_null() {
                sandbox_free_error(error);
            }
            return Err("cannot install Seatbelt profile".into());
        }
    }
    Ok(())
}
