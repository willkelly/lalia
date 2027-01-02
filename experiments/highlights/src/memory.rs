//! The memory ceiling of the Mac worker. The kernel compares RLIMIT_AS with
//! everything the process has mapped (XNU `vm_map_enter`, macOS 12 and later).
//! The shared system libraries alone are far above any useful number, so the
//! 256 MiB of the other systems are what the worker may still add. What
//! `sandbox_init` maps for itself afterwards comes out of them too.
use super::refuse;
use std::io;
use std::ptr::{from_mut, null_mut};

const LIMIT: usize = 256 << 20;

/// Only the error for a full address space counts.
fn refused(size: usize) -> bool {
    // SAFETY: a fresh private mapping. Nothing reads or writes it.
    unsafe {
        let page = libc::mmap(
            null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );
        if page == libc::MAP_FAILED {
            return io::Error::last_os_error().raw_os_error() == Some(libc::ENOMEM);
        }
        libc::munmap(page, size);
    }
    false
}

/// Call with one thread, so that nothing is mapped between the two steps.
fn ceiling() -> io::Result<()> {
    // SAFETY: integers only, and the kernel fills in the numbers of our own
    // process.
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(size_of_val(&info)).map_err(io::Error::other)?;
    let read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            from_mut(&mut info).cast(),
            size,
        )
    };
    if read != size {
        return Err(io::Error::last_os_error());
    }
    let more = libc::rlim_t::try_from(LIMIT).map_err(io::Error::other)?;
    let limit = info.pti_virtual_size + more;
    let bound = libc::rlimit {
        rlim_cur: limit,
        rlim_max: limit,
    };
    // SAFETY: the limit of our own process, from a complete structure.
    let set = unsafe { libc::setrlimit(libc::RLIMIT_AS, &bound) } == 0;
    if !set || !refused(LIMIT + 1) {
        return Err(io::Error::other("the memory ceiling is not in force"));
    }
    Ok(())
}

pub fn enforce() {
    if ceiling().is_err() {
        refuse(92)
    }
}

#[test]
fn memory_is_refused_only_above_the_ceiling() {
    const CHILD: &str = "LALIA_TEST_CEILING";
    // The hard limit cannot be raised again. Never set it in the test runner.
    if let Some(step) = std::env::var_os(CHILD) {
        if step == "twice" {
            ceiling().unwrap();
            // SAFETY: a fresh private mapping, kept until the process ends.
            let more = unsafe {
                libc::mmap(
                    null_mut(),
                    LIMIT / 4,
                    libc::PROT_READ,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            assert_ne!(more, libc::MAP_FAILED);
            // The new ceiling would be above the hard one, so it must fail.
            enforce();
            std::process::exit(0);
        }
        std::process::exit(match ceiling() {
            Err(_) => 1,
            Ok(()) if refused(LIMIT / 2) => 2,
            Ok(()) => 0,
        });
    }
    assert!(!refused(LIMIT + 1), "probe passed without the ceiling");
    let (_, module) = module_path!().split_once("::").unwrap();
    let name = format!("{module}::memory_is_refused_only_above_the_ceiling");
    let code = |step| {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", &name]).env(CHILD, step);
        child.output().unwrap().status.code()
    };
    assert_eq!(code("once"), Some(0), "ceiling not in force");
    assert_eq!(
        code("twice"),
        Some(92),
        "a failed ceiling needs its own code"
    );
}
