//! The Windows starter. Also runs against the Linux starter's test cases.
#![cfg_attr(windows, windows_subsystem = "windows")]

use lalia_start::windows::{Place, Switch};
use lalia_start::{Run, Start, Version};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::{env, fs, io};

#[cfg(test)]
mod history;
#[cfg(windows)]
mod win;

fn number(path: &Path) -> Option<u64> {
    if !path.symlink_metadata().ok()?.is_dir() || !path.join("lalia.exe").is_file() {
        return None;
    }
    let text = fs::read_to_string(path.join("lalia-release-number")).ok()?;
    let n = text.trim().parse::<u64>().ok()?;
    (text.trim() == n.to_string()).then_some(n)
}

fn version(folder: &Path, number: u64) -> Version {
    Version {
        number,
        chosen: folder.join(format!("{number}.chosen")).is_file(),
        opened: folder.join(format!("{number}.opened")).is_file(),
    }
}

fn versions(folder: &Path) -> io::Result<Vec<Version>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(n) = name.to_str().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        if name == n.to_string().as_str() && number(&entry.path()) == Some(n) {
            found.push(version(folder, n));
        }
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

fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const SEM_FAILCRITICALERRORS: u32 = 0x0001;
        const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
        const CREATE_DEFAULT_ERROR_MODE: u32 = 0x0400_0000;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }

        // Ask Windows to let us go back without a dialog for a broken exe.
        // The app itself should have the usual error handling.
        command.creation_flags(CREATE_DEFAULT_ERROR_MODE);
        // SAFETY: the starter has one thread. Restore its process-wide mode
        // as soon as CreateProcess returns, including on failure.
        let previous = unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX) };
        let child = command.spawn();
        unsafe { SetErrorMode(previous) };
        child
    }
    #[cfg(not(windows))]
    command.spawn()
}

// The lock is held through spawn only. If the download is read-only,
// start in place. A second click during the switch needs no window.
fn lock(folder: &Path) -> io::Result<Option<fs::File>> {
    let Ok(file) = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("start.lock"))
    else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
        Err(fs::TryLockError::Error(_)) => Ok(None),
    }
}

fn select(
    folder: &Path,
    back: Option<u64>,
    mut allowed: impl FnMut(Place) -> bool,
) -> io::Result<(Run, PathBuf, u64)> {
    let app = Place::App.path(folder);
    let current = number(&app);
    let numbered = versions(folder)?;
    let active = current.map(|n| version(folder, n));
    let switch = Switch::choose(app.try_exists().unwrap_or(true), active, &numbered, back)
        .ok_or(io::ErrorKind::NotFound)?;
    let (n, place) = switch.place(|from, to| {
        let to = to.path(folder);
        allowed(from)
            && to
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            && fs::rename(from.path(folder), to).is_ok()
    });
    let path = place.path(folder);
    if number(&path) != Some(n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((Run::new(n, numbered.into_iter().chain(active)), path, n))
}

fn start() -> io::Result<i32> {
    let folder = env::current_exe()?.with_file_name("versions");
    #[cfg(windows)]
    win::after_parent();
    let mut state = Start::default();
    let mut back = None;
    loop {
        let guard = match lock(&folder) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(0),
            other => other?,
        };
        let (run, path, number) = select(&folder, back, |_| guard.is_some())?;
        let mut command = Command::new(path.join("lalia.exe"));
        // Windows holds a process's working directory against rename.
        // This covers the time before the app takes its own locks, too.
        #[cfg(windows)]
        command.current_dir(&path);
        command.args(env::args_os().skip(1));
        command.env_remove("LALIA_RESTART");
        command.env_remove("LALIA_FAILED").env_remove("LALIA_OLDER");
        if let Some(failed) = state.failed() {
            command.env("LALIA_FAILED", failed);
        }
        if run.has_older() {
            command.env("LALIA_OLDER", "1");
        }
        let child = spawn(&mut command);
        drop(guard);
        let (code, told) = match child {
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
        back = Some(older);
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
