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
    pub(crate) path: PathBuf,
    pub(crate) file: File,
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
        Ok(file.lock()?)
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
