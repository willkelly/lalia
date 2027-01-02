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

/// The flags in this process's signature, and the kernel's for the running
/// process (SecCode.h and CSCommon.h of Security).
#[cfg(test)]
fn signature() -> Option<[i64; 2]> {
    use std::ffi::c_void;
    use std::ptr::null;
    type Ref = *const c_void;
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecCodeInfoFlags: Ref;
        static kSecCodeInfoStatus: Ref;
        fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
        fn SecCodeCopySigningInformation(code: Ref, flags: u32, information: *mut Ref) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
        fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
    }
    const DYNAMIC_INFORMATION: u32 = 1 << 3;
    const SIGNED_64_BITS: isize = 4;
    let (mut code, mut information) = (null(), null());
    // SAFETY: live objects and places for one pointer or number. Both keys
    // name numbers. The process ends soon, so nothing is released.
    unsafe {
        if SecCodeCopySelf(0, &mut code) != 0
            || SecCodeCopySigningInformation(code, DYNAMIC_INFORMATION, &mut information) != 0
        {
            return None;
        }
        let number = |key| {
            let number = CFDictionaryGetValue(information, key);
            let mut value = 0i64;
            let read = !number.is_null()
                && CFNumberGetValue(number, SIGNED_64_BITS, (&raw mut value).cast()) != 0;
            read.then_some(value)
        };
        Some([number(kSecCodeInfoFlags)?, number(kSecCodeInfoStatus)?])
    }
}

/// What the kernel answers this process. Error 0 means that it gave the page.
#[cfg(test)]
fn answers() -> String {
    let error = |ask: &dyn Fn()| {
        // SAFETY: the error number of this thread.
        unsafe { *libc::__error() = 0 };
        ask();
        io::Error::last_os_error().raw_os_error().unwrap_or(0)
    };
    let jit = error(&|| {
        refused();
    });
    // The published kernel alone decides this one on Intel: it refuses with
    // EACCES if it enforces the signature of this process.
    let plain = error(&|| {
        // SAFETY: a fresh private mapping. Nothing uses it.
        unsafe {
            libc::mmap(
                null_mut(),
                16 << 10,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
    });
    let signature = signature().map_or("unknown".into(), |[signed, running]| {
        format!("signed {signed:#x}, running {running:#x}")
    });
    format!("MAP_JIT error {jit}, write and execute error {plain}, flags {signature}")
}

/// Facts about this computer that explain a lock that does not hold.
#[cfg(test)]
fn computer() -> String {
    [
        &["/usr/bin/sw_vers"][..],
        &["/usr/bin/uname", "-m"],
        &["/usr/bin/csrutil", "status"],
        &[
            "/usr/sbin/sysctl",
            "vm.cs_process_enforcement",
            "security.mac.proc_enforce",
            "security.mac.vm_enforce",
        ],
    ]
    .map(|command| {
        let output = std::process::Command::new(command[0])
            .args(&command[1..])
            .output();
        output.map_or_else(
            |error| format!("{}: {error}\n", command[0]),
            |o| String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned(),
        )
    })
    .concat()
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
    use std::io::Write;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, ExitStatus};
    const CHILD: &str = "LALIA_TEST_HARDENED";
    const MARK: &str = "##";
    if let Some(step) = std::env::var_os(CHILD) {
        match step.to_str() {
            Some("ask") => require(),
            Some("run") => changed_page().unwrap(),
            // Not print, which the test program would keep to itself.
            _ => write!(io::stdout(), "{MARK}{}{MARK}", answers()).unwrap(),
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
    let signed = |file: &str, options: &[&str]| -> ([ExitStatus; 2], String) {
        let copy = folder.0.join(file);
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let sign = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .args(options)
            .arg(&copy)
            .output()
            .unwrap();
        assert!(sign.status.success(), "cannot sign the test program");
        let child = |step| {
            let mut child = Command::new(&copy);
            child.args(["--exact", &name]).env(CHILD, step);
            child.output().unwrap()
        };
        let [ask, run] = ["ask", "run"].map(|step| child(step).status);
        let told = child("tell");
        let text = String::from_utf8_lossy(&told.stdout);
        let answers = text.split(MARK).nth(1).unwrap_or("no answers");
        let found = format!("{file}: probe {ask}; changed page {run}; {answers}\n");
        ([ask, run], found)
    };
    let ([ask, run], first) = signed("unprotected", &[]);
    let (protected, second) = signed("protected", &["--options", "runtime"]);
    let found = format!("{}{first}{second}", computer());
    assert_eq!(
        ask.code(),
        Some(93),
        "probe passed without the signature\n{found}"
    );
    assert_eq!(
        run.code(),
        Some(0),
        "the page does not run anywhere\n{found}"
    );
    let [ask, run] = protected;
    assert_eq!(
        ask.code(),
        Some(0),
        "hardened runtime not in force\n{found}"
    );
    assert_eq!(
        run.signal(),
        Some(libc::SIGKILL),
        "a changed page ran\n{found}"
    );
    // A green run shows the same, past the test program, to compare the two.
    write!(io::stderr(), "{found}").unwrap();
}
