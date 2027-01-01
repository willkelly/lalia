//! The Windows starter. Also runs against the Linux starter's test cases.
#![cfg_attr(windows, windows_subsystem = "windows")]

use lalia_start::{Run, Start, Version, first};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::{env, fs, io};

fn versions(folder: &Path) -> io::Result<Vec<Version>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(number) = name.to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        if name != number.to_string().as_str()
            || !entry.file_type()?.is_dir()
            || !entry.path().join("lalia.exe").is_file()
        {
            continue;
        }
        found.push(Version {
            number,
            chosen: folder.join(format!("{number}.chosen")).is_file(),
            opened: folder.join(format!("{number}.opened")).is_file(),
        });
    }
    Ok(found)
}

fn end(status: ExitStatus) -> (u32, bool) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return (128 + signal.cast_unsigned(), signal == 15);
        }
    }
    let code = status.code().unwrap_or(1).cast_unsigned();
    // STATUS_CONTROL_C_EXIT: the session ended, not a broken version.
    (code, code == 0xc000013a)
}

fn start() -> io::Result<i32> {
    let folder = env::current_exe()?.with_file_name("versions");
    let mut all = versions(&folder)?;
    let mut number = first(all.iter().copied()).ok_or(io::ErrorKind::NotFound)?;
    let mut state = Start::default();
    loop {
        let run = Run::new(number, all);
        let mut command = Command::new(folder.join(number.to_string()).join("lalia.exe"));
        command.args(env::args_os().skip(1));
        command.env_remove("LALIA_FAILED").env_remove("LALIA_OLDER");
        if let Some(failed) = state.failed() {
            command.env("LALIA_FAILED", failed);
        }
        if run.has_older() {
            command.env("LALIA_OLDER", "1");
        }
        let (code, told) = match command.spawn() {
            Ok(mut child) if run.watch() => end(child.wait()?),
            Ok(_) => return Ok(0),
            Err(error) if run.has_older() => {
                // CreateProcess itself can fail, e.g. for an incomplete exe.
                let temporary = matches!(error.raw_os_error(), Some(5 | 39 | 112));
                (if temporary { 75 } else { 1 }, false)
            }
            Err(error) => return Err(error),
        };
        let opened = folder.join(format!("{number}.opened")).try_exists()?;
        let Some(older) = state.ended(run, code, told, opened) else {
            return Ok(code.cast_signed());
        };
        number = older;
        all = versions(&folder)?;
    }
}

fn incomplete() {
    const MESSAGE: &str = "Lalia is not complete. Unpack the download again.";
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(window: *mut (), text: *const u16, title: *const u16, flags: u32)
            -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        // SAFETY: both terminated UTF-16 strings live through this synchronous call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(MESSAGE).as_ptr(),
                wide("Lalia").as_ptr(),
                0x10,
            );
        }
    }
    #[cfg(not(windows))]
    eprintln!("{MESSAGE}");
}

fn main() {
    std::process::exit(start().unwrap_or_else(|_| {
        incomplete();
        1
    }));
}
