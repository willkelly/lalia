//! An AppContainer with no requested capabilities. Grant access only to a
//! disposable copy of the executable. Never change the caller's file ACLs.
use std::io::{self, PipeReader, PipeWriter};
use std::path::Path;
use tempfile::TempDir;
use win_custody::{AppContainerAccess, AppContainerProfile, Job, JobLimits, Launch, null_device};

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
