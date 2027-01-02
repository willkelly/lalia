//! The worker gives up new machine code before it reads anything. Pulley
//! interprets the guest, so nothing in this process makes or changes any.
use super::refuse;
#[cfg(test)]
use super::stop;
use std::io;
use std::ptr::{from_ref, null};
use windows_sys::Win32::Foundation::ERROR_DYNAMIC_CODE_BLOCKED;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::SystemServices::*;
use windows_sys::Win32::System::Threading::*;

const PAGE: usize = 4096;

fn prohibit() -> bool {
    // ProhibitDynamicCode alone. No thread may opt out and no other process
    // may lift it.
    let policy = PROCESS_MITIGATION_DYNAMIC_CODE_POLICY {
        Anonymous: PROCESS_MITIGATION_DYNAMIC_CODE_POLICY_0 { Flags: 1 },
    };
    // SAFETY: the buffer is the structure of this policy and its exact size.
    unsafe {
        SetProcessMitigationPolicy(
            ProcessDynamicCodePolicy,
            from_ref(&policy).cast(),
            size_of_val(&policy),
        ) != 0
    }
}

/// Call directly after the system call. Only this one error counts: a call
/// can also fail for want of memory.
fn blocked(failed: bool) -> bool {
    failed
        && io::Error::last_os_error()
            .raw_os_error()
            .and_then(|code| u32::try_from(code).ok())
            == Some(ERROR_DYNAMIC_CODE_BLOCKED)
}

/// New executable memory, and ordinary memory turned executable.
fn refused() -> [bool; 2] {
    // SAFETY: fresh pages of our own. Nothing writes to or runs in them.
    unsafe {
        let code = VirtualAlloc(
            null(),
            PAGE,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_EXECUTE_READWRITE,
        );
        let made = blocked(code.is_null());
        let data = VirtualAlloc(null(), PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        let mut old = 0;
        let changed = !data.is_null()
            && blocked(VirtualProtect(data, PAGE, PAGE_EXECUTE_READ, &mut old) == 0);
        for page in [code, data] {
            if !page.is_null() {
                VirtualFree(page, 0, MEM_RELEASE);
            }
        }
        [made, changed]
    }
}

pub fn forbid() {
    if !prohibit() || refused() != [true; 2] {
        refuse(91)
    }
}

#[test]
fn machine_code_is_refused_only_after_the_policy() {
    use std::ptr::from_mut;
    const CHILD: &str = "LALIA_TEST_DYNAMIC_CODE";
    // The policy cannot be taken back. Never set it in the test runner.
    if std::env::var_os(CHILD).is_some() {
        forbid();
        let mut flags = 0u32;
        // SAFETY: the policy of this process, into storage for its flags.
        let read = unsafe {
            GetProcessMitigationPolicy(
                GetCurrentProcess(),
                ProcessDynamicCodePolicy,
                from_mut(&mut flags).cast(),
                size_of_val(&flags),
            )
        };
        stop(if read != 0 && flags == 1 { 0 } else { 1 })
    }
    assert_eq!(refused(), [false; 2], "probe passed without the policy");
    let (_, module) = module_path!().split_once("::").unwrap();
    let name = format!("{module}::machine_code_is_refused_only_after_the_policy");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(0), "policy not in force");
}
