//! Install Seatbelt after dyld has loaded the trusted worker and before
//! reading the component. Only the already open pipes are needed.
#[cfg(any(test, feature = "installed"))]
#[path = "hardened.rs"]
mod hardened;
#[path = "memory.rs"]
mod memory;
#[path = "probes.rs"]
mod probes;
use super::refuse;
use std::ffi::{CString, c_char, c_int};
use std::io::{self, Read};
use std::os::fd::FromRawFd;
use std::path::PathBuf;

// Both functions are exported by libSystem.
unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

extern "C" fn fatal(signal: c_int) {
    super::stop(128 + signal)
}

fn signal_stack() -> io::Result<()> {
    // SAFETY: query this thread's stack. Rust may already have installed one.
    // Otherwise keep a private stack alive until process exit. Neither thread
    // returns to application code after the worker stops.
    unsafe {
        let mut stack: libc::stack_t = std::mem::zeroed();
        if libc::sigaltstack(std::ptr::null(), &mut stack) != 0 {
            return Err(io::Error::last_os_error());
        }
        if stack.ss_flags & libc::SS_DISABLE != 0 {
            let bytes = vec![0u8; 64 << 10].into_boxed_slice();
            stack.ss_size = bytes.len();
            stack.ss_sp = Box::leak(bytes).as_mut_ptr().cast();
            stack.ss_flags = 0;
            if libc::sigaltstack(&stack, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

fn fatal_signals() -> io::Result<()> {
    signal_stack()?;
    // SAFETY: process-wide installation precedes the lifetime thread.
    // The handler only calls _exit and never returns.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = fatal as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_ONSTACK;
        if libc::sigemptyset(&mut action.sa_mask) != 0 {
            return Err(io::Error::last_os_error());
        }
        for signal in [
            libc::SIGABRT,
            libc::SIGBUS,
            libc::SIGFPE,
            libc::SIGILL,
            libc::SIGSEGV,
            libc::SIGTRAP,
        ] {
            if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[test]
fn overflow_uses_signal_stack_on_github() {
    use std::process::Command;
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    const CHILD: &str = "LALIA_TEST_OVERFLOW";
    if std::env::var_os(CHILD).is_some() {
        #[inline(never)]
        fn consume(depth: usize) {
            let frame = [0u8; 4096];
            if std::hint::black_box(depth) > 0 {
                consume(depth - 1);
            }
            std::hint::black_box(&frame);
        }
        fatal_signals().unwrap();
        consume(65536);
        super::stop(1);
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sandbox::overflow_uses_signal_stack_on_github"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let code = child.status.code().expect("uncaught stack overflow");
    assert!(code == 128 + libc::SIGBUS || code == 128 + libc::SIGSEGV);
    assert!(child.stderr.is_empty());
}

pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os();
    let exe = CString::new(args.next().ok_or("helper")?.as_encoded_bytes())?;
    let life: c_int = args
        .next()
        .ok_or("lifetime")?
        .into_string()
        .map_err(|_| "fd")?
        .parse()?;
    let dir = PathBuf::from(args.next().ok_or("directory")?);
    let port: u16 = args
        .next()
        .ok_or("port")?
        .into_string()
        .map_err(|_| "port")?
        .parse()?;
    if args.next().is_some() || life < 3 || !dir.is_absolute() || port == 0 {
        return Err("invalid startup".into());
    }
    let profile = c"(version 1) (deny default)";
    let mut error = std::ptr::null_mut();
    // SAFETY: single thread, no Rust files open beyond the standard
    // streams. Keep only the dedicated lifetime reader. The profile
    // lives through the call; Seatbelt owns the diagnostic.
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
        let fds = &fds[..usize::try_from(count / libc::PROC_PIDLISTFD_SIZE)?];
        if !fds
            .iter()
            .any(|f| f.proc_fd == life && f.proc_fdtype == libc::PROX_FDTYPE_PIPE as u32)
            || libc::fcntl(life, libc::F_GETFL) & libc::O_ACCMODE != libc::O_RDONLY
            || libc::fcntl(life, libc::F_SETFD, libc::FD_CLOEXEC) != 0
        {
            return Err("missing lifetime reader".into());
        }
        for fd in fds {
            if fd.proc_fd >= 3 && fd.proc_fd != life && libc::close(fd.proc_fd) != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        fatal_signals()?;
        let no_core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::setrlimit(libc::RLIMIT_CORE, &no_core) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        memory::enforce();
        // Cargo signs the developer worker without the hardened runtime.
        #[cfg(feature = "installed")]
        hardened::require();
        if sandbox_init(profile.as_ptr(), 0, &mut error) != 0 {
            if !error.is_null() {
                sandbox_free_error(error);
            }
            return Err("cannot install Seatbelt profile".into());
        }
    }
    // SAFETY: the inherited reader was checked above and ownership is
    // transferred exactly once. Only the host retains a writer.
    let mut reader = unsafe { std::io::PipeReader::from_raw_fd(life) };
    let (armed, wait) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        if signal_stack().is_err() || armed.send(()).is_err() {
            super::stop(76);
        }
        super::stop(if matches!(reader.read(&mut [0]), Ok(0)) {
            71
        } else {
            76
        });
    })?;
    wait.recv()?;
    if !probes::denied(&probes::attempts(&dir, port, &exe)) {
        return Err("failed confinement check".into());
    }
    Ok(())
}
