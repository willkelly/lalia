//! The developer launcher alone uses a disposable executable. Installed
//! starts must come through the folder-bound owner in `space`.
use std::ffi::OsString;
use std::io;
#[cfg(feature = "developer")]
use std::io::{PipeReader, PipeWriter};
use std::os::windows::ffi::OsStringExt;
#[cfg(feature = "developer")]
use std::path::Path;
use std::ptr::null_mut;
#[cfg(feature = "developer")]
use tempfile::TempDir;
#[cfg(feature = "developer")]
use win_custody::{AppContainerAccess, AppContainerProfile, Job, JobLimits, Launch, null_device};
use windows_sys::Win32::Foundation::MAX_PATH;
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::UI::Shell::{CSIDL_LOCAL_APPDATA, SHGetFolderPathW};

pub(super) fn windows_folders() -> io::Result<(OsString, OsString)> {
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
        return Err(io::Error::from_raw_os_error(hr));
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

#[cfg(feature = "developer")]
struct Profile(Option<AppContainerProfile>);

#[cfg(feature = "developer")]
impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(profile) = self.0.take() {
            drop(profile.delete());
        }
    }
}

pub struct Process(Kind);

enum Kind {
    #[cfg(feature = "developer")]
    Trial(Trial),
    #[cfg(feature = "installed")]
    Installed(super::space::Running),
}

#[cfg(feature = "installed")]
impl Process {
    pub(super) fn installed(child: super::space::Running) -> Self {
        Self(Kind::Installed(child))
    }

    pub(super) fn targets(&self) -> Option<std::sync::Arc<crate::targets::Pending>> {
        match &self.0 {
            Kind::Installed(child) => Some(child.targets()),
            #[cfg(feature = "developer")]
            Kind::Trial(_) => None,
        }
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        match &mut self.0 {
            Kind::Installed(child) => child.stop(),
            #[cfg(feature = "developer")]
            Kind::Trial(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

#[cfg(feature = "developer")]
struct Trial {
    child: win_custody::Process,
    job: Job,
    _profile: Profile,
    _dir: TempDir,
}

#[cfg(feature = "developer")]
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
    Ok(Process(Kind::Trial(Trial {
        child: child.resume()?,
        job,
        _profile: profile,
        _dir: dir,
    })))
}

impl Drop for Process {
    fn drop(&mut self) {
        match &self.0 {
            #[cfg(feature = "developer")]
            Kind::Trial(trial) => {
                drop(trial.job.terminate(1));
                drop(trial.child.wait(None));
            }
            #[cfg(feature = "installed")]
            Kind::Installed(_) => (), // The shared cleanup path owns the ticket.
        }
    }
}
