//! No worker input is read before these checks. The host independently
//! checks the token, job, listener and file effects before sending a frame.
use super::{dynamic_code, stop};
use std::fs::File;
use std::io::{self, Read};
use std::net::{Ipv4Addr, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::Path;
use std::ptr::{from_mut, null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinSock::{WSACleanup, WSADATA, WSAStartup};
use windows_sys::Win32::Security::{Isolation::GetAppContainerRegistryLocation, *};
use windows_sys::Win32::System::{Diagnostics::Debug::*, Registry::*, Threading::*};

fn container() -> bool {
    let mut token = null_mut();
    let mut flag = 0u32;
    let mut size = 0;
    // SAFETY: query only our own token; the output is a DWORD.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let ok = GetTokenInformation(
            token,
            TokenIsAppContainer,
            from_mut(&mut flag).cast(),
            4,
            &mut size,
        );
        CloseHandle(token);
        ok != 0 && size == 4 && flag == 1
    }
}

fn arm(life: usize) -> io::Result<()> {
    let handle = std::ptr::with_exposed_provenance_mut(life);
    let mut flags = 0;
    // SAFETY: the launcher passes a dedicated inherited pipe reader.
    if unsafe { GetHandleInformation(handle, &mut flags) } == 0 || flags & HANDLE_FLAG_INHERIT == 0
    {
        stop(84);
    }
    let mut lifetime = unsafe { File::from_raw_handle(handle) };
    let (armed, wait) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        if armed.send(()).is_err() {
            stop(76)
        }
        match lifetime.read(&mut [0]) {
            Ok(0) => stop(0),
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => stop(0),
            _ => stop(76),
        }
    })?;
    wait.recv().map_err(io::Error::other)
}

fn loopback_denied(port: u16) -> bool {
    // SAFETY: the provider writes one WSADATA. The only address used is
    // the host's private IPv4 loopback listener.
    let mut data = WSADATA::default();
    match unsafe { WSAStartup(0x0202, &mut data) } {
        10107 => true,
        0 => {
            let result = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
            let cleaned = unsafe { WSACleanup() } == 0;
            cleaned && result.is_err_and(|e| e.raw_os_error() == Some(10013))
        }
        _ => false,
    }
}

fn helper_denied() -> io::Result<bool> {
    let path: Vec<_> = std::env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut info = PROCESS_INFORMATION::default();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: a successful creation is always a failure, even if the
    // new process cannot run. Do not pass handles or run its first thread.
    unsafe {
        if CreateProcessW(
            path.as_ptr(),
            null_mut(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED,
            null(),
            null(),
            &startup,
            &mut info,
        ) == 0
        {
            return Ok(matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(5 | 367)
            ));
        }
        TerminateProcess(info.hProcess, 75);
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    Ok(false)
}

fn denied(result: io::Result<File>) -> bool {
    result.is_err_and(|error| error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32))
}

pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    dynamic_code::forbid();
    // SAFETY: change error handling only in this process.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 5 || !container() {
        stop(83)
    }
    arm(args[3].parse()?)?;
    let home = Path::new(&args[1]);
    if !loopback_denied(args[2].parse()?)
        || !denied(File::open(home.join("known")))
        || !denied(File::create_new(home.join("neighbour")))
        || !helper_denied()?
    {
        stop(87)
    }
    for access in [KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_CREATE_SUB_KEY] {
        let mut key = null_mut();
        // SAFETY: request access only, never change a key or value.
        let result = unsafe { GetAppContainerRegistryLocation(access, &mut key) };
        if result == 0 {
            unsafe { RegCloseKey(key) };
        }
        if result != E_ACCESSDENIED {
            stop(88)
        }
    }
    let root = Path::new(&args[4]);
    for folder in [root.to_owned(), root.join("AC")] {
        if !denied(File::create_new(folder.join("lalia-write-check"))) {
            stop(89)
        }
    }
    Ok(())
}
