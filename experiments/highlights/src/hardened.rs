//! No machine code of its own in the installed Mac worker. Its signature asks
//! for the hardened runtime and has no entitlements. The kernel then ends the
//! process when it runs a changed page and refuses `MAP_JIT`, the only other
//! way. Pulley interprets, so nothing here needs executable memory.
use super::refuse;
use std::io;
use std::ptr::null_mut;

/// Only the two errors for a program that may not ask count. Nothing is ever
/// written to the page or run.
fn refused() -> bool {
    const PAGE: usize = 16 << 10;
    // SAFETY: a fresh private mapping. Nothing reads, writes or runs it.
    unsafe {
        let page = libc::mmap(
            null_mut(),
            PAGE,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
            -1,
            0,
        );
        if page == libc::MAP_FAILED {
            let error = io::Error::last_os_error().raw_os_error();
            return matches!(error, Some(libc::EINVAL | libc::EPERM));
        }
        libc::munmap(page, PAGE);
    }
    false
}

/// Call before Seatbelt: the answer must come from the signature alone.
pub fn require() {
    if !refused() {
        refuse(93)
    }
}

/// Run one page that was writable before. Under the hardened runtime the
/// kernel ends the process here.
#[cfg(test)]
fn changed_page() -> io::Result<()> {
    // libkern/OSCacheControl.h, exported by libSystem.
    unsafe extern "C" {
        fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
    }
    const PAGE: usize = 16 << 10;
    // `ret`
    #[cfg(target_arch = "aarch64")]
    const CODE: [u8; 4] = 0xd65f_03c0_u32.to_le_bytes();
    #[cfg(target_arch = "x86_64")]
    const CODE: [u8; 1] = [0xc3];
    // SAFETY: a private page of our own with one whole function, which takes
    // and returns nothing.
    unsafe {
        let page = libc::mmap(
            null_mut(),
            PAGE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );
        if page == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        std::ptr::copy_nonoverlapping(CODE.as_ptr(), page.cast(), CODE.len());
        if libc::mprotect(page, PAGE, libc::PROT_READ | libc::PROT_EXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        sys_icache_invalidate(page, CODE.len());
        std::mem::transmute::<*mut libc::c_void, extern "C" fn()>(page)();
    }
    Ok(())
}

/// Removed when an assertion fails too.
#[cfg(test)]
struct Folder(std::path::PathBuf);

#[cfg(test)]
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn changed_pages_run_only_without_the_hardened_runtime() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, ExitStatus};
    const CHILD: &str = "LALIA_TEST_HARDENED";
    if let Some(step) = std::env::var_os(CHILD) {
        if step == "ask" {
            require();
        } else {
            changed_page().unwrap();
        }
        std::process::exit(0);
    }
    let (_, module) = module_path!().split_once("::").unwrap();
    let name = format!("{module}::changed_pages_run_only_without_the_hardened_runtime");
    // Sign copies of this program. Their names keep an expected crash report
    // apart from one of the worker.
    let folder = std::env::temp_dir().join(format!("lalia-signatures-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let folder = Folder(folder);
    let signed = |file: &str, options: &[&str]| -> [ExitStatus; 2] {
        let copy = folder.0.join(file);
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let sign = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .args(options)
            .arg(&copy)
            .output()
            .unwrap();
        assert!(sign.status.success(), "cannot sign the test program");
        ["ask", "run"].map(|step| {
            let mut child = Command::new(&copy);
            child.args(["--exact", &name]).env(CHILD, step);
            child.output().unwrap().status
        })
    };
    let [ask, run] = signed("unprotected", &[]);
    assert_eq!(ask.code(), Some(93), "probe passed without the signature");
    assert_eq!(run.code(), Some(0), "the page does not run anywhere");
    let [ask, run] = signed("protected", &["--options", "runtime"]);
    assert_eq!(ask.code(), Some(0), "hardened runtime not in force");
    assert_eq!(run.signal(), Some(libc::SIGKILL), "a changed page ran");
}
