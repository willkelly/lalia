use std::io::{self, PipeReader, PipeWriter};
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct Process(Child);

pub fn launch(path: &Path, input: PipeReader, output: PipeWriter) -> io::Result<Process> {
    // A sealed Linux worker has a /proc/self/fd name. Resolving the
    // link loses that handle and yields a name that cannot be opened.
    #[cfg(target_os = "linux")]
    let path = std::path::absolute(path)?;
    #[cfg(target_os = "macos")]
    let path = path.canonicalize()?;
    Command::new(path)
        .env_clear()
        .current_dir("/")
        .stdin(input)
        .stdout(output)
        .stderr(Stdio::null())
        .spawn()
        .map(Process)
}

#[cfg(all(target_os = "linux", feature = "installed"))]
impl Process {
    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.0.try_wait()?.is_some() {
            return Ok(());
        }
        if let Err(error) = self.0.kill() {
            // It may have exited between try_wait and kill.
            if self.0.try_wait()?.is_none() {
                return Err(error);
            }
        }
        self.0.wait()?;
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Child caches a successful wait. Keep the developer path's
        // best-effort cleanup even if the child cannot be queried.
        drop(self.0.kill());
        drop(self.0.wait());
    }
}
