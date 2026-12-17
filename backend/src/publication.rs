//! Durable file publication and locked snapshots per endpoint pair.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn stage(path: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    write_stage(NamedTempFile::new_in(parent_dir(path))?, bytes)
}

/// One outstanding write in a locked, unpublished installation. The
/// installer can identify this exact file after a process crash without
/// guessing which anonymous temporary files belong to it.
pub const INITIAL_PARTIAL: &str = "network.initial.partial";

pub fn stage_initial(path: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let file = tempfile::Builder::new()
        .prefix(INITIAL_PARTIAL)
        .rand_bytes(0)
        .tempfile_in(parent_dir(path))?;
    write_stage(file, bytes)
}

fn write_stage(mut file: NamedTempFile, bytes: &[u8]) -> io::Result<NamedTempFile> {
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub fn publish(path: &Path, file: NamedTempFile) -> io::Result<()> {
    file.persist_noclobber(path)?;
    #[cfg(unix)]
    File::open(parent_dir(path))?.sync_all()?;
    Ok(())
}

pub(crate) struct Store {
    path: PathBuf,
    _lock: File,
    pub uncertain: bool,
}

impl Store {
    pub fn open(
        dir: &Path,
        feature: &str,
        extension: &str,
        local: &str,
        remote: &str,
    ) -> io::Result<(Self, Option<Vec<u8>>)> {
        let dir = std::path::absolute(dir)?;
        let pair = blake3::hash(&serde_json::to_vec(&(local, remote))?);
        let path = dir.join(format!("{feature}-{pair}.{extension}"));
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok((
            Self {
                path,
                _lock: lock,
                uncertain: false,
            },
            bytes,
        ))
    }

    pub fn commit(&mut self, chunks: &[&[u8]]) -> io::Result<()> {
        let dir = self.path.parent().expect("absolute snapshot path");
        let mut file = NamedTempFile::new_in(dir)?;
        for chunk in chunks {
            file.write_all(chunk)?;
        }
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        #[cfg(unix)]
        {
            // A failed sync after rename leaves neither version safe to
            // announce or build on until the profile is reopened.
            self.uncertain = true;
            File::open(dir)?.sync_all()?;
            self.uncertain = false;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Effects<M, E> {
    pub seq: Option<u64>,
    pub error: Option<E>,
    pub send: Vec<M>,
    /// Whether this inbound delivery needs a fresh client snapshot.
    pub changed: bool,
}

impl<M, E> Effects<M, E> {
    pub fn result(result: Result<Vec<M>, E>) -> Self {
        let (send, error) = match result {
            Ok(send) => (send, None),
            Err(error) => (vec![], Some(error)),
        };
        Self {
            seq: None,
            error,
            send,
            changed: false,
        }
    }

    pub fn received(result: Result<bool, E>) -> Self {
        let changed = matches!(result, Ok(true));
        Self {
            changed,
            ..Self::result(result.map(|_| vec![]))
        }
    }
}
