use std::io::{self, PipeReader, PipeWriter};
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct Process {
    child: Child,
    #[cfg(target_os = "macos")]
    _lifetime: PipeWriter,
    #[cfg(target_os = "macos")]
    pub(super) targets: Option<Targets>,
}

#[cfg(target_os = "macos")]
pub(super) struct Targets {
    files: tempfile::TempDir,
    listener: std::net::TcpListener,
}

#[cfg(target_os = "macos")]
impl Targets {
    pub(super) fn verify(self) -> io::Result<()> {
        if std::fs::read(self.files.path().join("known"))? != b"K"
            || self.files.path().join("neighbour").try_exists()?
            || !matches!(self.listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.files.close()
    }
}

pub fn launch(path: &Path, input: PipeReader, output: PipeWriter) -> io::Result<Process> {
    // A sealed Linux worker has a /proc/self/fd name. Resolving the
    // link loses that handle and yields a name that cannot be opened.
    #[cfg(target_os = "linux")]
    let path = std::path::absolute(path)?;
    #[cfg(target_os = "macos")]
    let path = path.canonicalize()?;
    let mut command = Command::new(&path);
    command
        .env_clear()
        .current_dir("/")
        .stdin(input)
        .stdout(output)
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    let (targets, writer) = {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let (life, writer) = io::pipe()?;
        command.arg(life.as_raw_fd().to_string());
        let files = tempfile::tempdir()?;
        std::fs::write(files.path().join("known"), b"K")?;
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        command
            .arg(files.path())
            .arg(listener.local_addr()?.port().to_string());
        // SAFETY: only fcntl on this child's lifetime reader, with no
        // allocation or locking after fork. All writers stay close-on-exec.
        unsafe {
            command.pre_exec(move || {
                rustix::io::fcntl_setfd(&life, rustix::io::FdFlags::empty())?;
                Ok(())
            });
        }
        (Targets { files, listener }, writer)
    };
    Ok(Process {
        child: command.spawn()?,
        #[cfg(target_os = "macos")]
        _lifetime: writer,
        #[cfg(target_os = "macos")]
        targets: Some(targets),
    })
}

#[cfg(feature = "installed")]
impl Process {
    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        if let Err(error) = self.child.kill() {
            // It may have exited between try_wait and kill.
            if self.child.try_wait()?.is_none() {
                return Err(error);
            }
        }
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Child caches a successful wait. Keep the developer path's
        // best-effort cleanup even if the child cannot be queried.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}
