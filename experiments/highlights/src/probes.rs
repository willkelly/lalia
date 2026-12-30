//! Identical operations in the Mac worker and the unconfined test control.
use std::ffi::CStr;
use std::io;
use std::net::{Ipv4Addr, TcpStream};
use std::path::Path;
use std::ptr::{null, null_mut};

fn helper(path: &CStr) -> io::Result<()> {
    let mut pid = 0;
    let args = [
        path.as_ptr().cast_mut(),
        c"--probe".as_ptr().cast_mut(),
        null_mut(),
    ];
    // SAFETY: both null-terminated arrays and strings live through spawn.
    let result = unsafe {
        libc::posix_spawn(
            &mut pid,
            path.as_ptr(),
            null(),
            null(),
            args.as_ptr(),
            [null_mut()].as_ptr(),
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    let mut status = 0;
    // Never count a failure *after* successful creation as a denial.
    if unsafe { libc::waitpid(pid, &mut status, 0) } != pid || status != 0 {
        return Err(io::Error::other("helper failed"));
    }
    Ok(())
}

pub fn attempts(dir: &Path, port: u16, exe: &CStr) -> [io::Result<()>; 4] {
    [
        std::fs::read(dir.join("known")).and_then(|b| {
            if b == b"K" {
                Ok(())
            } else {
                Err(io::ErrorKind::InvalidData.into())
            }
        }),
        std::fs::File::create_new(dir.join("neighbour")).map(drop),
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map(drop),
        helper(exe),
    ]
}

pub fn denied(results: &[io::Result<()>; 4]) -> bool {
    results.iter().all(
        |r| matches!(r, Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES))),
    )
}
