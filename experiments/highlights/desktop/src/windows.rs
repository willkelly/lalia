//! An AppContainer with no requested capabilities. Grant access only to a
//! disposable copy of the executable. Never change the caller's file ACLs.
use std::ffi::OsString;
use std::io::{self, PipeReader, PipeWriter};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr::null_mut;
use tempfile::TempDir;
use win_custody::{AppContainerAccess, AppContainerProfile, Job, JobLimits, Launch, null_device};
use windows_sys::Win32::Foundation::MAX_PATH;
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::UI::Shell::{CSIDL_LOCAL_APPDATA, SHGetFolderPathW};

fn windows_folders() -> io::Result<(OsString, OsString)> {
    let mut local = [0; MAX_PATH as usize];
    // SAFETY: MAX_PATH writable WCHARs. Null token selects the current
    // user. No creation flag and no UI.
    let hr = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_LOCAL_APPDATA as i32,
            null_mut(),
            0,
            local.as_mut_ptr(),
        )
    };
    if hr != 0 {
        return Err(io::Error::other(format!("local app data folder: {hr:x}")));
    }
    let end = local
        .iter()
        .position(|&c| c == 0)
        .filter(|&n| n > 0)
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut root = [0; MAX_PATH as usize];
    // SAFETY: the size is the buffer capacity in WCHARs.
    let n = unsafe { GetWindowsDirectoryW(root.as_mut_ptr(), MAX_PATH) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    if n >= root.len() || root[..n].contains(&0) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((
        OsString::from_wide(&local[..end]),
        OsString::from_wide(&root[..n]),
    ))
}

struct Profile(Option<AppContainerProfile>);

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(profile) = self.0.take() {
            drop(profile.delete());
        }
    }
}

pub struct Process {
    child: win_custody::Process,
    job: Job,
    _profile: Profile,
    _dir: TempDir,
}

pub fn launch(path: &Path, input: PipeReader, output: PipeWriter) -> io::Result<Process> {
    let (local, root) = windows_folders()?;
    let dir = tempfile::Builder::new()
        .prefix("Lalia.")
        .rand_bytes(24)
        .tempdir()?;
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    let container = AppContainerProfile::create_or_open(name, "Lalia", "Local highlight trial")?;
    if !container.was_created() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let profile = Profile(Some(container));
    let container = profile.0.as_ref().unwrap();
    let exe = dir.path().join("filter.exe");
    std::fs::copy(path, &exe)?;
    container.grant_path(dir.path(), AppContainerAccess::ReadExecute)?;
    let job = Job::create(
        &JobLimits::new()
            .kill_on_close(true)
            .active_processes(1)
            .process_memory(256 << 20),
    )?;
    let null = null_device()?;
    let child = Launch::new(exe)
        .current_dir(dir.path())
        .env_clear()
        .env("LOCALAPPDATA", local)
        .env("SystemRoot", root)
        .stdin(&input)
        .stdout(&output)
        .stderr(&null)
        .app_container(container)
        .spawn_suspended_in_job(&job)?;
    if !child.process().is_app_container()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Process {
        child: child.resume()?,
        job,
        _profile: profile,
        _dir: dir,
    })
}

impl Drop for Process {
    fn drop(&mut self) {
        drop(self.job.terminate(1));
        drop(self.child.wait(None));
    }
}
