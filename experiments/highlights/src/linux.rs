//! Apply before reading even the component bytes. Single thread,
//! no subprocesses, paths, sockets or executable mappings.
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};
use std::collections::BTreeMap;
use std::io;

pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: one thread, no open Rust files yet. The only inherited
    // descriptors we use are the standard streams.
    unsafe {
        if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        for (resource, limit) in [(libc::RLIMIT_CORE, 0), (libc::RLIMIT_AS, 256 << 20)] {
            let bound = libc::rlimit {
                rlim_cur: limit,
                rlim_max: limit,
            };
            if libc::setrlimit(resource, &bound) != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        // A piped core collector can ignore RLIMIT_CORE. Disable dumps
        // after exec, before any input, and check before losing prctl.
        // Both operations take only integer arguments.
        let zero: libc::c_ulong = 0;
        if libc::prctl(libc::PR_SET_DUMPABLE, zero, zero, zero, zero) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        if libc::prctl(libc::PR_GET_DUMPABLE, zero, zero, zero, zero) != 0 {
            return Err(io::Error::other("could not verify that dumps are disabled").into());
        }
    }
    let mut allow: BTreeMap<_, _> = [
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_brk,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_futex,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
    ]
    .into_iter()
    .map(|call| (call, vec![]))
    .collect();
    for call in [libc::SYS_mmap, libc::SYS_mprotect] {
        let no_exec = SeccompCondition::new(
            2,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::MaskedEq(libc::PROT_EXEC.unsigned_abs().into()),
            0,
        )?;
        allow.insert(call, vec![SeccompRule::new(vec![no_exec])?]);
    }
    let program: BpfProgram = SeccompFilter::new(
        allow,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    seccompiler::apply_filter(&program)?;
    Ok(())
}

#[test]
fn denial_ends_the_process() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::Command;

    // Never install the worker's filter or resource limits in the test runner.
    let args = [
        "lalia-denial-child",
        "--exact",
        "sandbox::denial_ends_the_process",
        "--test-threads=1",
    ];
    if std::env::args_os().eq(args.map(std::ffi::OsStr::new)) {
        enter().unwrap();
        // SAFETY: the marker is one readable byte. getpid takes no arguments.
        // If it returns (even with EPERM), exit before any other system call.
        unsafe {
            libc::write(1, b"R".as_ptr().cast(), 1);
            libc::syscall(libc::SYS_getpid);
            libc::_exit(1);
        }
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .arg0(args[0])
        .args(&args[1..])
        .output()
        .unwrap();
    assert!(child.stdout.ends_with(b"R"), "filter did not become ready");
    assert_eq!(child.status.signal(), Some(libc::SIGSYS));
}
