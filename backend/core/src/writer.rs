//! Exclusive ownership of a persistent SQLite writer. SQLite readers remain independent.
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

/// Another store already owns the writer for this canonical database path.
#[derive(Debug)]
pub struct StoreInUse {
    pub path: PathBuf,
}

impl std::fmt::Display for StoreInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "store already has a writer: {}", self.path.display())
    }
}

impl std::error::Error for StoreInUse {}

/// Held from profile inspection until the store gives up its writer.
pub struct Writer {
    path: PathBuf,
    file: File,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A child between fork and exec can still hold a copy. Closing
        // our descriptor alone would leave the profile locked until exec.
        if let Err(error) = self.file.unlock() {
            tracing::warn!(%error, "could not release the writer lock");
        }
    }
}

impl Writer {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn acquire(path: &Path) -> Result<Self> {
        let (path, file) = Self::sidecar(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { path, file }),
            Err(TryLockError::WouldBlock) => Err(StoreInUse { path }.into()),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Block until the owner is gone. Someone else can still be faster.
    pub fn wait_until_free(path: &Path) -> Result<()> {
        let (_, file) = Self::sidecar(path)?;
        Self::wait(file)
    }

    fn wait(file: File) -> Result<()> {
        file.lock()?;
        Ok(file.unlock()?)
    }

    fn sidecar(path: &Path) -> Result<(PathBuf, File)> {
        let name = path.file_name().context("missing database filename")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let path = match path.symlink_metadata() {
            Ok(_) => {
                ensure!(
                    path.metadata()?.is_file(),
                    "{} is not an ordinary file",
                    path.display()
                );
                // SQLite WAL files are also named by path. Hard links would give
                // one database two unrelated sets of sidecars.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    ensure!(path.metadata()?.nlink() == 1, "hard-linked SQLite database");
                }
                path.canonicalize()?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => parent.canonicalize()?.join(name),
            Err(e) => return Err(e.into()),
        };
        // Never unlink the sidecar. Contenders must always lock the same inode,
        // including after a crash. A separate file leaves SQLite's own locks alone.
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(".writer");
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(sidecar)?;
        Ok((path, file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_of_the_file_does_not_keep_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let writer = Writer::acquire(&path).unwrap();
        let copy = writer.file.try_clone().unwrap();
        assert!(Writer::acquire(&path).is_err_and(|e| e.is::<StoreInUse>()));
        drop(writer);
        let next = Writer::acquire(&path).unwrap();
        drop(copy);
        assert!(Writer::acquire(&path).is_err_and(|e| e.is::<StoreInUse>()));
        drop(next);
    }

    #[test]
    fn a_copy_of_the_waiters_file_does_not_keep_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let (_, file) = Writer::sidecar(&path).unwrap();
        let copy = file.try_clone().unwrap();
        Writer::wait(file).unwrap();
        drop(Writer::acquire(&path).unwrap());
        drop(copy);
    }
}
