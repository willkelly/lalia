//! A stopped House has no endpoint or collection task. The same writer
//! covers the last signed rights, the file store and the published copy.
use super::*;
use crate::{BlobHash, clean_name};
use iroh_blobs::api::blobs::BlobStatus;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::fs::options::{CrashConsistency, Options};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat, statat};
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Component, Path, PathBuf};

impl Member {
    pub fn list_house(
        &self,
        writer: &Writer,
        mut visit: impl FnMut(ChannelFile) -> std::io::Result<()>,
    ) -> Result<()> {
        writer.house_files(self.config(), None, |row| Ok(visit(row)?))?;
        Ok(())
    }

    pub async fn save_house(
        &self,
        writer: &Writer,
        hash: BlobHash,
        folder: &Path,
        mounts: &[PathBuf],
    ) -> Result<String> {
        let mut found = None;
        let mut roots = writer.house_files(self.config(), Some(hash), |row| {
            if matches!(row.copy, CopyState::Kept(_)) && found.is_none() {
                found = Some((clean_name(&row.name), row.size));
            }
            Ok(())
        })?;
        let (name, size) = found.context("no readable kept copy of this file")?;
        roots.extend_from_slice(mounts);
        let dest = destination(folder, &roots)?;
        let mut copy = tempfile::NamedTempFile::new_in(descriptor(&dest))?;
        let dir = files::store_dir(writer.path());
        let db = dir.join("blobs.db");
        ensure!(db.is_file(), "missing House file store");
        let mut options = Options::new(&dir);
        options.crash_consistency = CrashConsistency::PowerLoss;
        options.gc = None;
        let store = FsStore::load_with_opts(db, options)
            .await
            .map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let result = export(&store, hash, size, copy.as_file_mut()).await;
        store
            .shutdown()
            .await
            .map_err(|e| anyhow::anyhow!("{e:#}"))?;
        result?;
        // Publish the verified inode, even if someone replaced a path
        // while we copied. linkat never replaces a file or follows the
        // final component of the destination.
        linkat(
            CWD,
            descriptor(copy.as_file()),
            &dest,
            name.as_str(),
            AtFlags::SYMLINK_FOLLOW,
        )
        .context("cannot save the file without overwriting an existing name")?;
        copy.close()?;
        dest.sync_all()?;
        Ok(name)
    }
}

fn descriptor(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn destination(folder: &Path, roots: &[PathBuf]) -> Result<File> {
    let folder = std::path::absolute(folder)?;
    ensure!(
        !roots.iter().any(|p| folder.starts_with(p)),
        "choose a folder outside shares"
    );
    let mut current = File::open("/")?;
    for component in folder.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                bail!("choose a direct folder path")
            }
        };
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        current = File::from(openat(&current, name, flags, Mode::empty())?);
        for marker in ["identity.cbor", "lalia.sqlite3"] {
            match statat(&current, marker, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => bail!("choose a folder outside profiles"),
                Err(rustix::io::Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(current)
}

async fn export(store: &FsStore, hash: BlobHash, size: u64, copy: &mut File) -> Result<()> {
    let blobs = store.blobs();
    let id = files::blob(hash);
    ensure!(
        matches!(blobs.status(id).await?, BlobStatus::Complete { size: n } if n == size),
        "missing or incomplete House copy"
    );
    let mut digest = blake3::Hasher::new();
    let mut start = 0;
    while start < size {
        let end = (start + (1 << 20)).min(size);
        let bytes = blobs.export_ranges(id, start..end).concatenate().await?;
        ensure!(bytes.len() as u64 == end - start, "short House copy");
        digest.update(&bytes);
        copy.write_all(&bytes)?;
        start = end;
    }
    ensure!(
        digest.finalize().as_bytes() == hash.as_bytes(),
        "damaged House copy"
    );
    copy.sync_all()?;
    Ok(())
}
